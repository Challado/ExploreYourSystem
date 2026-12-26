//! Bytes de rede por processo, medidos por uma sessão ETW em tempo real.
//!
//! Provedor: Microsoft-Windows-Kernel-Network {7DD42A49-5329-4832-8DFD-43D979153A88}.
//! A sessão ("ExploreYourSystemNet") é só de tempo real: não grava arquivo nenhum.
//!
//! Recursos necessários da crate `windows` 0.101:
//! `Win32_Foundation`, `Win32_System_Diagnostics_Etw` e `Win32_System_Time`
//! (este último porque `EVENT_TRACE_LOGFILEW` e `OpenTraceW` dependem dele).
//!
//! Permissões: criar a sessão exige administrador ou o grupo "Usuários de log
//! de desempenho", mas habilitar este provedor exige administrador — sem
//! elevação o `EnableTraceEx2` devolve o erro 5 e a sessão recém-criada é
//! encerrada na hora.
//!
//! Só pode haver uma sessão com este nome no sistema: uma segunda instância do
//! programa, ao iniciar, encerra a sessão da primeira (que passa a responder
//! `running() == false`).
//!
//! Eventos contados (todos na versão 0 do manifesto; conferidos com
//! `Get-WinEvent -ListProvider Microsoft-Windows-Kernel-Network` e
//! `wevtutil gp Microsoft-Windows-Kernel-Network /ge /gm:true`):
//!
//! | Id | Evento              | Sentido  |
//! |----|---------------------|----------|
//! | 10 | TCPv4, dados enviados   | enviado  |
//! | 11 | TCPv4, dados recebidos  | recebido |
//! | 26 | TCPv6, dados enviados   | enviado  |
//! | 27 | TCPv6, dados recebidos  | recebido |
//! | 42 | UDPv4, dados enviados   | enviado  |
//! | 43 | UDPv4, dados recebidos  | recebido |
//! | 58 | UDPv6, dados enviados   | enviado  |
//! | 59 | UDPv6, dados recebidos  | recebido |
//!
//! Modelos (ordem e tipo dos campos, sem preenchimento entre eles):
//!
//! ```text
//! 11, 42, 43 (IPv4):  PID u32 | size u32 | daddr u32 | saddr u32 | dport u16 | sport u16
//!                     | seqnum u32 | connid u32                          (28 bytes)
//! 10 (TCPv4 envio):   PID u32 | size u32 | daddr u32 | saddr u32 | dport u16 | sport u16
//!                     | startime u32 | endtime u32 | seqnum u32 | connid u32   (36 bytes)
//! 27, 58, 59 (IPv6):  PID u32 | size u32 | daddr [u8;16] | saddr [u8;16] | dport u16
//!                     | sport u16 | seqnum u32 | connid u32              (52 bytes)
//! 26 (TCPv6 envio):   PID u32 | size u32 | daddr [u8;16] | saddr [u8;16] | dport u16
//!                     | sport u16 | startime u32 | endtime u32 | seqnum u32
//!                     | connid u32                                       (60 bytes)
//! ```
//!
//! Nos oito, `PID` está no deslocamento 0 e `size` no deslocamento 4. `saddr`/`sport` são sempre
//! os daqui e `daddr`/`dport` os do outro lado, no envio e no recebimento; as portas vêm em
//! ordem de rede. O processo medido é o `PID` da carga do evento, não o
//! `EventHeader.ProcessId`: o evento costuma ser registrado em contexto do
//! System ou de DPC.
//!
//! Não entram nos bytes: conexão aberta (12, 15, 28, 31: a mesma dupla de portas recomeça do zero),
//! retransmissão (14, 30: contada à parte, por conexão), desconexão (13, 16, 17, 29, 32, 49) e
//! "TCPCOPY" (18, 34), que repetiria bytes já contados no recebimento.
//!
//! Na mesma sessão entra o cliente DNS do Windows, para saber que programa perguntou que nome:
//! Microsoft-Windows-DNS-Client {1C95126E-7EEA-49A9-A3FE-A378B03DDB4D}, evento 3008 (pergunta
//! terminada): QueryName (texto) | QueryType u32 | QueryOptions u64 | QueryStatus u32 | QueryResults
//! (texto). Quem anota é o próprio programa: o processo é o do cabeçalho.

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_NO_SYSTEM_RESOURCES, ERROR_SUCCESS,
    GetLastError, WIN32_ERROR,
};
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
    EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
    EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE, ProcessTrace, StartTraceW,
    TRACE_LEVEL_INFORMATION, WNODE_FLAG_TRACED_GUID,
};
use windows::core::{GUID, PCWSTR, PWSTR, w};

/// Nome da sessão ETW.
const SESSION_NAME: PCWSTR = w!("ExploreYourSystemNet");

/// Microsoft-Windows-Kernel-Network.
const PROVIDER: GUID = GUID::from_u128(0x7DD42A49_5329_4832_8DFD_43D979153A88);

/// Palavras-chave do provedor: IPv4 (0x10) e IPv6 (0x20).
const KEYWORDS: u64 = 0x10 | 0x20;

/// Microsoft-Windows-DNS-Client, só o canal de operação dele.
const NAMES_PROVIDER: GUID = GUID::from_u128(0x1C95126E_7EEA_49A9_A3FE_A378B03DDB4D);
const NAMES_KEYWORD: u64 = 1 << 63;
const NAME_ANSWERED: u16 = 3008;

/// Tamanho de cada buffer da sessão, em KB.
const BUFFER_KB: u32 = 64;
/// Quantidade de buffers (o núcleo eleva o mínimo conforme o número de processadores).
const MIN_BUFFERS: u32 = 4;
const MAX_BUFFERS: u32 = 24;
/// Intervalo de descarga dos buffers, em segundos.
const FLUSH_SECONDS: u32 = 1;

/// Espera máxima pela thread consumidora em `stop()`.
const JOIN_TIMEOUT: Duration = Duration::from_millis(2000);

/// Bytes mínimos da carga: `PID` (u32) + `size` (u32).
const MIN_PAYLOAD: usize = 8;

/// Valor de "sem handle de consumo" (INVALID_PROCESSTRACE_HANDLE em 64 bits).
const NO_TRACE: u64 = u64::MAX;

/// Espaço para o nome da sessão depois de `EVENT_TRACE_PROPERTIES` (em UTF-16).
const NAME_ROOM: usize = 512;

/// `EVENT_TRACE_PROPERTIES` seguido do espaço em que o sistema copia o nome.
#[repr(C)]
struct Properties {
    props: EVENT_TRACE_PROPERTIES,
    name: [u16; NAME_ROOM],
}

/// Estado dividido entre quem controla a sessão e a thread consumidora.
struct Shared {
    /// Handle de `OpenTraceW`, ou `NO_TRACE` depois de fechado. Quem troca o
    /// valor por `NO_TRACE` é quem fecha: assim o handle é fechado uma vez só.
    trace: AtomicU64,
}

/// Uma sessão iniciada por este módulo.
struct Session {
    generation: u64,
    control: CONTROLTRACE_HANDLE,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// Sessão em uso (protege `start()`/`stop()` entre si).
static CONTROL: Mutex<Option<Session>> = Mutex::new(None);

/// Geração da sessão em execução; 0 = parado. Cada `start()` bem-sucedido usa
/// uma geração nova, e o callback descarta eventos de gerações antigas.
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Eventos do provedor recebidos pela sessão atual.
static EVENTS: AtomicU64 = AtomicU64::new(0);

/// pid → (bytes recebidos, bytes enviados).
static TOTALS: LazyLock<Mutex<HashMap<u32, (u64, u64)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Um caminho de dados: o protocolo, o processo e as duas pontas (a daqui e a de lá).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Flow {
    pub tcp: bool,
    pub pid: u32,
    pub local: (IpAddr, u16),
    pub remote: (IpAddr, u16),
}

/// O que já passou por ele; `last` ordena pelo uso mais recente.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Tally {
    pub received: u64,
    pub sent: u64,
    /// Pacotes que tiveram de ser repetidos.
    pub again: u64,
    pub last: u64,
    /// FILETIME da última passagem.
    pub at: i64,
}

static FLOWS: LazyLock<Mutex<HashMap<Flow, Tally>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Um servidor ou um programa que fala com todo mundo não pode encher a memória.
const MOST_FLOWS: usize = 8192;

/// Uma pergunta de nome já respondida.
#[derive(Clone, PartialEq, Debug)]
pub struct Question {
    pub pid: u32,
    pub name: String,
    pub kind: u32,
    /// 0 = respondida; senão, o erro do DNS.
    pub status: u32,
    pub addresses: Vec<IpAddr>,
    /// FILETIME.
    pub at: i64,
}

static QUESTIONS: Mutex<std::collections::VecDeque<Question>> = Mutex::new(std::collections::VecDeque::new());
const MOST_QUESTIONS: usize = 400;

/// As duas pontas, na carga de um evento de rede.
fn ends(data: &[u8], v6: bool) -> Option<[(IpAddr, u16); 2]> {
    let port = |at: usize| Some(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]));
    let address = |at: usize| -> Option<IpAddr> {
        if v6 {
            Some(Ipv6Addr::from(<[u8; 16]>::try_from(data.get(at..at + 16)?).ok()?).into())
        } else {
            Some(Ipv4Addr::from(<[u8; 4]>::try_from(data.get(at..at + 4)?).ok()?).into())
        }
    };
    let (remote, local, ports) = if v6 { (8, 24, 40) } else { (8, 12, 16) };
    Some([(address(local)?, port(ports + 2)?), (address(remote)?, port(ports)?)])
}

/// Anota um evento no caminho dele.
fn count_flow(flows: &mut HashMap<Flow, Tally>, id: u16, pid: u32, size: u64, data: &[u8], now: u64, at: i64) {
    let v6 = matches!(id, 26..=31 | 58 | 59);
    let Some([local, remote]) = ends(data, v6) else { return };
    let flow = Flow { tcp: id < 42, pid, local, remote };
    if matches!(id, 12 | 15 | 28 | 31) {
        flows.remove(&flow);
        return;
    }
    if flows.len() >= MOST_FLOWS && !flows.contains_key(&flow) {
        // Sai a metade que está parada há mais tempo.
        let mut used: Vec<u64> = flows.values().map(|tally| tally.last).collect();
        let (_, middle, _) = used.select_nth_unstable(MOST_FLOWS / 2);
        let middle = *middle;
        flows.retain(|_, tally| tally.last > middle);
    }
    let tally = flows.entry(flow).or_default();
    (tally.last, tally.at) = (now, at);
    match id {
        14 | 30 => tally.again += 1,
        10 | 26 | 42 | 58 => tally.sent += size,
        _ => tally.received += size,
    }
}

/// A carga do evento 3008. O que não tem exatamente esta forma é recusado.
fn question(data: &[u8], pid: u32, at: i64) -> Option<Question> {
    let text = |from: usize| {
        let units: Vec<u16> = data.get(from..)?.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        let end = units.iter().position(|unit| *unit == 0)?;
        Some((String::from_utf16_lossy(&units[..end]), from + (end + 1) * 2))
    };
    let number = |from: usize| Some(u32::from_le_bytes(data.get(from..from + 4)?.try_into().ok()?));
    let (name, next) = text(0)?;
    let (results, end) = text(next + 16)?;
    if name.is_empty() || end != data.len() {
        return None;
    }
    // "type:  5 outro.nome;::ffff:1.2.3.4;2001:db8::1;"
    let addresses = results.split(';').filter_map(|part| part.trim().parse::<IpAddr>().ok()).map(|ip| match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        _ => ip,
    });
    Some(Question { pid, name: name.trim_end_matches('.').to_string(), kind: number(next)?, status: number(next + 12)?, addresses: addresses.collect(), at })
}

/// Tudo o que passou por cada caminho desde o `start()`.
pub fn flows() -> Vec<(Flow, Tally)> {
    lock(&FLOWS).iter().map(|(flow, tally)| (*flow, *tally)).collect()
}

/// As últimas perguntas de nome, da mais nova para a mais velha.
pub fn questions() -> Vec<Question> {
    lock(&QUESTIONS).iter().rev().cloned().collect()
}

/// Que nome levou a cada endereço, pelas perguntas vistas.
pub fn answers() -> Vec<(IpAddr, String)> {
    lock(&QUESTIONS).iter().flat_map(|question| question.addresses.iter().map(|ip| (*ip, question.name.clone()))).collect()
}

/// Trava um mutex mesmo que outra thread tenha morrido com ele na mão.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Texto de erro para o usuário, sempre com o código Win32.
fn describe(api: &str, code: WIN32_ERROR) -> String {
    if code == ERROR_ACCESS_DENIED {
        format!(
            "Não foi possível iniciar a medição de rede por processo: acesso negado \
             ({api}, erro Win32 {}). É preciso executar o programa como administrador.",
            code.0
        )
    } else if code == ERROR_NO_SYSTEM_RESOURCES {
        format!(
            "Não foi possível iniciar a medição de rede por processo: o Windows já está \
             com sessões de rastreamento demais em execução ({api}, erro Win32 {}).",
            code.0
        )
    } else {
        format!(
            "Não foi possível iniciar a medição de rede por processo ({api}, erro Win32 {}).",
            code.0
        )
    }
}

/// Propriedades de uma sessão de tempo real pequena e sem arquivo.
fn properties() -> Properties {
    let mut buffer = Properties {
        props: EVENT_TRACE_PROPERTIES::default(),
        name: [0; NAME_ROOM],
    };
    let props = &mut buffer.props;
    props.Wnode.BufferSize = size_of::<Properties>() as u32;
    props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    props.Wnode.ClientContext = 1; // relógio: QueryPerformanceCounter
    props.BufferSize = BUFFER_KB;
    props.MinimumBuffers = MIN_BUFFERS;
    props.MaximumBuffers = MAX_BUFFERS;
    props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    props.FlushTimer = FLUSH_SECONDS;
    props.LogFileNameOffset = 0; // sem arquivo
    props.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    buffer
}

/// Para a sessão pelo handle de controle.
fn stop_by_handle(control: CONTROLTRACE_HANDLE) -> WIN32_ERROR {
    let mut buffer = properties();
    unsafe {
        ControlTraceW(
            control,
            PCWSTR::null(),
            &mut buffer.props,
            EVENT_TRACE_CONTROL_STOP,
        )
    }
}

/// Para a sessão pelo nome (usado só para uma sessão órfã de execução anterior).
fn stop_by_name() -> WIN32_ERROR {
    let mut buffer = properties();
    unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE::default(),
            SESSION_NAME,
            &mut buffer.props,
            EVENT_TRACE_CONTROL_STOP,
        )
    }
}

/// Cria a sessão; se já existir uma com o mesmo nome, encerra-a e tenta de novo.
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
        // Sobra de uma execução anterior que morreu sem parar a sessão.
        let stopped = stop_by_name();
        if stopped != ERROR_SUCCESS {
            return Err(describe("ControlTraceW", stopped));
        }
    }
    Err(describe("StartTraceW", last))
}

/// Abre o lado consumidor da sessão; `generation` vai no contexto do evento.
fn open_trace(generation: u64) -> Result<PROCESSTRACE_HANDLE, String> {
    let mut logfile = EVENT_TRACE_LOGFILEW {
        LoggerName: PWSTR(SESSION_NAME.as_ptr() as *mut u16),
        Context: generation as usize as *mut c_void,
        ..Default::default()
    };
    logfile.Anonymous1.ProcessTraceMode =
        PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.Anonymous2.EventRecordCallback = Some(on_event);

    let handle = unsafe { OpenTraceW(&mut logfile) };
    // Inválido: todos os bits ligados (64 bits) ou 0xFFFFFFFF (processo de 32 bits).
    if handle.Value == NO_TRACE || handle.Value == 0xFFFF_FFFF {
        let code = unsafe { GetLastError() };
        return Err(describe("OpenTraceW", code));
    }
    Ok(handle)
}

/// Fecha o handle de consumo, se ainda não foi fechado. Fechar durante o
/// `ProcessTrace` faz com que ele retorne (ERROR_CTX_CLOSE_PENDING é sucesso).
fn close_trace(shared: &Shared) {
    let value = shared.trace.swap(NO_TRACE, Ordering::SeqCst);
    if value != NO_TRACE {
        unsafe {
            let _ = CloseTrace(PROCESSTRACE_HANDLE { Value: value });
        }
    }
}

/// Corpo da thread consumidora: fica em `ProcessTrace` até a sessão acabar.
fn consume(generation: u64, control: CONTROLTRACE_HANDLE, shared: Arc<Shared>) {
    let value = shared.trace.load(Ordering::SeqCst);
    let status = if value == NO_TRACE {
        ERROR_SUCCESS // stop() chegou antes de a thread começar
    } else {
        unsafe { ProcessTrace(&[PROCESSTRACE_HANDLE { Value: value }], None, None) }
    };
    close_trace(&shared);

    // Se ninguém pediu para parar, a sessão acabou por fora (outro programa a
    // encerrou) ou o ProcessTrace falhou. No segundo caso a sessão ainda é
    // nossa e está viva: encerra para não ficar para trás.
    let unrequested = ACTIVE
        .compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok();
    if unrequested && status != ERROR_SUCCESS {
        let _ = stop_by_handle(control);
    }
}

/// Encerra uma sessão deste módulo e espera (com limite) a thread consumidora.
fn shutdown(mut session: Session) {
    // Só manda parar se a sessão ainda está em uso por nós. Se a thread já saiu
    // por conta própria, a sessão não existe mais e o identificador pode ter
    // sido reaproveitado por outra sessão — não se mexe nele.
    let ours = ACTIVE
        .compare_exchange(session.generation, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok();
    if ours {
        let _ = stop_by_handle(session.control);
    }
    close_trace(&session.shared);

    if let Some(thread) = session.thread.take() {
        let deadline = Instant::now() + JOIN_TIMEOUT;
        while !thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
        // Senão a thread fica solta: termina sozinha quando o ProcessTrace
        // voltar, e os eventos dela são descartados pela geração.
    }
}

/// Callback de evento. Roda na thread consumidora, para cada evento da sessão.
unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let record = unsafe { &*record };
    let generation = record.UserContext as usize as u64;
    if generation == 0 || generation != ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let id = record.EventHeader.EventDescriptor.Id;
    // SAFETY: a carga é do evento e vale durante o callback.
    let data = if record.UserData.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize) } };
    if record.EventHeader.ProviderId == NAMES_PROVIDER {
        if id == NAME_ANSWERED && let Some(question) = question(data, record.EventHeader.ProcessId, record.EventHeader.TimeStamp) {
            let mut questions = lock(&QUESTIONS);
            if questions.len() >= MOST_QUESTIONS {
                questions.pop_front();
            }
            questions.push_back(question);
        }
        return;
    }
    if record.EventHeader.ProviderId != PROVIDER {
        return;
    }
    let now = EVENTS.fetch_add(1, Ordering::Relaxed);

    if data.len() < MIN_PAYLOAD {
        return;
    }
    let (pid, size) = (u32::from_le_bytes([data[0], data[1], data[2], data[3]]), u32::from_le_bytes([data[4], data[5], data[6], data[7]]));
    if matches!(id, 10..=12 | 14 | 15 | 26..=28 | 30 | 31 | 42 | 43 | 58 | 59) {
        count_flow(&mut lock(&FLOWS), id, pid, size as u64, data, now + 1, record.EventHeader.TimeStamp);
    }
    let sent = match id {
        10 | 26 | 42 | 58 => true,
        11 | 27 | 43 | 59 => false,
        _ => return,
    };

    let mut totals = lock(&TOTALS);
    let entry = totals.entry(pid).or_insert((0, 0));
    if sent {
        entry.1 = entry.1.saturating_add(size as u64);
    } else {
        entry.0 = entry.0.saturating_add(size as u64);
    }
}

/// Inicia a sessão (não faz nada se já estiver em execução). Se existir uma
/// sessão órfã com o mesmo nome, encerra-a e começa outra. Os contadores
/// recomeçam do zero a cada início.
#[allow(dead_code)]
pub fn start() -> Result<(), String> {
    let mut slot = lock(&CONTROL);
    if let Some(session) = slot.as_ref()
        && ACTIVE.load(Ordering::SeqCst) == session.generation
    {
        return Ok(());
    }
    // A sessão anterior acabou sozinha: recolhe o que sobrou dela.
    if let Some(old) = slot.take() {
        shutdown(old);
    }

    let control = start_session()?;

    let enabled = unsafe {
        EnableTraceEx2(
            control,
            &PROVIDER,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
            TRACE_LEVEL_INFORMATION as u8,
            KEYWORDS,
            0,
            0,
            None,
        )
    };
    if enabled != ERROR_SUCCESS {
        let _ = stop_by_handle(control);
        return Err(describe("EnableTraceEx2", enabled));
    }
    // Um extra: sem ele, só não se sabe quem perguntou cada nome.
    let _ = unsafe { EnableTraceEx2(control, &NAMES_PROVIDER, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8, NAMES_KEYWORD, 0, 0, None) };

    let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
    lock(&TOTALS).clear();
    lock(&FLOWS).clear();
    lock(&QUESTIONS).clear();
    EVENTS.store(0, Ordering::SeqCst);

    let trace = match open_trace(generation) {
        Ok(trace) => trace,
        Err(error) => {
            let _ = stop_by_handle(control);
            return Err(error);
        }
    };

    let shared = Arc::new(Shared {
        trace: AtomicU64::new(trace.Value),
    });
    // Ligado antes de a thread existir: o callback só roda dentro do ProcessTrace.
    ACTIVE.store(generation, Ordering::SeqCst);

    let for_thread = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("etwnet".into())
        .spawn(move || consume(generation, control, for_thread));
    match spawned {
        Ok(thread) => {
            *slot = Some(Session {
                generation,
                control,
                shared,
                thread: Some(thread),
            });
            Ok(())
        }
        Err(error) => {
            ACTIVE.store(0, Ordering::SeqCst);
            close_trace(&shared);
            let _ = stop_by_handle(control);
            Err(format!(
                "Não foi possível iniciar a medição de rede por processo: \
                 falha ao criar a thread de leitura ({error})."
            ))
        }
    }
}

/// Para a sessão e espera (até ~2 s) a thread consumidora. Pode ser chamada
/// mesmo sem sessão em execução.
#[allow(dead_code)]
pub fn stop() {
    let mut slot = lock(&CONTROL);
    if let Some(session) = slot.take() {
        shutdown(session);
    }
}

/// Indica se a sessão está em execução (sessão criada e thread consumidora viva).
#[allow(dead_code)]
pub fn running() -> bool {
    ACTIVE.load(Ordering::SeqCst) != 0
}

/// pid → (bytes recebidos, bytes enviados), acumulados desde o `start()`.
/// TCP e UDP, IPv4 e IPv6.
#[allow(dead_code)]
pub fn totals() -> HashMap<u32, (u64, u64)> {
    lock(&TOTALS).clone()
}

/// Descarta os contadores de um processo que terminou.
#[allow(dead_code)]
pub fn forget(pid: u32) {
    lock(&TOTALS).remove(&pid);
}

/// Eventos do provedor recebidos desde o `start()` (diagnóstico: se fica em
/// zero com a rede em uso, a sessão não está entregando eventos).
#[allow(dead_code)]
pub fn events() -> u64 {
    EVENTS.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entrega ao callback um evento montado à mão.
    fn deliver(generation: u64, provider: GUID, id: u16, payload: &mut [u8]) {
        let mut record = EVENT_RECORD::default();
        record.EventHeader.ProviderId = provider;
        record.EventHeader.EventDescriptor.Id = id;
        record.EventHeader.ProcessId = 4; // contexto do System: deve ser ignorado
        record.UserData = payload.as_mut_ptr() as *mut c_void;
        record.UserDataLength = payload.len() as u16;
        record.UserContext = generation as usize as *mut c_void;
        unsafe { on_event(&mut record) };
    }

    /// Carga com o começo comum a todos os modelos: PID e size.
    fn payload(pid: u32, size: u32, len: usize) -> Vec<u8> {
        let mut bytes = vec![0xAAu8; len];
        bytes[0..4].copy_from_slice(&pid.to_le_bytes());
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes
    }

    #[test]
    fn uma_pergunta_de_nome() {
        let text = |text: &str| text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let mut data = text("a.com");
        data.extend(1u32.to_le_bytes());
        data.extend(0x4000u64.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        data.extend(text("type:  5 b.com;::ffff:1.2.3.4;2001:db8::1;"));
        let found = question(&data, 9, 77).unwrap();
        assert_eq!((found.name.as_str(), found.kind, found.status, found.pid, found.at), ("a.com", 1, 0, 9, 77));
        assert_eq!(found.addresses, ["1.2.3.4".parse::<IpAddr>().unwrap(), "2001:db8::1".parse().unwrap()]);
        // Sobrando ou faltando, não é o evento que se conhece.
        assert_eq!(question(&data[..data.len() - 2], 9, 0), None);
        data.extend([0, 0]);
        assert_eq!(question(&data, 9, 0), None);
    }

    #[test]
    fn os_caminhos_nao_enchem_a_memoria() {
        let mut flows = HashMap::new();
        let mut data = vec![0u8; 28];
        for index in 0..MOST_FLOWS as u32 + 10 {
            data[8..12].copy_from_slice(&index.to_be_bytes());
            count_flow(&mut flows, 43, 1, 1, &data, index as u64 + 1, 0);
        }
        assert!(flows.len() <= MOST_FLOWS / 2 + 10 && flows.values().any(|tally| tally.last == MOST_FLOWS as u64 + 10));
    }

    // Um teste só: os contadores são globais.
    #[test]
    fn callback_counts_only_data_events() {
        const GENERATION: u64 = 77;
        ACTIVE.store(GENERATION, Ordering::SeqCst);
        lock(&TOTALS).clear();
        EVENTS.store(0, Ordering::SeqCst);

        // (id, tamanho do modelo, enviado?)
        let data = [
            (10u16, 36usize, true),
            (11, 28, false),
            (26, 60, true),
            (27, 52, false),
            (42, 28, true),
            (43, 28, false),
            (58, 52, true),
            (59, 52, false),
        ];
        let (mut received, mut sent) = (0u64, 0u64);
        for (index, (id, len, is_sent)) in data.iter().enumerate() {
            let size = 1000 + index as u32;
            deliver(GENERATION, PROVIDER, *id, &mut payload(1234, size, *len));
            if *is_sent {
                sent += size as u64;
            } else {
                received += size as u64;
            }
        }
        assert_eq!(totals().get(&1234), Some(&(received, sent)));
        assert_eq!(events(), 8);

        // Eventos que não são de dados: contam em events(), não nos bytes.
        for id in [12u16, 13, 14, 15, 16, 17, 18, 28, 29, 30, 31, 32, 34, 49] {
            deliver(GENERATION, PROVIDER, id, &mut payload(1234, 999_999, 60));
        }
        assert_eq!(totals().get(&1234), Some(&(received, sent)));
        assert_eq!(events(), 22);

        // Carga curta, ponteiro nulo, outro provedor, outra geração: ignorados.
        deliver(GENERATION, PROVIDER, 10, &mut payload(1234, 5, 8)[..7]);
        deliver(
            GENERATION,
            GUID::from_u128(1),
            10,
            &mut payload(1234, 5, 36),
        );
        deliver(GENERATION + 1, PROVIDER, 10, &mut payload(1234, 5, 36));
        deliver(0, PROVIDER, 10, &mut payload(1234, 5, 36));
        unsafe { on_event(std::ptr::null_mut()) };
        let mut record = EVENT_RECORD::default();
        record.EventHeader.ProviderId = PROVIDER;
        record.EventHeader.EventDescriptor.Id = 10;
        record.UserDataLength = 36;
        record.UserContext = GENERATION as usize as *mut c_void;
        unsafe { on_event(&mut record) };
        assert_eq!(totals().get(&1234), Some(&(received, sent)));

        // Carga com exatamente 8 bytes ainda vale; outro pid tem entrada própria.
        deliver(GENERATION, PROVIDER, 43, &mut payload(4321, u32::MAX, 8));
        assert_eq!(totals().get(&4321), Some(&(u32::MAX as u64, 0)));

        // Por caminho: a ponta daqui é a de "saddr", e as repetições contam à parte.
        lock(&FLOWS).clear();
        let mut v4 = payload(55, 100, 28);
        v4[8..20].copy_from_slice(&[1, 1, 1, 1, 10, 0, 0, 2, 1, 0xBB, 0x13, 0x88]);
        for id in [11, 10, 14] {
            deliver(GENERATION, PROVIDER, id, &mut v4);
        }
        let flow = Flow { tcp: true, pid: 55, local: ("10.0.0.2".parse().unwrap(), 5000), remote: ("1.1.1.1".parse().unwrap(), 443) };
        let found = flows().into_iter().find(|(known, _)| *known == flow).unwrap().1;
        assert_eq!((found.received, found.sent, found.again), (100, 100, 1));
        // A mesma dupla de portas aberta de novo começa do zero.
        deliver(GENERATION, PROVIDER, 12, &mut v4);
        assert!(flows().is_empty());

        forget(1234);
        assert!(!totals().contains_key(&1234));
        assert!(totals().contains_key(&4321));

        // Depois de parado, nada mais é contado.
        ACTIVE.store(0, Ordering::SeqCst);
        deliver(GENERATION, PROVIDER, 10, &mut payload(4321, 5, 36));
        assert_eq!(totals().get(&4321), Some(&(u32::MAX as u64, 0)));
        assert!(!running());
        lock(&TOTALS).clear();
        EVENTS.store(0, Ordering::SeqCst);
    }
}
