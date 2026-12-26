//! A caixa "Novo item na inicialização": acrescenta um programa ao que o Windows abre no logon, pela
//! chave Run, pela pasta Inicializar ou por uma tarefa agendada — que sabe esperar e subir como
//! administrador. É também a do "Abrir com atraso": a tarefa entra no lugar do item escolhido, que
//! fica desligado e pode voltar quando se quiser.

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
use windows::Win32::System::Registry::{KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBN_SELCHANGE, CBS_DROPDOWNLIST, DefWindowProcW, DestroyWindow,
    ES_AUTOHSCROLL, ES_NUMBER, GetWindowTextLengthW, GetWindowTextW, MB_ICONWARNING, MB_OK, MessageBoxW, SetWindowTextW, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WS_EX_CLIENTEDGE,
    WS_GROUP, WS_TABSTOP, WS_VSCROLL,
};
use windows::core::{Interface, PCWSTR, w};

use super::{CURRENT, Links, Origin, link_file, open as open_key, origin, startup_folder, wide, writable, write};
use crate::lang::localized;
use crate::person;
use crate::ui::{self, Dialog, send};

/// O nome no menu da página, no de cada linha dela e no de um processo.
pub const LABEL: &str = "Novo item na inicialização…";
pub const DELAY_LABEL: &str = "Abrir com atraso…";
pub const PROCESS_LABEL: &str = "Abrir junto com o Windows…";

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_PROGRAM: usize = 10;
const ID_FILE: usize = 11;
const ID_ARGUMENTS: usize = 12;
const ID_NAME: usize = 13;
const ID_WHO: usize = 14;
const ID_HOW: usize = 15;
const ID_WAIT: usize = 16;
const ID_RAISED: usize = 17;

const WIDTH: i32 = 560;
const HEIGHT: i32 = 352;
/// Mais que uma hora de espera não é mais o logon.
const LONGEST: u32 = 3600;

/// Por onde o Windows abre o item.
#[derive(Clone, Copy, PartialEq, Debug)]
enum How {
    Registry,
    Folder,
    Task,
}

const HOWS: [(How, &str); 3] = [(How::Registry, "Registro (chave Run)"), (How::Folder, "Atalho na pasta Inicializar"), (How::Task, "Tarefa agendada")];

struct New {
    program: String,
    arguments: String,
    name: String,
    everyone: bool,
    how: How,
    wait: u32,
    raised: bool,
}

thread_local! {
    /// A linha que a tarefa vai substituir (só no "Abrir com atraso").
    static INSTEAD: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Abre a caixa; `program` já preenche o caminho.
pub fn open(owner: HWND, program: &str) {
    show(owner, program, "", &stem(program), None);
}

/// O programa e os argumentos de um item que dá para trocar por uma tarefa que espera.
pub fn delayable(key: &str, cells: &[String]) -> bool {
    matches!(origin(key), Origin::Registry | Origin::Folder) && super::state(key, cells) == Some(true) && !key.starts_with("HKU:")
}

/// A mesma caixa, com o item escolhido: a tarefa espera, e ele fica desligado.
pub fn delay(owner: HWND, key: &str, command: &str, name: &str) {
    // O atalho em si guarda os parâmetros e a pasta: é ele que a tarefa abre.
    let (program, arguments) = match origin(key) {
        Origin::Folder => (link_file(key).unwrap_or_default(), String::new()),
        _ => split(command, |path| std::path::Path::new(&*crate::compat::native(&person::expand(path))).is_file()),
    };
    show(owner, &program, &arguments, name.trim_end_matches(".lnk"), Some(key.to_string()));
}

/// "C:\A B\x.exe /s" em programa e argumentos, com ou sem aspas.
fn split(command: &str, exists: impl Fn(&str) -> bool) -> (String, String) {
    let command = command.trim();
    if let Some((program, rest)) = command.strip_prefix('"').and_then(|rest| rest.split_once('"')) {
        return (program.to_string(), rest.trim().to_string());
    }
    let cuts = command.match_indices(' ').map(|(at, _)| at).chain([command.len()]);
    let at = cuts.into_iter().find(|at| exists(&command[..*at])).or_else(|| command.find(' ')).unwrap_or(command.len());
    (command[..at].to_string(), command[at..].trim().to_string())
}

fn stem(path: &str) -> String {
    std::path::Path::new(path).file_stem().map_or(String::new(), |name| name.to_string_lossy().into_owned())
}

fn show(owner: HWND, program: &str, arguments: &str, name: &str, instead: Option<String>) {
    let title = if instead.is_some() { DELAY_LABEL } else { LABEL };
    let height = if instead.is_some() { HEIGHT + 18 } else { HEIGHT };
    let title = crate::lang::tr(title);
    let Ok(d) = Dialog::create(w!("ExploreYourSystemStart"), title.trim_end_matches('…'), wndproc, WIDTH, height, Some(owner), false) else { return };
    let plain = WINDOW_EX_STYLE(0);
    const LEFT: i32 = 16;
    const FIELD: i32 = 176;
    let full = WIDTH - 16 - FIELD;
    let edit = WS_TABSTOP.0 | ES_AUTOHSCROLL as u32;
    let label = |text: &str, y: i32| {
        d.add(w!("STATIC"), text, 0, plain, 0, LEFT, y + 4, FIELD - LEFT - 8, 18);
    };
    let place = |id: usize, text: &str, style: u32, y: i32, width: i32| {
        let control = d.add(w!("EDIT"), "", edit | style, WS_EX_CLIENTEDGE, id, FIELD, y, width, 24);
        // O que é da pessoa não se traduz.
        let _ = unsafe { SetWindowTextW(control, PCWSTR(wide(text).as_ptr())) };
        control
    };
    label("Programa:", 14);
    let first = place(ID_PROGRAM, program, WS_GROUP.0, 14, full - 96);
    d.add(w!("BUTTON"), "Arquivo…", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, plain, ID_FILE, WIDTH - 16 - 90, 13, 90, 26);
    label("Argumentos:", 46);
    place(ID_ARGUMENTS, arguments, 0, 46, full);
    label("Nome:", 78);
    place(ID_NAME, name, 0, 78, full);
    let list = |id: usize, texts: &[(String, bool)], chosen: usize, y: i32| {
        let combo = d.add(w!("COMBOBOX"), "", WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32, plain, id, FIELD, y, full, 200);
        for (text, ours) in texts {
            let text = if *ours { localized(text) } else { wide(text) };
            unsafe { send(combo, CB_ADDSTRING, 0, text.as_ptr() as isize) };
        }
        unsafe { send(combo, CB_SETCURSEL, chosen, 0) };
    };
    label("Para quem:", 110);
    let everyone = instead.as_deref().is_some_and(|key| key.starts_with("HKLM"));
    list(ID_WHO, &[(crate::elevate::owner_name(), false), ("todos os usuários".to_string(), true)], everyone as usize, 110);
    label("Por onde:", 142);
    let how = if instead.is_some() { 2 } else { 0 };
    list(ID_HOW, &HOWS.map(|(_, text)| (text.to_string(), true)), how, 142);
    label("Esperar depois do logon:", 174);
    place(ID_WAIT, if instead.is_some() { "60" } else { "0" }, ES_NUMBER as u32, 174, 70);
    d.add(w!("STATIC"), "segundos", 0, plain, 0, FIELD + 78, 178, 200, 18);
    d.add(w!("BUTTON"), "Abrir como administrador, sem o Windows perguntar", WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32, plain, ID_RAISED, FIELD, 206, full, 22);
    let note = if instead.is_some() {
        "A tarefa abre o programa depois da espera, e o item de agora fica desativado, sem ser apagado. Para voltar atrás, ative o item e exclua a tarefa.\nSó a tarefa agendada sabe esperar e abrir como administrador."
    } else {
        "Só a tarefa agendada sabe esperar e abrir como administrador; pelas outras duas, o Windows não abre um programa que peça administrador."
    };
    d.add(w!("STATIC"), note, 0x80, plain, 0, LEFT, 240, WIDTH - 32, height - 240 - 46);
    d.add(w!("BUTTON"), "OK", WS_TABSTOP.0 | WS_GROUP.0 | BS_DEFPUSHBUTTON as u32, plain, ID_OK, WIDTH - 16 - 96 - 8 - 96, height - 38, 96, 26);
    d.add(w!("BUTTON"), "Cancelar", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, plain, ID_CANCEL, WIDTH - 16 - 96, height - 38, 96, 26);
    if instead.is_some()
        && let Ok(how) = ui::item(d.hwnd, ID_HOW)
    {
        let _ = unsafe { EnableWindow(how, false) };
    }
    INSTEAD.set(instead);
    sync(d.hwnd);
    d.show();
    let _ = unsafe { SetFocus(Some(first)) };
}

fn text_of(dialog: HWND, id: usize) -> String {
    let Ok(control) = ui::item(dialog, id) else { return String::new() };
    let mut buffer = vec![0u16; unsafe { GetWindowTextLengthW(control) }.max(0) as usize + 1];
    let length = unsafe { GetWindowTextW(control, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length]).trim().to_string()
}

fn chosen(dialog: HWND, id: usize) -> usize {
    ui::item(dialog, id).map_or(0, |control| unsafe { send(control, CB_GETCURSEL, 0, 0) }.max(0) as usize)
}

/// Só a tarefa espera e sobe como administrador.
fn sync(dialog: HWND) {
    let task = HOWS.get(chosen(dialog, ID_HOW)).is_some_and(|(how, _)| *how == How::Task);
    for id in [ID_WAIT, ID_RAISED] {
        if let Ok(control) = ui::item(dialog, id) {
            let _ = unsafe { EnableWindow(control, task) };
        }
    }
    if !task && let Ok(raised) = ui::item(dialog, ID_RAISED) {
        unsafe { send(raised, BM_SETCHECK, 0, 0) };
    }
}

fn accept(dialog: HWND) {
    let new = New {
        program: text_of(dialog, ID_PROGRAM).trim_matches('"').to_string(),
        arguments: text_of(dialog, ID_ARGUMENTS),
        name: text_of(dialog, ID_NAME),
        everyone: chosen(dialog, ID_WHO) == 1,
        how: HOWS.get(chosen(dialog, ID_HOW)).map_or(How::Registry, |(how, _)| *how),
        wait: text_of(dialog, ID_WAIT).parse().unwrap_or(0).min(LONGEST),
        raised: ui::item(dialog, ID_RAISED).is_ok_and(|control| unsafe { send(control, BM_GETCHECK, 0, 0) } == 1),
    };
    let done = check(&new).and_then(|()| add(&new)).and_then(|()| match INSTEAD.with_borrow(Clone::clone) {
        // A tarefa já existe: se o item não desligar, os dois abririam o programa.
        Some(key) => super::set(&key, false).map_err(|error| {
            let _ = crate::elevate::drop_start_task(&new.name);
            error
        }),
        None => Ok(()),
    });
    match done {
        Ok(()) => {
            let _ = unsafe { DestroyWindow(dialog) };
            crate::window::reload_table();
        }
        Err(error) => unsafe {
            MessageBoxW(Some(dialog), PCWSTR(localized(&error).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
        },
    }
}

/// O que se escreveu serve?
fn check(new: &New) -> Result<(), String> {
    let program = person::expand(&new.program);
    if new.program.is_empty() || new.program.contains('"') {
        return Err("Escolha o programa.".to_string());
    }
    if !super::is_network(&program) && !std::path::Path::new(&*crate::compat::native(&program)).is_file() {
        return Err(format!("O arquivo não existe: {program}"));
    }
    // O nome vira um arquivo, uma tarefa ou um valor do registro.
    if new.name.is_empty() || new.name.len() > 200 || new.name.ends_with('.') || new.name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err("Escreva um nome sem \\ / : * ? \" < > |".to_string());
    }
    Ok(())
}

fn add(new: &New) -> Result<(), String> {
    const TAKEN: &str = "Já existe um item com este nome.";
    let label = if new.everyone { "HKLM" } else { "HKCU" };
    match new.how {
        How::Registry => {
            let path = format!("{CURRENT}\\Run");
            if open_key(label, &path, KEY_WOW64_64KEY).is_some_and(|key| key.value(&new.name).is_some()) {
                return Err(TAKEN.to_string());
            }
            let command = format!("\"{}\" {}", new.program, new.arguments).trim().to_string();
            let kind = if command.contains('%') { REG_EXPAND_SZ } else { REG_SZ };
            let data: Vec<u8> = wide(&command).iter().flat_map(|unit| unit.to_le_bytes()).collect();
            write(&writable(label, &path, KEY_WOW64_64KEY, true)?, &new.name, kind, &data)
        }
        How::Folder => {
            let folder = startup_folder(label, "").ok_or("A pasta Inicializar não foi encontrada.")?;
            let file = format!("{}\\{}.lnk", folder.trim_end_matches('\\'), new.name);
            if std::path::Path::new(&file).exists() {
                return Err(TAKEN.to_string());
            }
            shortcut(&file, &person::expand(&new.program), &new.arguments).map_err(|error| format!("Não foi possível criar o atalho: {}", error.message()))
        }
        How::Task => {
            let folder = std::path::Path::new(&new.program).parent().map_or(String::new(), |folder| folder.to_string_lossy().into_owned());
            crate::elevate::start_task(&new.name, &new.program, &new.arguments, &folder, new.wait, new.raised, new.everyone).map_err(|error| match error.code().0 as u32 {
                0x8007_00B7 => TAKEN.to_string(),
                0x8007_0005 => "Acesso negado: criar uma tarefa que roda no logon pede administrador.".to_string(),
                _ => format!("O Agendador de Tarefas recusou: {}", error.message()),
            })
        }
    }
}

fn shortcut(file: &str, program: &str, arguments: &str) -> windows::core::Result<()> {
    // Só para o COM da thread estar de pé.
    let _com = Links::new();
    let folder = std::path::Path::new(program).parent().map_or(String::new(), |folder| folder.to_string_lossy().into_owned());
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(wide(program).as_ptr()))?;
        link.SetArguments(PCWSTR(wide(arguments).as_ptr()))?;
        link.SetWorkingDirectory(PCWSTR(wide(&folder).as_ptr()))?;
        link.cast::<IPersistFile>()?.Save(PCWSTR(wide(file).as_ptr()), true)
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match ((wparam.0 >> 16 & 0xFFFF) as u32, wparam.0 & 0xFFFF) {
                (0, ID_OK) => accept(hwnd),
                (0, ID_CANCEL) => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                (0, ID_FILE) => {
                    if let Some(path) = crate::openfiles::who::pick_program(hwnd) {
                        let fill = |id: usize, text: &str| {
                            if let Ok(control) = ui::item(hwnd, id) {
                                let _ = unsafe { SetWindowTextW(control, PCWSTR(wide(text).as_ptr())) };
                            }
                        };
                        // O nome só muda se ainda era o do programa anterior.
                        let before = stem(&text_of(hwnd, ID_PROGRAM));
                        let name = text_of(hwnd, ID_NAME);
                        fill(ID_PROGRAM, &path);
                        if name.is_empty() || name == before {
                            fill(ID_NAME, &stem(&path));
                        }
                    }
                }
                (CBN_SELCHANGE, ID_HOW) => sync(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            INSTEAD.set(None);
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
    fn programa_e_argumentos() {
        let there = |path: &str| path == "C:\\A B\\x.exe";
        let parts = |command: &str| split(command, there);
        let expected = |program: &str, arguments: &str| (program.to_string(), arguments.to_string());
        assert_eq!(parts("\"C:\\A B\\x.exe\" /s \"d e\""), expected("C:\\A B\\x.exe", "/s \"d e\""));
        assert_eq!(parts("C:\\A B\\x.exe /s"), expected("C:\\A B\\x.exe", "/s"));
        assert_eq!(parts("C:\\A B\\x.exe"), expected("C:\\A B\\x.exe", ""));
        assert_eq!(parts("nada.exe -a b"), expected("nada.exe", "-a b"));
    }

    #[test]
    fn o_que_nao_serve() {
        let exe = std::env::current_exe().unwrap().display().to_string();
        let new = |program: &str, name: &str| New { program: program.to_string(), arguments: String::new(), name: name.to_string(), everyone: false, how: How::Registry, wait: 0, raised: false };
        assert!(check(&new(&exe, "Bom nome")).is_ok());
        for bad in [new("", "x"), new("C:\\nada\\nada.exe", "x"), new(&exe, ""), new(&exe, "a\\b"), new(&exe, "a|b")] {
            assert!(check(&bad).is_err(), "{} {}", bad.program, bad.name);
        }
    }

    /// Acrescenta de verdade, e tira: só o que o próprio teste criou.
    #[test]
    fn acrescenta_e_tira() {
        let exe = std::env::current_exe().unwrap().display().to_string();
        let name = format!("teste-inicio-{}", std::process::id());
        for how in [How::Registry, How::Folder] {
            let new = New { program: exe.clone(), arguments: "/x y".to_string(), name: name.clone(), everyone: false, how, wait: 0, raised: false };
            if how == How::Folder && startup_folder("HKCU", "").is_none_or(|folder| std::fs::create_dir_all(folder).is_err()) {
                continue;
            }
            add(&new).unwrap();
            assert!(add(&new).is_err(), "o nome já existe");
            let key = if how == How::Registry { format!("HKCU|Run|Run|{name}") } else { format!("HKCU|StartupFolder|pasta|{name}.lnk") };
            let row = super::super::starters().into_iter().find(|row| row.key == key).expect("apareceu na lista");
            assert!(row.cells[super::super::CELL_COMMAND].ends_with("/x y"), "{}", row.cells[super::super::CELL_COMMAND]);
            assert!(delayable(&key, &row.cells) && row.icon.eq_ignore_ascii_case(&exe));
            match how {
                How::Folder => std::fs::remove_file(link_file(&key).unwrap()).unwrap(),
                _ => super::super::delete(&key).unwrap(),
            }
        }
    }
}
