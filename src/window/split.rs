//! As divisórias da janela: a barra entre a árvore lateral e a página, a dos gráficos da
//! Rede e a do painel de informações. Arrastar muda o tamanho, dois cliques o devolvem ao
//! de sempre, e o botão direito esconde a parte. O tamanho é gravado ao soltar.

use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, GetDlgItem, GetParent, IDC_SIZENS, IDC_SIZEWE, LoadCursorW, SW_SHOWNA, SetCursor, WM_CAPTURECHANGED, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_SETCURSOR,
};

use super::*;

/// A grossura da barra, em DIPs.
pub(super) const THICK: i32 = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Split {
    /// Entre a árvore lateral e a página: a largura da árvore, em DIPs.
    Navigation,
    /// Embaixo dos gráficos da Rede: a parte da página que é deles, em milésimos.
    Network,
    /// Em cima do painel de informações: a altura dele, em DIPs.
    Info,
}

pub(super) const ALL: [Split; 3] = [Split::Navigation, Split::Network, Split::Info];
const CLASSES: [PCWSTR; 2] = [w!("ExploreYourSystemSplitV"), w!("ExploreYourSystemSplitH")];
const FIRST_ID: usize = 34;
const KEYS: [&str; 3] = ["split.nav", "split.net", "split.info"];

thread_local! {
    /// O tamanho enquanto se arrasta: ainda não gravado.
    static MOVING: std::cell::Cell<Option<(Split, i32)>> = const { std::cell::Cell::new(None) };
}

impl Split {
    fn index(self) -> usize {
        self as usize
    }

    fn vertical(self) -> bool {
        self == Split::Navigation
    }

    pub fn hwnd(self, parent: HWND) -> HWND {
        unsafe { GetDlgItem(Some(parent), (FIRST_ID + self.index()) as i32) }.unwrap_or_default()
    }

    /// O tamanho escolhido; `None` = o de sempre.
    pub fn size(self) -> Option<i32> {
        if let Some((_, size)) = MOVING.get().filter(|(split, _)| *split == self) {
            return Some(size);
        }
        with_app(|app| app.store.get(KEYS[self.index()]).and_then(|size| size.parse().ok())).flatten().filter(|size| *size > 0)
    }

    fn save(self, size: Option<i32>) {
        with_app(|app| {
            match size {
                Some(size) => app.store.set(KEYS[self.index()], size),
                None => app.store.remove(KEYS[self.index()]),
            }
            app.store.save();
        });
    }

    /// Mostra a barra ali, ou a esconde.
    pub fn place(self, parent: HWND, area: Option<RECT>) {
        let bar = self.hwnd(parent);
        unsafe {
            if let Some(r) = area {
                let _ = MoveWindow(bar, r.left, r.top, r.right - r.left, r.bottom - r.top, true);
            }
            let _ = ShowWindow(bar, if area.is_some() { SW_SHOWNA } else { SW_HIDE });
        }
    }
}

/// O que cabe entre o mínimo desta parte e o da outra. Numa janela pequena demais para os
/// dois, metade para cada uma: nenhuma some.
pub(super) fn fit(wanted: i32, room: i32, least: i32, other: i32) -> i32 {
    if room < least + other { (room / 2).max(0) } else { wanted.clamp(least, room - other) }
}

pub(super) unsafe fn create(parent: HWND, instance: HINSTANCE) {
    for (class, cursor) in CLASSES.into_iter().zip([IDC_SIZEWE, IDC_SIZENS]) {
        unsafe {
            // Na segunda abertura a classe já existe e o registro falha: tudo bem.
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: LoadCursorW(None, cursor).unwrap_or_default(),
                hbrBackground: GetSysColorBrush(windows::Win32::Graphics::Gdi::COLOR_3DLIGHT),
                lpszClassName: class,
                ..Default::default()
            });
        }
    }
    for split in ALL {
        let class = CLASSES[usize::from(!split.vertical())];
        let id = HMENU((FIRST_ID + split.index()) as *mut c_void);
        let _ = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WS_CHILD, 0, 0, 0, 0, Some(parent), Some(id), Some(instance), None) };
    }
}

/// Põe tudo no lugar e pinta de novo: o Windows leva junto o que já estava pintado nos controles que
/// andam, e sobraria um pedaço do lugar antigo.
fn arrange(parent: HWND) {
    use windows::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow};
    layout(parent);
    let _ = unsafe { RedrawWindow(Some(parent), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW) };
}

/// Todas as barras voltam ao lugar de sempre.
pub(super) fn restore(parent: HWND) {
    ALL.into_iter().for_each(|split| split.save(None));
    if !parent.is_invalid() {
        arrange(parent);
    }
}

/// Alguma está fora do lugar de sempre?
pub(super) fn moved() -> bool {
    ALL.into_iter().any(|split| split.size().is_some())
}

/// O tamanho que põe a barra sob o mouse (`at`: na janela principal).
fn dragged(split: Split, parent: HWND, at: i32) -> i32 {
    let dpi = unsafe { GetDpiForWindow(parent) }.max(96) as i32;
    let half = THICK * dpi / 192;
    match split {
        Split::Navigation => (at - half) * 96 / dpi,
        Split::Info => {
            let mut area = RECT::default();
            let panel = unsafe { GetDlgItem(Some(parent), panel::ID_INFO as i32) }.unwrap_or_default();
            let mut foot = POINT::default();
            unsafe {
                let _ = GetClientRect(panel, &mut area);
                foot.y = area.bottom;
                let _ = ClientToScreen(panel, &mut foot);
                let _ = ScreenToClient(parent, &mut foot);
            }
            (foot.y - at - half) * 96 / crate::ui::scale(dpi as u32)
        }
        Split::Network => {
            let (top, room) = with_app(|app| app.window.as_ref().map(|w| w.split_room)).flatten().unwrap_or((0, 1));
            (at - half - top) * 1000 / room.max(1)
        }
    }
    .max(1)
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let parent = unsafe { GetParent(hwnd) }.unwrap_or_default();
    let Some(split) = ALL.into_iter().find(|split| split.hwnd(parent) == hwnd) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    match msg {
        WM_LBUTTONDOWN => {
            unsafe { SetCapture(hwnd) };
            LRESULT(0)
        }
        WM_MOUSEMOVE if unsafe { GetCapture() } == hwnd => {
            let mut at = POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 };
            unsafe {
                let _ = ClientToScreen(hwnd, &mut at);
                let _ = ScreenToClient(parent, &mut at);
            }
            let size = dragged(split, parent, if split.vertical() { at.x } else { at.y });
            if MOVING.replace(Some((split, size))) != Some((split, size)) {
                arrange(parent);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some((_, size)) = MOVING.take() {
                split.save(Some(size));
                arrange(parent);
            }
            let _ = unsafe { ReleaseCapture() };
            LRESULT(0)
        }
        // Outro tomou o mouse no meio do arrasto: fica como estava.
        WM_CAPTURECHANGED => {
            if MOVING.take().is_some() {
                arrange(parent);
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
            let _ = unsafe { ReleaseCapture() };
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let shape = if split.vertical() { IDC_SIZEWE } else { IDC_SIZENS };
            unsafe { SetCursor(LoadCursorW(None, shape).ok()) };
            LRESULT(1)
        }
        WM_LBUTTONDBLCLK => {
            split.save(None);
            arrange(parent);
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            on_menu(split, parent, POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn on_menu(split: Split, parent: HWND, at: POINT) {
    const OWN: usize = 1;
    const EVERY: usize = 2;
    const HIDE: usize = 3;
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, on: bool| {
            let _ = AppendMenuW(menu, if on { MF_STRING } else { MF_STRING | MF_GRAYED }, id, PCWSTR(localized(text).as_ptr()));
        };
        add(OWN, "Restaurar esta divisória", split.size().is_some());
        add(EVERY, RESTORE_SPLITS, moved());
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        match split {
            Split::Navigation => add(HIDE, "Navegar por a&bas", true),
            Split::Info => add(HIDE, "Ocultar as informações do arquivo", true),
            Split::Network => {
                if let Some(view) = with_app(|app| app.window.as_ref().map(|w| w.perf.net.clone())).flatten() {
                    crate::perf::parts_menu(menu, &view);
                }
            }
        }
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, parent, None).0 as usize;
        let _ = DestroyMenu(menu);
        command
    };
    match chosen {
        0 => {}
        OWN => {
            split.save(None);
            arrange(parent);
        }
        EVERY => restore(parent),
        HIDE if split == Split::Navigation => tables::set_navigation(false),
        HIDE => {
            if let Some(index) = SWITCHES.iter().position(|switch| switch.key == FILE_INFO_KEY) {
                set_switch(index, false);
            }
        }
        part => {
            if let Some(perf) = with_app(|app| app.window.as_ref().map(|w| w.perf.hwnd)).flatten() {
                crate::perf::command(perf, part);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nenhuma_parte_some() {
        assert_eq!((fit(400, 1000, 120, 300), fit(10, 1000, 120, 300), fit(990, 1000, 120, 300)), (400, 120, 700));
        assert_eq!((fit(400, 300, 120, 300), fit(5, 0, 120, 300), fit(5, -8, 120, 300)), (150, 0, 0));
    }

    #[test]
    fn cada_barra_tem_a_sua_chave() {
        for (i, split) in ALL.into_iter().enumerate() {
            assert_eq!(split.index(), i);
        }
        assert_eq!(KEYS.iter().collect::<std::collections::HashSet<_>>().len(), ALL.len());
    }
}
