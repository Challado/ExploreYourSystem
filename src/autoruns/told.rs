//! O que o Windows contou de cada item: quando o abriu no logon, quanto ele atrasou a partida, e
//! como está o processo dele agora. E o que chama a atenção numa linha.

use std::collections::HashMap;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

use super::{Item, Origin, origin};
use crate::eventlog::{Event, filter, query_within};
use crate::services::File;

const SHELL: &str = "Microsoft-Windows-Shell-Core";
const PERFORMANCE: &str = "Microsoft-Windows-Diagnostics-Performance";
/// O mais que se espera por um registro de eventos.
const BUDGET: Duration = Duration::from_secs(3);

/// O que os registros de eventos dizem.
#[derive(Default)]
pub(super) struct Told {
    /// O comando, em minúsculas, e a última vez que o Explorer o rodou no logon.
    opened: HashMap<String, i64>,
    /// O arquivo, em minúsculas, e quanto a mais do que o normal ele levou na última partida
    /// em que foi anotado, em milésimos: (o tempo todo, o atraso, quando).
    delays: HashMap<String, (u64, u64, i64)>,
}

impl Told {
    pub(super) fn read() -> Self {
        // O Explorer anota cada comando das chaves Run antes de o rodar.
        let opened = query_within(&format!("{SHELL}/Operational"), &filter(&[(SHELL, &[9707])], 0), 600, BUDGET).map(|(events, _)| events).unwrap_or_default();
        // Só com administrador; o Windows anota quem passou do normal dele.
        let slow = query_within(&format!("{PERFORMANCE}/Operational"), &filter(&[(PERFORMANCE, &[101, 102, 103])], 0), 600, BUDGET).map(|(events, _)| events).unwrap_or_default();
        Self::gather(&opened, &slow)
    }

    /// Os eventos vêm do mais novo para o mais velho: vale o primeiro de cada um.
    fn gather(opened: &[Event], slow: &[Event]) -> Self {
        let mut out = Self::default();
        for event in opened {
            let named = event.get("Command");
            let command = if named.is_empty() { event.at(0) } else { named };
            if !command.trim().is_empty() {
                out.opened.entry(plain(command)).or_insert(event.time);
            }
        }
        for event in slow {
            let (path, Some(total)) = (event.get("Path"), event.number("TotalTime")) else { continue };
            if !path.is_empty() {
                out.delays.entry(path.to_lowercase()).or_insert((total, event.number("DegradationTime").unwrap_or(0), event.time));
            }
        }
        out
    }

    /// A última vez que o comando de uma chave Run rodou (0 = o Windows não anotou).
    pub(super) fn opened(&self, item: &Item) -> i64 {
        if origin(&item.key) != Origin::Registry { 0 } else { self.opened.get(&plain(&item.command)).copied().unwrap_or(0) }
    }

    /// "2,4 s para abrir, em 26/12/2026 08:00:12: 1,1 s além do normal".
    pub(super) fn delay(&self, file: &str) -> String {
        let Some((total, extra, when)) = self.delays.get(&file.to_lowercase()).filter(|_| !file.is_empty()) else { return String::new() };
        let (total, when) = (crate::facts::lasted(*total), crate::process::local_time(*when));
        if *extra == 0 { format!("{total} para abrir, em {when}") } else { format!("{total} para abrir, em {when}: {} além do normal", crate::facts::lasted(*extra)) }
    }
}

/// O comando como o Explorer o anota e como o registro o guarda: só mudam as letras e os espaços.
fn plain(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// O processo que uma linha pôs para rodar.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) struct Live {
    pub started: i64,
    /// Tempo de processador desde que abriu, em centésimos de milésimo de segundo (100 ns).
    pub cpu: u64,
    pub memory: u64,
    pub session: u32,
}

pub(super) fn live(pid: u32) -> Live {
    let mut out = Live::default();
    // SAFETY: o identificador é fechado aqui e cada estrutura tem o tamanho dito.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return out };
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        if GetProcessTimes(process, created, exited, kernel, user).is_ok() {
            let number = |time: &FILETIME| (time.dwHighDateTime as i64) << 32 | time.dwLowDateTime as i64;
            out.started = number(&times[0]);
            out.cpu = (number(&times[2]) + number(&times[3])) as u64;
        }
        let mut memory = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
        if K32GetProcessMemoryInfo(process, &mut memory, memory.cb).as_bool() {
            out.memory = memory.WorkingSetSize as u64;
        }
        let _ = ProcessIdToSessionId(pid, &mut out.session);
        let _ = CloseHandle(process);
    }
    out
}

/// Quanto depois do logon (ou da partida, para quem não é de ninguém) o processo abriu. Quem abriu
/// muito depois não foi pela inicialização: aí não se diz nada.
pub(super) fn after(live: &Live, logons: &HashMap<u32, i64>, boot: i64) -> String {
    const LATE: i64 = 15 * 60 * 10_000_000;
    let (from, text): (i64, fn(String) -> String) = match logons.get(&live.session).filter(|_| live.session != 0) {
        Some(logon) => (*logon, |time| format!("{time} depois do logon")),
        None if live.session == 0 => (boot, |time| format!("{time} depois de ligar")),
        None => return String::new(),
    };
    let since = live.started - from;
    if live.started == 0 || from == 0 || !(0..=LATE).contains(&since) { String::new() } else { text(crate::facts::lasted((since / 10_000) as u64)) }
}

/// Quando cada sessão entrou.
pub(super) fn logons() -> HashMap<u32, i64> {
    crate::accounts::entries().into_iter().filter(|(_, time)| *time > 0).collect()
}

/// Quando o Windows ligou.
pub(super) fn boot() -> i64 {
    crate::metrics::filetime_now() - unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } as i64 * 10_000
}

// --- O que chama a atenção -------------------------------------------------------------------

/// Marcado para rodar como administrador: o Windows não o abre pelas chaves Run nem pelas pastas.
const RAISED: &str = "marcado para rodar como administrador: o Windows não o abre no logon; use uma tarefa agendada";
const TEMPORARY: &str = "está numa pasta temporária";
const WRITABLE: &str = "outras contas podem trocar o arquivo";

/// O caminho do programa tem espaços e a linha não tem aspas: o Windows tenta "C:\Program.exe"
/// antes. Só quando a linha é mesmo um comando, e o caminho dele foi achado inteiro.
fn unquoted(command: &str, file: &str) -> bool {
    let command = crate::person::expand(command.trim());
    let part = |text: &str| command.get(..text.len()).is_some_and(|start| start.eq_ignore_ascii_case(text));
    file.contains(' ') && file.to_lowercase().ends_with(".exe") && part(file)
}

/// O que se observa numa linha: só o que é de estranhar ou atrapalha. `places` = em quantos outros
/// lugares o mesmo programa também é iniciado.
pub(super) fn notes(item: &Item, file: &File, places: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    let kind = origin(&item.key);
    let path = item.found.file.to_lowercase();
    // O caminho do serviço já vem sem dúvida do Gerenciador; o do atalho e o da tarefa são separados dos argumentos.
    if matches!(kind, Origin::Registry | Origin::Service) && unquoted(&item.command, &item.found.file) {
        out.push(crate::services::UNQUOTED.to_string());
    }
    if matches!(kind, Origin::Registry | Origin::Folder) && file.found && !path.is_empty() && crate::origin::raised(&item.found.file) {
        out.push(RAISED.to_string());
    }
    if file.found && ["\\temp\\", "\\tmp\\"].iter().any(|folder| path.contains(folder)) {
        out.push(TEMPORARY.to_string());
    }
    // O que é da própria pessoa ela pode mesmo trocar: importa o que roda para todos, ou com mais poder.
    if !file.writers.is_empty() && (kind == Origin::Service || item.key.starts_with("HKLM|") || item.details.iter().any(|detail| detail.contains("administrador"))) {
        out.push(WRITABLE.to_string());
    }
    match places {
        0 => {}
        1 => out.push("iniciado também por outro item".to_string()),
        count => out.push(format!("iniciado também por outros {count} itens")),
    }
    out.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::super::Found;
    use super::*;

    fn event(id: u32, time: i64, data: &[(&str, &str)]) -> Event {
        Event { id, time, data: data.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn o_que_os_registros_dizem() {
        let opened = [event(9707, 30, &[("Command", "\"C:\\A\\x.exe\"  /b")]), event(9707, 20, &[("", "\"c:\\a\\X.exe\" /b")]), event(9707, 10, &[])];
        let slow = [event(101, 133_000_000_000_000_000, &[("Path", "C:\\A\\x.exe"), ("TotalTime", "6200"), ("DegradationTime", "1200")]), event(101, 5, &[("Path", "c:\\a\\x.exe"), ("TotalTime", "1")]), event(103, 5, &[("Path", "C:\\b.exe")])];
        let told = Told::gather(&opened, &slow);
        let item = |key: &str| Item { key: key.to_string(), command: "\"C:\\A\\x.exe\" /b".to_string(), ..Default::default() };
        assert_eq!((told.opened(&item("HKCU|Run|Run|X")), told.opened(&item("task|x|tarefa|\\X"))), (30, 0));
        assert!(told.delay("C:\\a\\X.EXE").contains("além do normal"), "{}", told.delay("C:\\a\\X.EXE"));
        assert_eq!((told.delay("C:\\b.exe"), told.delay("")), (String::new(), String::new()));
    }

    #[test]
    fn quanto_depois_do_logon() {
        const SECOND: i64 = 10_000_000;
        let logons = HashMap::from([(1, 1000 * SECOND)]);
        let live = |session, started| Live { started, session, ..Default::default() };
        assert!(after(&live(1, 1004 * SECOND), &logons, 500 * SECOND).ends_with("depois do logon"));
        assert!(after(&live(0, 510 * SECOND), &logons, 500 * SECOND).ends_with("depois de ligar"));
        // Horas depois, antes do logon, de uma sessão que não se conhece, sem processo.
        for other in [live(1, 9000 * SECOND), live(1, 900 * SECOND), live(2, 1004 * SECOND), live(1, 0)] {
            assert_eq!(after(&other, &logons, 500 * SECOND), "");
        }
    }

    #[test]
    fn o_proprio_processo() {
        let own = live(std::process::id());
        assert!(own.started > 0 && own.memory > 0, "{own:?}");
        assert_eq!(live(0), Live::default());
    }

    #[test]
    fn o_que_se_observa() {
        let item = |key: &str, command: &str, file: &str| Item { key: key.to_string(), command: command.to_string(), found: Found { file: file.to_string(), missing: false }, ..Default::default() };
        let file = File { found: true, ..Default::default() };
        let run = "HKCU|Run|Run|X";
        assert_eq!(notes(&item(run, "C:\\A B\\x.exe /s", "C:\\A B\\x.exe"), &file, 0), crate::services::UNQUOTED);
        assert_eq!(notes(&item(run, "\"C:\\A B\\x.exe\" /s", "C:\\A B\\x.exe"), &file, 1), "iniciado também por outro item");
        assert_eq!(notes(&item("HKCU|StartupFolder|pasta|x", "C:\\A B\\x.exe", "C:\\A B\\x.exe"), &file, 0), "");
        assert_eq!(notes(&item(run, "C:\\Temp\\x.exe", "C:\\Temp\\x.exe"), &file, 2), format!("{TEMPORARY} · iniciado também por outros 2 itens"));
        assert_eq!(notes(&item(run, "C:\\x.exe", "C:\\x.exe"), &File { writers: "Todos".to_string(), ..file.clone() }, 0), "");
        assert_eq!(notes(&item("HKLM|Run|Run|X", "C:\\x.exe", "C:\\x.exe"), &File { writers: "Todos".to_string(), ..file }, 0), WRITABLE);
    }
}
