//! Ações além do básico sobre processos, janelas, serviços, conexões e rede:
//! os "sinais" que o Windows tem (pedir para fechar, WM_QUIT, Ctrl+C,
//! Ctrl+Break, fim de sessão, objeto de trabalho), prioridades de E/S e de
//! memória, modo de eficiência, despejo de memória, estado e opacidade de
//! janelas, configuração de serviços, encerramento de conexão TCP e as
//! ferramentas de rede.
//!
//! Não depende do resto do programa: dá para exercitar à parte.

use std::ffi::c_void;
use std::iter::once;

use crate::compat::{GetProcessInformation, SetProcessInformation};

use windows::Win32::Foundation::{
    CloseHandle, COLORREF, ERROR_INVALID_PARAMETER, FILETIME, GENERIC_WRITE, HANDLE, HMODULE, HWND, LPARAM, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::NetworkManagement::IpHelper::{MIB_TCPROW_LH, MIB_TCPROW_LH_0, SetTcpEntry};
use windows::Win32::Storage::FileSystem::{CREATE_ALWAYS, CreateFileW, DeleteFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE};
use windows::Win32::System::Console::{AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService, DeleteService, ENUM_SERVICE_TYPE, OpenSCManagerW,
    OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_ERROR, SERVICE_START_TYPE,
    SERVICE_STATUS,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, GetExitCodeProcess, GetProcessPriorityBoost, GetProcessTimes,
    MEMORY_PRIORITY, MEMORY_PRIORITY_INFORMATION, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_DUP_HANDLE, PROCESS_INFORMATION,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_SET_QUOTA, PROCESS_TERMINATE, PROCESS_VM_READ, ProcessMemoryPriority, ProcessPowerThrottling, STARTUPINFOW,
    SetProcessPriorityBoost, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GW_OWNER, GetWindow, GetWindowLongPtrW, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, IsWindowVisible,
    LWA_ALPHA, PostMessageW, PostThreadMessageW, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageTimeoutW,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync, SHOW_WINDOW_CMD, WM_CLOSE, WM_ENDSESSION,
    WM_QUERYENDSESSION, WM_QUIT, WS_EX_LAYERED, WS_EX_TOPMOST,
};
use windows::core::{BOOL, Error, PCSTR, PCWSTR, PWSTR, Result};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(once(0)).collect()
}

/// Identificador que se fecha sozinho.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Abre o processo conferindo que o PID ainda é do mesmo que estava na lista
/// (`create` = 0 dispensa a conferência).
fn open_same(pid: u32, create: i64, access: PROCESS_ACCESS_RIGHTS) -> Result<Owned> {
    let handle = unsafe { OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map(Owned)? };
    if create != 0 {
        let mut times = [FILETIME::default(); 4];
        unsafe { GetProcessTimes(handle.0, &mut times[0], &mut times[1], &mut times[2], &mut times[3])? };
        let born = (times[0].dwHighDateTime as i64) << 32 | times[0].dwLowDateTime as i64;
        if born != create {
            return Err(Error::from(ERROR_INVALID_PARAMETER));
        }
    }
    Ok(handle)
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(process: HANDLE, class: u32, buffer: *mut c_void, length: u32, return_length: *mut u32) -> i32;
    fn NtSetInformationProcess(process: HANDLE, class: u32, buffer: *const c_void, length: u32) -> i32;
}

fn nt(status: i32) -> Result<()> {
    if status < 0 { Err(Error::from_hresult(windows::core::HRESULT(status | 0x1000_0000))) } else { Ok(()) }
}

// --- Sinais ---------------------------------------------------------------------

/// As janelas de primeiro nível do processo (visíveis ou não).
pub fn windows_of(pid: u32) -> Vec<HWND> {
    struct Search {
        pid: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(lparam.0 as *mut Search);
            let mut owner = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut owner));
            if owner == search.pid {
                search.found.push(hwnd);
            }
        }
        BOOL::from(true)
    }
    let mut search = Search { pid, found: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut search as *mut _ as isize));
    }
    search.found
}

/// As threads do processo.
pub fn threads_of(pid: u32) -> Vec<u32> {
    let mut threads = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map(Owned) else { return threads };
        let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(snapshot.0, &mut entry).is_ok();
        while more {
            if entry.th32OwnerProcessID == pid {
                threads.push(entry.th32ThreadID);
            }
            more = Thread32Next(snapshot.0, &mut entry).is_ok();
        }
    }
    threads
}

/// Pede para fechar, como o X: WM_CLOSE em cada janela principal (visível e
/// sem dona). Devolve quantas janelas receberam o pedido.
pub fn close_windows(pid: u32) -> usize {
    let mut sent = 0;
    for hwnd in windows_of(pid) {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() && GetWindow(hwnd, GW_OWNER).is_err() && PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() {
                sent += 1;
            }
        }
    }
    sent
}

/// WM_QUIT na fila de cada thread: encerra o laço de mensagens sem passar
/// pelas janelas. Devolve quantas threads tinham fila para receber.
pub fn post_quit(pid: u32) -> usize {
    threads_of(pid).into_iter().filter(|&thread| unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)).is_ok() }).count()
}

/// O aviso que o Windows dá ao desligar: pergunta (WM_QUERYENDSESSION) e, a
/// quem aceitar, avisa o fim (WM_ENDSESSION). Devolve (janelas avisadas, recusas).
pub fn end_session(pid: u32) -> (usize, usize) {
    let (mut told, mut refused) = (0, 0);
    for hwnd in windows_of(pid) {
        unsafe {
            if GetWindow(hwnd, GW_OWNER).is_ok() {
                continue;
            }
            let mut answer = 0usize;
            let asked = SendMessageTimeoutW(hwnd, WM_QUERYENDSESSION, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 3000, Some(&mut answer));
            if asked.0 != 0 && answer == 0 {
                refused += 1;
                continue;
            }
            let _ = SendMessageTimeoutW(hwnd, WM_ENDSESSION, WPARAM(1), LPARAM(0), SMTO_ABORTIFHUNG, 3000, None);
            told += 1;
        }
    }
    (told, refused)
}

unsafe extern "system" fn ignore_console_event(_: u32) -> BOOL {
    BOOL::from(true)
}

/// Ctrl+C (ou Ctrl+Break) no console do processo, como no teclado. Vale para
/// todos os programas ligados ao mesmo console.
pub fn console_event(pid: u32, ctrl_break: bool) -> std::result::Result<(), String> {
    unsafe {
        // Só dá para estar ligado a um console por vez (o nosso, se houver, sai).
        let _ = FreeConsole();
        AttachConsole(pid).map_err(|e| format!("O processo não tem console para receber o sinal ({}).", e.message().trim_end()))?;
        // Estamos no mesmo console: o sinal chega aqui também e é ignorado.
        let _ = SetConsoleCtrlHandler(Some(ignore_console_event), true);
        let sent = GenerateConsoleCtrlEvent(u32::from(ctrl_break), 0);
        // O sinal é entregue numa thread nova de cada processo; espera chegar.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let _ = FreeConsole();
        let _ = SetConsoleCtrlHandler(Some(ignore_console_event), false);
        sent.map_err(|e| format!("O console não aceitou o sinal ({}).", e.message().trim_end()))
    }
}

/// Finaliza pondo o processo num objeto de trabalho e encerrando o objeto:
/// alcança o que o TerminateProcess direto às vezes não alcança.
pub fn kill_by_job(pid: u32, create: i64) -> Result<()> {
    let process = open_same(pid, create, PROCESS_SET_QUOTA | PROCESS_TERMINATE)?;
    unsafe {
        let job = Owned(CreateJobObjectW(None, PCWSTR::null())?);
        AssignProcessToJobObject(job.0, process.0)?;
        TerminateJobObject(job.0, 1)
    }
}

// --- Prioridades e modos --------------------------------------------------------

/// O que o menu marca: prioridade de E/S (0 muito baixa, 1 baixa, 2 normal),
/// prioridade de memória (1 a 5), modo de eficiência e impulso de prioridade.
#[derive(Default, Clone, Copy)]
pub struct State {
    pub io: Option<u32>,
    pub memory: Option<u32>,
    pub eco: Option<bool>,
    pub boost: Option<bool>,
}

const IO_PRIORITY: u32 = 33; // ProcessIoPriority
const THROTTLE_SPEED: u32 = 1; // PROCESS_POWER_THROTTLING_EXECUTION_SPEED

pub fn state(pid: u32) -> State {
    let mut state = State::default();
    let Ok(process) = open_same(pid, 0, PROCESS_QUERY_LIMITED_INFORMATION) else { return state };
    unsafe {
        let mut io = 0u32;
        if NtQueryInformationProcess(process.0, IO_PRIORITY, &mut io as *mut _ as *mut c_void, 4, std::ptr::null_mut()) >= 0 {
            state.io = Some(io);
        }
        let mut memory = MEMORY_PRIORITY_INFORMATION::default();
        if GetProcessInformation(process.0, ProcessMemoryPriority, &mut memory as *mut _ as *mut c_void, size_of_val(&memory) as u32).is_ok() {
            state.memory = Some(memory.MemoryPriority.0);
        }
        let mut throttle = PROCESS_POWER_THROTTLING_STATE { Version: 1, ..Default::default() };
        if GetProcessInformation(process.0, ProcessPowerThrottling, &mut throttle as *mut _ as *mut c_void, size_of_val(&throttle) as u32).is_ok() {
            state.eco = Some(throttle.StateMask & THROTTLE_SPEED != 0);
        }
        let mut disabled = BOOL::default();
        if GetProcessPriorityBoost(process.0, &mut disabled).is_ok() {
            state.boost = Some(!disabled.as_bool());
        }
    }
    state
}

/// Prioridade de E/S: 0 muito baixa, 1 baixa, 2 normal.
pub fn set_io_priority(pid: u32, create: i64, priority: u32) -> Result<()> {
    let process = open_same(pid, create, PROCESS_SET_INFORMATION)?;
    nt(unsafe { NtSetInformationProcess(process.0, IO_PRIORITY, &priority as *const _ as *const c_void, 4) })
}

/// Prioridade de memória: 1 (as páginas saem da RAM primeiro) a 5 (normal).
pub fn set_memory_priority(pid: u32, create: i64, priority: u32) -> Result<()> {
    let process = open_same(pid, create, PROCESS_SET_INFORMATION)?;
    let info = MEMORY_PRIORITY_INFORMATION { MemoryPriority: MEMORY_PRIORITY(priority) };
    unsafe { SetProcessInformation(process.0, ProcessMemoryPriority, &info as *const _ as *const c_void, size_of_val(&info) as u32) }
}

/// Modo de eficiência (EcoQoS): o Windows roda o processo nos núcleos
/// econômicos e em frequência baixa.
pub fn set_eco(pid: u32, create: i64, on: bool) -> Result<()> {
    let process = open_same(pid, create, PROCESS_SET_INFORMATION)?;
    let info = PROCESS_POWER_THROTTLING_STATE { Version: 1, ControlMask: THROTTLE_SPEED, StateMask: if on { THROTTLE_SPEED } else { 0 } };
    unsafe { SetProcessInformation(process.0, ProcessPowerThrottling, &info as *const _ as *const c_void, size_of_val(&info) as u32) }
}

/// Impulso de prioridade: o empurrão que o Windows dá à thread que acabou de
/// receber entrada ou terminar uma espera.
pub fn set_boost(pid: u32, create: i64, on: bool) -> Result<()> {
    let process = open_same(pid, create, PROCESS_SET_INFORMATION)?;
    unsafe { SetProcessPriorityBoost(process.0, !on) }
}

// --- Despejo de memória ---------------------------------------------------------

/// Grava um despejo do processo (.dmp) para abrir num depurador. `full` inclui
/// toda a memória; sem ele vão só pilhas, módulos e identificadores.
pub fn dump(pid: u32, create: i64, file: &str, full: bool) -> std::result::Result<(), String> {
    type Write = unsafe extern "system" fn(HANDLE, u32, HANDLE, u32, *const c_void, *const c_void, *const c_void) -> BOOL;
    const NORMAL: u32 = 0x4 | 0x20 | 0x1000; // identificadores, módulos descarregados, dados das threads
    const FULL: u32 = NORMAL | 0x2 | 0x800; // toda a memória e o mapa dela
    let text = |e: Error| e.message().trim_end().to_string();
    unsafe {
        // Carregada só agora: a biblioteca não pesa em quem nunca faz despejo.
        let library = LoadLibraryW(PCWSTR(wide("dbghelp.dll").as_ptr())).map_err(text)?;
        let write: Write = std::mem::transmute(GetProcAddress(library, PCSTR(c"MiniDumpWriteDump".as_ptr() as *const u8)).ok_or("A dbghelp.dll não tem o MiniDumpWriteDump.")?);
        let process = open_same(pid, create, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_DUP_HANDLE).map_err(text)?;
        let path = wide(file);
        let output = CreateFileW(PCWSTR(path.as_ptr()), GENERIC_WRITE.0, FILE_SHARE_MODE(0), None, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, None).map(Owned).map_err(text)?;
        let done = write(process.0, pid, output.0, if full { FULL } else { NORMAL }, std::ptr::null(), std::ptr::null(), std::ptr::null());
        let error = Error::from_thread();
        drop(output);
        if !done.as_bool() {
            let _ = DeleteFileW(PCWSTR(path.as_ptr()));
            return Err(text(error));
        }
    }
    Ok(())
}

// --- Janelas --------------------------------------------------------------------

/// Minimiza, maximiza, restaura, esconde ou mostra (`SW_*`), sem esperar a janela.
pub fn show_window(hwnd: HWND, command: i32) {
    unsafe {
        let _ = ShowWindowAsync(hwnd, SHOW_WINDOW_CMD(command));
    }
}

pub fn is_topmost(hwnd: HWND) -> bool {
    unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
}

pub fn is_visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() }
}

pub fn set_topmost(hwnd: HWND, on: bool) -> Result<()> {
    unsafe { SetWindowPos(hwnd, Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }
}

/// Opacidade da janela inteira, de 10 a 100 %.
pub fn set_opacity(hwnd: HWND, percent: u32) -> Result<()> {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let layered = style as u32 & WS_EX_LAYERED.0 != 0;
        if !layered {
            if percent >= 100 {
                return Ok(()); // já é opaca
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as crate::compat::WindowLong);
        }
        SetLayeredWindowAttributes(hwnd, COLORREF(0), (percent.clamp(10, 100) * 255 / 100) as u8, LWA_ALPHA)
    }
}

// --- Serviços -------------------------------------------------------------------

fn with_service<T>(name: &str, access: u32, action: impl FnOnce(windows::Win32::System::Services::SC_HANDLE) -> Result<T>) -> std::result::Result<T, String> {
    let failure = |what: &str, e: Error| format!("{what} \"{name}\": {}", e.message().trim_end());
    unsafe {
        let manager = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(|e| failure("Não foi possível abrir o gerenciador para", e))?;
        let service = OpenServiceW(manager, PCWSTR(wide(name).as_ptr()), access);
        let _ = CloseServiceHandle(manager);
        let service = service.map_err(|e| failure("Não foi possível abrir o serviço", e))?;
        let result = action(service).map_err(|e| failure("O Windows recusou a mudança em", e));
        let _ = CloseServiceHandle(service);
        result
    }
}

/// O serviço aceita ser pausado e continuado?
pub fn service_pausable(name: &str) -> bool {
    with_service(name, 0x0004, |service| unsafe {
        let mut status = SERVICE_STATUS::default();
        QueryServiceStatus(service, &mut status)?;
        Ok(status.dwControlsAccepted & 0x2 != 0)
    })
    .unwrap_or(false)
}

/// Pausa (`true`) ou continua o serviço.
pub fn service_pause(name: &str, pause: bool) -> std::result::Result<(), String> {
    with_service(name, 0x0040, |service| unsafe {
        let mut status = SERVICE_STATUS::default();
        ControlService(service, if pause { 2 } else { 3 }, &mut status)
    })
}

/// Tipo de inicialização: 2 automático, 3 manual, 4 desativado; `delayed` =
/// automático com atraso.
pub fn service_start_type(name: &str, start: u32, delayed: bool) -> std::result::Result<(), String> {
    const NO_CHANGE: u32 = 0xFFFF_FFFF;
    with_service(name, 0x0002, |service| unsafe {
        ChangeServiceConfigW(
            service,
            ENUM_SERVICE_TYPE(NO_CHANGE),
            SERVICE_START_TYPE(start),
            SERVICE_ERROR(NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )?;
        if start == 2 {
            // Drivers não têm o atraso: o erro deles aqui não conta.
            let flag = i32::from(delayed);
            let _ = ChangeServiceConfig2W(service, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(&flag as *const _ as *const c_void));
        }
        Ok(())
    })
}

/// Marca o serviço para exclusão (some quando parar e ninguém mais o tiver aberto).
pub fn service_delete(name: &str) -> std::result::Result<(), String> {
    with_service(name, 0x0001_0000, |service| unsafe { DeleteService(service) })
}

// --- Conexões e rede ------------------------------------------------------------

/// Derruba uma conexão TCP IPv4 (o Windows só oferece isso para IPv4).
pub fn close_tcp(local: &str, local_port: u16, remote: &str, remote_port: u16) -> std::result::Result<(), String> {
    let address = |text: &str| text.parse::<std::net::Ipv4Addr>().map(|ip| u32::from_ne_bytes(ip.octets())).map_err(|_| "Só conexões TCP IPv4 podem ser encerradas.".to_string());
    let row = MIB_TCPROW_LH {
        Anonymous: MIB_TCPROW_LH_0 { dwState: 12 }, // MIB_TCP_STATE_DELETE_TCB
        dwLocalAddr: address(local)?,
        dwLocalPort: u32::from(local_port.to_be()),
        dwRemoteAddr: address(remote)?,
        dwRemotePort: u32::from(remote_port.to_be()),
    };
    match unsafe { SetTcpEntry(&row) } {
        0 => Ok(()),
        5 | 317 => Err("O Windows só deixa encerrar conexões com o programa rodando como administrador.".to_string()),
        code => Err(format!("O Windows recusou encerrar a conexão (erro {code}).")),
    }
}

/// Esvazia o cache de nomes (o mesmo que `ipconfig /flushdns`).
pub fn flush_dns() -> std::result::Result<(), String> {
    type Flush = unsafe extern "system" fn() -> BOOL;
    unsafe {
        let library: HMODULE = LoadLibraryW(PCWSTR(wide("dnsapi.dll").as_ptr())).map_err(|e| e.message().trim_end().to_string())?;
        let flush: Flush = std::mem::transmute(GetProcAddress(library, PCSTR(c"DnsFlushResolverCache".as_ptr() as *const u8)).ok_or("A dnsapi.dll não tem o DnsFlushResolverCache.")?);
        if flush().as_bool() { Ok(()) } else { Err("O Windows não esvaziou o cache de nomes.".to_string()) }
    }
}

/// Roda um comando sem janela e espera terminar (até `seconds`). Devolve o
/// código de saída. Pode demorar: chamar fora da thread da interface.
pub fn run_hidden(command_line: &str, seconds: u32) -> std::result::Result<u32, String> {
    let mut command = wide(command_line);
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut created = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(PCWSTR::null(), Some(PWSTR(command.as_mut_ptr())), None, None, false, CREATE_NO_WINDOW, None, PCWSTR::null(), &startup, &mut created)
            .map_err(|e| format!("Não foi possível executar \"{command_line}\": {}", e.message().trim_end()))?;
        let (process, _thread) = (Owned(created.hProcess), Owned(created.hThread));
        if WaitForSingleObject(process.0, seconds * 1000) == WAIT_TIMEOUT {
            return Err(format!("\"{command_line}\" não terminou em {seconds} s (continua rodando)."));
        }
        let mut code = 0u32;
        GetExitCodeProcess(process.0, &mut code).map_err(|e| e.message().trim_end().to_string())?;
        Ok(code)
    }
}

/// Liga ou desliga a interface de rede (precisa de administrador).
pub fn set_interface_enabled(name: &str, on: bool) -> std::result::Result<(), String> {
    let state = if on { "enabled" } else { "disabled" };
    match run_hidden(&format!("netsh interface set interface name=\"{name}\" admin={state}"), 30)? {
        0 => Ok(()),
        code => Err(format!("O netsh recusou mudar a interface \"{name}\" (código {code}). É preciso rodar como administrador.")),
    }
}

/// Libera e pede de novo o endereço da interface ao DHCP.
pub fn renew_address(name: &str) -> std::result::Result<(), String> {
    let _ = run_hidden(&format!("ipconfig /release \"{name}\""), 30);
    match run_hidden(&format!("ipconfig /renew \"{name}\""), 60)? {
        0 => Ok(()),
        code => Err(format!("O ipconfig não renovou o endereço de \"{name}\" (código {code}). A interface usa DHCP e está conectada?")),
    }
}

// --- Threads --------------------------------------------------------------------

use windows::Win32::System::Diagnostics::ToolHelp::{MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateRemoteThread, GetProcessIdOfThread, GetThreadPriority, GetThreadTimes, IsWow64Process, OpenThread, PROCESS_CREATE_THREAD,
    PROCESS_VM_OPERATION, PROCESS_VM_WRITE, ResumeThread, SetThreadPriority, SuspendThread, THREAD_ACCESS_RIGHTS, THREAD_PRIORITY,
    THREAD_QUERY_INFORMATION, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_INFORMATION, THREAD_SUSPEND_RESUME, THREAD_TERMINATE,
    TerminateThread,
};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationThread(thread: HANDLE, class: u32, buffer: *mut c_void, length: u32, return_length: *mut u32) -> i32;
}

/// Uma thread do processo, como a janela de threads mostra.
#[derive(Clone, Default)]
pub struct Thread {
    pub id: u32,
    /// Prioridade base (0 a 31), como o agendador a vê.
    pub base_priority: i32,
    /// Prioridade relativa à classe do processo (−15 a 15), se deu para ler.
    pub priority: Option<i32>,
    /// Tempo de CPU (núcleo + usuário), em unidades de 100 ns.
    pub cpu: u64,
    /// Endereço em que a thread começou (0 = não deu para ler).
    pub start: usize,
    /// Processador em que o agendador prefere rodá-la.
    pub ideal: Option<u32>,
}

/// As threads do processo, com o que o Windows deixar ler de cada uma.
pub fn threads(pid: u32) -> Vec<Thread> {
    let mut list = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map(Owned) else { return list };
        let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(snapshot.0, &mut entry).is_ok();
        while more {
            if entry.th32OwnerProcessID == pid {
                let mut thread = Thread { id: entry.th32ThreadID, base_priority: entry.tpBasePri, ..Default::default() };
                let handle = OpenThread(THREAD_QUERY_INFORMATION, false, thread.id).or_else(|_| OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, thread.id)).map(Owned);
                if let Ok(handle) = handle {
                    let mut times = [FILETIME::default(); 4];
                    if GetThreadTimes(handle.0, &mut times[0], &mut times[1], &mut times[2], &mut times[3]).is_ok() {
                        let value = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
                        thread.cpu = value(times[2]) + value(times[3]);
                    }
                    let priority = GetThreadPriority(handle.0);
                    if priority != 0x7FFF_FFFF {
                        thread.priority = Some(priority);
                    }
                    thread.ideal = ideal_of(handle.0);
                    // ThreadQuerySetWin32StartAddress
                    let mut start = 0usize;
                    if NtQueryInformationThread(handle.0, 9, &mut start as *mut _ as *mut c_void, size_of::<usize>() as u32, std::ptr::null_mut()) >= 0 {
                        thread.start = start;
                    }
                }
                list.push(thread);
            }
            more = Thread32Next(snapshot.0, &mut entry).is_ok();
        }
    }
    list
}

/// Abre a thread conferindo que ela ainda é do processo esperado (o número
/// pode ter sido reaproveitado).
fn open_thread(pid: u32, thread: u32, access: THREAD_ACCESS_RIGHTS) -> Result<Owned> {
    let handle = unsafe { OpenThread(access | THREAD_QUERY_LIMITED_INFORMATION, false, thread).map(Owned)? };
    if unsafe { GetProcessIdOfThread(handle.0) } != pid {
        return Err(Error::from(ERROR_INVALID_PARAMETER));
    }
    Ok(handle)
}

/// Suspende (`true`) ou retoma a thread. Devolve quantas suspensões ela tinha.
pub fn thread_suspend(pid: u32, thread: u32, suspend: bool) -> Result<u32> {
    let handle = open_thread(pid, thread, THREAD_SUSPEND_RESUME)?;
    let before = unsafe { if suspend { SuspendThread(handle.0) } else { ResumeThread(handle.0) } };
    if before == u32::MAX { Err(Error::from_thread()) } else { Ok(before) }
}

pub fn thread_terminate(pid: u32, thread: u32) -> Result<()> {
    let handle = open_thread(pid, thread, THREAD_TERMINATE)?;
    unsafe { TerminateThread(handle.0, 1) }
}

/// Prioridade relativa: −15 ociosa, −2, −1, 0 normal, 1, 2, 15 tempo crítico.
pub fn thread_set_priority(pid: u32, thread: u32, priority: i32) -> Result<()> {
    let handle = open_thread(pid, thread, THREAD_SET_INFORMATION)?;
    unsafe { SetThreadPriority(handle.0, THREAD_PRIORITY(priority)) }
}

// --- Descarregar módulo -----------------------------------------------------------

/// O endereço em que o módulo (pelo caminho, sem diferenciar maiúsculas) está
/// carregado no processo.
pub fn module_base(pid: u32, path: &str) -> Option<usize> {
    let wanted = path.to_lowercase();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid).map(Owned).ok()?;
        let mut entry = MODULEENTRY32W { dwSize: size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
        let mut more = Module32FirstW(snapshot.0, &mut entry).is_ok();
        while more {
            let len = entry.szExePath.iter().position(|&c| c == 0).unwrap_or(entry.szExePath.len());
            if String::from_utf16_lossy(&entry.szExePath[..len]).to_lowercase() == wanted {
                return Some(entry.modBaseAddr as usize);
            }
            more = Module32NextW(snapshot.0, &mut entry).is_ok();
        }
    }
    None
}

/// Pede ao processo que solte o módulo: uma thread nova, dentro dele, chama
/// FreeLibrary. Devolve se o módulo saiu mesmo (o que o programa carregou na
/// partida, ou segura por mais de uma referência, continua lá).
pub fn unload_module(pid: u32, create: i64, path: &str) -> std::result::Result<bool, String> {
    let text = |e: Error| e.message().trim_end().to_string();
    let base = module_base(pid, path).ok_or("O módulo não está mais carregado nesse processo.")?;
    let access = PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_WRITE | PROCESS_VM_READ;
    let process = open_same(pid, create, access).map_err(text)?;
    unsafe {
        // Num processo com outro número de bits o FreeLibrary fica noutro
        // endereço: não dá para chamar a partir daqui.
        let mut wow = BOOL::default();
        let (ours, theirs) = (usize::BITS, IsWow64Process(process.0, &mut wow).map_or(usize::BITS, |()| crate::compat::process_bits(wow.as_bool())));
        if ours != theirs {
            return Err(format!("O processo é de {theirs} bits; este programa ({ours} bits) não consegue descarregar módulos dele."));
        }
        // A kernel32 fica no mesmo endereço em todos os processos de mesmos bits.
        let kernel = GetModuleHandleW(PCWSTR(wide("kernel32.dll").as_ptr())).map_err(text)?;
        let free = GetProcAddress(kernel, PCSTR(c"FreeLibrary".as_ptr() as *const u8)).ok_or("A kernel32 não tem o FreeLibrary.")?;
        let start: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(free);
        let thread = CreateRemoteThread(process.0, None, 0, Some(start), Some(base as *const c_void), 0, None).map(Owned).map_err(text)?;
        if WaitForSingleObject(thread.0, 5000) == WAIT_TIMEOUT {
            return Err("O processo não respondeu ao pedido em 5 s.".to_string());
        }
    }
    Ok(module_base(pid, path).is_none())
}

// --- Dados para as colunas ------------------------------------------------------------

/// "Sim" / "Não" ("" quando não deu para ler).
pub fn yes_no(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "Sim",
        Some(false) => "Não",
        None => "",
    }
}

pub fn io_text(priority: Option<u32>) -> &'static str {
    match priority {
        Some(0) => "Muito baixa",
        Some(1) => "Baixa",
        Some(2) => "Normal",
        Some(3) => "Alta",
        Some(4) => "Crítica",
        _ => "",
    }
}

pub fn memory_text(priority: Option<u32>) -> &'static str {
    match priority {
        Some(5) => "Normal",
        Some(4) => "Média",
        Some(3) => "Abaixo do normal",
        Some(2) => "Baixa",
        Some(1) => "Muito baixa",
        Some(0) => "Mínima",
        _ => "",
    }
}

/// Os processadores de uma máscara, em faixas: "0, 2–5, 12".
pub fn cpu_list(mask: u64) -> String {
    let mut out = String::new();
    let mut cpu = 0;
    while cpu < 64 {
        if mask >> cpu & 1 == 0 {
            cpu += 1;
            continue;
        }
        let first = cpu;
        while cpu < 64 && mask >> cpu & 1 != 0 {
            cpu += 1;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&if cpu - 1 > first { format!("{first}–{}", cpu - 1) } else { first.to_string() });
    }
    out
}

/// Todas as threads do sistema, por processo: um retrato só serve a todos.
pub fn all_threads() -> std::collections::HashMap<u32, Vec<u32>> {
    let mut map: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map(Owned) else { return map };
        let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(snapshot.0, &mut entry).is_ok();
        while more {
            map.entry(entry.th32OwnerProcessID).or_default().push(entry.th32ThreadID);
            more = Thread32Next(snapshot.0, &mut entry).is_ok();
        }
    }
    map
}

/// O processador ideal da thread: aquele em que o agendador do Windows
/// prefere rodá-la (e onde ela roda, salvo quando ele está ocupado).
fn ideal_of(thread: HANDLE) -> Option<u32> {
    // ThreadIdealProcessorEx devolve PROCESSOR_NUMBER { grupo: u16, número: u8, reservado: u8 }.
    let mut number = 0u32;
    let status = unsafe { NtQueryInformationThread(thread, 33, &mut number as *mut _ as *mut c_void, 4, std::ptr::null_mut()) };
    (status >= 0).then(|| (number & 0xFFFF) * 64 + (number >> 16 & 0xFF))
}

/// Máscara com os processadores ideais das threads dadas (até 128 threads,
/// para não pesar nos processos enormes).
pub fn ideal_mask(threads: &[u32]) -> u64 {
    let mut mask = 0u64;
    for &thread in threads.iter().take(128) {
        if let Ok(handle) = unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, thread).map(Owned) } {
            if let Some(cpu) = ideal_of(handle.0).filter(|cpu| *cpu < 64) {
                mask |= 1 << cpu;
            }
        }
    }
    mask
}

/// O que não muda na vida do processo: 32 ou 64 bits, se está num objeto de
/// trabalho e o nível de proteção.
#[derive(Default, Clone)]
pub struct Platform {
    pub bits: &'static str,
    pub in_job: Option<bool>,
    pub protection: &'static str,
}

pub fn platform(pid: u32) -> Platform {
    use windows::Win32::System::JobObjects::IsProcessInJob;
    let mut platform = Platform::default();
    let Ok(process) = open_same(pid, 0, PROCESS_QUERY_LIMITED_INFORMATION) else { return platform };
    unsafe {
        let mut wow = BOOL::default();
        if IsWow64Process(process.0, &mut wow).is_ok() {
            platform.bits = if crate::compat::process_bits(wow.as_bool()) == 32 { "32 bits" } else { "64 bits" };
        }
        let mut in_job = BOOL::default();
        if IsProcessInJob(process.0, None, &mut in_job).is_ok() {
            platform.in_job = Some(in_job.as_bool());
        }
        // ProcessProtectionLevelInfo
        let mut level = 0u32;
        let class = windows::Win32::System::Threading::PROCESS_INFORMATION_CLASS(7);
        if GetProcessInformation(process.0, class, &mut level as *mut _ as *mut c_void, 4).is_ok() {
            platform.protection = match level {
                0 => "WinTcb (leve)",
                1 => "Windows",
                2 => "Windows (leve)",
                3 => "Antimalware (leve)",
                4 => "LSA (leve)",
                5 => "WinTcb",
                6 => "CodeGen (leve)",
                7 => "Authenticode",
                8 => "Aplicativo (leve)",
                _ => "Nenhuma",
            };
        }
    }
    platform
}

/// O título da janela e se ela parou de responder.
pub fn window_state(hwnd: HWND) -> (String, bool) {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextW, IsHungAppWindow};
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) }.max(0) as usize;
    (String::from_utf16_lossy(&buf[..len.min(buf.len())]), unsafe { IsHungAppWindow(hwnd).as_bool() })
}

// --- Execuções automáticas e desinstaladores ----------------------------------------

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    REG_ROUTINE_FLAGS, REG_SAM_FLAGS, REG_SZ, RegCloseKey, RegDeleteTreeW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};

const CURRENT_VERSION: &str = "Software\\Microsoft\\Windows\\CurrentVersion";

fn reg_error(code: u32) -> String {
    match code {
        2 => "A entrada não existe mais.".to_string(),
        5 => "Acesso negado: o que vale para todos os usuários (HKLM) só pode ser alterado como administrador.".to_string(),
        _ => format!("O registro recusou a operação (erro {code})."),
    }
}

/// Uma chave do registro aberta, fechada ao sair de cena.
struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn reg_open(root: HKEY, path: &str, access: REG_SAM_FLAGS) -> std::result::Result<RegKey, String> {
    let mut key = HKEY::default();
    let status = unsafe { RegOpenKeyExW(root, PCWSTR(wide(path).as_ptr()), None, access, &mut key) };
    if status.is_err() { Err(reg_error(status.0)) } else { Ok(RegKey(key)) }
}

/// Um texto do registro ("" quando não existe ou não é texto).
fn reg_string(key: &RegKey, name: &str) -> String {
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    // REG_SZ e REG_EXPAND_SZ (este já expandido).
    let flags = REG_ROUTINE_FLAGS(2 | 4);
    let status = unsafe { RegGetValueW(key.0, PCWSTR::null(), PCWSTR(wide(name).as_ptr()), flags, None, Some(buf.as_mut_ptr() as *mut c_void), Some(&mut size)) };
    if status.is_err() {
        return String::new();
    }
    let len = (size as usize / 2).min(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim_end_matches('\0').to_string()
}

/// As partes da chave de uma linha de Execuções automáticas:
/// "raiz|lista de aprovação|origem|nome".
fn autorun_parts(key: &str) -> (&str, &str, &str, &str) {
    let mut parts = key.splitn(4, '|');
    (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""))
}

/// De onde vem o item.
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Autorun {
    /// Atalho ou arquivo numa pasta "Inicializar".
    Folder,
    /// Valor numa chave Run ou RunOnce.
    Registry,
    /// Tarefa agendada.
    Task,
    /// Extensão do shell.
    Extension,
    /// Ponto de partida só de leitura (Winlogon, Internet Explorer, LSA…):
    /// a origem da chave é o caminho do registro.
    Fixed,
}

pub fn autorun_kind(key: &str) -> Autorun {
    match autorun_parts(key) {
        ("task", ..) => Autorun::Task,
        ("shellext", ..) => Autorun::Extension,
        ("fixo", ..) => Autorun::Fixed,
        (_, _, "pasta", _) => Autorun::Folder,
        _ => Autorun::Registry,
    }
}

/// O arquivo de um item das pastas "Inicializar".
pub fn autorun_file(key: &str) -> Option<String> {
    use windows::Win32::UI::Shell::SHGetFolderPathW;
    let (root, _, _, name) = autorun_parts(key);
    // CSIDL_COMMON_STARTUP e CSIDL_STARTUP
    let folder = if root == "HKLM" { 0x18 } else { 7 };
    let mut path = [0u16; 260];
    unsafe { SHGetFolderPathW(None, folder, None, 0, &mut path).ok()? };
    let len = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    Some(format!("{}\\{name}", String::from_utf16_lossy(&path[..len])))
}

/// O caminho da chave do registro em que o item mora, como o Editor do
/// Registro o escreve.
pub fn autorun_registry_path(key: &str) -> String {
    let (root, _, source, _) = autorun_parts(key);
    if root == "fixo" {
        return source.to_string();
    }
    let root = if root == "HKLM" { "HKEY_LOCAL_MACHINE" } else { "HKEY_CURRENT_USER" };
    let (node, name) = match source.strip_prefix("Wow6432Node\\") {
        Some(name) => ("Wow6432Node\\", name),
        None => ("", source),
    };
    format!("{root}\\Software\\{node}Microsoft\\Windows\\CurrentVersion\\{name}")
}

/// Manda um arquivo para a Lixeira (dá para restaurar).
pub fn recycle(file: &str) -> std::result::Result<(), String> {
    use windows::Win32::UI::Shell::{SHFILEOPSTRUCTW, SHFileOperationW};
    // A lista de arquivos termina com dois zeros.
    let from: Vec<u16> = file.encode_utf16().chain([0, 0]).collect();
    // FO_DELETE com FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI
    let mut operation = SHFILEOPSTRUCTW { wFunc: 3, pFrom: PCWSTR(from.as_ptr()), fFlags: 64 | 16 | 4 | 1024, ..Default::default() };
    let status = unsafe { SHFileOperationW(&mut operation) };
    if status != 0 || operation.fAnyOperationsAborted.as_bool() {
        return Err(format!("Não foi possível mandar \"{file}\" para a Lixeira (erro {status})."));
    }
    Ok(())
}

/// Tira um item da inicialização de vez: apaga o valor do registro, manda o
/// atalho para a Lixeira ou exclui a tarefa agendada.
pub fn autorun_delete(key: &str) -> std::result::Result<(), String> {
    let (root, list, source, name) = autorun_parts(key);
    match autorun_kind(key) {
        Autorun::Extension => Err("Extensões do shell não são excluídas por aqui: desative-a, ou desinstale o programa que a registrou.".to_string()),
        Autorun::Fixed => Err("Este ponto de partida não é excluído por aqui: o Windows ou o programa dono depende da entrada. Abra-o no Editor do Registro.".to_string()),
        Autorun::Task => match run_hidden(&format!("schtasks.exe /delete /tn \"{name}\" /f"), 20)? {
            0 => Ok(()),
            _ => Err("O Agendador de Tarefas recusou a exclusão: a tarefa pede permissão de administrador ou não existe mais.".to_string()),
        },
        Autorun::Folder => recycle(&autorun_file(key).ok_or("A pasta Inicializar não foi encontrada.")?),
        Autorun::Registry => {
            let hive = if root == "HKLM" { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
            let (view, key_name) = match source.strip_prefix("Wow6432Node\\") {
                Some(key_name) => (KEY_WOW64_32KEY, key_name),
                None => (KEY_WOW64_64KEY, source),
            };
            let run = reg_open(hive, &format!("{CURRENT_VERSION}\\{key_name}"), KEY_SET_VALUE | view)?;
            let status = unsafe { RegDeleteValueW(run.0, PCWSTR(wide(name).as_ptr())) };
            if status.is_err() {
                return Err(reg_error(status.0));
            }
            // A marca de ligado/desligado que sobraria sem dono.
            if !list.is_empty() {
                if let Ok(approved) = reg_open(hive, &format!("{CURRENT_VERSION}\\Explorer\\StartupApproved\\{list}"), KEY_SET_VALUE | KEY_WOW64_64KEY) {
                    unsafe {
                        let _ = RegDeleteValueW(approved.0, PCWSTR(wide(name).as_ptr()));
                    }
                }
            }
            Ok(())
        }
    }
}

/// Dispara uma tarefa agendada agora.
pub fn task_run(path: &str) -> std::result::Result<(), String> {
    match run_hidden(&format!("schtasks.exe /run /tn \"{path}\""), 20)? {
        0 => Ok(()),
        _ => Err("O Agendador de Tarefas não iniciou a tarefa: ela está desativada, pede permissão de administrador ou não existe mais.".to_string()),
    }
}

/// Abre um arquivo ou pasta como um duplo clique no Explorer.
pub fn open_path(path: &str) -> std::result::Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let instance = unsafe { ShellExecuteW(None, windows::core::w!("open"), PCWSTR(wide(path).as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    if instance.0 as usize > 32 { Ok(()) } else { Err(format!("O Windows não abriu \"{path}\".")) }
}

/// Abre o Editor do Registro já na chave dada: ele reabre onde parou, e é
/// isso que se ajusta antes de chamá-lo.
pub fn regedit_jump(path: &str) -> std::result::Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let applet = reg_open(HKEY_CURRENT_USER, &format!("{CURRENT_VERSION}\\Applets\\Regedit"), KEY_SET_VALUE)?;
    let value = wide(path);
    let bytes: Vec<u8> = value.iter().flat_map(|c| c.to_le_bytes()).collect();
    let status = unsafe { RegSetValueExW(applet.0, windows::core::w!("LastKey"), None, REG_SZ, Some(&bytes)) };
    if status.is_err() {
        return Err(reg_error(status.0));
    }
    // /m: abre outra janela mesmo com o editor já aberto (a que está aberta não muda de chave).
    let instance = unsafe { ShellExecuteW(None, windows::core::w!("open"), windows::core::w!("regedit.exe"), windows::core::w!("/m"), PCWSTR::null(), SW_SHOWNORMAL) };
    if instance.0 as usize > 32 { Ok(()) } else { Err("O Windows não abriu o Editor do Registro.".to_string()) }
}

/// As partes da chave de uma linha de Desinstaladores ("HKLM32\\nome"): raiz,
/// visão do registro e o nome da subchave.
fn uninstall_parts(key: &str) -> (HKEY, REG_SAM_FLAGS, &str, &'static str) {
    let (label, subkey) = key.split_once('\\').unwrap_or((key, ""));
    match label {
        "HKLM" => (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, subkey, "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft"),
        "HKLM32" => (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, subkey, "HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft"),
        _ => (HKEY_CURRENT_USER, REG_SAM_FLAGS(0), subkey, "HKEY_CURRENT_USER\\Software\\Microsoft"),
    }
}

/// O caminho da entrada do desinstalador, como o Editor do Registro o escreve.
pub fn uninstall_registry_path(key: &str) -> String {
    let (_, _, subkey, prefix) = uninstall_parts(key);
    format!("{prefix}\\Windows\\CurrentVersion\\Uninstall\\{subkey}")
}

/// Um dado da entrada do desinstalador (InstallLocation, ModifyPath…).
pub fn uninstall_value(key: &str, name: &str) -> String {
    let (root, view, subkey, _) = uninstall_parts(key);
    match reg_open(root, &format!("{CURRENT_VERSION}\\Uninstall\\{subkey}"), KEY_QUERY_VALUE | view) {
        Ok(entry) => reg_string(&entry, name),
        Err(_) => String::new(),
    }
}

/// Tira a entrada da lista de programas instalados. O programa em si não é
/// desinstalado: serve para as entradas que sobraram de um programa que já
/// não existe.
pub fn uninstall_remove(key: &str) -> std::result::Result<(), String> {
    let (root, view, subkey, _) = uninstall_parts(key);
    // Sem nome, apagaria a lista inteira.
    if subkey.is_empty() {
        return Err("Entrada sem nome.".to_string());
    }
    // DELETE (0x10000) para apagar a subchave.
    let access = REG_SAM_FLAGS(0x0001_0000) | KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE | KEY_SET_VALUE | view;
    let list = reg_open(root, &format!("{CURRENT_VERSION}\\Uninstall"), access)?;
    let status = unsafe { RegDeleteTreeW(list.0, PCWSTR(wide(subkey).as_ptr())) };
    if status.is_err() { Err(reg_error(status.0)) } else { Ok(()) }
}
