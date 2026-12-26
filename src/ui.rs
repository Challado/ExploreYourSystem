//! Utilitários para as janelas de diálogo (Opções, Afinidade, Detalhes):
//! criação com controles nativos, fonte do sistema e navegação por teclado.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::iter::once;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, DT_CALCRECT, DT_SINGLELINE, DT_WORDBREAK, DrawTextW, TEXTMETRICW, COLOR_3DFACE, COLOR_WINDOW, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontIndirectW, DeleteDC,
    DeleteObject, EndPaint, FillRect, ScreenToClient, GetSysColorBrush, GetObjectW, GetTextExtentPoint32W, GetTextMetricsW, GetUpdateRect, HFONT, InvalidateRect, LOGFONTW, PAINTSTRUCT, SRCCOPY,
    SelectObject, SetViewportOrgEx,
};
use windows::Win32::UI::Controls::{
    HDF_SORTDOWN, HDF_SORTUP, HDHITTESTINFO, HDI_FORMAT, HDITEMW, HDM_GETITEMW, HDM_HITTEST, HDM_SETITEMW, HEADER_CONTROL_FORMAT_FLAGS, LVM_GETCOLUMNWIDTH, LVM_GETHEADER,
    LVM_SETCOLUMNWIDTH,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, MF_GRAYED, MF_SEPARATOR, MF_STRING, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    CreateWindowExW, GWL_STYLE, GetClassNameW, GetClientRect, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GetDlgItem, GetWindowRect, HMENU, IDC_ARROW, IsDialogMessageW, LoadCursorW, MSG, NONCLIENTMETRICSW,
    PRF_CLIENT, RegisterClassExW, SPI_GETNONCLIENTMETRICS, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetWindowPos, SetWindowTextW,
    ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT,
    WM_PRINTCLIENT, WM_SETFONT, WNDCLASSEXW, WS_CAPTION,
    WS_CHILD, WS_EX_DLGMODALFRAME, WS_EX_TOOLWINDOW, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::{PCWSTR, Result};

use crate::compat::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi};
use crate::lang::localized;

pub type WndProc = extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(once(0)).collect()
}

/// A largura de um texto da interface, já no idioma escolhido, em pixels.
pub fn text_width(text: &str, dpi: u32) -> i32 {
    let units: Vec<u16> = crate::lang::tr(text).encode_utf16().filter(|unit| *unit != u16::from(b'&')).collect();
    let mut size = SIZE::default();
    unsafe {
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, font(dpi, false).into());
        let _ = GetTextExtentPoint32W(dc, &units, &mut size);
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
    }
    size.cx
}

/// A largura inicial de uma coluna, em pixels: `dips`, ou mais se o título
/// neste idioma for maior. As medidas do código são as do português.
pub fn column_width(title: &str, dips: i32, dpi: u32) -> i32 {
    let normal = dips * dpi as i32 / 96;
    if crate::lang::current() == crate::lang::NATIVE { normal } else { normal.max(text_width(title, dpi) + 30 * dpi as i32 / 96) }
}

/// A largura de uma caixa de marcar com este texto, em pixels.
pub fn check_width(label: &str, dips: i32, dpi: u32) -> i32 {
    if crate::lang::current() == crate::lang::NATIVE { dips * scale(dpi) / 96 } else { text_width(label, dpi) + 26 * dpi as i32 / 96 }
}

pub unsafe fn send(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wparam)), Some(LPARAM(lparam))).0 }
}

thread_local! {
    /// Fontes de interface já criadas, por (dpi, negrito, largura das letras em
    /// %). Vivem até o fim do programa.
    static FONTS: RefCell<HashMap<(u32, bool, i32), isize>> = RefCell::new(HashMap::new());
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
    narrow_font(dpi, bold, 100)
}

/// A fonte da interface com as letras a `percent` % da largura normal.
fn narrow_font(dpi: u32, bold: bool, percent: i32) -> HFONT {
    let average = if percent == 100 { 0 } else { average_width(font(dpi, bold)) * percent / 100 };
    FONTS.with_borrow_mut(|fonts| {
        let handle = *fonts.entry((dpi, bold, percent)).or_insert_with(|| unsafe {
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
            metrics.lfMessageFont.lfWidth = average;
            CreateFontIndirectW(&metrics.lfMessageFont).0 as isize
        });
        HFONT(handle as *mut c_void)
    })
}

/// A largura média das letras de uma fonte.
fn average_width(font: HFONT) -> i32 {
    let mut metrics = TEXTMETRICW::default();
    unsafe {
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, font.into());
        let _ = GetTextMetricsW(dc, &mut metrics);
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
    }
    metrics.tmAveCharWidth
}

/// Dá ao rótulo, botão ou caixa de marcar a fonte da interface. As medidas dos
/// diálogos são as do português: em idioma de texto mais comprido, as letras se
/// estreitam até caber, para nada sair cortado.
pub fn fit_font(control: HWND, dpi: u32, bold: bool) {
    let mut class = [0u16; 16];
    let length = unsafe { GetClassNameW(control, &mut class) }.max(0) as usize;
    let class = String::from_utf16_lossy(&class[..length]).to_ascii_lowercase();
    let percent = if crate::lang::current() == crate::lang::NATIVE || !matches!(class.as_str(), "static" | "button") {
        100
    } else {
        unsafe {
            let style = GetWindowLongPtrW(control, GWL_STYLE) as u32;
            let mut area = RECT::default();
            let _ = GetClientRect(control, &mut area);
            let mut text = vec![0u16; GetWindowTextLengthW(control).max(0) as usize + 1];
            let length = GetWindowTextW(control, &mut text).max(0) as usize;
            // O quadradinho das caixas de marcar e a borda dos botões.
            let reserved = match (class.as_str(), style & 0xF) {
                ("button", 0 | 1) => 10,
                ("button", _) => 20,
                _ => 0,
            } * scale(dpi)
                / 96;
            let room = area.right - reserved;
            let dc = CreateCompatibleDC(None);
            let fits = |percent: &i32| {
                let old = SelectObject(dc, narrow_font(dpi, bold, *percent).into());
                let mut metrics = TEXTMETRICW::default();
                let _ = GetTextMetricsW(dc, &mut metrics);
                // Um rótulo alto quebra linhas; o resto é uma linha só.
                let wraps = class == "static" && area.bottom >= metrics.tmHeight * 2;
                let mut needed = RECT { right: room, ..Default::default() };
                DrawTextW(dc, &mut text[..length], &mut needed, DT_CALCRECT | if wraps { DT_WORDBREAK } else { DT_SINGLELINE });
                SelectObject(dc, old);
                needed.right <= room && (!wraps || needed.bottom <= area.bottom)
            };
            let percent = [100, 94, 88, 82, 76, 70].into_iter().find(fits).unwrap_or(64);
            let _ = DeleteDC(dc);
            percent
        }
    };
    unsafe { send(control, WM_SETFONT, narrow_font(dpi, bold, percent).0 as usize, 1) };
}

/// Os pixels de 96 DIPs do que leva texto do Windows. O "Tamanho do texto" do Windows
/// (Acessibilidade) aumenta só a fonte: o espaço dos controles cresce junto,
/// para nenhum texto sair cortado.
pub fn scale(dpi: u32) -> i32 {
    let mut metrics = LOGFONTW::default();
    unsafe { GetObjectW(font(dpi, false).into(), size_of::<LOGFONTW>() as i32, Some(&mut metrics as *mut _ as *mut c_void)) };
    text_scale(metrics.lfHeight, dpi as i32)
}

/// `height` é a altura da fonte de mensagens: 12 DIPs (9 pontos) no normal.
fn text_scale(height: i32, dpi: i32) -> i32 {
    (height.abs() * 8).clamp(dpi, dpi * 9 / 4)
}

/// Um diálogo recém-criado, ainda escondido, pronto para receber controles.
/// As medidas são em DIPs.
pub struct Dialog {
    pub hwnd: HWND,
    pub dpi: u32,
    /// Quantos pixels têm 96 DIPs: a escala da tela e a do texto do Windows.
    scale: i32,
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
            let (work, dpi) = crate::fit::monitor(owner);
            let scale = scale(dpi);
            let px = |dip: i32| dip * scale / 96;
            let mut style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
            if resizable {
                style |= WS_THICKFRAME;
            }
            let ex = if offscreen { WS_EX_DLGMODALFRAME | WS_EX_TOOLWINDOW } else { WS_EX_DLGMODALFRAME };
            let mut frame = RECT { left: 0, top: 0, right: px(width), bottom: px(height) };
            let _ = AdjustWindowRectExForDpi(&mut frame, style, false, ex, dpi);
            let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);

            // Centro da dona; sem dona, da área de trabalho. Quem confere se a
            // caixa cabe na tela é `fit`, com ela pronta.
            let mut area = work;
            if let Some(o) = owner {
                let _ = GetWindowRect(o, &mut area);
            }
            let (mut x, mut y) = ((area.left + area.right - w) / 2, (area.top + area.bottom - h) / 2);
            if offscreen {
                (x, y) = (-18000, -20000);
            }

            let title = localized(title);
            let hwnd = CreateWindowExW(ex, class, PCWSTR(title.as_ptr()), style, x, y, w, h, owner, None, Some(instance), None)?;
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            DIALOGS.with_borrow_mut(|list| list.push(hwnd.0 as isize));
            Ok(Self { hwnd, dpi, scale, instance })
        }
    }

    pub fn px(&self, dip: i32) -> i32 {
        dip * self.scale / 96
    }

    /// Acrescenta um controle filho, já visível e com a fonte do sistema.
    #[allow(clippy::too_many_arguments)]
    pub fn add(&self, class: PCWSTR, text: &str, style: u32, ex: WINDOW_EX_STYLE, id: usize, x: i32, y: i32, w: i32, h: i32) -> HWND {
        // O que a pessoa escreve (e o que ela escreveu antes) não se traduz.
        let text = if unsafe { class.to_string() }.is_ok_and(|class| class.eq_ignore_ascii_case("EDIT")) { wide(text) } else { localized(text) };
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
            fit_font(control, self.dpi, false);
            control
        }
    }

    /// Mostra o diálogo (sem tomar o foco quando em teste fora da tela).
    /// Se ele não cabe na tela, encolhe e passa a rolar.
    pub fn show(&self) {
        unsafe {
            if crate::window::OFFSCREEN.load(Ordering::Relaxed) {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            } else {
                crate::fit::attach(self.hwnd, self.scale, self.dpi);
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }
}

/// O controle de um diálogo pelo número, também quando o conteúdo está na
/// janela interna que rola (`fit`).
pub fn item(dialog: HWND, id: usize) -> Result<HWND> {
    unsafe { GetDlgItem(Some(dialog), id as i32).or_else(|error| crate::fit::inner(dialog).map_or(Err(error), |inner| GetDlgItem(Some(inner), id as i32))) }
}

pub fn set_text(dialog: HWND, id: usize, text: &str) {
    if let Ok(control) = item(dialog, id) {
        let _ = unsafe { SetWindowTextW(control, PCWSTR(localized(text).as_ptr())) };
        fit_font(control, unsafe { GetDpiForWindow(control) }.max(96), false);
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

/// Em que coluna do cabeçalho foi o clique (a posição dela na lista), se foi numa.
pub fn column_at(list: HWND, screen: POINT) -> Option<usize> {
    let mut hit = HDHITTESTINFO { pt: screen, ..Default::default() };
    unsafe {
        let header = HWND(send(list, LVM_GETHEADER, 0, 0) as *mut c_void);
        let _ = ScreenToClient(header, &mut hit.pt);
        send(header, HDM_HITTEST, 0, &mut hit as *mut _ as isize);
    }
    usize::try_from(hit.iItem).ok()
}

/// Os números, no menu das colunas, do que não é uma coluna.
pub const COLUMN_REMOVE: usize = 9001;
pub const COLUMN_DEFAULT: usize = 9002;

/// O menu das colunas, igual em toda lista: tirar a que foi clicada (`clicked`: o título e se ela
/// pode sair), escolher uma a uma (`fill`) e voltar ao padrão. Devolve o escolhido, ou 0.
pub fn columns_menu(owner: HWND, screen: POINT, clicked: Option<(&str, bool)>, fill: impl FnOnce(HMENU)) -> usize {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        if let Some((title, free)) = clicked {
            // No menu, um "&" sozinho sublinharia a letra seguinte.
            let text = crate::lang::tr("Remover a coluna \"{0}\"").replace("{0}", &crate::lang::tr(title)).replace('&', "&&");
            let _ = AppendMenuW(menu, if free { MF_STRING } else { MF_GRAYED }, COLUMN_REMOVE, PCWSTR(wide(&text).as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        fill(menu);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, COLUMN_DEFAULT, PCWSTR(crate::lang::localized("Restaurar o padrão").as_ptr()));
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, screen.x, screen.y, None, owner, None);
        let _ = DestroyMenu(menu);
        chosen.0 as usize
    }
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
    dialogs.into_iter().any(|h| {
        let dialog = HWND(h as *mut c_void);
        if crate::fit::wheel(dialog, msg) {
            return true;
        }
        let taken = unsafe { IsDialogMessageW(dialog, msg).as_bool() };
        if taken {
            crate::fit::after(dialog, msg);
        }
        taken
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_espaco_cresce_com_o_texto() {
        assert_eq!(text_scale(-12, 96), 96);
        assert_eq!(text_scale(-18, 144), 144);
        assert_eq!(text_scale(-11, 96), 96, "fonte menor não aperta a caixa");
        assert_eq!(text_scale(-18, 96), 144, "texto a 150%");
        assert_eq!(text_scale(-200, 96), 216, "no máximo os 225% do Windows");
    }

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
