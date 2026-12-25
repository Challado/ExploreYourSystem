//! O EDID: a ficha que cada monitor traz gravada e entrega à placa de vídeo.
//! O Windows guarda uma cópia no registro; aqui só se interpretam os bytes.
//!
//! Este módulo não depende do resto do programa.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edid {
    /// As três letras do fabricante ("DEL") e o número do modelo.
    pub maker: String,
    pub product: u16,
    pub serial: String,
    pub name: String,
    pub week: u32,
    pub year: u32,
    pub version: String,
    /// Em centímetros (0 = não informado), ou em milímetros no modo preferido.
    pub size: (u32, u32),
    pub millimeters: (u32, u32),
    pub digital: bool,
    /// Bits por cor (0 = não informado).
    pub bits: u32,
    pub gamma: Option<f32>,
    /// O modo preferido: largura, altura e quadros por segundo.
    pub native: Option<(u32, u32, f64)>,
    /// As faixas aceitas: vertical em Hz, horizontal em kHz.
    pub vertical: Option<(u32, u32)>,
    pub horizontal: Option<(u32, u32)>,
    /// O maior clock de pixel aceito, em MHz.
    pub pixel_clock: Option<u32>,
    /// A faixa da taxa variável declarada para o HDMI (0 = sem máximo).
    pub variable: Option<(u32, u32)>,
    /// A faixa acima é a do DisplayPort (Adaptive-Sync).
    pub adaptive: bool,
    pub freesync: Option<(u32, u32)>,
    /// Curvas de HDR aceitas.
    pub hdr: Vec<&'static str>,
    pub audio: bool,
    pub extensions: u32,
    /// Vermelho, verde, azul e branco, no diagrama de cores (x, y).
    pub colors: Option<[(f64, f64); 4]>,
    /// O brilho com HDR, em nits: o máximo, o do quadro inteiro e o mínimo.
    pub nits: [Option<f64>; 3],
    /// Os espaços de cor além do comum.
    pub gamuts: Vec<&'static str>,
    /// YCbCr sem perda, com metade e com um quarto da cor.
    pub encodings: Vec<&'static str>,
    /// O maior clock do HDMI antigo, em MHz, e a taxa do novo, em Gb/s.
    pub tmds: u32,
    pub frl: u32,
    /// Baixa latência automática e compressão, no HDMI.
    pub low_latency: bool,
    pub compression: bool,
    /// Cada formato de áudio, com canais e frequência, e as caixas de som ("5.1").
    pub sounds: Vec<String>,
    pub speakers: String,
    /// Todo modo que a ficha lista, do maior para o menor.
    pub modes: Vec<(u32, u32, f64)>,
}

impl Edid {
    /// Quanto do espaço de cor comum (sRGB) e do cinema digital (DCI-P3) a tela cobre, em %.
    pub fn coverage(&self) -> Option<[f64; 2]> {
        const SRGB: [(f64, f64); 3] = [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06)];
        const P3: [(f64, f64); 3] = [(0.68, 0.32), (0.265, 0.69), (0.15, 0.06)];
        let own = &self.colors?[..3];
        // Um triângulo sem área é de quem não preencheu.
        (area(own) > 0.02).then(|| [SRGB, P3].map(|whole| area(&clip(own, &whole)) * 100.0 / area(&whole)))
    }

    fn mode(&mut self, width: u32, height: u32, hz: f64) {
        let same = |known: &(u32, u32, f64)| (known.0, known.1) == (width, height) && (known.2 - hz).abs() < 0.1;
        if width > 0 && height > 0 && (10.0..2000.0).contains(&hz) && !self.modes.iter().any(same) {
            self.modes.push((width, height, hz));
        }
    }
}

/// A área de um polígono (fórmula do cadarço).
fn area(points: &[(f64, f64)]) -> f64 {
    (0..points.len()).map(|i| (points[i], points[(i + 1) % points.len()])).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>().abs() / 2.0
}

/// A parte de um polígono que cai dentro de um triângulo.
fn clip(shape: &[(f64, f64)], triangle: &[(f64, f64); 3]) -> Vec<(f64, f64)> {
    let side = |a: (f64, f64), b: (f64, f64), p: (f64, f64)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    let mut out = shape.to_vec();
    for i in 0..3 {
        let (a, b, inside) = (triangle[i], triangle[(i + 1) % 3], triangle[(i + 2) % 3]);
        let sign = side(a, b, inside).signum();
        let before = std::mem::take(&mut out);
        for j in 0..before.len() {
            let (p, q) = (before[j], before[(j + 1) % before.len()]);
            let (at_p, at_q) = (side(a, b, p) * sign, side(a, b, q) * sign);
            if at_p >= 0.0 {
                out.push(p);
            }
            if (at_p >= 0.0) != (at_q >= 0.0) {
                let t = at_p / (at_p - at_q);
                out.push((p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t));
            }
        }
    }
    out
}

/// Os modos antigos, um bit cada um, a partir do byte 35.
const ESTABLISHED: [(u32, u32, f64); 17] = [
    (720, 400, 70.0),
    (720, 400, 88.0),
    (640, 480, 60.0),
    (640, 480, 67.0),
    (640, 480, 72.0),
    (640, 480, 75.0),
    (800, 600, 56.0),
    (800, 600, 60.0),
    (800, 600, 72.0),
    (800, 600, 75.0),
    (832, 624, 75.0),
    (1024, 768, 87.0),
    (1024, 768, 60.0),
    (1024, 768, 70.0),
    (1024, 768, 75.0),
    (1280, 1024, 75.0),
    (1152, 870, 75.0),
];

/// Os modos numerados das TVs (CTA-861): do primeiro número ao último, o tamanho e as
/// taxas na ordem. Os raros, de linhas alternadas ou pontos repetidos, ficam de fora.
const NUMBERED: [(u8, u32, u32, &[u32]); 27] = [
    (1, 640, 480, &[60]),
    (2, 720, 480, &[60, 60]),
    (4, 1280, 720, &[60]),
    (16, 1920, 1080, &[60]),
    (17, 720, 576, &[50, 50]),
    (19, 1280, 720, &[50]),
    (31, 1920, 1080, &[50, 24, 25, 30]),
    (41, 1280, 720, &[100]),
    (47, 1280, 720, &[120]),
    (60, 1280, 720, &[24, 25, 30]),
    (63, 1920, 1080, &[120, 100]),
    (65, 1280, 720, &[24, 25, 30, 50, 60, 100, 120]),
    (72, 1920, 1080, &[24, 25, 30, 50, 60, 100, 120]),
    (79, 1680, 720, &[24, 25, 30, 50, 60, 100, 120]),
    (86, 2560, 1080, &[24, 25, 30, 50, 60, 100, 120]),
    (93, 3840, 2160, &[24, 25, 30, 50, 60]),
    (98, 4096, 2160, &[24, 25, 30, 50, 60]),
    (103, 3840, 2160, &[24, 25, 30, 50, 60]),
    (108, 1280, 720, &[48, 48]),
    (110, 1680, 720, &[48]),
    (111, 1920, 1080, &[48, 48]),
    (113, 2560, 1080, &[48]),
    (114, 3840, 2160, &[48]),
    (115, 4096, 2160, &[48]),
    (116, 3840, 2160, &[48, 100, 120, 100, 120]),
    (121, 5120, 2160, &[24, 25, 30, 48, 50, 60, 100]),
    (193, 5120, 2160, &[120]),
];

fn numbered(code: u8) -> Option<(u32, u32, f64)> {
    // Os de 8K e 10K seguem todos a mesma ordem.
    const LARGE: [u32; 8] = [24, 25, 30, 48, 50, 60, 100, 120];
    match code {
        194..=209 => return Some((7680, 4320, LARGE[(code as usize - 194) % 8] as f64)),
        210..=217 => return Some((10240, 4320, LARGE[code as usize - 210] as f64)),
        218 | 219 => return Some((4096, 2160, if code == 218 { 100.0 } else { 120.0 })),
        _ => {}
    }
    NUMBERED.iter().find_map(|(first, width, height, rates)| Some((*width, *height, *rates.get(code.checked_sub(*first)? as usize)? as f64)))
}

/// O nome de um fabricante pelas três letras dele.
pub fn maker_name(code: &str) -> &'static str {
    match code {
        "ACI" | "AUS" => "ASUS",
        "ACR" => "Acer",
        "AOC" => "AOC",
        "APP" => "Apple",
        "AUO" => "AU Optronics",
        "BNQ" => "BenQ",
        "BOE" => "BOE",
        "CMN" => "Chimei Innolux",
        "CMO" => "Chi Mei",
        "CSO" => "CSOT",
        "DEL" => "Dell",
        "ENC" => "EIZO",
        "FUS" => "Fujitsu",
        "GBT" => "Gigabyte",
        "GSM" => "LG",
        "HEC" => "Hisense",
        "HWP" | "HPN" => "HP",
        "IVM" => "Iiyama",
        "IVO" => "InfoVision",
        "LEN" => "Lenovo",
        "LGD" => "LG Display",
        "LPL" => "LG Philips",
        "MEI" => "Panasonic",
        "MSI" => "MSI",
        "NEC" => "NEC",
        "PHL" => "Philips",
        "POS" => "Positivo",
        "SAM" => "Samsung",
        "SDC" => "Samsung Display",
        "SHP" => "Sharp",
        "SNY" => "Sony",
        "TCL" => "TCL",
        "TMX" => "Tianma",
        "TSB" => "Toshiba",
        "VIZ" => "Vizio",
        "VSC" => "ViewSonic",
        "XMI" => "Xiaomi",
        _ => "",
    }
}

pub fn parse(d: &[u8]) -> Option<Edid> {
    const HEADER: [u8; 8] = [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];
    let base = d.get(..128).filter(|base| base[..8] == HEADER && checked(base))?;
    let word = |at: usize| u16::from_le_bytes([base[at], base[at + 1]]);
    let letters = u16::from_be_bytes([base[8], base[9]]);
    let letter = |shift: u16| (b'A' - 1 + (letters >> shift & 0x1F) as u8) as char;
    let mut e = Edid {
        maker: [letter(10), letter(5), letter(0)].iter().collect(),
        product: word(10),
        // 255: a semana não vale e o ano é o do modelo.
        week: if (1..=53).contains(&base[16]) { base[16] as u32 } else { 0 },
        year: 1990 + base[17] as u32,
        version: format!("{}.{}", base[18], base[19]),
        size: (base[21] as u32, base[22] as u32),
        digital: base[20] & 0x80 != 0,
        gamma: (base[23] != 0xFF).then(|| (base[23] as f32 + 100.0) / 100.0),
        extensions: base[126] as u32,
        ..Default::default()
    };
    // Na proporção (retrato ou paisagem) um dos dois é zero: não é tamanho.
    if e.size.0 == 0 || e.size.1 == 0 {
        e.size = (0, 0);
    }
    if e.digital && base[19] >= 4 {
        e.bits = match base[20] >> 4 & 7 {
            depth @ 1..=6 => 4 + depth as u32 * 2,
            _ => 0,
        };
    }
    e.colors = colors(base);
    for (i, (width, height, hz)) in ESTABLISHED.into_iter().enumerate() {
        if base[35 + i / 8] & 0x80 >> (i % 8) != 0 {
            e.mode(width, height, hz);
        }
    }
    for pair in base[38..54].chunks_exact(2).filter(|pair| pair[0] > 1) {
        let width = (pair[0] as u32 + 31) * 8;
        // Antes do EDID 1.3 o primeiro caso era a tela quadrada.
        let (across, down) = [if base[19] < 3 { (1, 1) } else { (16, 10) }, (4, 3), (5, 4), (16, 9)][pair[1] as usize >> 6];
        e.mode(width, width * down / across, 60.0 + (pair[1] & 63) as f64);
    }
    let number = u32::from_le_bytes([base[12], base[13], base[14], base[15]]);
    if number != 0 && number != 0x0101_0101 {
        e.serial = number.to_string();
    }
    for block in base[54..126].chunks_exact(18) {
        if block[0] != 0 || block[1] != 0 {
            let (found, size) = timing(block);
            if let Some((width, height, hz)) = found {
                e.mode(width, height, hz);
            }
            if e.native.is_none() {
                (e.native, e.millimeters) = (found, size);
            }
            continue;
        }
        let text = || String::from_utf8_lossy(&block[5..]).split(['\n', '\0']).next().unwrap_or("").trim().to_string();
        match block[3] {
            0xFF if !text().is_empty() => e.serial = text(),
            0xFC => e.name = text(),
            0xFD => {
                // Do EDID 1.4 em diante, bits que somam 255 a cada limite.
                let extra = |bit: u8| if block[4] >> bit & 1 != 0 { 255 } else { 0 };
                e.vertical = range(block[5] as u32 + extra(0), block[6] as u32 + extra(1));
                e.horizontal = range(block[7] as u32 + extra(2), block[8] as u32 + extra(3));
                e.pixel_clock = (block[9] != 0 && block[9] != 0xFF).then(|| block[9] as u32 * 10);
            }
            _ => {}
        }
    }
    for block in d[128..].chunks_exact(128).take(e.extensions as usize) {
        match block[0] {
            2 if checked(block) => extension(&mut e, block),
            0x70 if checked(block) => display_id(&mut e, block),
            _ => {}
        }
    }
    e.modes.sort_by(|a, b| (b.0 as u64 * b.1 as u64, b.2).partial_cmp(&(a.0 as u64 * a.1 as u64, a.2)).unwrap_or(std::cmp::Ordering::Equal));
    Some(e)
}

fn checked(block: &[u8]) -> bool {
    block.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) == 0
}

/// As cores primárias e o branco: dez bits por número, os dois de baixo à parte.
fn colors(base: &[u8]) -> Option<[(f64, f64); 4]> {
    let low = (base[25] as u16) << 8 | base[26] as u16;
    let value = |i: usize| ((base[27 + i] as u16) << 2 | low >> (14 - i * 2) & 3) as f64 / 1024.0;
    let found = [0, 2, 4, 6].map(|i| (value(i), value(i + 1)));
    // Fora do diagrama não há cor: não foi preenchido.
    found.iter().all(|(x, y)| *x > 0.0 && *y > 0.0 && x + y <= 1.0).then_some(found)
}

fn range(low: u32, high: u32) -> Option<(u32, u32)> {
    (low > 0 && high >= low).then_some((low, high))
}

/// Um modo detalhado: pontos, quadros por segundo e o tamanho da imagem em mm.
fn timing(b: &[u8]) -> (Option<(u32, u32, f64)>, (u32, u32)) {
    let clock = u16::from_le_bytes([b[0], b[1]]) as f64 * 10_000.0;
    let wide = |low: u8, high: u8| low as u32 | (high as u32) << 8;
    let (width, blank_h) = (wide(b[2], b[4] >> 4), wide(b[3], b[4] & 15));
    let (height, blank_v) = (wide(b[5], b[7] >> 4), wide(b[6], b[7] & 15));
    let total = (width + blank_h) as f64 * (height + blank_v) as f64;
    let interlaced = b[17] & 0x80 != 0;
    let native = (width > 0 && height > 0 && total > 0.0).then(|| (width, if interlaced { height * 2 } else { height }, clock / total));
    (native, (wide(b[12], b[14] >> 4), wide(b[13], b[14] & 15)))
}

/// A extensão das TVs e dos monitores com HDMI (CTA-861): blocos de dados.
fn extension(e: &mut Edid, block: &[u8]) {
    e.audio |= block[3] & 0x40 != 0;
    if block[1] >= 2 {
        // O RGB todos aceitam; estes são os que economizam o cabo.
        e.encodings.extend([(0x20, "YCbCr 4:4:4"), (0x10, "YCbCr 4:2:2")].into_iter().filter(|(bit, _)| block[3] & bit != 0).map(|(_, name)| name));
    }
    let end = (block[2] as usize).clamp(4, 127);
    let mut at = 4;
    // Os primeiros dois bytes dizem de que se trata; versões antes da 3 não têm blocos.
    while at < end && block[1] >= 3 {
        let (tag, length) = (block[at] >> 5, (block[at] & 0x1F) as usize);
        let Some(data) = block.get(at + 1..at + 1 + length).filter(|_| at + 1 + length <= end) else { break };
        match (tag, data) {
            (1, _) => {
                e.audio = true;
                e.sounds.extend(data.chunks_exact(3).filter_map(sound));
            }
            (2, _) => {
                for code in data {
                    // De 129 a 192 é o mesmo número, marcado como nativo.
                    if let Some((width, height, hz)) = numbered(if (129..=192).contains(code) { code & 0x7F } else { *code }) {
                        e.mode(width, height, hz);
                    }
                }
            }
            // Do fabricante: AMD (faixa do FreeSync), HDMI e o fórum HDMI.
            (3, [0x1A, 0, 0, _, _, low, high, ..]) => e.freesync = range(*low as u32, *high as u32),
            (3, [3, 0x0C, 0, _, _, _, clock, ..]) if *clock != 0 => e.tmds = e.tmds.max(*clock as u32 * 5),
            (3, [0xD8, 0x5D, 0xC4, ..]) | (7, [0x79, ..]) => hdmi(e, data),
            (4, [low, ..]) => {
                let full = [2, 0, 1, 2, 1, 2, 2, 2].iter().enumerate().map(|(bit, count)| (*low as u32 >> bit & 1) * count).sum::<u32>();
                if full > 0 {
                    e.speakers = format!("{full}.{}", low >> 1 & 1);
                }
            }
            (7, [5, first, second, ..]) => {
                let known = [(first & 0xE0 != 0, "BT.2020"), (second & 0x80 != 0, "DCI-P3"), (first & 0x18 != 0, "Adobe RGB")];
                e.gamuts.extend(known.into_iter().filter(|(on, _)| *on).map(|(_, name)| name));
            }
            (7, [6, curves, rest @ ..]) => {
                // Na frente: o Dolby Vision pode ter vindo antes, noutro bloco.
                let known = [(4u8, "HDR10 (PQ)"), (8, "HLG")].into_iter().filter(|(bit, _)| curves & bit != 0).map(|(_, name)| name);
                e.hdr.splice(0..0, known);
                let nits = |code: u8| 50.0 * 2f64.powf(code as f64 / 32.0);
                let byte = |i: usize| rest.get(i).copied().filter(|code| *code != 0);
                e.nits = [byte(1).map(nits), byte(2).map(nits), byte(1).zip(byte(3)).map(|(most, least)| nits(most) * (least as f64 / 255.0).powi(2) / 100.0)];
            }
            (7, [1, 0x46, 0xD0, 0, ..]) => e.hdr.push("Dolby Vision"),
            (7, [1, 0x8B, 0x84, 0x90, ..]) => e.hdr.push("HDR10+"),
            // Modos que só cabem no cabo com um quarto da cor.
            (7, [14 | 15, ..]) => {
                if !e.encodings.contains(&"YCbCr 4:2:0") {
                    e.encodings.push("YCbCr 4:2:0");
                }
                if data[0] == 14 {
                    for code in &data[1..] {
                        if let Some((width, height, hz)) = numbered(*code) {
                            e.mode(width, height, hz);
                        }
                    }
                }
            }
            _ => {}
        }
        at += 1 + length;
    }
    // Depois dos blocos, mais modos detalhados.
    if block[2] >= 4 {
        for detailed in block[end..127].chunks_exact(18).take_while(|d| d[0] != 0 || d[1] != 0) {
            if let (Some((width, height, hz)), _) = timing(detailed) {
                e.mode(width, height, hz);
            }
        }
    }
}

/// O que o fórum HDMI definiu: taxa do cabo, taxa variável, latência e compressão. O
/// mesmo conteúdo aparece em dois blocos, depois de três bytes de cabeçalho.
fn hdmi(e: &mut Edid, data: &[u8]) {
    let byte = |i: usize| data.get(i).copied().unwrap_or(0);
    e.tmds = e.tmds.max(byte(4) as u32 * 5);
    e.frl = [0, 9, 18, 24, 32, 40, 48].get(byte(6) as usize >> 4).copied().unwrap_or(0);
    e.low_latency = byte(7) & 2 != 0;
    let (low, high) = (byte(8) & 0x3F, (byte(8) as u32 & 0xC0) << 2 | byte(9) as u32);
    if low > 0 {
        e.variable = Some((low as u32, high));
    }
    e.compression = byte(10) & 0x80 != 0;
}

/// Um formato de áudio: "Dolby Digital, 6 canais, até 48 kHz".
fn sound(d: &[u8]) -> Option<String> {
    let name = match d[0] >> 3 & 15 {
        1 => "PCM",
        2 => "Dolby Digital",
        3 => "MPEG-1",
        4 => "MP3",
        5 => "MPEG-2",
        6 => "AAC",
        7 => "DTS",
        8 => "ATRAC",
        9 => "DSD",
        10 => "Dolby Digital Plus",
        11 => "DTS-HD",
        12 => "Dolby TrueHD",
        13 => "DST",
        14 => "WMA Pro",
        _ => return None,
    };
    let rate = ["32", "44,1", "48", "88,2", "96", "176,4", "192"].into_iter().enumerate().rev().find(|(bit, _)| d[1] >> bit & 1 != 0)?.1;
    Some(format!("{name} {} × {rate} kHz", (d[0] & 7) + 1))
}

/// A extensão DisplayID, dos monitores que não cabem na ficha comum: 5K, 8K, muito
/// largos ou muito rápidos. O modo nativo e a faixa da taxa variável podem estar só ali.
fn display_id(e: &mut Edid, block: &[u8]) {
    let end = (5 + block[2] as usize).min(126);
    let mut at = 5;
    while at + 3 <= end {
        let (tag, revision, length) = (block[at], block[at + 1], block[at + 2] as usize);
        let Some(data) = block.get(at + 3..at + 3 + length).filter(|_| at + 3 + length <= end) else { return };
        match tag {
            // Tipo I, em dezenas de kHz, e tipo VII, em kHz.
            0x03 | 0x22 => {
                for d in data.chunks_exact(20) {
                    let word = |i: usize| (d[i] as u32 | (d[i + 1] as u32) << 8) + 1;
                    let clock = (d[0] as u32 | (d[1] as u32) << 8 | (d[2] as u32) << 16) as f64 + 1.0;
                    let (width, height) = (word(4), word(12) * if d[3] & 0x10 != 0 { 2 } else { 1 });
                    let hz = clock * if tag == 3 { 10_000.0 } else { 1000.0 } / ((word(4) + word(6)) as f64 * (word(12) + word(14)) as f64);
                    if !(10.0..2000.0).contains(&hz) {
                        continue;
                    }
                    e.mode(width, height, hz);
                    // O preferido daqui é o nativo; o da ficha comum é o que coube nela.
                    let larger = e.native.is_none_or(|(w, h, _)| width as u64 * height as u64 > w as u64 * h as u64);
                    if d[3] & 0x80 != 0 && revision & 7 < 2 && larger {
                        e.native = Some((width, height, hz));
                    }
                }
            }
            0x2B => {
                // A faixa mais larga das que ele descreve.
                for d in data.chunks_exact(6 + (revision >> 4 & 7) as usize) {
                    if let Some((low, high)) = range(d[2] as u32, 1 + d[3] as u32 + (d[4] as u32 & 3) * 256) {
                        e.variable = Some(e.variable.map_or((low, high), |(l, h)| (l.min(low), h.max(high))));
                        e.adaptive = true;
                    }
                }
            }
            0 if length == 0 => return,
            _ => {}
        }
        at += 3 + length;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seal(block: &mut [u8]) {
        block[127] = 0;
        block[127] = block.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)).wrapping_neg();
    }

    /// Um monitor de 27 polegadas, 2560 × 1440 a 60 Hz, com HDR e taxa variável.
    fn sample() -> Vec<u8> {
        let mut d = vec![0u8; 256];
        d[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        // "DEL" em cinco bits por letra: 4, 5, 12.
        d[8..10].copy_from_slice(&(4u16 << 10 | 5 << 5 | 12).to_be_bytes());
        d[10..12].copy_from_slice(&0xA1B2u16.to_le_bytes());
        (d[16], d[17], d[18], d[19], d[20], d[21], d[22], d[23]) = (12, 33, 1, 4, 0x80 | 3 << 4, 60, 34, 120);
        // 241,5 MHz; 2560 + 160 por 1440 + 41.
        d[54..56].copy_from_slice(&24150u16.to_le_bytes());
        (d[56], d[57], d[58], d[59], d[60], d[61]) = (0, 160, 10 << 4, 0xA0, 41, 5 << 4);
        (d[66], d[67], d[68]) = (0x54, 0x50, 2 << 4 | 1);
        d[72 + 3] = 0xFC;
        d[72 + 5..72 + 12].copy_from_slice(b"U2723X\n");
        d[90 + 3] = 0xFD;
        (d[90 + 5], d[90 + 6], d[90 + 7], d[90 + 8], d[90 + 9]) = (48, 144, 30, 230, 60);
        d[108 + 3] = 0xFF;
        d[108 + 5..108 + 11].copy_from_slice(b"ABC12\n");
        d[126] = 1;
        seal(&mut d[..128]);
        let e = &mut d[128..];
        (e[0], e[1], e[3]) = (2, 3, 0x40);
        let blocks: [&[u8]; 3] = [&[0xE0 | 3, 6, 5, 1], &[0x60 | 8, 0x1A, 0, 0, 1, 1, 48, 144, 0], &[0x60 | 10, 0xD8, 0x5D, 0xC4, 1, 0, 0, 0, 0, 48, 144]];
        let mut at = 4;
        for block in blocks {
            e[at..at + block.len()].copy_from_slice(block);
            at += block.len();
        }
        e[2] = at as u8;
        seal(e);
        d
    }

    #[test]
    fn ficha_do_monitor() {
        let e = parse(&sample()).unwrap();
        assert_eq!((e.maker.as_str(), maker_name(&e.maker), e.name.as_str(), e.serial.as_str()), ("DEL", "Dell", "U2723X", "ABC12"));
        assert_eq!((e.week, e.year, e.version.as_str(), e.bits), (12, 2023, "1.4", 10));
        assert_eq!((e.size, e.millimeters), ((60, 34), (596, 336)));
        let (width, height, hz) = e.native.unwrap();
        assert_eq!((width, height, (hz * 100.0).round()), (2560, 1440, 5995.0));
        assert_eq!((e.vertical, e.horizontal, e.pixel_clock), (Some((48, 144)), Some((30, 230)), Some(600)));
        assert_eq!((e.freesync, e.variable, e.hdr.as_slice(), e.audio), (Some((48, 144)), Some((48, 144)), &["HDR10 (PQ)"][..], true));
    }

    /// Uma TV: a extensão dos blocos, montada um a um.
    fn with_blocks(kind: [u8; 2], flags: u8, blocks: &[&[u8]]) -> Edid {
        let mut d = sample();
        let e = &mut d[128..];
        e.fill(0);
        (e[0], e[1], e[3]) = (kind[0], kind[1], flags);
        let mut at = if kind[0] == 2 { 4 } else { 5 };
        for block in blocks {
            e[at..at + block.len()].copy_from_slice(block);
            at += block.len();
        }
        e[2] = if kind[0] == 2 { at } else { at - 5 } as u8;
        seal(e);
        parse(&d).unwrap()
    }

    #[test]
    fn blocos_da_tv() {
        // O Dolby Vision vem antes do HDR comum, que não pode apagá-lo.
        let e = with_blocks([2, 3], 0x70, &[
            &[0xE0 | 5, 1, 0x46, 0xD0, 0, 1],
            &[0xE0 | 6, 6, 0xD, 1, 115, 90, 40],
            &[0x40 | 4, 0x90, 95, 97, 118],
            &[0x20 | 6, 0x0F, 0x7F, 7, 0x15, 7, 0x50],
            &[0x80 | 3, 0x0F, 0, 0],
            &[0xE0 | 3, 5, 0xC0, 0x80],
            &[0xE0 | 4, 1, 0x8B, 0x84, 0x90],
            &[0x60 | 7, 3, 0x0C, 0, 0x10, 0, 0, 60],
            &[0xE0 | 11, 0x79, 0, 0, 1, 120, 0, 0x60, 2, 48, 120, 0x80],
            &[0xE0 | 2, 14, 97],
        ]);
        assert_eq!(e.hdr, ["HDR10 (PQ)", "HLG", "Dolby Vision", "HDR10+"]);
        let [most, whole, least] = e.nits.map(|n| (n.unwrap() * 100.0).round() / 100.0);
        assert_eq!((most, whole, least), (603.67, 351.25, 0.15));
        assert_eq!((e.tmds, e.frl, e.low_latency, e.compression, e.variable), (600, 48, true, true, Some((48, 120))));
        assert_eq!((e.gamuts.join(","), e.encodings.join(",")), ("BT.2020,DCI-P3".into(), "YCbCr 4:4:4,YCbCr 4:2:2,YCbCr 4:2:0".into()));
        assert_eq!((e.sounds.as_slice(), e.speakers.as_str()), (&["PCM 8 × 192 kHz".to_string(), "Dolby Digital 6 × 48 kHz".into()][..], "5.1"));
        assert_eq!(e.modes[..3], [(3840, 2160, 120.0), (3840, 2160, 60.0), (3840, 2160, 30.0)]);
        assert!(e.modes.contains(&(1920, 1080, 60.0)));
        assert_eq!([numbered(0), numbered(199), numbered(217), numbered(255), numbered(5)], [None, Some((7680, 4320, 60.0)), Some((10240, 4320, 120.0)), None, None]);
    }

    #[test]
    fn modo_nativo_so_no_displayid() {
        // 5120 × 2880 a 60 Hz: 5200 × 2981 pontos por quadro, 933,12 MHz em dezenas de kHz.
        let clock = 93011u32.to_le_bytes();
        let word = |v: u16| (v - 1).to_le_bytes();
        let mut mode = vec![0x03, 0, 20, clock[0], clock[1], clock[2], 0x84];
        for v in [5120, 80, 8, 32, 2880, 101, 3, 8] {
            mode.extend(word(v));
        }
        let e = with_blocks([0x70, 0x13], 0, &[&mode, &[0x2B, 0, 6, 0, 0, 40, 0x1F, 1, 0]]);
        let (width, height, hz) = e.native.unwrap();
        assert_eq!((width, height, hz.round()), (5120, 2880, 60.0));
        assert_eq!((e.variable, e.adaptive, e.modes[0].0), (Some((40, 288)), true, 5120));
    }

    #[test]
    fn quanto_das_cores() {
        let screen = |colors| Edid { colors: Some(colors), ..Default::default() }.coverage().map(|c| c.map(|v| v.round()));
        let white = (0.3127, 0.329);
        assert_eq!(screen([(0.64, 0.33), (0.30, 0.60), (0.15, 0.06), white]), Some([100.0, 74.0]));
        assert_eq!(screen([(0.68, 0.32), (0.265, 0.69), (0.15, 0.06), white]), Some([100.0, 100.0]));
        assert_eq!(screen([(0.3, 0.3); 4]), None);
        // Zeros não são cores, e a ficha de teste não as traz.
        assert_eq!((parse(&sample()).unwrap().colors, colors(&[0; 128])), (None, None));
        let mut d = [0u8; 128];
        // Os valores de um monitor sRGB: 0,640 0,330 0,300 0,600 0,150 0,060 0,313 0,329.
        d[25..35].copy_from_slice(&[0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54]);
        let found = colors(&d).unwrap().map(|(x, y)| ((x * 100.0).round(), (y * 100.0).round()));
        assert_eq!(found, [(64.0, 33.0), (30.0, 60.0), (15.0, 6.0), (31.0, 33.0)]);
    }

    /// Bytes trocados ou cortados não viram ficha, nem derrubam nada.
    #[test]
    fn edid_estragado() {
        let mut d = sample();
        d[30] ^= 1;
        assert_eq!(parse(&d), None);
        assert!(parse(&[]).is_none() && parse(&sample()[..100]).is_none());
        assert!(parse(&sample()[..200]).is_some_and(|e| e.hdr.is_empty()));
        for at in 128..255 {
            let mut d = sample();
            d[at] = 0xFF;
            seal(&mut d[128..]);
            let _ = parse(&d);
            d[128] = 0x70;
            seal(&mut d[128..]);
            let _ = parse(&d);
        }
    }
}
