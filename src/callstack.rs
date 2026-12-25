//! Duas perguntas que só se fazem a pedido sobre uma thread: por onde ela passou até chegar
//! onde está (a pilha de chamadas) e o que a segura (a cadeia de espera).

use std::ffi::c_void;
use std::sync::Mutex;

use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::System::Diagnostics::Debug::{
    ADDRESS64, AddrModeFlat, CONTEXT, CONTEXT_FLAGS, CloseThreadWaitChainSession, GetThreadContext, GetThreadWaitChain, OPEN_THREAD_WAIT_CHAIN_SESSION_FLAGS,
    OpenThreadWaitChainSession, RegisterWaitChainCOMCallback, STACKFRAME64, SYMBOL_INFOW, WAITCHAIN_NODE_INFO, WAIT_CHAIN_THREAD_OPTIONS, WCT_MAX_NODE_COUNT,
};
#[cfg(target_pointer_width = "64")]
use windows::Win32::System::Diagnostics::Debug::{WOW64_CONTEXT, WOW64_CONTEXT_FLAGS, Wow64GetThreadContext};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    GetProcessIdOfThread, OpenThread, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION,
    THREAD_SUSPEND_RESUME,
};
use windows::core::{BOOL, PCWSTR, s, w};

use crate::process::{self, Owned};
use crate::sheet::{Cell, Page, Shape, ours, raw, row, value};

pub const STACK: Shape = Shape {
    key: "threads.stack",
    columns: &[("Nº", 44, true), ("Função", 330, false), ("Módulo", 150, false), ("Endereço", 130, false)],
    every: 0,
    folders: false,
};

pub const CHAIN: Shape = Shape { key: "threads.chain", columns: &[("Item", 210, false), ("Estado", 150, false), ("Detalhe", 280, false)], every: 3, folders: false };

/// A dbghelp atende um de cada vez, no programa inteiro.
pub static DEBUG_HELP: Mutex<()> = Mutex::new(());

/// Para não seguir para sempre uma pilha estragada.
const MOST: usize = 256;

type Walk = unsafe extern "system" fn(
    u32,
    HANDLE,
    HANDLE,
    *mut STACKFRAME64,
    *mut c_void,
    *const c_void,
    *const c_void,
    *const c_void,
    *const c_void,
) -> BOOL;

/// As funções da dbghelp, achadas só quando alguém pede uma pilha.
struct Library {
    options: unsafe extern "system" fn(u32) -> u32,
    start: unsafe extern "system" fn(HANDLE, PCWSTR, BOOL) -> BOOL,
    end: unsafe extern "system" fn(HANDLE) -> BOOL,
    walk: Walk,
    table: *const c_void,
    base: *const c_void,
    name: unsafe extern "system" fn(HANDLE, u64, *mut u64, *mut SYMBOL_INFOW) -> BOOL,
}

impl Library {
    fn load() -> Option<Self> {
        unsafe {
            let library: HMODULE = LoadLibraryW(w!("dbghelp.dll")).ok()?;
            // SAFETY: cada função tem a assinatura que a dbghelp.h documenta.
            Some(Self {
                options: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(u32) -> u32>(GetProcAddress(library, s!("SymSetOptions"))?),
                start: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(HANDLE, PCWSTR, BOOL) -> BOOL>(GetProcAddress(library, s!("SymInitializeW"))?),
                end: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(HANDLE) -> BOOL>(GetProcAddress(library, s!("SymCleanup"))?),
                walk: std::mem::transmute::<unsafe extern "system" fn() -> isize, Walk>(GetProcAddress(library, s!("StackWalk64"))?),
                table: GetProcAddress(library, s!("SymFunctionTableAccess64"))? as *const c_void,
                base: GetProcAddress(library, s!("SymGetModuleBase64"))? as *const c_void,
                name: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(HANDLE, u64, *mut u64, *mut SYMBOL_INFOW) -> BOOL>(GetProcAddress(library, s!("SymFromAddrW"))?),
            })
        }
    }
}

/// A thread parada enquanto isto viver.
struct Paused(HANDLE);

impl Drop for Paused {
    fn drop(&mut self) {
        unsafe { ResumeThread(self.0) };
    }
}

/// O espaço dos registradores, alinhado como o processador pede.
#[repr(C, align(16))]
struct Registers<T>(T);

fn flat(offset: u64) -> ADDRESS64 {
    ADDRESS64 { Offset: offset, Segment: 0, Mode: AddrModeFlat }
}

/// Os endereços da pilha, do mais recente ao mais antigo. A thread fica parada só enquanto
/// eles são lidos.
fn addresses(library: &Library, process: HANDLE, thread: HANDLE, foreign: bool) -> Result<Vec<u64>, String> {
    let last = || windows::core::Error::from_thread().message().trim_end().to_string();
    let mut frame = STACKFRAME64::default();
    let mut out = Vec::new();
    let mut step = |machine: u32, frame: &mut STACKFRAME64, context: *mut c_void| {
        while out.len() < MOST {
            let more = unsafe { (library.walk)(machine, process, thread, frame, context, std::ptr::null(), library.table, library.base, std::ptr::null()) };
            if !more.as_bool() || frame.AddrPC.Offset == 0 {
                break;
            }
            // Um passo que não sai do lugar é uma pilha quebrada.
            if out.last() == Some(&frame.AddrPC.Offset) && frame.AddrFrame.Offset == frame.AddrStack.Offset {
                break;
            }
            out.push(frame.AddrPC.Offset);
        }
    };
    if unsafe { SuspendThread(thread) } == u32::MAX {
        return Err(last());
    }
    let _paused = Paused(thread);
    #[cfg(target_pointer_width = "64")]
    if foreign {
        let mut context = Registers(WOW64_CONTEXT { ContextFlags: WOW64_CONTEXT_FLAGS(0x1_0007), ..Default::default() });
        unsafe { Wow64GetThreadContext(thread, &mut context.0) }.map_err(|_| last())?;
        (frame.AddrPC, frame.AddrFrame, frame.AddrStack) = (flat(context.0.Eip as u64), flat(context.0.Ebp as u64), flat(context.0.Esp as u64));
        step(0x014C, &mut frame, (&raw mut context.0).cast());
        return Ok(out);
    }
    #[cfg(target_pointer_width = "64")]
    {
        // CONTEXT_AMD64 com controle, inteiros e ponto flutuante.
        let mut context = Registers(CONTEXT { ContextFlags: CONTEXT_FLAGS(0x10_000B), ..Default::default() });
        unsafe { GetThreadContext(thread, &mut context.0) }.map_err(|_| last())?;
        (frame.AddrPC, frame.AddrFrame, frame.AddrStack) = (flat(context.0.Rip), flat(context.0.Rbp), flat(context.0.Rsp));
        step(0x8664, &mut frame, (&raw mut context.0).cast());
    }
    #[cfg(target_pointer_width = "32")]
    {
        let _ = foreign;
        let mut context = Registers(CONTEXT { ContextFlags: CONTEXT_FLAGS(0x1_0007), ..Default::default() });
        unsafe { GetThreadContext(thread, &mut context.0) }.map_err(|_| last())?;
        (frame.AddrPC, frame.AddrFrame, frame.AddrStack) = (flat(context.0.Eip as u64), flat(context.0.Ebp as u64), flat(context.0.Esp as u64));
        step(0x014C, &mut frame, (&raw mut context.0).cast());
    }
    Ok(out)
}

/// O nome da função em que um endereço cai e quantos bytes depois do começo dela.
fn function(library: &Library, process: HANDLE, address: u64) -> Option<(String, u64)> {
    const LETTERS: usize = 512;
    let mut space = vec![0u64; (size_of::<SYMBOL_INFOW>() + LETTERS * 2).div_ceil(8)];
    let symbol = space.as_mut_ptr() as *mut SYMBOL_INFOW;
    let mut after = 0u64;
    // SAFETY: a estrutura e o nome que vem depois dela cabem em `space`.
    unsafe {
        (*symbol).SizeOfStruct = size_of::<SYMBOL_INFOW>() as u32;
        (*symbol).MaxNameLen = LETTERS as u32;
        if !(library.name)(process, address, &mut after, symbol).as_bool() {
            return None;
        }
        let name = std::slice::from_raw_parts((&raw const (*symbol).Name).cast::<u16>(), ((*symbol).NameLen as usize).min(LETTERS));
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        Some((String::from_utf16_lossy(&name[..end]), after))
    }
}

/// A pilha de chamadas de uma thread, uma função por linha.
pub fn stack(pid: u32, thread: u32) -> Page {
    match walk(pid, thread) {
        Ok(rows) if rows.is_empty() => Page::notice("O Windows não deixou seguir a pilha desta thread."),
        Ok(rows) => Page { rows: rows.into_iter().enumerate().map(|(i, [function, module, address])| row("", [value((i + 1).to_string(), i as f64), function, module, address])).collect(), pending: false },
        Err(text) => Page::notice(text),
    }
}

fn walk(pid: u32, thread: u32) -> Result<Vec<[Cell; 3]>, String> {
    let text = |e: windows::core::Error| e.message().trim_end().to_string();
    if pid == std::process::id() {
        // Parar uma thread nossa poderia parar a que faz a leitura.
        return Err("O programa não consegue ler a própria pilha.".to_string());
    }
    let same = crate::memory::same_bits(pid);
    if !same && cfg!(target_pointer_width = "32") {
        return Err("A versão de 32 bits não consegue ler a pilha de um processo de 64 bits.".to_string());
    }
    let process = process::open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ).map_err(text)?;
    let thread = Owned(unsafe { OpenThread(THREAD_GET_CONTEXT | THREAD_SUSPEND_RESUME | THREAD_QUERY_INFORMATION, false, thread) }.map_err(text)?);
    if unsafe { GetProcessIdOfThread(thread.0) } != pid {
        return Err("A thread não existe mais.".to_string());
    }
    let modules = process::modules(pid).unwrap_or_default();
    let _one = DEBUG_HELP.lock().unwrap_or_else(|broken| broken.into_inner());
    let library = Library::load().ok_or("A dbghelp.dll não tem o que é preciso para ler a pilha.")?;
    // Nomes sem enfeite, carga só quando preciso, sem caixas de erro, os módulos de 32 bits
    // também, e sem o caminho de símbolos do ambiente, que poderia ir à internet.
    unsafe { (library.options)(0x2 | 0x4 | 0x200 | 0x1000 | 0x2000 | 0x8_0000) };
    let mut folder = vec![0u16; 260];
    let length = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut folder)) } as usize;
    folder.truncate(length.min(259));
    folder.push(0);
    if !unsafe { (library.start)(process.0, PCWSTR(folder.as_ptr()), true.into()) }.as_bool() {
        return Err(text(windows::core::Error::from_thread()));
    }
    let found = addresses(&library, process.0, thread.0, !same);
    let rows = found.map(|list| {
        list.into_iter()
            .map(|address| {
                let module = modules.iter().find(|module| address >= module.base as u64 && address < module.base as u64 + module.size as u64);
                let name = match (function(&library, process.0, address), module) {
                    (Some((name, 0)), _) => name,
                    (Some((name, after)), _) => format!("{name}+0x{after:x}"),
                    (None, Some(module)) => format!("{}+0x{:x}", module.name, address - module.base as u64),
                    (None, None) => format!("0x{address:x}"),
                };
                [raw(name), raw(module.map_or(String::new(), |module| module.name.clone())), raw(format!("0x{address:012X}"))]
            })
            .collect()
    });
    unsafe {
        let _ = (library.end)(process.0);
    }
    rows
}

// --- A cadeia de espera ----------------------------------------------------------------------------

/// O que uma thread pode estar esperando (WCT_OBJECT_TYPE).
fn wait_kind(kind: i32) -> &'static str {
    match kind {
        1 => "Seção crítica",
        2 => "Resposta a uma mensagem",
        3 => "Mutex",
        4 => "Porta de comunicação (ALPC)",
        5 => "Chamada COM",
        6 => "Fim de outra thread",
        7 => "Fim de um processo",
        8 => "Thread",
        9 => "Partida de um objeto COM",
        11 => "Resposta da rede",
        12 => "Resposta de uma pasta de rede",
        _ => "Outro objeto",
    }
}

fn wait_state(state: i32) -> &'static str {
    match state {
        1 => "Sem acesso",
        2 => "Executando",
        3 => "Parada, esperando",
        4 | 5 => "Só se sabe o processo",
        6 => "Ocupado por outra",
        7 => "Livre",
        8 => "Abandonado",
        10 => "Não deu para ler",
        _ => "",
    }
}

/// Quem segura cada thread parada de um processo: só as cadeias que dizem algo.
pub fn chains(pid: u32) -> Page {
    let mut rows = Vec::new();
    // Um programa com milhares de threads não vale milhares de perguntas.
    for thread in crate::actions::threads_of(pid).into_iter().take(256) {
        match links(thread) {
            Ok((nodes, cycle)) if nodes.len() > 1 || cycle => {
                let group = crate::lang::tr(&format!("Thread {thread}")).into_owned();
                rows.extend(told(nodes, cycle).into_iter().map(|link| crate::sheet::Row { group: group.clone(), ..link }));
            }
            Ok(_) => {}
            // Sem a função não há o que perguntar às outras; uma thread que acabou não conta.
            Err(None) => return Page::notice(NO_CHAIN),
            Err(Some(_)) => {}
        }
    }
    if rows.is_empty() { Page::notice("Nenhuma thread deste processo espera por outra que o Windows saiba dizer qual é.") } else { Page { rows, pending: false } }
}

/// De quem a thread depende, elo por elo.
pub fn chain(thread: u32) -> Page {
    match links(thread) {
        Ok((nodes, cycle)) => {
            let (alone, runs) = (nodes.len() == 1, nodes.first().is_some_and(|node| node.ObjectStatus.0 == 2));
            let mut rows = told(nodes, cycle);
            if alone {
                // Sozinha, "executando" só quer dizer que nada conhecido a segura.
                if runs {
                    rows[0].cells[1] = ours("");
                }
                rows.push(row("", [ours("Não espera por outra thread")]));
            }
            Page { rows, pending: false }
        }
        Err(None) => Page::notice(NO_CHAIN),
        Err(Some(text)) => Page::notice(text),
    }
}

const NO_CHAIN: &str = "Este Windows não informa a cadeia de espera.";

fn told(nodes: Vec<WAITCHAIN_NODE_INFO>, cycle: bool) -> Vec<crate::sheet::Row> {
    let mut rows: Vec<_> = nodes.iter().map(link).collect();
    if cycle {
        rows.push(row("", [ours("Impasse"), ours("Nenhuma sai do lugar"), ours("As threads esperam umas pelas outras em círculo.")]));
    }
    rows
}

/// Os elos da cadeia de uma thread, e se ela fecha em círculo. `Err(None)`: o Windows não tem isto.
fn links(thread: u32) -> Result<(Vec<WAITCHAIN_NODE_INFO>, bool), Option<String>> {
    // Sem isto, as esperas por chamadas COM apareceriam como desconhecidas.
    static COM: std::sync::Once = std::sync::Once::new();
    COM.call_once(|| unsafe {
        if let Ok(library) = LoadLibraryW(w!("ole32.dll"))
            && let (Some(call), Some(activation)) = (GetProcAddress(library, s!("CoGetCallState")), GetProcAddress(library, s!("CoGetActivationState")))
        {
            RegisterWaitChainCOMCallback(std::mem::transmute(call), std::mem::transmute(activation));
        }
    });
    let mut nodes = [WAITCHAIN_NODE_INFO::default(); WCT_MAX_NODE_COUNT as usize];
    let (mut count, mut cycle) = (nodes.len() as u32, BOOL::default());
    let done = unsafe {
        let session = OpenThreadWaitChainSession(OPEN_THREAD_WAIT_CHAIN_SESSION_FLAGS(0), None);
        if session.is_null() {
            return Err(None);
        }
        // Também o que passa por outros processos: seções críticas, COM e o resto.
        let done = GetThreadWaitChain(session, None, WAIT_CHAIN_THREAD_OPTIONS(7), thread, &mut count, nodes.as_mut_ptr(), &mut cycle);
        CloseThreadWaitChainSession(session);
        done
    };
    done.map_err(|error| Some(error.message().trim_end().to_string()))?;
    Ok((nodes[..(count as usize).min(nodes.len())].to_vec(), cycle.as_bool()))
}

fn link(node: &WAITCHAIN_NODE_INFO) -> crate::sheet::Row {
    let (kind, state) = (node.ObjectType.0, node.ObjectStatus.0);
    if kind == 8 {
        // SAFETY: nos elos do tipo thread, a união guarda os números dela.
        let thread = unsafe { node.Anonymous.ThreadObject };
        let program = process::image(thread.ProcessId).0.map_or(String::new(), |path| path.rsplit('\\').next().unwrap_or("").to_string());
        let title = if thread.ThreadId != 0 { format!("Thread {}", thread.ThreadId) } else { "Processo".to_string() };
        let mut detail = format!("{program} (PID {})", thread.ProcessId);
        if thread.WaitTime > 0 && state == 3 {
            detail += &format!(" · há {} s", crate::perf::thousands(thread.WaitTime as u64 / 1000));
        }
        return row("", [ours(title), ours(wait_state(state)), ours(detail)]);
    }
    // SAFETY: nos outros, um nome terminado em zero, quando há.
    let name = unsafe { node.Anonymous.LockObject.ObjectName };
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    row("", [ours(wait_kind(kind)), ours(wait_state(state)), raw(String::from_utf16_lossy(&name[..end]))])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elos_da_cadeia() {
        use windows::Win32::System::Diagnostics::Debug::{WAITCHAIN_NODE_INFO_0, WAITCHAIN_NODE_INFO_0_0, WCT_OBJECT_STATUS, WCT_OBJECT_TYPE};
        let mut name = [0u16; 128];
        name[0] = b'M' as u16;
        let node = WAITCHAIN_NODE_INFO {
            ObjectType: WCT_OBJECT_TYPE(3),
            ObjectStatus: WCT_OBJECT_STATUS(6),
            Anonymous: WAITCHAIN_NODE_INFO_0 { LockObject: WAITCHAIN_NODE_INFO_0_0 { ObjectName: name, ..Default::default() } },
        };
        assert_eq!(link(&node), row("", [ours("Mutex"), ours("Ocupado por outra"), raw("M")]));
    }

    #[test]
    fn pilha_e_cadeia_desta_maquina() {
        let Ok(mut child) = std::process::Command::new("ping").args(["-n", "4", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn() else { return };
        std::thread::sleep(std::time::Duration::from_millis(500));
        for thread in crate::actions::all_threads().remove(&child.id()).unwrap_or_default() {
            for line in stack(child.id(), thread).rows.iter().chain(&chain(thread).rows) {
                println!("{:?}", line.cells.iter().map(|cell| cell.text.as_str()).collect::<Vec<_>>());
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
