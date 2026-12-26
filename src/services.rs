//! Os serviços e os drivers, como o Gerenciador de Serviços os conhece: o que são, em
//! que pé estão, quem os inicia, do que dependem e o que já deu errado com eles.
//! A página dos drivers junta outras coisas a esta lista (`devices.rs`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Duration;

use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows::Win32::Storage::FileSystem::READ_CONTROL;
use windows::Win32::System::Diagnostics::Debug::{FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, ENUM_SERVICE_TYPE, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
    QueryServiceConfig2W, QueryServiceConfigW, QueryServiceObjectSecurity, SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_CONFIG,
    SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
    SERVICE_CONFIG_LAUNCH_PROTECTED, SERVICE_CONFIG_PREFERRED_NODE, SERVICE_CONFIG_PRESHUTDOWN_INFO, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
    SERVICE_CONFIG_SERVICE_SID_INFO, SERVICE_CONFIG_TRIGGER_INFO, SERVICE_DESCRIPTIONW, SERVICE_FAILURE_ACTIONSW, SERVICE_QUERY_CONFIG,
    SERVICE_REQUIRED_PRIVILEGES_INFOW, SERVICE_STATE_ALL, SERVICE_TRIGGER, SERVICE_TRIGGER_INFO, SERVICE_WIN32,
};
use windows::core::{GUID, PCWSTR, PWSTR};

use crate::process::{self, FileInfo, local_time};
use crate::sections::{Data, Key, Row, executable_of, expand, pwstr, reg_list, windows_directory};
use crate::ui::wide;

/// As colunas da página Serviços que os filtros e os menus procuram pelo número.
const CELL_PID: usize = 4;
pub const CELL_COMPANY: usize = 7;
pub const CELL_STATE: usize = 9;
pub const CELL_ACCOUNT: usize = 10;
pub const CELL_TRIGGERS: usize = 17;
pub const CELL_EXIT: usize = 16;
pub const CELL_FAULTS: usize = 28;
pub const CELL_NOTES: usize = 32;
/// As que andam com o processo do serviço, preenchidas pela janela (`follow`).
const CELL_CPU: usize = 35;
const CELL_MEMORY: usize = 36;
const CELL_SINCE: usize = 37;
const CELL_AGE: usize = 38;
pub const FOLLOWED: [usize; 4] = [CELL_SINCE, CELL_AGE, CELL_CPU, CELL_MEMORY];

/// Escrito nos detalhes de quem aponta para um arquivo que não existe.
pub const MISSING: &str = "arquivo não encontrado";
/// O serviço cujo caminho tem espaços e não tem aspas.
pub const UNQUOTED: &str = "caminho com espaços e sem aspas: o Windows pode abrir outro programa no lugar deste";
/// Quem já foi excluído, mas ainda está em uso.
pub const LEAVING: &str = "marcado para exclusão: some quando ninguém mais o usar ou quando o Windows reiniciar";

/// Os grupos das duas páginas, sempre os mesmos.
pub const GROUPS: [&str; 4] = ["Iniciados", "Pausados", "Mudando de estado", "Parados"];

/// O grupo de um estado do Gerenciador de Serviços.
pub fn group_of(state: u32) -> usize {
    match state {
        4 => 0,
        7 => 1,
        1 => 3,
        _ => 2,
    }
}

pub fn state_name(state: u32) -> &'static str {
    match state {
        1 => "Parado",
        2 => "Iniciando",
        3 => "Parando",
        4 => "Executando",
        5 => "Retomando",
        6 => "Pausando",
        7 => "Pausado",
        _ => "",
    }
}

pub fn start_type(start: u32, delayed: bool) -> &'static str {
    match start {
        0 => "Boot",
        1 => "Sistema",
        2 if delayed => "Automático (atrasado)",
        2 => "Automático",
        3 => "Manual",
        4 => "Desativado",
        _ => "",
    }
}

fn service_type(kind: u32) -> &'static str {
    match kind {
        k if k & 1 != 0 => "KERNEL_DRIVER",
        k if k & 2 != 0 => "FILE_SYSTEM_DRIVER",
        k if k & 8 != 0 => "RECOGNIZER_DRIVER",
        // Um para cada conta que entra, criado a partir de um modelo.
        k if k & 0x50 == 0x50 => "USER_OWN_PROCESS",
        k if k & 0x60 == 0x60 => "USER_SHARE_PROCESS",
        k if k & 0x10 != 0 => "WIN32_OWN_PROCESS",
        k if k & 0x20 != 0 => "WIN32_SHARE_PROCESS",
        _ => "",
    }
}

fn error_control(value: u32) -> &'static str {
    match value {
        0 => "Ignorar",
        1 => "Normal",
        2 => "Grave",
        3 => "Crítico",
        _ => "",
    }
}

/// O arquivo de um driver como caminho comum ("C:\Windows\System32\…").
pub fn driver_path(raw: &str, name: &str) -> String {
    let windir = windows_directory();
    let lower = raw.to_lowercase();
    if raw.is_empty() {
        format!("{windir}\\System32\\drivers\\{name}.sys")
    } else if let Some(rest) = raw.strip_prefix("\\??\\") {
        rest.to_string()
    } else if lower.starts_with("\\systemroot\\") {
        format!("{windir}{}", &raw[11..])
    } else if lower.starts_with("system32\\") || lower.starts_with("syswow64\\") {
        format!("{windir}\\{raw}")
    } else {
        raw.to_string()
    }
}

// --- Um serviço ------------------------------------------------------------------------

/// Tudo do Gerenciador de Serviços e do registro sobre um serviço ou driver.
#[derive(Default, Clone)]
pub struct Entry {
    pub name: String,
    pub display: String,
    pub kind: &'static str,
    pub state: u32,
    pub pid: u32,
    pub start: &'static str,
    /// A linha de comando; de um driver, o caminho do arquivo.
    pub command: String,
    /// O arquivo que de fato faz o serviço: a DLL, ou o executável.
    pub file: String,
    pub dll: String,
    pub host: String,
    pub account: String,
    pub depends: Vec<String>,
    pub description: String,
    pub failure: String,
    pub exit: String,
    pub triggers: String,
    pub accepts: String,
    pub protection: String,
    pub changers: String,
    pub privileges: String,
    pub sid: &'static str,
    pub patience: String,
    pub error_control: &'static str,
    pub load_group: String,
    pub changed: String,
    pub notes: Vec<String>,
}

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

/// Os serviços (ou os drivers) instalados. `None` = o Gerenciador não respondeu.
pub fn list(kind: ENUM_SERVICE_TYPE, driver: bool) -> Option<Vec<Entry>> {
    let mut entries = Vec::new();
    unsafe {
        let manager = Handle(OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE).ok()?);
        // Em pedaços de até 256 KB (o máximo por chamada), continuando de onde parou.
        let mut buf = vec![0u64; 32 * 1024];
        let mut resume = 0u32;
        loop {
            let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8);
            let (mut needed, mut count) = (0u32, 0u32);
            let listed = EnumServicesStatusExW(manager.0, SC_ENUM_PROCESS_INFO, kind, SERVICE_STATE_ALL, Some(bytes), &mut needed, &mut count, Some(&mut resume), PCWSTR::null());
            for e in std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize) {
                let status = &e.ServiceStatusProcess;
                let (name, display) = (pwstr(e.lpServiceName), pwstr(e.lpDisplayName));
                // Um nome que o Windows devolve sem achar o texto dele.
                let display = if display.starts_with('@') { crate::facts::indirect(&display) } else { display };
                let state = status.dwCurrentState.0;
                let mut notes = Vec::new();
                if group_of(state) == 2 && status.dwCheckPoint != 0 {
                    notes.push(format!("etapa {} da mudança, prevista para até {} s", status.dwCheckPoint, status.dwWaitHint.div_ceil(1000)));
                }
                if status.dwServiceFlags.0 & 1 != 0 {
                    notes.push("roda dentro de um processo do sistema".to_string());
                }
                if status.dwServiceType.0 & 0x100 != 0 {
                    notes.push("pode mostrar janelas na área de trabalho".to_string());
                }
                if status.dwServiceType.0 & 0x80 != 0 {
                    notes.push("criado para uma conta que está usando o computador".to_string());
                } else if status.dwServiceType.0 & 0x40 != 0 {
                    notes.push("modelo dos serviços criados para cada conta".to_string());
                }
                entries.push(Entry {
                    display: if display.is_empty() { name.clone() } else { display },
                    kind: service_type(status.dwServiceType.0),
                    state,
                    pid: status.dwProcessId,
                    exit: exit_text(status.dwWin32ExitCode, status.dwServiceSpecificExitCode),
                    accepts: accepts(status.dwControlsAccepted),
                    name,
                    notes,
                    ..Default::default()
                });
            }
            // Erro com `resume` diferente de zero = há mais; qualquer outro caso encerra.
            if listed.is_ok() || resume == 0 || count == 0 {
                break;
            }
        }
        let mut buf = vec![0u64; 1024]; // 8 KB: o máximo que as consultas devolvem
        for e in &mut entries {
            let name = wide(&e.name);
            let name = PCWSTR(name.as_ptr());
            // Há serviços que só deixam ler parte: a segurança é um pedido à parte.
            let whole = OpenServiceW(manager.0, name, SERVICE_QUERY_CONFIG | READ_CONTROL.0);
            let Ok(service) = whole.or_else(|_| OpenServiceW(manager.0, name, SERVICE_QUERY_CONFIG)) else {
                e.notes.push("o Windows não deixa ler a configuração".to_string());
                continue;
            };
            configuration(&Handle(service), &mut buf, driver, e);
        }
    }
    for e in &mut entries {
        registry(e, driver);
    }
    Some(entries)
}

/// O que o Gerenciador de Serviços responde sobre um deles.
unsafe fn configuration(service: &Handle, buf: &mut [u64], driver: bool, e: &mut Entry) {
    unsafe {
        let mut needed = 0u32;
        let size = size_of_val(buf) as u32;
        if QueryServiceConfigW(service.0, Some(buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW), size, &mut needed).is_ok() {
            let info = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
            let raw = pwstr(info.lpBinaryPathName);
            let start = info.dwStartType.0;
            e.error_control = error_control(info.dwErrorControl.0);
            e.load_group = pwstr(info.lpLoadOrderGroup);
            if info.dwTagId != 0 && !e.load_group.is_empty() {
                e.load_group += &format!(" #{}", info.dwTagId);
            }
            e.depends = double_list(info.lpDependencies).into_iter().map(|name| name.strip_prefix('+').map_or(name.clone(), |group| format!("grupo {group}"))).collect();
            // Nos drivers o mesmo campo é o nome do objeto no núcleo.
            e.account = if driver { String::new() } else { pwstr(info.lpServiceStartName) };
            if !driver && unquoted(&raw) {
                e.notes.push(UNQUOTED.to_string());
            }
            e.command = if driver { driver_path(&raw, &e.name) } else { raw };
            let delayed = start == 2 && !driver && query(service, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, buf) && buf[0] as u32 != 0;
            e.start = start_type(start, delayed);
        }
        if query(service, SERVICE_CONFIG_DESCRIPTION, buf) {
            e.description = pwstr((*(buf.as_ptr() as *const SERVICE_DESCRIPTIONW)).lpDescription);
        }
        let mut sd_size = 0;
        let descriptor = PSECURITY_DESCRIPTOR(buf.as_mut_ptr() as *mut c_void);
        if QueryServiceObjectSecurity(service.0, DACL_SECURITY_INFORMATION.0, Some(descriptor), size, &mut sd_size).is_ok() {
            let bytes = std::slice::from_raw_parts(buf.as_ptr() as *const u8, size.min(sd_size) as usize);
            e.changers = changers(bytes).map_or_else(|| "Todos".to_string(), |sids| {
                let mut names: Vec<String> = sids.iter().map(|sid| account_name(sid)).collect();
                names.dedup();
                names.join(", ")
            });
        }
        if driver {
            return;
        }
        if query(service, SERVICE_CONFIG_FAILURE_ACTIONS, buf) {
            let info = *(buf.as_ptr() as *const SERVICE_FAILURE_ACTIONSW);
            let actions: Vec<(i32, u32)> = if info.lpsaActions.is_null() { Vec::new() } else { std::slice::from_raw_parts(info.lpsaActions, info.cActions.min(16) as usize).iter().map(|a| (a.Type.0, a.Delay)).collect() };
            let command = pwstr(info.lpCommand);
            let reset = info.dwResetPeriod;
            let any = query(service, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG, buf) && buf[0] as u32 != 0;
            e.failure = failure_text(&actions, &command, reset, any);
        }
        if query(service, SERVICE_CONFIG_TRIGGER_INFO, buf) {
            let info = *(buf.as_ptr() as *const SERVICE_TRIGGER_INFO);
            if !info.pTriggers.is_null() {
                let mut all: Vec<String> = std::slice::from_raw_parts(info.pTriggers, info.cTriggers.min(64) as usize).iter().map(|t| trigger(t)).collect();
                all.dedup();
                e.triggers = all.join("; ");
            }
        }
        if query(service, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, buf) {
            let info = *(buf.as_ptr() as *const SERVICE_REQUIRED_PRIVILEGES_INFOW);
            e.privileges = double_list(info.pmszRequiredPrivileges).join(", ");
        }
        if query(service, SERVICE_CONFIG_SERVICE_SID_INFO, buf) {
            e.sid = match buf[0] as u32 {
                0 => "Sem identidade própria",
                1 => "Identidade própria",
                3 => "Identidade própria, com acesso restrito",
                _ => "",
            };
        }
        if query(service, SERVICE_CONFIG_PRESHUTDOWN_INFO, buf) && e.accepts.contains("aviso antecipado") {
            e.patience = format!("{} s", (buf[0] as u32).div_ceil(1000));
        }
        if query(service, SERVICE_CONFIG_LAUNCH_PROTECTED, buf) {
            // Os mesmos níveis que o processo protegido terá.
            e.protection = match buf[0] as u32 {
                1 => "Windows",
                2 => "Windows (leve)",
                3 => "Antivírus (leve)",
                _ => "",
            }.to_string();
        }
        // Sem nó escolhido, a resposta pode vir zerada: o nó 0 não se distingue disso, e se cala.
        if query(service, SERVICE_CONFIG_PREFERRED_NODE, buf) && !matches!(buf[0] as u16, 0 | u16::MAX) {
            e.notes.push(format!("prefere o nó NUMA {}", buf[0] as u16));
        }
    }
}

/// Um dos dados extras de um serviço; `false` = este Windows não o tem, ou não respondeu.
unsafe fn query(service: &Handle, level: SERVICE_CONFIG, buf: &mut [u64]) -> bool {
    buf[..8].fill(0);
    let mut needed = 0;
    let bytes = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, size_of_val(buf)) };
    unsafe { QueryServiceConfig2W(service.0, level, Some(bytes), &mut needed) }.is_ok()
}

/// Uma lista de textos, cada um com o seu zero, e outro no fim.
unsafe fn double_list(start: PWSTR) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = start.0;
    while !at.is_null() && out.len() < 256 {
        let text = unsafe { pwstr(PWSTR(at)) };
        if text.is_empty() {
            break;
        }
        at = unsafe { at.add(text.encode_utf16().count() + 1) };
        out.push(text);
    }
    out
}

/// "C:\Program Files\A B\c.exe -x": sem aspas, o Windows tenta antes "C:\Program.exe".
fn unquoted(command: &str) -> bool {
    let command = command.trim();
    !command.starts_with('"') && command.to_lowercase().contains(".exe") && executable_of(command).contains(' ')
}

/// Onde o registro guarda os serviços e os drivers.
const ROOT: &str = "SYSTEM\\CurrentControlSet\\Services";

/// O que só o registro diz: a DLL do serviço, quando a chave dele mudou e se ele já foi excluído.
fn registry(e: &mut Entry, driver: bool) {
    let open = |path: &str| Key::open(HKEY_LOCAL_MACHINE, &format!("{ROOT}\\{path}"), KEY_WOW64_64KEY);
    let key = open(&e.name);
    e.changed = key.as_ref().map_or(String::new(), |key| local_time(key.written()));
    if key.as_ref().and_then(|key| key.dword("DeleteFlag")).is_some_and(|flag| flag != 0) {
        e.notes.insert(0, LEAVING.to_string());
    }
    if driver {
        e.file = e.command.clone();
        return;
    }
    let dll = |name: &str| open(&format!("{name}\\Parameters")).map_or(String::new(), |key| key.text("ServiceDll"));
    let shared = e.command.to_lowercase().contains("svchost");
    if shared {
        e.dll = Some(dll(&e.name)).filter(|dll| !dll.is_empty()).or_else(|| key.map(|key| key.text("ServiceDll"))).unwrap_or_default();
        // O de cada conta ("CDPUserSvc_1a2b3") nem sempre repete o que está no modelo.
        if e.dll.is_empty() && let Some((template, _)) = e.name.rsplit_once('_') {
            e.dll = dll(template);
        }
        e.dll = expand(&e.dll);
        e.host = host_group(&e.command);
    }
    e.file = if e.dll.is_empty() { executable_of(&e.command) } else { e.dll.clone() };
}

/// O grupo do svchost, na linha de comando: "… svchost.exe -k netsvcs -p".
fn host_group(command: &str) -> String {
    let mut words = command.split_whitespace();
    words.find(|word| word.eq_ignore_ascii_case("-k")).and_then(|_| words.next()).unwrap_or("").to_string()
}

/// O que o serviço deixou dito ao parar.
fn exit_text(code: u32, specific: u32) -> String {
    match code {
        0 => String::new(),
        // Os dois são do próprio Gerenciador de Serviços.
        1077 => "não foi iniciado desde que o Windows ligou".to_string(),
        1066 => format!("erro {specific}, um código do próprio serviço"),
        _ => match system_message(code) {
            text if text.is_empty() => format!("erro {code}"),
            text => format!("erro {code}: {text}"),
        },
    }
}

/// O texto do Windows para um código de erro, no idioma dele ("" se não tem).
pub fn system_message(code: u32) -> String {
    let mut buf = [0u16; 512];
    let len = unsafe { FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, None, code, 0, PWSTR(buf.as_mut_ptr()), buf.len() as u32, None) } as usize;
    String::from_utf16_lossy(&buf[..len.min(512)]).trim().trim_end_matches('.').replace(['\r', '\n'], " ")
}

/// Os avisos e comandos que o serviço diz aceitar agora.
fn accepts(mask: u32) -> String {
    const CONTROLS: [(u32, &str); 14] = [
        (1, "parar"),
        (2, "pausar"),
        (4, "aviso de desligamento"),
        (0x100, "aviso antecipado de desligamento"),
        (8, "troca de parâmetros"),
        (0x10, "mudança na rede"),
        (0x20, "mudança de hardware"),
        (0x40, "mudança de energia"),
        (0x80, "troca de sessão"),
        (0x200, "acerto do relógio"),
        (0x400, "gatilhos"),
        (0x800, "saída de uma conta"),
        (0x2000, "falta de recursos"),
        (0x4000, "falta de recursos do sistema"),
    ];
    CONTROLS.iter().filter(|(bit, _)| mask & bit != 0).map(|(_, name)| *name).collect::<Vec<_>>().join(", ")
}

/// O que o Windows faz quando o serviço cai: uma ação por falha, e a última vale
/// para todas as seguintes.
fn failure_text(actions: &[(i32, u32)], command: &str, reset: u32, any: bool) -> String {
    let mut out: Vec<String> = Vec::new();
    for (kind, delay) in actions {
        let seconds = delay.div_ceil(1000);
        out.push(match kind {
            1 | 4 => format!("reinicia o serviço em {seconds} s"),
            2 => format!("reinicia o computador em {seconds} s"),
            3 if command.is_empty() => format!("executa um programa em {seconds} s"),
            3 => format!("executa “{command}” em {seconds} s"),
            _ => "não faz nada".to_string(),
        });
    }
    // A última vale para todas as falhas seguintes: repeti-la não diz nada.
    while out.len() > 1 && out[out.len() - 1] == out[out.len() - 2] {
        out.pop();
    }
    if out.iter().all(|action| action == "não faz nada") {
        return String::new();
    }
    if reset != 0 && reset != u32::MAX {
        out.push(format!("a conta das falhas recomeça depois de {}", span(reset)));
    }
    if any {
        out.push("também quando ele para por conta própria com erro".to_string());
    }
    out.join("; ")
}

/// Um tempo em segundos, na maior unidade que o divide.
pub fn span(seconds: u32) -> String {
    match seconds {
        86400 => "1 dia".to_string(),
        s if s != 0 && s % 86400 == 0 => format!("{} dias", s / 86400),
        3600 => "1 hora".to_string(),
        s if s != 0 && s % 3600 == 0 => format!("{} horas", s / 3600),
        s if s != 0 && s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

unsafe fn trigger(t: &SERVICE_TRIGGER) -> String {
    let subtype = if t.pTriggerSubtype.is_null() { GUID::zeroed() } else { unsafe { *t.pTriggerSubtype } };
    let items = if t.pDataItems.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(t.pDataItems, t.cDataItems.min(32) as usize) } };
    let texts: Vec<String> = items
        .iter()
        // 2 = texto; os outros tipos são números que só o provedor entende.
        .filter(|item| item.dwDataType.0 == 2 && !item.pData.is_null())
        .map(|item| {
            let units: Vec<u16> = unsafe { std::slice::from_raw_parts(item.pData, (item.cbData & !1) as usize) }.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
            String::from_utf16_lossy(&units).split('\0').filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
        })
        .collect();
    trigger_text(t.dwTriggerType.0, t.dwAction.0, &subtype, &texts.join(" "))
}

/// Um gatilho por extenso: o que inicia (ou para) o serviço.
fn trigger_text(kind: u32, action: u32, subtype: &GUID, data: &str) -> String {
    let id = format!("{subtype:?}").to_lowercase();
    let first = |start: &str| id.starts_with(start);
    let what = match kind {
        1 => match device_class(&id) {
            "" => format!("chega um dispositivo da classe {id}"),
            name => format!("chega um dispositivo: {name}"),
        },
        2 if first("cc4ba62a") => "o computador fica sem endereço de rede".to_string(),
        2 => "o computador ganha um endereço de rede".to_string(),
        3 if first("ddaf516e") => "o computador sai de um domínio".to_string(),
        3 => "o computador entra num domínio".to_string(),
        4 if first("a144ed38") => format!("o firewall fecha a porta {data}"),
        4 => format!("o firewall abre a porta {data}"),
        5 if first("54fb46c8") => "mudam as políticas do usuário".to_string(),
        5 => "mudam as políticas do computador".to_string(),
        6 if first("1f81d131") => format!("alguém abre o canal {data}"),
        6 => format!("alguém chama a interface {data}"),
        7 => "muda um estado do sistema".to_string(),
        20 => match publisher(&id) {
            name if name.is_empty() => format!("um evento de {id}"),
            name => format!("um evento de {name}"),
        },
        30 => "um conjunto de condições".to_string(),
        _ => format!("um gatilho do tipo {kind}"),
    };
    let what = what.trim_end().to_string();
    if action == 2 { format!("para quando: {what}") } else { format!("inicia quando: {what}") }
}

/// O nome de quem escreve eventos com aquele identificador ("" se o Windows não o conhece).
fn publisher(id: &str) -> String {
    crate::facts::text(&format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WINEVT\\Publishers\\{{{id}}}"), "")
}

/// As classes de interface que aparecem nos gatilhos do Windows.
fn device_class(id: &str) -> &'static str {
    const CLASSES: [(&str, &str); 9] = [
        ("53f56307", "disco"),
        ("4d1e55b2", "teclado, mouse ou controle (HID)"),
        ("a5dcbf10", "dispositivo USB"),
        ("0850302a", "Bluetooth"),
        ("e5323777", "câmera"),
        ("6bdd1fc6", "imagem (câmera ou scanner)"),
        ("6ac27878", "dispositivo portátil"),
        ("ba1bb692", "sensor"),
        ("50dd5230", "leitor de cartão inteligente"),
    ];
    CLASSES.iter().find(|(start, _)| id.starts_with(start)).map_or("", |(_, name)| name)
}

// --- Quem pode mudar ---------------------------------------------------------------------

/// As contas que podem trocar a configuração do serviço, fora as que já mandam em
/// tudo: por aí uma conta comum viraria administradora. `None` = qualquer um pode.
fn changers(descriptor: &[u8]) -> Option<Vec<Vec<u8>>> {
    /// Mudar a configuração, as permissões, o dono, ou tudo.
    const POWERFUL: u32 = 0x2 | 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x4000_0000;
    let half = |at: usize| descriptor.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let word = |at: usize| descriptor.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(control), Some(dacl)) = (half(2), word(16)) else { return Some(Vec::new()) };
    if control & 4 != 0 && dacl == 0 {
        return None;
    }
    let dacl = dacl as usize;
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut at = dacl + 8;
    for _ in 0..if dacl == 0 { 0 } else { half(dacl + 4).unwrap_or(0) } {
        let (Some(head), Some(size), Some(mask)) = (descriptor.get(at..at + 2), half(at + 2), word(at + 4)) else { break };
        let sid = descriptor.get(at + 8..at + size.max(8)).unwrap_or(&[]);
        // Só as entradas que permitem, e que valem para o próprio serviço.
        if head[0] == 0 && head[1] & 8 == 0 && mask & POWERFUL != 0 && sid.len() >= 8 {
            let sid = &sid[..(8 + 4 * sid[1] as usize).min(sid.len())];
            if !trusted(sid) && !out.iter().any(|known| known == sid) {
                out.push(sid.to_vec());
            }
        }
        if size < 8 {
            break;
        }
        at += size;
    }
    Some(out)
}

/// O sistema, os administradores e o instalador do Windows.
fn trusted(sid: &[u8]) -> bool {
    let text = sid_text(sid);
    matches!(text.as_str(), "S-1-5-18" | "S-1-5-32-544" | "S-1-5-32-549" | "S-1-3-0" | "S-1-3-4") || text.starts_with("S-1-5-80-956008885-")
}

/// "S-1-5-32-544" ("" se os bytes não são de um SID).
pub fn sid_text(sid: &[u8]) -> String {
    if sid.len() < 8 || sid.len() < 8 + 4 * sid[1] as usize {
        return String::new();
    }
    let authority = sid[2..8].iter().fold(0u64, |all, b| all << 8 | *b as u64);
    sid[8..8 + 4 * sid[1] as usize].chunks_exact(4).fold(format!("S-{}-{authority}", sid[0]), |text, b| format!("{text}-{}", u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
}

/// O nome da conta de um SID; sem nome (apagada, ou de outro lugar), o próprio SID.
pub fn account_name(sid: &[u8]) -> String {
    let id = sid_text(sid);
    if id.is_empty() {
        return id;
    }
    Some(process::account(PSID(sid.as_ptr() as *mut c_void))).filter(|name| !name.is_empty()).unwrap_or(id)
}

// --- Os arquivos --------------------------------------------------------------------------

/// O que há no disco com aquele caminho.
#[derive(Default, Clone)]
pub struct File {
    pub info: FileInfo,
    pub found: bool,
    pub date: String,
    pub size: u64,
}

/// Abrir centenas de arquivos é o que demora aqui: `file_infos` reparte entre threads.
pub fn files(paths: &[&str]) -> Vec<File> {
    process::file_infos(paths)
        .into_iter()
        .zip(paths)
        .map(|(info, path)| {
            let meta = (!path.is_empty()).then(|| std::fs::metadata(&*crate::compat::native(path)).ok()).flatten();
            File { info, found: meta.is_some(), date: meta.as_ref().and_then(|m| m.modified().ok()).map_or(String::new(), |time| local_time(filetime(time))), size: meta.map_or(0, |m| m.len()) }
        })
        .collect()
}

pub fn filetime(time: std::time::SystemTime) -> i64 {
    // De 1601 a 1970, em centenas de nanossegundos.
    time.duration_since(std::time::UNIX_EPOCH).map_or(0, |since| (since.as_nanos() / 100) as i64 + 116_444_736_000_000_000)
}

// --- O que o registro de eventos conta -------------------------------------------------------

/// Por serviço (o nome curto ou o de exibição, em minúsculas): quando foi instalado e
/// as falhas anotadas.
#[derive(Default)]
pub struct Diary {
    installed: HashMap<String, String>,
    /// Quantas, quando foi a última e qual foi.
    faults: HashMap<String, (usize, String, &'static str)>,
    /// A última troca do tipo de início: quando, de qual e para qual.
    switched: HashMap<String, String>,
}

impl Diary {
    pub fn read() -> Self {
        const FILTER: &str = "*[System[Provider[@Name='Service Control Manager'] and (EventID=7045 or EventID=7000 or EventID=7001 or EventID=7009 or EventID=7011 \
            or EventID=7022 or EventID=7023 or EventID=7024 or EventID=7026 or EventID=7031 or EventID=7034)]]";
        // Um serviço do Windows troca o próprio início várias vezes por dia: à parte, para não
        // tomar o lugar das falhas.
        const SWITCHES: &str = "*[System[Provider[@Name='Service Control Manager'] and (EventID=7040)]]";
        let ask = |filter, limit, seconds| crate::eventlog::query_within("System", filter, limit, Duration::from_secs(seconds)).map_or_else(Vec::new, |(events, _)| events);
        let mut diary = Self::from(&ask(FILTER, 4000, 4));
        diary.note_switches(&ask(SWITCHES, 3000, 3));
        diary
    }

    /// Os 7040, do mais novo para o mais antigo: nome de exibição, início antigo, novo e nome
    /// curto. Os dois do meio já vêm escritos pelo Windows, no idioma dele.
    fn note_switches(&mut self, events: &[crate::eventlog::Event]) {
        for event in events {
            let (display, before, after, name) = (event.at(0), event.at(1), event.at(2), event.at(3));
            let subject = if name.is_empty() { display } else { name };
            if !subject.is_empty() && !after.is_empty() {
                self.switched.entry(subject.to_lowercase()).or_insert_with(|| format!("{}; de “{before}” para “{after}”", event.when()));
            }
        }
    }

    /// Dos eventos, do mais novo para o mais antigo.
    fn from(events: &[crate::eventlog::Event]) -> Self {
        let mut diary = Self::default();
        for event in events {
            if event.id == 7045 {
                diary.installed.entry(event.at(0).to_lowercase()).or_insert_with(|| event.when());
                continue;
            }
            let (subject, what) = match event.id {
                7000 => (event.at(0), "não iniciou"),
                7001 => (event.at(0), "não iniciou, porque depende de outro que falhou"),
                7009 => (event.at(1), "demorou demais para iniciar"),
                7011 => (event.at(1), "deixou de responder"),
                7022 => (event.at(0), "travou ao iniciar"),
                7023 | 7024 => (event.at(0), "parou com erro"),
                7026 => (event.at(0), "não foi carregado na partida do Windows"),
                _ => (event.at(0), "terminou de repente"),
            };
            // O 7026 traz vários drivers, um por linha.
            let subjects: Vec<&str> = if event.id == 7026 { subject.split_whitespace().collect() } else { vec![subject] };
            for name in subjects.into_iter().filter(|name| !name.is_empty()) {
                diary.faults.entry(name.to_lowercase()).or_insert_with(|| (0, event.when(), what)).0 += 1;
            }
        }
        diary
    }

    fn find<'a, T>(map: &'a HashMap<String, T>, e: &Entry) -> Option<&'a T> {
        map.get(&e.name.to_lowercase()).or_else(|| map.get(&e.display.to_lowercase()))
    }

    pub fn installed(&self, e: &Entry) -> String {
        Self::find(&self.installed, e).cloned().unwrap_or_default()
    }

    pub fn switched(&self, e: &Entry) -> String {
        Self::find(&self.switched, e).cloned().unwrap_or_default()
    }

    pub fn faults(&self, e: &Entry) -> String {
        Self::find(&self.faults, e).map_or(String::new(), |(count, last, what)| if *count == 1 { format!("1, em {last}; {what}") } else { format!("{count}, a última em {last}; {what}") })
    }
}

/// De quem um serviço ou driver depende, e o grupo de carga em que ele está.
struct Link {
    name: String,
    group: String,
    services: Vec<String>,
    groups: Vec<String>,
}

/// De todos, serviços e drivers juntos: um serviço também depende de drivers.
fn links() -> Vec<Link> {
    let Some(root) = Key::open(HKEY_LOCAL_MACHINE, ROOT, KEY_WOW64_64KEY) else { return Vec::new() };
    let read = |name: String| {
        let key = Key::open(HKEY_LOCAL_MACHINE, &format!("{ROOT}\\{name}"), KEY_WOW64_64KEY)?;
        let values = key.values();
        let list = |wanted: &str| values.iter().find(|(found, ..)| found.eq_ignore_ascii_case(wanted)).map_or(Vec::new(), |(_, kind, data)| reg_list(*kind, data));
        // Sem tipo, a chave é só de configurações: não é um serviço.
        values.iter().any(|(found, ..)| found.eq_ignore_ascii_case("Type")).then(|| Link { name, group: list("Group").pop().unwrap_or_default(), services: list("DependOnService"), groups: list("DependOnGroup") })
    };
    root.subkeys().into_iter().filter_map(read).collect()
}

/// Quem depende de cada um, pelo nome curto em minúsculas: as dependências ao contrário.
/// Quem depende de um grupo de carga depende de todos os que estão nele.
pub struct Dependents(HashMap<String, Vec<String>>);

impl Dependents {
    pub fn read() -> Self {
        Self::from(&links())
    }

    fn from(links: &[Link]) -> Self {
        let mut members: HashMap<String, Vec<&str>> = HashMap::new();
        for link in links.iter().filter(|link| !link.group.is_empty()) {
            members.entry(link.group.to_lowercase()).or_default().push(&link.name);
        }
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for link in links {
            let inside = link.groups.iter().filter_map(|group| members.get(&group.to_lowercase())).flatten().copied();
            for on in link.services.iter().map(String::as_str).chain(inside).filter(|on| !on.eq_ignore_ascii_case(&link.name)) {
                let names = out.entry(on.to_lowercase()).or_default();
                if !names.contains(&link.name) {
                    names.push(link.name.clone());
                }
            }
        }
        Self(out)
    }

    pub fn of(&self, name: &str) -> String {
        self.0.get(&name.to_lowercase()).map_or(String::new(), |names| names.join(", "))
    }
}

/// O que o Windows ainda carrega no modo de segurança, sem e com a rede.
#[derive(Default)]
pub struct SafeMode([Option<Vec<(String, String)>>; 2]);

impl SafeMode {
    pub fn read() -> Self {
        Self(["Minimal", "Network"].map(|mode| {
            let root = crate::facts::local(&format!("SYSTEM\\CurrentControlSet\\Control\\SafeBoot\\{mode}"))?;
            Some(root.subkeys().into_iter().map(|name| (crate::facts::text(&format!("SYSTEM\\CurrentControlSet\\Control\\SafeBoot\\{mode}\\{name}"), ""), name)).collect())
        }))
    }

    /// A lista traz serviços e drivers pelo nome (ou pelo do arquivo) e grupos de carga inteiros.
    pub fn of(&self, e: &Entry, driver: bool) -> &'static str {
        let file = e.file.rsplit('\\').next().unwrap_or("");
        let group = e.load_group.split(" #").next().unwrap_or("");
        let listed = |(kind, name): &(String, String)| {
            if kind.eq_ignore_ascii_case("Driver Group") { driver && !group.is_empty() && name.eq_ignore_ascii_case(group) } else { name.eq_ignore_ascii_case(&e.name) || driver && name.eq_ignore_ascii_case(file) }
        };
        match self.0.each_ref().map(|list| list.as_ref().map(|list| list.iter().any(listed))) {
            [Some(true), _] => "Sim",
            [_, Some(true)] => "Só com a rede",
            [Some(false), Some(false)] => "Não",
            _ => "",
        }
    }
}

// --- A página ----------------------------------------------------------------------------------

pub fn services(_: Vec<u32>) -> Data {
    let diary = std::thread::spawn(Diary::read);
    let Some(entries) = list(SERVICE_WIN32, false) else { return Data::default() };
    let paths: Vec<&str> = entries.iter().map(|e| e.file.as_str()).collect();
    let files = files(&paths);
    let (above, safe) = (Dependents::read(), SafeMode::read());
    let diary = diary.join().unwrap_or_default();
    let mut rows: Vec<Row> = entries.iter().zip(files).map(|(e, file)| row(e, file, &above, &diary, safe.of(e, false), &roommates(&entries, e))).collect();
    rows.sort_by_cached_key(|row| (row.group, row.cells[0].to_lowercase()));
    Data { groups: GROUPS.map(String::from).to_vec(), rows, ..Default::default() }
}

/// Os outros serviços do mesmo processo: o tempo, a CPU e a memória dele são de todos.
fn roommates(entries: &[Entry], e: &Entry) -> String {
    entries.iter().filter(|other| e.pid != 0 && other.pid == e.pid && other.name != e.name).map(|other| other.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// Preenche o que anda com o processo de cada serviço. Devolve se algo mudou.
pub fn follow(rows: &mut [Row], m: &crate::metrics::Metrics) -> bool {
    let now = crate::metrics::filetime_now();
    let mut changed = false;
    for row in rows.iter_mut().filter(|row| row.cells.len() > CELL_AGE) {
        let process = row.cells[CELL_PID].parse().ok().and_then(|pid: u32| m.procs.get(&pid)).filter(|p| p.ended.is_none());
        let since = process.map_or(String::new(), |p| crate::facts::when(p.create));
        // Um PID que já é de outro processo não é mais o do serviço.
        let process = process.filter(|_| matches!(row.cells[CELL_SINCE].as_str(), known if known.is_empty() || known == since));
        let cells = process.map_or_else(|| [row.cells[CELL_SINCE].clone(), String::new(), String::new(), String::new()], |p| {
            let age = if p.create > 0 { crate::facts::lasted((now - p.create).max(0) as u64 / 10_000) } else { String::new() };
            [since, age, format!("{:.0}", p.cpu), crate::perf::thousands(p.working_set / 1024)]
        });
        for (column, cell) in FOLLOWED.into_iter().zip(cells) {
            if row.cells[column] != cell {
                row.cells[column] = cell;
                changed = true;
            }
        }
    }
    changed
}

fn row(e: &Entry, file: File, above: &Dependents, diary: &Diary, safe: &str, roommates: &str) -> Row {
    let mut notes = e.notes.clone();
    if !roommates.is_empty() {
        notes.push(format!("divide o processo com: {roommates}"));
    }
    if !file.found && !e.file.is_empty() {
        notes.insert(0, MISSING.to_string());
    }
    let info = file.info;
    Row {
        key: e.name.clone(),
        cells: vec![
            e.display.clone(),
            e.start.to_string(),
            e.name.clone(),
            e.kind.to_string(),
            if e.pid != 0 { e.pid.to_string() } else { String::new() },
            e.command.clone(),
            info.product,
            info.company,
            if e.description.is_empty() { info.description.clone() } else { e.description.clone() },
            state_name(e.state).to_string(),
            e.account.clone(),
            e.dll.clone(),
            e.host.clone(),
            e.depends.join(", "),
            above.of(&e.name),
            e.failure.clone(),
            e.exit.clone(),
            e.triggers.clone(),
            e.accepts.clone(),
            e.protection.clone(),
            e.changers.clone(),
            e.privileges.clone(),
            e.sid.to_string(),
            e.patience.clone(),
            e.error_control.to_string(),
            e.load_group.clone(),
            diary.installed(e),
            e.changed.clone(),
            diary.faults(e),
            info.version,
            file.date,
            info.description,
            notes.join("; "),
            // A assinatura e quem assinou: `sections::SIGNED`.
            String::new(),
            String::new(),
            // Os quatro de `follow`.
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            diary.switched(e),
            safe.to_string(),
        ],
        icon: e.file.clone(),
        group: group_of(e.state),
    }
}

/// Devia estar rodando: começa com o Windows, não espera nada e está parado.
pub fn idle_automatic(row: &Row) -> bool {
    let cell = |column: usize| row.cells.get(column).map_or("", String::as_str);
    cell(1) == "Automático" && cell(CELL_STATE) == "Parado" && cell(CELL_TRIGGERS).is_empty()
}

/// Está parado e o último código dele é de erro.
pub fn stopped_with_error(row: &Row) -> bool {
    row.cells.get(CELL_STATE).is_some_and(|state| state == "Parado") && row.cells.get(CELL_EXIT).is_some_and(|text| text.starts_with("erro "))
}

/// Os textos de um valor de várias linhas do registro, sem os vazios.
pub fn registry_list(key: &Key, name: &str) -> Vec<String> {
    key.value(name).map_or(Vec::new(), |(kind, data)| reg_list(kind, &data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eventlog::Event;

    #[test]
    fn estados_e_grupos() {
        assert_eq!([4, 7, 1, 2, 3, 5, 6].map(group_of), [0, 1, 3, 2, 2, 2, 2]);
        assert_eq!([0x10, 0x20, 0x50, 0x60, 0xD0, 0xE0, 0x110, 1, 2].map(service_type), [
            "WIN32_OWN_PROCESS", "WIN32_SHARE_PROCESS", "USER_OWN_PROCESS", "USER_SHARE_PROCESS", "USER_OWN_PROCESS", "USER_SHARE_PROCESS", "WIN32_OWN_PROCESS", "KERNEL_DRIVER", "FILE_SYSTEM_DRIVER",
        ]);
        assert_eq!(accepts(1 | 4 | 0x100), "parar, aviso de desligamento, aviso antecipado de desligamento");
        assert_eq!(host_group(r"C:\Windows\system32\svchost.exe -k netsvcs -p -s Appinfo"), "netsvcs");
        assert_eq!((exit_text(0, 0).as_str(), exit_text(1066, 7).as_str()), ("", "erro 7, um código do próprio serviço"));
    }

    #[test]
    fn acoes_depois_de_uma_falha() {
        assert_eq!(failure_text(&[(1, 60000), (1, 60000), (1, 60000)], "", 86400, false), "reinicia o serviço em 60 s; a conta das falhas recomeça depois de 1 dia");
        assert_eq!(failure_text(&[(1, 0), (0, 0)], "", 0, true), "reinicia o serviço em 0 s; não faz nada; também quando ele para por conta própria com erro");
        assert_eq!(failure_text(&[(3, 1500), (2, 1)], "a.exe", u32::MAX, false), "executa “a.exe” em 2 s; reinicia o computador em 1 s");
        // Sem ação nenhuma não há o que dizer.
        assert_eq!((failure_text(&[], "", 10, true), failure_text(&[(0, 0), (0, 0)], "", 10, true)), (String::new(), String::new()));
        assert_eq!([90, 120, 7200, 172800, 0].map(span), ["90 s", "2 min", "2 horas", "2 dias", "0 s"]);
    }

    #[test]
    fn gatilhos_por_extenso() {
        let id = GUID::from_u128;
        assert_eq!(trigger_text(1, 1, &id(0x53f56307_b6bf_11d0_94f2_00a0c91efb8b), "USBSTOR\\GenDisk"), "inicia quando: chega um dispositivo: disco");
        assert_eq!(trigger_text(2, 2, &id(0xcc4ba62a_162e_4648_847a_b6bdf993e335), ""), "para quando: o computador fica sem endereço de rede");
        assert_eq!(trigger_text(4, 1, &id(0xb7569e07_8421_4ee0_ad10_86915afdad09), "5001 UDP"), "inicia quando: o firewall abre a porta 5001 UDP");
        assert_eq!(trigger_text(6, 1, &id(0x1f81d131_3fac_4537_9e0c_7e7b0c2f4b55), "trkwks"), "inicia quando: alguém abre o canal trkwks");
        assert_eq!(trigger_text(20, 1, &GUID::zeroed(), ""), "inicia quando: um evento de 00000000-0000-0000-0000-000000000000");
    }

    #[test]
    fn quem_depende_de_quem() {
        let link = |name: &str, group: &str, services: &[&str], groups: &[&str]| Link { name: name.into(), group: group.into(), services: services.iter().map(|s| s.to_string()).collect(), groups: groups.iter().map(|s| s.to_string()).collect() };
        let above = Dependents::from(&[
            link("afd", "PNP_TDI", &[], &[]),
            link("Dhcp", "TDI", &["Afd", "NSI"], &[]),
            link("LanmanWorkstation", "NetworkProvider", &["nsi"], &["TDI", "pnp_tdi"]),
            link("Eu", "TDI", &[], &["TDI"]),
        ]);
        // O driver mostra o serviço, e o membro do grupo, quem pede o grupo inteiro.
        assert_eq!((above.of("AFD").as_str(), above.of("nsi").as_str()), ("Dhcp, LanmanWorkstation", "Dhcp, LanmanWorkstation"));
        assert_eq!((above.of("dhcp").as_str(), above.of("Eu").as_str(), above.of("x").as_str()), ("LanmanWorkstation, Eu", "LanmanWorkstation", ""));
    }

    #[test]
    fn modo_de_seguranca() {
        let list = |items: &[(&str, &str)]| Some(items.iter().map(|(kind, name)| (kind.to_string(), name.to_string())).collect::<Vec<_>>());
        let safe = SafeMode([list(&[("Service", "CryptSvc"), ("Driver Group", "Base"), ("Driver", "vga.sys")]), list(&[("Service", "cryptsvc"), ("Service", "Dhcp")])]);
        let entry = |name: &str, group: &str, file: &str| Entry { name: name.into(), load_group: group.into(), file: file.into(), ..Default::default() };
        assert_eq!([entry("CryptSvc", "", ""), entry("Dhcp", "", ""), entry("Spooler", "Base", "")].map(|e| safe.of(&e, false)), ["Sim", "Só com a rede", "Não"]);
        assert_eq!([entry("Beep", "Base #2", ""), entry("VgaSave", "", r"C:\Windows\System32\drivers\vga.sys")].map(|e| safe.of(&e, true)), ["Sim", "Sim"]);
        // Sem conseguir ler a lista, não se diz nada.
        assert_eq!(SafeMode::default().of(&entry("Dhcp", "", ""), false), "");
    }

    #[test]
    fn caminho_sem_aspas() {
        assert!(unquoted(r"C:\Program Files\A B\c.exe -x"));
        assert!(!unquoted(r#""C:\Program Files\A B\c.exe" -x"#) && !unquoted(r"C:\Windows\system32\svchost.exe -k netsvcs -p") && !unquoted(""));
    }

    /// Um descritor como o Windows entrega: cabeçalho de 20 bytes e a lista de acesso.
    fn descriptor(entries: &[(u8, u8, u32, &[u32])]) -> Vec<u8> {
        let mut acl = Vec::new();
        for (kind, flags, mask, sid) in entries {
            let mut bytes = vec![1, sid.len() as u8, 0, 0, 0, 0, 0, 5];
            bytes.extend(sid.iter().flat_map(|part| part.to_le_bytes()));
            acl.extend([*kind, *flags]);
            acl.extend(((bytes.len() + 8) as u16).to_le_bytes());
            acl.extend(mask.to_le_bytes());
            acl.extend(bytes);
        }
        let mut out = vec![1, 0, 4, 0x80];
        out.extend([0; 12]);
        out.extend(20u32.to_le_bytes());
        out.extend([2, 0]);
        out.extend(((acl.len() + 8) as u16).to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend([0, 0]);
        out.extend(acl);
        out
    }

    #[test]
    fn quem_pode_mudar_um_servico() {
        let (system, admins, users, everyone): (&[u32], &[u32], &[u32], &[u32]) = (&[18], &[32, 544], &[32, 545], &[11]);
        let found = |entries: &[(u8, u8, u32, &[u32])]| changers(&descriptor(entries)).unwrap().iter().map(|sid| sid_text(sid)).collect::<Vec<_>>();
        // Ler e iniciar não é mudar; negar também não.
        assert!(found(&[(0, 0, 0xF01FF, system), (0, 0, 0xF01FF, admins), (0, 0, 0x2009D, users), (1, 0, 0xF01FF, everyone)]).is_empty());
        assert_eq!(found(&[(0, 0, 0xF01FF, admins), (0, 0, 0x2, users), (0, 0, 0x40000, users), (0, 8, 0x2, everyone)]), ["S-1-5-32-545"]);
        // Sem lista nenhuma, qualquer um pode; cortado, não se inventa nada.
        let mut none = descriptor(&[]);
        none[16..20].fill(0);
        assert_eq!(changers(&none), None);
        let cut = descriptor(&[(0, 0, 2, users)]);
        assert_eq!(changers(&cut[..32]).map(|sids| sids.len()), Some(0));
        assert_eq!((sid_text(&[1, 9, 0]), sid_text(&[])), (String::new(), String::new()));
    }

    #[test]
    fn o_que_os_eventos_contam() {
        let day = |n: i64| 134_000_000_000_000_000 + n * 864_000_000_000;
        let event = |id, n, data: &[&str]| Event { id, time: day(n), data: data.iter().map(|text| (String::new(), text.trim().to_string())).collect(), ..Default::default() };
        let when = |n| crate::process::local_time(day(n));
        let diary = Diary::from(&[
            event(7034, 3, &["Impressora", "1"]),
            event(7009, 2, &["30000", "Impressora"]),
            event(7026, 2, &["\r\ncdrom\r\ndam"]),
            event(7045, 1, &["Impressora", "x.exe"]),
        ]);
        let entry = Entry { name: "Spooler".into(), display: "Impressora".into(), ..Default::default() };
        assert_eq!((diary.faults(&entry).as_str(), diary.installed(&entry).as_str()), (format!("2, a última em {}; terminou de repente", when(3)).as_str(), when(1).as_str()));
        assert_eq!(diary.faults(&Entry { name: "DAM".into(), ..Default::default() }), format!("1, em {}; não foi carregado na partida do Windows", when(2)));
        assert_eq!(diary.faults(&Entry { name: "outro".into(), ..Default::default() }), "");
        let mut diary = Diary::default();
        diary.note_switches(&[event(7040, 5, &["Impressora", "demand start", "auto start", "Spooler"]), event(7040, 4, &["Impressora", "auto start", "demand start", "Spooler"]), event(7040, 4, &["Só isto"])]);
        assert_eq!(diary.switched(&entry), format!("{}; de “demand start” para “auto start”", when(5)));
        assert_eq!(diary.switched.len(), 1);
    }

    #[test]
    fn servicos_desta_maquina() {
        let data = services(Vec::new());
        let titles: Vec<&str> = crate::sections::SECTIONS[4].columns.iter().map(|c| c.title).collect();
        assert_eq!(data.groups, GROUPS);
        for row in &data.rows {
            assert_eq!(row.cells.len(), titles.len());
            println!("[{}] {}", data.groups[row.group], row.cells.iter().zip(&titles).filter(|(cell, _)| !cell.is_empty()).map(|(cell, title)| format!("{title}={cell}")).collect::<Vec<_>>().join(" | "));
        }
    }
}
