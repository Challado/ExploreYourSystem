//! Endereços, nomes, rotas e vizinhos de cada placa: o que a pilha IP do Windows sabe.

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_INCLUDE_WINS_INFO, GAA_FLAG_SKIP_ANYCAST, GetAdaptersAddresses, GetIfStackTable, GetIpForwardTable2, GetIpInterfaceEntry, GetIpNetTable2,
    IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_UNICAST_ADDRESS_LH, MIB_IPINTERFACE_ROW,
};
use windows::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows::Win32::Networking::WinSock::{ADDRESS_FAMILY, AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_INET, SOCKET_ADDRESS};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};

use super::{ADDRESSES, Entry, Line, NAMES, NEIGHBOURS, ROUTES, facts, line, yes_no};
use crate::sections::Key;

const FOREVER: u32 = u32::MAX;

/// Compilado só para conferir a tela, fora do Windows: ali duas das funções
/// existem de nome e derrubam o programa.
const MOCK: bool = cfg!(target_env = "gnu");

/// Uma placa de rede para o Windows: o que a pilha IP guarda dela.
#[derive(Default)]
pub struct Place {
    pub guid: String,
    pub index: u32,
    pub index_v6: u32,
    pub name: String,
    pub gateways: Vec<IpAddr>,
    pub dns: Vec<IpAddr>,
    /// Os endereços dela.
    own: Vec<IpAddr>,
    pub entries: Vec<Entry>,
}

/// # Safety
/// `address` precisa apontar para um sockaddr válido do tamanho da sua família.
pub unsafe fn ip_of(address: *const SOCKADDR) -> Option<IpAddr> {
    if address.is_null() {
        return None;
    }
    unsafe {
        let bytes = address as *const u8;
        match (*address).sa_family {
            family if family == AF_INET => Some(IpAddr::V4(Ipv4Addr::from(*(bytes.add(4) as *const [u8; 4])))),
            family if family == AF_INET6 => Some(IpAddr::V6(Ipv6Addr::from(*(bytes.add(8) as *const [u8; 16])))),
            _ => None,
        }
    }
}

unsafe fn socket(address: &SOCKET_ADDRESS) -> Option<IpAddr> {
    unsafe { ip_of(address.lpSockaddr) }
}

pub(super) fn inet(address: &SOCKADDR_INET) -> Option<IpAddr> {
    // SAFETY: a união tem o tamanho do maior endereço, e a família diz qual é.
    unsafe { ip_of(address as *const _ as *const SOCKADDR) }
}

/// Para que serve um endereço, pela faixa dele.
pub fn range(ip: IpAddr) -> &'static str {
    match ip {
        IpAddr::V4(ip) => match ip.octets() {
            [127, ..] => "da própria máquina",
            [169, 254, ..] => "automático: nenhum servidor DHCP respondeu",
            [10, ..] | [192, 168, ..] => "privado, só vale na rede local",
            [172, second, ..] if (16..32).contains(&second) => "privado, só vale na rede local",
            [100, second, ..] if (64..128).contains(&second) => "do provedor, repartido entre clientes (CGNAT)",
            [224..=239, ..] => "multidifusão",
            [0 | 240..=255, ..] | [192, 0, 2, _] | [198, 51, 100, _] | [203, 0, 113, _] => "reservado",
            _ => "público",
        },
        IpAddr::V6(ip) => match ip.segments() {
            [0, 0, 0, 0, 0, 0, 0, 0 | 1] => "da própria máquina",
            [first, ..] if first & 0xFFC0 == 0xFE80 => "do enlace, só vale entre vizinhos",
            [first, ..] if first & 0xFE00 == 0xFC00 => "privado, só vale na rede local",
            [first, ..] if first & 0xFF00 == 0xFF00 => "multidifusão",
            [0x2001, 0, ..] => "público, por túnel Teredo",
            [0x2002, ..] => "público, por túnel 6to4",
            [first, ..] if first & 0xE000 == 0x2000 => "público",
            _ => "reservado",
        },
    }
}

fn mask(prefix: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::MAX.checked_shl(32 - prefix.min(32) as u32).unwrap_or(0))
}

/// Quem deu o endereço: a origem do começo e a do fim dele.
fn origin(prefix: i32, suffix: i32, v6: bool) -> &'static str {
    match (prefix, suffix) {
        (1, _) => "Fixo, digitado à mão",
        (3, _) | (_, 3) => "DHCP",
        (4, 5) => "Roteador, com final aleatório (temporário, por privacidade)",
        (4, _) => "Roteador (autoconfiguração)",
        (2, _) if v6 => "Automático",
        (2, 2) => "Automático",
        (2, _) => "Automático (APIPA)",
        _ => "",
    }
}

fn condition(state: i32) -> &'static str {
    match state {
        0 => "Inválido",
        1 => "Em teste",
        2 => "Duplicado: outra máquina usa o mesmo",
        3 => "Em fim de uso",
        4 => "Em uso",
        _ => "",
    }
}

/// "2 dias e 3 h", "5 h 20 min", "40 s".
pub fn span(seconds: u64) -> String {
    match (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, minutes) => format!("{minutes} min"),
        (0, hours, minutes) => format!("{hours} h {minutes} min"),
        (1, hours, _) => format!("1 dia e {hours} h"),
        (days, hours, _) => format!("{days} dias e {hours} h"),
    }
}

fn lasting(seconds: u32) -> String {
    if seconds == FOREVER { "sem prazo".to_string() } else { span(seconds as u64) }
}

/// A ficha de um endereço da placa.
fn address_lines(ip: IpAddr, row: &IP_ADAPTER_UNICAST_ADDRESS_LH) -> Vec<Line> {
    let mut out = Vec::new();
    let prefix = row.OnLinkPrefixLength;
    out.push(line("Tipo", if ip.is_ipv4() { "IPv4" } else { "IPv6" }, range(ip)));
    if let IpAddr::V4(ip) = ip {
        let mask = mask(prefix);
        let (from, rest) = (u32::from(ip) & u32::from(mask), !u32::from(mask));
        out.push(line("Máscara", mask, format!("/{prefix}")));
        if prefix < 31 {
            out.push(line("Rede", format!("{}/{prefix}", Ipv4Addr::from(from)), format!("cabem {} máquinas", crate::perf::thousands(rest as u64 - 1))));
            out.push(line("Endereço de difusão", Ipv4Addr::from(from | rest), "fala com todas de uma vez"));
        }
    } else {
        out.push(line("Prefixo", format!("/{prefix}"), "quantos bits são da rede; o resto é da máquina"));
    }
    out.push(line("Origem", origin(row.PrefixOrigin.0, row.SuffixOrigin.0, ip.is_ipv6()), ""));
    out.push(line("Estado", condition(row.DadState.0), ""));
    out.push(line("Válido por", lasting(row.ValidLifetime), ""));
    if row.PreferredLifetime != row.ValidLifetime {
        out.push(line("Preferido por", lasting(row.PreferredLifetime), "depois disso as conexões novas usam outro"));
    }
    out.retain(|l| !l.value.is_empty());
    out
}

/// Os ajustes de IP de uma placa numa família.
fn interface(luid: NET_LUID_LH, family: ADDRESS_FAMILY) -> Option<MIB_IPINTERFACE_ROW> {
    let mut row = MIB_IPINTERFACE_ROW { Family: family, InterfaceLuid: luid, ..Default::default() };
    (!MOCK && unsafe { GetIpInterfaceEntry(&mut row) }.0 == 0).then_some(row)
}

fn interface_lines(row: &MIB_IPINTERFACE_ROW, v6: bool) -> Vec<Line> {
    let own = if row.UseAutomaticMetric != 0 { "calculada pelo Windows, conforme a velocidade" } else { "fixada à mão" };
    let mut out = vec![
        line("Conectada", yes_no(row.Connected != 0), ""),
        line("Métrica", row.Metric, format!("{own} · com duas placas ligadas, vale a menor")),
        line("Maior pacote (MTU)", if row.NlMtu == u32::MAX { "sem limite".to_string() } else { format!("{} bytes", crate::perf::thousands(row.NlMtu as u64)) }, ""),
        line("Encaminha pacotes de outras máquinas", yes_no(row.ForwardingEnabled != 0), "funciona como um roteador"),
        line("Rota padrão ignorada", yes_no(row.DisableDefaultRoutes != 0), ""),
    ];
    if v6 {
        let find = match row.RouterDiscoveryBehavior.0 {
            0 => "Desligada",
            1 => "Ligada",
            2 => "Quando o DHCP pede",
            _ => "",
        };
        out.push(line("Procura de roteador", find, ""));
        out.push(line("Endereços pelo DHCPv6", yes_no(row.ManagedAddressConfigurationSupported != 0), "o que o roteador anuncia"));
        out.push(line("Outros dados pelo DHCPv6", yes_no(row.OtherStatefulConfigurationSupported != 0), "o que o roteador anuncia"));
    }
    out.push(line("Testes de endereço duplicado", row.DadTransmits, "perguntas antes de usar um endereço"));
    out.push(line("Vizinho lembrado por", format!("{} s", row.ReachableTime / 1000), "depois disso o endereço físico é confirmado de novo"));
    out.retain(|l| !l.value.is_empty());
    out
}

/// O que o registro guarda dos ajustes de uma placa: de quem veio e até quando vale.
fn registry_lines(guid: &str, dhcp: bool) -> (Vec<Line>, Vec<Line>) {
    let (mut own, mut names) = (Vec::new(), Vec::new());
    let open = |path: &str| Key::open(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Services\{path}"), KEY_WOW64_64KEY);
    if let Some(key) = open(&format!(r"Tcpip\Parameters\Interfaces\{guid}")) {
        let time = |name: &str| key.dword(name).filter(|time| *time != 0 && *time < 0x7FFF_FFFF).map(|time| crate::process::local_time((time as i64 + 11_644_473_600) * 10_000_000));
        if dhcp {
            for (item, name, detail) in [
                ("Endereço obtido em", "LeaseObtainedTime", ""),
                ("Renova a partir de", "T1", "pede ao mesmo servidor DHCP"),
                ("Procura outro servidor a partir de", "T2", ""),
                ("Endereço vence em", "LeaseTerminatesTime", ""),
            ] {
                if let Some(time) = time(name) {
                    own.push(line(item, time, detail));
                }
            }
        }
        let fixed = key.text("NameServer");
        let from = if !fixed.trim().is_empty() { "Fixos, digitados à mão" } else if dhcp { "DHCP" } else { "" };
        names.push(line("Origem dos servidores", from, ""));
        // Os de IPv6 são gravados à parte, e podem ter outra origem.
        if let Some(v6) = open(&format!(r"Tcpip6\Parameters\Interfaces\{guid}")) {
            let from = match (v6.text("NameServer").trim().is_empty(), v6.text("Dhcpv6DNSServers").trim().is_empty()) {
                (false, _) => "Fixos, digitados à mão",
                (_, false) => "DHCPv6",
                _ => "",
            };
            names.push(line("Origem dos servidores de IPv6", from, ""));
        }
        names.push(line("Registra o nome desta máquina no DNS", yes_no(key.dword("RegistrationEnabled") != Some(0)), "em redes com domínio"));
        names.push(line("Domínio digitado à mão", key.text("Domain"), ""));
        names.push(line("Domínio dado pelo DHCP", key.text("DhcpDomain"), ""));
    }
    if let Some(key) = open(&format!(r"NetBT\Parameters\Interfaces\Tcpip_{guid}")) {
        let state = match key.dword("NetbiosOptions") {
            Some(0) => "Como o DHCP mandar",
            Some(1) => "Ligado",
            Some(2) => "Desligado",
            _ => "",
        };
        names.push(line("NetBIOS sobre TCP/IP", state, "o jeito antigo de achar máquinas pelo nome"));
    }
    // DNS cifrado por servidor (Windows 11).
    for (family, kind) in [("Doh", "IPv4"), ("Doh6", "IPv6")] {
        if let Some(key) = open(&format!(r"Dnscache\InterfaceSpecificParameters\{guid}\DohInterfaceSettings\{family}")) {
            for server in key.subkeys() {
                let on = Key::open(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Services\Dnscache\InterfaceSpecificParameters\{guid}\DohInterfaceSettings\{family}\{server}"), KEY_WOW64_64KEY)
                    .and_then(|key| key.qword("DohFlags"));
                names.push(line(format!("DNS cifrado (DoH) em {server}"), if on.unwrap_or(0) != 0 { "Ligado" } else { "Desligado" }, kind));
            }
        }
    }
    own.retain(|l| !l.value.is_empty());
    names.retain(|l| !l.value.is_empty());
    (own, names)
}

/// Lê uma lista encadeada da resposta do Windows.
unsafe fn chain<T>(mut at: *mut T, next: impl Fn(&T) -> *mut T, mut each: impl FnMut(&T)) {
    let mut left = 4096;
    while !at.is_null() && left > 0 {
        let item = unsafe { &*at };
        each(item);
        at = next(item);
        left -= 1;
    }
}

/// O que há sob cada placa.
pub fn places() -> Vec<Place> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_INCLUDE_WINS_INFO | GAA_FLAG_SKIP_ANYCAST;
    let mut buffer = vec![0u64; 4096];
    for _ in 0..4 {
        let mut bytes = (buffer.len() * 8) as u32;
        let first = buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        match unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(first), &mut bytes) } {
            0 => {
                let mut out = Vec::new();
                // SAFETY: a lista encadeada vive em `buffer`, que o Windows acabou de encher.
                unsafe { chain(first, |a| a.Next, |a| out.push(place(a))) };
                return out;
            }
            111 => buffer.resize((bytes as usize).div_ceil(8) + 256, 0),
            _ => break,
        }
    }
    Vec::new()
}

/// O nome da placa de cada endereço deste computador, e o de cada número de placa.
pub fn own_addresses() -> (HashMap<IpAddr, String>, HashMap<u32, String>) {
    let (mut cards, mut indexes) = (HashMap::new(), HashMap::new());
    for place in places() {
        cards.extend(place.own.iter().map(|ip| (*ip, place.name.clone())));
        indexes.extend([place.index, place.index_v6].into_iter().filter(|index| *index != 0).map(|index| (index, place.name.clone())));
    }
    (cards, indexes)
}

/// # Safety
/// `a` vem de `GetAdaptersAddresses`, com o buffer ainda vivo.
unsafe fn place(a: &IP_ADAPTER_ADDRESSES_LH) -> Place {
    const DHCP: u32 = 0x4;
    unsafe {
        let text = |p: windows::core::PWSTR| if p.is_null() { String::new() } else { p.to_string().unwrap_or_default() };
        let guid = if a.AdapterName.is_null() { String::new() } else { a.AdapterName.to_string().unwrap_or_default() };
        let mut out = Place { index: a.Anonymous1.Anonymous.IfIndex, index_v6: a.Ipv6IfIndex, name: text(a.FriendlyName), ..Default::default() };
        let dhcp = a.Anonymous2.Flags & DHCP != 0;
        let mut general = vec![line("DHCP", yes_no(dhcp), "com ele, o endereço vem de um servidor da rede")];
        if let Some(server) = socket(&a.Dhcpv4Server) {
            general.push(line("Servidor DHCP", server, ""));
        }
        let (lease, mut names) = registry_lines(&guid, dhcp);
        general.extend(lease);
        if let Some(server) = socket(&a.Dhcpv6Server) {
            general.push(line("Servidor DHCPv6", server, ""));
        }
        let duid = &a.Dhcpv6ClientDuid[..(a.Dhcpv6ClientDuidLength as usize).min(130)];
        if !duid.is_empty() {
            general.push(line("Identificador no DHCPv6 (DUID)", hex(duid), format!("IAID {}", a.Dhcpv6Iaid)));
        }
        chain(a.FirstGatewayAddress, |g| g.Next, |g| out.gateways.extend(socket(&g.Address)));
        for gateway in &out.gateways {
            general.push(line("Gateway", gateway, "por onde se sai para as outras redes"));
        }
        let mut wins = Vec::new();
        chain(a.FirstWinsServerAddress, |w| w.Next, |w| wins.extend(socket(&w.Address)));
        let mut sheets: Vec<(String, Vec<Line>)> = Vec::new();
        chain(a.FirstUnicastAddress, |u| u.Next, |u| {
            if let Some(ip) = socket(&u.Address) {
                out.own.push(ip);
                sheets.push((ip.to_string(), address_lines(ip, u)));
            }
        });
        let mut groups = Vec::new();
        chain(a.FirstMulticastAddress, |m| m.Next, |m| groups.extend(socket(&m.Address)));
        chain(a.FirstDnsServerAddress, |s| s.Next, |s| {
            // Os fec0:… são os DNS "de fábrica" do IPv6, que ninguém usa.
            if let Some(ip) = socket(&s.Address).filter(|ip| !ip.to_string().starts_with("fec0:")) {
                out.dns.push(ip);
            }
        });
        let mut dns: Vec<Line> = out.dns.iter().map(|server| line("Servidor DNS", server, known_dns(*server))).collect();
        dns.push(line("Sufixo desta conexão", text(a.DnsSuffix), "completa os nomes curtos"));
        chain(a.FirstDnsSuffix, |s| s.Next, |s| dns.push(line("Sufixo de pesquisa", String::from_utf16_lossy(&s.String).trim_end_matches('\0').split('\0').next().unwrap_or("").to_string(), "")));
        dns.append(&mut names);
        dns.extend(wins.iter().map(|server| line("Servidor WINS", server, "nomes do Windows antigo")));
        dns.retain(|l| !l.value.is_empty());

        out.entries.extend(facts(ADDRESSES, "", general));
        for (ip, lines) in sheets {
            out.entries.extend(facts(ADDRESSES, &ip, lines));
        }
        for (family, name) in [(AF_INET, "Ajustes do IPv4"), (AF_INET6, "Ajustes do IPv6")] {
            if let Some(row) = interface(a.Luid, family) {
                out.entries.extend(facts(ADDRESSES, name, interface_lines(&row, family == AF_INET6)));
            }
        }
        out.entries.extend(facts(ADDRESSES, "Grupos de multidifusão", groups.iter().map(|ip| line(ip.to_string(), group_name(*ip), "")).collect()));
        out.entries.extend(facts(NAMES, "", dns));
        out.guid = guid;
        out
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-")
}

/// Os servidores DNS públicos mais usados.
fn known_dns(ip: IpAddr) -> &'static str {
    match ip.to_string().as_str() {
        "8.8.8.8" | "8.8.4.4" | "2001:4860:4860::8888" | "2001:4860:4860::8844" => "Google",
        "1.1.1.1" | "1.0.0.1" | "2606:4700:4700::1111" | "2606:4700:4700::1001" => "Cloudflare",
        "9.9.9.9" | "149.112.112.112" | "2620:fe::fe" | "2620:fe::9" => "Quad9",
        "208.67.222.222" | "208.67.220.220" | "2620:119:35::35" | "2620:119:53::53" => "OpenDNS",
        "94.140.14.14" | "94.140.15.15" => "AdGuard",
        _ => range(ip),
    }
}

/// Quem usa cada grupo de multidifusão conhecido.
fn group_name(ip: IpAddr) -> &'static str {
    match ip.to_string().as_str() {
        "224.0.0.1" | "ff02::1" | "ff01::1" => "todas as máquinas da rede",
        "224.0.0.2" | "ff02::2" => "todos os roteadores",
        "224.0.0.22" | "ff02::16" => "inscrição nos grupos",
        "224.0.0.251" | "ff02::fb" => "nomes na rede local (mDNS)",
        "224.0.0.252" | "ff02::1:3" => "nomes na rede local (LLMNR)",
        "239.255.255.250" | "ff02::c" => "descoberta de aparelhos (SSDP)",
        "224.0.1.129" => "relógio de precisão (PTP)",
        text if text.starts_with("ff02::1:ff") => "procura de vizinhos",
        _ => "",
    }
}

// --- Rotas e vizinhos --------------------------------------------------------------------

/// Quem pôs a rota ali.
fn route_origin(protocol: i32) -> &'static str {
    match protocol {
        2 => "do Windows",
        3 => "fixada à mão",
        4 => "por aviso do roteador (ICMP)",
        8 => "RIP",
        13 => "OSPF",
        14 => "BGP",
        19 => "DHCP",
        10002..=10007 => "do Windows",
        _ => "",
    }
}

/// As rotas, com o número da placa de cada uma e se são de IPv6.
pub fn routes(metric: impl Fn(u32, bool) -> u32) -> Vec<(u32, Entry)> {
    let mut table = std::ptr::null_mut();
    if unsafe { GetIpForwardTable2(AF_UNSPEC, &mut table) }.0 != 0 || table.is_null() {
        return Vec::new();
    }
    // SAFETY: a tabela traz `NumEntries` linhas e é liberada logo abaixo.
    let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
    let mut out: Vec<(bool, u8, u32, IpAddr, Entry, u32)> = rows
        .iter()
        .filter_map(|row| {
            let to = inet(&row.DestinationPrefix.Prefix)?;
            let v6 = to.is_ipv6();
            let prefix = row.DestinationPrefix.PrefixLength;
            let direct = "direto, sem passar por roteador";
            let hop = inet(&row.NextHop).filter(|hop| !hop.is_unspecified()).map_or(direct.to_string(), |hop| hop.to_string());
            let cost = row.Metric + metric(row.InterfaceIndex, v6);
            let meaning = match (prefix, to) {
                (0, _) => "rota padrão: tudo o que não tem outra",
                (_, to) if to.is_multicast() => "multidifusão",
                (_, IpAddr::V4(Ipv4Addr::BROADCAST)) => "difusão",
                (32, IpAddr::V4(_)) | (128, IpAddr::V6(_)) => "uma máquina só",
                _ => "rede inteira",
            };
            let origin = route_origin(row.Protocol.0);
            let detail = [format!("métrica {cost}"), meaning.to_string(), origin.to_string()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            Some((v6, prefix, cost, to, (ROUTES, if v6 { "IPv6" } else { "IPv4" }.to_string(), line(format!("{to}/{prefix}"), hop, detail)), row.InterfaceIndex))
        })
        .collect();
    unsafe { FreeMibTable(table as *const c_void) };
    out.sort_by_key(|(v6, prefix, cost, to, ..)| (*v6, *prefix, *cost, *to));
    out.into_iter().map(|(.., entry, index)| (index, entry)).collect()
}

fn reach(state: i32) -> &'static str {
    match state {
        0 => "Não responde",
        1 => "Procurando",
        2 => "Confirmando",
        3 => "A confirmar",
        4 => "Lembrado, sem uso recente",
        5 => "Respondendo",
        6 => "Permanente",
        _ => "",
    }
}

/// Fala com um grupo, e não com um vizinho?
fn shared(mac: &[u8]) -> bool {
    mac.first().is_some_and(|first| first & 1 != 0)
}

/// O endereço físico de cada máquina da rede com que este computador falou.
pub fn physical() -> HashMap<IpAddr, String> {
    neighbours().into_iter().filter(|(_, (.., line))| line.value != "—").filter_map(|(_, (.., line))| Some((line.item.parse().ok()?, line.value))).collect()
}

/// As máquinas da rede com que este computador falou, com o número da placa.
pub fn neighbours() -> Vec<(u32, Entry)> {
    let mut table = std::ptr::null_mut();
    if unsafe { GetIpNetTable2(AF_UNSPEC, &mut table) }.0 != 0 || table.is_null() {
        return Vec::new();
    }
    // SAFETY: a tabela traz `NumEntries` linhas e é liberada logo abaixo.
    let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
    let mut out: Vec<(IpAddr, u32, Entry)> = rows
        .iter()
        .filter_map(|row| {
            let ip = inet(&row.Address)?;
            let mac = &row.PhysicalAddress[..(row.PhysicalAddressLength as usize).min(32)];
            // Os grupos estão em Endereços; aqui só máquinas.
            if ip.is_multicast() || shared(mac) || ip == IpAddr::V4(Ipv4Addr::BROADCAST) || (mac.iter().all(|b| *b == 0) && row.State.0 == 6) {
                return None;
            }
            // SAFETY: a união é um byte de sinais; o primeiro diz se é roteador.
            let router = unsafe { row.Anonymous.Flags } & 1 != 0;
            let detail = [reach(row.State.0), if router { "roteador" } else { "" }, if random(mac) { "endereço físico inventado (privacidade ou máquina virtual)" } else { "" }];
            let detail = detail.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            let value = if mac.is_empty() || mac.iter().all(|b| *b == 0) { "—".to_string() } else { hex(mac) };
            Some((ip, row.InterfaceIndex, (NEIGHBOURS, if ip.is_ipv6() { "IPv6" } else { "IPv4" }.to_string(), line(ip.to_string(), value, detail))))
        })
        .collect();
    unsafe { FreeMibTable(table as *const c_void) };
    out.sort_by_key(|(ip, ..)| *ip);
    out.into_iter().map(|(_, index, entry)| (index, entry)).collect()
}

/// O endereço físico foi inventado, e não dado pela fábrica?
pub fn random(mac: &[u8]) -> bool {
    mac.len() == 6 && mac[0] & 2 != 0
}

/// As placas que ficam por cima e por baixo de cada uma: (número, de cima, de baixo).
pub fn stack() -> Vec<(u32, u32)> {
    if MOCK {
        return Vec::new();
    }
    let mut table = std::ptr::null_mut();
    if unsafe { GetIfStackTable(&mut table) }.0 != 0 || table.is_null() {
        return Vec::new();
    }
    // SAFETY: a tabela traz `NumEntries` linhas e é liberada logo abaixo.
    let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
    let out = rows.iter().map(|row| (row.HigherLayerInterfaceIndex, row.LowerLayerInterfaceIndex)).filter(|(high, low)| *high != 0 && *low != 0).collect();
    unsafe { FreeMibTable(table as *const c_void) };
    out
}

/// A métrica de cada placa em cada família, para somar à das rotas.
pub fn metrics(places: &[Place]) -> HashMap<(u32, bool), u32> {
    let mut out = HashMap::new();
    for place in places {
        for (v6, family, index) in [(false, AF_INET, place.index), (true, AF_INET6, place.index_v6)] {
            let mut row = MIB_IPINTERFACE_ROW { Family: family, InterfaceIndex: index, ..Default::default() };
            if index != 0 && !MOCK && unsafe { GetIpInterfaceEntry(&mut row) }.0 == 0 {
                out.insert((index, v6), row.Metric);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn para_que_serve_cada_endereco() {
        let of = |text: &str| range(text.parse().unwrap());
        assert_eq!([of("192.168.0.4"), of("172.20.1.1"), of("172.33.1.1"), of("8.8.8.8")], [of("10.0.0.1"), of("10.0.0.1"), "público", "público"]);
        assert!(of("169.254.3.3").contains("DHCP") && of("100.70.1.1").contains("CGNAT"));
        assert_eq!([of("fe80::1"), of("fd00::1"), of("2804:14c::1"), of("::1")], ["do enlace, só vale entre vizinhos", "privado, só vale na rede local", "público", "da própria máquina"]);
    }

    #[test]
    fn mascaras_e_prazos() {
        assert_eq!([mask(24).to_string(), mask(0).to_string(), mask(32).to_string(), mask(20).to_string()], ["255.255.255.0", "0.0.0.0", "255.255.255.255", "255.255.240.0"]);
        assert_eq!([span(40), span(3700), span(90_000), span(200_000)], ["40 s", "1 h 1 min", "1 dia e 1 h", "2 dias e 7 h"]);
        assert_eq!(lasting(FOREVER), "sem prazo");
    }

    #[test]
    fn a_ficha_de_um_endereco() {
        let row = IP_ADAPTER_UNICAST_ADDRESS_LH { OnLinkPrefixLength: 24, ValidLifetime: 3600, PreferredLifetime: 3600, ..Default::default() };
        let lines = address_lines("192.168.1.20".parse().unwrap(), &row);
        let value = |item: &str| lines.iter().find(|l| l.item == item).map(|l| l.value.as_str());
        assert_eq!([value("Rede"), value("Endereço de difusão"), value("Válido por")], [Some("192.168.1.0/24"), Some("192.168.1.255"), Some("1 h 0 min")]);
        assert_eq!(value("Preferido por"), None);
    }

    #[test]
    fn vizinhos_e_grupos() {
        assert!(shared(&[0x01, 0, 0x5E, 0, 0, 1]) && !shared(&[0x40, 0, 0, 0, 0, 1]));
        assert!(random(&[0x42, 0, 0, 0, 0, 1]) && !random(&[0x40, 0, 0, 0, 0, 1]));
    }
}
