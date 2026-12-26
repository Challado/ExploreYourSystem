//! O que é desenhado por nós, com o GDI: gráficos da Performance, popup e ícones
//! da bandeja.

use alloc::string::String;
use alloc::vec::Vec;

use crate::aw;
use crate::past::UNKNOWN;
use crate::text::z;
use crate::win::*;

pub const BLUE: u32 = 0x1C6FB5;
pub const RED: u32 = 0xC0392B;
pub const GREEN: u32 = 0x2E8B57;
pub const OLIVE: u32 = 0xA6A000;

/// Um quadro fora da tela, copiado de uma vez para não piscar.
pub struct Frame {
    pub dc: H,
    to: H,
    bitmap: H,
    before: H,
    size: Rect,
}

impl Frame {
    pub fn new(to: H, size: Rect, back: u32) -> Self {
        unsafe {
            let dc = CreateCompatibleDC(to);
            let bitmap = CreateCompatibleBitmap(to, size.width().max(1), size.height().max(1));
            let before = SelectObject(dc, bitmap);
            SetBkMode(dc, 1);
            let frame = Self { dc, to, bitmap, before, size };
            frame.fill(size, back);
            frame
        }
    }

    pub fn fill(&self, area: Rect, color: u32) {
        unsafe {
            let brush = CreateSolidBrush(rgb(color));
            FillRect(self.dc, &area, brush);
            DeleteObject(brush);
        }
    }

    /// Um retângulo só com a borda.
    pub fn frame(&self, r: Rect, color: u32) {
        self.fill(Rect { bottom: r.top + 1, ..r }, color);
        self.fill(Rect { top: r.bottom - 1, ..r }, color);
        self.fill(Rect { right: r.left + 1, ..r }, color);
        self.fill(Rect { left: r.right - 1, ..r }, color);
    }

    /// Um texto numa linha, com reticências se não couber. `align`: 0 à esquerda,
    /// 1 no meio, 2 à direita.
    pub fn text(&self, font: H, mut area: Rect, text: &str, color: u32, align: u32) {
        let text = z(text);
        unsafe {
            let before = SelectObject(self.dc, font);
            SetTextColor(self.dc, rgb(color));
            // DT_SINGLELINE, DT_VCENTER, DT_NOPREFIX e DT_END_ELLIPSIS; e DT_NOCLIP,
            // porque o último número de um texto à direita perderia a borda.
            aw!(DrawTextA / DrawTextW(self.dc, text.ptr(), -1, &mut area, align | 0x20 | 4 | 0x100 | 0x800 | 0x8000));
            SelectObject(self.dc, before);
        }
    }

    /// Um texto no meio da largura, em quantas linhas precisar.
    pub fn paragraph(&self, font: H, mut area: Rect, text: &str, color: u32) {
        let text = z(text);
        unsafe {
            let before = SelectObject(self.dc, font);
            SetTextColor(self.dc, rgb(color));
            // DT_CENTER, DT_WORDBREAK e DT_NOPREFIX.
            aw!(DrawTextA / DrawTextW(self.dc, text.ptr(), -1, &mut area, 1 | 0x10 | 0x800));
            SelectObject(self.dc, before);
        }
    }

    /// A linha de um gráfico (e a área debaixo dela), com a leitura mais nova à
    /// direita. Os valores vão de 0 a `top`.
    pub fn series(&self, area: Rect, values: impl DoubleEndedIterator<Item = u32>, top: u32, line: u32, below: Option<u32>) {
        let height = area.height() - 2;
        let y = |v: u32| area.bottom - 1 - (v.min(top) as u64 * height as u64 / top.max(1) as u64) as i32;
        let points: Vec<Point> = values.rev().take(area.width().max(1) as usize).enumerate().map(|(i, v)| Point { x: area.right - 1 - i as i32, y: y(v) }).collect();
        self.line(points, area.bottom, line, below);
    }

    /// Uma curva espalhada por toda a largura: `wide` pontos de um lado ao outro, com os
    /// valores encostados à direita. Onde não houve leitura ela se interrompe.
    pub fn curve(&self, area: Rect, values: &[u32], wide: usize, top: u32, line: u32, below: Option<u32>) {
        let height = area.height() - 2;
        let mut points = Vec::new();
        for (i, value) in values.iter().enumerate() {
            if *value == UNKNOWN {
                self.line(core::mem::take(&mut points), area.bottom, line, below);
                continue;
            }
            points.push(Point { x: spot(area, wide, wide.saturating_sub(values.len()) + i), y: area.bottom - 1 - ((*value).min(top) as u64 * height as u64 / top.max(1) as u64) as i32 });
        }
        self.line(points, area.bottom, line, below);
    }

    fn line(&self, mut points: Vec<Point>, bottom: i32, line: u32, below: Option<u32>) {
        if points.len() < 2 {
            return;
        }
        unsafe {
            if let Some(below) = below {
                let (first, last) = (points[0].x, points[points.len() - 1].x);
                points.extend([Point { x: last, y: bottom }, Point { x: first, y: bottom }]);
                let (brush, pen) = (CreateSolidBrush(rgb(below)), CreatePen(0, 1, rgb(below)));
                let (old_brush, old_pen) = (SelectObject(self.dc, brush), SelectObject(self.dc, pen));
                Polygon(self.dc, points.as_ptr(), points.len() as i32);
                SelectObject(self.dc, old_brush);
                SelectObject(self.dc, old_pen);
                DeleteObject(brush);
                DeleteObject(pen);
                points.truncate(points.len() - 2);
            }
            let pen = CreatePen(0, 1, rgb(line));
            let old = SelectObject(self.dc, pen);
            Polyline(self.dc, points.as_ptr(), points.len() as i32);
            SelectObject(self.dc, old);
            DeleteObject(pen);
        }
    }

    /// A largura de um texto.
    pub fn width(&self, font: H, text: &str) -> i32 {
        let (text, mut area) = (z(text), Rect::default());
        unsafe {
            let before = SelectObject(self.dc, font);
            // DT_CALCRECT, numa linha só e sem "&".
            aw!(DrawTextA / DrawTextW(self.dc, text.ptr(), -1, &mut area, 0x400 | 0x20 | 0x800));
            SelectObject(self.dc, before);
        }
        area.width()
    }

    /// Leva o quadro à tela.
    pub fn show(&self) {
        unsafe { BitBlt(self.to, 0, 0, self.size.width(), self.size.height(), self.dc, 0, 0, 0x00CC_0020) };
    }
}

/// Onde fica, na largura, o ponto `at` de `wide`.
pub fn spot(area: Rect, wide: usize, at: usize) -> i32 {
    let steps = (wide as i64 - 1).max(1);
    area.left + ((at as i64 * (area.width() as i64 - 1) + steps / 2) / steps) as i32
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Mistura de duas cores: `part` de 0 (só `a`) a 256 (só `b`).
pub fn blend(a: u32, b: u32, part: u32) -> u32 {
    let mix = |shift: u32| ((a >> shift & 0xFF) * (256 - part) + (b >> shift & 0xFF) * part) >> 8 << shift;
    mix(0) | mix(8) | mix(16)
}

// --- Ícones da bandeja -----------------------------------------------------------------------

pub const STYLES: [&str; 3] = ["Gráfico em área", "Barras", "Números"];

/// Um ícone da bandeja: duas medidas em milésimos, com o histórico da primeira e
/// da segunda; `label` é o que o estilo de números escreve.
pub struct Picture<'a> {
    pub style: i32,
    pub colors: [u32; 2],
    pub values: [Option<u32>; 2],
    pub histories: [Vec<u32>; 2],
    pub label: String,
    pub back: u32,
    pub font: &'a dyn Fn(i32) -> H,
}

/// Desenha o ícone no tamanho que a bandeja usa. Quem recebe o destrói.
pub fn icon(picture: &Picture) -> H {
    unsafe {
        let (w, h) = (GetSystemMetrics(49).max(16), GetSystemMetrics(50).max(16)); // SM_CXSMICON
        let all = Rect::new(0, 0, w, h);
        let screen = GetDC(0);
        let frame = Frame::new(screen, all, picture.back);
        let inner = Rect::new(1, 1, w - 1, h - 1);
        match picture.style {
            1 => {
                let count = picture.values.iter().flatten().count() as i32;
                let width = (inner.width() - (count - 1).max(0)) / count.max(1);
                for (i, value) in picture.values.iter().flatten().enumerate() {
                    let left = inner.left + i as i32 * (width + 1);
                    let top = inner.bottom - (inner.height() * *value as i32 / 1000).max(1);
                    frame.fill(Rect::new(left, top, left + width, inner.bottom), picture.colors[i]);
                }
            }
            2 => {
                let size = if picture.label.chars().count() > 2 { h / 2 } else { h * 11 / 16 };
                let font = (picture.font)(size);
                // Mais largo que o ícone: melhor encostar na borda que virar reticências.
                frame.text(font, Rect::new(-w, 0, w * 2, h), &picture.label, 0xFFFFFF, 1);
                DeleteObject(font);
            }
            _ => {
                let [first, second] = &picture.histories;
                frame.series(inner, first.iter().copied(), 1000, picture.colors[0], Some(picture.colors[0]));
                if picture.values[1].is_some() {
                    frame.series(inner, second.iter().copied(), 1000, picture.colors[1], None);
                }
            }
        }
        frame.frame(all, 0x808080);
        // O ícone fica com uma cópia: a do quadro some com ele.
        let color = CreateCompatibleBitmap(screen, w, h);
        let copy = CreateCompatibleDC(screen);
        let before = SelectObject(copy, color);
        BitBlt(copy, 0, 0, w, h, frame.dc, 0, 0, 0x00CC_0020);
        SelectObject(copy, before);
        DeleteDC(copy);
        ReleaseDC(0, screen);
        let opaque = alloc::vec![0u8; (w as usize).div_ceil(16) * 2 * h as usize];
        let mask = CreateBitmap(w, h, 1, 1, opaque.as_ptr());
        let icon = CreateIconIndirect(&[1, 0, 0, mask, color]);
        DeleteObject(mask);
        DeleteObject(color);
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mistura() {
        assert_eq!(blend(0x000000, 0xFFFFFF, 0), 0);
        assert_eq!(blend(0x000000, 0xFFFFFF, 256), 0xFFFFFF);
        assert_eq!(blend(0x102030, 0x102030, 77), 0x102030);
        assert_eq!(rgb(0x112233), 0x332211);
    }

    #[test]
    fn todo_estilo_gera_icone() {
        let font = |size: i32| unsafe { CreateFontA(-size, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0, b"Arial\0".as_ptr()) };
        for style in 0..STYLES.len() as i32 {
            let picture = Picture { style, colors: [BLUE, RED], values: [Some(400), Some(1000)], histories: [alloc::vec![1, 2, 3], Vec::new()], label: "42".into(), back: 0, font: &font };
            let made = icon(&picture);
            assert!(made != 0);
            unsafe { DestroyIcon(made) };
        }
    }
}
