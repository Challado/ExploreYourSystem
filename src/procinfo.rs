//! O que se pergunta a um processo só quando alguém quer ver: o arquivo dele, a
//! arquitetura, o pacote da loja, as proteções contra ataques, a conta, os limites. Cada
//! dado é um [`Datum`], que a lista de processos mostra numa coluna e a janela de
//! detalhes, num campo, com o mesmo texto.
//!
//! O que não muda é lido uma vez por processo; o que muda, de novo quando envelhece; e o
//! que é demorado (os módulos carregados) numa thread daqui.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HLOCAL, LUID, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, PSID, TOKEN_APPCONTAINER_INFORMATION, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_STATISTICS, TOKEN_USER, TokenAppContainerSid,
    TokenStatistics, TokenUIAccess, TokenUser,
};
use windows::Win32::System::Memory::GetProcessWorkingSetSizeEx;
use windows::Win32::System::Threading::{
    GET_GUI_RESOURCES_FLAGS, GetGuiResources, GetProcessGroupAffinity, OpenProcessToken, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::core::PWSTR;

use crate::metrics::{Metrics, Proc};
use crate::perf::thousands;
use crate::process::{self, Owned};
use crate::signature::WAITING;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(process: HANDLE, class: u32, buffer: *mut c_void, length: u32, returned: *mut u32) -> i32;
}

/// Um dado de processo buscado sob demanda.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Datum {
    // O arquivo.
    Version,
    Product,
    FileSize,
    FileCreated,
    FileModified,
    Built,
    Signature,
    Signer,
    Subsystem,
    FileGuards,
    // O processo.
    Architecture,
    Package,
    AppId,
    Runtime,
    Critical,
    Directory,
    PeakHandles,
    // A conta e o que ela pode.
    Sid,
    Logon,
    UiAccess,
    Container,
    /// Uma das proteções de `GUARDS`.
    Guard(u8),
    // Processador, memória e janela.
    CpuSets,
    CpuGroups,
    SharedWs,
    Grown,
    GrowthRate,
    MinWs,
    MaxWs,
    DiskRead,
    DiskWrite,
    DiskReadBytes,
    DiskWriteBytes,
    Dpi,
    PeakGdi,
    PeakUser,
    GdiShare,
    UserShare,
    Upscalers,
    // O que veio depois: do arquivo, do que o processo usa agora e de como foi aberto.
    Net,
    Original,
    Copyright,
    Origin,
    Compat,
    Sha256,
    Devices,
    Sound,
    Connections,
    Listening,
    GpuCard,
    GpuEngine,
    Debugged,
    Shortcut,
    // O que faltava: o que ele é e como está, e o que o arquivo pede ao Windows.
    Kind,
    Status,
    Children,
    Windows,
    ModuleCount,
    ExitCode,
    Where,
    OnDisk,
    Asked,
    MadeFor,
    Oldest,
    LongPaths,
    Restricted,
    CpuPeak,
    Idle,
    MemoryShare,
    GpuPriority,
    Coarse,
    GpuCommitted,
    /// Um dos trabalhos de `metrics::GPU_WORK`.
    GpuWork(u8),
}

/// As proteções contra ataques que um processo pode ligar para si: a chave, o título, a
/// política (`PROCESS_MITIGATION_POLICY`) e os bits que dizem que está ligada.
pub const GUARDS: [(&str, &str, i32, u32); 18] = [
    ("guard_dep", "DEP", 0, 1),
    ("guard_aslr", "ASLR", 1, 0b111),
    ("guard_cfg", "Controle de fluxo (CFG)", 7, 1),
    ("guard_shadow_stack", "Pilha protegida pelo processador", 15, 1),
    ("guard_dynamic_code", "Código gerado na hora proibido", 2, 1),
    ("guard_signature", "Só módulos assinados", 8, 0b11),
    ("guard_child", "Criação de processos proibida", 13, 1),
    ("guard_win32k", "Chamadas gráficas ao kernel proibidas", 4, 1),
    ("guard_handles", "Identificador inválido derruba o programa", 3, 1),
    ("guard_extension", "Extensões de outros programas proibidas", 6, 1),
    ("guard_font", "Só fontes do sistema", 9, 1),
    ("guard_image", "Módulos da rede proibidos", 10, 1),
    ("guard_sehop", "Tratadores de erro conferidos (SEHOP)", 18, 1),
    ("guard_redirection", "Desvios de pasta sem administrador recusados", 16, 1),
    ("guard_xfg", "Controle de fluxo reforçado (XFG)", 7, 1 << 3),
    // Só as que barram: os outros bits são das que apenas anotam.
    ("guard_payload", "Defesas contra código injetado (EAF, IAF, ROP)", 12, 0b0101_0101_0101),
    ("guard_side_channel", "Defesas contra vazamento entre processos no processador", 14, 0b1_1111),
    ("guard_filter", "Chamadas ao Windows filtradas", 11, 0b1111),
];

/// O que não muda enquanto o processo vive.
#[derive(Clone, Default)]
pub struct Traits {
    pub architecture: String,
    pub package: String,
    pub app_id: String,
    pub critical: Option<bool>,
    pub dpi: Option<u32>,
    pub guards: [Option<u32>; GUARDS.len()],
    /// O atalho em que se clicou para abri-lo.
    pub shortcut: String,
    /// O que o Windows anota dele (`PROCESS_EXTENDED_BASIC_INFORMATION`).
    pub marks: Option<u32>,
}

/// Idem, da conta: quem é, em que sessão de logon, o que pode.
#[derive(Clone, Default)]
pub struct Account {
    pub sid: String,
    pub logon: String,
    pub ui_access: Option<bool>,
    pub container: String,
    pub restricted: Option<bool>,
}

/// O que muda, mas devagar.
#[derive(Clone, Default)]
pub struct Pulse {
    pub handles: Option<u32>,
    pub gui: Option<[u32; 4]>,
    pub limits: Option<(u64, u64)>,
    pub cpu_sets: Option<Vec<u32>>,
    pub groups: Vec<u16>,
    pub directory: String,
    pub debugged: Option<bool>,
    pub marks: Option<u32>,
    pub gpu_priority: Option<u32>,
    pub coarse: Option<bool>,
}

struct Known {
    create: i64,
    file: Option<process::FileInfo>,
    traits: Option<Traits>,
    account: Option<Account>,
    pulse: Option<(u64, Pulse)>,
    manifest: Option<Option<crate::pe::Manifest>>,
    on_disk: Option<(u64, &'static str)>,
}

/// De quanto em quanto tempo (ms) o que muda é relido.
const PULSE_MS: u64 = 3000;

thread_local! {
    static KNOWN: RefCell<HashMap<u32, Known>> = RefCell::new(HashMap::new());
}

fn with<T>(p: &Proc, f: impl FnOnce(&mut Known) -> T) -> T {
    KNOWN.with_borrow_mut(|known| {
        let empty = || Known { create: p.create, file: None, traits: None, account: None, pulse: None, manifest: None, on_disk: None };
        let entry = known.entry(p.pid).or_insert_with(empty);
        if entry.create != p.create {
            *entry = empty();
        }
        f(entry)
    })
}

/// Esquece os processos que não estão mais na lista.
pub fn forget(m: &Metrics) {
    KNOWN.with_borrow_mut(|known| known.retain(|pid, entry| m.procs.get(pid).is_some_and(|p| p.create == entry.create)));
}

fn traits(p: &Proc) -> Traits {
    with(p, |known| {
        // De quem já terminou não há mais o que perguntar.
        if p.ended.is_some() {
            return known.traits.clone().unwrap_or_default();
        }
        known.traits.get_or_insert_with(|| read_traits(p.pid)).clone()
    })
}

fn account(p: &Proc) -> Account {
    with(p, |known| {
        if p.ended.is_some() {
            return known.account.clone().unwrap_or_default();
        }
        known.account.get_or_insert_with(|| read_account(p.pid)).clone()
    })
}

fn pulse(p: &Proc, tick: u64) -> Pulse {
    with(p, |known| match &known.pulse {
        Some((at, pulse)) if p.ended.is_some() || tick.saturating_sub(*at) < PULSE_MS => pulse.clone(),
        None if p.ended.is_some() => Pulse::default(),
        _ => {
            let pulse = read_pulse(p.pid);
            known.pulse = Some((tick, pulse.clone()));
            pulse
        }
    })
}

/// O arquivo de que o processo foi aberto ainda é o que está lá? Uma atualização o troca, e o
/// programa continua sendo o antigo até abrir de novo.
fn on_disk(p: &Proc, path: &str, tick: u64) -> &'static str {
    // A pasta pode ser da rede: de tempos em tempos basta.
    const AGAIN_MS: u64 = 30_000;
    with(p, |known| match known.on_disk {
        Some((at, text)) if p.ended.is_some() || tick.saturating_sub(at) < AGAIN_MS => text,
        _ => {
            let text = if path.is_empty() || p.create <= 0 { "" } else { compared(std::fs::metadata(&*crate::compat::native(path)), p.create) };
            known.on_disk = Some((tick, text));
            text
        }
    })
}

fn compared(found: std::io::Result<std::fs::Metadata>, opened: i64) -> &'static str {
    use std::os::windows::fs::MetadataExt;
    match found {
        Ok(meta) => state_on_disk(meta.creation_time() as i64, meta.last_write_time() as i64, opened),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "Apagado depois de aberto",
        Err(_) => "",
    }
}

fn state_on_disk(created: i64, modified: i64, opened: i64) -> &'static str {
    // Quem é gravado e aberto em seguida (um instalador) fica com as horas coladas; o FAT as arredonda.
    const SLACK: i64 = 3 * 10_000_000;
    if created.max(modified) > opened + SLACK { "Trocado depois de aberto" } else { "O mesmo" }
}

fn manifest(p: &Proc, path: &str) -> Option<crate::pe::Manifest> {
    with(p, |known| known.manifest.get_or_insert_with(|| crate::pe::manifest(path)).clone())
}

/// O que o processo é para o Windows (`PROCESS_EXTENDED_BASIC_INFORMATION`): `None` se ele não diz.
fn marks(process: HANDLE) -> Option<u32> {
    // O tamanho, a informação básica (seis campos do tamanho de um ponteiro) e as marcas.
    let mut found = [0usize; 8];
    found[0] = size_of_val(&found);
    let status = unsafe { NtQueryInformationProcess(process, 0, found.as_mut_ptr().cast(), size_of_val(&found) as u32, std::ptr::null_mut()) };
    (status >= 0 && crate::compat::real_windows()).then_some(found[7] as u32)
}

const DELETING: u32 = 1 << 2;
const FROZEN: u32 = 1 << 4;
const SECURE: u32 = 1 << 7;
const SUBSYSTEM: u32 = 1 << 8;

fn status(p: &Proc, marks: u32) -> &'static str {
    match () {
        () if p.ended.is_some() => "Encerrado",
        () if marks & DELETING != 0 => "Terminando",
        () if marks & FROZEN != 0 => "Congelado pelo Windows",
        () if p.suspended => "Suspenso",
        () => "Executando",
    }
}

fn place(marks: Option<u32>) -> &'static str {
    match marks {
        None => "",
        Some(marks) if marks & SECURE != 0 => "Isolado pela virtualização (VBS)",
        Some(marks) if marks & SUBSYSTEM != 0 => "Linux (WSL 1)",
        Some(_) => "Windows",
    }
}

fn level_text(level: &str) -> &'static str {
    match level {
        "asinvoker" => "A de quem abre",
        "highestavailable" => "A maior que a pessoa tiver",
        "requireadministrator" => "Administrador",
        _ => "Não diz",
    }
}

/// O caminho está dentro da pasta do Windows (`folder`, com a barra do fim)?
pub fn inside(path: &str, folder: &str) -> bool {
    path.get(..folder.len()).is_some_and(|start| start.eq_ignore_ascii_case(folder))
}

/// Serviço, parte do Windows ou programa: o mesmo dos filtros rápidos.
fn kind(p: &Proc, path: &str, company: &str) -> &'static str {
    static WINDOWS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let folder = WINDOWS.get_or_init(|| std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string()) + "\\");
    let system = if path.is_empty() { p.session == 0 } else { inside(path, folder) && company.starts_with("Microsoft") };
    if p.service { "Serviço" } else if system { "Sistema" } else { "Programa" }
}

/// Quantas janelas cada processo tem abertas, contadas de tempos em tempos.
fn windows_of(pid: u32, tick: u64) -> u32 {
    thread_local! {
        static COUNTED: RefCell<(u64, HashMap<u32, u32>)> = RefCell::new((0, HashMap::new()));
    }
    COUNTED.with_borrow_mut(|(at, counts)| {
        if *at == 0 || tick.saturating_sub(*at) >= PULSE_MS {
            (*at, *counts) = (tick.max(1), process::with_windows());
        }
        counts.get(&pid).copied().unwrap_or(0)
    })
}

/// A memória RAM do computador, em bytes.
fn installed() -> u64 {
    static TOTAL: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *TOTAL.get_or_init(|| {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let _ = unsafe { GlobalMemoryStatusEx(&mut memory) };
        memory.ullTotalPhys
    })
}

fn memory_share(p: &Proc) -> f64 {
    p.working_set as f64 / installed().max(1) as f64 * 100.0
}

/// Há quanto tempo (ms) o processo não usa o processador.
fn idle(p: &Proc, tick: u64) -> u64 {
    if p.ended.is_some() { 0 } else { tick.saturating_sub(p.active) }
}

/// A arquitetura, dizendo também quando o Windows a emula.
fn architecture(machines: Option<(u16, u16)>, bits: u32) -> String {
    match machines {
        Some((own, native)) if own == native => crate::pe::machine_text(own).to_string(),
        // O x86 num processador x64 não é emulação: o próprio processador o executa.
        Some((0x014C, 0x8664)) => "x86".to_string(),
        Some((own, native)) => format!("{} (emulado no {})", crate::pe::machine_text(own), crate::pe::machine_text(native)),
        // Antes do Windows 10 só há Windows x86 e x64.
        None if bits == 32 => "x86".to_string(),
        None if bits == 64 => "x64".to_string(),
        None => String::new(),
    }
}

/// O processo é um daqueles sem os quais o Windows para (ProcessBreakOnTermination).
pub fn critical(pid: u32) -> Option<bool> {
    let handle = process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    read_critical(&handle)
}

fn read_critical(handle: &Owned) -> Option<bool> {
    let mut value = 0u32;
    let status = unsafe { NtQueryInformationProcess(handle.0, 29, &mut value as *mut _ as *mut c_void, 4, std::ptr::null_mut()) };
    (status >= 0).then_some(value != 0)
}

fn read_traits(pid: u32) -> Traits {
    let Ok(handle) = process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return Traits::default() };
    let bits = crate::actions::platform(pid).bits;
    let (package, app_id) = crate::compat::package(handle.0);
    // As proteções pedem o acesso maior; sem ele, "não informado".
    let full = process::open(pid, PROCESS_QUERY_INFORMATION).ok();
    let guards = GUARDS.map(|(_, _, policy, _)| {
        let full = full.as_ref()?;
        crate::compat::mitigation(full.0, policy).or_else(|| (policy == 0).then(|| old_dep(full.0)).flatten())
    });
    Traits {
        architecture: architecture(crate::compat::machines(handle.0), match bits { "32 bits" => 32, "64 bits" => 64, _ => 0 }),
        package: package.unwrap_or_default(),
        app_id: app_id.unwrap_or_default(),
        critical: read_critical(&handle),
        dpi: crate::compat::dpi_awareness(handle.0),
        guards,
        shortcut: process::Parameters::of(pid).and_then(|parameters| parameters.shortcut()).unwrap_or_default(),
        marks: marks(handle.0),
    }
}

/// A DEP como o Windows 7 a informa, só dos processos de 32 bits: os de 64 a têm sempre.
fn old_dep(process: HANDLE) -> Option<u32> {
    let mut wow = windows::core::BOOL::default();
    unsafe { windows::Win32::System::Threading::IsWow64Process(process, &mut wow) }.ok()?;
    if crate::compat::process_bits(wow.as_bool()) == 64 {
        return Some(1);
    }
    let (mut flags, mut permanent) = (0u32, windows::core::BOOL::default());
    unsafe { windows::Win32::System::Threading::GetProcessDEPPolicy(process, &mut flags, &mut permanent) }.ok()?;
    Some(flags & 1)
}

/// Uma informação do token, num espaço alinhado para as estruturas dele.
pub fn token_information(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut length = 0u32;
    unsafe {
        let _ = GetTokenInformation(token, class, None, 0, &mut length);
        if length == 0 || length > 1 << 20 {
            return None;
        }
        let mut buffer = vec![0u64; (length as usize).div_ceil(8) + 1];
        GetTokenInformation(token, class, Some(buffer.as_mut_ptr() as *mut c_void), (buffer.len() * 8) as u32, &mut length).ok()?;
        Some(buffer)
    }
}

/// O token de um processo, só para consultar.
pub fn token(pid: u32) -> Option<Owned> {
    let handle = process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(handle.0, TOKEN_QUERY, &mut token) }.ok()?;
    Some(Owned(token))
}

pub fn sid_text(sid: PSID) -> String {
    if sid.0.is_null() {
        return String::new();
    }
    let mut text = PWSTR::null();
    unsafe {
        if ConvertSidToStringSidW(sid, &mut text).is_err() || text.is_null() {
            return String::new();
        }
        let out = text.to_string().unwrap_or_default();
        LocalFree(Some(HLOCAL(text.0 as *mut c_void)));
        out
    }
}

pub fn logon_text(id: LUID) -> String {
    format!("0x{:X}", (id.HighPart as u64) << 32 | id.LowPart as u64)
}

fn read_account(pid: u32) -> Account {
    let Some(token) = token(pid) else { return Account::default() };
    let ask = |class| token_information(token.0, class);
    // SAFETY: cada classe devolve a estrutura do nome dela, num espaço alinhado.
    unsafe {
        Account {
            sid: ask(TokenUser).map_or(String::new(), |b| sid_text((*(b.as_ptr() as *const TOKEN_USER)).User.Sid)),
            logon: ask(TokenStatistics).map_or(String::new(), |b| logon_text((*(b.as_ptr() as *const TOKEN_STATISTICS)).AuthenticationId)),
            ui_access: ask(TokenUIAccess).map(|b| b[0] as u32 != 0),
            container: ask(TokenAppContainerSid).map_or(String::new(), |b| sid_text((*(b.as_ptr() as *const TOKEN_APPCONTAINER_INFORMATION)).TokenAppContainer)),
            // TokenHasRestrictions: a conta perdeu grupos ou privilégios ao abrir o processo.
            restricted: ask(windows::Win32::Security::TokenHasRestrictions).map(|b| b[0] as u32 != 0),
        }
    }
}

fn read_pulse(pid: u32) -> Pulse {
    let state = crate::actions::state(pid);
    let mut out = Pulse { directory: directory(pid).unwrap_or_default(), gpu_priority: state.gpu, coarse: state.coarse, ..Default::default() };
    if let Ok(handle) = process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        // ProcessHandleCount com oito bytes: os abertos agora e o maior número que já houve.
        let mut count = [0u32; 2];
        let status = unsafe { NtQueryInformationProcess(handle.0, 20, count.as_mut_ptr() as *mut c_void, 8, std::ptr::null_mut()) };
        out.handles = (status >= 0 && count[1] >= count[0]).then_some(count[1]);
        out.cpu_sets = crate::compat::default_cpu_sets(handle.0);
        out.marks = marks(handle.0);
        let mut groups = [0u16; 64];
        let mut length = groups.len() as u16;
        if unsafe { GetProcessGroupAffinity(handle.0, &mut length, groups.as_mut_ptr()) }.as_bool() {
            out.groups = groups[..(length as usize).min(64)].to_vec();
        }
        let (mut least, mut most, mut flags) = (0usize, 0usize, 0u32);
        if unsafe { GetProcessWorkingSetSizeEx(handle.0, &mut least, &mut most, &mut flags) }.as_bool() {
            out.limits = Some((least as u64, most as u64));
        }
    }
    if let Ok(handle) = process::open(pid, PROCESS_QUERY_INFORMATION) {
        let mut debugged = windows::core::BOOL::default();
        out.debugged = unsafe { windows::Win32::System::Diagnostics::Debug::CheckRemoteDebuggerPresent(handle.0, &mut debugged) }.is_ok().then(|| debugged.as_bool());
        // 0 e 1: objetos agora; 2 e 4: os picos (do Windows 7 em diante).
        out.gui = Some([0u32, 1, 2, 4].map(|kind| unsafe { GetGuiResources(handle.0, GET_GUI_RESOURCES_FLAGS(kind)) }));
    }
    out
}

/// A pasta de trabalho, que está na memória do próprio processo.
fn directory(pid: u32) -> Option<String> {
    let mut text = process::Parameters::of(pid)?.text(process::Parameters::CURRENT_DIRECTORY)?;
    if text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }
    Some(text)
}

/// Quantos objetos (GDI, de usuário) um processo pode ter: o limite deste Windows.
pub fn quotas() -> (u32, u32) {
    static QUOTAS: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
    *QUOTAS.get_or_init(|| {
        let key = crate::sections::Key::open(
            windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Windows",
            windows::Win32::System::Registry::KEY_WOW64_64KEY,
        );
        let read = |name: &str| key.as_ref().and_then(|key| key.dword(name)).filter(|value| *value > 0).unwrap_or(10_000);
        (read("GDIProcessHandleQuota"), read("USERProcessHandleQuota"))
    })
}

// --- O que se tira dos módulos carregados, noutra thread ---------------------------------------

/// O ambiente .NET e as bibliotecas de ampliação de imagem que o processo carregou.
#[derive(Clone, Default, PartialEq, Debug)]
struct Libraries {
    runtime: String,
    upscalers: String,
    /// Quantos módulos são. `None` se o processo não deixou ver.
    count: Option<usize>,
}

#[derive(Default)]
struct Search {
    found: HashMap<(u32, i64), (Libraries, Instant)>,
    queue: VecDeque<(u32, i64)>,
    asked: HashSet<(u32, i64)>,
    working: bool,
}

static SEARCH: Mutex<Option<Search>> = Mutex::new(None);
/// Um jogo carrega essas bibliotecas depois de aberto: vale a pena olhar de novo.
const SEARCH_AGAIN: Duration = Duration::from_secs(30);

/// `None` enquanto a primeira resposta não chega.
fn libraries(p: &Proc) -> Option<Libraries> {
    let key = (p.pid, p.create);
    let mut guard = SEARCH.lock().ok()?;
    let search = guard.get_or_insert_with(Search::default);
    let known = search.found.get(&key).map(|(found, at)| (found.clone(), at.elapsed() > SEARCH_AGAIN));
    if p.ended.is_some() {
        return Some(known.map(|(found, _)| found).unwrap_or_default());
    }
    if known.as_ref().is_none_or(|(_, old)| *old) && search.asked.insert(key) {
        search.queue.push_back(key);
        if !search.working {
            search.working = std::thread::Builder::new().spawn(look_at_modules).is_ok();
        }
    }
    known.map(|(found, _)| found)
}

fn look_at_modules() {
    loop {
        let key = {
            let Ok(mut guard) = SEARCH.lock() else { return };
            let Some(search) = guard.as_mut() else { return };
            let Some(key) = search.queue.pop_front() else {
                search.working = false;
                // Quem não é visto há muito tempo já terminou.
                search.found.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(600));
                return;
            };
            key
        };
        let found = process::modules(key.0).map_or(Libraries::default(), |modules| {
            let paths: Vec<&str> = modules.iter().map(|module| module.path.as_str()).collect();
            Libraries { count: Some(paths.len()), ..sort_out(&paths, |path| process::file_info(path).version) }
        });
        if let Ok(mut guard) = SEARCH.lock()
            && let Some(search) = guard.as_mut()
        {
            search.asked.remove(&key);
            search.found.insert(key, (found, Instant::now()));
        }
    }
}

/// As bibliotecas que ampliam imagens ou criam quadros nos jogos, pelo nome do arquivo.
const UPSCALERS: [(&str, &str); 12] = [
    ("nvngx_dlss.dll", "DLSS"),
    ("nvngx_dlssg.dll", "DLSS Frame Generation"),
    ("nvngx_dlssd.dll", "DLSS Ray Reconstruction"),
    ("libxess.dll", "XeSS"),
    ("libxess_dx11.dll", "XeSS"),
    ("libxess_fg.dll", "XeSS Frame Generation"),
    ("amd_fidelityfx_dx12.dll", "FSR"),
    ("amd_fidelityfx_vk.dll", "FSR"),
    ("amd_fidelityfx_upscaler_dx12.dll", "FSR"),
    ("amd_fidelityfx_framegeneration_dx12.dll", "FSR Frame Generation"),
    ("ffx_fsr2_api_x64.dll", "FSR 2"),
    ("ffx_fsr3_x64.dll", "FSR 3"),
];

fn sort_out(paths: &[&str], version: impl Fn(&str) -> String) -> Libraries {
    let mut out = Libraries::default();
    let (mut runtimes, mut upscalers): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let with_version = |name: &str, path: &str| {
        // "8.0.1024.46610 @Commit…": o que interessa vem antes do primeiro espaço.
        let version = version(path).replace(',', ".");
        format!("{name} {}", version.split_whitespace().next().unwrap_or("")).trim().to_string()
    };
    for path in paths {
        let mut steps = path.rsplit('\\');
        let name = steps.next().unwrap_or("").to_ascii_lowercase();
        let (folder, above) = (steps.next().unwrap_or(""), steps.next().unwrap_or(""));
        let runtime = match name.as_str() {
            "clr.dll" | "mscorwks.dll" => Some(with_version(".NET Framework", path)),
            // Instalado, o .NET fica numa pasta com o número dele.
            "coreclr.dll" if above.eq_ignore_ascii_case("Microsoft.NETCore.App") => Some(format!(".NET {folder}")),
            "coreclr.dll" => Some(with_version(".NET", path)),
            "mono-2.0-bdwgc.dll" | "mono-2.0-sgen.dll" | "mono.dll" => Some("Mono".to_string()),
            _ => None,
        };
        runtimes.extend(runtime);
        if let Some((_, title)) = UPSCALERS.iter().find(|(file, _)| *file == name) {
            upscalers.push(with_version(title, path));
        }
    }
    runtimes.dedup();
    out.runtime = runtimes.join(", ");
    out.upscalers = upscalers.join(", ");
    out
}

// --- O texto de cada dado -------------------------------------------------------------------------

fn yes(value: Option<bool>) -> String {
    match value {
        Some(true) => "Sim",
        Some(false) => "Não",
        None => "",
    }
    .to_string()
}

fn kilobytes(bytes: u64) -> String {
    thousands(bytes / 1024)
}

/// O estado de uma proteção; vazio quando este Windows (ou o processo) não diz.
pub fn guard_text(index: usize, value: Option<u32>) -> &'static str {
    let (_, _, policy, bits) = GUARDS[index];
    let Some(value) = value else { return "" };
    match policy {
        // Só a parte de baixo misturada já é ASLR; forçada e com endereços de 64 bits é a completa.
        1 if value & 0b110 == 0b110 => "Completo",
        1 if value & bits != 0 => "Sim",
        8 if value & 1 != 0 => "Só da Microsoft",
        8 if value & 2 != 0 => "Só da loja",
        _ if value & bits != 0 => "Sim",
        _ => "Não",
    }
}

/// O que as folhas de "Detalhes" mostram, lido agora: lá quem pergunta é outra thread, que não
/// tem o que esta lembra.
pub fn fresh(pid: u32) -> (Account, Traits) {
    (read_account(pid), read_traits(pid))
}

pub fn fresh_pulse(pid: u32) -> Pulse {
    read_pulse(pid)
}

pub fn dpi_text(kind: Option<u32>) -> &'static str {
    match kind {
        Some(0) => "Não ajusta",
        Some(1) => "A do sistema",
        Some(2) => "A de cada monitor",
        Some(_) => "A de cada monitor (v2)",
        None => "",
    }
}

/// Bytes com sinal, em K: "+1.234", "−56" ou vazio se não mudou.
fn signed(bytes: f64) -> String {
    let k = (bytes / 1024.0).round() as i64;
    match k {
        0 => String::new(),
        1.. => format!("+{}", thousands(k as u64)),
        _ => format!("-{}", thousands(k.unsigned_abs())),
    }
}

fn share(now: u32, quota: u32) -> f64 {
    now as f64 / quota.max(1) as f64 * 100.0
}

pub fn text(datum: Datum, p: &Proc, path: &str, tick: u64) -> String {
    let file = || with(p, |known| known.file.get_or_insert_with(|| process::file_info(path)).clone());
    let header = |f: &dyn Fn(&crate::pe::Header) -> String| crate::pe::known(path).header.as_ref().map_or(String::new(), f);
    let count = |n: Option<u32>| n.map_or(String::new(), |n| thousands(n as u64));
    let gui = |i: usize| pulse(p, tick).gui.map(|gui| gui[i]);
    let arrived = |text: Option<String>| text.unwrap_or_else(|| WAITING.to_string());
    // Zero fica em branco, como nas outras contagens que quase todos têm vazias.
    let some = |n: u32| if n == 0 { String::new() } else { thousands(n as u64) };
    match datum {
        Datum::Version => file().version,
        Datum::Product => file().product,
        Datum::FileSize if crate::pe::known(path).size == 0 => String::new(),
        Datum::FileSize => thousands(crate::pe::known(path).size.div_ceil(1024)),
        Datum::FileCreated => process::local_time(crate::pe::known(path).created),
        Datum::FileModified => process::local_time(crate::pe::known(path).modified),
        Datum::Built => header(&|h| h.built.map_or(String::new(), process::local_time)),
        Datum::Signature => crate::signature::cell(path).to_string(),
        Datum::Signer => crate::signature::signer_cell(path),
        Datum::Subsystem => header(&|h| h.subsystem_text().to_string()),
        Datum::FileGuards => header(&|h| h.guards()),
        Datum::Architecture => traits(p).architecture,
        Datum::Package => traits(p).package,
        Datum::AppId => traits(p).app_id,
        Datum::Critical => yes(traits(p).critical),
        Datum::Runtime => libraries(p).map_or(WAITING.to_string(), |found| found.runtime),
        Datum::Upscalers => libraries(p).map_or(WAITING.to_string(), |found| found.upscalers),
        Datum::Directory => pulse(p, tick).directory,
        Datum::PeakHandles => count(pulse(p, tick).handles),
        Datum::Sid => account(p).sid,
        Datum::Logon => account(p).logon,
        Datum::UiAccess => yes(account(p).ui_access),
        Datum::Container => account(p).container,
        Datum::Guard(i) => guard_text(i as usize, traits(p).guards[i as usize]).to_string(),
        Datum::CpuSets => match pulse(p, tick).cpu_sets {
            Some(sets) if sets.is_empty() => "Todos".to_string(),
            Some(sets) => sets.iter().map(u32::to_string).collect::<Vec<_>>().join(", "),
            None => String::new(),
        },
        Datum::CpuGroups => pulse(p, tick).groups.iter().map(u16::to_string).collect::<Vec<_>>().join(", "),
        Datum::SharedWs => kilobytes(p.working_set.saturating_sub(p.private_ws)),
        Datum::Grown => signed(p.growth.total(p.private_bytes) as f64),
        Datum::GrowthRate => p.growth.rate(tick, p.private_bytes).map_or(String::new(), signed),
        Datum::MinWs => pulse(p, tick).limits.map_or(String::new(), |(least, _)| kilobytes(least)),
        Datum::MaxWs => pulse(p, tick).limits.map_or(String::new(), |(_, most)| kilobytes(most)),
        Datum::DiskRead => rate(p.disk.map(|(rate, _)| rate[0])),
        Datum::DiskWrite => rate(p.disk.map(|(rate, _)| rate[1])),
        Datum::DiskReadBytes => p.disk.map_or(String::new(), |(_, total)| kilobytes(total[0])),
        Datum::DiskWriteBytes => p.disk.map_or(String::new(), |(_, total)| kilobytes(total[1])),
        Datum::Dpi => dpi_text(traits(p).dpi).to_string(),
        Datum::PeakGdi => count(gui(2)),
        Datum::PeakUser => count(gui(3)),
        Datum::Net => header(&|h| yes(Some(h.net))),
        Datum::Original => file().original,
        Datum::Copyright => file().copyright,
        Datum::Origin => crate::origin::of(path).text(),
        Datum::Compat => arrived(crate::origin::compatibility(path)),
        Datum::Sha256 => arrived(crate::origin::sha256(path).map(|sum| sum.to_string())),
        Datum::Devices => arrived(crate::consent::text(path, &traits(p).package)),
        Datum::Sound => arrived(crate::sound::text(p.pid)),
        Datum::Connections => arrived(crate::connections::counts(p.pid).map(|(open, _)| some(open))),
        Datum::Listening => arrived(crate::connections::counts(p.pid).map(|(_, ports)| some(ports))),
        Datum::GpuCard => p.gpu_card.clone(),
        Datum::GpuEngine => p.gpu_engine.clone(),
        Datum::Debugged => yes(pulse(p, tick).debugged),
        Datum::Shortcut => traits(p).shortcut,
        Datum::Kind => kind(p, path, &file().company).to_string(),
        Datum::Status => status(p, pulse(p, tick).marks.unwrap_or(0)).to_string(),
        Datum::Children => some(p.children),
        Datum::Windows => some(windows_of(p.pid, tick)),
        Datum::ModuleCount => libraries(p).map_or(WAITING.to_string(), |found| found.count.map_or(String::new(), |n| thousands(n as u64))),
        Datum::ExitCode => {
            crate::metrics::want_exits();
            p.exit_code.map_or(String::new(), process::exit_text)
        }
        Datum::Where => place(traits(p).marks).to_string(),
        Datum::OnDisk => on_disk(p, path, tick).to_string(),
        Datum::Asked => manifest(p, path).map_or("", |found| level_text(&found.level)).to_string(),
        Datum::MadeFor => manifest(p, path).map_or(String::new(), |found| found.windows.join(", ")),
        Datum::Oldest => header(&|h| h.oldest_text()),
        Datum::LongPaths => yes(manifest(p, path).map(|found| found.long_paths)),
        Datum::Restricted => yes(account(p).restricted),
        Datum::CpuPeak if p.cpu_peak < 0.005 => String::new(),
        Datum::CpuPeak => format!("{:.2}", p.cpu_peak).replace('.', ","),
        // Menos que isto é o intervalo entre duas leituras.
        Datum::Idle if idle(p, tick) < 5000 => String::new(),
        Datum::Idle => match idle(p, tick) / 1000 {
            seconds @ ..60 => format!("{seconds} s"),
            seconds => crate::facts::lasted(seconds * 1000),
        },
        Datum::MemoryShare => format!("{:.2}", memory_share(p)).replace('.', ","),
        Datum::GpuPriority => crate::actions::gpu_text(pulse(p, tick).gpu_priority).to_string(),
        Datum::Coarse => yes(pulse(p, tick).coarse),
        Datum::GpuCommitted if p.gpu_committed == 0 => String::new(),
        Datum::GpuCommitted => kilobytes(p.gpu_committed),
        Datum::GpuWork(work) => crate::gpu::usage_text(p.gpu_work[work as usize]).unwrap_or_default(),
        Datum::GdiShare => gui(0).map_or(String::new(), |now| percent(share(now, quotas().0))),
        Datum::UserShare => gui(1).map_or(String::new(), |now| percent(share(now, quotas().1))),
    }
}

/// O programa está com a câmera, o microfone ou a localização agora?
pub fn uses_devices(p: &Proc, path: &str) -> bool {
    crate::consent::using(path, &traits(p).package)
}

/// Qual deles: a câmera, o microfone e a localização.
pub fn devices(p: &Proc, path: &str) -> [bool; 3] {
    crate::consent::devices(path, &traits(p).package)
}

fn rate(bytes: Option<f32>) -> String {
    // Zero fica em branco, como nas outras colunas de E/S.
    bytes.filter(|bytes| *bytes >= 512.0).map_or(String::new(), |bytes| format!("{} K/s", thousands((bytes / 1024.0).round() as u64)))
}

fn percent(value: f64) -> String {
    format!("{value:.1} %").replace('.', ",")
}

fn header_of(path: &str) -> Option<crate::pe::Header> {
    crate::pe::known(path).header
}

/// O número pelo qual um dado se ordena, quando ele é um número ou uma data.
pub fn number(datum: Datum, p: &Proc, path: &str, tick: u64) -> Option<f64> {
    let gui = |i: usize| pulse(p, tick).gui.map_or(-1.0, |gui| gui[i] as f64);
    Some(match datum {
        Datum::FileSize => crate::pe::known(path).size as f64,
        Datum::FileCreated => crate::pe::known(path).created as f64,
        Datum::FileModified => crate::pe::known(path).modified as f64,
        Datum::Built => crate::pe::known(path).header.and_then(|h| h.built).unwrap_or(0) as f64,
        Datum::PeakHandles => pulse(p, tick).handles.map_or(-1.0, |n| n as f64),
        Datum::SharedWs => p.working_set.saturating_sub(p.private_ws) as f64,
        Datum::Grown => p.growth.total(p.private_bytes) as f64,
        Datum::GrowthRate => p.growth.rate(tick, p.private_bytes).unwrap_or(0.0),
        Datum::MinWs => pulse(p, tick).limits.map_or(-1.0, |(least, _)| least as f64),
        Datum::MaxWs => pulse(p, tick).limits.map_or(-1.0, |(_, most)| most as f64),
        Datum::DiskRead => p.disk.map_or(-1.0, |(rate, _)| rate[0] as f64),
        Datum::DiskWrite => p.disk.map_or(-1.0, |(rate, _)| rate[1] as f64),
        Datum::DiskReadBytes => p.disk.map_or(-1.0, |(_, total)| total[0] as f64),
        Datum::DiskWriteBytes => p.disk.map_or(-1.0, |(_, total)| total[1] as f64),
        Datum::PeakGdi => gui(2),
        Datum::PeakUser => gui(3),
        Datum::GdiShare => gui(0),
        Datum::Connections => crate::connections::counts(p.pid).map_or(-1.0, |(open, _)| open as f64),
        Datum::Listening => crate::connections::counts(p.pid).map_or(-1.0, |(_, ports)| ports as f64),
        Datum::UserShare => gui(1),
        Datum::Children => p.children as f64,
        Datum::Windows => windows_of(p.pid, tick) as f64,
        Datum::ModuleCount => libraries(p).and_then(|found| found.count).map_or(-1.0, |n| n as f64),
        Datum::ExitCode => p.exit_code.map_or(-1.0, |code| code as f64),
        Datum::Oldest => header_of(path).map_or(-1.0, |h| h.oldest.0 as f64 * 100.0 + h.oldest.1 as f64),
        Datum::CpuPeak => (p.cpu_peak * 100.0).round() as f64,
        Datum::Idle => idle(p, tick) as f64,
        Datum::MemoryShare => (memory_share(p) * 100.0).round(),
        Datum::GpuPriority => pulse(p, tick).gpu_priority.map_or(-1.0, |class| class as f64),
        Datum::GpuCommitted => p.gpu_committed as f64,
        Datum::GpuWork(work) => (p.gpu_work[work as usize] * 100.0).round() as f64,
        _ => return None,
    })
}

impl Datum {
    /// O texto veio do Windows ou de um programa: não se traduz.
    pub fn raw(self) -> bool {
        matches!(self, Self::Version | Self::Product | Self::Package | Self::AppId | Self::Directory | Self::Sid | Self::Logon | Self::Container | Self::CpuSets | Self::CpuGroups | Self::Original | Self::Copyright | Self::GpuCard | Self::Shortcut | Self::MadeFor | Self::Oldest)
    }

    /// Muda a cada leitura.
    pub fn quick(self) -> bool {
        self.disk() || matches!(self, Self::CpuPeak | Self::Idle | Self::MemoryShare | Self::GpuCommitted | Self::GpuWork(_) | Self::ExitCode | Self::Status)
    }

    /// Precisa da contagem do que chegou aos discos (`Metrics::want_disk`).
    pub fn disk(self) -> bool {
        matches!(self, Self::DiskRead | Self::DiskWrite | Self::DiskReadBytes | Self::DiskWriteBytes)
    }
}

/// Os serviços que o processo hospeda, pelos nomes que aparecem na tela.
pub fn services_text(m: &Metrics, pid: u32) -> String {
    let title = |(name, title): &(String, String)| if title.is_empty() { name.clone() } else { title.clone() };
    m.services.get(&pid).map_or(String::new(), |list| list.iter().map(title).collect::<Vec<_>>().join(", "))
}

/// Quem iniciou o processo, mesmo que já não exista (aí só resta o número).
pub fn starter_text(m: &Metrics, p: &Proc) -> String {
    match (p.starter, m.procs.get(&p.parent)) {
        (0, _) => String::new(),
        (_, Some(parent)) if p.parent != 0 && parent.ended.is_none() => format!("{} ({})", parent.name, parent.pid),
        (starter, _) => format!("{starter}, já encerrado"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bibliotecas_dos_modulos() {
        let paths = [
            "C:\\jogo\\jogo.exe",
            "C:\\Program Files\\dotnet\\shared\\Microsoft.NETCore.App\\8.0.10\\coreclr.dll",
            "C:\\jogo\\NVNGX_dlss.dll",
            "C:\\jogo\\libxess.dll",
        ];
        let found = sort_out(&paths, |path| if path.contains("dlss") { "3,7,10,0".into() } else { String::new() });
        assert_eq!(found, Libraries { runtime: ".NET 8.0.10".into(), upscalers: "DLSS 3.7.10.0, XeSS".into(), count: None });
        let framework = sort_out(&["C:\\Windows\\Microsoft.NET\\Framework64\\v4.0.30319\\clr.dll"], |_| "4.8.9261.0 built by: NET481".into());
        assert_eq!(framework.runtime, ".NET Framework 4.8.9261.0");
        assert_eq!(sort_out(&["C:\\solto\\coreclr.dll"], |_| "9.0.1".into()).runtime, ".NET 9.0.1");
    }

    #[test]
    fn textos_dos_dados() {
        assert_eq!(architecture(Some((0x8664, 0x8664)), 64), "x64");
        assert_eq!(architecture(Some((0x014C, 0x8664)), 32), "x86");
        assert_eq!(architecture(Some((0x8664, 0xAA64)), 64), "x64 (emulado no ARM64)");
        assert_eq!(architecture(None, 32), "x86");
        assert_eq!(architecture(None, 0), "");
        assert_eq!((guard_text(1, Some(0b111)), guard_text(1, Some(1)), guard_text(1, Some(0))), ("Completo", "Sim", "Não"));
        assert_eq!((guard_text(5, Some(1)), guard_text(5, Some(2)), guard_text(5, None)), ("Só da Microsoft", "Só da loja", ""));
        assert_eq!((signed(2048.0), signed(-3000.0), signed(10.0)), ("+2".into(), "-3".into(), String::new()));
        assert_eq!(percent(12.34), "12,3 %");
        for (i, (key, ..)) in GUARDS.iter().enumerate() {
            assert!(GUARDS.iter().skip(i + 1).all(|(other, ..)| other != key));
        }
    }

    #[test]
    fn como_o_processo_esta() {
        assert_eq!([state_on_disk(5, 9, 10), state_on_disk(50_000_000, 9, 10), state_on_disk(5, 50_000_000, 10)], ["O mesmo", "Trocado depois de aberto", "Trocado depois de aberto"]);
        assert_eq!(compared(std::fs::metadata("C:\\nao\\existe.exe").map_err(|_| std::io::ErrorKind::NotFound.into()), 10), "Apagado depois de aberto");
        assert_eq!([place(Some(SECURE)), place(Some(SUBSYSTEM)), place(Some(1)), place(None)], ["Isolado pela virtualização (VBS)", "Linux (WSL 1)", "Windows", ""]);
        assert_eq!([level_text("asinvoker"), level_text("requireadministrator"), level_text("")], ["A de quem abre", "Administrador", "Não diz"]);
        assert!(inside("c:\\WINDOWS\\system32\\a.exe", "C:\\Windows\\") && !inside("C:\\Windows.old\\a.exe", "C:\\Windows\\"));
        assert_eq!(guard_text(14, Some(1)), "Não");
        assert_eq!(guard_text(14, Some(0b1001)), "Sim");
        assert!(installed() > 0);
    }

    #[test]
    fn este_processo() {
        let me = std::process::id();
        let (traits, account, pulse) = (read_traits(me), read_account(me), read_pulse(me));
        println!("{} critico {:?} dpi {:?} {:?}", traits.architecture, traits.critical, traits.dpi, traits.guards);
        println!("{} {} {:?} {:?}", account.sid, account.logon, account.ui_access, account.container);
        println!("{:?} {:?} {:?} {:?} {:?} {}", pulse.handles, pulse.gui, pulse.limits, pulse.cpu_sets, pulse.groups, pulse.directory);
        assert!(!pulse.directory.is_empty() && account.sid.starts_with("S-1-"));
        assert_ne!(traits.critical, Some(true));
        println!("marcas {:?} {:?}, restrita {:?}, placa de vídeo {:?}, relógio {:?}", traits.marks, pulse.marks, account.restricted, pulse.gpu_priority, pulse.coarse);
        assert!(quotas().0 > 0);
    }
}
