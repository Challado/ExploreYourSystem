//! Ícone do tray desenhado em tempo de execução: um mini-gráfico de CPU.
//!
//! O desenho é feito direto num buffer de pixels (sem GDI nem Direct2D), e o
//! ícone só é recriado quando a imagem realmente muda, para não acordar o
//! Explorer à toa a cada segundo.

use std::cell::Cell;
use std::ffi::c_void;

use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, GetSystemMetrics, HICON, ICONINFO, IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON,
};
use windows::core::PCWSTR;

use crate::metrics::History;

const MAX_SIZE: usize = 64;

/// O ícone do programa, embutido no executável por `build.rs` (grupo 1).
/// `small`: o da barra de título; senão, o do Alt+Tab e da barra de tarefas.
pub fn app(small: bool) -> HICON {
    unsafe {
        let size = GetSystemMetrics(if small { SM_CXSMICON } else { SM_CXICON });
        let Ok(module) = GetModuleHandleW(None) else { return HICON::default() };
        // LR_SHARED: o sistema guarda e libera; pedir de novo devolve o mesmo.
        LoadImageW(Some(module.into()), PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_SHARED).map_or(HICON::default(), |h| HICON(h.0))
    }
}

/// A cor de um processador entre `count`: as cores dão a volta no círculo,
/// do vermelho ao violeta. A mesma em todo lugar em que cada processador
/// aparece com a sua (ícone da bandeja, gráfico de CPU, quadros dos núcleos).
pub fn core_color(index: usize, count: usize) -> Rgb {
    // Para em 300° (violeta): o fim da volta seria vermelho de novo.
    let hue = index as f32 * 300.0 / count.max(1) as f32;
    let (saturation, value) = (0.78f32, 0.90f32);
    let chroma = value * saturation;
    let x = chroma * (1.0 - ((hue / 60.0) % 2.0 - 1.0).abs());
    let (r, g, b) = match (hue / 60.0) as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let byte = |v: f32| ((v + value - chroma) * 255.0).round() as u32;
    (byte(r), byte(g), byte(b))
}

pub struct IconRenderer {
    /// A chave do desenho dos outros estilos (gráfico, barras, números),
    /// para só refazer o ícone quando ele muda.
    pub last_key: (i32, usize, usize),
    /// O que o ícone de processadores mostrava (altura de cada barra).
    last_cores: Vec<u8>,
    last_size: usize,
    last_heights: [u8; MAX_SIZE],
    last_levels: [u8; MAX_SIZE],
}

impl IconRenderer {
    pub const fn new() -> Self {
        Self { last_key: (0, 0, 0), last_cores: Vec::new(), last_size: 0, last_heights: [0; MAX_SIZE], last_levels: [0; MAX_SIZE] }
    }

    /// O ícone com uma barra por processador, cada um com a sua cor. As
    /// barras vão de uma borda à outra; quando há mais processadores do que
    /// colunas, eles se dividem em fileiras, uma em cima da outra.
    pub fn render_cores(&mut self, size: i32, usage: &[f32]) -> Option<HICON> {
        let size = (size.max(16) as usize).min(MAX_SIZE);
        let border = (size / 16).max(1);
        let inner = size - 2 * border;
        let count = usage.len().max(1);
        let rows = count.div_ceil(inner).clamp(1, inner / 3);
        let per_row = count.div_ceil(rows);

        // A faixa de cada fileira e a altura de cada barra dentro dela.
        let band = |row: usize| (border + row * inner / rows, border + (row + 1) * inner / rows);
        let mut heights = Vec::with_capacity(count);
        for (index, &value) in usage.iter().enumerate() {
            let (top, bottom) = band(index / per_row);
            // Da segunda fileira em diante sobra um pixel para não encostar na de cima.
            let room = bottom - top - usize::from(index / per_row > 0);
            let height = (value / 100.0 * room as f32).round() as usize;
            let height = if value >= 1.0 { height.max(1) } else { height };
            heights.push(height.min(room) as u8);
        }
        if size == self.last_size && heights == self.last_cores {
            return None;
        }
        self.last_size = size;
        self.last_heights = [0; MAX_SIZE];
        self.last_cores = heights;

        let mut px = [0u32; MAX_SIZE * MAX_SIZE];
        let px = &mut px[..size * size];
        plate(px, size, border);
        for row in 0..rows {
            let first = row * per_row;
            let in_row = per_row.min(usage.len().saturating_sub(first));
            if in_row == 0 {
                break;
            }
            let (_, bottom) = band(row);
            for column in 0..inner {
                // Cada coluna é de um processador: a fileira inteira fica ocupada.
                let index = first + column * in_row / inner;
                // Com mais processadores do que colunas, a coluna mostra o mais
                // ocupado dos que lhe cabem: nenhum pico fica de fora.
                let end = (first + (column + 1) * in_row / inner).clamp(index + 1, first + in_row);
                let height = self.last_cores[index..end].iter().copied().max().unwrap_or(0);
                let color = ink(core_color(index, count));
                for step in 0..height as usize {
                    px[(bottom - 1 - step) * size + border + column] = color;
                }
            }
        }
        make_icon(size, px)
    }

    /// Força a recriação no próximo `render` (mudança de DPI, por exemplo).
    pub fn invalidate(&mut self) {
        self.last_key = (0, 0, 0);
        self.last_cores.clear();
        self.last_size = 0;
    }

    /// Devolve um ícone novo se a imagem mudou desde a última chamada.
    /// Quem recebe passa a ser dono do `HICON`. Sem `color`, cada coluna tem a
    /// cor da carga (azul, laranja, vermelho); com ela, todas ficam nessa cor.
    pub fn render(&mut self, size: i32, cpu: &History, color: Option<Rgb>) -> Option<HICON> {
        let size = (size.max(16) as usize).min(MAX_SIZE);
        let border = (size / 16).max(1);
        let inner = size - 2 * border;

        // Altura (em pixels) e faixa de cor de cada coluna.
        let mut heights = [0u8; MAX_SIZE];
        let mut levels = [0u8; MAX_SIZE];
        for (i, v) in cpu.tail(inner).enumerate() {
            let h = (v / 100.0 * inner as f32).round() as usize;
            // Qualquer carga a partir de 1% aparece com pelo menos um pixel.
            let h = if v >= 1.0 { h.max(1) } else { h };
            heights[i] = h.min(inner) as u8;
            levels[i] = level(v);
        }

        if size == self.last_size && heights == self.last_heights && levels == self.last_levels {
            return None;
        }
        self.last_size = size;
        self.last_heights = heights;
        self.last_levels = levels;

        let mut px = [0u32; MAX_SIZE * MAX_SIZE];
        let px = &mut px[..size * size];

        plate(px, size, border);

        for col in 0..inner {
            let color = match (color, levels[col]) {
                (Some(color), _) => ink(color),
                (None, 0) => ink((0x4C, 0xC2, 0xFF)),
                (None, 1) => ink((0xFF, 0xB4, 0x54)),
                (None, _) => ink((0xFF, 0x5F, 0x56)),
            };
            let x = border + col;
            for row in 0..heights[col] as usize {
                let y = size - border - 1 - row;
                px[y * size + x] = color;
            }
        }

        make_icon(size, px)
    }
}

/// Altura (0..=`inner`) da barra de disco para uma taxa em bytes por segundo,
/// em escala logarítmica: 1 KB/s mal aparece, 100 MB/s enche a barra.
pub fn disk_level(rate: f32, inner: usize) -> usize {
    if rate < 1024.0 {
        return 0;
    }
    ((disk_fraction(rate) * inner as f32).round() as usize).clamp(1, inner)
}

/// A fração (0 a 1) da escala logarítmica do disco: abaixo de 1 KB/s é zero,
/// 100 MB/s ou mais enche.
pub fn disk_fraction(rate: f32) -> f32 {
    if rate < 1024.0 { 0.0 } else { ((rate / 1024.0).log10() / 5.0).clamp(0.0, 1.0) }
}

/// Altura (0..=`inner`) da barra de um percentual: a partir de 1% aparece.
pub fn percent_level(percent: f32, inner: usize) -> usize {
    let height = ((percent / 100.0 * inner as f32).round() as usize).min(inner);
    if percent >= 1.0 { height.max(1) } else { height }
}

/// Uma taxa de disco (bytes por segundo) em até quatro caracteres: "0",
/// "850k", "1.2M", "40M", "1.5G" (em bytes, não em bits como a rede).
pub fn disk_short(rate: f64) -> String {
    net_short(rate / 8.0)
}

/// As cores do ícone de disco: lido (verde) e gravado (vermelho).
pub const DISK_COLORS: [Rgb; 2] = [(0x5F, 0xD0, 0x6E), (0xFF, 0x6F, 0x5F)];

/// Quantos pixels as barras do ícone de disco têm para subir.
pub fn disk_inner(size: i32) -> usize {
    let size = (size.max(16) as usize).min(MAX_SIZE);
    size - 2 * (size / 16).max(1)
}

/// Um ícone extra da bandeja, pelo índice: 0 disco (lido em verde, gravado
/// em vermelho), 1 rede (recebido em azul, enviado em laranja), 2 memória
/// (uma barra só). As alturas já vêm calculadas (`disk_level`).
pub fn extra(index: usize, size: i32, first: usize, second: usize) -> Option<HICON> {
    let colors = match index {
        0 => DISK_COLORS,
        1 => [(0x4F, 0xA8, 0xFF), (0xFF, 0xB0, 0x40)],
        3 => GPU_COLORS,
        _ => [(0xB8, 0x8C, 0xF0), (0xB8, 0x8C, 0xF0)],
    };
    bars(size, first, second, colors, index == 2)
}

/// As cores do ícone de GPU: uso (verde-água) e memória (lilás).
pub const GPU_COLORS: [Rgb; 2] = [(0x3D, 0xD6, 0xA8), (0xC8, 0x9C, 0xFF)];

/// As cores do ícone principal nos estilos de uso e memória: uso (o azul do
/// histórico) e memória (o lilás do ícone de memória).
pub const CPU_COLORS: [Rgb; 2] = [(0x4C, 0xC2, 0xFF), (0xB8, 0x8C, 0xF0)];

/// As cores do ícone de memória: RAM (o lilás de sempre) e SWAP (laranja).
pub const MEMORY_COLORS: [Rgb; 2] = [(0xB8, 0x8C, 0xF0), (0xFF, 0xB0, 0x40)];

/// Temperaturas: discos e placa de vídeo.
pub const HEAT_COLORS: [Rgb; 2] = [(0xFF, 0x9A, 0x4A), (0x3D, 0xD6, 0xA8)];

/// O clima e os sensores externos: o sol e a água.
pub const OUTSIDE_COLORS: [Rgb; 2] = [(0xFF, 0xC8, 0x3C), (0x5C, 0xB4, 0xFF)];

/// Gráfico de uso (área) e memória (linha, se vier) nas cores dadas, como
/// nos ícones de CPU, GPU e memória (frações de 0 a 1, a mais nova à direita).
pub fn usage_graph(size: i32, usage: &[f32], memory: Option<&[f32]>, colors: [Rgb; 2]) -> Option<HICON> {
    let mut series: Vec<(&[f32], Rgb, bool)> = vec![(usage, colors[0], true)];
    if let Some(memory) = memory {
        series.push((memory, colors[1], false));
    }
    graph(size, &series)
}

/// Duas barras, uso e memória, nas cores dadas; com `memory` igual a
/// `usize::MAX`, uma barra só, larga, com o uso.
pub fn usage_bars(size: i32, usage: usize, memory: usize, colors: [Rgb; 2]) -> Option<HICON> {
    if memory == usize::MAX { bars(size, usage, 0, colors, true) } else { bars(size, usage, memory, colors, false) }
}

/// Onde fica cada barra: (primeira coluna, largura). Juntas vão de uma borda
/// à outra da moldura, sem sobra de nenhum lado; só quando a largura interna
/// é ímpar fica um pixel de vão, no meio. Com `single`, uma barra ocupa tudo.
fn bar_spans(size: usize, border: usize, single: bool) -> [(usize, usize); 2] {
    let inner = size - 2 * border;
    if single {
        return [(border, inner), (border, 0)];
    }
    let width = inner / 2;
    [(border, width), (size - border - width, width)]
}

/// Ícone de duas barras lado a lado (ou uma só, larga, com `single`).
fn bars(size: i32, read: usize, write: usize, colors: [Rgb; 2], single: bool) -> Option<HICON> {
    let size = (size.max(16) as usize).min(MAX_SIZE);
    let border = (size / 16).max(1);
    let inner = size - 2 * border;
    let mut px = [0u32; MAX_SIZE * MAX_SIZE];
    let px = &mut px[..size * size];
    plate(px, size, border);
    let spans = bar_spans(size, border, single);
    let bars = [(spans[0], read, colors[0]), (spans[1], write, colors[1])];
    for ((left, width), height, color) in bars {
        // Parada, a barra vira um risco apagado na base: a caixa não fica
        // vazia e continua dizendo de que lado está cada medida.
        let (rows, color) = if height == 0 { (border, faded(color, 0.625)) } else { (height.min(inner), ink(color)) };
        for row in 0..rows {
            let y = size - border - 1 - row;
            for x in left..left + width {
                px[y * size + x] = color;
            }
        }
    }
    make_icon(size, px)
}

/// Seta da árvore de processos: ▸ (recolhido) ou ▾ (expandido).
pub fn chevron(size: usize, expanded: bool) -> Option<HICON> {
    let size = size.clamp(16, MAX_SIZE);
    let mut px = [0u32; MAX_SIZE * MAX_SIZE];
    let px = &mut px[..size * size];
    let color = pixel(0x60, 0x60, 0x60, 0xFF);

    // Triângulo de meia-altura `r`, centrado no quadrado.
    let r = (size / 5).max(2) as isize;
    let center = (size / 2) as isize;
    for across in -r..=r {
        let run = r - across.abs() + 1;
        for along in 0..run {
            let (x, y) = if expanded {
                (center + across, center - r / 2 + along)
            } else {
                (center - r / 2 + along, center + across)
            };
            px[y as usize * size + x as usize] = color;
        }
    }
    make_icon(size, px)
}

fn level(cpu: f32) -> u8 {
    if cpu < 60.0 {
        0
    } else if cpu < 85.0 {
        1
    } else {
        2
    }
}

// --- Fundo e contraste -------------------------------------------------------------

/// Vermelho, verde e azul, de 0 a 255.
pub type Rgb = (u32, u32, u32);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Frame {
    /// Um tom que se destaca do fundo.
    Auto,
    None,
    Color(Rgb),
}

/// Como os ícones são desenhados agora: o fundo e quanto as cores das medidas
/// têm de se destacar dele (ver `backdrop`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Style {
    /// A cor que se vê atrás das medidas: a do quadro, já misturada à barra
    /// quando ele deixa a barra aparecer. O contraste é medido por ela.
    pub back: Rgb,
    /// A cor do quadro e a opacidade dele (0 a 255).
    pub paint: Rgb,
    pub alpha: u32,
    pub frame: Frame,
    /// A moldura vale também para os ícones de números.
    pub frame_text: bool,
    /// Vaza os cantos do quadro.
    pub rounded: bool,
    /// A razão de contraste mínima.
    pub contrast: f32,
}

thread_local! {
    /// Os ícones são desenhados só na thread da interface.
    static STYLE: Cell<Style> = const { Cell::new(Style {
        back: (0x14, 0x1A, 0x22),
        paint: (0x14, 0x1A, 0x22),
        alpha: 0xFF,
        frame: Frame::Auto,
        frame_text: false,
        rounded: true,
        contrast: 3.0,
    }) };
}

/// Troca o estilo dos próximos desenhos e devolve o anterior.
pub fn set_style(style: Style) -> Style {
    STYLE.replace(style)
}

/// Uma cor a caminho de outra (`amount` de 0 a 1).
pub fn mix(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    let m = |a: u32, b: u32| (a as f32 + (b as f32 - a as f32) * amount).round() as u32;
    (m(from.0, to.0), m(from.1, to.1), m(from.2, to.2))
}

/// A luminância relativa (0 preto, 1 branco), como o olho a percebe.
pub fn luminance((r, g, b): Rgb) -> f32 {
    let linear = |c: u32| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// A razão de contraste entre duas cores: de 1 (iguais) a 21.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    a.max(b) / a.min(b)
}

impl Style {
    /// Para onde uma cor vai quando não se destaca: branco ou preto, o que
    /// estiver mais longe do fundo.
    fn far(&self) -> Rgb {
        let (white, black) = ((255, 255, 255), (0, 0, 0));
        if contrast(white, self.back) > contrast(black, self.back) { white } else { black }
    }

    /// A cor, clareada ou escurecida só o bastante para se ler neste fundo.
    pub fn readable(&self, color: Rgb) -> Rgb {
        self.at_least(color, self.contrast)
    }

    /// O mesmo para letras: traço fino pede mais contraste do que uma barra.
    pub fn readable_text(&self, color: Rgb) -> Rgb {
        self.at_least(color, if self.contrast > 1.0 { self.contrast * 1.5 } else { 1.0 })
    }

    fn at_least(&self, color: Rgb, ratio: f32) -> Rgb {
        let far = self.far();
        (0..=20).map(|step| mix(color, far, step as f32 / 20.0)).find(|&c| contrast(c, self.back) >= ratio).unwrap_or(far)
    }
}

/// O pixel de uma medida, na cor dada, legível sobre o fundo de agora.
fn ink(color: Rgb) -> u32 {
    solid(STYLE.get().readable(color))
}

/// A mesma cor, apagada: puxada para o fundo, com `amount` dela (0 a 1).
fn faded(color: Rgb, amount: f32) -> u32 {
    let style = STYLE.get();
    solid(mix(style.back, style.readable(color), amount))
}

/// O pixel do fundo, com a opacidade escolhida.
fn ground() -> u32 {
    let Style { paint: (r, g, b), alpha, .. } = STYLE.get();
    pixel(r, g, b, alpha)
}

/// O pixel das linhas de contorno: a cor escolhida ou o fundo a caminho
/// (`amount`) do preto ou do branco.
fn outline(amount: f32) -> u32 {
    let style = STYLE.get();
    solid(if let Frame::Color(color) = style.frame { color } else { mix(style.back, style.far(), amount) })
}

fn solid((r, g, b): Rgb) -> u32 {
    pixel(r, g, b, 0xFF)
}

/// O fundo de todo ícone de medida: um quadro com moldura de `border` pixels
/// (0 = sem moldura) e, se for o caso, cantos vazados, que o arredondam.
fn plate(px: &mut [u32], size: usize, border: usize) {
    let style = STYLE.get();
    let back = ground();
    let frame = if style.frame == Frame::None { back } else { outline(0.45) };
    for y in 0..size {
        for x in 0..size {
            let on_border = x < border || y < border || x >= size - border || y >= size - border;
            px[y * size + x] = if on_border { frame } else { back };
        }
    }
    if !style.rounded {
        return;
    }
    for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
        px[y * size + x] = 0;
    }
}

/// Pixel BGRA com a cor inteira e o alfa à parte: quem multiplica um pelo
/// outro é o Windows, ao criar o ícone (feito aqui também, escureceria tudo
/// o que não é opaco).
fn pixel(r: u32, g: u32, b: u32, a: u32) -> u32 {
    (a << 24) | (r << 16) | (g << 8) | b
}

fn make_icon(size: usize, pixels: &[u32]) -> Option<HICON> {
    let side = size as i32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side, // negativo = linhas de cima para baixo
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());

        // Máscara monocromática zerada: a transparência vem do canal alfa.
        let mask_bits = [0u8; MAX_SIZE * MAX_SIZE / 8];
        let mask = CreateBitmap(side, side, 1, 1, Some(mask_bits.as_ptr() as *const c_void));

        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        })
        .ok();

        // O ícone guarda cópias; os bitmaps de origem podem ir embora.
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

// --- Ícone de rede: gráfico e números ----------------------------------------------

/// Os temas de cores do ícone de rede: nome, cor do recebido, cor do enviado.
pub const NET_THEMES: [(&str, [Rgb; 2]); 7] = [
    ("Azul e laranja", [(0x4F, 0xA8, 0xFF), (0xFF, 0xB0, 0x40)]),
    ("Verde e amarelo", [(0x48, 0xE0, 0x58), (0xFF, 0xDC, 0x38)]),
    ("Verde", [(0x48, 0xE0, 0x58), (0x48, 0xE0, 0x58)]),
    ("Amarelo", [(0xFF, 0xDC, 0x38), (0xFF, 0xDC, 0x38)]),
    ("Azul", [(0x58, 0xC8, 0xFF), (0x58, 0xC8, 0xFF)]),
    ("Verde e vermelho", [(0x48, 0xE0, 0x58), (0xFF, 0x58, 0x48)]),
    ("Branco", [(0xF4, 0xF4, 0xF4), (0xF4, 0xF4, 0xF4)]),
];

/// As cores de um tema (recebido, enviado); fora da lista vale o primeiro.
pub fn net_colors(theme: usize) -> [Rgb; 2] {
    NET_THEMES.get(theme).unwrap_or(&NET_THEMES[0]).1
}

/// As cores de um ícone que tem as suas próprias (disco, memória): o tema 0
/// são as dele (`own`); dali em diante, os temas de `NET_THEMES`, em ordem.
pub fn theme_colors(own: [Rgb; 2], theme: usize) -> [Rgb; 2] {
    match theme.checked_sub(1) {
        Some(index) => NET_THEMES.get(index).map_or(own, |(_, colors)| *colors),
        None => own,
    }
}

/// O ícone de rede em duas barras, nas cores do tema.
pub fn net_bars(size: i32, down: usize, up: usize, colors: [Rgb; 2]) -> Option<HICON> {
    bars(size, down, up, colors, false)
}

/// Quantas linhas tem a tela de cada monitor do ícone de luzes.
pub const NET_LIGHT_ROWS: usize = 7;

/// Os dois monitores do ícone de luzes, em 16×16: `F` moldura, `S` pé, `A`
/// a tela do monitor da frente (este computador: acende ao enviar) e `B` a
/// do monitor de trás (a rede: acende ao receber).
const MONITORS: [&[u8; 16]; 16] = [
    b"......FFFFFFFFFF",
    b"......FBBBBBBBBF",
    b"......FBBBBBBBBF",
    b"......FBBBBBBBBF",
    b"......FBBBBBBBBF",
    b"FFFFFFFFFFBBBBBF",
    b"FAAAAAAAAFBBBBBF",
    b"FAAAAAAAAFBBBBBF",
    b"FAAAAAAAAFFFFFFF",
    b"FAAAAAAAAF.SS...",
    b"FAAAAAAAAFSSSSS.",
    b"FAAAAAAAAF......",
    b"FAAAAAAAAF......",
    b"FFFFFFFFFF......",
    b"....SS..........",
    b"..SSSSSS........",
];

/// O ícone de rede como dois monitores que acendem: o de trás ao receber, o
/// da frente ao enviar. `down` e `up` dizem quantas linhas de cada tela estão
/// acesas, de baixo para cima (0 a `NET_LIGHT_ROWS`): tudo ou nada para as
/// luzes simples, proporcional ao uso para as luzes com nível.
pub fn net_lights(size: i32, down: usize, up: usize, colors: [Rgb; 2]) -> Option<HICON> {
    let size = (size.max(16) as usize).min(MAX_SIZE);
    let mut px = [0u32; MAX_SIZE * MAX_SIZE];
    let px = &mut px[..size * size];
    let (frame, dark) = (outline(0.7), ground());
    for y in 0..size {
        for x in 0..size {
            // O desenho de 16×16 esticado para o tamanho do ícone.
            let (tx, ty) = (x * 16 / size, y * 16 / size);
            px[y * size + x] = match MONITORS[ty][tx] {
                b'F' => frame,
                b'S' => frame,
                // Tela da frente: linhas 6 a 12. Tela de trás: linhas 1 a 7.
                b'A' if 12 - ty < up => ink(colors[1]),
                b'B' if 7 - ty < down => ink(colors[0]),
                b'A' | b'B' => dark,
                _ => 0,
            };
        }
    }
    make_icon(size, px)
}

/// Quantas luzes tem cada coluna do ícone de LEDs.
pub fn net_led_count(size: i32) -> usize {
    let size = (size.max(16) as usize).min(MAX_SIZE);
    let unit = (size / 16).max(1);
    (size - 2 * unit + unit) / (3 * unit)
}

/// O ícone de rede como duas colunas de LEDs (recebido à esquerda, enviado à
/// direita): `down` e `up` dizem quantas luzes estão acesas, de baixo para
/// cima; as apagadas ficam na mesma cor, bem escura.
pub fn net_leds(size: i32, down: usize, up: usize, colors: [Rgb; 2]) -> Option<HICON> {
    let size = (size.max(16) as usize).min(MAX_SIZE);
    let unit = (size / 16).max(1);
    let inner = size - 2 * unit;
    let count = net_led_count(size as i32);
    let mut px = [0u32; MAX_SIZE * MAX_SIZE];
    let px = &mut px[..size * size];
    plate(px, size, unit);
    // Duas colunas com um vão no meio; as luzes sobem a partir da base.
    let width = (inner - unit) / 2;
    let columns = [(unit, down, colors[0]), (size - unit - width, up, colors[1])];
    // Uma medida só: uma coluna, na largura toda.
    let (width, columns) = if up == usize::MAX { (inner, &columns[..1]) } else { (width, &columns[..]) };
    // O que sobra da altura fica em cima, junto da moldura.
    let top = unit + (inner + unit - count * 3 * unit);
    for &(left, on, color) in columns {
        for led in 0..count {
            // `led` conta de cima para baixo; acesas são as de baixo.
            let color = if count - led <= on { ink(color) } else { faded(color, 0.25) };
            let y0 = top + led * 3 * unit;
            for y in y0..(y0 + 2 * unit).min(size - unit) {
                for x in left..left + width {
                    px[y * size + x] = color;
                }
            }
        }
    }
    make_icon(size, px)
}

/// A fração (0 a 1) que uma taxa de rede ocupa, conforme a escala: 0 a
/// velocidade da placa (`capacity`, em bits por segundo), 1 logarítmica
/// (1 KB/s mal aparece, 100 MB/s enche), 2 o pico recente (`peak`, em bytes
/// por segundo). Sem a velocidade da placa, a escala 0 cai na logarítmica.
pub fn net_fraction(rate: f64, scale: usize, capacity: f64, peak: f64) -> f32 {
    let fraction = match scale {
        0 if capacity > 0.0 => rate * 8.0 / capacity,
        2 => rate / peak.max(10.0 * 1024.0),
        _ if rate < 1024.0 => 0.0,
        _ => (rate / 1024.0).log10() / 5.0,
    };
    fraction.clamp(0.0, 1.0) as f32
}

/// Quantos pixels (de `inner`) uma fração ocupa. Havendo tráfego de verdade
/// (1 KB/s ou mais) sobra sempre um pixel aceso: numa placa de 2,5 Gbps o
/// uso comum não chega a um pixel inteiro.
pub fn net_level(rate: f64, fraction: f32, inner: usize) -> usize {
    let level = ((fraction * inner as f32).round() as usize).min(inner);
    if rate >= 1024.0 { level.max(1) } else { level }
}

/// Uma taxa em até quatro caracteres, em bits por segundo: "0", "850k",
/// "1.2M", "800M", "2.5G".
pub fn net_short(rate: f64) -> String {
    let bits = rate * 8.0;
    let (value, unit) = if bits >= 999.5e6 {
        (bits / 1e9, "G")
    } else if bits >= 999.5e3 {
        (bits / 1e6, "M")
    } else if bits >= 1e3 {
        (bits / 1e3, "k")
    } else {
        return "0".to_string();
    };
    if value < 9.95 && unit != "k" { format!("{value:.1}{unit}") } else { format!("{value:.0}{unit}") }
}

/// O uso da placa em até quatro caracteres: "0%", "<1%", "32%", "100%";
/// "-" sem a velocidade da placa.
pub fn net_percent(rate: f64, capacity: f64) -> String {
    if capacity <= 0.0 {
        return "-".to_string();
    }
    let percent = rate * 800.0 / capacity;
    if percent < 0.5 {
        return if rate >= 1024.0 { "<1%" } else { "0%" }.to_string();
    }
    format!("{:.0}%", percent.min(100.0))
}

/// Uma letra do ícone, em 3×5 pontos: cinco linhas de três bits (o ponto é
/// estreito, de uma coluna só).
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

/// O ícone de rede em números: em cima o recebido, embaixo o enviado, cada
/// um com até quatro caracteres (`net_short` ou `net_percent`). A moldura é
/// opcional: em 16 pontos de largura cabem exatamente quatro letras, e ela se
/// abre ao lado da linha que precisar do lugar dela.
pub fn net_text(size: i32, top: &str, bottom: &str, colors: [Rgb; 2]) -> Option<HICON> {
    let size = (size.max(16) as usize).min(MAX_SIZE);
    let dot = (size / 16).max(1);
    let mut px = [0u32; MAX_SIZE * MAX_SIZE];
    let px = &mut px[..size * size];
    let style = STYLE.get();
    let border = if style.frame_text && style.frame != Frame::None { dot } else { 0 };
    plate(px, size, border);
    // Uma medida só: uma linha, com o dobro do tamanho se couber.
    let lines = if bottom.is_empty() { 1 } else { 2 };
    let points = |text: &str| text.chars().map(|c| glyph(c).0 + 1).sum::<usize>().saturating_sub(1);
    let dot = if lines == 1 && points(top) * dot * 2 <= size - 2 * border { dot * 2 } else { dot };
    // Duas linhas de 5 pontos com 2 de intervalo, centradas na altura.
    let first = (size - (7 * lines - 2) * dot) / 2;
    let text_width = |text: &str| points(text) * dot;
    // Alinhados à direita entre si, como números, com o conjunto no centro.
    let right = (size + text_width(top).max(text_width(bottom)).min(size)) / 2;
    for (line, (text, color)) in [top, bottom].into_iter().zip(colors).take(lines).enumerate() {
        let color = solid(STYLE.get().readable_text(color));
        // Se não couber, começa na borda.
        let mut x = right.saturating_sub(text_width(text));
        let y = first + line * 7 * dot;
        if text_width(text) > size - 2 * border {
            let back = ground();
            for row in y..y + 5 * dot {
                px[row * size..row * size + border].fill(back);
                px[(row + 1) * size - border..(row + 1) * size].fill(back);
            }
        }
        for c in text.chars() {
            let (columns, rows) = glyph(c);
            for (row, bits) in rows.into_iter().enumerate() {
                for column in 0..columns {
                    if bits >> (columns - 1 - column) & 1 == 0 {
                        continue;
                    }
                    for dy in 0..dot {
                        for dx in 0..dot {
                            let (px_x, px_y) = (x + column * dot + dx, y + row * dot + dy);
                            if px_x < size && px_y < size {
                                px[px_y * size + px_x] = color;
                            }
                        }
                    }
                }
            }
            x += (columns + 1) * dot;
        }
    }
    make_icon(size, px)
}

use crate::outside::weather::Sky;

/// Do que é feito cada pedaço do desenho do céu.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// O sol, a lua e o raio.
    Light,
    Cloud,
    /// A chuva e a neve.
    Water,
}

/// O que há num ponto do desenho do céu, que tem 16 de largura e 12 de altura.
fn sky_part(sky: Sky, day: bool, x: f32, y: f32) -> Option<Part> {
    let disc = |cx: f32, cy: f32, r: f32| (x - cx).powi(2) + (y - cy).powi(2) <= r * r;
    let star = |cx: f32, cy: f32, r: f32| {
        if !day {
            return disc(cx, cy, r * 1.25) && !disc(cx + r * 0.75, cy - r * 0.45, r * 1.1);
        }
        let (dx, dy) = (x - cx, y - cy);
        let away = (dx * dx + dy * dy).sqrt();
        // Oito raios: a distância até a direção mais próxima deles.
        let step = std::f32::consts::FRAC_PI_4;
        let angle = dy.atan2(dx);
        let off = (angle - (angle / step).round() * step).sin().abs() * away;
        away <= r || (away >= r * 1.4 && away <= r * 1.95 && off <= r * 0.2)
    };
    let cloud = |dx: f32, dy: f32| {
        let (x, y) = (x - dx, y - dy);
        let disc = |cx: f32, cy: f32, r: f32| (x - cx).powi(2) + (y - cy).powi(2) <= r * r;
        disc(4.0, 7.2, 2.8) || disc(7.8, 4.8, 3.6) || disc(11.8, 7.0, 3.0) || ((4.0..=11.8).contains(&x) && (6.0..=10.0).contains(&y))
    };
    let drops = |list: &[(f32, f32)]| list.iter().any(|(cx, cy)| ((x - cx) + (y - cy) * 0.4).abs() <= 0.6 && (y - cy).abs() <= 1.3);
    match sky {
        Sky::Clear => star(8.0, 6.0, 3.0).then_some(Part::Light),
        Sky::Partly => if cloud(-0.6, 2.0) { Some(Part::Cloud) } else { star(11.6, 3.6, 2.2).then_some(Part::Light) },
        Sky::Cloudy => cloud(0.0, 0.6).then_some(Part::Cloud),
        Sky::Fog => [(1.6, 2.0, 11.0), (4.2, 5.0, 15.0), (6.8, 1.0, 12.0), (9.4, 4.0, 14.0)].iter().any(|(top, from, to)| (*top..top + 1.3).contains(&y) && (*from..=*to).contains(&x)).then_some(Part::Cloud),
        Sky::Rain => if cloud(0.0, -1.8) { Some(Part::Cloud) } else { drops(&[(4.2, 10.3), (8.0, 10.3), (11.8, 10.3)]).then_some(Part::Water) },
        Sky::Snow => if cloud(0.0, -1.8) { Some(Part::Cloud) } else { (disc(4.2, 9.8, 0.9) || disc(8.0, 11.0, 0.9) || disc(11.8, 9.8, 0.9)).then_some(Part::Water) },
        Sky::Storm => {
            // Na frente da nuvem: dois traços que se cruzam no meio.
            let upper = (6.6..=9.6).contains(&y) && ((x - 8.4) + (y - 8.0) * 0.6).abs() <= 1.0;
            let lower = (8.8..=12.0).contains(&y) && ((x - 8.2) + (y - 10.4) * 0.6).abs() <= 0.8;
            if upper || lower { Some(Part::Light) } else { cloud(0.0, -1.8).then_some(Part::Cloud) }
        }
    }
}

/// O ícone do tempo: o desenho do céu (`None` = ainda não se sabe) e, com `text`, um número de até
/// quatro letras embaixo.
pub fn weather(size: i32, sky: Option<Sky>, day: bool, text: &str, colors: [Rgb; 2]) -> Option<HICON> {
    let Some(sky) = sky else { return net_text(size, if text.is_empty() { "-" } else { text }, "", colors) };
    let size = (size.max(16) as usize).min(MAX_SIZE);
    let mut px = [0u32; MAX_SIZE * MAX_SIZE];
    let px = &mut px[..size * size];
    let style = STYLE.get();
    let dot = (size / 16).max(1);
    let border = if style.frame_text && style.frame != Frame::None { dot } else { 0 };
    plate(px, size, border);
    // Com o número, o desenho fica com as nove linhas de cima.
    let height = if text.is_empty() { size - 2 * dot } else { size - 7 * dot - border };
    let scale = (height as f32 / 12.0).min((size - 2 * border) as f32 / 16.0);
    let (left, top) = ((size as f32 - 16.0 * scale) / 2.0, border as f32 + (height as f32 - 12.0 * scale) / 2.0 + if text.is_empty() { (dot - border.min(dot)) as f32 } else { 0.0 });
    let color = |part: Part| match part {
        Part::Light => style.readable(colors[0]),
        Part::Water => style.readable(colors[1]),
        Part::Cloud => style.readable(mix(style.back, style.far(), 0.72)),
    };
    const FINE: usize = 4;
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0f32; 3];
            let mut count = 0;
            for sample in 0..FINE * FINE {
                let at = |pixel: usize, part: usize, from: f32| (pixel as f32 + (part as f32 + 0.5) / FINE as f32 - from) / scale;
                if let Some(part) = sky_part(sky, day, at(x, sample % FINE, left), at(y, sample / FINE, top)) {
                    let (r, g, b) = color(part);
                    sum = [sum[0] + r as f32, sum[1] + g as f32, sum[2] + b as f32];
                    count += 1;
                }
            }
            if count == 0 {
                continue;
            }
            let part = sum.map(|channel| (channel / count as f32) as u32);
            let cover = count as f32 / (FINE * FINE) as f32;
            let (r, g, b) = mix(style.paint, (part[0], part[1], part[2]), cover);
            px[y * size + x] = pixel(r, g, b, style.alpha + ((0xFF - style.alpha) as f32 * cover) as u32);
        }
    }
    if !text.is_empty() {
        write_line(px, size, text, size - 6 * dot - border.min(dot), dot, size - 2 * border, solid(style.readable_text(colors[0])));
    }
    make_icon(size, px)
}

/// Uma linha de letras, centrada na largura do ícone.
fn write_line(px: &mut [u32], size: usize, text: &str, y: usize, dot: usize, room: usize, color: u32) {
    let width = text.chars().map(|c| glyph(c).0 + 1).sum::<usize>().saturating_sub(1) * dot;
    let mut x = (size.saturating_sub(width.min(room.max(width)))) / 2;
    for c in text.chars() {
        let (columns, rows) = glyph(c);
        for (row, bits) in rows.into_iter().enumerate() {
            for column in (0..columns).filter(|column| bits >> (columns - 1 - column) & 1 == 1) {
                for part in 0..dot * dot {
                    let (at_x, at_y) = (x + column * dot + part % dot, y + row * dot + part / dot);
                    if at_x < size && at_y < size {
                        px[at_y * size + at_x] = color;
                    }
                }
            }
        }
        x += (columns + 1) * dot;
    }
}

/// Quantas leituras cabem no ícone de rede em gráfico: uma por coluna.
pub fn net_columns(size: i32) -> usize {
    disk_inner(size)
}

/// O ícone de rede como gráfico do histórico recente: uma leitura por coluna
/// (a mais nova à direita), em frações de 0 a 1 já na escala escolhida. O
/// recebido vai em azul (área cheia com `area`, senão linha) e o enviado em
/// linha laranja por cima. As linhas correm de uma borda à outra da moldura.
pub fn net_graph(size: i32, down: &[f32], up: &[f32], area: bool, colors: [Rgb; 2]) -> Option<HICON> {
    graph(size, &[(down, colors[0], area), (up, colors[1], false)])
}

/// Um gráfico do histórico recente no ícone: cada série é (frações de 0 a 1,
/// cor, área cheia); as seguintes são desenhadas por cima das anteriores.
fn graph(size: i32, series: &[(&[f32], Rgb, bool)]) -> Option<HICON> {
    let size = (size.max(16) as usize).min(MAX_SIZE);
    let border = (size / 16).max(1);
    let inner = size - 2 * border;
    let mut px = [0u32; MAX_SIZE * MAX_SIZE];
    let px = &mut px[..size * size];
    plate(px, size, border);
    // A altura de cada coluna: as últimas `inner` leituras, alinhadas à direita.
    let heights = |values: &[f32]| -> Vec<usize> {
        let recent = &values[values.len().saturating_sub(inner)..];
        let mut heights = vec![0usize; inner - recent.len()];
        heights.extend(recent.iter().map(|&f| {
            let height = ((f.clamp(0.0, 1.0) * inner as f32).round() as usize).min(inner);
            if f > 0.0 { height.max(1) } else { height }
        }));
        heights
    };
    let thick = border;
    let mut plot = |heights: &[usize], color: Rgb, fill: bool| {
        let (color, soft) = (ink(color), faded(color, 0.625));
        let mut previous = heights.first().copied().unwrap_or(0);
        for (column, &height) in heights.iter().enumerate() {
            let x = border + column;
            // Parada, a linha corre rente à base.
            let level = height.max(thick);
            // A área enche a coluna; a linha liga esta leitura à anterior.
            let (from, to) = if fill { (0, level) } else { (previous.min(height).saturating_sub(thick).min(level - thick), previous.max(level)) };
            for step in from..to {
                // Na área, só o contorno fica na cor cheia.
                let top = step + thick >= level && step < level;
                px[(size - border - 1 - step) * size + x] = if !fill || top { color } else { soft };
            }
            previous = height;
        }
    };
    for (values, color, fill) in series {
        plot(&heights(values), *color, *fill);
    }
    make_icon(size, px)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Desenha os ícones de verdade numa folha (BMP) para conferir a olho:
    /// só roda com EXPLOREYOURSYSTEM_ICON_DUMP apontando para o arquivo de saída.
    #[test]
    fn dump_icons() {
        use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, DeleteDC, SelectObject};
        use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx};
        let Some(path) = std::env::var_os("EXPLOREYOURSYSTEM_ICON_DUMP") else { return };
        const W: i32 = 2000;
        const H: i32 = 180;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: W, biHeight: -H, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bitmap.into());
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (W * H) as usize);
            // Metade com a cor da barra de tarefas escura, metade com a clara.
            for (i, pixel) in pixels.iter_mut().enumerate() {
                *pixel = if (i as i32 % W) < W / 2 { 0x0020_2020 } else { 0x00D2_E6F5 };
            }
            let mut y = 8;
            for size in [16, 20, 24, 32] {
                let inner = disk_inner(size);
                for half in 0..2 {
                    // O fundo escolhido (EXPLOREYOURSYSTEM_ICON_BACK, 0 = automático) para a barra de cada metade.
                    let number = |name: &str| std::env::var(name).ok().and_then(|text| text.parse::<usize>().ok());
                    let (mode, opacity) = (number("EXPLOREYOURSYSTEM_ICON_BACK").unwrap_or(0), number("EXPLOREYOURSYSTEM_ICON_OPACITY").unwrap_or(100) as u32);
                    let bar = if half == 0 { (0x20, 0x20, 0x20) } else { (0xD2, 0xE6, 0xF5) };
                    set_style(crate::backdrop::Choice { mode, color: (0x5B, 0x2A, 0x86), opacity, frame_text: number("EXPLOREYOURSYSTEM_ICON_BOX").is_some(), ..crate::backdrop::DEFAULT }.style(bar));
                    let mut x = 8 + half * W / 2;
                    let mut cpu = History::new();
                    for i in 0..64 {
                        cpu.push(((i * 37) % 95) as f32);
                    }
                    let mut icons = vec![IconRenderer::new().render(size, &cpu, None).unwrap()];
                    for cores in [4usize, 8, 16, 24, 64] {
                        let usage: Vec<f32> = (0..cores).map(|i| ((i * 37 + 11) % 100) as f32).collect();
                        icons.push(IconRenderer::new().render_cores(size, &usage).unwrap());
                    }
                    for (index, first, second) in [(0, inner / 3, inner / 5), (0, inner, inner / 2), (1, inner / 4, inner / 8), (1, inner * 2 / 3, inner), (1, 0, 0), (0, 0, 2), (2, inner / 2, inner / 2)] {
                        icons.push(extra(index, size, first, second).unwrap());
                    }
                    // GPU: gráfico (uso e memória), só o uso, duas barras, uma barra e números.
                    let columns = net_columns(size);
                    let usage: Vec<f32> = (0..columns).map(|i| ((i * 29 + 7) % 100) as f32 / 100.0).collect();
                    let memory = vec![0.55; columns];
                    icons.push(usage_graph(size, &usage, Some(&memory), GPU_COLORS).unwrap());
                    icons.push(usage_graph(size, &usage, None, GPU_COLORS).unwrap());
                    icons.push(extra(3, size, inner * 2 / 3, inner / 2).unwrap());
                    icons.push(usage_bars(size, inner / 3, usize::MAX, GPU_COLORS).unwrap());
                    icons.push(net_text(size, "37%", "55%", GPU_COLORS).unwrap());
                    // CPU nos estilos de uso e memória: gráfico, barras, uma barra, números.
                    icons.push(usage_graph(size, &usage, Some(&memory), CPU_COLORS).unwrap());
                    icons.push(usage_bars(size, inner * 2 / 3, inner / 2, CPU_COLORS).unwrap());
                    icons.push(usage_bars(size, inner / 3, usize::MAX, CPU_COLORS).unwrap());
                    icons.push(net_text(size, "12%", "48%", CPU_COLORS).unwrap());
                    // Disco: gráfico em área e em linha, uma barra e números.
                    icons.push(net_graph(size, &usage, &memory, true, DISK_COLORS).unwrap());
                    icons.push(net_graph(size, &usage, &memory, false, DISK_COLORS).unwrap());
                    icons.push(usage_bars(size, inner / 2, usize::MAX, DISK_COLORS).unwrap());
                    icons.push(net_text(size, &disk_short(1.5e6), &disk_short(42e6), DISK_COLORS).unwrap());
                    // Memória: gráfico (RAM e SWAP), barras e números.
                    icons.push(usage_graph(size, &memory, Some(&usage), MEMORY_COLORS).unwrap());
                    icons.push(usage_bars(size, inner / 2, inner / 3, MEMORY_COLORS).unwrap());
                    icons.push(net_text(size, "55%", "40%", MEMORY_COLORS).unwrap());
                    // Com EXPLOREYOURSYSTEM_ICON_SET, a folha é só do ícone de rede.
                    if std::env::var_os("EXPLOREYOURSYSTEM_ICON_SET").is_some() {
                        for icon in icons.drain(..) {
                            let _ = DestroyIcon(icon);
                        }
                        let capacity = 2.5e9;
                        let mbps = |m: f64| m * 1e6 / 8.0;
                        // Barras na escala da placa: 800 e 40 Mbps; 2 Gbps e 300 Mbps; quase parado.
                        for (down, up) in [(mbps(800.0), mbps(40.0)), (mbps(2000.0), mbps(300.0)), (mbps(1.0), mbps(0.2))] {
                            let level = |rate: f64| net_level(rate, net_fraction(rate, 0, capacity, 0.0), inner);
                            icons.push(extra(1, size, level(down), level(up)).unwrap());
                        }
                        // Histórico: um teste de velocidade subindo a 800 Mbps e caindo.
                        let columns = net_columns(size);
                        let wave = |peak: f64, shift: usize| -> Vec<f32> {
                            (0..columns).map(|i| {
                                let t = ((i + shift) % columns) as f64 / columns as f64;
                                let rate = if t < 0.25 { mbps(2.0) } else if t < 0.7 { mbps(peak) * (0.7 + 0.3 * ((i * 7) % 5) as f64 / 4.0) } else { mbps(5.0) };
                                net_fraction(rate, 0, capacity, 0.0)
                            }).collect()
                        };
                        let colors = net_colors(0);
                        icons.push(net_graph(size, &wave(800.0, 0), &wave(120.0, 3), false, colors).unwrap());
                        icons.push(net_graph(size, &wave(800.0, 0), &wave(120.0, 3), true, colors).unwrap());
                        icons.push(net_graph(size, &wave(2400.0, 0), &wave(900.0, 3), true, colors).unwrap());
                        icons.push(net_graph(size, &vec![0.0; columns], &vec![0.0; columns], false, colors).unwrap());
                        for (down, up) in [(mbps(800.0), mbps(40.0)), (mbps(2500.0), mbps(0.85)), (mbps(1.2), 0.0)] {
                            icons.push(net_text(size, &net_short(down), &net_short(up), colors).unwrap());
                        }
                        for (down, up) in [(mbps(800.0), mbps(40.0)), (mbps(2500.0), mbps(1.0)), (0.0, 0.0)] {
                            icons.push(net_text(size, &net_percent(down, capacity), &net_percent(up, capacity), colors).unwrap());
                        }
                        // Com EXPLOREYOURSYSTEM_ICON_SET=clima, a folha é do céu: de dia com o número, de noite
                        // sem ele, e os dois sensores em números.
                        if std::env::var("EXPLOREYOURSYSTEM_ICON_SET").as_deref() == Ok("clima") {
                            for icon in icons.drain(..) {
                                let _ = DestroyIcon(icon);
                            }
                            for (day, text) in [(true, "27°"), (false, "")] {
                                for sky in [Sky::Clear, Sky::Partly, Sky::Cloudy, Sky::Fog, Sky::Rain, Sky::Snow, Sky::Storm] {
                                    icons.push(weather(size, Some(sky), day, text, DISK_COLORS).unwrap());
                                }
                            }
                            icons.push(weather(size, None, true, "-5°", DISK_COLORS).unwrap());
                            icons.push(net_text(size, "27°", "64%", DISK_COLORS).unwrap());
                        }
                        // Com EXPLOREYOURSYSTEM_ICON_SET=luzes, a folha é das luzes: parado,
                        // enviando, recebendo e os dois, em cada tema; depois níveis e LEDs.
                        if std::env::var("EXPLOREYOURSYSTEM_ICON_SET").as_deref() == Ok("luzes") {
                            for icon in icons.drain(..) {
                                let _ = DestroyIcon(icon);
                            }
                            let all = NET_LIGHT_ROWS;
                            for theme in [1usize, 0, 4, 5] {
                                for (down, up) in [(0, 0), (0, all), (all, 0), (all, all)] {
                                    icons.push(net_lights(size, down, up, net_colors(theme)).unwrap());
                                }
                            }
                            for (down, up) in [(2, 1), (5, 3)] {
                                icons.push(net_lights(size, down, up, net_colors(1)).unwrap());
                            }
                            let leds = net_led_count(size);
                            for (down, up) in [(0, 0), (1, 0), (leds / 2, 1), (leds, leds / 2)] {
                                icons.push(net_leds(size, down, up, net_colors(5)).unwrap());
                            }
                            icons.push(net_leds(size, leds / 2 + 1, 2, net_colors(0)).unwrap());
                        }
                    }
                    for icon in icons {
                        DrawIconEx(dc, x, y, icon, size, size, 0, None, DI_NORMAL).unwrap();
                        let _ = DestroyIcon(icon);
                        x += size + 6;
                    }
                }
                y += size + 8;
            }
            let mut file = Vec::with_capacity(54 + pixels.len() * 4);
            file.extend_from_slice(b"BM");
            file.extend_from_slice(&(54 + pixels.len() as u32 * 4).to_le_bytes());
            file.extend_from_slice(&[0; 4]);
            file.extend_from_slice(&54u32.to_le_bytes());
            file.extend_from_slice(std::slice::from_raw_parts(&info.bmiHeader as *const _ as *const u8, 40));
            file.extend_from_slice(std::slice::from_raw_parts(bits as *const u8, pixels.len() * 4));
            std::fs::write(path, file).unwrap();
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
        }
    }

    /// Na escala da placa, 800 Mbps numa placa de 2,5 Gbps ficam em um terço.
    #[test]
    fn network_follows_link_speed() {
        let mbps = |m: f64| m * 1e6 / 8.0;
        let fraction = net_fraction(mbps(800.0), 0, 2.5e9, 0.0);
        assert!((fraction - 0.32).abs() < 0.001, "{fraction}");
        assert_eq!(net_level(mbps(800.0), fraction, 14), 4);
        assert_eq!(net_fraction(mbps(5000.0), 0, 2.5e9, 0.0), 1.0);
        // Tráfego pequeno numa placa rápida: um pixel aceso; parado, nenhum.
        assert_eq!(net_level(mbps(1.0), net_fraction(mbps(1.0), 0, 2.5e9, 0.0), 14), 1);
        assert_eq!(net_level(0.0, 0.0, 14), 0);
        // Sem a velocidade da placa vale a logarítmica: 100 MB/s enche.
        assert_eq!(net_fraction(100.0 * 1024.0 * 1024.0, 0, 0.0, 0.0), 1.0);
        // Pelo pico recente: metade do pico é meia altura.
        assert_eq!(net_fraction(mbps(50.0), 2, 2.5e9, mbps(100.0)), 0.5);
    }

    /// Os números do ícone cabem em quatro caracteres.
    #[test]
    fn network_short_texts() {
        let mbps = |m: f64| m * 1e6 / 8.0;
        let short: Vec<String> = [0.0, 0.0005, 0.85, 0.9996, 1.2, 12.0, 800.0, 999.9, 1000.0, 2500.0, 10_000.0].into_iter().map(|m| net_short(mbps(m))).collect();
        assert_eq!(short, ["0", "0", "850k", "1.0M", "1.2M", "12M", "800M", "1.0G", "1.0G", "2.5G", "10G"]);
        assert!(short.iter().all(|text| text.len() <= 4));
        let percent: Vec<String> = [0.0, 0.001, 1.0, 20.0, 800.0, 2500.0, 3000.0].into_iter().map(|m| net_percent(mbps(m), 2.5e9)).collect();
        assert_eq!(percent, ["0%", "0%", "<1%", "1%", "32%", "100%", "100%"]);
        assert_eq!(net_percent(mbps(10.0), 0.0), "-");
    }

    /// Meio opaco, o fundo vira a mistura da cor dele com a da barra, e o
    /// contraste foi calculado para ela.
    #[test]
    fn half_opacity_blends() {
        use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, DeleteDC, GetPixel, SelectObject, SetPixel};
        use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx};
        let bar = (0xD2, 0xE6, 0xF5);
        let style = crate::backdrop::Choice { mode: crate::backdrop::CUSTOM, color: (0x5B, 0x2A, 0x86), opacity: 50, ..crate::backdrop::DEFAULT }.style(bar);
        let before = set_style(style);
        let icon = usage_bars(16, 0, 0, DISK_COLORS).unwrap();
        set_style(before);
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: 16, biHeight: -16, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bitmap.into());
            SetPixel(dc, 8, 6, windows::Win32::Foundation::COLORREF(bar.0 | bar.1 << 8 | bar.2 << 16));
            DrawIconEx(dc, 0, 0, icon, 16, 16, 0, None, DI_NORMAL).unwrap();
            let c = GetPixel(dc, 8, 6).0;
            for (shown, wanted) in [(c & 0xFF, style.back.0), (c >> 8 & 0xFF, style.back.1), (c >> 16 & 0xFF, style.back.2)] {
                assert!(shown.abs_diff(wanted) <= 3, "{c:06X} {:?}", style.back);
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            let _ = DestroyIcon(icon);
        }
    }

    /// O fundo não deixa a barra de tarefas aparecer, a não ser nos cantos.
    #[test]
    fn plate_is_opaque() {
        for (size, border) in [(16, 1), (16, 0), (32, 2)] {
            let mut px = vec![0u32; size * size];
            plate(&mut px, size, border);
            assert_eq!(px.iter().filter(|&&pixel| pixel >> 24 != 0xFF).count(), 4);
        }
    }

    /// As barras encostam nas duas bordas da moldura em qualquer tamanho.
    #[test]
    fn bars_reach_both_edges() {
        for size in 16..=64usize {
            let border = (size / 16).max(1);
            let [(a, wa), (b, wb)] = bar_spans(size, border, false);
            assert_eq!(a, border, "tamanho {size}: a primeira barra começa na moldura");
            assert_eq!(b + wb, size - border, "tamanho {size}: a segunda barra termina na moldura");
            assert_eq!(wa, wb, "tamanho {size}: larguras iguais");
            assert!(b - (a + wa) <= 1, "tamanho {size}: no máximo um pixel de vão no meio");
            let [(c, wc), (_, none)] = bar_spans(size, border, true);
            assert_eq!((c, c + wc, none), (border, size - border, 0), "tamanho {size}: a barra única ocupa tudo");
        }
    }
}
