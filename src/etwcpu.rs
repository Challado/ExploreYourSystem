//! Em qual processador cada thread roda, lido das trocas de contexto do
//! kernel por uma sessão ETW de sistema em tempo real.
//!
//! O Windows não diz a um programa comum em que processador uma thread de
//! outro processo está: o agendador só conta isso por rastreamento. A sessão
//! ("ExploreYourSystemCpu") é de sistema (`EVENT_TRACE_SYSTEM_LOGGER_MODE`, do
//! Windows 8 em diante: até seis sessões particulares além das duas do
//! sistema) e pede só `EVENT_TRACE_FLAG_CSWITCH`. Exige administrador.
//!
//! Evento lido: classe Thread {3d6fa8d1-fe05-11d0-9dda-00c04fd7ba7c}, tipo 36
//! (CSwitch). A carga começa por `NewThreadId u32 | OldThreadId u32`; o
//! processador em que a troca aconteceu vem no cabeçalho do evento
//! (`BufferContext`).
//!
//! É muito evento (dezenas de milhares por segundo numa máquina ocupada), por
//! isso a sessão só existe enquanto alguém pede o dado: `want()` a liga e
//! `tick()` a desliga quando ninguém pede há algum tempo.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_NO_SYSTEM_RESOURCES, ERROR_SUCCESS, GetLastError, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_HEADER_FLAG_PROCESSOR_INDEX, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_FLAG_CSWITCH,
    EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EVENT_TRACE_SYSTEM_LOGGER_MODE, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE, ProcessTrace, StartTraceW, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::core::{GUID, PCWSTR, PWSTR, w};

const SESSION_NAME: PCWSTR = w!("ExploreYourSystemCpu");
/// Identificador da sessão (uma sessão de sistema particular precisa do seu).
const SESSION_GUID: GUID = GUID::from_u128(0x5c1f0b7e_8a43_4d2b_9e61_3b7a2f04c9d5);
/// Classe dos eventos de thread do kernel.
const THREAD_CLASS: GUID = GUID::from_u128(0x3d6fa8d1_fe05_11d0_9dda_00c04fd7ba7c);
/// Tipo do evento de troca de contexto.
const CSWITCH: u8 = 36;

const BUFFER_KB: u32 = 64;
const MIN_BUFFERS: u32 = 16;
const MAX_BUFFERS: u32 = 96;
const FLUSH_SECONDS: u32 = 1;
const JOIN_TIMEOUT: Duration = Duration::from_millis(2000);
const NO_TRACE: u64 = u64::MAX;
const NAME_ROOM: usize = 512;
/// Sem pedidos por este tempo, a sessão é desligada.
const IDLE_MS: u64 = 15_000;
/// Depois de uma falha, só tenta de novo passado este tempo.
const RETRY_MS: u64 = 60_000;
/// Processadores acompanhados (o que couber numa máscara de 64 bits aparece
/// nas listas; "em qual está agora" vale para todos estes).
const CPUS: usize = 256;

#[repr(C)]
struct Properties {
    props: EVENT_TRACE_PROPERTIES,
    name: [u16; NAME_ROOM],
}

struct Session {
    generation: u64,
    control: CONTROLTRACE_HANDLE,
    trace: std::sync::Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

/// O que se sabe de uma thread.
#[derive(Clone, Copy, Default)]
struct Seen {
    /// Processador em que entrou pela última vez, e quando (relógio do evento).
    cpu: u16,
    at: i64,
    /// Processadores em que rodou no intervalo em curso e no anterior.
    now: u64,
    before: u64,
    /// Intervalo em que foi vista pela última vez (para a limpeza).
    turn: u32,
}

/// Onde as threads de um processo estão.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// Processador em que alguma thread entrou mais recentemente.
    pub last: Option<u16>,
    /// Processadores com thread do processo rodando neste instante.
    pub running: u64,
    /// Processadores usados no último intervalo.
    pub recent: u64,
}

static CONTROL: Mutex<Option<Session>> = Mutex::new(None);
/// Geração da sessão em uso (0 = nenhuma); eventos de outra são descartados.
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
static EVENTS: AtomicU64 = AtomicU64::new(0);
/// Quando o dado foi pedido pela última vez e quando falhou (GetTickCount64; 0 = nunca).
static WANTED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static TURN: AtomicU32 = AtomicU32::new(1);
static ERROR: Mutex<String> = Mutex::new(String::new());
/// A thread que ocupa cada processador agora (0 = ocioso).
static ON_CPU: [AtomicU32; CPUS] = [const { AtomicU32::new(0) }; CPUS];
static THREADS: LazyLock<Mutex<HashMap<u32, Seen>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn describe(api: &str, code: WIN32_ERROR) -> String {
    let reason = match code {
        ERROR_ACCESS_DENIED => "precisa de administrador".to_string(),
        ERROR_NO_SYSTEM_RESOURCES => "sessões de rastreamento do kernel esgotadas".to_string(),
        _ => format!("{api} devolveu o erro {}", code.0),
    };
    reason
}

fn properties() -> Properties {
    let mut buffer = Properties { props: EVENT_TRACE_PROPERTIES::default(), name: [0; NAME_ROOM] };
    let props = &mut buffer.props;
    props.Wnode.BufferSize = size_of::<Properties>() as u32;
    props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props.Wnode.ClientContext = 1; // relógio: QueryPerformanceCounter
    props.Wnode.Guid = SESSION_GUID;
    props.BufferSize = BUFFER_KB;
    props.MinimumBuffers = MIN_BUFFERS;
    props.MaximumBuffers = MAX_BUFFERS;
    props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
    props.EnableFlags = EVENT_TRACE_FLAG_CSWITCH;
    props.FlushTimer = FLUSH_SECONDS;
    props.LogFileNameOffset = 0; // sem arquivo
    props.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    buffer
}

fn stop_by_handle(control: CONTROLTRACE_HANDLE) -> WIN32_ERROR {
    let mut buffer = properties();
    unsafe { ControlTraceW(control, PCWSTR::null(), &mut buffer.props, EVENT_TRACE_CONTROL_STOP) }
}

fn stop_by_name() -> WIN32_ERROR {
    let mut buffer = properties();
    unsafe { ControlTraceW(CONTROLTRACE_HANDLE::default(), SESSION_NAME, &mut buffer.props, EVENT_TRACE_CONTROL_STOP) }
}

/// Cria a sessão; se sobrou uma de uma execução que morreu, encerra-a e tenta de novo.
fn start_session() -> Result<CONTROLTRACE_HANDLE, String> {
    let mut last = ERROR_SUCCESS;
    for attempt in 0..2 {
        let mut buffer = properties();
        let mut control = CONTROLTRACE_HANDLE::default();
        last = unsafe { StartTraceW(&mut control, SESSION_NAME, &mut buffer.props) };
        if last == ERROR_SUCCESS {
            return Ok(control);
        }
        if last != ERROR_ALREADY_EXISTS || attempt > 0 {
            break;
        }
        let stopped = stop_by_name();
        if stopped != ERROR_SUCCESS {
            return Err(describe("ControlTraceW", stopped));
        }
    }
    Err(describe("StartTraceW", last))
}

fn open_trace(generation: u64) -> Result<PROCESSTRACE_HANDLE, String> {
    let mut logfile = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(SESSION_NAME.as_ptr() as *mut u16), Context: generation as usize as *mut c_void, ..Default::default() };
    logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.Anonymous2.EventRecordCallback = Some(on_event);
    let handle = unsafe { OpenTraceW(&mut logfile) };
    if handle.Value == NO_TRACE || handle.Value == 0xFFFF_FFFF {
        return Err(describe("OpenTraceW", unsafe { GetLastError() }));
    }
    Ok(handle)
}

/// Fecha o lado consumidor uma única vez (quem troca o valor é quem fecha).
fn close_trace(trace: &AtomicU64) {
    let value = trace.swap(NO_TRACE, Ordering::SeqCst);
    if value != NO_TRACE {
        unsafe {
            let _ = CloseTrace(PROCESSTRACE_HANDLE { Value: value });
        }
    }
}

/// Corpo da thread consumidora: fica em `ProcessTrace` até a sessão acabar.
fn consume(generation: u64, control: CONTROLTRACE_HANDLE, trace: std::sync::Arc<AtomicU64>) {
    let value = trace.load(Ordering::SeqCst);
    let status = if value == NO_TRACE { ERROR_SUCCESS } else { unsafe { ProcessTrace(&[PROCESSTRACE_HANDLE { Value: value }], None, None) } };
    close_trace(&trace);
    // Acabou sem ninguém pedir: se foi falha de leitura, a sessão ainda é nossa.
    let unrequested = ACTIVE.compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok();
    if unrequested && status != ERROR_SUCCESS {
        let _ = stop_by_handle(control);
    }
}

fn shutdown(mut session: Session) {
    // Só para a sessão se ela ainda é a nossa (o identificador pode ter sido reaproveitado).
    if ACTIVE.compare_exchange(session.generation, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        let _ = stop_by_handle(session.control);
    }
    close_trace(&session.trace);
    if let Some(thread) = session.thread.take() {
        let deadline = Instant::now() + JOIN_TIMEOUT;
        while !thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
    for slot in &ON_CPU {
        slot.store(0, Ordering::Relaxed);
    }
    lock(&THREADS).clear();
}

/// Uma troca de contexto: `thread` passou a ocupar `cpu` no instante `at`.
fn note(cpu: usize, thread: u32, at: i64) {
    if cpu >= CPUS {
        return;
    }
    ON_CPU[cpu].store(thread, Ordering::Relaxed);
    // A thread 0 é a ociosa: o processador ficou livre.
    if thread == 0 {
        return;
    }
    let turn = TURN.load(Ordering::Relaxed);
    let mut threads = lock(&THREADS);
    let seen = threads.entry(thread).or_default();
    seen.cpu = cpu as u16;
    seen.at = at;
    seen.turn = turn;
    if cpu < 64 {
        seen.now |= 1 << cpu;
    }
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let record = unsafe { &*record };
    let generation = record.UserContext as usize as u64;
    if generation == 0 || generation != ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let header = &record.EventHeader;
    if header.EventDescriptor.Opcode != CSWITCH || header.ProviderId != THREAD_CLASS {
        return;
    }
    if record.UserData.is_null() || record.UserDataLength < 8 {
        return;
    }
    EVENTS.fetch_add(1, Ordering::Relaxed);
    let thread = unsafe { std::ptr::read_unaligned(record.UserData as *const u32) };
    // O processador vem no cabeçalho, em 8 ou 16 bits conforme a sessão.
    let cpu = unsafe {
        if header.Flags as u32 & EVENT_HEADER_FLAG_PROCESSOR_INDEX != 0 {
            record.BufferContext.Anonymous.ProcessorIndex as usize
        } else {
            record.BufferContext.Anonymous.Anonymous.ProcessorNumber as usize
        }
    };
    note(cpu, thread, header.TimeStamp);
}

fn start() -> Result<(), String> {
    let mut slot = lock(&CONTROL);
    if let Some(session) = slot.as_ref() {
        if ACTIVE.load(Ordering::SeqCst) == session.generation {
            return Ok(());
        }
    }
    // A sessão anterior acabou sozinha: recolhe o que sobrou dela.
    if let Some(old) = slot.take() {
        shutdown(old);
    }
    let control = start_session()?;
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
    EVENTS.store(0, Ordering::SeqCst);
    let trace = match open_trace(generation) {
        Ok(trace) => std::sync::Arc::new(AtomicU64::new(trace.Value)),
        Err(error) => {
            let _ = stop_by_handle(control);
            return Err(error);
        }
    };
    // Ligado antes de a thread existir: o callback só roda dentro do ProcessTrace.
    ACTIVE.store(generation, Ordering::SeqCst);
    let for_thread = std::sync::Arc::clone(&trace);
    match std::thread::Builder::new().name("etwcpu".into()).spawn(move || consume(generation, control, for_thread)) {
        Ok(thread) => {
            *slot = Some(Session { generation, control, trace, thread: Some(thread) });
            Ok(())
        }
        Err(error) => {
            ACTIVE.store(0, Ordering::SeqCst);
            close_trace(&trace);
            let _ = stop_by_handle(control);
            Err(format!("falha ao criar a thread de leitura ({error})"))
        }
    }
}

/// Encerra a sessão (ao sair do programa, ou quando ninguém mais pede o dado).
pub fn stop() {
    let mut slot = lock(&CONTROL);
    if let Some(session) = slot.take() {
        shutdown(session);
    }
}

pub fn running() -> bool {
    ACTIVE.load(Ordering::SeqCst) != 0
}

/// Pede o dado: liga a sessão se for preciso e a mantém ligada por mais um
/// tempo. Barato de chamar a cada leitura.
pub fn want() {
    let now = unsafe { GetTickCount64() }.max(1);
    WANTED.store(now, Ordering::Relaxed);
    if running() {
        return;
    }
    let failed = FAILED.load(Ordering::Relaxed);
    if failed != 0 && now.saturating_sub(failed) < RETRY_MS {
        return;
    }
    // A instância de teste só rastreia a pedido, para não disputar a sessão
    // com a instância de verdade; com "sim", inventa as trocas de contexto.
    let offscreen = crate::window::OFFSCREEN.load(Ordering::Relaxed);
    let asked = std::env::var("EXPLOREYOURSYSTEM_ETWCPU").unwrap_or_default();
    let result = if offscreen && asked == "sim" {
        simulate();
        Ok(())
    } else if offscreen && asked.is_empty() {
        Err("desligado na instância de teste".to_string())
    } else {
        start()
    };
    FAILED.store(if result.is_err() { now } else { 0 }, Ordering::Relaxed);
    *lock(&ERROR) = result.err().unwrap_or_default();
}

/// A cada atualização do programa: fecha o intervalo das máscaras, esquece
/// as threads que sumiram e desliga a sessão que ninguém usa mais.
pub fn tick() {
    if !running() {
        return;
    }
    let wanted = WANTED.load(Ordering::Relaxed);
    if unsafe { GetTickCount64() }.saturating_sub(wanted) > IDLE_MS {
        // A simulação não tem sessão: basta desmarcar.
        let _ = ACTIVE.compare_exchange(SIMULATED, 0, Ordering::SeqCst, Ordering::SeqCst);
        return stop();
    }
    let turn = TURN.fetch_add(1, Ordering::Relaxed) + 1;
    let mut threads = lock(&THREADS);
    for seen in threads.values_mut() {
        seen.before = seen.now;
        seen.now = 0;
    }
    // De tempos em tempos sai quem não roda há muito (thread que terminou).
    if turn % 64 == 0 && threads.len() > 4096 {
        threads.retain(|_, seen| turn.wrapping_sub(seen.turn) < 600);
    }
}

/// O estado, em uma frase, para quem mostra o dado.
pub fn state() -> String {
    if running() {
        return format!("rastreando ({} trocas de contexto)", crate::perf::thousands(EVENTS.load(Ordering::Relaxed)));
    }
    let error = lock(&ERROR);
    if error.is_empty() { "rastreamento desligado".to_string() } else { format!("sem rastreamento ({error})") }
}

/// O último processador em que a thread entrou, e se ela o ocupa agora.
pub fn thread(thread: u32) -> Option<(u16, bool)> {
    let seen = *lock(&THREADS).get(&thread)?;
    Some((seen.cpu, ON_CPU[seen.cpu as usize].load(Ordering::Relaxed) == thread))
}

/// Onde estão as threads dadas (as de um processo).
pub fn process(threads: &[u32]) -> Usage {
    let mut usage = Usage::default();
    let mut latest = i64::MIN;
    let map = lock(&THREADS);
    for thread in threads {
        let Some(seen) = map.get(thread) else { continue };
        usage.recent |= seen.now | seen.before;
        if seen.at > latest {
            latest = seen.at;
            usage.last = Some(seen.cpu);
        }
        if seen.cpu < 64 && ON_CPU[seen.cpu as usize].load(Ordering::Relaxed) == *thread {
            usage.running |= 1 << seen.cpu;
        }
    }
    usage
}

/// "3, 7" quando há thread rodando agora; "(5)" quando o processo está
/// parado e rodou por último no 5; "" sem dado.
pub fn text(usage: &Usage) -> String {
    match (usage.running, usage.last) {
        (0, Some(cpu)) => format!("({cpu})"),
        (0, None) => String::new(),
        (mask, _) => crate::actions::cpu_list(mask),
    }
}

/// Geração que marca a simulação (nenhuma sessão de verdade a usa).
const SIMULATED: u64 = u64::MAX;

/// Só para a instância de teste: sem sessão do kernel, faz cada thread do
/// sistema "rodar" num processador que depende do número dela e do tempo, e
/// deixa as de número múltiplo de 64 ocupando o processador.
fn simulate() {
    ACTIVE.store(SIMULATED, Ordering::SeqCst);
    let _ = std::thread::Builder::new().name("etwcpu-sim".into()).spawn(|| {
        let mut step = 0u32;
        while ACTIVE.load(Ordering::SeqCst) == SIMULATED {
            for threads in crate::actions::all_threads().values() {
                for &thread in threads {
                    let cpu = ((thread / 4 + step / 8) % 8) as usize;
                    note(cpu, thread, step as i64);
                    EVENTS.fetch_add(1, Ordering::Relaxed);
                    if thread % 64 != 0 {
                        ON_CPU[cpu].store(0, Ordering::Relaxed);
                    }
                }
            }
            step += 1;
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}
