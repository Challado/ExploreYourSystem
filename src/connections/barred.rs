//! O que o firewall do Windows barrou há pouco. O núcleo guarda os últimos avisos dele, com o
//! programa, as pontas e o número da regra que barrou; aqui eles são lidos e somados.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WindowsFilteringPlatform::*;
use windows::Win32::Security::PSID;
use windows::core::PCWSTR;

use crate::kept::Kept;

/// Um aviso, como o Windows o deu.
#[derive(Clone, Default, PartialEq, Debug)]
struct Event {
    /// FILETIME.
    at: i64,
    protocol: u8,
    local: Option<IpAddr>,
    remote: Option<IpAddr>,
    ports: (u16, u16),
    program: String,
    user: String,
    /// Chegava de fora? `None` = ele não diz.
    inward: Option<bool>,
    filter: u64,
}

/// Os avisos iguais, somados.
#[derive(Clone, PartialEq, Debug)]
pub struct Barred {
    pub program: String,
    pub user: String,
    pub protocol: u8,
    pub local: Option<IpAddr>,
    pub local_port: u16,
    pub remote: Option<IpAddr>,
    pub remote_port: u16,
    pub inward: Option<bool>,
    /// O nome da regra que barrou.
    pub rule: String,
    pub times: u64,
    pub first: i64,
    pub last: i64,
}

impl Barred {
    pub fn key(&self) -> String {
        let ip = |ip: Option<IpAddr>| ip.map_or(String::new(), |ip| ip.to_string());
        format!("{}|{}|{}|{}|{}|{}|{:?}|{}", self.program, self.protocol, ip(self.local), self.local_port, ip(self.remote), self.remote_port, self.inward, self.rule)
    }
}

pub enum Found {
    List(Vec<Barred>),
    /// O Windows não respondeu, e por quê.
    Silent(&'static str),
}

/// O protocolo IP pelo número dele.
pub fn protocol(number: u8, v6: bool) -> String {
    match number {
        1 | 58 => if v6 { "ICMPv6" } else { "ICMP" }.to_string(),
        2 => "IGMP".to_string(),
        6 => if v6 { "TCPv6" } else { "TCP" }.to_string(),
        17 => if v6 { "UDPv6" } else { "UDP" }.to_string(),
        41 => "6in4".to_string(),
        47 => "GRE".to_string(),
        50 => "ESP".to_string(),
        51 => "AH".to_string(),
        other => format!("IP {other}"),
    }
}

/// Junta os iguais. A ponta que muda a cada tentativa (a porta que o Windows empresta a quem
/// começa) não conta: senão, cada tentativa seria uma linha.
fn gather(events: Vec<Event>, rule: impl Fn(u64) -> String, limit: usize) -> Vec<Barred> {
    let mut all: HashMap<String, Barred> = HashMap::new();
    for event in events {
        let (mut local_port, mut remote_port) = event.ports;
        match event.inward {
            Some(true) => remote_port = 0,
            Some(false) => local_port = 0,
            None => {}
        }
        let (at, program) = (event.at, event.program);
        let one = Barred { program, user: event.user, protocol: event.protocol, local: event.local, local_port, remote: event.remote, remote_port, inward: event.inward, rule: rule(event.filter), times: 0, first: at, last: at };
        let known = all.entry(one.key()).or_insert(one);
        known.times += 1;
        (known.first, known.last) = (known.first.min(at), known.last.max(at));
    }
    let mut out: Vec<Barred> = all.into_values().collect();
    out.sort_by_key(|one| (std::cmp::Reverse(one.last), one.key()));
    out.truncate(limit);
    out
}

/// # Safety
/// `raw` vem de `FwpmNetEventEnum1`, com o bloco ainda vivo.
unsafe fn event(raw: &FWPM_NET_EVENT1, drives: &[(String, String)]) -> Option<Event> {
    unsafe {
        if raw.r#type != FWPM_NET_EVENT_TYPE_CLASSIFY_DROP {
            return None;
        }
        let (head, drop) = (&raw.header, raw.Anonymous.classifyDrop.as_ref());
        let has = |flag: u32| head.flags & flag != 0;
        let v6 = head.ipVersion == FWP_IP_VERSION_V6;
        let versioned = has(FWPM_NET_EVENT_FLAG_IP_VERSION_SET);
        // No IPv4, o endereço vem como um número.
        let place = |flag: u32, four: u32, six: [u8; 16]| (has(flag) && versioned).then(|| if v6 { IpAddr::from(Ipv6Addr::from(six)) } else { IpAddr::from(Ipv4Addr::from(four)) });
        let mut program = String::new();
        if has(FWPM_NET_EVENT_FLAG_APP_ID_SET) && !head.appId.data.is_null() {
            let bytes = std::slice::from_raw_parts(head.appId.data, (head.appId.size as usize).min(65536));
            let wide: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
            program = with_letter(&String::from_utf16_lossy(&wide), drives);
        }
        let user = if has(FWPM_NET_EVENT_FLAG_USER_ID_SET) && !head.userId.is_null() { crate::process::account(PSID(head.userId.cast())) } else { String::new() };
        Some(Event {
            at: (head.timeStamp.dwHighDateTime as i64) << 32 | head.timeStamp.dwLowDateTime as i64,
            protocol: if has(FWPM_NET_EVENT_FLAG_IP_PROTOCOL_SET) { head.ipProtocol } else { 0 },
            local: place(FWPM_NET_EVENT_FLAG_LOCAL_ADDR_SET, head.Anonymous1.localAddrV4, head.Anonymous1.localAddrV6.byteArray16),
            remote: place(FWPM_NET_EVENT_FLAG_REMOTE_ADDR_SET, head.Anonymous2.remoteAddrV4, head.Anonymous2.remoteAddrV6.byteArray16),
            ports: (if has(FWPM_NET_EVENT_FLAG_LOCAL_PORT_SET) { head.localPort } else { 0 }, if has(FWPM_NET_EVENT_FLAG_REMOTE_PORT_SET) { head.remotePort } else { 0 }),
            program,
            user,
            inward: drop.and_then(|drop| direction(drop.msFwpDirection)),
            filter: drop.map_or(0, |drop| drop.filterId),
        })
    }
}

fn direction(code: u32) -> Option<bool> {
    match code {
        0x3900 => Some(true),
        0x3901 => Some(false),
        _ => None,
    }
}

/// O caminho vem todo em minúsculas, com o nome do dispositivo.
fn with_letter(path: &str, drives: &[(String, String)]) -> String {
    let start = |device: &str| path.get(..device.len()).is_some_and(|start| start.eq_ignore_ascii_case(device)) && path[device.len()..].starts_with('\\');
    drives.iter().find(|(device, _)| !device.is_empty() && start(device)).map_or_else(|| path.to_string(), |(device, letter)| format!("{letter}{}", &path[device.len()..]))
}

const CHUNK: u32 = 512;
/// Um computador muito procurado enche a memória do núcleo de avisos.
const MOST_EVENTS: usize = 20_000;
const MOST_ROWS: usize = 400;

/// # Safety
/// Tudo o que o Windows entrega é devolvido antes de sair, e nada dele escapa.
unsafe fn read() -> Found {
    const NO_ACCESS: u32 = 5;
    const NOT_KEPT: u32 = 0x8032_0013;
    /// `RPC_C_AUTHN_WINNT`.
    const WINNT: u32 = 10;
    let why = |code: u32| {
        Found::Silent(match code {
            NO_ACCESS => "o Windows só conta a um administrador",
            NOT_KEPT => "este Windows não está anotando o que o firewall barra",
            _ => "o firewall do Windows não respondeu",
        })
    };
    unsafe {
        let (mut engine, mut walk) = (HANDLE::default(), HANDLE::default());
        let code = FwpmEngineOpen0(PCWSTR::null(), WINNT, None, None, &mut engine);
        if code != 0 {
            return why(code);
        }
        let code = FwpmNetEventCreateEnumHandle0(engine, None, &mut walk);
        if code != 0 {
            FwpmEngineClose0(engine);
            return why(code);
        }
        let drives = crate::etwproc::drives();
        let (mut events, mut failed) = (Vec::new(), 0);
        while events.len() < MOST_EVENTS {
            let (mut list, mut count) = (std::ptr::null_mut::<*mut FWPM_NET_EVENT1>(), 0u32);
            let code = FwpmNetEventEnum1(engine, walk, CHUNK, &mut list, &mut count);
            if code != 0 {
                failed = code;
                break;
            }
            if !list.is_null() {
                events.extend(std::slice::from_raw_parts(list, count as usize).iter().filter_map(|one| event(one.as_ref()?, &drives)));
                FwpmFreeMemory0((&raw mut list).cast());
            }
            if count < CHUNK {
                break;
            }
        }
        FwpmNetEventDestroyEnumHandle0(engine, walk);
        // O nome de cada regra, uma vez só.
        let mut rules: HashMap<u64, String> = HashMap::new();
        for event in &events {
            rules.entry(event.filter).or_insert_with(|| {
                let mut filter = std::ptr::null_mut::<FWPM_FILTER0>();
                if event.filter == 0 || FwpmFilterGetById0(engine, event.filter, &mut filter) != 0 || filter.is_null() {
                    return String::new();
                }
                let name = (*filter).displayData.name;
                let name = if name.is_null() { String::new() } else { name.to_string().unwrap_or_default() };
                FwpmFreeMemory0((&raw mut filter).cast());
                name
            });
        }
        FwpmEngineClose0(engine);
        if failed != 0 && events.is_empty() {
            return why(failed);
        }
        Found::List(gather(events, |filter| rules.get(&filter).cloned().unwrap_or_default(), MOST_ROWS))
    }
}

pub static BARRED: Kept<Found> = Kept::new(Duration::from_secs(20), || if crate::compat::real_windows() { unsafe { read() } } else { Found::Silent("o firewall do Windows não respondeu") });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avisos_somados() {
        let ip = |text: &str| Some(text.parse().unwrap());
        let one = |at: i64, inward: Option<bool>, ports: (u16, u16)| Event { at, protocol: 6, local: ip("10.0.0.2"), remote: ip("1.1.1.1"), ports, program: "C:\\a.exe".into(), inward, filter: 7, ..Default::default() };
        // Três tentativas de fora na mesma porta, de portas emprestadas; e uma daqui para fora.
        let events = vec![one(30, Some(true), (445, 5001)), one(10, Some(true), (445, 5002)), one(20, Some(true), (445, 5003)), one(40, Some(false), (6000, 443))];
        let found = gather(events.clone(), |filter| format!("regra {filter}"), 10);
        assert_eq!(found.iter().map(|b| (b.local_port, b.remote_port, b.times, b.first, b.last)).collect::<Vec<_>>(), [(0, 443, 1, 40, 40), (445, 0, 3, 10, 30)]);
        assert_eq!(found[1].rule, "regra 7");
        assert_ne!(found[0].key(), found[1].key());
        // Sem saber o sentido, as duas portas ficam. E as mais novas é que cabem.
        assert_eq!(gather(vec![one(1, None, (1, 2)), one(2, None, (3, 2))], |_| String::new(), 1)[0].local_port, 3);
    }

    #[test]
    fn um_aviso_do_windows() {
        let mut path: Vec<u16> = "\\device\\harddiskvolume3\\b\\x.exe\0".encode_utf16().collect();
        let mut drop = FWPM_NET_EVENT_CLASSIFY_DROP1 { filterId: 9, msFwpDirection: 0x3900, ..Default::default() };
        let mut raw = FWPM_NET_EVENT1 { r#type: FWPM_NET_EVENT_TYPE_CLASSIFY_DROP, ..Default::default() };
        raw.header.flags = 1 | 2 | 4 | 8 | 32 | 256;
        raw.header.ipProtocol = 17;
        raw.header.Anonymous1.localAddrV4 = 0x0A00_0002;
        raw.header.Anonymous2.remoteAddrV4 = 0x0808_0404;
        (raw.header.localPort, raw.header.remotePort) = (1900, 53);
        raw.header.appId = FWP_BYTE_BLOB { size: path.len() as u32 * 2, data: path.as_mut_ptr().cast() };
        raw.header.timeStamp.dwHighDateTime = 1;
        raw.Anonymous.classifyDrop = &mut drop;
        let drives = [("\\Device\\HarddiskVolume3".to_string(), "C:".to_string())];
        let found = unsafe { event(&raw, &drives) }.unwrap();
        assert_eq!((found.local.unwrap().to_string(), found.remote.unwrap().to_string(), found.ports), ("10.0.0.2".into(), "8.8.4.4".into(), (1900, 0)));
        assert_eq!((found.program.as_str(), found.inward, found.filter, found.at), ("C:\\b\\x.exe", Some(true), 9, 1 << 32));
        raw.r#type = FWPM_NET_EVENT_TYPE_CLASSIFY_ALLOW;
        assert!(unsafe { event(&raw, &drives) }.is_none());
        assert_eq!([protocol(6, true), protocol(1, false), protocol(99, false)], ["TCPv6", "ICMP", "IP 99"]);
        match &*BARRED.wait() {
            Found::List(list) => println!("{} barradas; {:?}", list.len(), list.first()),
            Found::Silent(why) => println!("{why}"),
        }
    }
}
