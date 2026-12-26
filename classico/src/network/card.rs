//! A placa em si: o driver, as configurações dele, o enlace, os contadores que ela
//! mantém e o rádio da rede sem fio.
//!
//! O driver vem do registro. O resto se pergunta ao próprio driver, por um pedido
//! que só o 2000 e o XP aceitam e que só lê.

use super::*;
use crate::reg::Key;
use crate::sys::{u16_at, u32_at, u64_at, windows};

/// A placa aberta para perguntas, sem pedir acesso nenhum.
struct Device(H);

impl Drop for Device {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl Device {
    fn open(id: &str) -> Option<Self> {
        if !windows().nt || id.is_empty() {
            return None;
        }
        let path = z(&format!("\\\\.\\{id}"));
        let handle = unsafe { CreateFileW(path.ptr(), 0, 3, 0, 3, 0, 0) };
        (handle != INVALID).then_some(Self(handle))
    }

    /// A resposta crua a uma pergunta, se o driver a entende.
    fn ask(&self, what: u32, room: usize) -> Option<Vec<u8>> {
        let (mut data, mut got) = (vec![0u8; room], 0);
        let good = unsafe { DeviceIoControl(self.0, 0x0017_0002, what.to_le_bytes().as_ptr(), 4, data.as_mut_ptr(), room as u32, &mut got, 0) };
        data.truncate(got as usize);
        (good != 0 && got > 0).then_some(data)
    }

    /// Um contador: os drivers respondem com 32 ou 64 bits; as versões, com 16.
    fn number(&self, what: u32) -> Option<u64> {
        let data = self.ask(what, 512)?;
        match data.len() {
            2 => Some(u16_at(&data, 0) as u64),
            4 => Some(u32_at(&data, 0) as u64),
            8 => Some(u64_at(&data, 0)),
            _ => None,
        }
    }
}

/// O enlace e o que a placa conta, sem as perguntas que o driver não entende.
pub fn counters(id: &str) -> Vec<Entry> {
    let Some(device) = Device::open(id) else { return Vec::new() };
    let mut out = Vec::new();
    let own = device.ask(0x0101_0101, 64).filter(|d| d.len() == 6);
    let used = device.ask(0x0101_0102, 64).filter(|d| d.len() == 6);
    if let Some(own) = &own {
        out.push(line(LINK, "Endereço físico de fábrica", hex(own), if used.is_some_and(|used| used != *own) { tr("o endereço em uso foi trocado") } else { String::new() }));
    }
    if let Some(state) = device.number(0x0001_0114) {
        out.push(line(LINK, "Cabo ou rede", tr(if state == 0 { "Conectada" } else { "Desconectada" }), tr("segundo a placa")));
    }
    // Em centenas de bits por segundo.
    if let Some(speed) = device.number(0x0001_0107).filter(|speed| *speed > 0) {
        out.push(line(LINK, "Velocidade negociada", rate(speed * 100 / 8, true), ""));
    }
    if let Some(most) = device.number(0x0001_0106) {
        let whole = device.number(0x0001_0111).map_or(String::new(), |all| fill("quadro inteiro: {0} bytes", &[&thousands(all)]));
        out.push(line(LINK, "Maior carga por quadro", format!("{} bytes", thousands(most)), whole));
    }
    if let Some(filter) = device.number(0x0001_010E) {
        let kinds: Vec<String> = [(1, "dirigidos"), (2, "multidifusão inscrita"), (4, "toda multidifusão"), (8, "difusão"), (0x20, "PROMÍSCUO (tudo o que passa no cabo)")]
            .into_iter()
            .filter(|(bit, _)| filter & bit != 0)
            .map(|(_, name)| tr(name))
            .collect();
        out.push(line(LINK, "Quadros aceitos (filtro)", if kinds.is_empty() { tr("Nenhum") } else { kinds.join(", ") }, ""));
    }
    if let Some(fits) = device.number(0x0101_0104) {
        out.push(line(LINK, "Endereços de multidifusão que cabem", thousands(fits), ""));
    }
    if let (Some(send), Some(receive)) = (device.number(0x0001_0108), device.number(0x0001_0109)) {
        out.push(line(LINK, "Memória de envio / recebimento da placa", format!("{} / {} bytes", thousands(send), thousands(receive)), ""));
    }
    // Tudo ligado é a placa dizendo que não tem limite.
    if let Some(packets) = device.number(0x0001_0115).filter(|packets| *packets < 0xFFFF_FFFF) {
        out.push(line(LINK, "Pacotes por pedido de envio", thousands(packets), ""));
    }
    if let Some(name) = device.ask(0x0001_010D, 256) {
        out.push(line(CARD, "Nome que o driver dá", from_page(&name).trim(), ""));
    }
    if let Some(version) = device.number(0x0001_0110) {
        out.push(line(CARD, "Versão do NDIS do driver", format!("{}.{}", version >> 8 & 0xFF, version & 0xFF), tr("a interface de rede do Windows para que ele foi escrito")));
    }
    if let Some(version) = device.number(0x0001_0116).filter(|version| *version > 0) {
        out.push(line(CARD, "Versão que o driver diz", format!("{}.{}", version >> 16 & 0xFFFF, version & 0xFFFF), ""));
    }
    if let Some(medium) = device.number(0x0001_0202).and_then(|medium| ["", "Wi-Fi", "Modem a cabo", "Linha telefônica", "Rede elétrica", "DSL", "Fibre Channel", "FireWire", "Rede celular", "Wi-Fi", "Bluetooth"].get(medium as usize)).filter(|name| !name.is_empty()) {
        out.push(line(LINK, "Meio físico", tr(medium), ""));
    }
    let mut missing = Vec::new();
    for (what, name) in [
        (0x0002_0102, "Quadros recebidos sem erro"),
        (0x0002_0101, "Quadros enviados sem erro"),
        (0x0002_0104, "Recebidos com erro"),
        (0x0002_0103, "Erros de envio"),
        (0x0002_0105, "Recebidos e perdidos por falta de buffer"),
        (0x0002_020D, "Erros de CRC no recebimento"),
        (0x0002_020E, "Quadros na fila de envio"),
        (0x0102_0101, "Erros de alinhamento"),
        (0x0102_0203, "Estouros no recebimento (overrun)"),
        (0x0102_0204, "Faltas de dados no envio (underrun)"),
        (0x0102_0102, "Envios após uma colisão"),
        (0x0102_0103, "Envios após várias colisões"),
        (0x0102_0202, "Envios abandonados por excesso de colisões"),
        (0x0102_0207, "Colisões tardias"),
        (0x0102_0201, "Envios adiados (meio ocupado)"),
        (0x0102_0206, "Perdas de portadora durante o envio"),
        (0x0102_0205, "Falhas de batimento (heartbeat)"),
    ] {
        match device.number(what) {
            Some(value) => out.push(line(COUNTERS, name, thousands(value), "")),
            None => missing.push(tr(name)),
        }
    }
    if !missing.is_empty() {
        out.push(line(COUNTERS, "O que este driver não informa", missing.len(), missing.join(" · ")));
    }
    facts("", out)
}

// --- A rede sem fio -------------------------------------------------------------------

/// O canal e a faixa de uma frequência em kHz.
fn channel(frequency: u32) -> Option<(u32, String)> {
    match frequency / 1000 {
        2484 => Some((14, format!("{} GHz", tenths(24)))),
        mhz @ 2412..=2472 => Some(((mhz - 2407) / 5, format!("{} GHz", tenths(24)))),
        mhz @ 5000..=5944 => Some(((mhz - 5000) / 5, "5 GHz".to_string())),
        _ => None,
    }
}

fn standard(kind: u32) -> &'static str {
    match kind {
        0 => "802.11 (FH)",
        1 => "802.11b",
        2 => "802.11a",
        3 => "802.11g",
        _ => "",
    }
}

fn authentication(kind: u32) -> &'static str {
    match kind {
        0 => "Aberta",
        1 => "WEP com chave repartida",
        2 => "Automático",
        3 => "WPA de empresa",
        4 => "WPA com senha",
        5 => "WPA sem chave",
        6 => "WPA2 de empresa",
        7 => "WPA2 com senha",
        _ => "",
    }
}

fn cipher(state: u32) -> &'static str {
    match state {
        0 | 2 => "WEP",
        1 => "Nenhuma",
        4 | 5 => "TKIP",
        6 | 7 => "AES de 128 bits (CCMP)",
        _ => "",
    }
}

/// O nome da rede: o tamanho e os bytes, UTF-8 ou da página de código.
fn ssid(data: &[u8]) -> String {
    let bytes = data.get(4..).unwrap_or_default();
    let bytes = &bytes[..(u32_at(data, 0) as usize).min(32).min(bytes.len())];
    core::str::from_utf8(bytes).map_or_else(|_| from_page(bytes), str::to_string).trim_end_matches('\0').to_string()
}

/// As velocidades que o ponto de acesso aceita, em meios Mbps com um sinal no alto.
fn rates(data: &[u8]) -> String {
    let mut all: Vec<u32> = data.iter().map(|rate| (rate & 0x7F) as u32 * 5).filter(|rate| *rate > 0).collect();
    all.sort_unstable();
    all.iter().map(|rate| if rate % 10 == 0 { (rate / 10).to_string() } else { tenths(*rate as u64) }).collect::<Vec<_>>().join(", ")
}

/// As redes ao alcance (`NDIS_802_11_BSSID_LIST`), da mais forte para a mais fraca.
fn nearby(data: &[u8]) -> Vec<Line> {
    let (mut found, mut at) = (Vec::new(), 4);
    for _ in 0..u32_at(data, 0).min(256) {
        let length = u32_at(data, at) as usize;
        let Some(one) = data.get(at..at + length).filter(|one| one.len() >= 104) else { break };
        let name = Some(ssid(&one[12..])).filter(|name| !name.is_empty()).unwrap_or_else(|| tr("(nome escondido)"));
        let place = channel(u32_at(one, 72)).map_or(String::new(), |(number, band)| fill("canal {0} de {1}", &[&number.to_string(), &band]));
        let closed = tr(if u32_at(one, 48) == 0 { "Nenhuma: qualquer um entra e ouve" } else { protection(one).unwrap_or("protegida") });
        let signal = u32_at(one, 52) as i32;
        found.push((signal, line(NEARBY, &name, format!("{signal} dBm"), joined(&[place, standard(u32_at(one, 56)).to_string(), closed, hex(&one[4..10])]))));
        at += length;
    }
    found.sort_by_key(|(signal, _)| core::cmp::Reverse(*signal));
    found.into_iter().map(|(_, l)| l).collect()
}

/// Como a rede se protege, pelo que ela anuncia: depois da parte fixa (12 bytes), uma lista
/// de elementos com o tipo, o tamanho e os dados.
fn protection(one: &[u8]) -> Option<&'static str> {
    let length = u32_at(one, 112) as usize;
    let mut left = one.get(116..)?.get(..length)?.get(12..)?;
    let (mut old, mut new) = (false, false);
    while let [kind, size, rest @ ..] = left {
        let data = rest.get(..*size as usize)?;
        new |= *kind == 48;
        old |= *kind == 221 && data.starts_with(&[0, 0x50, 0xF2, 1]);
        left = &rest[*size as usize..];
    }
    Some(match (new, old) {
        (true, false) => "WPA2",
        (true, true) => "WPA2 + WPA",
        (false, true) => "WPA, antiga e fraca",
        _ => "WEP, quebrada em minutos",
    })
}

/// O que o rádio conta (`NDIS_802_11_STATISTICS`): o tamanho e números de 64 bits. Os
/// drivers não preenchem tudo: -1 é de quem não sabe.
fn radio_counters(d: &[u8]) -> Vec<Line> {
    [
        ("Quadros enviados", 8, ""),
        ("Quadros recebidos", 80, ""),
        ("Envios repetidos", 32, "o outro lado não confirmou da primeira vez"),
        ("Envios repetidos várias vezes", 40, ""),
        ("Envios que falharam", 24, "nem repetindo"),
        ("Confirmações que não chegaram", 64, ""),
        ("Quadros recebidos em dobro", 72, ""),
        ("Quadros recebidos com defeito", 96, "interferência ou sinal fraco"),
    ]
    .into_iter()
    .filter(|(_, at, _)| d.len() >= at + 8 && u64_at(d, *at) < 1 << 63)
    .map(|(name, at, detail)| line(WIFI, name, thousands(u64_at(d, at)), if detail.is_empty() { String::new() } else { tr(detail) }))
    .collect()
}

/// Para a página Sensores: a força do sinal em dBm e a velocidade do rádio em bits por
/// segundo de cada placa sem fio ligada.
pub fn signals(ids: &[(u32, String)]) -> Vec<(u32, i32, u64)> {
    ids.iter()
        .filter_map(|(index, id)| {
            let device = Device::open(id)?;
            device.number(0x0D01_0108)?;
            let signal = device.number(0x0D01_0206).map(|signal| signal as u32 as i32).filter(|signal| (-120..0).contains(signal))?;
            Some((*index, signal, device.number(0x0001_0107).unwrap_or(0) * 100))
        })
        .collect()
}

/// O rádio, se a placa for sem fio.
pub fn radio(id: &str) -> Vec<Entry> {
    let Some(device) = Device::open(id) else { return Vec::new() };
    let Some(mode) = device.number(0x0D01_0108) else { return Vec::new() };
    let mut out = Vec::new();
    let text = |name: &str| if name.is_empty() { String::new() } else { tr(name) };
    if let Some(name) = device.ask(0x0D01_0102, 64) {
        out.push(line(WIFI, "Rede sem fio", ssid(&name), ""));
    }
    if let Some(point) = device.ask(0x0D01_0101, 16).filter(|d| d.len() == 6 && d.iter().any(|b| *b != 0)) {
        out.push(line(WIFI, "Ponto de acesso (BSSID)", hex(&point), ""));
    }
    out.push(line(WIFI, "Modo da conexão", tr(["Rede entre aparelhos", "Por um ponto de acesso", "Automático"].get(mode as usize).copied().unwrap_or("Automático")), ""));
    out.push(line(WIFI, "Padrão", device.number(0x0D01_0204).map_or("", |kind| standard(kind as u32)), ""));
    // A placa sem rede responde 0, ou o fundo da escala.
    if let Some(signal) = device.number(0x0D01_0206).map(|signal| signal as u32 as i32).filter(|signal| (-120..0).contains(signal)) {
        out.push(line(WIFI, "Força do sinal", format!("{signal} dBm"), tr("-50 é ótimo; abaixo de -75 começa a falhar")));
    }
    if let Some(config) = device.ask(0x0D01_0211, 64).filter(|d| d.len() >= 16) {
        if let Some((number, band)) = channel(u32_at(&config, 12)) {
            out.push(line(WIFI, "Faixa", band, ""));
            out.push(line(WIFI, "Canal", number, fill("{0} MHz no centro", &[&(u32_at(&config, 12) / 1000).to_string()])));
        }
        let beacon = u32_at(&config, 4);
        if beacon > 0 {
            out.push(line(WIFI, "Intervalo dos anúncios", format!("{} ms", beacon as u64 * 1024 / 1000), ""));
        }
    }
    out.push(line(WIFI, "Autenticação", device.number(0x0D01_0118).map_or(String::new(), |kind| text(authentication(kind as u32))), ""));
    out.push(line(WIFI, "Cifra", device.number(0x0D01_011B).map_or(String::new(), |state| text(cipher(state as u32))), ""));
    if let Some(list) = device.ask(0x0D01_020E, 16) {
        out.push(line(WIFI, "Velocidades aceitas", rates(&list), "Mbps"));
    }
    if let Some(power) = device.number(0x0D01_0205).filter(|power| *power > 0) {
        out.push(line(WIFI, "Potência de transmissão", format!("{power} mW"), ""));
    }
    if let Some(saves) = device.number(0x0D01_0216) {
        out.push(line(WIFI, "Economia de energia", tr(["Desligada", "Máxima", "Rápida"].get(saves as usize).copied().unwrap_or("Automático")), ""));
    }
    if let Some(tally) = device.ask(0x0D02_0212, 256) {
        out.extend(radio_counters(&tally));
    }
    if let Some(list) = device.ask(0x0D01_0217, 32 << 10) {
        out.extend(nearby(&list));
    }
    facts("", out)
}

// --- O registro -----------------------------------------------------------------------

const CLASS: &str = "System\\CurrentControlSet\\Control\\Class\\{4D36E972-E325-11CE-BFC1-08002BE10318}";
const CLASS_9X: &str = "System\\CurrentControlSet\\Services\\Class\\Net";

/// "3-24-2003" (mês, dia, ano, como o Windows grava) vira a data da região.
pub fn driver_date(raw: &str) -> String {
    let parts: Vec<u16> = raw.trim().split(['-', '/']).filter_map(|part| part.trim().parse().ok()).collect();
    match parts[..] {
        [month, day, year] if (1..=12).contains(&month) && (1..=31).contains(&day) => date(&[if year < 100 { year + 1900 } else { year }, month, 0, day, 0, 0, 0, 0]),
        _ => raw.trim().to_string(),
    }
}

/// O que a chave do driver conta: `path` é a da classe, e `device` a do dispositivo.
fn driver(path: &str, device: &str) -> Vec<Entry> {
    let Some(key) = Key::open(HKLM, path) else { return Vec::new() };
    let text = |name: &str| key.text(name).unwrap_or_default().trim().to_string();
    let part = Key::open(HKLM, &format!("System\\CurrentControlSet\\Enum\\{device}")).or_else(|| Key::open(HKLM, &format!("Enum\\{device}"))).filter(|_| !device.is_empty());
    let about = |name: &str| part.as_ref().and_then(|key| key.text(name)).unwrap_or_default().trim().to_string();
    let service = about("Service");
    let image = Key::open(HKLM, &format!("System\\CurrentControlSet\\Services\\{service}")).filter(|_| !service.is_empty()).and_then(|key| key.text("ImagePath")).unwrap_or_default();
    let inf = match (text("InfPath"), text("InfSection")) {
        (inf, section) if !inf.is_empty() && !section.is_empty() => fill("{0}, seção {1}", &[&inf, &section]),
        (inf, _) => inf,
    };
    let mut out = vec![
        line(CARD, "Dispositivo", text("DriverDesc"), ""),
        line(CARD, "Fornecedor do driver", text("ProviderName"), ""),
        line(CARD, "Versão do driver", text("DriverVersion"), ""),
        line(CARD, "Data do driver", driver_date(&text("DriverDate")), ""),
        line(CARD, "Arquivo do driver", if image.is_empty() { text("DeviceVxDs") } else { image }, ""),
        line(CARD, "Serviço do driver", service, ""),
        line(CARD, "Arquivo de instalação (INF)", inf, ""),
        line(CARD, "Fabricante", about("Mfg"), ""),
        line(CARD, "Local no barramento", about("LocationInformation"), ""),
        line(CARD, "Identificador do hardware", text("MatchingDeviceId"), ""),
        line(CARD, "Instância do dispositivo", device, ""),
    ];
    let params = format!("{path}\\Ndi\\Params");
    let mut settings: Vec<Line> = Key::open(HKLM, &params).map_or(Vec::new(), |all| all.keys()).iter().filter_map(|name| {
        let param = Key::open(HKLM, &format!("{params}\\{name}"))?;
        let label = param.text("ParamDesc").filter(|label| !label.is_empty()).unwrap_or_else(|| name.trim_start_matches('*').to_string());
        // Sem valor gravado, vale o padrão do driver.
        let (raw, detail) = key.text(name).map_or_else(|| (param.text("default").unwrap_or_default(), tr("padrão")), |raw| (raw, String::new()));
        // Nas listas de escolha, o nome do valor está em Enum.
        let named = Key::open(HKLM, &format!("{params}\\{name}\\Enum")).and_then(|names| names.text(&raw)).filter(|name| !name.is_empty());
        let value = named.unwrap_or(raw);
        Some((SETTINGS, label, if value.is_empty() { "—".to_string() } else { value }, detail))
    }).collect();
    settings.sort_by_key(|l| l.1.to_lowercase());
    out.extend(settings);
    facts("", out)
}

/// No 95, 98 e Me, em que lugar do registro está o dispositivo de um driver
/// ("Net\0000"): no barramento, no fabricante e na instância.
fn instance(driver: &str) -> String {
    for bus in ["PCI", "ISAPNP", "PCMCIA", "USB", "ROOT", "EISA", "MCA"] {
        for kind in Key::open(HKLM, &format!("Enum\\{bus}")).map_or(Vec::new(), |key| key.keys()) {
            for one in Key::open(HKLM, &format!("Enum\\{bus}\\{kind}")).map_or(Vec::new(), |key| key.keys()) {
                let path = format!("{bus}\\{kind}\\{one}");
                if Key::open(HKLM, &format!("Enum\\{path}")).and_then(|key| key.text("Driver")).is_some_and(|own| own.eq_ignore_ascii_case(driver)) {
                    return path;
                }
            }
        }
    }
    String::new()
}

/// O driver de cada placa. As que o TCP/IP não conhece vão com o número 0.
pub fn cards(known: &[Card]) -> Vec<Card> {
    if windows().nt {
        return known.iter().map(|card| Card { index: card.index, name: name(&card.id), entries: of_nt(&card.id).into_iter().chain(saved(&card.id)).collect(), ..Default::default() }).collect();
    }
    let mut out = Vec::new();
    let listed = super::address::names();
    for number in Key::open(HKLM, CLASS_9X).map_or(Vec::new(), |key| key.keys()) {
        let path = format!("{CLASS_9X}\\{number}");
        let name = Key::open(HKLM, &path).and_then(|key| key.text("DriverDesc")).unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        // O TCP/IP chama a placa pelo nome do driver, às vezes com algo depois. Duas
        // iguais: a primeira de lá é a primeira daqui.
        let index = listed.iter().find(|(index, own)| own.starts_with(&name) && !out.iter().any(|card: &Card| card.index == *index)).map_or(0, |(index, _)| *index);
        let mut entries = driver(&path, &instance(&format!("Net\\{number}")));
        if index == 0 {
            entries.extend(facts("", vec![line(NOW, "Estado", tr("sem contadores neste Windows"), "")]));
        }
        out.push(Card { index, name, entries, ..Default::default() });
    }
    out
}

/// As redes sem fio guardadas nesta placa, na ordem em que o Windows as tenta; do XP com o
/// Service Pack 3 em diante. Só os nomes: o que abre cada uma nem é pedido.
fn saved(id: &str) -> Vec<Entry> {
    let Some(card) = number_of(id).filter(|_| !crate::sys::imitated()) else { return Vec::new() };
    let (mut given, mut session, mut at, mut out) = (0, 0, 0usize, Vec::new());
    unsafe {
        if WlanOpenHandle(1, 0, &mut given, &mut session) != 0 {
            return Vec::new();
        }
        if WlanGetProfileList(session, card.as_ptr(), 0, &mut at) == 0 && at != 0 {
            let count = *(at as *const u32) as usize;
            out = profiles(core::slice::from_raw_parts(at as *const u8, 8 + count.min(500) * 516));
            WlanFreeMemory(at);
        }
        WlanCloseHandle(session, 0);
    }
    facts("", out)
}

/// `WLAN_PROFILE_INFO_LIST`: quantas e, de cada uma, o nome em 256 letras e as marcas.
fn profiles(d: &[u8]) -> Vec<Line> {
    d.get(8..)
        .unwrap_or_default()
        .chunks_exact(516)
        .enumerate()
        .map(|(i, one)| {
            let name: Vec<u16> = one[..512].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            line(SAVED, &String::from_utf16_lossy(&name), format!("{}ª", i + 1), if u32_at(one, 512) & 1 != 0 { tr("imposta pela empresa") } else { String::new() })
        })
        .collect()
}

/// "{4D36E972-E325-11CE-BFC1-08002BE10318}" nos 16 bytes do Windows.
fn number_of(id: &str) -> Option<[u32; 4]> {
    let digits: String = id.strip_prefix('{')?.strip_suffix('}')?.chars().filter(|c| *c != '-').collect();
    if digits.len() != 32 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let part = |from: usize| u32::from_str_radix(&digits[from..from + 8], 16).unwrap_or(0);
    // Os três primeiros campos são números; os oito bytes do fim, uma fila.
    Some([part(0), part(8).rotate_left(16), part(16).swap_bytes(), part(24).swap_bytes()])
}

/// Onde o 2000 e o XP guardam o nome da conexão ("Conexão local").
fn connection(id: &str) -> Option<Key> {
    Key::open(HKLM, &format!("System\\CurrentControlSet\\Control\\Network\\{{4D36E972-E325-11CE-BFC1-08002BE10318}}\\{id}\\Connection")).filter(|_| !id.is_empty())
}

fn name(id: &str) -> String {
    connection(id).and_then(|key| key.text("Name")).unwrap_or_default()
}

fn of_nt(id: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    if id.is_empty() {
        return out;
    }
    if id.starts_with('{') {
        out.extend(facts("", vec![line(INTERFACE, "Nome da conexão", name(id), ""), line(INTERFACE, "Identificador (GUID)", id, "")]));
    }
    let class = Key::open(HKLM, CLASS).map_or(Vec::new(), |key| key.keys());
    let own = class.iter().map(|number| format!("{CLASS}\\{number}")).find(|path| Key::open(HKLM, path).and_then(|key| key.text("NetCfgInstanceId")).is_some_and(|own| own.eq_ignore_ascii_case(id)));
    if let Some(path) = own {
        let device = connection(id).and_then(|key| key.text("PnpInstanceID")).unwrap_or_default();
        out.extend(driver(&path, &device));
        return out;
    }
    // O NT 4 tem só a lista de placas.
    let cards = "Software\\Microsoft\\Windows NT\\CurrentVersion\\NetworkCards";
    for number in Key::open(HKLM, cards).map_or(Vec::new(), |key| key.keys()) {
        let Some(key) = Key::open(HKLM, &format!("{cards}\\{number}")).filter(|key| key.text("ServiceName").is_some_and(|own| own.eq_ignore_ascii_case(id))) else { continue };
        let text = |name: &str| key.text(name).unwrap_or_default();
        out.extend(facts("", vec![line(CARD, "Dispositivo", text("Description"), ""), line(CARD, "Fabricante", text("Manufacturer"), ""), line(CARD, "Serviço do driver", if id.starts_with('{') { "" } else { id }, "")]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redes_guardadas() {
        assert_eq!(number_of("{4D36E972-E325-11CE-BFC1-08002BE10318}"), Some([0x4D36_E972, 0x11CE_E325, 0x0008_C1BF, 0x1803_E12B]));
        assert_eq!((number_of("El90x1"), number_of("{4D36}")), (None, None));
        let mut d = std::vec![0u8; 8 + 516];
        (d[0], d[8], d[10], d[520]) = (1, b'c', b'a', 1);
        assert_eq!(profiles(&d), [line(SAVED, "ca", "1ª", tr("imposta pela empresa"))]);
        assert!(profiles(&[]).is_empty());
    }

    #[test]
    fn uma_rede_por_perto() {
        let mut data = vec![0u8; 4 + 104 * 2];
        data[0] = 2;
        for (i, (signal, name, frequency, closed)) in [(-80i32, "longe", 2_437_000u32, 0u8), (-40, "", 5_180_000, 1)].into_iter().enumerate() {
            let one = &mut data[4 + 104 * i..][..104];
            one[0] = 104;
            one[9] = i as u8;
            one[12] = name.len() as u8;
            one[16..16 + name.len()].copy_from_slice(name.as_bytes());
            one[48] = closed;
            one[52..56].copy_from_slice(&signal.to_le_bytes());
            one[56] = 3;
            one[72..76].copy_from_slice(&frequency.to_le_bytes());
        }
        let list = nearby(&data);
        assert_eq!(list.iter().map(|l| (l.1.as_str(), l.2.as_str())).collect::<Vec<_>>(), [("(nome escondido)", "-40 dBm"), ("longe", "-80 dBm")]);
        assert_eq!(list[1].3, format!("canal 6 de {} GHz · 802.11g · Nenhuma: qualquer um entra e ouve · 00-00-00-00-00-00", tenths(24)));
        assert!(nearby(&[5, 0, 0, 0, 200]).is_empty() && nearby(&[]).is_empty());
    }

    #[test]
    fn a_protecao_que_a_rede_anuncia() {
        let of = |elements: &[u8]| {
            let mut one = vec![0u8; 128];
            one[112] = 12 + elements.len() as u8;
            one.extend(elements);
            protection(&one)
        };
        let (new, old) = ([48u8, 2, 1, 0], [221u8, 4, 0, 0x50, 0xF2, 1]);
        assert_eq!([of(&new), of(&old), of(&[old.to_vec(), new.to_vec()].concat()), of(&[0, 1, b'x'])], [Some("WPA2"), Some("WPA, antiga e fraca"), Some("WPA2 + WPA"), Some("WEP, quebrada em minutos")]);
        // Um elemento maior que a lista, ou uma lista maior que a resposta.
        assert_eq!((of(&[48, 9, 1]), protection(&[0xFF; 120]), protection(&[0; 104])), (None, None, None));
    }

    #[test]
    fn contadores_do_radio() {
        let mut d = vec![0xFFu8; 104];
        d[8..16].copy_from_slice(&1000u64.to_le_bytes());
        d[96..104].copy_from_slice(&7u64.to_le_bytes());
        assert_eq!(radio_counters(&d).iter().map(|l| (l.1.as_str(), l.2.clone())).collect::<Vec<_>>(), [("Quadros enviados", thousands(1000)), ("Quadros recebidos com defeito", "7".to_string())]);
        assert!(radio_counters(&d[..12]).is_empty());
    }

    #[test]
    fn velocidades_e_datas() {
        assert_eq!(rates(&[0x82, 0x84, 0x0B, 0x16, 0, 0]), format!("1, 2, {}, 11", tenths(55)));
        assert_eq!((driver_date(" 7- 1-2001").as_str(), driver_date("x").as_str()), (date(&[2001, 7, 0, 1, 0, 0, 0, 0]).as_str(), "x"));
        assert_eq!((channel(2_484_000).map(|c| c.0), channel(5_200_000).map(|c| c.0), channel(900_000)), (Some(14), Some(40), None));
        assert_eq!(ssid(&[4, 0, 0, 0, b'c', b'a', b's', b'a', 0]), "casa");
    }
}
