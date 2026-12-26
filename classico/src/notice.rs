//! O aviso na tela: um balão ao lado da bandeja. É nosso, e não o do Windows,
//! porque este só existe do 2000 em diante; assim todos avisam do mesmo jeito.

use alloc::string::String;

use crate::app::with;
use crate::aw;
use crate::cell::Global;
use crate::draw::Frame;
use crate::limits::Alert;
use crate::text::{tr, z};
use crate::ui::*;
use crate::win::*;

pub const CLASS: &str = "ExploreYourSystemClassicoAviso";
/// Quantos segundos fica, contados de quando a pessoa mexe no mouse: quem está
/// longe do computador encontra o aviso ao voltar.
const STAYS: u32 = 15;

struct Shown {
    window: H,
    alert: Alert,
    mouse: Point,
    /// Os segundos que passaram, desde que há alguém ali.
    seen: Option<u32>,
}

static SHOWN: Global<Option<Shown>> = Global::new(None);

fn shown<R>(work: impl FnOnce(&mut Shown) -> R) -> Option<R> {
    SHOWN.try_with(|s| s.as_mut().map(work)).flatten()
}

/// A medida em uma tela comum: a margem, a largura e o lado do "×".
const MARGIN: i32 = 10;
const WIDTH: i32 = 300;
const CROSS: i32 = 14;

/// Mostra o próximo aviso, se há um esperando e nenhum na tela.
pub fn next() {
    if shown(|_| ()).is_some() {
        return;
    }
    let Some((window, alert, font, bold, unit)) = with(|app| (!app.alerts.is_empty()).then(|| (app.notice, app.alerts.remove(0), app.font, app.bold, app.unit))).flatten() else { return };
    let s = |v: i32| v * unit / 13;
    let mut mouse = Point::default();
    unsafe {
        GetCursorPos(&mut mouse);
        let dc = GetDC(window);
        let title = write(dc, bold, Rect::new(0, 0, s(WIDTH - MARGIN * 2 - CROSS - 4), 0), &tr(alert.title), true);
        let text = write(dc, font, Rect::new(0, 0, s(WIDTH - MARGIN * 2), 0), &alert.text, true);
        ReleaseDC(window, dc);
        let height = title + text + s(MARGIN * 2 + 4);
        // No canto em que a barra de tarefas deixa a bandeja: embaixo à direita,
        // ou em cima se ela está em cima, ou à esquerda se está à esquerda.
        let (work, edge) = (work_area(), s(6));
        let left = if work.left > 0 { work.left + edge } else { work.right - s(WIDTH) - edge };
        let top = if work.top > 0 { work.top + edge } else { work.bottom - height - edge };
        SHOWN.set(Some(Shown { window, alert, mouse, seen: None }));
        SetWindowPos(window, -1, left, top, s(WIDTH), height, 0x10 | 0x40);
        InvalidateRect(window, core::ptr::null(), 0);
        SetTimer(window, 1, 1000, 0);
        MessageBeep(0x30);
    }
}

/// Escreve em quantas linhas precisar, ou só mede. Devolve a altura.
unsafe fn write(dc: H, font: H, mut area: Rect, text: &str, only_measure: bool) -> i32 {
    let text = z(text);
    unsafe {
        let before = SelectObject(dc, font);
        // DT_WORDBREAK e DT_NOPREFIX; e DT_CALCRECT para medir.
        aw!(DrawTextA / DrawTextW(dc, text.ptr(), -1, &mut area, 0x10 | 0x800 | if only_measure { 0x400 } else { 0 }));
        SelectObject(dc, before);
    }
    area.height()
}

/// A altura que um texto pede, nesta largura.
pub fn height(window: H, font: H, width: i32, text: &str) -> i32 {
    unsafe {
        let dc = GetDC(window);
        let tall = write(dc, font, Rect::new(0, 0, width, 0), text, true);
        ReleaseDC(window, dc);
        tall
    }
}

/// A largura de um texto numa linha só, com "&" de tecla de atalho ou sem.
pub fn span(window: H, font: H, text: &str) -> i32 {
    let (text, mut area) = (z(text), Rect::default());
    unsafe {
        let dc = GetDC(window);
        let before = SelectObject(dc, font);
        aw!(DrawTextA / DrawTextW(dc, text.ptr(), -1, &mut area, 0x400 | 0x20));
        SelectObject(dc, before);
        ReleaseDC(window, dc);
    }
    area.width()
}

fn cross(unit: i32, width: i32) -> Rect {
    let s = |v: i32| v * unit / 13;
    Rect::new(width - s(CROSS + 5), s(5), width - s(5), s(CROSS + 5))
}

fn dismiss() -> Option<Alert> {
    let gone = SHOWN.with(|s| s.take())?;
    unsafe {
        KillTimer(gone.window, 1);
        ShowWindow(gone.window, 0);
    }
    Some(gone.alert)
}

/// Leva à linha de que o aviso fala.
fn show(alert: &Alert) {
    let dialog = front_dialog();
    if dialog != 0 {
        // Há uma pergunta aberta: ela vem antes.
        unsafe { SetForegroundWindow(dialog) };
        return;
    }
    crate::window::open();
    if with(|app| app.page) != Some(alert.page) {
        crate::window::select(alert.page);
    }
    crate::window::choose(&alert.key);
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    match message {
        0x0F => unsafe { paint(window) },
        0x14 => return 1,
        // Um clique não tira a pessoa do que está fazendo antes da hora.
        0x21 => return 3,
        0x113 => {
            let mut at = Point::default();
            unsafe {
                GetCursorPos(&mut at);
                // Continua por cima das outras, sem ir para a frente nem se mexer.
                SetWindowPos(window, -1, 0, 0, 0, 0, 0x13);
            }
            let over = shown(|s| {
                if s.seen.is_some() || (at.x, at.y) != (s.mouse.x, s.mouse.y) {
                    s.seen = Some(s.seen.unwrap_or(0) + 1);
                }
                s.seen.unwrap_or(0) >= STAYS
            });
            if over == Some(true) {
                dismiss();
                next();
            }
        }
        0x202 => {
            let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
            let area = cross(with(|app| app.unit).unwrap_or(13), client(window).right);
            let closing = x >= area.left && y <= area.bottom;
            let alert = dismiss();
            if let Some(alert) = alert.filter(|_| !closing) {
                show(&alert);
            }
            next();
        }
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

unsafe fn paint(window: H) {
    unsafe {
        let mut paint: Paint = core::mem::zeroed();
        let dc = BeginPaint(window, &mut paint);
        let all = client(window);
        let (title, text) = shown(|s| (tr(s.alert.title), s.alert.text.clone())).unwrap_or((String::new(), String::new()));
        if let Some((font, bold, unit)) = with(|app| (app.font, app.bold, app.unit)) {
            let s = |v: i32| v * unit / 13;
            // As cores das dicas deste Windows.
            let (back, ink) = (rgb(GetSysColor(24)), rgb(GetSysColor(23)));
            let frame = Frame::new(dc, all, back);
            frame.frame(all, ink);
            let area = cross(unit, all.right);
            SetTextColor(frame.dc, rgb(ink));
            let inside = Rect::new(s(MARGIN), s(MARGIN), all.right - s(MARGIN), all.bottom);
            let below = write(frame.dc, bold, Rect { right: area.left - s(4), ..inside }, &title, true);
            write(frame.dc, bold, Rect { right: area.left - s(4), ..inside }, &title, false);
            write(frame.dc, font, Rect { top: inside.top + below + s(4), ..inside }, &text, false);
            frame.text(bold, area, "x", ink, 1);
            frame.show();
        }
        EndPaint(window, &paint);
    }
}
