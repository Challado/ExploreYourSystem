//! A folha: uma lista de linhas agrupadas por assunto, lida numa thread própria e mostrada
//! sem piscar. É ela que enche as abas de "Detalhes do processo" e as fichas que se pedem
//! por menu (a pilha de uma thread, a cadeia de espera).
//!
//! Quem a usa dá as colunas e uma função que lê as linhas; ordenar, recolher os nós,
//! guardar as larguras e copiar são daqui.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, COLOR_WINDOWTEXT, DT_NOPREFIX, DT_WORDBREAK, DrawTextW, FillRect, GetSysColor, GetSysColorBrush, InvalidateRect, SetBkMode, SetTextColor, TRANSPARENT};
use windows::Win32::UI::Controls::{
    CDDS_ITEMPREPAINT, CDDS_PREPAINT, CDRF_DODEFAULT, CDRF_NOTIFYITEMDRAW, CDRF_SKIPDEFAULT, LVM_GETITEMRECT, NMLVCUSTOMDRAW,
    LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_TEXT, LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_SETEXTENDEDLISTVIEWSTYLE,
    LVM_SETITEMCOUNT, LVN_COLUMNCLICK, LVN_GETDISPINFOW, LVNI_SELECTED, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_OWNERDATA, LVS_REPORT, LVS_SHOWSELALWAYS,
    LVS_SINGLESEL, LVSICF_NOINVALIDATEALL, LVSICF_NOSCROLL, NM_CUSTOMDRAW, NM_RCLICK, NMHDR, NMLISTVIEW, NMLVDISPINFOW, SetWindowTheme, WC_LISTVIEWW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreatePopupMenu, DefWindowProcW, DestroyMenu, DestroyWindow, GetClientRect, GetCursorPos, IsWindowVisible, KillTimer, MF_GRAYED,
    MF_STRING, SetForegroundWindow, SetTimer, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_NOTIFY, WM_TIMER,
    WS_BORDER, WS_TABSTOP,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::branch::{self, Line};
use crate::lang::localized;
use crate::order::Key;
use crate::ui::{self, Dialog, send};

/// O texto de uma coluna de uma linha.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Cell {
    pub text: String,
    /// Veio do Windows ou de um programa: não se traduz.
    raw: bool,
    /// Por onde se ordena, quando não é pelo texto.
    order: Option<f64>,
}

/// Um texto nosso, em português.
pub fn ours(text: impl Into<String>) -> Cell {
    Cell { text: text.into(), raw: false, order: None }
}

/// Um nome ou caminho, como veio.
pub fn raw(text: impl Into<String>) -> Cell {
    Cell { text: text.into(), raw: true, order: None }
}

/// Um número ou data, com o texto dele e o valor por que se ordena.
pub fn value(text: impl Into<String>, order: f64) -> Cell {
    Cell { text: text.into(), raw: false, order: Some(order) }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Row {
    /// O nó em que a linha fica.
    pub group: String,
    pub cells: Vec<Cell>,
}

pub fn row(group: &str, cells: impl IntoIterator<Item = Cell>) -> Row {
    Row { group: group.to_string(), cells: cells.into_iter().collect() }
}

/// O que uma leitura trouxe.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Page {
    pub rows: Vec<Row>,
    /// Falta algo que ainda está chegando (as assinaturas): vale ler de novo logo.
    pub pending: bool,
}

impl Page {
    /// Uma linha só, com o motivo de não haver nada a mostrar.
    pub fn notice(text: impl Into<String>) -> Self {
        Self { rows: vec![row("", [ours(text)])], pending: false }
    }
}

pub type Read = Arc<dyn Fn() -> Page + Send + Sync>;

/// Como uma folha é: onde grava as escolhas, as colunas (título, largura, de números) e de
/// quantos em quantos segundos relê (0 = só quando se abre).
pub struct Shape {
    pub key: &'static str,
    pub columns: &'static [(&'static str, i32, bool)],
    pub every: u32,
    /// Os nós são pastas: não se traduzem.
    pub folders: bool,
}

struct Sheet {
    shape: &'static Shape,
    read: Read,
    page: Page,
    lines: Vec<Line<Row>>,
    /// A leitura em andamento deixa o resultado aqui.
    arriving: Option<Arc<Mutex<Option<Page>>>>,
    /// Segundos desde a última leitura; `None` = nunca leu.
    age: Option<u32>,
}

thread_local! {
    static SHEETS: RefCell<HashMap<isize, Sheet>> = RefCell::new(HashMap::new());
}

/// O aviso de uma folha que não tem dados, só o que dizer.
fn notice_text(sheet: &Sheet) -> Option<Vec<u16>> {
    let [row] = sheet.page.rows.as_slice() else { return None };
    let [cell] = row.cells.as_slice() else { return None };
    Some(localized(&cell.text))
}

/// Escreve o aviso pela largura toda da lista, em quantas linhas forem precisas: na primeira
/// coluna ele ficaria cortado.
unsafe fn across(draw: &NMLVCUSTOMDRAW, mut text: Vec<u16>) -> LRESULT {
    let list = draw.nmcd.hdr.hwndFrom;
    match draw.nmcd.dwDrawStage {
        CDDS_PREPAINT => return LRESULT(CDRF_NOTIFYITEMDRAW as isize),
        CDDS_ITEMPREPAINT => {}
        _ => return LRESULT(CDRF_DODEFAULT as isize),
    }
    unsafe {
        let (mut rect, mut first) = (RECT::default(), RECT::default()); // left = LVIR_BOUNDS
        let _ = GetClientRect(list, &mut rect);
        send(list, LVM_GETITEMRECT, draw.nmcd.dwItemSpec, &mut first as *mut _ as isize);
        let edge = (first.bottom - first.top) / 3;
        rect = RECT { left: edge, top: first.top + edge / 2, right: rect.right - edge, bottom: rect.bottom };
        // O aviso anterior pode ainda estar ali.
        FillRect(draw.nmcd.hdc, &rect, GetSysColorBrush(COLOR_WINDOW));
        SetBkMode(draw.nmcd.hdc, TRANSPARENT);
        SetTextColor(draw.nmcd.hdc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
        text.pop();
        DrawTextW(draw.nmcd.hdc, &mut text, &mut rect, DT_WORDBREAK | DT_NOPREFIX);
    }
    LRESULT(CDRF_SKIPDEFAULT as isize)
}

/// O relógio que espera a leitura chegar.
const TIMER: usize = 71;

/// Cria a lista dentro de um diálogo, ainda sem ler nada.
#[allow(clippy::too_many_arguments)]
pub fn add(d: &Dialog, id: usize, x: i32, y: i32, width: i32, height: i32, shape: &'static Shape, read: Read) -> HWND {
    let style = WS_TABSTOP.0 | WS_BORDER.0 | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_OWNERDATA;
    let list = d.add(WC_LISTVIEWW, "", style, WINDOW_EX_STYLE(0), id, x, y, width, height);
    unsafe {
        send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize);
        let _ = SetWindowTheme(list, w!("Explorer"), None);
        for (i, (title, dips, right)) in shape.columns.iter().enumerate() {
            let mut text = localized(title);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                // A primeira coluna de uma ListView é sempre alinhada à esquerda.
                fmt: if *right && i > 0 { LVCFMT_RIGHT } else { LVCFMT_LEFT },
                cx: ui::column_width(title, *dips, d.dpi).max(d.px(*dips)),
                pszText: PWSTR(text.as_mut_ptr()),
                ..Default::default()
            };
            send(list, LVM_INSERTCOLUMNW, i, &column as *const _ as isize);
        }
    }
    ui::restore_widths(list, shape.key);
    ui::sort_arrow(list, 0..shape.columns.len(), ui::load_sort(shape.key, shape.columns.len()));
    let sheet = Sheet { shape, read, page: Page::default(), lines: Vec::new(), arriving: None, age: None };
    SHEETS.with_borrow_mut(|sheets| sheets.insert(list.0 as isize, sheet));
    list
}

/// Lê agora (a folha apareceu, ou pediram).
pub fn load(list: HWND) {
    let first = SHEETS.with_borrow_mut(|sheets| {
        let sheet = sheets.get_mut(&(list.0 as isize))?;
        if sheet.arriving.is_some() {
            return None;
        }
        let (slot, read) = (Arc::new(Mutex::new(None)), sheet.read.clone());
        let theirs = slot.clone();
        let started = std::thread::Builder::new().spawn(move || {
            let page = read();
            if let Ok(mut slot) = theirs.lock() {
                *slot = Some(page);
            }
        });
        if started.is_ok() {
            sheet.arriving = Some(slot);
        }
        let first = sheet.age.is_none();
        sheet.age = Some(0);
        if first {
            sheet.page = Page::notice(crate::signature::WAITING);
        }
        Some(first)
    });
    if first == Some(true) {
        show(list);
    }
    if first.is_some() {
        unsafe { SetTimer(Some(list), TIMER, 60, Some(arrived)) };
    }
}

/// Um segundo se passou: relê a folha que envelheceu, se está à vista.
pub fn tick(list: HWND) {
    if !unsafe { IsWindowVisible(list) }.as_bool() {
        return;
    }
    let due = SHEETS.with_borrow_mut(|sheets| {
        let sheet = sheets.get_mut(&(list.0 as isize))?;
        let age = sheet.age.as_mut()?;
        *age += 1;
        let every = if sheet.page.pending { 2 } else { sheet.shape.every };
        Some(every > 0 && *age >= every)
    });
    if due == Some(true) {
        load(list);
    }
    if let Some((key, columns)) = SHEETS.with_borrow(|sheets| sheets.get(&(list.0 as isize)).map(|s| (s.shape.key, s.shape.columns.len()))) {
        ui::remember_widths(list, key, columns);
    }
}

extern "system" fn arrived(list: HWND, _: u32, _: usize, _: u32) {
    let done = SHEETS.with_borrow_mut(|sheets| {
        // A folha já foi embora: não há mais o que esperar.
        let Some(sheet) = sheets.get_mut(&(list.0 as isize)) else { return Some(false) };
        let Some(slot) = &sheet.arriving else { return Some(false) };
        // Se a leitura quebrou no meio, a trava vem envenenada: fica o que havia.
        let page = match slot.try_lock() {
            Ok(mut slot) => slot.take()?,
            Err(std::sync::TryLockError::WouldBlock) => return None,
            Err(_) => sheet.page.clone(),
        };
        sheet.arriving = None;
        let changed = page != sheet.page;
        sheet.page = page;
        Some(changed)
    });
    let Some(changed) = done else { return };
    unsafe {
        let _ = KillTimer(Some(list), TIMER);
    }
    if changed {
        show(list);
    }
}

/// O que identifica uma linha entre uma leitura e outra.
fn name(line: &Line<Row>) -> (String, String) {
    match line {
        Line::Head { id, .. } => (id.clone(), String::new()),
        Line::Item { item, .. } => (item.group.clone(), item.cells.iter().take(2).map(|cell| cell.text.as_str()).collect::<Vec<_>>().join("\t")),
    }
}

/// Rearruma as linhas (ordem, nós recolhidos) e as mostra, com a mesma escolhida.
fn show(list: HWND) {
    let Some((shape, mut rows)) = SHEETS.with_borrow(|sheets| sheets.get(&(list.0 as isize)).map(|s| (s.shape, s.page.rows.clone()))) else { return };
    if let Some((column, descending)) = ui::load_sort(shape.key, shape.columns.len()) {
        sort(&mut rows, column, descending);
    }
    let lines = branch::arrange(rows, |row| row.group.clone(), &branch::closed(shape.key));
    let selected = usize::try_from(unsafe { send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize) }).ok();
    let (count, moved) = SHEETS.with_borrow_mut(|sheets| {
        let Some(sheet) = sheets.get_mut(&(list.0 as isize)) else { return (0, None) };
        let before = selected.and_then(|at| sheet.lines.get(at)).map(name);
        sheet.lines = lines;
        let now = before.and_then(|before| sheet.lines.iter().position(|line| name(line) == before));
        (sheet.lines.len(), now.filter(|now| Some(*now) != selected))
    });
    unsafe {
        send(list, LVM_SETITEMCOUNT, count, (LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize);
        let _ = InvalidateRect(Some(list), None, false);
    }
    if let Some(row) = moved {
        branch::focus(list, row);
    }
}

fn sort(rows: &mut [Row], column: usize, descending: bool) {
    let today = crate::order::today();
    let measured = rows.iter().any(|row| row.cells.get(column).is_some_and(|cell| cell.order.is_some()));
    let key = |row: &Row| {
        let Some(cell) = row.cells.get(column) else { return Key::default() };
        let shown = if cell.raw { std::borrow::Cow::from(&cell.text) } else { crate::lang::tr(&cell.text) };
        match cell.order {
            Some(value) => Key::number(value),
            None if measured => Key::missing(&shown),
            None => Key::of(&cell.text, &shown, false, today),
        }
    };
    if descending { rows.sort_by_cached_key(|row| std::cmp::Reverse(key(row))) } else { rows.sort_by_cached_key(key) }
}

/// O texto de uma célula como aparece na tela.
fn cell_text(line: &Line<Row>, column: usize, folders: bool) -> Vec<u16> {
    match line {
        Line::Head { id, count, .. } if column == 0 => ui::wide(&head_text(id, *count, folders)),
        Line::Head { .. } => vec![0],
        Line::Item { item, inside } => {
            let Some(cell) = item.cells.get(column) else { return vec![0] };
            let mut text = if cell.raw { ui::wide(&cell.text) } else { localized(&cell.text) };
            if column == 0 && *inside {
                text.splice(0..0, branch::INDENT.encode_utf16());
            }
            text
        }
    }
}

fn head_text(id: &str, count: usize, folders: bool) -> String {
    if folders { format!("{id} ({count})") } else { branch::title(id, count) }
}

/// Trata um aviso da lista. `None` se ele não é de uma folha.
pub fn notify(header: &NMHDR, lparam: LPARAM) -> Option<LRESULT> {
    let list = header.hwndFrom;
    let shape = SHEETS.with_borrow(|sheets| sheets.get(&(list.0 as isize)).map(|sheet| sheet.shape))?;
    let head = |row: usize| {
        SHEETS.with_borrow(|sheets| sheets.get(&(list.0 as isize))?.lines.get(row)?.head().map(|(id, count, open)| (id.to_string(), count, open)))
    };
    match header.code {
        LVN_GETDISPINFOW => {
            // SAFETY: neste aviso, lparam aponta para um NMLVDISPINFOW, com um espaço de cchTextMax letras.
            let item = unsafe { &mut (*(lparam.0 as *mut NMLVDISPINFOW)).item };
            if item.mask.0 & LVIF_TEXT.0 != 0 && item.cchTextMax > 0 && !item.pszText.is_null() {
                let text = SHEETS.with_borrow(|sheets| {
                    let line = sheets.get(&(list.0 as isize))?.lines.get(usize::try_from(item.iItem).ok()?)?;
                    Some(cell_text(line, item.iSubItem.max(0) as usize, shape.folders))
                });
                let text = text.unwrap_or(vec![0]);
                let length = (text.len() - 1).min(item.cchTextMax as usize - 1);
                unsafe {
                    std::ptr::copy_nonoverlapping(text.as_ptr(), item.pszText.0, length);
                    *item.pszText.0.add(length) = 0;
                }
            }
        }
        LVN_COLUMNCLICK => {
            // SAFETY: em LVN_COLUMNCLICK, lparam aponta para um NMLISTVIEW.
            let column = unsafe { &*(lparam.0 as *const NMLISTVIEW) }.iSubItem.clamp(0, shape.columns.len() as i32 - 1) as usize;
            let sort = ui::next_sort(ui::load_sort(shape.key, shape.columns.len()), column, shape.columns[column].2);
            ui::save_sort(shape.key, sort);
            ui::sort_arrow(list, 0..shape.columns.len(), sort);
            show(list);
        }
        NM_CUSTOMDRAW => {
            let text = |(id, count, open): (String, usize, bool)| (head_text(&id, count, shape.folders), open);
            if let Some(text) = SHEETS.with_borrow(|sheets| notice_text(sheets.get(&(list.0 as isize))?)) {
                // SAFETY: em NM_CUSTOMDRAW de uma ListView, lparam aponta para um NMLVCUSTOMDRAW.
                return Some(unsafe { across(&*(lparam.0 as *const NMLVCUSTOMDRAW), text) });
            }
            // SAFETY: header e lparam são deste mesmo aviso.
            return Some(unsafe { branch::draw(header, lparam, |row| head(row).map(text)) });
        }
        NM_RCLICK => menu(list),
        _ => {
            // SAFETY: idem.
            if let Some((row, want)) = unsafe { branch::asked(header, lparam) }
                && let Some((id, _, open)) = head(row)
                && branch::toggle(shape.key, &id, open, want)
            {
                show(list);
                branch::focus(list, row);
            }
        }
    }
    Some(LRESULT(0))
}

/// Uma linha como texto, com as colunas separadas por tabulação.
fn line_text(line: &Line<Row>, columns: usize, folders: bool) -> String {
    let cells: Vec<String> = (0..columns).map(|column| { let text = cell_text(line, column, folders); String::from_utf16_lossy(&text[..text.len() - 1]).trim().to_string() }).collect();
    cells.join("\t").trim_end().to_string()
}

fn menu(list: HWND) {
    let selected = usize::try_from(unsafe { send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize) }).ok();
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, if selected.is_some() { MF_STRING } else { MF_STRING | MF_GRAYED }, 1, PCWSTR(localized("Copiar linha").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, 2, PCWSTR(localized("Copiar a lista inteira").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, 3, PCWSTR(localized("Atualizar").as_ptr()));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(list);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, list, None).0;
        let _ = DestroyMenu(menu);
        chosen
    };
    if chosen == 3 {
        return load(list);
    }
    let text = SHEETS.with_borrow(|sheets| {
        let sheet = sheets.get(&(list.0 as isize))?;
        let one = |line| line_text(line, sheet.shape.columns.len(), sheet.shape.folders);
        match chosen {
            1 => sheet.lines.get(selected?).map(one),
            2 => Some(sheet.lines.iter().map(one).collect::<Vec<_>>().join("\r\n")),
            _ => None,
        }
    });
    if let Some(text) = text {
        let _ = crate::process::copy_text(list, &text);
    }
}

/// A linha escolhida, se não é um nó.
pub fn selected(list: HWND) -> Option<Row> {
    let at = usize::try_from(unsafe { send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize) }).ok()?;
    SHEETS.with_borrow(|sheets| match sheets.get(&(list.0 as isize))?.lines.get(at)? {
        Line::Item { item, .. } => Some(item.clone()),
        Line::Head { .. } => None,
    })
}

/// Troca o que a folha lê (outro arquivo, por exemplo) e lê já.
pub fn point(list: HWND, read: Read) {
    SHEETS.with_borrow_mut(|sheets| {
        if let Some(sheet) = sheets.get_mut(&(list.0 as isize)) {
            (sheet.read, sheet.arriving, sheet.age) = (read, None, None);
        }
    });
    load(list);
}

/// A janela da lista vai fechar.
pub fn forget(list: HWND) {
    if let Some(shape) = SHEETS.with_borrow_mut(|sheets| sheets.remove(&(list.0 as isize))).map(|sheet| sheet.shape) {
        ui::remember_widths(list, shape.key, shape.columns.len());
    }
}

// --- Uma folha numa caixa só dela -----------------------------------------------------------------

const ID_LIST: usize = 10;
const ID_RELOAD: usize = 11;
const ID_CLOSE: usize = 2;

/// Abre uma caixa com a folha; `note` é a frase que a explica, embaixo.
pub fn open(owner: HWND, title: &str, note: &str, shape: &'static Shape, read: Read) {
    let (width, height) = (680, 440);
    let Ok(d) = Dialog::create(w!("ExploreYourSystemSheet"), title, wndproc, width, height, Some(owner), false) else { return };
    let list = add(&d, ID_LIST, 12, 12, width - 24, height - 100, shape, read);
    let none = WINDOW_EX_STYLE(0);
    d.add(w!("STATIC"), note, 0x80, none, 0, 12, height - 80, width - 24, 34);
    d.add(w!("BUTTON"), "Atualizar", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_RELOAD, 12, height - 38, 96, 26);
    d.add(w!("BUTTON"), "Fechar", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_CLOSE, width - 12 - 96, height - 38, 96, 26);
    unsafe { SetTimer(Some(d.hwnd), 1, 1000, None) };
    load(list);
    d.show();
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_RELOAD => {
                    if let Ok(list) = ui::item(hwnd, ID_LIST) {
                        load(list);
                    }
                }
                1 | ID_CLOSE => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                _ => {}
            }
            LRESULT(0)
        }
        // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa com NMHDR.
        WM_NOTIFY => notify(unsafe { &*(lparam.0 as *const NMHDR) }, lparam).unwrap_or(LRESULT(0)),
        WM_TIMER => {
            if let Ok(list) = ui::item(hwnd, ID_LIST) {
                tick(list);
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
                forget(list);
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
    fn linhas_em_ordem() {
        let line = |text: &str, order: f64| row("Um", [raw(text), value(format!("{order}"), order)]);
        let mut rows = vec![line("b", 10.0), line("C", 9.0), line("a", 200.0), row("Um", [raw("d")])];
        let names = |rows: &[Row]| rows.iter().map(|row| row.cells[0].text.clone()).collect::<Vec<_>>().join("");
        sort(&mut rows, 0, false);
        assert_eq!(names(&rows), "abCd");
        sort(&mut rows, 1, false);
        assert_eq!(names(&rows), "dCba");
        sort(&mut rows, 1, true);
        assert_eq!(names(&rows), "abCd");
    }

    #[test]
    fn linha_como_texto() {
        let item = Line::Item { item: row("Um", [raw("Nome"), ours("x"), raw("")]), inside: true };
        assert_eq!(line_text(&item, 3, false), "Nome\tx");
        let head = Line::Head { id: "C:\\pasta".to_string(), count: 2, open: true };
        assert_eq!(line_text(&head, 3, true), "C:\\pasta (2)");
    }
}
