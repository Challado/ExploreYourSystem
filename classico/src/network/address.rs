//! O que o TCP/IP sabe de cada placa: endereços, servidores, rotas e vizinhos.

use super::*;
use crate::reg::Key;
use crate::sys::{dotted, table, table_at, u16_at, u32_at, windows};

/// Para que serve um endereço, pela faixa dele.
pub fn range(ip: u32) -> &'static str {
    match ip.to_le_bytes() {
        [127, ..] => "da própria máquina",
        [169, 254, ..] => "automático: nenhum servidor DHCP respondeu",
        [10, ..] | [192, 168, ..] | [172, 16..=31, ..] => "privado, só vale na rede local",
        [100, 64..=127, ..] => "do provedor, repartido entre clientes (CGNAT)",
        [224..=239, ..] => "multidifusão",
        [0 | 240..=255, ..] | [192, 0, 2, _] | [198, 51, 100, _] | [203, 0, 113, _] => "reservado",
        _ => "público",
    }
}

pub fn range_v6(ip: &[u8]) -> &'static str {
    match (ip[0], ip[1]) {
        (0xFE, 0x80..=0xBF) => "do enlace, só vale entre vizinhos",
        (0xFE, 0xC0..) | (0xFC | 0xFD, _) => "privado, só vale na rede local",
        (0xFF, _) => "multidifusão",
        (0x20, 0x01) if ip[2..4] == [0, 0] => "público, por túnel Teredo",
        (0x20, 0x02) => "público, por túnel 6to4",
        (0x20..=0x3F, _) => "público",
        _ if ip[..15].iter().all(|b| *b == 0) => "da própria máquina",
        _ => "reservado",
    }
}

/// "2001:db8::1": a maior sequência de zeros vira "::".
pub fn text_v6(ip: &[u8]) -> String {
    let words: Vec<u16> = ip.chunks_exact(2).map(|w| u16::from_be_bytes([w[0], w[1]])).collect();
    let run = |from: usize| words[from..].iter().take_while(|w| **w == 0).count();
    let (mut start, mut length) = (0, 1);
    for from in 0..words.len() {
        if run(from) > length {
            (start, length) = (from, run(from));
        }
    }
    let part = |words: &[u16]| words.iter().map(|w| format!("{w:x}")).collect::<Vec<_>>().join(":");
    if length < 2 { part(&words) } else { format!("{}::{}", part(&words[..start]), part(&words[start + length..])) }
}

/// "10.0.0.1" (0 se não for um endereço), na ordem em que o Windows o guarda.
pub fn number(text: &str) -> u32 {
    let mut parts = [0u8; 4];
    let mut given = text.trim().split('.');
    for part in &mut parts {
        match given.next().and_then(|part| part.parse().ok()) {
            Some(value) => *part = value,
            None => return 0,
        }
    }
    if given.next().is_some() { 0 } else { u32::from_le_bytes(parts) }
}

fn bits(mask: u32) -> u32 {
    mask.count_ones()
}

/// A ficha de um endereço: a faixa, a rede e quantas máquinas cabem nela.
fn sheet(ip: u32, mask: u32) -> Vec<Entry> {
    let mut lines = vec![line(ADDRESSES, "Tipo", "IPv4", tr(range(ip)))];
    if mask != 0 {
        lines.push(line(ADDRESSES, "Máscara", dotted(mask), format!("/{}", bits(mask))));
    }
    if mask != 0 && bits(mask) < 31 {
        let rest = u32::from_be(!mask);
        lines.push(line(ADDRESSES, "Rede", format!("{}/{}", dotted(ip & mask), bits(mask)), fill("cabem {0} máquinas", &[&thousands(rest as u64 - 1)])));
        lines.push(line(ADDRESSES, "Endereço de difusão", dotted(ip | !mask), tr("fala com todas de uma vez")));
    }
    facts(&dotted(ip), lines)
}

/// Uma lista encadeada de endereços (`IP_ADDR_STRING`) dentro de `data`, que o Windows
/// escreveu em `base`: o endereço e a máscara.
fn chain(data: &[u8], base: usize, mut at: usize) -> Vec<(u32, u32)> {
    let text = |at: usize| number(&from_page(data.get(at..at + 16).unwrap_or_default()));
    let mut out = Vec::new();
    for _ in 0..64 {
        if text(at + 4) != 0 {
            out.push((text(at + 4), text(at + 20)));
        }
        match (u32_at(data, at) as usize).checked_sub(base) {
            Some(next) if next > 0 && next < data.len() => at = next,
            _ => break,
        }
    }
    out
}

/// Um prazo do DHCP, em segundos desde 1970.
fn lease(time: u32) -> String {
    if time == 0 || time >= 0x7FFF_FFFF { String::new() } else { moment((time as u64 + 11_644_473_600) * 10_000_000) }
}

/// Uma `IP_ADAPTER_INFO`, que começa em `at`.
fn card(data: &[u8], base: usize, at: usize) -> Card {
    let text = |from: usize, size: usize| from_page(data.get(at + from..at + from + size).unwrap_or_default()).trim().to_string();
    let first = |from: usize| chain(data, base, at + from).first().map_or(0, |(ip, _)| *ip);
    let mut out = Card { index: u32_at(data, at + 412), id: text(8, 260), ..Default::default() };
    let dhcp = u32_at(data, at + 420) != 0;
    let mut general = vec![line(ADDRESSES, "DHCP", yes_no(dhcp), tr("com ele, o endereço vem de um servidor da rede"))];
    if dhcp {
        let server = first(508);
        if server != 0 && server != u32::MAX {
            general.push(line(ADDRESSES, "Servidor DHCP", dotted(server), ""));
        }
        general.push(line(ADDRESSES, "Endereço obtido em", lease(u32_at(data, at + 632)), ""));
        general.push(line(ADDRESSES, "Endereço vence em", lease(u32_at(data, at + 636)), ""));
    }
    out.gateways = chain(data, base, at + 468).into_iter().map(|(ip, _)| ip).collect();
    general.extend(out.gateways.iter().map(|ip| line(ADDRESSES, "Gateway", dotted(*ip), tr("por onde se sai para as outras redes"))));
    out.entries.extend(facts("", general));
    for (ip, mask) in chain(data, base, at + 428) {
        out.entries.extend(sheet(ip, mask));
    }
    if u32_at(data, at + 548) != 0 {
        let wins = [552, 592].map(first).into_iter().filter(|ip| *ip != 0).map(|ip| line(NAMES, "Servidor WINS", dotted(ip), tr("nomes do Windows antigo")));
        out.entries.extend(facts("", wins.collect()));
    }
    out
}

/// O que o registro guarda dos ajustes de TCP/IP de uma placa, no NT.
fn registry(card: &Card) -> Vec<Entry> {
    let services = "System\\CurrentControlSet\\Services";
    let path = if windows().major >= 5 { format!("{services}\\Tcpip\\Parameters\\Interfaces\\{}", card.id) } else { format!("{services}\\{}\\Parameters\\Tcpip", card.id) };
    let mut out = Vec::new();
    if let Some(key) = Key::open(HKLM, &path) {
        let text = |name: &str| key.text(name).unwrap_or_default().trim().to_string();
        let dhcp = key.number("EnableDHCP") == Some(1);
        if dhcp {
            for (name, value, detail) in [("Renova a partir de", "T1", tr("pede ao mesmo servidor DHCP")), ("Procura outro servidor a partir de", "T2", String::new())] {
                out.push(line(ADDRESSES, name, lease(key.number(value).unwrap_or(0)), detail));
            }
        }
        let from = if !text("NameServer").is_empty() { "Fixos, digitados à mão" } else if dhcp { "DHCP" } else { "" };
        if card.dns.is_empty() {
            let given = if text("NameServer").is_empty() { text("DhcpNameServer") } else { text("NameServer") };
            out.extend(given.split([' ', ',']).filter(|server| number(server) != 0).map(|server| line(NAMES, "Servidor DNS", server, tr(range(number(server))))));
        }
        out.push(line(NAMES, "Origem dos servidores", if from.is_empty() { String::new() } else { tr(from) }, ""));
        if let Some(on) = key.number("RegistrationEnabled") {
            out.push(line(NAMES, "Registra o nome desta máquina no DNS", yes_no(on != 0), tr("em redes com domínio")));
        }
        out.push(line(NAMES, "Domínio digitado à mão", text("Domain"), ""));
        out.push(line(NAMES, "Domínio dado pelo DHCP", text("DhcpDomain"), ""));
    }
    if let Some(key) = Key::open(HKLM, &format!("{services}\\NetBT\\Parameters\\Interfaces\\Tcpip_{}", card.id)) {
        let state = match key.number("NetbiosOptions") {
            Some(0) => "Como o DHCP mandar",
            Some(1) => "Ligado",
            Some(2) => "Desligado",
            _ => "",
        };
        if !state.is_empty() {
            out.push(line(NAMES, "NetBIOS sobre TCP/IP", tr(state), tr("o jeito antigo de achar máquinas pelo nome")));
        }
    }
    facts("", out)
}

/// Os endereços IPv6 de cada placa, no XP: o número dela e a ficha.
fn sixes() -> Vec<(u32, Vec<Entry>)> {
    let Some((data, base)) = table_at(|to, size| unsafe { GetAdaptersAddresses(23, 0, 0, to, size) }) else { return Vec::new() };
    parse_sixes(&data, base)
}

fn parse_sixes(data: &[u8], base: usize) -> Vec<(u32, Vec<Entry>)> {
    let place = |pointer: u32| (pointer as usize).checked_sub(base).filter(|at| pointer != 0 && *at < data.len());
    let (mut out, mut next, mut left) = (Vec::new(), Some(0), 64);
    while let Some(at) = next.filter(|_| left > 0) {
        left -= 1;
        let (mut entries, mut address) = (Vec::new(), place(u32_at(data, at + 16)));
        while let Some(one) = address.filter(|_| entries.len() < 256) {
            let ip = place(u32_at(data, one + 12)).filter(|ip| u16_at(data, *ip) == 23).and_then(|ip| data.get(ip + 8..ip + 24));
            if let Some(ip) = ip {
                let [prefix, suffix, state, valid] = [20, 24, 28, 32].map(|field| u32_at(data, one + field));
                let from = match (prefix, suffix) {
                    (1, _) => "Fixo, digitado à mão",
                    (3, _) | (_, 3) => "DHCP",
                    (4, 5) => "Roteador, com final aleatório (temporário, por privacidade)",
                    (4, _) => "Roteador (autoconfiguração)",
                    _ => "Automático",
                };
                let state = ["Inválido", "Em teste", "Duplicado: outra máquina usa o mesmo", "Em fim de uso", "Em uso"].get(state as usize).copied();
                let lasting = if valid == u32::MAX { tr("sem prazo") } else { span(valid as u64) };
                entries.extend(facts(
                    &text_v6(ip),
                    vec![
                        line(ADDRESSES, "Tipo", "IPv6", tr(range_v6(ip))),
                        line(ADDRESSES, "Origem", tr(from), ""),
                        line(ADDRESSES, "Estado", state.map_or(String::new(), tr), ""),
                        line(ADDRESSES, "Válido por", lasting, ""),
                    ],
                ));
            }
            address = place(u32_at(data, one + 8));
        }
        let own = u32_at(data, at + 4);
        out.push((if own != 0 { own } else { u32_at(data, at + 72) }, entries));
        next = place(u32_at(data, at + 8));
    }
    out
}

/// O destino, por onde se vai e de quem é a rota: linhas `MIB_IPFORWARDROW`.
fn routes(data: &[u8]) -> Vec<(u32, Entry)> {
    let mut rows: Vec<&[u8]> = data.get(4..).unwrap_or_default().chunks_exact(56).take(u32_at(data, 0) as usize).collect();
    rows.sort_by_key(|row| (bits(u32_at(row, 4)), u32_at(row, 36), u32::from_be(u32_at(row, 0))));
    rows.into_iter()
        .map(|row| {
            let [to, mask, hop, index, kind, protocol, metric] = [0, 4, 12, 16, 20, 24, 36].map(|at| u32_at(row, at));
            let meaning = match (bits(mask), to) {
                (0, _) => "rota padrão: tudo o que não tem outra",
                (_, u32::MAX) => "difusão",
                _ if to as u8 & 0xF0 == 224 => "multidifusão",
                (32, _) => "uma máquina só",
                _ => "rede inteira",
            };
            let origin = match protocol {
                2 => "do Windows",
                3 => "fixada à mão ou pelo DHCP",
                4 => "por aviso do roteador (ICMP)",
                8 => "RIP",
                13 => "OSPF",
                14 => "BGP",
                _ => "",
            };
            // Tipo 3: o destino está na própria rede, e o "por onde" é a própria placa.
            let hop = if kind == 3 || hop == 0 { tr("direto, sem passar por roteador") } else { dotted(hop) };
            let origin = if origin.is_empty() { String::new() } else { tr(origin) };
            let detail = joined(&[fill("métrica {0}", &[&metric.to_string()]), tr(meaning), origin]);
            (index, (String::new(), line(ROUTES, &format!("{}/{}", dotted(to), bits(mask)), hop, detail)))
        })
        .collect()
}

/// As máquinas da rede com que esta falou há pouco: linhas `MIB_IPNETROW`.
fn neighbours(data: &[u8]) -> Vec<(u32, Entry)> {
    data.get(4..)
        .unwrap_or_default()
        .chunks_exact(24)
        .take(u32_at(data, 0) as usize)
        .filter_map(|row| {
            let mac = &row[8..8 + (u32_at(row, 4) as usize).min(8)];
            // O 2 é o de quem não respondeu; os grupos e a difusão não são vizinhos.
            let (ip, kind) = (u32_at(row, 16), u32_at(row, 20));
            if kind == 2 || mac.first().is_none_or(|first| first & 1 != 0) {
                return None;
            }
            let state = if kind == 4 { tr("Permanente") } else { String::new() };
            Some((u32_at(row, 0), (String::new(), line(NEIGHBOURS, &dotted(ip), hex(mac), state))))
        })
        .collect()
}

/// O endereço físico de cada máquina da rede com que esta falou há pouco.
pub fn physical() -> Vec<(u32, String)> {
    let data = table(|to, size| unsafe { GetIpNetTable(to, size, 1) }).unwrap_or_default();
    let rows = data.get(4..).unwrap_or_default().chunks_exact(24).take(u32_at(&data, 0) as usize);
    rows.filter(|row| u32_at(row, 20) != 2 && u32_at(row, 4) == 6 && row[8] & 1 == 0).map(|row| (u32_at(row, 16), hex(&row[8..14]))).collect()
}

/// Os endereços deste computador, com o nome da placa de cada um.
pub fn own() -> Vec<(u32, String)> {
    let data = table(|to, size| unsafe { GetIpAddrTable(to, size, 1) }).unwrap_or_default();
    let names = names();
    let rows = data.get(4..).unwrap_or_default().chunks_exact(24).take(u32_at(&data, 0) as usize);
    rows.map(|row| (u32_at(row, 0), names.iter().find(|(index, _)| *index == u32_at(row, 4)).map_or(String::new(), |(_, name)| name.clone()))).filter(|(ip, _)| *ip != 0).collect()
}

/// O servidor a quem se pergunta um nome.
pub fn name_server() -> Option<u32> {
    let of_cards = || cards().into_iter().flat_map(|card| card.dns).next();
    servers().into_iter().find(|ip| *ip != 0).or_else(of_cards)
}

/// O número e o nome de cada placa na lista do TCP/IP.
pub fn names() -> Vec<(u32, String)> {
    let data = table(|to, size| unsafe { GetIfTable(to, size, 1) }).unwrap_or_default();
    let rows = data.get(4..).unwrap_or_default().chunks_exact(860).take(u32_at(&data, 0) as usize);
    rows.map(|row| (u32_at(row, 512), from_page(&row[604..]).trim().to_string())).collect()
}

/// Os servidores DNS que valem para o computador inteiro: os que o TCP/IP diz (98, Me e NT
/// em diante) ou, sem ele, os do registro. Depois do endereço de cada um, a máscara, que é 0.
pub fn servers() -> Vec<u32> {
    let mut out: Vec<u32> = table_at(|to, size| unsafe { GetNetworkParams(to, size) }).map_or(Vec::new(), |(data, base)| fixed(&data, base));
    if out.is_empty() {
        let services = "System\\CurrentControlSet\\Services";
        let key = Key::open(HKLM, &if windows().nt { format!("{services}\\Tcpip\\Parameters") } else { format!("{services}\\VxD\\MSTCP") });
        let text = |name: &str| key.as_ref().and_then(|key| key.text(name)).filter(|text| !text.trim().is_empty());
        let given = text("NameServer").or_else(|| text("DhcpNameServer")).unwrap_or_default();
        out = given.split([' ', ',']).map(number).filter(|ip| *ip != 0).collect();
    }
    out
}

/// A lista dentro de uma `FIXED_INFO`.
fn fixed(data: &[u8], base: usize) -> Vec<u32> {
    if data.len() >= 584 { chain(data, base, 268).into_iter().map(|(ip, _)| ip).collect() } else { Vec::new() }
}

/// O que há sob cada placa que o TCP/IP usa.
pub fn cards() -> Vec<Card> {
    let mut cards: Vec<Card> = Vec::new();
    if let Some((data, base)) = table_at(|to, size| unsafe { GetAdaptersInfo(to, size) }) {
        let mut next = Some(0);
        while let Some(at) = next.filter(|_| data.len() >= 640 && cards.len() < 64) {
            cards.push(card(&data, base, at));
            next = (u32_at(&data, at) as usize).checked_sub(base).filter(|next| *next > at && next + 640 <= data.len());
        }
    }
    // As interfaces que só a tabela de endereços conhece.
    let known = table(|to, size| unsafe { GetIpAddrTable(to, size, 1) }).unwrap_or_default();
    for row in known.get(4..).unwrap_or_default().chunks_exact(24).take(u32_at(&known, 0) as usize) {
        let (ip, index, mask) = (u32_at(row, 0), u32_at(row, 4), u32_at(row, 8));
        if ip != 0 && !cards.iter().any(|card| card.index == index && card.entries.iter().any(|(part, _)| *part == dotted(ip))) {
            match cards.iter_mut().find(|card| card.index == index) {
                Some(card) => card.entries.extend(sheet(ip, mask)),
                None => cards.push(Card { index, entries: sheet(ip, mask), ..Default::default() }),
            }
        }
    }
    let found = table(|to, size| unsafe { GetIpForwardTable(to, size, 0) }).map_or(Vec::new(), |data| routes(&data));
    let near = table(|to, size| unsafe { GetIpNetTable(to, size, 1) }).map_or(Vec::new(), |data| neighbours(&data));
    let sixes = if windows().nt { sixes() } else { Vec::new() };
    let general = servers();
    for card in &mut cards {
        // O DNS de cada placa: `IP_PER_ADAPTER_INFO`, do 2000 em diante.
        if let Some((data, base)) = table_at(|to, size| unsafe { GetPerAdapterInfo(card.index, to, size) }).filter(|(data, _)| data.len() >= 52) {
            card.dns = chain(&data, base, 12).into_iter().map(|(ip, _)| ip).collect();
            let servers = card.dns.iter().map(|ip| line(NAMES, "Servidor DNS", dotted(*ip), tr(range(*ip)))).collect();
            card.entries.extend(facts("", servers));
            if u32_at(&data, 0) != 0 {
                card.entries.extend(facts("", vec![line(ADDRESSES, "Dá-se um endereço sem o DHCP", yes_no(true), if u32_at(&data, 4) != 0 { tr("é o que está em uso agora (APIPA)") } else { "APIPA".to_string() })]));
            }
        }
        if windows().nt && !card.id.is_empty() {
            card.entries.extend(registry(card));
        }
        if card.dns.is_empty() {
            // Antes do 2000 os servidores são do computador: a placa usa os mesmos.
            card.dns = general.clone();
        }
        card.entries.extend(sixes.iter().filter(|(index, _)| *index == card.index).flat_map(|(_, entries)| entries.iter().cloned()));
        card.entries.extend(found.iter().chain(&near).filter(|(index, _)| *index == card.index).map(|(_, entry)| entry.clone()));
    }
    cards
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(entries: &[Entry], name: &str) -> String {
        entries.iter().find(|(_, l)| l.1 == name).map_or(String::new(), |(_, l)| l.2.clone())
    }

    #[test]
    fn enderecos_e_faixas() {
        assert_eq!([number("192.168.0.4"), number("x"), number("1.2.3.4.5")], [u32::from_le_bytes([192, 168, 0, 4]), 0, 0]);
        let of = |text: &str| range(number(text));
        assert_eq!([of("172.20.1.1"), of("172.33.1.1"), of("169.254.3.3")], [of("10.0.0.1"), "público", "automático: nenhum servidor DHCP respondeu"]);
        let ip = [0x20, 1, 0xD, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        assert_eq!((text_v6(&ip).as_str(), text_v6(&[0; 16]).as_str(), range_v6(&ip)), ("2001:db8::1", "::", "público"));
        let entries = sheet(number("10.1.2.3"), number("255.255.252.0"));
        assert_eq!([value(&entries, "Rede"), value(&entries, "Endereço de difusão"), value(&entries, "Máscara")], ["10.1.0.0/22", "10.1.3.255", "255.255.252.0"]);
    }

    /// Uma `IP_ADAPTER_INFO` com dois endereços: o segundo, depois dela.
    #[test]
    fn ficha_de_uma_placa() {
        const BASE: usize = 0x10000;
        let mut data = vec![0u8; 680];
        let mut put = |at: usize, bytes: &[u8]| data[at..at + bytes.len()].copy_from_slice(bytes);
        put(8, b"{4D36}");
        put(412, &[3]);
        put(420, &[1]);
        put(428, &(BASE as u32 + 640).to_le_bytes());
        put(432, b"10.0.0.7");
        put(448, b"255.255.255.0");
        put(472, b"10.0.0.1");
        put(512, b"10.0.0.2");
        put(632, &1_000_000_000u32.to_le_bytes());
        put(644, b"10.0.0.8");
        put(660, b"255.255.255.0");
        let card = card(&data, BASE, 0);
        assert_eq!((card.index, card.id.as_str(), card.gateways.clone()), (3, "{4D36}", vec![number("10.0.0.1")]));
        assert_eq!([value(&card.entries, "DHCP"), value(&card.entries, "Servidor DHCP"), value(&card.entries, "Gateway")], ["Sim", "10.0.0.2", "10.0.0.1"]);
        assert!(card.entries.iter().any(|(part, _)| part == "10.0.0.8") && !value(&card.entries, "Endereço obtido em").is_empty());
        assert!(chain(&[0; 10], 0, 0).is_empty());
    }

    /// Uma `FIXED_INFO` com dois servidores: o segundo, depois dela.
    #[test]
    fn servidores_dns_do_computador() {
        const BASE: usize = 0x10000;
        let mut data = vec![0u8; 624];
        data[268..272].copy_from_slice(&(BASE as u32 + 584).to_le_bytes());
        data[272..280].copy_from_slice(b"10.0.0.2");
        data[588..596].copy_from_slice(b"10.0.0.3");
        assert_eq!(fixed(&data, BASE), [number("10.0.0.2"), number("10.0.0.3")]);
        assert!(fixed(&data[..300], BASE).is_empty());
        std::println!("servidores DNS: {:?}", servers().into_iter().map(dotted).collect::<Vec<_>>());
    }

    #[test]
    fn rotas_e_vizinhos() {
        let mut data = vec![0u8; 4 + 56 * 2];
        data[0] = 2;
        for (i, (to, mask, hop, kind, metric)) in [("10.0.0.0", "255.0.0.0", "10.0.0.7", 3u8, 20u8), ("0.0.0.0", "0.0.0.0", "10.0.0.1", 4, 1)].into_iter().enumerate() {
            let row = &mut data[4 + 56 * i..][..56];
            row[..4].copy_from_slice(&number(to).to_le_bytes());
            row[4..8].copy_from_slice(&number(mask).to_le_bytes());
            row[12..16].copy_from_slice(&number(hop).to_le_bytes());
            (row[16], row[20], row[24], row[36]) = (2, kind, 3, metric);
        }
        let list = routes(&data);
        assert_eq!(list.iter().map(|(_, (_, l))| (l.1.as_str(), l.2.as_str())).collect::<Vec<_>>(), [("0.0.0.0/0", "10.0.0.1"), ("10.0.0.0/8", "direto, sem passar por roteador")]);
        assert_eq!(list[0].1.1.3, "métrica 1 · rota padrão: tudo o que não tem outra · fixada à mão ou pelo DHCP");
        let mut data = vec![0u8; 4 + 24 * 2];
        data[0] = 2;
        for (i, (kind, first)) in [(3u8, 0u8), (4, 1)].into_iter().enumerate() {
            let row = &mut data[4 + 24 * i..][..24];
            (row[0], row[4], row[8], row[13], row[16], row[20]) = (2, 6, first, 0xAB, 10, kind);
        }
        let list = neighbours(&data);
        assert_eq!((list.len(), list[0].1.1.2.as_str()), (1, "00-00-00-00-00-AB"));
        assert!(routes(&[]).is_empty() && neighbours(&[9, 0, 0, 0]).is_empty());
    }

    #[test]
    fn enderecos_ipv6_do_xp() {
        const BASE: usize = 0x20000;
        let mut data = vec![0u8; 144 + 48 + 28];
        let mut put = |at: usize, value: u32| data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        put(4, 7);
        put(16, BASE as u32 + 144);
        put(144 + 12, BASE as u32 + 192);
        put(144 + 20, 4);
        put(144 + 24, 4);
        put(144 + 28, 4);
        put(144 + 32, u32::MAX);
        put(192, 23);
        put(200, 0x80FE);
        data[215] = 9;
        let found = parse_sixes(&data, BASE);
        assert_eq!((found.len(), found[0].0, found[0].1[0].0.as_str()), (1, 7, "fe80::9"));
        assert_eq!([value(&found[0].1, "Origem"), value(&found[0].1, "Estado"), value(&found[0].1, "Válido por")], ["Roteador (autoconfiguração)", "Em uso", "sem prazo"]);
        assert!(parse_sixes(&[], 0).iter().all(|(_, entries)| entries.is_empty()));
    }
}
