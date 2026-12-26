//! Dois acessórios da janela principal: o painel de informações do arquivo
//! selecionado (Exibir ▸ Informações do arquivo) e a mira que acha o processo
//! dono de uma janela (clicar na mira, arrastar até a janela e soltar). Mais
//! as barrinhas dos núcleos na barra de status e a borracha que limpa a caixa
//! de filtro.
//!
//! Todos são desenhados com `crate::canvas` (Direct2D), pela placa de
//! vídeo quando a opção de desenhar pela GPU está ligada.

use std::cell::RefCell;

use windows::Win32::Graphics::Gdi::{
    COLOR_3DFACE, COLOR_3DSHADOW, COLOR_GRAYTEXT, COLOR_WINDOWTEXT, ClientToScreen, GetSysColor, HGDIOBJ, InvalidateRect, SYS_COLOR_INDEX,
    SelectObject, ValidateRect,
};
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GA_ROOT, GetAncestor, GetDlgItem, GetWindowThreadProcessId, HICON, IDC_ARROW, IDC_CROSS, IsWindowVisible, LoadCursorW, SetCursor,
    WM_DESTROY, WM_ERASEBKGND, WM_GETFONT, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_PAINT, WindowFromPoint,
};

use super::*;
use crate::canvas::{Align, Canvas, Frame};

/// O painel de informações (uma janela desenhada por nós).
pub(super) const ID_INFO: usize = 30;
/// A mira.
pub(super) const ID_PICKER: usize = 31;
/// Altura do painel, em DIPs.
pub(super) const INFO_HEIGHT: i32 = 62;
/// Lado da mira, em DIPs.
pub(super) const PICKER_SIZE: i32 = 22;
pub(super) const PICKER_CLASS: PCWSTR = w!("ExploreYourSystemPicker");
pub(super) const INFO_CLASS: PCWSTR = w!("ExploreYourSystemInfo");
pub(super) const CLEAR_CLASS: PCWSTR = w!("ExploreYourSystemClear");
/// A borracha, filha da caixa de filtro.
const ID_CLEAR: usize = 33;
/// Tamanho do texto do painel, em DIPs (o da fonte da janela).
const INFO_FONT: f32 = 12.0;

#[derive(Default)]
struct Info {
    path: String,
    /// As três primeiras cabem na altura normal; as outras, quando o painel é aumentado.
    lines: Vec<String>,
    icon: HICON,
}

thread_local! {
    static INFO: RefCell<Info> = RefCell::new(Info::default());
    /// O botão foi apertado na mira e ainda não foi solto.
    static PICKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Um pintor para cada um: painel, mira, núcleos e borracha.
    static CANVASES: RefCell<[Option<Canvas>; 4]> = const { RefCell::new([None, None, None, None]) };
    /// A borracha: 0 parada, 1 mouse em cima, 2 apertada.
    static CLEAR_STATE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

const INFO_CANVAS: usize = 0;
const PICKER_CANVAS: usize = 1;
const CORES_CANVAS: usize = 2;
const CLEAR_CANVAS: usize = 3;

/// Usa o pintor `which`, criando-o na primeira vez (sem Direct2D, não pinta).
fn with_canvas(which: usize, f: impl FnOnce(&mut Canvas)) -> bool {
    CANVASES.with_borrow_mut(|all| {
        if all[which].is_none() {
            all[which] = Canvas::new();
        }
        all[which].as_mut().map(f).is_some()
    })
}

/// Solta os alvos de desenho (a opção da GPU mudou).
pub(super) fn release() {
    CANVASES.with_borrow_mut(|all| all.iter_mut().flatten().for_each(Canvas::release));
}

/// Uma cor do sistema em 0xRRGGBB.
fn system(index: SYS_COLOR_INDEX) -> u32 {
    let c = unsafe { GetSysColor(index) };
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

/// Largura que cada núcleo ocupa na barra de status, em DIPs.
const CORE_SLOT: i32 = 4;
/// O identificador da barra de status na janela.
const ID_STATUS: i32 = 2;

/// Divide a barra de status em duas partes: o texto e, à direita, uma
/// barrinha de uso por núcleo (Exibir ▸ Núcleos na barra de status).
pub(super) fn status_parts(status: HWND) {
    use windows::Win32::UI::Controls::{SB_SETPARTS, SBT_OWNERDRAW};
    let (cores, wanted) = with_app(|app| (app.metrics.core_usage.len() as i32, app.option(STATUS_CORES_KEY, true))).unwrap_or((0, false));
    let dpi = unsafe { GetDpiForWindow(status) }.max(96) as i32;
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(status, &mut client);
    }
    // As barrinhas, uma folga e a alça de redimensionar no canto.
    let width = (cores * CORE_SLOT + 8 + 16) * dpi / 96;
    let fits = wanted && cores > 0 && client.right > width * 3;
    let parts: [i32; 2] = if fits { [client.right - width, -1] } else { [-1, -1] };
    unsafe {
        send(status, SB_SETPARTS, if fits { 2 } else { 1 }, parts.as_ptr() as isize);
        if fits {
            send(status, SB_SETTEXTW, 1 | SBT_OWNERDRAW as usize, 0);
        }
    }
}

/// O texto da barra de status do jeito que couber na parte dele: primeiro
/// aperta os espaços entre os campos, depois abrevia os nomes compridos.
pub(super) fn fit_status(status: HWND, text: &[u16]) -> Vec<u16> {
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{GetDC, GetTextExtentPoint32W, ReleaseDC};
    use windows::Win32::UI::Controls::SB_GETRECT;
    let mut part = RECT::default();
    let room = unsafe {
        send(status, SB_GETRECT, 0, &mut part as *mut RECT as isize);
        part.right - part.left - 6
    };
    let full = String::from_utf16_lossy(&text[..text.iter().position(|&c| c == 0).unwrap_or(text.len())]);
    if room <= 0 {
        return text.to_vec();
    }
    let width = |candidate: &str| -> i32 {
        let units: Vec<u16> = candidate.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            let dc = GetDC(Some(status));
            let font = HGDIOBJ(send(status, WM_GETFONT, 0, 0) as *mut c_void);
            let old = SelectObject(dc, font);
            let _ = GetTextExtentPoint32W(dc, &units, &mut size);
            SelectObject(dc, old);
            ReleaseDC(Some(status), dc);
        }
        size.cx
    };
    let mut candidate = full;
    for step in 0..3 {
        if width(&candidate) <= room {
            break;
        }
        candidate = match step {
            0 => candidate.replace("    ", "   "),
            1 => candidate.replace("   ", "  "),
            _ => abbreviated(&candidate),
        };
    }
    // Ainda não cabe: saem campos inteiros, em vez de um cortado ao meio.
    super::statusbar::trimmed(candidate, room, width).encode_utf16().chain(Some(0)).collect()
}

/// Os nomes dos campos encurtados: "Identificadores: 9" vira "Identif.: 9". Só
/// nos alfabetos em que a palavra cortada ainda se lê.
fn abbreviated(text: &str) -> String {
    let short = |word: &str| -> String {
        let letters = word.trim_end_matches(':');
        if letters.chars().count() <= 8 || letters.chars().any(|c| !c.is_alphabetic() || c >= '\u{530}') {
            return word.to_string();
        }
        letters.chars().take(6).chain(['.']).chain(word[letters.len()..].chars()).collect()
    };
    text.split(' ').map(short).collect::<Vec<_>>().join(" ")
}

/// Repinta as barrinhas dos núcleos (a cada leitura).
fn update_cores(hwnd: HWND) {
    use windows::Win32::UI::Controls::SB_GETRECT;
    let status = unsafe { GetDlgItem(Some(hwnd), ID_STATUS) }.unwrap_or_default();
    if status.is_invalid() || !unsafe { IsWindowVisible(status) }.as_bool() {
        return;
    }
    let mut part = RECT::default();
    unsafe {
        // Só existe a parte 1 quando as barrinhas estão ligadas e cabem.
        if send(status, SB_GETRECT, 1, &mut part as *mut RECT as isize) != 0 {
            let _ = InvalidateRect(Some(status), Some(&part), false);
        }
    }
}

/// WM_DRAWITEM da barra de status: uma barrinha vertical por núcleo.
pub(super) fn draw_cores(item: &DRAWITEMSTRUCT) {
    const TRACK: u32 = 0xDCDCDC;
    const BAR: u32 = 0x1C6FB5;
    const HOT: u32 = 0xD83C3C;
    // Durante um empréstimo do estado não há o que ler: fica como estava.
    let Some(cores) = with_app(|app| app.metrics.core_usage.clone()) else { return };
    let dpi = unsafe { GetDpiForWindow(item.hwndItem) };
    with_canvas(CORES_CANVAS, |canvas| {
        canvas.paint_dc(item.hDC, item.rcItem, dpi, |f| {
            f.crisp(true);
            let (top, bottom) = (2.0, f.height - 2.0);
            let height = (bottom - top).max(0.0);
            for (i, usage) in cores.iter().enumerate() {
                let left = 4.0 + i as f32 * CORE_SLOT as f32;
                let right = left + CORE_SLOT as f32 - 1.0;
                if right > f.width {
                    break;
                }
                let filled = (usage.clamp(0.0, 100.0) / 100.0 * height).round();
                f.fill(left, top, right, bottom - filled, TRACK);
                // Núcleo quase no limite fica vermelho.
                f.fill(left, bottom - filled, right, bottom, if *usage >= 90.0 { HOT } else { BAR });
            }
        });
    });
}

/// O painel está ligado nas opções?
pub(super) fn info_wanted() -> bool {
    option_on(FILE_INFO_KEY)
}

/// O arquivo da linha selecionada na página atual ("" = nenhum).
fn selected_file() -> String {
    with_app(|app| {
        let w = app.window.as_mut()?;
        if is_graphs(w.view.page) {
            None
        } else if is_table(w.view.page) {
            w.table.row(w.table.selected_index?).map(|row| row.icon.clone())
        } else {
            let p = app.metrics.procs.get(&w.selected?)?;
            Some(w.extra_mut(p).path.clone())
        }
    })
    .flatten()
    .unwrap_or_default()
}

/// Mantém o painel em dia com a seleção. Fora do empréstimo do estado.
pub(super) fn update(hwnd: HWND) {
    update_cores(hwnd);
    let panel = unsafe { GetDlgItem(Some(hwnd), ID_INFO as i32) }.unwrap_or_default();
    if panel.is_invalid() {
        return;
    }
    let page = with_app(|app| app.window.as_ref().map_or(0, |w| w.view.page)).unwrap_or(0);
    let want = info_wanted() && !is_graphs(page);
    if want != unsafe { IsWindowVisible(panel) }.as_bool() {
        layout(hwnd);
    }
    if !want {
        return;
    }
    let path = selected_file();
    let changed = INFO.with_borrow(|info| info.path != path);
    if !changed {
        return;
    }
    let mut lines = vec![String::new(); 3];
    let mut icon = HICON::default();
    if !path.is_empty() {
        let file = process::file_info(&path);
        let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
        lines[0] = match (file.description.is_empty(), file.company.is_empty()) {
            (false, false) => format!("{} — {}", file.description, file.company),
            (false, true) => file.description.clone(),
            (true, false) => format!("{name} — {}", file.company),
            (true, true) => name,
        };
        let mut second = Vec::new();
        if !file.version.is_empty() {
            second.push(format!("Versão {}", file.version));
        }
        if !file.product.is_empty() {
            second.push(file.product.clone());
        }
        if let Ok(meta) = std::fs::metadata(&*crate::compat::native(&path)) {
            if meta.is_file() {
                second.push(format!("{} KB", thousands(meta.len().div_ceil(1024))));
            }
        }
        lines[1] = second.join(" · ");
        lines[2] = path.clone();
        let known = crate::pe::known(&path);
        let more = [
            ("Arquivo criado em", process::local_time(known.created)),
            ("Arquivo modificado em", process::local_time(known.modified)),
            ("Nome original do arquivo", file.original.clone()),
            ("Direitos autorais", file.copyright.clone()),
        ];
        lines.extend(more.into_iter().filter(|(_, value)| !value.is_empty()).map(|(label, value)| format!("{}: {value}", crate::lang::tr(label))));
        unsafe {
            let mut shell = SHFILEINFOW::default();
            let found = SHGetFileInfoW(PCWSTR(wide(&crate::compat::native(&path)).as_ptr()), Default::default(), Some(&mut shell), size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_LARGEICON);
            if found != 0 {
                icon = shell.hIcon;
            }
        }
    }
    let old = INFO.with_borrow_mut(|info| {
        info.path = path;
        info.lines = lines;
        std::mem::replace(&mut info.icon, icon)
    });
    unsafe {
        if !old.is_invalid() {
            let _ = DestroyIcon(old);
        }
        let _ = InvalidateRect(Some(panel), None, false);
    }
}

/// Solta o ícone do painel (a janela está fechando).
pub(super) fn forget() {
    let old = INFO.with_borrow_mut(std::mem::take).icon;
    if !old.is_invalid() {
        unsafe {
            let _ = DestroyIcon(old);
        }
    }
}

/// O painel: ícone grande à esquerda e as linhas de texto que couberem.
fn paint_info(f: &mut Frame, info: &Info) {
    // Uma linha separa o painel da lista.
    f.fill(0.0, 0.0, f.width, 1.0, system(COLOR_3DSHADOW));
    if info.path.is_empty() {
        return;
    }
    let side = 32.0;
    if !info.icon.is_invalid() {
        // Ao lado das três primeiras linhas, também num painel mais alto.
        let top = ((f.height.min(INFO_HEIGHT as f32) - side) / 2.0).round();
        f.icon(info.icon, 10.0, top, 10.0 + side, top + side);
    }
    let row = (f.height.min(INFO_HEIGHT as f32) - 8.0) / 3.0;
    let fits = (((f.height - 8.0) / row) + 0.01) as usize;
    let (main, dim) = (system(COLOR_WINDOWTEXT), system(COLOR_GRAYTEXT));
    let right = f.width - 8.0;
    for (i, text) in info.lines.iter().take(fits.max(3)).enumerate() {
        let top = 4.0 + row * i as f32;
        f.text(text, 52.0, top, right, top + row, if i == 0 { main } else { dim }, INFO_FONT, false, Align::Left);
    }
}

extern "system" fn info_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let back = system(COLOR_3DFACE);
            let painted = INFO.with_borrow(|info| with_canvas(INFO_CANVAS, |canvas| canvas.paint(hwnd, back, |f| paint_info(f, info))));
            if !painted {
                unsafe {
                    let _ = ValidateRect(Some(hwnd), None);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            CANVASES.with_borrow_mut(|all| all[INFO_CANVAS] = None);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Registra as classes do painel e da mira (uma vez; repetir só falha, sem dano).
pub(super) fn register_classes(instance: HINSTANCE) {
    unsafe {
        let classes = [(PICKER_CLASS, picker_proc as _, IDC_CROSS), (INFO_CLASS, info_proc as _, IDC_ARROW), (CLEAR_CLASS, clear_proc as _, IDC_ARROW)];
        for (name, proc, cursor) in classes {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, cursor).unwrap_or_default(),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
    }
}

/// A mira: um alvo (círculo e cruz).
fn paint_picker(f: &mut Frame) {
    let ink = system(COLOR_WINDOWTEXT);
    let side = f.width.min(f.height);
    let pen = (f.width / 14.0).max(1.0);
    let (cx, cy) = (f.width / 2.0, f.height / 2.0);
    f.crisp(false);
    f.ellipse(cx, cy, side * 0.3, ink, pen);
    let reach = side * 0.45;
    f.line(cx - reach, cy, cx + reach, cy, ink, pen);
    f.line(cx, cy - reach, cx, cy + reach, ink, pen);
}

/// O processo dono da janela que está num ponto da tela (0 = nenhum, ou nós).
fn process_at(point: POINT) -> u32 {
    unsafe {
        let window = WindowFromPoint(point);
        if window.is_invalid() {
            return 0;
        }
        let root = GetAncestor(window, GA_ROOT);
        let mut pid = 0u32;
        GetWindowThreadProcessId(if root.is_invalid() { window } else { root }, Some(&mut pid));
        if pid == std::process::id() { 0 } else { pid }
    }
}

extern "system" fn picker_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let back = system(COLOR_WINDOW);
            if !with_canvas(PICKER_CANVAS, |canvas| canvas.paint(hwnd, back, paint_picker)) {
                unsafe {
                    let _ = ValidateRect(Some(hwnd), None);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            CANVASES.with_borrow_mut(|all| all[PICKER_CANVAS] = None);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => unsafe {
            PICKING.set(true);
            SetCapture(hwnd);
            SetCursor(LoadCursorW(None, IDC_CROSS).ok());
            LRESULT(0)
        },
        WM_LBUTTONUP => {
            if PICKING.replace(false) {
                unsafe {
                    let _ = ReleaseCapture();
                }
                // Onde o botão foi solto, em coordenadas de tela.
                let mut point = POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 };
                unsafe {
                    let _ = ClientToScreen(hwnd, &mut point);
                }
                // A instância de teste recebe o ponto por variável de ambiente
                // (ninguém arrasta o mouse fora da tela).
                if OFFSCREEN.load(Atomic::Relaxed) {
                    if let Ok(text) = std::env::var("EXPLOREYOURSYSTEM_PICK") {
                        let mut parts = text.split(',').map(|p| p.trim().parse::<i32>().unwrap_or(0));
                        point = POINT { x: parts.next().unwrap_or(0), y: parts.next().unwrap_or(0) };
                    }
                }
                let pid = process_at(point);
                if pid != 0 {
                    tables::go_to_process(pid);
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

// --- Borracha da caixa de filtro ---------------------------------------------

/// Cria a borracha dentro da caixa de filtro (que precisa de WS_CLIPCHILDREN,
/// senão a pintura da caixa passa por cima dela).
pub(super) fn create_clear(edit: HWND, instance: HINSTANCE) {
    unsafe {
        let _ = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLEAR_CLASS,
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            0,
            0,
            Some(edit),
            Some(HMENU(ID_CLEAR as *mut c_void)),
            Some(instance),
            None,
        );
    }
}

/// Encosta a borracha no fim da caixa (depois de mover a caixa) e reserva a
/// margem direita do texto, para ele não passar por baixo dela.
pub(super) fn place_clear(edit: HWND) {
    const EM_SETMARGINS: u32 = 0x00D3;
    const EC_RIGHTMARGIN: usize = 0x0002;
    unsafe {
        let Ok(button) = GetDlgItem(Some(edit), ID_CLEAR as i32) else { return };
        let mut client = RECT::default();
        let _ = GetClientRect(edit, &mut client);
        let side = client.bottom.max(0);
        let _ = MoveWindow(button, client.right - side, 0, side, side, true);
        send(edit, EM_SETMARGINS, EC_RIGHTMARGIN, ((side + 2) << 16) as isize);
    }
}

/// O texto da caixa mudou: a borracha acende ou apaga.
pub(super) fn clear_changed(edit: HWND) {
    if let Ok(button) = unsafe { GetDlgItem(Some(edit), ID_CLEAR as i32) } {
        unsafe {
            let _ = InvalidateRect(Some(button), None, false);
        }
    }
}

/// Uma borracha inclinada: a ponta rosa embaixo à esquerda, a capa azul em
/// cima. Cinza quando a caixa está vazia (não há o que apagar).
fn paint_clear(f: &mut Frame, active: bool, state: u8) {
    use windows_numerics::Vector2;
    if active && state > 0 {
        f.fill(1.0, 1.0, f.width - 1.0, f.height - 1.0, if state == 2 { 0xCCE4F7 } else { 0xE5F1FB });
    }
    let (tip, sleeve, ink) = if active { (0xEE7F8C, 0x4A86D8, 0x3A3A3A) } else { (0xDADADA, 0xC6C6C6, 0xA8A8A8) };
    let side = f.width.min(f.height);
    let (cx, cy) = (f.width / 2.0, f.height / 2.0 - side * 0.02);
    let (length, thick) = (side * 0.74, side * 0.38);
    let h = std::f32::consts::FRAC_1_SQRT_2;
    // Ao longo do corpo (para cima e à direita) e de lado.
    let at = |a: f32, b: f32| Vector2::new(cx + (a + b) * h, cy + (b - a) * h);
    let (start, cut, end) = (-length / 2.0, -length / 2.0 + length * 0.42, length / 2.0);
    let (low, high) = (-thick / 2.0, thick / 2.0);
    f.crisp(false);
    f.polygon(&[at(start, low), at(cut, low), at(cut, high), at(start, high)], tip);
    f.polygon(&[at(cut, low), at(end, low), at(end, high), at(cut, high)], sleeve);
    f.polyline(&[at(start, low), at(end, low), at(end, high), at(start, high), at(start, low)], ink, 1.0);
    f.line(at(cut, low).x, at(cut, low).y, at(cut, high).x, at(cut, high).y, ink, 1.0);
}

extern "system" fn clear_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, WM_MOUSEMOVE};
    const WM_MOUSELEAVE: u32 = 0x02A3;
    let edit = || unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) }.unwrap_or_default();
    let repaint = || unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    };
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let active = unsafe { GetWindowTextLengthW(edit()) } > 0;
            let state = CLEAR_STATE.get();
            let back = system(COLOR_WINDOW);
            if !with_canvas(CLEAR_CANVAS, |canvas| canvas.paint(hwnd, back, |f| paint_clear(f, active, state))) {
                unsafe {
                    let _ = ValidateRect(Some(hwnd), None);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if CLEAR_STATE.get() == 0 {
                CLEAR_STATE.set(1);
                let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                unsafe {
                    let _ = TrackMouseEvent(&mut track);
                }
                repaint();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if CLEAR_STATE.get() == 1 {
                CLEAR_STATE.set(0);
                repaint();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            CLEAR_STATE.set(2);
            unsafe {
                SetCapture(hwnd);
            }
            repaint();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let pressed = CLEAR_STATE.get() == 2;
            unsafe {
                let _ = ReleaseCapture();
            }
            // Solto fora da borracha não apaga (como um botão comum).
            let mut client = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
            }
            let (x, y) = ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
            let inside = x >= 0 && y >= 0 && x < client.right && y < client.bottom;
            CLEAR_STATE.set(u8::from(inside));
            repaint();
            if pressed && inside {
                let edit = edit();
                unsafe {
                    // Dispara EN_CHANGE: o filtro da página some, como com Esc.
                    let _ = SetWindowTextW(edit, w!(""));
                    let _ = SetFocus(Some(edit));
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            CANVASES.with_borrow_mut(|all| all[CLEAR_CANVAS] = None);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
