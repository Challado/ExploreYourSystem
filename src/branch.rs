//! As subárvores das caixas e dos menus: o que é do mesmo assunto fica sob um nó
//! só. As listas das seções têm a árvore delas em `table.rs`; aqui estão a das
//! listas das caixas (Detalhes, módulos, escolhas permanentes) e a dos menus.

use std::cell::RefCell;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOW, COLOR_WINDOWTEXT, CreateSolidBrush, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, FillRect,
    GetSysColor, GetSysColorBrush, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    CDDS_ITEMPREPAINT, CDDS_PREPAINT, CDRF_DODEFAULT, CDRF_NOTIFYITEMDRAW, CDRF_SKIPDEFAULT, LIST_VIEW_ITEM_STATE_FLAGS, LVIF_STATE, LVIS_FOCUSED, LVIS_SELECTED,
    LVITEMW, LVM_ENSUREVISIBLE, LVM_SETITEMSTATE, LVM_GETITEMRECT, LVM_GETITEMSTATE, LVM_GETNEXTITEM, LVN_KEYDOWN, LVNI_FOCUSED, NM_CLICK, NM_DBLCLK, NMHDR, NMITEMACTIVATE, NMLVCUSTOMDRAW, NMLVKEYDOWN,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, VK_LEFT, VK_RIGHT};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DI_NORMAL, DrawIconEx, HICON, HMENU, MF_CHECKED, MF_POPUP, MF_STRING, SM_CXSMICON,
};
use windows::core::PCWSTR;

use crate::lang::{localized, tr};
use crate::ui::{self, send};
use crate::with_app;

/// O recuo do que está dentro de um nó, no próprio texto da primeira coluna.
pub const INDENT: &str = "        ";

/// Uma linha da lista: o título de um nó ou um item, dentro de um ou solto.
#[derive(Clone, Debug, PartialEq)]
pub enum Line<T> {
    Head { id: String, count: usize, open: bool },
    Item { item: T, inside: bool },
}

impl<T> Line<T> {
    /// O número de quem está no nó e se ele está aberto; `None` num item.
    pub fn head(&self) -> Option<(&str, usize, bool)> {
        match self {
            Self::Head { id, count, open } => Some((id, *count, *open)),
            Self::Item { .. } => None,
        }
    }
}

/// Junta os itens de mesma identificação sob um nó, na ordem em que o primeiro
/// de cada um aparece. Nó que juntaria um item só, ou todos, não existe.
pub fn arrange<T>(items: Vec<T>, id: impl Fn(&T) -> String, closed: &[String]) -> Vec<Line<T>> {
    let all = items.len();
    let mut groups: Vec<(String, Vec<T>)> = Vec::new();
    for item in items {
        let id = id(&item);
        match groups.iter_mut().find(|(known, _)| *known == id) {
            Some((_, inside)) => inside.push(item),
            None => groups.push((id, vec![item])),
        }
    }
    let mut lines = Vec::new();
    for (id, items) in groups {
        let count = items.len();
        let node = count > 1 && count < all;
        let open = !node || !closed.contains(&id);
        if node {
            lines.push(Line::Head { id, count, open });
        }
        if open {
            lines.extend(items.into_iter().map(|item| Line::Item { item, inside: node }));
        }
    }
    lines
}

/// Os nós recolhidos de uma lista, gravados em "chave.closed".
pub fn closed(key: &str) -> Vec<String> {
    with_app(|app| app.store.get(&format!("{key}.closed")).map(|list| list.split('|').filter(|id| !id.is_empty()).map(str::to_string).collect())).flatten().unwrap_or_default()
}

/// Abre ou recolhe um nó (sem `want`, inverte) e grava. `false`: já estava assim.
pub fn toggle(key: &str, id: &str, open: bool, want: Option<bool>) -> bool {
    let want = want.unwrap_or(!open);
    if want == open {
        return false;
    }
    let mut list = closed(key);
    list.retain(|known| known != id);
    if !want {
        list.push(id.to_string());
    }
    with_app(|app| {
        app.store.set(&format!("{key}.closed"), list.join("|"));
        app.store.save();
    });
    true
}

/// O título de um nó como aparece: "Memória (3)".
pub fn title(text: &str, count: usize) -> String {
    format!("{} ({count})", tr(text))
}

/// O que um aviso da lista pede de um nó: a linha e, pelo teclado, se é para
/// abrir ou recolher. Na seta basta um clique; no resto do título, dois.
///
/// # Safety
/// `lparam` tem de ser o do `WM_NOTIFY` que trouxe `header`.
pub unsafe fn asked(header: &NMHDR, lparam: LPARAM) -> Option<(usize, Option<bool>)> {
    let list = header.hwndFrom;
    match header.code {
        NM_CLICK | NM_DBLCLK => {
            let click = unsafe { &*(lparam.0 as *const NMITEMACTIVATE) };
            let row = usize::try_from(click.iItem).ok()?;
            let mut rect = RECT::default(); // left = LVIR_BOUNDS
            unsafe { send(list, LVM_GETITEMRECT, row, &mut rect as *mut _ as isize) };
            (header.code == NM_DBLCLK || click.ptAction.x < rect.left + arrow_side(list)).then_some((row, None))
        }
        LVN_KEYDOWN => {
            let key = unsafe { &*(lparam.0 as *const NMLVKEYDOWN) }.wVKey;
            let want = if key == VK_LEFT.0 {
                false
            } else if key == VK_RIGHT.0 {
                true
            } else {
                return None;
            };
            let row = unsafe { send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_FOCUSED as isize) };
            Some((usize::try_from(row).ok()?, Some(want)))
        }
        _ => None,
    }
}

/// Deixa a linha `row` escolhida: a lista foi refeita e o teclado continua dali.
pub fn focus(list: HWND, row: usize) {
    let both = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
    let item = LVITEMW { mask: LVIF_STATE, state: both, stateMask: both, ..Default::default() };
    unsafe { send(list, LVM_SETITEMSTATE, row, &item as *const _ as isize) };
    unsafe { send(list, LVM_ENSUREVISIBLE, row, 0) };
}

fn arrow_side(list: HWND) -> i32 {
    unsafe { crate::compat::GetSystemMetricsForDpi(SM_CXSMICON, crate::compat::GetDpiForWindow(list).max(96)) }
}

thread_local! {
    /// As setas já desenhadas: lado, aberta ou não. Vivem até o fim do programa.
    static ARROWS: RefCell<Vec<(i32, bool, HICON)>> = const { RefCell::new(Vec::new()) };
}

fn arrow(side: i32, open: bool) -> Option<HICON> {
    ARROWS.with_borrow_mut(|known| {
        if let Some((_, _, icon)) = known.iter().find(|(s, o, _)| (*s, *o) == (side, open)) {
            return Some(*icon);
        }
        let icon = crate::icon::chevron(side as usize, open)?;
        known.push((side, open, icon));
        Some(icon)
    })
}

/// `NM_CUSTOMDRAW`: o título de um nó atravessa todas as colunas, em negrito e
/// com a seta na frente, como nas seções. `head` dá o texto e se está aberto.
///
/// # Safety
/// `lparam` tem de ser o do `WM_NOTIFY` de código `NM_CUSTOMDRAW`.
pub unsafe fn draw(header: &NMHDR, lparam: LPARAM, head: impl Fn(usize) -> Option<(String, bool)>) -> LRESULT {
    let draw = unsafe { &*(lparam.0 as *const NMLVCUSTOMDRAW) };
    let list = header.hwndFrom;
    let skip = match draw.nmcd.dwDrawStage {
        CDDS_PREPAINT => return LRESULT(CDRF_NOTIFYITEMDRAW as isize),
        CDDS_ITEMPREPAINT => head(draw.nmcd.dwItemSpec),
        _ => None,
    };
    let Some((title, open)) = skip else { return LRESULT(CDRF_DODEFAULT as isize) };
    let (row, hdc) = (draw.nmcd.dwItemSpec, draw.nmcd.hdc);
    unsafe {
        let mut rect = RECT::default(); // left = LVIR_BOUNDS
        send(list, LVM_GETITEMRECT, row, &mut rect as *mut _ as isize);
        let both = LVIS_SELECTED.0 | LVIS_FOCUSED.0;
        let state = LIST_VIEW_ITEM_STATE_FLAGS(send(list, LVM_GETITEMSTATE, row, both as isize) as u32);
        if state.0 & LVIS_SELECTED.0 != 0 {
            let brush = CreateSolidBrush(COLORREF(if GetFocus() == list { 0x00FFE8CC } else { 0x00D9D9D9 }));
            FillRect(hdc, &rect, brush);
            let _ = DeleteObject(brush.into());
        } else {
            FillRect(hdc, &rect, GetSysColorBrush(COLOR_WINDOW));
        }
        let side = arrow_side(list);
        if let Some(icon) = arrow(side, open) {
            let _ = DrawIconEx(hdc, rect.left, (rect.top + rect.bottom - side) / 2, icon, side, side, 0, None, DI_NORMAL);
        }
        let old = SelectObject(hdc, ui::font(crate::compat::GetDpiForWindow(list).max(96), true).into());
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
        rect.left += side + side / 8;
        let mut text: Vec<u16> = title.encode_utf16().collect();
        DrawTextW(hdc, &mut text, &mut rect, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(hdc, old);
    }
    LRESULT(CDRF_SKIPDEFAULT as isize)
}

/// Um submenu preenchido por `fill`; com `on`, marcado: algo dentro dele está
/// escolhido, e vê-se isso sem abri-lo.
pub fn submenu(menu: HMENU, title: &str, on: bool, fill: impl FnOnce(HMENU)) {
    unsafe {
        let Ok(sub) = CreatePopupMenu() else { return };
        fill(sub);
        let _ = AppendMenuW(menu, if on { MF_POPUP | MF_CHECKED } else { MF_POPUP }, sub.0 as usize, PCWSTR(localized(title).as_ptr()));
    }
}

/// Um item de menu, com ou sem a marca.
pub fn check(menu: HMENU, id: usize, text: &str, on: bool) {
    let flags = if on { MF_STRING | MF_CHECKED } else { MF_STRING };
    let _ = unsafe { AppendMenuW(menu, flags, id, PCWSTR(localized(text).as_ptr())) };
}

/// Os assuntos em que se dividem os dados de um processo, nas colunas da lista e
/// nos campos de Detalhes: o nome e as chaves de cada um.
const SUBJECTS: [(&str, &[&str]); 13] = [
    ("Processo", &["name", "pid", "parent", "parent_name", "starter", "services", "start", "discovered", "uptime", "handles", "peak_handles", "critical", "directory", "package", "app_id", "runtime", "debugged", "shortcut", "sound", "kind", "status", "children", "modules", "exit_code", "where"]),
    ("Arquivo", &["company", "description", "path", "args", "bits", "architecture", "version", "product", "file_size", "file_created", "file_modified", "built", "signature", "signer", "subsystem", "file_guards", "dotnet", "original", "copyright", "origin", "compatibility", "sha256", "on_disk", "asked", "made_for", "oldest", "long_paths"]),
    ("Segurança", &["user", "session", "elevated", "elevation", "integrity", "virtualized", "protection", "in_job", "sid", "logon", "ui_access", "container", "devices", "restricted"]),
    ("Processador", &["cpu", "family_cpu", "cpu_avg", "cpu_time", "kernel_time", "user_time", "cycles", "cpu_now", "cpus_recent", "ideal_cpus", "cpu_sets", "cpu_groups", "cpu_peak", "idle"]),
    ("Prioridade", &["priority", "priority_class", "base_priority", "io_priority", "memory_priority", "affinity", "eco", "boost", "gpu_priority", "coarse"]),
    (
        "Memória",
        &[
            "memory", "family_memory", "private", "vm", "private_ws", "peak_memory", "peak_private", "peak_vm", "virtual", "peak_virtual", "paged_pool", "peak_paged_pool",
            "nonpaged_pool", "peak_nonpaged_pool", "faults", "faults_rate", "hard_faults", "hard_rate",
            "shared_ws", "grown", "growth_rate", "min_ws", "max_ws", "memory_share",
        ],
    ),
    ("Placas de vídeo", &["gpu", "gpu_memory", "gpu_shared", "gpu_card", "gpu_engine", "upscalers", "gpu_committed", "gpu_3d", "gpu_decode", "gpu_encode", "gpu_compute", "gpu_copy"]),
    ("NPU", &["npu", "npu_memory"]),
    ("E/S", &["read", "write", "other", "read_ops", "write_ops", "other_ops", "read_bytes", "write_bytes", "other_bytes", "disk_read", "disk_write", "disk_read_bytes", "disk_write_bytes"]),
    ("Rede", &["net_in", "net_out", "net_in_bytes", "net_out_bytes", "connections", "listening"]),
    ("Threads", &["threads", "peak_threads", "running", "suspended", "switches", "switches_rate"]),
    ("Janela", &["title", "responding", "gdi", "user_objects", "peak_gdi", "peak_user", "gdi_share", "user_share", "dpi", "windows"]),
    (
        "Proteções",
        &[
            "guard_dep", "guard_aslr", "guard_cfg", "guard_shadow_stack", "guard_dynamic_code", "guard_signature",
            "guard_child", "guard_win32k", "guard_handles", "guard_extension", "guard_font", "guard_image", "guard_sehop", "guard_redirection", "guard_xfg", "guard_payload", "guard_side_channel", "guard_filter",
        ],
    ),
];

/// O assunto de um dado de processo, pela chave dele: a ordem e o nome.
pub fn subject(key: &str) -> (usize, &'static str) {
    let at = SUBJECTS.iter().position(|(_, keys)| keys.contains(&key)).unwrap_or(0);
    (at, SUBJECTS[at].0)
}

/// Um submenu por assunto, com os dados na ordem da tabela: chave, título, se está
/// à mostra e se pode mudar. O comando é `first` mais a posição na lista.
pub fn subjects_menu(menu: HMENU, first: usize, items: &[(&str, &str, bool, bool)]) {
    for (title, _) in SUBJECTS {
        let inside: Vec<(usize, &(&str, &str, bool, bool))> = items.iter().enumerate().filter(|(_, item)| subject(item.0).1 == title).collect();
        if inside.is_empty() {
            continue;
        }
        submenu(menu, title, inside.iter().any(|(_, item)| item.2), |sub| {
            for (at, (_, text, on, free)) in inside {
                let mut flags = if *on { MF_STRING | MF_CHECKED } else { MF_STRING };
                if !free {
                    flags |= windows::Win32::UI::WindowsAndMessaging::MF_GRAYED;
                }
                let _ = unsafe { AppendMenuW(sub, flags, first + at, PCWSTR(localized(text).as_ptr())) };
            }
        });
    }
}

#[cfg(test)]
pub fn has_subject(key: &str) -> bool {
    SUBJECTS.iter().filter(|(_, keys)| keys.contains(&key)).count() == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line<&str>]) -> String {
        let each = |line: &Line<&str>| match line {
            Line::Head { id, count, open } => format!("{id}({count}){}", if *open { "" } else { "+" }),
            Line::Item { item, inside } => format!("{}{item}", if *inside { "." } else { "" }),
        };
        lines.iter().map(each).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn no_so_junta_o_que_vale_a_pena() {
        let id = |item: &&str| item[..1].to_string();
        // Na ordem em que o primeiro de cada um aparece; sozinho, fica solto.
        assert_eq!(text(&arrange(vec!["b1", "a1", "c1", "b2", "a2"], id, &[])), "b(2) .b1 .b2 a(2) .a1 .a2 c1");
        assert_eq!(text(&arrange(vec!["b1", "a1", "c1", "b2", "a2"], id, &["b".to_string()])), "b(2)+ a(2) .a1 .a2 c1");
        // Um nó só, com tudo dentro, não diz nada: não existe, nem recolhido.
        assert_eq!(text(&arrange(vec!["a1", "a2"], id, &["a".to_string()])), "a1 a2");
        assert_eq!(text(&arrange(vec!["a1", "b1"], id, &[])), "a1 b1");
        assert_eq!(text(&arrange(Vec::new(), id, &[])), "");
    }

    #[test]
    fn assuntos_tem_traducao() {
        let catalog = include_str!("../idiomas/en.po");
        for (title, _) in SUBJECTS {
            assert!(catalog.lines().any(|line| line == format!("msgid \"{title}\"")), "{title}");
        }
    }
}
