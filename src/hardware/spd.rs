//! O chip SPD de cada pente de memória: o que o fabricante gravou nele (DDR3, DDR4
//! e DDR5) — quando foi feito, de quem são os chips, e os perfis JEDEC, XMP e EXPO.
//! Aqui só se interpretam os bytes; quem os pede é `kernel`, se a pessoa permitir.

/// Um conjunto de tempos que o pente promete.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    /// "JEDEC", "XMP 1", "EXPO 2"…
    pub name: String,
    /// Milhões de transferências por segundo.
    pub speed: u32,
    /// CL, tRCD, tRP, tRAS e tRC, em ciclos; 0 = não informado.
    pub cycles: [u32; 5],
    pub millivolts: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sheet {
    pub kind: &'static str,
    /// Semana e ano de fabricação.
    pub made: Option<(u32, u32)>,
    /// Quem montou o pente e quem fez os chips dele, pelo registro JEDEC.
    pub maker: String,
    pub chips: String,
    pub part: String,
    pub serial: String,
    /// Bits de cada chip, bancos e capacidade de cada um, em megabits.
    pub width: u32,
    pub megabits: u32,
    pub profiles: Vec<Profile>,
    /// Tem um termômetro próprio.
    pub thermometer: bool,
    /// Faltou parte do chip: a placa-mãe não deixa trocar de página.
    pub partial: bool,
}

fn word(d: &[u8], at: usize) -> u32 {
    d.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u32)
}

fn byte(d: &[u8], at: usize) -> u32 {
    d.get(at).copied().unwrap_or(0) as u32
}

/// Um acerto fino, com sinal.
fn fine(d: &[u8], at: usize) -> i64 {
    d.get(at).copied().unwrap_or(0) as i8 as i64
}

fn text(d: &[u8], from: usize, to: usize) -> String {
    let bytes = d.get(from..to).unwrap_or(&[]);
    bytes.iter().filter(|b| (0x20..0x7F).contains(*b)).map(|b| *b as char).collect::<String>().trim().to_string()
}

/// A soma que protege os dados: CRC-16 (0x1021).
fn crc(d: &[u8]) -> u16 {
    d.iter().fold(0u16, |sum, b| (0..8).fold(sum ^ (*b as u16) << 8, |s, _| if s & 0x8000 != 0 { s << 1 ^ 0x1021 } else { s << 1 }))
}

/// O tipo de memória que o chip declara, se este módulo sabe lê-lo.
pub fn kind(code: u8) -> Option<&'static str> {
    Some(match code {
        0x0B => "DDR3",
        0x0C | 0x0E => "DDR4",
        0x12 => "DDR5",
        _ => return None,
    })
}

/// O fabricante, pelos dois bytes do registro JEDEC (a página e o número, com
/// paridade); fora da tabela, o próprio número.
pub fn maker(page: u8, number: u8) -> String {
    if matches!((page, number), (0, 0) | (0xFF, 0xFF)) {
        return String::new();
    }
    let name = match (page & 0x7F, number & 0x7F) {
        (0, 0x2C) => "Micron",
        (0, 0x4E) => "Samsung",
        (0, 0x2D) => "SK hynix",
        (0, 0x01) => "AMD",
        (0, 0x15) => "NXP",
        (0, 0x40) => "ProMOS",
        (0, 0x41) => "Infineon",
        (1, 0x4F) => "Transcend",
        (1, 0x18) => "Kingston",
        (1, 0x7A) => "Apacer",
        (2, 0x1E) => "Corsair",
        (2, 0x7E) => "Elpida",
        (3, 0x0B) => "Nanya",
        (4, 0x43) => "Ramaxel",
        (4, 0x4B) => "ADATA",
        (4, 0x4D) => "G.Skill",
        (4, 0x6F) => "Team Group",
        (3, 0x25) => "Kingmax",
        (5, 0x02) => "Patriot",
        (5, 0x1B) => "Crucial",
        (5, 0x51) => "Qimonda",
        (10, 0x11) => "ChangXin (CXMT)",
        _ => return format!("JEDEC {:02X}{:02X}", page, number),
    };
    name.to_string()
}

/// Semana e ano, em algarismos decimais dentro do byte ("0x24" = 24).
fn made(d: &[u8], at: usize) -> Option<(u32, u32)> {
    let decimal = |raw: u32| (raw & 0xF < 10 && raw >> 4 < 10).then_some((raw >> 4) * 10 + (raw & 0xF));
    let (year, week) = (decimal(byte(d, at))?, decimal(byte(d, at + 1))?);
    ((1..=53).contains(&week) && year > 0).then_some((week, 2000 + year))
}

/// Junta um perfil a partir de tempos em picossegundos: o clock, e CL, tRCD, tRP, tRAS e tRC.
fn profile(name: &str, clock: i64, times: [i64; 5], millivolts: u32) -> Option<Profile> {
    if !(150..=3000).contains(&clock) || times[0] <= 0 {
        return None;
    }
    // Arredonda como as normas mandam: não vale um ciclo a mais a sobra de 2,5 % de um
    // ciclo (até o DDR4) ou de 0,3 % do tempo (DDR5).
    let cycles = times.map(|time| if time <= 0 { 0 } else { (if clock > 417 { (time * 1000 / clock + 974) / 1000 } else { (time * 997 / clock + 1000) / 1000 }) as u32 });
    // O clock vem em picossegundos inteiros: 937 ps é 2133, 625 é 3200.
    let exact = 2_000_000 / clock;
    const KNOWN: [i64; 42] = [
        800, 1066, 1333, 1600, 1866, 2133, 2400, 2666, 2800, 2933, 3000, 3200, 3333, 3466, 3600, 3733, 3800, 3866, 4000, 4133, 4266, 4400, 4600, 4800, 5000, 5200, 5400, 5600, 5800, 6000, 6200, 6400, 6600, 6800, 7000, 7200, 7600, 7800, 8000, 8200,
        8400, 8800,
    ];
    let speed = KNOWN.into_iter().min_by_key(|known| (known - exact).abs()).filter(|known| (known - exact).abs() * 200 <= exact).unwrap_or(exact);
    let sane = (3..=100).contains(&cycles[0]) && cycles[1..3].iter().all(|c| *c <= 120) && cycles[3..].iter().all(|c| *c <= 400);
    sane.then(|| Profile { name: name.to_string(), speed: speed as u32, cycles, millivolts })
}

/// Interpreta o chip inteiro, ou o começo dele. `None` se os bytes não conferem.
pub fn parse(d: &[u8]) -> Option<Sheet> {
    let kind = kind(*d.get(2)?)?;
    let sheet = match kind {
        "DDR3" => ddr3(d)?,
        "DDR4" => ddr4(d)?,
        _ => ddr5(d)?,
    };
    Some(Sheet { kind, ..sheet })
}

fn ddr3(d: &[u8]) -> Option<Sheet> {
    let covered = if byte(d, 0) & 0x80 != 0 { 117 } else { 126 };
    if d.len() < 176 || crc(&d[..covered]) as u32 != word(d, 126) {
        return None;
    }
    // A base de tempo é uma fração de nanossegundo: quase sempre 1/8.
    let unit = |dividend: usize| match (byte(d, dividend) as i64, byte(d, dividend + 1) as i64) {
        (n, m) if n > 0 && m > 0 => (n * 1000, m),
        _ => (125, 1),
    };
    let scaled = |value: u32, (n, m): (i64, i64)| value as i64 * n / m;
    let (base, small) = (unit(10), if byte(d, 9) & 0xF > 0 { (byte(d, 9) >> 4) as i64 * 1000 / (byte(d, 9) & 0xF) as i64 } else { 0 });
    // O acerto fino vem em milésimos do que a fração diz (1 ou 2,5 ps).
    let small = |at: usize| fine(d, at) * small / 1000;
    let time = |at: usize, correction: usize| scaled(byte(d, at), base) + small(correction);
    let high = byte(d, 21);
    let volts = if byte(d, 6) & 4 != 0 { 1250 } else if byte(d, 6) & 2 != 0 { 1350 } else { 1500 };
    let times = [time(16, 35), time(18, 36), time(20, 37), scaled((high & 0xF) << 8 | byte(d, 22), base), scaled((high >> 4) << 8 | byte(d, 23), base) + small(38)];
    let mut profiles: Vec<Profile> = profile("JEDEC", time(12, 34), times, volts).into_iter().collect();
    // XMP 1: dois perfis, cada um com a sua base de tempo.
    if d.len() >= 254 && d[176..178] == [0x0C, 0x4A] {
        for (index, start, base) in [(0, 185, unit(180)), (1, 220, unit(182))] {
            if byte(d, 178) >> index & 1 == 0 {
                continue;
            }
            let time = |at: usize| scaled(byte(d, start + at), base);
            let high = byte(d, start + 9);
            let times = [time(2), time(7), time(6), scaled((high & 0xF) << 8 | byte(d, start + 10), base), scaled((high >> 4) << 8 | byte(d, start + 11), base)];
            let raw = byte(d, start);
            let volts = (raw >> 5 & 3) * 1000 + (raw >> 1 & 0xF) * 100 + (raw & 1) * 50;
            profiles.extend(profile(&format!("XMP {}", index + 1), time(1), times, volts));
        }
    }
    Some(Sheet {
        made: made(d, 120),
        maker: maker(d[117], d[118]),
        chips: maker(d[148], d[149]),
        part: text(d, 128, 146),
        serial: d[122..126].iter().map(|b| format!("{b:02X}")).collect(),
        width: 4 << (byte(d, 7) & 7),
        megabits: 256 << (byte(d, 4) & 0xF),
        profiles,
        thermometer: byte(d, 32) & 0x80 != 0,
        ..Default::default()
    })
}

fn ddr4(d: &[u8]) -> Option<Sheet> {
    if d.len() < 128 || crc(&d[..126]) as u32 != word(d, 126) {
        return None;
    }
    let time = |at: usize, correction: usize| byte(d, at) as i64 * 125 + fine(d, correction);
    let high = byte(d, 27);
    let times = [time(24, 123), time(25, 122), time(26, 121), ((high & 0xF) << 8 | byte(d, 28)) as i64 * 125, ((high >> 4) << 8 | byte(d, 29)) as i64 * 125 + fine(d, 120)];
    let mut out = Sheet {
        width: 4 << (byte(d, 12) & 7),
        megabits: match byte(d, 4) & 0xF {
            code @ 0..=7 => 256 << code,
            8 => 12_288,
            9 => 24_576,
            _ => 0,
        },
        profiles: profile("JEDEC", time(18, 125), times, 1200).into_iter().collect(),
        thermometer: byte(d, 14) & 0x80 != 0,
        partial: d.len() < 512,
        ..Default::default()
    };
    if out.partial {
        return Some(out);
    }
    (out.made, out.maker, out.chips, out.part) = (made(d, 323), maker(d[320], d[321]), maker(d[350], d[351]), text(d, 329, 349));
    out.serial = d[325..329].iter().map(|b| format!("{b:02X}")).collect();
    if d[384..386] == [0x0C, 0x4A] {
        for (index, start) in [(0, 393), (1, 440)] {
            if byte(d, 386) >> index & 1 == 0 {
                continue;
            }
            let time = |at: usize, correction: usize| byte(d, start + at) as i64 * 125 + fine(d, start + correction);
            let high = byte(d, start + 11);
            let times = [time(8, 37), time(9, 36), time(10, 35), ((high & 0xF) << 8 | byte(d, start + 12)) as i64 * 125, ((high >> 4) << 8 | byte(d, start + 13)) as i64 * 125 + fine(d, start + 34)];
            let raw = byte(d, start);
            out.profiles.extend(profile(&format!("XMP {}", index + 1), time(3, 38), times, (raw >> 7) * 1000 + (raw & 0x7F) * 10));
        }
    }
    Some(out)
}

fn ddr5(d: &[u8]) -> Option<Sheet> {
    // A soma cobre 510 bytes: só com o chip inteiro se confere.
    if d.len() < 128 || (d.len() >= 512 && crc(&d[..510]) as u32 != word(d, 510)) {
        return None;
    }
    let at = |start: usize| [0, 2, 4, 6, 8].map(|step| word(d, start + step) as i64);
    let mut out = Sheet {
        width: 4 << (byte(d, 6) >> 5),
        megabits: [0, 4096, 8192, 12_288, 16_384, 24_576, 32_768, 49_152, 65_536].get(byte(d, 4) as usize & 0x1F).copied().unwrap_or(0),
        profiles: profile("JEDEC", word(d, 20) as i64, at(30), 1100).into_iter().collect(),
        thermometer: true,
        partial: d.len() < 1024,
        ..Default::default()
    };
    if out.partial {
        return Some(out);
    }
    (out.made, out.maker, out.chips, out.part) = (made(d, 515), maker(d[512], d[513]), maker(d[552], d[553]), text(d, 521, 551));
    out.serial = d[517..521].iter().map(|b| format!("{b:02X}")).collect();
    let volts = |raw: u32| (raw >> 5) * 1000 + (raw & 0x1F) * 50;
    if d[640..642] == [0x0C, 0x4A] {
        for index in 0..3 {
            let start = 704 + index * 64;
            if byte(d, 643) >> index & 1 == 1 {
                out.profiles.extend(profile(&format!("XMP {}", index + 1), word(d, start + 5) as i64, at(start + 13), volts(byte(d, start + 1))));
            }
        }
    }
    if &d[832..836] == b"EXPO" {
        for index in 0..2 {
            let start = 842 + index * 40;
            // Um perfil que não existe está em branco, e não passa na conferência.
            out.profiles.extend(profile(&format!("EXPO {}", index + 1), word(d, start + 4) as i64, at(start + 6), volts(byte(d, start))));
        }
    }
    Some(out)
}

/// A temperatura do termômetro de um pente DDR3 ou DDR4 (registrador 5) e a do
/// DDR5 (49 e 50), em graus.
pub fn celsius(raw: u16, ddr5: bool) -> Option<f32> {
    let value = if ddr5 { ((raw << 3) as i16 >> 5) as f32 * 0.25 } else { ((raw << 3) as i16 >> 3) as f32 * 0.0625 };
    (-20.0..=125.0).contains(&value).then_some(value).filter(|value| *value != 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(mut d: Vec<u8>, covered: usize, at: usize) -> Vec<u8> {
        let sum = crc(&d[..covered]).to_le_bytes();
        d[at..at + 2].copy_from_slice(&sum);
        d
    }

    fn fill(d: &mut [u8], fields: &[(usize, &[u8])]) {
        for (at, bytes) in fields {
            d[*at..at + bytes.len()].copy_from_slice(bytes);
        }
    }

    #[test]
    fn pente_ddr4_com_xmp() {
        let mut d = vec![0u8; 512];
        // JEDEC DDR4-3200 CL22: 0,625 ns, 13,75 ns; XMP 3600 CL18 a 1,35 V.
        fill(&mut d, &[(2, &[0x0C, 2, 0x85]), (12, &[1]), (14, &[0x80]), (18, &[5]), (24, &[110, 110, 110, 0x11, 0, 0x6E])]);
        fill(&mut d, &[(320, &[0x04, 0xCD]), (323, &[0x24, 0x17]), (325, &[1, 2, 0xAB, 0xCD]), (329, b"F4-3600C18-16GVK    "), (350, &[0x80, 0xCE])]);
        fill(&mut d, &[(384, &[0x0C, 0x4A, 1, 0x20]), (393, &[0xA3]), (396, &[5]), (401, &[80, 98, 98, 0x01, 48, 0xE0])]);
        d[431] = -69i8 as u8;
        let d = sealed(d, 126, 126);
        let s = parse(&d).unwrap();
        assert_eq!((s.kind, s.made, s.maker.as_str(), s.chips.as_str(), s.part.as_str(), s.serial.as_str()), ("DDR4", Some((17, 2024)), "G.Skill", "Samsung", "F4-3600C18-16GVK", "0102ABCD"));
        assert_eq!((s.width, s.megabits, s.thermometer, s.partial), (8, 8192, true, false));
        assert_eq!(s.profiles[0], Profile { name: "JEDEC".into(), speed: 3200, cycles: [22, 22, 22, 52, 74], millivolts: 1200 });
        assert_eq!((s.profiles[1].name.as_str(), s.profiles[1].speed, s.profiles[1].millivolts, s.profiles[1].cycles[0]), ("XMP 1", 3600, 1350, 18));
        // Só a primeira página, e bytes trocados.
        assert!(parse(&d[..256]).unwrap().partial);
        let mut wrong = d.clone();
        wrong[20] ^= 1;
        assert!(parse(&wrong).is_none());
        for end in 0..d.len() {
            let _ = parse(&d[..end]);
        }
    }

    #[test]
    fn pente_ddr5_com_expo() {
        let mut d = vec![0u8; 1024];
        let times = |list: [u16; 5]| list.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        // JEDEC 4800 CL40 (416 ps); EXPO e XMP 6000 CL30 (333 ps) a 1,35 V.
        fill(&mut d, &[(2, &[0x12, 2, 4]), (6, &[0x20]), (20, &416u16.to_le_bytes()), (30, &times([16640, 16640, 16640, 32000, 48640]))]);
        fill(&mut d, &[(512, &[0x80, 0xAD]), (515, &[0x26, 0x05]), (517, &[9, 8, 7, 6]), (521, b"HMCG78"), (552, &[0x80, 0xAD])]);
        let fast = times([10000, 12000, 12000, 25200, 37200]);
        fill(&mut d, &[(640, &[0x0C, 0x4A, 0x30, 1]), (704, &[0x30, 0x27]), (709, &333u16.to_le_bytes()), (717, &fast)]);
        fill(&mut d, &[(832, b"EXPO"), (837, &[1]), (842, &[0x27, 0x27, 0x30]), (846, &333u16.to_le_bytes()), (848, &fast)]);
        let d = sealed(d, 510, 510);
        let s = parse(&d).unwrap();
        assert_eq!((s.kind, s.maker.as_str(), s.made, s.megabits, s.width), ("DDR5", "SK hynix", Some((5, 2026)), 16_384, 8));
        assert_eq!((s.profiles[0].speed, s.profiles[0].cycles[0]), (4800, 40));
        for (profile, name) in s.profiles[1..].iter().zip(["XMP 1", "EXPO 1"]) {
            assert_eq!((profile.name.as_str(), profile.speed, profile.millivolts, profile.cycles), (name, 6000, 1350, [30, 36, 36, 76, 112]));
        }
        // Com a página presa na primeira ainda há os tempos.
        let first = parse(&d[..128]).unwrap();
        assert!(first.partial && first.profiles.len() == 1 && first.made.is_none());
    }

    #[test]
    fn pente_ddr3_com_xmp() {
        let mut d = vec![0u8; 256];
        // 1600 CL11 (1,25 ns e 13,75 ns); XMP 2133 CL9 a 1,65 V na base de 1/16 ns.
        fill(&mut d, &[(2, &[0x0B, 2, 0x04]), (7, &[1]), (9, &[0x11, 1, 8, 10]), (16, &[110, 0, 110, 0, 110, 0x11, 0x18, 0x81]), (117, &[0x01, 0x98, 0, 0x14, 0x33, 1, 2, 3, 4])]);
        fill(&mut d, &[(128, b"KHX2133C11D3/8G"), (176, &[0x0C, 0x4A, 1, 0x13, 1, 16]), (185, &[0x2D, 15, 135, 0, 0, 0, 165, 165, 0, 0x11, 0x95, 0x95])]);
        let d = sealed(d, 126, 126);
        let s = parse(&d).unwrap();
        assert_eq!((s.maker.as_str(), s.made, s.part.as_str(), s.megabits), ("Kingston", Some((33, 2014)), "KHX2133C11D3/8G", 4096));
        assert_eq!(s.profiles[0], Profile { name: "JEDEC".into(), speed: 1600, cycles: [11, 11, 11, 28, 39], millivolts: 1500 });
        assert_eq!((s.profiles[1].name.as_str(), s.profiles[1].millivolts, s.profiles[1].speed, s.profiles[1].cycles), ("XMP 1", 1650, 2133, [9, 11, 11, 27, 27]));
    }

    #[test]
    fn termometros() {
        assert_eq!((celsius(0xC2C8, false), celsius(0x02A0, true)), (Some(44.5), Some(42.0)));
        assert_eq!((celsius(0x1FF0, false), celsius(0, true), celsius(0x0FFC, true)), (Some(-1.0), None, None));
        assert_eq!((maker(0x80, 0xCE), maker(1, 0x98), maker(0x8A, 0x91), maker(0x30, 0x55), maker(0, 0)), ("Samsung".into(), "Kingston".into(), "ChangXin (CXMT)".into(), "JEDEC 3055".into(), String::new()));
    }
}
