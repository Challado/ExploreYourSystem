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
use core::sync::atomic::{AtomicU32, Ordering};

use crate::aw;
use crate::cell::Global;
use crate::past::{History, UNKNOWN, missed};
use crate::text::{from_page, from_wide, read, z};
use crate::win::*;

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
    // Um número só, para qualquer linha de execução poder perguntar.
    static KNOWN: AtomicU32 = AtomicU32::new(0);
    let kept = KNOWN.load(Ordering::Relaxed);
    if kept != 0 {
        return Windows { nt: kept >> 28 & 1 != 0, major: kept >> 20 & 0xFF, minor: kept >> 16 & 0xF, build: kept & 0xFFFF };
    }
    let mut info: VersionInfo = unsafe { core::mem::zeroed() };
    info.size = size_of::<VersionInfo>() as u32;
    unsafe { GetVersionExA(&mut info) };
    let known = Windows { nt: info.platform == 2, major: info.major, minor: info.minor, build: info.build & 0xFFFF };
    KNOWN.store(1 << 29 | (known.nt as u32) << 28 | (known.major & 0xFF) << 20 | (known.minor & 0xF) << 16 | known.build, Ordering::Relaxed);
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
pub fn ask(class: u32, start: usize) -> Option<(Vec<u8>, usize)> {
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
    /// Quantas estão prontas, só esperando um processador livre.
    pub waiting: u32,
    pub handles: Option<u32>,
    pub session: Option<u32>,
    pub started: u64,
    pub read: Option<u64>,
    pub written: Option<u64>,
    pub more: More,
    /// A memória privada (K) quando foi visto pela primeira vez.
    pub first_k: Option<u32>,
    /// O maior uso do processador já visto, e a hora (`GetTickCount`) em que o usou pela última vez.
    pub cpu_peak: u32,
    pub active: u32,
    pub info: Info,
}

/// O que só o Windows NT conta de cada processo.
#[derive(Clone, Default)]
pub struct More {
    pub user: u64,
    pub kernel: u64,
    pub base: u32,
    pub peak_k: u32,
    pub virtual_k: u32,
    pub peak_virtual_k: u32,
    pub peak_private_k: u32,
    /// Do núcleo: a parte que pode ir ao disco e a que não pode, e os picos.
    pub paged_k: u32,
    pub nonpaged_k: u32,
    pub faults: u32,
    /// Leituras, gravações e outras, e os bytes das outras; só do 2000 em diante.
    pub calls: Option<[u64; 3]>,
    pub other: Option<u64>,
    pub switches: u32,
    pub running: u32,
    pub suspended: bool,
    /// Bytes lidos e gravados por segundo, desde a leitura de antes; só do 2000 em diante.
    pub io_rate: Option<u64>,
    pub peak_paged_k: u32,
    pub peak_nonpaged_k: u32,
    /// Por segundo, desde a leitura de antes.
    pub fault_rate: u32,
    /// Bytes lidos e gravados: arquivos, e o que mais passa por leitura e gravação.
    pub moved_rate: u64,
    pub switch_rate: u32,
}

/// O que não muda durante a vida do processo: lê-se uma vez.
#[derive(Clone, Default)]
pub struct Info {
    pub path: String,
    pub command: String,
    pub user: String,
    pub company: String,
    pub description: String,
    pub version: String,
    /// Os dois primeiros bytes do arquivo em diante: o tipo de programa e a plataforma.
    pub kind: &'static str,
    pub platform: &'static str,
    pub original: String,
    pub copyright: String,
    pub downloaded: &'static str,
    pub compatibility: String,
    /// O atalho por onde a pessoa o abriu.
    pub shortcut: String,
    /// A versão do Windows mais antiga em que o arquivo diz abrir; zero se não diz.
    pub oldest: (u16, u16),
    /// A conta perdeu grupos ou direitos ao abrir o processo; só do 2000 em diante.
    pub restricted: Option<bool>,
}

#[derive(Default)]
pub struct Event {
    pub when: [u16; 8],
    pub what: &'static str,
    pub name: String,
    pub pid: u32,
    pub path: String,
    pub details: String,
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

/// O que o Windows conta de si, por segundo; `None` no que ele não conta.
#[derive(Clone, Copy, Default, Debug)]
pub struct Pace {
    pub switches: Option<u32>,
    pub calls: Option<u32>,
    pub interrupts: Option<u32>,
    /// Páginas lidas do disco e gravadas nele por falta de memória e, só no 95, 98 e Me,
    /// as que foram largadas.
    pub page_in: Option<u32>,
    pub page_out: Option<u32>,
    pub dropped: Option<u32>,
}

/// Como o NT reparte a memória, em KB.
#[derive(Clone, Copy, Default, Debug)]
pub struct Shares {
    pub commit: u32,
    pub limit: u32,
    pub peak: u32,
    pub paged: u32,
    pub nonpaged: u32,
    /// O que os arquivos abertos ocupam agora, e o máximo desde a partida.
    pub cache: u32,
    pub cache_peak: u32,
    /// O próprio Windows e os drivers.
    pub code: u32,
    pub drivers: u32,
}

/// Um disco físico, para os gráficos: só o NT os conta em separado.
pub struct Drive {
    pub number: u8,
    pub name: String,
    /// A partir da segunda leitura.
    pub rates: Option<crate::disks::Rates>,
    pub load_history: History,
    pub wait_history: History,
    pub read_history: History,
    pub write_history: History,
    load: crate::disks::Load,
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
    pub drives: Vec<Drive>,
    drives_at: Option<u32>,
    pub pace: Pace,
    pub shares: Option<Shares>,
    /// Bytes por segundo recebidos e enviados.
    pub net: Option<(u64, u64)>,
    /// Conexões TCP estabelecidas e pedaços mandados de novo por segundo.
    pub links: Option<(u32, Option<u32>)>,
    last_resent: Option<u32>,
    pub adapters: Vec<Adapter>,
    /// Este Windows lista as placas de rede?
    pub lists_adapters: bool,
    pub processes: Vec<Process>,
    /// O Histórico conta também o que o Windows anotou (a opção `history.windows`).
    pub noted: bool,
    /// As colunas à vista: o que custa a ler só se pergunta para elas.
    pub wanted: Vec<usize>,
    /// Das duas últimas leituras, a hora e, de cada thread, o número, o tempo e as trocas.
    pub marks: [(u32, Vec<Mark>); 2],
    /// Os processos em acompanhamento: número, início e o acesso, que continua valendo
    /// depois que ele termina e diz o código de saída.
    watched: Vec<(u32, u64, H, u32)>,
    /// Os serviços de cada processo e quando se perguntou.
    pub hosts: (u32, Vec<(u32, String)>),
    pub events: Vec<Event>,
    pub cpu_history: History,
    pub core_history: Vec<History>,
    pub ram_history: History,
    pub swap_history: History,
    pub read_history: History,
    pub write_history: History,
    pub down_history: History,
    pub up_history: History,
    pub fault_history: History,
    /// Os bytes que os programas leem, gravam e pedem de outro jeito, por segundo: inclui o
    /// que nem chega ao disco. Só no NT.
    pub files: Option<[u64; 3]>,
    pub file_history: [History; 3],
    last_files: Option<[u64; 3]>,
    /// De quanto em quanto tempo se lê, em ms.
    pub every: u32,
    /// Quantas leituras faltaram antes desta: o computador dormiu.
    pub missed: usize,

    /// As fichas da página Discos.
    pub disks: crate::disks::Disks,
    pub gpu: crate::gpu::Gpu,
    /// A ficha da página Processador e placa-mãe.
    pub hardware: crate::hardware::Hardware,
    /// O da página "Rede".
    pub network: crate::network::Network,

    last_tick: u32,
    last_cores: Vec<(u64, u64)>,
    last_parts: Option<[u64; 4]>,
    last_counts: Option<[u32; 5]>,
    last_interrupts: Option<u32>,
    page_faults: Option<Counter>,
    paging: [Option<Counter>; 3],
    last_disk: Option<(u64, u64)>,
    last_process_tick: u32,
    kernel: Option<Counter>,
    reads: Option<Counter>,
    writes: Option<Counter>,
    dial_in: Option<Counter>,
    dial_out: Option<Counter>,
}

impl Sys {
    pub fn new() -> Self {
        let mut info = [0u32; 9];
        unsafe { GetSystemInfo(info.as_mut_ptr()) };
        let mut sys = Self { processors: info[5].max(1), every: 1000, ..Self::default() };
        if windows().nt {
            debug_privilege();
        } else {
            sys.kernel = Counter::start("KERNEL\\CPUUsage", "KERNEL\\CPUUsage");
            sys.page_faults = Counter::start("VMM\\cPageFaults", "VMM\\cPageFaults");
            sys.paging = ["VMM\\cPageIns", "VMM\\cPageOuts", "VMM\\cDiscards"].map(|name| Counter::start(name, name));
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
        self.missed = missed(ms, self.every);
        self.read_cpu(ms);
        self.read_memory();
        self.read_disk(ms);
        self.read_network(ms);

        let bytes = |v: Option<u64>| v.map_or(UNKNOWN, |v| v.min(UNKNOWN as u64 - 1) as u32);
        let (read, written) = self.disk.unzip();
        let (down, up) = self.net.unzip();
        self.core_history.resize_with(self.cores.len(), History::default);
        let whole = [
            (&mut self.cpu_history, self.cpu.unwrap_or(UNKNOWN)),
            (&mut self.ram_history, permille(self.ram_used_k as u64, self.ram_total_k as u64)),
            (&mut self.swap_history, permille(self.swap_used_k as u64, self.swap_total_k as u64)),
            (&mut self.read_history, bytes(read)),
            (&mut self.write_history, bytes(written)),
            (&mut self.down_history, bytes(down)),
            (&mut self.up_history, bytes(up)),
            (&mut self.fault_history, self.faults.unwrap_or(UNKNOWN)),
        ];
        let files = self.file_history.iter_mut().enumerate().map(|(i, history)| (history, bytes(self.files.map(|files| files[i]))));
        let cores = self.core_history.iter_mut().zip(self.cores.iter().copied());
        for (history, value) in whole.into_iter().chain(files).chain(cores) {
            history.skip(self.missed);
            history.push(value);
        }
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
        let interrupts = (0..self.processors as usize).fold(0u32, |sum, i| sum.wrapping_add(u32_at(&data, 48 * i + 40)));
        self.pace.interrupts = self.last_interrupts.replace(interrupts).map(|last| per_second(interrupts.wrapping_sub(last) as u64, ms) as u32);
        // O tempo todo; e, dele, o do núcleo sem o ocioso, o das DPC e o das interrupções.
        let sum = |at: usize| (0..self.processors as usize).map(|i| u64_at(&data, 48 * i + at)).sum::<u64>();
        let now = [sum(8) + sum(16), sum(8).saturating_sub(sum(0)), sum(24), sum(32)];
        if let Some(last) = self.last_parts.replace(now) {
            let whole = now[0].wrapping_sub(last[0]);
            self.parts = Some([1, 2, 3].map(|i| permille(now[i].saturating_sub(last[i]), whole)));
        }
    }

    fn read_memory(&mut self) {
        [self.ram_total_k, self.ram_used_k, self.swap_total_k, self.swap_used_k] = Machine::read().memory.map(|bytes| (bytes >> 10).min(u32::MAX as u64) as u32);
    }

    fn read_disk(&mut self, ms: u32) {
        if !windows().nt {
            self.faults = self.page_faults.as_mut().and_then(|c| c.read(ms));
            let read = self.reads.as_mut().and_then(|c| c.read(ms));
            let written = self.writes.as_mut().and_then(|c| c.read(ms));
            self.disk = read.or(written).map(|_| (read.unwrap_or(0) as u64, written.unwrap_or(0) as u64));
            let [page_in, page_out, dropped] = self.paging.each_mut().map(|counter| counter.as_mut().and_then(|c| c.read(ms)));
            self.pace = Pace { page_in, page_out, dropped, ..Pace::default() };
            return;
        }
        let Some((data, _)) = ask(2, 1024) else { return };
        let now = (u64_at(&data, 8), u64_at(&data, 16));
        self.disk = self.last_disk.map(|last| (per_second(now.0.saturating_sub(last.0), ms), per_second(now.1.saturating_sub(last.1), ms)));
        self.last_disk = Some(now);
        let files = [8, 16, 24].map(|at| u64_at(&data, at));
        self.files = self.last_files.replace(files).map(|last| [0, 1, 2].map(|i| per_second(files[i].saturating_sub(last[i]), ms)));
        if let Some((counts, shares)) = performance(&data) {
            let moved = self.last_counts.replace(counts).map(|last| [0, 1, 2, 3, 4].map(|i| per_second(counts[i].wrapping_sub(last[i]) as u64, ms) as u32));
            self.faults = moved.map(|moved| moved[0]);
            self.pace = Pace { page_in: moved.map(|m| m[1]), page_out: moved.map(|m| m[2]), switches: moved.map(|m| m[3]), calls: moved.map(|m| m[4]), ..self.pace };
            if data.len() < 312 {
                self.pace = Pace { interrupts: self.pace.interrupts, ..Pace::default() };
            }
            let cache = ask(21, 64).map(|(data, _)| [0, 4].map(|at| u32_at(&data, at) >> 10)).unwrap_or_default();
            self.shares = (data.len() >= 312).then_some(Shares { cache: cache[0], cache_peak: cache[1], ..shares });
        }
        self.read_drives();
        // A conta de cima é a dos arquivos, e inclui o que nem chega ao disco; a dos discos,
        // quando o Windows a faz, é a verdadeira.
        if self.drives.iter().any(|drive| drive.rates.is_some()) {
            self.disk = Some(self.drives.iter().filter_map(|drive| drive.rates.as_ref()).fold((0, 0), |sum, rates| (sum.0 + rates.bytes[0], sum.1 + rates.bytes[1])));
        }
    }

    /// A carga de cada disco físico. Quais existem, só se pergunta de vez em quando.
    fn read_drives(&mut self) {
        let now = unsafe { GetTickCount() };
        if self.drives_at.is_none_or(|at| now.wrapping_sub(at) >= DRIVES_MS) {
            self.drives_at = Some(now);
            for number in (0..16).filter(|number| !self.drives.iter().any(|drive| drive.number == *number)).collect::<Vec<u8>>() {
                if let Some(load) = crate::disks::read_load(number) {
                    self.drives.push(Drive { number, name: crate::disks::name_of(number), rates: None, load_history: History::default(), wait_history: History::default(), read_history: History::default(), write_history: History::default(), load });
                }
            }
            self.drives.sort_by_key(|drive| drive.number);
        }
        self.drives.retain_mut(|drive| {
            let Some(load) = crate::disks::read_load(drive.number) else { return false };
            let rates = load.since(&drive.load);
            drive.load = load;
            let bytes = |v: u64| v.min(UNKNOWN as u64 - 1) as u32;
            for (history, value) in [
                (&mut drive.read_history, bytes(rates.bytes[0])),
                (&mut drive.write_history, bytes(rates.bytes[1])),
                (&mut drive.load_history, rates.busy.unwrap_or(UNKNOWN)),
                // Sem nada pedido não há demora.
                (&mut drive.wait_history, bytes(rates.waits[0].unwrap_or(0))),
            ] {
                history.skip(self.missed);
                history.push(value);
            }
            drive.rates = Some(rates);
            true
        });
    }

    /// Os objetos de janela e de desenho em uso: o total e quem mais tem, no 2000 e no XP.
    pub fn objects(&self) -> Option<[(u32, String, u32); 2]> {
        let mut out = [(0, String::new(), 0), (0, String::new(), 0)];
        for process in self.processes.iter().filter(|p| p.pid > 4) {
            unsafe {
                let handle = OpenProcess(0x400, 0, process.pid);
                if handle != 0 {
                    for (kind, (total, name, most)) in out.iter_mut().enumerate() {
                        let count = GetGuiResources(handle, kind as u32);
                        *total += count;
                        if count > *most {
                            (*name, *most) = (process.name.clone(), count);
                        }
                    }
                    CloseHandle(handle);
                }
            }
        }
        (out[0].0 > 0).then_some(out)
    }

    fn read_network(&mut self, ms: u32) {
        let mut tcp = [0u32; 32];
        self.links = (unsafe { GetTcpStatistics(tcp.as_mut_ptr()) } == 0).then(|| (tcp[8], self.last_resent.replace(tcp[11]).map(|last| per_second(tcp[11].wrapping_sub(last) as u64, ms) as u32)));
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
        let (mut list, marks) = if windows().nt { nt_list() } else { (classic_processes(), Vec::new()) };
        self.marks.swap(0, 1);
        self.marks[1] = (self.last_process_tick, marks);
        let first = self.processes.is_empty();
        let ended = self.ended();
        // Quem tem o acesso aberto por alguém continua na lista depois de terminar.
        // E o NT ainda lista os que acabaram e que outro programa acompanha: não têm threads.
        list.retain(|p| (p.threads > 0 || p.pid == 0) && !ended.iter().any(|(pid, started, _)| *pid == p.pid && *started == p.started));
        for process in &mut list {
            let before = self.processes.iter().find(|p| p.pid == process.pid && p.started == process.started && p.name == process.name);
            match before {
                Some(before) => {
                    (process.info, process.first_k, process.cpu_peak, process.active) = (before.info.clone(), before.first_k, before.cpu_peak, before.active);
                    if process.time > before.time || process.more.switches != before.more.switches {
                        process.active = now;
                    }
                    if let (Some(now), Some(then)) = (process.time, before.time) {
                        process.cpu = Some(permille(now.saturating_sub(then), ms as u64 * 10_000 * self.processors as u64));
                        process.cpu_peak = process.cpu_peak.max(process.cpu.unwrap_or(0));
                    }
                    let moved = |process: &Process| Some(process.read? + process.written?);
                    process.more.io_rate = moved(process).zip(moved(before)).map(|(now, then)| per_second(now.saturating_sub(then), ms));
                    process.more.fault_rate = per_second(process.more.faults.wrapping_sub(before.more.faults) as u64, ms) as u32;
                    if let (Some(now), Some(then)) = (process.read.zip(process.written), before.read.zip(before.written)) {
                        process.more.moved_rate = per_second((now.0 + now.1).saturating_sub(then.0 + then.1), ms);
                    }
                    // Uma thread que termina leva a conta dela embora.
                    process.more.switch_rate = per_second(process.more.switches.saturating_sub(before.more.switches) as u64, ms) as u32;
                }
                None => {
                    describe(process);
                    process.first_k = process.private_k.or(Some(process.memory_k));
                    process.active = now;
                    // Esperar (0x100000) e perguntar o código (0x400).
                    let handle = if process.pid > 4 { unsafe { OpenProcess(0x10_0400, 0, process.pid) } } else { 0 };
                    if handle != 0 && unsafe { WaitForSingleObject(handle, 0) } == 0 {
                        // Já tinha terminado: sai da lista logo abaixo.
                        process.threads = 0;
                        unsafe { CloseHandle(handle) };
                        continue;
                    }
                    if handle != 0 {
                        self.watched.push((process.pid, process.started, handle, now));
                    }
                    self.hosts.0 = 0;
                    if !first {
                        self.note(Event { what: "Processo iniciado", name: process.name.clone(), pid: process.pid, path: process.info.path.clone(), ..Event::default() });
                    }
                }
            }
        }
        list.retain(|p| p.threads > 0 || p.pid == 0);
        let gone: Vec<Event> = self
            .processes
            .iter()
            .filter(|p| !list.iter().any(|n| n.pid == p.pid && n.started == p.started && n.name == p.name))
            .map(|p| Event {
                what: "Processo encerrado",
                name: p.name.clone(),
                pid: p.pid,
                path: p.info.path.clone(),
                details: ended.iter().find(|(pid, started, _)| *pid == p.pid && *started == p.started).map_or(String::new(), |(.., text)| text.clone()),
                ..Event::default()
            })
            .collect();
        gone.into_iter().for_each(|event| self.note(event));
        self.processes = list;
    }

    /// Anota no Histórico, com a hora de agora.
    pub fn note(&mut self, event: Event) {
        if self.events.len() >= 1000 {
            self.events.remove(0);
        }
        self.events.push(Event { when: crate::text::now(), ..event });
    }

    /// Os que terminaram desde a leitura anterior: quanto duraram e com que código saíram.
    fn ended(&mut self) -> Vec<(u32, u64, String)> {
        let mut out = Vec::new();
        self.watched.retain(|&(pid, started, handle, seen)| unsafe {
            if WaitForSingleObject(handle, 0) != 0 {
                return true;
            }
            let (mut code, mut times) = (0, [0u64; 4]);
            GetExitCodeProcess(handle, &mut code);
            // Criação e saída. O 95 não sabe: conta-se de quando ele foi visto.
            let [born, died] = if GetProcessTimes(handle, &mut times[0], &mut times[1], &mut times[2], &mut times[3]) != 0 { [times[0], times[1]] } else { [0; 2] };
            let seconds = if born > 0 && died >= born { (died - born) / 10_000_000 } else { (GetTickCount().wrapping_sub(seen) / 1000) as u64 };
            CloseHandle(handle);
            // Os códigos de erro do Windows se leem em hexadecimal.
            let code = if code < 0x1_0000 { code.to_string() } else { format!("0x{code:08X}") };
            out.push((pid, started, crate::text::fill("durou {0} · código de saída {1}", &[&crate::text::duration(seconds), &code])));
            false
        });
        out
    }

    pub fn process(&self, pid: u32) -> Option<&Process> {
        self.processes.iter().find(|p| p.pid == pid)
    }
    pub fn process_name(&self, pid: u32) -> String {
        self.process(pid).map_or_else(String::new, |p| p.name.clone())
    }
}

/// De quanto em quanto se procura um disco novo.
const DRIVES_MS: u32 = 30_000;

/// `SYSTEM_PERFORMANCE_INFORMATION`: as faltas de página, as páginas lidas e gravadas, as
/// trocas de contexto e as chamadas, que só crescem; e como a memória está repartida.
fn performance(d: &[u8]) -> Option<([u32; 5], Shares)> {
    // O começo basta para as faltas de página; o fim, que não venha, fica em zero.
    if d.len() < 64 {
        return None;
    }
    let k = |at: usize| u32_at(d, at).saturating_mul(4);
    let counts = [u32_at(d, 60), u32_at(d, 80), u32_at(d, 96).wrapping_add(u32_at(d, 104)), u32_at(d, 296), u32_at(d, 308)];
    Some((counts, Shares { commit: k(48), limit: k(52), peak: k(56), paged: k(112), nonpaged: k(116), code: k(140), drivers: k(172), ..Shares::default() }))
}

/// Quanto resta, em %, dos recursos do 95, 98 e Me: os do sistema, os de desenho e os de
/// janela. A biblioteca é a do medidor de recursos do próprio Windows, quando instalado.
pub fn resources() -> Option<[u32; 3]> {
    if windows().nt {
        return None;
    }
    let ask: unsafe extern "system" fn(u32) -> u32 = unsafe {
        let module = LoadLibraryA(c"rsrc32.dll".as_ptr() as *const u8);
        let address = if module == 0 { 0 } else { GetProcAddress(module, c"_MyGetFreeSystemResources32@4".as_ptr() as *const u8) };
        if address == 0 {
            return None;
        }
        core::mem::transmute(address)
    };
    let left = [0, 1, 2].map(|kind| unsafe { ask(kind) } & 0xFFFF);
    left.iter().all(|percent| *percent <= 100).then_some(left)
}

fn busy(idle: u64, all: u64) -> u32 {
    1000 - permille(idle, all).min(1000) * (all > 0) as u32 - 1000 * (all == 0) as u32
}

/// Lê a lista de processos do Windows NT.
pub fn nt_processes() -> Vec<Process> {
    nt_list().0
}

/// Os processos e, de todas as threads, o que serve para comparar com a leitura seguinte.
fn nt_list() -> (Vec<Process>, Vec<Mark>) {
    let Some((data, base)) = ask(5, 64 << 10) else { return Default::default() };
    let new = windows().major >= 5;
    (parse_nt(&data, base, new), marks(&data, if new { 0xB8 } else { 0x88 }))
}

fn marks(data: &[u8], head: usize) -> Vec<Mark> {
    let (mut at, mut out) = (0, Vec::new());
    loop {
        let entry = data.get(at..).unwrap_or_default();
        if entry.len() < head {
            break;
        }
        if u32_at(entry, 0x44) != 0 {
            out.extend(threads_in(&entry[head..], u32_at(entry, 4)).map(|thread| (thread.id, thread.user + thread.kernel, thread.switches)));
        }
        match u32_at(entry, 0) as usize {
            0 => break,
            next => at += next,
        }
    }
    out.sort_unstable();
    out
}

/// Quanto cada thread usou desde uma leitura de antes: o processador, em milésimos da
/// máquina, e as trocas de contexto por segundo. `before` está em ordem.
pub fn thread_pace(thread: &Thread, before: &[Mark], ms: u32, processors: u32) -> Option<(u32, u32)> {
    let at = before.binary_search_by(|(id, ..)| id.cmp(&thread.id)).ok()?;
    let (_, time, switches) = before[at];
    let moved = (thread.user + thread.kernel).checked_sub(time)?;
    (ms > 0).then(|| (permille(moved, ms as u64 * 10_000 * processors.max(1) as u64), per_second(thread.switches.wrapping_sub(switches) as u64, ms) as u32))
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
            // 64 bytes por thread; o estado 1 é o das prontas. As do ocioso não contam.
            waiting: if pid == 0 { 0 } else { (0..threads as usize).filter(|i| u32_at(entry, head + i * 64 + 0x34) == 1).count() as u32 },
            handles: Some(u32_at(entry, 0x4C)),
            session: with_io.then(|| u32_at(entry, 0x50)),
            started: u64_at(entry, 0x20),
            read: with_io.then(|| u64_at(entry, 0xA0)),
            written: with_io.then(|| u64_at(entry, 0xA8)),
            more: More {
                user: u64_at(entry, 0x28),
                kernel: u64_at(entry, 0x30),
                base: u32_at(entry, 0x40),
                peak_k: u32_at(entry, 0x64) >> 10,
                virtual_k: u32_at(entry, 0x5C) >> 10,
                peak_virtual_k: u32_at(entry, 0x58) >> 10,
                peak_private_k: u32_at(entry, 0x80) >> 10,
                paged_k: u32_at(entry, 0x70) >> 10,
                nonpaged_k: u32_at(entry, 0x78) >> 10,
                peak_paged_k: u32_at(entry, 0x6C) >> 10,
                peak_nonpaged_k: u32_at(entry, 0x74) >> 10,
                faults: u32_at(entry, 0x60),
                calls: with_io.then(|| [0x88, 0x90, 0x98].map(|at| u64_at(entry, at))),
                other: with_io.then(|| u64_at(entry, 0xB0)),
                ..tally(&entry[head..], threads)
            },
            first_k: None,
            cpu_peak: 0,
            active: 0,
            info: Info::default(),
        });
        if next == 0 {
            break;
        }
        at += next;
    }
    list
}

/// Uma thread como o Windows NT a conta.
pub struct Thread {
    pub id: u32,
    pub user: u64,
    pub kernel: u64,
    pub started: u64,
    pub address: u32,
    pub priority: u32,
    pub base: u32,
    pub switches: u32,
    /// 2 = executando, 5 = esperando; e o que ela espera.
    pub state: u32,
    pub waiting: u32,
    /// A batida do relógio do Windows em que começou a esperar.
    pub since: u32,
}

/// Os registros `SYSTEM_THREAD_INFORMATION` de 32 bits, que vêm atrás de cada processo.
fn threads_in(data: &[u8], count: u32) -> impl Iterator<Item = Thread> {
    data.chunks_exact(64).take(count as usize).map(|t| Thread {
        kernel: u64_at(t, 0),
        user: u64_at(t, 8),
        started: u64_at(t, 16),
        since: u32_at(t, 24),
        address: u32_at(t, 28),
        id: u32_at(t, 36),
        priority: u32_at(t, 40),
        base: u32_at(t, 44),
        switches: u32_at(t, 48),
        state: u32_at(t, 52),
        waiting: u32_at(t, 56),
    })
}

/// O número de uma thread, o tempo de processador e as trocas de contexto até ali.
pub type Mark = (u32, u64, u32);

/// O que as threads somam. Suspenso é o processo em que todas esperam ser soltas.
fn tally(data: &[u8], count: u32) -> More {
    let mut sum = More { suspended: count > 0, ..More::default() };
    for thread in threads_in(data, count) {
        sum.switches = sum.switches.wrapping_add(thread.switches);
        sum.running += (thread.state == 2) as u32;
        sum.suspended &= thread.state == 5 && thread.waiting == 5;
    }
    sum
}

/// As threads de um processo do Windows NT, com os endereços e os estados de agora.
pub fn threads(pid: u32) -> Vec<Thread> {
    let Some((data, _)) = ask(5, 64 << 10) else { return Vec::new() };
    threads_of(&data, pid, if windows().major >= 5 { 0xB8 } else { 0x88 })
}

fn threads_of(data: &[u8], pid: u32, head: usize) -> Vec<Thread> {
    let mut at = 0;
    loop {
        let entry = data.get(at..).unwrap_or_default();
        let next = u32_at(entry, 0) as usize;
        if entry.len() >= head && u32_at(entry, 0x44) == pid {
            return threads_in(&entry[head..], u32_at(entry, 4)).collect();
        }
        if next == 0 || entry.len() < head {
            return Vec::new();
        }
        at += next;
    }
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
/// O arquivo de cada programa aberto agora.
pub fn running() -> Vec<(u32, String)> {
    let list = if windows().nt { nt_processes() } else { classic_processes() };
    list.into_iter().map(|process| (process.pid, if windows().nt { full_path(&Parameters::of(process.pid).path) } else { process.info.path })).filter(|(_, path)| !path.is_empty()).collect()
}

pub fn classic_processes() -> Vec<Process> {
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
            let start = start_parameters(handle);
            let (path, command) = (start.path, start.command);
            process.info.shortcut = start.shortcut;
            let module = read(260, |to, n| unsafe {
                GetModuleFileNameExW(handle, 0, to, n);
            });
            process.info.path = full_path(if module.is_empty() { &path } else { &module });
            process.info.command = command;
            process.info.user = owner(handle);
            process.info.restricted = restricted(handle);
            unsafe { CloseHandle(handle) };
        }
    }
    let file = version_of(&process.info.path);
    let info = &mut process.info;
    (info.company, info.description, info.version, info.original, info.copyright) = (file.company, file.description, file.version, file.original, file.copyright);
    if at_hand(&info.path) {
        ((info.kind, info.platform), info.oldest) = crate::image::about(&info.path);
        info.downloaded = crate::image::downloaded(&info.path);
    }
    info.compatibility = crate::image::compatibility(&info.path);
}

/// O que se lê de um processo que não está na lista do programa: noutra linha de execução ela não
/// pode ser tocada. O caminho só vem de fora no 95, 98 e Me, em que é o próprio nome.
pub fn about(pid: u32, path: &str) -> Info {
    let mut process = Process { pid, info: Info { path: path.to_string(), ..Info::default() }, ..Process::default() };
    describe(&mut process);
    process.info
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

/// Há quantos segundos o Windows está ligado. O contador de costume volta ao zero a cada 49
/// dias; o NT também diz a hora em que partiu.
pub fn uptime() -> u64 {
    let ticks = unsafe { GetTickCount() } as u64 / 1000;
    let (Some((data, _)), true) = (ask(3, 48), windows().nt) else { return ticks };
    let (boot, now) = (u64_at(&data, 0), u64_at(&data, 8));
    if boot == 0 || now < boot { ticks } else { (now - boot) / 10_000_000 }
}

/// O tamanho da máquina: processadores, a página da memória, e os totais.
pub struct Machine {
    pub processors: u32,
    pub page: u32,
    /// A memória e a parte em uso; e as duas com o arquivo de paginação, em bytes.
    pub memory: [u64; 4],
}

impl Machine {
    pub fn read() -> Self {
        let (mut info, mut large) = ([0u32; 9], [0u64; 8]);
        unsafe { GetSystemInfo(info.as_mut_ptr()) };
        large[0] = 64;
        let (total, free, page_total, page_free) = if unsafe { GlobalMemoryStatusEx(large.as_mut_ptr()) } != 0 {
            (large[1], large[2], large[3], large[4])
        } else {
            let mut status = [32u32, 0, 0, 0, 0, 0, 0, 0];
            unsafe { GlobalMemoryStatus(status.as_mut_ptr()) };
            (status[2] as u64, status[3] as u64, status[4] as u64, status[5] as u64)
        };
        Self { processors: info[5].max(1), page: info[1].max(1), memory: [total, total.saturating_sub(free), page_total, page_total.saturating_sub(page_free)] }
    }
}

/// O bloco de parâmetros de um processo do NT (`RTL_USER_PROCESS_PARAMETERS`).
#[derive(Default)]
pub struct Parameters {
    pub path: String,
    pub command: String,
    pub folder: String,
    pub shortcut: String,
    /// Onde começam as variáveis de ambiente, no espaço dele.
    environment: u32,
}

impl Parameters {
    pub fn of(pid: u32) -> Self {
        let handle = if windows().nt && pid > 4 { unsafe { OpenProcess(0x410, 0, pid) } } else { 0 };
        if handle == 0 {
            return Self::default();
        }
        let found = start_parameters(handle);
        unsafe { CloseHandle(handle) };
        found
    }

    /// As variáveis de ambiente que o processo tem agora: nome e valor.
    pub fn variables(&self, pid: u32) -> Vec<(String, String)> {
        let handle = if self.environment != 0 { unsafe { OpenProcess(0x410, 0, pid) } } else { 0 };
        if handle == 0 {
            return Vec::new();
        }
        let (mut units, mut got, mut region) = (Vec::new(), 0, [0u32; 7]);
        unsafe {
            // Até o fim da região em que o bloco está.
            if VirtualQueryEx(handle, self.environment as usize, region.as_mut_ptr(), 28) != 0 {
                let left = (region[0] + region[3]).saturating_sub(self.environment).min(64 << 10);
                units = vec![0u16; left as usize / 2];
                ReadProcessMemory(handle, self.environment as usize, units.as_mut_ptr() as *mut u8, units.len() * 2, &mut got);
            }
            CloseHandle(handle);
        }
        units.truncate(got / 2);
        variables(&units)
    }
}

/// Um bloco de ambiente: "NOME=valor", cada um com o seu zero, até um vazio. Os que começam
/// por "=" são as pastas de cada unidade, que o Windows guarda para si.
fn variables(units: &[u16]) -> Vec<(String, String)> {
    let lines = units.split(|unit| *unit == 0).take_while(|line| !line.is_empty()).map(String::from_utf16_lossy);
    lines.filter_map(|line| line.split_once('=').filter(|(name, _)| !name.is_empty()).map(|(name, value)| (name.to_string(), value.to_string()))).collect()
}

fn start_parameters(process: H) -> Parameters {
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
        parameters => Parameters {
            path: text(parameters + 0x38),
            command: text(parameters + 0x40),
            folder: text(parameters + 0x24),
            // Com esta marca, o título da janela é o caminho do atalho.
            shortcut: if word(parameters + 0x68) & 0x800 != 0 { text(parameters + 0x70) } else { String::new() },
            environment: word(parameters + 0x48),
        },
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
        lookup(cells[0] as usize).0
    }
}

/// A conta do processo abre menos do que a pessoa pode? É o que faz o "Executar como" do XP com
/// "Proteger o computador", e o que alguns programas fazem com as partes deles.
fn restricted(process: H) -> Option<bool> {
    if windows().major < 5 {
        return None;
    }
    unsafe {
        let mut token = 0;
        if OpenProcessToken(process, 8, &mut token) == 0 {
            return None;
        }
        // `TokenRestrictedSids`: a lista das contas a que ele ficou limitado, com a contagem na frente.
        let (mut cells, mut got) = ([0u32; 256], 0);
        let ok = GetTokenInformation(token, 11, cells.as_mut_ptr() as *mut u8, 1024, &mut got) != 0;
        CloseHandle(token);
        if ok { Some(cells[0] > 0) } else { (got > 1024).then_some(true) }
    }
}

/// O nome e o domínio de uma conta, pelo identificador dela.
unsafe fn lookup(sid: usize) -> (String, String) {
    let (mut name, mut domain) = ([0u16; 128], [0u16; 128]);
    let (mut name_size, mut domain_size, mut kind) = (128, 128, 0);
    unsafe {
        if LookupAccountSidW(0, sid, name.as_mut_ptr(), &mut name_size, domain.as_mut_ptr(), &mut domain_size, &mut kind) == 0 {
            return Default::default();
        }
        (from_wide(name.as_ptr()), from_wide(domain.as_ptr()))
    }
}

/// Uma conta como o Windows a escreve: "PC\\maria".
pub unsafe fn account(sid: usize) -> String {
    let (name, domain) = unsafe { lookup(sid) };
    if domain.is_empty() || name.is_empty() { name } else { format!("{domain}\\{name}") }
}

/// O que um arquivo diz de si, e a data e o tamanho dele.
#[derive(Clone, Default)]
pub struct File {
    pub company: String,
    pub description: String,
    pub product: String,
    pub version: String,
    /// O nome que o arquivo tinha quando foi feito, e de quem ele é.
    pub original: String,
    pub copyright: String,
    /// `None` = o arquivo não existe (ou não se foi olhar).
    pub modified: Option<u64>,
    pub size: u32,
}

/// A data da última gravação e o tamanho de um arquivo. Só nos discos fixos: um caminho de
/// rede pode demorar, e um disquete ou CD teria de girar.
pub fn stamp_of(path: &str) -> Option<(u64, u32)> {
    let mut data = [0u32; 160];
    let name = z(path);
    let find = aw!(FindFirstFileA / FindFirstFileW(name.ptr(), data.as_mut_ptr() as *mut u8));
    if find == INVALID {
        return None;
    }
    unsafe { FindClose(find) };
    (data[0] & 0x10 == 0).then_some((data[5] as u64 | (data[6] as u64) << 32, data[8]))
}

/// O caminho está num disco deste computador, que não precisa girar para responder?
pub fn at_hand(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() > 3 && bytes[1] == b':' && matches!(unsafe { GetDriveTypeA([bytes[0], b':', b'\\', 0].as_ptr()) }, 3 | 6)
}

/// A ficha de um arquivo, guardada enquanto ele não mudar: as páginas pedem centenas
/// delas a cada leitura, e as mesmas.
pub fn file(path: &str) -> File {
    static KEPT: Global<Vec<(String, File)>> = Global::new(Vec::new());
    static BUSY: AtomicU32 = AtomicU32::new(0);
    if !at_hand(path) {
        return File::default();
    }
    let Some((modified, size)) = stamp_of(path) else { return File::default() };
    let make = || File { modified: Some(modified), size, ..version_of(path) };
    // Outra linha de execução está com a lista: esta lê por conta própria.
    if BUSY.swap(1, Ordering::Acquire) != 0 {
        return make();
    }
    let key = path.to_uppercase();
    let found = KEPT.with(|all| match all.binary_search_by(|(known, _)| known.cmp(&key)) {
        Ok(at) if all[at].1.modified == Some(modified) && all[at].1.size == size => all[at].1.clone(),
        at => {
            let file = make();
            match at {
                Ok(at) => all[at].1 = file.clone(),
                Err(at) => all.insert(at, (key, file.clone())),
            }
            file
        }
    });
    BUSY.store(0, Ordering::Release);
    found
}

/// O fabricante, a descrição, o produto e a versão gravados num executável.
fn version_of(path: &str) -> File {
    if path.is_empty() {
        return File::default();
    }
    let name = z(path);
    let mut unused = 0;
    let size = aw!(GetFileVersionInfoSizeA / GetFileVersionInfoSizeW(name.ptr(), &mut unused));
    if size == 0 || size > 1 << 20 {
        return File::default();
    }
    // No 95 a tradução para a página de código usa o espaço do fim.
    let mut block = vec![0u8; size as usize * 2];
    if aw!(GetFileVersionInfoA / GetFileVersionInfoW(name.ptr(), 0, size * 2, block.as_mut_ptr())) == 0 {
        return File::default();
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
    // A parte fixa (`VS_FIXEDFILEINFO`): os quatro números, sem o texto que alguém escreveu.
    let numbers = query("\\").filter(|(_, size)| *size >= 52).map(|(at, _)| unsafe { [2, 3].map(|i| (at as *const u32).add(i).read_unaligned()) });
    let version = numbers.filter(|n| *n != [0, 0]).map_or_else(|| text("FileVersion"), |[high, low]| format!("{}.{}.{}.{}", high >> 16, high & 0xFFFF, low >> 16, low & 0xFFFF));
    File { company: text("CompanyName"), description: text("FileDescription"), product: text("ProductName"), version, original: text("OriginalFilename"), copyright: text("LegalCopyright"), modified: None, size: 0 }
}

/// A camada que imita o Windows traz algumas funções sem nada dentro, e chamá-las derruba o
/// programa: quem usa uma dessas pergunta antes.
pub fn imitated() -> bool {
    unsafe { GetProcAddress(GetModuleHandleA(c"ntdll.dll".as_ptr() as *const u8), c"wine_get_version".as_ptr() as *const u8) != 0 }
}

/// Deixa um administrador ver os processos dos outros usuários.
fn debug_privilege() {
    privilege(b"SeDebugPrivilege\0");
}

/// O de ler o registro de segurança.
pub fn security_privilege() {
    privilege(b"SeSecurityPrivilege\0");
}

fn privilege(name: &[u8]) {
    unsafe {
        let mut token = 0;
        if OpenProcessToken(GetCurrentProcess(), 0x28, &mut token) != 0 {
            enable(token, name);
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

/// O que se pergunta a um processo a cada leitura, tudo com um acesso só; `None` no que este
/// Windows não informa.
#[derive(Default)]
pub struct Live {
    pub priority: &'static str,
    pub objects: Option<[u32; 2]>,
    /// Um bit por processador em que ele pode rodar.
    pub affinity: Option<u32>,
    pub in_job: Option<bool>,
    pub debugged: Option<bool>,
    /// Execução de dados proibida.
    pub dep: Option<bool>,
}

pub fn live(pid: u32) -> Live {
    let system = windows();
    unsafe {
        let process = OpenProcess(0x400, 0, pid);
        if process == 0 {
            return Live::default();
        }
        let class = GetPriorityClass(process);
        let ask = |which: u32| {
            let mut value = 0u32;
            (system.nt && NtQueryInformationProcess(process, which, &mut value, 4, core::ptr::null_mut()) >= 0).then_some(value)
        };
        let (mut own, mut all, mut inside) = (0, 0, 0);
        let found = Live {
            priority: PRIORITIES.iter().find(|(id, _)| *id == class).map_or("", |(_, name)| name),
            objects: (system.major >= 5 && pid > 4).then(|| [0, 1].map(|kind| GetGuiResources(process, kind))),
            affinity: (GetProcessAffinityMask(process, &mut own, &mut all) != 0 && own != 0).then_some(own as u32),
            in_job: (IsProcessInJob(process, 0, &mut inside) != 0).then_some(inside != 0),
            // `ProcessDebugPort` e, do XP com o SP2 em diante, `ProcessExecuteFlags`: 1 = proibida.
            debugged: ask(7).map(|port| port != 0),
            dep: ask(34).map(|flags| flags & 1 != 0),
        };
        CloseHandle(process);
        found
    }
}

/// Os programas do Windows 3.1 abertos dentro de um `ntvdm.exe`: o número, o nome e o arquivo.
pub fn old_programs(pid: u32) -> Vec<(u32, String, String)> {
    unsafe extern "system" fn each(_: u32, _: u32, task: u32, name: *const u8, file: *const u8, list: isize) -> i32 {
        unsafe {
            let text = |at: *const u8| if at.is_null() { String::new() } else { crate::text::from_page_pointer(at) };
            (*(list as *mut Vec<(u32, String, String)>)).push((task & 0xFFFF, text(name), text(file)));
        }
        // Zero pede o próximo.
        0
    }
    let mut list = Vec::new();
    unsafe { VDMEnumTaskWOWEx(pid, each, &mut list as *mut _ as isize) };
    list
}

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
    fn a_memoria_e_o_ritmo_do_nt() {
        let mut d = vec![0u8; 312];
        for (at, value) in [(48usize, 100u32), (52, 200), (56, 150), (60, 7), (80, 8), (96, 2), (104, 1), (112, 30), (116, 20), (296, 9), (308, 10)] {
            d[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let (counts, shares) = performance(&d).unwrap();
        assert_eq!((counts, shares.commit, shares.limit, shares.peak, shares.paged, shares.nonpaged), ([7, 8, 3, 9, 10], 400, 800, 600, 120, 80));
        assert_eq!((performance(&d[..80]).map(|(counts, _)| counts), performance(&d[..40]).is_none()), (Some([7, 0, 0, 0, 0]), true));
    }

    #[test]
    fn ritmo_desta_maquina() {
        let mut sys = Sys::new();
        sys.read_processes();
        unsafe { Sleep(600) };
        sys.tick();
        std::println!("{:?} {:?} {:?} {:?} {:?}", sys.pace, sys.shares, sys.disk, sys.objects(), resources());
        for drive in &sys.drives {
            std::println!("{} {} {:?} {:?}", drive.number, drive.name, drive.rates.as_ref().map(|rates| rates.busy), drive.rates.as_ref().map(|rates| rates.bytes));
        }
    }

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
