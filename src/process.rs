//! Consultas e ações sobre um processo específico.
//!
//! Tudo aqui abre o processo na hora, com o mínimo de direitos que a operação
//! pede, e fecha em seguida. Processos protegidos (ou de outro usuário, quando
//! não estamos elevados) recusam: as consultas devolvem vazio e as ações
//! devolvem o erro do Windows para ser mostrado.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::iter::once;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_PRIVILEGE_NOT_HELD, FILETIME, HANDLE, HGLOBAL,
    HWND, LPARAM, SYSTEMTIME, WAIT_TIMEOUT,
};
use windows::Win32::Security::{
    DuplicateTokenEx, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, LookupAccountSidW, PSID,
    SID_NAME_USE, SecurityImpersonation, TOKEN_ACCESS_MASK, TOKEN_DUPLICATE, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenElevationType, TokenIntegrityLevel, TokenIsAppContainer,
    TokenPrimary, TokenUser, TokenVirtualizationEnabled,
};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::RemoteDesktop::{WTS_PROCESS_INFOW, WTSEnumerateProcessesW, WTSFreeMemory};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::{
    CREATE_PROCESS_LOGON_FLAGS, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, CreateProcessWithTokenW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcessId,
    GetGuiResources, GetProcessAffinityMask, GetProcessTimes, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, OpenProcessToken, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
    PROCESS_ACCESS_RIGHTS, PROCESS_CREATE_PROCESS, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA,
    PROCESS_SUSPEND_RESUME,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_READ, QueryFullProcessImageNameW, STARTF_USESHOWWINDOW,
    STARTUPINFOEXW, STARTUPINFOW, SetPriorityClass, SetProcessAffinityMask, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::{SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetShellWindow, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SW_RESTORE, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
};
use windows::core::{BOOL, Error, PCWSTR, PWSTR, Result, w};

use crate::metrics::UnicodeString;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(once(0)).collect()
}

/// Identificador de processo que se fecha sozinho.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Result<Owned> {
    unsafe { OpenProcess(access, false, pid).map(Owned) }
}

/// Abre para agir, conferindo que o PID ainda é do processo que estava na
/// lista: entre o clique e a ação ele pode ter terminado e o número, sido
/// reaproveitado por outro.
fn open_same(pid: u32, create: i64, access: PROCESS_ACCESS_RIGHTS) -> Result<Owned> {
    let handle = open(pid, access | PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut times = [FILETIME::default(); 4];
    unsafe { GetProcessTimes(handle.0, &mut times[0], &mut times[1], &mut times[2], &mut times[3])? };
    let born = (times[0].dwHighDateTime as i64) << 32 | times[0].dwLowDateTime as i64;
    if born != create {
        return Err(Error::from(ERROR_INVALID_PARAMETER));
    }
    Ok(handle)
}

// --- Consultas ----------------------------------------------------------------

/// Caminho do executável e linha de comando, para quem nos deixar perguntar.
pub fn image(pid: u32) -> (Option<String>, Option<String>) {
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

    let Ok(handle) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return (None, None) };
    unsafe {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let path = QueryFullProcessImageNameW(handle.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .ok()
            .map(|_| String::from_utf16_lossy(&buf[..len as usize]));

        // Devolve um UNICODE_STRING seguido do próprio texto, no mesmo buffer.
        let mut raw = vec![0u64; 512];
        let mut command_line = None;
        for _ in 0..2 {
            let mut needed = 0u32;
            let status = NtQueryInformationProcess(
                handle.0,
                PROCESS_COMMAND_LINE_INFORMATION,
                raw.as_mut_ptr() as *mut c_void,
                (raw.len() * 8) as u32,
                &mut needed,
            );
            if status >= 0 {
                command_line = Some((*(raw.as_ptr() as *const UnicodeString)).to_string());
                break;
            }
            if status != STATUS_INFO_LENGTH_MISMATCH {
                break;
            }
            raw.resize((needed as usize).div_ceil(8) + 8, 0);
        }
        // Antes do Windows 8.1 essa pergunta não existe: lê do próprio processo.
        if command_line.is_none() && crate::compat::version() < (6, 3) {
            command_line = Parameters::of(pid).and_then(|parameters| parameters.text(Parameters::COMMAND_LINE));
        }
        (path, command_line)
    }
}

/// Quem é o dono do processo e com que privilégios ele roda.
#[derive(Default)]
pub struct Identity {
    /// "DOMÍNIO\usuário"; vazio se o processo não deixou perguntar.
    pub user: String,
    pub integrity: &'static str,
    /// Virtualização de arquivos e registro do UAC ligada.
    pub virtualized: Option<bool>,
    pub elevated: Option<bool>,
    /// Tipo de elevação do UAC: 1 sem divisão de token, 2 elevado, 3 limitado.
    pub elevation_type: u32,
}

impl Identity {
    /// O campo "Elevação" dos detalhes do processo.
    pub fn elevation(&self) -> &'static str {
        match (self.elevation_type, self.elevated) {
            (3, _) => "Limitado",
            (2, _) | (_, Some(true)) => "Sim",
            (_, Some(false)) => "Não",
            _ => "",
        }
    }
}

thread_local! {
    /// Nomes já resolvidos, por SID: quase todos os processos são de meia
    /// dúzia de contas, e perguntar ao sistema custa uma chamada remota.
    static ACCOUNTS: RefCell<HashMap<Vec<u8>, String>> = RefCell::new(HashMap::new());
}

pub fn identity(pid: u32) -> Identity {
    let mut id = Identity::default();
    let Ok(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return id };
    let mut token = HANDLE::default();
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) }.is_err() {
        return id;
    }
    let token = Owned(token);

    // Buffer de u64 para ficar alinhado para as estruturas do token.
    let mut buf = [0u64; 40];
    let query = |class: TOKEN_INFORMATION_CLASS, buf: &mut [u64; 40]| unsafe {
        let mut len = 0u32;
        GetTokenInformation(token.0, class, Some(buf.as_mut_ptr() as *mut c_void), size_of_val(buf) as u32, &mut len).is_ok()
    };

    if query(TokenUser, &mut buf) {
        let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
        id.user = account(sid);
    }
    let flag = |buf: &[u64; 40]| buf[0] as u32 != 0;
    if query(TokenIsAppContainer, &mut buf) && flag(&buf) {
        id.integrity = "AppContainer";
    } else if query(TokenIntegrityLevel, &mut buf) {
        // O nível é o último número do SID do rótulo.
        let level = unsafe {
            let sid = (*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
            let count = *GetSidSubAuthorityCount(sid);
            *GetSidSubAuthority(sid, count.saturating_sub(1) as u32)
        };
        id.integrity = match level {
            0..0x1000 => "Não confiável",
            0x1000..0x2000 => "Baixa",
            0x2000..0x3000 => "Média",
            0x3000..0x4000 => "Alta",
            _ => "Sistema",
        };
    }
    if query(TokenVirtualizationEnabled, &mut buf) {
        id.virtualized = Some(flag(&buf));
    }
    if query(TokenElevation, &mut buf) {
        id.elevated = Some(flag(&buf));
    }
    if query(TokenElevationType, &mut buf) {
        id.elevation_type = buf[0] as u32;
    }
    id
}

/// "DOMÍNIO\nome" da conta de um SID.
fn account(sid: PSID) -> String {
    // SID: revisão, nº de subautoridades, 6 bytes de autoridade e 4 por subautoridade.
    let bytes = unsafe {
        let count = *(sid.0 as *const u8).add(1) as usize;
        std::slice::from_raw_parts(sid.0 as *const u8, 8 + 4 * count).to_vec()
    };
    ACCOUNTS.with_borrow_mut(|cache| {
        cache
            .entry(bytes)
            .or_insert_with(|| unsafe {
                let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
                let (mut name_len, mut domain_len) = (256u32, 256u32);
                let mut kind = SID_NAME_USE::default();
                let found = LookupAccountSidW(
                    PCWSTR::null(),
                    sid,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    Some(PWSTR(domain.as_mut_ptr())),
                    &mut domain_len,
                    &mut kind,
                );
                if found.is_err() {
                    return String::new();
                }
                let name = String::from_utf16_lossy(&name[..name_len as usize]);
                let domain = String::from_utf16_lossy(&domain[..domain_len as usize]);
                if domain.is_empty() { name } else { format!("{domain}\\{name}") }
            })
            .clone()
    })
}

/// O dono de cada processo, segundo o serviço de sessões. Responde também
/// pelos processos do sistema, que não nos deixam abrir o token.
pub fn session_users() -> HashMap<u32, String> {
    let mut users = HashMap::new();
    unsafe {
        let (mut list, mut count) = (std::ptr::null_mut::<WTS_PROCESS_INFOW>(), 0u32);
        // Sem servidor = esta máquina.
        if WTSEnumerateProcessesW(None, 0, 1, &mut list, &mut count).is_err() || list.is_null() {
            return users;
        }
        for entry in std::slice::from_raw_parts(list, count as usize) {
            if !entry.pUserSid.0.is_null() {
                users.insert(entry.ProcessId, account(entry.pUserSid));
            }
        }
        WTSFreeMemory(list as *mut c_void);
    }
    users
}

/// A conta sob a qual este programa roda.
pub fn current_user() -> String {
    identity(unsafe { GetCurrentProcessId() }).user
}

/// O que o próprio executável declara sobre si (recurso de versão).
#[derive(Default, Clone)]
pub struct FileInfo {
    pub company: String,
    pub description: String,
    pub product: String,
    pub version: String,
}

pub fn file_info(path: &str) -> FileInfo {
    let mut info = FileInfo::default();
    if path.is_empty() {
        return info;
    }
    let file = wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(file.as_ptr()), None);
        if size == 0 {
            return info;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(PCWSTR(file.as_ptr()), None, size, data.as_mut_ptr() as *mut c_void).is_err() {
            return info;
        }
        let value = |key: &str| -> Option<&[u16]> {
            let (mut ptr, mut len) = (std::ptr::null_mut::<c_void>(), 0u32);
            let key = wide(key);
            let found = VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(key.as_ptr()), &mut ptr, &mut len);
            (found.as_bool() && !ptr.is_null() && len > 0).then(|| std::slice::from_raw_parts(ptr as *const u16, len as usize))
        };
        // Os textos ficam sob o par (idioma, página de código) do arquivo.
        let Some(&[language, codepage, ..]) = value("\\VarFileInfo\\Translation") else { return info };
        let text = |name: &str| {
            let key = format!("\\StringFileInfo\\{language:04x}{codepage:04x}\\{name}");
            value(&key).map_or(String::new(), |v| String::from_utf16_lossy(v).trim_end_matches('\0').trim().to_string())
        };
        info.company = text("CompanyName");
        info.description = text("FileDescription");
        info.product = text("ProductName");
        info.version = text("FileVersion");
    }
    info
}

/// O mesmo para muitos arquivos, repartidos entre algumas threads: quase todo
/// o tempo é de espera pelo disco e pelo antivírus.
pub fn file_infos(paths: &[&str]) -> Vec<FileInfo> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 8);
    let share = paths.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let parts: Vec<_> = paths.chunks(share).map(|part| scope.spawn(|| part.iter().map(|path| file_info(path)).collect::<Vec<_>>())).collect();
        parts.into_iter().zip(paths.chunks(share)).flat_map(|(part, paths)| part.join().unwrap_or_else(|_| paths.iter().map(|_| FileInfo::default()).collect())).collect()
    })
}

/// Um módulo (executável ou DLL) carregado num processo.
#[derive(Clone)]
pub struct Module {
    pub name: String,
    pub base: usize,
    pub size: u32,
    pub path: String,
}

/// Os módulos carregados no processo, na ordem em que o sistema os lista.
pub fn modules(pid: u32) -> Result<Vec<Module>> {
    let text = |buf: &[u16]| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
    unsafe {
        // Falha com ERROR_BAD_LENGTH se a lista mudar durante a leitura: tenta de novo.
        let mut snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        for _ in 0..4 {
            if snapshot.is_ok() {
                break;
            }
            snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        }
        let snapshot = Owned(snapshot?);
        let mut entry = MODULEENTRY32W { dwSize: size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
        let mut list = Vec::new();
        let mut more = Module32FirstW(snapshot.0, &mut entry).is_ok();
        while more {
            list.push(Module {
                name: text(&entry.szModule),
                base: entry.modBaseAddr as usize,
                size: entry.modBaseSize,
                path: text(&entry.szExePath),
            });
            more = Module32NextW(snapshot.0, &mut entry).is_ok();
        }
        Ok(list)
    }
}

/// Objetos GDI e de usuário (janelas, menus…) que o processo tem abertos.
pub fn gui_objects(pid: u32) -> Option<(u32, u32)> {
    let handle = open(pid, PROCESS_QUERY_INFORMATION).ok()?;
    unsafe { Some((GetGuiResources(handle.0, GR_GDIOBJECTS), GetGuiResources(handle.0, GR_USEROBJECTS))) }
}

/// Máscaras de afinidade: (do processo, do sistema). Um bit por processador lógico.
pub fn affinity(pid: u32) -> Option<(usize, usize)> {
    let handle = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let (mut process, mut system) = (0usize, 0usize);
    unsafe { GetProcessAffinityMask(handle.0, &mut process, &mut system).ok()? };
    Some((process, system))
}

/// Data e hora locais de um FILETIME, como "dd/mm/aaaa hh:mm:ss".
pub fn local_time(filetime: i64) -> String {
    if filetime <= 0 {
        return String::new();
    }
    let ft = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            return String::new();
        }
    }
    format!(
        "{:02}/{:02}/{} {:02}:{:02}:{:02}",
        local.wDay, local.wMonth, local.wYear, local.wHour, local.wMinute, local.wSecond
    )
}

// --- Ações --------------------------------------------------------------------

pub fn terminate(pid: u32, create: i64) -> Result<()> {
    let handle = open_same(pid, create, PROCESS_TERMINATE)?;
    unsafe { TerminateProcess(handle.0, 1) }
}

/// Congela (`true`) ou descongela todas as threads do processo.
pub fn suspend(pid: u32, create: i64, suspend: bool) -> Result<()> {
    let handle = open_same(pid, create, PROCESS_SUSPEND_RESUME)?;
    let status = unsafe { if suspend { NtSuspendProcess(handle.0) } else { NtResumeProcess(handle.0) } };
    if status < 0 { Err(Error::from_hresult(windows::core::HRESULT(status | 0x1000_0000))) } else { Ok(()) }
}

/// `class` é uma das constantes `*_PRIORITY_CLASS`.
pub fn set_priority(pid: u32, create: i64, class: u32) -> Result<()> {
    let handle = open_same(pid, create, PROCESS_SET_INFORMATION)?;
    unsafe { SetPriorityClass(handle.0, PROCESS_CREATION_FLAGS(class)) }
}

/// Tira da RAM as páginas que o processo não está usando agora (ele as
/// recarrega sozinho quando precisar).
pub fn trim_memory(pid: u32, create: i64) -> Result<()> {
    let handle = open_same(pid, create, PROCESS_SET_QUOTA)?;
    unsafe { EmptyWorkingSet(handle.0) }
}

pub fn set_affinity(pid: u32, create: i64, mask: usize) -> Result<()> {
    let handle = open_same(pid, create, PROCESS_SET_INFORMATION)?;
    unsafe { SetProcessAffinityMask(handle.0, mask) }
}

/// ProcessBasicInformation: [status, PEB, afinidade, prioridade, PID, PID do pai].
fn basic_information(process: HANDLE) -> Option<[usize; 6]> {
    let mut basic = [0usize; 6];
    let status = unsafe {
        NtQueryInformationProcess(process, 0, basic.as_mut_ptr() as *mut c_void, size_of_val(&basic) as u32, std::ptr::null_mut())
    };
    (status >= 0).then_some(basic)
}

/// Como o processo foi iniciado, lido do bloco de parâmetros dele.
#[derive(Default)]
struct Launch {
    /// Pasta de trabalho.
    directory: Option<String>,
    /// Modo de exibição da janela pedido por quem o criou (oculta,
    /// minimizada…), quando houve pedido.
    show: Option<u16>,
}

/// O bloco de parâmetros de um processo (RTL_USER_PROCESS_PARAMETERS), na
/// memória dele.
struct Parameters {
    process: Owned,
    at: usize,
}

impl Parameters {
    // Posições na PEB e no bloco, conforme o tamanho do ponteiro.
    const IN_PEB: usize = if cfg!(target_pointer_width = "64") { 0x20 } else { 0x10 };
    const CURRENT_DIRECTORY: usize = if cfg!(target_pointer_width = "64") { 0x38 } else { 0x24 };
    const COMMAND_LINE: usize = if cfg!(target_pointer_width = "64") { 0x70 } else { 0x40 };
    const WINDOW_FLAGS: usize = if cfg!(target_pointer_width = "64") { 0xA4 } else { 0x68 };

    fn of(pid: u32) -> Option<Self> {
        let process = open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ).ok()?;
        let peb = basic_information(process.0)?[1];
        let mut parameters = Self { process, at: 0 };
        let mut at = [0usize; 1];
        (peb != 0 && parameters.read(peb + Self::IN_PEB, &mut at) && at[0] != 0).then(|| {
            parameters.at = at[0];
            parameters
        })
    }

    /// Números simples, lidos de um endereço do outro processo.
    fn read<T: Copy>(&self, address: usize, out: &mut [T]) -> bool {
        unsafe { ReadProcessMemory(self.process.0, address as *const c_void, out.as_mut_ptr() as *mut c_void, size_of_val(out), None).is_ok() }
    }

    /// Um dos textos do bloco; `None` se vazio.
    fn text(&self, field: usize) -> Option<String> {
        // UNICODE_STRING: tamanho em bytes (16 bits), capacidade, ponteiro.
        let mut string = [0usize; 2];
        if !self.read(self.at + field, &mut string) {
            return None;
        }
        let mut text = vec![0u16; (string[0] & 0xFFFF) / 2];
        (!text.is_empty() && self.read(string[1], &mut text)).then(|| String::from_utf16_lossy(&text))
    }
}

fn launch(pid: u32) -> Launch {
    const STARTF_USESHOWWINDOW: u32 = 1;

    let mut launch = Launch::default();
    let Some(parameters) = Parameters::of(pid) else { return launch };

    // WindowFlags seguido de ShowWindowFlags.
    let mut window = [0u32; 2];
    if parameters.read(parameters.at + Parameters::WINDOW_FLAGS, &mut window) && window[0] & STARTF_USESHOWWINDOW != 0 {
        launch.show = Some(window[1] as u16);
    }

    let Some(mut directory) = parameters.text(Parameters::CURRENT_DIRECTORY) else { return launch };
    // Vem com a barra final ("C:\pasta\"); só a raiz precisa dela.
    if directory.len() > 3 && directory.ends_with('\\') {
        directory.pop();
    }
    launch.directory = Some(directory);
    launch
}

/// Uma cópia do token do processo, pronta para criar outro processo com ele.
fn primary_token(process: HANDLE) -> Option<Owned> {
    const MAXIMUM_ALLOWED: TOKEN_ACCESS_MASK = TOKEN_ACCESS_MASK(0x0200_0000);
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_DUPLICATE | TOKEN_QUERY, &mut token).ok()?;
        let token = Owned(token);
        let mut primary = HANDLE::default();
        DuplicateTokenEx(token.0, MAXIMUM_ALLOWED, None, SecurityImpersonation, TokenPrimary, &mut primary).ok()?;
        Some(Owned(primary))
    }
}

/// Bloco de variáveis de ambiente do usuário de um token.
struct Environment(*mut c_void);

impl Environment {
    fn of(token: HANDLE) -> Option<Self> {
        let mut block = std::ptr::null_mut();
        unsafe { CreateEnvironmentBlock(&mut block, Some(token), false).ok()? };
        Some(Self(block))
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyEnvironmentBlock(self.0);
        }
    }
}

fn same_privileges(a: &Identity, b: &Identity) -> bool {
    !a.user.is_empty() && a.user == b.user && a.integrity == b.integrity && a.elevated == b.elevated
}

/// O pai do processo, se ainda existir e tiver os mesmos privilégios que ele.
fn parent_like(process: HANDLE, create: i64, identity_of_child: &Identity) -> Option<Owned> {
    let parent_pid = basic_information(process)?[5] as u32;
    let parent = open(parent_pid, PROCESS_CREATE_PROCESS | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut times = [FILETIME::default(); 4];
    unsafe {
        GetProcessTimes(parent.0, &mut times[0], &mut times[1], &mut times[2], &mut times[3]).ok()?;
        // Já terminou (só o identificador o mantém "vivo")?
        if WaitForSingleObject(parent.0, 0) != WAIT_TIMEOUT {
            return None;
        }
    }
    // Um "pai" mais novo que o filho é outro processo que herdou o PID.
    let born = (times[0].dwHighDateTime as i64) << 32 | times[0].dwLowDateTime as i64;
    (born <= create && same_privileges(&identity(parent_pid), identity_of_child)).then_some(parent)
}

/// Cria o processo como filho de `parent`: ele herda o token e o console do
/// pai indicado, e aparece na árvore no lugar do antigo.
unsafe fn create_under(
    parent: HANDLE,
    command_line: &mut [u16],
    flags: PROCESS_CREATION_FLAGS,
    environment: Option<*const c_void>,
    directory: PCWSTR,
    startup: &STARTUPINFOW,
) -> Result<PROCESS_INFORMATION> {
    unsafe {
        let mut size = 0usize;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        let mut buffer = vec![0u64; size.div_ceil(8).max(1)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr() as *mut c_void);
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)?;
        let result = (|| {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                Some(&parent as *const HANDLE as *const c_void),
                size_of::<HANDLE>(),
                None,
                None,
            )?;
            let startup = STARTUPINFOEXW {
                StartupInfo: STARTUPINFOW { cb: size_of::<STARTUPINFOEXW>() as u32, ..*startup },
                lpAttributeList: list,
            };
            let mut created = PROCESS_INFORMATION::default();
            CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(command_line.as_mut_ptr())),
                None,
                None,
                false,
                flags | EXTENDED_STARTUPINFO_PRESENT,
                environment,
                directory,
                &startup.StartupInfo,
                &mut created,
            )?;
            Ok(created)
        })();
        DeleteProcThreadAttributeList(list);
        result
    }
}

/// Encerra o processo e o inicia de novo igual ao que era: mesma linha de
/// comando, mesma pasta de trabalho, mesmo modo de janela e os mesmos
/// privilégios do antigo (não os nossos, que podem ser maiores).
///
/// Tenta, nesta ordem: criar com uma cópia do token do processo antigo (exige
/// que estejamos elevados); criar como filho do pai original, quando ele tem
/// os mesmos privilégios; e criar direto, só se os nossos privilégios forem
/// iguais aos do antigo. Nunca inicia o processo com mais privilégios do que
/// ele tinha.
pub fn restart(pid: u32, create: i64) -> Result<()> {
    let (path, command_line) = image(pid);
    let (Some(path), Some(command_line)) = (path, command_line) else {
        return Err(Error::from(ERROR_ACCESS_DENIED));
    };
    let handle = open_same(pid, create, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)?;

    // Tudo o que depende do processo vivo é colhido antes de encerrá-lo.
    let old = identity(pid);
    let Launch { directory, show } = launch(pid);
    let directory = directory.or_else(|| path.rfind('\\').map(|i| path[..i].to_string()));
    let token = primary_token(handle.0);
    let environment = token.as_ref().and_then(|token| Environment::of(token.0));
    let parent = parent_like(handle.0, create, &old);

    unsafe {
        TerminateProcess(handle.0, 1)?;
        // Espera sair de fato, para não esbarrar em arquivos ainda presos.
        let _ = WaitForSingleObject(handle.0, 5000);

        let mut command_line = wide(&command_line);
        let directory = directory.map(|d| wide(&d));
        let directory = directory.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr()));
        let block = environment.as_ref().map(|e| e.0 as *const c_void);
        let flags = if block.is_some() { CREATE_UNICODE_ENVIRONMENT } else { PROCESS_CREATION_FLAGS(0) };
        let mut startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        if let Some(show) = show {
            startup.dwFlags = STARTF_USESHOWWINDOW;
            startup.wShowWindow = show;
        }
        let mut created = PROCESS_INFORMATION::default();

        let mut result = Err(Error::from(ERROR_PRIVILEGE_NOT_HELD));
        if let Some(token) = &token {
            result = CreateProcessWithTokenW(
                token.0,
                CREATE_PROCESS_LOGON_FLAGS(0),
                PCWSTR::null(),
                Some(PWSTR(command_line.as_mut_ptr())),
                flags,
                block,
                directory,
                &startup,
                &mut created,
            );
        }
        if result.is_err()
            && let Some(parent) = &parent
        {
            result = create_under(parent.0, &mut command_line, flags, block, directory, &startup).map(|info| created = info);
        }
        if result.is_err() && same_privileges(&old, &identity(GetCurrentProcessId())) {
            result = CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(command_line.as_mut_ptr())),
                None,
                None,
                false,
                flags,
                block,
                directory,
                &startup,
                &mut created,
            );
        }
        result?;
        let _ = CloseHandle(created.hThread);
        let _ = CloseHandle(created.hProcess);
    }
    Ok(())
}

/// A janela principal do processo: visível, sem dona e com título.
pub fn main_window(pid: u32) -> Option<HWND> {
    struct Search {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(lparam.0 as *mut Search);
            let mut owner_pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut owner_pid));
            let candidate = owner_pid == search.pid
                && IsWindowVisible(hwnd).as_bool()
                && GetWindow(hwnd, GW_OWNER).is_err()
                && GetWindowTextLengthW(hwnd) > 0;
            if candidate {
                search.found = Some(hwnd);
            }
            BOOL::from(!candidate) // falso interrompe a enumeração
        }
    }
    let mut search = Search { pid, found: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut search as *mut _ as isize));
    }
    search.found
}

/// Os processos que têm uma janela principal (a mesma regra de
/// `main_window`), numa varredura só das janelas.
pub fn with_windows() -> std::collections::HashSet<u32> {
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let found = &mut *(lparam.0 as *mut std::collections::HashSet<u32>);
            if IsWindowVisible(hwnd).as_bool() && GetWindow(hwnd, GW_OWNER).is_err() && GetWindowTextLengthW(hwnd) > 0 {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                found.insert(pid);
            }
            BOOL::from(true)
        }
    }
    let mut found = std::collections::HashSet::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize));
    }
    found
}

pub fn bring_to_front(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Abre a pasta do arquivo no Explorer, com ele selecionado.
pub fn explore(path: &str) {
    let arguments = wide(&format!("/select,\"{path}\""));
    unsafe {
        ShellExecuteW(None, w!("open"), w!("explorer.exe"), PCWSTR(arguments.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// A janela de Propriedades do arquivo, do próprio Windows.
pub fn properties(owner: HWND, path: &str) {
    let file = wide(path);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd: owner,
        lpVerb: w!("properties"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        let _ = ShellExecuteExW(&mut info);
    }
}

/// Abre o navegador padrão numa busca pelo nome do arquivo.
pub fn web_search(name: &str) {
    let mut url = String::from("https://www.google.com/search?q=");
    for byte in name.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => url.push(byte as char),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    open_site(&url);
}

/// Abre um endereço no navegador padrão.
pub fn open_site(url: &str) {
    // Elevados, não abrimos o navegador direto: ele herdaria os privilégios
    // de administrador. Vai como filho do shell, com os direitos do usuário.
    if crate::elevate::is_elevated() && open_unelevated(url) {
        return;
    }
    let url = wide(url);
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(url.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Abre um endereço com o programa padrão, como filho do Explorer (o shell
/// da sessão), que roda sem privilégios de administrador.
fn open_unelevated(url: &str) -> bool {
    unsafe {
        let shell = GetShellWindow();
        let mut pid = 0u32;
        if shell.is_invalid() || GetWindowThreadProcessId(shell, Some(&mut pid)) == 0 {
            return false;
        }
        let Ok(parent) = open(pid, PROCESS_CREATE_PROCESS) else { return false };
        let mut system = [0u16; 260];
        let len = GetSystemDirectoryW(Some(&mut system)) as usize;
        let system = String::from_utf16_lossy(&system[..len.min(260)]);
        let mut command_line = wide(&format!("\"{system}\\rundll32.exe\" url.dll,FileProtocolHandler {url}"));
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        match create_under(parent.0, &mut command_line, PROCESS_CREATION_FLAGS(0), None, PCWSTR::null(), &startup) {
            Ok(created) => {
                let _ = CloseHandle(created.hThread);
                let _ = CloseHandle(created.hProcess);
                true
            }
            Err(_) => false,
        }
    }
}

/// Põe o texto na área de transferência.
pub fn copy_text(owner: HWND, text: &str) -> Result<()> {
    const CF_UNICODETEXT: u32 = 13;
    let data = wide(text);
    unsafe {
        OpenClipboard(Some(owner))?;
        let result = (|| {
            EmptyClipboard()?;
            let memory: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2)?;
            let target = GlobalLock(memory) as *mut u16;
            if target.is_null() {
                return Err(Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
            let _ = GlobalUnlock(memory);
            // Daqui em diante a memória é da área de transferência.
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0))).map(|_| ())
        })();
        let _ = CloseClipboard();
        result
    }
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(process: HANDLE, class: u32, buffer: *mut c_void, length: u32, return_length: *mut u32) -> i32;
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}
