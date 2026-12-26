//! O chip SPD de cada pente de memória: o que o fabricante gravou nele (do DDR ao
//! DDR5) — quando foi feito, de quem são os chips, e os perfis JEDEC, XMP e EXPO.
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
    /// O CL tem mais meio ciclo: só no primeiro DDR.
    pub half: bool,
    /// As tensões dos dados (VDDQ) e de abrir as linhas (VPP), nos perfis que as pedem.
    pub others: [u32; 2],
}

impl Profile {
    /// O CL como se escreve: "2,5" ou "16".
    pub fn cl(&self) -> String {
        if self.half { format!("{},5", self.cycles[0]) } else { self.cycles[0].to_string() }
    }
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
    /// O que ele promete em cada velocidade menor que a maior: a tabela da norma.
    pub steps: Vec<Profile>,
    /// Os CL que os chips aceitam.
    pub latencies: Vec<u32>,
    /// O ciclo mais curto, em picossegundos.
    pub cycle: u32,
    /// Os outros tempos mínimos: o nome e os picossegundos.
    pub times: Vec<(&'static str, u32)>,
    /// A versão da norma que o chip segue: 0x11 = 1.1.
    pub revision: u8,
    /// O formato do pente (DDR5): o nome e o que ele tem de diferente.
    pub shape: Option<(&'static str, &'static str)>,
    /// Milímetros de altura.
    pub height: u32,
    /// O número que o fabricante dá à fábrica dele.
    pub plant: Option<u8>,
    /// A revisão dos chips de memória.
    pub stepping: Option<u8>,
    /// Os outros chips do pente (DDR5): o papel, o fabricante e o modelo.
    pub helpers: Vec<(&'static str, String, String)>,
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
        0x07 => "DDR",
        0x08 => "DDR2",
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
        (0, 0x17) => "Texas Instruments",
        (0, 0x29) => "Microchip",
        (0, 0x33) | (4, 0x23) => "Renesas",
        (0, 0x4D) => "ABLIC",
        (1, 0x14) => "SMART Modular",
        (1, 0x32) => "Mushkin",
        (1, 0x3A) => "PNY",
        (1, 0x40) => "Viking",
        (1, 0x4E) => "Unigen",
        (2, 0x35) => "SpecTek",
        (3, 0x03) => "Buffalo",
        (3, 0x13) => "GeIL",
        (4, 0x30) => "OCZ",
        (5, 0x77) => "Avant",
        (6, 0x1D) => "Rambus",
        (6, 0x32) => "Montage",
        (6, 0x34) => "Super Talent",
        (6, 0x53) => "Silicon Power",
        (6, 0x5E) | (10, 0x76) => "Lexar",
        (6, 0x6B) => "TwinMOS",
        (6, 0x6D) => "V-Color",
        (6, 0x71) => "Innodisk",
        (7, 0x5D) => "Wilk (Goodram)",
        (8, 0x18) | (16, 0x0F) => "Essencore (Klevv)",
        (8, 0x71) => "Asgard",
        (9, 0x4D) | (10, 0x56) => "Longsys",
        (9, 0x77) => "Netac",
        (10, 0x0C) => "Richtek",
        (10, 0x31) | (12, 0x2B) => "Biwin",
        (11, 0x10) => "Anpec",
        (11, 0x12) => "Kingbank",
        (11, 0x2A) => "Monolithic Power",
        (13, 0x05) => "GMT",
        (14, 0x52) => "Silicon Mitus",
        (15, 0x14) => "Zilia",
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
    // Do DDR-200 (10 ns) em diante.
    if !(150..=10_000).contains(&clock) || times[0] <= 0 {
        return None;
    }
    // Arredonda como as normas mandam: não vale um ciclo a mais a sobra de 2,5 % de um
    // ciclo (até o DDR4) ou de 0,3 % do tempo (DDR5).
    let cycles = times.map(|time| if time <= 0 { 0 } else { (if clock > 417 { (time * 1000 / clock + 974) / 1000 } else { (time * 997 / clock + 1000) / 1000 }) as u32 });
    // O clock vem em picossegundos inteiros: 937 ps é 2133, 625 é 3200.
    let exact = 2_000_000 / clock;
    const KNOWN: [i64; 48] = [
        200, 266, 333, 400, 533, 667, 800, 1066, 1333, 1600, 1866, 2133, 2400, 2666, 2800, 2933, 3000, 3200, 3333, 3466, 3600, 3733, 3800, 3866, 4000, 4133, 4266, 4400, 4600, 4800, 5000, 5200, 5400, 5600, 5800, 6000, 6200, 6400, 6600, 6800, 7000, 7200, 7600, 7800, 8000, 8200,
        8400, 8800,
    ];
    let speed = KNOWN.into_iter().min_by_key(|known| (known - exact).abs()).filter(|known| (known - exact).abs() * 200 <= exact).unwrap_or(exact);
    let sane = (3..=100).contains(&cycles[0]) && cycles[1..3].iter().all(|c| *c <= 120) && cycles[3..].iter().all(|c| *c <= 400);
    sane.then(|| Profile { name: name.to_string(), speed: speed as u32, cycles, millivolts, ..Default::default() })
}

/// Os números cujos bits estão ligados, a partir de `first` e de `step` em `step`.
fn set_bits(mask: u64, first: u32, step: u32) -> Vec<u32> {
    (0..40).filter(|bit| mask >> bit & 1 == 1).map(|bit| first + bit * step).collect()
}

/// O CL sobe até um que os chips aceitem; no DDR5, onde só há pares, até o próximo par.
fn accepted(profile: &mut Profile, latencies: &[u32], even: bool) {
    let needed = profile.cycles[0];
    profile.cycles[0] = latencies.iter().copied().find(|cl| *cl >= needed).unwrap_or(if even { needed.next_multiple_of(2) } else { needed });
}

/// A tabela da norma: em cada velocidade que o pente alcança, os ciclos dos mesmos tempos.
fn steps(speeds: &[u32], fastest: i64, times: [i64; 5], latencies: &[u32], millivolts: u32) -> Vec<Profile> {
    let mut out: Vec<Profile> = Vec::new();
    for speed in speeds {
        let clock = 2_000_000 / *speed as i64;
        // O ciclo mais curto pode vir arredondado um pouco para cima.
        if clock + 5 < fastest {
            break;
        }
        let Some(mut step) = profile("JEDEC", clock, times, millivolts) else { continue };
        accepted(&mut step, latencies, false);
        // Um CL maior que todos os aceitos não serve nesta velocidade.
        if latencies.contains(&step.cycles[0]) {
            out.push(step);
        }
    }
    out
}

/// Os tempos preenchidos, em picossegundos.
fn filled(list: &[(&'static str, i64)]) -> Vec<(&'static str, u32)> {
    list.iter().filter(|(_, time)| (1..2_000_000).contains(time)).map(|(name, time)| (*name, *time as u32)).collect()
}

/// A altura vem em milímetros acima de 15; zero é o não preenchido.
fn height(raw: u32) -> u32 {
    if raw & 0x1F == 0 { 0 } else { 15 + (raw & 0x1F) }
}

fn stated(raw: u8) -> Option<u8> {
    (!matches!(raw, 0 | 0xFF)).then_some(raw)
}

/// Os dois primeiros DDR: tempos em nanossegundos e frações, e uma soma simples.
fn ddr1_2(d: &[u8], second: bool) -> Option<Sheet> {
    if d.len() < 128 || d[..63].iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != d[63] {
        return None;
    }
    let cycle = |at: usize| {
        let (whole, tenth) = (byte(d, at) as i64 >> 4, byte(d, at) as i64 & 0xF);
        whole * 1000 + match tenth {
            0xA => 250,
            0xB => 333,
            0xC => 667,
            0xD => 750,
            tenth => tenth * 100,
        }
    };
    let quarters = |at: usize| byte(d, at) as i64 * 250;
    let part = |code: u32| [0, 250, 333, 500, 667, 750, 0, 0][code as usize & 7];
    let (mut rc, mut rfc) = (byte(d, 41) as i64 * 1000, byte(d, 42) as i64 * 1000);
    if second {
        let more = byte(d, 40);
        rc += part(more >> 4);
        rfc += part(more >> 1) + (more as i64 & 1) * 256_000;
    }
    let mask = byte(d, 18) as u64;
    let volts = if second { 1800 } else { 2500 };
    // O maior CL vem com o ciclo mais curto; os dois abaixo dele têm cada um o seu.
    let highest = (0..8).rev().find(|bit| mask >> bit & 1 == 1)?;
    let mut profiles = Vec::new();
    for (below, at) in [(0, 9), (1, 23), (2, 25)] {
        // No DDR os bits andam de meio em meio ciclo, a partir de 1; no DDR2, de um em um.
        let Some(bit) = i32::checked_sub(highest, below).filter(|bit| *bit >= 0 && mask >> bit & 1 == 1) else { continue };
        let clock = cycle(at);
        if clock == 0 {
            continue;
        }
        let Some(mut found) = profile("JEDEC", clock, [clock * 3, quarters(29), quarters(27), byte(d, 30) as i64 * 1000, rc], volts) else { continue };
        (found.cycles[0], found.half) = if second { (bit as u32, false) } else { (1 + bit as u32 / 2, bit & 1 == 1) };
        profiles.push(found);
    }
    // O número JEDEC: tantos 7F quantas páginas houver antes dele.
    let page = d[64..71].iter().take_while(|b| **b == 0x7F).count();
    let steps = if profiles.len() > 1 { profiles.split_off(1) } else { Vec::new() };
    let mut times = vec![("tRFC", rfc), ("tRRD", quarters(28))];
    if second {
        times.extend([("tWR", quarters(36)), ("tWTR", quarters(37)), ("tRTP", quarters(38))]);
    }
    let (rows, columns) = (byte(d, 3) & if second { 0x1F } else { 0xF }, byte(d, 4) & 0xF);
    let width = byte(d, 13) & 0x7F;
    Some(Sheet {
        made: made(d, 93),
        maker: maker(page as u8, d[64 + page]),
        part: text(d, 73, 91),
        serial: d[95..99].iter().map(|b| format!("{b:02X}")).collect(),
        width,
        megabits: if (8..=16).contains(&rows) && (8..=13).contains(&columns) { ((1u64 << (rows + columns)) * byte(d, 17) as u64 * width as u64 >> 20) as u32 } else { 0 },
        latencies: if second { set_bits(mask, 0, 1) } else { Vec::new() },
        cycle: cycle(9) as u32,
        times: filled(&times),
        revision: d[62],
        plant: stated(d[72]),
        profiles,
        steps,
        ..Default::default()
    })
}


/// Interpreta o chip inteiro, ou o começo dele. `None` se os bytes não conferem.
pub fn parse(d: &[u8]) -> Option<Sheet> {
    let kind = kind(*d.get(2)?)?;
    let sheet = match kind {
        "DDR" => ddr1_2(d, false)?,
        "DDR2" => ddr1_2(d, true)?,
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
    let latencies = set_bits(word(d, 14) as u64 & 0x7FFF, 4, 1);
    let mut profiles: Vec<Profile> = profile("JEDEC", time(12, 34), times, volts).into_iter().collect();
    profiles.iter_mut().for_each(|p| accepted(p, &latencies, false));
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
        steps: steps(&[800, 1066, 1333, 1600, 1866, 2133], time(12, 34), times, &latencies, volts),
        latencies,
        cycle: time(12, 34).max(0) as u32,
        times: filled(&[
            ("tRFC", scaled(word(d, 24), base)),
            ("tFAW", scaled((byte(d, 28) & 0xF) << 8 | byte(d, 29), base)),
            ("tRRD", scaled(byte(d, 19), base)),
            ("tWR", scaled(byte(d, 17), base)),
            ("tWTR", scaled(byte(d, 26), base)),
            ("tRTP", scaled(byte(d, 27), base)),
        ]),
        revision: d[1],
        height: height(byte(d, 60)),
        plant: stated(d[119]),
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
    let long = |high: u32, low: usize| (high << 8 | byte(d, low)) as i64 * 125;
    // O último bit diz de qual CL a conta parte.
    let mask = word(d, 20) as u64 | (word(d, 22) as u64) << 16;
    let latencies = set_bits(mask & 0x3FFF_FFFF, if mask >> 31 & 1 == 1 { 23 } else { 7 }, 1);
    let mut profiles: Vec<Profile> = profile("JEDEC", time(18, 125), times, 1200).into_iter().collect();
    profiles.iter_mut().for_each(|p| accepted(p, &latencies, false));
    let mut out = Sheet {
        steps: steps(&[1600, 1866, 2133, 2400, 2666, 2933, 3200], time(18, 125), times, &latencies, 1200),
        latencies,
        cycle: time(18, 125).max(0) as u32,
        times: filled(&[
            ("tRFC", word(d, 30) as i64 * 125),
            ("tRFC2", word(d, 32) as i64 * 125),
            ("tRFC4", word(d, 34) as i64 * 125),
            ("tFAW", long(byte(d, 36) & 0xF, 37)),
            ("tRRD_S", time(38, 119)),
            ("tRRD_L", time(39, 118)),
            ("tWR", long(byte(d, 41) & 0xF, 42)),
            ("tWTR_S", long(byte(d, 43) & 0xF, 44)),
            ("tWTR_L", long(byte(d, 43) >> 4, 45)),
        ]),
        revision: d[1],
        height: height(byte(d, 128)),
        width: 4 << (byte(d, 12) & 7),
        megabits: match byte(d, 4) & 0xF {
            code @ 0..=7 => 256 << code,
            8 => 12_288,
            9 => 24_576,
            _ => 0,
        },
        profiles,
        thermometer: byte(d, 14) & 0x80 != 0,
        partial: d.len() < 512,
        ..Default::default()
    };
    if out.partial {
        return Some(out);
    }
    (out.made, out.maker, out.chips, out.part) = (made(d, 323), maker(d[320], d[321]), maker(d[350], d[351]), text(d, 329, 349));
    (out.plant, out.stepping) = (stated(d[322]), stated(d[352]));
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
    let long = |at: usize, unit: i64| word(d, at) as i64 * unit;
    let latencies = set_bits((0..5).fold(0u64, |mask, i| mask | (byte(d, 24 + i) as u64) << (8 * i)), 20, 2);
    let mut profiles: Vec<Profile> = profile("JEDEC", word(d, 20) as i64, at(30), 1100).into_iter().collect();
    profiles.iter_mut().for_each(|p| accepted(p, &latencies, true));
    let mut out = Sheet {
        steps: steps(&[3200, 3600, 4000, 4400, 4800, 5200, 5600, 6000, 6400, 6800, 7200, 7600, 8000, 8400, 8800], word(d, 20) as i64, at(30), &latencies, 1100),
        latencies,
        cycle: word(d, 20),
        // Os das renovações vêm em nanossegundos; os outros, em picossegundos.
        times: filled(&[
            ("tRFC", long(42, 1000)),
            ("tRFC2", long(44, 1000)),
            ("tRFCsb", long(46, 1000)),
            ("tFAW", long(82, 1)),
            ("tRRD_L", long(70, 1)),
            ("tWR", long(40, 1)),
            ("tRTP", long(91, 1)),
        ]),
        revision: d[1],
        shape: shape(d[3]),
        height: height(byte(d, 230)),
        width: 4 << (byte(d, 6) >> 5),
        megabits: [0, 4096, 8192, 12_288, 16_384, 24_576, 32_768, 49_152, 65_536].get(byte(d, 4) as usize & 0x1F).copied().unwrap_or(0),
        profiles,
        thermometer: true,
        partial: d.len() < 1024,
        ..Default::default()
    };
    if out.partial {
        return Some(out);
    }
    (out.made, out.maker, out.chips, out.part) = (made(d, 515), maker(d[512], d[513]), maker(d[552], d[553]), text(d, 521, 551));
    (out.plant, out.stepping) = (stated(d[514]), stated(d[554]));
    const POWER: [&str; 7] = ["PMIC5000", "PMIC5010", "PMIC5100", "PMIC5020", "PMIC5120", "PMIC5200", "PMIC5030"];
    const HUB: [&str; 2] = ["SPD5118", "ESPD5216"];
    const HEAT: [&str; 4] = ["TS5111", "TS5110", "TS5211", "TS5210"];
    for (role, start, names) in [
        ("Chip SPD", 194, &HUB[..]),
        ("Controlador de energia (PMIC)", 198, &POWER[..]),
        ("Segundo controlador de energia (PMIC)", 202, &POWER[..]),
        ("Terceiro controlador de energia (PMIC)", 206, &POWER[..]),
        ("Termômetros", 210, &HEAT[..]),
    ] {
        let (about, revision) = (byte(d, start + 2), byte(d, start + 3));
        let maker = maker(d[start], d[start + 1]);
        // Só o que o chip diz estar no pente.
        if about & 0x80 != 0 && !maker.is_empty() {
            let model = names.get(about as usize & 0xF).copied().unwrap_or("");
            out.helpers.push((role, maker, if model.is_empty() { String::new() } else { format!("{model} {:X}.{:X}", revision >> 4, revision & 0xF) }));
        }
    }
    out.serial = d[517..521].iter().map(|b| format!("{b:02X}")).collect();
    let volts = |raw: u32| (raw >> 5) * 1000 + (raw & 0x1F) * 50;
    if d[640..642] == [0x0C, 0x4A] {
        for index in 0..3 {
            let start = 704 + index * 64;
            if byte(d, 643) >> index & 1 == 1 {
                let found = profile(&format!("XMP {}", index + 1), word(d, start + 5) as i64, at(start + 13), volts(byte(d, start + 1)));
                out.profiles.extend(found.map(|p| Profile { others: [volts(byte(d, start + 2)), volts(byte(d, start))], ..p }));
            }
        }
    }
    if &d[832..836] == b"EXPO" {
        for index in 0..2 {
            let start = 842 + index * 40;
            // Um perfil que não existe está em branco, e não passa na conferência.
            let found = profile(&format!("EXPO {}", index + 1), word(d, start + 4) as i64, at(start + 6), volts(byte(d, start)));
            out.profiles.extend(found.map(|p| Profile { others: [volts(byte(d, start + 1)), volts(byte(d, start + 2))], ..p }));
        }
    }
    for profile in out.profiles.iter_mut().skip(1) {
        accepted(profile, &[], true);
    }
    Some(out)
}

/// O formato de um pente DDR5, pela metade de baixo do byte 3; fora da lista, não aparece.
fn shape(code: u8) -> Option<(&'static str, &'static str)> {
    Some(match code & 0xF {
        1 => ("RDIMM", "de servidor, com um chip que repete os comandos"),
        2 => ("UDIMM", "de computador de mesa"),
        3 => ("SODIMM", "de notebook"),
        5 => ("CUDIMM", "de computador de mesa, com um chip que refaz o clock"),
        6 => ("CSODIMM", "de notebook, com um chip que refaz o clock"),
        7 => ("MRDIMM", "de servidor, com dois conjuntos de chips trabalhando ao mesmo tempo"),
        8 => ("CAMM2", "deitado sobre a placa-mãe"),
        _ => return None,
    })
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
        // CL de 10 a 22 menos o 12 e o 14; tRFC de 350 ns; 31 mm; o resto dos chips sem revisão.
        fill(&mut d, &[(1, &[0x12]), (20, &(0xFFF8u32 & !(1 << 5 | 1 << 7)).to_le_bytes()), (30, &2800u16.to_le_bytes()), (37, &[168, 20, 40]), (42, &[120]), (118, &[-100i8 as u8]), (128, &[16]), (322, &[3]), (352, &[0xFF])]);
        let d = sealed(d, 126, 126);
        let s = parse(&d).unwrap();
        assert_eq!((s.kind, s.made, s.maker.as_str(), s.chips.as_str(), s.part.as_str(), s.serial.as_str()), ("DDR4", Some((17, 2024)), "G.Skill", "Samsung", "F4-3600C18-16GVK", "0102ABCD"));
        assert_eq!((s.width, s.megabits, s.thermometer, s.partial), (8, 8192, true, false));
        assert_eq!(s.profiles[0], Profile { name: "JEDEC".into(), speed: 3200, cycles: [22, 22, 22, 52, 74], millivolts: 1200, ..Default::default() });
        assert_eq!((s.profiles[1].name.as_str(), s.profiles[1].speed, s.profiles[1].millivolts, s.profiles[1].cycles[0]), ("XMP 1", 3600, 1350, 18));
        // De 2400 a 3200, cada velocidade com o menor CL aceito que serve; e os outros tempos.
        assert_eq!(s.steps.iter().map(|p| (p.speed, p.cycles[0])).collect::<Vec<_>>(), [(1600, 11), (1866, 13), (2133, 15), (2400, 17), (2666, 19), (2933, 21), (3200, 22)]);
        assert_eq!((s.cycle, s.height, s.revision, s.plant, s.stepping), (625, 31, 0x12, Some(3), None));
        assert_eq!(s.times, [("tRFC", 350_000), ("tFAW", 21_000), ("tRRD_S", 2500), ("tRRD_L", 4900), ("tWR", 15_000)]);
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
        // CL 28, 32, 36 e 40; o chip SPD e o de energia.
        fill(&mut d, &[(24, &[0x50, 0x05]), (42, &295u16.to_le_bytes()), (194, &[0x86, 0x32, 0x80, 0x11, 0x8A, 0x8C, 0x82, 0x20])]);
        fill(&mut d, &[(512, &[0x80, 0xAD]), (515, &[0x26, 0x05]), (517, &[9, 8, 7, 6]), (521, b"HMCG78"), (552, &[0x80, 0xAD])]);
        let fast = times([10000, 12000, 12000, 25200, 37200]);
        fill(&mut d, &[(640, &[0x0C, 0x4A, 0x30, 1]), (704, &[0x30, 0x27, 0x27]), (709, &333u16.to_le_bytes()), (717, &fast)]);
        fill(&mut d, &[(832, b"EXPO"), (837, &[1]), (842, &[0x27, 0x27, 0x30]), (846, &333u16.to_le_bytes()), (848, &fast)]);
        let d = sealed(d, 510, 510);
        let s = parse(&d).unwrap();
        assert_eq!((s.kind, s.maker.as_str(), s.made, s.megabits, s.width), ("DDR5", "SK hynix", Some((5, 2026)), 16_384, 8));
        assert_eq!((s.profiles[0].speed, s.profiles[0].cycles[0]), (4800, 40));
        assert_eq!((s.shape.map(|(name, _)| name), shape(0x95).map(|(name, _)| name), shape(0), shape(9)), (Some("UDIMM"), Some("CUDIMM"), None, None));
        for (profile, name) in s.profiles[1..].iter().zip(["XMP 1", "EXPO 1"]) {
            assert_eq!((profile.name.as_str(), profile.speed, profile.millivolts, profile.cycles), (name, 6000, 1350, [30, 36, 36, 76, 112]));
        }
        // Com a página presa na primeira ainda há os tempos.
        assert_eq!((s.latencies.as_slice(), s.steps.iter().map(|p| (p.speed, p.cycles[0])).collect::<Vec<_>>()), (&[28, 32, 36, 40][..], vec![(3200, 28), (3600, 32), (4000, 36), (4400, 40), (4800, 40)]));
        assert_eq!(s.helpers, [("Chip SPD", "Montage".into(), "SPD5118 1.1".into()), ("Controlador de energia (PMIC)", "Richtek".into(), "PMIC5100 2.0".to_string())]);
        assert_eq!((s.profiles[1].others, s.profiles[2].others, s.times[0]), ([1350, 1800], [1350, 1800], ("tRFC", 295_000)));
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
        assert_eq!(s.profiles[0], Profile { name: "JEDEC".into(), speed: 1600, cycles: [11, 11, 11, 28, 39], millivolts: 1500, ..Default::default() });
        assert_eq!((s.profiles[1].name.as_str(), s.profiles[1].millivolts, s.profiles[1].speed, s.profiles[1].cycles), ("XMP 1", 1650, 2133, [9, 11, 11, 27, 27]));
    }

    #[test]
    fn pentes_dos_primeiros_ddr() {
        let seal = |d: &mut Vec<u8>| d[63] = d[..63].iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
        // DDR2-800 CL5 (CL 3, 4 e 5), chips de 1 gigabit e 8 bits.
        let mut d = vec![0u8; 256];
        fill(&mut d, &[(2, &[8, 14, 10]), (9, &[0x25]), (13, &[8]), (17, &[8, 0x38]), (23, &[0x3D]), (25, &[0x50]), (27, &[50, 30, 50, 45]), (36, &[60, 30, 30, 0, 6, 57, 127]), (62, &[0x12])]);
        fill(&mut d, &[(64, &[0x7F, 0x7F, 0x9E]), (72, &[2]), (73, b"CM2X2048-6400C5   "), (93, &[0x08, 0x22]), (95, &[1, 2, 3, 4])]);
        seal(&mut d);
        let s = parse(&d).unwrap();
        assert_eq!((s.kind, s.maker.as_str(), s.made, s.megabits, s.width, s.part.as_str()), ("DDR2", "Corsair", Some((22, 2008)), 1024, 8, "CM2X2048-6400C5"));
        assert_eq!((s.profiles[0].speed, s.profiles[0].cycles, s.latencies.as_slice()), (800, [5, 5, 5, 18, 23], &[3, 4, 5][..]));
        assert_eq!(s.steps.iter().map(|p| (p.speed, p.cl())).collect::<Vec<_>>(), [(533, "4".to_string()), (400, "3".to_string())]);
        assert_eq!(s.times[0], ("tRFC", 127_500));
        // DDR-400 CL3, com 2,5 e 2.
        let mut d = vec![0u8; 256];
        fill(&mut d, &[(2, &[7, 13, 10]), (9, &[0x50]), (13, &[8]), (17, &[4, 0x1C]), (23, &[0x60]), (25, &[0x75]), (27, &[60, 40, 60, 40]), (41, &[55, 70])]);
        d[64] = 0x2C;
        seal(&mut d);
        let s = parse(&d).unwrap();
        assert_eq!((s.kind, s.maker.as_str(), s.megabits, s.profiles[0].speed, s.profiles[0].cycles), ("DDR", "Micron", 256, 400, [3, 3, 3, 8, 11]));
        assert_eq!(s.steps.iter().map(|p| (p.speed, p.cl())).collect::<Vec<_>>(), [(333, "2,5".to_string()), (266, "2".to_string())]);
        d[9] = 0x60;
        assert!(parse(&d).is_none());
    }

    #[test]
    fn termometros() {
        assert_eq!((celsius(0xC2C8, false), celsius(0x02A0, true)), (Some(44.5), Some(42.0)));
        assert_eq!((celsius(0x1FF0, false), celsius(0, true), celsius(0x0FFC, true)), (Some(-1.0), None, None));
        assert_eq!((maker(0x80, 0xCE), maker(1, 0x98), maker(0x8A, 0x91), maker(0x30, 0x55), maker(0, 0)), ("Samsung".into(), "Kingston".into(), "ChangXin (CXMT)".into(), "JEDEC 3055".into(), String::new()));
    }
}
