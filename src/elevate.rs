//! Execução como administrador.
//!
//! Sem privilégios elevados o Windows não deixa consultar nem alterar
//! processos do sistema ou de outros usuários. Quando a opção "Sempre executar
//! como administrador" está ligada, o programa se registra numa tarefa
//! agendada com privilégios máximos: daí em diante, uma partida comum só
//! dispara essa tarefa e sai, e a instância elevada nasce sem o aviso do UAC.
//! A confirmação do UAC acontece uma única vez, ao criar a tarefa.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, GetLastError, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_DEBUG_NAME,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenElevationType, TokenElevationTypeLimited, TokenUser,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE, TASK_CREATE_OR_UPDATE, TASK_LOGON_GROUP, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetShellWindow, GetWindowThreadProcessId, SW_SHOWNORMAL};
use windows::core::{BSTR, PCWSTR, Result, w};

use crate::ui::wide;

/// A instância foi iniciada pela tarefa agendada.
pub const FROM_TASK: &str = "--task";
/// A instância deve esperar a anterior sair, em vez de desistir.
pub const TAKEOVER: &str = "--takeover";
/// Modo auxiliar: só apaga a tarefa agendada e termina.
pub const REMOVE_TASK: &str = "--remove-task";

/// Este processo roda com privilégios de administrador?
pub fn is_elevated() -> bool {
    static ELEVATED: OnceLock<bool> = OnceLock::new();
    *ELEVATED.get_or_init(|| unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let (mut elevation, mut len) = (0u32, 0u32);
        let read = GetTokenInformation(token, TokenElevation, Some(&mut elevation as *mut _ as *mut c_void), 4, &mut len);
        let _ = CloseHandle(token);
        read.is_ok() && elevation != 0
    })
}

/// A conta que pediu a elevação: o SID dela vai com a cópia elevada, que pode
/// rodar em nome de outra.
const FOR: &str = "--for";

/// O SID de quem usa o computador, se este processo roda em nome de **outra**
/// conta: numa conta comum, a elevação usa a senha de um administrador, e o
/// registro e as pastas "do usuário" passam a ser os desse administrador.
pub fn owner() -> Option<String> {
    static OWNER: OnceLock<Option<String>> = OnceLock::new();
    OWNER
        .get_or_init(|| {
            if !is_elevated() {
                return None;
            }
            let own = process_sid(None)?;
            let mut arguments = std::env::args().skip_while(|argument| argument != FOR);
            // Sem o aviso de quem lançou ("Executar como administrador"), vale
            // a conta da área de trabalho.
            let asked = arguments.nth(1).filter(|sid| sid.starts_with("S-1-"));
            asked.or_else(|| process_sid(shell_process())).filter(|sid| *sid != own)
        })
        .clone()
}

/// O SID de quem usa o computador, seja ou não a conta deste processo.
pub fn person_sid() -> String {
    owner().or_else(|| process_sid(None)).unwrap_or_default()
}

/// O nome de quem usa o computador, sem o domínio.
pub fn owner_name() -> String {
    let full = match (owner(), shell_process()) {
        (Some(_), Some(pid)) => crate::process::identity(pid).user,
        _ => crate::process::current_user(),
    };
    full.rsplit('\\').next().unwrap_or("").to_string()
}

/// A conta de quem usa é de administrador, isto é, eleva a si mesma?
pub fn account_is_admin() -> bool {
    if is_elevated() {
        return owner().is_none();
    }
    // Um administrador sem elevação tem o token "limitado", par do completo;
    // uma conta comum só tem um.
    let mut kind = 0u32;
    let read = with_token(None, |token| unsafe {
        let mut len = 0;
        GetTokenInformation(token, TokenElevationType, Some(&mut kind as *mut _ as *mut c_void), 4, &mut len).is_ok()
    });
    read == Some(true) && kind == TokenElevationTypeLimited.0 as u32
}

/// O processo da área de trabalho.
fn shell_process() -> Option<u32> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetShellWindow(), Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// Abre o token de um processo (`None`: este).
fn with_token<R>(pid: Option<u32>, read: impl FnOnce(HANDLE) -> R) -> Option<R> {
    unsafe {
        let process = match pid {
            Some(pid) => OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?,
            None => GetCurrentProcess(),
        };
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok();
        if pid.is_some() {
            let _ = CloseHandle(process);
        }
        if !opened {
            return None;
        }
        let result = read(token);
        let _ = CloseHandle(token);
        Some(result)
    }
}

fn process_sid(pid: Option<u32>) -> Option<String> {
    with_token(pid, |token| unsafe {
        // u64: o começo é uma estrutura com ponteiro, que pede alinhamento.
        let mut data = [0u64; 32];
        let mut len = 0;
        GetTokenInformation(token, TokenUser, Some(data.as_mut_ptr() as *mut c_void), size_of_val(&data) as u32, &mut len).ok()?;
        let sid = (*(data.as_ptr() as *const TOKEN_USER)).User.Sid.0 as *const u8;
        let count = *sid.add(1) as usize;
        Some(sid_text(std::slice::from_raw_parts(sid, 8 + 4 * count)))
    })?
}

/// Um SID em texto: "S-1-5-21-…".
fn sid_text(sid: &[u8]) -> String {
    let authority = sid[2..8].iter().fold(0u64, |total, &byte| total << 8 | byte as u64);
    let parts = sid[8..].chunks_exact(4).map(|part| format!("-{}", u32::from_le_bytes([part[0], part[1], part[2], part[3]])));
    format!("S-{}-{authority}{}", sid[0], parts.collect::<String>())
}

/// Liga o privilégio de depuração, que permite abrir processos de qualquer
/// usuário. Só administradores o têm; devolve se deu certo.
pub fn enable_debug_privilege() -> bool {
    enable_privilege(SE_DEBUG_NAME)
}

/// Liga um privilégio que a conta já tem, mas que o Windows entrega desligado.
pub fn enable_privilege(name: PCWSTR) -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut luid = LUID::default();
        let mut enabled = false;
        if LookupPrivilegeValueW(PCWSTR::null(), name, &mut luid).is_ok() {
            let state = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
            };
            // A chamada "dá certo" mesmo sem conceder: o veredito vem em GetLastError.
            enabled = AdjustTokenPrivileges(token, false, Some(&state), 0, None, None).is_ok() && GetLastError() == ERROR_SUCCESS;
        }
        let _ = CloseHandle(token);
        enabled
    }
}

pub fn exe_path() -> String {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..len])
}

/// O nome da tarefa leva o do usuário: tarefas são da máquina inteira, e cada
/// conta pode querer a sua.
fn task_name() -> String {
    named("Explore your System")
}

fn named(program: &str) -> String {
    let user = crate::process::current_user();
    let short = user.rsplit('\\').next().unwrap_or("");
    let safe: String = short.chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_')).collect();
    format!("{program} ({safe})")
}

/// A tarefa gravada pelas versões com o nome anterior do programa. Fica sem
/// uso depois da troca, e no logon abriria a versão antiga ao lado da nova.
fn remove_old_task(folder: &ITaskFolder) {
    let _ = unsafe { folder.DeleteTask(&BSTR::from(named("SysExplorer")), 0) };
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// O que a tarefa passa ao programa: a marca dela e o arquivo de
/// configurações, se não for o de sempre.
fn task_arguments() -> String {
    let mut arguments = vec![FROM_TASK.to_string()];
    arguments.extend(crate::config_arguments().windows(2).find(|pair| pair[0] == "--config").into_iter().flatten().cloned());
    quoted(&arguments)
}

fn quoted(arguments: &[String]) -> String {
    arguments.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" ")
}

/// Quem garante uma instância só é o próprio programa. O Agendador, se
/// ignorasse o pedido com a tarefa em execução, não deixaria uma versão nova
/// abrir para fechar a anterior.
const PARALLEL: &str = "Parallel";

/// Definição da tarefa: roda este executável, com o token interativo do
/// usuário e o nível mais alto disponível, sem limite de tempo nem restrição
/// de bateria. `autostart` acrescenta o gatilho de logon.
fn task_xml(autostart: bool) -> String {
    let user = xml_escape(&crate::process::current_user());
    let exe = xml_escape(&exe_path());
    let arguments = xml_escape(&task_arguments());
    let trigger = if autostart {
        format!("<LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger>")
    } else {
        String::new()
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Inicia o Explore your System com privilégios de administrador.</Description>
  </RegistrationInfo>
  <Triggers>{trigger}</Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>{PARALLEL}</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{arguments}</Arguments>
    </Exec>
  </Actions>
</Task>"#
    )
}

/// A tarefa que abre um programa no logon: de uma conta (o SID dela) ou de todas, depois de uma
/// espera, com o poder comum ou o de administrador.
fn start_xml(program: &str, arguments: &str, folder: &str, wait: u32, raised: bool, person: Option<&str>) -> String {
    let (who, whose) = match person {
        Some(sid) => (format!("<UserId>{sid}</UserId>\n      <LogonType>InteractiveToken</LogonType>"), format!("<UserId>{sid}</UserId>")),
        // O grupo "Usuários": roda na sessão de quem entrar.
        None => ("<GroupId>S-1-5-32-545</GroupId>".to_string(), String::new()),
    };
    let level = if raised { "HighestAvailable" } else { "LeastPrivilege" };
    let delay = if wait > 0 { format!("<Delay>PT{wait}S</Delay>") } else { String::new() };
    let [program, arguments, folder] = [program, arguments, folder].map(xml_escape);
    let optional = |name: &str, text: String| if text.is_empty() { String::new() } else { format!("\n      <{name}>{text}</{name}>") };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><Enabled>true</Enabled>{whose}{delay}</LogonTrigger></Triggers>
  <Principals>
    <Principal id="Author">
      {who}
      <RunLevel>{level}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{program}</Command>{}{}
    </Exec>
  </Actions>
</Task>"#,
        optional("Arguments", arguments),
        optional("WorkingDirectory", folder)
    )
}

/// Cria a tarefa que abre um programa no logon. Se o nome já existe, não mexe nela.
pub fn start_task(name: &str, program: &str, arguments: &str, folder: &str, wait: u32, raised: bool, everyone: bool) -> Result<()> {
    let sid = person_sid();
    let xml = start_xml(program, arguments, folder, wait, raised, (!everyone).then_some(sid.as_str()));
    let (none, way) = (VARIANT::default(), if everyone { TASK_LOGON_GROUP } else { TASK_LOGON_INTERACTIVE_TOKEN });
    unsafe { root()?.RegisterTask(&BSTR::from(name), &BSTR::from(xml), TASK_CREATE.0, &none, &none, way, &none)? };
    Ok(())
}

/// Desfaz a de `start_task`.
pub fn drop_start_task(name: &str) -> Result<()> {
    unsafe { root()?.DeleteTask(&BSTR::from(name), 0) }
}

fn service() -> Result<ITaskService> {
    unsafe {
        // Pode já estar iniciado nesta thread; qualquer resultado serve.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        Ok(service)
    }
}

fn root() -> Result<ITaskFolder> {
    unsafe { service()?.GetFolder(&BSTR::from("\\")) }
}

/// Confere a definição da tarefa contra o esquema do Agendador, sem
/// registrar nada. Para testes.
pub fn check_task_xml(autostart: bool) -> Result<()> {
    unsafe { service()?.NewTask(0)?.SetXmlText(&BSTR::from(task_xml(autostart))) }
}

/// Cria (ou atualiza) a tarefa. Exige estar elevado.
pub fn install_task(autostart: bool) -> Result<()> {
    let none = VARIANT::default();
    let folder = root()?;
    remove_old_task(&folder);
    unsafe {
        folder.RegisterTask(
            &BSTR::from(task_name()),
            &BSTR::from(task_xml(autostart)),
            TASK_CREATE_OR_UPDATE.0,
            &none,
            &none,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &none,
        )?;
    }
    Ok(())
}

/// Apaga a tarefa. Exige estar elevado.
pub fn remove_task() -> Result<()> {
    let folder = root()?;
    remove_old_task(&folder);
    unsafe { folder.DeleteTask(&BSTR::from(task_name()), 0) }
}

fn installed_xml() -> Option<String> {
    let xml = root().and_then(|folder| unsafe { folder.GetTask(&BSTR::from(task_name())) }).and_then(|task| unsafe { task.Xml() }).ok()?;
    Some(String::from_utf16_lossy(&xml))
}

/// A tarefa abre este executável, com as configurações em uso agora? Para
/// substituir uma versão aberta (`replacing`), ela precisa ainda aceitar uma
/// segunda execução: as gravadas antes ignoram o pedido enquanto a primeira roda.
fn task_serves(xml: &str, exe: &str, arguments: &str, replacing: bool) -> bool {
    content(xml, "Command").is_some_and(|command| same_path(&command, exe))
        && content(xml, "Arguments").is_some_and(|given| given == arguments)
        && (!replacing || content(xml, "MultipleInstancesPolicy").is_some_and(|policy| policy == PARALLEL))
}

/// A tarefa inicia o programa no logon? `None`: não há tarefa.
pub fn task_autostart() -> Option<bool> {
    let task = root().and_then(|folder| unsafe { folder.GetTask(&BSTR::from(task_name())) }).ok()?;
    let enabled = unsafe { task.Enabled() }.is_ok_and(|enabled| enabled.as_bool());
    Some(enabled && at_logon(&installed_xml()?))
}

fn at_logon(xml: &str) -> bool {
    xml.contains("<LogonTrigger")
}

/// O conteúdo de um elemento da definição de uma tarefa, sem os escapes do XML.
fn content(xml: &str, element: &str) -> Option<String> {
    let start = xml.find(&format!("<{element}>"))? + element.len() + 2;
    let end = start + xml[start..].find(&format!("</{element}>"))?;
    let text = xml[start..end].trim();
    Some(text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&"))
}

/// Dois caminhos de arquivo apontam para o mesmo lugar? (O Windows não
/// distingue maiúsculas, e a barra pode vir dos dois jeitos.)
fn same_path(a: &str, b: &str) -> bool {
    let normal = |p: &str| p.trim().trim_matches('"').replace('/', "\\").to_lowercase();
    normal(a) == normal(b)
}

pub fn task_installed() -> bool {
    root().and_then(|folder| unsafe { folder.GetTask(&BSTR::from(task_name())) }).is_ok()
}

/// Dispara a tarefa e espera a instância elevada aparecer.
fn run_task(replacing: bool) -> bool {
    let started = root()
        .and_then(|folder| unsafe { folder.GetTask(&BSTR::from(task_name())) })
        .and_then(|task| unsafe { task.Run(&VARIANT::default()) })
        .is_ok();
    if !started {
        return false;
    }
    // A tarefa pode apontar para um executável que já não existe: só vale se
    // a janela (invisível) da outra instância surgir. Se há uma versão antiga
    // aberta a janela já está lá, e é dela: o que conta é o marcador desta, que
    // só surge depois que a antiga saiu.
    for _ in 0..if replacing { 120 } else { 40 } {
        let there = if replacing { crate::this_build_running() } else { unsafe { FindWindowW(w!("ExploreYourSystemMain"), PCWSTR::null()) }.is_ok() };
        if there {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

/// Inicia outra cópia deste programa pedindo elevação (aviso do UAC).
/// Devolve `false` se o usuário recusou.
pub fn relaunch_elevated(arguments: &[String]) -> bool {
    let (file, parameters) = (wide(&exe_path()), wide(&quoted(arguments)));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info).is_ok() }
}

/// Partida sem privilégios com a opção ligada: tenta a tarefa (sem aviso) e,
/// se ela não existir ou não funcionar, pede elevação. `true` = outra
/// instância, elevada, assumiu; esta deve sair. `replacing`: há uma versão
/// antiga aberta, que a elevada vai fechar.
pub fn start_elevated(replacing: bool) -> bool {
    // Numa conta comum a tarefa não eleva: só pedindo a senha de outra.
    // A tarefa abre o executável gravado nela. Se é outro (a versão antiga,
    // noutra pasta), não serve: este pede a elevação pelo aviso do UAC e, já
    // elevado, regrava a tarefa apontando para si (ver `main`).
    if account_is_admin() && installed_xml().is_some_and(|xml| task_serves(&xml, &exe_path(), &task_arguments(), replacing)) && run_task(replacing) {
        return true;
    }
    take_over()
}

/// Pede uma cópia elevada que assuma o lugar desta (aviso do UAC). Ela pode
/// rodar em nome de outra conta: leva o arquivo de configurações desta, e de
/// quem é.
pub fn take_over() -> bool {
    let mut arguments = crate::config_arguments();
    if !arguments.iter().any(|argument| argument == "--config")
        && let Some(path) = crate::settings::default_path()
    {
        arguments.extend(["--config".to_string(), path.display().to_string()]);
    }
    if let Some(sid) = process_sid(None) {
        arguments.extend([FOR.to_string(), sid]);
    }
    arguments.push(TAKEOVER.to_string());
    relaunch_elevated(&arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tarefa que ignora uma segunda execução não serve para trocar de versão.
    #[test]
    fn a_tarefa_antiga_nao_troca_de_versao() {
        let task = |policy: &str| format!("<Settings>{policy}</Settings><Exec><Command>D:\\a\\b.exe</Command><Arguments>--task</Arguments></Exec>");
        let (new, old, bare) = (
            task("<MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>"),
            task("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"),
            task(""),
        );
        let serves = |xml: &str, replacing| task_serves(xml, "d:/A/b.exe", "--task", replacing);
        assert!(serves(&new, true) && serves(&new, false));
        assert!(!serves(&old, true) && serves(&old, false));
        assert!(!serves(&bare, true) && serves(&bare, false));
        assert!(!task_serves(&new, "D:\\c.exe", "--task", true) && !task_serves(&new, "D:\\a\\b.exe", "--task --config x", true));
        assert!(task_serves(&task_xml(true), &exe_path(), &task_arguments(), true), "a que gravamos hoje serve");
    }

    #[test]
    fn comando_da_tarefa() {
        let xml = "<Exec>\n  <Command>D:\\Ferramentas\\exploreyoursystem.exe</Command>\n  <Arguments>--task</Arguments>";
        assert_eq!(content(xml, "Command").as_deref(), Some("D:\\Ferramentas\\exploreyoursystem.exe"));
        assert_eq!(content("<Command>C:\\A &amp; B\\x.exe</Command>", "Command").as_deref(), Some("C:\\A & B\\x.exe"));
        assert_eq!(content("<Arguments/>", "Command"), None);
        assert_eq!(content(xml, "Arguments").as_deref(), Some("--task"));
        assert_eq!(quoted(&["--task".into(), "--config".into(), "D:\\a b.ini".into()]), "--task --config \"D:\\a b.ini\"");
    }

    #[test]
    fn a_tarefa_que_abre_um_programa() {
        let xml = start_xml("C:\\A & B\\x.exe", "/s \"a\"", "C:\\A & B", 60, true, Some("S-1-5-21-1"));
        assert_eq!(content(&xml, "Command").as_deref(), Some("C:\\A & B\\x.exe"));
        assert_eq!((content(&xml, "Delay").as_deref(), content(&xml, "RunLevel").as_deref(), content(&xml, "UserId").as_deref()), (Some("PT60S"), Some("HighestAvailable"), Some("S-1-5-21-1")));
        assert!(at_logon(&xml));
        let everyone = start_xml("x.exe", "", "", 0, false, None);
        assert!(!["Delay", "UserId", "Arguments", "WorkingDirectory", "LogonType"].iter().any(|name| everyone.contains(&format!("<{name}>"))) && everyone.contains("<GroupId>"));
    }

    /// O Agendador aceita a definição, e não troca uma tarefa que já existe: só a do próprio teste.
    #[test]
    fn a_tarefa_de_verdade() {
        let name = format!("ExploreTeste{}", std::process::id());
        let program = exe_path();
        for (everyone, wait, raised) in [(false, 60, false), (true, 0, true)] {
            let made = start_task(&name, &program, "/x", "", wait, raised, everyone);
            if let Err(error) = &made {
                // Sem o serviço, ou sem poder de administrador, não há o que conferir.
                assert_ne!(error.code().0 as u32 >> 8, 0x80_0413, "o XML não serve: {error}");
                continue;
            }
            assert!(start_task(&name, &program, "/x", "", wait, raised, everyone).is_err(), "o nome já existe");
            drop_start_task(&name).unwrap();
        }
    }

    /// A definição que gravamos é a que depois reconhecemos como nossa.
    #[test]
    fn tarefa_ida_e_volta() {
        let xml = task_xml(true);
        assert!(at_logon(&xml) && !at_logon(&task_xml(false)));
        assert!(same_path(&content(&xml, "Command").unwrap(), &exe_path()));
        assert_eq!(content(&xml, "Arguments").unwrap(), task_arguments());
        assert_eq!(content(&xml, "UserId").unwrap(), crate::process::current_user());
    }

    #[test]
    fn sid_em_texto() {
        assert_eq!(sid_text(&[1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0]), "S-1-5-32-544");
        // O deste processo, lido de verdade.
        assert!(process_sid(None).unwrap().starts_with("S-1-"));
    }

    #[test]
    fn mesmo_caminho() {
        assert!(same_path("D:\\Ferramentas\\ExploreYourSystem.exe", "d:\\ferramentas\\exploreyoursystem.exe"));
        assert!(same_path("\"D:/Ferramentas/exploreyoursystem.exe\"", "D:\\Ferramentas\\exploreyoursystem.exe"));
        assert!(!same_path("F:\\x\\target\\release\\exploreyoursystem.exe", "D:\\Ferramentas\\exploreyoursystem.exe"));
    }
}
