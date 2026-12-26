//! Quadros por segundo do programa em primeiro plano, contados pelos avisos que o próprio
//! Windows dá quando um programa manda uma imagem para a tela (uma sessão de rastreamento em
//! tempo real, sem arquivo). Só funciona como administrador, e só fica ligada enquanto algum
//! lugar mostra o número: a página Sensores, o ícone, o popup, um limite ou a gravação.
//!
//! Provedores: Microsoft-Windows-DXGI {CA11C036-0102-4A2D-A6AD-F03CFED5D3C9}, evento 42, e
//! Microsoft-Windows-D3D9 {783ACA0A-790E-4D7F-8451-AA850511C6B9}, evento 1. Nos dois, a carga
//! começa pelo endereço da cadeia de imagens (do tamanho de um ponteiro do programa), seguido
//! dos sinais. Um programa que desenha só por Vulkan ou OpenGL, sem passar pelo DXGI, não aparece.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, ENABLE_TRACE_PARAMETERS, ENABLE_TRACE_PARAMETERS_VERSION_2, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_FILTER_DESCRIPTOR, EVENT_FILTER_TYPE_EVENT_ID,
    EVENT_HEADER_FLAG_32_BIT_HEADER, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE, ProcessTrace, StartTraceW, TRACE_LEVEL_INFORMATION, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::{GUID, PCWSTR, PWSTR, w};

const SESSION: PCWSTR = w!("ExploreYourSystemFrames");
const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
const D3D9: GUID = GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9);
/// O evento de cada um que marca um quadro pronto.
const DXGI_FRAME: u16 = 42;
const D3D9_FRAME: u16 = 1;
/// Um pedido que só pergunta se a janela está à vista: não é um quadro.
const ONLY_A_TEST: u32 = 1;
const NO_TRACE: u64 = u64::MAX;

const SECOND: i64 = 10_000_000;
/// Os avisos chegam em lotes, até um segundo depois.
const FRESH: i64 = 3 * SECOND;
/// Quadros guardados de cada cadeia de imagens, e quantas cadeias.
const MOST_FRAMES: usize = 6000;
const MOST_CHAINS: usize = 128;
/// O 1% mais lento se tira destes segundos, e só com quadros que cheguem para um deles.
const LONG: i64 = 10 * SECOND;
const ENOUGH: usize = 100;
/// Sem ninguém querendo o número, a sessão ainda dura isto.
const LINGER: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(60);

/// Os instantes dos quadros de cada cadeia de imagens de cada programa.
type Chains = HashMap<(u32, u64), VecDeque<i64>>;
static CHAINS: Mutex<Option<Chains>> = Mutex::new(None);

struct Session {
    control: CONTROLTRACE_HANDLE,
}

#[derive(Default)]
struct Keeper {
    session: Option<Session>,
    wanted: Option<Instant>,
    failed: Option<Instant>,
}

static KEEPER: Mutex<Keeper> = Mutex::new(Keeper { session: None, wanted: None, failed: None });
static TRACE: AtomicU64 = AtomicU64::new(NO_TRACE);
static RUNNING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
/// O último programa em primeiro plano que não é este.
static FRONT: AtomicU32 = AtomicU32::new(0);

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
    // O relógio preciso; a hora de cada evento já chega convertida.
    props.Wnode.ClientContext = 1;
    props.BufferSize = 64;
    props.MinimumBuffers = 4;
    props.MaximumBuffers = 16;
    props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    props.FlushTimer = 1;
    props.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    out
}

/// O quadro que um evento conta: a cadeia de imagens. `None` = não é um quadro.
fn chain(data: &[u8], narrow: bool, tests: bool) -> Option<u64> {
    let size = if narrow { 4 } else { 8 };
    let mut address = [0u8; 8];
    address[..size].copy_from_slice(data.get(..size)?);
    let flags = data.get(size..size + 4).map_or(0, |d| u32::from_le_bytes([d[0], d[1], d[2], d[3]]));
    (!tests || flags & ONLY_A_TEST == 0).then_some(u64::from_le_bytes(address))
}

fn add(chains: &mut Chains, key: (u32, u64), at: i64) {
    if chains.len() >= MOST_CHAINS && !chains.contains_key(&key) {
        // As paradas há mais tempo dão lugar.
        chains.retain(|_, frames| frames.back().is_some_and(|last| at - last < FRESH));
        if chains.len() >= MOST_CHAINS {
            return;
        }
    }
    let frames = chains.entry(key).or_default();
    if frames.len() >= MOST_FRAMES {
        frames.pop_front();
    }
    frames.push_back(at);
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    // SAFETY: o registro e a carga valem durante o callback.
    let record = unsafe { &*record };
    let header = &record.EventHeader;
    let dxgi = header.ProviderId == DXGI && header.EventDescriptor.Id == DXGI_FRAME;
    if !dxgi && !(header.ProviderId == D3D9 && header.EventDescriptor.Id == D3D9_FRAME) {
        return;
    }
    let data = if record.UserData.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize) } };
    if let Some(chain) = chain(data, header.Flags as u32 & EVENT_HEADER_FLAG_32_BIT_HEADER != 0, dxgi) {
        add(lock(&CHAINS).get_or_insert_default(), (header.ProcessId, chain), header.TimeStamp);
    }
}

/// Liga um provedor só para o evento que interessa; onde o Windows não filtra (antes do 8.1),
/// os outros eventos chegam e são postos fora.
fn enable(control: CONTROLTRACE_HANDLE, provider: &GUID, event: u16) -> bool {
    // Deixa passar (1), um só evento.
    let mut wanted = [1u16, 1, event, 0];
    let mut filter = EVENT_FILTER_DESCRIPTOR { Ptr: wanted.as_mut_ptr() as usize as u64, Size: 6, Type: EVENT_FILTER_TYPE_EVENT_ID };
    let parameters = ENABLE_TRACE_PARAMETERS { Version: ENABLE_TRACE_PARAMETERS_VERSION_2, EnableFilterDesc: &mut filter, FilterDescCount: 1, ..Default::default() };
    let ask = |parameters: Option<*const ENABLE_TRACE_PARAMETERS>| unsafe { EnableTraceEx2(control, provider, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8, 0, 0, 0, parameters) } == ERROR_SUCCESS;
    (crate::compat::version() >= (6, 3) && ask(Some(&parameters))) || ask(None)
}

fn end(control: CONTROLTRACE_HANDLE, name: PCWSTR) {
    let mut buffer = properties();
    let _ = unsafe { ControlTraceW(control, name, &mut buffer.props, EVENT_TRACE_CONTROL_STOP) };
}

fn begin() -> Option<Session> {
    // A instância de teste não derruba a sessão da de verdade.
    if crate::window::OFFSCREEN.load(Ordering::Relaxed) && std::env::var_os("EXPLOREYOURSYSTEM_ETW").is_none() {
        return None;
    }
    let mut control = CONTROLTRACE_HANDLE::default();
    let mut start = || unsafe { StartTraceW(&mut control, SESSION, &mut properties().props) };
    let mut status = start();
    if status == ERROR_ALREADY_EXISTS {
        // A que ficou de uma vez em que o programa não fechou direito.
        end(CONTROLTRACE_HANDLE::default(), SESSION);
        status = start();
    }
    if status != ERROR_SUCCESS {
        return None;
    }
    let any = [(DXGI, DXGI_FRAME), (D3D9, D3D9_FRAME)].iter().filter(|(provider, event)| enable(control, provider, *event)).count() > 0;
    let mut file = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(SESSION.as_ptr() as *mut u16), ..Default::default() };
    file.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    file.Anonymous2.EventRecordCallback = Some(on_event);
    let trace = if any { unsafe { OpenTraceW(&mut file) }.Value } else { NO_TRACE };
    // Inválido: todos os bits ligados, ou só os 32 de baixo num programa de 32 bits.
    if trace == NO_TRACE || trace == 0xFFFF_FFFF {
        end(control, PCWSTR::null());
        return None;
    }
    *lock(&CHAINS) = None;
    TRACE.store(trace, Ordering::SeqCst);
    RUNNING.store(true, Ordering::SeqCst);
    std::thread::spawn(move || {
        let _ = unsafe { ProcessTrace(&[PROCESSTRACE_HANDLE { Value: trace }], None, None) };
        close(trace);
        RUNNING.store(false, Ordering::SeqCst);
    });
    Some(Session { control })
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
        end(session.control, PCWSTR::null());
        let trace = TRACE.load(Ordering::SeqCst);
        if trace != NO_TRACE {
            close(trace);
        }
        *lock(&CHAINS) = None;
    }
}

/// Alguém mostra o número neste momento.
pub fn show() {
    lock(&KEEPER).wanted = Some(Instant::now());
}

/// A cada tique: liga quando alguém quer o número e desliga quando ninguém mais quer.
/// Ligar e desligar demoram um pouco, e por isso vão para outra thread.
pub fn keep(wanted: bool) {
    // SAFETY: só perguntas sobre as janelas; um programa da loja desenha noutro processo, o da
    // janela de dentro.
    let front = unsafe {
        let window = GetForegroundWindow();
        let inside = FindWindowExW(Some(window), None, w!("Windows.UI.Core.CoreWindow"), PCWSTR::null()).unwrap_or(window);
        let mut pid = 0;
        GetWindowThreadProcessId(inside, Some(&mut pid));
        pid
    };
    if front != 0 && front != std::process::id() {
        FRONT.store(front, Ordering::Relaxed);
    }
    let mut keeper = lock(&KEEPER);
    if wanted {
        keeper.wanted = Some(Instant::now());
    }
    let want = keeper.wanted.is_some_and(|at| at.elapsed() < LINGER);
    let alive = keeper.session.is_some() && RUNNING.load(Ordering::SeqCst);
    if want == alive || (want && keeper.failed.is_some_and(|at| at.elapsed() < RETRY)) || BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    drop(keeper);
    std::thread::spawn(move || {
        stop();
        if want {
            let session = begin();
            let mut keeper = lock(&KEEPER);
            keeper.failed = session.is_none().then(Instant::now);
            keeper.session = session;
        }
        BUSY.store(false, Ordering::SeqCst);
    });
}

/// A conta de uma cadeia: quadros por segundo no último segundo dela, o quadro que mais demorou
/// nele, em milissegundos, e os quadros por segundo que dariam os 1% mais demorados dos últimos dez.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pace {
    pub rate: f32,
    pub worst: f32,
    pub low: Option<f32>,
}

/// A média do 1% de quadros que mais demorou, dita em quadros por segundo.
fn slowest(frames: &VecDeque<i64>, last: i64) -> Option<f32> {
    let mut gaps: Vec<i64> = frames.iter().zip(frames.iter().skip(1)).filter(|(from, _)| last - **from <= LONG).map(|(from, to)| to - from).collect();
    if gaps.len() < ENOUGH {
        return None;
    }
    gaps.sort_unstable_by(|a, b| b.cmp(a));
    let count = gaps.len() / 100;
    let sum: i64 = gaps[..count].iter().sum();
    (sum > 0).then(|| count as f32 * SECOND as f32 / sum as f32)
}

fn pace(frames: &VecDeque<i64>, now: i64) -> Option<Pace> {
    let last = *frames.back()?;
    if now - last > FRESH {
        return None;
    }
    let recent: Vec<i64> = frames.iter().copied().filter(|at| last - at <= SECOND).collect();
    let span = last - *recent.first()?;
    if recent.len() < 2 || span <= 0 {
        return None;
    }
    let worst = recent.windows(2).map(|two| two[1] - two[0]).max().unwrap_or(0);
    Some(Pace { rate: (recent.len() - 1) as f32 * SECOND as f32 / span as f32, worst: worst as f32 / 10_000.0, low: slowest(frames, last) })
}

/// Em que pé está a medida.
#[derive(Debug, PartialEq)]
pub enum State {
    /// Ninguém pediu, ou ainda está ligando.
    Waiting,
    /// O Windows não deixou.
    Refused,
    /// O programa em primeiro plano, e os quadros dele, se desenha algum.
    Measured(u32, Option<Pace>),
}

pub fn read() -> State {
    if !RUNNING.load(Ordering::SeqCst) {
        return if lock(&KEEPER).failed.is_some() { State::Refused } else { State::Waiting };
    }
    let (front, now) = (FRONT.load(Ordering::Relaxed), crate::metrics::filetime_now());
    // Com várias cadeias de imagens (um navegador), vale a mais rápida.
    let best = lock(&CHAINS).as_ref().and_then(|chains| chains.iter().filter(|((pid, _), _)| *pid == front).filter_map(|(_, frames)| pace(frames, now)).max_by(|a, b| a.rate.total_cmp(&b.rate)));
    State::Measured(front, best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conta_dos_quadros() {
        let now = 1_000 * SECOND;
        // Um quadro a cada 10 ms, e um que demorou 50.
        let mut frames: VecDeque<i64> = (0..100).map(|i| now - 2 * SECOND + i * 100_000).collect();
        frames.push_back(frames.back().unwrap() + 500_000);
        let Pace { rate, worst, low } = pace(&frames, now).unwrap();
        assert!((rate - 96.0).abs() < 1.0, "{rate}");
        assert_eq!(worst, 50.0);
        // De cem intervalos, o 1% é um: o de 50 ms, que daria 20 quadros por segundo.
        assert_eq!(low, Some(20.0));
        // Com poucos quadros ainda não há 1% de que falar.
        frames.pop_front();
        assert_eq!(pace(&frames, now).unwrap().low, None);
        // O que passou há mais de dez segundos já não conta.
        let mut old: VecDeque<i64> = (0..10).map(|i| now - 30 * SECOND + i * 10_000_000).collect();
        old.extend((0..=1000).map(|i| now - 10 * SECOND + i * 100_000));
        assert_eq!(pace(&old, now).unwrap().low, Some(100.0));
        assert_eq!(pace(&frames, now + 10 * SECOND), None);
        assert_eq!(pace(&VecDeque::from([now]), now), None);
    }

    #[test]
    fn a_cadeia_de_um_evento() {
        let mut data = 7u64.to_le_bytes().to_vec();
        data.extend([0; 8]);
        assert_eq!(chain(&data, false, true), Some(7));
        // Um teste de visibilidade não é um quadro no DXGI; no Direct3D 9 o bit é outra coisa.
        data[8] = 1;
        assert_eq!((chain(&data, false, true), chain(&data, false, false)), (None, Some(7)));
        assert_eq!((chain(&data[..4], true, true), chain(&data[..3], true, true)), (Some(7), None));
    }

    #[test]
    fn muitas_cadeias_nao_enchem_a_memoria() {
        let mut chains = Chains::new();
        for i in 0..1000 {
            add(&mut chains, (1, i), SECOND);
        }
        assert_eq!(chains.len(), MOST_CHAINS);
        add(&mut chains, (2, 0), 100 * SECOND);
        assert_eq!(chains.len(), 1);
    }
}
