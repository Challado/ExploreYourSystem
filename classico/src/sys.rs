//! O que se mede a cada instante: processador, memória, disco, rede e processos.
//!
//! No Windows NT os números vêm do `NtQuerySystemInformation`; no 95, 98 e Me, do
//! registro de desempenho (`HKEY_DYN_DATA`) e da Toolhelp. O que um deles não
//! conta (o 95 não sabe quanto de processador cada processo usa) fica `None`, e
//! aparece como indisponível.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;

use crate::aw;
use crate::cell::Global;
use crate::text::{from_page, from_wide, read, z};
use crate::win::*;

/// Quantas leituras os gráficos guardam.
pub const HISTORY: usize = 600;

// --- Que Windows é este ---------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Windows {
    pub nt: bool,
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

/// A versão do Windows, perguntada uma vez só.
pub fn windows() -> Windows {
    static KNOWN: Global<Option<Windows>> = Global::new(None);
    if let Some(known) = KNOWN.with(|k| *k) {
        return known;
    }
    let mut info: VersionInfo = unsafe { core::mem::zeroed() };
    info.size = size_of::<VersionInfo>() as u32;
    unsafe { GetVersionExA(&mut info) };
    let known = Windows { nt: info.platform == 2, major: info.major, minor: info.minor, build: info.build & 0xFFFF };
    KNOWN.set(Some(known));
    known
}

pub fn service_pack() -> String {
    // No 95 e no 98 ali vem uma letra, que o nome já diz por extenso.
    if !windows().nt {
        return String::new();
    }
    let mut info: VersionInfo = unsafe { core::mem::zeroed() };
    info.size = size_of::<VersionInfo>() as u32;
    unsafe { GetVersionExA(&mut info) };
    from_page(&info.service_pack).trim().to_string()
}

pub fn windows_name() -> String {
    let w = windows();
    match (w.nt, w.major, w.minor) {
        (false, 4, 0) if w.build > 1080 => "Windows 95 OSR2",
        (false, 4, 0) => "Windows 95",
        (false, 4, 10) if w.build >= 2222 => "Windows 98 SE",
        (false, 4, 10) => "Windows 98",
        (false, 4, 90) => "Windows Me",
        (true, 4, _) => "Windows NT 4.0",
        (true, 5, 0) => "Windows 2000",
        (true, 5, 1) => "Windows XP",
        (true, 5, 2) => "Windows Server 2003 / XP x64",
        _ => return format!("Windows {}.{}", w.major, w.minor),
    }
    .to_string()
}

pub fn windows_folder() -> String {
    read(260, |to, n| {
        aw!(GetWindowsDirectoryA / GetWindowsDirectoryW(to, n));
    })
}

// --- Leituras em bruto -------------------------------------------------------------

pub fn u16_at(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}
pub fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}
pub fn u64_at(data: &[u8], at: usize) -> u64 {
    u32_at(data, at) as u64 | (u32_at(data, at + 4) as u64) << 32
}

/// Uma resposta do `NtQuerySystemInformation`, no tamanho que ela pedir, e o
/// endereço em que foi escrita: os textos dela apontam para lá.
fn ask(class: u32, start: usize) -> Option<(Vec<u8>, usize)> {
    let mut size = start;
    while size <= 16 << 20 {
        // Em casas de 64 bits, para o começo ficar alinhado.
        let mut cells = vec![0u64; size / 8];
        let mut got = 0;
        let status = unsafe { NtQuerySystemInformation(class, cells.as_mut_ptr() as *mut u8, (cells.len() * 8) as u32, &mut got) };
        if status >= 0 {
            let bytes = unsafe { core::slice::from_raw_parts(cells.as_ptr() as *const u8, cells.len() * 8) };
            let bytes = &bytes[..if got == 0 { bytes.len() } else { (got as usize).min(bytes.len()) }];
            return Some((bytes.to_vec(), cells.as_ptr() as usize));
        }
        if status != 0xC000_0004u32 as i32 {
            return None;
        }
        size *= 2;
    }
    None
}

/// Um contador do registro de desempenho do Windows 95, 98 e Me.
pub struct Counter {
    name: String,
    /// O número só cresce, e o que interessa é quanto andou no intervalo.
    grows: bool,
    last: Option<u32>,
}

impl Counter {
    /// Liga o contador; `None` se este Windows não o tem.
    pub fn start(name: &str, provider: &str) -> Option<Self> {
        let value = dynamic("PerfStats\\StartStat", name)?;
        let kind = crate::reg::Key::open(HKLM, &format!("System\\CurrentControlSet\\Control\\PerfStats\\Enum\\{provider}")).and_then(|key| key.text("Differentiate"));
        let grows = kind.map_or(!name.starts_with("KERNEL"), |kind| kind.eq_ignore_ascii_case("TRUE"));
        Some(Self { name: name.to_string(), grows, last: Some(value) })
    }
    /// O valor de agora, ou por segundo quando ele só cresce.
    pub fn read(&mut self, ms: u32) -> Option<u32> {
        let value = dynamic("PerfStats\\StatData", &self.name)?;
        if !self.grows {
            return Some(value);
        }
        let moved = value.wrapping_sub(self.last.replace(value).unwrap_or(value));
        Some(per_second(moved as u64, ms) as u32)
    }
}

fn dynamic(key: &str, name: &str) -> Option<u32> {
    let key = crate::reg::Key::open(HKDYN, key)?;
    let (_, bytes) = key.bytes(name)?;
    Some(u32_at(&bytes, 0))
}

fn per_second(amount: u64, ms: u32) -> u64 {
    if ms == 0 { 0 } else { amount * 1000 / ms as u64 }
}

/// Uma parte de um todo, em milésimos.
pub fn permille(part: u64, whole: u64) -> u32 {
    if whole == 0 { 0 } else { (part * 1000 / whole).min(1000) as u32 }
}

pub fn percent_or_none(value: Option<u32>) -> Option<i64> {
    value.map(|v| v as i64)
}

// --- Processos ------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    /// Em milésimos da capacidade da máquina; `None` onde o Windows não conta.
    pub cpu: Option<u32>,
    /// Tempo de processador, em centésimos de milésimo de segundo (100 ns).
    pub time: Option<u64>,
    pub memory_k: u32,
    pub private_k: Option<u32>,
    pub threads: u32,
    pub handles: Option<u32>,
    pub session: Option<u32>,
    pub started: u64,
    pub read: Option<u64>,
    pub written: Option<u64>,
    pub info: Info,
}

/// O que não muda durante a vida do processo: lê-se uma vez.
#[derive(Clone, Default)]
pub struct Info {
    pub path: String,
    pub command: String,
    pub user: String,
    pub company: String,
    pub description: String,
}

pub struct Event {
    pub when: [u16; 8],
    pub what: &'static str,
    pub name: String,
    pub pid: u32,
    pub path: String,
}

#[derive(Clone, Default)]
pub struct Adapter {
    pub index: u32,
    pub name: String,
    pub speed: u32,
    pub mac: String,
    pub up: bool,
    pub received: u32,
    pub sent: u32,
    /// Recebendo e enviando.
    pub errors: [u32; 2],
    pub discards: [u32; 2],
    /// Pacotes para uma máquina só e para várias, recebendo e enviando.
    pub packets: [[u32; 2]; 2],
    /// Recebidos que ninguém aqui entende.
    pub unknown: u32,
    pub kind: u32,
    pub mtu: u32,
    /// Ligada por quem administra? E como está, do 0 (parada) ao 5 (funcionando).
    pub admin: bool,
    pub state: u32,
    /// Centésimos de segundo entre a partida do Windows e a última mudança.
    pub changed: u32,
    /// Pacotes à espera de sair.
    pub queue: u32,
    pub down_rate: u64,
    pub up_rate: u64,
    pub addresses: Vec<String>,
    pub seen: Seen,
}

/// O que este programa viu passar por uma placa, desde que a acompanha.
#[derive(Clone, Default)]
pub struct Seen {
    pub bytes: [u64; 2],
    pub peak: [u64; 2],
    /// Pacotes por segundo, agora e no pico.
    pub pace: [u64; 2],
    pub fastest: [u64; 2],
    pub ms: u64,
}

impl Adapter {
    /// Soma o que andou desde a leitura de antes. Os contadores do Windows têm 32 bits
    /// e dão a volta; estes, não.
    fn follow(&mut self, before: &Adapter, ms: u32) {
        let mut seen = before.seen.clone();
        let moved = [self.received.wrapping_sub(before.received), self.sent.wrapping_sub(before.sent)];
        let packets = [0, 1].map(|way| self.packets[way][0].wrapping_add(self.packets[way][1]).wrapping_sub(before.packets[way][0].wrapping_add(before.packets[way][1])));
        for (way, rate) in [self.down_rate, self.up_rate].into_iter().enumerate() {
            seen.bytes[way] += moved[way] as u64;
            seen.peak[way] = seen.peak[way].max(rate);
            seen.pace[way] = per_second(packets[way] as u64, ms);
            seen.fastest[way] = seen.fastest[way].max(seen.pace[way]);
        }
        seen.ms += ms as u64;
        self.seen = seen;
    }
}

#[derive(Default)]
pub struct Sys {
    pub processors: u32,
    pub cpu: Option<u32>,
    pub cores: Vec<u32>,
    /// Quanto do tempo é do Windows e dos drivers, do que eles adiam e das interrupções;
    /// só no NT.
    pub parts: Option<[u32; 3]>,
    /// Pedaços de memória que não estavam à mão, por segundo.
    pub faults: Option<u32>,
    pub ram_total_k: u32,
    pub ram_used_k: u32,
    pub swap_total_k: u32,
    pub swap_used_k: u32,
    /// Bytes por segundo lidos e gravados.
    pub disk: Option<(u64, u64)>,
    /// Bytes por segundo recebidos e enviados.
    pub net: Option<(u64, u64)>,
    pub adapters: Vec<Adapter>,
    /// Este Windows lista as placas de rede?
    pub lists_adapters: bool,
    pub processes: Vec<Process>,
    pub events: Vec<Event>,
    pub cpu_history: Vec<u16>,
    pub core_history: Vec<Vec<u16>>,
    pub ram_history: Vec<u16>,
    pub swap_history: Vec<u16>,
    pub read_history: Vec<u32>,
    pub write_history: Vec<u32>,
    pub down_history: Vec<u32>,
    pub up_history: Vec<u32>,

    /// As fichas da página Discos.
    pub disks: crate::disks::Disks,
    /// A ficha da página Processador e placa-mãe.
    pub hardware: crate::hardware::Hardware,
    /// O da página "Rede".
    pub network: crate::network::Network,

    last_tick: u32,
    last_cores: Vec<(u64, u64)>,
    last_parts: Option<[u64; 4]>,
    last_faults: Option<u32>,
    page_faults: Option<Counter>,
    last_disk: Option<(u64, u64)>,
    last_process_tick: u32,
    kernel: Option<Counter>,
    reads: Option<Counter>,
    writes: Option<Counter>,
    dial_in: Option<Counter>,
    dial_out: Option<Counter>,
}

fn remember<V>(history: &mut Vec<V>, value: V) {
    if history.len() >= HISTORY {
        history.remove(0);
    }
    history.push(value);
}

impl Sys {
    pub fn new() -> Self {
        let mut info = [0u32; 9];
        unsafe { GetSystemInfo(info.as_mut_ptr()) };
        let mut sys = Self { processors: info[5].max(1), ..Self::default() };
        if windows().nt {
            debug_privilege();
        } else {
            sys.kernel = Counter::start("KERNEL\\CPUUsage", "KERNEL\\CPUUsage");
            sys.page_faults = Counter::start("VMM\\cPageFaults", "VMM\\cPageFaults");
            sys.reads = Counter::start("VFAT\\BReadsSec", "VFAT\\BReadsSec");
            sys.writes = Counter::start("VFAT\\BWritesSec", "VFAT\\BWritesSec");
            sys.dial_in = Counter::start("Dial-Up Adapter\\BytesRecvd", "Dial-Up Adapter\\BytesRecvd");
            sys.dial_out = Counter::start("Dial-Up Adapter\\BytesXmit", "Dial-Up Adapter\\BytesXmit");
        }
        sys.tick();
        sys
    }

    /// Uma leitura de tudo, menos dos processos.
    pub fn tick(&mut self) {
        let now = unsafe { GetTickCount() };
        let ms = if self.last_tick == 0 { 0 } else { now.wrapping_sub(self.last_tick) };
        self.last_tick = now.max(1);
        self.read_cpu(ms);
        self.read_memory();
        self.read_disk(ms);
        self.read_network(ms);

        remember(&mut self.cpu_history, self.cpu.unwrap_or(0) as u16);
        self.core_history.resize_with(self.cores.len(), Vec::new);
        for (history, value) in self.core_history.iter_mut().zip(&self.cores) {
            remember(history, *value as u16);
        }
        remember(&mut self.ram_history, permille(self.ram_used_k as u64, self.ram_total_k as u64) as u16);
        remember(&mut self.swap_history, permille(self.swap_used_k as u64, self.swap_total_k as u64) as u16);
        let small = |v: u64| v.min(u32::MAX as u64) as u32;
        let (read, written) = self.disk.unwrap_or_default();
        remember(&mut self.read_history, small(read));
        remember(&mut self.write_history, small(written));
        let (down, up) = self.net.unwrap_or_default();
        remember(&mut self.down_history, small(down));
        remember(&mut self.up_history, small(up));
    }

    fn read_cpu(&mut self, ms: u32) {
        if !windows().nt {
            self.cpu = self.kernel.as_mut().and_then(|counter| counter.read(ms)).map(|percent| (percent * 10).min(1000));
            return;
        }
        // Ocioso, núcleo (que inclui o ocioso) e usuário, por processador.
        let Some((data, _)) = ask(8, 48 * 64) else { return };
        let times: Vec<(u64, u64)> = (0..self.processors as usize).map(|i| (u64_at(&data, 48 * i), u64_at(&data, 48 * i + 8) + u64_at(&data, 48 * i + 16))).collect();
        if self.last_cores.len() == times.len() {
            let moved: Vec<(u64, u64)> = times.iter().zip(&self.last_cores).map(|(a, b)| (a.0.wrapping_sub(b.0), a.1.wrapping_sub(b.1))).collect();
            self.cores = moved.iter().map(|(idle, all)| busy(*idle, *all)).collect();
            self.cpu = Some(busy(moved.iter().map(|m| m.0).sum(), moved.iter().map(|m| m.1).sum()));
        }
        self.last_cores = times;
        // O tempo todo; e, dele, o do núcleo sem o ocioso, o das DPC e o das interrupções.
        let sum = |at: usize| (0..self.processors as usize).map(|i| u64_at(&data, 48 * i + at)).sum::<u64>();
        let now = [sum(8) + sum(16), sum(8).saturating_sub(sum(0)), sum(24), sum(32)];
        if let Some(last) = self.last_parts.replace(now) {
            let whole = now[0].wrapping_sub(last[0]);
            self.parts = Some([1, 2, 3].map(|i| permille(now[i].saturating_sub(last[i]), whole)));
        }
    }

    fn read_memory(&mut self) {
        let mut large = [0u64; 8];
        large[0] = 64;
        let (total, free, page_total, page_free) = if unsafe { GlobalMemoryStatusEx(large.as_mut_ptr()) } != 0 {
            (large[1], large[2], large[3], large[4])
        } else {
            let mut status = [32u32, 0, 0, 0, 0, 0, 0, 0];
            unsafe { GlobalMemoryStatus(status.as_mut_ptr()) };
            (status[2] as u64, status[3] as u64, status[4] as u64, status[5] as u64)
        };
        let k = |bytes: u64| (bytes >> 10).min(u32::MAX as u64) as u32;
        self.ram_total_k = k(total);
        self.ram_used_k = k(total.saturating_sub(free));
        self.swap_total_k = k(page_total);
        self.swap_used_k = k(page_total.saturating_sub(page_free));
    }

    fn read_disk(&mut self, ms: u32) {
        if !windows().nt {
            self.faults = self.page_faults.as_mut().and_then(|c| c.read(ms));
            let read = self.reads.as_mut().and_then(|c| c.read(ms));
            let written = self.writes.as_mut().and_then(|c| c.read(ms));
            self.disk = read.or(written).map(|_| (read.unwrap_or(0) as u64, written.unwrap_or(0) as u64));
            return;
        }
        let Some((data, _)) = ask(2, 1024) else { return };
        let now = (u64_at(&data, 8), u64_at(&data, 16));
        self.disk = self.last_disk.map(|last| (per_second(now.0.saturating_sub(last.0), ms), per_second(now.1.saturating_sub(last.1), ms)));
        self.last_disk = Some(now);
        if data.len() >= 64 {
            let faults = u32_at(&data, 60);
            self.faults = self.last_faults.replace(faults).map(|last| per_second(faults.wrapping_sub(last) as u64, ms) as u32);
        }
    }

    fn read_network(&mut self, ms: u32) {
        let Some(mut adapters) = adapters() else {
            // Windows 95 sem a iphlpapi: só a conexão discada tem contador.
            let down = self.dial_in.as_mut().and_then(|c| c.read(ms));
            let up = self.dial_out.as_mut().and_then(|c| c.read(ms));
            self.net = down.or(up).map(|_| (down.unwrap_or(0) as u64, up.unwrap_or(0) as u64));
            return;
        };
        for adapter in &mut adapters {
            if let Some(before) = self.adapters.iter().find(|a| a.index == adapter.index) {
                adapter.down_rate = per_second(adapter.received.wrapping_sub(before.received) as u64, ms);
                adapter.up_rate = per_second(adapter.sent.wrapping_sub(before.sent) as u64, ms);
                adapter.follow(before, ms);
            }
        }
        self.net = Some((adapters.iter().map(|a| a.down_rate).sum(), adapters.iter().map(|a| a.up_rate).sum()));
        self.adapters = adapters;
        self.lists_adapters = true;
    }

    /// Relê os processos e anota quem abriu e quem fechou.
    pub fn read_processes(&mut self) {
        let now = unsafe { GetTickCount() };
        let ms = if self.last_process_tick == 0 { 0 } else { now.wrapping_sub(self.last_process_tick) };
        self.last_process_tick = now.max(1);
        let mut list = if windows().nt { nt_processes() } else { classic_processes() };
        let first = self.processes.is_empty();
        for process in &mut list {
            let before = self.processes.iter().find(|p| p.pid == process.pid && p.started == process.started && p.name == process.name);
            match before {
                Some(before) => {
                    process.info = before.info.clone();
                    if let (Some(now), Some(then)) = (process.time, before.time) {
                        process.cpu = Some(permille(now.saturating_sub(then), ms as u64 * 10_000 * self.processors as u64));
                    }
                }
                None => {
                    describe(process);
                    if !first {
                        self.events.push(Event { when: crate::text::now(), what: "Processo iniciado", name: process.name.clone(), pid: process.pid, path: process.info.path.clone() });
                    }
                }
            }
        }
        for gone in self.processes.iter().filter(|p| !list.iter().any(|n| n.pid == p.pid && n.started == p.started && n.name == p.name)) {
            self.events.push(Event { when: crate::text::now(), what: "Processo encerrado", name: gone.name.clone(), pid: gone.pid, path: gone.info.path.clone() });
        }
        let extra = self.events.len().saturating_sub(1000);
        self.events.drain(..extra);
        self.processes = list;
    }

    pub fn process(&self, pid: u32) -> Option<&Process> {
        self.processes.iter().find(|p| p.pid == pid)
    }
    pub fn process_name(&self, pid: u32) -> String {
        self.process(pid).map_or_else(String::new, |p| p.name.clone())
    }
}

fn busy(idle: u64, all: u64) -> u32 {
    1000 - permille(idle, all).min(1000) * (all > 0) as u32 - 1000 * (all == 0) as u32
}

/// Lê a lista de processos do Windows NT.
fn nt_processes() -> Vec<Process> {
    let Some((data, base)) = ask(5, 64 << 10) else { return Vec::new() };
    parse_nt(&data, base, windows().major >= 5)
}

/// Os registros `SYSTEM_PROCESS_INFORMATION` de 32 bits, escritos em `base`. O NT 4
/// não tem os contadores de entrada e saída.
fn parse_nt(data: &[u8], base: usize, with_io: bool) -> Vec<Process> {
    let head = if with_io { 0xB8 } else { 0x88 };
    let mut list = Vec::new();
    let mut at = 0;
    loop {
        let entry = data.get(at..).unwrap_or_default();
        if entry.len() < head {
            break;
        }
        let next = u32_at(entry, 0) as usize;
        let entry = &entry[..if next == 0 { entry.len() } else { next.min(entry.len()) }];
        let (threads, pid) = (u32_at(entry, 4), u32_at(entry, 0x44));
        let (length, address) = (u16_at(entry, 0x38) as usize, u32_at(entry, 0x3C) as usize);
        let from = address.wrapping_sub(base);
        let name: Vec<u16> = data.get(from..from.wrapping_add(length)).unwrap_or_default().chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let name = if pid == 0 {
            "System Idle Process".to_string()
        } else if address == 0 || length == 0 {
            "System".to_string()
        } else {
            String::from_utf16_lossy(&name)
        };
        list.push(Process {
            pid,
            parent: u32_at(entry, 0x48),
            name,
            cpu: Some(0),
            time: Some(u64_at(entry, 0x28) + u64_at(entry, 0x30)),
            memory_k: u32_at(entry, 0x68) >> 10,
            private_k: Some(u32_at(entry, 0x7C) >> 10),
            threads,
            handles: Some(u32_at(entry, 0x4C)),
            session: with_io.then(|| u32_at(entry, 0x50)),
            started: u64_at(entry, 0x20),
            read: with_io.then(|| u64_at(entry, 0xA0)),
            written: with_io.then(|| u64_at(entry, 0xA8)),
            info: Info::default(),
        });
        if next == 0 {
            break;
        }
        at += next;
    }
    list
}

/// Um instantâneo da Toolhelp, percorrido até o fim: cada entrada em bytes.
pub fn snapshot(flags: u32, pid: u32, size: usize, first: unsafe fn(H, *mut u32) -> i32, next: unsafe fn(H, *mut u32) -> i32, mut each: impl FnMut(&[u8])) {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(flags, pid);
        if snapshot == INVALID {
            return;
        }
        let mut entry = vec![0u32; size / 4];
        entry[0] = size as u32;
        let mut more = first(snapshot, entry.as_mut_ptr());
        while more != 0 {
            each(core::slice::from_raw_parts(entry.as_ptr() as *const u8, size));
            entry[0] = size as u32;
            more = next(snapshot, entry.as_mut_ptr());
        }
        CloseHandle(snapshot);
    }
}

/// Os processos do Windows 95, 98 e Me. O nome já é o caminho inteiro.
fn classic_processes() -> Vec<Process> {
    let mut list = Vec::new();
    snapshot(2, 0, 296, Process32First, Process32Next, |entry| {
        let path = from_page(&entry[36..]);
        let pid = u32_at(entry, 8);
        list.push(Process {
            pid,
            parent: u32_at(entry, 24),
            name: crate::config::name_of(&path).to_string(),
            threads: u32_at(entry, 20),
            memory_k: committed(pid),
            info: Info { path, ..Info::default() },
            ..Process::default()
        });
    });
    list
}

/// A memória que um processo reservou de fato, somando as regiões do espaço
/// dele (no Windows 95 não há contador disso).
fn committed(pid: u32) -> u32 {
    unsafe {
        let process = OpenProcess(0x410, 0, pid);
        if process == 0 {
            return 0;
        }
        let (mut at, mut total) = (0usize, 0u32);
        for _ in 0..4096 {
            let mut region = [0u32; 7];
            if VirtualQueryEx(process, at, region.as_mut_ptr(), 28) == 0 || region[3] == 0 {
                break;
            }
            if region[4] == 0x1000 {
                total += region[3] >> 10;
            }
            let Some(next) = (region[0] as usize).checked_add(region[3] as usize) else { break };
            if next <= at || next >= 0x8000_0000 {
                break; // daí em diante é a parte comum a todos
            }
            at = next;
        }
        CloseHandle(process);
        total
    }
}

/// Preenche o que se lê uma vez só: caminho, linha de comando, usuário e versão.
fn describe(process: &mut Process) {
    if windows().nt && process.pid > 4 {
        let handle = unsafe { OpenProcess(0x410, 0, process.pid) };
        if handle != 0 {
            let (path, command) = start_parameters(handle);
            let module = read(260, |to, n| unsafe {
                GetModuleFileNameExW(handle, 0, to, n);
            });
            process.info.path = full_path(if module.is_empty() { &path } else { &module });
            process.info.command = command;
            process.info.user = owner(handle);
            unsafe { CloseHandle(handle) };
        }
    }
    let (company, description) = file_version(&process.info.path);
    process.info.company = company;
    process.info.description = description;
}

/// Caminhos do núcleo ("\??\C:\…", "\SystemRoot\…") no formato de costume.
fn full_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("\\??\\") {
        return rest.to_string();
    }
    match path.get(..12) {
        Some(start) if start.eq_ignore_ascii_case("\\SystemRoot\\") => format!("{}\\{}", windows_folder(), &path[12..]),
        _ => path.to_string(),
    }
}

/// O caminho e a linha de comando, lidos do bloco de parâmetros do processo.
fn start_parameters(process: H) -> (String, String) {
    let mut basic = [0u32; 6];
    if unsafe { NtQueryInformationProcess(process, 0, basic.as_mut_ptr(), 24, core::ptr::null_mut()) } < 0 {
        return Default::default();
    }
    let word = |at: u32| {
        let (mut value, mut got) = (0u32, 0);
        unsafe { ReadProcessMemory(process, at as usize, &mut value as *mut u32 as *mut u8, 4, &mut got) };
        if got == 4 { value } else { 0 }
    };
    let text = |at: u32| {
        let (length, from) = (word(at) & 0xFFFF, word(at + 4));
        let mut units = vec![0u16; length as usize / 2];
        let mut got = 0;
        unsafe { ReadProcessMemory(process, from as usize, units.as_mut_ptr() as *mut u8, units.len() * 2, &mut got) };
        String::from_utf16_lossy(&units[..(got / 2).min(units.len())])
    };
    match if basic[1] == 0 { 0 } else { word(basic[1] + 0x10) } {
        0 => Default::default(),
        parameters => (text(parameters + 0x38), text(parameters + 0x40)),
    }
}

/// De quem é o processo.
fn owner(process: H) -> String {
    unsafe {
        let mut token = 0;
        if OpenProcessToken(process, 8, &mut token) == 0 {
            return String::new();
        }
        let (mut cells, mut got) = ([0u32; 32], 0);
        let ok = GetTokenInformation(token, 1, cells.as_mut_ptr() as *mut u8, 128, &mut got);
        CloseHandle(token);
        if ok == 0 {
            return String::new();
        }
        let (mut name, mut domain) = ([0u16; 128], [0u16; 128]);
        let (mut name_size, mut domain_size, mut kind) = (128, 128, 0);
        if LookupAccountSidW(0, cells[0] as usize, name.as_mut_ptr(), &mut name_size, domain.as_mut_ptr(), &mut domain_size, &mut kind) == 0 {
            return String::new();
        }
        from_wide(name.as_ptr())
    }
}

/// O fabricante e a descrição gravados num executável.
pub fn file_version(path: &str) -> (String, String) {
    if path.is_empty() {
        return Default::default();
    }
    let name = z(path);
    let mut unused = 0;
    let size = aw!(GetFileVersionInfoSizeA / GetFileVersionInfoSizeW(name.ptr(), &mut unused));
    if size == 0 || size > 1 << 20 {
        return Default::default();
    }
    // No 95 a tradução para a página de código usa o espaço do fim.
    let mut block = vec![0u8; size as usize * 2];
    if aw!(GetFileVersionInfoA / GetFileVersionInfoW(name.ptr(), 0, size * 2, block.as_mut_ptr())) == 0 {
        return Default::default();
    }
    let query = |what: &str| -> Option<(*const u8, u32)> {
        let what = z(what);
        let (mut at, mut size) = (core::ptr::null(), 0);
        let ok = aw!(VerQueryValueA / VerQueryValueW(block.as_ptr(), what.ptr(), &mut at, &mut size));
        (ok != 0 && size > 0 && !at.is_null()).then_some((at, size))
    };
    let language = query("\\VarFileInfo\\Translation").map_or(0x04E4_0409, |(at, _)| unsafe { (at as *const u32).read_unaligned() });
    let text = |field: &str| {
        [language, 0x04B0_0409, 0x04E4_0409]
            .iter()
            .find_map(|l| query(&format!("\\StringFileInfo\\{:04X}{:04X}\\{field}", l & 0xFFFF, l >> 16)))
            .map_or(String::new(), |(at, size)| {
                if crate::text::wide() {
                    unsafe { from_wide(at as *const u16) }
                } else {
                    from_page(unsafe { core::slice::from_raw_parts(at, size as usize) })
                }
            })
            .trim()
            .to_string()
    };
    (text("CompanyName"), text("FileDescription"))
}

/// Deixa um administrador ver os processos dos outros usuários.
fn debug_privilege() {
    unsafe {
        let mut token = 0;
        if OpenProcessToken(GetCurrentProcess(), 0x28, &mut token) != 0 {
            enable(token, b"SeDebugPrivilege\0");
            CloseHandle(token);
        }
    }
}

pub unsafe fn enable(token: H, name: &[u8]) {
    let mut wanted = [1u32, 0, 0, 2];
    unsafe {
        if LookupPrivilegeValueA(0, name.as_ptr(), &mut wanted[1]) != 0 {
            AdjustTokenPrivileges(token, 0, wanted.as_ptr(), 16, 0, 0);
        }
    }
}

pub const PRIORITIES: [(u32, &str); 6] =
    [(0x100, "Tempo real"), (0x80, "Alta"), (0x8000, "Acima do normal"), (0x20, "Normal"), (0x4000, "Abaixo do normal"), (0x40, "Ociosa")];

pub fn priority(pid: u32) -> &'static str {
    let process = unsafe { OpenProcess(0x400, 0, pid) };
    if process == 0 {
        return "";
    }
    let class = unsafe { GetPriorityClass(process) };
    unsafe { CloseHandle(process) };
    PRIORITIES.iter().find(|(id, _)| *id == class).map_or("", |(_, name)| name)
}

// --- Rede ---------------------------------------------------------------------------------

/// Pede uma tabela da iphlpapi no tamanho que ela disser.
pub fn table(call: impl Fn(*mut u32, *mut u32) -> u32) -> Option<Vec<u8>> {
    table_at(call).map(|(data, _)| data)
}

/// A tabela e o endereço em que ela foi escrita: as que têm textos e listas apontam
/// para dentro de si.
pub fn table_at(call: impl Fn(*mut u32, *mut u32) -> u32) -> Option<(Vec<u8>, usize)> {
    let mut size = 0u32;
    let mut cells = vec![0u32; 1];
    for _ in 0..5 {
        match call(cells.as_mut_ptr(), &mut size) {
            0 => return Some((cells.iter().flat_map(|c| c.to_le_bytes()).collect(), cells.as_ptr() as usize)),
            // Sem nada para listar: tabela vazia, que é diferente de não informar.
            232 => return Some((vec![0; 4], 0)),
            122 | 111 => cells = vec![0u32; size as usize / 4 + 64],
            _ => return None,
        }
        size = cells.len() as u32 * 4;
    }
    None
}

pub fn dotted(address: u32) -> String {
    let [a, b, c, d] = address.to_le_bytes();
    format!("{a}.{b}.{c}.{d}")
}

fn adapters() -> Option<Vec<Adapter>> {
    let data = table(|to, size| unsafe { GetIfTable(to, size, 1) })?;
    let addresses = table(|to, size| unsafe { GetIpAddrTable(to, size, 1) }).unwrap_or_default();
    Some(parse_adapters(&data, &addresses))
}

/// Uma camada que o Windows põe sobre a placa ("Placa-Agendador de pacotes-0000"): do
/// Vista em diante elas vêm na lista, com o tráfego da própria placa outra vez.
fn layer(name: &str, all: &[Adapter]) -> bool {
    let Some((above, number)) = name.rsplit_once('-') else { return false };
    number.len() == 4 && number.bytes().all(|b| b.is_ascii_digit()) && all.iter().any(|a| !a.name.is_empty() && above.strip_prefix(a.name.as_str()).is_some_and(|rest| rest.starts_with('-')))
}

/// As linhas `MIB_IFROW` (860 bytes), sem a interface de retorno.
fn parse_adapters(data: &[u8], addresses: &[u8]) -> Vec<Adapter> {
    let owned = |index: u32| {
        addresses.get(4..).unwrap_or_default().chunks_exact(24).take(u32_at(addresses, 0) as usize).filter(|row| u32_at(row, 4) == index && u32_at(row, 0) != 0).map(|row| dotted(u32_at(row, 0))).collect()
    };
    let mut list: Vec<Adapter> = data
        .get(4..)
        .unwrap_or_default()
        .chunks_exact(860)
        .take(u32_at(data, 0) as usize)
        .filter(|row| u32_at(row, 516) != 24)
        .map(|row| Adapter {
            index: u32_at(row, 512),
            speed: u32_at(row, 524),
            mac: row[532..540].iter().take(u32_at(row, 528) as usize).map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-"),
            up: u32_at(row, 544) >= 4,
            received: u32_at(row, 552),
            errors: [u32_at(row, 568), u32_at(row, 592)],
            discards: [u32_at(row, 564), u32_at(row, 588)],
            packets: [[u32_at(row, 556), u32_at(row, 560)], [u32_at(row, 580), u32_at(row, 584)]],
            unknown: u32_at(row, 572),
            kind: u32_at(row, 516),
            mtu: u32_at(row, 520),
            // Quem manda diz 1 para ligada; o NT 4 deixa em branco.
            admin: u32_at(row, 540) != 2,
            state: u32_at(row, 544),
            changed: u32_at(row, 548),
            queue: u32_at(row, 596),
            sent: u32_at(row, 576),
            name: from_page(&row[604..604 + (u32_at(row, 600) as usize).min(256)]).trim().to_string(),
            addresses: owned(u32_at(row, 512)),
            ..Adapter::default()
        })
        .collect();
    let layers: Vec<bool> = list.iter().map(|adapter| layer(&adapter.name, &list)).collect();
    let mut each = layers.iter();
    list.retain(|_| each.next() != Some(&true));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uso_do_processador() {
        assert_eq!(busy(50, 100), 500);
        assert_eq!(busy(100, 100), 0);
        assert_eq!(busy(0, 0), 0);
        assert_eq!(permille(5, 0), 0);
        assert_eq!(per_second(500, 250), 2000);
    }

    fn entry(head: usize, next: u32, pid: u32, name: &str) -> Vec<u8> {
        // Escrito em 0x1000, e com três destes o nome só existe no último.
        let mut e = vec![0u8; head + 64];
        let mut put = |at: usize, v: u32| e[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(4, 1);
        put(0x44, pid);
        put(0x48, 4);
        put(0x68, 3 << 20);
        put(0x38, name.len() as u32 * 2);
        put(0x3C, if name.is_empty() { 0 } else { 0x1000 + 3 * (head as u32 + 64) });
        e.extend(name.encode_utf16().flat_map(|c| c.to_le_bytes()));
        e.resize(e.len().next_multiple_of(8), 0);
        let size = e.len() as u32;
        e[..4].copy_from_slice(&if next == 0 { 0 } else { size }.to_le_bytes());
        e
    }

    #[test]
    fn processos_do_nt4_e_do_2000() {
        for (head, io) in [(0x88, false), (0xB8, true)] {
            let data = [entry(head, 1, 0, ""), entry(head, 1, 8, ""), entry(head, 0, 120, "calc.exe")].concat();
            let list = parse_nt(&data, 0x1000, io);
            assert_eq!(list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["System Idle Process", "System", "calc.exe"]);
            assert_eq!((list[2].pid, list[2].parent, list[2].memory_k, list[2].read.is_some()), (120, 4, 3072, io));
        }
        assert!(parse_nt(&[0; 20], 0, true).is_empty());
    }

    #[test]
    fn placas_de_rede() {
        let mut data = vec![0u8; 4 + 860 * 4];
        data[0] = 4;
        for (i, (kind, name)) in [(24u32, "lo"), (6, "Placa"), (6, "Placa-QoS Packet Scheduler-0000"), (6, "Outra-0001")].iter().enumerate() {
            let row = &mut data[4 + 860 * i..][..860];
            row[512] = i as u8 + 1;
            row[516] = *kind as u8;
            row[528] = 6;
            row[532..538].copy_from_slice(&[0, 1, 2, 3, 4, 0xAB]);
            row[600] = name.len() as u8;
            row[604..604 + name.len()].copy_from_slice(name.as_bytes());
        }
        let mut addresses = vec![0u8; 28];
        addresses[..12].copy_from_slice(&[1, 0, 0, 0, 10, 0, 0, 7, 2, 0, 0, 0]);
        let list = parse_adapters(&data, &addresses);
        assert_eq!(list.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Placa", "Outra-0001"]);
        assert_eq!((list[0].name.as_str(), list[0].mac.as_str(), list[0].addresses[0].as_str()), ("Placa", "00-01-02-03-04-AB", "10.0.0.7"));
        assert!(parse_adapters(&[], &[]).is_empty());
    }

    #[test]
    fn o_que_passou_por_uma_placa() {
        let before = Adapter { received: u32::MAX - 99, packets: [[5, 1], [0, 0]], ..Default::default() };
        let mut now = Adapter { received: 100, sent: 50, packets: [[25, 1], [1, 0]], down_rate: 200, up_rate: 50, ..Default::default() };
        now.follow(&before, 500);
        assert_eq!((now.seen.bytes, now.seen.peak, now.seen.pace, now.seen.ms), ([200, 50], [200, 50], [40, 2], 500));
        let mut later = Adapter { received: 100, sent: 50, packets: [[25, 1], [1, 0]], ..Default::default() };
        later.follow(&now, 1000);
        assert_eq!((later.seen.bytes, later.seen.peak, later.seen.pace, later.seen.fastest), ([200, 50], [200, 50], [0, 0], [40, 2]));
    }

    #[test]
    fn deste_windows() {
        let mut sys = Sys::new();
        sys.read_processes();
        assert!(sys.ram_total_k > 0 && sys.ram_used_k <= sys.ram_total_k);
        assert!(sys.process(unsafe { GetCurrentProcessId() }).is_some());
        assert!(!windows_folder().is_empty());
    }
}
