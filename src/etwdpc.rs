//! Quanto tempo cada driver toma dos processadores nas interrupções e nas rotinas que elas
//! deixam para depois (DPC): é isso que faz o som estalar e o mouse engasgar, e o Windows não
//! soma por driver. A conta sai de uma sessão de rastreamento do núcleo, só como administrador,
//! do Windows 8 em diante, e só enquanto a página dos drivers mostra as colunas.
//!
//! Eventos da classe PerfInfo {ce1dbfb4-137e-4da6-87b0-3f59aa102cbc}: 66, 68 e 69 (DPC) e 67
//! (interrupção). A carga começa pelo instante em que a rotina entrou e pelo endereço dela; o
//! instante do próprio evento é o da saída. Os dois no relógio preciso, sem conversão.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_FLAG_DPC, EVENT_TRACE_FLAG_INTERRUPT, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE,
    EVENT_TRACE_SYSTEM_LOGGER_MODE, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_RAW_TIMESTAMP, PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE, ProcessTrace, StartTraceW, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::System::Performance::QueryPerformanceFrequency;
use windows::core::{GUID, PCWSTR, PWSTR, w};

const SESSION: PCWSTR = w!("ExploreYourSystemDpc");
/// Uma sessão de sistema particular precisa do número dela.
const SESSION_ID: GUID = GUID::from_u128(0x8f0d2c63_51b7_4e0a_a9d4_76c1e25b903f);
const PERF_INFO: GUID = GUID::from_u128(0xce1dbfb4_137e_4da6_87b0_3f59aa102cbc);
const INTERRUPT: u8 = 67;
const NO_TRACE: u64 = u64::MAX;
/// Sem ninguém olhando, a sessão ainda dura isto.
const LINGER: Duration = Duration::from_secs(8);
const RETRY: Duration = Duration::from_secs(60);
/// A conta de cada linha é a deste tempo para cá.
const WINDOW: Duration = Duration::from_secs(2);
/// Nenhuma rotina destas dura tanto: acima disso, os dois instantes não são do mesmo relógio.
const ABSURD: u64 = 5_000_000;

/// O que uma rotina gastou: quantas vezes, os microssegundos somados e a vez mais demorada.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Cost {
    pub times: u64,
    pub micros: u64,
    pub longest: u64,
}

impl Cost {
    fn add(&mut self, other: Cost) {
        self.times += other.times;
        self.micros += other.micros;
        self.longest = self.longest.max(other.longest);
    }
}

/// O que um driver gastou na última janela de tempo.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Pace {
    /// Por cento de todos os processadores.
    pub share: f64,
    pub per_second: f64,
    /// A rotina mais demorada desde que se começou a olhar, em microssegundos.
    pub longest: u64,
}

#[derive(Default)]
struct Keeper {
    session: Option<CONTROLTRACE_HANDLE>,
    wanted: Option<Instant>,
    failed: Option<(Instant, String)>,
}

/// As rotinas, pelo endereço, desde a última conta; e o resultado dela, por driver.
#[derive(Default)]
struct Tally {
    routines: HashMap<u64, Cost>,
    since: Option<Instant>,
    paces: HashMap<String, Pace>,
    longest: HashMap<String, u64>,
}

static KEEPER: Mutex<Keeper> = Mutex::new(Keeper { session: None, wanted: None, failed: None });
static TALLY: Mutex<Option<Tally>> = Mutex::new(None);
static TRACE: AtomicU64 = AtomicU64::new(NO_TRACE);
static RUNNING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
/// Quantas vezes por segundo o relógio preciso anda.
static CLOCK: AtomicU64 = AtomicU64::new(0);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[repr(C)]
struct Properties {
    props: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

fn properties() -> Properties {
    let mut out = Properties { props: EVENT_TRACE_PROPERTIES::default(), name: [0; 64] };
    let props = &mut out.props;
    props.Wnode.BufferSize = size_of::<Properties>() as u32;
    props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props.Wnode.ClientContext = 1;
    props.Wnode.Guid = SESSION_ID;
    props.BufferSize = 64;
    props.MinimumBuffers = 8;
    props.MaximumBuffers = 64;
    props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
    props.EnableFlags = EVENT_TRACE_FLAG_DPC | EVENT_TRACE_FLAG_INTERRUPT;
    props.FlushTimer = 1;
    props.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    out
}

/// O endereço da rotina e quanto ela demorou, em microssegundos.
fn routine(data: &[u8], left: i64, clock: u64, pointer: usize) -> Option<(u64, u64)> {
    let entered = i64::from_le_bytes(data.get(..8)?.try_into().ok()?);
    let mut address = [0u8; 8];
    address[..pointer].copy_from_slice(data.get(8..8 + pointer)?);
    let ticks = u64::try_from(left.checked_sub(entered)?).ok()?;
    let micros = (ticks as u128 * 1_000_000 / clock.max(1) as u128) as u64;
    let address = u64::from_le_bytes(address);
    (address != 0 && micros < ABSURD).then_some((address, micros))
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    // SAFETY: o registro e a carga valem durante o callback.
    let record = unsafe { &*record };
    let header = &record.EventHeader;
    if header.ProviderId != PERF_INFO || !matches!(header.EventDescriptor.Opcode, 66 | INTERRUPT | 68 | 69) || record.UserData.is_null() {
        return;
    }
    let data = unsafe { std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize) };
    // O ponteiro é do tamanho dos do núcleo.
    let pointer = if crate::compat::windows_64() { 8 } else { 4 };
    if let Some((address, micros)) = routine(data, header.TimeStamp, CLOCK.load(Ordering::Relaxed), pointer) {
        note(address, micros);
    }
}

fn note(address: u64, micros: u64) {
    let mut tally = lock(&TALLY);
    let routines = &mut tally.get_or_insert_default().routines;
    // São umas centenas; mais que isto, algo está errado.
    if routines.len() < 1 << 16 || routines.contains_key(&address) {
        routines.entry(address).or_default().add(Cost { times: 1, micros, longest: micros });
    }
}

fn reason(code: WIN32_ERROR) -> String {
    match code {
        ERROR_ACCESS_DENIED => "precisa de administrador".to_string(),
        code => format!("StartTraceW devolveu o erro {}", code.0),
    }
}

fn end(control: CONTROLTRACE_HANDLE, name: PCWSTR) {
    let mut buffer = properties();
    let _ = unsafe { ControlTraceW(control, name, &mut buffer.props, EVENT_TRACE_CONTROL_STOP) };
}

fn begin() -> Result<CONTROLTRACE_HANDLE, String> {
    if crate::compat::version() < (6, 2) {
        return Err("só do Windows 8 em diante".to_string());
    }
    let mut clock = 0;
    let _ = unsafe { QueryPerformanceFrequency(&mut clock) };
    CLOCK.store(clock as u64, Ordering::SeqCst);
    let mut control = CONTROLTRACE_HANDLE::default();
    let mut start = || unsafe { StartTraceW(&mut control, SESSION, &mut properties().props) };
    let mut status = start();
    if status == ERROR_ALREADY_EXISTS {
        // A que ficou de uma vez em que o programa não fechou direito.
        end(CONTROLTRACE_HANDLE::default(), SESSION);
        status = start();
    }
    if status != ERROR_SUCCESS {
        return Err(reason(status));
    }
    let mut file = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(SESSION.as_ptr() as *mut u16), ..Default::default() };
    file.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
    file.Anonymous2.EventRecordCallback = Some(on_event);
    let trace = unsafe { OpenTraceW(&mut file) }.Value;
    // Inválido: todos os bits ligados, ou só os 32 de baixo num programa de 32 bits.
    if trace == NO_TRACE || trace == 0xFFFF_FFFF {
        end(control, PCWSTR::null());
        return Err("não informado".to_string());
    }
    *lock(&TALLY) = None;
    TRACE.store(trace, Ordering::SeqCst);
    RUNNING.store(true, Ordering::SeqCst);
    std::thread::spawn(move || {
        let _ = unsafe { ProcessTrace(&[PROCESSTRACE_HANDLE { Value: trace }], None, None) };
        close(trace);
        RUNNING.store(false, Ordering::SeqCst);
    });
    Ok(control)
}

/// Fecha a leitura uma vez só, venha de quem vier.
fn close(trace: u64) {
    if TRACE.compare_exchange(trace, NO_TRACE, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        let _ = unsafe { CloseTrace(PROCESSTRACE_HANDLE { Value: trace }) };
    }
}

/// Encerra a sessão: ao sair do programa ela não se encerra sozinha.
pub fn stop() {
    let session = lock(&KEEPER).session.take();
    if let Some(session) = session {
        end(session, PCWSTR::null());
        let trace = TRACE.load(Ordering::SeqCst);
        if trace != NO_TRACE {
            close(trace);
        }
        *lock(&TALLY) = None;
    }
}

/// Alguém olha as colunas neste momento.
pub fn show() {
    lock(&KEEPER).wanted = Some(Instant::now());
}

/// O que a instância de teste faz: nada, a não ser que lhe peçam ("sim" inventa os números).
fn asked() -> Option<String> {
    crate::window::OFFSCREEN.load(Ordering::Relaxed).then(|| std::env::var("EXPLOREYOURSYSTEM_ETW").unwrap_or_default())
}

/// A cada tique: liga quando alguém olha e desliga quando ninguém olha mais. Ligar e desligar
/// demoram um pouco, e por isso vão para outra thread.
pub fn keep() {
    let mut keeper = lock(&KEEPER);
    let want = keeper.wanted.is_some_and(|at| at.elapsed() < LINGER);
    let alive = keeper.session.is_some() && RUNNING.load(Ordering::SeqCst);
    if want == alive || (want && keeper.failed.as_ref().is_some_and(|(at, _)| at.elapsed() < RETRY)) {
        return;
    }
    // A instância de teste não derruba a sessão da de verdade.
    if want && asked().is_some_and(|asked| asked.is_empty() || asked == "sim") {
        keeper.failed = Some((Instant::now(), "desligado na instância de teste".to_string()));
        return;
    }
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    drop(keeper);
    std::thread::spawn(move || {
        stop();
        if want {
            let session = begin();
            let mut keeper = lock(&KEEPER);
            (keeper.session, keeper.failed) = match session {
                Ok(control) => (Some(control), None),
                Err(why) => (None, Some((Instant::now(), why))),
            };
        }
        BUSY.store(false, Ordering::SeqCst);
    });
}

/// Por que não há números; vazio se há, ou se ainda não se tentou.
pub fn trouble() -> String {
    let keeper = lock(&KEEPER);
    if keeper.session.is_some() { String::new() } else { keeper.failed.as_ref().map_or(String::new(), |(_, why)| why.clone()) }
}

/// Reparte as rotinas pelos drivers em que elas estão: o começo, o fim e a linha de cada um.
fn shared(routines: &HashMap<u64, Cost>, places: &[(u64, u64, String)]) -> HashMap<String, Cost> {
    let mut out: HashMap<String, Cost> = HashMap::new();
    for (address, cost) in routines {
        let after = places.partition_point(|(start, ..)| start <= address);
        if let Some((_, _, key)) = after.checked_sub(1).map(|at| &places[at]).filter(|(_, end, _)| address < end) {
            out.entry(key.clone()).or_default().add(*cost);
        }
    }
    out
}

/// O que cada driver gastou, pela chave da linha dele. `places`: onde cada um está na memória,
/// em ordem. `None`: ainda não há números.
pub fn paces(places: &[(u64, u64, String)]) -> Option<HashMap<String, Pace>> {
    if asked().is_some_and(|asked| asked == "sim") {
        let invented = |at: usize| Pace { share: 0.37 / (at + 1) as f64, per_second: 1250.0 / (at + 1) as f64, longest: 180 / (at as u64 + 1) };
        return Some(places.iter().enumerate().filter(|(at, _)| at % 3 == 0).map(|(at, (.., key))| (key.clone(), invented(at))).collect());
    }
    if !RUNNING.load(Ordering::SeqCst) {
        return None;
    }
    let mut tally = lock(&TALLY);
    let tally = tally.get_or_insert_default();
    let since = *tally.since.get_or_insert_with(Instant::now);
    let elapsed = since.elapsed();
    if elapsed >= WINDOW {
        let found = shared(&std::mem::take(&mut tally.routines), places);
        tally.since = Some(Instant::now());
        let cpus = std::thread::available_parallelism().map_or(1, usize::from) as f64;
        for (key, cost) in &found {
            let longest = tally.longest.entry(key.clone()).or_default();
            *longest = cost.longest.max(*longest);
        }
        let seconds = elapsed.as_secs_f64();
        tally.paces = tally.longest.iter().map(|(key, longest)| {
            let cost = found.get(key).copied().unwrap_or_default();
            (key.clone(), Pace { share: cost.micros as f64 / 1e4 / seconds / cpus, per_second: cost.times as f64 / seconds, longest: *longest })
        }).collect();
    }
    (!tally.paces.is_empty()).then(|| tally.paces.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uma_rotina() {
        let mut data = 1_000_000i64.to_le_bytes().to_vec();
        data.extend(0xFFFF_F800_1234_5678u64.to_le_bytes());
        // Um relógio de 10 MHz: 2.500 passos são 250 microssegundos.
        assert_eq!(routine(&data, 1_002_500, 10_000_000, 8), Some((0xFFFF_F800_1234_5678, 250)));
        assert_eq!(routine(&data, 1_002_500, 10_000_000, 4), Some((0x1234_5678, 250)));
        // Saiu antes de entrar, demorou horas ou veio cortada: não conta.
        assert_eq!((routine(&data, 999_999, 10_000_000, 8), routine(&data, i64::MAX, 10_000_000, 8), routine(&data[..12], 1_002_500, 10_000_000, 8)), (None, None, None));
    }

    #[test]
    fn de_que_driver_e() {
        let places = [(0x1000, 0x2000, "a".to_string()), (0x5000, 0x6000, "b".to_string())];
        let cost = |micros| Cost { times: 1, micros, longest: micros };
        let routines = HashMap::from([(0x1000, cost(5)), (0x1FFF, cost(9)), (0x2000, cost(1)), (0x5500, cost(3)), (0x10, cost(1))]);
        let found = shared(&routines, &places);
        assert_eq!((found.len(), found["a"], found["b"]), (2, Cost { times: 2, micros: 14, longest: 9 }, cost(3)));
        assert!(shared(&routines, &[]).is_empty());
    }
}
