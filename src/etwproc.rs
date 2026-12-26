//! Os processos que abrem e fecham entre duas leituras da lista: o clarão de uma janela
//! preta que ninguém consegue identificar. Uma sessão ETW em tempo real, sem arquivo.
//!
//! Provedor: Microsoft-Windows-Kernel-Process {22FB2CD6-0E7B-422B-A0C7-2FAD1FD0E716},
//! palavra-chave 0x10; evento 1 = nasceu, 2 = terminou. A ordem dos campos muda de um
//! Windows para outro: são pedidos pelo nome (TDH). Precisa de administrador.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS};
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW,
    PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE, PROPERTY_DATA_DESCRIPTOR, ProcessTrace, StartTraceW, TRACE_LEVEL_INFORMATION, TdhGetProperty, WNODE_FLAG_TRACED_GUID,
};
use windows::core::{GUID, PCWSTR, PWSTR, w};

const SESSION: PCWSTR = w!("ExploreYourSystemProcess");
const PROVIDER: GUID = GUID::from_u128(0x22FB2CD6_0E7B_422B_A0C7_2FAD1FD0E716);
const KEYWORD: u64 = 0x10;
/// Depois de uma falha, só se tenta de novo passado este tempo.
const RETRY: Duration = Duration::from_secs(60);
/// Sem ninguém olhando por este tempo, a sessão é encerrada.
const IDLE: Duration = Duration::from_secs(20);
/// Quem nunca terminou de ser lido não ocupa memória para sempre.
const MOST: usize = 4096;

/// Um processo inteiro, do começo ao fim, que a lista não chegou a ver.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Brief {
    pub pid: u32,
    pub parent: u32,
    pub path: String,
    pub created: i64,
    pub ended: i64,
    pub code: Option<u32>,
}

#[derive(Default)]
struct Log {
    /// Os que nasceram com a sessão no ar e ainda não terminaram, e se a lista já os viu.
    open: HashMap<(u32, i64), (Brief, bool)>,
    done: Vec<Brief>,
    /// Os últimos que a lista viu terminar: o aviso do Windows chega até um segundo depois.
    listed: VecDeque<(u32, i64)>,
}

/// A lista viu este processo, e ele acabou de terminar.
pub fn listed(pid: u32, created: i64) {
    if lock(&SESSION_NOW).is_none() {
        return;
    }
    let mut log = lock(&LOG);
    if log.listed.len() >= 1024 {
        log.listed.pop_front();
    }
    log.listed.push_back((pid, created));
}

impl Log {
    fn born(&mut self, brief: Brief) {
        if self.open.len() < MOST {
            self.open.insert((brief.pid, brief.created), (brief, false));
        }
    }

    fn ended(&mut self, pid: u32, created: i64, ended: i64, code: Option<u32>) {
        if let Some((brief, seen)) = self.open.remove(&(pid, created))
            && !seen
            && self.done.len() < MOST
        {
            self.done.push(Brief { ended, code, ..brief });
        }
    }
}

struct Session {
    control: CONTROLTRACE_HANDLE,
    trace: PROCESSTRACE_HANDLE,
}

static LOG: LazyLock<Mutex<Log>> = LazyLock::new(Mutex::default);
static SESSION_NOW: Mutex<Option<Session>> = Mutex::new(None);
/// Quando foi pedida pela última vez e quando falhou.
static TIMES: Mutex<(Option<Instant>, Option<Instant>)> = Mutex::new((None, None));
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[repr(C)]
struct Properties {
    head: EVENT_TRACE_PROPERTIES,
    name: [u16; 256],
}

fn properties() -> Properties {
    let mut out = Properties { head: EVENT_TRACE_PROPERTIES::default(), name: [0; 256] };
    let head = &mut out.head;
    head.Wnode.BufferSize = size_of::<Properties>() as u32;
    head.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    head.Wnode.ClientContext = 1;
    head.BufferSize = 16;
    head.MinimumBuffers = 2;
    head.MaximumBuffers = 16;
    head.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    head.FlushTimer = 1;
    head.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    out
}

/// Um campo do evento, pelo nome.
fn property(record: &EVENT_RECORD, name: PCWSTR, out: &mut [u8]) -> bool {
    let wanted = PROPERTY_DATA_DESCRIPTOR { PropertyName: name.0 as usize as u64, ArrayIndex: u32::MAX, Reserved: 0 };
    unsafe { TdhGetProperty(record, None, &[wanted], out) == 0 }
}

fn number(record: &EVENT_RECORD, name: PCWSTR) -> Option<u32> {
    let mut out = [0u8; 4];
    property(record, name, &mut out).then(|| u32::from_le_bytes(out))
}

fn time(record: &EVENT_RECORD, name: PCWSTR) -> Option<i64> {
    let mut out = [0u8; 8];
    property(record, name, &mut out).then(|| i64::from_le_bytes(out))
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    // SAFETY: o ETW entrega um evento válido durante a chamada.
    let Some(record) = (unsafe { record.as_ref() }) else { return };
    if record.EventHeader.ProviderId != PROVIDER || record.UserContext as usize as u64 != GENERATION.load(Ordering::Relaxed) & usize::MAX as u64 {
        return;
    }
    let (Some(pid), Some(created)) = (number(record, w!("ProcessID")), time(record, w!("CreateTime"))) else { return };
    match record.EventHeader.EventDescriptor.Id {
        1 => {
            let mut name = [0u8; 2048];
            let path = if property(record, w!("ImageName"), &mut name) {
                let units: Vec<u16> = name.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).take_while(|unit| *unit != 0).collect();
                String::from_utf16_lossy(&units)
            } else {
                String::new()
            };
            lock(&LOG).born(Brief { pid, parent: number(record, w!("ParentProcessID")).unwrap_or(0), path, created, ..Default::default() });
        }
        2 => {
            let ended = time(record, w!("ExitTime")).filter(|at| *at > 0).unwrap_or(record.EventHeader.TimeStamp);
            lock(&LOG).ended(pid, created, ended, number(record, w!("ExitCode")));
        }
        _ => {}
    }
}

fn halt(control: CONTROLTRACE_HANDLE, name: PCWSTR) {
    let mut buffer = properties();
    let _ = unsafe { ControlTraceW(control, name, &mut buffer.head, EVENT_TRACE_CONTROL_STOP) };
}

fn begin() -> Option<Session> {
    unsafe {
        let mut control = CONTROLTRACE_HANDLE::default();
        let mut result = StartTraceW(&mut control, SESSION, &mut properties().head);
        if result == ERROR_ALREADY_EXISTS {
            // Sobrou de uma vez em que o programa foi encerrado à força.
            halt(CONTROLTRACE_HANDLE::default(), SESSION);
            result = StartTraceW(&mut control, SESSION, &mut properties().head);
        }
        if result != ERROR_SUCCESS {
            return None;
        }
        if EnableTraceEx2(control, &PROVIDER, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8, KEYWORD, 0, 0, None) != ERROR_SUCCESS {
            halt(control, PCWSTR::null());
            return None;
        }
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        *lock(&LOG) = Log::default();
        let mut file = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(SESSION.0 as *mut u16), Context: generation as usize as *mut _, ..Default::default() };
        file.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        file.Anonymous2.EventRecordCallback = Some(on_event);
        let trace = OpenTraceW(&mut file);
        // Inválido: todos os bits ligados, em 64 ou em 32 bits.
        if trace.Value == u64::MAX || trace.Value == 0xFFFF_FFFF {
            halt(control, PCWSTR::null());
            return None;
        }
        let spawned = std::thread::Builder::new().name("etwproc".into()).spawn(move || {
            let _ = ProcessTrace(&[trace], None, None);
            // Encerrada por fora: que a próxima leitura comece outra.
            if GENERATION.load(Ordering::SeqCst) == generation {
                lock(&SESSION_NOW).take();
                let _ = CloseTrace(trace);
            }
        });
        if spawned.is_err() {
            let _ = CloseTrace(trace);
            halt(control, PCWSTR::null());
            return None;
        }
        Some(Session { control, trace })
    }
}

/// Encerra a sessão. A thread dela termina sozinha.
pub fn stop() {
    let session = lock(&SESSION_NOW).take();
    if let Some(session) = session {
        GENERATION.fetch_add(1, Ordering::SeqCst);
        halt(session.control, PCWSTR::null());
        let _ = unsafe { CloseTrace(session.trace) };
        *lock(&LOG) = Log::default();
    }
}

/// A cada tique: liga a sessão quando alguém olha e a desliga quando ninguém olha mais.
pub fn tick(wanted: bool) {
    let mut times = lock(&TIMES);
    if !wanted {
        if times.0.is_some_and(|at| at.elapsed() > IDLE) {
            times.0 = None;
            drop(times);
            stop();
        }
        return;
    }
    times.0 = Some(Instant::now());
    if times.1.is_some_and(|at| at.elapsed() < RETRY) || !crate::elevate::is_elevated() {
        return;
    }
    let mut session = lock(&SESSION_NOW);
    if session.is_none() {
        *session = begin();
        times.1 = session.is_none().then(Instant::now);
    }
}

/// Os que abriram e fecharam sem aparecer na lista. `known`: a lista tem este processo?
pub fn drain(known: impl Fn(u32, i64) -> bool) -> Vec<Brief> {
    let mut log = lock(&LOG);
    for ((pid, created), (_, seen)) in log.open.iter_mut().filter(|(_, (_, seen))| !seen) {
        *seen = known(*pid, *created);
    }
    let mut done = std::mem::take(&mut log.done);
    done.retain(|brief| !known(brief.pid, brief.created) && !log.listed.contains(&(brief.pid, brief.created)));
    drop(log);
    if done.is_empty() {
        return done;
    }
    let drives = drives();
    done.iter_mut().for_each(|brief| brief.path = with_drive(&brief.path, &drives));
    done
}

/// "\Device\HarddiskVolume3" → "C:", de cada letra.
pub fn drives() -> Vec<(String, String)> {
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    (0..26u8)
        .filter(|letter| mask >> letter & 1 != 0)
        .filter_map(|letter| {
            let drive = format!("{}:", (b'A' + letter) as char);
            let (name, mut target) = (crate::ui::wide(&drive), [0u16; 512]);
            let length = unsafe { QueryDosDeviceW(PCWSTR(name.as_ptr()), Some(&mut target)) };
            (length > 0).then(|| (String::from_utf16_lossy(&target[..target.iter().position(|&c| c == 0).unwrap_or(0)]), drive))
        })
        .collect()
}

pub fn with_drive(path: &str, drives: &[(String, String)]) -> String {
    drives.iter().filter(|(device, _)| !device.is_empty()).find_map(|(device, drive)| path.strip_prefix(device.as_str()).filter(|rest| rest.starts_with('\\')).map(|rest| format!("{drive}{rest}"))).unwrap_or_else(|| path.to_string())
}

/// O código com que um processo terminou: os grandes são erros do Windows, em hexadecimal.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_os_que_a_lista_nao_viu() {
        let mut log = Log::default();
        log.born(Brief { pid: 10, created: 1, path: "a".into(), ..Default::default() });
        log.born(Brief { pid: 11, created: 2, path: "b".into(), ..Default::default() });
        log.open.get_mut(&(11, 2)).unwrap().1 = true;
        // O número voltou a ser usado: a hora do nascimento é que separa um do outro.
        log.ended(10, 9, 9, None);
        log.ended(10, 1, 5, Some(1));
        log.ended(11, 2, 6, Some(0));
        assert_eq!(log.done, [Brief { pid: 10, created: 1, ended: 5, path: "a".into(), code: Some(1), ..Default::default() }]);
        assert!(log.open.is_empty());
    }

    #[test]
    fn caminho_e_codigo() {
        let drives = [("\\Device\\HarddiskVolume1".to_string(), "C:".to_string())];
        assert_eq!(with_drive("\\Device\\HarddiskVolume1\\a.exe", &drives), "C:\\a.exe");
        assert_eq!(with_drive("\\Device\\HarddiskVolume12\\a.exe", &drives), "\\Device\\HarddiskVolume12\\a.exe");
    }
}
