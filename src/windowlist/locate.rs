//! Achar uma janela na tela: a moldura que aparece um instante em volta dela, e trazê-la de
//! volta quando ficou onde nenhum monitor alcança.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, GetSysColorBrush, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect, RGN_DIFF, SetWindowRgn, SYS_COLOR_INDEX};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, IsIconic, IsZoomed, KillTimer, RegisterClassW, SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetTimer, SetWindowPos, ShowWindowAsync, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, w};

const LINE: i32 = 6;
const LASTS_MS: u32 = 1800;

extern "system" fn frame(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_TIMER {
        unsafe {
            let _ = KillTimer(Some(hwnd), 1);
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Mostra por um instante uma moldura em volta de um lugar da tela. Não rouba o teclado, e os
/// cliques passam por ela.
pub fn point_out(area: RECT) {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if width <= 2 * LINE || height <= 2 * LINE {
        return;
    }
    let class = w!("ExploreYourSystemMoldura");
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default().into();
        // COLOR_HIGHLIGHT. Da segunda vez em diante a classe já existe, e está certo falhar.
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(frame), hInstance: instance, lpszClassName: class, hbrBackground: GetSysColorBrush(SYS_COLOR_INDEX(13)), ..Default::default() });
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
        let Ok(window) = CreateWindowExW(ex, class, None, WS_POPUP, area.left, area.top, width, height, None, None, Some(instance), None) else { return };
        let _ = crate::actions::set_opacity(window, 90);
        let (whole, hole) = (CreateRectRgn(0, 0, width, height), CreateRectRgn(LINE, LINE, width - LINE, height - LINE));
        CombineRgn(Some(whole), Some(whole), Some(hole), RGN_DIFF);
        let _ = DeleteObject(hole.into());
        // A região passa a ser do Windows.
        SetWindowRgn(window, Some(whole), true);
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE | SWP_SHOWWINDOW | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE);
        SetTimer(Some(window), 1, LASTS_MS, None);
    }
}

fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: o vetor é o logo abaixo, vivo durante a enumeração.
        unsafe {
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                (*(list.0 as *mut Vec<RECT>)).push(info.rcWork);
            }
        }
        BOOL::from(true)
    }
    let mut list: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut list as *mut Vec<RECT> as isize));
    }
    // Da esquerda para a direita, para "o outro" ser sempre o seguinte.
    list.sort_by_key(|area| (area.left, area.top));
    list
}

pub fn many_monitors() -> bool {
    monitors().len() > 1
}

/// Está num lugar que nenhum monitor mostra?
pub fn lost(area: &RECT) -> bool {
    unsafe { MonitorFromRect(area, MONITOR_DEFAULTTONULL) }.is_invalid()
}

/// Traz a janela para dentro do monitor mais próximo dela.
pub fn bring(hwnd: HWND) {
    let area = super::place(hwnd);
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if unsafe { GetMonitorInfoW(MonitorFromRect(&area, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool() {
        put(hwnd, inside(&area, &info.rcWork));
    }
}

/// Passa a janela para o monitor seguinte, no mesmo lugar relativo.
pub fn next_monitor(hwnd: HWND) {
    let (area, list) = (super::place(hwnd), monitors());
    let middle = ((area.left + area.right) / 2, (area.top + area.bottom) / 2);
    let here = list.iter().position(|m| middle.0 >= m.left && middle.0 < m.right && middle.1 >= m.top && middle.1 < m.bottom).unwrap_or(0);
    let (Some(from), Some(to)) = (list.get(here), list.get((here + 1) % list.len().max(1))) else { return };
    if list.len() < 2 {
        return;
    }
    let moved = RECT { left: area.left - from.left + to.left, top: area.top - from.top + to.top, right: area.right - from.left + to.left, bottom: area.bottom - from.top + to.top };
    let whole = unsafe { IsZoomed(hwnd) }.as_bool();
    put(hwnd, inside(&moved, to));
    if whole {
        crate::actions::show_window(hwnd, 3); // SW_MAXIMIZE
    }
}

/// O mesmo tamanho, empurrado para dentro de uma área; o que não cabe começa no canto dela.
fn inside(area: &RECT, screen: &RECT) -> (i32, i32) {
    let fit = |start: i32, end: i32, low: i32, high: i32| start.min(high - (end - start)).max(low);
    (fit(area.left, area.right, screen.left, screen.right), fit(area.top, area.bottom, screen.top, screen.bottom))
}

fn put(hwnd: HWND, (x, y): (i32, i32)) {
    unsafe {
        // Minimizada ou maximizada não se move: volta antes ao tamanho normal.
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let _ = SetWindowPos(hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn de_volta_para_a_tela() {
        let screen = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        let at = |left: i32, top: i32| RECT { left, top, right: left + 800, bottom: top + 600 };
        assert_eq!(inside(&at(100, 100), &screen), (100, 100));
        assert_eq!(inside(&at(-3000, 5000), &screen), (0, 440));
        // Maior que a tela: o canto de cima, onde está a barra de título, fica à vista.
        assert_eq!(inside(&RECT { left: 2000, top: -50, right: 5000, bottom: 1500 }, &screen), (0, 0));
    }
}
