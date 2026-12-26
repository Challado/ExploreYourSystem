//! Sensores externos: o que não vem do computador, e a pessoa quer ver junto dele. O tempo lá
//! fora (`weather`), aparelhos da rede (`snmp`), a casa inteligente (`mqtt`) e qualquer endereço
//! que responda com um número (`web`). Nada disto existe até a pessoa cadastrar uma fonte.
//!
//! Cada fonte tem uma thread, que só pergunta e escuta: nenhuma muda nada em lugar nenhum. O que
//! elas leem fica em `STATES`; o coletor pega dali a cada tique (`devices`), e a partir daí cada
//! leitura é um sensor como os outros: linha em Sensores, ícone, popup, gráfico, limite e gravação.

use std::io::ErrorKind;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::sensors::{Class, Device, Kind, NOT_REPORTED, Reading, number, words};
use crate::settings::Store;

mod mqtt;
mod snmp;
mod tls;
pub mod weather;
mod web;

pub use mqtt::plain_topic;
pub use snmp::parse_oid;

// --- O que se diz quando não dá certo ---------------------------------------------------------

const NO_ANSWER: &str = "não respondeu a tempo";
const NOT_FOUND: &str = "este endereço não foi encontrado na rede";
const REFUSED: &str = "o usuário, a senha ou a chave não foram aceitos";
const BAD_CERTIFICATE: &str = "o certificado dele não é de confiança para o Windows: se o aparelho é seu, escolha aceitar o certificado próprio";

fn explain(error: &std::io::Error) -> String {
    if let Some(own) = error.get_ref() {
        return own.to_string();
    }
    match error.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => NO_ANSWER.to_string(),
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => "a conexão foi recusada: confira se o serviço está ligado nele".to_string(),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown => "não há caminho na rede até este endereço".to_string(),
        _ => error.raw_os_error().map_or_else(|| error.to_string(), |code| windows::core::Error::from_hresult(windows::Win32::Foundation::WIN32_ERROR(code as u32).to_hresult()).message().trim().to_string()),
    }
}

/// O servidor e a porta de "casa.local", "10.0.0.2:161" ou "[fe80::1]:161".
fn split_port(address: &str, default: u16) -> Option<(String, u16)> {
    let address = address.trim();
    let end = address.rfind(']').map_or(0, |at| at + 1);
    match address[end..].rfind(':') {
        // Um IPv6 sem colchetes tem vários, e nenhum é o da porta.
        Some(at) if end > 0 || address.matches(':').count() == 1 => Some((address[..end + at].to_string(), address[end + at + 1..].parse().ok()?)),
        _ => Some((address.to_string(), default)),
    }
}

fn resolve(address: &str, port: u16) -> Result<SocketAddr, String> {
    let (host, port) = split_port(address, port).filter(|(host, _)| !host.is_empty()).ok_or(NOT_FOUND)?;
    let found: Vec<SocketAddr> = (host.trim_matches(['[', ']']), port).to_socket_addrs().map_err(|_| NOT_FOUND)?.collect();
    // Os aparelhos simples costumam atender só no IPv4.
    found.iter().find(|to| to.is_ipv4()).or(found.first()).copied().ok_or_else(|| NOT_FOUND.to_string())
}

/// Um nome que veio de fora, para caber numa linha e na chave de um sensor.
pub fn clean(text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else if c == '|' { '/' } else { c }).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect()
}

// --- O que se lê --------------------------------------------------------------------------------

/// O valor como chegou.
#[derive(Clone, PartialEq, Debug)]
pub enum Raw {
    Number(f64),
    Switch(bool),
    Text(String),
}

/// Um valor em texto: um número (com vírgula ou ponto, e a unidade atrás, se houver), um estado
/// de liga e desliga, ou só palavras.
fn parse_raw(text: &str) -> Raw {
    let text = text.trim();
    match text.to_ascii_lowercase().as_str() {
        "on" | "true" | "open" | "online" | "ligado" | "aberto" | "yes" | "sim" => return Raw::Switch(true),
        "off" | "false" | "closed" | "offline" | "desligado" | "fechado" | "no" | "não" => return Raw::Switch(false),
        _ => {}
    }
    let number = |text: &str| text.parse::<f64>().ok().filter(|value| value.is_finite());
    if text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.')) {
        if let Some(value) = number(text) {
            return Raw::Number(value);
        }
        let end = text.find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | ','))).unwrap_or(text.len());
        let (value, unit) = text.split_at(end);
        // "21,5 °C" é um número; "08:17", "2026-12-26" e "1.2.3.4", não.
        let value = if value.matches(',').count() == 1 && !value.contains('.') { value.replace(',', ".") } else { value.to_string() };
        if unit.chars().count() <= 8 && !unit.starts_with(':') && !unit.chars().any(|c| c.is_ascii_digit()) && let Some(value) = number(&value) {
            return Raw::Number(value);
        }
    }
    Raw::Text(clean(text))
}

/// Um dado achado numa fonte.
#[derive(Clone, PartialEq, Debug)]
pub struct Found {
    /// Onde está: o dado do clima, o número (OID) ou o assunto no SNMP, o tópico no MQTT.
    pub place: String,
    /// O caminho dentro do JSON, se é um pedaço dele.
    pub inside: String,
    pub name: String,
    pub kind: Kind,
    pub raw: Raw,
    pub detail: String,
}

fn found(place: impl Into<String>, name: impl Into<String>, kind: Kind, raw: Raw, detail: impl Into<String>) -> Found {
    Found { place: place.into(), inside: String::new(), name: name.into(), kind, raw, detail: detail.into() }
}

/// O tipo de medida que o nome de um dado sugere. É só a primeira proposta: a pessoa a vê antes
/// de acrescentar o sensor, e a troca.
fn guess(path: &str, raw: &Raw) -> Kind {
    match raw {
        Raw::Switch(_) => return Kind::Switch,
        Raw::Text(_) => return Kind::State,
        Raw::Number(_) => {}
    }
    const NAMES: [(&str, Kind); 19] = [
        ("temp", Kind::Temperature),
        ("celsius", Kind::Temperature),
        ("humid", Kind::Humidity),
        ("umid", Kind::Humidity),
        ("pressure", Kind::Pressure),
        ("pressao", Kind::Pressure),
        ("voltage", Kind::Voltage),
        ("current", Kind::Current),
        ("power", Kind::Power),
        ("watt", Kind::Power),
        ("energy", Kind::Energy),
        ("battery", Kind::Percent),
        ("bateria", Kind::Percent),
        ("illuminance", Kind::Light),
        ("lux", Kind::Light),
        ("co2", Kind::Gas),
        ("pm2", Kind::Dust),
        ("pm10", Kind::Dust),
        ("rpm", Kind::Fan),
    ];
    let last = path.rsplit(['.', '/']).next().unwrap_or(path).to_lowercase();
    NAMES.iter().find(|(name, _)| last.contains(name)).map_or(Kind::Plain, |(_, kind)| *kind)
}

/// Os tipos que a pessoa pode dar a um sensor, a palavra que se grava e a unidade em que o número
/// tem de estar (depois da conta dela).
pub const KINDS: [(Kind, &str, &str); 34] = [
    (Kind::Plain, "number", ""),
    (Kind::Temperature, "temperature", "°C"),
    (Kind::Humidity, "humidity", "%"),
    (Kind::Pressure, "pressure", "hPa"),
    (Kind::Percent, "percent", "%"),
    (Kind::Share, "share", "%"),
    (Kind::Life, "life", "%"),
    (Kind::Signal, "signal", "%"),
    (Kind::Power, "power", "W"),
    (Kind::Energy, "energy", "Wh"),
    (Kind::Voltage, "voltage", "V"),
    (Kind::Current, "current", "A"),
    (Kind::Switch, "switch", "0/1"),
    (Kind::State, "text", "abc"),
    (Kind::Wind, "wind", "km/h"),
    (Kind::Rain, "rain", "mm"),
    (Kind::Angle, "angle", "°"),
    (Kind::Light, "light", "lx"),
    (Kind::Dust, "dust", "µg/m³"),
    (Kind::Gas, "gas", "ppm"),
    (Kind::Noise, "noise", "dB"),
    (Kind::Distance, "distance", "m"),
    (Kind::Weight, "weight", "kg"),
    (Kind::Volume, "volume", "L"),
    (Kind::Flow, "flow", "L/h"),
    (Kind::Fan, "fan", "RPM"),
    (Kind::Clock, "clock", "MHz"),
    (Kind::Traffic, "traffic", "B/s"),
    (Kind::Rate, "rate", "B/s"),
    (Kind::Data, "data", "B"),
    (Kind::Time, "time", "ms"),
    (Kind::Span, "span", "min"),
    (Kind::Activity, "activity", ""),
    (Kind::Count, "count", ""),
];

// --- O que a pessoa cadastra ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Protocol {
    Weather,
    Snmp,
    Mqtt,
    Web,
}

pub const PROTOCOLS: [(Protocol, &str, &str); 4] = [(Protocol::Weather, "weather", "Clima"), (Protocol::Snmp, "snmp", "SNMP"), (Protocol::Mqtt, "mqtt", "MQTT"), (Protocol::Web, "web", "Endereço web (JSON)")];

impl Protocol {
    pub fn title(self) -> &'static str {
        PROTOCOLS.iter().find(|(known, ..)| *known == self).map_or("", |(.., title)| title)
    }
}

/// Um sensor escolhido numa fonte.
#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub place: String,
    pub inside: String,
    pub name: String,
    pub kind: Kind,
    /// O número lido vezes `factor`, mais `offset`.
    pub factor: f64,
    pub offset: f64,
}

impl Item {
    pub fn from(found: &Found) -> Self {
        Self { place: found.place.clone(), inside: found.inside.clone(), name: found.name.clone(), kind: found.kind, factor: 1.0, offset: 0.0 }
    }

    fn is(&self, found: &Found) -> bool {
        self.place == found.place && self.inside == found.inside
    }

    /// O valor já na unidade do tipo escolhido.
    pub fn reading(&self, raw: &Raw, detail: &str) -> Reading {
        let text = |text: &str| words(&self.name, self.kind, text, detail);
        match (raw, self.kind) {
            (Raw::Number(value), Kind::State) => text(&value.to_string()),
            (Raw::Number(value), Kind::Switch) => number(&self.name, self.kind, if value * self.factor + self.offset != 0.0 { 1.0 } else { 0.0 }, detail),
            (Raw::Number(value), kind) => number(&self.name, kind, (value * self.factor + self.offset) as f32, detail),
            (Raw::Switch(on), Kind::State) => text(Kind::Switch.text(*on as u8 as f32).as_str()),
            (Raw::Switch(on), kind) => number(&self.name, kind, *on as u8 as f32, detail),
            (Raw::Text(value), _) => text(value),
        }
    }
}

/// `mode` no MQTT e nos endereços web: conexão comum, cifrada, ou cifrada aceitando o certificado
/// que o próprio aparelho fez.
pub const ANY_CERTIFICATE: u8 = 2;
/// `mode` no SNMP: a versão 1, a dos aparelhos antigos, em vez da 2c.
pub const OLD_SNMP: u8 = 1;

/// Uma fonte de sensores.
#[derive(Clone, PartialEq, Debug)]
pub struct Source {
    /// Não muda quando o nome muda: é por ele que o sensor continua o mesmo.
    pub id: String,
    pub protocol: Protocol,
    pub on: bool,
    pub name: String,
    /// O endereço ou, no clima, o nome do lugar.
    pub address: String,
    /// No clima, a posição do lugar ("-23.55;-46.64") ou `weather::FOLLOW`.
    pub place: String,
    pub user: String,
    /// A senha, a chave de acesso ou, no SNMP, a comunidade.
    pub secret: String,
    /// O que cada tipo de fonte tem a escolher: a versão, a segurança ou, no clima, o serviço (0 =
    /// o automático).
    pub mode: u8,
    /// De quantos em quantos segundos se lê. O MQTT não pergunta: recebe na hora.
    pub every: u32,
    pub items: Vec<Item>,
}

/// O que se oferece no intervalo, em segundos.
pub const PACES: [(&str, u32); 8] = [("5 segundos", 5), ("10 segundos", 10), ("30 segundos", 30), ("1 minuto", 60), ("5 minutos", 300), ("15 minutos", 900), ("30 minutos", 1800), ("1 hora", 3600)];
/// Os serviços de clima são de graça e mudam a cada quinze minutos: menos que isto é abuso.
pub const LEAST_WEATHER: u32 = 900;

/// O começo das chaves gravadas.
pub const PREFIX: &str = "outside.";
const LIST: &str = "outside.list";
/// O começo da chave de sensor dos externos.
pub const DEVICE: &str = "outside|";

impl Source {
    pub fn new(protocol: Protocol) -> Self {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_micros() as u64);
        let every = match protocol {
            Protocol::Weather => LEAST_WEATHER,
            Protocol::Web => 60,
            _ => 30,
        };
        Self { id: format!("{:08x}", seed as u32), protocol, on: true, name: String::new(), address: String::new(), place: String::new(), user: String::new(), secret: String::new(), mode: 0, every, items: Vec::new() }
    }

    pub fn device_key(&self) -> String {
        format!("{DEVICE}{}", self.id)
    }

    /// A chave de um sensor desta fonte, como na página Sensores.
    pub fn sensor_key(&self, item: &Item) -> String {
        format!("{}|{}|{}", self.device_key(), item.kind.label(), item.name)
    }

    fn pace(&self) -> Duration {
        Duration::from_secs(self.every.max(if self.protocol == Protocol::Weather { LEAST_WEATHER } else { 5 }) as u64)
    }

    fn write(&self) -> String {
        let protocol = PROTOCOLS.iter().find(|(known, ..)| *known == self.protocol).map_or("", |(_, word, _)| word);
        fields(&[protocol, if self.on { "1" } else { "0" }, &self.name, &self.address, &self.place, &self.user, &seal(&self.secret), &self.mode.to_string(), &self.every.to_string()])
    }

    fn read(id: &str, text: &str, items: Vec<Item>) -> Option<Self> {
        let parts = split_fields(text);
        let part = |index: usize| parts.get(index).cloned().unwrap_or_default();
        let protocol = PROTOCOLS.iter().find(|(_, word, _)| *word == part(0)).map(|(protocol, ..)| *protocol)?;
        let fresh = Self::new(protocol);
        Some(Self { id: id.to_string(), protocol, on: part(1) != "0", name: clean(&part(2)), address: part(3), place: part(4), user: part(5), secret: unseal(&part(6)), mode: part(7).parse().unwrap_or(0), every: part(8).parse().unwrap_or(fresh.every), items })
    }
}

/// Campos separados por tabulação, com o que não cabe numa linha escapado.
fn fields(parts: &[&str]) -> String {
    parts.iter().map(|part| part.replace('\\', "\\\\").replace('\t', "\\t").replace('\r', "\\r").replace('\n', "\\n")).collect::<Vec<_>>().join("\t")
}

fn split_fields(text: &str) -> Vec<String> {
    let whole = |part: &str| {
        let mut out = String::new();
        let mut chars = part.chars();
        while let Some(c) = chars.next() {
            out.push(match c {
                '\\' => match chars.next() {
                    Some('t') => '\t',
                    Some('r') => '\r',
                    Some('n') => '\n',
                    other => other.unwrap_or('\\'),
                },
                c => c,
            });
        }
        out
    };
    text.split('\t').map(whole).collect()
}

/// Guarda uma senha cifrada pelo Windows para este computador: copiado para outro, o arquivo de
/// configurações não a revela (e lá ela terá de ser escrita de novo).
fn seal(secret: &str) -> String {
    if secret.is_empty() { String::new() } else { protect(secret.as_bytes(), true).map_or(String::new(), |bytes| bytes.iter().map(|byte| format!("{byte:02x}")).collect()) }
}

fn unseal(text: &str) -> String {
    let bytes: Option<Vec<u8>> = (0..text.len() / 2).map(|i| u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    bytes.filter(|bytes| !bytes.is_empty()).and_then(|bytes| protect(&bytes, false)).and_then(|plain| String::from_utf8(plain).ok()).unwrap_or_default()
}

fn protect(data: &[u8], seal: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        // Do computador, e não da conta: elevado, o programa pode ser de outra.
        let done = if seal { CryptProtectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN | CRYPTPROTECT_LOCAL_MACHINE, &mut output) } else { CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output) };
        done.ok()?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut _)));
        Some(bytes)
    }
}

/// As fontes gravadas.
pub fn load(store: &Store) -> Vec<Source> {
    let ids = store.get(LIST).unwrap_or("").to_string();
    ids.split_whitespace()
        .filter_map(|id| {
            let items = (0..).map_while(|index| store.get(&format!("{PREFIX}{id}.{index}"))).filter_map(read_item).collect();
            Source::read(id, store.get(&format!("{PREFIX}{id}"))?, items)
        })
        .collect()
}

fn write_item(item: &Item) -> String {
    // O tipo vai na frente: um campo vazio na ponta se perderia no arquivo.
    let kind = KINDS.iter().find(|(kind, ..)| *kind == item.kind).map_or("number", |(_, word, _)| word);
    fields(&[kind, &item.name, &item.factor.to_string(), &item.offset.to_string(), &item.place, &item.inside])
}

fn read_item(text: &str) -> Option<Item> {
    let parts = split_fields(text);
    let part = |index: usize| parts.get(index).cloned().unwrap_or_default();
    let kind = KINDS.iter().find(|(_, word, _)| *word == part(0))?.0;
    let number = |index: usize, default: f64| part(index).parse::<f64>().ok().filter(|value| value.is_finite()).unwrap_or(default);
    let name = clean(&part(1));
    (!name.is_empty()).then(|| Item { place: part(4), inside: part(5), name, kind, factor: number(2, 1.0), offset: number(3, 0.0) })
}

/// O sensor de antes e o de agora, em cada um que só mudou de nome ou de medida: a chave é feita
/// deles, e o que foi escolhido (ícone, popup, gráfico, limite) tem de ir junto.
pub fn renames(before: &[Source], after: &[Source]) -> Vec<(Rename, Rename)> {
    let mut out = Vec::new();
    for source in after {
        let Some(old) = before.iter().find(|old| old.id == source.id) else { continue };
        for item in &source.items {
            let same = |known: &&Item| known.place == item.place && known.inside == item.inside;
            // O mesmo dado escolhido duas vezes não diz qual é qual.
            if source.items.iter().filter(same).count() != 1 {
                continue;
            }
            if let Some(known) = old.items.iter().find(same).filter(|known| (known.kind, &known.name) != (item.kind, &item.name)) {
                out.push(((known.kind, old.sensor_key(known)), (item.kind, source.sensor_key(item))));
            }
        }
    }
    out
}

/// O tipo e a chave de um sensor.
pub type Rename = (Kind, String);

/// Troca as chaves em tudo o que está gravado.
pub fn rename(store: &mut Store, renames: &[(Rename, Rename)]) {
    // De uma vez só: "A" que vira "B" e "B" que vira "A" não se atropelam.
    let forms: Vec<(String, String)> = renames
        .iter()
        .flat_map(|((old_kind, old), (kind, new))| {
            let series = |kind: Kind, key: &str| crate::perf::escape(&format!("sensor:{}:{key}", crate::perf::probe_measure(kind)));
            [(series(*old_kind, old), series(*kind, new)), (old.clone(), new.clone())]
        })
        .collect();
    store.rewrite(|value| {
        if !value.contains(DEVICE) {
            return None;
        }
        // Cada valor é uma chave só, ou várias com um destes no meio.
        let mut out = String::new();
        let mut rest = value;
        while !rest.is_empty() {
            let end = rest.find(['\t', '+', ';', '*', '#']).unwrap_or(rest.len());
            let (part, after) = rest.split_at(end);
            out.push_str(forms.iter().find(|(old, _)| old == part).map_or(part, |(_, new)| new));
            let next = after.chars().next().map_or(0, char::len_utf8);
            out.push_str(&after[..next]);
            rest = &after[next..];
        }
        Some(out)
    });
    let rules: Vec<_> = renames.iter().map(|((_, old), (_, new))| (crate::sensors::rule_key(old), crate::sensors::rule_key(new))).collect();
    let saved: Vec<Option<String>> = rules.iter().map(|(old, _)| store.get(old).map(str::to_string)).collect();
    rules.iter().for_each(|(old, _)| store.remove(old));
    for ((_, new), rule) in rules.iter().zip(saved) {
        if let Some(rule) = rule {
            store.set(new, rule);
        }
    }
    store.save();
}

/// Todas as chaves de sensor das fontes ligadas.
pub fn keys() -> Vec<String> {
    lock(&WORKERS).iter().flat_map(|worker| worker.source.items.iter().map(|item| worker.source.sensor_key(item))).collect()
}

/// Grava as fontes e as põe para trabalhar.
pub fn save(store: &mut Store, sources: Vec<Source>) {
    write(store, &sources);
    crate::trayicons::forget_sources(store, &sources.iter().map(|source| source.id.as_str()).collect::<Vec<_>>());
    store.save();
    apply(sources);
}

/// Põe as fontes entre as opções, no lugar das que havia.
pub fn write(store: &mut Store, sources: &[Source]) {
    let old: Vec<String> = store.with_prefix(PREFIX).map(|(rest, _)| format!("{PREFIX}{rest}")).collect();
    old.iter().for_each(|key| store.remove(key));
    if !sources.is_empty() {
        store.set(LIST, sources.iter().map(|source| source.id.as_str()).collect::<Vec<_>>().join(" "));
    }
    for source in sources {
        store.set(&format!("{PREFIX}{}", source.id), source.write());
        for (index, item) in source.items.iter().enumerate() {
            store.set(&format!("{PREFIX}{}.{index}", source.id), write_item(item));
        }
    }
}

/// O que o ícone de uma fonte, a parte dela no popup e a barra de status têm de saber.
#[derive(Clone)]
pub struct Shown {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub on: bool,
    pub icon: bool,
    pub popup: bool,
    /// Os dois automáticos são o que se recebe e o que se envia: o ícone nasce como o de rede.
    pub traffic: bool,
    /// O nome de cada sensor automático.
    pub automatic: [Option<String>; 2],
    /// Os dois sensores do ícone: a chave de cada um ou `NO_SENSOR`.
    pub places: [String; 2],
}

/// As fontes gravadas, na ordem do cadastro, com o que se escolheu mostrar de cada uma.
pub fn shown(store: &Store) -> Vec<Shown> {
    use crate::trayicons::{NO_SENSOR, OUTSIDE_SENSOR_KEYS, Slot, popup_key};
    load(store)
        .into_iter()
        .map(|source| {
            let slot = Slot::source(&source.id);
            let automatic = usual(&source);
            let places = std::array::from_fn(|place| match store.get(&slot.key(OUTSIDE_SENSOR_KEYS[place])).unwrap_or("") {
                "" => automatic[place].map_or(NO_SENSOR.to_string(), |item| source.sensor_key(item)),
                key => key.to_string(),
            });
            Shown {
                icon: store.flag(&slot.show_key(), false),
                popup: store.flag(&popup_key(&source.id), true),
                traffic: automatic.iter().all(|item| item.is_some_and(|item| item.kind == Kind::Traffic)),
                automatic: automatic.map(|item| item.map(|item| item.name.clone())),
                places,
                id: source.id,
                name: source.name,
                protocol: source.protocol,
                on: source.on,
            }
        })
        .collect()
}

/// Os dois sensores que uma fonte mostra sem a pessoa escolher: num aparelho da rede com tráfego, o
/// que recebe e o que envia; no clima, a temperatura primeiro; no resto, os primeiros do cadastro.
fn usual(source: &Source) -> [Option<&Item>; 2] {
    let mut items: Vec<&Item> = source.items.iter().filter(|item| item.kind.measurable()).collect();
    let first = match source.protocol {
        Protocol::Snmp if items.iter().filter(|item| item.kind == Kind::Traffic).count() > 1 => Kind::Traffic,
        _ => Kind::Temperature,
    };
    if source.protocol == Protocol::Weather || first == Kind::Traffic {
        // A ordenação mantém a do cadastro entre iguais.
        items.sort_by_key(|item| item.kind != first);
    }
    [items.first().copied(), items.get(1).copied()]
}

// --- As threads ----------------------------------------------------------------------------------

/// O que se sabe de uma fonte agora.
#[derive(Default, Clone)]
struct State {
    id: String,
    list: Vec<Found>,
    /// A última vez que ela respondeu (no MQTT, a última vez que se viu a conexão viva), e a hora.
    good: Option<Instant>,
    at: i64,
    trouble: String,
    /// De quem são os dados, quando há mais de um que pode responder.
    note: String,
}

struct Worker {
    source: Arc<Source>,
    stop: Arc<AtomicBool>,
    thread: std::thread::Thread,
}

static STATES: Mutex<Vec<State>> = Mutex::new(Vec::new());
static WORKERS: Mutex<Vec<Worker>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Põe em dia as threads: as fontes que não mudaram seguem como estão.
pub fn apply(sources: Vec<Source>) {
    let mut workers = lock(&WORKERS);
    let mut before = std::mem::take(&mut *workers);
    for source in sources.into_iter().filter(|source| source.on) {
        if let Some(at) = before.iter().position(|worker| *worker.source == source) {
            workers.push(before.swap_remove(at));
            continue;
        }
        let (source, stop) = (Arc::new(source), Arc::new(AtomicBool::new(false)));
        let handle = std::thread::spawn({
            let (source, stop) = (source.clone(), stop.clone());
            move || work(&source, &stop)
        });
        workers.push(Worker { source, stop, thread: handle.thread().clone() });
    }
    let mut states = lock(&STATES);
    for worker in before {
        worker.stop.store(true, Ordering::Relaxed);
        worker.thread.unpark();
    }
    // O que já foi lido de uma fonte só editada continua valendo até a próxima leitura.
    states.retain(|state| workers.iter().any(|worker| worker.source.id == state.id));
}

/// Lê tudo de novo já.
pub fn hurry() {
    lock(&WORKERS).iter().for_each(|worker| worker.thread.unpark());
}

/// Muda o que se sabe de uma fonte, se a thread dela ainda vale.
fn note(source: &Source, stop: &AtomicBool, change: impl FnOnce(&mut State)) {
    let mut states = lock(&STATES);
    if stop.load(Ordering::Relaxed) {
        return;
    }
    let at = states.iter().position(|state| state.id == source.id).unwrap_or_else(|| {
        states.push(State { id: source.id.clone(), ..Default::default() });
        states.len() - 1
    });
    change(&mut states[at]);
}

fn work(source: &Source, stop: &AtomicBool) {
    let stopped = || stop.load(Ordering::Relaxed);
    let mut failures = 0u32;
    let mut session: Option<snmp::Session> = None;
    while !stopped() {
        let result = match source.protocol {
            Protocol::Mqtt => attend(source, stop),
            _ => ask(source, &mut session).map(|(list, note_)| {
                note(source, stop, |state| {
                    (state.list, state.note, state.trouble) = (list, note_, String::new());
                    (state.good, state.at) = (Some(Instant::now()), crate::metrics::filetime_now());
                })
            }),
        };
        let wait = match result {
            Ok(()) => {
                failures = 0;
                source.pace()
            }
            Err(trouble) => {
                note(source, stop, |state| state.trouble = trouble);
                session = None;
                failures = (failures + 1).min(8);
                // Quem não responde é procurado de novo, cada vez com mais calma.
                Duration::from_secs(10u64 << failures).min(source.pace().max(Duration::from_secs(60)))
            }
        };
        if !stopped() {
            std::thread::park_timeout(wait);
        }
    }
}

/// Uma leitura de quem responde quando perguntado: os dados e de quem são.
fn ask(source: &Source, session: &mut Option<snmp::Session>) -> Result<(Vec<Found>, String), String> {
    let mut places: Vec<&str> = source.items.iter().map(|item| if source.protocol == Protocol::Web { item.inside.as_str() } else { item.place.as_str() }).collect();
    places.dedup();
    if places.is_empty() {
        return Err(NOTHING.to_string());
    }
    match source.protocol {
        Protocol::Weather => weather::read(source, &places).map(|(list, service)| (list, weather::SERVICES[service].note.to_string())),
        Protocol::Snmp => {
            let session = match session {
                Some(session) => session,
                None => session.insert(snmp::Session::open(&source.address, &source.secret, source.mode == OLD_SNMP)?),
            };
            Ok((snmp::read(session, &places)?, String::new()))
        }
        Protocol::Web => Ok((web::read(source, &places)?, String::new())),
        Protocol::Mqtt => Ok(Default::default()),
    }
}

const NOTHING: &str = "nenhum sensor escolhido nesta fonte";

/// Fica na linha com um servidor MQTT até a conexão cair ou a fonte ser desligada.
fn attend(source: &Source, stop: &AtomicBool) -> Result<(), String> {
    let mut topics: Vec<&str> = source.items.iter().map(|item| item.place.as_str()).filter(|topic| plain_topic(topic)).collect();
    topics.sort_unstable();
    topics.dedup();
    if topics.is_empty() {
        return Err(NOTHING.to_string());
    }
    let mut client = mqtt::Client::open(source)?;
    let refused = client.subscribe(&topics)?;
    if refused.len() == topics.len() {
        return Err("o servidor não deixa este usuário ler os tópicos escolhidos".to_string());
    }
    note(source, stop, |state| state.trouble = String::new());
    while !stop.load(Ordering::Relaxed) {
        let messages = client.turn()?;
        note(source, stop, |state| {
            state.good = Some(Instant::now());
            for message in messages {
                state.at = crate::metrics::filetime_now();
                for item in source.items.iter().filter(|item| item.place == message.topic) {
                    // Uma mensagem sem este dado (há aparelhos que alternam) não apaga o anterior.
                    let Some(raw) = mqtt::value(&message.payload, &item.inside) else { continue };
                    match state.list.iter_mut().find(|known| item.is(known)) {
                        Some(known) => known.raw = raw,
                        None => state.list.push(Found { inside: item.inside.clone(), ..found(&item.place, &item.name, item.kind, raw, "") }),
                    }
                }
            }
        });
    }
    Ok(())
}

/// O "Procurar" da caixa: tudo o que a fonte tem para mostrar. Demora: é para outra thread.
pub fn discover(source: &Source) -> Result<Vec<Found>, String> {
    match source.protocol {
        Protocol::Weather => weather::read(source, &[]).map(|(list, _)| list),
        Protocol::Snmp => snmp::read(&mut snmp::Session::open(&source.address, &source.secret, source.mode == OLD_SNMP)?, &[]),
        Protocol::Mqtt => mqtt::listen(source, 6),
        Protocol::Web => web::read(source, &[]),
    }
}

// --- O que os outros veem ------------------------------------------------------------------------

/// Por quanto tempo vale o que uma fonte disse por último.
fn lasts(source: &Source) -> Duration {
    match source.protocol {
        // A conexão dá sinal a cada volta: calada por mais que isto, caiu.
        Protocol::Mqtt => Duration::from_secs(90),
        _ => source.pace() * 3 + Duration::from_secs(20),
    }
}

/// O nome da linha que diz como vai a fonte.
const STATUS: &str = "Situação";
const ANSWERING: &str = "Respondendo";

fn device(source: &Source, state: Option<&State>) -> Device {
    let fresh = state.filter(|state| state.good.is_some_and(|at| at.elapsed() <= lasts(source)));
    let trouble = state.map_or("", |state| state.trouble.as_str());
    let mut readings: Vec<Reading> = source
        .items
        .iter()
        .map(|item| match fresh.and_then(|state| state.list.iter().find(|found| item.is(found))) {
            Some(found) => item.reading(&found.raw, &found.detail),
            None => {
                let why = match (state, source.protocol) {
                    _ if !trouble.is_empty() => trouble,
                    (Some(_), Protocol::Mqtt) => "esperando a primeira mensagem deste tópico",
                    (Some(state), _) if state.good.is_some() => "a fonte respondeu, mas sem este dado",
                    _ => "esperando a primeira resposta",
                };
                words(&item.name, item.kind, NOT_REPORTED, why)
            }
        })
        .collect();
    let seen = state.filter(|state| state.at != 0).map(|state| crate::process::local_time(state.at));
    let mut detail: Vec<String> = Vec::new();
    detail.extend(Some(trouble).filter(|trouble| !trouble.is_empty()).map(str::to_string));
    detail.extend(seen.map(|at| format!("última leitura: {at}")));
    detail.extend(state.map(|state| state.note.clone()).filter(|note| !note.is_empty()));
    let status = if !trouble.is_empty() { "Com problema" } else if fresh.is_some() { ANSWERING } else { "Esperando" };
    readings.push(words(STATUS, Kind::Device, status, detail.join(" · ")));
    Device::plain(source.device_key(), &source.name, &source.name, Class::Outside, readings)
}

/// As fontes como dispositivos da página Sensores; o coletor as pede a cada tique.
pub fn devices() -> Vec<Device> {
    let workers = lock(&WORKERS);
    let states = lock(&STATES);
    workers.iter().map(|worker| device(&worker.source, states.iter().find(|state| state.id == worker.source.id))).collect()
}

/// Como vai uma fonte, para a caixa: o estado e o porquê.
pub fn status(source: &Source) -> (String, String) {
    if !source.on {
        return ("Desligada".to_string(), String::new());
    }
    let states = lock(&STATES);
    let device = device(source, states.iter().find(|state| state.id == source.id));
    let Some(Reading { value: crate::sensors::Value::Text(status), detail, .. }) = device.readings.into_iter().last() else { return Default::default() };
    (status, detail)
}

/// O céu de uma fonte de clima, e se lá é dia.
pub fn sky(id: &str) -> Option<(weather::Sky, bool)> {
    of_weather(id, |list| {
        let raw = |place: &str| list.iter().find(|found| found.place == place).map(|found| &found.raw);
        let Raw::Text(name) = raw("now:sky")? else { return None };
        Some((weather::sky_of(name)?, raw("now:day") != Some(&Raw::Switch(false))))
    })
}

/// O nome do céu dela ("Nublado"), para a dica, o popup e a barra de status.
pub fn sky_name(id: &str) -> Option<String> {
    of_weather(id, |list| match &list.iter().find(|found| found.place == "now:sky")?.raw {
        Raw::Text(name) => Some(name.clone()),
        _ => None,
    })
}

/// O que uma fonte de clima disse por último, se ainda vale.
fn of_weather<T>(id: &str, look: impl FnOnce(&[Found]) -> Option<T>) -> Option<T> {
    let workers = lock(&WORKERS);
    let source = workers.iter().map(|worker| &worker.source).find(|source| source.id == id && source.protocol == Protocol::Weather)?;
    let states = lock(&STATES);
    look(&states.iter().find(|state| state.id == id && state.good.is_some_and(|at| at.elapsed() <= lasts(source)))?.list)
}

/// O que há com uma fonte que não está respondendo ("Esperando", "Com problema").
pub fn trouble(id: &str) -> Option<String> {
    let source = lock(&WORKERS).iter().map(|worker| worker.source.clone()).find(|source| source.id == id)?;
    Some(status(&source).0).filter(|status| status != ANSWERING)
}

/// Os sensores de uma fonte com leitura agora, na ordem do cadastro: "Umidade do ar: 63 %".
pub fn lines(board: &crate::sensors::Board, id: &str) -> Vec<String> {
    let workers = lock(&WORKERS);
    let Some(source) = workers.iter().map(|worker| &worker.source).find(|source| source.id == id) else { return Vec::new() };
    let line = |item: &Item| {
        let probe = board.find(&source.sensor_key(item))?;
        Some(format!("{}: {}", item.name, probe.kind.text(probe.now?)))
    };
    source.items.iter().filter_map(line).collect()
}

/// Este sensor é desta fonte?
pub fn belongs(source: &Source, key: &str) -> bool {
    key.strip_prefix(&source.device_key()).is_some_and(|rest| rest.starts_with('|'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valores_em_texto() {
        for (text, value) in [("21.5", 21.5), ("-3,5", -3.5), ("98%", 98.0), ("21,5 °C", 21.5), ("1e3", 1000.0), (" 7 ", 7.0), ("+4", 4.0), (".5", 0.5)] {
            assert_eq!(parse_raw(text), Raw::Number(value), "{text}");
        }
        for text in ["08:17", "2026-12-26", "1.2.3.4", "abc", "-", "", "12 de maio de 2026", "1,2,3", "inf", "NaN"] {
            assert!(matches!(parse_raw(text), Raw::Text(_)), "{text}");
        }
        assert_eq!((parse_raw("ON"), parse_raw("closed")), (Raw::Switch(true), Raw::Switch(false)));
        assert_eq!(clean(" a|b\tc\n d\0"), "a/b c d");
    }

    #[test]
    fn enderecos_e_portas() {
        assert_eq!(split_port("10.0.0.2", 161), Some(("10.0.0.2".into(), 161)));
        assert_eq!(split_port("casa.local:1884", 1883), Some(("casa.local".into(), 1884)));
        assert_eq!(split_port("[fe80::1]:99", 1), Some(("[fe80::1]".into(), 99)));
        assert_eq!(split_port("fe80::1", 161), Some(("fe80::1".into(), 161)));
        assert_eq!((split_port("a:x", 1), split_port("a:70000", 1)), (None, None));
        assert!(resolve("127.0.0.1", 5).is_ok() && resolve("", 5).is_err());
    }

    fn sample() -> Source {
        let item = |place: &str, inside: &str, name: &str, kind| Item { place: place.into(), inside: inside.into(), name: name.into(), kind, factor: 0.1, offset: -5.0 };
        Source { name: "Sala\t1".into(), address: "10.0.0.2".into(), user: "eu".into(), secret: "se=nha; \\ç".into(), mode: 2, every: 300, on: false, items: vec![item("a/b", "", "Temperatura", Kind::Temperature), item("", "x.y", "Umidade", Kind::Humidity)], ..Source::new(Protocol::Mqtt) }
    }

    #[test]
    fn gravar_e_ler() {
        let source = sample();
        assert!(!source.write().contains("nha"), "a senha não vai às claras para o arquivo");
        let items = source.items.iter().map(|item| read_item(write_item(item).trim()).unwrap()).collect();
        assert_eq!(Source::read(&source.id, source.write().trim(), items), Some(Source { name: "Sala 1".into(), ..source.clone() }));
        assert_eq!((unseal("zz"), unseal("00ff"), unseal("é1"), seal("")), (String::new(), String::new(), String::new(), String::new()));
        assert!(Source::read("x", "outro\t1", Vec::new()).is_none() && read_item("").is_none() && read_item("number\t").is_none());
        for (index, (kind, word, _)) in KINDS.iter().enumerate() {
            assert!(!KINDS[..index].iter().any(|(known, other, _)| known == kind || other == word));
        }
    }

    #[test]
    fn a_conta_da_pessoa() {
        let mut item = sample().items.remove(0);
        assert_eq!(item.reading(&Raw::Number(315.0), "").value, crate::sensors::Value::Number(26.5));
        assert_eq!(item.reading(&Raw::Text("falha".into()), "").value, crate::sensors::Value::Text("falha".into()));
        (item.kind, item.factor, item.offset) = (Kind::Switch, 1.0, 0.0);
        assert_eq!((item.reading(&Raw::Number(3.0), "").value, item.reading(&Raw::Switch(false), "").value), (crate::sensors::Value::Number(1.0), crate::sensors::Value::Number(0.0)));
        assert_eq!((guess("sala.temperature", &Raw::Number(1.0)), guess("a.b", &Raw::Number(1.0)), guess("temp", &Raw::Switch(true))), (Kind::Temperature, Kind::Plain, Kind::Switch));
    }

    #[test]
    fn trocar_o_nome_leva_as_escolhas() {
        let before = sample();
        let mut after = before.clone();
        (after.items[0].name, after.items[1].name) = ("Umidade".into(), "Temperatura + A".into());
        after.items[0].kind = Kind::Humidity;
        after.items[1].kind = Kind::Temperature;
        let list = renames(&[before.clone()], &[after.clone()]);
        assert_eq!(list.len(), 2);
        let [(old_a, new_a), (old_b, new_b)] = [0, 1].map(|at| (before.sensor_key(&before.items[at]), after.sensor_key(&after.items[at])));
        let mut store = Store::default();
        store.set("tray.outside.first", &old_a);
        store.set("popup.sensors", format!("cpu|x\t{old_b}\t{old_a}"));
        store.set("perf.graphs", format!("*cpu+{}", crate::perf::escape(&format!("sensor:celsius:{old_a}"))));
        store.set(&crate::sensors::rule_key(&old_a), "regra");
        rename(&mut store, &list);
        assert_eq!(store.get("tray.outside.first"), Some(new_a.as_str()));
        assert_eq!(store.get("popup.sensors"), Some(format!("cpu|x\t{new_b}\t{new_a}").as_str()));
        assert_eq!(store.get("perf.graphs"), Some(format!("*cpu+{}", crate::perf::escape(&format!("sensor:percent:{new_a}"))).as_str()));
        assert_eq!((store.get(&crate::sensors::rule_key(&old_a)), store.get(&crate::sensors::rule_key(&new_a))), (None, Some("regra")));
        assert!(renames(&[before.clone()], &[before]).is_empty());
    }

    #[test]
    fn a_fonte_como_dispositivo() {
        let source = Source { items: vec![Item { factor: 1.0, offset: 0.0, ..sample().items.remove(0) }], ..sample() };
        let waiting = device(&source, None);
        assert_eq!(waiting.readings[0].value, crate::sensors::Value::Text(NOT_REPORTED.into()));
        let mut state = State { id: source.id.clone(), list: vec![found("a/b", "x", Kind::Plain, Raw::Number(21.0), "")], good: Some(Instant::now()), ..Default::default() };
        assert_eq!(device(&source, Some(&state)).readings[0].value, crate::sensors::Value::Number(21.0));
        // Velha demais, a leitura não passa por atual.
        state.good = Instant::now().checked_sub(Duration::from_secs(91));
        state.trouble = NO_ANSWER.into();
        if state.good.is_some() {
            let old = device(&source, Some(&state));
            assert_eq!((old.readings[0].detail.as_str(), &old.readings[1].value), (NO_ANSWER, &crate::sensors::Value::Text("Com problema".into())));
        }
    }

    /// O que cada fonte mostra sem ninguém escolher.
    #[test]
    fn automaticos() {
        let item = |name: &str, kind| Item { place: name.into(), inside: String::new(), name: name.into(), kind, factor: 1.0, offset: 0.0 };
        let of = |protocol, items: &[(&str, Kind)]| Source { items: items.iter().map(|(name, kind)| item(name, *kind)).collect(), ..Source::new(protocol) };
        let names = |source: &Source| usual(source).map(|item| item.map_or("-".to_string(), |item| item.name.clone()));
        let router = [("Uso", Kind::Percent), ("eth0, ligada", Kind::Switch), ("eth0, recebendo", Kind::Traffic), ("eth0, enviando", Kind::Traffic)];
        assert_eq!(names(&of(Protocol::Snmp, &router)), ["eth0, recebendo", "eth0, enviando"]);
        assert_eq!(names(&of(Protocol::Snmp, &router[..3])), ["Uso", "eth0, ligada"]);
        assert_eq!(names(&of(Protocol::Weather, &[("Céu", Kind::State), ("Umidade", Kind::Humidity), ("Temperatura", Kind::Temperature)])), ["Temperatura", "Umidade"]);
        assert_eq!(names(&of(Protocol::Mqtt, &[("Porta", Kind::State), ("Umidade", Kind::Humidity)])), ["Umidade", "-"]);
        // E o que fica gravado para os que mostram.
        let source = Source { name: "Roteador".into(), ..of(Protocol::Snmp, &router) };
        let mut store = Store::default();
        write(&mut store, &[source.clone()]);
        let [one] = &shown(&store)[..] else { panic!() };
        assert!(one.traffic && one.popup && one.on && !one.icon && one.places == [source.sensor_key(&source.items[2]), source.sensor_key(&source.items[3])]);
        store.set(&crate::trayicons::Slot::source(&source.id).key(crate::trayicons::OUTSIDE_SENSOR_KEYS[1]), crate::trayicons::NO_SENSOR);
        assert_eq!(shown(&store)[0].places[1], crate::trayicons::NO_SENSOR);
    }

    /// Da conexão ao sensor, com um servidor web de mentira.
    #[test]
    fn da_fonte_ao_sensor() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for client in server.incoming().take(3) {
                let mut client = client.unwrap();
                let _ = client.read(&mut [0u8; 2048]);
                let _ = client.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 10\r\n\r\n{\"t\": 215}");
            }
        });
        let item = Item { place: String::new(), inside: "t".into(), name: "Estufa".into(), kind: Kind::Temperature, factor: 0.1, offset: 0.0 };
        let source = Source { name: "Teste".into(), address, items: vec![item], ..Source::new(Protocol::Web) };
        assert_eq!(discover(&source).unwrap()[0].inside, "t");
        apply(vec![source.clone()]);
        let start = Instant::now();
        let value = loop {
            let list = devices();
            let device = list.iter().find(|device| device.key == source.device_key()).unwrap();
            if let crate::sensors::Value::Number(value) = device.readings[0].value {
                break value;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{:?}", device.readings);
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(value, 21.5);
        apply(Vec::new());
        assert!(devices().is_empty() && lock(&WORKERS).is_empty());
    }
}
