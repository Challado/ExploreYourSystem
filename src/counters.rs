//! Os contadores do computador inteiro que não são o uso da CPU nem o tráfego: como a
//! memória está dividida, os pools do núcleo, os arquivos de paginação e o ritmo do Windows
//! (trocas de contexto, chamadas, interrupções, páginas do disco, fila).
//!
//! Tudo é lido no nível leve do coletor: são números que o núcleo já tem somados.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{GetTcpStatisticsEx, MIB_TCPSTATS_LH};
use windows::Win32::System::ProcessStatus::{ENUM_PAGE_FILE_INFORMATION, K32EnumPageFilesW, K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::Threading::{
    GET_GUI_RESOURCES_FLAGS, GR_GDIOBJECTS, GR_USEROBJECTS, GetActiveProcessorCount, GetActiveProcessorGroupCount, GetGuiResources,
};
use windows::core::{BOOL, PCWSTR};

use crate::metrics::History;

/// O tamanho de uma página nos processadores para os quais o programa é feito.
pub const PAGE: u64 = 4096;

/// Quantos processadores lógicos tem cada grupo do Windows: só há mais de um acima de 64.
pub fn groups() -> &'static [u32] {
    static GROUPS: OnceLock<Vec<u32>> = OnceLock::new();
    GROUPS.get_or_init(|| {
        let found: Vec<u32> = (0..unsafe { GetActiveProcessorGroupCount() }).map(|group| unsafe { GetActiveProcessorCount(group) }).filter(|count| *count > 0).collect();
        if found.is_empty() { vec![std::thread::available_parallelism().map_or(1, |n| n.get() as u32)] } else { found }
    })
}

/// Onde está a memória que não é de programa nenhum, em bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lists {
    pub zeroed: u64,
    pub free: u64,
    pub modified: u64,
    /// As páginas que o Windows tirou de uso por defeito.
    pub bad: u64,
    /// A memória em espera, da menos para a mais importante.
    pub standby: [u64; 8],
}

impl Lists {
    pub fn waiting(&self) -> u64 {
        self.standby.iter().sum()
    }

    pub fn unused(&self) -> u64 {
        self.zeroed + self.free
    }

    /// `SYSTEM_MEMORY_LIST_INFORMATION`: contagens de páginas do tamanho de um ponteiro.
    /// O que não couber na memória do computador não é esta estrutura.
    fn parse(words: &[usize], total: u64) -> Option<Self> {
        if !(21..=32).contains(&words.len()) {
            return None;
        }
        let bytes = |index: usize| (words[index] as u64).saturating_mul(PAGE);
        let found = Self { zeroed: bytes(0), free: bytes(1), modified: bytes(2).saturating_add(bytes(3)), bad: bytes(4), standby: std::array::from_fn(|i| bytes(5 + i)) };
        let sum = found.standby.iter().fold(found.zeroed.saturating_add(found.free).saturating_add(found.modified), |sum, part| sum.saturating_add(*part));
        (sum > 0 && sum <= total + total / 16 && found.bad <= total).then_some(found)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageFile {
    pub path: String,
    pub size: u64,
    pub used: u64,
    pub peak: u64,
}

/// O que se acumula desde a partida, em contadores de 32 bits que dão a volta.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Totals {
    /// Páginas buscadas do disco e gravadas nele, trocas de contexto, chamadas ao sistema e interrupções.
    counts: [u32; 5],
    commit_peak: u64,
    pools: [u64; 2],
}

/// `SYSTEM_PERFORMANCE_INFORMATION`, em palavras de 32 bits; os contadores do fim estão no mesmo
/// lugar desde o Windows 2000.
fn totals(words: &[u32], interrupts: u32) -> Option<Totals> {
    (words.len() >= 78).then(|| Totals {
        // Ao disco vão as páginas modificadas e as dos arquivos mapeados.
        counts: [words[20], words[24].wrapping_add(words[26]), words[74], words[77], interrupts],
        commit_peak: words[14] as u64 * PAGE,
        pools: [words[28] as u64 * PAGE, words[29] as u64 * PAGE],
    })
}

/// Os lugares em `Counters::hist`, na ordem das séries da Performance.
#[cfg(test)]
pub const EFFECTIVE: usize = 0;
pub const COMPRESSED: usize = 4;
#[cfg(test)]
pub const QUEUE: usize = 13;
pub const SERIES: usize = 14;

/// As conexões TCP do computador.
#[derive(Clone, Copy, Debug, Default)]
pub struct Links {
    /// Estabelecidas agora, se o Windows disse.
    pub open: Option<u32>,
    /// Segmentos mandados de novo, por segundo.
    pub resent: f32,
    before: Option<u32>,
}

impl Links {
    fn read(&mut self, dt: Option<f32>) {
        const FAMILIES: [u32; 2] = [2, 23]; // AF_INET, AF_INET6
        let (mut open, mut resent, mut any) = (0u32, 0u32, false);
        for family in FAMILIES {
            let mut found = MIB_TCPSTATS_LH::default();
            if unsafe { GetTcpStatisticsEx(&mut found, family) } == 0 {
                (open, resent, any) = (open + found.dwCurrEstab, resent.wrapping_add(found.dwRetransSegs), true);
            }
        }
        if let (Some(before), Some(dt)) = (self.before, dt) {
            self.resent = resent.wrapping_sub(before) as f32 / dt;
        }
        (self.open, self.before) = (any.then_some(open), any.then_some(resent));
    }
}

pub struct Counters {
    pub links: Links,
    /// Processos, threads e identificadores abertos.
    pub open: [u32; 3],
    /// O uso sobre a frequência nominal, em %, se o Windows o conta.
    pub utility: Option<f32>,
    /// `None`: este Windows não responde, ou o programa não está elevado.
    pub lists: Option<Lists>,
    /// O que o Windows encolheu para não ir ao disco; `None` se ele não faz isso.
    pub compressed: Option<u64>,
    /// Memória do núcleo: a que pode ir ao disco e a que não pode.
    pub pools: [u64; 2],
    /// A maior memória confirmada desde a partida.
    pub commit_peak: u64,
    pub page_files: Vec<PageFile>,
    /// Por segundo: páginas lidas do disco e gravadas nele, trocas de contexto, chamadas e interrupções.
    pub rates: [f32; 5],
    /// Threads prontas, esperando um processador livre.
    pub queue: u32,
    /// A frequência que conta também o tempo em repouso, em MHz: a média e a de cada processador.
    pub effective: u32,
    pub core_effective: Vec<u32>,
    pub hist: [History; SERIES],
    before: Option<[u32; 5]>,
    /// O privilégio de ler as listas já foi pedido.
    asked: bool,
}

impl Default for Counters {
    fn default() -> Self {
        Self {
            links: Links::default(),
            open: [0; 3],
            utility: None,
            lists: None,
            compressed: None,
            pools: [0; 2],
            commit_peak: 0,
            page_files: Vec::new(),
            rates: [0.0; 5],
            queue: 0,
            effective: 0,
            core_effective: Vec::new(),
            hist: std::array::from_fn(|_| History::new()),
            before: None,
            asked: false,
        }
    }
}

impl Counters {
    /// `system`: a resposta que o coletor já pediu ao Windows; `total`: a memória do computador.
    pub fn read(&mut self, system: &[u32], interrupts: u32, dt: Option<f32>, total: u64) {
        if let Some(now) = totals(system, interrupts) {
            (self.pools, self.commit_peak) = (now.pools, now.commit_peak);
            if let (Some(before), Some(dt)) = (self.before, dt) {
                self.rates = std::array::from_fn(|i| now.counts[i].wrapping_sub(before[i]) as f32 / dt);
            }
            self.before = Some(now.counts);
        }
        if !std::mem::replace(&mut self.asked, true) {
            crate::elevate::enable_privilege(windows::Win32::Security::SE_PROF_SINGLE_PROCESS_NAME);
        }
        self.links.read(dt);
        let mut found = PERFORMANCE_INFORMATION::default();
        if unsafe { K32GetPerformanceInfo(&mut found, size_of::<PERFORMANCE_INFORMATION>() as u32) }.as_bool() {
            self.open = [found.ProcessCount, found.ThreadCount, found.HandleCount];
        }
        self.lists = read_lists(total);
        self.page_files = page_files();
    }

    /// O que está nos arquivos de paginação agora, em % do que cabe neles.
    pub fn page_file_percent(&self) -> f32 {
        let sum = |part: fn(&PageFile) -> u64| self.page_files.iter().map(part).sum::<u64>();
        let size = sum(|file| file.size);
        if size > 0 { sum(|file| file.used) as f32 / size as f32 * 100.0 } else { 0.0 }
    }

    /// O gráfico de uma série; nada para o que este Windows não informa, que não é zero.
    pub fn series(&self, index: usize) -> Option<&History> {
        let silent = match index {
            1..COMPRESSED => self.lists.is_none(),
            COMPRESSED => self.compressed.is_none(),
            _ => false,
        };
        self.hist.get(index).filter(|_| !silent)
    }

    /// Um ponto em cada gráfico.
    pub fn push(&mut self) {
        let lists = self.lists.unwrap_or_default();
        let values: [f32; SERIES] = [
            self.effective as f32,
            lists.waiting() as f32,
            lists.modified as f32,
            lists.unused() as f32,
            self.compressed.unwrap_or(0) as f32,
            self.pools[0] as f32,
            self.pools[1] as f32,
            self.page_file_percent(),
            self.rates[0],
            self.rates[1],
            self.rates[2],
            self.rates[3],
            self.rates[4],
            self.queue as f32,
        ];
        for (hist, value) in self.hist.iter_mut().zip(values) {
            hist.push(value);
        }
    }
}

fn read_lists(total: u64) -> Option<Lists> {
    const SYSTEM_MEMORY_LIST_INFORMATION: u32 = 80;
    let mut words = [0usize; 32];
    let mut written = 0;
    // O tamanho tem de ser o exato, e os Windows antigos têm um campo a menos.
    [22, 21].into_iter().find_map(|count| {
        let status = unsafe { NtQuerySystemInformation(SYSTEM_MEMORY_LIST_INFORMATION, words.as_mut_ptr().cast(), (count * size_of::<usize>()) as u32, &mut written) };
        (status >= 0).then(|| Lists::parse(&words[..count], total)).flatten()
    })
}

/// Os arquivos de paginação em uso; vazio se não há nenhum.
fn page_files() -> Vec<PageFile> {
    unsafe extern "system" fn each(list: *mut c_void, info: *mut ENUM_PAGE_FILE_INFORMATION, name: PCWSTR) -> BOOL {
        // SAFETY: a lista é a de quem chamou, viva até a volta; o resto vem do Windows.
        let (list, info) = unsafe { (&mut *(list as *mut Vec<PageFile>), &*info) };
        let path = unsafe { name.to_string() }.unwrap_or_default();
        list.push(PageFile { path: path.trim_start_matches("\\??\\").to_string(), size: info.TotalSize as u64 * PAGE, used: info.TotalInUse as u64 * PAGE, peak: info.PeakUsage as u64 * PAGE });
        BOOL(1)
    }
    let mut list: Vec<PageFile> = Vec::new();
    unsafe {
        let _ = K32EnumPageFilesW(Some(each), (&raw mut list).cast());
    }
    list
}

/// Os objetos de desenho e de janela da sessão inteira: [(agora, o maior até hoje); GDI e USER].
pub fn session_objects() -> [(u32, u32); 2] {
    // GR_GLOBAL: a sessão, e não um processo.
    let ask = |flags: u32| unsafe { GetGuiResources(HANDLE(-2isize as *mut c_void), GET_GUI_RESOURCES_FLAGS(flags)) };
    [(ask(GR_GDIOBJECTS.0), ask(2)), (ask(GR_USEROBJECTS.0), ask(4))]
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buffer: *mut c_void, length: u32, return_length: *mut u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memoria_por_estado() {
        const GB: u64 = 1 << 30;
        // 1000 páginas zeradas, 500 livres, 200 modificadas, 3 defeituosas e 8 listas em espera.
        let mut words = vec![1000, 500, 150, 50, 3, 0, 1, 2, 3, 4, 5, 6, 7];
        words.resize(22, 0);
        let lists = Lists::parse(&words, 16 * GB).unwrap();
        assert_eq!((lists.unused(), lists.modified, lists.bad, lists.waiting()), (1500 * PAGE, 200 * PAGE, 3 * PAGE, 28 * PAGE));
        // Mais do que o computador tem, nada, ou curta demais: não é ela.
        words[7] = (32 * GB / PAGE) as usize;
        assert_eq!(Lists::parse(&words, 16 * GB), None);
        assert_eq!((Lists::parse(&[0; 22], GB), Lists::parse(&[1; 8], GB)), (None, None));
    }

    #[test]
    fn os_contadores_do_nucleo() {
        let mut words = vec![0u32; 86];
        (words[14], words[20], words[24], words[26], words[28], words[29], words[74], words[77]) = (10, 1, 2, 3, 40, 50, 60, 70);
        let now = totals(&words, 9).unwrap();
        assert_eq!(now, Totals { counts: [1, 5, 60, 70, 9], commit_peak: 10 * PAGE, pools: [40 * PAGE, 50 * PAGE] });
        assert_eq!(totals(&words[..70], 9), None);
        // O contador deu a volta entre uma leitura e outra.
        let mut counters = Counters { before: Some([0, 0, u32::MAX, 0, 0]), ..Default::default() };
        counters.read(&words, 9, Some(1.0), 0);
        assert_eq!(counters.rates, [1.0, 5.0, 61.0, 70.0, 9.0]);
        counters.lists = None;
        assert!(counters.series(1).is_none() && counters.series(COMPRESSED).is_none() && counters.series(QUEUE).is_some() && counters.series(SERIES).is_none());
    }

    #[test]
    fn contadores_desta_maquina() {
        println!("{:?} {:?} {:?} {:?}", groups(), page_files(), session_objects(), crate::compat::timer_resolution());
        assert!(groups().iter().sum::<u32>() > 0);
    }
}
