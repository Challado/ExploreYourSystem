//! A ficha que o monitor entrega à placa de vídeo (EDID, 128 bytes): só se interpreta, sem
//! ponto flutuante.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::sys::{u16_at, u32_at};

#[derive(Default, PartialEq, Debug)]
pub struct Edid {
    /// As três letras do fabricante e o número do modelo.
    pub maker: String,
    pub product: u16,
    pub name: String,
    pub serial: String,
    pub week: u8,
    pub year: u16,
    pub version: String,
    pub digital: bool,
    /// Em milímetros.
    pub size: (u32, u32),
    /// Largura, altura e décimos de hertz.
    pub native: Option<(u32, u32, u32)>,
    /// Hertz e quilo-hertz: o menor e o maior; e o clock de pixel máximo, em MHz.
    pub vertical: Option<(u32, u32)>,
    pub horizontal: Option<(u32, u32)>,
    pub clock: u32,
    /// Em centésimos.
    pub gamma: u32,
    /// O que ele sabe desligar para poupar: espera, suspensão e desligado.
    pub sleeps: u8,
}

/// Três letras de cinco bits cada, e o que cada uma é.
pub fn maker(letters: &str) -> &'static str {
    const MAKERS: [(&str, &str); 38] = [
        ("ACR", "Acer"),
        ("ACT", "Targa"),
        ("AOC", "AOC"),
        ("APP", "Apple"),
        ("AUO", "AU Optronics"),
        ("BNQ", "BenQ"),
        ("CMO", "Chi Mei"),
        ("CPQ", "Compaq"),
        ("CTX", "CTX"),
        ("DEL", "Dell"),
        ("DPC", "Delta"),
        ("ENC", "EIZO"),
        ("EIZ", "EIZO"),
        ("EPI", "Envision"),
        ("FUS", "Fujitsu"),
        ("GSM", "LG"),
        ("GWY", "Gateway"),
        ("HEI", "Hyundai"),
        ("HIT", "Hitachi"),
        ("HSD", "HannStar"),
        ("HWP", "HP"),
        ("IBM", "IBM"),
        ("IVM", "Iiyama"),
        ("LEN", "Lenovo"),
        ("LPL", "LG Philips"),
        ("MAG", "MAG"),
        ("MEI", "Panasonic"),
        ("MEL", "Mitsubishi"),
        ("NEC", "NEC"),
        ("NOK", "Nokia"),
        ("PHL", "Philips"),
        ("PTS", "Proview"),
        ("SAM", "Samsung"),
        ("SHP", "Sharp"),
        ("SNY", "Sony"),
        ("TOS", "Toshiba"),
        ("TSB", "Toshiba"),
        ("VSC", "ViewSonic"),
    ];
    MAKERS.iter().find(|(id, _)| *id == letters).map_or("", |(_, name)| *name)
}

/// `None` se não é uma ficha, ou se ela não fecha a soma.
pub fn parse(d: &[u8]) -> Option<Edid> {
    let d = d.get(..128)?;
    if d[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] || d.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != 0 {
        return None;
    }
    let letters = u16::from_be_bytes([d[8], d[9]]);
    let mut out = Edid {
        maker: [10, 5, 0].iter().map(|shift| (b'@' + (letters >> shift & 31) as u8) as char).collect(),
        product: u16_at(d, 10),
        week: d[16],
        year: 1990 + d[17] as u16,
        version: format!("{}.{}", d[18], d[19]),
        digital: d[20] & 0x80 != 0,
        size: (d[21] as u32 * 10, d[22] as u32 * 10),
        gamma: if d[23] == 0xFF { 0 } else { d[23] as u32 + 100 },
        sleeps: d[24] >> 5,
        ..Default::default()
    };
    // Um lado só é a proporção, e não o tamanho.
    if out.size.0 == 0 || out.size.1 == 0 {
        out.size = (0, 0);
    }
    for block in d[54..126].chunks_exact(18) {
        let clock = u16_at(block, 0) as u64 * 10_000;
        let text = || block[5..].iter().take_while(|b| **b != b'\n' && **b != 0).map(|b| *b as char).collect::<String>().trim().to_string();
        if clock > 0 {
            if out.native.is_none() {
                let (wide, high) = (block[2] as u32 | (block[4] as u32 & 0xF0) << 4, block[5] as u32 | (block[7] as u32 & 0xF0) << 4);
                let all = (wide + (block[3] as u32 | (block[4] as u32 & 15) << 8)) as u64 * (high + (block[6] as u32 | (block[7] as u32 & 15) << 8)) as u64;
                out.native = (wide > 0 && high > 0 && all > 0).then(|| (wide, high, ((clock * 10 + all / 2) / all.max(1)) as u32));
                let exact = (block[12] as u32 | (block[14] as u32 & 0xF0) << 4, block[13] as u32 | (block[14] as u32 & 15) << 8);
                // Vale se bate com a de cima, em centímetros: há quem ponha a proporção.
                if out.size.0 > 0 && exact.0.abs_diff(out.size.0) <= 10 && exact.1.abs_diff(out.size.1) <= 10 {
                    out.size = exact;
                }
            }
            continue;
        }
        match block[3] {
            0xFC => out.name = text(),
            0xFF => out.serial = text(),
            0xFD if block[5] > 0 && block[6] >= block[5] => {
                out.vertical = Some((block[5] as u32, block[6] as u32));
                out.horizontal = (block[7] > 0 && block[8] >= block[7]).then(|| (block[7] as u32, block[8] as u32));
                out.clock = if block[9] == 0xFF { 0 } else { block[9] as u32 * 10 };
            }
            _ => {}
        }
    }
    if out.serial.is_empty() && !matches!(u32_at(d, 12), 0 | 0x0101_0101 | u32::MAX) {
        out.serial = u32_at(d, 12).to_string();
    }
    Some(out)
}

/// Os padrões de fábrica que ele aceita (três bytes de bits), dos mais simples aos maiores.
pub fn established(d: &[u8]) -> Vec<&'static str> {
    const MODES: [&str; 17] = [
        "720 × 400 @ 70", "720 × 400 @ 88", "640 × 480 @ 60", "640 × 480 @ 67", "640 × 480 @ 72", "640 × 480 @ 75", "800 × 600 @ 56", "800 × 600 @ 60",
        "800 × 600 @ 72", "800 × 600 @ 75", "832 × 624 @ 75", "1024 × 768 @ 43", "1024 × 768 @ 60", "1024 × 768 @ 70", "1024 × 768 @ 75", "1280 × 1024 @ 75", "1152 × 870 @ 75",
    ];
    let bits = (d.get(35).copied().unwrap_or(0) as u32) << 16 | (d.get(36).copied().unwrap_or(0) as u32) << 8 | d.get(37).copied().unwrap_or(0) as u32;
    MODES.into_iter().enumerate().filter(|(i, _)| bits >> (23 - i) & 1 != 0).map(|(_, name)| name).collect()
}

/// A diagonal, em décimos de polegada: a raiz da soma dos quadrados, com inteiros.
pub fn diagonal((width, height): (u32, u32)) -> u32 {
    // 25,4 mm por polegada; dez vezes o que se quer, para arredondar.
    let square = (width as u64 * width as u64 + height as u64 * height as u64) * 1_000_000 / 64_516;
    let mut root = 0u64;
    for bit in (0..24).rev() {
        let next = root | 1 << bit;
        if next * next <= square {
            root = next;
        }
    }
    ((root + 5) / 10) as u32
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use alloc::vec;

    pub fn page() -> Vec<u8> {
        let mut d = vec![0u8; 128];
        d[1..7].fill(0xFF);
        // "SAM" em cinco bits por letra: 19, 1, 13.
        d[8..10].copy_from_slice(&(19u16 << 10 | 1 << 5 | 13).to_be_bytes());
        (d[10], d[11], d[16], d[17], d[18], d[19]) = (0x34, 0x12, 12, 11, 1, 3);
        (d[20], d[21], d[22], d[23], d[24], d[35], d[36]) = (0x0E, 34, 27, 120, 0xE8, 0xA0, 0x08);
        // 1280 × 1024 a 60 Hz: 108 MHz, 1688 × 1066 com as margens.
        d[54..72].copy_from_slice(&[0x30, 0x2A, 0x00, 0x98, 0x51, 0x00, 0x2A, 0x40, 0x30, 0x70, 0x13, 0x00, 0x52, 0x0E, 0x11, 0, 0, 0]);
        d[72 + 3] = 0xFD;
        d[72 + 5..72 + 10].copy_from_slice(&[50, 160, 30, 81, 14]);
        d[90 + 3] = 0xFC;
        d[90 + 5..90 + 16].copy_from_slice(b"SyncMaster\n");
        d[108 + 3] = 0xFF;
        d[108 + 5..108 + 11].copy_from_slice(b"H4AB1\n");
        d[127] = 0u8.wrapping_sub(d.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)));
        d
    }

    #[test]
    fn ficha_de_um_monitor() {
        let mut d = page();
        let e = parse(&d).unwrap();
        assert_eq!((e.maker.as_str(), maker(&e.maker), e.name.as_str(), e.serial.as_str(), e.product), ("SAM", "Samsung", "SyncMaster", "H4AB1", 0x1234));
        assert_eq!((e.week, e.year, e.version.as_str(), e.digital, e.size, e.gamma, e.sleeps), (12, 2001, "1.3", false, (338, 270), 220, 7));
        assert_eq!((e.native, e.vertical, e.horizontal, e.clock), (Some((1280, 1024, 600)), Some((50, 160)), Some((30, 81)), 140));
        assert_eq!((diagonal(e.size), diagonal((0, 0))), (170, 0));
        assert_eq!(established(&d), ["720 × 400 @ 70", "640 × 480 @ 60", "1024 × 768 @ 60"]);
        d[20] ^= 1;
        assert!(parse(&d).is_none() && parse(&d[..100]).is_none() && parse(&[]).is_none());
    }
}
