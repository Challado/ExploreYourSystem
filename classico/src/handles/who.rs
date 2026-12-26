//! A caixa "Quem está usando": de um arquivo, uma pasta ou uma unidade, todos os programas que os
//! mantêm abertos (também os que só os mapearam ou os carregaram), o que isso impede e os jeitos
//! de soltar. Procurar demora: acontece noutra linha de execução, e a resposta volta por
//! `WM_DONE`.
//!
//! No 95, no 98 e no Me só se sabe de quem são os programas e as DLLs carregados; dos outros
//! arquivos, só que estão abertos.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{CURRENT, MAPPED, Programs, REMOTE, access_text, lock, mapped, old_access, protection, volumes};
use crate::app::with;
use crate::aw;
use crate::cell::{Global, Shared};
use crate::outsidebox::{EDIT, LIST, Maker, columns, fill_rows, selected, text_of};
use crate::pages::{Target, id, pid_of, windows_open};
use crate::sys::{self, windows};
use crate::text::*;
use crate::ui::*;
use crate::win::*;

pub const CLASS: &str = "ExploreYourSystemClassicoQuem";
/// O nome no menu do programa, no da linha e no do Explorer.
pub const LABEL: &str = "Quem está usando…";

const FIND: usize = 1;
const CLOSE: usize = 2;
const PATH: usize = 10;
const FILE: usize = 11;
const FOLDER: usize = 12;
const ROWS: usize = 13;
const RELEASE: usize = 14;
const ASK: usize = 15;
const END: usize = 16;
const END_ALL: usize = 17;

const WM_DONE: u32 = 0x8000 + 31;
/// Mais linhas que isto (uma unidade inteira) não se leem.
const MOST: usize = 2_000;

const COLUMNS: [(&str, i32); 9] = [("Programa", 96), ("PID", 44), ("Como o usa", 116), ("Bloqueio", 130), ("Caminho", 190), ("Acesso", 90), ("Identificador", 70), ("Usuário", 80), ("Serviços do processo", 120)];
const HINT: &str = "Escolha um arquivo, uma pasta ou uma unidade para ver quem está com ele.";
const NOBODY: &str = "Ninguém está com ele aberto agora.";

/// Alguém que está com o arquivo; `pid` zero = o Windows não diz quem.
#[derive(Clone, PartialEq)]
struct User {
    pid: u32,
    path: String,
    how: &'static str,
    access: String,
    target: Target,
}

struct State {
    window: H,
    edit: H,
    list: H,
    note: H,
    buttons: [H; 4],
    target: String,
    turn: usize,
    users: Vec<User>,
}

type Answer = (usize, Vec<User>, Vec<Vec<String>>, String);

static STATE: Global<Option<State>> = Global::new(None);
static ANSWERS: Shared<Vec<Answer>> = Shared::new(Vec::new());
/// O caminho de um recado do Explorer, à espera da janela.
static WAITING: Global<Option<String>> = Global::new(None);
static TURNS: Global<usize> = Global::new(0);

fn state<R>(work: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.try_with(|s| s.as_mut().map(work)).flatten()
}

/// Guarda o caminho; quem chama abre a caixa depois de responder ao recado.
pub fn later(path: String) {
    WAITING.set(Some(path));
}

pub fn open_waiting() {
    if let Some(path) = WAITING.with(Option::take) {
        let front = front_dialog();
        open(if front != 0 { front } else { with(|app| app.main).unwrap_or(0) }, &path);
    }
}

/// Abre a caixa, já procurando se veio um caminho. A que estiver aberta passa a ele.
pub fn open(owner: H, path: &str) {
    if let Some(window) = state(|s| s.window) {
        unsafe { SetForegroundWindow(window) };
        if !path.is_empty() {
            start(path);
        }
        return;
    }
    let Some(m) = Maker::new(CLASS, LABEL, 600, 336, owner) else { return };
    set_text(m.window, tr(LABEL).trim_end_matches('…'));
    m.label("Arquivo, pasta ou unidade:", 8, 8, 584, 16);
    let edit = m.add("EDIT", path, EDIT, PATH, 8, 26, 322, 21);
    m.buttons([(FILE, "Arquivo…"), (FOLDER, "Pasta…"), (FIND, "Procurar")], 336, 25, 256);
    let list = m.add("SysListView32", "", LIST, ROWS, 8, 54, 584, 190);
    columns(list, &COLUMNS, m.unit);
    let note = m.label(HINT, 8, 250, 584, 50);
    let [release, ask, end, all, _] = m.buttons([(RELEASE, "Fechar identificador…"), (ASK, "Pedir para fechar"), (END, "Finalizar processo…"), (END_ALL, "Finalizar todos…"), (CLOSE, "Fechar")], 8, 305, 584);
    STATE.set(Some(State { window: m.window, edit, list, note, buttons: [release, ask, end, all], target: String::new(), turn: 0, users: Vec::new() }));
    enable();
    begin_dialog(m.window, owner, edit);
    if !path.is_empty() {
        start(path);
    }
}

/// O caminho sem aspas, com as variáveis trocadas; de uma unidade, a raiz dela.
fn clean(path: &str) -> String {
    let path = expand(path.trim().trim_matches('"'));
    if path.len() == 2 && path.ends_with(':') { path + "\\" } else { path }
}

fn start(path: &str) {
    let target = clean(path);
    let turn = TURNS.with(|last| {
        *last += 1;
        *last
    });
    let Some((window, edit, note)) = state(|s| {
        (s.turn, s.target) = (turn, target.clone());
        (s.window, s.edit, s.note)
    }) else {
        return;
    };
    set_text(edit, &target);
    set_text(note, &tr("Procurando…"));
    let begun = crate::outside::run(move || {
        let answer = find(turn, &target);
        ANSWERS.with(|list| list.push(answer));
        unsafe { PostMessageA(window, WM_DONE, 0, 0) };
    });
    if !begun {
        set_text(note, &tr(HINT));
    }
}

/// O nome curto de um caminho: o DOS responde ora com um, ora com o outro.
fn short(path: &str) -> String {
    let from = z(path);
    let found = read(260, |to, size| {
        aw!(GetShortPathNameA / GetShortPathNameW(from.ptr(), to, size));
    });
    if found.is_empty() { path.to_uppercase() } else { found.to_uppercase() }
}

/// `path` é o alvo, ou está dentro dele. Os dois em maiúsculas.
fn inside(path: &str, target: &str) -> bool {
    path.strip_prefix(target.trim_end_matches('\\')).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// Roda fora da linha de execução da janela.
fn find(turn: usize, target: &str) -> Answer {
    let (nt, wanted, brief) = (windows().nt, target.to_uppercase(), short(target));
    let matches = |path: &str| {
        let upper = path.to_uppercase();
        inside(&upper, &wanted) || inside(&upper, &brief) || (!nt && inside(&short(path), &brief))
    };
    let (mut users, mut notes): (Vec<User>, Vec<String>) = (Vec::new(), Vec::new());
    let mut programs = Programs::new();
    let own = unsafe { GetCurrentProcessId() };
    if nt {
        let (list, left) = super::scan(None);
        for open in list.into_iter().filter(|open| open.file && matches(&open.path)) {
            let how = if !open.answer.folder { "Arquivo aberto" } else if super::is_current(&open, &sys::Parameters::of(open.pid).folder) { CURRENT } else { "Pasta aberta" };
            users.push(User { pid: open.pid, how, access: open.access, target: Target::Handle(open.pid, open.handle, open.object), path: open.path });
        }
        if left.denied > 0 {
            notes.push(fill("{0} processos protegidos não informam os arquivos deles", &[&left.denied.to_string()]));
        }
        if left.late {
            notes.push(tr("a leitura parou no limite de tempo"));
        }
    } else {
        for (path, mode, kind) in super::fixed_drives().into_iter().flat_map(super::old_files).filter(|(path, ..)| matches(path)) {
            users.push(User { pid: 0, path, how: kind, access: old_access(mode), target: Target::Nothing });
        }
        notes.push(tr("este Windows diz o que está aberto, mas não em qual programa"));
    }
    let (volumes, pids) = (if nt { volumes() } else { Vec::new() }, programs.names.iter().map(|(pid, _)| *pid).filter(|pid| *pid != own).collect::<Vec<u32>>());
    for pid in pids {
        for (path, protect, _) in mapped(pid, &volumes).into_iter().filter(|(path, ..)| matches(path)) {
            if !users.iter().any(|user| user.pid == pid && user.path.eq_ignore_ascii_case(&path)) {
                users.push(User { pid, path, how: MAPPED, access: protection(protect), target: Target::Nothing });
            }
        }
        let found: Vec<String> = crate::pages::modules_of(pid).into_iter().map(|module| module.path).filter(|path| matches(path)).collect();
        for path in found {
            let how = if programs.info(pid).path.eq_ignore_ascii_case(&path) { "É o programa em execução" } else { "Biblioteca carregada" };
            users.push(User { pid, path, how, access: String::new(), target: Target::Nothing });
        }
    }
    for file in crate::network::remote_files().into_iter().filter(|file| matches(&file.path)) {
        users.push(User { pid: 0, how: REMOTE, access: access_text("File", file.rights & 7), target: Target::Remote(file.id, file.path.clone()), path: file.path });
    }
    if users.len() > MOST {
        users.truncate(MOST);
        notes.push(fill("Só as primeiras {0} linhas são mostradas.", &[&thousands(MOST as u64)]));
    }
    let (locks, _) = lock::test_all(users.iter().map(|user| user.path.clone()).chain([target.to_string()]).collect());
    let rows = users.iter().map(|user| {
        let (name, services) = (programs.name(user.pid), programs.services(user.pid));
        let held = lock::of(&locks, &user.path).map(|lock| if lock == lock::Lock::Free && user.how == MAPPED { lock::Lock::Mapped } else { lock });
        Vec::from([
            if user.pid == 0 { "-".to_string() } else { name },
            if user.pid == 0 { "-".to_string() } else { id(user.pid).text },
            tr(user.how),
            held.map_or(String::new(), |lock| tr(lock.text())),
            user.path.clone(),
            user.access.clone(),
            if let Target::Handle(_, handle, _) = user.target { format!("0x{handle:X}") } else { String::new() },
            if user.pid == 0 { String::new() } else { programs.info(user.pid).user.clone() },
            services,
        ])
    }).collect();
    notes.insert(0, summary(&users, target));
    (turn, users, rows, notes.join("\r\n"))
}

/// Os programas de uma lista, uma vez cada; o próprio Windows e este programa não contam.
fn everyone(users: &[User]) -> Vec<u32> {
    let mut pids: Vec<u32> = users.iter().map(|user| user.pid).filter(|pid| *pid != 0).collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// A frase que resume o que se achou.
fn summary(users: &[User], target: &str) -> String {
    let there = |path: &str| {
        let (name, mut data) = (z(path.trim_end_matches('\\')), [0u32; 160]);
        let found = aw!(FindFirstFileA / FindFirstFileW(name.ptr(), data.as_mut_ptr() as *mut u8));
        unsafe { FindClose(found) };
        found != INVALID || path.len() <= 3
    };
    match everyone(users).len() {
        0 if !users.is_empty() => tr("Ele está aberto, mas o Windows não diz em qual programa."),
        0 if !there(target) => tr("O Windows não encontrou este arquivo, nem alguém que o tenha aberto."),
        0 => tr(NOBODY),
        1 => tr("Um programa está com ele. Para soltá-lo, do mais educado ao mais bruto: peça que o programa feche, feche só o identificador, ou finalize o processo."),
        count => fill("{0} programas estão com ele. Para soltá-lo, do mais educado ao mais bruto: peça que eles fechem, feche só os identificadores, ou finalize os processos.", &[&count.to_string()]),
    }
}

fn answered() {
    for (turn, users, rows, text) in ANSWERS.with(core::mem::take) {
        let Some(Some((list, note))) = state(|s| {
            (s.turn == turn).then(|| {
                s.users = users;
                (s.list, s.note)
            })
        }) else {
            continue;
        };
        fill_rows(list, &rows, (!rows.is_empty()).then_some(0));
        set_text(note, &text);
        enable();
    }
}

fn chosen() -> Option<User> {
    let at = selected(state(|s| s.list)?)?;
    state(|s| s.users.get(at).cloned()).flatten()
}

/// Os botões que valem para a linha escolhida.
fn enable() {
    let Some((buttons, all)) = state(|s| (s.buttons, everyone(&s.users))) else { return };
    let row = chosen();
    let one = row.as_ref().is_some_and(|user| user.pid != 0);
    let on = [row.is_some_and(|user| user.target != Target::Nothing), one, one, all.len() > 1];
    buttons.into_iter().zip(on).for_each(|(button, on)| unsafe {
        EnableWindow(button, on as i32);
    });
}

fn act(window: H, action: usize) {
    let Some((target, all)) = state(|s| (s.target.clone(), everyone(&s.users))) else { return };
    let changed = match (action, chosen()) {
        (RELEASE, Some(user)) => {
            let name = with(|app| app.sys.process_name(user.pid)).unwrap_or_default();
            release(window, &user.target, &name, &user.path, true)
        }
        (ASK, Some(user)) => ask_to_close(window, &[user.pid]),
        (END, Some(user)) => end(window, &target, &[user.pid]),
        (END_ALL, _) => end(window, &target, &all),
        _ => false,
    };
    if changed {
        // Um programa leva um instante para sair de vez.
        unsafe { SetTimer(window, 1, 700, 0) };
    }
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    match message {
        0x111 if w >> 16 == 0 => match w & 0xFFFF {
            FIND => {
                let path = state(|s| s.edit).map(text_of).unwrap_or_default();
                if !path.is_empty() {
                    start(&path);
                }
            }
            FILE | FOLDER => {
                if let Some(path) = if w & 0xFFFF == FILE { choose_file(window) } else { choose_folder(window) } {
                    start(&path);
                }
            }
            CLOSE => close(window),
            action => act(window, action),
        },
        0x113 => {
            unsafe { KillTimer(window, w) };
            if let Some(target) = state(|s| s.target.clone()) {
                start(&target);
            }
        }
        WM_DONE => answered(),
        // A linha escolhida mudou (LVN_ITEMCHANGED).
        0x4E if w == ROWS && unsafe { *(l as *const i32).add(2) } == -101 => enable(),
        0x10 => close(window),
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

fn close(window: H) {
    STATE.set(None);
    end_dialog(window);
}

// --- Soltar o arquivo ----------------------------------------------------------------------------

/// Fecha só a abertura, sem encerrar o programa. `true` se algo mudou.
pub fn release(owner: H, target: &Target, name: &str, path: &str, file: bool) -> bool {
    let (question, risk, pid) = match target {
        Target::Remote(..) => ("Fechar este arquivo, aberto por outro computador?", "O programa de lá não é avisado: ele pode falhar ou perder dados que ainda não gravou.", 0),
        Target::Handle(pid, ..) if file => ("Fechar este arquivo dentro de {0} (PID {1})?", "O programa não é avisado: ele pode falhar ou perder dados que ainda não gravou.", *pid),
        Target::Handle(pid, ..) => ("Fechar este objeto dentro de {0} (PID {1})?", "O programa não é avisado: ele pode falhar ou parar de responder.", *pid),
        _ => return false,
    };
    if !confirm(owner, &format!("{}\r\n\r\n{path}\r\n\r\n{}", fill(question, &[name, &pid.to_string()]), tr(risk))) {
        return false;
    }
    let done = match target {
        Target::Remote(id, path) => crate::network::close_remote(*id, path),
        Target::Handle(pid, handle, object) => super::close(*pid, *handle, *object),
        _ => false,
    };
    if !done {
        tell(owner, &fill("Não foi possível concluir a operação em {0}.", &[if name.is_empty() { path } else { name }]));
    }
    done
}

/// Os processos vivos entre os pedidos, fora este.
fn living(pids: &[u32]) -> Vec<(u32, String)> {
    let own = unsafe { GetCurrentProcessId() };
    let list = if windows().nt { sys::nt_processes() } else { sys::classic_processes() };
    pids.iter().filter(|pid| **pid != own && (**pid > 8 || !windows().nt)).filter_map(|pid| list.iter().find(|p| p.pid == *pid)).map(|p| (p.pid, p.name.clone())).collect()
}

fn labels(list: &[(u32, String)]) -> String {
    list.iter().map(|(pid, name)| format!("{name} (PID {})", id(*pid).text)).collect::<Vec<_>>().join("\r\n")
}

fn services_in(pid: u32) -> Vec<String> {
    crate::services::hosts().into_iter().filter(|(own, _)| *own == pid).flat_map(|(_, names)| names.split(", ").map(str::to_string).collect::<Vec<_>>()).collect()
}

/// Pede, como o X da janela, que os programas fechem: eles podem perguntar se salvam. Um serviço
/// não tem janela, e se para pelo Windows. `true` se algo foi pedido.
pub fn ask_to_close(owner: H, pids: &[u32]) -> bool {
    let (mut asked, mut mute, mut services) = (false, Vec::new(), Vec::new());
    let windows = windows_open();
    for (pid, name) in living(pids) {
        let own: Vec<H> = windows.iter().copied().filter(|window| unsafe { pid_of(*window) == pid && IsWindowVisible(*window) != 0 && GetWindow(*window, 4) == 0 }).collect();
        if !own.is_empty() {
            own.into_iter().for_each(|window| unsafe {
                PostMessageA(window, 0x10, 0, 0);
            });
            asked = true;
            continue;
        }
        match services_in(pid) {
            inside if inside.is_empty() => mute.push((pid, name)),
            inside => services.extend(inside),
        }
    }
    if !services.is_empty() && confirm(owner, &format!("{}\r\n\r\n{}", tr("O arquivo está com serviços do Windows, que não têm janela. Parar estes serviços?"), services.join("\r\n"))) {
        asked = true;
        let failed: Vec<String> = services.into_iter().filter(|name| !crate::actions::stop_service(name)).collect();
        if !failed.is_empty() {
            tell(owner, &fill("Não foi possível concluir a operação em {0}.", &[&failed.join(", ")]));
        }
    }
    if !mute.is_empty() {
        inform(owner, &[tr("Estes programas não têm janela para receber o pedido:"), labels(&mute), tr("Feche só o arquivo, ou finalize o processo.")].join("\r\n\r\n"));
    }
    asked
}

/// Sem eles o Windows para na hora.
fn vital(name: &str) -> bool {
    ["smss.exe", "csrss.exe", "winlogon.exe", "services.exe", "lsass.exe", "kernel32.dll"].iter().any(|own| own.eq_ignore_ascii_case(name))
}

/// Finaliza quem está com o arquivo, depois de dizer quem são. `true` se algum terminou.
pub fn end(owner: H, path: &str, pids: &[u32]) -> bool {
    let targets = living(pids);
    if targets.is_empty() {
        tell(owner, &tr("Quem está com o arquivo é o próprio Windows, este programa ou um processo que já terminou: não há o que finalizar."));
        return false;
    }
    let essential: Vec<(u32, String)> = targets.iter().filter(|(_, name)| vital(name)).cloned().collect();
    if !essential.is_empty() {
        tell(owner, &[tr("Entre os que estão com o arquivo há processos essenciais para o Windows:"), labels(&essential), tr("Finalizá-los derrubaria o computador. Feche só o arquivo, ou reinicie o Windows.")].join("\r\n\r\n"));
        return false;
    }
    let mut text = Vec::from([
        if targets.len() == 1 { tr("Finalizar o processo que está com este arquivo?") } else { fill("Finalizar os {0} processos que estão com este arquivo?", &[&targets.len().to_string()]) },
        path.to_string(),
        labels(&targets),
    ]);
    let services: Vec<String> = targets.iter().flat_map(|(pid, _)| services_in(*pid)).collect();
    if !services.is_empty() {
        text.push(fill("Estes serviços param junto: {0}.", &[&services.join(", ")]));
    }
    text.push(tr(if targets.len() == 1 { "O que não foi salvo nele se perde." } else { "O que não foi salvo neles se perde." }));
    if !confirm(owner, &text.join("\r\n\r\n")) {
        return false;
    }
    let failed: Vec<(u32, String)> = targets.iter().filter(|(pid, _)| !crate::actions::kill(*pid)).cloned().collect();
    if !failed.is_empty() {
        tell(owner, &format!("{}\r\n\r\n{}", tr("Não foi possível finalizar:"), labels(&failed)));
    }
    failed.len() < targets.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dentro_ou_nao() {
        assert!(inside("C:\\PASTA\\A.TXT", "C:\\PASTA") && inside("C:\\PASTA", "C:\\PASTA") && inside("C:\\A", "C:\\"));
        assert!(!inside("C:\\PASTA2\\A.TXT", "C:\\PASTA") && !inside("D:\\A", "C:\\"));
        assert_eq!((clean("\"C:\\a b\""), clean(" d: ")), ("C:\\a b".to_string(), "d:\\".to_string()));
    }

    #[test]
    fn quem_esta_com_a_pasta_do_windows() {
        let folder = sys::windows_folder();
        let (turn, users, rows, text) = find(7, &folder);
        std::println!("{} {text}", rows.len());
        for row in rows.iter().take(6) {
            std::println!("{}", row.join(" | "));
        }
        assert_eq!((turn, users.len()), (7, rows.len()));
        assert!(rows.iter().all(|row| row.len() == COLUMNS.len()));
        assert_eq!(summary(&[], "C:\\nada\\disso.txt"), tr("O Windows não encontrou este arquivo, nem alguém que o tenha aberto."));
        assert!(vital("CSRSS.EXE") && !vital("bloco.exe"));
    }
}
