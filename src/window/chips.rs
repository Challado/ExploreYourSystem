//! A faixa de filtros rápidos acima da lista: o título de cada faceta e os
//! seus botões, quebrando linha quando não cabem. É a mesma na lista de
//! processos, nas seções em tabela e na página Rede. O que mostrar vem de
//! `crate::filters` (e de `perf::NetView::views`); o clique vira `WM_CHIP`
//! para a janela principal, que muda a escolha e relê.
//!
//! O [−] do canto direito recolhe a faixa numa linha só: "Filtros:", as
//! escolhas ativas (que continuam valendo; clicar numa delas abre a faixa) e
//! "× Limpar". O [+] abre de novo.
//!
//! Desenhada com `crate::canvas` (Direct2D): pela placa de vídeo quando a
//! opção de desenho pela GPU está ligada. As medidas são em DIPs.
//!
//! O estado fica aqui, fora do `App`: pintar e medir não pegam o empréstimo.

use std::cell::RefCell;

use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetParent, IDC_ARROW, IDC_HAND, LoadCursorW, PostMessageW, SetCursor, WM_APP, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT,
    WM_SETCURSOR,
};

use super::*;
use crate::canvas::{Align, Canvas, Frame};
use crate::filters::View;

pub(super) const ID_CHIPS: usize = 32;
pub(super) const CHIPS_CLASS: PCWSTR = w!("ExploreYourSystemChips");
/// Clique num botão: wparam = a faceta na faixa (índice em `View`), lparam = o botão.
/// `TOGGLE` e `CLEAR` no wparam: recolher/exibir a faixa e limpar as escolhas.
pub(super) const WM_CHIP: u32 = WM_APP + 22;
pub(super) const TOGGLE: usize = usize::MAX;
pub(super) const CLEAR: usize = usize::MAX - 1;
/// Onde fica gravado se a faixa está recolhida.
pub(super) const COLLAPSED_KEY: &str = "filters.collapsed";
const WM_MOUSELEAVE: u32 = 0x02A3;

// Cores (0xRRGGBB), as mesmas da Performance.
const BACK: u32 = 0xFFFFFF;
const BLUE: u32 = 0x1C6FB5;
const BORDER: u32 = 0xB8C7D6;
const FACE: u32 = 0xF2F6FA;
const HOVER: u32 = 0xDCE8F5;
const TEXT: u32 = 0x1F1F1F;
const DIM: u32 = 0x5C5C5C;
const FAINT: u32 = 0xA0A0A0;
const LINE: u32 = 0xE5E5E5;
const WHITE: u32 = 0xFFFFFF;
const COUNT_ON_BLUE: u32 = 0xC8DCF0;

/// Medidas em DIPs.
const FONT: f32 = 12.0;
const CHIP_HEIGHT: f32 = 22.0;
const ROW_STEP: f32 = 26.0;
const TOP: f32 = 6.0;
const MARGIN: f32 = 8.0;
const PAD: f32 = 9.0;
const GAP: f32 = 5.0;
const FACET_GAP: f32 = 14.0;
const MIN_CHIP: f32 = 46.0;
/// Lado do botão [+]/[−] do canto.
const TOGGLE_SIZE: f32 = 16.0;
const CLEAR_LABEL: &str = "× Limpar";

/// O que cada botão da faixa faz.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    /// Um valor de uma faceta (faceta na faixa, botão).
    Chip(usize, usize),
    /// Recolher ou exibir a faixa.
    Toggle,
    /// Recolhida: uma escolha ativa (faceta na faixa); clicar abre a faixa.
    Active(usize),
    /// Desfazer todas as escolhas.
    Clear,
}

#[derive(Clone, Copy, Default)]
struct Area {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Area {
    fn row(left: f32, top: f32, width: f32) -> Self {
        Self { left, top, right: left + width, bottom: top + CHIP_HEIGHT }
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

#[derive(Default)]
struct Bar {
    hwnd: HWND,
    canvas: Option<Canvas>,
    views: Vec<View>,
    /// Recolhida: uma linha só, com as escolhas ativas.
    collapsed: bool,
    /// Onde ficou cada botão.
    hits: Vec<(Area, Target)>,
    /// Onde ficou cada título: (retângulo, faceta na faixa).
    titles: Vec<(Area, usize)>,
    /// Recolhida: onde fica o texto "Filtros:".
    caption: Option<Area>,
    /// Largura (a do leiaute) e altura calculada, em pixels.
    width: i32,
    height: i32,
    hover: Option<Target>,
}

thread_local! {
    static BAR: RefCell<Bar> = RefCell::new(Bar::default());
}

/// O texto do botão de cada escolha ativa ("Tipo: Serviço"), por faceta na faixa.
fn active(views: &[View]) -> Vec<(usize, String)> {
    views
        .iter()
        .enumerate()
        .filter(|(_, view)| view.filter)
        .filter_map(|(v, view)| {
            let chip = view.chips.iter().find(|c| c.selected && !c.value.is_empty())?;
            Some((v, if view.toggle { chip.label.clone() } else { format!("{} {}", view.title, chip.label) }))
        })
        .collect()
}

/// Recolhida, o texto antes das escolhas ativas.
fn caption(any: bool) -> &'static str {
    if any { "Filtros:" } else { "Filtros: nenhum" }
}

/// A contagem de um botão, em texto ("1.234").
fn count_text(count: usize) -> String {
    crate::perf::thousands(count as u64)
}

fn scale(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0
}

/// Registra a classe e cria a faixa (escondida até haver botões).
/// Solta o alvo de desenho (a opção da GPU mudou).
pub(super) fn release() {
    BAR.with_borrow_mut(|bar| {
        if let Some(canvas) = bar.canvas.as_mut() {
            canvas.release();
        }
    });
}

pub(super) fn create(parent: HWND, instance: HINSTANCE) -> Option<HWND> {
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CHIPS_CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CHIPS_CLASS,
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            0,
            0,
            Some(parent),
            Some(HMENU(ID_CHIPS as *mut c_void)),
            Some(instance),
            None,
        )
        .ok()?;
        BAR.with_borrow_mut(|bar| *bar = Bar { hwnd, canvas: Canvas::new(), ..Default::default() });
        Some(hwnd)
    }
}

/// Troca os botões. Devolve se a altura mudou (a janela refaz o leiaute).
pub(super) fn set(views: Vec<View>) -> bool {
    update(|bar| {
        if bar.views == views {
            return false;
        }
        bar.views = views;
        true
    })
}

/// Recolhe ou exibe a faixa. Devolve se a altura mudou.
pub(super) fn set_collapsed(collapsed: bool) -> bool {
    update(|bar| std::mem::replace(&mut bar.collapsed, collapsed) != collapsed)
}

/// Muda o estado; se mudou, refaz o leiaute e repinta. Devolve se a altura mudou.
fn update(change: impl FnOnce(&mut Bar) -> bool) -> bool {
    let (hwnd, changed) = BAR.with_borrow_mut(|bar| {
        if !change(bar) {
            return (bar.hwnd, None);
        }
        bar.hover = None;
        let before = bar.height;
        arrange(bar);
        (bar.hwnd, Some(bar.height != before))
    });
    if changed.is_some() {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
    changed == Some(true)
}

pub(super) fn collapsed() -> bool {
    BAR.with_borrow(|bar| bar.collapsed)
}

/// Põe a faixa no alto da lista e devolve a altura que ela ocupa, em pixels
/// (0 quando escondida ou sem botões).
pub(super) fn place(left: i32, top: i32, width: i32, visible: bool) -> i32 {
    let (hwnd, height) = BAR.with_borrow_mut(|bar| {
        if bar.width != width {
            bar.width = width;
            arrange(bar);
        }
        (bar.hwnd, if visible { bar.height } else { 0 })
    });
    unsafe {
        let _ = MoveWindow(hwnd, left, top, width, height, true);
        let _ = ShowWindow(hwnd, if height > 0 { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
    height
}

/// Mede e distribui os botões na largura atual; calcula a altura.
fn arrange(bar: &mut Bar) {
    bar.hits.clear();
    bar.titles.clear();
    bar.caption = None;
    if bar.views.is_empty() || bar.width <= 0 || bar.hwnd.is_invalid() {
        bar.height = 0;
        return;
    }
    let Some(canvas) = bar.canvas.as_mut() else {
        bar.height = 0;
        return;
    };
    let zoom = scale(bar.hwnd);
    let width = bar.width as f32 / zoom;
    // O botão [+]/[−] fica no canto direito da primeira linha; os outros
    // botões não passam dele.
    let corner = width - MARGIN - TOGGLE_SIZE;
    let toggle_top = TOP + (CHIP_HEIGHT - TOGGLE_SIZE) / 2.0;
    bar.hits.push((Area { left: corner, top: toggle_top, right: corner + TOGGLE_SIZE, bottom: toggle_top + TOGGLE_SIZE }, Target::Toggle));
    let (left, right) = (MARGIN, corner - 8.0);
    let (mut x, mut y) = (left, TOP);
    let space = canvas.measure(" ", FONT, false);
    // Põe um botão de `width` (com `before` de título na frente) na linha,
    // quebrando se não cabe; devolve onde ficou o título e o botão.
    let put = |x: &mut f32, y: &mut f32, width: f32, before: f32| -> (f32, Area) {
        if *x + before + width > right && *x > left {
            (*x, *y) = (left, *y + ROW_STEP);
        }
        let title_at = *x;
        *x += before;
        let width = width.min(right - *x).max(MIN_CHIP);
        let area = Area::row(*x, *y, width);
        *x += width + GAP;
        (title_at, area)
    };
    let chosen = active(&bar.views);
    if bar.collapsed {
        // Recolhida: só as escolhas ativas, para lembrar que há filtro.
        let width = canvas.measure(caption(!chosen.is_empty()), FONT, false) + 6.0;
        bar.caption = Some(Area::row(x, y, width));
        x += width;
        for (v, label) in &chosen {
            let width = (canvas.measure(label, FONT, false).min(320.0) + 2.0 * PAD).max(MIN_CHIP);
            let (_, area) = put(&mut x, &mut y, width, 0.0);
            bar.hits.push((area, Target::Active(*v)));
        }
    } else {
        for (v, view) in bar.views.iter().enumerate() {
            // Facetas seguidas com o mesmo título ("Mostrar:") dividem um título só.
            let repeated = v > 0 && bar.views[v - 1].title == view.title;
            if repeated {
                x -= FACET_GAP - GAP;
            }
            let title = if repeated { 0.0 } else { canvas.measure(&view.title, FONT, false) + 6.0 };
            for (c, chip) in view.chips.iter().enumerate() {
                let label = canvas.measure(&chip.label, FONT, false).min(260.0);
                let count = if view.counted { space + canvas.measure(&count_text(chip.count), FONT, false) } else { 0.0 };
                let width = (label + count + 2.0 * PAD).max(MIN_CHIP);
                // O título anda junto com o primeiro botão.
                let before = if c == 0 { title } else { 0.0 };
                let (title_at, area) = put(&mut x, &mut y, width, before);
                if c == 0 && !repeated {
                    bar.titles.push((Area::row(title_at, area.top, title), v));
                }
                bar.hits.push((area, Target::Chip(v, c)));
            }
            x += FACET_GAP - GAP;
        }
    }
    if !chosen.is_empty() {
        let width = (canvas.measure(CLEAR_LABEL, FONT, false) + 2.0 * PAD).max(MIN_CHIP);
        let (_, area) = put(&mut x, &mut y, width, 0.0);
        bar.hits.push((area, Target::Clear));
    }
    bar.height = ((y + CHIP_HEIGHT + 7.0) * zoom).ceil() as i32;
}

/// Um botão: borda e fundo (ou azul, se escolhido).
fn chip_face(f: &Frame, r: &Area, selected: bool, hover: bool) {
    if selected {
        f.fill(r.left, r.top, r.right, r.bottom, BLUE);
    } else {
        f.fill(r.left, r.top, r.right, r.bottom, if hover { HOVER } else { FACE });
        f.outline(r.left, r.top, r.right, r.bottom, BORDER, 1.0);
    }
}

fn paint(hwnd: HWND) {
    BAR.with_borrow_mut(|bar| {
        let Bar { canvas, views, hits, titles, caption: caption_at, collapsed, hover, .. } = bar;
        let Some(canvas) = canvas.as_mut() else {
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
            return;
        };
        let space = canvas.measure(" ", FONT, false);
        // As larguras das contagens, medidas antes: o quadro empresta o canvas.
        let counts: Vec<f32> = hits
            .iter()
            .map(|(_, target)| match *target {
                Target::Chip(v, c) if views[v].counted => canvas.measure(&count_text(views[v].chips[c].count), FONT, false),
                _ => 0.0,
            })
            .collect();
        let chosen = active(views);
        let (collapsed, hover) = (*collapsed, *hover);
        canvas.paint(hwnd, BACK, |f| {
            f.crisp(true);
            for (r, v) in titles.iter() {
                f.text(&views[*v].title, r.left, r.top, r.right, r.bottom, DIM, FONT, false, Align::Left);
            }
            if let Some(r) = caption_at {
                f.text(caption(!chosen.is_empty()), r.left, r.top, r.right, r.bottom, DIM, FONT, false, Align::Left);
            }
            for ((r, target), count_width) in hits.iter().zip(&counts) {
                let hover = hover == Some(*target);
                let (inner_left, inner_right) = (r.left + PAD, r.right - PAD);
                match *target {
                    Target::Toggle => {
                        // Discreto: um quadradinho com + (recolhida) ou − (aberta).
                        f.fill(r.left, r.top, r.right, r.bottom, if hover { HOVER } else { WHITE });
                        f.outline(r.left, r.top, r.right, r.bottom, if hover { DIM } else { FAINT }, 1.0);
                        let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                        let arm = (r.right - r.left) / 4.0;
                        let ink = if hover { TEXT } else { DIM };
                        f.fill(cx - arm, cy - 0.5, cx + arm, cy + 0.5, ink);
                        if collapsed {
                            f.fill(cx - 0.5, cy - arm, cx + 0.5, cy + arm, ink);
                        }
                    }
                    Target::Active(v) => {
                        chip_face(f, r, true, hover);
                        let label = chosen.iter().find(|(at, _)| *at == v).map_or("", |(_, label)| label.as_str());
                        f.text(label, inner_left, r.top, inner_right, r.bottom, WHITE, FONT, false, Align::Center);
                    }
                    Target::Clear => {
                        chip_face(f, r, false, hover);
                        f.text(CLEAR_LABEL, inner_left, r.top, inner_right, r.bottom, TEXT, FONT, false, Align::Center);
                    }
                    Target::Chip(v, c) => {
                        let chip = &views[v].chips[c];
                        chip_face(f, r, chip.selected, hover);
                        if !views[v].counted {
                            let ink = if chip.selected { WHITE } else { TEXT };
                            f.text(&chip.label, inner_left, r.top, inner_right, r.bottom, ink, FONT, false, Align::Center);
                            continue;
                        }
                        // O nome e, mais claro, quantas linhas ele mostraria.
                        let (label_ink, count_ink) = match (chip.selected, chip.count) {
                            (true, _) => (WHITE, COUNT_ON_BLUE),
                            (false, 0) => (FAINT, FAINT),
                            (false, _) => (TEXT, DIM),
                        };
                        let label_right = inner_right - count_width - space;
                        f.text(&chip.label, inner_left, r.top, label_right, r.bottom, label_ink, FONT, false, Align::Center);
                        f.text(&count_text(chip.count), label_right, r.top, inner_right, r.bottom, count_ink, FONT, false, Align::Right);
                    }
                }
            }
            // Uma linha fina separa a faixa do cabeçalho da lista.
            f.fill(0.0, f.height - 1.0, f.width, f.height, LINE);
        });
    });
}

/// O botão sob o ponto (pixels da faixa).
fn hit(hwnd: HWND, lparam: LPARAM) -> Option<Target> {
    let zoom = scale(hwnd);
    let x = (lparam.0 & 0xFFFF) as i16 as f32 / zoom;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / zoom;
    BAR.with_borrow(|bar| bar.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, target)| *target))
}

fn set_hover(hwnd: HWND, hover: Option<Target>) {
    let changed = BAR.with_borrow_mut(|bar| std::mem::replace(&mut bar.hover, hover) != hover);
    if changed {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        // Tudo é pintado pelo Direct2D; apagar antes só faria piscar.
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            if let Some(target) = hit(hwnd, lparam) {
                // Uma escolha ativa da faixa recolhida abre a faixa, onde ela se desfaz.
                let (view, chip) = match target {
                    Target::Chip(view, chip) => (view, chip),
                    Target::Toggle | Target::Active(_) => (TOGGLE, 0),
                    Target::Clear => (CLEAR, 0),
                };
                unsafe {
                    if let Ok(parent) = GetParent(hwnd) {
                        let _ = PostMessageW(Some(parent), WM_CHIP, WPARAM(view), LPARAM(chip as isize));
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut track);
            }
            set_hover(hwnd, hit(hwnd, lparam));
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            set_hover(hwnd, None);
            LRESULT(0)
        }
        WM_SETCURSOR if BAR.with_borrow(|bar| bar.hover.is_some()) => {
            unsafe {
                SetCursor(LoadCursorW(None, IDC_HAND).ok());
            }
            LRESULT(1)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
