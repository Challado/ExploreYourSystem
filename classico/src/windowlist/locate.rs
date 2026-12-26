//! Achar uma janela na tela: a moldura que aparece um instante em volta dela, e trazê-la de
//! volta quando ficou onde nenhum monitor alcança.

use alloc::vec::Vec;

use super::{area_of, monitor_of};
use crate::ui;
use crate::win::*;

const LINE: i32 = 5;
const CLASS: &str = "ExploreYourSystemMoldura";

unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    unsafe {
        if message == 0x113 {
            KillTimer(window, 1);
            DestroyWindow(window);
            return 0;
        }
        crate::aw!(DefWindowProcA / DefWindowProcW(window, message, w, l))
    }
}

/// Mostra por um instante onde a janela está. `false` = ela não está à vista.
pub fn point_out(window: H) -> bool {
    let area = area_of(window);
    let (width, height) = (area.width(), area.height());
    if unsafe { IsWindowVisible(window) == 0 || IsIconic(window) != 0 } || lost(&area) || width <= 2 * LINE || height <= 2 * LINE {
        return false;
    }
    // A cor do que está escolhido. Da segunda vez a classe já existe, e está certo falhar.
    ui::class(CLASS, call, 0, 14);
    let frame = ui::window(CLASS, "", 0x8000_0000, 0x88, area, 0, 0);
    unsafe {
        let (whole, hole) = (CreateRectRgn(0, 0, width, height), CreateRectRgn(LINE, LINE, width - LINE, height - LINE));
        // `RGN_DIFF`: só a borda. Depois a região é do Windows.
        CombineRgn(whole, whole, hole, 4);
        DeleteObject(hole);
        SetWindowRgn(frame, whole, 1);
        // Na frente de todas, sem tirar o teclado de ninguém.
        SetWindowPos(frame, -1, 0, 0, 0, 0, 0x53);
        SetTimer(frame, 1, 1800, 0);
    }
    true
}

/// A área de trabalho de um monitor, sem a barra de tarefas.
fn room(monitor: H) -> Option<Rect> {
    let mut about = [40u32, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    (unsafe { GetMonitorInfoA(monitor, about.as_mut_ptr()) } != 0).then(|| Rect::new(about[5] as i32, about[6] as i32, about[7] as i32, about[8] as i32))
}

/// Os monitores, da esquerda para a direita; o 95 e o NT 4 só sabem de um.
fn monitors() -> Vec<Rect> {
    let mut list: Vec<H> = Vec::new();
    unsafe { EnumDisplayMonitors(0, 0, monitor_of, &mut list as *mut _ as isize) };
    let mut areas: Vec<Rect> = list.into_iter().filter_map(room).collect();
    if areas.is_empty() {
        areas.push(unsafe { Rect::new(0, 0, GetSystemMetrics(0), GetSystemMetrics(1)) });
    }
    areas.sort_by_key(|area| (area.left, area.top));
    areas
}

pub fn many_monitors() -> bool {
    monitors().len() > 1
}

/// Está num lugar que nenhum monitor mostra?
pub fn lost(area: &Rect) -> bool {
    !monitors().iter().any(|screen| area.left < screen.right && area.right > screen.left && area.top < screen.bottom && area.bottom > screen.top)
}

/// Traz a janela para dentro do monitor mais próximo dela.
pub fn bring(window: H) {
    let area = area_of(window);
    let near = room(unsafe { MonitorFromRect(&area, 2) }).unwrap_or_else(|| monitors()[0]);
    put(window, inside(&area, &near));
}

/// Passa a janela para o monitor seguinte, no mesmo lugar relativo.
pub fn next_monitor(window: H) {
    let (area, list, whole) = (area_of(window), monitors(), unsafe { IsZoomed(window) } != 0);
    let (x, y) = ((area.left + area.right) / 2, (area.top + area.bottom) / 2);
    let here = list.iter().position(|m| x >= m.left && x < m.right && y >= m.top && y < m.bottom).unwrap_or(0);
    let (from, to) = (list[here], list[(here + 1) % list.len()]);
    if list.len() > 1 {
        let (left, top) = (area.left - from.left + to.left, area.top - from.top + to.top);
        put(window, inside(&Rect::new(left, top, left + area.width(), top + area.height()), &to));
        if whole {
            unsafe { ShowWindow(window, 3) };
        }
    }
}

/// O mesmo tamanho, empurrado para dentro de uma área; o que não cabe começa no canto dela.
fn inside(area: &Rect, screen: &Rect) -> (i32, i32) {
    let fit = |start: i32, end: i32, low: i32, high: i32| start.min(high - (end - start)).max(low);
    (fit(area.left, area.right, screen.left, screen.right), fit(area.top, area.bottom, screen.top, screen.bottom))
}

fn put(window: H, (x, y): (i32, i32)) {
    unsafe {
        // Minimizada ou maximizada não se move: volta antes ao tamanho normal.
        if IsIconic(window) != 0 || IsZoomed(window) != 0 {
            ShowWindow(window, 9);
        }
        SetWindowPos(window, 0, x, y, 0, 0, 0x15);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn de_volta_para_a_tela() {
        let screen = Rect::new(0, 0, 640, 452);
        let at = |left: i32, top: i32| Rect::new(left, top, left + 300, top + 200);
        assert_eq!(inside(&at(10, 20), &screen), (10, 20));
        assert_eq!(inside(&at(-3000, 5000), &screen), (0, 252));
        assert_eq!(inside(&Rect::new(700, -50, 1500, 700), &screen), (0, 0));
        assert!(lost(&Rect::new(-9000, -9000, -8000, -8000)) && !lost(&Rect::new(0, 0, 50, 50)));
    }
}
