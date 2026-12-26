//! O que é desenhado por nós, com o GDI: gráficos da Performance, popup e ícones
//! da bandeja.

use alloc::string::String;
use alloc::vec::Vec;

use crate::outside::weather::Sky;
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

impl Frame {
    /// O desenho do céu; com o número, ele fica em cima.
    fn sky(&self, picture: &Picture, w: i32, h: i32) {
        let Some((sky, day)) = picture.sky else { return };
        let dot = (h / 16).max(1);
        let text = if picture.style == SKY { picture.label.as_str() } else { "" };
        let room = if text.is_empty() { h - 2 } else { h - 8 * dot };
        // Centésimos de ponto do desenho, que tem 16 por 12, para cada ponto da tela.
        let step = (1200 / room).max(1600 / (w - 2)).max(1);
        let (left, top) = ((w * step - 1600) / 2, if text.is_empty() { (h * step - 1200) / 2 } else { dot * step + (room * step - 1200) / 2 });
        const FINE: i32 = 3;
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut count) = ([0u32; 3], 0);
                for sample in 0..FINE * FINE {
                    let at = |pixel: i32, part: i32| pixel * step + (2 * part + 1) * step / (2 * FINE);
                    let Some(part) = sky_part(sky, day, at(x, sample % FINE) - left, at(y, sample / FINE) - top) else { continue };
                    let color = match part {
                        Part::Light => picture.colors[0],
                        Part::Water => picture.colors[1],
                        Part::Cloud => 0xC8CED6,
                    };
                    [16, 8, 0].iter().zip(&mut sum).for_each(|(shift, sum)| *sum += color >> shift & 0xFF);
                    count += 1;
                }
                if count > 0 {
                    let color = sum.iter().fold(0, |out, part| out << 8 | part / count);
                    self.fill(Rect::new(x, y, x + 1, y + 1), blend(picture.back, color, count * 256 / (FINE * FINE) as u32));
                }
            }
        }
        // As letras do Windows não cabem em cinco pontos de altura: estas são desenhadas aqui.
        let wide = text.chars().map(|c| glyph(c).0 as i32 + 1).sum::<i32>() * dot - dot;
        let mut x = (w - wide) / 2;
        for c in text.chars() {
            let (columns, rows) = glyph(c);
            for (row, bits) in rows.into_iter().enumerate() {
                for column in (0..columns).filter(|column| bits >> (columns - 1 - column) & 1 == 1) {
                    let (x, y) = (x + column as i32 * dot, h - (7 - row as i32) * dot);
                    self.fill(Rect::new(x, y, x + dot, y + dot), 0xFFFFFF);
                }
            }
            x += (columns as i32 + 1) * dot;
        }
    }
}

/// Do que é feito cada pedaço do desenho do céu.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    /// O sol, a lua e o raio.
    Light,
    Cloud,
    /// A chuva e a neve.
    Water,
}

/// O que há num ponto do desenho do céu, que tem 1600 de largura e 1200 de altura.
fn sky_part(sky: Sky, day: bool, x: i32, y: i32) -> Option<Part> {
    let disc = |cx: i32, cy: i32, r: i32| (x - cx) * (x - cx) + (y - cy) * (y - cy) <= r * r;
    let star = |cx: i32, cy: i32, r: i32| {
        if !day {
            return disc(cx, cy, r * 5 / 4) && !disc(cx + r * 3 / 4, cy - r * 9 / 20, r * 11 / 10);
        }
        let (dx, dy) = ((x - cx).abs(), (y - cy).abs());
        // Oito raios: a distância até o mais próximo deles, na reta ou na diagonal.
        let off = dx.min(dy).min((dx - dy).abs() * 181 / 256);
        disc(cx, cy, r) || !disc(cx, cy, r * 7 / 5) && disc(cx, cy, r * 39 / 20) && off <= r / 5
    };
    let cloud = |dx: i32, dy: i32| {
        let (x, y) = (x - dx, y - dy);
        let disc = |cx: i32, cy: i32, r: i32| (x - cx) * (x - cx) + (y - cy) * (y - cy) <= r * r;
        disc(400, 720, 280) || disc(780, 480, 360) || disc(1180, 700, 300) || (400..=1180).contains(&x) && (600..=1000).contains(&y)
    };
    let drop = |cx: i32, cy: i32| ((x - cx) + (y - cy) * 2 / 5).abs() <= 60 && (y - cy).abs() <= 130;
    match sky {
        Sky::Clear => star(800, 600, 300).then_some(Part::Light),
        Sky::Partly => if cloud(-60, 200) { Some(Part::Cloud) } else { star(1160, 360, 220).then_some(Part::Light) },
        Sky::Cloudy => cloud(0, 60).then_some(Part::Cloud),
        Sky::Fog => [(160, 200, 1100), (420, 500, 1500), (680, 100, 1200), (940, 400, 1400)].iter().any(|(top, from, to)| (*top..top + 130).contains(&y) && (*from..=*to).contains(&x)).then_some(Part::Cloud),
        Sky::Rain | Sky::Snow if cloud(0, -180) => Some(Part::Cloud),
        Sky::Rain => (drop(420, 1030) || drop(800, 1030) || drop(1180, 1030)).then_some(Part::Water),
        Sky::Snow => (disc(420, 980, 90) || disc(800, 1100, 90) || disc(1180, 980, 90)).then_some(Part::Water),
        Sky::Storm => {
            // Na frente da nuvem: dois traços que se cruzam no meio.
            let upper = (660..=960).contains(&y) && ((x - 840) + (y - 800) * 3 / 5).abs() <= 100;
            let lower = (880..=1200).contains(&y) && ((x - 820) + (y - 1040) * 3 / 5).abs() <= 80;
            if upper || lower { Some(Part::Light) } else { cloud(0, -180).then_some(Part::Cloud) }
        }
    }
}

/// As letras de cinco pontos de altura: a largura e as linhas de cada uma.
fn glyph(c: char) -> (usize, [u8; 5]) {
    match c {
        '0' => (3, [0b111, 0b101, 0b101, 0b101, 0b111]),
        '1' => (3, [0b010, 0b110, 0b010, 0b010, 0b111]),
        '2' => (3, [0b111, 0b001, 0b111, 0b100, 0b111]),
        '3' => (3, [0b111, 0b001, 0b111, 0b001, 0b111]),
        '4' => (3, [0b101, 0b101, 0b111, 0b001, 0b001]),
        '5' => (3, [0b111, 0b100, 0b111, 0b001, 0b111]),
        '6' => (3, [0b111, 0b100, 0b111, 0b101, 0b111]),
        '7' => (3, [0b111, 0b001, 0b010, 0b010, 0b010]),
        '8' => (3, [0b111, 0b101, 0b111, 0b101, 0b111]),
        '9' => (3, [0b111, 0b101, 0b111, 0b001, 0b111]),
        'W' => (3, [0b101, 0b101, 0b111, 0b111, 0b101]),
        'k' => (3, [0b100, 0b101, 0b110, 0b101, 0b101]),
        'M' => (3, [0b101, 0b111, 0b111, 0b101, 0b101]),
        'G' => (3, [0b111, 0b100, 0b101, 0b101, 0b111]),
        '%' => (3, [0b101, 0b001, 0b010, 0b100, 0b101]),
        '<' => (3, [0b001, 0b010, 0b100, 0b010, 0b001]),
        '-' => (3, [0b000, 0b000, 0b111, 0b000, 0b000]),
        '.' => (1, [0b0, 0b0, 0b0, 0b0, 0b1]),
        '°' => (2, [0b11, 0b11, 0b00, 0b00, 0b00]),
        'A' => (3, [0b111, 0b101, 0b111, 0b101, 0b101]),
        'B' => (3, [0b110, 0b101, 0b110, 0b101, 0b110]),
        'F' => (3, [0b111, 0b100, 0b110, 0b100, 0b100]),
        'K' => (3, [0b101, 0b101, 0b110, 0b101, 0b101]),
        'N' => (3, [0b111, 0b101, 0b101, 0b101, 0b101]),
        'O' => (3, [0b111, 0b101, 0b101, 0b101, 0b111]),
        'b' => (3, [0b100, 0b100, 0b111, 0b101, 0b111]),
        'd' => (3, [0b001, 0b001, 0b111, 0b101, 0b111]),
        'h' => (3, [0b100, 0b100, 0b111, 0b101, 0b101]),
        'm' => (3, [0b000, 0b000, 0b111, 0b111, 0b101]),
        _ => (3, [0; 5]),
    }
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
/// Os do ícone de clima, depois dos que todos têm.
pub const SKY: i32 = 3;
pub const SKY_STYLES: [&str; 2] = ["Tempo: o desenho do céu em cima, o primeiro sensor embaixo", "Tempo: só o desenho do céu"];

/// Um ícone da bandeja: duas medidas em milésimos, com o histórico da primeira e
/// da segunda; `label` é o que o estilo de números escreve.
pub struct Picture<'a> {
    pub style: i32,
    pub colors: [u32; 2],
    pub values: [Option<u32>; 2],
    pub histories: [Vec<u32>; 2],
    pub label: String,
    /// O céu do lugar escolhido, e se lá é dia; só no ícone de clima.
    pub sky: Option<(Sky, bool)>,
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
            SKY.. if picture.sky.is_some() => frame.sky(picture, w, h),
            // Sem saber do céu, ao menos o número.
            2.. => {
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
        for style in 0..SKY + SKY_STYLES.len() as i32 {
            let picture = Picture { style, colors: [BLUE, RED], values: [Some(400), Some(1000)], histories: [alloc::vec![1, 2, 3], Vec::new()], label: "42".into(), sky: Some((Sky::Storm, false)), back: 0, font: &font };
            let made = icon(&picture);
            assert!(made != 0);
            unsafe { DestroyIcon(made) };
        }
    }
}
