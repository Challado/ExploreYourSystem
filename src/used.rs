//! Os programas usados antes de o monitor abrir, pelo que o próprio Windows anota: o Explorer
//! conta as vezes em que alguém abriu cada um (`UserAssist`), e o serviço que modera o segundo
//! plano guarda a última hora de cada executável (`bam`, Windows 10 em diante, por poucos dias).
//! Servem aos Desinstaladores e ao Histórico.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::System::Registry::KEY_WOW64_64KEY;
use windows::Win32::UI::Shell::{KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
use windows::core::GUID;

use crate::facts::joined;
use crate::metrics::Metrics;
use crate::person;
use crate::sections::{Key, Row};

/// O nó do Histórico e o tipo das linhas dele.
pub const NODE: &str = "Programas usados antes de abrir o monitor";
const KIND: &str = "Programa usado";
const MARK: &str = "usado:";

/// O último uso de um programa por uma conta.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Use {
    /// O executável, ou "família!aplicativo" de um da Loja.
    pub path: String,
    pub last: i64,
    /// Quantas vezes o Explorer o abriu; `None` = só o serviço o conhece.
    pub times: Option<u32>,
    /// A conta ("" = a de quem usa o computador).
    pub who: String,
}

// --- Leitura ----------------------------------------------------------------------------

/// Os executáveis; o outro ramo guarda os atalhos, que apontam para os mesmos.
const PROGRAMS: &str = "{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}";

/// Todos os usos conhecidos, do mais recente para o mais antigo.
pub fn read() -> Vec<Use> {
    let mut all: HashMap<(String, String), Use> = HashMap::new();
    let mut put = |new: Use| {
        let old = all.entry((new.who.clone(), new.path.to_lowercase())).or_insert_with(|| Use { last: 0, times: None, ..new.clone() });
        old.last = old.last.max(new.last);
        old.times = [old.times, new.times].into_iter().flatten().max();
    };
    let own = (String::new(), "HKCU".to_string(), person::profile());
    let others = person::others().into_iter().map(|(sid, profile)| (person::account(&sid), person::label(&sid), profile));
    for (who, label, profile) in std::iter::once(own).chain(others) {
        let (root, path) = person::place(&label, &format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist\\{PROGRAMS}\\Count"));
        for (name, _, bytes) in Key::open(root, &path, KEY_WOW64_64KEY).map(|key| key.values()).unwrap_or_default() {
            let (Some(path), Some((times, last))) = (located(&turned(&name), |id| folder(id, &profile)), counted(&bytes)) else { continue };
            put(Use { path, last, times: Some(times), who: who.clone() });
        }
    }
    let drives = crate::etwproc::drives();
    let me = crate::elevate::person_sid();
    for base in ["SYSTEM\\CurrentControlSet\\Services\\bam\\State\\UserSettings", "SYSTEM\\CurrentControlSet\\Services\\bam\\UserSettings"] {
        for sid in crate::facts::local(base).map(|key| key.subkeys()).unwrap_or_default() {
            // Os serviços e as contas do próprio Windows não são alguém usando o computador.
            if !sid.starts_with("S-1-5-21-") && !sid.starts_with("S-1-12-1-") {
                continue;
            }
            let who = if sid.eq_ignore_ascii_case(&me) { String::new() } else { person::account(&sid) };
            for (name, kind, bytes) in crate::facts::local(&format!("{base}\\{sid}")).map(|key| key.values()).unwrap_or_default() {
                if let (3, Some(last)) = (kind, moderated(&name, &bytes)) {
                    put(Use { path: crate::etwproc::with_drive(&name, &drives), last, times: None, who: who.clone() });
                }
            }
        }
    }
    let mut out: Vec<Use> = all.into_values().collect();
    out.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.path.cmp(&b.path)));
    out
}

/// O Explorer grava os nomes com cada letra trocada pela que fica 13 lugares adiante.
fn turned(name: &str) -> String {
    let turn = |c: char, first: u8| ((c as u8 - first + 13) % 26 + first) as char;
    name.chars()
        .map(|c| match c {
            'a'..='z' => turn(c, b'a'),
            'A'..='Z' => turn(c, b'A'),
            _ => c,
        })
        .collect()
}

/// As vezes e a última hora, de um registro do Explorer (Windows 7 em diante, 72 bytes); `None`
/// se o tamanho ou a hora não são os esperados.
fn counted(bytes: &[u8]) -> Option<(u32, i64)> {
    if bytes.len() != 72 {
        return None;
    }
    let times = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    // Só recebeu o foco, sem o Explorer o abrir: não há hora nem conta.
    (times > 0 && times < 10_000_000).then_some(())?;
    Some((times, real(i64::from_le_bytes(bytes[60..68].try_into().ok()?))?))
}

/// A última hora anotada pelo serviço. O nome é um executável ou uma família da Loja; os
/// valores de controle dele ("Version", "SequenceNumber") são números.
fn moderated(name: &str, bytes: &[u8]) -> Option<i64> {
    if bytes.len() < 16 || !(name.starts_with('\\') || name.contains('_')) {
        return None;
    }
    real(i64::from_le_bytes(bytes[..8].try_into().ok()?))
}

/// Uma hora entre 2005 e amanhã; fora disso, o registro não é o que parece.
fn real(time: i64) -> Option<i64> {
    const DAY: i64 = 24 * 3600 * 10_000_000;
    const FIRST: i64 = 127_489_752_000_000_000;
    (FIRST..crate::metrics::filetime_now() + DAY).contains(&time).then_some(time)
}

/// "{6D809377-…}\Editor\e.exe" → "C:\Program Files\Editor\e.exe". `None` para o que não é um
/// programa: os totais do próprio Explorer.
fn located(name: &str, folder: impl Fn(&str) -> Option<String>) -> Option<String> {
    if name.is_empty() || name.starts_with("UEME_") {
        return None;
    }
    match name.strip_prefix('{').and_then(|rest| rest.split_once('}')) {
        Some((id, rest)) if rest.starts_with('\\') => Some(format!("{}{rest}", folder(id)?)),
        _ => Some(name.to_string()),
    }
}

/// Uma pasta conhecida do Windows, pelo número; a que é de cada conta, na de quem interessa.
fn folder(id: &str, profile: &str) -> Option<String> {
    let guid = GUID::try_from(id).ok()?;
    // SAFETY: a função devolve um texto dela, copiado e solto aqui.
    let path = unsafe {
        let text = SHGetKnownFolderPath(&guid, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let path = text.to_string();
        crate::compat::CoTaskMemFree(text.as_ptr() as *const std::ffi::c_void);
        path.ok()?
    };
    let mine = std::env::var("USERPROFILE").unwrap_or_default();
    let inside = !mine.is_empty() && !profile.is_empty() && path.get(..mine.len()).is_some_and(|start| start.eq_ignore_ascii_case(&mine));
    Some(if inside { format!("{profile}{}", &path[mine.len()..]) } else { path })
}

// --- De qual produto é cada uso ------------------------------------------------------------

/// O último uso e quantas vezes, de tudo o que fica numa pasta (ou é o próprio arquivo), sem
/// contar o desinstalador. As contas somam; `None` = o Windows não anotou uso nenhum.
pub fn of(uses: &[Use], folder: &str, file: &str, uninstaller: &str) -> Option<(i64, Option<u32>)> {
    let folder = folder.trim_end_matches('\\').to_lowercase();
    let folder = if own_folder(&folder) { format!("{folder}\\") } else { String::new() };
    let mut found: Option<(i64, Option<u32>)> = None;
    for one in uses {
        let path = one.path.to_lowercase();
        let its = (!folder.is_empty() && path.starts_with(&folder)) || (!file.is_empty() && path.eq_ignore_ascii_case(file));
        if !its || (!uninstaller.is_empty() && path.eq_ignore_ascii_case(uninstaller)) {
            continue;
        }
        let (last, times) = found.unwrap_or_default();
        found = Some((last.max(one.last), [times, one.times].into_iter().flatten().reduce(u32::saturating_add)));
    }
    found
}

/// O mesmo, de um aplicativo da Loja, pela família dele.
pub fn of_family(uses: &[Use], family: &str) -> Option<(i64, Option<u32>)> {
    let mut found: Option<(i64, Option<u32>)> = None;
    for one in uses.iter().filter(|one| !family.is_empty() && one.path.split('!').next().is_some_and(|name| name.eq_ignore_ascii_case(family))) {
        let (last, times) = found.unwrap_or_default();
        found = Some((last.max(one.last), [times, one.times].into_iter().flatten().reduce(u32::saturating_add)));
    }
    found
}

/// Uma pasta (em minúsculas) que é só de um produto, e não de todos: há instalador que declara
/// "C:\", a dos programas ou a do Windows.
pub fn own_folder(folder: &str) -> bool {
    let parts: Vec<&str> = folder.split('\\').collect();
    // "Program Files" e a dos programas de 32 bits; a dos arquivos comuns fica dentro delas.
    let files = |name: &str, start: &str| name.split(' ').take(2).eq([start, "files"]);
    folder.get(1..2) == Some(":")
        && match parts[..] {
            [_, first] => !first.is_empty() && !["windows", "users", "programdata"].contains(&first) && !files(first, "program"),
            [_, "windows", ..] => false,
            [_, "users", _] => false,
            [_, root, common] if files(root, "program") && files(common, "common") => false,
            [_, "users", _, "appdata"] | [_, "users", _, "appdata", _] => false,
            _ => parts.len() > 2,
        }
}

// --- Histórico ------------------------------------------------------------------------------

struct State {
    found: Arc<Vec<Use>>,
    at: Option<Instant>,
    loading: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// O que já foi lido, sem esperar: a leitura acontece numa thread própria, e de novo depois de
/// alguns minutos.
fn known() -> Arc<Vec<Use>> {
    const AGAIN: Duration = Duration::from_secs(300);
    let lock = || STATE.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut guard = lock();
    let state = guard.get_or_insert_with(|| State { found: Arc::default(), at: None, loading: false });
    if !state.loading && state.at.is_none_or(|at| at.elapsed() > AGAIN) {
        state.loading = std::thread::Builder::new()
            .name("used".into())
            .spawn(move || {
                let found = Arc::new(read());
                *lock() = Some(State { found, at: Some(Instant::now()), loading: false });
            })
            .is_ok();
    }
    state.found.clone()
}

/// As linhas do Histórico: o último uso de cada programa, quando ele é de antes de o monitor
/// abrir. O que veio depois, o próprio monitor viu.
pub fn before(m: &Metrics) -> Vec<(i64, Row)> {
    // O mesmo prazo do resto do que o Windows anotou.
    const RECENT: i64 = 30 * 24 * 3600 * 10_000_000;
    if !crate::journal::enabled() {
        return Vec::new();
    }
    let opened = m.procs.get(&std::process::id()).map_or(m.now, |own| own.create);
    let since = crate::journal::since().max(m.now - RECENT);
    known().iter().filter(|one| (since..opened).contains(&one.last)).map(|one| (one.last, row(one))).collect()
}

fn row(one: &Use) -> Row {
    let file = one.path.contains('\\');
    let name = if file { one.path.rsplit('\\').next().unwrap_or("") } else { one.path.split('_').next().unwrap_or("") };
    let times = match one.times {
        Some(1) => "aberto 1 vez pelo Explorer".to_string(),
        Some(times) => format!("aberto {} vezes pelo Explorer", crate::perf::thousands(u64::from(times))),
        None => String::new(),
    };
    let who = if one.who.is_empty() { String::new() } else { format!("por {}", one.who) };
    Row {
        key: format!("{MARK}{}|{}", one.who, one.path),
        cells: vec![crate::process::local_time(one.last), KIND.to_string(), name.to_string(), String::new(), joined([one.path.clone(), times, who])],
        icon: if file { one.path.clone() } else { String::new() },
        group: 0,
    }
}

/// Uma linha daqui, entre as do Histórico.
pub fn is_row(row: &Row) -> bool {
    row.key.starts_with(MARK)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 133_000_000_000_000_000;

    fn one(path: &str, last: i64, times: Option<u32>) -> Use {
        Use { path: path.into(), last, times, who: String::new() }
    }

    #[test]
    fn registro_do_explorer() {
        assert_eq!(turned("{6Q809377-6NS0-444O-8957-N3773S02200R}\\Rqvgbe\\r1.rkr"), "{6D809377-6AF0-444B-8957-A3773F02200E}\\Editor\\e1.exe");
        let mut bytes = [0u8; 72];
        assert_eq!(counted(&bytes), None, "só recebeu o foco");
        bytes[4] = 7;
        assert_eq!(counted(&bytes), None, "sem hora");
        bytes[60..68].copy_from_slice(&NOW.to_le_bytes());
        assert_eq!(counted(&bytes), Some((7, NOW)));
        assert_eq!((counted(&bytes[..16]), counted(&[0xFF; 72])), (None, None));
    }

    #[test]
    fn pasta_conhecida() {
        let folder = |id: &str| (id == "6D809377-6AF0-444B-8957-A3773F02200E").then(|| "C:\\Program Files".to_string());
        assert_eq!(located("{6D809377-6AF0-444B-8957-A3773F02200E}\\Editor\\e.exe", folder).as_deref(), Some("C:\\Program Files\\Editor\\e.exe"));
        assert_eq!((located("{outra}\\a.exe", folder), located("UEME_CTLSESSION", folder), located("", folder)), (None, None, None));
        assert_eq!(located("Cia.App_8wekyb3d8bbwe!App", folder).as_deref(), Some("Cia.App_8wekyb3d8bbwe!App"));
        assert_eq!(located("D:\\x\\a.exe", folder).as_deref(), Some("D:\\x\\a.exe"));
    }

    #[test]
    fn registro_do_servico() {
        let mut bytes = [0u8; 24];
        bytes[..8].copy_from_slice(&NOW.to_le_bytes());
        assert_eq!(moderated("\\Device\\HarddiskVolume3\\a.exe", &bytes), Some(NOW));
        assert_eq!(moderated("Cia.App_8wekyb3d8bbwe", &bytes), Some(NOW));
        assert_eq!((moderated("Version", &bytes), moderated("\\a.exe", &bytes[..8]), moderated("\\a.exe", &[0; 24])), (None, None, None));
    }

    #[test]
    fn de_qual_produto() {
        let uses = [
            one(r"C:\Program Files\Editor\e.exe", 50, Some(3)),
            one(r"C:\Program Files\Editor\bin\outro.exe", 90, None),
            one(r"C:\Program Files\Editor\unins000.exe", 99, Some(1)),
            one(r"C:\Program Files\Editor 2\e.exe", 100, Some(9)),
            one("Cia.App_x!App", 70, Some(2)),
        ];
        assert_eq!(of(&uses, r"C:\Program Files\EDITOR\", "", r"C:\Program Files\Editor\unins000.exe"), Some((90, Some(3))));
        assert_eq!(of(&uses, "", r"C:\PROGRAM FILES\Editor 2\e.exe", ""), Some((100, Some(9))));
        assert_eq!((of(&uses, r"C:\Program Files", "", ""), of(&uses, "", "", ""), of(&uses, r"C:\Nada\X", "", "")), (None, None, None));
        assert_eq!((of_family(&uses, "cia.app_x"), of_family(&uses, "")), (Some((70, Some(2))), None));
        for (folder, own) in [(r"c:", false), (r"c:\", false), (r"c:\windows\system32", false), (r"c:\jogo", true), (r"c:\users\ana\appdata\local", false), (r"c:\users\ana\appdata\local\x", true), (r"\\pc\x\y", false), ("", false)] {
            assert_eq!(own_folder(folder.trim_end_matches('\\')), own, "{folder}");
        }
    }

    #[test]
    fn linha_do_historico() {
        let row = row(&Use { who: "ana".into(), ..one(r"C:\X\a.exe", NOW, Some(1200)) });
        assert!(is_row(&row) && row.cells.len() == 5);
        assert_eq!((row.cells[2].as_str(), row.cells[4].as_str()), ("a.exe", r"C:\X\a.exe · aberto 1.200 vezes pelo Explorer · por ana"));
    }

    #[test]
    fn usados_nesta_maquina() {
        let found = read();
        assert!(found.windows(2).all(|pair| pair[0].last >= pair[1].last));
        println!("{} {:?}", found.len(), found.iter().take(5).collect::<Vec<_>>());
    }
}
