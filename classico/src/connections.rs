//! A página "Conexões": cada uma com o programa, o serviço dela, desde quando está aberta e
//! o nome de quem está do outro lado.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cell::Global;
use crate::network::Job;
use crate::pages::*;
use crate::sys::{self, Event, Sys, u32_at, u64_at};
use crate::text::*;
use crate::win::wsock::{WSACleanup, WSAStartup, gethostbyaddr, getservbyport};
use crate::win::*;

/// Anotar no Histórico as conexões que abrem e fecham.
pub const FOLLOW: &str = "history.connections";

const STATES: [&str; 13] =
    ["", "CLOSED", "LISTENING", "SYN_SENT", "SYN_RCVD", "ESTABLISHED", "FIN_WAIT1", "FIN_WAIT2", "CLOSE_WAIT", "CLOSING", "LAST_ACK", "TIME_WAIT", "DELETE_TCB"];

/// Uma tabela como o Windows a deu: os bytes, onde começa a primeira linha, o tamanho de
/// cada uma e a coluna do processo.
struct Table {
    data: Vec<u8>,
    first: usize,
    row: usize,
    owner: Option<usize>,
}

impl Table {
    fn rows(&self) -> impl Iterator<Item = &[u8]> {
        self.data.get(self.first..).unwrap_or_default().chunks_exact(self.row).take(u32_at(&self.data, 0) as usize)
    }
}

/// As tabelas de conexões, da mais completa para a mais simples: com o dono e a hora (XP com
/// o SP2), só com o dono, e sem ele.
fn table(tcp: bool) -> Option<Table> {
    let plain = if tcp { 20 } else { 8 };
    let owner = Some(plain / 4);
    let ask = |tcp_class: u32, udp_class: u32| sys::table(|to, size| unsafe { if tcp { GetExtendedTcpTable(to, size, 1, 2, tcp_class, 0) } else { GetExtendedUdpTable(to, size, 1, 2, udp_class, 0) } });
    // `…OWNER_MODULE_ALL`: 160 bytes, alinhados em 8.
    if let Some(data) = ask(8, 2) {
        return Some(Table { data, first: 8, row: 160, owner });
    }
    if let Some(data) = ask(5, 1) {
        return Some(Table { data, first: 4, row: plain + 4, owner });
    }
    // Windows XP sem atualizações.
    unsafe {
        let (heap, mut at) = (GetProcessHeap(), core::ptr::null_mut::<u32>());
        let code = if tcp { AllocateAndGetTcpExTableFromStack(&mut at, 1, heap, 0, 2) } else { AllocateAndGetUdpExTableFromStack(&mut at, 1, heap, 0, 2) };
        if code == 0 && !at.is_null() {
            let length = 4 + *at as usize * (plain + 4);
            let data = core::slice::from_raw_parts(at as *const u8, length).to_vec();
            HeapFree(heap, 0, at as *mut u8);
            return Some(Table { data, first: 4, row: plain + 4, owner });
        }
    }
    sys::table(|to, size| unsafe { if tcp { GetTcpTable(to, size, 1) } else { GetUdpTable(to, size, 1) } }).map(|data| Table { data, first: 4, row: plain, owner: None })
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
        let owner = table.owner?;
        out.extend(table.rows().map(|row| (u32_at(row, owner * 4), !tcp || u32_at(row, 0) == 2)));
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
        let owner = table.owner?;
        for row in table.rows() {
            let pid = u32_at(row, owner * 4);
            if tcp && u32_at(row, 0) != 2 {
                open.push(pid);
                continue;
            }
            let at = tcp as usize * 4;
            let (inward, port) = (row[at] == 127, (u32_at(row, at + 4) as u16).swap_bytes());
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
fn direction(state: usize, port: u32, listening: &[u32]) -> &'static str {
    match state {
        2 => "Esperando",
        _ if listening.contains(&port) => "Recebida",
        _ => "Feita daqui",
    }
}

pub fn rows(sys: &Sys) -> Vec<Row> {
    let (mut rows, mut known, mut remote) = (Vec::new(), false, Vec::new());
    let mut about = [0u8; 512];
    let library = unsafe { WSAStartup(0x0101, about.as_mut_ptr()) } == 0;
    for tcp in [true, false] {
        let Some(table) = table(tcp) else { continue };
        known = true;
        let listening: Vec<u32> = table.rows().filter(|row| tcp && u32_at(row, 0) == 2).map(|row| u32_at(row, 8) & 0xFFFF).collect();
        for row in table.rows() {
            let at = |i: usize| u32_at(row, i * 4);
            let (state, first) = if tcp { (at(0) as usize, 1) } else { (0, 0) };
            let pid = table.owner.map(at);
            let (from, from_port) = (at(first), port(at(first + 1)));
            let there = tcp && state != 2;
            let (to, to_port) = if there { (sys::dotted(at(3)), port(at(4))) } else { (String::new(), 0) };
            if there && !remote.contains(&at(3)) && !matches!(at(3) & 0xFF, 0 | 127) {
                remote.push(at(3));
            }
            // A hora e o módulo só vêm na tabela mais completa.
            let opened = if table.row == 160 { u64_at(row, if tcp { 24 } else { 16 }) } else { 0 };
            let process = pid.and_then(|pid| sys.process(pid));
            let [here, service, name, owner] = with_known(|known| {
                [
                    if library { known.port(from_port, tcp) } else { String::new() },
                    if library && there { known.port(to_port, tcp) } else { String::new() },
                    if there { known.name(at(3)) } else { String::new() },
                    if table.row == 160 && pid.is_some_and(|pid| pid > 4) { known.owner(tcp, row, (pid.unwrap_or(0), at(first + 1), opened)) } else { String::new() },
                ]
            });
            // Num processo com um serviço só, o Windows repete o nome do programa.
            let owner = if process.is_some_and(|p| p.name.eq_ignore_ascii_case(&owner)) { String::new() } else { owner };
            rows.push(Row {
                key: format!("{tcp}{from:X}:{from_port}:{to}:{to_port}"),
                cells: alloc::vec![
                    t(process.map_or("", |p| &p.name)),
                    maybe(pid, id),
                    t(if tcp { "TCP" } else { "UDP" }),
                    t(sys::dotted(from)),
                    valued(from_port.to_string(), from_port),
                    t(&to),
                    if there { valued(to_port.to_string(), to_port) } else { t("") },
                    t(STATES.get(state).unwrap_or(&"")),
                    t(if service.is_empty() { here } else { service }),
                    t(name),
                    t(owner),
                    when(Some(opened)),
                    t(if tcp { tr(direction(state, at(2) & 0xFFFF, &listening)) } else { String::new() }),
                    t(process.map_or("", |p| &p.info.path)),
                    t(process.map_or("", |p| &p.info.user)),
                    t(""),
                    t(""),
                    t(process.map_or("", |p| &p.info.company)),
                    t(process.map_or("", |p| &p.info.command)),
                ],
                path: process.map_or(String::new(), |p| p.info.path.clone()),
                pid: pid.unwrap_or(0),
                target: if there { Target::Connection([12, at(1), at(2), at(3), at(4)]) } else { Target::Nothing },
                ..Row::default()
            });
        }
    }
    if library {
        unsafe { WSACleanup() };
    }
    with_known(|known| known.refresh(&remote));
    if known { rows } else { message("Este Windows não informa isto.", PAGES[CONNECTIONS].columns.len()) }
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
            let pid = table.owner.map_or(0, |at| u32_at(row, at * 4));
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
    fn soquetes_desta_maquina() {
        std::println!("{:?}", counts());
    }
}
