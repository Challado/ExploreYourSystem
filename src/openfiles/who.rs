//! A caixa "Quem está usando": de um arquivo, uma pasta ou uma unidade inteira, todos os programas
//! que os mantêm abertos (também os que só os mapearam ou os carregaram como programa), o que
//! isso impede, e os jeitos de soltar.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NODEREFERENCELINKS, OPENFILENAMEW};
use windows::Win32::UI::Controls::NMHDR;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::{BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DefWindowProcW, DestroyWindow, ES_AUTOHSCROLL, GetWindowTextW, KillTimer, PostMessageW, SetForegroundWindow, SetTimer, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WM_NOTIFY, WM_TIMER, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP,
};
use windows::core::{PCWSTR, PWSTR, w};

use super::lock::{self, Lock};
use super::{MAPPED, Programs, REMOTE};
use crate::handles::Kind;
use crate::lang::localized;
use crate::process;
use crate::sheet::{self, Page, Shape, ours, raw, row, value};
use crate::ui::{self, Dialog};

/// O nome no menu do programa, no da linha e no do Explorer.
pub const LABEL: &str = "Quem está usando…";

const ID_FIND: usize = 1;
const ID_CLOSE: usize = 2;
const ID_PATH: usize = 10;
const ID_FILE: usize = 11;
const ID_FOLDER: usize = 12;
const ID_LIST: usize = 13;
const ID_NOTE: usize = 14;
const ID_RELEASE: usize = 15;
const ID_ASK: usize = 16;
const ID_END: usize = 17;
const ID_END_ALL: usize = 18;

const WIDTH: i32 = 800;
const HEIGHT: i32 = 440;
/// O relógio que acompanha a leitura, e o que relê depois de um programa terminar.
const TIMER: usize = 1;
const AGAIN: usize = 2;
/// Mais linhas que isto (uma unidade inteira) não se leem.
const MOST: usize = 5_000;

const SHAPE: Shape = Shape {
    key: "who",
    columns: &[
        ("Programa", 150, false), ("PID", 60, true), ("Como o usa", 170, false), ("Bloqueio", 200, false), ("Caminho", 330, false), ("Acesso", 140, false), ("Identificador", 90, true), ("Usuário", 140, false),
        ("Serviços do processo", 160, false),
    ],
    every: 0,
    folders: true,
};

/// Alguém que está com o arquivo.
#[derive(Clone, Debug, PartialEq)]
struct User {
    pid: u32,
    /// Como a linha da página o identifica: serve para fechar só a abertura.
    key: String,
    path: String,
    how: &'static str,
    access: String,
    handle: u64,
    lock: Option<Lock>,
}

#[derive(Default)]
struct Found {
    target: String,
    users: Vec<User>,
    /// O que se diz embaixo da lista; vazio enquanto se procura.
    note: String,
}

static FOUND: Mutex<Option<Found>> = Mutex::new(None);

fn found() -> MutexGuard<'static, Option<Found>> {
    FOUND.lock().unwrap_or_else(|poison| poison.into_inner())
}

thread_local! {
    static OPEN: Cell<isize> = const { Cell::new(0) };
    /// O caminho de um recado do Explorer, à espera da janela.
    static WAITING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// O comando com que a janela principal abre a caixa do recado.
pub const COMMAND: usize = 40;

/// Abre daqui a pouco: quem mandou o recado está esperando a resposta.
pub fn later(path: String) {
    WAITING.set(Some(path));
    if let Some(main) = crate::with_app(|app| app.hwnd) {
        let _ = unsafe { PostMessageW(Some(main), WM_COMMAND, WPARAM(COMMAND), LPARAM(0)) };
    }
}

pub fn open_waiting() {
    if let Some(path) = WAITING.take() {
        open(None, &path);
    }
}

/// Abre a caixa, já procurando se veio um caminho. A que estiver aberta passa a ele.
pub fn open(owner: Option<HWND>, path: &str) {
    if OPEN.get() != 0 {
        let dialog = HWND(OPEN.get() as *mut c_void);
        unsafe {
            let _ = SetForegroundWindow(dialog);
        }
        if !path.is_empty() {
            start(dialog, path);
        }
        return;
    }
    let Ok(d) = Dialog::create(w!("ExploreYourSystemWho"), crate::lang::tr(LABEL).trim_end_matches('…'), wndproc, WIDTH, HEIGHT, owner, false) else { return };
    let none = WINDOW_EX_STYLE(0);
    let push = WS_TABSTOP.0 | BS_PUSHBUTTON as u32;
    d.add(w!("STATIC"), "Arquivo, pasta ou unidade:", 0, none, 0, 12, 12, WIDTH - 24, 18);
    let edit = d.add(w!("EDIT"), path, WS_TABSTOP.0 | WS_GROUP.0 | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, ID_PATH, 12, 32, WIDTH - 24 - 3 * 116, 24);
    for (i, (id, text)) in [(ID_FILE, "Arquivo…"), (ID_FOLDER, "Pasta…"), (ID_FIND, "Procurar")].into_iter().enumerate() {
        let style = if id == ID_FIND { WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32 } else { push };
        d.add(w!("BUTTON"), text, style, none, id, WIDTH - 12 - 116 * (3 - i as i32) + 6, 31, 110, 26);
    }
    let list = sheet::add(&d, ID_LIST, 12, 66, WIDTH - 24, HEIGHT - 66 - 100, &SHAPE, Arc::new(|| Page::notice("Escolha um arquivo, uma pasta ou uma unidade para ver quem está com ele.")));
    d.add(w!("STATIC"), "", 0x80, none, ID_NOTE, 12, HEIGHT - 92, WIDTH - 24, 48);
    let y = HEIGHT - 38;
    for (i, (id, text)) in [(ID_RELEASE, "Fechar identificador…"), (ID_ASK, "Pedir para fechar"), (ID_END, "Finalizar processo…"), (ID_END_ALL, "Finalizar todos…")].into_iter().enumerate() {
        d.add(w!("BUTTON"), text, if i == 0 { push | WS_GROUP.0 } else { push }, none, id, 12 + i as i32 * 166, y, 160, 26);
    }
    d.add(w!("BUTTON"), "Fechar", push, none, ID_CLOSE, WIDTH - 12 - 100, y, 100, 26);
    OPEN.set(d.hwnd.0 as isize);
    *found() = None;
    unsafe { SetTimer(Some(d.hwnd), TIMER, 250, None) };
    if path.is_empty() { sheet::load(list) } else { start(d.hwnd, path) }
    sync(d.hwnd);
    d.show();
    unsafe {
        let _ = SetFocus(Some(edit));
    }
}

/// Passa a caixa a outro caminho.
fn start(dialog: HWND, path: &str) {
    let Ok(list) = ui::item(dialog, ID_LIST) else { return };
    let target = target(path);
    // O que a pessoa escreveu não se traduz.
    if let Ok(edit) = ui::item(dialog, ID_PATH) {
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(edit, PCWSTR(ui::wide(&target).as_ptr())) };
    }
    *found() = Some(Found { target: target.clone(), ..Default::default() });
    sheet::point(list, Arc::new(move || read(&target)));
    sync(dialog);
}

fn typed(dialog: HWND) -> String {
    let Ok(edit) = ui::item(dialog, ID_PATH) else { return String::new() };
    let mut buffer = vec![0u16; 32_768];
    let length = unsafe { GetWindowTextW(edit, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length]).trim().to_string()
}

/// O caminho de verdade do que se escreveu: sem aspas, com as variáveis trocadas e sem atalhos de
/// unidade ou de pasta no meio, que é como o Windows chama o que está aberto.
fn target(path: &str) -> String {
    let path = crate::person::expand(path.trim().trim_matches('"'));
    let path = if path.len() == 2 && path.ends_with(':') { path + "\\" } else { path };
    let Ok(real) = std::fs::canonicalize(Path::new(&path)) else { return path.trim_end_matches('\\').to_string() };
    let real = real.display().to_string();
    match real.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => real.strip_prefix(r"\\?\").unwrap_or(&real).to_string(),
    }
}

/// `path` é o alvo, ou está dentro dele. Os dois em minúsculas.
fn inside(path: &str, target: &str) -> bool {
    let base = target.trim_end_matches('\\');
    path.strip_prefix(base).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// Todos os que estão com o alvo, e se a lista ficou pela metade.
fn users(target: &str) -> (Vec<User>, Vec<String>) {
    let wanted = target.to_lowercase();
    let mut out: Vec<User> = Vec::new();
    let user = |pid: u32, key: String, path: String, how: &'static str, access: String| User { pid, key, path, how, access, handle: 0, lock: None };
    let (files, stats) = crate::handles::open_files_stats(None);
    for file in files.into_iter().filter(|file| matches!(file.kind, Kind::File | Kind::Folder) && inside(&file.path.to_lowercase(), &wanted)) {
        let how = if file.kind == Kind::File {
            "Arquivo aberto"
        } else if super::current_folder(file.pid).is_some_and(|folder| folder.eq_ignore_ascii_case(file.path.trim_end_matches('\\'))) {
            super::CURRENT
        } else {
            "Pasta aberta"
        };
        let access = crate::objects::access_text(file.kind.rights(), file.access);
        out.push(User { handle: file.handle, ..user(file.pid, format!("{}:{}", file.pid, file.handle), file.path, how, access) });
    }
    let mut pids: Vec<u32> = process::names().into_keys().filter(|pid| *pid > 4).collect();
    pids.sort_unstable();
    let threads: Vec<String> = pids.iter().map(u32::to_string).collect();
    // Os módulos de todos os processos: repartidos, porque cada um leva alguns milésimos.
    let names: Vec<&str> = threads.iter().map(String::as_str).collect();
    let loaded = process::spread(&names, |pid| {
        let pid = pid.parse().unwrap_or(0);
        process::modules(pid).unwrap_or_default().into_iter().map(|module| module.path).filter(|path| inside(&path.to_lowercase(), &wanted)).collect::<Vec<_>>()
    });
    for (pid, modules) in pids.iter().zip(loaded) {
        for (path, protection, _) in crate::memory::mapped_files(*pid).into_iter().filter(|(path, ..)| inside(&path.to_lowercase(), &wanted)) {
            if !out.iter().any(|known| known.pid == *pid && known.path.eq_ignore_ascii_case(&path)) {
                out.push(user(*pid, format!("{pid}:0:{MAPPED}{path}"), path, "Arquivo mapeado", crate::memory::protection_text(protection).to_string()));
            }
        }
        if modules.is_empty() {
            continue;
        }
        let image = process::image(*pid).0.unwrap_or_default();
        for path in modules {
            let how = if path.eq_ignore_ascii_case(&image) { "É o programa em execução" } else { "Biblioteca carregada" };
            out.push(user(*pid, format!("{pid}:0"), path, how, String::new()));
        }
    }
    for file in super::net::list().into_iter().filter(|file| inside(&file.path.to_lowercase(), &wanted)) {
        let access = file.access();
        out.push(user(4, format!("4:0:{REMOTE}{}", file.id), file.path, "Aberto pela rede", access));
    }
    // De um arquivo só, o próprio Windows diz os que faltaram.
    if !Path::new(target).is_dir() {
        for pid in lock::users(target) {
            if !out.iter().any(|known| known.pid == pid) {
                out.push(user(pid, format!("{pid}:0"), target.to_string(), "Só o Windows sabe como", String::new()));
            }
        }
    }
    let mut notes = Vec::new();
    if out.len() > MOST {
        out.truncate(MOST);
        notes.push(format!("Só as primeiras {} linhas são mostradas.", crate::perf::thousands(MOST as u64)));
    }
    if stats.processes_denied > 0 {
        notes.push(format!("{} processos protegidos não informam os arquivos deles.", stats.processes_denied));
    }
    let mut paths: HashMap<String, String> = out.iter().map(|user| (user.path.to_lowercase(), user.path.clone())).collect();
    paths.entry(wanted).or_insert_with(|| target.to_string());
    let (locks, _) = lock::test_all(paths.into_values().collect());
    for user in &mut out {
        user.lock = locks.get(&user.path.to_lowercase()).copied();
        if user.lock == Some(Lock::Free) && user.how == "Arquivo mapeado" {
            user.lock = Some(Lock::Mapped);
        }
    }
    (out, notes)
}

/// A frase que resume o que se achou.
fn summary(users: &[User], exists: bool) -> String {
    let mut pids: Vec<u32> = users.iter().map(|user| user.pid).collect();
    pids.sort_unstable();
    pids.dedup();
    match pids.len() {
        0 if !exists => "O Windows não encontrou este arquivo, nem alguém que o tenha aberto.".to_string(),
        0 => "Ninguém está com ele aberto agora.".to_string(),
        1 => "Um programa está com ele. Para soltá-lo, do mais educado ao mais bruto: peça que o programa feche, feche só o identificador, ou finalize o processo.".to_string(),
        count => format!("{count} programas estão com ele. Para soltá-lo, do mais educado ao mais bruto: peça que eles fechem, feche só os identificadores, ou finalize os processos."),
    }
}

fn read(target: &str) -> Page {
    let (users, notes) = users(target);
    let mut programs = Programs::default();
    let mut rows = Vec::new();
    for user in &users {
        let services = programs.services(user.pid);
        let (name, _, program) = programs.get(user.pid);
        let lock = user.lock.map_or("", Lock::text);
        rows.push(row(&format!("{name} (PID {})", user.pid), [
            raw(name.clone()),
            value(user.pid.to_string(), user.pid as f64),
            ours(user.how),
            ours(lock),
            raw(user.path.clone()),
            ours(user.access.clone()),
            if user.handle == 0 { ours("") } else { value(format!("0x{:X}", user.handle), user.handle as f64) },
            raw(program.user.clone()),
            raw(services),
        ]));
    }
    let note = std::iter::once(summary(&users, std::fs::symlink_metadata(target).is_ok())).chain(notes).collect::<Vec<_>>().join("\n");
    if let Some(found) = found().as_mut().filter(|found| found.target == target) {
        (found.users, found.note) = (users, note);
    }
    if rows.is_empty() { Page::notice("Ninguém está com ele aberto agora.") } else { Page { rows, pending: false } }
}

/// Quem é a linha escolhida.
fn selected(dialog: HWND) -> Option<User> {
    let row = sheet::selected(ui::item(dialog, ID_LIST).ok()?)?;
    let cell = |at: usize| row.cells.get(at).map_or("", |cell| cell.text.as_str());
    let found = found();
    found.as_ref()?.users.iter().find(|user| user.pid.to_string() == cell(1) && user.how == cell(2) && user.path == cell(4) && (user.handle == 0 || format!("0x{:X}", user.handle) == cell(6))).cloned()
}

/// Todos os programas da lista, uma vez cada.
fn everyone() -> Vec<u32> {
    let mut pids: Vec<u32> = found().as_ref().map_or(Vec::new(), |found| found.users.iter().map(|user| user.pid).collect());
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// A linha escolhida ou, se só há um programa, ele.
fn chosen(dialog: HWND) -> Option<u32> {
    selected(dialog).map(|user| user.pid).or_else(|| match everyone().as_slice() {
        [only] => Some(*only),
        _ => None,
    })
}

/// O texto de baixo e os botões que valem agora.
fn sync(dialog: HWND) {
    let note = match found().as_ref() {
        None => String::new(),
        Some(found) if found.note.is_empty() => "Procurando…".to_string(),
        Some(found) => found.note.clone(),
    };
    if let Ok(label) = ui::item(dialog, ID_NOTE) {
        let mut now = vec![0u16; 1024];
        let length = unsafe { GetWindowTextW(label, &mut now) }.max(0) as usize;
        let text = localized(&note);
        if now[..length] != text[..text.len() - 1] {
            ui::set_text(dialog, ID_NOTE, &note);
        }
    }
    let alive = |pid: &u32| *pid > 4 && *pid != std::process::id();
    let (row, one, all) = (selected(dialog), chosen(dialog).filter(alive), everyone());
    for (id, on) in [(ID_RELEASE, row.is_some_and(|user| super::closable(&user.key) && user.pid != std::process::id())), (ID_ASK, one.is_some()), (ID_END, one.is_some()), (ID_END_ALL, all.iter().filter(|pid| alive(pid)).count() > 1)] {
        if let Ok(button) = ui::item(dialog, id) {
            let _ = unsafe { EnableWindow(button, on) };
        }
    }
}

/// Um arquivo pela janela do Windows.
fn pick_file(dialog: HWND) -> Option<String> {
    pick(dialog, "Todos os arquivos\0*.*\0")
}

/// O mesmo, começando pelos programas.
pub fn pick_program(dialog: HWND) -> Option<String> {
    pick(dialog, crate::tools::FILTER)
}

fn pick(dialog: HWND, filter: &str) -> Option<String> {
    let mut file = vec![0u16; 32_768];
    let filter = localized(filter);
    let mut open = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: dialog,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        // Um atalho é ele mesmo, e não o que ele abre.
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NODEREFERENCELINKS,
        ..Default::default()
    };
    unsafe { GetOpenFileNameW(&mut open) }.as_bool().then(|| String::from_utf16_lossy(&file[..file.iter().position(|&c| c == 0).unwrap_or(0)]))
}

/// Uma pasta ou unidade.
fn pick_folder(dialog: HWND) -> Option<String> {
    let title = localized("Escolha a pasta ou a unidade:");
    let info = BROWSEINFOW { hwndOwner: dialog, lpszTitle: PCWSTR(title.as_ptr()), ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE, ..Default::default() };
    unsafe {
        let list = SHBrowseForFolderW(&info);
        if list.is_null() {
            return None;
        }
        let mut path = [0u16; 260];
        let done = SHGetPathFromIDListW(list, &mut path).as_bool();
        CoTaskMemFree(Some(list as *const c_void));
        done.then(|| String::from_utf16_lossy(&path[..path.iter().position(|&c| c == 0).unwrap_or(0)]))
    }
}

fn command(dialog: HWND, id: usize) {
    let target = found().as_ref().map_or(String::new(), |found| found.target.clone());
    let changed = match id {
        ID_FIND => {
            let path = typed(dialog);
            if !path.is_empty() {
                start(dialog, &path);
            }
            return;
        }
        ID_FILE | ID_FOLDER => {
            if let Some(path) = if id == ID_FILE { pick_file(dialog) } else { pick_folder(dialog) } {
                start(dialog, &path);
            }
            return;
        }
        ID_RELEASE => selected(dialog).is_some_and(|user| {
            let name = Programs::default().name(user.pid);
            super::release(dialog, &user.key, &name, &user.path)
        }),
        ID_ASK => chosen(dialog).is_some_and(|pid| super::ask_to_close(dialog, &[pid])),
        ID_END => chosen(dialog).is_some_and(|pid| super::end(dialog, &target, &[pid])),
        ID_END_ALL => super::end(dialog, &target, &everyone()),
        _ => return,
    };
    if changed {
        // Um programa leva um instante para sair de vez.
        unsafe { SetTimer(Some(dialog), AGAIN, 700, None) };
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match (wparam.0 >> 16 & 0xFFFF, wparam.0 & 0xFFFF) {
                (0, ID_CLOSE) => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                (0, id) => command(hwnd, id),
                _ => {}
            }
            LRESULT(0)
        }
        // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa com NMHDR.
        WM_NOTIFY => sheet::notify(unsafe { &*(lparam.0 as *const NMHDR) }, lparam).unwrap_or(LRESULT(0)),
        WM_TIMER => {
            if wparam.0 == AGAIN {
                unsafe {
                    let _ = KillTimer(Some(hwnd), AGAIN);
                }
                if let Ok(list) = ui::item(hwnd, ID_LIST) {
                    sheet::load(list);
                }
            }
            sync(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            OPEN.set(0);
            *found() = None;
            if let Ok(list) = ui::item(hwnd, ID_LIST) {
                sheet::forget(list);
            }
            ui::forget(hwnd);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dentro_ou_nao() {
        assert!(inside("c:\\pasta\\a.txt", "c:\\pasta") && inside("c:\\pasta", "c:\\pasta") && inside("c:\\a", "c:\\"));
        assert!(!inside("c:\\pasta2\\a.txt", "c:\\pasta") && !inside("d:\\a", "c:\\"));
    }

    #[test]
    fn quem_esta_com_o_nosso() {
        let folder = std::env::temp_dir().join("eys-quem");
        let _ = std::fs::create_dir_all(&folder);
        let path = folder.join("preso.txt");
        let file = std::fs::File::create(&path).unwrap();
        let real = target(&path.display().to_string());
        assert!(real.to_lowercase().ends_with("eys-quem\\preso.txt"), "{real}");
        let (mine, notes) = users(&real);
        println!("{mine:?} {notes:?}");
        let own = std::process::id();
        assert!(mine.iter().all(|user| user.pid != own || user.how == "Arquivo aberto"));
        assert!(!summary(&mine, true).is_empty());
        drop(file);
        assert_eq!(summary(&[], false), "O Windows não encontrou este arquivo, nem alguém que o tenha aberto.");
        std::fs::remove_file(path).unwrap();
        let _ = std::fs::remove_dir(folder);
    }

    #[test]
    fn do_programa_em_execucao() {
        let exe = target(&std::env::current_exe().unwrap().display().to_string());
        println!("{:?}", users(&exe).0);
    }
}
