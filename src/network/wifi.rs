//! Wi-Fi: a rede em uso, o ponto de acesso, a placa, as redes salvas e as que se ouvem
//! por perto. Quem responde é o serviço do Windows; aqui os bytes são interpretados.

use windows::Win32::Foundation::HANDLE;
use windows::core::GUID;

use super::address::hex;
use super::{Entry, Line, NEARBY, SAVED, WIFI, facts, line, yes_no};
use crate::compat;
use crate::perf::thousands;
use crate::sensors::{generation, u16_at, u32_at, u64_at};

const AUTOMATIC: i32 = 1;
const BACKGROUND: i32 = 2;
const RADIO: i32 = 4;
const CONNECTION: i32 = 7;
const PROTECTED_FRAMES: i32 = 16;
const STATISTICS: i32 = 0x1000_0101;
const DENIED: u32 = 5;
const LOCATION: &str = "o Windows só o informa com a localização ligada, em Configurações, Privacidade";

/// Uma rede ouvida pela antena: um ponto de acesso.
#[derive(Default, Clone, PartialEq, Debug)]
pub struct Station {
    pub ssid: String,
    pub bssid: Vec<u8>,
    pub dbm: i32,
    pub quality: u32,
    /// Em kHz.
    pub frequency: u32,
    pub kind: u32,
    pub beacon: u16,
    private: bool,
    elements: Vec<u8>,
}

/// O canal e a faixa de uma frequência em kHz.
pub fn channel(frequency: u32) -> Option<(u32, &'static str)> {
    match frequency / 1000 {
        2484 => Some((14, "2,4 GHz")),
        mhz @ 2412..=2472 => Some(((mhz - 2407) / 5, "2,4 GHz")),
        mhz @ 5000..=5944 => Some(((mhz - 5000) / 5, "5 GHz")),
        mhz @ 5945..=7125 => Some(((mhz - 5950) / 5, "6 GHz")),
        _ => None,
    }
}

/// `WLAN_BSS_LIST`: depois do tamanho e da contagem, 360 bytes por ponto de acesso.
pub fn stations(list: &[u8]) -> Vec<Station> {
    const SIZE: usize = 360;
    (0..u32_at(list, 4) as usize)
        .map_while(|index| {
            let from = 8 + index * SIZE;
            let item = list.get(from..from + SIZE)?;
            let (at, length) = (from + u32_at(item, 352) as usize, u32_at(item, 356) as usize);
            Some(Station {
                ssid: ssid(item),
                bssid: item[40..46].to_vec(),
                kind: u32_at(item, 52),
                dbm: u32_at(item, 56) as i32,
                quality: u32_at(item, 60),
                beacon: u16_at(item, 66),
                private: u16_at(item, 88) & 0x10 != 0,
                frequency: u32_at(item, 92),
                elements: list.get(at..at.saturating_add(length)).unwrap_or_default().to_vec(),
            })
        })
        .collect()
}

/// `DOT11_SSID`: o tamanho e até 32 bytes.
fn ssid(data: &[u8]) -> String {
    let length = u32_at(data, 0).min(32) as usize;
    String::from_utf8_lossy(data.get(4..4 + length).unwrap_or_default()).trim_matches('\0').to_string()
}

impl Station {
    /// Os elementos do anúncio com este número (e, no 255, com este complemento).
    fn elements(&self, id: u8, extension: Option<u8>) -> impl Iterator<Item = &[u8]> {
        let mut rest = self.elements.as_slice();
        std::iter::from_fn(move || {
            while rest.len() >= 2 {
                let (found, length) = (rest[0], rest[1] as usize);
                let body = rest.get(2..2 + length)?;
                rest = &rest[2 + length..];
                if found == id {
                    match extension {
                        None => return Some(body),
                        Some(extension) if body.first() == Some(&extension) => return Some(&body[1..]),
                        _ => {}
                    }
                }
            }
            None
        })
    }

    fn element(&self, id: u8, extension: Option<u8>) -> Option<&[u8]> {
        self.elements(id, extension).next()
    }

    /// A largura do canal, em MHz.
    pub fn width(&self) -> u32 {
        // 802.11be: os sinais, 4 bytes de taxas e, se houver, a largura.
        if let Some(d) = self.element(255, Some(106)).filter(|d| d.len() >= 6 && d[0] & 1 != 0) {
            return 20 << (d[5] & 7).min(4);
        }
        // 802.11ax na faixa de 6 GHz.
        if let Some(d) = self.element(255, Some(36)).filter(|d| d.len() >= 6) {
            let flags = u32::from_le_bytes([d[0], d[1], d[2], 0]);
            let at = 6 + if flags & 1 << 14 != 0 { 3 } else { 0 } + usize::from(flags & 1 << 15 != 0);
            if flags & 1 << 17 != 0 && d.len() > at + 1 {
                return 20 << (d[at + 1] & 3);
            }
        }
        if let Some(d) = self.element(192, None).filter(|d| d.len() >= 3 && d[0] != 0) {
            let apart = d[1].abs_diff(d[2]);
            return if d[0] > 1 || (d[2] != 0 && (apart == 8 || apart > 16)) { 160 } else { 80 };
        }
        match self.element(61, None) {
            Some(d) if d.len() >= 2 && d[1] & 3 != 0 && d[1] & 4 != 0 => 40,
            _ => 20,
        }
    }

    /// Quantos fluxos de dados o ponto de acesso envia ao mesmo tempo.
    fn streams(&self) -> u32 {
        // Dois bits por fluxo; 3 = não usa.
        let map = |bits: u16| (0..8).filter(|i| bits >> (i * 2) & 3 != 3).count() as u32;
        let ax = self.element(255, Some(35)).filter(|d| d.len() >= 19).map(|d| map(u16_at(d, 17)));
        let ac = self.element(191, None).filter(|d| d.len() >= 6).map(|d| map(u16_at(d, 4)));
        let n = self.element(45, None).filter(|d| d.len() >= 7).map(|d| d[3..7].iter().filter(|b| **b != 0).count() as u32);
        [ax, ac, n].into_iter().flatten().max().unwrap_or(1)
    }

    /// A velocidade do anúncio, em Mb/s: a de cada fluxo na largura do canal.
    pub fn top_speed(&self) -> Option<f64> {
        let step = (self.width() / 20).ilog2() as usize;
        let lane = match self.kind {
            7 => [72.2, 150.0].get(step),
            8 => [86.7, 200.0, 433.3, 866.7].get(step),
            10 => [143.4, 286.8, 600.5, 1201.0].get(step),
            11 => [172.1, 344.1, 720.6, 1441.2, 2882.4].get(step),
            _ => return None,
        }?;
        Some(lane * self.streams() as f64)
    }

    /// Como a rede é protegida.
    pub fn security(&self) -> &'static str {
        if let Some(d) = self.element(48, None) {
            // Versão, cifra do grupo, as dos pares e depois os modos de entrar.
            let pairs = 8 + u16_at(d, 6) as usize * 4;
            let count = d.get(pairs..pairs + 2).map_or(0, |d| u16_at(d, 0)) as usize;
            let modes: Vec<u8> = (0..count).filter_map(|i| d.get(pairs + 2 + i * 4..pairs + 6 + i * 4)).filter(|suite| suite[..3] == [0, 0x0F, 0xAC]).map(|suite| suite[3]).collect();
            let has = |wanted: &[u8]| modes.iter().any(|mode| wanted.contains(mode));
            return match (has(&[8, 9, 24, 25]), has(&[2, 4, 6])) {
                (true, true) => "WPA2 e WPA3, com senha",
                (true, false) => "WPA3, com senha",
                (_, true) if self.vendor([0, 0x50, 0xF2, 1]).is_some() => "WPA e WPA2, com senha",
                (_, true) => "WPA2, com senha",
                _ if has(&[18]) => "Aberta, mas cifrada (OWE)",
                _ if has(&[11, 12, 13]) => "WPA3 de empresa",
                _ if has(&[1, 3, 5]) => "WPA2 de empresa",
                _ => "WPA2",
            };
        }
        match (self.vendor([0, 0x50, 0xF2, 1]).is_some(), self.private) {
            (true, _) => "WPA, antiga e fraca",
            (_, true) => "WEP, quebrada em minutos",
            _ => "Nenhuma: qualquer um entra e ouve",
        }
    }

    fn vendor(&self, mark: [u8; 4]) -> Option<&[u8]> {
        self.elements(221, None).find(|d| d.starts_with(&mark)).map(|d| &d[4..])
    }

    /// O que o ponto de acesso diz de si no WPS: fabricante, modelo e nome.
    fn maker(&self) -> Vec<Line> {
        let mut out = Vec::new();
        let Some(mut rest) = self.vendor([0, 0x50, 0xF2, 4]) else { return out };
        while rest.len() >= 4 {
            let (id, length) = (u16::from_be_bytes([rest[0], rest[1]]), u16::from_be_bytes([rest[2], rest[3]]) as usize);
            let Some(body) = rest.get(4..4 + length) else { break };
            let name = match id {
                0x1021 => "Fabricante do ponto de acesso",
                0x1023 => "Modelo do ponto de acesso",
                0x1024 => "Número do modelo do ponto de acesso",
                0x1011 => "Nome do ponto de acesso",
                _ => "",
            };
            let text = String::from_utf8_lossy(body).trim_matches(['\0', ' ']).to_string();
            if !name.is_empty() && !text.is_empty() {
                out.push(line(name, text, ""));
            }
            rest = &rest[4 + length..];
        }
        out
    }

    /// Quantos aparelhos estão nele e quanto do tempo o canal está ocupado.
    fn load(&self) -> Option<(u16, u32)> {
        self.element(11, None).filter(|d| d.len() >= 5).map(|d| (u16_at(d, 0), d[2] as u32 * 100 / 255))
    }

    fn country(&self) -> String {
        self.element(7, None).and_then(|d| d.get(..2)).map_or(String::new(), |d| String::from_utf8_lossy(d).into_owned())
    }

    /// As ajudas para trocar de ponto de acesso sem cair.
    fn roaming(&self) -> String {
        let bss = self.element(127, None).is_some_and(|d| d.get(2).is_some_and(|b| b & 8 != 0));
        let all = [("802.11k", self.element(70, None).is_some()), ("802.11r", self.element(54, None).is_some()), ("802.11v", bss)];
        all.into_iter().filter(|(_, has)| *has).map(|(name, _)| name).collect::<Vec<_>>().join(", ")
    }

    /// Exige ou aceita quadros de controle protegidos (sinais 6 e 7 do RSN).
    fn protected(&self) -> Option<&'static str> {
        let d = self.element(48, None)?;
        let pairs = 8 + u16_at(d, 6) as usize * 4;
        let modes = pairs + 2 + d.get(pairs..pairs + 2).map_or(0, |d| u16_at(d, 0)) as usize * 4;
        let flags = u16_at(d.get(modes..modes + 2)?, 0);
        Some(if flags & 0x40 != 0 { "Exigida" } else if flags & 0x80 != 0 { "Aceita" } else { "Não" })
    }

    fn place(&self) -> String {
        channel(self.frequency).map_or(String::new(), |(number, band)| format!("canal {number} de {band}"))
    }

    fn summary(&self) -> Line {
        let name = if self.ssid.is_empty() { "(nome escondido)".to_string() } else { self.ssid.clone() };
        let parts = [self.place(), format!("{} MHz de largura", self.width()), generation(self.kind).to_string(), self.security().to_string(), hex(&self.bssid)];
        line(name, format!("{} % ({} dBm)", self.quality.min(100), self.dbm), parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))
    }
}

fn authentication(kind: u32) -> &'static str {
    match kind {
        1 => "Aberta",
        2 => "WEP com chave repartida",
        3 => "WPA de empresa",
        4 => "WPA com senha",
        5 => "WPA sem chave",
        6 => "WPA2 de empresa",
        7 => "WPA2 com senha",
        8 => "WPA3 de empresa, 192 bits",
        9 => "WPA3 com senha (SAE)",
        10 => "Aberta, mas cifrada (OWE)",
        11 => "WPA3 de empresa",
        _ => "",
    }
}

fn cipher(kind: u32) -> &'static str {
    match kind {
        0 => "Nenhuma",
        1 | 5 | 0x101 => "WEP",
        2 => "TKIP",
        4 => "AES de 128 bits (CCMP)",
        8 => "AES de 128 bits (GCMP)",
        9 => "AES de 256 bits (GCMP)",
        10 => "AES de 256 bits (CCMP)",
        _ => "",
    }
}

fn condition(state: u32) -> &'static str {
    match state {
        0 => "Não está pronta",
        1 => "Conectada",
        2 => "Rede entre aparelhos",
        3 => "Desconectando",
        4 => "Desconectada",
        5 => "Associando",
        6 => "Procurando a rede",
        7 => "Autenticando",
        _ => "",
    }
}

/// `WLAN_CONNECTION_ATTRIBUTES` e o ponto de acesso em uso, se ele foi ouvido.
fn connected(d: &[u8], heard: &[Station]) -> Vec<Line> {
    let mut out = vec![line("Rede sem fio", ssid(&d[520..]), ""), line("Perfil", crate::sensors::utf16(&d[8..520]), "")];
    out.push(line("Modo da conexão", ["Perfil salvo", "Perfil temporário", "Procura", "Procura sem proteção", "Automático"].get(u32_at(d, 4) as usize).copied().unwrap_or(""), ""));
    let bssid = &d[560..566];
    out.push(line("Ponto de acesso (BSSID)", hex(bssid), if super::address::random(bssid) { "um dos nomes extras do mesmo aparelho" } else { "" }));
    out.push(line("Padrão", generation(u32_at(d, 568)), ""));
    let rate = |at: usize| if u32_at(d, at) > 0 { crate::perf::link_speed(u32_at(d, at) as u64 * 1000) } else { String::new() };
    out.push(line("Qualidade do sinal", format!("{} %", u32_at(d, 576).min(100)), ""));
    out.push(line("Enlace para receber", rate(580), "a velocidade que o rádio escolheu agora, conforme o sinal"));
    out.push(line("Enlace para enviar", rate(584), "a velocidade que o rádio escolheu agora, conforme o sinal"));
    if d.len() >= 604 {
        out.push(line("Autenticação", authentication(u32_at(d, 596)), if u32_at(d, 592) != 0 { "com usuário e servidor (802.1X)" } else { "" }));
        out.push(line("Cifra", cipher(u32_at(d, 600)), ""));
    }
    if let Some(ap) = heard.iter().find(|station| station.bssid == bssid) {
        out.push(line("Força do sinal", format!("{} dBm", ap.dbm), "-50 é ótimo; abaixo de -75 começa a falhar"));
        if let Some((number, band)) = channel(ap.frequency) {
            out.push(line("Faixa", band, ""));
            out.push(line("Canal", number, format!("{} MHz no centro", ap.frequency / 1000)));
            let near = heard.iter().filter(|other| other.bssid != bssid && channel(other.frequency) == Some((number, band))).count();
            out.push(line("Outras redes no mesmo canal", near, "repartem o tempo do ar com esta"));
        }
        out.push(line("Largura do canal", format!("{} MHz", ap.width()), ""));
        out.push(line("Fluxos do ponto de acesso", ap.streams(), "antenas que ele usa ao mesmo tempo"));
        if let Some(top) = ap.top_speed() {
            out.push(line("Velocidade máxima do ponto de acesso", crate::perf::link_speed((top * 1e6) as u64), "a que ele anuncia; a placa pode ter menos antenas"));
        }
        if let Some((devices, busy)) = ap.load() {
            out.push(line("Aparelhos nesse ponto de acesso", devices, "o que ele anuncia"));
            out.push(line("Ocupação do canal", format!("{busy} %"), "medida pelo ponto de acesso"));
        }
        out.push(line("Proteção dos quadros de controle", ap.protected().unwrap_or(""), "impede que derrubem a conexão de fora"));
        out.push(line("Ajudas para trocar de ponto de acesso", ap.roaming(), ""));
        out.push(line("País anunciado", ap.country(), "define os canais e a potência permitidos"));
        out.push(line("Intervalo dos anúncios", format!("{:.0} ms", ap.beacon as f64 * 1.024), ""));
        out.extend(ap.maker());
    }
    out.retain(|l| !l.value.is_empty());
    out
}

/// `WLAN_STATISTICS`: 24 bytes, 96 de cada contador de quadros e os de cada rádio.
fn statistics(d: &[u8]) -> Vec<Line> {
    let count = |item: &str, value: u64, detail: &str| (value != u64::MAX).then(|| line(item, thousands(value), detail));
    let mut out = Vec::new();
    out.extend(count("Falhas ao combinar a chave", u64_at(d, 0), "senha errada ou sinal ruim"));
    out.extend(count("Quadros enviados", u64_at(d, 24), ""));
    out.extend(count("Quadros recebidos", u64_at(d, 32), ""));
    out.extend(count("Quadros que não se decifraram", u64_at(d, 24 + 88), ""));
    let phys = (u32_at(d, 216) as usize).min(64);
    let radios: Vec<&[u8]> = (0..phys).filter_map(|i| d.get(224 + i * 144..368 + i * 144)).collect();
    let sum = |slot: usize| radios.iter().map(|radio| u64_at(radio, slot * 8)).filter(|value| *value != u64::MAX).sum::<u64>();
    if !radios.is_empty() {
        for (item, slot, detail) in [
            ("Envios repetidos", 3, "o outro lado não confirmou da primeira vez"),
            ("Envios repetidos várias vezes", 4, ""),
            ("Envios que falharam", 2, "nem repetindo"),
            ("Confirmações que não chegaram", 9, ""),
            ("Quadros recebidos em dobro", 14, ""),
            ("Quadros recebidos com defeito", 17, "interferência ou sinal fraco"),
        ] {
            out.push(line(item, thousands(sum(slot)), detail));
        }
    }
    out
}

/// `WLAN_INTERFACE_CAPABILITY`: os padrões que a placa entende.
fn standards(d: &[u8]) -> String {
    let count = (u32_at(d, 16) as usize).min(64);
    let mut names: Vec<&str> = Vec::new();
    for kind in (0..count).map(|i| u32_at(d, 20 + i * 4)) {
        let name = generation(kind);
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

/// `WLAN_RADIO_STATE`: o rádio ligado pelo Windows e pela chave do aparelho.
fn radio(d: &[u8]) -> Option<(bool, bool)> {
    let count = (u32_at(d, 0) as usize).min(64);
    // 1 = ligado, 2 = desligado.
    let all = |at: usize| (0..count).any(|i| u32_at(d, 4 + i * 12 + at) == 1);
    (count > 0).then(|| (all(4), all(8)))
}

/// `WLAN_PROFILE_INFO_LIST`: 516 bytes por perfil, na ordem de preferência.
fn profiles(d: &[u8]) -> Vec<Line> {
    (0..u32_at(d, 0) as usize)
        .map_while(|i| d.get(8 + i * 516..8 + (i + 1) * 516))
        .enumerate()
        .map(|(i, item)| {
            let from = match u32_at(item, 512) {
                1 => "imposta pela empresa",
                2 => "só deste usuário",
                _ => "de todos os usuários",
            };
            line(crate::sensors::utf16(&item[..512]), format!("{}ª", i + 1), from)
        })
        .collect()
}

/// Tudo de uma placa Wi-Fi.
fn card(session: HANDLE, guid: &GUID, state: u32) -> Vec<Entry> {
    let ask = |what| compat::wifi_query(session, guid, what);
    let flag = |what| ask(what).ok().filter(|d| d.len() >= 4).map(|d| u32_at(&d, 0) != 0);
    let networks = compat::wifi_networks(session, guid);
    let heard = networks.as_ref().map(|list| stations(list)).unwrap_or_default();
    let mut lines = vec![line("Estado", condition(state), "")];
    match ask(CONNECTION) {
        Ok(d) if d.len() >= 588 && state == 1 => lines.extend(connected(&d, &heard)),
        Err(DENIED) => lines.push(line("Rede sem fio", crate::sensors::NOT_REPORTED, LOCATION)),
        _ => {}
    }
    let mut own = vec![line("Padrões que a placa entende", standards(&compat::wifi_capability(session, guid)), "")];
    if let Some((windows, hardware)) = ask(RADIO).ok().and_then(|d| radio(&d)) {
        let on = |on: bool| if on { "Ligado" } else { "Desligado" };
        own.push(line("Rádio no Windows", on(windows), "o botão de Wi-Fi e o modo avião"));
        own.push(line("Rádio na chave do aparelho", on(hardware), "a chave ou a tecla do notebook"));
    }
    if let Some(on) = flag(AUTOMATIC) {
        own.push(line("O Windows escolhe a rede", yes_no(on), ""));
    }
    if let Some(on) = flag(BACKGROUND) {
        own.push(line("Procura redes em segundo plano", yes_no(on), "pode dar pequenas pausas em jogos e chamadas"));
    }
    if let Some(on) = flag(PROTECTED_FRAMES) {
        own.push(line("Aceita quadros de controle protegidos", yes_no(on), ""));
    }
    own.retain(|l| !l.value.is_empty());
    let mut out = facts(WIFI, "", lines);
    out.extend(facts(WIFI, "A placa", own));
    if let Ok(d) = ask(STATISTICS)
        && d.len() >= 220
        && state == 1
    {
        out.extend(facts(WIFI, "Qualidade da transmissão", statistics(&d)));
    }
    out.extend(match &networks {
        Err(DENIED) => facts(NEARBY, "", vec![line("Redes por perto", crate::sensors::NOT_REPORTED, LOCATION)]),
        _ => {
            let mut heard = heard;
            heard.sort_by_key(|station| std::cmp::Reverse((station.quality, station.dbm)));
            facts(NEARBY, "", heard.iter().map(Station::summary).collect())
        }
    });
    out.extend(facts(SAVED, "", profiles(&compat::wifi_profiles(session, guid))));
    out
}

/// Pede ao Windows que procure de novo as redes por perto, como ao abrir a lista delas.
pub fn listen() {
    let Some(session) = compat::wifi_open() else { return };
    for (guid, _) in crate::sensors::wifi_cards(&compat::wifi_interfaces(session)) {
        compat::wifi_scan(session, &guid);
    }
    compat::wifi_close(session);
}

/// O que cada placa Wi-Fi diz, pelo identificador dela.
pub fn cards() -> Vec<(String, Vec<Entry>)> {
    let Some(session) = compat::wifi_open() else { return Vec::new() };
    let mut out = Vec::new();
    for (guid, state) in crate::sensors::wifi_cards(&compat::wifi_interfaces(session)) {
        out.push((format!("{{{guid:?}}}"), card(session, &guid, state)));
    }
    compat::wifi_close(session);
    out
}

/// O ponto de acesso que o próprio computador oferece: `WLAN_HOSTED_NETWORK_STATUS`.
pub fn hosted() -> Vec<Line> {
    let Some(session) = compat::wifi_open() else { return Vec::new() };
    let d = compat::wifi_hosted(session);
    compat::wifi_close(session);
    if d.len() < 40 {
        return Vec::new();
    }
    let state = match u32_at(&d, 0) {
        1 => "Desligado",
        2 => "Ligado",
        _ => return Vec::new(),
    };
    let mut out = vec![line("Ponto de acesso deste computador", state, "")];
    if u32_at(&d, 0) == 2 {
        out.push(line("Aparelhos ligados a ele", u32_at(&d, 36), ""));
        if let Some((number, band)) = channel(u32_at(&d, 32)) {
            out.push(line("Canal", number, band));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(elements: &[(u8, &[u8])]) -> Station {
        let elements = elements.iter().flat_map(|(id, body)| [&[*id, body.len() as u8], *body].concat()).collect();
        Station { ssid: "Casa".into(), bssid: vec![0x10, 0x20, 0x30, 0x40, 0x50, 0x60], dbm: -48, quality: 96, frequency: 5_180_000, kind: 10, private: true, elements, ..Default::default() }
    }

    const PSK: &[u8] = &[1, 0, 0, 0xF, 0xAC, 4, 1, 0, 0, 0xF, 0xAC, 4, 2, 0, 0, 0xF, 0xAC, 2, 0, 0xF, 0xAC, 8, 0x80, 0];

    #[test]
    fn canais() {
        assert_eq!([channel(2_437_000), channel(5_180_000), channel(5_955_000), channel(2_484_000), channel(0)], [Some((6, "2,4 GHz")), Some((36, "5 GHz")), Some((1, "6 GHz")), Some((14, "2,4 GHz")), None]);
    }

    #[test]
    fn um_ponto_de_acesso() {
        let mut ax = vec![35];
        ax.extend([0; 17]);
        ax.extend([0xFA, 0xFF]);
        let ap = station(&[(48, PSK), (61, &[36, 5, 0]), (192, &[1, 42, 50]), (255, &ax), (11, &[7, 0, 128, 0, 0]), (7, b"BR "), (221, b"\0\x50\xF2\x04\x10\x21\0\x03ACM\x10\x23\0\x02X1")]);
        assert_eq!((ap.width(), ap.streams(), ap.security(), ap.protected()), (160, 2, "WPA2 e WPA3, com senha", Some("Aceita")));
        assert_eq!((ap.top_speed(), ap.load(), ap.country()), (Some(2402.0), Some((7, 50)), "BR".to_string()));
        assert_eq!(ap.maker(), [line("Fabricante do ponto de acesso", "ACM", ""), line("Modelo do ponto de acesso", "X1", "")]);
        assert_eq!(ap.summary().detail, "canal 36 de 5 GHz · 160 MHz de largura · Wi-Fi 6 (802.11ax) · WPA2 e WPA3, com senha · 10-20-30-40-50-60");
        // Sem proteção, com WEP e um anúncio cortado ao meio.
        let mut open = station(&[]);
        assert_eq!(open.security(), "WEP, quebrada em minutos");
        open.private = false;
        open.elements = vec![48, 200, 1];
        assert_eq!((open.security(), open.width()), ("Nenhuma: qualquer um entra e ouve", 20));
        // 6 GHz: a largura vem no fim do elemento do 802.11ax; no 802.11be, no dele.
        assert_eq!(station(&[(255, &[36, 0, 0, 2, 0, 0, 0, 37, 3, 39, 47, 0])]).width(), 160);
        assert_eq!(station(&[(255, &[106, 1, 0, 0, 0, 0, 4, 63, 95])]).width(), 320);
    }

    #[test]
    fn a_lista_do_windows() {
        let mut list = vec![0u8; 8 + 360 * 2];
        list[4] = 2;
        list[8] = 4;
        list[12..16].copy_from_slice(b"Casa");
        list[8 + 40..8 + 46].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        list[8 + 56..8 + 60].copy_from_slice(&(-60i32).to_le_bytes());
        list[8 + 92..8 + 96].copy_from_slice(&2_412_000u32.to_le_bytes());
        list[8 + 352..8 + 356].copy_from_slice(&720u32.to_le_bytes());
        list[8 + 356] = 5;
        list.extend(b"\x07\x03BR ");
        let all = stations(&list);
        assert_eq!((all.len(), all[0].ssid.as_str(), all[0].dbm, all[0].country().as_str(), all[1].ssid.as_str()), (2, "Casa", -60, "BR", ""));
        // Cortada, a lista não derruba nada.
        assert_eq!(stations(&list[..300]).len(), 0);
    }

    #[test]
    fn a_conexao_em_uso() {
        let mut d = vec![0u8; 604];
        d[0] = 1;
        d[520] = 4;
        d[524..528].copy_from_slice(b"Casa");
        d[560..566].copy_from_slice(&[0x10, 0x20, 0x30, 0x40, 0x50, 0x60]);
        d[568] = 10;
        d[576] = 90;
        d[580..584].copy_from_slice(&1_201_000u32.to_le_bytes());
        d[596] = 9;
        d[600] = 4;
        let lines = connected(&d, &[station(&[(48, PSK)])]);
        let value = |item: &str| lines.iter().find(|l| l.item == item).map_or("", |l| l.value.as_str());
        assert_eq!([value("Rede sem fio"), value("Autenticação"), value("Canal"), value("Força do sinal"), value("Outras redes no mesmo canal")], ["Casa", "WPA3 com senha (SAE)", "36", "-48 dBm", "0"]);
    }
}
