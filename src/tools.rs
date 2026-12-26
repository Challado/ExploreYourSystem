//! Ferramentas do usuário: programas que ele pluga no menu de contexto dos
//! processos (um depurador, um analisador, um script…). Cada uma tem um nome,
//! que aparece no menu, e uma linha de comando em que `%pid%`, `%nome%`,
//! `%arquivo%` e `%pasta%` viram os dados do processo selecionado.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW};
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OPENFILENAMEW};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DefWindowProcW, DestroyWindow, ES_AUTOHSCROLL, GetWindowTextW, IsIconic,
    LB_ADDSTRING, LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, LBN_SELCHANGE, LBS_NOTIFY, MB_ICONWARNING, MB_OK,
    MessageBoxW, SW_RESTORE, SetForegroundWindow, SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WS_BORDER, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP, WS_VSCROLL,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::settings::Store;
use crate::lang::localized;
use crate::ui::{self, Dialog, send, wide};
use crate::with_app;

#[derive(Clone, Default)]
pub struct Tool {
    pub name: String,
    pub command: String,
}

/// O processo sobre o qual a ferramenta roda.
pub struct Subject<'a> {
    pub pid: u32,
    pub name: &'a str,
    pub path: &'a str,
}

/// Lê as ferramentas gravadas (`tools.count`, `tools.N.name`, `tools.N.command`).
pub fn load(store: &Store) -> Vec<Tool> {
    (0..store.number("tools.count", 0).min(64))
        .filter_map(|i| {
            let name = store.get(&format!("tools.{i}.name"))?.trim().to_string();
            let command = store.get(&format!("tools.{i}.command"))?.trim().to_string();
            (!name.is_empty() && !command.is_empty()).then_some(Tool { name, command })
        })
        .collect()
}

fn save(store: &mut Store, tools: &[Tool]) {
    // As sobras de uma lista maior ficam vazias e são ignoradas na leitura.
    let old = store.number("tools.count", 0).min(64) as usize;
    for i in tools.len()..old {
        store.set(&format!("tools.{i}.name"), "");
        store.set(&format!("tools.{i}.command"), "");
    }
    store.set("tools.count", tools.len());
    for (i, tool) in tools.iter().enumerate() {
        store.set(&format!("tools.{i}.name"), &tool.name);
        store.set(&format!("tools.{i}.command"), &tool.command);
    }
    store.save();
}

/// Troca os marcadores do comando pelos dados do processo.
pub fn expand(command: &str, subject: &Subject) -> String {
    let directory = subject.path.rsplit_once('\\').map_or("", |(dir, _)| dir);
    let pid = subject.pid.to_string();
    let mut out = command.to_string();
    for (marker, value) in [
        ("%pid%", pid.as_str()),
        ("%nome%", subject.name),
        ("%name%", subject.name),
        ("%arquivo%", subject.path),
        ("%path%", subject.path),
        ("%pasta%", directory),
        ("%dir%", directory),
    ] {
        // Sem diferenciar maiúsculas: %PID% também vale.
        let mut from = 0;
        while let Some(found) = out[from..].to_lowercase().find(marker) {
            let at = from + found;
            out.replace_range(at..at + marker.len(), value);
            from = at + value.len();
        }
    }
    out
}

/// Roda a ferramenta para o processo dado.
pub fn run(tool: &Tool, subject: &Subject) -> windows::core::Result<()> {
    let mut command_line = wide(&expand(&tool.command, subject));
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut created = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(command_line.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &startup,
            &mut created,
        )?;
        let _ = CloseHandle(created.hThread);
        let _ = CloseHandle(created.hProcess);
    }
    Ok(())
}

// --- A caixa de cadastro ----------------------------------------------------------

/// O que se escolhe numa janela de arquivos, quando se quer um programa.
pub const FILTER: &str = "Programas e scripts\0*.exe;*.cmd;*.bat;*.ps1;*.vbs\0Todos os arquivos\0*.*\0";

const ID_CLOSE: usize = 2;
const ID_LIST: usize = 10;
const ID_NAME: usize = 11;
const ID_COMMAND: usize = 12;
const ID_BROWSE: usize = 13;
const ID_NEW: usize = 14;
const ID_SAVE: usize = 15;
const ID_REMOVE: usize = 16;

thread_local! {
    /// A caixa aberta, se houver (uma só de cada vez).
    static OPEN: Cell<isize> = const { Cell::new(0) };
    /// As ferramentas como estão na caixa.
    static TOOLS: RefCell<Vec<Tool>> = const { RefCell::new(Vec::new()) };
}

/// Abre o cadastro de ferramentas, ou traz para a frente o que já está aberto.
pub fn open(owner: Option<HWND>) {
    let existing = HWND(OPEN.get() as *mut c_void);
    if !existing.is_invalid() {
        unsafe {
            if IsIconic(existing).as_bool() {
                let _ = ShowWindow(existing, SW_RESTORE);
            }
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    let Some(tools) = with_app(|app| load(&app.store)) else { return };
    TOOLS.set(tools);
    let Ok(d) = Dialog::create(w!("ExploreYourSystemTools"), "Ferramentas do menu de processos", wndproc, 540, 348, owner, false) else {
        return;
    };
    OPEN.set(d.hwnd.0 as isize);
    let none = WINDOW_EX_STYLE(0);
    let edit = WS_TABSTOP.0 | ES_AUTOHSCROLL as u32;
    let button = WS_TABSTOP.0 | BS_PUSHBUTTON as u32;

    d.add(w!("STATIC"), "Ferramentas que aparecem no botão direito de um processo:", 0, none, 0, 16, 12, 508, 18);
    d.add(w!("LISTBOX"), "", WS_TABSTOP.0 | WS_VSCROLL.0 | WS_BORDER.0 | LBS_NOTIFY as u32 | WS_GROUP.0, none, ID_LIST, 16, 34, 508, 120);
    d.add(w!("STATIC"), "Nome no menu:", 0, none, 0, 16, 166, 100, 18);
    let name = d.add(w!("EDIT"), "", edit, WS_EX_CLIENTEDGE, ID_NAME, 120, 163, 404, 23);
    d.add(w!("STATIC"), "Comando:", 0, none, 0, 16, 196, 100, 18);
    d.add(w!("EDIT"), "", edit, WS_EX_CLIENTEDGE, ID_COMMAND, 120, 193, 312, 23);
    d.add(w!("BUTTON"), "Procurar…", button, none, ID_BROWSE, 440, 192, 84, 25);
    let note = "No comando, %pid%, %nome%, %arquivo% e %pasta% são trocados pelos dados do processo selecionado. Exemplo: \"C:\\Ferramentas\\procdump.exe\" -ma %pid%. As ferramentas rodam com os mesmos privilégios do Explore your System.";
    d.add(w!("STATIC"), note, 0, none, 0, 16, 228, 508, 52);

    d.add(w!("BUTTON"), "Novo", button | WS_GROUP.0, none, ID_NEW, 16, 306, 84, 26);
    d.add(w!("BUTTON"), "Salvar", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_SAVE, 108, 306, 84, 26);
    d.add(w!("BUTTON"), "Remover", button, none, ID_REMOVE, 200, 306, 84, 26);
    d.add(w!("BUTTON"), "Fechar", button, none, ID_CLOSE, 440, 306, 84, 26);

    fill_list(d.hwnd, None);
    d.show();
    unsafe {
        let _ = SetFocus(Some(name));
    }
}

fn control(dialog: HWND, id: usize) -> HWND {
    crate::ui::item(dialog, id).unwrap_or_default()
}

fn text_of(dialog: HWND, id: usize) -> String {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetWindowTextW(control(dialog, id), &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}

fn set_text(dialog: HWND, id: usize, text: &str) {
    unsafe {
        let _ = SetWindowTextW(control(dialog, id), PCWSTR(wide(text).as_ptr()));
    }
}

/// Refaz a lista e marca um item (ou nenhum).
fn fill_list(dialog: HWND, select: Option<usize>) {
    let list = control(dialog, ID_LIST);
    let names: Vec<String> = TOOLS.with_borrow(|tools| tools.iter().map(|t| format!("{}  —  {}", t.name, t.command)).collect());
    unsafe {
        send(list, LB_RESETCONTENT, 0, 0);
        for name in names {
            send(list, LB_ADDSTRING, 0, wide(&name).as_ptr() as isize);
        }
        send(list, LB_SETCURSEL, select.unwrap_or(usize::MAX), 0);
    }
}

fn selected(dialog: HWND) -> Option<usize> {
    let index = unsafe { send(control(dialog, ID_LIST), LB_GETCURSEL, 0, 0) };
    (index >= 0).then_some(index as usize)
}

fn persist() {
    let tools = TOOLS.with_borrow(|tools| tools.clone());
    with_app(|app| save(&mut app.store, &tools));
}

fn warn(dialog: HWND, text: &str) {
    unsafe {
        MessageBoxW(Some(dialog), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

/// "Procurar…": escolhe um programa e o põe, entre aspas, no comando.
fn browse(dialog: HWND) {
    let mut file = [0u16; 1024];
    let filter = localized(FILTER);
    let mut open = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: dialog,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY,
        ..Default::default()
    };
    if !unsafe { GetOpenFileNameW(&mut open) }.as_bool() {
        return;
    }
    let path = String::from_utf16_lossy(&file[..file.iter().position(|&c| c == 0).unwrap_or(0)]);
    set_text(dialog, ID_COMMAND, &format!("\"{path}\" %pid%"));
    if text_of(dialog, ID_NAME).is_empty() {
        let stem = path.rsplit('\\').next().unwrap_or("").rsplit_once('.').map_or("", |(stem, _)| stem);
        set_text(dialog, ID_NAME, stem);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let (id, code) = (wparam.0 & 0xFFFF, (wparam.0 >> 16) as u32);
            match id {
                ID_LIST if code == LBN_SELCHANGE => {
                    if let Some(tool) = selected(hwnd).and_then(|i| TOOLS.with_borrow(|tools| tools.get(i).cloned())) {
                        set_text(hwnd, ID_NAME, &tool.name);
                        set_text(hwnd, ID_COMMAND, &tool.command);
                    }
                }
                ID_NEW => {
                    fill_list(hwnd, None);
                    set_text(hwnd, ID_NAME, "");
                    set_text(hwnd, ID_COMMAND, "");
                    unsafe {
                        let _ = SetFocus(Some(control(hwnd, ID_NAME)));
                    }
                }
                ID_SAVE => {
                    let tool = Tool { name: text_of(hwnd, ID_NAME), command: text_of(hwnd, ID_COMMAND) };
                    if tool.name.is_empty() || tool.command.is_empty() {
                        warn(hwnd, "Preencha o nome que aparece no menu e o comando a executar.");
                        return LRESULT(0);
                    }
                    let index = TOOLS.with_borrow_mut(|tools| match selected(hwnd).filter(|i| *i < tools.len()) {
                        Some(i) => {
                            tools[i] = tool;
                            Some(i)
                        }
                        None if tools.len() >= 32 => None,
                        None => {
                            tools.push(tool);
                            Some(tools.len() - 1)
                        }
                    });
                    match index {
                        Some(index) => {
                            persist();
                            fill_list(hwnd, Some(index));
                        }
                        None => warn(hwnd, "O menu comporta até 32 ferramentas."),
                    }
                }
                ID_REMOVE => {
                    if let Some(index) = selected(hwnd) {
                        TOOLS.with_borrow_mut(|tools| {
                            if index < tools.len() {
                                tools.remove(index);
                            }
                        });
                        persist();
                        fill_list(hwnd, None);
                        set_text(hwnd, ID_NAME, "");
                        set_text(hwnd, ID_COMMAND, "");
                    }
                }
                ID_BROWSE => browse(hwnd),
                ID_CLOSE => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            OPEN.set(0);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
