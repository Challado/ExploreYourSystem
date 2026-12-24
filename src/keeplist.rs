//! Caixa "Escolhas permanentes": tudo o que o usuário mandou valer sempre para
//! um programa (`keep`), aberto ou não, para ver e tirar.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::{
    LIST_VIEW_ITEM_STATE_FLAGS, LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_STATE, LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED, LVITEMW, LVM_DELETEITEM,
    LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE, LVM_SETITEMTEXTW, LVN_COLUMNCLICK, LVN_ITEMCHANGED, LVN_KEYDOWN, LVNI_SELECTED,
    LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS, NMHDR, NMLISTVIEW, NMLVKEYDOWN, WC_LISTVIEWW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus, VK_DELETE};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DefWindowProcW, DestroyWindow, SetForegroundWindow, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_NOTIFY, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP,
};
use windows::core::{PWSTR, w};

use crate::keep::{self, Rule};
use crate::lang::localized;
use crate::ui::{self, Dialog, send};
use crate::with_app;

const ID_CLOSE: usize = 2;
const ID_LIST: usize = 10;
const ID_REMOVE: usize = 11;
const ID_NOTE: usize = 12;

const WIDTH: i32 = 700;
const HEIGHT: i32 = 380;

/// Título, largura e se é de números.
const COLUMNS: [(&str, i32, bool); 4] = [("Programa", 150, false), ("Ajuste", 190, false), ("Valor", 210, false), ("Abertos agora", 96, true)];

/// Onde ficam gravadas as larguras e a ordenação.
const KEY: &str = "keeplist";

const NOTE: &str = "Valem toda vez que o programa abre. Ao remover, as cópias já abertas ficam como estão.";
const EMPTY: &str = "Nenhuma ainda. No botão direito de um processo, marque \"Permanente\" no submenu do ajuste.";

/// Uma linha: a escolha e o que se mostra dela.
#[derive(Clone, PartialEq)]
struct Row {
    rule: Rule,
    cells: [String; COLUMNS.len()],
    open: usize,
}

thread_local! {
    /// A caixa aberta, se houver (uma só de cada vez).
    static OPEN: Cell<isize> = const { Cell::new(0) };
    /// As linhas como estão na lista; `None` antes da primeira vez.
    static ROWS: RefCell<Option<Vec<Row>>> = const { RefCell::new(None) };
}

pub fn is_open() -> bool {
    OPEN.get() != 0
}

/// Abre a lista, ou traz para a frente a que já está aberta.
pub fn open(owner: HWND) {
    if is_open() {
        unsafe {
            let _ = SetForegroundWindow(HWND(OPEN.get() as *mut c_void));
        }
        return;
    }
    let Ok(d) = Dialog::create(w!("ExploreYourSystemKeepList"), "Escolhas permanentes", wndproc, WIDTH, HEIGHT, Some(owner), false) else { return };
    let none = WINDOW_EX_STYLE(0);
    let style = WS_TABSTOP.0 | WS_GROUP.0 | LVS_REPORT | LVS_SHOWSELALWAYS;
    let list = d.add(WC_LISTVIEWW, "", style, WS_EX_CLIENTEDGE, ID_LIST, 12, 12, WIDTH - 24, HEIGHT - 116);
    unsafe {
        send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize);
        for (i, (title, width, right)) in COLUMNS.iter().enumerate() {
            let mut text = localized(title);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                fmt: if *right { LVCFMT_RIGHT } else { LVCFMT_LEFT },
                cx: ui::column_width(title, *width, d.dpi).max(d.px(*width)),
                pszText: PWSTR(text.as_mut_ptr()),
                ..Default::default()
            };
            send(list, LVM_INSERTCOLUMNW, i, &column as *const _ as isize);
        }
    }
    ui::restore_widths(list, KEY);
    ui::sort_arrow(list, 0..COLUMNS.len(), ui::load_sort(KEY, COLUMNS.len()));
    d.add(w!("STATIC"), NOTE, 0, none, ID_NOTE, 12, HEIGHT - 96, WIDTH - 24, 48);
    let y = HEIGHT - 38;
    d.add(w!("BUTTON"), "Remover", WS_TABSTOP.0 | WS_GROUP.0 | BS_PUSHBUTTON as u32, none, ID_REMOVE, 12, y, 96, 26);
    d.add(w!("BUTTON"), "Fechar", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_CLOSE, WIDTH - 12 - 96, y, 96, 26);
    ROWS.set(None);
    OPEN.set(d.hwnd.0 as isize);
    refresh();
    d.show();
    unsafe {
        let _ = SetFocus(Some(list));
    }
}

/// As escolhas de agora, na ordem pedida.
fn rows() -> Vec<Row> {
    // Todas as máquinas têm o próprio programa aberto: dele sai o que há de processadores.
    let system = crate::process::affinity(std::process::id()).map_or(0, |(_, system)| system);
    let rules = keep::all();
    let mut rows: Vec<Row> = with_app(|app| {
        rules
            .into_iter()
            .map(|rule| {
                let mut running = app.metrics.procs.values().filter(|p| p.ended.is_none() && p.name.to_lowercase() == rule.name).peekable();
                // O nome é gravado em minúsculas; aberto, sai como é.
                let name = running.peek().map_or(rule.name.clone(), |p| p.name.clone());
                let open = running.count();
                let shown = if open == 0 { String::new() } else { open.to_string() };
                Row { cells: [name, rule.setting.title().to_string(), rule.text(system), shown], open, rule }
            })
            .collect()
    })
    .unwrap_or_default();
    if let Some((column, descending)) = ui::load_sort(KEY, COLUMNS.len()) {
        rows.sort_by(|a, b| {
            let order = if column == 3 { a.open.cmp(&b.open) } else { crate::lang::tr(&a.cells[column]).to_lowercase().cmp(&crate::lang::tr(&b.cells[column]).to_lowercase()) };
            if descending { order.reverse() } else { order }
        });
    }
    rows
}

fn selected(list: HWND) -> Vec<Rule> {
    let mut at = usize::MAX;
    let mut chosen = Vec::new();
    ROWS.with_borrow(|rows| {
        while let Ok(row) = usize::try_from(unsafe { send(list, LVM_GETNEXTITEM, at, LVNI_SELECTED as isize) }) {
            chosen.extend(rows.iter().flatten().nth(row).map(|row| row.rule.clone()));
            at = row;
        }
    });
    chosen
}

/// Põe a lista em dia com as escolhas e com o que está aberto agora.
pub fn refresh() {
    let dialog = HWND(OPEN.get() as *mut c_void);
    let Ok(list) = ui::item(dialog, ID_LIST) else { return };
    // Chamada também do meio de uma mudança: as larguras só se gravam no fim.
    let new = rows();
    if ROWS.with_borrow(|rows| rows.as_ref() == Some(&new)) {
        return;
    }
    let marked = selected(list);
    let old = ROWS.replace(Some(new.clone())).unwrap_or_default();
    ui::set_text(dialog, ID_NOTE, if new.is_empty() { EMPTY } else { NOTE });
    let set = |row: usize, column: usize, text: &str, message: u32| {
        // O nome do programa é do Windows, não nosso: não se traduz.
        let mut text = if column == 0 { ui::wide(text) } else { localized(text) };
        let item = LVITEMW { mask: LVIF_TEXT, iItem: row as i32, iSubItem: column as i32, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
        unsafe { send(list, message, row, &item as *const _ as isize) };
    };
    for row in (new.len()..old.len()).rev() {
        unsafe { send(list, LVM_DELETEITEM, row, 0) };
    }
    let both = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
    for (at, row) in new.iter().enumerate() {
        let before = old.get(at);
        for (column, text) in row.cells.iter().enumerate() {
            if before.is_none_or(|before| before.cells[column] != *text) {
                set(at, column, text, if column == 0 && before.is_none() { LVM_INSERTITEMW } else { LVM_SETITEMTEXTW });
            }
        }
        // A seleção acompanha a escolha, não a linha.
        let same = |rule: &Rule| rule.name == row.rule.name && rule.setting == row.rule.setting;
        let state = if marked.iter().any(same) { LVIS_SELECTED } else { Default::default() };
        let item = LVITEMW { mask: LVIF_STATE, state, stateMask: if state == LVIS_SELECTED { LVIS_SELECTED } else { both }, ..Default::default() };
        unsafe { send(list, LVM_SETITEMSTATE, at, &item as *const _ as isize) };
    }
    update_button(dialog, list);
}

/// "Remover" só com algo selecionado.
fn update_button(dialog: HWND, list: HWND) {
    let Ok(button) = ui::item(dialog, ID_REMOVE) else { return };
    let on = unsafe { send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize) } >= 0;
    unsafe {
        // Um botão cinza com o foco deixaria o teclado sem resposta.
        if !on && GetFocus() == button {
            let _ = SetFocus(Some(list));
        }
        let _ = EnableWindow(button, on);
    }
}

fn remove(dialog: HWND) {
    if let Ok(list) = ui::item(dialog, ID_LIST) {
        selected(list).iter().for_each(keep::remove);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_REMOVE => remove(hwnd),
                ID_CLOSE => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                _ => {}
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa com
            // NMHDR; o código diz qual é o resto dela.
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            match header.code {
                _ if header.idFrom != ID_LIST => {}
                LVN_ITEMCHANGED => update_button(hwnd, header.hwndFrom),
                LVN_KEYDOWN if unsafe { &*(lparam.0 as *const NMLVKEYDOWN) }.wVKey == VK_DELETE.0 => remove(hwnd),
                LVN_COLUMNCLICK => {
                    let column = unsafe { &*(lparam.0 as *const NMLISTVIEW) }.iSubItem.clamp(0, COLUMNS.len() as i32 - 1) as usize;
                    let sort = ui::next_sort(ui::load_sort(KEY, COLUMNS.len()), column, COLUMNS[column].2);
                    ui::save_sort(KEY, sort);
                    ui::sort_arrow(header.hwndFrom, 0..COLUMNS.len(), sort);
                    refresh();
                }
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
            if let Ok(list) = ui::item(hwnd, ID_LIST) {
                ui::remember_widths(list, KEY, COLUMNS.len());
            }
            ui::forget(hwnd);
            OPEN.set(0);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colunas_e_ajustes_tem_traducao() {
        let catalog = include_str!("../idiomas/en.po");
        let settings = [keep::Setting::Priority, keep::Setting::Affinity].into_iter().chain([keep::Mode::Io, keep::Mode::Memory, keep::Mode::Eco, keep::Mode::Boost].map(keep::Setting::Mode));
        let levels = keep::IO_LEVELS.iter().chain(&keep::MEMORY_LEVELS).map(|(name, _)| *name);
        for text in COLUMNS.iter().map(|column| column.0).chain(settings.map(keep::Setting::title)).chain(levels) {
            assert!(catalog.contains(&format!("msgid \"{text}\"\n")), "{text}");
        }
    }
}
