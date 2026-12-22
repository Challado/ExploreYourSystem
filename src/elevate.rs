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
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_SHOWNORMAL};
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

/// Liga o privilégio de depuração, que permite abrir processos de qualquer
/// usuário. Só administradores o têm; devolve se deu certo.
pub fn enable_debug_privilege() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut luid = LUID::default();
        let mut enabled = false;
        if LookupPrivilegeValueW(PCWSTR::null(), SE_DEBUG_NAME, &mut luid).is_ok() {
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

/// Definição da tarefa: roda este executável, com o token interativo do
/// usuário e o nível mais alto disponível, sem limite de tempo nem restrição
/// de bateria. `autostart` acrescenta o gatilho de logon.
fn task_xml(autostart: bool) -> String {
    let user = xml_escape(&crate::process::current_user());
    let exe = xml_escape(&exe_path());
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
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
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
      <Arguments>{FROM_TASK}</Arguments>
    </Exec>
  </Actions>
</Task>"#
    )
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

/// O executável que a tarefa abre, como está gravado nela.
fn task_command() -> Option<String> {
    let xml = root().and_then(|folder| unsafe { folder.GetTask(&BSTR::from(task_name())) }).and_then(|task| unsafe { task.Xml() }).ok()?;
    command_of(&String::from_utf16_lossy(&xml))
}

/// O conteúdo de `<Command>` de uma definição de tarefa, sem os escapes do XML.
fn command_of(xml: &str) -> Option<String> {
    let start = xml.find("<Command>")? + "<Command>".len();
    let end = start + xml[start..].find("</Command>")?;
    let text = xml[start..end].trim().trim_matches('"');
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
fn run_task() -> bool {
    let started = root()
        .and_then(|folder| unsafe { folder.GetTask(&BSTR::from(task_name())) })
        .and_then(|task| unsafe { task.Run(&VARIANT::default()) })
        .is_ok();
    if !started {
        return false;
    }
    // A tarefa pode apontar para um executável que já não existe: só vale se
    // a janela (invisível) da outra instância surgir.
    for _ in 0..40 {
        if unsafe { FindWindowW(w!("ExploreYourSystemMain"), PCWSTR::null()) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

/// Inicia outra cópia deste programa pedindo elevação (aviso do UAC).
/// Devolve `false` se o usuário recusou.
pub fn relaunch_elevated(arguments: &[String]) -> bool {
    let quoted: Vec<String> = arguments.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect();
    let (file, parameters) = (wide(&exe_path()), wide(&quoted.join(" ")));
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
/// instância, elevada, assumiu; esta deve sair.
pub fn start_elevated(arguments: &[String]) -> bool {
    // A tarefa abre o executável gravado nela. Se é outro (a versão antiga,
    // noutra pasta), não serve: este pede a elevação pelo aviso do UAC e, já
    // elevado, regrava a tarefa apontando para si (ver `main`).
    let ours = task_command().is_some_and(|command| same_path(&command, &exe_path()));
    if ours && run_task() {
        return true;
    }
    let mut arguments = arguments.to_vec();
    arguments.push(TAKEOVER.to_string());
    relaunch_elevated(&arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comando_da_tarefa() {
        let xml = "<Exec>\n  <Command>D:\\Ferramentas\\exploreyoursystem.exe</Command>\n  <Arguments>--task</Arguments>";
        assert_eq!(command_of(xml).as_deref(), Some("D:\\Ferramentas\\exploreyoursystem.exe"));
        assert_eq!(command_of("<Command>C:\\A &amp; B\\x.exe</Command>").as_deref(), Some("C:\\A & B\\x.exe"));
        assert_eq!(command_of("<Arguments/>"), None);
    }

    #[test]
    fn mesmo_caminho() {
        assert!(same_path("D:\\Ferramentas\\ExploreYourSystem.exe", "d:\\ferramentas\\exploreyoursystem.exe"));
        assert!(same_path("\"D:/Ferramentas/exploreyoursystem.exe\"", "D:\\Ferramentas\\exploreyoursystem.exe"));
        assert!(!same_path("F:\\x\\target\\release\\exploreyoursystem.exe", "D:\\Ferramentas\\exploreyoursystem.exe"));
    }
}
