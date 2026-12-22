//! Utilitários para as janelas de diálogo (Opções, Afinidade, Detalhes):
//! criação com controles nativos, fonte do sistema e navegação por teclado.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::iter::once;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, COLOR_3DFACE, COLOR_WINDOW, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontIndirectW, DeleteDC,
    DeleteObject, EndPaint, FillRect, GetSysColorBrush, GetUpdateRect, HFONT, InvalidateRect, PAINTSTRUCT, SRCCOPY,
    SelectObject, SetViewportOrgEx,
};
use windows::Win32::UI::Controls::{
    HDF_SORTDOWN, HDF_SORTUP, HDI_FORMAT, HDITEMW, HDM_GETITEMW, HDM_SETITEMW, HEADER_CONTROL_FORMAT_FLAGS, LVM_GETCOLUMNWIDTH, LVM_GETHEADER,
    LVM_SETCOLUMNWIDTH,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, GetClientRect, GetWindowRect, HMENU, IDC_ARROW, IsDialogMessageW, LoadCursorW, MSG, NONCLIENTMETRICSW,
    PRF_CLIENT, RegisterClassExW, SPI_GETNONCLIENTMETRICS, SPI_GETWORKAREA, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetForegroundWindow, SetWindowPos,
    ShowWindow, SystemParametersInfoW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT,
    WM_PRINTCLIENT, WM_SETFONT, WNDCLASSEXW, WS_CAPTION,
    WS_CHILD, WS_EX_DLGMODALFRAME, WS_EX_TOOLWINDOW, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::{PCWSTR, Result};

pub type WndProc = extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(once(0)).collect()
}

pub unsafe fn send(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wparam)), Some(LPARAM(lparam))).0 }
}

thread_local! {
    /// Fontes de interface já criadas, por (dpi, negrito). Vivem até o fim do programa.
    static FONTS: RefCell<HashMap<(u32, bool), isize>> = RefCell::new(HashMap::new());
    /// Diálogos abertos, para a navegação por teclado (Tab, Enter, Esc).
    static DIALOGS: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

/// A fonte de mensagens do sistema na escala pedida.
/// Pintura das listas por um buffer nosso.
///
/// O buffer do próprio controle (`LVS_EX_DOUBLEBUFFER`) anima o realce do
/// mouse e da seleção e, ao terminar, só repinta a linha do recuo da árvore
/// para a direita: quando as linhas mudavam de lugar no meio disso, ficavam
/// na faixa do recuo a seta e o pedaço de seleção de quem ocupava a linha
/// antes. Aqui cada pintura refaz as linhas atingidas de ponta a ponta, numa
/// imagem em memória já limpa, e a copia de uma vez (sem piscar).
pub fn buffer_list(list: HWND) {
    unsafe {
        let _ = SetWindowSubclass(list, Some(buffered_list), 1, 0);
    }
}

unsafe extern "system" fn buffered_list(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    unsafe {
        match msg {
            // O fundo é pintado junto com as linhas, no buffer.
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT if wparam.0 == 0 => {
                // O controle às vezes pede só um pedaço da linha (do recuo em
                // diante): alarga o pedido para a largura inteira.
                let (mut client, mut dirty) = (RECT::default(), RECT::default());
                let _ = GetClientRect(hwnd, &mut client);
                if GetUpdateRect(hwnd, Some(&mut dirty), false).as_bool() {
                    let rows = RECT { left: 0, top: dirty.top, right: client.right, bottom: dirty.bottom };
                    let _ = InvalidateRect(Some(hwnd), Some(&rows), false);
                }
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let area = ps.rcPaint;
                let (width, height) = (area.right - area.left, area.bottom - area.top);
                if width > 0 && height > 0 {
                    let memory = CreateCompatibleDC(Some(hdc));
                    let bitmap = CreateCompatibleBitmap(hdc, width, height);
                    let previous = SelectObject(memory, bitmap.into());
                    // O controle desenha em coordenadas da janela; a imagem
                    // começa no canto da área pedida.
                    let _ = SetViewportOrgEx(memory, -area.left, -area.top, None);
                    FillRect(memory, &area, GetSysColorBrush(COLOR_WINDOW));
                    DefSubclassProc(hwnd, WM_PRINTCLIENT, WPARAM(memory.0 as usize), LPARAM(PRF_CLIENT as isize));
                    let _ = SetViewportOrgEx(memory, 0, 0, None);
                    let _ = BitBlt(hdc, area.left, area.top, width, height, Some(memory), 0, 0, SRCCOPY);
                    SelectObject(memory, previous);
                    let _ = DeleteObject(bitmap.into());
                    let _ = DeleteDC(memory);
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(buffered_list), 1);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}

pub fn font(dpi: u32, bold: bool) -> HFONT {
    FONTS.with_borrow_mut(|fonts| {
        let handle = *fonts.entry((dpi, bold)).or_insert_with(|| unsafe {
            let mut metrics = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
            let _ = SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                metrics.cbSize,
                Some(&mut metrics as *mut _ as *mut c_void),
                0,
                dpi,
            );
            if bold {
                metrics.lfMessageFont.lfWeight = 700;
            }
            CreateFontIndirectW(&metrics.lfMessageFont).0 as isize
        });
        HFONT(handle as *mut c_void)
    })
}

/// Um diálogo recém-criado, ainda escondido, pronto para receber controles.
/// As medidas são em DIPs.
pub struct Dialog {
    pub hwnd: HWND,
    pub dpi: u32,
    instance: HINSTANCE,
}

impl Dialog {
    /// Cria a janela com a área útil pedida, centrada sobre a dona (ou na tela).
    pub fn create(class: PCWSTR, title: &str, proc: WndProc, width: i32, height: i32, owner: Option<HWND>, resizable: bool) -> Result<Self> {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            // Na segunda vez a classe já existe e o registro falha: tudo bem.
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: GetSysColorBrush(COLOR_3DFACE),
                hIcon: crate::icon::app(false),
                hIconSm: crate::icon::app(true),
                lpszClassName: class,
                ..Default::default()
            });

            let offscreen = crate::window::OFFSCREEN.load(Ordering::Relaxed);
            let dpi = owner.map_or_else(|| GetDpiForSystem(), |o| GetDpiForWindow(o)).max(96);
            let px = |dip: i32| dip * dpi as i32 / 96;
            let mut style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
            if resizable {
                style |= WS_THICKFRAME;
            }
            let ex = if offscreen { WS_EX_DLGMODALFRAME | WS_EX_TOOLWINDOW } else { WS_EX_DLGMODALFRAME };
            let mut frame = RECT { left: 0, top: 0, right: px(width), bottom: px(height) };
            let _ = AdjustWindowRectExForDpi(&mut frame, style, false, ex, dpi);
            let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);

            // Centro da dona; sem dona, da área de trabalho.
            let mut area = RECT::default();
            let has_owner = owner.is_some_and(|o| GetWindowRect(o, &mut area).is_ok());
            if !has_owner {
                let _ = SystemParametersInfoW(
                    SPI_GETWORKAREA,
                    0,
                    Some(&mut area as *mut _ as *mut c_void),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                );
            }
            let (mut x, mut y) = ((area.left + area.right - w) / 2, (area.top + area.bottom - h) / 2);
            // Numa tela baixa sobra embaixo, e não em cima: a barra de título fica à mão.
            if !has_owner {
                (x, y) = (x.max(area.left), y.max(area.top));
            }
            if offscreen {
                (x, y) = (-18000, -20000);
            }

            let title = wide(title);
            let hwnd = CreateWindowExW(ex, class, PCWSTR(title.as_ptr()), style, x, y, w, h, owner, None, Some(instance), None)?;
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            DIALOGS.with_borrow_mut(|list| list.push(hwnd.0 as isize));
            Ok(Self { hwnd, dpi, instance })
        }
    }

    pub fn px(&self, dip: i32) -> i32 {
        dip * self.dpi as i32 / 96
    }

    /// Acrescenta um controle filho, já visível e com a fonte do sistema.
    #[allow(clippy::too_many_arguments)]
    pub fn add(&self, class: PCWSTR, text: &str, style: u32, ex: WINDOW_EX_STYLE, id: usize, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let text = wide(text);
        unsafe {
            let control = CreateWindowExW(
                ex,
                class,
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                self.px(x),
                self.px(y),
                self.px(w),
                self.px(h),
                Some(self.hwnd),
                Some(HMENU(id as *mut c_void)),
                Some(self.instance),
                None,
            )
            .unwrap_or_default();
            send(control, WM_SETFONT, font(self.dpi, false).0 as usize, 1);
            control
        }
    }

    /// Mostra o diálogo (sem tomar o foco quando em teste fora da tela).
    pub fn show(&self) {
        unsafe {
            if crate::window::OFFSCREEN.load(Ordering::Relaxed) {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }
}

/// O diálogo foi destruído: sai da lista de navegação por teclado.
pub fn forget(hwnd: HWND) {
    DIALOGS.with_borrow_mut(|list| list.retain(|h| *h != hwnd.0 as isize));
}

// --- Listas dos diálogos: larguras e ordenação lembradas ------------------------------

/// Uma ordenação: a coluna e se é decrescente.
pub type Sort = Option<(usize, bool)>;

/// Clique no cabeçalho: a ordem natural da coluna (números do maior, textos de
/// A a Z) → invertida → nenhuma. A mesma regra em todas as listas.
pub fn next_sort(current: Sort, column: usize, numeric: bool) -> Sort {
    match current {
        Some((c, descending)) if c == column => (descending == numeric).then_some((column, !numeric)),
        _ => Some((column, numeric)),
    }
}

/// A ordenação como fica gravada ("3:desc"; vazia = nenhuma).
pub fn sort_text(sort: Sort) -> String {
    sort.map_or(String::new(), |(column, descending)| format!("{column}:{}", if descending { "desc" } else { "asc" }))
}

pub fn parse_sort(text: &str, columns: usize) -> Sort {
    let (column, direction) = text.split_once(':')?;
    column.parse().ok().filter(|column| *column < columns).map(|column| (column, direction == "desc"))
}

pub fn load_sort(key: &str, columns: usize) -> Sort {
    crate::with_app(|app| app.store.get(&format!("{key}.sort")).and_then(|text| parse_sort(text, columns))).flatten()
}

pub fn save_sort(key: &str, sort: Sort) {
    crate::with_app(|app| {
        app.store.set(&format!("{key}.sort"), sort_text(sort));
        app.store.save();
    });
}

/// Põe a setinha de ordenação no cabeçalho da coluna certa. `shown` diz que
/// coluna de dados está em cada posição.
pub fn sort_arrow(list: HWND, shown: impl IntoIterator<Item = usize>, sort: Sort) {
    unsafe {
        let header = HWND(send(list, LVM_GETHEADER, 0, 0) as *mut c_void);
        for (position, column) in shown.into_iter().enumerate() {
            let mut item = HDITEMW { mask: HDI_FORMAT, ..Default::default() };
            send(header, HDM_GETITEMW, position, &mut item as *mut _ as isize);
            let arrow = match sort {
                Some((c, true)) if c == column => HDF_SORTDOWN.0,
                Some((c, false)) if c == column => HDF_SORTUP.0,
                _ => 0,
            };
            item.fmt = HEADER_CONTROL_FORMAT_FLAGS((item.fmt.0 & !(HDF_SORTUP.0 | HDF_SORTDOWN.0)) | arrow);
            send(header, HDM_SETITEMW, position, &item as *const _ as isize);
        }
    }
}

/// Dá às colunas de uma lista as larguras gravadas em `{key}.widths` (DIPs).
pub fn restore_widths(list: HWND, key: &str) {
    let Some(Some(saved)) = crate::with_app(|app| app.store.get(&format!("{key}.widths")).map(str::to_string)) else { return };
    let dpi = unsafe { GetDpiForWindow(list) }.max(96) as i32;
    for (column, width) in saved.split(',').enumerate() {
        if let Some(width) = width.parse::<i32>().ok().filter(|w| (10..=4000).contains(w)) {
            unsafe { send(list, LVM_SETCOLUMNWIDTH, column, (width * dpi / 96) as isize) };
        }
    }
}

/// Anota as larguras de agora; vão para o disco se alguma mudou.
pub fn remember_widths(list: HWND, key: &str, columns: usize) {
    let dpi = unsafe { GetDpiForWindow(list) }.max(96) as i32;
    let widths: Vec<String> = (0..columns).map(|i| ((unsafe { send(list, LVM_GETCOLUMNWIDTH, i, 0) } as i32 * 96 + dpi / 2) / dpi).to_string()).collect();
    crate::with_app(|app| {
        app.store.set(&format!("{key}.widths"), widths.join(","));
        app.store.save();
    });
}

/// Dá aos diálogos abertos a chance de tratar Tab, Enter e Esc. Devolve
/// `true` se a mensagem foi consumida.
pub fn dialog_message(msg: &MSG) -> bool {
    let dialogs = DIALOGS.with_borrow(|list| list.clone());
    dialogs.into_iter().any(|h| unsafe { IsDialogMessageW(HWND(h as *mut c_void), msg).as_bool() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordenacao_das_listas() {
        // Números: do maior, do menor, nenhuma. Textos: de A a Z primeiro.
        assert_eq!(next_sort(None, 2, true), Some((2, true)));
        assert_eq!(next_sort(Some((2, true)), 2, true), Some((2, false)));
        assert_eq!(next_sort(Some((2, false)), 2, true), None);
        assert_eq!(next_sort(Some((2, false)), 0, false), Some((0, false)));
        for sort in [None, Some((3, true)), Some((0, false))] {
            assert_eq!(parse_sort(&sort_text(sort), 4), sort);
        }
        assert_eq!(parse_sort("9:asc", 4), None);
    }
}
