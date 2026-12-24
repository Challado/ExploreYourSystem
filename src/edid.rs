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
    pub freesync: Option<(u32, u32)>,
    /// Curvas de HDR aceitas.
    pub hdr: Vec<&'static str>,
    pub audio: bool,
    pub extensions: u32,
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
    let number = u32::from_le_bytes([base[12], base[13], base[14], base[15]]);
    if number != 0 && number != 0x0101_0101 {
        e.serial = number.to_string();
    }
    for block in base[54..126].chunks_exact(18) {
        if block[0] != 0 || block[1] != 0 {
            if e.native.is_none() {
                (e.native, e.millimeters) = timing(block);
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
        if block[0] == 2 && checked(block) {
            extension(&mut e, block);
        }
    }
    Some(e)
}

fn checked(block: &[u8]) -> bool {
    block.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) == 0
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
    let end = (block[2] as usize).clamp(4, 127);
    let mut at = 4;
    while at < end {
        let (tag, length) = (block[at] >> 5, (block[at] & 0x1F) as usize);
        let Some(data) = block.get(at + 1..at + 1 + length).filter(|_| at + 1 + length <= end) else { return };
        match (tag, data) {
            (1, _) => e.audio = true,
            // Do fabricante: AMD (faixa do FreeSync) e fórum HDMI (taxa variável).
            (3, [0x1A, 0, 0, _, _, low, high, ..]) => e.freesync = range(*low as u32, *high as u32),
            (3, [0xD8, 0x5D, 0xC4, ..]) if length >= 10 => {
                let (low, high) = (data[8] & 0x3F, (data[8] as u32 & 0xC0) << 2 | data[9] as u32);
                if low > 0 {
                    e.variable = Some((low as u32, high));
                }
            }
            (7, [6, curves, ..]) => {
                e.hdr = [(4u8, "HDR10 (PQ)"), (8, "HLG")].into_iter().filter(|(bit, _)| curves & bit != 0).map(|(_, name)| name).collect();
            }
            (7, [1, 0x46, 0xD0, 0, ..]) => e.hdr.push("Dolby Vision"),
            _ => {}
        }
        at += 1 + length;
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
        }
    }
}
