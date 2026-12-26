//! A página "Conexões": cada uma com o programa, o serviço dela, desde quando está aberta e
//! o nome de quem está do outro lado. Embaixo delas, o que o firewall barrou e as portas que o
//! Windows separou.

pub mod owners;
mod rpc;
mod wall;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cell::Global;
use crate::network::Job;
use crate::pages::*;
use crate::sys::{self, Event, Sys, u32_at, u64_at};
use crate::text::*;
use crate::win::wsock::{WSACleanup, WSAStartup, gethostbyaddr, getservbyport};
use crate::sys::windows;
use crate::win::*;

/// Anotar no Histórico as conexões que abrem e fecham.
pub const FOLLOW: &str = "history.connections";

/// Os assuntos da página, na ordem em que aparecem.
pub const SUBJECTS: [&str; 4] = ["Conexões abertas", "Portas em escuta", "Barradas pelo firewall", "Portas separadas pelo Windows"];

/// O assunto de uma linha, pelo começo da chave dela.
pub fn subject(row: &Row) -> &'static str {
    SUBJECTS[match row.key.split('\\').next() {
        Some("barred") => 2,
        Some("reserved") => 3,
        Some("waits") => 1,
        _ => 0,
    }]
}

const STATES: [&str; 13] =
    ["", "CLOSED", "LISTENING", "SYN_SENT", "SYN_RCVD", "ESTABLISHED", "FIN_WAIT1", "FIN_WAIT2", "CLOSE_WAIT", "CLOSING", "LAST_ACK", "TIME_WAIT", "DELETE_TCB"];

/// Uma tabela como o Windows a deu: os bytes, onde começa a primeira linha, o tamanho de
/// cada uma e onde está o processo.
struct Table {
    data: Vec<u8>,
    first: usize,
    row: usize,
    owner: Option<usize>,
    tcp: bool,
    six: bool,
}

/// Uma ponta: o endereço em quatro ou em dezesseis bytes, e a porta.
type End = (Vec<u8>, u16);

/// Uma linha, no que ela diz.
struct Socket<'a> {
    row: &'a [u8],
    tcp: bool,
    six: bool,
    state: usize,
    from: End,
    to: Option<End>,
    pid: Option<u32>,
    /// `FILETIME`; 0 quando a tabela não traz a hora.
    opened: u64,
}

impl Table {
    fn rows(&self) -> impl Iterator<Item = &[u8]> {
        self.data.get(self.first..).unwrap_or_default().chunks_exact(self.row).take(u32_at(&self.data, 0) as usize)
    }

    /// A tabela mais completa, a que traz a hora e o módulo?
    fn full(&self) -> bool {
        self.row >= 160
    }

    fn sockets(&self) -> impl Iterator<Item = Socket<'_>> {
        self.rows().map(|row| {
            // IPv4: estado, endereço e porta de cada lado. IPv6: endereço, placa e porta de cada
            // lado, e o estado depois.
            let (from, to, state, time) = match (self.six, self.tcp) {
                (false, true) => (4, 12, 0, 24),
                (false, false) => (0, 0, 0, 16),
                (true, true) => (0, 24, 48, 56),
                (true, false) => (0, 0, 0, 32),
            };
            let end = |at: usize| if self.six { (row[at..at + 16].to_vec(), port(u32_at(row, at + 20))) } else { (row[at..at + 4].to_vec(), port(u32_at(row, at + 4))) };
            let state = if self.tcp { u32_at(row, state) as usize } else { 0 };
            Socket { row, tcp: self.tcp, six: self.six, state, from: end(from), to: (self.tcp && state != 2).then(|| end(to)), pid: self.owner.map(|at| u32_at(row, at)), opened: if self.full() { u64_at(row, time) } else { 0 } }
        })
    }
}

/// As tabelas de conexões, da mais completa para a mais simples: com o dono e a hora (XP com
/// o SP2), só com o dono, e sem ele.
fn table(tcp: bool) -> Option<Table> {
    let plain = if tcp { 20 } else { 8 };
    let owner = Some(plain);
    let made = |data, first, row, owner| Some(Table { data, first, row, owner, tcp, six: false });
    let ask = |tcp_class: u32, udp_class: u32| extended(tcp, 2, if tcp { tcp_class } else { udp_class });
    // `…OWNER_MODULE_ALL`: 160 bytes, alinhados em 8.
    if let Some(data) = ask(8, 2) {
        return made(data, 8, 160, owner);
    }
    if let Some(data) = ask(5, 1) {
        return made(data, 4, plain + 4, owner);
    }
    // Windows XP sem atualizações.
    unsafe {
        let (heap, mut at) = (GetProcessHeap(), core::ptr::null_mut::<u32>());
        let code = if tcp { AllocateAndGetTcpExTableFromStack(&mut at, 1, heap, 0, 2) } else { AllocateAndGetUdpExTableFromStack(&mut at, 1, heap, 0, 2) };
        if code == 0 && !at.is_null() {
            let length = 4 + *at as usize * (plain + 4);
            let data = core::slice::from_raw_parts(at as *const u8, length).to_vec();
            HeapFree(heap, 0, at as *mut u8);
            return made(data, 4, plain + 4, owner);
        }
    }
    sys::table(|to, size| unsafe { if tcp { GetTcpTable(to, size, 1) } else { GetUdpTable(to, size, 1) } }).and_then(|data| made(data, 4, plain, None))
}

fn extended(tcp: bool, family: u32, class: u32) -> Option<Vec<u8>> {
    sys::table(|to, size| unsafe { if tcp { GetExtendedTcpTable(to, size, 1, family, class, 0) } else { GetExtendedUdpTable(to, size, 1, family, class, 0) } })
}

/// As mesmas do IPv6, que o XP tem se a pessoa o instalou.
fn table_six(tcp: bool) -> Option<Table> {
    let owner = Some(if tcp { 52 } else { 24 });
    if let Some(data) = extended(tcp, 23, if tcp { 8 } else { 2 }) {
        return Some(Table { data, first: 8, row: if tcp { 192 } else { 176 }, owner, tcp, six: true });
    }
    extended(tcp, 23, if tcp { 5 } else { 1 }).map(|data| Table { data, first: 4, row: if tcp { 56 } else { 28 }, owner, tcp, six: true })
}

fn shown(ip: &[u8]) -> String {
    if ip.len() == 16 { crate::network::text_v6(ip) } else { sys::dotted(u32_at(ip, 0)) }
}

fn inward(ip: &[u8]) -> bool {
    if ip.len() == 16 { ip[..15].iter().all(|b| *b == 0) && ip[15] == 1 } else { ip[0] == 127 }
}

/// Até onde uma ponta vai: com quem ela fala ou, se só espera, por onde se chega a ela.
fn reach(from: &[u8], to: Option<&[u8]>, own: &[(u32, String)], near: &[(u32, String)]) -> &'static str {
    let Some(ip) = to else {
        return if inward(from) {
            "Só este computador"
        } else if from.iter().all(|b| *b == 0) {
            "Todas as placas"
        } else {
            "Uma placa só"
        };
    };
    let has = |list: &[(u32, String)]| ip.len() == 4 && list.iter().any(|(known, _)| *known == u32_at(ip, 0));
    if inward(ip) || has(own) {
        return "Este computador";
    }
    // No IPv6 os vizinhos também têm endereço público.
    match if ip.len() == 16 { crate::network::range_v6(ip) } else { crate::network::range(u32_at(ip, 0)) } {
        _ if has(near) => "Rede local",
        "multidifusão" => "Grupo (multidifusão)",
        range if range.starts_with("público") => "Internet",
        range if range.starts_with("privado") || range.starts_with("do enlace") || range.starts_with("automático") => "Rede local",
        range if range.starts_with("do provedor") => "Rede do provedor",
        _ if ip == [255; 4] => "Grupo (multidifusão)",
        _ => "",
    }
}

/// Uma conexão que se acompanha para o Histórico.
#[derive(Clone)]
struct Followed {
    ends: String,
    name: String,
    pid: u32,
    path: String,
    /// Quando ela apareceu; 0 quando já estava aberta.
    since: u32,
}

#[derive(Default)]
struct Known {
    /// O serviço de cada porta, do arquivo `services` do Windows.
    ports: Vec<((u16, bool), String)>,
    /// O nome de cada endereço, e quando se releu a lista do Windows.
    names: Vec<(u32, String)>,
    named: u32,
    /// Quem abriu cada soquete: o processo, a porta, a hora e o nome.
    owners: Vec<((u32, u32, u64), String)>,
    /// Os endereços que já se perguntou à rede.
    asked: Vec<u32>,
    /// As portas da chamada remota, e quando se perguntou por elas.
    calls: rpc::Ports,
    called: Option<u32>,
    /// As conexões da leitura de antes, para o Histórico.
    before: Option<Vec<Followed>>,
}

static KNOWN: Global<Option<Known>> = Global::new(None);

/// Os nomes dos endereços, perguntados ao servidor DNS: manda pacotes, e só com a opção
/// das respostas da rede ligada.
static ASKED: Job<Vec<(u32, String)>> = Job::new(|all| {
    let mut about = [0u8; 512];
    if unsafe { WSAStartup(0x0101, about.as_mut_ptr()) } != 0 {
        return Vec::new();
    }
    let name = |ip: &u32| unsafe {
        let host = gethostbyaddr(ip as *const u32 as *const u8, 4, 2);
        if host.is_null() { String::new() } else { from_page_pointer(*host as *const u8) }
    };
    let found = all.iter().map(|ip| (*ip, name(ip))).collect();
    unsafe { WSACleanup() };
    found
});

impl Known {
    fn port(&mut self, port: u16, tcp: bool) -> String {
        match self.ports.binary_search_by(|(key, _)| key.cmp(&(port, tcp))) {
            Ok(at) => self.ports[at].1.clone(),
            Err(at) => {
                let kind = if tcp { c"tcp" } else { c"udp" };
                let entry = unsafe { getservbyport(port.swap_bytes() as i32, kind.as_ptr() as *const u8) };
                let name = if entry.is_null() { String::new() } else { unsafe { from_page_pointer(*entry as *const u8) } };
                self.ports.insert(at, ((port, tcp), name.clone()));
                name
            }
        }
    }

    /// O nome que o Windows guardou para o endereço, ou o que a rede respondeu.
    fn name(&self, ip: u32) -> String {
        self.names.iter().find(|(known, name)| *known == ip && !name.is_empty()).map_or(String::new(), |(_, name)| name.clone())
    }

    /// O módulo (o serviço, num svchost) que abriu o soquete da linha.
    fn owner(&mut self, tcp: bool, row: &[u8], key: (u32, u32, u64)) -> String {
        if let Some((_, name)) = self.owners.iter().find(|(known, _)| *known == key) {
            return name.clone();
        }
        // Os textos vêm depois dos dois endereços, no mesmo bloco.
        let mut found = [0u32; 512];
        let mut size = 2048;
        // A linha se lê em casas de 8 bytes.
        let copy: Vec<u64> = (0..20).map(|at| u64_at(row, at * 8)).collect();
        let at = copy.as_ptr() as *const u8;
        let code = unsafe { if tcp { GetOwnerModuleFromTcpEntry(at, 0, found.as_mut_ptr(), &mut size) } else { GetOwnerModuleFromUdpEntry(at, 0, found.as_mut_ptr(), &mut size) } };
        let name = if code == 0 { unsafe { from_wide(found[0] as *const u16) } } else { String::new() };
        if self.owners.len() >= 512 {
            self.owners.clear();
        }
        self.owners.push((key, name.clone()));
        name
    }

    /// De tempos em tempos, relê os nomes guardados e, com a opção, pergunta os que faltam.
    fn refresh(&mut self, remote: &[u32]) {
        let now = unsafe { GetTickCount() }.max(1);
        if self.named == 0 || now.wrapping_sub(self.named) > 10_000 {
            self.named = now;
            for (ip, name) in crate::network::cached_names() {
                match self.names.iter_mut().find(|(known, _)| *known == ip) {
                    Some(known) => known.1 = name,
                    None => self.names.push((ip, name)),
                }
            }
        }
        for found in ASKED.take().unwrap_or_default() {
            if !self.names.iter().any(|(ip, _)| *ip == found.0) {
                self.names.push(found);
            }
        }
        if let Some(calls) = rpc::PORTS.take() {
            self.calls = calls;
        }
        if windows().nt && self.called.is_none_or(|at| now.wrapping_sub(at) > 60_000) && rpc::PORTS.start(Vec::new()) {
            self.called = Some(now);
        }
        if crate::network::asks() {
            let missing: Vec<u32> = remote.iter().copied().filter(|ip| !self.asked.contains(ip) && self.name(*ip).is_empty()).take(8).collect();
            if !missing.is_empty() && ASKED.start(missing.clone()) {
                self.asked.extend(missing);
            }
        }
    }
}

fn port(raw: u32) -> u16 {
    (raw as u16).swap_bytes()
}

fn with_known<R>(work: impl FnOnce(&mut Known) -> R) -> R {
    KNOWN.with(|known| work(known.get_or_insert_with(Known::default)))
}

/// O processo de cada soquete, e se ele está esperando ligações: as portas de escuta do TCP e
/// todas as do UDP. `None` = este Windows não diz de quem são.
pub fn counts() -> Option<Vec<(u32, bool)>> {
    let mut out = Vec::new();
    for tcp in [true, false] {
        let table = table(tcp)?;
        table.owner?;
        let six = table_six(tcp);
        out.extend(table.sockets().chain(six.iter().flat_map(Table::sockets)).map(|socket| (socket.pid.unwrap_or(0), !tcp || socket.state == 2)));
    }
    Some(out)
}

/// Onde os processos esperam por ligações ("TCP 135") e quantas conexões cada um tem abertas.
/// `None` = este Windows não diz de quem são.
pub fn waiting() -> Option<Vec<(u32, Vec<String>, usize)>> {
    let mut ports: Vec<(u32, bool, u16, bool)> = Vec::new();
    let mut open: Vec<u32> = Vec::new();
    for tcp in [true, false] {
        let table = table(tcp)?;
        table.owner?;
        let six = table_six(tcp);
        for socket in table.sockets().chain(six.iter().flat_map(Table::sockets)) {
            let pid = socket.pid.unwrap_or(0);
            if tcp && socket.state != 2 {
                open.push(pid);
                continue;
            }
            let (inward, port) = (inward(&socket.from.0), socket.from.1);
            // A mesma porta pode estar em vários endereços: basta um que os outros alcancem.
            match ports.iter_mut().find(|(known, udp, other, _)| (*known, *udp, *other) == (pid, !tcp, port)) {
                Some((.., all)) => *all &= inward,
                None => ports.push((pid, !tcp, port, inward)),
            }
        }
    }
    ports.sort_unstable();
    let mut pids: Vec<u32> = ports.iter().map(|(pid, ..)| *pid).chain(open.iter().copied()).collect();
    pids.sort_unstable();
    pids.dedup();
    let text = |udp: bool, port: u16, inward: bool| {
        let port = format!("{} {port}", if udp { "UDP" } else { "TCP" });
        if inward { fill("{0} (só deste computador)", &[&port]) } else { port }
    };
    let of = |pid: u32| (pid, ports.iter().filter(|(known, ..)| *known == pid).map(|(_, udp, port, inward)| text(*udp, *port, *inward)).collect(), open.iter().filter(|known| **known == pid).count());
    Some(pids.into_iter().map(of).collect())
}

/// Quem começou: a ligação que chega numa porta em que este computador espera veio de fora.
fn direction(state: usize, port: u16, listening: &[u16]) -> &'static str {
    match state {
        2 => "Esperando",
        _ if listening.contains(&port) => "Recebida",
        _ => "Feita daqui",
    }
}

const COLUMNS: usize = PAGES[CONNECTIONS].columns.len();
/// As colunas do que não é uma ponta de conexão.
const TIMES: usize = 30;
const LAST: usize = 31;
const NOTE: usize = 32;

pub fn rows(sys: &Sys) -> Vec<Row> {
    let tables: Vec<Table> = [table(true), table_six(true), table(false), table_six(false)].into_iter().flatten().collect();
    if tables.is_empty() {
        return message("Este Windows não informa isto.", COLUMNS);
    }
    let sockets: Vec<Socket> = tables.iter().flat_map(Table::sockets).collect();
    let mut about = [0u8; 512];
    let library = unsafe { WSAStartup(0x0101, about.as_mut_ptr()) } == 0;
    let listening: Vec<u16> = sockets.iter().filter(|socket| socket.state == 2).map(|socket| socket.from.1).collect();
    let (own, near) = (crate::network::own(), crate::network::physical());
    // De quem é cada endereço de fora e o que o firewall faria: perguntado à parte, tudo de uma vez.
    let far: Vec<Vec<u8>> = sockets.iter().map(|socket| socket.to.as_ref().map_or(Vec::new(), |(ip, _)| ip.clone())).collect();
    let owners = owners::of(&far);
    let path = |socket: &Socket| socket.pid.and_then(|pid| sys.process(pid)).map_or("", |p| p.info.path.as_str());
    let outward = |socket: &Socket| (!socket.tcp || socket.state == 2) && !inward(&socket.from.0);
    let questions: Vec<wall::Question> = sockets.iter().filter(|socket| outward(socket) && !path(socket).is_empty()).map(|socket| (path(socket).to_string(), socket.tcp, socket.six, socket.from.1)).collect();
    let barrier = if windows().nt && !questions.is_empty() { wall::of(&questions) } else { Vec::new() };
    let now = present();
    let (mut rows, mut remote) = (Vec::new(), Vec::new());
    for (at, socket) in sockets.iter().enumerate() {
        let (tcp, state, pid) = (socket.tcp, socket.state, socket.pid);
        let (from, from_port) = (shown(&socket.from.0), socket.from.1);
        let there = socket.to.is_some();
        let (to, to_port) = socket.to.as_ref().map_or((String::new(), 0), |(ip, port)| (shown(ip), *port));
        let four = socket.to.as_ref().filter(|(ip, _)| ip.len() == 4).map(|(ip, _)| u32_at(ip, 0));
        if let Some(ip) = four.filter(|ip| !matches!(ip & 0xFF, 0 | 127) && !remote.contains(ip)) {
            remote.push(ip);
        }
        let process = pid.and_then(|pid| sys.process(pid));
        let [here, service, name, owner, calls] = with_known(|known| {
            [
                if library { known.port(from_port, tcp) } else { String::new() },
                if library && there { known.port(to_port, tcp) } else { String::new() },
                four.map_or(String::new(), |ip| known.name(ip)),
                // O módulo só vem na tabela mais completa.
                if socket.row.len() == 160 && pid.is_some_and(|pid| pid > 4) { known.owner(tcp, socket.row, (pid.unwrap_or(0), u32::from(from_port) | u32::from(tcp) << 16, socket.opened)) } else { String::new() },
                rpc::text(&known.calls, tcp, from_port),
            ]
        });
        // Num processo com um serviço só, o Windows repete o nome do programa.
        let owner = if process.is_some_and(|p| p.name.eq_ignore_ascii_case(&owner)) { String::new() } else { owner };
        // Os dois lados podem estar neste computador.
        let peer = socket.to.as_ref().and_then(|to| sockets.iter().find(|other| other.pid.is_some_and(|pid| pid != 0) && other.from == *to && other.to.as_ref() == Some(&socket.from)));
        let peer = peer.and_then(|other| other.pid).map(|pid| format!("{} (PID {})", sys.process(pid).map_or("", |p| &p.name), id(pid).text));
        let stranger = owners[at].clone().unwrap_or_default();
        let mac = four.and_then(|ip| near.iter().find(|(known, _)| *known == ip)).map_or(String::new(), |(_, mac)| mac.clone());
        let card = if socket.six { None } else { own.iter().find(|(ip, _)| *ip == u32_at(&socket.from.0, 0)) };
        let answer = questions.iter().position(|q| outward(socket) && q.0 == path(socket) && (q.1, q.2, q.3) == (tcp, socket.six, from_port)).and_then(|at| barrier.get(at)).copied().unwrap_or("");
        let wall = if (!tcp || state == 2) && inward(&socket.from.0) { "Só este computador chega" } else { answer };
        let age = if socket.opened == 0 { 0 } else { now.saturating_sub(socket.opened) / 10_000_000 };
        let start = if tcp && state != 2 { "open" } else { "waits" };
        rows.push(Row {
            key: format!("{start}\\{tcp}{from}:{from_port}:{to}:{to_port}:{}", pid.unwrap_or(0)),
            cells: alloc::vec![
                t(process.map_or("", |p| &p.name)),
                maybe(pid, id),
                t(match (tcp, socket.six) {
                    (true, false) => "TCP",
                    (true, true) => "TCPv6",
                    (false, false) => "UDP",
                    (false, true) => "UDPv6",
                }),
                t(&from),
                valued(from_port.to_string(), from_port),
                t(&to),
                if there { valued(to_port.to_string(), to_port) } else { t("") },
                t(STATES.get(state).unwrap_or(&"")),
                t(if service.is_empty() { here } else { service }),
                t(name),
                t(owner),
                when(Some(socket.opened)),
                t(if tcp { tr(direction(state, from_port, &listening)) } else { String::new() }),
                t(process.map_or("", |p| &p.info.path)),
                t(process.map_or("", |p| &p.info.user)),
                t(""),
                t(""),
                t(process.map_or("", |p| &p.info.company)),
                t(process.map_or("", |p| &p.info.command)),
                t(tr(reach(&socket.from.0, socket.to.as_ref().map(|(ip, _)| ip.as_slice()), &own, &near))),
                t(stranger.name),
                t(stranger.country),
                t(stranger.network),
                t(mac),
                t(peer.unwrap_or_default()),
                t(calls),
                t(card.map_or("", |(_, name)| name)),
                if socket.opened == 0 { t("") } else { valued(duration(age), age) },
                t(process.map_or("", |p| &p.info.description)),
                t(tr(wall)),
                t(""),
                t(""),
                t(""),
            ],
            path: process.map_or(String::new(), |p| p.info.path.clone()),
            pid: pid.unwrap_or(0),
            target: match socket.six {
                false if there => Target::Connection([12, u32_at(socket.row, 4), u32_at(socket.row, 8), u32_at(socket.row, 12), u32_at(socket.row, 16)]),
                _ => Target::Nothing,
            },
            ..Row::default()
        });
    }
    rows.extend(barred_rows(&own, &near, library));
    rows.extend(reserved_rows());
    if library {
        unsafe { WSACleanup() };
    }
    with_known(|known| known.refresh(&remote));
    rows
}

/// O que o firewall do XP anotou que barrou, ou por que não se sabe.
fn barred_rows(own: &[(u32, String)], near: &[(u32, String)], library: bool) -> Vec<Row> {
    let blank = || alloc::vec![t(""); COLUMNS];
    let list = match wall::barred() {
        wall::Found::List(list) => list,
        wall::Found::Nothing => return Vec::new(),
        wall::Found::Silent => {
            let mut cells = blank();
            (cells[0], cells[NOTE]) = (t(tr("não informado")), t(tr("este Windows não está anotando o que o firewall barra")));
            return Vec::from([Row { key: "barred\\".to_string(), cells, ..Row::default() }]);
        }
    };
    let of = |text: &str| crate::network::number(text);
    let port = |port: u16| if port == 0 { t("") } else { valued(port.to_string(), port) };
    list.into_iter()
        .map(|one| {
            let mut cells = blank();
            // Aqui, "De" é sempre este computador, como nas conexões.
            let (here, here_port, there, there_port) = if one.inward == Some(false) { (&one.from, one.from_port, &one.to, one.to_port) } else { (&one.to, one.to_port, &one.from, one.from_port) };
            let (tcp, ports) = (one.protocol == "TCP", matches!(one.protocol.as_str(), "TCP" | "UDP"));
            cells[0] = t(tr("Barrada na porta"));
            (cells[2], cells[3], cells[4], cells[5], cells[6]) = (t(&one.protocol), t(here), port(here_port), t(there), port(there_port));
            cells[7] = t(tr("Barrada"));
            cells[8] = t(if library && ports { with_known(|known| known.port(one.to_port, tcp)) } else { String::new() });
            cells[12] = t(match one.inward {
                Some(true) => tr("Recebida"),
                Some(false) => tr("Feita daqui"),
                None => String::new(),
            });
            let ip = of(there);
            cells[19] = t(if ip == 0 { String::new() } else { tr(reach(&[], Some(&ip.to_le_bytes()), own, near)) });
            (cells[TIMES], cells[LAST]) = (n(one.times), t(&one.last));
            if one.times > 1 {
                cells[NOTE] = t(fill("a primeira em {0}", &[&one.first]));
            }
            Row { key: format!("barred\\{}|{}|{}|{}|{}|{:?}", one.protocol, one.from, one.from_port, one.to, one.to_port, one.inward), cells, ..Row::default() }
        })
        .collect()
}

/// As faixas de portas que o Windows não empresta a ninguém.
fn reserved_rows() -> Vec<Row> {
    let row = |(first, last): (u16, u16)| {
        let mut cells = alloc::vec![t(""); COLUMNS];
        cells[0] = t(if first == last { fill("Porta {0}", &[&first.to_string()]) } else { fill("Portas {0} a {1}", &[&first.to_string(), &last.to_string()]) });
        (cells[2], cells[4], cells[7]) = (t("TCP, UDP"), valued(first.to_string(), first), t(tr("Separada")));
        cells[NOTE] = t(tr("o Windows não a empresta a quem pede uma porta qualquer; um programa que a peça pelo número consegue abri-la"));
        Row { key: format!("reserved\\{first}"), cells, ..Row::default() }
    };
    wall::reserved().into_iter().map(row).collect()
}

/// Anota no Histórico as conexões TCP que abriram e as que fecharam desde a última vez.
pub fn follow(sys: &mut Sys, on: bool) {
    if !on {
        return with_known(|known| known.before = None);
    }
    let Some(table) = table(true) else { return };
    // Só as que estão de fato ligadas a alguém, e de fora desta máquina.
    let ticks = unsafe { GetTickCount() }.max(1);
    let mut now: Vec<Followed> = table
        .rows()
        .filter(|row| u32_at(row, 0) == 5 && row[12] != 127)
        .map(|row| {
            let pid = table.owner.map_or(0, |at| u32_at(row, at));
            let ends = format!("{}:{} > {}:{}", sys::dotted(u32_at(row, 4)), port(u32_at(row, 8)), sys::dotted(u32_at(row, 12)), port(u32_at(row, 16)));
            let process = sys.process(pid);
            Followed { ends, name: process.map_or(String::new(), |p| p.name.clone()), pid, path: process.map_or(String::new(), |p| p.info.path.clone()), since: ticks }
        })
        .collect();
    let before = with_known(|known| known.before.take());
    for one in &mut now {
        one.since = before.as_ref().map_or(0, |list| list.iter().find(|old| old.ends == one.ends).map_or(ticks, |old| old.since));
    }
    with_known(|known| known.before = Some(now.clone()));
    let Some(before) = before else { return };
    let mut tell = |what: &'static str, list: &[Followed], other: &[Followed]| {
        for one in list.iter().filter(|one| !other.iter().any(|known| known.ends == one.ends)) {
            let lasted = if one.since == 0 || one.since == ticks { String::new() } else { fill("durou {0}", &[&duration((ticks.wrapping_sub(one.since) / 1000) as u64)]) };
            // Antes do XP o Windows não diz de quem é a conexão.
            let name = if one.name.is_empty() { one.ends.clone() } else { format!("{}: {}", one.name, one.ends) };
            sys.note(Event { what, name, pid: one.pid, path: one.path.clone(), details: lasted, ..Event::default() });
        }
    };
    tell("Conexão fechada", &before, &now);
    tell("Conexão aberta", &now, &before);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portas_de_quem_escuta() {
        extern crate std;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = format!("TCP {}", listener.local_addr().unwrap().port());
        let port = fill("{0} (só deste computador)", &[&port]);
        // Sem saber de quem é cada porta não há lista; ou o dono vem como zero.
        if let Some(all) = waiting() {
            let me = std::process::id();
            assert!(all.iter().any(|(pid, ports, _)| (*pid == me || *pid == 0) && ports.contains(&port)), "{port}: {all:?}");
        }
    }

    #[test]
    fn quem_comecou() {
        assert_eq!([direction(2, 80, &[80]), direction(5, 80, &[80]), direction(5, 1025, &[80])], ["Esperando", "Recebida", "Feita daqui"]);
    }

    #[test]
    fn linhas_do_ipv6() {
        let mut data = alloc::vec![0u8; 8 + 192];
        data[0] = 1;
        let row = &mut data[8..];
        (row[0], row[1], row[15], row[20], row[21]) = (0xFE, 0x80, 1, 0x1F, 0x90);
        (row[24], row[25], row[39], row[44], row[45]) = (0x20, 1, 2, 1, 0xBB);
        (row[48], row[52], row[56]) = (5, 7, 9);
        let table = Table { data, first: 8, row: 192, owner: Some(52), tcp: true, six: true };
        let all: Vec<Socket> = table.sockets().collect();
        let one = &all[0];
        assert_eq!((shown(&one.from.0), one.from.1, one.state, one.pid, one.opened), ("fe80::1".to_string(), 8080, 5, Some(7), 9));
        assert_eq!(one.to.as_ref().map(|(ip, port)| (shown(ip), *port)), Some(("2001::2".to_string(), 443)));
    }

    #[test]
    fn ate_onde_vai() {
        let (own, near) = ([(crate::network::number("10.0.0.2"), String::new())], [(crate::network::number("8.8.8.8"), String::new())]);
        let of = |ip: [u8; 4]| reach(&[0; 4], Some(&ip), &own, &near);
        assert_eq!([[10, 0, 0, 2], [127, 0, 0, 1], [192, 168, 0, 9], [8, 8, 8, 8], [1, 1, 1, 1], [239, 0, 0, 1], [255; 4]].map(of), ["Este computador", "Este computador", "Rede local", "Rede local", "Internet", "Grupo (multidifusão)", "Grupo (multidifusão)"]);
        assert_eq!([[127, 0, 0, 1], [0; 4], [10, 0, 0, 2]].map(|ip: [u8; 4]| reach(&ip, None, &own, &near)), ["Só este computador", "Todas as placas", "Uma placa só"]);
    }

    #[test]
    fn cada_linha_no_seu_assunto() {
        let row = |key: &str| Row { key: key.to_string(), ..Row::default() };
        assert_eq!(["open\\x", "waits\\x", "barred\\", "reserved\\80"].map(|key| subject(&row(key))), SUBJECTS);
        assert!(reserved_rows().iter().chain(&barred_rows(&[], &[], false)).all(|row| row.cells.len() == COLUMNS));
    }

    #[test]
    fn soquetes_desta_maquina() {
        std::println!("{:?}", counts());
    }
}
