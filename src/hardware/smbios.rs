//! A tabela SMBIOS: o que o fabricante do computador gravou no firmware sobre a
//! placa-mãe, o BIOS, o soquete, os pentes de memória e os slots. Aqui só se
//! interpretam os bytes; quem os pede ao Windows é `hardware`.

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
        self.data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn dword(&self, at: usize) -> Option<u32> {
        self.data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn qword(&self, at: usize) -> Option<u64> {
        Some(self.dword(at)? as u64 | (self.dword(at + 4)? as u64) << 32)
    }

    /// O texto que um campo aponta, sem os recheios que os fabricantes deixam.
    pub fn text(&self, at: usize) -> String {
        self.string(self.byte(at).unwrap_or(0) as usize)
    }

    /// Um texto da estrutura, pelo número (o primeiro é o 1).
    pub fn string(&self, index: usize) -> String {
        let text = index.checked_sub(1).and_then(|i| self.strings.get(i)).map_or("", |text| text.trim());
        const FILLERS: [&str; 16] = [
            "to be filled by o.e.m.", "to be filled by oem", "default string", "not specified", "not available", "not applicable", "system product name", "system manufacturer", "system version", "system serial number",
            "chassis manufacturer", "unknown", "none", "n/a", "o.e.m.", "oem",
        ];
        let plain = text.to_lowercase();
        let empty = FILLERS.contains(&plain.as_str()) || text.chars().all(|c| matches!(c, '0' | ' ' | '.' | '-' | 'F' | 'f' | '*' | 'x')) || plain.starts_with("[empty]") || plain == "no dimm";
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
        let strings = rest[..end].split(|b| *b == 0).filter(|text| !text.is_empty()).map(|text| String::from_utf8_lossy(text).into_owned()).collect();
        items.push(Item { kind, data: bytes[..length].to_vec(), strings });
        if kind == 127 {
            break;
        }
        bytes = rest.get(end + 2..).unwrap_or(&[]);
    }
    items
}

// --- Os códigos ---------------------------------------------------------------------------------

pub fn chassis(code: u8) -> &'static str {
    match code & 0x7F {
        3 | 4 | 5 | 6 | 7 | 15 | 16 | 24 => "Computador de mesa",
        8 | 9 | 10 | 14 => "Notebook",
        11 => "Portátil de mão",
        12 => "Base de encaixe",
        13 => "Tudo em um",
        17 | 23 | 25 | 28 | 29 => "Servidor",
        30 => "Tablet",
        31 => "Conversível",
        32 => "Notebook de tela destacável",
        34 => "PC embarcado",
        35 | 36 => "Mini PC",
        _ => "",
    }
}

pub fn socket(code: u8) -> &'static str {
    const NAMES: [&str; 73] = [
        "Slot 1", "Slot 2", "Soquete 370", "Slot A", "Slot M", "Soquete 423", "Soquete A (462)", "Soquete 478", "Soquete 754", "Soquete 940", "Soquete 939", "mPGA604", "LGA771", "LGA775", "S1", "AM2", "F (LGA1207)", "LGA1366", "G34", "AM3",
        "C32", "LGA1156", "LGA1567", "PGA988A", "BGA1288", "rPGA988B", "BGA1023", "BGA1224", "LGA1155", "LGA1356", "LGA2011", "FS1", "FS2", "FM1", "FM2", "LGA2011-3", "LGA1356-3", "LGA1150", "BGA1168", "BGA1234", "BGA1364", "AM4", "LGA1151", "BGA1356",
        "BGA1440", "BGA1515", "LGA3647-1", "SP3", "SP3r2 (TR4)", "LGA2066", "BGA1392", "BGA1510", "BGA1528", "LGA4189", "LGA1200", "LGA4677", "LGA1700", "BGA1744", "BGA1781", "BGA1211", "BGA2422", "LGA1211", "LGA2422", "LGA5773", "BGA5773", "AM5", "SP5",
        "SP6", "BGA883", "BGA1190", "BGA4129", "LGA4710", "LGA7529",
    ];
    code.checked_sub(8).and_then(|i| NAMES.get(i as usize)).copied().unwrap_or("")
}

pub fn memory_type(code: u8) -> &'static str {
    match code {
        0x0F => "SDRAM",
        0x11 => "RDRAM",
        0x12 => "DDR",
        0x13 => "DDR2",
        0x14 => "DDR2 FB-DIMM",
        0x18 => "DDR3",
        0x19 => "FBD2",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x20 => "HBM",
        0x21 => "HBM2",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        0x24 => "HBM3",
        _ => "",
    }
}

pub fn memory_form(code: u8) -> &'static str {
    match code {
        3 => "SIMM",
        9 => "DIMM",
        0x0B => "Soldada na placa",
        0x0C => "RIMM",
        0x0D => "SODIMM",
        0x0F => "FB-DIMM",
        0x10 => "Junto do processador",
        0x11 => "CAMM",
        _ => "",
    }
}

/// O slot, pelo tipo: a geração e as pistas, quando ele as diz.
pub fn slot(code: u8) -> String {
    let express = |generation: u32, first: u8| match code - first {
        0 => format!("PCI Express {generation}.0"),
        n => format!("PCI Express {generation}.0 x{}", 1u32 << (n - 1)),
    };
    match code {
        3 => "ISA".to_string(),
        6 => "PCI".to_string(),
        0x0F => "AGP".to_string(),
        0x10..=0x13 => "AGP".to_string(),
        0x14 => "M.2 (1-DP)".to_string(),
        0x15 => "M.2 (1-SD)".to_string(),
        0x16 => "M.2 (soquete 2)".to_string(),
        0x17 => "M.2 (soquete 3)".to_string(),
        0x18..=0x1A => "MXM".to_string(),
        0x1F..=0x20 | 0x24 => "U.2 (SFF-8639)".to_string(),
        0x21..=0x23 => "PCI Express Mini".to_string(),
        0xA5 => "PCI Express".to_string(),
        0xA6..=0xAA => format!("PCI Express x{}", 1u32 << (code - 0xA6)),
        0xAB..=0xB0 => express(2, 0xAB),
        0xB1..=0xB6 => express(3, 0xB1),
        0xB8..=0xBD => express(4, 0xB8),
        0xBE..=0xC3 => express(5, 0xBE),
        0xC4 => "PCI Express 6.0".to_string(),
        _ => String::new(),
    }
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
    let hex: String = order.iter().map(|at| format!("{:02X}", d[*at])).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

pub fn port(code: u8) -> &'static str {
    match code {
        0x08 => "Serial",
        0x09 => "Serial",
        0x0D => "Teclado",
        0x0E => "Mouse",
        0x05 => "Paralela",
        0x10 => "USB",
        0x11 => "FireWire",
        0x1C => "Vídeo",
        0x1D => "Áudio",
        0x1F => "Rede",
        0x20 => "SATA",
        0x21 => "SAS",
        0x23 => "Thunderbolt",
        _ => "",
    }
}

// --- Os pentes de memória ----------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Module {
    pub locator: String,
    pub bank: String,
    /// Em bytes; 0 = encaixe vazio.
    pub size: u64,
    pub kind: &'static str,
    pub form: &'static str,
    /// Milhões de transferências por segundo: a que o pente alcança e a de agora.
    pub rated: u32,
    pub speed: u32,
    pub maker: String,
    pub part: String,
    pub serial: String,
    pub ranks: u32,
    /// Bits de dados e com a correção de erros.
    pub width: u32,
    pub total_width: u32,
    pub millivolts: u32,
    pub range: (u32, u32),
    pub registered: bool,
    /// "DRAM", ou uma que guarda os dados sem energia.
    pub technology: &'static str,
    pub asset: String,
    pub firmware: String,
    /// Quem fez o controlador de energia (DDR5) e o registrador, em servidores.
    pub power_maker: String,
    pub clock_maker: String,
}

pub fn module(item: &Item) -> Module {
    let size = match item.word(0x0C) {
        None | Some(0 | 0xFFFF) => 0,
        // Grande demais para o campo antigo: em MB no novo.
        Some(0x7FFF) => (item.dword(0x1C).unwrap_or(0) as u64 & 0x7FFF_FFFF) << 20,
        Some(size) if size & 0x8000 != 0 => (size as u64 & 0x7FFF) << 10,
        Some(size) => (size as u64) << 20,
    };
    // 65535: também não coube, e está mais adiante.
    let speed = |short: usize, long: usize| match item.word(short) {
        Some(0xFFFF) => item.dword(long).unwrap_or(0) & 0x7FFF_FFFF,
        speed => speed.unwrap_or(0) as u32,
    };
    let width = |at: usize| item.word(at).filter(|bits| *bits != 0xFFFF).unwrap_or(0) as u32;
    let volts = |at: usize| item.word(at).filter(|mv| *mv != 0xFFFF && *mv < 5000).unwrap_or(0) as u32;
    let maker = item.text(0x17);
    // Dois bytes do registro JEDEC: a página e o número.
    let jedec = |at: usize| match (item.byte(at), item.byte(at + 1)) {
        (Some(page), Some(number)) => super::spd::maker(page, number),
        _ => String::new(),
    };
    Module {
        locator: item.text(0x10),
        bank: item.text(0x11),
        size,
        kind: memory_type(item.byte(0x12).unwrap_or(0)),
        form: memory_form(item.byte(0x0E).unwrap_or(0)),
        rated: speed(0x15, 0x54),
        speed: speed(0x20, 0x58),
        maker: Some(maker_name(&maker).map_or(maker, str::to_string)).filter(|name| !name.is_empty()).unwrap_or_else(|| jedec(0x2C)),
        part: item.text(0x1A),
        serial: item.text(0x18),
        ranks: item.byte(0x1B).unwrap_or(0) as u32 & 0xF,
        width: width(0x0A),
        total_width: width(0x08),
        millivolts: volts(0x26),
        range: (volts(0x22), volts(0x24)),
        registered: item.word(0x13).unwrap_or(0) & 1 << 13 != 0,
        technology: match item.byte(0x28) {
            Some(3) => "DRAM",
            Some(4) => "NVDIMM-N",
            Some(5) => "NVDIMM-F",
            Some(6) => "NVDIMM-P",
            Some(7) => "Intel Optane",
            Some(8) => "MRDIMM",
            _ => "",
        },
        asset: item.text(0x19),
        firmware: item.text(0x2B),
        power_maker: jedec(0x5C),
        clock_maker: jedec(0x60),
    }
}

/// Alguns firmwares escrevem só o número do fabricante no registro JEDEC
/// ("80CE000080CE").
fn maker_name(text: &str) -> Option<&'static str> {
    const KNOWN: [(&str, &str); 15] = [
        ("80CE", "Samsung"), ("CE00", "Samsung"), ("CE80", "Samsung"), ("80AD", "SK hynix"), ("AD00", "SK hynix"), ("AD80", "SK hynix"), ("802C", "Micron"), ("2C00", "Micron"), ("2C80", "Micron"), ("0198", "Kingston"), ("029E", "Corsair"),
        ("04CD", "G.Skill"), ("859B", "Crucial"), ("04CB", "ADATA"), ("830B", "Nanya"),
    ];
    let code = text.trim_start_matches("0x").to_uppercase();
    let number = code.len() >= 4 && code.chars().all(|c| c.is_ascii_hexdigit());
    KNOWN.iter().find(|(start, _)| number && code.starts_with(start)).map(|(_, name)| *name)
}

/// Em quantos canais estão os pentes, pelo nome que a placa-mãe dá aos encaixes
/// ("ChannelA-DIMM0", "P0 CHANNEL B"); 0 se ele não diz.
pub fn channels(modules: &[Module]) -> usize {
    let channel = |module: &Module| {
        let name = format!("{} {}", module.locator, module.bank).to_uppercase();
        // Sem a palavra, muitas placas chamam o encaixe de "DIMM_A1".
        let Some(after) = name.split("CHANNEL").nth(1) else {
            let mut rest = module.locator.to_uppercase().strip_prefix("DIMM")?.trim_start_matches([' ', '-', '_']).to_string();
            let letter = rest.pop().filter(char::is_ascii_digit).and(rest.pop()).filter(|letter| ('A'..='H').contains(letter));
            return letter.filter(|_| rest.is_empty()).map(|letter| (String::new(), ' ', letter));
        };
        let after = after.trim_start_matches([' ', '-', '_']).chars().next()?;
        let socket = name.split_whitespace().next().filter(|first| first.starts_with('P') || first.starts_with("CPU") || first.starts_with("NODE")).unwrap_or("").to_string();
        // "Controller0-ChannelA" e "Controller1-ChannelA" são dois canais.
        let controller = name.split("CONTROLLER").nth(1).and_then(|rest| rest.chars().next()).unwrap_or(' ');
        after.is_ascii_alphanumeric().then_some((socket, controller, after))
    };
    let present: Vec<_> = modules.iter().filter(|module| module.size > 0).map(channel).collect();
    if present.is_empty() || present.iter().any(Option::is_none) {
        return 0;
    }
    present.into_iter().collect::<std::collections::HashSet<_>>().len()
}

/// O computador que o BIOS descreve é de mentira. Um hóspede do Hyper-V que pode hospedar
/// outros responde como o Windows de fora: só a ficha do computador os separa.
pub fn virtual_machine(items: &[Item]) -> bool {
    items.iter().filter(|item| item.kind == 1).any(|item| {
        let name = format!("{} {}", item.text(4), item.text(5));
        ["Virtual Machine", "VMware", "VirtualBox", "QEMU", "KVM"].iter().any(|known| name.contains(known))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(kind: u8, fields: &[(usize, &[u8])], length: u8, strings: &[&str]) -> Vec<u8> {
        let mut d = vec![0u8; length as usize];
        (d[0], d[1]) = (kind, length);
        for (at, bytes) in fields {
            d[*at..at + bytes.len()].copy_from_slice(bytes);
        }
        for text in strings {
            d.extend(text.as_bytes());
            d.push(0);
        }
        d.push(0);
        if strings.is_empty() {
            d.push(0);
        }
        d
    }

    #[test]
    fn tabela_e_pentes() {
        let ddr4 = build(
            17,
            &[(0x08, &[64, 0]), (0x0A, &[64, 0]), (0x0C, &[0, 0x40]), (0x0E, &[0x0D, 0, 1, 2, 0x1A]), (0x15, &[0x80, 0x0C]), (0x17, &[3, 4, 0, 5]), (0x1B, &[1]), (0x20, &[0x80, 0x0C]), (0x26, &[0xB0, 4])],
            0x28,
            &["ChannelA-DIMM0", "BANK 0", "80CE000080CE", "1234ABCD", "M471A2K43DB1  "],
        );
        let empty = build(17, &[(0x10, &[1, 2])], 0x28, &["ChannelB-DIMM0", "BANK 2"]);
        let big = build(17, &[(0x0C, &[0xFF, 0x7F]), (0x10, &[1, 0, 0x22]), (0x15, &[0xFF, 0xFF]), (0x1C, &[0, 0, 1, 0]), (0x54, &[0x40, 0x1F])], 0x5C, &["P0 CHANNEL B"]);
        let mut table = build(0, &[(4, &[1, 2])], 0x18, &["Insyde", "Default string"]);
        table.extend(ddr4.iter().chain(&empty).chain(&big).copied());
        table.extend(build(127, &[], 4, &[]));
        table.extend([9, 9, 9]);
        let items = parse(&table);
        assert_eq!(items.iter().map(|item| item.kind).collect::<Vec<_>>(), [0, 17, 17, 17, 127]);
        assert_eq!((items[0].text(4), items[0].text(5), items[0].text(6)), ("Insyde".into(), String::new(), String::new()));
        let modules: Vec<Module> = items.iter().filter(|item| item.kind == 17).map(module).collect();
        let m = &modules[0];
        assert_eq!((m.size >> 30, m.kind, m.form, m.speed, m.rated, m.ranks, m.millivolts), (16, "DDR4", "SODIMM", 3200, 3200, 1, 1200));
        assert_eq!((m.part.as_str(), m.serial.as_str(), m.width), ("M471A2K43DB1", "1234ABCD", 64));
        assert_eq!(modules[1].size, 0);
        assert_eq!((modules[2].size >> 30, modules[2].kind, modules[2].rated), (64, "DDR5", 8000));
        assert_eq!(channels(&modules), 2);
        assert_eq!(channels(&modules[1..2]), 0);
    }

    #[test]
    fn placa_e_encaixes() {
        let mut fields = [0u8; 16];
        fields.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8);
        let mut table = build(1, &[(8, &fields), (0x18, &[6])], 0x1B, &[]);
        table.extend(build(41, &[(4, &[1, 0x85, 1, 0, 0, 0, 0xFE])], 11, &["Onboard LAN"]));
        let items = parse(&table);
        assert_eq!((uuid(&items[0]), wake(6)), ("03020100-0504-0706-0809-0A0B0C0D0E0F".to_string(), "Botão de ligar"));
        assert_eq!((onboard(items[1].byte(5).unwrap()), items[1].text(4)), ("Rede", "Onboard LAN".to_string()));
        let named = |locator: &str| Module { locator: locator.into(), size: 1, ..Default::default() };
        assert_eq!(channels(&[named("DIMM_A2"), named("DIMM_B2")]), 2);
        assert_eq!([channels(&[named("DIMM1")]), channels(&[named("DIMM 0"), named("DIMM_A1")])], [0, 0]);
    }

    /// Uma tabela cortada em qualquer ponto não derruba o programa.
    #[test]
    fn tabela_cortada() {
        let table = build(17, &[(0x0C, &[0, 0x40]), (0x10, &[1, 2])], 0x28, &["A", "B"]);
        for end in 0..table.len() {
            for item in parse(&table[..end]) {
                let _ = module(&item);
            }
        }
        assert!(parse(&[17, 3, 0, 0, 0, 0]).is_empty());
    }

    #[test]
    fn codigos() {
        assert_eq!([socket(0x08), socket(0x15), socket(0x24), socket(0x31), socket(0x3C), socket(0x40), socket(0x49), socket(0x50), socket(0x51), socket(6)], ["Slot 1", "LGA775", "LGA1155", "AM4", "BGA1528", "LGA1700", "AM5", "LGA7529", "", ""]);
        assert_eq!([slot(0xBD), slot(0xB1), slot(0xA6), slot(0xC1), slot(0x17), slot(2)], ["PCI Express 4.0 x16", "PCI Express 3.0", "PCI Express x1", "PCI Express 5.0 x4", "M.2 (soquete 3)", ""]);
        assert_eq!((maker_name("80AD000080AD"), maker_name("Kingston"), maker_name("802C")), (Some("SK hynix"), None, Some("Micron")));
    }

    #[test]
    fn maquina_virtual_pela_ficha_do_computador() {
        let system = |maker: &str, product: &str| Item { kind: 1, data: vec![1, 6, 0, 0, 1, 2], strings: vec![maker.into(), product.into()] };
        assert!(virtual_machine(&[system("Microsoft Corporation", "Virtual Machine")]));
        assert!(virtual_machine(&[system("QEMU", "Standard PC (Q35 + ICH9, 2009)")]));
        assert!(!virtual_machine(&[system("Microsoft Corporation", "Surface Laptop 5")]));
        assert!(!virtual_machine(&[]));
    }
}
