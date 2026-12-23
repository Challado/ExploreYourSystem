//! A cor da barra de tarefas atrás dos nossos ícones, e o fundo que cada
//! ícone ganha por causa dela.
//!
//! A cor é lida da própria tela, em volta dos ícones: só assim entram na conta
//! a transparência, o papel de parede, a cor de destaque e programas que mudam
//! a barra. Quando não dá para ler (barra oculta ou coberta por outra janela),
//! vale a última lida ou, sem nenhuma, a do tema do Windows.

use std::ffi::c_void;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GA_ROOT, GetAncestor, GetClassNameW, GetCursorPos, GetWindowRect, WindowFromPoint};
use windows::core::{PCWSTR, w};

use crate::icon::{Frame, Rgb, Style, luminance, mix};
use crate::settings::Store;

const MODE_KEY: &str = "tray.back";
const COLOR_KEY: &str = "tray.back.color";
const OPACITY_KEY: &str = "tray.back.opacity";
const FRAME_KEY: &str = "tray.back.frame";
const FRAME_COLOR_KEY: &str = "tray.back.frame.color";
const FRAME_TEXT_KEY: &str = "tray.back.frame.numbers";
const ROUNDED_KEY: &str = "tray.back.rounded";
const CONTRAST_KEY: &str = "tray.back.contrast";

/// Os fundos, na ordem em que são gravados.
pub const MODES: [&str; 4] = ["Automático: combina com a barra de tarefas", "Escuro", "Claro", "Cor escolhida"];
pub const CUSTOM: usize = 3;

/// As bordas, na ordem em que são gravadas.
pub const FRAMES: [&str; 3] = ["Automática", "Sem borda", "Cor escolhida"];
pub const NO_FRAME: usize = 1;
pub const FRAME_CUSTOM: usize = 2;

/// As opacidades do menu, para os ícones e para o popup (nas Opções vai de 1 em 1).
pub const OPACITIES: [u32; 8] = [100, 95, 90, 80, 60, 40, 20, 0];

/// Quanto as cores das medidas têm de se destacar do fundo.
pub const CONTRASTS: [&str; 3] = ["Normal: ajusta só a cor que não se lê", "Forte: para enxergar melhor", "Nenhum: as cores como são"];
/// A razão de contraste mínima de cada um (1 = tanto faz, 21 = preto no branco).
const RATIOS: [f32; 3] = [3.0, 5.0, 1.0];

const DARK: Rgb = (0x14, 0x1A, 0x22);
const LIGHT: Rgb = (0xF4, 0xF6, 0xF8);
/// Barras de exemplo, e o palpite pelo tema quando não dá para ler a tela.
pub const DARK_BAR: Rgb = (0x1C, 0x1C, 0x1C);
pub const LIGHT_BAR: Rgb = (0xEE, 0xEE, 0xEE);

/// O que o usuário escolheu.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Choice {
    pub mode: usize,
    pub color: Rgb,
    /// Em por cento: 0 deixa só as medidas sobre a barra.
    pub opacity: u32,
    pub frame: usize,
    pub frame_color: Rgb,
    /// A borda também nos ícones de números.
    pub frame_text: bool,
    pub rounded: bool,
    pub contrast: usize,
}

pub const DEFAULT: Choice = Choice { mode: 0, color: DARK, opacity: 100, frame: 0, frame_color: (0x7E, 0x81, 0x85), frame_text: false, rounded: true, contrast: 0 };

impl Choice {
    pub fn load(store: &Store) -> Self {
        let color = |key, default| store.get(key).and_then(|text| u32::from_str_radix(text, 16).ok()).map_or(default, |c| (c >> 16 & 0xFF, c >> 8 & 0xFF, c & 0xFF));
        let index = |key, count: usize| (store.number(key, 0) as usize).min(count - 1);
        Self {
            mode: index(MODE_KEY, MODES.len()),
            color: color(COLOR_KEY, DEFAULT.color),
            opacity: store.number(OPACITY_KEY, DEFAULT.opacity).min(100),
            frame: index(FRAME_KEY, FRAMES.len()),
            frame_color: color(FRAME_COLOR_KEY, DEFAULT.frame_color),
            frame_text: store.flag(FRAME_TEXT_KEY, DEFAULT.frame_text),
            rounded: store.flag(ROUNDED_KEY, DEFAULT.rounded),
            contrast: index(CONTRAST_KEY, CONTRASTS.len()),
        }
    }

    pub fn save(&self, store: &mut Store) {
        let text = |(r, g, b): Rgb| format!("{r:02X}{g:02X}{b:02X}");
        store.set(MODE_KEY, self.mode);
        store.set(COLOR_KEY, text(self.color));
        store.set(OPACITY_KEY, self.opacity);
        store.set(FRAME_KEY, self.frame);
        store.set(FRAME_COLOR_KEY, text(self.frame_color));
        store.set(FRAME_TEXT_KEY, self.frame_text as u8);
        store.set(ROUNDED_KEY, self.rounded as u8);
        store.set(CONTRAST_KEY, self.contrast);
        store.save();
    }

    /// Como os ícones ficam sobre uma barra desta cor.
    pub fn style(&self, bar: Rgb) -> Style {
        let paint = match self.mode {
            0 => matching(bar),
            1 => DARK,
            2 => LIGHT,
            _ => self.color,
        };
        Style {
            back: mix(bar, paint, self.opacity as f32 / 100.0),
            paint,
            alpha: (self.opacity * 255 + 50) / 100,
            frame: match self.frame {
                0 => Frame::Auto,
                1 => Frame::None,
                _ => Frame::Color(self.frame_color),
            },
            frame_text: self.frame_text,
            rounded: self.rounded,
            contrast: RATIOS[self.contrast],
        }
    }

    /// Os números têm caixinha agora?
    pub fn boxed_numbers(&self) -> bool {
        self.frame_text && self.frame != NO_FRAME
    }

    /// Põe ou tira a caixinha dos números. Sem borda nenhuma, pedi-la traz
    /// a automática de volta.
    pub fn toggle_numbers(self) -> Self {
        let on = !self.boxed_numbers();
        Self { frame_text: on, frame: if on && self.frame == NO_FRAME { 0 } else { self.frame }, ..self }
    }

    /// A cor da barra faz diferença neste fundo?
    fn follows_bar(&self) -> bool {
        self.mode == 0 || self.opacity < 100
    }
}

/// O fundo que combina com a barra: o tom dela, levado para o escuro ou para
/// o claro até sobrar contraste para as cores das medidas.
fn matching(bar: Rgb) -> Rgb {
    let dark = is_dark(bar);
    let target = if dark { (0, 0, 0) } else { (255, 255, 255) };
    (0..=20)
        .map(|step| mix(bar, target, step as f32 / 20.0))
        .find(|&back| if dark { luminance(back) <= 0.02 } else { luminance(back) >= 0.80 })
        .unwrap_or(target)
}

/// Barra escura? As de tom médio (cores de destaque) contam como escuras.
pub fn is_dark(bar: Rgb) -> bool {
    luminance(bar) < 0.30
}

// --- Acompanhar a barra ------------------------------------------------------------------

/// De quantos em quantos tiques a barra é relida: ler a tela custa pouco, mas
/// não é de graça, e a cor quase nunca muda.
const EVERY: u32 = 10;

pub struct Watch {
    pub bar: Rgb,
    /// A cor veio da tela, e não do tema.
    pub seen: bool,
    /// Uma cor nova, à espera de uma segunda leitura igual: no meio de uma
    /// animação, ou com o mouse passando, a primeira não vale.
    pending: Option<Rgb>,
    wait: u32,
}

impl Watch {
    pub fn new() -> Self {
        Self { bar: theme_bar(), seen: false, pending: None, wait: 0 }
    }

    /// O Windows avisou que algo mudou (tema, cor, papel de parede).
    pub fn hurry(&mut self) {
        self.wait = 0;
        if !self.seen {
            self.bar = theme_bar();
        }
    }

    /// Um tique. `rects` diz onde estão os ícones e só é chamada na hora de
    /// ler; `wanted` pede a leitura mesmo que o fundo não dependa da barra
    /// (a prévia). Devolve `true` se a cor da barra mudou.
    pub fn tick(&mut self, choice: &Choice, wanted: bool, icon: i32, rects: impl FnOnce() -> Vec<RECT>) -> bool {
        if !wanted && !choice.follows_bar() {
            return false;
        }
        if self.wait > 0 {
            self.wait -= 1;
            return false;
        }
        self.wait = EVERY;
        match read(&rects(), icon) {
            Some(color) => self.saw(color),
            None => false,
        }
    }

    fn saw(&mut self, color: Rgb) -> bool {
        if self.seen && close(color, self.bar) {
            self.pending = None;
            return false;
        }
        if self.pending.is_some_and(|pending| close(color, pending)) {
            self.pending = None;
            self.seen = true;
            let changed = color != self.bar;
            self.bar = color;
            return changed;
        }
        self.pending = Some(color);
        self.wait = 0;
        false
    }
}

/// Quase a mesma cor: não vale redesenhar por isso.
fn close(a: Rgb, b: Rgb) -> bool {
    a.0.abs_diff(b.0) + a.1.abs_diff(b.1) + a.2.abs_diff(b.2) <= 24
}

/// A cor da barra em volta do primeiro ícone em que dá para ler; se o Windows
/// não disser onde eles estão, a da barra inteira.
fn read(rects: &[RECT], icon: i32) -> Option<Rgb> {
    if rects.is_empty() {
        let bar = taskbar()?;
        // Longe da linha do contorno e dos botões, que ficam no meio.
        let inset = (bar.right - bar.left).min(bar.bottom - bar.top) / 10 + 1;
        return edge(RECT { left: bar.left + inset, top: bar.top + inset, right: bar.right - inset, bottom: bar.bottom - inset });
    }
    let mut cursor = POINT::default();
    let _ = unsafe { GetCursorPos(&mut cursor) };
    rects.iter().find_map(|r| {
        // Com o mouse em cima, o Windows realça o ícone: não é a cor da barra.
        if cursor.x >= r.left && cursor.x < r.right && cursor.y >= r.top && cursor.y < r.bottom {
            return None;
        }
        // Um quadro logo por fora do ícone, que fica no centro do lugar dele.
        let (x, y, half) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2, icon / 2 + 2);
        if on_taskbar(POINT { x, y }) { edge(RECT { left: x - half, top: y - half, right: x + half, bottom: y + half }) } else { None }
    })
}

/// A barra de tarefas principal, se está à vista.
fn taskbar() -> Option<RECT> {
    let mut rect = RECT::default();
    unsafe {
        let window = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        GetWindowRect(window, &mut rect).ok()?;
    }
    on_taskbar(POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 }).then_some(rect)
}

/// É mesmo a barra de tarefas que está visível ali? Outra janela pode cobri-la.
fn on_taskbar(point: POINT) -> bool {
    unsafe {
        let window = GetAncestor(WindowFromPoint(point), GA_ROOT);
        let mut name = [0u16; 64];
        let length = GetClassNameW(window, &mut name).max(0) as usize;
        matches!(String::from_utf16_lossy(&name[..length]).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    }
}

/// A mediana dos pixels da tela na borda de um retângulo.
fn edge(area: RECT) -> Option<Rgb> {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if width < 4 || height < 4 {
        return None;
    }
    let mut pixels = vec![0u32; (width * height) as usize];
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let mut done = false;
        if let Ok(bitmap) = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(memory, bitmap.into());
            done = BitBlt(memory, 0, 0, width, height, Some(screen), area.left, area.top, SRCCOPY).is_ok();
            if done {
                std::ptr::copy_nonoverlapping(bits as *const u32, pixels.as_mut_ptr(), pixels.len());
            }
            SelectObject(memory, old);
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        if !done {
            return None;
        }
    }
    Some(edge_median(&pixels, width as usize))
}

/// A mediana, canal a canal, dos pixels da borda de uma imagem.
fn edge_median(pixels: &[u32], width: usize) -> Rgb {
    let rows = pixels.len() / width;
    let edge: Vec<u32> = (0..pixels.len()).filter(|i| i / width == 0 || i / width == rows - 1 || i % width == 0 || i % width == width - 1).map(|i| pixels[i]).collect();
    let median = |shift: u32| {
        let mut values: Vec<u32> = edge.iter().map(|pixel| pixel >> shift & 0xFF).collect();
        values.sort_unstable();
        values[values.len() / 2]
    };
    (median(16), median(8), median(0))
}

/// O palpite pelo tema do Windows.
fn theme_bar() -> Rgb {
    const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    if dword(PERSONALIZE, w!("SystemUsesLightTheme")) == Some(1) {
        return LIGHT_BAR;
    }
    // Com o tema escuro a barra pode usar a cor de destaque (0xAABBGGRR).
    if dword(PERSONALIZE, w!("ColorPrevalence")) == Some(1)
        && let Some(c) = dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
    {
        return (c & 0xFF, c >> 8 & 0xFF, c >> 16 & 0xFF);
    }
    DARK_BAR
}

fn dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some(&mut value as *mut u32 as *mut c_void), Some(&mut size)) };
    status.is_ok().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icon::{NET_THEMES, contrast};

    /// Em qualquer barra e em qualquer fundo, toda cor de medida se lê.
    #[test]
    fn toda_cor_se_le() {
        for r in (0..=255).step_by(51) {
            for g in (0..=255).step_by(51) {
                for b in (0..=255).step_by(51) {
                    let bar = (r, g, b);
                    for (mode, opacity) in (0..MODES.len()).flat_map(|mode| [100, 60, 30, 0].map(|opacity| (mode, opacity))) {
                        let style = Choice { mode, opacity, color: bar, ..DEFAULT }.style(bar);
                        for color in NET_THEMES.iter().flat_map(|theme| theme.1) {
                            let ink = style.readable(color);
                            assert!(contrast(ink, style.back) >= 2.99, "{mode} {opacity}% {bar:?} {color:?} -> {ink:?}");
                            assert!(contrast(style.readable_text(color), style.back) >= 4.49, "{mode} {opacity}% {bar:?} {color:?}: letras");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fundo_acompanha_a_barra() {
        assert!(is_dark(DEFAULT.style(DARK_BAR).back) && !is_dark(DEFAULT.style(LIGHT_BAR).back));
        // Uma barra azul-clara continua azulada, só mais clara.
        let (r, _, b) = DEFAULT.style((0xD2, 0xE6, 0xF5)).back;
        assert!(r < b && r >= 0xD2);
        // "Cores como são" não mexe em nada.
        assert_eq!(Choice { contrast: 2, ..DEFAULT }.style(LIGHT_BAR).readable((0xFF, 0xDC, 0x38)), (0xFF, 0xDC, 0x38));
    }

    /// Com 0% o ícone fica transparente, e o contraste é com a barra.
    #[test]
    fn opacidade() {
        let style = Choice { mode: 1, opacity: 0, ..DEFAULT }.style(LIGHT_BAR);
        assert_eq!((style.alpha, style.back), (0, LIGHT_BAR));
        assert_eq!(DEFAULT.style(LIGHT_BAR).alpha, 255);
        assert!(Choice { mode: 1, opacity: 99, ..DEFAULT }.follows_bar() && !Choice { mode: 1, ..DEFAULT }.follows_bar());
    }

    #[test]
    fn caixinha_dos_numeros() {
        assert!(!DEFAULT.boxed_numbers());
        assert!(DEFAULT.toggle_numbers().boxed_numbers());
        assert_eq!(DEFAULT.toggle_numbers().toggle_numbers(), DEFAULT);
        let bare = Choice { frame: NO_FRAME, frame_text: true, ..DEFAULT };
        assert!(!bare.boxed_numbers() && bare.toggle_numbers().boxed_numbers());
    }

    /// Uma leitura só não troca o fundo; duas iguais trocam, uma vez.
    #[test]
    fn so_troca_com_duas_leituras() {
        let mut watch = Watch { bar: DARK_BAR, seen: true, pending: None, wait: 0 };
        assert!(!watch.saw((0x20, 0x20, 0x20)), "quase igual");
        assert!(!watch.saw(LIGHT_BAR));
        assert!(!watch.saw((0, 120, 215)), "mudou de novo: ainda animando");
        assert!(watch.saw((0, 121, 215)));
        assert!(!watch.saw((0, 121, 215)));
        assert_eq!(watch.bar, (0, 121, 215));
    }

    #[test]
    fn mediana_ignora_o_icone_e_manchas() {
        let mut pixels = vec![0x00D2_E6F5u32; 100];
        pixels[44] = 0;
        pixels[3] = 0x00FF_0000;
        assert_eq!(edge_median(&pixels, 10), (0xD2, 0xE6, 0xF5));
    }
}
