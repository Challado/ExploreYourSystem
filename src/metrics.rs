//! Coleta de métricas do sistema, em dois níveis de custo.
//!
//! * **Leve** (`sample`): CPU total e por núcleo, memória, E/S e páginas
//!   faltantes do sistema. São contadores globais, lidos em microssegundos;
//!   roda a cada segundo, para sempre, e alimenta o ícone e os históricos.
//! * **Detalhe** (`sample_detail`): processos, rede, frequência e bateria.
//!   Custa alguns milissegundos, então só roda enquanto alguém está olhando
//!   (popup ou janela abertos).

use crate::sensors::Kind;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetIfTable2, IP_ADAPTER_ADDRESSES_LH, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::AF_INET;
use windows::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW, SC_ENUM_PROCESS_INFO,
    SC_MANAGER_ENUMERATE_SERVICE, SERVICE_ACTIVE, SERVICE_WIN32,
};
use windows::Win32::System::SystemInformation::{GROUP_AFFINITY, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetCurrentThread, GetSystemTimes, SetThreadGroupAffinity};
use windows::core::{PCWSTR, w};

/// Amostras guardadas por série (uma por segundo): dez minutos.
pub const HISTORY: usize = 600;
/// Janela curta usada pelo ícone e pelo popup: o último minuto.
pub const RECENT: usize = 60;
/// Quantos dos maiores consumidores de CPU são mantidos em ordem (o popup
/// mostra até esse tanto, conforme a configuração).
pub const TOP_N: usize = 5;

/// Duas leituras de detalhe mais próximas que isto dariam deltas ruidosos.
const MIN_DETAIL_GAP: Duration = Duration::from_millis(250);
/// Depois deste intervalo sem leitura, os deltas antigos não valem mais.
const STALE_AFTER: Duration = Duration::from_millis(2500);

/// Buffer circular de tamanho fixo.
/// Uma linha do Histórico de ações.
pub struct Event {
    /// Número de ordem, para identificar a linha.
    pub seq: u64,
    /// Quando aconteceu (FILETIME).
    pub at: i64,
    pub kind: &'static str,
    pub text: String,
    /// O que mais se sabe: o motivo, o que o processo gastou, o serviço.
    pub detail: String,
    pub pid: u32,
    /// Executável do processo, quando deu para saber (ícone da linha).
    pub path: String,
}

/// Quantos eventos o histórico guarda (Opções ▸ Histórico, `history.limit`).
static EVENT_LIMIT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(5000);
/// Anotar processos iniciados e encerrados (`history.processes`).
static NOTE_PROCESSES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Anotar os eventos do sistema (`history.system`).
static NOTE_SYSTEM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// O arquivo em que cada evento também é gravado (`history.log`), se ligado.
static EVENT_LOG: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);

pub fn set_history_limit(events: usize) {
    EVENT_LIMIT.store(events.clamp(100, 100_000), std::sync::atomic::Ordering::Relaxed);
}

pub fn history_limit() -> usize {
    EVENT_LIMIT.load(std::sync::atomic::Ordering::Relaxed)
}

/// O que o próprio coletor anota: processos e eventos do sistema.
pub fn set_history_kinds(processes: bool, system: bool) {
    NOTE_PROCESSES.store(processes, std::sync::atomic::Ordering::Relaxed);
    NOTE_SYSTEM.store(system, std::sync::atomic::Ordering::Relaxed);
}

pub fn history_kinds() -> (bool, bool) {
    (NOTE_PROCESSES.load(std::sync::atomic::Ordering::Relaxed), NOTE_SYSTEM.load(std::sync::atomic::Ordering::Relaxed))
}

/// Liga (com o arquivo) ou desliga a gravação do histórico em disco. O
/// arquivo só cresce: cada evento vira uma linha no fim dele.
pub fn set_history_log(file: Option<&std::path::Path>) -> std::io::Result<()> {
    let opened = match file {
        Some(path) => Some(std::fs::OpenOptions::new().create(true).append(true).open(path)?),
        None => None,
    };
    if let Ok(mut log) = EVENT_LOG.lock() {
        *log = opened;
    }
    Ok(())
}

pub fn history_logging() -> bool {
    EVENT_LOG.lock().is_ok_and(|log| log.is_some())
}

/// A hora de agora como FILETIME.
pub fn filetime_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() / 100) as i64 + 116_444_736_000_000_000
}

impl Metrics {
    /// Põe um evento no histórico (e no arquivo, se a gravação está ligada) e
    /// descarta os mais antigos que passam do limite.
    fn push_event(&mut self, at: i64, kind: &'static str, text: String, detail: String, pid: u32, path: String) {
        self.history_seq += 1;
        if let Ok(mut log) = EVENT_LOG.lock()
            && let Some(file) = log.as_mut()
        {
            use std::io::Write;
            let pid_text = if pid == 0 { String::new() } else { pid.to_string() };
            // Falha de disco não derruba o programa: a gravação é desligada.
            if writeln!(file, "{}\t{kind}\t{text}\t{pid_text}\t{detail}", crate::process::local_time(at)).is_err() {
                *log = None;
            }
        }
        self.history.push_back(Event { seq: self.history_seq, at, kind, text, detail, pid, path });
        let limit = history_limit();
        while self.history.len() > limit {
            self.history.pop_front();
        }
    }

    /// Anota um evento do sistema com a hora de agora (não a da última leitura:
    /// esses avisos chegam a qualquer momento, até com a atualização pausada).
    pub fn note_system(&mut self, text: String) {
        if history_kinds().1 {
            self.push_event(filetime_now(), "Sistema", text, String::new(), 0, String::new());
        }
    }

    /// Anota um evento vindo de fora do coletor (conexões, por exemplo).
    pub fn note(&mut self, kind: &'static str, text: String, pid: u32, path: String) {
        self.note_detailed(kind, text, String::new(), pid, path);
    }

    pub fn note_detailed(&mut self, kind: &'static str, text: String, detail: String, pid: u32, path: String) {
        self.push_event(self.now, kind, text, detail, pid, path);
    }

    /// O mesmo, com a hora em que aconteceu.
    pub fn note_at(&mut self, at: i64, kind: &'static str, text: String, detail: String, pid: u32, path: String) {
        self.push_event(at, kind, text, detail, pid, path);
    }

    /// Um aparelho que chegou ou saiu: um aviso do Windows, como os do sistema.
    pub fn note_device(&mut self, kind: &'static str, text: String, detail: String) {
        if history_kinds().1 {
            self.push_event(filetime_now(), kind, text, detail, 0, String::new());
        }
    }

    /// Os processos que abriram e fecharam entre duas leituras: o rastreamento os viu.
    fn note_briefs(&mut self) {
        let briefs = crate::etwproc::drain(|pid, created| self.procs.get(&pid).is_some_and(|p| p.create == created));
        for brief in briefs {
            let name = brief.path.rsplit('\\').next().unwrap_or("").to_string();
            let parent = self.procs.get(&brief.parent).filter(|parent| parent.create <= brief.created).map_or(String::new(), |parent| format!(" — iniciado por {} ({})", parent.name, parent.pid));
            let lasted = crate::facts::lasted((brief.ended - brief.created).max(0) as u64 / 10_000);
            let ended = match brief.code {
                Some(code) => format!("{name} — durou {lasted}, código de saída {}", crate::process::exit_text(code)),
                None => format!("{name} — durou {lasted}"),
            };
            self.push_event(brief.created, "Processo iniciado", format!("{name}{parent}"), String::new(), brief.pid, brief.path.clone());
            self.push_event(brief.ended, "Processo encerrado", ended, "abriu e fechou entre duas leituras da lista".to_string(), brief.pid, brief.path);
        }
    }
}

/// O que um processo gastou na vida inteira, para a linha de quando ele termina.
fn spent(p: &Proc) -> String {
    let cpu = crate::facts::lasted((p.kernel_time + p.user_time) / 10_000);
    crate::facts::joined([format!("{cpu} de processador"), format!("chegou a {} de memória", crate::perf::bytes(p.peak_ws as f64))])
}

pub struct History {
    buf: Vec<f32>,
    head: usize,
    /// Quantas leituras já houve, até `HISTORY`: antes delas não há o que mostrar.
    seen: usize,
    /// A última hora e o último dia (a um segundo por leitura).
    long: [Long; 2],
}

thread_local! {
    /// Quantas leituras faltaram entre a anterior e a de agora.
    static GAP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Quantas leituras faltaram num intervalo: uma demora de poucos segundos não conta.
fn missed(elapsed: f32, interval: f32) -> usize {
    if elapsed < 5.0 || elapsed < 5.0 * interval { 0 } else { ((elapsed / interval) as usize).saturating_sub(1).min(PERIODS[4]) }
}

/// De quantas em quantas leituras vai um ponto de cada histórico longo, e quantos pontos cabem.
const LONG_EVERY: [u16; 2] = [12, 288];
pub const LONG_POINTS: usize = 300;

/// Um histórico que junta várias leituras em cada ponto: a média e a maior delas.
#[derive(Default)]
struct Long {
    /// O ponto em formação: a soma e a contagem do que se leu, a maior e quantas leituras passaram.
    sum: f32,
    valid: u16,
    high: f32,
    passed: u16,
    points: VecDeque<(f32, f32)>,
}

impl Long {
    fn push(&mut self, v: f32, every: u16) {
        if !v.is_nan() {
            self.high = if self.valid == 0 { v } else { self.high.max(v) };
            self.sum += v;
            self.valid += 1;
        }
        self.passed += 1;
        if self.passed >= every {
            if self.points.len() == LONG_POINTS {
                self.points.pop_front();
            }
            self.points.push_back(self.forming());
            (self.sum, self.valid, self.high, self.passed) = (0.0, 0, 0.0, 0);
        }
    }

    fn forming(&self) -> (f32, f32) {
        if self.valid == 0 { (f32::NAN, f32::NAN) } else { (self.sum / self.valid as f32, self.high) }
    }
}

/// Quantas leituras cabem em cada período que os gráficos mostram.
pub const PERIODS: [usize; 5] = [60, 300, HISTORY, 12 * LONG_POINTS, 288 * LONG_POINTS];

/// Um trecho do histórico, pronto para desenhar.
pub struct Trace {
    /// Da mais antiga para a mais nova; NaN onde não houve leitura.
    pub values: Vec<f32>,
    /// Quando cada ponto junta várias leituras, a maior de cada um.
    pub peaks: Option<Vec<f32>>,
    /// Quantas leituras vão de um ponto ao seguinte.
    pub every: usize,
}

impl Trace {
    pub fn max(&self) -> f32 {
        self.peaks.as_ref().unwrap_or(&self.values).iter().copied().fold(0.0, f32::max)
    }
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

impl History {
    pub fn new() -> Self {
        Self { buf: vec![0.0; HISTORY], head: 0, seen: 0, long: Default::default() }
    }

    /// Histórico que já nasce num patamar (memória não parte de zero).
    pub fn filled(v: f32) -> Self {
        Self { buf: vec![v; HISTORY], head: 0, seen: 0, long: Default::default() }
    }

    pub fn max(&self) -> f32 {
        self.buf.iter().copied().fold(0.0, f32::max)
    }

    pub fn push(&mut self, v: f32) {
        // O computador dormiu, ou a leitura ficou parada: esse tempo entra em branco.
        for _ in 0..GAP.get() {
            self.add(f32::NAN);
        }
        self.add(v);
    }

    fn add(&mut self, v: f32) {
        self.buf[self.head] = v;
        self.head = (self.head + 1) % HISTORY;
        self.seen = (self.seen + 1).min(HISTORY);
        for (long, every) in self.long.iter_mut().zip(LONG_EVERY) {
            long.push(v, every);
        }
    }

    /// O trecho de um período (`PERIODS`), com o que ainda não foi lido em branco.
    pub fn trace(&self, period: usize) -> Trace {
        if period <= HISTORY {
            let blank = period.saturating_sub(self.seen);
            return Trace { values: self.iter().skip(HISTORY - period).enumerate().map(|(i, v)| if i < blank { f32::NAN } else { v }).collect(), peaks: None, every: 1 };
        }
        let which = usize::from(period > PERIODS[3]);
        let long = &self.long[which];
        // O ponto em formação é o de agora.
        let mut points: Vec<(f32, f32)> = long.points.iter().copied().chain((long.passed > 0).then(|| long.forming())).collect();
        let extra = points.len().saturating_sub(LONG_POINTS);
        points.drain(..extra);
        let mut all = vec![(f32::NAN, f32::NAN); LONG_POINTS - points.len()];
        all.append(&mut points);
        Trace { values: all.iter().map(|point| point.0).collect(), peaks: Some(all.iter().map(|point| point.1).collect()), every: LONG_EVERY[which] as usize }
    }

    /// A soma de vários, leitura por leitura, contando da mais nova. O que um deles não
    /// tem ali não entra na conta; em branco só fica onde nenhum tem.
    pub fn sum(list: &[&Self]) -> Self {
        let add = |values: &mut dyn Iterator<Item = f32>| values.filter(|v| !v.is_nan()).fold(f32::NAN, |all: f32, v| if all.is_nan() { v } else { all + v });
        let mut out = Self { seen: list.iter().map(|one| one.seen).max().unwrap_or(0), ..Self::new() };
        for (i, value) in out.buf.iter_mut().enumerate() {
            *value = add(&mut list.iter().filter(|one| i >= HISTORY - one.seen).map(|one| one.buf[(one.head + i) % HISTORY]));
        }
        for (which, long) in out.long.iter_mut().enumerate() {
            let own: Vec<Vec<(f32, f32)>> = list.iter().map(|one| &one.long[which]).map(|long| long.points.iter().copied().chain((long.passed > 0).then(|| long.forming())).collect()).collect();
            let length = own.iter().map(Vec::len).max().unwrap_or(0);
            long.points = (0..length)
                .map(|i| {
                    let at = |one: &Vec<(f32, f32)>| (i + one.len()).checked_sub(length).map(|i| one[i]);
                    (add(&mut own.iter().filter_map(at).map(|point| point.0)), add(&mut own.iter().filter_map(at).map(|point| point.1)))
                })
                .collect();
        }
        out
    }

    /// Da amostra mais antiga para a mais nova.
    pub fn iter(&self) -> impl Iterator<Item = f32> + '_ {
        (0..HISTORY).map(move |i| self.buf[(self.head + i) % HISTORY])
    }

    /// As `n` amostras mais recentes, da mais antiga para a mais nova; zero onde não houve leitura.
    pub fn tail(&self, n: usize) -> impl Iterator<Item = f32> + '_ {
        let n = n.min(HISTORY);
        self.iter().skip(HISTORY - n).map(|v| if v.is_nan() { 0.0 } else { v })
    }

    /// A última leitura; `None` se ela não veio.
    pub fn last(&self) -> Option<f32> {
        Some(self.buf[(self.head + HISTORY - 1) % HISTORY]).filter(|v| !v.is_nan())
    }
}

/// Um sensor escolhido para o ícone da bandeja, como está agora.
pub struct Picked<'a> {
    pub name: String,
    /// O dispositivo; vazio numa escolha automática.
    pub title: String,
    /// O dispositivo abreviado, se o nome não basta para dizer qual é.
    pub device: String,
    pub kind: Kind,
    pub now: Option<f32>,
    pub hist: Option<&'a History>,
}

impl Picked<'_> {
    /// O valor que enche a barra: 100 °C, 100 % ou, no que não tem teto
    /// conhecido, o maior valor recente.
    pub fn full(&self) -> f32 {
        match self.kind {
            Kind::Temperature => 100.0,
            kind if kind.percent() => 100.0,
            Kind::Switch => 1.0,
            Kind::Angle => 360.0,
            _ => self.hist.map_or(0.0, History::max).max(0.001),
        }
    }

    pub fn fraction(&self) -> Option<f32> {
        self.now.map(|now| (now / self.full()).clamp(0.0, 1.0))
    }

    pub fn text(&self) -> String {
        self.now.map_or("—".to_string(), |now| self.kind.text(now))
    }
}

#[derive(Clone, Copy)]
pub struct Battery {
    pub percent: u8,
    pub plugged: bool,
    /// Autonomia estimada pelo Windows, em segundos, quando ele sabe.
    pub seconds_left: Option<u32>,
    /// Taxa de carga (positiva) ou descarga (negativa), em mW.
    pub rate_mw: Option<i32>,
}

impl Proc {
    /// A memória que é só dele; onde o Windows não a separa, toda a que usa.
    pub fn own_memory(&self) -> u64 {
        if self.private_ws == 0 { self.working_set } else { self.private_ws }
    }
}

#[derive(Clone)]
pub struct Proc {
    pub pid: u32,
    /// PID do pai, ou 0 se ele já não existe.
    pub parent: u32,
    pub name: String,
    /// Instante de criação (FILETIME). Com o PID, identifica o processo.
    pub create: i64,
    /// Percentual do total de CPU da máquina (0–100) na última janela.
    pub cpu: f32,
    /// Tempo de CPU acumulado (kernel + usuário), em unidades de 100 ns.
    pub cpu_time: u64,
    pub working_set: u64,
    /// Working set privado: a coluna "Memória" do Gerenciador de Tarefas.
    pub private_ws: u64,
    /// Memória confirmada só deste processo ("bytes privados").
    pub private_bytes: u64,
    pub threads: u32,
    pub handles: u32,
    /// Bytes por segundo lidos, gravados e de outras operações de E/S.
    pub io: [f32; 3],
    /// Bytes lidos, gravados e de outras operações desde que o processo nasceu.
    pub io_total: [u64; 3],
    /// Número de operações de leitura, gravação e outras.
    pub io_ops: [u64; 3],
    /// Rede: bytes por segundo recebidos e enviados, e os totais desde que a
    /// medição por processo foi ligada (zeros com ela desligada).
    pub net: [f32; 2],
    pub net_total: [u64; 2],
    pub session: u32,
    /// Prioridade base (4 ocioso, 6, 8 normal, 10, 13 alta, 24 tempo real).
    pub priority: i32,
    pub page_faults: u32,
    /// Faltas de página por segundo; as graves (que foram ao disco: a E/S
    /// de memória do processo), em total e por segundo.
    pub faults_rate: f32,
    pub hard_faults: u32,
    pub hard_rate: f32,
    /// Picos e outras medidas de memória, em bytes.
    pub peak_ws: u64,
    pub virtual_size: u64,
    pub peak_commit: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    /// Ciclos de CPU consumidos desde que o processo nasceu.
    pub cycles: u64,
    /// Uso de GPU (0–100, o do motor mais ocupado) e memória de vídeo
    /// dedicada e compartilhada, em bytes. Só lidos com `want_gpu`.
    pub gpu: f32,
    pub gpu_memory: u64,
    pub gpu_shared: u64,
    /// A placa que mais trabalha para ele e os motores dela que usa, do mais ocupado ao menos.
    pub gpu_card: String,
    pub gpu_engine: String,
    /// O uso da placa por tipo de trabalho, na ordem de `GPU_WORK`, e a memória que ela prometeu.
    pub gpu_work: [f32; GPU_WORK.len()],
    pub gpu_committed: u64,
    /// O mesmo para a NPU: uso e memória (a dela e a do sistema, somadas).
    pub npu: f32,
    pub npu_memory: u64,
    /// Tempo em modo privilegiado e em modo usuário, em unidades de 100 ns.
    pub kernel_time: u64,
    pub user_time: u64,
    /// Trocas de contexto somadas das threads, e por segundo.
    pub switches: u64,
    pub switches_rate: f32,
    /// O processador e a memória dele somados aos de todos os processos que ele abriu.
    pub family: (f32, u64),
    /// Quantos processos abertos por ele ainda existem.
    pub children: u32,
    /// O maior uso do processador já visto, e quando ele o usou pela última vez (ms desde a
    /// partida do sistema; antes de o vermos usar, quando começamos a olhar).
    pub cpu_peak: f32,
    pub active: u64,
    /// Só com `want_exits`, e só depois que ele termina.
    pub exit_code: Option<u32>,
    /// Threads rodando num processador no instante da leitura.
    pub running: u32,
    /// Todas as threads suspensas (processo pausado ou app congelado).
    pub suspended: bool,
    pub peak_virtual: u64,
    pub peak_paged_pool: u64,
    pub peak_nonpaged_pool: u64,
    pub peak_threads: u32,
    /// Hospeda pelo menos um serviço do Windows em execução.
    pub service: bool,
    /// Quando apareceu (ms desde a partida do sistema), se foi enquanto
    /// estávamos olhando. Serve para destacar processos novos.
    pub born: Option<u64>,
    /// Quando terminou. O processo fica na lista por `linger_ms()`, destacado.
    pub ended: Option<u64>,
    /// O PID de quem o iniciou, mesmo que já não exista ou tenha mudado de dono.
    pub starter: u32,
    /// Bytes por segundo e totais lidos e gravados nos discos (`None` = ainda não
    /// se sabe, ou este Windows não diz). Só com `want_disk`.
    pub disk: Option<([f32; 2], [u64; 2])>,
    pub growth: Growth,
    generation: u32,
}

/// Os trabalhos da placa de vídeo que têm coluna própria, pelos nomes dos contadores do Windows.
pub const GPU_WORK: [&[&str]; 5] = [&["3D"], &["VideoDecode", "VideoCodec"], &["VideoEncode"], &["Compute"], &["Copy"]];

/// Alguém quer saber com que código cada processo termina. Não volta atrás: quem já está sendo
/// acompanhado não se acha de novo.
static WANT_EXITS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn want_exits() {
    WANT_EXITS.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn exits_wanted() -> bool {
    WANT_EXITS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Pelo que se escolhem os processos que mais consomem, na lista do popup.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Rank {
    #[default]
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
}

/// Na ordem do menu e das Opções: a escolha, o que se grava e o nome.
pub const RANKS: [(Rank, &str, &str); 5] = [(Rank::Cpu, "cpu", "CPU"), (Rank::Memory, "memory", "Memória"), (Rank::Disk, "disk", "Disco"), (Rank::Network, "network", "Rede"), (Rank::Gpu, "gpu", "GPU")];

impl Rank {
    /// Quanto um processo consome disto; sem leitura, nada.
    pub fn of(self, p: &Proc) -> f32 {
        match self {
            Rank::Cpu => p.cpu,
            // A mesma conta da coluna "Mem usada" da lista de processos.
            Rank::Memory => p.working_set as f32,
            Rank::Disk => p.disk.map_or(0.0, |(rates, _)| rates[0] + rates[1]),
            Rank::Network => p.net[0] + p.net[1],
            Rank::Gpu => p.gpu,
        }
    }

    /// Abaixo disto apareceria como zero.
    fn least(self) -> f32 {
        match self {
            Rank::Cpu | Rank::Gpu => 0.05,
            _ => 1.0,
        }
    }
}

/// Quanto a memória privada de um processo cresceu enquanto o programa olhava.
#[derive(Clone, Default)]
pub struct Growth {
    /// Uma amostra por minuto (relógio em ms, bytes), da mais antiga para a mais nova.
    samples: VecDeque<(u64, u64)>,
    first: Option<(u64, u64)>,
}

impl Growth {
    /// Quantos minutos entram na conta do ritmo: menos que isso é variação do momento.
    const MINUTES: usize = 15;

    fn push(&mut self, tick: u64, bytes: u64) {
        self.first.get_or_insert((tick, bytes));
        if self.samples.back().is_none_or(|(at, _)| tick.saturating_sub(*at) >= 60_000) {
            if self.samples.len() > Self::MINUTES {
                self.samples.pop_front();
            }
            self.samples.push_back((tick, bytes));
        }
    }

    /// Quanto cresceu (ou encolheu, negativo) desde que foi visto pela primeira vez.
    pub fn total(&self, now: u64) -> i64 {
        self.first.map_or(0, |(_, bytes)| now as i64 - bytes as i64)
    }

    /// Bytes por hora, no ritmo dos últimos minutos; `None` antes de haver cinco deles.
    pub fn rate(&self, tick: u64, now: u64) -> Option<f64> {
        let (at, bytes) = *self.samples.front()?;
        let passed = tick.saturating_sub(at);
        (passed >= 5 * 60_000).then(|| (now as f64 - bytes as f64) * 3_600_000.0 / passed as f64)
    }
}

/// Por quanto tempo um processo novo ou encerrado fica destacado.
static LINGER_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(2000);

/// Por quanto tempo (ms) os processos novos e os encerrados ficam destacados.
pub fn linger_ms() -> u64 {
    LINGER_MS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_linger(ms: u64) {
    LINGER_MS.store(ms.clamp(500, 60_000), std::sync::atomic::Ordering::Relaxed);
}

pub struct Metrics {
    // --- nível leve ---
    pub cpu: f32,
    pub cpu_hist: History,
    pub mem_used: u64,
    pub mem_total: u64,
    /// Memória confirmada (RAM + arquivo de paginação) em uso e o seu limite.
    pub commit_used: u64,
    pub commit_total: u64,
    pub uptime: Duration,
    /// Tempo ocioso acumulado desde o boot, já dividido pelo número de núcleos.
    pub idle: Duration,
    pub cores: u32,
    /// Uso de cada processador lógico (0–100) e o seu histórico.
    pub core_usage: Vec<f32>,
    pub core_hist: Vec<History>,
    pub ram_hist: History,
    pub swap_hist: History,
    /// Páginas faltantes por segundo no sistema inteiro.
    pub faults: f32,
    pub faults_hist: History,
    /// E/S do sistema inteiro, em bytes por segundo: leitura, gravação, outros.
    pub io: [f32; 3],
    pub io_hist: [History; 3],
    /// Históricos para os gráficos personalizados: DPC, interrupção e modo
    /// privilegiado (%), rede recebida e enviada (B/s), processos, threads,
    /// identificadores e frequência média (MHz).
    pub extra_hist: [History; 9],
    /// A memória por estado, os pools, a paginação e o ritmo do Windows.
    pub counters: crate::counters::Counters,

    // --- nível de detalhe ---
    /// Frequência média dos núcleos agora, em MHz.
    pub mhz: u32,
    /// Topo da escala de frequência: a nominal, ou o maior turbo já visto.
    pub mhz_max: u32,
    /// Frequência de cada processador lógico, em MHz.
    pub core_mhz: Vec<u32>,
    pub net_down: f64,
    pub net_up: f64,
    pub battery: Option<Battery>,
    /// Endereços IPv4 das interfaces ativas; as que têm gateway vêm primeiro.
    pub addresses: Vec<String>,
    /// Os adaptadores de rede, um a um (página Rede).
    pub net: crate::netinfo::Network,
    address_index: usize,
    /// O endereço escolhido no popup, como "placa|endereço" ("" = o primeiro).
    wanted_address: String,
    /// A placa de cada endereço de `addresses`.
    address_owners: Vec<String>,
    /// Leituras de detalhe desde a última consulta de endereços.
    address_age: u8,
    adapter_buf: Vec<u64>,
    pub procs: HashMap<u32, Proc>,
    /// PIDs dos maiores consumidores, em ordem decrescente, do que `rank` diz.
    pub top: Vec<u32>,
    pub rank: Rank,
    /// O Windows disse o que cada processo leva aos discos? `None` = ainda não se perguntou.
    pub disk_ready: Option<bool>,
    /// Processos vivos (`procs` também guarda, por instantes, os recém-encerrados).
    pub live: usize,
    pub threads: u32,
    pub handles: u32,
    /// Hora da última leitura de detalhe (FILETIME), para médias por processo.
    pub now: i64,
    /// Percentual do tempo total gasto em DPCs, em interrupções e em modo
    /// privilegiado (este inclui os dois anteriores).
    pub dpc: f32,
    /// Percentual do tempo dos processadores nos estados ociosos C1, C2 e C3.
    pub cstates: [f32; 3],
    pub interrupt: f32,
    pub privileged: f32,
    /// Memória usada pelo cache de arquivos, em bytes.
    pub cache: u64,
    /// Relógio (ms desde a partida) da última leitura de processos.
    pub tick: u64,
    /// Os serviços que cada processo hospeda: nome curto e o que aparece na tela.
    pub services: HashMap<u32, Vec<(String, String)>>,
    service_buf: Vec<u64>,
    /// Leituras de detalhe desde a última consulta de serviços.
    service_age: u8,
    /// Somas anteriores de (dpc, interrupção, privilegiado, total) dos núcleos.
    prev_modes: Option<[i64; 4]>,

    prev_sys: Option<SysTimes>,
    last_light: Option<Instant>,
    core_buf: Vec<CoreTimes>,
    /// Quantos processadores tem cada grupo do Windows que responde pelos seus.
    groups: Vec<u32>,
    /// A frequência nominal de cada processador dos outros grupos, que não muda.
    far_nominal: Vec<u32>,
    /// Quantas leituras houve, e quem mais usava o processador em cada uma.
    ticks: u64,
    leaders: VecDeque<(u64, std::rc::Rc<str>, f32)>,
    prev_cores: Vec<(i64, i64)>,
    /// `core_usage` já foi medido: são precisas duas leituras.
    core_known: bool,
    prev_perf: Option<([u64; 3], u32)>,
    last_detail: Option<Instant>,
    detail_sys_total: u64,
    /// Alguém quer ver o uso de GPU por processo (coluna ou detalhes).
    pub want_gpu: bool,
    /// Alguém quer ver o que cada processo lê e grava nos discos (coluna ou detalhes).
    pub want_disk: bool,
    /// Quantas vezes cada um dos dois já foi lido: é como se sabe que a leitura é nova.
    pub gpu_reads: u32,
    pub disk_reads: u32,
    disk_reader: crate::diskio::Reader,
    /// Os processos acompanhados até o fim: a criação e um identificador de cada um.
    exits: HashMap<u32, (i64, crate::process::Owned)>,
    /// Uso de cada motor de cada placa, somado de todos os processos (com `want_gpu`).
    pub gpu_engines: Vec<GpuEngineLoad>,
    /// Memória em uso por placa (LUID): (dedicada, compartilhada), em bytes.
    pub gpu_adapter_memory: HashMap<u64, (u64, u64)>,
    /// O que cada processo usa de cada placa.
    pub gpu_processes: Vec<GpuProcessLoad>,
    /// A leitura da GPU já trouxe dados (ou falhou de vez: `Some(false)`).
    pub gpu_ready: Option<bool>,
    /// Uso, memória e temperatura de cada placa de vídeo, lidos sempre (nível
    /// leve) pelo kernel gráfico, com os históricos dos gráficos.
    pub gpus: crate::gpu::Meter,
    /// A carga (tempo ocupado) de cada disco, lida sempre (nível leve).
    pub disks: crate::diskload::Meter,
    /// Temperaturas, consumo e saúde de discos, processador, placa e bateria.
    pub sensors: crate::sensors::Board,
    /// Histórico de ações: processos que abriram e fecharam desde a partida.
    pub history: VecDeque<Event>,
    history_seq: u64,
    gpu: Gpu,
    prev_net: Option<(u64, u64, Instant)>,
    proc_buf: Vec<u64>,
    power_buf: Vec<ProcessorPowerInformation>,
    /// Contador de frequência real, aberto a partir da primeira leitura de detalhe.
    speed: Speed,
    generation: u32,
}

#[derive(Clone, Copy)]
struct SysTimes {
    idle: u64,
    /// kernel + user; o tempo de kernel já inclui o ocioso.
    total: u64,
}

impl Metrics {
    pub fn new() -> Self {
        let groups = answering_groups();
        let cores = groups.iter().sum::<u32>();
        let far_nominal = far_nominal(&groups);
        let mut m = Self {
            cpu: 0.0,
            cpu_hist: History::new(),
            mem_used: 0,
            mem_total: 0,
            commit_used: 0,
            commit_total: 0,
            uptime: Duration::ZERO,
            idle: Duration::ZERO,
            cores,
            core_usage: vec![0.0; cores as usize],
            core_hist: (0..cores).map(|_| History::new()).collect(),
            ram_hist: History::new(),
            swap_hist: History::new(),
            faults: 0.0,
            faults_hist: History::new(),
            io: [0.0; 3],
            io_hist: [History::new(), History::new(), History::new()],
            extra_hist: std::array::from_fn(|_| History::new()),
            counters: crate::counters::Counters::default(),
            mhz: 0,
            mhz_max: 0,
            core_mhz: vec![0; cores as usize],
            net_down: 0.0,
            net_up: 0.0,
            battery: None,
            addresses: Vec::new(),
            net: crate::netinfo::Network::default(),
            address_index: 0,
            wanted_address: String::new(),
            address_owners: Vec::new(),
            address_age: 0,
            adapter_buf: Vec::new(),
            procs: HashMap::new(),
            top: Vec::with_capacity(TOP_N),
            rank: Rank::default(),
            disk_ready: None,
            threads: 0,
            handles: 0,
            now: 0,
            prev_sys: None,
            last_light: None,
            core_buf: vec![CoreTimes::default(); cores as usize],
            far_nominal,
            ticks: 0,
            leaders: VecDeque::new(),
            prev_cores: Vec::new(),
            core_known: false,
            prev_perf: None,
            live: 0,
            dpc: 0.0,
            cstates: [0.0; 3],
            interrupt: 0.0,
            privileged: 0.0,
            cache: 0,
            tick: 0,
            services: HashMap::new(),
            service_buf: vec![0; 8192],
            service_age: 0,
            prev_modes: None,
            last_detail: None,
            detail_sys_total: 0,
            want_gpu: false,
            want_disk: false,
            gpu_reads: 0,
            disk_reads: 0,
            disk_reader: Default::default(),
            exits: HashMap::new(),
            gpu_engines: Vec::new(),
            gpu_adapter_memory: HashMap::new(),
            gpu_processes: Vec::new(),
            gpu_ready: None,
            gpus: crate::gpu::Meter::default(),
            disks: crate::diskload::Meter::new(),
            sensors: crate::sensors::Board::default(),
            history: VecDeque::new(),
            history_seq: 0,
            gpu: Gpu::Idle,
            prev_net: None,
            proc_buf: Vec::new(),
            power_buf: vec![ProcessorPowerInformation::default(); groups[0] as usize],
            groups,
            speed: Speed::Idle,
            generation: 0,
        };
        // Primeira leitura só estabelece a linha de base dos contadores.
        m.read_light();
        // Memória não parte de zero: sem isto os gráficos abririam com um degrau falso.
        m.ram_hist = History::filled(m.ram_percent());
        m.swap_hist = History::filled(m.swap_percent());
        m
    }

    /// Leitura leve. Chamar uma vez por segundo.
    pub fn sample(&mut self) {
        let gap = self.last_light.map_or(0, |before| missed(before.elapsed().as_secs_f32(), crate::perf::interval()));
        GAP.set(gap);
        self.read_light();
        self.ticks += 1 + gap as u64;
        self.cpu_hist.push(self.cpu);
        for (hist, usage) in self.core_hist.iter_mut().zip(&self.core_usage) {
            hist.push(*usage);
        }
        self.ram_hist.push(self.ram_percent());
        self.swap_hist.push(self.swap_percent());
        self.faults_hist.push(self.faults);
        for (hist, rate) in self.io_hist.iter_mut().zip(self.io) {
            hist.push(rate);
        }
        let extra = [
            self.dpc,
            self.interrupt,
            self.privileged,
            self.net_down as f32,
            self.net_up as f32,
            // Contados a cada leitura; a lista de processos só anda com alguém olhando.
            self.counters.open[0] as f32,
            self.counters.open[1] as f32,
            self.counters.open[2] as f32,
            self.mhz as f32,
        ];
        for (hist, value) in self.extra_hist.iter_mut().zip(extra) {
            hist.push(value);
        }
        self.counters.push();
        self.gpus.sample();
        self.disks.sample();
        // Sem o nível de detalhe a frequência fica velha: não conta.
        // Uma frequência escolhida para o ícone a pede mesmo assim.
        let (clocks, network, frames, list) = self.sensors.wants();
        // O mesmo com o que só a lista de processos diz.
        if list && !self.has_detail() {
            self.sample_detail();
        }
        let detail = self.has_detail();
        crate::frames::keep(frames);
        if clocks && !detail {
            self.read_frequency();
        }
        if network && !detail {
            self.sample_network();
        }
        if network || crate::sensors::watched() {
            crate::network::keep_measuring();
        }
        // O ícone de rede também a lê: o que vale é a leitura ser de agora.
        let fresh = self.prev_net.is_some_and(|(_, _, at)| at.elapsed() <= STALE_AFTER);
        let mut live = crate::sensors::live::devices(self, detail || clocks, detail, fresh);
        live.extend(crate::outside::devices());
        self.sensors.sample(&self.gpus, live);
    }

    /// O sensor de um dos dois lugares do ícone de sensores, pela escolha gravada
    /// (`trayicons::HEAT_SENSOR_KEYS`). `None`: "Nenhum". Um escolhido que não
    /// está presente ou não informa o valor (um disco em repouso) fica sem ele: o
    /// de outro passaria por dele.
    pub fn picked_sensor(&self, saved: &str, place: usize) -> Option<Picked<'_>> {
        use crate::trayicons::{AUTO_CPU, AUTO_DISK, AUTO_GPU, AUTO_TOP, NO_SENSOR};
        let s = &self.sensors;
        let automatic = |name: &str, now: Option<f32>, hist| Some(Picked { name: name.to_string(), title: String::new(), device: String::new(), kind: Kind::Temperature, now, hist: Some(hist) });
        match saved {
            NO_SENSOR => None,
            "" if place == 0 => self.picked_sensor(AUTO_DISK, place),
            "" => self.picked_sensor(AUTO_GPU, place),
            AUTO_DISK => automatic("Disco", s.disk_now, &s.disk_hist),
            AUTO_GPU => automatic("GPU", Some(self.gpus.temperature()).filter(|celsius| *celsius > 0.0), &self.gpus.temperature_hist),
            AUTO_CPU => automatic("Processador", s.cpu_now, &s.cpu_hist),
            AUTO_TOP => automatic("O mais quente", s.top_now, &s.top_hist),
            key => Some(match s.find(key) {
                Some(probe) => Picked { name: probe.short().to_string(), title: probe.title.clone(), device: probe.device_short().to_string(), kind: probe.kind, now: probe.now, hist: Some(&probe.hist) },
                None => Picked { name: crate::sensors::absent_label(key), title: String::new(), device: String::new(), kind: Kind::Temperature, now: None, hist: None },
            }),
        }
    }

    /// O que a placa de rede escolhida (pelo nome) recebe e envia agora; senão,
    /// a soma das placas de verdade.
    pub fn net_rates(&self, name: &str) -> (f64, f64) {
        self.net.adapters.iter().find(|a| !name.is_empty() && a.name == name).map_or((self.net_down, self.net_up), |a| (a.down, a.up))
    }

    pub fn ram_percent(&self) -> f32 {
        if self.mem_total > 0 { self.mem_used as f32 / self.mem_total as f32 * 100.0 } else { 0.0 }
    }

    /// "Swap" é a carga de confirmação: quanto do total RAM + arquivo de
    /// paginação já está prometido aos processos.
    pub fn swap_percent(&self) -> f32 {
        if self.commit_total > 0 { self.commit_used as f32 / self.commit_total as f32 * 100.0 } else { 0.0 }
    }

    fn read_light(&mut self) {
        let now = Instant::now();
        let dt = self.last_light.map(|t| now.duration_since(t).as_secs_f32()).filter(|d| *d > 0.0);
        self.last_light = Some(now);
        self.read_cores();
        if let Some(now) = self.sys_times() {
            if let Some(prev) = self.prev_sys {
                let total = now.total.saturating_sub(prev.total);
                let idle = now.idle.saturating_sub(prev.idle);
                if total > 0 {
                    self.cpu = (total.saturating_sub(idle) as f32 / total as f32 * 100.0).clamp(0.0, 100.0);
                }
            }
            self.prev_sys = Some(now);
            // FILETIME conta em 100 ns.
            self.idle = Duration::from_nanos(now.idle / self.cores as u64 * 100);
        }
        self.uptime = Duration::from_millis(unsafe { GetTickCount64() });

        let mut ms = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut ms) }.is_ok() {
            self.mem_total = ms.ullTotalPhys;
            self.mem_used = ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys);
            self.commit_total = ms.ullTotalPageFile;
            self.commit_used = ms.ullTotalPageFile.saturating_sub(ms.ullAvailPageFile);
        }
        self.read_system_counters(dt);
    }

    /// Com mais de um grupo de processadores, a soma deles: a chamada pronta pode ficar só com o
    /// da thread que pergunta.
    fn sys_times(&self) -> Option<SysTimes> {
        if self.groups.len() < 2 {
            return sys_times();
        }
        let mut cores = vec![CoreTimes::default(); self.cores as usize];
        core_times(&self.groups, &mut cores).then(|| cores.iter().fold(SysTimes { idle: 0, total: 0 }, |sum, core| SysTimes { idle: sum.idle + core.idle as u64, total: sum.total + (core.kernel + core.user) as u64 }))
    }

    /// Uso de cada processador lógico, pelos tempos acumulados de cada um.
    fn read_cores(&mut self) {
        if !core_times(&self.groups, &mut self.core_buf) {
            return;
        }
        let have_prev = self.prev_cores.len() == self.core_buf.len();
        for (i, core) in self.core_buf.iter().enumerate() {
            // Como no total do sistema, o tempo de kernel inclui o ocioso.
            let total = core.kernel + core.user;
            if have_prev {
                let (prev_idle, prev_total) = self.prev_cores[i];
                let (d_idle, d_total) = (core.idle - prev_idle, total - prev_total);
                if d_total > 0 {
                    self.core_usage[i] = ((d_total - d_idle) as f32 / d_total as f32 * 100.0).clamp(0.0, 100.0);
                }
            }
        }
        self.core_known |= have_prev;
        self.prev_cores.clear();
        self.prev_cores.extend(self.core_buf.iter().map(|c| (c.idle, c.kernel + c.user)));

        // Repartição do tempo da máquina inteira, para a barra de status.
        let modes = self.core_buf.iter().fold([0i64; 4], |mut sum, c| {
            sum[0] += c.dpc;
            sum[1] += c.interrupt;
            sum[2] += c.kernel - c.idle;
            sum[3] += c.kernel + c.user;
            sum
        });
        if let Some(prev) = self.prev_modes {
            let total = (modes[3] - prev[3]).max(1) as f32;
            let share = |i: usize| ((modes[i] - prev[i]) as f32 / total * 100.0).clamp(0.0, 100.0);
            (self.dpc, self.interrupt, self.privileged) = (share(0), share(1), share(2));
        }
        self.prev_modes = Some(modes);
    }

    /// E/S e páginas faltantes do sistema inteiro (`SYSTEM_PERFORMANCE_INFORMATION`).
    fn read_system_counters(&mut self, dt: Option<f32>) {
        const SYSTEM_PERFORMANCE_INFORMATION: u32 = 2;
        // A estrutura tem ~344 bytes e cresce entre versões; só lemos o começo:
        //   +8  IoReadTransferCount   +16 IoWriteTransferCount
        //   +24 IoOtherTransferCount  +60 PageFaultCount (u32)
        let mut raw = [0u64; 128];
        let mut needed = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PERFORMANCE_INFORMATION,
                raw.as_mut_ptr() as *mut c_void,
                size_of_val(&raw) as u32,
                &mut needed,
            )
        };
        if status < 0 {
            return;
        }
        let words: Vec<u32> = raw.iter().flat_map(|word| [*word as u32, (*word >> 32) as u32]).take(needed as usize / 4).collect();
        let interrupts = self.core_buf.iter().fold(0u32, |sum, core| sum.wrapping_add(core.interrupt_count));
        self.counters.read(&words, interrupts, dt, self.mem_total);
        let io = [raw[1], raw[2], raw[3]];
        let faults = (raw[7] >> 32) as u32;
        if let (Some((prev_io, prev_faults)), Some(dt)) = (self.prev_perf, dt) {
            for i in 0..3 {
                self.io[i] = io[i].saturating_sub(prev_io[i]) as f32 / dt;
            }
            // Contador de 32 bits: dá a volta com frequência.
            self.faults = faults.wrapping_sub(prev_faults) as f32 / dt;
        }
        self.prev_perf = Some((io, faults));
    }

    /// Leitura de detalhe. Pode ser chamada a qualquer momento: chamadas
    /// seguidas demais são ignoradas, e depois de uma pausa longa a primeira
    /// só refaz a linha de base (CPU por processo e rede saem zerados nela).
    pub fn sample_detail(&mut self) {
        let now = Instant::now();
        match self.last_detail {
            Some(t) if now.duration_since(t) < MIN_DETAIL_GAP => return,
            Some(t) if now.duration_since(t) > STALE_AFTER => self.forget_baselines(),
            _ => {}
        }
        let dt = self.last_detail.map_or(1.0, |t| now.duration_since(t).as_secs_f32());
        self.last_detail = Some(now);

        // Quais processos hospedam serviços muda pouco: relê a cada 5 leituras.
        if self.service_age == 0 {
            self.read_services();
        }
        self.service_age = (self.service_age + 1) % 5;
        self.read_processes(dt);
        self.read_cache();
        self.read_network(now);
        self.net.read(now, true);
        self.read_frequency();
        self.read_battery();
        // Endereços mudam raramente: basta reler a cada meio minuto.
        if self.address_age == 0 {
            self.read_addresses();
        }
        self.address_age = (self.address_age + 1) % 30;
        self.now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            // Época do FILETIME (1601) fica 11.644.473.600 s antes da do Unix.
            .map_or(0, |d| ((d.as_secs() + 11_644_473_600) * 10_000_000 + d.subsec_nanos() as u64 / 100) as i64);
    }

    /// O endereço escolhido numa execução anterior (`next_address`).
    pub fn want_address(&mut self, wanted: &str) {
        self.wanted_address = wanted.to_string();
    }

    /// O endereço de rede em exibição.
    pub fn address(&self) -> Option<&str> {
        self.addresses.get(self.address_index).map(String::as_str)
    }

    /// O que se pode exibir: o nome, o que gravar e se é o de agora. O automático
    /// é o primeiro; uma escolha que não está aqui agora continua na lista.
    pub fn address_choices(&mut self) -> Vec<(String, String, bool)> {
        // Sem o popup nem a janela ainda não foram lidos.
        if self.addresses.is_empty() {
            self.read_addresses();
        }
        address_choices(&self.address_owners, &self.addresses, &self.wanted_address)
    }

    /// Passa a exibir o endereço escolhido em `address_choices`.
    pub fn set_address(&mut self, wanted: &str) {
        self.want_address(wanted);
        self.address_index = chosen_address(&self.address_owners, &self.addresses, &self.wanted_address);
    }

    /// Passa a exibir o endereço da próxima interface. Devolve o que gravar
    /// para voltar a ele: "" quando deu a volta e está no primeiro.
    pub fn next_address(&mut self) -> String {
        if !self.addresses.is_empty() {
            self.address_index = (self.address_index + 1) % self.addresses.len();
            self.wanted_address = match (self.address_index, self.address_owners.get(self.address_index)) {
                (index @ 1.., Some(owner)) => format!("{owner}|{}", self.addresses[index]),
                _ => String::new(),
            };
        }
        self.wanted_address.clone()
    }

    /// Há pelo menos uma leitura de detalhe recente?
    pub fn has_detail(&self) -> bool {
        self.last_detail.is_some_and(|t| t.elapsed() <= STALE_AFTER)
    }

    fn forget_baselines(&mut self) {
        self.procs.clear();
        self.top.clear();
        // A rede pode estar sendo lida à parte (ícone de rede na bandeja):
        // nesse caso a linha de base dela continua valendo.
        if self.prev_net.is_none_or(|(_, _, t)| t.elapsed() > STALE_AFTER) {
            self.prev_net = None;
            self.net_down = 0.0;
            self.net_up = 0.0;
        }
    }

    /// Rede por processo, quando a medição (ETW) está ligada.
    fn read_process_network(&mut self, dt: f32, watching: bool) {
        if !crate::etwnet::running() {
            return;
        }
        let totals = crate::etwnet::totals();
        for p in self.procs.values_mut() {
            let (received, sent) = totals.get(&p.pid).copied().unwrap_or((0, 0));
            for (i, total) in [received, sent].into_iter().enumerate() {
                // Na leitura que só refaz a linha de base não há intervalo para dividir.
                p.net[i] = if watching && p.ended.is_none() && dt > 0.0 { total.saturating_sub(p.net_total[i]) as f32 / dt } else { 0.0 };
                p.net_total[i] = total;
            }
        }
        // Quem já saiu da lista não volta: o PID pode ser reaproveitado.
        for pid in totals.keys() {
            if !self.procs.contains_key(pid) {
                crate::etwnet::forget(*pid);
            }
        }
    }

    /// Só a rede, para o ícone de rede da bandeja quando ninguém pediu o
    /// detalhe. Não faz nada se o detalhe acabou de ler.
    pub fn sample_network(&mut self) {
        let now = Instant::now();
        if self.prev_net.is_some_and(|(_, _, t)| now.duration_since(t) < MIN_DETAIL_GAP) {
            return;
        }
        self.read_network(now);
        self.net.read(now, true);
    }

    /// Uso de GPU e memória de vídeo por processo, quando alguém pediu.
    fn read_gpu(&mut self) {
        if !self.want_gpu {
            return;
        }
        // Abrir a consulta demora (o PDH carrega os contadores): numa thread.
        match std::mem::replace(&mut self.gpu, Gpu::Failed) {
            Gpu::Idle => self.gpu = Gpu::Opening(std::thread::spawn(GpuCounter::open)),
            Gpu::Opening(handle) if handle.is_finished() => {
                self.gpu = handle.join().ok().flatten().map_or(Gpu::Failed, Gpu::Ready);
            }
            Gpu::Opening(handle) => self.gpu = Gpu::Opening(handle),
            Gpu::Ready(mut counter) => {
                let npus: Vec<u64> = self.gpus.npus.iter().map(|npu| npu.luid).collect();
                if counter.read(&npus) {
                    for proc in self.procs.values_mut() {
                        let (gpu, memory, shared) = counter.usage.get(&proc.pid).copied().unwrap_or_default();
                        proc.gpu = gpu.clamp(0.0, 100.0);
                        proc.gpu_memory = memory;
                        proc.gpu_shared = shared;
                        proc.gpu_card.clear();
                        proc.gpu_engine.clear();
                        proc.gpu_work = Default::default();
                        proc.gpu_committed = counter.committed.get(&proc.pid).copied().unwrap_or(0);
                        (proc.npu, proc.npu_memory) = (0.0, 0);
                    }
                    for load in counter.processes.iter().filter(|load| npus.contains(&load.luid)) {
                        if let Some(proc) = self.procs.get_mut(&load.pid) {
                            proc.npu = proc.npu.max(load.percent);
                            proc.npu_memory += load.dedicated + load.shared;
                        }
                    }
                    self.gpu_engines = std::mem::take(&mut counter.engines);
                    self.gpu_adapter_memory = std::mem::take(&mut counter.adapters);
                    self.gpu_processes = std::mem::take(&mut counter.processes);
                    self.gpu_ready = Some(true);
                    self.gpu_reads = self.gpu_reads.wrapping_add(1);
                    self.place_gpu();
                }
                self.gpu = Gpu::Ready(counter);
            }
            Gpu::Failed => self.gpu_ready = Some(false),
        }
    }

    /// Diz a cada processo em que placa e em que motores ele trabalha.
    fn place_gpu(&mut self) {
        // De quem está em mais de uma, vale a mais ocupada; de quem só tem memória nelas, a de mais.
        let mut best: HashMap<u32, &GpuProcessLoad> = HashMap::new();
        for load in &self.gpu_processes {
            let weight = |load: &GpuProcessLoad| (load.percent, (load.dedicated + load.shared) as f32);
            let entry = best.entry(load.pid).or_insert(load);
            if weight(load) > weight(entry) {
                *entry = load;
            }
        }
        for (pid, load) in best {
            let Some(proc) = self.procs.get_mut(&pid).filter(|_| load.percent > 0.0 || load.dedicated + load.shared > 0) else { continue };
            proc.gpu_card = self.gpus.adapters.iter().find(|card| card.luid == load.luid).map_or(String::new(), |card| card.name.clone());
            proc.gpu_engine = load.engines.iter().map(|(kind, _)| crate::gpu::counter_engine_type(kind)).collect::<Vec<_>>().join(", ");
        }
        // Aqui valem todas as placas; a NPU não é uma delas.
        for load in self.gpu_processes.iter().filter(|load| !self.gpus.npus.iter().any(|npu| npu.luid == load.luid)) {
            let Some(proc) = self.procs.get_mut(&load.pid) else { continue };
            for (kind, percent) in &load.engines {
                if let Some(work) = GPU_WORK.iter().position(|names| names.contains(&kind.as_str())) {
                    proc.gpu_work[work] = proc.gpu_work[work].max(*percent);
                }
            }
        }
    }

    fn read_processes(&mut self, dt: f32) {
        if !self.query_processes() {
            return;
        }
        let sys_total = self.sys_times().map_or(0, |t| t.total);
        let sys_delta = sys_total.saturating_sub(self.detail_sys_total);
        self.detail_sys_total = sys_total;

        // Só dá para dizer que um processo é novo (ou que acabou de terminar)
        // se a leitura anterior é recente.
        let watching = self.generation > 0 && !self.procs.is_empty() && dt < 3.0;
        let tick = unsafe { GetTickCount64() };
        self.tick = tick;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let (mut threads, mut handles, mut ready) = (0u32, 0u32, 0u32);

        let base = self.proc_buf.as_ptr() as *const u8;
        let mut offset = 0usize;
        loop {
            // SAFETY: o kernel preencheu o buffer com entradas encadeadas por
            // NextEntryOffset; o buffer é de u64, logo alinhado em 8 bytes.
            let entry = unsafe { &*(base.add(offset) as *const ProcessEntry) };
            let pid = entry.unique_process_id as u32;

            // PID 0 é o "processo ocioso": não é carga, fica de fora.
            if pid != 0 {
                threads += entry.number_of_threads;
                handles += entry.handle_count;
                let cpu_time = (entry.kernel_time + entry.user_time) as u64;
                let io_total = [
                    entry.read_transfer_count as u64,
                    entry.write_transfer_count as u64,
                    entry.other_transfer_count as u64,
                ];

                // Mesmo PID com outra criação é um processo novo que herdou o número.
                if self.procs.get(&pid).is_some_and(|p| p.create != entry.create_time) {
                    self.procs.remove(&pid);
                }
                let proc = self.procs.entry(pid).or_insert_with(|| Proc {
                    pid,
                    parent: 0,
                    name: unsafe { entry.image_name.to_string() },
                    create: entry.create_time,
                    cpu: 0.0,
                    cpu_time, // primeira vez: delta zero
                    working_set: 0,
                    private_ws: 0,
                    private_bytes: 0,
                    threads: 0,
                    handles: 0,
                    io: [0.0; 3],
                    io_total, // idem
                    io_ops: [0; 3],
                    net: [0.0; 2],
                    net_total: [0; 2],
                    session: 0,
                    priority: 0,
                    page_faults: entry.page_fault_count, // primeira vez: delta zero
                    faults_rate: 0.0,
                    hard_faults: entry.hard_fault_count,
                    hard_rate: 0.0,
                    peak_ws: 0,
                    virtual_size: 0,
                    peak_commit: 0,
                    paged_pool: 0,
                    nonpaged_pool: 0,
                    cycles: 0,
                    gpu: 0.0,
                    gpu_memory: 0,
                    gpu_shared: 0,
                    gpu_card: String::new(),
                    gpu_engine: String::new(),
                    gpu_work: Default::default(),
                    gpu_committed: 0,
                    npu: 0.0,
                    npu_memory: 0,
                    kernel_time: 0,
                    user_time: 0,
                    switches: u64::MAX, // primeira vez: delta zero
                    switches_rate: 0.0,
                    family: (0.0, 0),
                    children: 0,
                    cpu_peak: 0.0,
                    active: tick,
                    exit_code: None,
                    running: 0,
                    suspended: false,
                    peak_virtual: 0,
                    peak_paged_pool: 0,
                    peak_nonpaged_pool: 0,
                    peak_threads: 0,
                    service: false,
                    born: watching.then_some(tick),
                    ended: None,
                    starter: 0,
                    disk: None,
                    growth: Growth::default(),
                    generation,
                });
                let delta = cpu_time.saturating_sub(proc.cpu_time);
                proc.cpu = if sys_delta > 0 { (delta as f32 / sys_delta as f32 * 100.0).clamp(0.0, 100.0) } else { 0.0 };
                proc.cpu_time = cpu_time;
                proc.cpu_peak = proc.cpu_peak.max(proc.cpu);
                // Os ciclos contam até o que é curto demais para o relógio do Windows.
                if delta > 0 || (proc.cycles != 0 && entry.cycle_time != proc.cycles) {
                    proc.active = tick;
                }
                for i in 0..3 {
                    proc.io[i] = io_total[i].saturating_sub(proc.io_total[i]) as f32 / dt;
                }
                proc.io_total = io_total;
                proc.io_ops = [
                    entry.read_operation_count as u64,
                    entry.write_operation_count as u64,
                    entry.other_operation_count as u64,
                ];
                proc.session = entry.session_id;
                proc.priority = entry.base_priority;
                proc.faults_rate = entry.page_fault_count.saturating_sub(proc.page_faults) as f32 / dt;
                proc.page_faults = entry.page_fault_count;
                proc.hard_rate = entry.hard_fault_count.saturating_sub(proc.hard_faults) as f32 / dt;
                proc.hard_faults = entry.hard_fault_count;
                proc.peak_ws = entry.peak_working_set_size as u64;
                proc.virtual_size = entry.virtual_size as u64;
                proc.peak_commit = entry.peak_pagefile_usage as u64;
                proc.paged_pool = entry.quota_paged_pool_usage as u64;
                proc.nonpaged_pool = entry.quota_non_paged_pool_usage as u64;
                proc.cycles = entry.cycle_time;
                proc.kernel_time = entry.kernel_time as u64;
                proc.user_time = entry.user_time as u64;
                proc.service = self.services.contains_key(&pid);
                proc.ended = None;
                proc.parent = entry.inherited_from_unique_process_id as u32;
                proc.starter = proc.parent;
                proc.working_set = entry.working_set_size as u64;
                proc.private_ws = entry.working_set_private_size as u64;
                proc.private_bytes = entry.private_page_count as u64;
                proc.growth.push(tick, proc.private_bytes);
                proc.threads = entry.number_of_threads;
                proc.handles = entry.handle_count;
                proc.generation = generation;
                proc.peak_virtual = entry.peak_virtual_size as u64;
                proc.peak_paged_pool = entry.quota_peak_paged_pool_usage as u64;
                proc.peak_nonpaged_pool = entry.quota_peak_non_paged_pool_usage as u64;
                proc.peak_threads = entry.number_of_threads_high_watermark;
                // As threads vêm logo depois da entrada do processo.
                let (mut switches, mut running, mut held) = (0u64, 0u32, 0u32);
                for i in 0..entry.number_of_threads as usize {
                    // SAFETY: o kernel grava `number_of_threads` blocos de thread
                    // em seguida à entrada, dentro do mesmo buffer.
                    let thread = unsafe { &*(base.add(offset + size_of::<ProcessEntry>() + i * size_of::<ThreadEntry>()) as *const ThreadEntry) };
                    switches += thread.context_switches as u64;
                    // Estado 2 = rodando; 5 = esperando, e o motivo 5 = suspensa; 1 e 7 = na fila do processador.
                    ready += u32::from(matches!(thread.state, 1 | 7));
                    running += u32::from(thread.state == 2);
                    held += u32::from(thread.state == 5 && thread.wait_reason == 5);
                }
                proc.switches_rate = if proc.switches == u64::MAX { 0.0 } else { switches.saturating_sub(proc.switches) as f32 / dt };
                proc.switches = switches;
                proc.running = running;
                proc.suspended = entry.number_of_threads > 0 && held == entry.number_of_threads;
            }

            if entry.next_entry_offset == 0 {
                break;
            }
            offset += entry.next_entry_offset as usize;
        }
        self.threads = threads;
        self.handles = handles;
        self.counters.queue = ready;
        self.counters.compressed = self.procs.values().find(|p| p.ended.is_none() && matches!(p.name.as_str(), "Memory Compression" | "MemCompression")).map(|p| p.working_set);
        self.read_gpu();
        self.read_disk(dt);
        self.read_process_network(dt, watching);
        self.watch_exits(watching);

        // Quem não apareceu nesta leitura terminou. Fica mais um instante na
        // lista, marcado, para que dê tempo de ver que saiu.
        self.procs.retain(|_, p| {
            if p.generation == generation {
                return true;
            }
            match p.ended {
                _ if !watching => false,
                Some(since) => tick.saturating_sub(since) < linger_ms(),
                None => {
                    p.ended = Some(tick);
                    p.cpu = 0.0;
                    p.io = [0.0; 3];
                    true
                }
            }
        });
        self.live = self.procs.values().filter(|p| p.ended.is_none()).count();

        if exits_wanted() {
            for p in self.procs.values_mut().filter(|p| p.ended == Some(tick)) {
                p.exit_code = self.exits.get(&p.pid).filter(|(create, _)| *create == p.create).and_then(|(_, handle)| crate::process::exit(handle)).map(|(code, _)| code);
            }
        }

        // Histórico: quem nasceu e quem terminou nesta leitura.
        if watching && history_kinds().0 {
            let mut events: Vec<(&'static str, String, String, u32, bool)> = Vec::new();
            for p in self.procs.values() {
                if p.born == Some(tick) {
                    let parent = self.procs.get(&p.parent).map_or(String::new(), |parent| format!(" — iniciado por {} ({})", parent.name, parent.pid));
                    events.push(("Processo iniciado", format!("{}{parent}", p.name), String::new(), p.pid, true));
                }
                if p.ended == Some(tick) {
                    let text = match self.exits.get(&p.pid).filter(|(create, _)| *create == p.create).and_then(|(_, handle)| crate::process::exit(handle)) {
                        Some((code, end)) if p.create > 0 => {
                            format!("{} — durou {}, código de saída {}", p.name, crate::facts::lasted((end - p.create).max(0) as u64 / 10_000), crate::process::exit_text(code))
                        }
                        _ => p.name.clone(),
                    };
                    crate::etwproc::listed(p.pid, p.create);
                    events.push(("Processo encerrado", text, spent(p), p.pid, false));
                }
            }
            for (kind, text, detail, pid, alive) in events {
                let path = if alive { crate::process::image(pid).0.unwrap_or_default() } else { String::new() };
                self.push_event(self.now, kind, text, detail, pid, path);
            }
            self.note_briefs();
        }

        self.exits.retain(|pid, (create, _)| self.procs.get(pid).is_some_and(|p| p.create == *create && p.ended.is_none()));

        // O "pai" só vale se ainda existe e nasceu antes do filho; senão o PID
        // dele foi reaproveitado por um processo sem relação nenhuma.
        let orphans: Vec<u32> = self
            .procs
            .values()
            .filter(|p| p.parent != 0 && !self.procs.get(&p.parent).is_some_and(|parent| parent.create <= p.create))
            .map(|p| p.pid)
            .collect();
        for pid in orphans {
            if let Some(p) = self.procs.get_mut(&pid) {
                p.parent = 0;
            }
        }

        // Cada um soma nos seus ascendentes. Os pais já foram conferidos: não há volta.
        self.procs.values_mut().for_each(|p| (p.family, p.children) = ((0.0, 0), 0));
        let parents: Vec<u32> = self.procs.values().filter(|p| p.ended.is_none() && p.parent != 0).map(|p| p.parent).collect();
        for parent in parents {
            if let Some(p) = self.procs.get_mut(&parent) {
                p.children += 1;
            }
        }
        let own: Vec<(u32, f32, u64)> = self.procs.values().filter(|p| p.ended.is_none() && p.pid != 0).map(|p| (p.pid, p.cpu, p.working_set)).collect();
        for (pid, cpu, memory) in own {
            let mut at = pid;
            for _ in 0..64 {
                let Some(p) = self.procs.get_mut(&at) else { break };
                p.family = (p.family.0 + cpu, p.family.1 + memory);
                if p.parent == 0 {
                    break;
                }
                at = p.parent;
            }
        }

        self.rank_now();
    }

    /// Maiores consumidores, por inserção ordenada num vetor minúsculo.
    pub fn rank_now(&mut self) {
        let rank = self.rank;
        self.top.clear();
        for p in self.procs.values().filter(|p| rank.of(p) >= rank.least() && p.ended.is_none()) {
            let pos = self.top.iter().position(|pid| rank.of(p) > rank.of(&self.procs[pid])).unwrap_or(self.top.len());
            if pos < TOP_N {
                self.top.truncate(TOP_N - 1);
                self.top.insert(pos, p.pid);
            }
        }
        if let Some(first) = self.top.first().and_then(|pid| self.procs.get(pid)) {
            // O nome se repete de leitura em leitura: guarda-se uma cópia só.
            let name = self.leaders.back().filter(|last| *last.1 == *first.name).map_or_else(|| std::rc::Rc::from(first.name.as_str()), |last| last.1.clone());
            // A mesma leitura outra vez: vale a última.
            if self.leaders.back().is_some_and(|last| last.0 == self.ticks) {
                self.leaders.pop_back();
            }
            if self.leaders.len() == HISTORY {
                self.leaders.pop_front();
            }
            self.leaders.push_back((self.ticks, name, first.cpu));
        }
    }

    /// Quem mais usava o processador `back` leituras atrás, se a lista de processos era lida.
    pub fn leader(&self, back: usize) -> Option<(&str, f32)> {
        let tick = self.ticks.checked_sub(back as u64)?;
        let at = self.leaders.binary_search_by_key(&tick, |leader| leader.0).ok()?;
        self.leaders.get(at).map(|leader| (&*leader.1, leader.2))
    }

    /// O que cada processo leu e gravou nos discos, só enquanto alguém quer ver.
    fn read_disk(&mut self, dt: f32) {
        if !self.want_disk {
            return;
        }
        let totals = self.disk_reader.read();
        self.disk_ready = Some(totals.is_some());
        let Some(totals) = totals else { return };
        self.disk_reads = self.disk_reads.wrapping_add(1);
        for p in self.procs.values_mut().filter(|p| p.ended.is_none()) {
            p.disk = totals.get(&p.pid).map(|now| {
                let rate = |i: usize| p.disk.map_or(0.0, |(_, before)| now[i].saturating_sub(before[i]) as f32 / dt);
                ([rate(0), rate(1)], *now)
            });
        }
    }

    /// Segura um identificador de cada processo: depois que ele termina é a única
    /// maneira de saber o código de saída, que o histórico anota.
    fn watch_exits(&mut self, watching: bool) {
        if !history_kinds().0 && !exits_wanted() {
            self.exits.clear();
            return;
        }
        for p in self.procs.values().filter(|p| p.ended.is_none() && (p.born.is_some() || !watching || exits_wanted())) {
            if self.exits.get(&p.pid).is_none_or(|(create, _)| *create != p.create)
                && let Some(handle) = crate::process::hold(p.pid, p.create)
            {
                self.exits.insert(p.pid, (p.create, handle));
            }
        }
    }

    /// PIDs que hospedam serviços em execução, pelo gerenciador de serviços.
    fn read_services(&mut self) {
        unsafe {
            let Ok(manager) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE) else {
                return;
            };
            for _ in 0..3 {
                // Buffer de u64: alinhado para as estruturas que o sistema escreve nele.
                let bytes = std::slice::from_raw_parts_mut(self.service_buf.as_mut_ptr() as *mut u8, self.service_buf.len() * 8);
                let (mut needed, mut count, mut resume) = (0u32, 0u32, 0u32);
                let listed = EnumServicesStatusExW(
                    manager,
                    SC_ENUM_PROCESS_INFO,
                    SERVICE_WIN32,
                    SERVICE_ACTIVE,
                    Some(bytes),
                    &mut needed,
                    &mut count,
                    Some(&mut resume),
                    PCWSTR::null(),
                );
                if listed.is_ok() {
                    let entries = std::slice::from_raw_parts(
                        self.service_buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW,
                        count as usize,
                    );
                    self.services.clear();
                    for entry in entries.iter().filter(|entry| entry.ServiceStatusProcess.dwProcessId != 0) {
                        let names = (entry.lpServiceName.to_string().unwrap_or_default(), entry.lpDisplayName.to_string().unwrap_or_default());
                        self.services.entry(entry.ServiceStatusProcess.dwProcessId).or_default().push(names);
                    }
                    self.services.values_mut().for_each(|list| list.sort());
                    break;
                }
                // Não coube: `needed` é o que falta para o resto da lista.
                let grow = (needed as usize).div_ceil(8) + 256;
                self.service_buf.resize(self.service_buf.len() + grow, 0);
            }
            let _ = CloseServiceHandle(manager);
        }
    }

    fn read_cache(&mut self) {
        let mut info = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        if unsafe { K32GetPerformanceInfo(&mut info, info.cb) }.as_bool() {
            self.cache = info.SystemCache as u64 * info.PageSize as u64;
        }
    }

    /// Uma única chamada ao kernel traz todos os processos. Devolve `false` em erro.
    fn query_processes(&mut self) -> bool {
        const SYSTEM_PROCESS_INFORMATION: u32 = 5;
        const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

        if self.proc_buf.is_empty() {
            self.proc_buf.resize(128 * 1024, 0); // 1 MB; cresce se precisar
        }
        for _ in 0..4 {
            let bytes = (self.proc_buf.len() * 8) as u32;
            let mut needed = 0u32;
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PROCESS_INFORMATION,
                    self.proc_buf.as_mut_ptr() as *mut c_void,
                    bytes,
                    &mut needed,
                )
            };
            if status >= 0 {
                return true;
            }
            if status != STATUS_INFO_LENGTH_MISMATCH {
                return false;
            }
            // Folga de 64 KB: processos podem nascer entre as duas chamadas.
            let want = needed.max(bytes) as usize + 64 * 1024;
            self.proc_buf.resize(want.div_ceil(8), 0);
        }
        false
    }

    fn read_network(&mut self, now: Instant) {
        let Some((rx, tx)) = net_totals() else { return };
        if let Some((prx, ptx, pt)) = self.prev_net {
            let dt = now.duration_since(pt).as_secs_f64();
            if dt > 0.0 {
                // saturating: uma interface que some faz o total recuar.
                self.net_down = rx.saturating_sub(prx) as f64 / dt;
                self.net_up = tx.saturating_sub(ptx) as f64 / dt;
            }
        }
        self.prev_net = Some((rx, tx, now));
    }

    fn read_frequency(&mut self) {
        let bytes = (self.power_buf.len() * size_of::<ProcessorPowerInformation>()) as u32;
        let status = unsafe {
            CallNtPowerInformation(
                PROCESSOR_INFORMATION,
                std::ptr::null(),
                0,
                self.power_buf.as_mut_ptr() as *mut c_void,
                bytes,
            )
        };
        if status < 0 {
            return;
        }
        // Cada processador tem a sua nominal: a dos núcleos de eficiência é menor, e o
        // percentual do contador é sobre ela.
        let nominals: Vec<u32> = self.power_buf.iter().map(|c| c.max_mhz).chain(self.far_nominal.iter().copied()).collect();
        let nominal = nominals.iter().copied().max().unwrap_or(0);

        // Em processadores atuais o valor "atual" dessa chamada é só o nominal
        // repetido. A frequência de verdade sai do contador de desempenho de
        // cada núcleo (percentual da nominal, que passa de 100 com turbo): é a
        // mesma conta que o Gerenciador de Tarefas faz.
        //
        // Abrir esse contador custa centenas de milissegundos, então isso é
        // feito em outra thread: o primeiro popup não espera por ele, e até
        // ficar pronto vale a frequência nominal.
        if let Speed::Idle = self.speed {
            self.speed = Speed::Opening(std::thread::spawn(SpeedCounter::open));
        }
        if matches!(&self.speed, Speed::Opening(handle) if handle.is_finished()) {
            if let Speed::Opening(handle) = std::mem::replace(&mut self.speed, Speed::Unavailable) {
                if let Ok(Some(counter)) = handle.join() {
                    self.speed = Speed::Ready(counter);
                }
            }
        }
        let counter = match &mut self.speed {
            Speed::Ready(counter) => counter.read().then_some(&*counter),
            _ => None,
        };
        self.cstates = counter.map_or([0.0; 3], |c| c.cstates);
        for (i, slot) in self.core_mhz.iter_mut().enumerate() {
            let own = nominals.get(i).copied().filter(|mhz| *mhz > 0).unwrap_or(nominal);
            *slot = match counter.and_then(|c| c.percent.get(i)) {
                Some(&(_, _, percent)) => (own as f32 * percent / 100.0).round() as u32,
                None => self.power_buf.get(i).map_or(own, |c| c.current_mhz),
            };
        }
        // Sem o contador do Windows 8, a mesma conta: a frequência de quem está acordado vezes
        // o tempo em que esteve.
        let shares = counter.map_or(&[][..], |c| &c.utility);
        self.counters.utility = (!shares.is_empty()).then(|| (shares.iter().map(|(_, _, share)| share).sum::<f32>() / shares.len() as f32).clamp(0.0, 100.0));
        self.counters.core_effective.clear();
        // O uso só existe da segunda leitura em diante: antes disso a conta daria zero.
        let known = |i: usize| counter.is_some_and(|c| c.utility.get(i).is_some()) || self.core_known;
        for (i, mhz) in self.core_mhz.iter().enumerate().take_while(|(i, _)| known(*i)) {
            let own = nominals.get(i).copied().filter(|mhz| *mhz > 0).unwrap_or(nominal);
            let share = counter.and_then(|c| c.utility.get(i)).map(|&(_, _, percent)| own as f32 * percent / 100.0);
            self.counters.core_effective.push(share.unwrap_or(*mhz as f32 * self.core_usage[i] / 100.0).round() as u32);
        }
        self.counters.effective = self.counters.core_effective.iter().sum::<u32>() / self.core_mhz.len().max(1) as u32;
        let count = self.core_mhz.len().max(1) as u32;
        self.mhz = self.core_mhz.iter().sum::<u32>() / count;
        let peak = self.core_mhz.iter().copied().max().unwrap_or(0);
        self.mhz_max = self.mhz_max.max(nominal).max(peak);
    }

    fn read_battery(&mut self) {
        let mut ps = SYSTEM_POWER_STATUS::default();
        self.battery = None;
        if unsafe { GetSystemPowerStatus(&mut ps) }.is_ok() {
            // BatteryFlag 128 = sem bateria; 255 = desconhecido.
            let has_battery = ps.BatteryFlag != 128 && ps.BatteryFlag != 255;
            if has_battery && ps.BatteryLifePercent <= 100 {
                // A taxa de carga só existe na consulta detalhada de energia.
                const SYSTEM_BATTERY_STATE: i32 = 5;
                let mut state = SystemBatteryState::default();
                let status = unsafe {
                    CallNtPowerInformation(
                        SYSTEM_BATTERY_STATE,
                        std::ptr::null(),
                        0,
                        &mut state as *mut _ as *mut c_void,
                        size_of::<SystemBatteryState>() as u32,
                    )
                };
                // i32::MIN é como o sistema diz "taxa desconhecida".
                let rate_mw = (status >= 0 && state.rate != i32::MIN && state.rate != 0).then_some(state.rate);
                self.battery = Some(Battery {
                    percent: ps.BatteryLifePercent,
                    plugged: ps.ACLineStatus == 1,
                    seconds_left: (ps.BatteryLifeTime != u32::MAX).then_some(ps.BatteryLifeTime),
                    rate_mw,
                });
            }
        }
    }

    /// Endereços IPv4 das interfaces de rede ativas.
    fn read_addresses(&mut self) {
        const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
        const ERROR_BUFFER_OVERFLOW: u32 = 111;
        let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        if self.adapter_buf.is_empty() {
            self.adapter_buf.resize(2048, 0); // 16 KB, o tamanho inicial que a documentação recomenda
        }

        // (tem gateway?, placa, endereço)
        let mut found: Vec<(bool, String, String)> = Vec::new();
        unsafe {
            for _ in 0..3 {
                let mut bytes = (self.adapter_buf.len() * 8) as u32;
                let first = self.adapter_buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
                match GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(first), &mut bytes) {
                    0 => {
                        let mut adapter = first;
                        while !adapter.is_null() {
                            let a = &*adapter;
                            if a.OperStatus == IfOperStatusUp && a.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
                                let mut unicast = a.FirstUnicastAddress;
                                while !unicast.is_null() {
                                    let u = &*unicast;
                                    let sa = u.Address.lpSockaddr;
                                    if !sa.is_null() && (*sa).sa_family == AF_INET {
                                        // sockaddr_in: dois bytes de porta e então os quatro do endereço.
                                        let d = (*sa).sa_data;
                                        let ip = format!("{}.{}.{}.{}", d[2] as u8, d[3] as u8, d[4] as u8, d[5] as u8);
                                        found.push((!a.FirstGatewayAddress.is_null(), a.FriendlyName.to_string().unwrap_or_default(), ip));
                                    }
                                    unicast = u.Next;
                                }
                            }
                            adapter = a.Next;
                        }
                        break;
                    }
                    ERROR_BUFFER_OVERFLOW => self.adapter_buf.resize((bytes as usize).div_ceil(8) + 64, 0),
                    _ => break,
                }
            }
        }
        // Quem tem gateway (a saída para a rede) vem primeiro; a ordenação é
        // estável, então o resto fica na ordem do sistema.
        found.sort_by_key(|(gateway, ..)| !gateway);
        (self.address_owners, self.addresses) = found.into_iter().map(|(_, owner, ip)| (owner, ip)).unzip();
        self.address_index = chosen_address(&self.address_owners, &self.addresses, &self.wanted_address);
    }
}

/// A posição do endereço escolhido ("placa|endereço"): ele mesmo ou, se a rede
/// lhe deu outro número, o da mesma placa. Sem escolha, o primeiro.
fn chosen_address(owners: &[String], addresses: &[String], wanted: &str) -> usize {
    let Some((owner, address)) = wanted.rsplit_once('|') else { return 0 };
    let same = |i: &usize| owners[*i] == owner;
    let mut all = 0..addresses.len();
    all.clone().find(|i| same(i) && addresses[*i] == address).or_else(|| all.find(same)).unwrap_or(0)
}

fn address_choices(owners: &[String], addresses: &[String], wanted: &str) -> Vec<(String, String, bool)> {
    let mut list = vec![("Automático".to_string(), String::new(), wanted.is_empty())];
    let shown = chosen_address(owners, addresses, wanted);
    for (i, (owner, address)) in owners.iter().zip(addresses).enumerate() {
        // Com outro número, a placa escolhida continua sendo a escolhida.
        let now = i == shown && wanted.rsplit_once('|').is_some_and(|(chosen, _)| chosen == owner);
        list.push((format!("{owner} ({address})"), format!("{owner}|{address}"), now));
    }
    if let Some((owner, _)) = wanted.rsplit_once('|').filter(|_| !list.iter().any(|(.., now)| *now)) {
        list.push((format!("{owner} (não encontrado agora)"), wanted.to_string(), true));
    }
    list
}

/// Os tempos de cada processador lógico, um grupo do Windows depois do outro.
fn core_times(groups: &[u32], out: &mut [CoreTimes]) -> bool {
    const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: u32 = 8;
    if groups.len() < 2 {
        let mut needed = 0u32;
        return unsafe { NtQuerySystemInformation(SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION, out.as_mut_ptr() as *mut c_void, size_of_val(out) as u32, &mut needed) } >= 0;
    }
    let mut rest = out;
    for (group, count) in groups.iter().enumerate() {
        let Some((own, after)) = rest.split_at_mut_checked(*count as usize) else { return false };
        if crate::compat::group_information(SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION, group as u16, own.as_mut_ptr() as *mut c_void, size_of_val(own) as u32).is_none() {
            return false;
        }
        rest = after;
    }
    true
}

/// Os grupos de processadores; se o Windows não responde pelos outros, só o deste programa,
/// que é melhor do que processadores parados que não estão.
fn answering_groups() -> Vec<u32> {
    let groups = crate::counters::groups().to_vec();
    let mut cores = vec![CoreTimes::default(); groups.iter().sum::<u32>() as usize];
    if core_times(&groups, &mut cores) { groups } else { vec![std::thread::available_parallelism().map_or(1, |n| n.get() as u32)] }
}

/// A frequência nominal dos processadores do segundo grupo em diante: a chamada só responde
/// pelo grupo da thread, então uma passa por eles.
fn far_nominal(groups: &[u32]) -> Vec<u32> {
    if groups.len() < 2 {
        return Vec::new();
    }
    let groups = groups.to_vec();
    let visit = move || {
        let mut found = Vec::new();
        for (group, count) in groups.iter().enumerate().skip(1) {
            let mask = if *count >= usize::BITS { usize::MAX } else { (1 << count) - 1 };
            let affinity = GROUP_AFFINITY { Mask: mask, Group: group as u16, ..Default::default() };
            let mut power = vec![ProcessorPowerInformation::default(); *count as usize];
            unsafe {
                if SetThreadGroupAffinity(GetCurrentThread(), &affinity, None).as_bool() {
                    CallNtPowerInformation(PROCESSOR_INFORMATION, std::ptr::null(), 0, power.as_mut_ptr() as *mut c_void, size_of_val(&power[..]) as u32);
                }
            }
            found.extend(power.iter().map(|c| c.max_mhz));
        }
        found
    };
    std::thread::spawn(visit).join().unwrap_or_default()
}

fn sys_times() -> Option<SysTimes> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ft = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
    Some(SysTimes { idle: ft(idle), total: ft(kernel) + ft(user) })
}

/// Bytes recebidos e enviados, somados entre as interfaces físicas ativas.
///
/// Filtrar por "interface de hardware" evita contar o mesmo tráfego duas vezes:
/// o Windows expõe, além da placa real, uma interface por filtro (WFP, QoS…) e
/// adaptadores virtuais de VPN, todos repetindo os contadores da placa.
fn net_totals() -> Option<(u64, u64)> {
    const HARDWARE_INTERFACE: u8 = 0b0000_0001;

    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) }.0 != 0 || table.is_null() {
        return None;
    }
    let (mut rx, mut tx) = (0u64, 0u64);
    unsafe {
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        for row in rows {
            let hardware = row.InterfaceAndOperStatusFlags._bitfield & HARDWARE_INTERFACE != 0;
            if hardware && row.OperStatus == IfOperStatusUp {
                rx += row.InOctets;
                tx += row.OutOctets;
            }
        }
        FreeMibTable(table as *const c_void);
    }
    Some((rx, tx))
}

// --- ntdll / powrprof -------------------------------------------------------
//
// O `SYSTEM_PROCESS_INFORMATION` público (winternl.h) esconde os tempos de CPU
// em campos "Reserved". Este é o layout completo, estável desde o
// Windows 7, nos dois tamanhos de ponteiro. Os campos não lidos existem só para manter os deslocamentos.

#[repr(C)]
pub struct UnicodeString {
    pub length: u16,
    pub maximum_length: u16,
    pub buffer: *const u16,
}

impl UnicodeString {
    /// # Safety
    /// `buffer` precisa apontar para `length` bytes válidos (ou ser nulo).
    pub unsafe fn to_string(&self) -> String {
        if self.buffer.is_null() {
            return String::new();
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(self.buffer, self.length as usize / 2) })
    }
}

#[repr(C)]
#[allow(dead_code)]
struct ProcessEntry {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

/// `SYSTEM_THREAD_INFORMATION`: uma por thread, em seguida à
/// entrada do processo.
#[repr(C)]
#[allow(dead_code)]
struct ThreadEntry {
    kernel_time: i64,
    user_time: i64,
    create_time: i64,
    wait_time: u32,
    start_address: usize,
    process: usize,
    thread: usize,
    priority: i32,
    base_priority: i32,
    context_switches: u32,
    state: u32,
    wait_reason: u32,
}

/// O que o Windows conta de uma thread na lista de processos.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct ThreadCount {
    pub kernel: u64,
    pub user: u64,
    /// FILETIME.
    pub created: i64,
    pub switches: u32,
    /// KTHREAD_STATE e KWAIT_REASON.
    pub state: u32,
    pub wait: u32,
    /// Quando ela parou, no relógio de tiques do Windows (`stopped_for`).
    pub since: u32,
}

/// Há quantos milissegundos uma thread está parada: `since` são os tiques do relógio do Windows
/// quando ela parou, contados desde que ele ligou, e `tick`, os 100 ns de cada um. `None` se não
/// cabe na vida dela, `age`: o campo não é documentado.
fn stopped(since: u32, up: u64, tick: u32, age: u64) -> Option<u64> {
    let ticks = ((up * 10_000 / tick.max(1) as u64) as u32).wrapping_sub(since);
    // Adiantado por um tique: ela acaba de parar.
    let ticks = if ticks > u32::MAX - 16 { 0 } else { ticks };
    let passed = ticks as u64 * tick as u64 / 10_000;
    (passed <= age + 1000).then_some(passed)
}

impl ThreadCount {
    /// Há quanto tempo está parada, em milissegundos; `None` se está rodando ou não se sabe.
    pub fn stopped_for(&self) -> Option<u64> {
        use windows::Win32::System::SystemInformation::{GetSystemTimeAdjustment, GetTickCount64};
        if !matches!(self.state, 5 | 8 | 9) || self.since == 0 || self.created <= 0 {
            return None;
        }
        static TICK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        let tick = *TICK.get_or_init(|| {
            let (mut adjustment, mut increment, mut disabled) = (0, 0, windows::core::BOOL::default());
            unsafe { GetSystemTimeAdjustment(&mut adjustment, &mut increment, &mut disabled) }.map_or(0, |()| increment)
        });
        (tick > 0).then(|| stopped(self.since, unsafe { GetTickCount64() }, tick, (filetime_now() - self.created).max(0) as u64 / 10_000)).flatten()
    }
}

/// As threads de um processo, pelo número de cada uma. Uma leitura da lista inteira: só com a
/// janela de threads aberta.
pub fn thread_counts(pid: u32) -> HashMap<u32, ThreadCount> {
    let mut buffer: Vec<u64> = vec![0; 128 * 1024];
    for _ in 0..5 {
        let mut needed = 0u32;
        let status = unsafe { NtQuerySystemInformation(5, buffer.as_mut_ptr() as *mut c_void, (buffer.len() * 8) as u32, &mut needed) };
        // STATUS_INFO_LENGTH_MISMATCH: a lista cresceu.
        if status == 0xC000_0004_u32 as i32 {
            buffer.resize((needed as usize).div_ceil(8).max(buffer.len()) + 16 * 1024, 0);
            continue;
        }
        return if status >= 0 { counts_of(&buffer, pid) } else { HashMap::new() };
    }
    HashMap::new()
}

fn counts_of(buffer: &[u64], pid: u32) -> HashMap<u32, ThreadCount> {
    let (base, length) = (buffer.as_ptr() as *const u8, buffer.len() * 8);
    let mut offset = 0usize;
    while offset + size_of::<ProcessEntry>() <= length {
        // SAFETY: a entrada cabe no espaço; as cópias dispensam o alinhamento delas.
        let entry = unsafe { (base.add(offset) as *const ProcessEntry).read_unaligned() };
        if entry.unique_process_id == pid as usize {
            let first = offset + size_of::<ProcessEntry>();
            let room = (length - first) / size_of::<ThreadEntry>();
            return (0..(entry.number_of_threads as usize).min(room))
                .map(|i| {
                    let t = unsafe { (base.add(first + i * size_of::<ThreadEntry>()) as *const ThreadEntry).read_unaligned() };
                    let count = ThreadCount { kernel: t.kernel_time as u64, user: t.user_time as u64, created: t.create_time, switches: t.context_switches, state: t.state, wait: t.wait_reason, since: t.wait_time };
                    (t.thread as u32, count)
                })
                .collect();
        }
        if entry.next_entry_offset == 0 {
            break;
        }
        offset += entry.next_entry_offset as usize;
    }
    HashMap::new()
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ProcessEntry>() == 256 && size_of::<ThreadEntry>() == 80);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<ProcessEntry>() == 184 && size_of::<ThreadEntry>() == 64);

/// `SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION`, uma por processador lógico.
#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct CoreTimes {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupt_count: u32,
}

/// `SYSTEM_BATTERY_STATE`.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)]
struct SystemBatteryState {
    ac_online: u8,
    battery_present: u8,
    charging: u8,
    discharging: u8,
    spare: [u8; 3],
    tag: u8,
    max_capacity: u32,
    remaining_capacity: u32,
    rate: i32,
    estimated_time: u32,
    default_alert1: u32,
    default_alert2: u32,
}

/// Em que pé está a abertura do contador de frequência.
enum Speed {
    /// Ninguém pediu ainda.
    Idle,
    /// Abrindo em outra thread.
    Opening(std::thread::JoinHandle<Option<SpeedCounter>>),
    Ready(SpeedCounter),
    /// O sistema não oferece o contador; fica a frequência nominal.
    Unavailable,
}

enum Gpu {
    Idle,
    Opening(std::thread::JoinHandle<Option<GpuCounter>>),
    Ready(GpuCounter),
    Failed,
}

/// O uso de um motor de uma placa, somado de todos os processos.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuEngineLoad {
    /// A placa (LUID como número: parte alta nos 32 bits de cima).
    pub luid: u64,
    /// A placa física, quando várias estão ligadas numa só (SLI, CrossFire).
    pub phys: u32,
    /// O número do motor, o mesmo `NodeOrdinal` do D3DKMT.
    pub engine: u32,
    /// O tipo que o Windows dá ao motor: "3D", "Copy", "VideoDecode"…
    pub kind: String,
    pub percent: f32,
}

/// O que um processo usa de uma placa.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuProcessLoad {
    pub pid: u32,
    pub luid: u64,
    /// O motor mais ocupado por ele, como no Gerenciador de Tarefas.
    pub percent: f32,
    pub dedicated: u64,
    pub shared: u64,
    /// Os tipos de motor que ele ocupa, com o uso, do mais ocupado ao menos.
    pub engines: Vec<(String, f32)>,
}

/// As partes de um nome de instância dos contadores de GPU:
/// "pid_1234_luid_0x00000000_0x0000C3F2_phys_0_eng_3_engtype_VideoDecode".
#[derive(Debug, Default, PartialEq)]
pub(crate) struct GpuInstance {
    pub pid: Option<u32>,
    pub luid: Option<u64>,
    pub phys: u32,
    pub engine: Option<u32>,
    pub kind: String,
}

pub(crate) fn parse_gpu_instance(name: &str) -> GpuInstance {
    let mut out = GpuInstance::default();
    let mut rest = name;
    while let Some((token, tail)) = rest.split_once('_') {
        // O tipo do motor é o resto do nome (pode ter sublinhados).
        if token == "engtype" {
            out.kind = tail.to_string();
            break;
        }
        let (value, after) = tail.split_once('_').unwrap_or((tail, ""));
        match token {
            "pid" => out.pid = value.parse().ok(),
            "phys" => out.phys = value.parse().unwrap_or(0),
            "eng" => out.engine = value.parse().ok(),
            "luid" => {
                // Duas partes: a alta e a baixa, cada uma em hexadecimal.
                let (low, after_low) = after.split_once('_').unwrap_or((after, ""));
                let hex = |text: &str| u32::from_str_radix(text.trim_start_matches("0x").trim_start_matches("0X"), 16).ok();
                if let (Some(high), Some(low)) = (hex(value), hex(low)) {
                    out.luid = Some((high as u64) << 32 | low as u64);
                }
                rest = after_low;
                continue;
            }
            _ => {}
        }
        rest = after;
    }
    out
}

/// Consulta PDH aos contadores de GPU (os mesmos do Gerenciador de Tarefas).
/// As instâncias se chamam "pid_1234_luid_…_eng_0_engtype_3D".
struct GpuCounter {
    query: PDH_HQUERY,
    /// Utilização por motor, memória dedicada e compartilhada por processo,
    /// memória dedicada e compartilhada por placa.
    counters: [PDH_HCOUNTER; 5],
    /// A memória prometida a cada processo: nem todo Windows a conta.
    promised: Option<PDH_HCOUNTER>,
    committed: HashMap<u32, u64>,
    buf: Vec<u64>,
    /// Por PID: (uso do motor mais ocupado, memória dedicada, compartilhada).
    usage: HashMap<u32, (f32, u64, u64)>,
    engines: Vec<GpuEngineLoad>,
    adapters: HashMap<u64, (u64, u64)>,
    processes: Vec<GpuProcessLoad>,
}

impl GpuCounter {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let paths = [
                w!("\\GPU Engine(*)\\Utilization Percentage"),
                w!("\\GPU Process Memory(*)\\Dedicated Usage"),
                w!("\\GPU Process Memory(*)\\Shared Usage"),
                w!("\\GPU Adapter Memory(*)\\Dedicated Usage"),
                w!("\\GPU Adapter Memory(*)\\Shared Usage"),
            ];
            let mut counters = [PDH_HCOUNTER::default(); 5];
            for (path, counter) in paths.into_iter().zip(&mut counters) {
                if PdhAddEnglishCounterW(query, path, 0, counter) != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
            }
            let mut promised = PDH_HCOUNTER::default();
            let promised = (PdhAddEnglishCounterW(query, w!("\\GPU Process Memory(*)\\Total Committed"), 0, &mut promised) == 0).then_some(promised);
            // A utilização é uma taxa: a primeira coleta só marca o ponto de partida.
            PdhCollectQueryData(query);
            Some(Self {
                query,
                counters,
                promised,
                committed: HashMap::new(),
                buf: Vec::new(),
                usage: HashMap::new(),
                engines: Vec::new(),
                adapters: HashMap::new(),
                processes: Vec::new(),
            })
        }
    }

    /// Coleta e preenche `usage`, que é só das placas de vídeo: o que é das `npus` (LUID) fica em
    /// `processes`. `false` se a coleta falhou.
    fn read(&mut self, npus: &[u64]) -> bool {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return false;
            }
            self.usage.clear();
            self.adapters.clear();
            self.committed.clear();
            // Motor (placa, física, número) → (tipo, soma dos processos).
            let mut engines: HashMap<(u64, u32, u32), (String, f32)> = HashMap::new();
            // (PID, placa) → (motor mais ocupado, dedicada, compartilhada).
            let mut processes: HashMap<(u32, u64), (f32, u64, u64)> = HashMap::new();
            let mut kinds: HashMap<(u32, u64), Vec<(String, f32)>> = HashMap::new();
            const PROMISED: usize = 5;
            for (which, counter) in self.counters.into_iter().chain(self.promised).enumerate() {
                let (mut bytes, mut count) = (0u32, 0u32);
                if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None) != PDH_MORE_DATA {
                    continue; // nenhuma instância agora (ninguém usando a GPU)
                }
                self.buf.resize((bytes as usize).div_ceil(8), 0);
                bytes = (self.buf.len() * 8) as u32;
                let items = self.buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
                if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, Some(items)) != 0 {
                    continue;
                }
                for item in std::slice::from_raw_parts(items, count as usize) {
                    let status = item.FmtValue.CStatus;
                    if status != PDH_CSTATUS_VALID_DATA && status != PDH_CSTATUS_NEW_DATA {
                        continue;
                    }
                    let value = item.FmtValue.Anonymous.doubleValue;
                    let instance = if item.szName.is_null() { GpuInstance::default() } else { parse_gpu_instance(&item.szName.to_string().unwrap_or_default()) };
                    if let Some(luid) = instance.luid {
                        match which {
                            0 => {
                                if let Some(engine) = instance.engine {
                                    let entry = engines.entry((luid, instance.phys, engine)).or_insert_with(|| (instance.kind.clone(), 0.0));
                                    entry.1 += value.max(0.0) as f32;
                                }
                            }
                            3 => self.adapters.entry(luid).or_default().0 += value.max(0.0) as u64,
                            4 => self.adapters.entry(luid).or_default().1 += value.max(0.0) as u64,
                            _ => {}
                        }
                        if let Some(pid) = instance.pid {
                            let entry = processes.entry((pid, luid)).or_default();
                            // Menos que isto a coluna do uso também não mostra.
                            if which == 0 && value >= 0.05 {
                                let kinds = kinds.entry((pid, luid)).or_default();
                                match kinds.iter_mut().find(|(kind, _)| *kind == instance.kind) {
                                    Some((_, percent)) => *percent = percent.max(value as f32),
                                    None => kinds.push((instance.kind.clone(), value as f32)),
                                }
                            }
                            match which {
                                0 => entry.0 = entry.0.max(value as f32),
                                1 => entry.1 += value.max(0.0) as u64,
                                2 => entry.2 += value.max(0.0) as u64,
                                _ => {}
                            }
                        }
                    }
                    if which == PROMISED
                        && let Some(pid) = instance.pid
                        && !instance.luid.is_some_and(|luid| npus.contains(&luid))
                    {
                        *self.committed.entry(pid).or_default() += value.max(0.0) as u64;
                    }
                    if which >= 3 || instance.luid.is_some_and(|luid| npus.contains(&luid)) {
                        continue; // memória da placa, que não é de processo, ou uso da NPU
                    }
                    let Some(pid) = instance_pid(item.szName.0) else { continue };
                    let entry = self.usage.entry(pid).or_default();
                    match which {
                        // Como o Gerenciador de Tarefas: vale o motor mais ocupado.
                        0 => entry.0 = entry.0.max(value as f32),
                        1 => entry.1 += value.max(0.0) as u64,
                        _ => entry.2 += value.max(0.0) as u64,
                    }
                }
            }
            self.engines = engines
                .into_iter()
                .map(|((luid, phys, engine), (kind, percent))| GpuEngineLoad { luid, phys, engine, kind, percent: percent.clamp(0.0, 100.0) })
                .collect();
            self.engines.sort_by_key(|e| (e.luid, e.phys, e.engine));
            self.processes = processes
                .into_iter()
                .map(|((pid, luid), (percent, dedicated, shared))| {
                    let mut engines = kinds.remove(&(pid, luid)).unwrap_or_default();
                    engines.sort_by(|a, b| b.1.total_cmp(&a.1));
                    GpuProcessLoad { pid, luid, percent: percent.clamp(0.0, 100.0), dedicated, shared, engines }
                })
                .collect();
            true
        }
    }
}

// SAFETY: como em `SpeedCounter`.
unsafe impl Send for GpuCounter {}

impl Drop for GpuCounter {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// O PID de uma instância "pid_1234_…".
unsafe fn instance_pid(name: *const u16) -> Option<u32> {
    if name.is_null() {
        return None;
    }
    let mut pid = 0u32;
    let mut digits = 0;
    for i in 0..16 {
        let c = unsafe { *name.add(i) };
        match (i, c) {
            (0, 0x70) | (1, 0x69) | (2, 0x64) | (3, 0x5F) => {} // "pid_"
            (0..=3, _) => return None,
            (_, 0x30..=0x39) => {
                pid = pid.checked_mul(10)?.checked_add((c - 0x30) as u32)?;
                digits += 1;
            }
            _ => break,
        }
    }
    (digits > 0).then_some(pid)
}

/// Consulta PDH ao contador "% Processor Performance" de cada núcleo e aos que o acompanham.
struct SpeedCounter {
    query: PDH_HQUERY,
    counter: Option<PDH_HCOUNTER>,
    /// O percentual que conta o tempo em repouso (Windows 8 em diante).
    busy: Option<PDH_HCOUNTER>,
    buf: Vec<u64>,
    /// (grupo, número, percentual da frequência nominal), em ordem de núcleo.
    percent: Vec<(u32, u32, f32)>,
    utility: Vec<(u32, u32, f32)>,
    /// Contadores do tempo em C1, C2 e C3 (total da máquina), quando existem.
    idle: [Option<PDH_HCOUNTER>; 3],
    /// Percentual do tempo em cada estado ocioso na última coleta.
    cstates: [f32; 3],
}

impl SpeedCounter {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            // Nome em inglês: funciona em qualquer idioma do Windows.
            let add = |path: PCWSTR| {
                let mut counter = PDH_HCOUNTER::default();
                (PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0).then_some(counter)
            };
            // O Windows 7 não tem o primeiro, que passa de 100 com o turbo: fica o segundo.
            let counter = add(w!("\\Processor Information(*)\\% Processor Performance")).or_else(|| add(w!("\\Processor Information(*)\\% of Maximum Frequency")));
            let busy = add(w!("\\Processor Information(*)\\% Processor Utility"));
            // Os estados ociosos (C1/C2/C3) entram na mesma consulta: uma coleta só.
            let idle = [w!("\\Processor Information(_Total)\\% C1 Time"), w!("\\Processor Information(_Total)\\% C2 Time"), w!("\\Processor Information(_Total)\\% C3 Time")].map(add);
            if counter.is_none() && idle.iter().all(Option::is_none) {
                PdhCloseQuery(query);
                return None;
            }
            // O contador é uma taxa: a primeira coleta só marca o ponto de partida.
            PdhCollectQueryData(query);
            Some(Self { query, counter, busy, buf: Vec::new(), percent: Vec::new(), utility: Vec::new(), idle, cstates: [0.0; 3] })
        }
    }

    /// Coleta e preenche `percent`, `utility` e `cstates`. `false` se a coleta falhou.
    fn read(&mut self) -> bool {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return false;
            }
            for (value, counter) in self.cstates.iter_mut().zip(self.idle) {
                let mut result = windows::Win32::System::Performance::PDH_FMT_COUNTERVALUE::default();
                *value = match counter {
                    Some(counter)
                        if windows::Win32::System::Performance::PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut result) == 0
                            && (result.CStatus == PDH_CSTATUS_VALID_DATA || result.CStatus == PDH_CSTATUS_NEW_DATA) =>
                    {
                        result.Anonymous.doubleValue as f32
                    }
                    _ => 0.0,
                };
            }
        }
        self.percent = self.counter.map(|counter| self.each(counter)).unwrap_or_default();
        self.utility = self.busy.map(|counter| self.each(counter)).unwrap_or_default();
        true
    }

    /// O valor de cada processador, em ordem; vazio se ainda não há.
    fn each(&mut self, counter: PDH_HCOUNTER) -> Vec<(u32, u32, f32)> {
        /// Sem isto o PDH corta em 100 os valores, e o turbo sumiria.
        const PDH_FMT_NOCAP100: u32 = 0x8000;
        let format = PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100);
        let mut found = Vec::new();
        unsafe {
            let (mut bytes, mut count) = (0u32, 0u32);
            if PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, None) != PDH_MORE_DATA {
                return found;
            }
            // Os itens e os nomes das instâncias vêm juntos, no mesmo buffer.
            self.buf.resize((bytes as usize).div_ceil(8), 0);
            bytes = (self.buf.len() * 8) as u32;
            let items = self.buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, Some(items)) != 0 {
                return found;
            }
            for item in std::slice::from_raw_parts(items, count as usize) {
                let status = item.FmtValue.CStatus;
                if status != PDH_CSTATUS_VALID_DATA && status != PDH_CSTATUS_NEW_DATA {
                    continue;
                }
                // Instâncias são "grupo,número"; os totais ("_Total") ficam de fora.
                if let Some((group, number)) = parse_instance(item.szName.0) {
                    found.push((group, number, item.FmtValue.Anonymous.doubleValue as f32));
                }
            }
        }
        found.sort_unstable_by_key(|&(group, number, _)| (group, number));
        found
    }
}

// SAFETY: os identificadores do PDH não pertencem a uma thread; o contador é
// criado numa e depois usado só pela thread principal, nunca pelas duas.
unsafe impl Send for SpeedCounter {}

impl Drop for SpeedCounter {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// Lê "grupo,número" de uma string UTF-16 terminada em zero.
///
/// # Safety
/// `name` precisa apontar para uma string terminada em zero (ou ser nulo).
unsafe fn parse_instance(name: *const u16) -> Option<(u32, u32)> {
    if name.is_null() {
        return None;
    }
    let (mut parts, mut index, mut digits) = ([0u32; 2], 0, 0);
    let mut p = name;
    loop {
        let c = unsafe { *p } as u32;
        match c {
            0 => break,
            0x30..=0x39 => {
                parts[index] = parts[index].checked_mul(10)?.checked_add(c - 0x30)?;
                digits += 1;
            }
            0x2C if index == 0 && digits > 0 => {
                index = 1;
                digits = 0;
            }
            _ => return None,
        }
        p = unsafe { p.add(1) };
    }
    (index == 1 && digits > 0).then_some((parts[0], parts[1]))
}

/// `ProcessorInformation`, para `CallNtPowerInformation`.
const PROCESSOR_INFORMATION: i32 = 11;

/// `PROCESSOR_POWER_INFORMATION`, uma por processador lógico.
#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buffer: *mut c_void, length: u32, return_length: *mut u32) -> i32;
}

#[link(name = "powrprof")]
unsafe extern "system" {
    fn CallNtPowerInformation(level: i32, input: *const c_void, input_len: u32, output: *mut c_void, output_len: u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_periodos_do_historico() {
        let mut history = History::new();
        assert!(history.trace(60).values.iter().all(|v| v.is_nan()));
        for i in 0..24 {
            history.push(i as f32);
        }
        let near = history.trace(60);
        assert_eq!((near.values.len(), near.values[59], near.values[36], near.every), (60, 23.0, 0.0, 1));
        assert!(near.values[35].is_nan() && near.peaks.is_none());
        // Na última hora cada ponto junta doze leituras: a média e a maior.
        let hour = history.trace(PERIODS[3]);
        assert_eq!((hour.values.len(), hour.every, hour.max()), (LONG_POINTS, 12, 23.0));
        assert_eq!((hour.values[298], hour.values[299]), (5.5, 17.5));
        assert!(hour.values[297].is_nan());
        assert_eq!(history.trace(PERIODS[4]).values[299], 11.5);
        // O computador dormiu trinta leituras: o tempo dele fica em branco.
        GAP.set(30);
        history.push(7.0);
        GAP.set(0);
        let near = history.trace(60);
        assert_eq!((near.values[59], near.values[28], history.tail(2).next(), history.last()), (7.0, 23.0, Some(0.0), Some(7.0)));
        assert!(near.values[29..59].iter().all(|v| v.is_nan()));
        assert_eq!([missed(1.1, 1.0), missed(4.0, 0.5), missed(8.0, 2.0), missed(61.0, 1.0)], [0, 0, 0, 60]);
    }

    #[test]
    fn thread_parada_ha_quanto() {
        // Tiques de 15,625 ms: 6400 deles são 100 segundos.
        assert_eq!(stopped(6_336, 100_000, 156_250, 90_000), Some(1000));
        // Um tique adiantado é "acaba de parar"; mais que a vida da thread não é este campo.
        assert_eq!((stopped(6_401, 100_000, 156_250, 90_000), stopped(64, 100_000, 156_250, 50_000)), (Some(0), None));
        // O contador do Windows é de 32 bits e dá a volta.
        let up = (u32::MAX as u64 + 65) * 156_250 / 10_000;
        assert_eq!(stopped(1, up, 156_250, 90_000).map(|ms| ms / 100), Some(9));
    }

    #[test]
    fn instancia_de_motor() {
        let i = parse_gpu_instance("pid_1234_luid_0x00000000_0x0000C3F2_phys_0_eng_3_engtype_VideoDecode");
        assert_eq!(i.pid, Some(1234));
        assert_eq!(i.luid, Some(0xC3F2));
        assert_eq!((i.phys, i.engine), (0, Some(3)));
        assert_eq!(i.kind, "VideoDecode");
    }

    #[test]
    fn instancia_de_memoria_da_placa() {
        let i = parse_gpu_instance("luid_0x00000001_0x0000A0B0_phys_1");
        assert_eq!((i.pid, i.luid, i.phys, i.engine), (None, Some(0x1_0000_A0B0), 1, None));
        assert!(i.kind.is_empty());
    }

    #[test]
    fn tipo_com_sublinhado_e_vazio() {
        assert_eq!(parse_gpu_instance("pid_1_luid_0x0_0x1_phys_0_eng_0_engtype_Video_Codec").kind, "Video_Codec");
        assert_eq!(parse_gpu_instance("pid_1_luid_0x0_0x1_phys_0_eng_0_engtype_").kind, "");
    }

    #[test]
    fn enderecos_para_escolher() {
        let list = |items: &[&str]| items.iter().map(|text| text.to_string()).collect::<Vec<_>>();
        let (owners, addresses) = (list(&["Ethernet", "Wi-Fi"]), list(&["10.0.0.2", "192.168.0.7"]));
        let now = |wanted: &str| {
            let choices = address_choices(&owners, &addresses, wanted);
            assert_eq!(choices.iter().filter(|(.., now)| *now).count(), 1, "{wanted}");
            choices.iter().position(|(.., now)| *now).zip(Some(choices.len()))
        };
        assert_eq!(now(""), Some((0, 3)));
        assert_eq!(now("Ethernet|10.0.0.2"), Some((1, 3)));
        // A rede deu outro número à placa escolhida.
        assert_eq!(now("Wi-Fi|192.168.0.9"), Some((2, 3)));
        // A placa sumiu: continua na lista.
        assert_eq!(now("VPN|10.8.0.1"), Some((3, 4)));
    }
}
