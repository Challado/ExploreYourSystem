//! Caixa "Escolhas permanentes": tudo o que o usuário mandou valer sempre para
//! um programa (`keep`), aberto ou não, para ver, trocar o valor e tirar.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Controls::{
    LIST_VIEW_ITEM_STATE_FLAGS, LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_STATE, LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED, LVITEMW, LVM_DELETEITEM,
    LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE, LVM_SETITEMTEXTW, LVN_COLUMNCLICK, LVN_ITEMCHANGED, LVN_KEYDOWN, LVNI_SELECTED, NM_CLICK, NM_CUSTOMDRAW,
    LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS, NMHDR, NMLISTVIEW, NMLVKEYDOWN, NM_DBLCLK, WC_LISTVIEWW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus, VK_DELETE};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreatePopupMenu, DefWindowProcW, DestroyMenu, DestroyWindow, GetCursorPos, GetWindowRect, MENU_ITEM_FLAGS, MF_CHECKED, MF_MENUBARBREAK, MF_SEPARATOR,
    MF_STRING, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_NOTIFY, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::branch::{self, Line};
use crate::keep::{self, Rule};
use crate::lang::localized;
use crate::ui::{self, Dialog, send};
use crate::with_app;

const ID_CLOSE: usize = 2;
const ID_LIST: usize = 10;
const ID_REMOVE: usize = 11;
const ID_NOTE: usize = 12;
/// O botão que abre o menu dos valores.
const ID_VALUE: usize = 13;
const ID_AFFINITY: usize = 14;
/// Mais a posição em `keep::values`.
const ID_LEVEL: usize = 20;
/// Mais o número do processador; o último é "Todos".
const ID_CPU: usize = 100;
const ID_ALL_CPUS: usize = 200;

const WIDTH: i32 = 740;
const HEIGHT: i32 = 380;

/// Título, largura e se é de números.
const COLUMNS: [(&str, i32, bool); 4] = [("Programa", 140, false), ("Ajuste", 272, false), ("Valor", 184, false), ("Abertos agora", 96, true)];

/// Onde ficam gravadas as larguras e a ordenação.
const KEY: &str = "keeplist";

const NOTE: &str = "Valem toda vez que o programa abre. Trocar o valor muda também as cópias já abertas; remover, não.";
const EMPTY: &str = "Nenhuma ainda. No botão direito de um processo, marque \"Permanente\" no submenu do ajuste.";

/// Uma escolha e o que se mostra dela.
#[derive(Clone, PartialEq)]
struct Row {
    rule: Rule,
    cells: [String; COLUMNS.len()],
    open: usize,
}

/// Uma linha da lista: uma escolha, ou o nó de um programa com várias.
#[derive(Clone, PartialEq)]
struct Shown {
    /// O programa, quando é um nó, e se ele está aberto.
    head: Option<(String, bool)>,
    /// As escolhas da linha: a de um nó são todas as do programa.
    rules: Vec<Rule>,
    cells: [String; COLUMNS.len()],
}

thread_local! {
    /// A caixa aberta, se houver (uma só de cada vez).
    static OPEN: Cell<isize> = const { Cell::new(0) };
    /// As linhas como estão na lista; `None` antes da primeira vez.
    static ROWS: RefCell<Option<Vec<Shown>>> = const { RefCell::new(None) };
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
    d.add(w!("BUTTON"), "Trocar valor ▾", WS_TABSTOP.0 | WS_GROUP.0 | BS_PUSHBUTTON as u32, none, ID_VALUE, 12, y, 126, 26);
    d.add(w!("BUTTON"), "Remover", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_REMOVE, 144, y, 96, 26);
    d.add(w!("BUTTON"), "Fechar", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_CLOSE, WIDTH - 12 - 96, y, 96, 26);
    ROWS.set(None);
    OPEN.set(d.hwnd.0 as isize);
    refresh();
    d.show();
    unsafe {
        let _ = SetFocus(Some(list));
    }
}

/// Os processadores que a máquina tem, vistos pelo próprio programa.
fn cpus() -> usize {
    crate::process::affinity(std::process::id()).map_or(0, |(_, system)| system)
}

/// As escolhas de agora, na ordem pedida.
fn rows() -> Vec<Shown> {
    let system = cpus();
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
    let all = rows.clone();
    let of = |name: &str| -> Vec<&Row> { all.iter().filter(|row| row.rule.name == name).collect() };
    branch::arrange(rows, |row| row.rule.name.clone(), &branch::closed(KEY))
        .into_iter()
        .map(|line| match line {
            Line::Head { id, count, open } => {
                let mut cells: [String; COLUMNS.len()] = Default::default();
                cells[0] = format!("{} ({count})", of(&id).first().map_or(&id, |row| &row.cells[0]));
                Shown { rules: of(&id).into_iter().map(|row| row.rule.clone()).collect(), head: Some((id, open)), cells }
            }
            Line::Item { item: mut row, inside } => {
                if inside {
                    row.cells[0].insert_str(0, branch::INDENT);
                }
                Shown { head: None, rules: vec![row.rule], cells: row.cells }
            }
        })
        .collect()
}

/// É a mesma escolha, ainda que o valor tenha mudado?
fn same(a: &Rule, b: &Rule) -> bool {
    a.name == b.name && a.setting == b.setting
}

/// As linhas marcadas, cada uma pelo que ela é: um nó ou uma escolha.
fn marked(list: HWND) -> Vec<Shown> {
    let mut at = usize::MAX;
    let mut found = Vec::new();
    ROWS.with_borrow(|rows| {
        while let Ok(row) = usize::try_from(unsafe { send(list, LVM_GETNEXTITEM, at, LVNI_SELECTED as isize) }) {
            found.extend(rows.iter().flatten().nth(row).cloned());
            at = row;
        }
    });
    found
}

/// As escolhas das linhas marcadas.
fn selected(list: HWND) -> Vec<Rule> {
    let mut at = usize::MAX;
    let mut chosen: Vec<Rule> = Vec::new();
    ROWS.with_borrow(|rows| {
        while let Ok(row) = usize::try_from(unsafe { send(list, LVM_GETNEXTITEM, at, LVNI_SELECTED as isize) }) {
            // Um nó vale por todas as dele, que podem estar escolhidas também.
            for rule in rows.iter().flatten().nth(row).iter().flat_map(|row| &row.rules) {
                if !chosen.iter().any(|known| same(known, rule)) {
                    chosen.push(rule.clone());
                }
            }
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
    let marked = marked(list);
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
        let was = |line: &Shown| match (&line.head, &row.head) {
            (Some((a, _)), Some((b, _))) => a == b,
            (None, None) => line.rules.iter().zip(&row.rules).all(|(a, b)| same(a, b)),
            _ => false,
        };
        let state = if marked.iter().any(was) { LVIS_SELECTED } else { Default::default() };
        let item = LVITEMW { mask: LVIF_STATE, state, stateMask: if state == LVIS_SELECTED { LVIS_SELECTED } else { both }, ..Default::default() };
        unsafe { send(list, LVM_SETITEMSTATE, at, &item as *const _ as isize) };
    }
    unsafe {
        // A seta de um nó não é texto: abrir ou recolher pede a pintura.
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(list), None, false);
    }
    update_buttons(dialog, list);
}

/// O ajuste das linhas selecionadas, se é o mesmo em todas: só assim os valores
/// servem a todas.
fn common_setting(rules: &[Rule]) -> Option<keep::Setting> {
    let setting = rules.first()?.setting;
    rules.iter().all(|rule| rule.setting == setting).then_some(setting)
}

/// "Remover" só com algo selecionado; "Trocar valor", com linhas de um ajuste só.
fn update_buttons(dialog: HWND, list: HWND) {
    let rules = selected(list);
    for (id, on) in [(ID_REMOVE, !rules.is_empty()), (ID_VALUE, common_setting(&rules).is_some())] {
        let Ok(button) = ui::item(dialog, id) else { continue };
        unsafe {
            // Um botão cinza com o foco deixaria o teclado sem resposta.
            if !on && GetFocus() == button {
                let _ = SetFocus(Some(list));
            }
            let _ = EnableWindow(button, on);
        }
    }
}

/// O menu dos valores do que está selecionado e, com `full`, "Remover".
fn menu(dialog: HWND, at: POINT, full: bool) {
    let Ok(list) = ui::item(dialog, ID_LIST) else { return };
    let rules = selected(list);
    let setting = common_setting(&rules);
    if rules.is_empty() || (setting.is_none() && !full) {
        return;
    }
    let system = cpus();
    // Marcado o que já vale em todas as linhas.
    let all_have = |value: usize| rules.iter().all(|rule| rule.value == value);
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, on: bool, extra: MENU_ITEM_FLAGS| {
            let _ = AppendMenuW(menu, if on { MF_STRING | MF_CHECKED } else { MF_STRING } | extra, id, PCWSTR(localized(text).as_ptr()));
        };
        let plain = MENU_ITEM_FLAGS(0);
        if setting == Some(keep::Setting::Affinity) {
            add(ID_AFFINITY, "Escolher os processadores…", false, plain);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            add(ID_ALL_CPUS, "Todos", rules.iter().all(|rule| rule.value & system == system), plain);
            for (i, cpu) in (0..usize::BITS as usize).filter(|cpu| system >> cpu & 1 == 1).enumerate() {
                // Em colunas de 16, como no menu do processo.
                add(ID_CPU + cpu, &format!("Só a CPU {cpu}"), all_have(1 << cpu), if (i + 1) % 16 == 0 { MF_MENUBARBREAK } else { plain });
            }
        } else if let Some(setting) = setting {
            for (i, (name, value)) in keep::values(setting).into_iter().enumerate() {
                add(ID_LEVEL + i, name, all_have(value), plain);
            }
        }
        if full {
            if setting.is_some() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            }
            add(ID_REMOVE, "Remover", false, plain);
        }
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, dialog, None).0 as usize;
        let _ = DestroyMenu(menu);
        chosen
    };
    let change = |value: usize| rules.iter().for_each(|rule| keep::set_value(rule, value));
    match chosen {
        0 => {}
        ID_REMOVE => rules.iter().for_each(keep::remove),
        ID_AFFINITY => crate::affinity::open_kept(dialog, rules),
        ID_ALL_CPUS => change(system),
        cpu if cpu >= ID_CPU => change(1 << (cpu - ID_CPU)),
        level => {
            if let Some((_, value)) = setting.and_then(|setting| keep::values(setting).into_iter().nth(level - ID_LEVEL)) {
                change(value);
            }
        }
    }
}

/// Onde está o cursor, para o menu sair dali.
fn cursor() -> POINT {
    let mut at = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut at);
    }
    at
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
                ID_VALUE => {
                    // O menu sai logo abaixo do botão.
                    let mut rect = RECT::default();
                    if let Ok(button) = ui::item(hwnd, ID_VALUE) {
                        unsafe {
                            let _ = GetWindowRect(button, &mut rect);
                        }
                    }
                    menu(hwnd, POINT { x: rect.left, y: rect.bottom }, false);
                }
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
                LVN_ITEMCHANGED => update_buttons(hwnd, header.hwndFrom),
                LVN_KEYDOWN if unsafe { &*(lparam.0 as *const NMLVKEYDOWN) }.wVKey == VK_DELETE.0 => remove(hwnd),
                NM_CUSTOMDRAW => {
                    let head = |row: usize| ROWS.with_borrow(|rows| rows.iter().flatten().nth(row).and_then(|row| Some((row.cells[0].clone(), row.head.as_ref()?.1))));
                    return unsafe { branch::draw(header, lparam, head) };
                }
                NM_CLICK | NM_DBLCLK | LVN_KEYDOWN => {
                    let asked = unsafe { branch::asked(header, lparam) };
                    let head = asked.and_then(|(row, want)| ROWS.with_borrow(|rows| rows.iter().flatten().nth(row)?.head.clone()).map(|(id, open)| (id, open, want)));
                    if let Some((id, open, want)) = head {
                        if branch::toggle(KEY, &id, open, want) {
                            refresh();
                        }
                    } else if header.code == NM_DBLCLK {
                        menu(hwnd, cursor(), false);
                    }
                }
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
        WM_CONTEXTMENU if ui::item(hwnd, ID_LIST).is_ok_and(|list| list.0 as usize == wparam.0) => {
            // Pelo teclado (Shift+F10) a posição vem como −1: usa a do cursor.
            let at = if lparam.0 == -1 { cursor() } else { POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: (lparam.0 >> 16 & 0xFFFF) as i16 as i32 } };
            menu(hwnd, at, true);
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
        let settings = [keep::Setting::Priority, keep::Setting::Affinity].into_iter().chain([keep::Mode::Io, keep::Mode::Memory, keep::Mode::Gpu, keep::Mode::Eco, keep::Mode::Boost].into_iter().chain(keep::ALERTS).map(keep::Setting::Mode));
        let levels = keep::IO_LEVELS.iter().chain(&keep::MEMORY_LEVELS).chain(&keep::BUSY_LEVELS).chain(&keep::HEAVY_LEVELS).map(|(name, _)| *name);
        for text in COLUMNS.iter().map(|column| column.0).chain(settings.map(keep::Setting::title)).chain(levels) {
            assert!(catalog.lines().any(|line| line == format!("msgid \"{text}\"")), "{text}");
        }
    }
}
