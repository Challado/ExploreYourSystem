//! Sensores externos: o que não vem do computador, e a pessoa quer ver junto dele. O tempo lá
//! fora (`weather`), aparelhos da rede (`snmp`), a casa inteligente (`mqtt`) e qualquer endereço
//! que responda com um número (`web`). Nada disto existe até a pessoa cadastrar uma fonte.
//!
//! Cada fonte tem uma linha de execução, que só pergunta e escuta: nenhuma muda nada em lugar
//! nenhum. O que elas leem fica em `STATES`; os sensores o pegam dali a cada tique (`devices`).
//! Números em milésimos, inteiros: um 486 pode não ter ponto flutuante. Só a linha de execução da
//! janela traduz: as outras guardam o texto em português e os lugares dele.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::cell::Shared;
use crate::config::Config;
use crate::limits::Unit;
use crate::text::*;
use crate::win::*;

mod mqtt;
mod snmp;
pub mod weather;
mod web;
mod wire;

pub use mqtt::plain_topic;
pub use snmp::parse_oid;

// --- O que se diz quando não dá certo ---------------------------------------------------------

/// O porquê, em português, e o que vai no lugar dele.
pub type Trouble = (&'static str, String);

pub fn say(text: &'static str) -> Trouble {
    (text, String::new())
}

pub const NO_ANSWER: &str = "não respondeu a tempo";
const NOT_FOUND: &str = "este endereço não foi encontrado na rede";
const REFUSED: &str = "o usuário, a senha ou a chave não foram aceitos";
const CLOSED: &str = "a conexão foi fechada pelo outro lado";

/// Um nome que veio de fora, para caber numa linha e na chave de um sensor.
pub fn clean(text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else if c == '|' { '/' } else { c }).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect()
}

/// O nome de um sensor que o programa conhece leva atrás o que vai em cada lugar: "Máxima de
/// {0}|hoje". Assim ele se traduz inteiro; o que a pessoa escreve não tem "|".
pub fn shown(name: &str) -> String {
    let mut parts = name.split('|');
    let whole = parts.next().unwrap_or("");
    let values: Vec<String> = parts.map(tr).collect();
    fill(whole, &values.iter().map(String::as_str).collect::<Vec<_>>())
}

/// O mesmo, em português: é o que vai na chave.
fn plain(name: &str) -> String {
    let mut parts = name.split('|');
    let whole = parts.next().unwrap_or("").to_string();
    parts.enumerate().fold(whole, |out, (i, value)| out.replace(&format!("{{{i}}}"), value))
}

// --- Números --------------------------------------------------------------------------------------

/// Um número escrito à moda dos programas ("-3.5", "1e3"), vezes dez elevado a `places`; o que
/// passa disso é cortado, e o que não cabe fica no maior que cabe.
pub fn decimal(text: &str, places: i32) -> Option<i64> {
    const MOST: i64 = i64::MAX / 1000;
    let (minus, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (digits, power) = match rest.split_once(['e', 'E']) {
        Some((digits, power)) => (digits, power.strip_prefix('+').unwrap_or(power).parse::<i16>().ok()? as i32),
        None => (rest, 0),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.len() + part.len() == 0 || !whole.bytes().chain(part.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut value: i64 = 0;
    // Quantos algarismos entram: os inteiros, mais as casas pedidas, mais o expoente.
    let count = whole.len() as i32 + places + power;
    let mut left = whole.bytes().chain(part.bytes());
    for _ in 0..count.min(400) {
        value = value.saturating_mul(10).saturating_add(left.next().map_or(0, |b| (b - b'0') as i64)).min(MOST);
    }
    Some(if minus { -value } else { value })
}

pub fn milli(text: &str) -> Option<i64> {
    decimal(text, 3)
}

/// O número de volta em texto, sem zeros à toa: `value` tem `places` casas.
pub fn write_decimal(value: i64, places: usize) -> String {
    let digits = format!("{:0width$}", value.unsigned_abs(), width = places + 1);
    let (whole, part) = digits.split_at(digits.len() - places);
    let part = part.trim_end_matches('0');
    format!("{}{whole}{}{part}", if value < 0 { "-" } else { "" }, if part.is_empty() { "" } else { "." })
}

/// Milésimos com `places` casas, arredondados e no formato da região.
fn fixed(value: i64, places: u32) -> String {
    let step = 10u64.pow(3 - places.min(3));
    let value_abs = (value.unsigned_abs() + step / 2) / step;
    let one = 10u64.pow(places.min(3));
    let minus = if value < 0 && value_abs > 0 { "-" } else { "" };
    let whole = thousands(value_abs / one);
    if places == 0 { format!("{minus}{whole}") } else { format!("{minus}{whole}{}{:0width$}", region(0xE, ","), value_abs % one, width = places as usize) }
}

/// Só as casas que dizem algo: 21, 21,5 ou 0,125.
fn short(value: i64) -> String {
    let places = if value.abs() >= 100_000 { 1 } else if value.abs() >= 1000 { 2 } else { 3 };
    let places = (0..places).find(|places| value % 10i64.pow(3 - places) == 0).unwrap_or(places);
    fixed(value, places)
}

// --- O que se lê --------------------------------------------------------------------------------

/// O que um sensor mede.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Plain,
    Temperature,
    Humidity,
    Pressure,
    Percent,
    Share,
    Life,
    Signal,
    Power,
    Energy,
    Voltage,
    Current,
    Switch,
    State,
    Wind,
    Rain,
    Angle,
    Light,
    Dust,
    Gas,
    Noise,
    Distance,
    Weight,
    Volume,
    Flow,
    Fan,
    Clock,
    Traffic,
    Rate,
    Data,
    Time,
    Span,
    Activity,
    Count,
}

/// Os tipos que a pessoa pode dar a um sensor, a palavra que se grava, o nome e a unidade em que o
/// número tem de estar (depois da conta dela).
pub const KINDS: [(Kind, &str, &str, &str); 34] = [
    (Kind::Plain, "number", "Número", ""),
    (Kind::Temperature, "temperature", "Temperatura", "°C"),
    (Kind::Humidity, "humidity", "Umidade", "%"),
    (Kind::Pressure, "pressure", "Pressão", "hPa"),
    (Kind::Percent, "percent", "Uso", "%"),
    (Kind::Share, "share", "Porcentagem", "%"),
    (Kind::Life, "life", "Vida útil", "%"),
    (Kind::Signal, "signal", "Sinal", "%"),
    (Kind::Power, "power", "Consumo", "W"),
    (Kind::Energy, "energy", "Energia", "Wh"),
    (Kind::Voltage, "voltage", "Tensão", "V"),
    (Kind::Current, "current", "Corrente", "A"),
    (Kind::Switch, "switch", "Liga e desliga", "0/1"),
    (Kind::State, "text", "Estado", "abc"),
    (Kind::Wind, "wind", "Vento", "km/h"),
    (Kind::Rain, "rain", "Chuva", "mm"),
    (Kind::Angle, "angle", "Direção", "°"),
    (Kind::Light, "light", "Luminosidade", "lx"),
    (Kind::Dust, "dust", "Partículas", "µg/m³"),
    (Kind::Gas, "gas", "Gás", "ppm"),
    (Kind::Noise, "noise", "Ruído", "dB"),
    (Kind::Distance, "distance", "Distância", "m"),
    (Kind::Weight, "weight", "Peso", "kg"),
    (Kind::Volume, "volume", "Volume", "L"),
    (Kind::Flow, "flow", "Vazão", "L/h"),
    (Kind::Fan, "fan", "Ventoinha", "RPM"),
    (Kind::Clock, "clock", "Frequência", "MHz"),
    (Kind::Traffic, "traffic", "Tráfego", "B/s"),
    (Kind::Rate, "rate", "Velocidade", "B/s"),
    (Kind::Data, "data", "Dados", "B"),
    (Kind::Time, "time", "Tempo", "ms"),
    (Kind::Span, "span", "Duração", "min"),
    (Kind::Activity, "activity", "Atividade", ""),
    (Kind::Count, "count", "Contagem", ""),
];

impl Kind {
    fn entry(self) -> &'static (Kind, &'static str, &'static str, &'static str) {
        KINDS.iter().find(|(kind, ..)| *kind == self).unwrap_or(&KINDS[0])
    }

    pub fn label(self) -> &'static str {
        self.entry().2
    }

    /// A unidade em que se escreve um limite: a mesma dos sensores do computador.
    pub fn unit(self) -> &'static str {
        match self {
            Kind::Voltage => "mV",
            Kind::Current => "mA",
            Kind::Switch => "",
            _ => self.entry().3,
        }
    }

    /// Os que o resto do programa já sabe mostrar, e o número na unidade dele.
    fn known(self, value: i64, bits: bool) -> Option<(i64, Unit)> {
        let whole = value / 1000;
        Some(match self {
            Kind::Fan => (whole, Unit::Rpm),
            Kind::Clock => (whole, Unit::Megahertz),
            Kind::Traffic => (whole, Unit::Traffic(bits)),
            Kind::Rate => (whole, Unit::Rate),
            Kind::Data => (whole >> 10, Unit::Kilobytes),
            Kind::Time => (value / 100, Unit::Wait),
            Kind::Span => (value.saturating_mul(60) / 1000, Unit::Seconds),
            Kind::Activity | Kind::Count => (whole, Unit::Count),
            _ => return None,
        })
    }

    pub fn text(self, value: i64) -> String {
        let with = |places: u32| format!("{} {}", fixed(value, places), self.entry().3);
        match self {
            Kind::Switch => tr(if value != 0 { "Ligado" } else { "Desligado" }),
            Kind::Plain => short(value),
            Kind::Distance if value.abs() >= 1_000_000 => format!("{} km", fixed(value / 1000, 1)),
            Kind::Distance | Kind::Weight | Kind::Volume => format!("{} {}", short(value), self.entry().3),
            Kind::Angle => format!("{}°", fixed(value, 0)),
            Kind::Temperature if (value % 1000).abs() < 50 || (value % 1000).abs() >= 950 => with(0),
            Kind::Temperature | Kind::Rain | Kind::Noise | Kind::Power | Kind::Flow => with(1),
            Kind::Energy if value >= 999_950 => format!("{} kWh", fixed(value / 1000, 2)),
            Kind::Energy => with(1),
            Kind::Voltage => with(3),
            Kind::Current => with(2),
            _ => with(0),
        }
    }

    /// O valor em até quatro letras, para o ícone da bandeja.
    pub fn digits(self, value: i64) -> String {
        let small = |suffix: &str| if value.abs() < 9950 { format!("{}{suffix}", fixed(value, 1)) } else { format!("{}{suffix}", fixed(value, 0)) };
        match self {
            Kind::Switch => if value != 0 { "ON" } else { "OFF" }.to_string(),
            Kind::Power => small("W"),
            Kind::Current => small("A"),
            Kind::Voltage | Kind::Energy | Kind::Plain | Kind::Rain | Kind::Dust | Kind::Gas | Kind::Distance | Kind::Weight | Kind::Volume | Kind::Light if value.abs() >= 1_000_000 => format!("{}k", (value + 500_000) / 1_000_000),
            Kind::Voltage | Kind::Energy | Kind::Plain | Kind::Rain | Kind::Distance | Kind::Weight | Kind::Volume => small(""),
            _ => fixed(value, 0).replace(&region(0xF, "."), ""),
        }
    }

    pub fn measurable(self) -> bool {
        self != Kind::State
    }

    /// Vai de 0 a 100?
    pub fn percent(self) -> bool {
        matches!(self, Kind::Percent | Kind::Share | Kind::Signal | Kind::Humidity | Kind::Life)
    }
}

/// O valor como chegou; o número, em milésimos.
#[derive(Clone, PartialEq, Debug)]
pub enum Raw {
    Number(i64),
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
    if text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.')) {
        if let Some(value) = milli(text) {
            return Raw::Number(value);
        }
        let end = text.find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | ','))).unwrap_or(text.len());
        let (value, unit) = text.split_at(end);
        // "21,5 °C" é um número; "08:17", "2026-12-26" e "1.2.3.4", não.
        let value = if value.matches(',').count() == 1 && !value.contains('.') { value.replace(',', ".") } else { value.to_string() };
        if unit.chars().count() <= 8 && !unit.starts_with(':') && !unit.chars().any(|c| c.is_ascii_digit()) && let Some(value) = milli(&value) {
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
    /// Um detalhe, e o que vai nos lugares dele.
    detail: (&'static str, [String; 2]),
}

fn found(place: impl Into<String>, name: impl Into<String>, kind: Kind, raw: Raw) -> Found {
    Found { place: place.into(), inside: String::new(), name: name.into(), kind, raw, detail: Default::default() }
}

impl Found {
    fn noted(self, text: &'static str, values: [String; 2]) -> Self {
        Self { detail: (text, values), ..self }
    }

    fn detail(&self) -> String {
        let (text, [first, second]) = &self.detail;
        if text.is_empty() { String::new() } else { fill(text, &[first, second]) }
    }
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
    let last = path.rsplit(['.', '/']).next().unwrap_or(path).to_ascii_lowercase();
    NAMES.iter().find(|(name, _)| last.contains(name)).map_or(Kind::Plain, |(_, kind)| *kind)
}

// --- O que a pessoa cadastra ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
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

/// Um número igual ao de antes: a conta que não muda nada.
pub const SAME: i64 = 1_000_000;

/// Um sensor escolhido numa fonte.
#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub place: String,
    pub inside: String,
    pub name: String,
    pub kind: Kind,
    /// O número lido vezes `factor` (em milionésimos), mais `offset` (em milésimos).
    pub factor: i64,
    pub offset: i64,
}

/// O que se mostra de um sensor: um número na unidade dele, ou palavras.
#[derive(Clone, PartialEq, Debug)]
pub enum Shown {
    Number(i64, Unit),
    Words(String),
}

impl Shown {
    pub fn text(&self) -> String {
        match self {
            Shown::Number(value, unit) => unit.text(*value),
            Shown::Words(text) => text.clone(),
        }
    }
}

impl Item {
    pub fn from(found: &Found) -> Self {
        Self { place: found.place.clone(), inside: found.inside.clone(), name: found.name.clone(), kind: found.kind, factor: SAME, offset: 0 }
    }

    fn is(&self, found: &Found) -> bool {
        self.place == found.place && self.inside == found.inside
    }

    /// O número com a conta da pessoa, sem estourar.
    fn counted(&self, value: i64) -> i64 {
        let value = value.checked_mul(self.factor).map_or_else(|| (value / 1000).saturating_mul(self.factor / 1000), |all| all / SAME);
        value.saturating_add(self.offset)
    }

    /// O valor já na unidade do tipo escolhido.
    pub fn show(&self, raw: &Raw, bits: bool) -> Shown {
        let number = |value: i64| {
            let (value, unit) = self.kind.known(value, bits).unwrap_or((value, Unit::Outside(self.kind)));
            Shown::Number(value, unit)
        };
        match (raw, self.kind) {
            (Raw::Number(value), Kind::State) => Shown::Words(short(*value)),
            (Raw::Number(value), Kind::Switch) => number(if self.counted(*value) != 0 { 1000 } else { 0 }),
            (Raw::Number(value), _) => number(self.counted(*value)),
            (Raw::Switch(on), Kind::State) => Shown::Words(Kind::Switch.text(*on as i64)),
            (Raw::Switch(on), _) => number(*on as i64 * 1000),
            (Raw::Text(value), _) => Shown::Words(tr(value)),
        }
    }
}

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
    /// No clima, a posição do lugar ("-23.55;-46.64").
    pub place: String,
    pub user: String,
    /// A senha, a chave de acesso ou, no SNMP, a comunidade.
    pub secret: String,
    /// A versão do SNMP ou, no clima, o serviço (0 = o automático).
    pub mode: u8,
    /// De quantos em quantos segundos se lê. O MQTT não pergunta: recebe na hora.
    pub every: u32,
    pub items: Vec<Item>,
}

/// O que se oferece no intervalo, em segundos.
pub const PACES: [(&str, u32); 8] = [("5 segundos", 5), ("10 segundos", 10), ("30 segundos", 30), ("1 minuto", 60), ("5 minutos", 300), ("15 minutos", 900), ("30 minutos", 1800), ("1 hora", 3600)];
/// Os serviços de clima são de graça e mudam a cada quinze minutos: menos que isto é abuso.
pub const LEAST_WEATHER: u32 = 900;

const PREFIX: &str = "outside.";
const LIST: &str = "outside.list";
/// O começo do grupo de uma fonte, na página Sensores.
pub const GROUP: &str = "outside:";

/// Um número que não se repete tão cedo.
fn draw_id() -> String {
    let time = present() / 10_000;
    format!("{:08x}", (time as u32).rotate_left(11) ^ unsafe { GetTickCount() })
}

impl Source {
    pub fn new(protocol: Protocol) -> Self {
        let every = match protocol {
            Protocol::Weather => LEAST_WEATHER,
            Protocol::Web => 60,
            _ => 30,
        };
        Self { id: draw_id(), protocol, on: true, name: String::new(), address: String::new(), place: String::new(), user: String::new(), secret: String::new(), mode: 0, every, items: Vec::new() }
    }

    pub fn group(&self) -> String {
        format!("{GROUP}{}", self.id)
    }

    /// A chave de um sensor desta fonte, como na página Sensores.
    pub fn key(&self, item: &Item) -> String {
        format!("{}|{}", self.group(), plain(&item.name))
    }

    /// Em segundos.
    fn pace(&self) -> u32 {
        self.every.max(if self.protocol == Protocol::Weather { LEAST_WEATHER } else { 5 }).min(86400)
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

/// Este Windows sabe guardar uma senha cifrada? Só do 2000 em diante.
pub fn seals() -> bool {
    protect(b"a", true).is_some()
}

/// Guarda uma senha cifrada pelo Windows para este computador. Onde ele não sabe, ela vai como
/// está (a caixa avisa), com um traço na frente.
fn seal(secret: &str) -> String {
    let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    match protect(secret.as_bytes(), true) {
        _ if secret.is_empty() => String::new(),
        Some(bytes) => hex(&bytes),
        None => format!("-{}", hex(secret.as_bytes())),
    }
}

fn unseal(text: &str) -> String {
    let (open, text) = text.strip_prefix('-').map_or((false, text), |rest| (true, rest));
    let bytes: Option<Vec<u8>> = (0..text.len() / 2).map(|i| u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    bytes.filter(|bytes| !bytes.is_empty()).and_then(|bytes| if open { Some(bytes) } else { protect(&bytes, false) }).and_then(|plain| String::from_utf8(plain).ok()).unwrap_or_default()
}

fn protect(data: &[u8], seal: bool) -> Option<Vec<u8>> {
    // DATA_BLOB: o tamanho e o endereço.
    let input = [data.len(), data.as_ptr() as usize];
    let mut output = [0usize; 2];
    unsafe {
        // Do computador, e não da conta, e sem nenhuma pergunta na tela.
        let done = if seal { CryptProtectData(input.as_ptr(), 0, 0, 0, 0, 1 | 4, output.as_mut_ptr()) } else { CryptUnprotectData(input.as_ptr(), 0, 0, 0, 0, 1, output.as_mut_ptr()) };
        if done == 0 || output[1] == 0 {
            return None;
        }
        let bytes = core::slice::from_raw_parts(output[1] as *const u8, output[0]).to_vec();
        LocalFree(output[1]);
        Some(bytes)
    }
}

/// As fontes gravadas.
pub fn load(config: &Config) -> Vec<Source> {
    let ids = config.get(LIST).unwrap_or("");
    ids.split_whitespace()
        .filter_map(|id| {
            let items = (0..).map_while(|index: usize| config.get(&format!("{PREFIX}{id}.{index}"))).filter_map(read_item).collect();
            Source::read(id, config.get(&format!("{PREFIX}{id}"))?, items)
        })
        .collect()
}

fn write_item(item: &Item) -> String {
    // O tipo vai na frente: um campo vazio na ponta se perderia no arquivo.
    fields(&[item.kind.entry().1, &item.name, &write_decimal(item.factor, 6), &write_decimal(item.offset, 3), &item.place, &item.inside])
}

fn read_item(text: &str) -> Option<Item> {
    let parts = split_fields(text);
    let part = |index: usize| parts.get(index).cloned().unwrap_or_default();
    let kind = KINDS.iter().find(|(_, word, ..)| *word == part(0))?.0;
    // Aqui o "|" separa o que vai em cada lugar do nome.
    let name = part(1).split('|').map(clean).collect::<Vec<_>>().join("|");
    (!name.is_empty()).then(|| Item { place: part(4), inside: part(5), name, kind, factor: decimal(&part(2), 6).unwrap_or(SAME), offset: milli(&part(3)).unwrap_or(0) })
}

/// A chave de antes e a de agora de cada sensor que só mudou de nome: o que foi escolhido (ícone,
/// popup, gráfico, limite) tem de ir junto.
fn renames(before: &[Source], after: &[Source]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for source in after {
        let Some(old) = before.iter().find(|old| old.id == source.id) else { continue };
        for item in &source.items {
            let same = |known: &&Item| known.place == item.place && known.inside == item.inside;
            // O mesmo dado escolhido duas vezes não diz qual é qual.
            if source.items.iter().filter(same).count() == 1 && let Some(known) = old.items.iter().find(same).filter(|known| known.name != item.name) {
                out.push((old.key(known), source.key(item)));
            }
        }
    }
    out
}

/// Troca as chaves em tudo o que está gravado: de uma vez só, para que "A" que vira "B" e "B" que
/// vira "A" não se atropelem.
fn rename(config: &mut Config, renames: &[(String, String)]) {
    let new_of = |key: &str| renames.iter().find(|(old, _)| old == key).map(|(_, new)| new.as_str());
    for name in crate::trayicons::keyed(config) {
        let list = config.get(&name).unwrap_or("").to_string();
        if !list.is_empty() {
            config.set(&name, list.split('\t').map(|key| new_of(key).unwrap_or(key)).collect::<Vec<_>>().join("\t"));
        }
    }
    let settings: Vec<(String, String)> = renames.iter().flat_map(|(old, new)| [(crate::limits::setting(old), crate::limits::setting(new)), (crate::sensors::chart_setting(old), crate::sensors::chart_setting(new))]).collect();
    let values: Vec<Option<String>> = settings.iter().map(|(old, _)| config.get(old).map(str::to_string)).collect();
    settings.iter().for_each(|(old, _)| config.remove(old));
    for ((_, new), value) in settings.iter().zip(values) {
        if let Some(value) = value {
            config.set(new, value);
        }
    }
}

/// Guarda as fontes nas opções (quem chama as grava) e as põe para trabalhar.
pub fn save(config: &mut Config, sources: Vec<Source>) {
    let moved = renames(&load(config), &sources);
    config.names(PREFIX).iter().for_each(|key| config.remove(key));
    if !sources.is_empty() {
        config.set(LIST, sources.iter().map(|source| source.id.as_str()).collect::<Vec<_>>().join(" "));
    }
    for source in &sources {
        config.set(&format!("{PREFIX}{}", source.id), source.write());
        for (index, item) in source.items.iter().enumerate() {
            config.set(&format!("{PREFIX}{}.{index}", source.id), write_item(item));
        }
    }
    rename(config, &moved);
    crate::trayicons::forget_sources(config, &sources.iter().map(|source| source.id.as_str()).collect::<Vec<_>>());
    apply(sources);
}

// --- As linhas de execução ------------------------------------------------------------------------

/// O que se sabe de uma fonte agora.
#[derive(Default, Clone)]
struct State {
    id: String,
    list: Vec<Found>,
    /// Quando ela respondeu por último (no MQTT, quando se viu a conexão viva), pelo relógio do
    /// Windows e pela hora do dia.
    good: Option<u32>,
    at: u64,
    trouble: Trouble,
    /// De quem são os dados, quando há mais de um que pode responder.
    note: &'static str,
}

struct Worker {
    source: Arc<Source>,
    stop: Arc<AtomicBool>,
    hurry: Arc<AtomicBool>,
}

static STATES: Shared<Vec<State>> = Shared::new(Vec::new());
static WORKERS: Shared<Vec<Worker>> = Shared::new(Vec::new());
/// Todas as cadastradas, consultadas ou não.
static SOURCES: Shared<Vec<Arc<Source>>> = Shared::new(Vec::new());

pub fn sources() -> Vec<Arc<Source>> {
    SOURCES.with(|sources| sources.clone())
}

/// Põe em dia as linhas de execução: as fontes que não mudaram seguem como estão.
pub fn apply(sources: Vec<Source>) {
    let sources: Vec<Arc<Source>> = sources.into_iter().map(Arc::new).collect();
    SOURCES.with(|known| *known = sources.clone());
    let kept = WORKERS.with(|workers| {
        let mut before = core::mem::take(workers);
        for source in sources.into_iter().filter(|source| source.on) {
            if let Some(at) = before.iter().position(|worker| worker.source == source) {
                workers.push(before.swap_remove(at));
                continue;
            }
            let worker = Worker { source, stop: Arc::new(AtomicBool::new(false)), hurry: Arc::new(AtomicBool::new(false)) };
            let work = Box::new((worker.source.clone(), worker.stop.clone(), worker.hurry.clone()));
            if run(move || self::work(&work.0, &work.1, &work.2)) {
                workers.push(worker);
            }
        }
        before.iter().for_each(|worker| worker.stop.store(true, Ordering::Relaxed));
        workers.iter().map(|worker| worker.source.id.clone()).collect::<Vec<_>>()
    });
    // O que já foi lido de uma fonte só editada continua valendo até a próxima leitura.
    STATES.with(|states| states.retain(|state| kept.contains(&state.id)));
}

/// Faz algo demorado fora da linha de execução da janela.
pub fn run<F: FnOnce() + 'static>(work: F) -> bool {
    unsafe extern "system" fn start<F: FnOnce()>(with: usize) -> u32 {
        let work = unsafe { Box::from_raw(with as *mut F) };
        work();
        0
    }
    let with = Box::into_raw(Box::new(work)) as usize;
    unsafe {
        // O 95 exige um lugar para o número da linha de execução.
        let thread = CreateThread(0, 0, start::<F>, with, 0, &mut 0);
        if thread == 0 {
            drop(Box::from_raw(with as *mut F));
            return false;
        }
        CloseHandle(thread);
    }
    true
}

/// Lê tudo de novo já.
pub fn hurry() {
    WORKERS.with(|workers| workers.iter().for_each(|worker| worker.hurry.store(true, Ordering::Relaxed)));
}

/// Muda o que se sabe de uma fonte, se a linha de execução dela ainda vale.
fn note(source: &Source, stop: &AtomicBool, change: impl FnOnce(&mut State)) {
    STATES.with(|states| {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let at = states.iter().position(|state| state.id == source.id).unwrap_or_else(|| {
            states.push(State { id: source.id.clone(), ..Default::default() });
            states.len() - 1
        });
        change(&mut states[at]);
    });
}

fn work(source: &Source, stop: &AtomicBool, hurry: &AtomicBool) {
    let stopped = || stop.load(Ordering::Relaxed);
    let mut failures = 0u32;
    let mut session: Option<snmp::Session> = None;
    while !stopped() {
        let result = wire::Library::start().and_then(|_library| match source.protocol {
            Protocol::Mqtt => attend(source, stop),
            _ => ask(source, &mut session).map(|(list, from)| {
                note(source, stop, |state| {
                    (state.list, state.note, state.trouble) = (list, from, Default::default());
                    (state.good, state.at) = (Some(unsafe { GetTickCount() }), present());
                })
            }),
        });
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
                (10u32 << failures).min(source.pace().max(60))
            }
        };
        for _ in 0..wait * 4 {
            if stopped() || hurry.swap(false, Ordering::Relaxed) {
                break;
            }
            unsafe { Sleep(250) };
        }
    }
}

const NOTHING: &str = "nenhum sensor escolhido nesta fonte";

/// Uma leitura de quem responde quando perguntado: os dados e de quem são.
fn ask(source: &Source, session: &mut Option<snmp::Session>) -> Result<(Vec<Found>, &'static str), Trouble> {
    let mut places: Vec<&str> = source.items.iter().map(|item| if source.protocol == Protocol::Web { item.inside.as_str() } else { item.place.as_str() }).collect();
    places.dedup();
    if places.is_empty() {
        return Err(say(NOTHING));
    }
    match source.protocol {
        Protocol::Weather => weather::read(source, &places).map(|(list, service)| (list, weather::SERVICES[service].note)),
        Protocol::Snmp => {
            let session = match session {
                Some(session) => session,
                None => session.insert(snmp::Session::open(&source.address, &source.secret, source.mode == OLD_SNMP)?),
            };
            Ok((snmp::read(session, &places)?, ""))
        }
        Protocol::Web => Ok((web::read(source, &places)?, "")),
        Protocol::Mqtt => Ok(Default::default()),
    }
}

/// Fica na linha com um servidor MQTT até a conexão cair ou a fonte ser desligada.
fn attend(source: &Source, stop: &AtomicBool) -> Result<(), Trouble> {
    let mut topics: Vec<&str> = source.items.iter().map(|item| item.place.as_str()).filter(|topic| plain_topic(topic)).collect();
    topics.sort_unstable();
    topics.dedup();
    if topics.is_empty() {
        return Err(say(NOTHING));
    }
    let mut client = mqtt::Client::open(source)?;
    let refused = client.subscribe(&topics)?;
    if refused.len() == topics.len() {
        return Err(say("o servidor não deixa este usuário ler os tópicos escolhidos"));
    }
    note(source, stop, |state| state.trouble = Default::default());
    while !stop.load(Ordering::Relaxed) {
        let messages = client.turn()?;
        note(source, stop, |state| {
            state.good = Some(unsafe { GetTickCount() });
            for message in messages {
                state.at = present();
                for item in source.items.iter().filter(|item| item.place == message.topic) {
                    // Uma mensagem sem este dado (há aparelhos que alternam) não apaga o anterior.
                    let Some(raw) = mqtt::value(&message.payload, &item.inside) else { continue };
                    match state.list.iter_mut().find(|known| item.is(known)) {
                        Some(known) => known.raw = raw,
                        None => state.list.push(Found { inside: item.inside.clone(), ..found(item.place.as_str(), item.name.as_str(), item.kind, raw) }),
                    }
                }
            }
        });
    }
    Ok(())
}

/// O "Procurar" da caixa: tudo o que a fonte tem para mostrar. Demora: é para outra linha de
/// execução.
pub fn discover(source: &Source) -> Result<Vec<Found>, Trouble> {
    let _library = wire::Library::start()?;
    match source.protocol {
        Protocol::Weather => weather::read(source, &[]).map(|(list, _)| list),
        Protocol::Snmp => snmp::read(&mut snmp::Session::open(&source.address, &source.secret, source.mode == OLD_SNMP)?, &[]),
        Protocol::Mqtt => mqtt::listen(source, 6),
        Protocol::Web => web::read(source, &[]),
    }
}

/// As cidades com este nome; também demora.
pub fn cities(name: &str, language: &str) -> Result<Vec<(String, String)>, Trouble> {
    let _library = wire::Library::start()?;
    weather::cities(name, language)
}

// --- O que os outros veem ------------------------------------------------------------------------

/// Por quanto tempo vale o que uma fonte disse por último, em milésimos de segundo.
fn lasts(source: &Source) -> u32 {
    match source.protocol {
        // A conexão dá sinal a cada volta: calada por mais que isto, caiu.
        Protocol::Mqtt => 90_000,
        _ => (source.pace() * 3 + 20) * 1000,
    }
}

/// Uma leitura para a página Sensores: a chave, o nome, o valor e o detalhe.
pub struct Line {
    pub key: String,
    pub name: String,
    pub value: Shown,
    pub detail: String,
}

/// Uma fonte como aparelho da página Sensores.
pub struct Device {
    pub group: String,
    pub name: String,
    pub lines: Vec<Line>,
}

fn device(source: &Source, state: Option<&State>, bits: bool) -> Device {
    let now = unsafe { GetTickCount() };
    let fresh = state.filter(|state| state.good.is_some_and(|at| now.wrapping_sub(at) <= lasts(source)));
    let trouble = state.filter(|state| !state.trouble.0.is_empty()).map(|state| fill(state.trouble.0, &[&state.trouble.1])).unwrap_or_default();
    let mut lines: Vec<Line> = source
        .items
        .iter()
        .map(|item| {
            let (value, detail) = match fresh.and_then(|state| state.list.iter().find(|found| item.is(found))) {
                Some(found) => (item.show(&found.raw, bits), found.detail()),
                None => {
                    let why = match (state, source.protocol) {
                        _ if !trouble.is_empty() => trouble.clone(),
                        (Some(_), Protocol::Mqtt) => tr("esperando a primeira mensagem deste tópico"),
                        (Some(state), _) if state.good.is_some() => tr("a fonte respondeu, mas sem este dado"),
                        _ => tr("esperando a primeira resposta"),
                    };
                    (Shown::Words(tr("não informado")), why)
                }
            };
            Line { key: source.key(item), name: shown(&item.name), value, detail }
        })
        .collect();
    let mut detail = Vec::from([trouble.clone()]);
    detail.extend(state.filter(|state| state.at != 0).map(|state| fill("última leitura: {0}", &[&moment(state.at)])));
    detail.extend(state.map(|state| tr(state.note)));
    let status = if !trouble.is_empty() { "Com problema" } else if fresh.is_some() { ANSWERING } else { "Esperando" };
    detail.retain(|part| !part.is_empty());
    lines.push(Line { key: format!("{}|", source.group()), name: tr("Situação"), value: Shown::Words(tr(status)), detail: detail.join(" · ") });
    Device { group: source.group(), name: source.name.clone(), lines }
}

/// As fontes ligadas e o que se sabe de cada uma, sem prender ninguém enquanto se usa.
fn all() -> Vec<(Arc<Source>, Option<State>)> {
    let sources = WORKERS.with(|workers| workers.iter().map(|worker| worker.source.clone()).collect::<Vec<_>>());
    STATES.with(|states| sources.into_iter().map(|source| (source.clone(), states.iter().find(|state| state.id == source.id).cloned())).collect())
}

pub fn devices(bits: bool) -> Vec<Device> {
    all().iter().map(|(source, state)| device(source, state.as_ref(), bits)).collect()
}

/// Como vai uma fonte, para a caixa: o estado e o porquê.
pub fn status(source: &Source) -> (String, String) {
    if !source.on {
        return (tr("Desligada"), String::new());
    }
    let state = STATES.with(|states| states.iter().find(|state| state.id == source.id).cloned());
    device(source, state.as_ref(), false).lines.pop().map(|line| (line.value.text(), line.detail)).unwrap_or_default()
}

const ANSWERING: &str = "Respondendo";

/// O que há com uma fonte que não está respondendo ("Esperando", "Com problema").
pub fn trouble(source: &Source) -> Option<String> {
    Some(status(source).0).filter(|status| *status != tr(ANSWERING))
}

/// O céu de uma fonte de clima: o nome, o desenho, e se lá é dia.
pub fn sky(id: &str) -> Option<(&'static str, weather::Sky, bool)> {
    let (source, state) = all().into_iter().find(|(source, _)| source.id == id && source.protocol == Protocol::Weather)?;
    let now = unsafe { GetTickCount() };
    let state = state.as_ref().filter(|state| state.good.is_some_and(|at| now.wrapping_sub(at) <= lasts(&source)))?;
    let raw = |place: &str| state.list.iter().find(|found| found.place == place).map(|found| &found.raw);
    let Raw::Text(name) = raw("now:sky")? else { return None };
    let (name, sky) = weather::sky_of(name)?;
    Some((name, sky, raw("now:day") != Some(&Raw::Switch(false))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeros_inteiros() {
        assert_eq!([milli("21.5"), milli("-0.25"), milli("1e3"), milli("+4"), milli(".5"), milli("5."), milli("1.23456"), milli("12e-1")], [Some(21_500), Some(-250), Some(1_000_000), Some(4000), Some(500), Some(5000), Some(1234), Some(1200)]);
        assert_eq!([milli(""), milli("-"), milli("."), milli("1e"), milli("1.2.3"), milli("a"), milli("1e99999")], [None; 7]);
        assert!(milli("1e300").unwrap() > 1_000_000_000_000_000 && milli("1e-300") == Some(0) && milli(&"9".repeat(5000)).is_some());
        assert_eq!((write_decimal(-250, 3), write_decimal(1_000_000, 6), write_decimal(0, 3), write_decimal(12, 3)), ("-0.25".into(), "1".into(), "0".into(), "0.012".into()));
        for value in [0, 1, -1, 999, 1000, -21_500, 123_456_789] {
            assert_eq!(milli(&write_decimal(value, 3)), Some(value));
        }
    }

    #[test]
    fn valores_em_texto() {
        for (text, value) in [("21.5", 21_500), ("-3,5", -3500), ("98%", 98_000), ("21,5 °C", 21_500), (" 7 ", 7000)] {
            assert_eq!(parse_raw(text), Raw::Number(value), "{text}");
        }
        for text in ["08:17", "2026-12-26", "1.2.3.4", "abc", "-", "", "12 de maio de 2026", "1,2,3", "inf", "NaN"] {
            assert!(matches!(parse_raw(text), Raw::Text(_)), "{text}");
        }
        assert_eq!((parse_raw("ON"), parse_raw("closed"), clean(" a|b\tc\n d\0")), (Raw::Switch(true), Raw::Switch(false), "a/b c d".to_string()));
    }

    #[test]
    fn cada_medida_por_extenso() {
        let comma = region(0xE, ",");
        let of = |kind: Kind, value: i64| kind.text(value).replace(&comma, ",");
        assert_eq!([of(Kind::Temperature, 33_000), of(Kind::Temperature, -2_460), of(Kind::Temperature, -20), of(Kind::Plain, 125), of(Kind::Plain, 21_500), of(Kind::Rain, 1_250)], ["33 °C", "-2,5 °C", "0 °C", "0,125", "21,5", "1,3 mm"]);
        assert_eq!([of(Kind::Distance, 24_140_000), of(Kind::Distance, 750_000), of(Kind::Angle, 225_000), of(Kind::Voltage, 27_200), of(Kind::Humidity, 63_400)], ["24,1 km", "750 m", "225°", "27,200 V", "63 %"]);
        assert_eq!([Kind::Temperature.digits(33_400), Kind::Temperature.digits(-5_600), Kind::Humidity.digits(100_000), Kind::Plain.digits(12_345_000), Kind::Switch.digits(1000), Kind::Pressure.digits(1_013_200)], ["33", "-6", "100", "12k", "ON", "1013"]);
        for (index, (kind, word, ..)) in KINDS.iter().enumerate() {
            assert!(!KINDS[..index].iter().any(|(known, other, ..)| known == kind || other == word));
            assert!(Kind::Plain == *kind || kind.entry().0 == *kind);
        }
    }

    fn sample() -> Source {
        let item = |place: &str, inside: &str, name: &str, kind| Item { place: place.into(), inside: inside.into(), name: name.into(), kind, factor: 100_000, offset: -5000 };
        Source { name: "Sala\t1".into(), address: "10.0.0.2".into(), user: "eu".into(), secret: "se=nha; \\ç".into(), every: 300, on: false, items: Vec::from([item("a/b", "", "Temperatura", Kind::Temperature), item("", "x.y", "Máxima de {0}|hoje", Kind::Temperature)]), ..Source::new(Protocol::Mqtt) }
    }

    #[test]
    fn gravar_e_ler() {
        let source = sample();
        assert!(!source.write().contains("nha"), "a senha não vai às claras para o arquivo");
        let items = source.items.iter().map(|item| read_item(write_item(item).trim()).unwrap()).collect();
        assert_eq!(Source::read(&source.id, source.write().trim(), items), Some(Source { name: "Sala 1".into(), ..source.clone() }));
        assert_eq!((unseal("zz"), unseal("00ff"), unseal("é1"), seal(""), unseal("-61")), (String::new(), String::new(), String::new(), String::new(), "a".to_string()));
        assert!(Source::read("x", "outro\t1", Vec::new()).is_none() && read_item("").is_none() && read_item("number\t").is_none());
        assert_eq!((source.key(&source.items[1]), shown("Máxima de {0}|hoje")), (format!("outside:{}|Máxima de hoje", source.id), fill("Máxima de {0}", &[&tr("hoje")])));
    }

    #[test]
    fn a_conta_da_pessoa() {
        let mut item = sample().items.remove(0);
        assert_eq!(item.show(&Raw::Number(315_000), false), Shown::Number(26_500, Unit::Outside(Kind::Temperature)));
        assert_eq!(item.show(&Raw::Text("falha".into()), false), Shown::Words("falha".into()));
        (item.kind, item.factor, item.offset) = (Kind::Switch, SAME, 0);
        assert_eq!((item.show(&Raw::Number(3000), false).text(), item.show(&Raw::Switch(false), false)), (tr("Ligado"), Shown::Number(0, Unit::Outside(Kind::Switch))));
        item.kind = Kind::Data;
        assert_eq!((item.show(&Raw::Number(2_048_000), false), item.show(&Raw::Number(i64::MAX), false)), (Shown::Number(2, Unit::Kilobytes), item.show(&Raw::Number(i64::MAX), true)));
        assert_eq!((guess("sala.temperature", &Raw::Number(1)), guess("a.b", &Raw::Number(1)), guess("temp", &Raw::Switch(true))), (Kind::Temperature, Kind::Plain, Kind::Switch));
    }

    #[test]
    fn trocar_o_nome_leva_as_escolhas() {
        let before = sample();
        let mut after = before.clone();
        (after.items[0].name, after.items[1].name) = ("Máxima de {0}|hoje".into(), "Temperatura".into());
        let list = renames(&[before.clone()], &[after.clone()]);
        let [(a, b), (c, d)] = [0, 1].map(|at| (before.key(&before.items[at]), after.key(&after.items[at])));
        assert_eq!(list, [(a.clone(), b.clone()), (c.clone(), d.clone())]);
        let mut config = Config::load(Some("Z:\\nao\\existe.ini".to_string()));
        config.set("popup.sensors", format!("cpu|x\t{c}\t{a}"));
        config.set("tray.outside.first", &a);
        config.set(&crate::limits::setting(&a), "1;2");
        rename(&mut config, &list);
        assert_eq!((config.get("popup.sensors"), config.get("tray.outside.first")), (Some(format!("cpu|x\t{d}\t{b}").as_str()), Some(b.as_str())));
        assert_eq!((config.get(&crate::limits::setting(&a)), config.get(&crate::limits::setting(&b))), (None, Some("1;2")));
        assert!(renames(&[before.clone()], &[before]).is_empty());
    }

    #[test]
    fn a_fonte_como_aparelho() {
        let source = Source { items: Vec::from([Item { factor: SAME, offset: 0, ..sample().items.remove(0) }]), ..sample() };
        assert_eq!(device(&source, None, false).lines[0].value, Shown::Words(tr("não informado")));
        let now = unsafe { GetTickCount() };
        let mut state = State { id: source.id.clone(), list: Vec::from([found("a/b", "x", Kind::Plain, Raw::Number(21_000))]), good: Some(now), ..Default::default() };
        assert_eq!(device(&source, Some(&state), false).lines[0].value, Shown::Number(21_000, Unit::Outside(Kind::Temperature)));
        // Velha demais, a leitura não passa por atual.
        (state.good, state.trouble) = (Some(now.wrapping_sub(91_000)), say(NO_ANSWER));
        let old = device(&source, Some(&state), false);
        assert_eq!((old.lines[0].detail.clone(), old.lines[1].value.clone()), (tr(NO_ANSWER), Shown::Words(tr("Com problema"))));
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
        let item = Item { place: String::new(), inside: "t".into(), name: "Estufa".into(), kind: Kind::Temperature, factor: 100_000, offset: 0 };
        let source = Source { name: "Teste".into(), address, items: Vec::from([item]), ..Source::new(Protocol::Web) };
        assert_eq!(discover(&source).unwrap()[0].inside, "t");
        apply(Vec::from([source.clone()]));
        let start = std::time::Instant::now();
        let value = loop {
            if let Shown::Number(value, _) = devices(false)[0].lines[0].value {
                break value;
            }
            assert!(start.elapsed().as_secs() < 20, "{}", devices(false)[0].lines[1].detail);
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert_eq!((value, crate::trayicons::usual(&source).map(|item| item.map(|item| source.key(item)))), (21_500, [Some(format!("outside:{}|Estufa", source.id)), None]));
        apply(Vec::new());
        assert!(devices(false).is_empty());
    }
}
