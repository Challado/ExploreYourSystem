//! As caixas de diálogo numa tela em que não cabem: a caixa encolhe até a área
//! útil do monitor e o conteúdo passa a rolar (barra, roda do mouse e Tab). A
//! faixa de abas fica no alto e a linha de botões, embaixo, sempre à vista.
//! Vale para todas: `ui::Dialog::show` entrega a caixa a este módulo.

use std::cell::RefCell;
use std::ffi::c_void;

use crate::compat::{GetDpiForMonitor, GetSystemMetricsForDpi};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_3DFACE, GetMonitorInfoW, GetSysColorBrush, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MapWindowPoints, MonitorFromPoint,
    MonitorFromWindow, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
};
use windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{SetScrollInfo, ShowScrollBar};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CB_GETDROPPEDSTATE, CreateWindowExW, DefWindowProcW, GA_ROOT, GW_CHILD, GW_HWNDNEXT, GWL_STYLE, GetAncestor, GetClassNameW, GetClientRect, GetScrollInfo, GetWindow, GetWindowLongPtrW, GetWindowRect,
    HWND_BOTTOM, HWND_TOP, IDC_ARROW, IsChild, LoadCursorW, MSG, RegisterClassExW, SB_HORZ, SB_VERT, SCROLLBAR_CONSTANTS, SCROLLINFO, SIF_ALL, SIF_DISABLENOSCROLL, SIF_PAGE, SIF_POS, SIF_RANGE, SM_CXVSCROLL,
    SM_CYHSCROLL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER, SetParent, SetWindowPos, WM_DISPLAYCHANGE, WM_EXITSIZEMOVE,
    WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_HSCROLL, WM_KEYDOWN, WM_MOUSEWHEEL, WM_NCDESTROY,
    WM_NOTIFY, WM_SETTINGCHANGE, WM_VSCROLL, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

/// A altura, em DIPs, da faixa dos botões no pé de toda caixa.
const FOOTER: i32 = 44;
const SUBCLASS: usize = 7;
const CLASS: PCWSTR = w!("ExploreYourSystemScroll");

/// O que um controle faz quando o conteúdo rola.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// A faixa de abas: parada no alto.
    Header,
    /// Os botões: parados embaixo.
    Footer,
    Content,
}

#[derive(Clone, Copy)]
struct Control {
    hwnd: isize,
    /// Onde ele fica com a caixa inteira à vista.
    home: RECT,
    part: Part,
}

#[derive(Clone)]
struct Fit {
    dialog: isize,
    /// A janela interna que mostra o conteúdo entre as abas e os botões; só
    /// existe (não é zero) depois que a caixa precisou rolar.
    inner: isize,
    controls: Vec<Control>,
    /// A área útil da caixa inteira, o fim das abas e o começo dos botões.
    full: (i32, i32),
    header: i32,
    footer: i32,
    /// Pixels por linha de rolagem.
    line: i32,
    dpi: u32,
    /// Quanto o conteúdo já rolou.
    offset: (i32, i32),
    /// Há barra horizontal, vertical?
    bars: (bool, bool),
}

thread_local! {
    static FITS: RefCell<Vec<Fit>> = const { RefCell::new(Vec::new()) };
}

/// O monitor de uma janela (ou o principal): a área útil e a escala de agora.
pub fn monitor(window: Option<HWND>) -> (RECT, u32) {
    unsafe {
        let monitor: HMONITOR = match window {
            Some(hwnd) => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            None => MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
        };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (info.rcWork, x.max(96))
    }
}

/// O tamanho da área útil da caixa e as barras (horizontal, vertical) para um
/// conteúdo de `full` num espaço de `room`; `bar` é a espessura das barras.
fn size(full: (i32, i32), room: (i32, i32), bar: (i32, i32)) -> ((i32, i32), (bool, bool)) {
    let mut vertical = full.1 > room.1;
    let horizontal = full.0 + if vertical { bar.0 } else { 0 } > room.0;
    // A barra de baixo toma altura, o que pode pedir a do lado.
    vertical |= horizontal && full.1 + bar.1 > room.1;
    let want = (full.0 + if vertical { bar.0 } else { 0 }, full.1 + if horizontal { bar.1 } else { 0 });
    ((want.0.min(room.0), want.1.min(room.1)), (horizontal, vertical))
}

/// Quanto rolar para `low..high` caber numa vista de `view`, mexendo o mínimo.
fn reveal(offset: i32, low: i32, high: i32, view: i32) -> i32 {
    if low < offset || high - low > view { low } else { offset.max(high - view) }
}

fn class_of(hwnd: HWND) -> String {
    let mut name = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut name) }.max(0) as usize;
    String::from_utf16_lossy(&name[..len])
}

/// Passa a cuidar de uma caixa já montada, ainda escondida. `scale` são os
/// pixels de 96 DIPs.
pub fn attach(dialog: HWND, scale: i32, dpi: u32) {
    let mut client = RECT::default();
    let mut controls = Vec::new();
    unsafe {
        let _ = GetClientRect(dialog, &mut client);
        let footer = client.bottom - FOOTER * scale / 96;
        let mut child = GetWindow(dialog, GW_CHILD).ok();
        while let Some(hwnd) = child.filter(|h| !h.is_invalid()) {
            let mut home = RECT::default();
            let _ = GetWindowRect(hwnd, &mut home);
            MapWindowPoints(None, Some(dialog), std::slice::from_raw_parts_mut(&mut home as *mut RECT as *mut POINT, 2));
            let part = if class_of(hwnd) == "SysTabControl32" {
                Part::Header
            } else if home.top >= footer {
                Part::Footer
            } else {
                Part::Content
            };
            controls.push(Control { hwnd: hwnd.0 as isize, home, part });
            child = GetWindow(hwnd, GW_HWNDNEXT).ok();
        }
        let header = controls.iter().filter(|c| c.part == Part::Header).map(|c| c.home.bottom).max().unwrap_or(0);
        let full = (client.right, client.bottom);
        FITS.with_borrow_mut(|list| {
            list.push(Fit { dialog: dialog.0 as isize, inner: 0, controls, full, header, footer, line: 24 * scale / 96, dpi, offset: (0, 0), bars: (false, false) });
        });
        let _ = SetWindowSubclass(dialog, Some(guard), SUBCLASS, 0);
    }
    resize(dialog, false);
}

/// Uma cópia do estado: nada que mande mensagens roda com a lista emprestada.
fn state(dialog: HWND) -> Option<Fit> {
    FITS.with_borrow(|list| list.iter().find(|f| f.dialog == dialog.0 as isize).cloned())
}

fn change(dialog: HWND, edit: impl FnOnce(&mut Fit)) {
    FITS.with_borrow_mut(|list| {
        if let Some(fit) = list.iter_mut().find(|f| f.dialog == dialog.0 as isize) {
            edit(fit);
        }
    });
}

/// A janela interna de uma caixa que rola, se houver.
pub fn inner(dialog: HWND) -> Option<HWND> {
    FITS.with_borrow(|list| list.iter().find(|f| f.dialog == dialog.0 as isize && f.inner != 0).map(|f| HWND(f.inner as *mut c_void)))
}

/// Passa o conteúdo para uma janela interna, que o recorta nas bordas dela: as
/// abas e os botões ficam de fora.
fn nest(dialog: HWND, fit: &Fit) {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default().into();
        // Na segunda vez a classe já existe e o registro falha: tudo bem.
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(pass_on),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_3DFACE),
            lpszClassName: CLASS,
            ..Default::default()
        });
        let style = WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN;
        let Ok(inner) = CreateWindowExW(WS_EX_CONTROLPARENT, CLASS, None, style, 0, fit.header, 10, 10, Some(dialog), None, Some(instance), None) else { return };
        // Na frente de todos, e o conteúdo na ordem em que estava: a do Tab.
        let _ = SetWindowPos(inner, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        for control in fit.controls.iter().filter(|c| c.part == Part::Content) {
            let hwnd = HWND(control.hwnd as *mut c_void);
            let _ = SetParent(hwnd, Some(inner));
            let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW);
        }
        change(dialog, |f| f.inner = inner.0 as isize);
    }
}

/// A janela interna não decide nada: o que os controles contam e perguntam vai
/// para a caixa, como se estivessem direto nela.
extern "system" fn pass_on(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND | WM_NOTIFY | WM_DRAWITEM | WM_HSCROLL | WM_VSCROLL | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => unsafe {
            let dialog = GetAncestor(hwnd, GA_ROOT);
            LRESULT(crate::ui::send(dialog, msg, wparam.0, lparam.0))
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Dá à caixa o tamanho que cabe no monitor em que ela está e a traz inteira
/// para dentro dele. Se a pessoa a arrastou (`dragged`) e o tamanho já serve,
/// ela fica onde foi posta.
fn resize(dialog: HWND, dragged: bool) {
    let Some(fit) = state(dialog) else { return };
    let (work, _) = monitor(Some(dialog));
    unsafe {
        let (mut window, mut client) = (RECT::default(), RECT::default());
        let _ = GetWindowRect(dialog, &mut window);
        let _ = GetClientRect(dialog, &mut client);
        let bar = (GetSystemMetricsForDpi(SM_CXVSCROLL, fit.dpi), GetSystemMetricsForDpi(SM_CYHSCROLL, fit.dpi));
        // Título e contornos, sem as barras de rolagem que já houver.
        let shown = (if fit.bars.1 { bar.0 } else { 0 }, if fit.bars.0 { bar.1 } else { 0 });
        let frame = (window.right - window.left - client.right - shown.0, window.bottom - window.top - client.bottom - shown.1);
        let room = (work.right - work.left - frame.0, work.bottom - work.top - frame.1);
        let ((w, h), bars) = size(fit.full, room, bar);
        let (w, h) = (w + frame.0, h + frame.1);
        let x = window.left.min(work.right - w).max(work.left);
        let y = window.top.min(work.bottom - h).max(work.top);
        let same = bars == fit.bars && (w, h) == (window.right - window.left, window.bottom - window.top);
        if same && (dragged || (x, y) == (window.left, window.top)) {
            return;
        }
        if bars != (false, false) && fit.inner == 0 {
            nest(dialog, &fit);
        }
        change(dialog, |f| f.bars = bars);
        let _ = ShowScrollBar(dialog, SB_HORZ, bars.0);
        let _ = ShowScrollBar(dialog, SB_VERT, bars.1);
        let _ = SetWindowPos(dialog, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    scroll_to(dialog, fit.offset);
}

/// A vista do conteúdo (entre as abas e os botões) e até onde ele vai, contando
/// só os controles à mostra: cada aba rola o que tem.
fn view(fit: &Fit) -> ((i32, i32), (i32, i32)) {
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(HWND(fit.dialog as *mut c_void), &mut client) };
    let shown = |c: &&Control| c.part == Part::Content && unsafe { GetWindowLongPtrW(HWND(c.hwnd as *mut c_void), GWL_STYLE) } as u32 & WS_VISIBLE.0 != 0;
    let bottom = fit.controls.iter().filter(shown).map(|c| c.home.bottom).max().unwrap_or(0);
    let visible = (client.right, client.bottom - (fit.full.1 - fit.footer) - fit.header);
    (visible, (fit.full.0, bottom - fit.header))
}

/// Rola até o ponto pedido (o limite é conferido aqui) e arruma os controles.
fn scroll_to(dialog: HWND, offset: (i32, i32)) {
    let Some(fit) = state(dialog) else { return };
    let (visible, content) = view(&fit);
    let offset = (offset.0.min(content.0 - visible.0).max(0), offset.1.min(content.1 - visible.1).max(0));
    let bar = |which: SCROLLBAR_CONSTANTS, on: bool, content: i32, page: i32, pos: i32| {
        if on {
            // Sem o que rolar nesta aba, a barra fica apagada: a largura não pula.
            let mask = SIF_RANGE | SIF_PAGE | SIF_POS | SIF_DISABLENOSCROLL;
            let info = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: mask, nMin: 0, nMax: content.max(1) - 1, nPage: page.max(0) as u32, nPos: pos, nTrackPos: 0 };
            unsafe { SetScrollInfo(dialog, which, &info, true) };
        }
    };
    bar(SB_HORZ, fit.bars.0, content.0, visible.0, offset.0);
    bar(SB_VERT, fit.bars.1, content.1, visible.1, offset.1);
    // O que a caixa perdeu de tamanho: os botões da direita e a faixa de abas
    // acompanham a borda.
    let lost = if fit.bars.0 { fit.full.0 - visible.0 } else { 0 };
    let lifted = fit.full.1 - fit.footer + fit.header + visible.1 - fit.full.1;
    if fit.inner != 0 {
        let _ = unsafe { SetWindowPos(HWND(fit.inner as *mut c_void), None, 0, fit.header, visible.0, visible.1.max(0), SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW) };
    }
    for control in &fit.controls {
        let hwnd = HWND(control.hwnd as *mut c_void);
        let home = control.home;
        let (mut width, height) = (home.right - home.left, home.bottom - home.top);
        let (x, y) = match control.part {
            Part::Header => {
                width -= lost;
                (home.left, home.top)
            }
            Part::Footer if home.left > fit.full.0 / 2 => (home.left - lost, home.top + lifted),
            Part::Footer => (home.left, home.top + lifted),
            Part::Content if fit.inner == 0 => (home.left, home.top),
            Part::Content => (home.left - offset.0, home.top - fit.header - offset.1),
        };
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW);
        }
    }
    change(dialog, |f| f.offset = offset);
    let _ = unsafe { RedrawWindow(Some(dialog), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW) };
}

/// Trocou de aba: o conteúdo novo começa do alto.
pub fn page(dialog: HWND) {
    if state(dialog).is_some_and(|fit| fit.bars != (false, false)) {
        scroll_to(dialog, (0, 0));
    }
}

/// Traz para a vista o controle que recebeu o foco pelo teclado.
fn follow_focus(dialog: HWND) {
    let Some(fit) = state(dialog).filter(|fit| fit.bars != (false, false)) else { return };
    let focus = unsafe { GetFocus() }.0 as isize;
    let Some(control) = fit.controls.iter().find(|c| c.hwnd == focus && c.part == Part::Content) else { return };
    let (visible, _) = view(&fit);
    let gap = fit.line / 4;
    let x = reveal(fit.offset.0, control.home.left - gap, control.home.right + gap, visible.0);
    let y = reveal(fit.offset.1, control.home.top - fit.header - gap, control.home.bottom - fit.header + gap, visible.1);
    if (x, y) != fit.offset {
        scroll_to(dialog, (x, y));
    }
}

/// A roda do mouse numa caixa que rola: rola a caixa, em vez de mudar sem
/// querer a escolha da lista que está com o foco. As listas de verdade (e uma
/// caixa de seleção aberta) continuam com a roda delas.
pub fn wheel(dialog: HWND, msg: &MSG) -> bool {
    if msg.message != WM_MOUSEWHEEL || !unsafe { msg.hwnd == dialog || IsChild(dialog, msg.hwnd).as_bool() } {
        return false;
    }
    let Some(fit) = state(dialog).filter(|fit| fit.bars.1) else { return false };
    let class = class_of(msg.hwnd);
    let own = matches!(class.as_str(), "SysListView32" | "ListBox" | "Edit") || class == "ComboBox" && unsafe { crate::ui::send(msg.hwnd, CB_GETDROPPEDSTATE, 0, 0) } != 0;
    if own {
        return false;
    }
    let turn = ((msg.wParam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    scroll_to(dialog, (fit.offset.0, fit.offset.1 - turn * fit.line * 3 / 120));
    true
}

/// Depois de o diálogo tratar uma mensagem de teclado.
pub fn after(dialog: HWND, msg: &MSG) {
    if msg.message == WM_KEYDOWN {
        follow_focus(dialog);
    }
}

/// Clique ou arrasto numa das barras.
fn bar_moved(dialog: HWND, which: SCROLLBAR_CONSTANTS, action: usize) {
    let Some(fit) = state(dialog) else { return };
    let mut info = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..Default::default() };
    let _ = unsafe { GetScrollInfo(dialog, which, &mut info) };
    let now = if which == SB_VERT { fit.offset.1 } else { fit.offset.0 };
    let page = info.nPage as i32 * 9 / 10;
    let to = match action {
        0 => now - fit.line,
        1 => now + fit.line,
        2 => now - page,
        3 => now + page,
        4 | 5 => info.nTrackPos,
        6 => 0,
        7 => info.nMax,
        _ => return,
    };
    scroll_to(dialog, if which == SB_VERT { (fit.offset.0, to) } else { (to, fit.offset.1) });
}

unsafe extern "system" fn guard(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        // Sem controle de origem, é a barra da própria caixa.
        WM_VSCROLL | WM_HSCROLL if lparam.0 == 0 => {
            bar_moved(hwnd, if msg == WM_VSCROLL { SB_VERT } else { SB_HORZ }, wparam.0 & 0xFFFF);
            return LRESULT(0);
        }
        // Outra resolução, outra barra de tarefas ou outro monitor.
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_EXITSIZEMOVE => resize(hwnd, msg == WM_EXITSIZEMOVE),
        WM_NCDESTROY => {
            FITS.with_borrow_mut(|list| list.retain(|f| f.dialog != hwnd.0 as isize));
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(guard), SUBCLASS) };
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cabe_sem_barras() {
        assert_eq!(size((800, 600), (1000, 700), (17, 17)), ((800, 600), (false, false)));
        assert_eq!(size((800, 600), (800, 600), (17, 17)), ((800, 600), (false, false)));
    }

    /// Nunca maior que o espaço; e o que não cabe tem sempre a sua barra.
    #[test]
    fn nunca_sai_da_tela() {
        for full in [(800, 600), (300, 900), (1200, 300), (1200, 900)] {
            for room in [(1920, 1040), (1366, 728), (1093, 550), (800, 600), (801, 599), (640, 440), (310, 200)] {
                let ((w, h), (horizontal, vertical)) = size(full, room, (17, 17));
                assert!(w <= room.0 && h <= room.1, "{full:?} em {room:?}");
                let seen = (w - if vertical { 17 } else { 0 }, h - if horizontal { 17 } else { 0 });
                assert!(horizontal || seen.0 >= full.0, "{full:?} em {room:?}: largura escondida sem barra");
                assert!(vertical || seen.1 >= full.1, "{full:?} em {room:?}: altura escondida sem barra");
            }
        }
    }

    #[test]
    fn o_foco_vem_para_a_vista() {
        assert_eq!(reveal(0, 10, 30, 100), 0);
        assert_eq!(reveal(0, 150, 170, 100), 70);
        assert_eq!(reveal(70, 20, 40, 100), 20);
        assert_eq!(reveal(0, 50, 250, 100), 50, "maior que a vista: começa do alto");
    }
}
