//! A tabela SMBIOS, em que o fabricante do computador descreveu a placa-mãe, o
//! BIOS, os pentes de memória e os slots. Aqui só se interpretam os bytes.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::sys::{u16_at, u32_at};

/// Uma estrutura da tabela: o tipo, os campos fixos e os textos dela.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub kind: u8,
    data: Vec<u8>,
    strings: Vec<String>,
}

impl Item {
    pub fn byte(&self, at: usize) -> Option<u8> {
        self.data.get(at).copied()
    }

    pub fn word(&self, at: usize) -> Option<u16> {
        (self.data.len() >= at + 2).then(|| u16_at(&self.data, at))
    }

    pub fn dword(&self, at: usize) -> Option<u32> {
        (self.data.len() >= at + 4).then(|| u32_at(&self.data, at))
    }

    /// O texto que um campo aponta, sem os recheios que os fabricantes deixam.
    pub fn text(&self, at: usize) -> String {
        self.string(self.byte(at).unwrap_or(0) as usize)
    }

    /// Um texto da estrutura, pelo número (o primeiro é o 1).
    pub fn string(&self, index: usize) -> String {
        const FILLERS: [&str; 15] = [
            "to be filled by o.e.m.", "default string", "not specified", "not available", "not applicable", "system product name", "system manufacturer", "system name", "system version", "system serial number", "unknown", "none", "n/a", "o.e.m.", "oem",
        ];
        let text = index.checked_sub(1).and_then(|i| self.strings.get(i)).map_or("", |text| text.trim());
        let empty = FILLERS.contains(&text.to_ascii_lowercase().as_str()) || text.chars().all(|c| matches!(c, '0' | ' ' | '.' | '-' | 'F' | '*' | 'x' | 'X'));
        if empty { String::new() } else { text.to_string() }
    }
}

/// Separa a tabela nas estruturas dela.
pub fn parse(mut bytes: &[u8]) -> Vec<Item> {
    let mut items = Vec::new();
    while bytes.len() >= 4 {
        let (kind, length) = (bytes[0], bytes[1] as usize);
        if length < 4 || length > bytes.len() {
            break;
        }
        let rest = &bytes[length..];
        // Os textos vêm em seguida, um zero depois de cada, e outro no fim.
        let end = rest.windows(2).position(|pair| pair == [0, 0]).unwrap_or(rest.len());
        let strings = rest[..end].split(|b| *b == 0).filter(|text| !text.is_empty()).map(crate::text::from_page).collect();
        items.push(Item { kind, data: bytes[..length].to_vec(), strings });
        if kind == 127 {
            break;
        }
        bytes = rest.get(end + 2..).unwrap_or(&[]);
    }
    items
}

/// Acha a tabela num pedaço da memória do BIOS, que começa em `start`: a âncora
/// fica num múltiplo de 16 e a soma dos bytes dela dá zero.
pub fn find(memory: &[u8], start: usize) -> (String, Vec<Item>) {
    for at in (0..memory.len().saturating_sub(31)).step_by(16) {
        let anchor = &memory[at..at + 31];
        // O "_DMI_" sozinho é dos BIOS de antes do SMBIOS 2.1.
        let dmi = if &anchor[..4] == b"_SM_" { &anchor[16..] } else { anchor };
        if &dmi[..5] != b"_DMI_" || dmi[..15].iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != 0 {
            continue;
        }
        let (length, address) = (u16_at(dmi, 6) as usize, u32_at(dmi, 8) as usize);
        let Some(table) = address.checked_sub(start).and_then(|from| memory.get(from..from + length)) else { continue };
        let version = if dmi.len() < anchor.len() { format!("{}.{}", anchor[6], anchor[7]) } else { format!("{}.{}", dmi[14] >> 4, dmi[14] & 15) };
        return (version, parse(table));
    }
    Default::default()
}

pub fn chassis(code: u8) -> &'static str {
    match code & 0x7F {
        3..=7 | 15 | 16 | 24 => "Computador de mesa",
        8 | 9 | 10 | 14 => "Notebook",
        11 => "Portátil de mão",
        12 => "Base de encaixe",
        13 => "Tudo em um",
        17 | 23 | 25 | 28 | 29 => "Servidor",
        _ => "",
    }
}

pub fn socket(code: u8) -> &'static str {
    const NAMES: [&str; 38] = [
        "Soldado na placa", "Encaixe sem trava (ZIF)", "Módulo trocável", "", "Soquete LIF", "Slot 1", "Slot 2", "Soquete 370", "Slot A", "Slot M", "Soquete 423", "Soquete A (462)", "Soquete 478", "Soquete 754", "Soquete 940", "Soquete 939", "mPGA604", "LGA771",
        "LGA775", "S1", "AM2", "F (LGA1207)", "LGA1366", "G34", "AM3", "C32", "LGA1156", "LGA1567", "PGA988A", "BGA1288", "rPGA988B", "BGA1023", "BGA1224", "LGA1155", "LGA1356", "LGA2011", "FS1", "FS2",
    ];
    code.checked_sub(3).and_then(|i| NAMES.get(i as usize)).copied().unwrap_or("")
}

pub fn slot(code: u8) -> String {
    let name = match code {
        3 => "ISA",
        4 => "MCA",
        5 => "EISA",
        6 => "PCI",
        7 => "PCMCIA",
        8 => "VESA Local Bus",
        0x0E => "PCI 66 MHz",
        0x0F => "AGP",
        0x10 => "AGP 2x",
        0x11 => "AGP 4x",
        0x12 => "PCI-X",
        0x13 => "AGP 8x",
        0xA5 => "PCI Express",
        0xA6..=0xAA => return format!("PCI Express x{}", 1u32 << (code - 0xA6)),
        0xAC..=0xB0 => return format!("PCI Express 2.0 x{}", 1u32 << (code - 0xAC)),
        0xB2..=0xB6 => return format!("PCI Express 3.0 x{}", 1u32 << (code - 0xB2)),
        _ => "",
    };
    name.to_string()
}

/// A largura elétrica do slot: "x4".
pub fn slot_width(code: u8) -> &'static str {
    match code {
        8 => "x1",
        9 => "x2",
        10 => "x4",
        11 => "x8",
        12 => "x12",
        13 => "x16",
        14 => "x32",
        _ => "",
    }
}

/// O que há soldado na placa (tipos 10 e 41).
pub fn onboard(code: u8) -> &'static str {
    match code & 0x7F {
        3 => "Vídeo",
        4 => "SCSI",
        5 => "Rede",
        7 => "Áudio",
        8 => "IDE",
        9 => "SATA",
        10 => "SAS",
        11 => "Wi-Fi",
        12 => "Bluetooth",
        13 => "Rede celular",
        14 => "eMMC",
        15 => "NVMe",
        16 => "UFS",
        _ => "",
    }
}

/// O tamanho físico do slot.
pub fn slot_length(code: u8) -> &'static str {
    match code {
        3 => "curto",
        4 => "comprido",
        5 => "para disco de 2,5 polegadas",
        6 => "para disco de 3,5 polegadas",
        _ => "",
    }
}

/// O estado de uma senha do BIOS, ou de uma peça do gabinete.
pub fn password(code: u8) -> &'static str {
    match code & 3 {
        0 => "Desligada",
        1 => "Ligada",
        _ => "",
    }
}

/// O que o BIOS achou da temperatura do gabinete ao ligar.
pub fn condition(code: u8) -> &'static str {
    match code {
        3 => "Normal",
        4 => "Atenção",
        5 => "Crítico",
        6 => "Sem recuperação",
        _ => "",
    }
}

/// O que ligou o computador.
pub fn wake(code: u8) -> &'static str {
    match code {
        3 => "Temporizador de energia (APM)",
        4 => "Chamada do modem",
        5 => "Rede (Wake-on-LAN)",
        6 => "Botão de ligar",
        7 => "Dispositivo PCI",
        8 => "Volta da energia elétrica",
        _ => "",
    }
}

/// O identificador único que o fabricante deu ao computador; vazio se não deu.
pub fn uuid(item: &Item) -> String {
    let Some(d) = item.data.get(8..24).filter(|d| d.iter().any(|b| *b != 0) && d.iter().any(|b| *b != 0xFF)) else { return String::new() };
    // Os três primeiros campos vêm de trás para a frente.
    let order = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    let hex: String = order.iter().map(|at| format!("{:02X}", d[*at])).collect::<Vec<_>>().concat();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

pub fn port(code: u8) -> &'static str {
    match code {
        1..=5 => "Paralela",
        6..=9 => "Serial",
        0x0A..=0x0C => "SCSI",
        0x0D => "Teclado",
        0x0E => "Mouse",
        0x10 => "USB",
        0x11 => "FireWire",
        0x1C => "Vídeo",
        0x1D => "Áudio",
        0x1E => "Modem",
        0x1F => "Rede",
        0x20 => "SATA",
        _ => "",
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Module {
    pub place: String,
    pub bank: String,
    /// Em bytes; 0 = encaixe vazio.
    pub size: u64,
    pub kind: &'static str,
    pub form: &'static str,
    pub speed: u32,
    pub nanoseconds: u32,
    pub maker: String,
    pub part: String,
    pub serial: String,
    pub asset: String,
    pub width: u32,
    pub total_width: u32,
    pub registered: bool,
    /// O número dele na tabela, por que as outras estruturas o citam, e o do último erro.
    pub handle: u16,
    pub error: u16,
}

/// De onde a onde vão os endereços de um pente, em bytes, e se ele se reveza com outro.
pub fn mapped(items: &[Item], module: &Module) -> Option<(u64, u64, bool)> {
    let one = items.iter().find(|item| item.kind == 20 && module.handle != 0 && item.word(0x0C) == Some(module.handle))?;
    let (first, last) = (one.dword(4)?, one.dword(8)?);
    // FFFFFFFF aponta para outro campo, só dos BIOS de muito depois.
    (first != u32::MAX && last >= first).then(|| ((first as u64) << 10, (last as u64 + 1) << 10, one.byte(0x11).is_some_and(|place| !matches!(place, 0 | 0xFF))))
}

/// O erro que o BIOS anotou para um pente (tipo 18).
pub fn fault(items: &[Item], module: &Module) -> &'static str {
    let one = items.iter().find(|item| item.kind == 18 && module.error < 0xFFFE && item.word(2) == Some(module.error));
    match one.and_then(|item| item.byte(4)).unwrap_or(0) {
        4 | 7 | 8 | 9 | 0x0A | 0x0B | 0x0E => "Erro que não se corrigiu",
        5 => "Erro de paridade",
        6 | 0x0C | 0x0D => "Erro corrigido",
        _ => "",
    }
}

/// O que o BIOS diz de um cache: como grava, o tipo da memória, a velocidade e a proteção.
pub fn cache(item: &Item) -> Vec<&'static str> {
    let mode = match item.word(5).unwrap_or(0) >> 8 & 3 {
        0 => "grava também na memória (write-through)",
        1 => "grava depois na memória (write-back)",
        _ => "",
    };
    // O tipo em uso é um bit; o "outro" e o "não sei" não dizem nada.
    let kind = ["SRAM", "SRAM burst", "SRAM pipeline burst", "SRAM síncrona", "SRAM assíncrona"].into_iter().enumerate().find(|(i, _)| item.word(0x0D).unwrap_or(0) >> (i + 2) & 1 != 0).map_or("", |(_, name)| name);
    let guard = match item.byte(0x10) {
        Some(4) => "Paridade",
        Some(5) => "Corrige um bit (ECC)",
        Some(6) => "Corrige vários bits (ECC)",
        _ => "",
    };
    [mode, kind, guard].into_iter().filter(|text| !text.is_empty()).collect()
}

/// Uma peça que o BIOS declara (tipos 26 a 29): o nome dela, a unidade, o valor nominal e os
/// extremos. São números de projeto, e não medidas.
pub struct Probe {
    pub name: String,
    pub kind: u8,
    pub nominal: Option<i32>,
    pub least: Option<i32>,
    pub most: Option<i32>,
}

pub fn probes(items: &[Item]) -> Vec<Probe> {
    let known = |raw: Option<u16>| raw.filter(|raw| *raw != 0x8000).map(|raw| raw as i16 as i32);
    items
        .iter()
        .filter(|item| (26..=29).contains(&item.kind))
        .map(|item| match item.kind {
            // A da ventoinha não tem extremos, e a rotação não tem sinal.
            27 => Probe { name: item.text(0x0E), kind: 27, nominal: item.word(0x0C).filter(|rpm| !matches!(rpm, 0 | 0x8000)).map(i32::from), least: None, most: None },
            kind => Probe { name: item.text(4), kind, nominal: known(item.word(0x14)).filter(|value| *value != 0), least: known(item.word(8)), most: known(item.word(6)).filter(|value| *value != 0) },
        })
        .filter(|probe| probe.nominal.is_some() || probe.most.is_some())
        .collect()
}

/// Os pentes: um por encaixe ou, nos BIOS mais velhos, a lista antiga.
pub fn modules(items: &[Item]) -> Vec<Module> {
    let of = |kind: u8| items.iter().filter(move |item| item.kind == kind);
    // A memória do BIOS também é um "dispositivo de memória": não é pente.
    let new: Vec<Module> = of(17).filter(|item| item.byte(0x12) != Some(9)).map(module).collect();
    if new.iter().any(|m| m.size > 0) { new } else { of(6).map(old_module).collect() }
}

fn module(item: &Item) -> Module {
    let size = match item.word(0x0C) {
        None | Some(0 | 0xFFFF) => 0,
        Some(0x7FFF) => (item.dword(0x1C).unwrap_or(0) as u64 & 0x7FFF_FFFF) << 20,
        Some(size) if size & 0x8000 != 0 => (size as u64 & 0x7FFF) << 10,
        Some(size) => (size as u64) << 20,
    };
    let details = item.word(0x13).unwrap_or(0);
    let kind = match item.byte(0x12).unwrap_or(0) {
        3 if details & 1 << 9 != 0 => "EDO",
        3 if details & 1 << 7 == 0 => "DRAM",
        3 | 0x0F => "SDRAM",
        0x11 => "RDRAM",
        0x12 => "DDR",
        0x13 => "DDR2",
        0x14 => "DDR2 FB-DIMM",
        0x18 => "DDR3",
        _ => "",
    };
    let form = match item.byte(0x0E).unwrap_or(0) {
        3 => "SIMM",
        9 => "DIMM",
        0x0B => "Soldada na placa",
        0x0C => "RIMM",
        0x0D => "SODIMM",
        0x0F => "FB-DIMM",
        _ => "",
    };
    let width = |at: usize| item.word(at).filter(|bits| *bits != 0xFFFF).unwrap_or(0) as u32;
    Module {
        place: item.text(0x10),
        bank: item.text(0x11),
        size,
        kind,
        form,
        speed: item.word(0x15).filter(|speed| *speed != 0xFFFF).unwrap_or(0) as u32,
        nanoseconds: 0,
        maker: item.text(0x17),
        part: item.text(0x1A),
        serial: item.text(0x18),
        asset: item.text(0x19),
        width: width(0x0A),
        total_width: width(0x08),
        registered: details & 1 << 13 != 0,
        handle: item.word(2).unwrap_or(0),
        error: item.word(6).unwrap_or(0xFFFF),
    }
}

fn old_module(item: &Item) -> Module {
    let bits = item.word(7).unwrap_or(0);
    let kind = if bits & 1 << 10 != 0 { "SDRAM" } else if bits & 1 << 4 != 0 { "EDO" } else if bits & 1 << 3 != 0 { "FPM" } else { "" };
    let form = if bits & 1 << 8 != 0 { "DIMM" } else if bits & 1 << 7 != 0 { "SIMM" } else { "" };
    // O tamanho é uma potência de dois, em MB; de 7Dh em diante, não há pente.
    let power = item.byte(9).unwrap_or(0x7F) & 0x7F;
    Module { place: item.text(4), size: if power < 0x20 { 1u64 << (20 + power) } else { 0 }, kind, form, nanoseconds: item.byte(6).unwrap_or(0) as u32, ..Default::default() }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use alloc::vec;

    fn build(kind: u8, length: u8, fields: &[(usize, &[u8])], strings: &[&str]) -> Vec<u8> {
        let mut d = vec![0u8; length as usize];
        (d[0], d[1]) = (kind, length);
        for (at, bytes) in fields {
            d[*at..at + bytes.len()].copy_from_slice(bytes);
        }
        for text in strings {
            d.extend(text.as_bytes());
            d.push(0);
        }
        d.extend(if strings.is_empty() { &[0, 0][..] } else { &[0] });
        d
    }

    pub fn computer() -> Vec<u8> {
        let ram = |place: &str, size: u16| build(17, 0x1B, &[(8, &[72, 0, 64, 0]), (0x0C, &size.to_le_bytes()), (0x0E, &[9, 0, 1, 2, 3, 0x80, 0]), (0x15, &[100, 0])], &[place, "Bank 0"]);
        [
            build(0, 0x14, &[(4, &[1, 2]), (8, &[3, 3]), (10, &[0x90, 0x8A]), (0x12, &[3])], &["Award Software", "4.51 PG", "03/25/1999"]),
            build(1, 0x19, &[(4, &[1, 2]), (8, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 6])], &["System Manufacturer", "Default string"]),
            build(2, 8, &[(4, &[1, 2, 3])], &["ASUSTeK", "P2B-F", "REV 1.xx"]),
            build(3, 0x0D, &[(5, &[7])], &[]),
            build(4, 0x20, &[(4, &[1]), (0x11, &[0x94, 100, 0, 88, 2]), (0x18, &[0x41, 8])], &["SLOT 1"]),
            build(7, 0x0F, &[(5, &[1, 1]), (9, &[0, 2])], &[]),
            build(9, 0x0D, &[(4, &[1, 6, 5, 4])], &["PCI 1"]),
            build(9, 0x0D, &[(4, &[1, 6, 5, 3])], &["PCI 1"]),
            build(8, 9, &[(6, &[1]), (8, &[0x10])], &["USB"]),
            build(10, 8, &[(4, &[0x87, 1, 5, 2])], &["Som da placa", "Rede da placa"]),
            build(11, 5, &[(4, &[2])], &["Default string", "Lote 7"]),
            ram("DIMM 1", 128),
            ram("DIMM 2", 64),
            ram("DIMM 3", 0),
            build(127, 4, &[], &[]),
        ]
        .concat()
    }

    #[test]
    fn ancora_na_memoria_do_bios() {
        let table = computer();
        let mut memory = vec![0u8; 0x2_0000];
        memory[0x1000..0x1000 + table.len()].copy_from_slice(&table);
        let anchor = &mut memory[0x1_4000..0x1_4020];
        anchor[..4].copy_from_slice(b"_SM_");
        (anchor[6], anchor[7]) = (2, 3);
        anchor[16..21].copy_from_slice(b"_DMI_");
        anchor[22..24].copy_from_slice(&(table.len() as u16).to_le_bytes());
        anchor[24..28].copy_from_slice(&0xE_1000u32.to_le_bytes());
        anchor[21] = 0u8.wrapping_sub(anchor[16..31].iter().fold(0u8, |sum, b| sum.wrapping_add(*b)));
        let (version, items) = find(&memory, 0xE_0000);
        assert_eq!((version.as_str(), items.len(), items[2].text(5).as_str(), items[1].text(4).as_str()), ("2.3", 15, "P2B-F", ""));
        memory[0x1_4015] ^= 1;
        assert!(find(&memory, 0xE_0000).1.is_empty(), "a soma não fecha");
        assert!(find(&[], 0).1.is_empty() && find(&[0; 40], 0).1.is_empty());
        for end in 0..table.len() {
            modules(&parse(&table[..end]));
        }
    }

    #[test]
    fn o_que_mais_o_bios_diz() {
        let table = [
            build(17, 0x1B, &[(2, &[9, 0]), (6, &[5, 0]), (0x0C, &[128, 0])], &[]),
            build(18, 0x17, &[(2, &[5, 0]), (4, &[8])], &[]),
            build(20, 0x13, &[(8, &0x1FFFFu32.to_le_bytes()), (0x0C, &[9, 0]), (0x11, &[1])], &[]),
            build(7, 0x13, &[(5, &[0, 1]), (0x0D, &[0x20, 0]), (0x10, &[4])], &[]),
            build(26, 0x16, &[(4, &[1]), (6, &3600u16.to_le_bytes()), (8, &3000u16.to_le_bytes()), (0x14, &3300u16.to_le_bytes())], &["3,3 V"]),
            build(27, 0x0F, &[(0x0C, &2500u16.to_le_bytes()), (0x0E, &[1])], &["CPU"]),
            build(28, 0x16, &[(4, &[1]), (6, &[0, 0x80]), (0x14, &[0, 0x80])], &["Sem nada"]),
        ]
        .concat();
        let items = parse(&table);
        let one = &modules(&items)[0];
        assert_eq!((mapped(&items, one), fault(&items, one)), (Some((0, 128 << 20, true)), "Erro que não se corrigiu"));
        assert_eq!(cache(&items[3]), ["grava depois na memória (write-back)", "SRAM síncrona", "Paridade"]);
        assert_eq!(probes(&items).iter().map(|p| (p.name.as_str(), p.nominal, p.least, p.most)).collect::<Vec<_>>(), [("3,3 V", Some(3300), Some(3000), Some(3600)), ("CPU", Some(2500), None, None)]);
    }

    #[test]
    fn pentes_da_lista_antiga() {
        let old = [build(6, 12, &[(4, &[1]), (6, &[60, 0x10, 1, 5, 5])], &["SIMM 1"]), build(6, 12, &[(4, &[1]), (6, &[0, 0, 0, 0x7F, 0x7F])], &["SIMM 2"])].concat();
        let found = modules(&parse(&old));
        assert_eq!((found[0].size >> 20, found[0].kind, found[0].form, found[0].nanoseconds, found[1].size), (32, "EDO", "DIMM", 60, 0));
        let edo = build(17, 0x15, &[(0x0C, &[16, 0]), (0x0E, &[3]), (0x12, &[3, 0, 2])], &[]);
        assert_eq!(modules(&parse(&edo))[0].kind, "EDO");
        assert_eq!((socket(8), socket(0x15), slot(6), slot(0xAA)), ("Slot 1", "LGA775", "PCI".into(), "PCI Express x16".into()));
    }
}
