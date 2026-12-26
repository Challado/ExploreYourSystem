//! A seção Conexões: cada ponta de TCP e de UDP deste computador, de quem é, desde quando está
//! aberta, com quem fala e quanto trafega. O que custa a descobrir (o serviço dono, o nome do
//! destino, a resposta do firewall) é perguntado noutra thread, uma vez por conexão.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::offset_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::WindowsFirewall::{INetFwMgr, NET_FW_IP_PROTOCOL_TCP, NET_FW_IP_PROTOCOL_UDP, NET_FW_IP_VERSION_V4, NET_FW_IP_VERSION_V6, NetFwMgr};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, GetNameInfoW, IN6_ADDR, IN_ADDR, NI_NAMEREQD, SOCKADDR_IN, SOCKADDR_IN6, WSACleanup, WSADATA, WSAStartup, getservbyport, socklen_t};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::{VARIANT, VariantToBoolean};
use windows::core::{BSTR, PCSTR};

use crate::etwnet::{Flow, Tally};
use crate::metrics::Metrics;
use crate::network::span;
use crate::perf::{bit_rate, bytes, net_bits, thousands};
use crate::sections::{Data, Row, name_of, path_of};

/// Compilado só para conferir a tela, fora do Windows: ali estas perguntas derrubam o programa.
const MOCK: bool = cfg!(target_env = "gnu");

/// Medir a demora e as repetições de cada conexão TCP: só se a pessoa ligar.
pub const DELAY_KEY: &str = "net.delay";
pub const DELAY_LABEL: &str = "Medir a demora de cada conexão TCP";
static DELAY: AtomicBool = AtomicBool::new(false);

pub fn measures_delay() -> bool {
    DELAY.load(Ordering::Relaxed)
}

pub fn set_delay(on: bool) {
    DELAY.store(on, Ordering::Relaxed);
}

pub const CELL_FIREWALL: usize = 19;
pub const CELL_SERVICE: usize = 8;
pub const CELL_WAY: usize = 22;
pub const CELL_COMPANY: usize = 24;
pub const CELL_USER: usize = 25;
pub const CELL_VERDICT: usize = 27;
pub const CELL_SIGNER: usize = 28;
const NOT_MEASURED: &str = "não medido";

/// A linha do Windows, guardada inteira: só com ela ele diz de que serviço a conexão é.
#[derive(Clone, Copy)]
enum Owner {
    Tcp(MIB_TCPROW_OWNER_MODULE),
    Tcp6(MIB_TCP6ROW_OWNER_MODULE),
    Udp(MIB_UDPROW_OWNER_MODULE),
    Udp6(MIB_UDP6ROW_OWNER_MODULE),
}

/// Uma ponta de conexão.
#[derive(Clone)]
pub struct Socket {
    pub tcp: bool,
    pub local: IpAddr,
    pub local_port: u16,
    /// O número da placa de um endereço que só vale nela (`fe80::…`).
    scope: u32,
    pub remote: Option<(IpAddr, u16)>,
    remote_scope: u32,
    state: u32,
    pub pid: u32,
    /// FILETIME de quando se abriu (0 = o Windows não diz).
    pub since: i64,
    owner: Owner,
}

impl Socket {
    fn kind(&self) -> &'static str {
        match (self.tcp, self.local.is_ipv6()) {
            (true, false) => "TCP",
            (true, true) => "TCPv6",
            (false, false) => "UDP",
            (false, true) => "UDPv6",
        }
    }

    fn address(ip: IpAddr, scope: u32) -> String {
        if scope == 0 { ip.to_string() } else { format!("{ip}%{scope}") }
    }

    fn ends(&self) -> [String; 4] {
        let (to, to_port) = self.remote.map_or(Default::default(), |(ip, port)| (Self::address(ip, self.remote_scope), port.to_string()));
        [Self::address(self.local, self.scope), self.local_port.to_string(), to, to_port]
    }

    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.kind(), self.ends().join("|"), self.pid)
    }

    /// À espera de quem chegue: porta TCP que escuta, ou qualquer UDP.
    pub fn waits(&self) -> bool {
        !self.tcp || self.state == 2
    }

    /// Só este próprio computador chega a ela.
    fn inward(&self) -> bool {
        self.local.is_loopback()
    }

    /// A conexão no texto do histórico.
    pub fn text(&self, name: &str) -> String {
        let [from, from_port, to, to_port] = self.ends();
        format!("{name}: {from}:{from_port} → {to}:{to_port} ({})", self.kind())
    }
}

/// Lê uma tabela do IP Helper. O buffer é alinhado a 8 bytes, como as linhas que trazem a hora.
fn table(read: impl Fn(Option<*mut c_void>, &mut u32) -> u32) -> Option<Vec<u64>> {
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let mut size = 0u32;
    read(None, &mut size);
    for _ in 0..4 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8) + 64];
        size = (buf.len() * 8) as u32;
        match read(Some(buf.as_mut_ptr() as *mut c_void), &mut size) {
            0 => return Some(buf),
            ERROR_INSUFFICIENT_BUFFER => continue,
            _ => return None,
        }
    }
    None
}

/// As linhas de uma tabela lida por `table`, que começam em `from`.
///
/// # Safety
/// `T` é a linha dessa tabela.
unsafe fn rows<T>(buf: &[u64], from: usize) -> &[T] {
    let count = (buf[0] as u32 as usize).min((buf.len() * 8 - from) / size_of::<T>().max(1));
    unsafe { std::slice::from_raw_parts((buf.as_ptr() as *const u8).add(from) as *const T, count) }
}

/// As portas vêm em ordem de rede, nos 16 bits baixos.
fn port(raw: u32) -> u16 {
    u16::from_be(raw as u16)
}

pub const OF_PROCESS: crate::sheet::Shape = crate::sheet::Shape {
    key: "details.connections",
    columns: &[
        ("Tipo", 60, false),
        ("De", 160, false),
        ("Porta de origem", 90, true),
        ("Para", 160, false),
        ("Porta de destino", 90, true),
        ("Estado", 100, false),
        ("Nome do destino", 200, false),
        ("Serviço da porta", 110, false),
        ("Aberta em", 140, false),
        ("Aberta há", 100, true),
    ],
    every: 3,
    folders: false,
};

/// As conexões e as portas de um processo, para os Detalhes dele. Chamada fora da thread da tela.
pub fn of_process(pid: u32) -> crate::sheet::Page {
    use crate::sheet::{Page, raw, row, value};
    let mut own: Vec<Socket> = sockets().into_iter().filter(|socket| socket.pid == pid).collect();
    if own.is_empty() {
        return Page::notice("Ele não tem conexões nem portas abertas.");
    }
    own.sort_by_key(|socket| (socket.waits(), socket.key()));
    let names = gather(crate::network::cached_addresses().into_iter().chain(crate::etwnet::answers()));
    let now = crate::metrics::filetime_now();
    let rows = own.iter().map(|socket| {
        let [from, from_port, to, to_port] = socket.ends();
        let far = socket.remote.and_then(|(ip, _)| names.get(&ip).cloned()).unwrap_or_default();
        let service = match socket.remote {
            Some((_, port)) if !socket.waits() => Some(port_name(port, socket.tcp)).filter(|name| !name.is_empty()).unwrap_or_else(|| port_name(socket.local_port, socket.tcp)),
            _ => port_name(socket.local_port, socket.tcp),
        };
        let age = (now - socket.since).max(0) / 10_000_000;
        let port = |text: String| {
            let order = text.parse().unwrap_or(0.0);
            value(text, order)
        };
        row(if socket.waits() { "Portas em escuta" } else { "Conexões abertas" }, [
            raw(socket.kind()),
            raw(from),
            port(from_port),
            raw(to),
            port(to_port),
            raw(state(socket.state)),
            raw(far),
            raw(service),
            value(crate::process::local_time(socket.since), socket.since as f64),
            value(if socket.since > 0 { span(age as u64) } else { String::new() }, age as f64),
        ])
    });
    Page { rows: rows.collect(), pending: false }
}

/// Quantas conexões cada processo tem abertas e em quantas portas espera por outras.
static COUNTS: crate::kept::Kept<HashMap<u32, (u32, u32)>> = crate::kept::Kept::new(std::time::Duration::from_secs(3), || {
    let mut out: HashMap<u32, (u32, u32)> = HashMap::new();
    for socket in sockets() {
        let (open, ports) = out.entry(socket.pid).or_default();
        *(if socket.waits() { ports } else { open }) += 1;
    }
    out
});

/// (conexões abertas, portas em escuta) de um processo; `None` enquanto não chega.
pub fn counts(pid: u32) -> Option<(u32, u32)> {
    Some(COUNTS.get()?.get(&pid).copied().unwrap_or_default())
}

/// Onde cada serviço espera por ligações ("TCP 135") e quantas conexões tem abertas, pelo processo e
/// pelo nome dele em minúsculas. `hosts` diz quantos serviços há em cada processo: num só dele o
/// nome fica vazio; nos divididos, pergunta-se ao Windows de quem é cada porta.
pub fn of_services(hosts: &HashMap<u32, usize>) -> HashMap<(u32, String), (Vec<String>, usize)> {
    let mut found: HashMap<(u32, String), (std::collections::BTreeMap<(bool, u16), bool>, usize)> = HashMap::new();
    for socket in sockets() {
        let Some(count) = hosts.get(&socket.pid) else { continue };
        let name = if *count == 1 { String::new() } else { owner_name(&socket.owner).to_lowercase() };
        let (ports, open) = found.entry((socket.pid, name)).or_default();
        if socket.waits() {
            // A mesma porta pode estar em vários endereços: basta um que os outros alcancem.
            let inward = ports.entry((!socket.tcp, socket.local_port)).or_insert(true);
            *inward &= socket.inward();
        } else {
            *open += 1;
        }
    }
    let text = |((udp, port), inward): ((bool, u16), bool)| {
        let port = format!("{} {port}", if udp { "UDP" } else { "TCP" });
        if inward { format!("{port} (só deste computador)") } else { port }
    };
    found.into_iter().map(|(key, (ports, open))| (key, (ports.into_iter().map(text).collect(), open))).collect()
}

pub fn sockets() -> Vec<Socket> {
    let v4 = |raw: u32| IpAddr::from(Ipv4Addr::from(raw.to_ne_bytes()));
    let v6 = |raw: [u8; 16]| IpAddr::from(Ipv6Addr::from(raw));
    let mut out = Vec::new();
    // SAFETY: cada tabela é lida com a linha que a classe pedida traz.
    unsafe {
        let tcp = |family: u16| table(|buf, size| GetExtendedTcpTable(buf, size, false, family as u32, TCP_TABLE_OWNER_MODULE_ALL, 0));
        let udp = |family: u16| table(|buf, size| GetExtendedUdpTable(buf, size, false, family as u32, UDP_TABLE_OWNER_MODULE, 0));
        for r in tcp(AF_INET.0).iter().flat_map(|buf| rows::<MIB_TCPROW_OWNER_MODULE>(buf, offset_of!(MIB_TCPTABLE_OWNER_MODULE, table))) {
            let remote = (r.dwState != 2).then(|| (v4(r.dwRemoteAddr), port(r.dwRemotePort)));
            out.push(Socket { tcp: true, local: v4(r.dwLocalAddr), local_port: port(r.dwLocalPort), scope: 0, remote, remote_scope: 0, state: r.dwState, pid: r.dwOwningPid, since: r.liCreateTimestamp, owner: Owner::Tcp(*r) });
        }
        for r in tcp(AF_INET6.0).iter().flat_map(|buf| rows::<MIB_TCP6ROW_OWNER_MODULE>(buf, offset_of!(MIB_TCP6TABLE_OWNER_MODULE, table))) {
            let remote = (r.dwState != 2).then(|| (v6(r.ucRemoteAddr), port(r.dwRemotePort)));
            let (scope, remote_scope) = (r.dwLocalScopeId, r.dwRemoteScopeId);
            out.push(Socket { tcp: true, local: v6(r.ucLocalAddr), local_port: port(r.dwLocalPort), scope, remote, remote_scope, state: r.dwState, pid: r.dwOwningPid, since: r.liCreateTimestamp, owner: Owner::Tcp6(*r) });
        }
        for r in udp(AF_INET.0).iter().flat_map(|buf| rows::<MIB_UDPROW_OWNER_MODULE>(buf, offset_of!(MIB_UDPTABLE_OWNER_MODULE, table))) {
            out.push(Socket { tcp: false, local: v4(r.dwLocalAddr), local_port: port(r.dwLocalPort), scope: 0, remote: None, remote_scope: 0, state: 0, pid: r.dwOwningPid, since: r.liCreateTimestamp, owner: Owner::Udp(*r) });
        }
        for r in udp(AF_INET6.0).iter().flat_map(|buf| rows::<MIB_UDP6ROW_OWNER_MODULE>(buf, offset_of!(MIB_UDP6TABLE_OWNER_MODULE, table))) {
            out.push(Socket { tcp: false, local: v6(r.ucLocalAddr), local_port: port(r.dwLocalPort), scope: r.dwLocalScopeId, remote: None, remote_scope: 0, state: 0, pid: r.dwOwningPid, since: r.liCreateTimestamp, owner: Owner::Udp6(*r) });
        }
    }
    out
}

fn state(state: u32) -> &'static str {
    match state {
        1 => "CLOSED",
        2 => "LISTENING",
        3 => "SYN_SENT",
        4 => "SYN_RCVD",
        5 => "ESTABLISHED",
        6 => "FIN_WAIT1",
        7 => "FIN_WAIT2",
        8 => "CLOSE_WAIT",
        9 => "CLOSING",
        10 => "LAST_ACK",
        11 => "TIME_WAIT",
        12 => "DELETE_TCB",
        _ => "",
    }
}

/// As conexões TCP que a placa assumiu, para poupar o processador.
fn offloaded() -> HashMap<(IpAddr, u16, IpAddr, u16), &'static str> {
    let name = |state: i32| match state {
        1 => "Passando para a placa",
        2 => "Sim",
        3 => "Voltando da placa",
        _ => "Não",
    };
    let mut out = HashMap::new();
    // SAFETY: como em `sockets`.
    unsafe {
        if let Some(buf) = table(|buf, size| GetTcpTable2(buf.map(|p| p.cast()), size, false)) {
            for r in rows::<MIB_TCPROW2>(&buf, offset_of!(MIB_TCPTABLE2, table)) {
                let ip = |raw: u32| IpAddr::from(Ipv4Addr::from(raw.to_ne_bytes()));
                out.insert((ip(r.dwLocalAddr), port(r.dwLocalPort), ip(r.dwRemoteAddr), port(r.dwRemotePort)), name(r.dwOffloadState.0));
            }
        }
        if let Some(buf) = table(|buf, size| GetTcp6Table2(buf.map_or(std::ptr::null_mut(), |p| p.cast()), size, false)) {
            for r in rows::<MIB_TCP6ROW2>(&buf, offset_of!(MIB_TCP6TABLE2, table)) {
                let ip = |raw: IN6_ADDR| IpAddr::from(Ipv6Addr::from(raw.u.Byte));
                out.insert((ip(r.LocalAddr), port(r.dwLocalPort), ip(r.RemoteAddr), port(r.dwRemotePort)), name(r.dwOffloadState.0));
            }
        }
    }
    out
}

/// O que o TCP mediu de uma conexão: a demora agora, a menor e a maior (ms) e os pacotes repetidos.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Pace {
    now: u32,
    least: u32,
    most: u32,
    again: u32,
}

/// Lê (`on`) ou para (`!on`) a medida de uma conexão TCP. Na primeira vez, só a liga: é um contador do
/// Windows, que acaba com a conexão. Só vale o que ele diz estar mesmo coletando.
fn pace(socket: &Socket, on: bool) -> Option<Pace> {
    if MOCK {
        return None;
    }
    let (mut collecting, mut found) = ([0u8; size_of::<TCP_ESTATS_PATH_RW_v0>()], [0u8; size_of::<TCP_ESTATS_PATH_ROD_v0>()]);
    // SAFETY: as linhas vêm da tabela do Windows; as áreas têm o tamanho das estruturas pedidas.
    unsafe {
        let wanted = [u8::from(on)];
        match &socket.owner {
            Owner::Tcp(r) => {
                let row = MIB_TCPROW_LH { Anonymous: MIB_TCPROW_LH_0 { dwState: r.dwState }, dwLocalAddr: r.dwLocalAddr, dwLocalPort: r.dwLocalPort, dwRemoteAddr: r.dwRemoteAddr, dwRemotePort: r.dwRemotePort };
                if GetPerTcpConnectionEStats(&row, TcpConnectionEstatsPath, Some(&mut collecting), 0, None, 0, Some(&mut found), 0) != 0 {
                    return None;
                }
                if (collecting[0] != 0) != on {
                    SetPerTcpConnectionEStats(&row, TcpConnectionEstatsPath, &wanted, 0, 0);
                }
            }
            Owner::Tcp6(r) => {
                let ip = |raw: [u8; 16]| IN6_ADDR { u: windows::Win32::Networking::WinSock::IN6_ADDR_0 { Byte: raw } };
                let row = MIB_TCP6ROW { State: MIB_TCP_STATE(r.dwState as i32), LocalAddr: ip(r.ucLocalAddr), dwLocalScopeId: r.dwLocalScopeId, dwLocalPort: r.dwLocalPort, RemoteAddr: ip(r.ucRemoteAddr), dwRemoteScopeId: r.dwRemoteScopeId, dwRemotePort: r.dwRemotePort };
                if GetPerTcp6ConnectionEStats(&row, TcpConnectionEstatsPath, Some(&mut collecting), 0, None, 0, Some(&mut found), 0) != 0 {
                    return None;
                }
                if (collecting[0] != 0) != on {
                    SetPerTcp6ConnectionEStats(&row, TcpConnectionEstatsPath, &wanted, 0, 0);
                }
            }
            _ => return None,
        }
    }
    (on && collecting[0] != 0).then(|| path_measures(&found)).flatten()
}

/// `TCP_ESTATS_PATH_ROD_v0`: o que interessa dela, se já houve o que medir.
fn path_measures(d: &[u8]) -> Option<Pace> {
    let at = |offset: usize| crate::sensors::u32_at(d, offset);
    let (now, least, most) = (at(offset_of!(TCP_ESTATS_PATH_ROD_v0, SmoothedRtt)), at(offset_of!(TCP_ESTATS_PATH_ROD_v0, MinRtt)), at(offset_of!(TCP_ESTATS_PATH_ROD_v0, MaxRtt)));
    // Antes da primeira medida o menor vem com todos os bits ligados.
    (at(offset_of!(TCP_ESTATS_PATH_ROD_v0, CountRtt)) > 0 && least != u32::MAX && most < 600_000).then(|| Pace { now, least, most, again: at(offset_of!(TCP_ESTATS_PATH_ROD_v0, PktsRetrans)) })
}

// --- O que custa a descobrir ---------------------------------------------------------

#[derive(Default)]
struct Known {
    /// O que se diz do programa, pelo PID e a hora em que nasceu.
    programs: HashMap<(u32, i64), Program>,
    /// Pela chave da linha e a hora em que se abriu.
    owners: HashMap<String, String>,
    /// Pelo executável, versão do IP, porta e protocolo.
    firewall: HashMap<String, (Instant, &'static str)>,
    names: HashMap<IpAddr, String>,
    /// O que o servidor de nomes respondeu de um endereço ("" = nada).
    reverse: HashMap<IpAddr, (Instant, String)>,
    cards: HashMap<IpAddr, String>,
    indexes: HashMap<u32, String>,
    looked: Option<Instant>,
    busy: bool,
    /// O que já tinha trafegado na leitura anterior, para as taxas.
    before: Option<(Instant, HashMap<String, (u64, u64)>)>,
}

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);
const LOOK_EVERY: Duration = Duration::from_secs(20);
/// As regras do firewall mudam pouco, e um nome que não existe também.
const REFRESH_EVERY: Duration = Duration::from_secs(600);

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// De quem é a conexão: a empresa do executável, a conta e a linha de comando.
#[derive(Clone, Default)]
struct Program {
    company: String,
    user: String,
    command: String,
}

/// Abre o processo e lê o arquivo dele: por isso, fora da tela.
fn programs(wanted: Vec<(u32, i64, String)>) -> Vec<((u32, i64), Program)> {
    let mut owners = None;
    wanted
        .into_iter()
        .map(|(pid, create, path)| {
            let mut user = crate::process::identity(pid).user;
            if user.is_empty() {
                // O processo não deixou ler: o serviço de sessões sabe de quem ele é.
                user = owners.get_or_insert_with(crate::process::session_users).get(&pid).cloned().unwrap_or_default();
            }
            let company = crate::process::file_info(&path).company;
            ((pid, create), Program { company, user, command: crate::process::image(pid).1.unwrap_or_default() })
        })
        .collect()
}

/// O que falta descobrir.
#[derive(Default)]
struct Wanted {
    programs: Vec<(u32, i64, String)>,
    owners: Vec<(String, Owner)>,
    firewall: Vec<(String, String, bool, bool, u16)>,
    reverse: Vec<IpAddr>,
    places: bool,
}

impl Wanted {
    fn is_empty(&self) -> bool {
        self.programs.is_empty() && self.owners.is_empty() && self.firewall.is_empty() && self.reverse.is_empty() && !self.places
    }
}

/// O serviço (dentro do svchost) ou o módulo a que uma conexão pertence.
fn owner_name(owner: &Owner) -> String {
    if MOCK {
        return String::new();
    }
    const BASIC: TCPIP_OWNER_MODULE_INFO_CLASS = TCPIP_OWNER_MODULE_INFO_BASIC;
    let mut buf = vec![0u64; 256];
    for _ in 0..2 {
        let mut size = (buf.len() * 8) as u32;
        let out = buf.as_mut_ptr() as *mut c_void;
        // SAFETY: a linha é a que o Windows entregou; os textos ficam dentro de `buf`.
        let result = unsafe {
            match owner {
                Owner::Tcp(row) => GetOwnerModuleFromTcpEntry(row, BASIC, out, &mut size),
                Owner::Tcp6(row) => GetOwnerModuleFromTcp6Entry(row, BASIC, out, &mut size),
                Owner::Udp(row) => GetOwnerModuleFromUdpEntry(row, BASIC, out, &mut size),
                Owner::Udp6(row) => GetOwnerModuleFromUdp6Entry(row, BASIC, out, &mut size),
            }
        };
        match result {
            0 => {
                let name = unsafe { (*(buf.as_ptr() as *const TCPIP_OWNER_MODULE_BASIC_INFO)).pModuleName };
                return if name.is_null() { String::new() } else { unsafe { name.to_string() }.unwrap_or_default() };
            }
            122 => buf.resize((size as usize).div_ceil(8) + 16, 0),
            _ => break,
        }
    }
    String::new()
}

/// O que o firewall do Windows faria com quem chegasse a uma porta.
fn passes(manager: &INetFwMgr, path: &str, v6: bool, tcp: bool, port: u16) -> &'static str {
    let (mut allowed, mut restricted) = (VARIANT::default(), VARIANT::default());
    let (version, protocol) = (if v6 { NET_FW_IP_VERSION_V6 } else { NET_FW_IP_VERSION_V4 }, if tcp { NET_FW_IP_PROTOCOL_TCP } else { NET_FW_IP_PROTOCOL_UDP });
    // SAFETY: só pergunta; os dois lugares de resposta são nossos.
    unsafe {
        if manager.IsPortAllowed(&BSTR::from(path), version, port as i32, &BSTR::new(), protocol, &mut allowed, &mut restricted).is_err() {
            return "";
        }
        match (VariantToBoolean(&allowed).map(|on| on.as_bool()), VariantToBoolean(&restricted).map(|on| on.as_bool())) {
            (Ok(false), _) => "Barra",
            (Ok(true), Ok(true)) => "Deixa entrar, com restrição",
            (Ok(true), _) => "Deixa entrar",
            _ => "",
        }
    }
}

/// O nome que o servidor de DNS dá a um endereço. Manda um pacote: só com as respostas ligadas.
fn reverse_name(ip: IpAddr) -> String {
    let mut name = [0u16; 1025];
    // SAFETY: o endereço vai na estrutura da família dele, com o tamanho dela.
    let failed = unsafe {
        match ip {
            IpAddr::V4(ip) => {
                let mut address = SOCKADDR_IN { sin_family: AF_INET, ..Default::default() };
                address.sin_addr = IN_ADDR { S_un: windows::Win32::Networking::WinSock::IN_ADDR_0 { S_addr: u32::from_ne_bytes(ip.octets()) } };
                GetNameInfoW(&address as *const _ as *const _, socklen_t(size_of_val(&address) as i32), Some(&mut name), None, NI_NAMEREQD as i32)
            }
            IpAddr::V6(ip) => {
                let mut address = SOCKADDR_IN6 { sin6_family: AF_INET6, ..Default::default() };
                address.sin6_addr = IN6_ADDR { u: windows::Win32::Networking::WinSock::IN6_ADDR_0 { Byte: ip.octets() } };
                GetNameInfoW(&address as *const _ as *const _, socklen_t(size_of_val(&address) as i32), Some(&mut name), None, NI_NAMEREQD as i32)
            }
        }
    };
    if failed != 0 { String::new() } else { String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(0)]) }
}

/// Mais de um nome pode levar ao mesmo endereço: os três primeiros.
fn gather(pairs: impl IntoIterator<Item = (IpAddr, String)>) -> HashMap<IpAddr, String> {
    let mut all: HashMap<IpAddr, Vec<String>> = HashMap::new();
    for (ip, name) in pairs {
        let list = all.entry(ip).or_default();
        if !name.is_empty() && !list.contains(&name) {
            list.push(name);
        }
    }
    all.into_iter()
        .map(|(ip, mut list)| {
            list.sort_by_key(|name| (name.len(), name.clone()));
            list.truncate(3);
            (ip, list.join(", "))
        })
        .collect()
}

/// Descobre o que falta. Roda noutra thread; cada parte entra assim que fica pronta.
fn look(wanted: Wanted) {
    // SAFETY: a thread é nossa; sai do COM como entrou.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let owners: Vec<(String, String)> = wanted.owners.into_iter().map(|(key, owner)| (key, owner_name(&owner))).collect();
    known().owners.extend(owners);
    if !wanted.programs.is_empty() {
        let found = programs(wanted.programs);
        known().programs.extend(found);
    }
    if wanted.places {
        let names = gather(crate::network::cached_addresses().into_iter().chain(crate::etwnet::answers()));
        let (cards, indexes) = crate::network::own_addresses();
        let mut known = known();
        (known.names, known.cards, known.indexes) = (names, cards, indexes);
    }
    if !wanted.firewall.is_empty() {
        let manager = unsafe { CoCreateInstance::<_, INetFwMgr>(&NetFwMgr, None, CLSCTX_INPROC_SERVER) };
        for (key, path, v6, tcp, port) in wanted.firewall {
            let answer = manager.as_ref().map_or("", |manager| passes(manager, &path, v6, tcp, port));
            known().firewall.insert(key, (Instant::now(), answer));
        }
    }
    if !wanted.reverse.is_empty() {
        let mut data = WSADATA::default();
        if unsafe { WSAStartup(0x0202, &mut data) } == 0 {
            for ip in wanted.reverse {
                if !crate::network::measures() {
                    break;
                }
                let name = reverse_name(ip);
                known().reverse.insert(ip, (Instant::now(), name));
            }
            unsafe { WSACleanup() };
        }
    }
    if com {
        unsafe { CoUninitialize() };
    }
    known().busy = false;
}

/// O serviço conhecido por uma porta (443 = https), do arquivo que o Windows traz.
fn port_name(port: u16, tcp: bool) -> String {
    static NAMES: LazyLock<Mutex<HashMap<(u16, bool), String>>> = LazyLock::new(Default::default);
    // As altas são emprestadas a quem abre uma conexão: nome ali é coincidência.
    if port == 0 || port >= 49152 {
        return String::new();
    }
    let mut names = NAMES.lock().unwrap_or_else(|poison| poison.into_inner());
    names
        .entry((port, tcp))
        .or_insert_with(|| {
            let mut data = WSADATA::default();
            let protocol = if tcp { c"tcp" } else { c"udp" };
            // SAFETY: a resposta é do Winsock e vale até a próxima pergunta desta thread: é copiada já.
            unsafe {
                if WSAStartup(0x0202, &mut data) != 0 {
                    return String::new();
                }
                let found = getservbyport(port.to_be() as i32, PCSTR(protocol.as_ptr().cast()));
                let name = if found.is_null() || (*found).s_name.is_null() { String::new() } else { (*found).s_name.to_string().unwrap_or_default() };
                WSACleanup();
                name
            }
        })
        .clone()
}

/// O que o rastreamento viu passar por uma ponta: os bytes e, no UDP, com quem foi por último.
fn traffic(socket: &Socket, flows: &HashMap<(bool, u32, u16), Vec<&(Flow, Tally)>>) -> (Tally, Option<(IpAddr, u16)>) {
    let mut sum = Tally::default();
    let mut peer = None;
    for (flow, tally) in flows.get(&(socket.tcp, socket.pid, socket.local_port)).into_iter().flatten() {
        let same = if socket.tcp { socket.remote == Some(flow.remote) && socket.local == flow.local.0 } else { socket.local.is_ipv6() == flow.local.0.is_ipv6() && (socket.local.is_unspecified() || socket.local == flow.local.0) };
        if !same {
            continue;
        }
        if tally.last >= sum.last {
            peer = Some(flow.remote);
        }
        sum.received += tally.received;
        sum.sent += tally.sent;
        sum.again += tally.again;
        sum.last = sum.last.max(tally.last);
        sum.at = sum.at.max(tally.at);
    }
    (sum, peer)
}

/// As portas em que cada processo atende. O PID 0 (de quem já fechou) vale por todos.
fn listening(sockets: &[Socket]) -> HashSet<(u32, bool, u16)> {
    let ports = sockets.iter().filter(|socket| socket.tcp && socket.state == 2);
    ports.flat_map(|socket| [socket.pid, 0].map(|pid| (pid, socket.local.is_ipv6(), socket.local_port))).collect()
}

/// Quem começou uma conexão TCP. O Windows não diz: chegou de fora a que está numa porta em
/// que o próprio processo atende.
fn way(socket: &Socket, listening: &HashSet<(u32, bool, u16)>) -> &'static str {
    if socket.waits() || socket.remote.is_none() {
        return "";
    }
    match (listening.contains(&(socket.pid, socket.local.is_ipv6(), socket.local_port)), socket.pid) {
        (true, _) => "Recebida",
        (false, 0) => "",
        (false, _) => "Iniciada aqui",
    }
}

pub fn section(m: &Metrics) -> Data {
    let sockets = sockets();
    let listening = listening(&sockets);
    let measured = crate::etwnet::running();
    let flows = if measured { crate::etwnet::flows() } else { Vec::new() };
    let mut by_port: HashMap<(bool, u32, u16), Vec<&(Flow, Tally)>> = HashMap::new();
    for one in &flows {
        by_port.entry((one.0.tcp, one.0.pid, one.0.local.1)).or_default().push(one);
    }
    let offloaded = offloaded();
    let now = Instant::now();
    let mut wanted = Wanted::default();
    let mut totals = HashMap::new();
    let mut known = known();
    let before = known.before.take();
    let mut alive: HashSet<String> = HashSet::new();
    let mut asked: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for socket in &sockets {
        let key = socket.key();
        let name = if socket.pid == 0 { "System Idle Process".to_string() } else { name_of(m, socket.pid) };
        let path = path_of(m, socket.pid);
        // De que serviço é.
        let id = format!("{key}|{}", socket.since);
        let owner = known.owners.get(&id).cloned();
        if owner.is_none() && socket.pid != 0 {
            wanted.owners.push((id.clone(), socket.owner));
        }
        alive.insert(id);
        let owner = owner.filter(|owner| !owner.eq_ignore_ascii_case(&name)).unwrap_or_default();
        // De quem é o programa.
        let born = m.procs.get(&socket.pid).map(|p| (socket.pid, p.create));
        let program = born.and_then(|id| known.programs.get(&id)).cloned();
        if let Some((pid, create)) = born.filter(|(pid, _)| program.is_none() && !wanted.programs.iter().any(|(asked, ..)| asked == pid)) {
            wanted.programs.push((pid, create, path.clone()));
        }
        let program = program.unwrap_or_default();
        // Quanto passa por ela.
        let (tally, peer) = traffic(socket, &by_port);
        let remote = socket.remote.or(peer);
        let rate = before.as_ref().and_then(|(at, totals)| {
            let (received, sent) = totals.get(&key)?;
            let seconds = now.duration_since(*at).as_secs_f64().max(0.2);
            Some((tally.received.saturating_sub(*received) as f64 / seconds, tally.sent.saturating_sub(*sent) as f64 / seconds))
        });
        totals.insert(key.clone(), (tally.received, tally.sent));
        let amount = |count: u64| if !measured { NOT_MEASURED.to_string() } else { bytes(count as f64) };
        let pace_text = |rate: Option<f64>| match rate {
            _ if !measured => NOT_MEASURED.to_string(),
            Some(rate) if net_bits() => bit_rate(rate * 8.0),
            Some(rate) => format!("{}/s", bytes(rate)),
            None => String::new(),
        };
        let delay = if socket.tcp && socket.state == 5 && (measures_delay() || WAS_ON.load(Ordering::Relaxed)) { pace(socket, measures_delay()) } else { None };
        // Quem está do outro lado, e por qual placa.
        let outside = remote.map(|(ip, _)| ip).filter(|ip| !ip.is_loopback() && !ip.is_unspecified());
        let mut far = String::new();
        if let Some(ip) = outside {
            far = known.names.get(&ip).cloned().unwrap_or_default();
            if far.is_empty() && crate::network::measures() {
                match known.reverse.get(&ip) {
                    Some((at, name)) if at.elapsed() < REFRESH_EVERY => far = name.clone(),
                    _ if wanted.reverse.len() < 16 && !wanted.reverse.contains(&ip) => wanted.reverse.push(ip),
                    _ => {}
                }
            }
        }
        let card = if socket.scope != 0 { known.indexes.get(&socket.scope) } else { known.cards.get(&socket.local) }.cloned().unwrap_or_default();
        // Se alguém de fora consegue chegar a ela.
        let mut wall = "";
        if socket.waits() {
            if socket.inward() {
                wall = "Só este computador chega";
            } else if !path.is_empty() || socket.pid == 4 {
                let program = if socket.pid == 4 { "System".to_string() } else { path.clone() };
                let id = format!("{}|{}|{}|{}", program.to_lowercase(), socket.local.is_ipv6(), socket.tcp, socket.local_port);
                match known.firewall.get(&id) {
                    Some((at, answer)) if at.elapsed() < REFRESH_EVERY => wall = answer,
                    old => {
                        wall = old.map_or("", |(_, answer)| answer);
                        if asked.insert(id.clone()) {
                            wanted.firewall.push((id, program, socket.local.is_ipv6(), socket.tcp, socket.local_port));
                        }
                    }
                }
            }
        }
        // A porta que diz o que é: a de quem atende.
        let service = match remote {
            Some((_, port)) if !socket.waits() => Some(port_name(port, socket.tcp)).filter(|name| !name.is_empty()).unwrap_or_else(|| port_name(socket.local_port, socket.tcp)),
            _ => port_name(socket.local_port, socket.tcp),
        };
        let [from, from_port, to, to_port] = Socket { remote, ..socket.clone() }.ends();
        let age = (socket.since > 0 && m.now > socket.since).then(|| span(((m.now - socket.since) / 10_000_000) as u64)).unwrap_or_default();
        let load = remote.and_then(|(ip, port)| offloaded.get(&(socket.local, socket.local_port, ip, port))).filter(|_| socket.tcp);
        let again = match (measured, delay) {
            (true, _) if socket.tcp => thousands(tally.again),
            (_, Some(delay)) => thousands(delay.again as u64),
            _ if socket.tcp => NOT_MEASURED.to_string(),
            _ => String::new(),
        };
        let cells = vec![
            name,
            socket.pid.to_string(),
            socket.kind().to_string(),
            from,
            from_port,
            to,
            to_port,
            state(socket.state).to_string(),
            owner,
            crate::process::local_time(socket.since),
            age,
            pace_text(rate.map(|(received, _)| received)),
            pace_text(rate.map(|(_, sent)| sent)),
            amount(tally.received),
            amount(tally.sent),
            again,
            match delay {
                Some(p) => format!("{} ms; de {} a {}", p.now, p.least, p.most),
                None if socket.tcp && socket.state == 5 && !measures_delay() => NOT_MEASURED.to_string(),
                None => String::new(),
            },
            far,
            service,
            wall.to_string(),
            card,
            load.map_or("", |state| state).to_string(),
            way(socket, &listening).to_string(),
            path.clone(),
            program.company,
            program.user,
            program.command,
            String::new(), // a assinatura e o signatário: quem os põe é a janela
            String::new(),
            match tally.at {
                _ if !measured => NOT_MEASURED.to_string(),
                0 => String::new(),
                at => span((m.now - at).max(0) as u64 / 10_000_000),
            },
        ];
        out.push(Row { key, cells, icon: path, group: 0 });
    }
    WAS_ON.store(measures_delay(), Ordering::Relaxed);
    known.before = Some((now, totals));
    known.owners.retain(|id, _| alive.contains(id));
    known.programs.retain(|(pid, create), _| m.procs.get(pid).is_some_and(|p| p.create == *create));
    if known.reverse.len() > 4000 {
        known.reverse.clear();
    }
    wanted.places = known.looked.is_none_or(|at| at.elapsed() >= LOOK_EVERY);
    if !known.busy && !wanted.is_empty() {
        known.busy = true;
        if wanted.places {
            known.looked = Some(now);
        }
        std::thread::spawn(move || look(wanted));
    }
    drop(known);
    out.sort_by_cached_key(|row| (row.cells[0].to_lowercase(), row.key.clone()));
    Data { groups: Vec::new(), rows: out, ..Default::default() }
}

/// A medida da demora estava ligada na leitura anterior: ao desligar, ainda se passa uma vez para pará-la.
static WAS_ON: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
mod tests {
    use super::*;

    fn socket(tcp: bool, local: &str, port: u16, remote: Option<(&str, u16)>) -> Socket {
        let remote = remote.map(|(ip, port)| (ip.parse().unwrap(), port));
        Socket { tcp, local: local.parse().unwrap(), local_port: port, scope: 0, remote, remote_scope: 0, state: 5, pid: 7, since: 0, owner: Owner::Udp(Default::default()) }
    }

    fn flow(tcp: bool, local: (&str, u16), remote: (&str, u16), received: u64, sent: u64, last: u64) -> (Flow, Tally) {
        (Flow { tcp, pid: 7, local: (local.0.parse().unwrap(), local.1), remote: (remote.0.parse().unwrap(), remote.1) }, Tally { received, sent, again: 1, last, at: last as i64 * 10 })
    }

    #[test]
    fn portas_de_quem_escuta() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Quando não se sabe de quem é a porta, o dono vem como zero.
        let found = of_services(&HashMap::from([(std::process::id(), 1), (0, 1)]));
        let text = format!("TCP {port} (só deste computador)");
        assert!(found.values().any(|(ports, _)| ports.contains(&text)), "{text}: {found:?}");
        assert!(of_services(&HashMap::new()).is_empty());
    }

    #[test]
    fn o_trafego_de_cada_ponta() {
        let flows = [
            flow(true, ("10.0.0.2", 5000), ("1.1.1.1", 443), 100, 10, 1),
            flow(true, ("10.0.0.2", 5000), ("9.9.9.9", 443), 7, 7, 2),
            flow(false, ("10.0.0.2", 53), ("8.8.8.8", 53), 5, 6, 9),
            flow(false, ("10.0.0.2", 53), ("8.8.4.4", 53), 1, 1, 3),
        ];
        let mut by_port: HashMap<_, Vec<_>> = HashMap::new();
        flows.iter().for_each(|one| by_port.entry((one.0.tcp, one.0.pid, one.0.local.1)).or_default().push(one));
        let (tally, _) = traffic(&socket(true, "10.0.0.2", 5000, Some(("1.1.1.1", 443))), &by_port);
        assert_eq!((tally.received, tally.sent, tally.again), (100, 10, 1));
        // Um UDP preso a todas as placas junta todos, e o destino é o último.
        let (tally, peer) = traffic(&socket(false, "0.0.0.0", 53, None), &by_port);
        assert_eq!((tally.received, tally.sent, peer), (6, 7, Some(("8.8.8.8".parse().unwrap(), 53))));
        assert_eq!(traffic(&socket(false, "::", 53, None), &by_port).0, Tally::default());
    }

    #[test]
    fn quem_comecou_a_conexao() {
        let mut server = socket(true, "0.0.0.0", 80, None);
        server.state = 2;
        let ports = listening(&[server.clone(), socket(true, "10.0.0.2", 5000, Some(("1.1.1.1", 443)))]);
        assert_eq!(way(&server, &ports), "");
        assert_eq!(way(&socket(true, "10.0.0.2", 80, Some(("10.0.0.9", 5555))), &ports), "Recebida");
        assert_eq!(way(&socket(true, "10.0.0.2", 5000, Some(("1.1.1.1", 443))), &ports), "Iniciada aqui");
        // Já fechada, sem dono: só se sabe a que chegou a uma porta que atende.
        let closed = |port: u16| Socket { pid: 0, state: 11, ..socket(true, "10.0.0.2", port, Some(("1.1.1.1", 443))) };
        assert_eq!((way(&closed(80), &ports), way(&closed(5000), &ports)), ("Recebida", ""));
        assert_eq!(way(&socket(false, "10.0.0.2", 53, None), &ports), "");
    }

    #[test]
    fn a_demora_de_uma_conexao() {
        let mut d = vec![0u8; size_of::<TCP_ESTATS_PATH_ROD_v0>()];
        assert_eq!((d.len(), path_measures(&d)), (160, None));
        for (offset, value) in [(20, 3u32), (108, 24), (116, 310), (120, 20), (128, 9)] {
            d[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(path_measures(&d), Some(Pace { now: 24, least: 20, most: 310, again: 3 }));
    }

    #[test]
    fn nomes_do_mesmo_endereco() {
        let ip: IpAddr = "1.2.3.4".parse().unwrap();
        let all = gather([(ip, "www.a.com".into()), (ip, "a.com".into()), (ip, "a.com".into()), (ip, String::new())]);
        assert_eq!(all[&ip], "a.com, www.a.com");
    }

    #[test]
    fn as_linhas_do_windows() {
        // Os deslocamentos de que o resto depende.
        assert_eq!((offset_of!(MIB_TCPROW_OWNER_MODULE, dwOwningPid), offset_of!(MIB_TCP6ROW_OWNER_MODULE, dwOwningPid)), (20, 52));
        let mut scoped = socket(true, "fe80::1", 5000, Some(("fe80::2", 445)));
        (scoped.scope, scoped.remote_scope) = (12, 12);
        assert_eq!(scoped.key(), "TCPv6|fe80::1%12|5000|fe80::2%12|445|7");
        assert_eq!(scoped.text("a.exe"), "a.exe: fe80::1%12:5000 → fe80::2%12:445 (TCPv6)");
    }

    #[test]
    fn conexoes_desta_maquina() {
        for socket in sockets().iter().take(40) {
            println!("{} {} pid {} {}", socket.text("?"), state(socket.state), socket.pid, crate::process::local_time(socket.since));
        }
        println!("443 = {:?}, 53 = {:?}", port_name(443, true), port_name(53, false));
    }
}
