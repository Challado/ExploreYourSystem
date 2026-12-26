//! Pintura do que o programa desenha sozinho (faixa de filtros, gráficos da
//! janela de Detalhes, painel de informações, mira, núcleos na barra de
//! status), com o mesmo Direct2D da Performance e do popup: o alvo sai de
//! `perf::hwnd_target` (ou `perf::dc_target`), que desenha pela placa de vídeo
//! quando "Desenhar pela placa de vídeo (GPU)" está ligado (e o sistema
//! aceita) e por software quando não.
//! Mudar a opção refaz os alvos no próximo quadro (`perf::gpu_epoch`).
//!
//! As medidas são em DIPs (1/96 de polegada): o alvo já leva o DPI da janela.

use crate::compat::GetDpiForWindow;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_TRIMMING_GRANULARITY_NONE,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::w;
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Cor em 0xRRGGBB.
pub fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

struct Surface<T> {
    rt: T,
    /// A janela do alvo (0 no alvo de HDC): outra janela, outro alvo.
    hwnd: isize,
    brush: ID2D1SolidColorBrush,
    dpi: f32,
    epoch: u32,
}

/// Fábricas, formatos de texto e o alvo de uma janela.
pub struct Canvas {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    /// (tamanho em décimos de DIP, negrito, alinhamento) → formato.
    formats: Vec<((u32, bool, u8), IDWriteTextFormat)>,
    surface: Option<Surface<ID2D1HwndRenderTarget>>,
    /// A `perf::gpu_epoch` em que a fábrica foi criada.
    epoch: u32,
    /// Alvo para pintar no HDC de outro controle (`paint_dc`).
    dc: Option<Surface<ID2D1DCRenderTarget>>,
}

/// Um formato de texto do Segoe UI, numa linha, centrado na vertical, com
/// reticências quando não cabe.
fn format<'a>(
    dwrite: &IDWriteFactory,
    formats: &'a mut Vec<((u32, bool, u8), IDWriteTextFormat)>,
    size: f32,
    bold: bool,
    align: Align,
) -> Option<&'a IDWriteTextFormat> {
    let key = ((size * 10.0).round() as u32, bold, align as u8);
    if let Some(at) = formats.iter().position(|(k, _)| *k == key) {
        return Some(&formats[at].1);
    }
    unsafe {
        let weight = if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let f = dwrite.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("")).ok()?;
        let alignment = match align {
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        let _ = f.SetTextAlignment(alignment);
        let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        if let Ok(sign) = dwrite.CreateEllipsisTrimmingSign(&f) {
            let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            let _ = f.SetTrimming(&trimming, &sign);
        }
        formats.push((key, f));
    }
    formats.last().map(|(_, f)| f)
}

impl Canvas {
    pub fn new() -> Option<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            Some(Self { d2d, dwrite, formats: Vec::new(), surface: None, dc: None, epoch: crate::perf::gpu_epoch() })
        }
    }

    /// Solta os alvos (a opção da GPU mudou ou a janela vai embora).
    pub fn release(&mut self) {
        self.surface = None;
        self.dc = None;
    }

    /// A opção da GPU mudou desde a fábrica: fábrica e alvos novos, como
    /// num processo recém-aberto.
    fn renew(&mut self) {
        let epoch = crate::perf::gpu_epoch();
        if self.epoch == epoch {
            return;
        }
        self.release();
        if let Ok(d2d) = unsafe { D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) } {
            self.d2d = d2d;
            self.epoch = epoch;
        }
    }

    /// A largura de um texto numa linha, em DIPs.
    pub fn measure(&mut self, text: &str, size: f32, bold: bool) -> f32 {
        let Some(f) = format(&self.dwrite, &mut self.formats, size, bold, Align::Left) else { return 0.0 };
        let text: Vec<u16> = crate::lang::tr(text).encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&text, f, 10_000.0, 100.0) else { return 0.0 };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_err() {
                return 0.0;
            }
            metrics.widthIncludingTrailingWhitespace
        }
    }

    /// Pinta a janela inteira (chamar no WM_PAINT; a janela fica validada).
    /// `draw` recebe o quadro já limpo com `back`.
    pub fn paint(&mut self, hwnd: HWND, back: u32, draw: impl FnOnce(&mut Frame)) {
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut client);
        }
        let (width, height) = (client.right.max(1) as u32, client.bottom.max(1) as u32);
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;
        self.renew();
        let epoch = crate::perf::gpu_epoch();
        if self.surface.as_ref().is_some_and(|s| s.dpi != dpi || s.epoch != epoch || s.hwnd != hwnd.0 as isize) {
            self.surface = None;
        }
        if self.surface.is_none() {
            self.surface = unsafe {
                crate::perf::hwnd_target(&self.d2d, hwnd, width, height, dpi)
                    .ok()
                    .and_then(|rt| rt.CreateSolidColorBrush(&color(0), None).ok().map(|brush| Surface { rt, hwnd: hwnd.0 as isize, brush, dpi, epoch }))
            };
        }
        if let Some(surface) = &self.surface {
            unsafe {
                let size = surface.rt.GetPixelSize();
                if size.width != width || size.height != height {
                    let _ = surface.rt.Resize(&D2D_SIZE_U { width, height });
                }
                surface.rt.BeginDraw();
                surface.rt.Clear(Some(&color(back)));
            }
            let mut frame = Frame {
                rt: &surface.rt,
                brush: &surface.brush,
                d2d: &self.d2d,
                dwrite: &self.dwrite,
                formats: &mut self.formats,
                width: width as f32 * 96.0 / dpi,
                height: height as f32 * 96.0 / dpi,
            };
            draw(&mut frame);
            let ended = unsafe { surface.rt.EndDraw(None, None) };
            // Alvo perdido (troca de driver, sessão remota…): refeito no próximo
            // quadro; a GPU que falha devolve o desenho à CPU.
            if let Err(e) = ended {
                crate::perf::draw_failed(e.code());
                self.surface = None;
            }
        }
        unsafe {
            let _ = ValidateRect(Some(hwnd), None);
        }
    }

    /// Pinta `area` (em pixels) do HDC de outro controle, como num
    /// WM_DRAWITEM. O quadro começa em (0, 0) no canto de `area`, sem limpar.
    pub fn paint_dc(&mut self, hdc: HDC, area: RECT, dpi: u32, draw: impl FnOnce(&mut Frame)) {
        let dpi = dpi.max(96) as f32;
        self.renew();
        let epoch = crate::perf::gpu_epoch();
        if self.dc.as_ref().is_some_and(|s| s.dpi != dpi || s.epoch != epoch) {
            self.dc = None;
        }
        if self.dc.is_none() {
            self.dc = unsafe {
                crate::perf::dc_target(&self.d2d, dpi)
                    .ok()
                    .and_then(|rt| rt.CreateSolidColorBrush(&color(0), None).ok().map(|brush| Surface { rt, hwnd: 0, brush, dpi, epoch }))
            };
        }
        let Some(surface) = &self.dc else { return };
        unsafe {
            if surface.rt.BindDC(hdc, &area).is_err() {
                return;
            }
            surface.rt.BeginDraw();
        }
        let mut frame = Frame {
            rt: &surface.rt,
            brush: &surface.brush,
            d2d: &self.d2d,
            dwrite: &self.dwrite,
            formats: &mut self.formats,
            width: (area.right - area.left) as f32 * 96.0 / dpi,
            height: (area.bottom - area.top) as f32 * 96.0 / dpi,
        };
        draw(&mut frame);
        let ended = unsafe { surface.rt.EndDraw(None, None) };
        if let Err(e) = ended {
            crate::perf::draw_failed(e.code());
            self.dc = None;
        }
    }
}

/// Um quadro em desenho.
pub struct Frame<'a> {
    rt: &'a ID2D1RenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    d2d: &'a ID2D1Factory,
    dwrite: &'a IDWriteFactory,
    formats: &'a mut Vec<((u32, bool, u8), IDWriteTextFormat)>,
    /// O tamanho da janela, em DIPs.
    pub width: f32,
    pub height: f32,
}

impl Frame<'_> {
    fn paint_with(&self, rgb: u32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color(rgb)) };
        self.brush
    }

    /// Retângulos e linhas retas nítidos (sem suavização) ou suavizados (curvas).
    pub fn crisp(&self, on: bool) {
        unsafe { self.rt.SetAntialiasMode(if on { D2D1_ANTIALIAS_MODE_ALIASED } else { D2D1_ANTIALIAS_MODE_PER_PRIMITIVE }) };
    }

    pub fn fill(&self, left: f32, top: f32, right: f32, bottom: f32, rgb: u32) {
        unsafe { self.rt.FillRectangle(&D2D_RECT_F { left, top, right, bottom }, self.paint_with(rgb)) };
    }

    /// Moldura de `width` DIPs por dentro do retângulo.
    pub fn outline(&self, left: f32, top: f32, right: f32, bottom: f32, rgb: u32, width: f32) {
        let half = width / 2.0;
        let r = D2D_RECT_F { left: left + half, top: top + half, right: right - half, bottom: bottom - half };
        unsafe { self.rt.DrawRectangle(&r, self.paint_with(rgb), width, None) };
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, rgb: u32, width: f32) {
        unsafe { self.rt.DrawLine(Vector2::new(x1, y1), Vector2::new(x2, y2), self.paint_with(rgb), width, None) };
    }

    pub fn ellipse(&self, x: f32, y: f32, radius: f32, rgb: u32, width: f32) {
        let e = D2D1_ELLIPSE { point: Vector2::new(x, y), radiusX: radius, radiusY: radius };
        unsafe { self.rt.DrawEllipse(&e, self.paint_with(rgb), width, None) };
    }

    /// Uma forma fechada preenchida (por exemplo, a área sob uma curva).
    pub fn polygon(&self, points: &[Vector2], rgb: u32) {
        self.path(points, true, rgb, 0.0);
    }

    /// Uma linha que passa pelos pontos.
    pub fn polyline(&self, points: &[Vector2], rgb: u32, width: f32) {
        self.path(points, false, rgb, width);
    }

    fn path(&self, points: &[Vector2], filled: bool, rgb: u32, width: f32) {
        if points.len() < 2 {
            return;
        }
        unsafe {
            let Ok(path) = self.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(points[0], if filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
            sink.AddLines(&points[1..]);
            sink.EndFigure(if filled { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            if sink.Close().is_err() {
                return;
            }
            if filled {
                self.rt.FillGeometry(&path, self.paint_with(rgb), None);
            } else {
                self.rt.DrawGeometry(&path, self.paint_with(rgb), width, None);
            }
        }
    }

    /// Texto numa linha dentro do retângulo, centrado na vertical.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, text: &str, left: f32, top: f32, right: f32, bottom: f32, rgb: u32, size: f32, bold: bool, align: Align) {
        let Some(f) = format(self.dwrite, self.formats, size, bold, align) else { return };
        let text: Vec<u16> = crate::lang::tr(text).encode_utf16().collect();
        let rect = D2D_RECT_F { left, top, right: right.max(left), bottom };
        unsafe {
            self.brush.SetColor(&color(rgb));
            draw_text(self.rt, &text, f, &rect, self.brush);
        }
    }

    /// A largura de um texto numa linha, em DIPs.
    pub fn measure(&mut self, text: &str, size: f32, bold: bool) -> f32 {
        let Some(f) = format(self.dwrite, self.formats, size, bold, Align::Left) else { return 0.0 };
        line_width(&crate::lang::tr(text).encode_utf16().collect::<Vec<_>>(), f)
    }

    /// Desenha só dentro do retângulo.
    pub fn clipped(&mut self, left: f32, top: f32, right: f32, bottom: f32, draw: impl FnOnce(&mut Self)) {
        unsafe { self.rt.PushAxisAlignedClip(&D2D_RECT_F { left, top, right, bottom }, D2D1_ANTIALIAS_MODE_ALIASED) };
        draw(self);
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    /// Um ícone do Windows no retângulo. Os pixels são lidos do ícone
    /// (cor e, nos ícones sem transparência própria, a máscara) e viram um
    /// bitmap do Direct2D; sem WIC, que pediria COM na linha da janela.
    pub fn icon(&self, icon: windows::Win32::UI::WindowsAndMessaging::HICON, left: f32, top: f32, right: f32, bottom: f32) {
        use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES};
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        let Some((side, pixels)) = icon_pixels(icon) else { return };
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U { width: side.0, height: side.1 };
        let Ok(bitmap) = (unsafe { self.rt.CreateBitmap(size, Some(pixels.as_ptr() as *const _), side.0 * 4, &props) }) else { return };
        let r = D2D_RECT_F { left, top, right, bottom };
        unsafe { self.rt.DrawBitmap(&bitmap, Some(&r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) };
    }
}

/// Os pixels de um ícone em BGRA pré-multiplicado, de cima para baixo.
fn icon_pixels(icon: windows::Win32::UI::WindowsAndMessaging::HICON) -> Option<((u32, u32), Vec<u8>)> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).ok()?;
        let free = |b: HBITMAP| {
            if !b.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
        };
        // Ícone monocromático (sem bitmap de cor): raro nos arquivos; fica sem desenho.
        if info.hbmColor.is_invalid() {
            free(info.hbmMask);
            return None;
        }
        let mut bm = BITMAP::default();
        GetObjectW(HGDIOBJ(info.hbmColor.0), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
        let (width, height) = (bm.bmWidth.max(0) as u32, bm.bmHeight.max(0) as u32);
        let read = |bitmap: HBITMAP| -> Option<Vec<u8>> {
            let mut header = BITMAPINFO::default();
            header.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut data = vec![0u8; (width * height * 4) as usize];
            let dc = GetDC(None);
            let lines = GetDIBits(dc, bitmap, 0, height, Some(data.as_mut_ptr() as *mut _), &mut header, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            (lines == height as i32).then_some(data)
        };
        let color = if width > 0 && height > 0 { read(info.hbmColor) } else { None };
        let mask = color.as_ref().filter(|c| !c.chunks_exact(4).any(|p| p[3] != 0)).and_then(|_| read(info.hbmMask));
        free(info.hbmColor);
        free(info.hbmMask);
        let mut pixels = color?;
        match mask {
            // Sem alfa: opaco onde a máscara é preta.
            Some(mask) => {
                for (p, m) in pixels.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                    p[3] = if m[0] == 0 { 255 } else { 0 };
                    if p[3] == 0 {
                        p[..3].fill(0);
                    }
                }
            }
            None => {
                for p in pixels.chunks_exact_mut(4) {
                    let a = p[3] as u32;
                    for c in &mut p[..3] {
                        *c = (*c as u32 * a / 255) as u8;
                    }
                }
            }
        }
        Some(((width, height), pixels))
    }
}
/// Escreve `text` em `rect`. Numa tradução mais comprida que o português, para
/// o qual os lugares foram medidos, as letras se estreitam até caber (como em
/// `ui::fit_font`, nos diálogos), em vez de o fim do texto sumir.
pub fn draw_text(rt: &ID2D1RenderTarget, text: &[u16], format: &IDWriteTextFormat, rect: &D2D_RECT_F, brush: &ID2D1SolidColorBrush) {
    let draw = |rect: &D2D_RECT_F| unsafe { rt.DrawText(text, format, rect, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL) };
    let room = rect.right - rect.left;
    let narrow = if room > 0.0 && crate::lang::current() != crate::lang::NATIVE { room / natural_width(text, format).max(1.0) } else { 1.0 };
    if narrow >= 1.0 {
        return draw(rect);
    }
    let narrow = narrow.max(NARROWEST);
    unsafe {
        // O lado em que o texto encosta fica parado.
        let still = match format.GetTextAlignment() {
            DWRITE_TEXT_ALIGNMENT_TRAILING => rect.right,
            DWRITE_TEXT_ALIGNMENT_CENTER => (rect.left + rect.right) / 2.0,
            _ => rect.left,
        };
        let mut before = Matrix3x2::identity();
        rt.GetTransform(&mut before);
        // Encolhe na horizontal em volta de `still` e depois segue a rolagem que já valia.
        let shift = still * (1.0 - narrow);
        rt.SetTransform(&Matrix3x2 {
            m11: narrow * before.m11,
            m12: narrow * before.m12,
            m21: before.m21,
            m22: before.m22,
            m31: shift * before.m11 + before.m31,
            m32: shift * before.m12 + before.m32,
        });
        let wide = |x: f32| still + (x - still) / narrow;
        draw(&D2D_RECT_F { left: wide(rect.left), right: wide(rect.right), ..*rect });
        rt.SetTransform(&before);
    }
}

/// O mais estreito que ainda se lê, em relação à letra normal.
const NARROWEST: f32 = 0.64;

/// A largura do texto numa linha só; zero no que pode quebrar em várias ou já
/// termina em reticências.
pub fn natural_width(text: &[u16], format: &IDWriteTextFormat) -> f32 {
    let (mut trimming, mut sign) = (DWRITE_TRIMMING::default(), None);
    let _ = unsafe { format.GetTrimming(&mut trimming, &mut sign) };
    if unsafe { format.GetWordWrapping() } != DWRITE_WORD_WRAPPING_NO_WRAP || trimming.granularity != DWRITE_TRIMMING_GRANULARITY_NONE {
        return 0.0;
    }
    line_width(text, format)
}

/// A largura do texto sem quebras.
fn line_width(text: &[u16], format: &IDWriteTextFormat) -> f32 {
    thread_local! {
        static FACTORY: Option<IDWriteFactory> = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok();
    }
    FACTORY.with(|factory| unsafe {
        let Some(factory) = factory else { return 0.0 };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let measured = factory.CreateTextLayout(text, format, 10_000.0, 100.0).and_then(|layout| layout.GetMetrics(&mut metrics));
        if measured.is_ok() { metrics.widthIncludingTrailingWhitespace } else { 0.0 }
    })
}
