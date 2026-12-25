//! O que o processador diz de si pela instrução CPUID e o que se sabe do projeto
//! pelo modelo dele. Só interpreta: os testes passam um leitor de mentira.

use alloc::string::String;
use alloc::vec::Vec;

/// Lê uma folha do CPUID: eax, ebx, ecx, edx.
pub type Reader<'a> = &'a dyn Fn(u32, u32) -> [u32; 4];

#[derive(Clone, Debug, Default)]
pub struct Cpu {
    pub vendor: String,
    pub brand: String,
    pub signature: u32,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    pub instructions: Vec<&'static str>,
    /// Recursos: nome, se há, e o que é.
    pub features: Vec<(&'static str, bool, &'static str)>,
    /// De cada processador; 0 = não diz.
    pub cores: u32,
    pub threads: u32,
    pub caches: Vec<Cache>,
    /// Os cofres de endereços já traduzidos (TLB): nível, o que guardam (como em
    /// `Cache`), entradas e tamanho das páginas.
    pub tlbs: Vec<(u8, u8, u32, &'static str)>,
    /// Bits de endereço: físico e virtual.
    pub address: (u32, u32),
    pub hypervisor: String,
    /// Tem o contador de ciclos (do Pentium em diante).
    pub counts_cycles: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cache {
    pub level: u8,
    /// 0 = unificado, 1 = instruções, 2 = dados, 3 = micro-operações.
    pub kind: u8,
    pub size: u32,
    /// 0 = não diz; 255 = qualquer lugar serve.
    pub ways: u8,
    pub line: u16,
}

/// As famílias de instruções, uma por linha.
pub const FAMILIES: [(&str, &[&str]); 4] = [
    ("Vetoriais de 64 e 128 bits", &["MMX", "MMX+", "3DNow!", "3DNow!+", "SSE", "SSE2", "SSE3", "SSSE3", "SSE4.1", "SSE4.2", "SSE4a"]),
    ("Vetoriais de 256 bits", &["AVX", "AVX2"]),
    ("Criptografia", &["AES", "RDRAND"]),
    ("Gerais", &["FPU", "CMPXCHG8B", "CMOV", "SYSENTER", "TSC", "x86-64"]),
];

fn letters(registers: &[u32]) -> String {
    let bytes: Vec<u8> = registers.iter().flat_map(|r| r.to_le_bytes()).take_while(|b| *b != 0).collect();
    String::from_utf8_lossy(&bytes).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn read(id: Reader) -> Cpu {
    let zero = id(0, 0);
    let high = id(0x8000_0000, 0)[0];
    // Uma folha que o processador não tem devolve o que houver na última.
    let leaf = |number: u32, sub: u32| {
        let there = if number >= 0x8000_0000 { (0x8000_0000..0x8000_1000).contains(&high) && number <= high } else { number <= zero[0] };
        if there { id(number, sub) } else { [0; 4] }
    };
    let (one, seven, ext) = (leaf(1, 0), leaf(7, 0), leaf(0x8000_0001, 0));
    let signature = one[0];
    let family = signature >> 8 & 0xF;
    let vendor = letters(&[zero[1], zero[3], zero[2]]);
    let intel = vendor == "GenuineIntel";
    let bit = |register: u32, n: u32| register >> n & 1 != 0;
    let instructions = [
        (bit(one[3], 0), "FPU"),
        (bit(one[3], 4), "TSC"),
        (bit(one[3], 8), "CMPXCHG8B"),
        // Os primeiros Pentium Pro anunciam a SYSENTER sem a ter.
        (bit(one[3], 11) && signature & 0xFFF >= 0x633, "SYSENTER"),
        (bit(one[3], 15), "CMOV"),
        (bit(one[3], 23), "MMX"),
        (bit(ext[3], 22) && !intel, "MMX+"),
        (bit(ext[3], 31), "3DNow!"),
        (bit(ext[3], 30), "3DNow!+"),
        (bit(one[3], 25), "SSE"),
        (bit(one[3], 26), "SSE2"),
        (bit(one[2], 0), "SSE3"),
        (bit(one[2], 9), "SSSE3"),
        (bit(one[2], 19), "SSE4.1"),
        (bit(one[2], 20), "SSE4.2"),
        (bit(ext[2], 6), "SSE4a"),
        (bit(ext[3], 29), "x86-64"),
        (bit(one[2], 25), "AES"),
        (bit(one[2], 28), "AVX"),
        (bit(seven[1], 5), "AVX2"),
        (bit(one[2], 30), "RDRAND"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    let mut features = Vec::new();
    if signature != 0 {
        features.extend([
            ("Páginas grandes (PSE)", bit(one[3], 3), "memória em pedaços de 4 MB"),
            ("Mais de 4 GB (PAE)", bit(one[3], 6), "endereços físicos de 36 bits"),
            ("APIC", bit(one[3], 9), "interrupções para mais de um processador"),
            ("Bit NX", bit(ext[3], 20), "impede que dados sejam executados como código (DEP)"),
            ("Virtualização", if intel { bit(one[2], 5) } else { bit(ext[2], 2) }, "máquinas virtuais"),
        ]);
        if intel {
            features.push(("Número de série do Pentium III", bit(one[3], 18), "ligado: qualquer programa pode ler"));
            features.push(("SpeedStep", bit(one[2], 7), "baixa a frequência quando sobra processador"));
        } else {
            features.push(("PowerNow! / Cool'n'Quiet", leaf(0x8000_0007, 0)[3] & 6 == 6, "baixa a frequência quando sobra processador"));
        }
    }
    let caches = if intel { intel_caches(&leaf) } else { other_caches(leaf(0x8000_0005, 0), leaf(0x8000_0006, 0)) };
    let sizes = leaf(0x8000_0008, 0);
    let threads = if bit(one[3], 28) { one[1] >> 16 & 0xFF } else { 1 };
    let cores = if signature == 0 { 0 } else if intel { (leaf(4, 0)[0] >> 26) + 1 } else { (sizes[2] & 0xFF) + 1 };
    // Do Nehalem em diante aquelas duas contam os lugares reservados, e não os que existem:
    // um de quatro núcleos dizia oito. A folha dos níveis conta os de verdade.
    let (inner, outer) = (leaf(0xB, 0), leaf(0xB, 1));
    let (siblings, all) = (inner[1] & 0xFFFF, outer[1] & 0xFFFF);
    let (cores, threads) = if inner[2] >> 8 & 0xFF == 1 && outer[2] >> 8 & 0xFF == 2 && siblings > 0 && all >= siblings { (all / siblings, all) } else { (cores, threads) };
    Cpu {
        vendor,
        brand: letters(&[leaf(0x8000_0002, 0), leaf(0x8000_0003, 0), leaf(0x8000_0004, 0)].concat()),
        signature,
        family: if family == 0xF { family + (signature >> 20 & 0xFF) } else { family },
        model: if family == 0xF || family == 6 { (signature >> 4 & 0xF) | (signature >> 16 & 0xF) << 4 } else { signature >> 4 & 0xF },
        stepping: signature & 0xF,
        instructions,
        features,
        cores,
        threads,
        caches,
        tlbs: tlbs(intel, &leaf),
        address: (sizes[0] & 0xFF, sizes[0] >> 8 & 0xFF),
        hypervisor: if bit(one[2], 31) { letters(&id(0x4000_0000, 0)[1..]) } else { String::new() },
        counts_cycles: bit(one[3], 4),
    }
}

/// Os caches de um Intel: dos mais novos, medida por medida; dos outros, um
/// número para cada configuração.
fn intel_caches(leaf: &dyn Fn(u32, u32) -> [u32; 4]) -> Vec<Cache> {
    let mut out: Vec<Cache> = Vec::new();
    for sub in 0..8 {
        let [a, b, sets, _] = leaf(4, sub);
        let kind = [0, 2, 1, 0][(a & 3) as usize];
        if a & 0x1F == 0 || a & 0x1F > 3 {
            break;
        }
        let (line, parts, ways) = ((b & 0xFFF) + 1, (b >> 12 & 0x3FF) + 1, (b >> 22) + 1);
        let size = line.saturating_mul(parts).saturating_mul(ways).saturating_mul(sets.saturating_add(1));
        out.push(Cache { level: (a >> 5 & 7) as u8, kind, size, ways: if a & 1 << 9 != 0 { 0xFF } else { ways.min(254) as u8 }, line: line as u16 });
    }
    if out.is_empty() {
        let two = leaf(2, 0);
        // O primeiro byte diz quantas vezes perguntar; um registrador com o último bit ligado não vale.
        for (index, register) in two.into_iter().enumerate().filter(|(_, register)| register >> 31 == 0) {
            out.extend(register.to_le_bytes().into_iter().skip((index == 0) as usize).filter_map(described));
        }
    }
    out.sort_by_key(|c| (c.level, [2, 1, 0, 3][c.kind as usize & 3]));
    out
}

fn described(code: u8) -> Option<Cache> {
    let (level, kind, kilobytes, ways, line) = match code {
        0x06 => (1, 1, 8, 4, 32),
        0x08 => (1, 1, 16, 4, 32),
        0x09 => (1, 1, 32, 4, 64),
        0x0A => (1, 2, 8, 2, 32),
        0x0C => (1, 2, 16, 4, 32),
        0x0D => (1, 2, 16, 4, 64),
        0x22 => (3, 0, 512, 4, 64),
        0x23 => (3, 0, 1024, 8, 64),
        0x25 => (3, 0, 2048, 8, 64),
        0x29 => (3, 0, 4096, 8, 64),
        0x2C => (1, 2, 32, 8, 64),
        0x30 => (1, 1, 32, 8, 64),
        0x41..=0x45 => (2, 0, 128 << (code - 0x41), 4, 32),
        0x60 => (1, 2, 16, 8, 64),
        0x66..=0x68 => (1, 2, 8 << (code - 0x66), 4, 64),
        0x70..=0x72 => (1, 3, [12, 16, 32][(code - 0x70) as usize], 8, 0),
        0x78 => (2, 0, 1024, 4, 64),
        0x79..=0x7D => (2, 0, 128 << (code - 0x79), 8, 64),
        0x7F => (2, 0, 512, 2, 64),
        0x82..=0x85 => (2, 0, 256 << (code - 0x82), 8, 32),
        0x86 => (2, 0, 512, 4, 64),
        0x87 => (2, 0, 1024, 8, 64),
        _ => return None,
    };
    Some(Cache { level, kind, size: kilobytes << 10, ways, line })
}

/// Um código da folha 2 que fala de TLB: o que guarda, entradas e páginas.
fn coded(code: u8) -> Option<(u8, u32, &'static str)> {
    Some(match code {
        0x01 => (1, 32, "4 KB"),
        0x02 => (1, 2, "4 MB"),
        0x03 => (2, 64, "4 KB"),
        0x04 => (2, 8, "4 MB"),
        0x05 => (2, 32, "4 MB"),
        0x4F => (1, 32, "4 KB"),
        0x50..=0x52 => (1, 64 << (code - 0x50), "4 KB"),
        0x56 => (2, 16, "4 MB"),
        0x57 => (2, 16, "4 KB"),
        0x5B..=0x5D => (2, 64 << (code - 0x5B), "4 KB"),
        0xB0 => (1, 128, "4 KB"),
        0xB3 => (2, 128, "4 KB"),
        0xB4 => (2, 256, "4 KB"),
        0xBA => (2, 64, "4 KB"),
        _ => return None,
    })
}

/// Os TLB: a Intel os diz por códigos, na folha 2; os outros, como a AMD.
fn tlbs(intel: bool, leaf: impl Fn(u32, u32) -> [u32; 4]) -> Vec<(u8, u8, u32, &'static str)> {
    if intel {
        let registers = leaf(2, 0).into_iter().enumerate().filter(|(_, register)| register >> 31 == 0);
        let codes = registers.flat_map(|(index, register)| register.to_le_bytes().into_iter().skip((index == 0) as usize));
        let mut out: Vec<(u8, u8, u32, &'static str)> = Vec::new();
        for (kind, entries, pages) in codes.filter_map(coded) {
            if !out.iter().any(|known| (known.1, known.3) == (kind, pages)) {
                out.push((1, kind, entries, pages));
            }
        }
        out.sort_by_key(|known| (core::cmp::Reverse(known.1), known.3));
        return out;
    }
    let (first, second) = (leaf(0x8000_0005, 0)[1], leaf(0x8000_0006, 0)[1]);
    // Do Zen 5 em diante os do segundo nível vêm em múltiplos de 32, e este bit avisa.
    let scale = if leaf(0x8000_0021, 0)[0] >> 14 & 1 != 0 { 32 } else { 1 };
    let found = [(1, 2, first >> 16 & 0xFF), (1, 1, first & 0xFF), (2, 2, (second >> 16 & 0xFFF) * scale), (2, 1, (second & 0xFFF) * scale)];
    found.into_iter().filter(|(.., entries)| *entries > 0).map(|(level, kind, entries)| (level, kind, entries, "4 KB")).collect()
}

/// Os dos outros fabricantes, que seguem o jeito da AMD.
fn other_caches(first: [u32; 4], second: [u32; 4]) -> Vec<Cache> {
    // A partir do segundo nível, as vias vêm num código.
    let ways = |code: u32| [0, 1, 2, 0, 4, 0, 8, 0, 16, 0, 32, 48, 64, 96, 128, 0xFF][(code & 15) as usize];
    let l1 = |register: u32, kind| Cache { level: 1, kind, size: (register >> 24) << 10, ways: (register >> 16) as u8, line: (register & 0xFF) as u16 };
    let l2 = Cache { level: 2, kind: 0, size: (second[2] >> 16) << 10, ways: ways(second[2] >> 12), line: (second[2] & 0xFF) as u16 };
    let l3 = Cache { level: 3, kind: 0, size: (second[3] >> 18) << 19, ways: ways(second[3] >> 12), line: (second[3] & 0xFF) as u16 };
    [l1(first[2], 2), l1(first[3], 1), l2, l3].into_iter().filter(|cache| cache.size > 0).collect()
}

pub fn maker(vendor: &str) -> &str {
    match vendor {
        "GenuineIntel" => "Intel",
        "AuthenticAMD" | "AMDisbetter!" => "AMD",
        "CyrixInstead" => "Cyrix",
        "CentaurHauls" => "IDT / VIA",
        "GenuineTMx86" | "TransmetaCPU" => "Transmeta",
        "RiseRiseRise" => "Rise",
        "NexGenDriven" => "NexGen",
        "UMC UMC UMC" => "UMC",
        "SiS SiS SiS" => "SiS",
        "Geode by NSC" => "National Semiconductor",
        other => other,
    }
}

/// O nome do projeto e o processo de fabricação. O que não está aqui não
/// aparece: nada é adivinhado.
pub fn design(cpu: &Cpu) -> Option<(&'static str, &'static str)> {
    Some(match (cpu.vendor.as_str(), cpu.family, cpu.model) {
        ("GenuineIntel", 4, 0 | 1) => ("80486 DX", "1000 nm"),
        ("GenuineIntel", 4, 2) => ("80486 SX", "1000 nm"),
        ("GenuineIntel", 4, 3 | 7) => ("80486 DX2", "800 nm"),
        ("GenuineIntel", 4, 4) => ("80486 SL", "800 nm"),
        ("GenuineIntel", 4, 5) => ("80486 SX2", "800 nm"),
        ("GenuineIntel", 4, 8) => ("80486 DX4", "600 nm"),
        ("GenuineIntel", 5, 1) => ("P5", "800 nm"),
        ("GenuineIntel", 5, 2) => ("P54C", "600 / 350 nm"),
        ("GenuineIntel", 5, 3) => ("Pentium OverDrive (P24T)", "600 nm"),
        ("GenuineIntel", 5, 4) => ("P55C (MMX)", "350 nm"),
        ("GenuineIntel", 5, 7) => ("P54C", "350 nm"),
        ("GenuineIntel", 5, 8) => ("Tillamook", "250 nm"),
        ("GenuineIntel", 6, 1) => ("Pentium Pro (P6)", "500 / 350 nm"),
        ("GenuineIntel", 6, 3) => ("Klamath", "350 nm"),
        ("GenuineIntel", 6, 5) => ("Deschutes / Covington", "250 nm"),
        ("GenuineIntel", 6, 6) => ("Mendocino / Dixon", "250 nm"),
        ("GenuineIntel", 6, 7) => ("Katmai", "250 nm"),
        ("GenuineIntel", 6, 8) => ("Coppermine", "180 nm"),
        ("GenuineIntel", 6, 9) => ("Banias", "130 nm"),
        ("GenuineIntel", 6, 0x0A) => ("Cascades", "180 nm"),
        ("GenuineIntel", 6, 0x0B) => ("Tualatin", "130 nm"),
        ("GenuineIntel", 6, 0x0D) => ("Dothan", "90 nm"),
        ("GenuineIntel", 6, 0x0E) => ("Yonah", "65 nm"),
        ("GenuineIntel", 6, 0x0F | 0x16) => ("Merom / Conroe", "65 nm"),
        ("GenuineIntel", 6, 0x17 | 0x1D) => ("Penryn / Wolfdale", "45 nm"),
        ("GenuineIntel", 6, 0x1C | 0x26) => ("Bonnell", "45 nm"),
        ("GenuineIntel", 6, 0x27 | 0x35 | 0x36) => ("Saltwell", "32 nm"),
        ("GenuineIntel", 6, 0x1A | 0x1E | 0x1F | 0x2E) => ("Nehalem", "45 nm"),
        ("GenuineIntel", 6, 0x25 | 0x2C | 0x2F) => ("Westmere", "32 nm"),
        ("GenuineIntel", 6, 0x2A | 0x2D) => ("Sandy Bridge", "32 nm"),
        ("GenuineIntel", 6, 0x3A | 0x3E) => ("Ivy Bridge", "22 nm"),
        ("GenuineIntel", 6, 0x3C | 0x3F | 0x45 | 0x46) => ("Haswell", "22 nm"),
        ("GenuineIntel", 0xF, 0 | 1) => ("Willamette", "180 nm"),
        ("GenuineIntel", 0xF, 2) => ("Northwood", "130 nm"),
        ("GenuineIntel", 0xF, 3 | 4) => ("Prescott", "90 nm"),
        ("GenuineIntel", 0xF, 6) => ("Cedar Mill / Presler", "65 nm"),
        ("AuthenticAMD", 4, 3 | 7) => ("Am486 DX2", "500 nm"),
        ("AuthenticAMD", 4, 8 | 9) => ("Am486 DX4", "500 nm"),
        ("AuthenticAMD", 4, 0x0E | 0x0F) => ("Am5x86", "350 nm"),
        ("AuthenticAMD", 5, 0..=3) => ("K5", "350 nm"),
        ("AuthenticAMD", 5, 6) => ("K6", "350 nm"),
        ("AuthenticAMD", 5, 7) => ("K6 (Little Foot)", "250 nm"),
        ("AuthenticAMD", 5, 8) => ("K6-2 (Chomper)", "250 nm"),
        ("AuthenticAMD", 5, 9) => ("K6-III (Sharptooth)", "250 nm"),
        ("AuthenticAMD", 5, 0x0D) => ("K6-2+ / K6-III+", "180 nm"),
        ("AuthenticAMD", 5, 0x0A) => ("Geode LX", "130 nm"),
        ("AuthenticAMD", 6, 1) => ("K7 (Argon)", "250 nm"),
        ("AuthenticAMD", 6, 2) => ("K75", "180 nm"),
        ("AuthenticAMD", 6, 3) => ("Spitfire", "180 nm"),
        ("AuthenticAMD", 6, 4) => ("Thunderbird", "180 nm"),
        ("AuthenticAMD", 6, 6) => ("Palomino", "180 nm"),
        ("AuthenticAMD", 6, 7) => ("Morgan", "180 nm"),
        ("AuthenticAMD", 6, 8) => ("Thoroughbred", "130 nm"),
        ("AuthenticAMD", 6, 0x0A) => ("Barton / Thorton", "130 nm"),
        ("AuthenticAMD", 0xF, 0..=0x0F) => ("K8", "130 nm"),
        ("AuthenticAMD", 0xF, 0x10..=0x5F) => ("K8", "90 nm"),
        ("AuthenticAMD", 0xF, 0x60..=0x7F) => ("K8", "65 nm"),
        ("AuthenticAMD", 0x10, 2) => ("K10", "65 nm"),
        ("AuthenticAMD", 0x10, _) => ("K10", "45 nm"),
        ("AuthenticAMD", 0x12, _) => ("K10 (Llano)", "32 nm"),
        ("AuthenticAMD", 0x14, _) => ("Bobcat", "40 nm"),
        ("CyrixInstead", 4, 9) => ("5x86", "650 nm"),
        ("CyrixInstead", 4, 4) => ("MediaGX", "500 nm"),
        ("CyrixInstead", 5, 2) => ("6x86 (M1)", "650 / 350 nm"),
        ("CyrixInstead", 5, 4) => ("MediaGX MMX", "350 nm"),
        ("CyrixInstead", 6, 0) => ("6x86MX / MII", "350 / 250 nm"),
        ("CentaurHauls", 5, 4) => ("WinChip C6", "350 nm"),
        ("CentaurHauls", 5, 8) => ("WinChip 2", "350 / 250 nm"),
        ("CentaurHauls", 6, 6) => ("C3 (Samuel)", "180 nm"),
        ("CentaurHauls", 6, 7) => ("C3 (Samuel 2 / Ezra)", "150 / 130 nm"),
        ("CentaurHauls", 6, 8) => ("C3 (Ezra-T)", "130 nm"),
        ("CentaurHauls", 6, 9) => ("C3 (Nehemiah)", "130 nm"),
        ("CentaurHauls", 6, 0x0A | 0x0D) => ("C7 (Esther)", "90 nm"),
        ("CentaurHauls", 6, 0x0F) => ("Nano (Isaiah)", "65 nm"),
        ("GenuineTMx86" | "TransmetaCPU", 5, 4) => ("Crusoe", "180 / 130 nm"),
        ("GenuineTMx86" | "TransmetaCPU", 0xF, _) => ("Efficeon", "130 / 90 nm"),
        _ => return None,
    })
}

/// O nome que o fabricante dá a uma revisão, nos documentos de correções dele. O mesmo
/// número pode ser de duas (metade do cache, por exemplo). Fora da lista, nada.
pub fn stepping(cpu: &Cpu) -> &'static str {
    const INTEL: [(u32, &str); 62] = [
        (0x611, "B0"), (0x612, "C0"), (0x616, "sA0"), (0x617, "sA1"), (0x619, "sB1"),
        (0x633, "C0"), (0x634, "C1"), (0x650, "dA0"), (0x651, "dA1"), (0x652, "dB0"), (0x653, "dB1"), (0x660, "mA0"), (0x665, "mB0"),
        (0x672, "kB0"), (0x673, "kC0"), (0x681, "cA2"), (0x683, "cB0"), (0x686, "cC0"), (0x68A, "cD0"), (0x6B1, "tA1"), (0x6B4, "tB1"),
        (0x695, "B1"), (0x6D6, "B1"), (0x6D8, "C0"), (0x6E8, "C0"), (0x6EC, "D0"),
        (0x6F2, "L2"), (0x6F6, "B2"), (0x6F7, "B3"), (0x6FA, "E1"), (0x6FB, "G0"), (0x6FD, "M0"), (0x1_0661, "A1"),
        (0x1_0676, "C0 / M0"), (0x1_0677, "C1 / M1"), (0x1_067A, "E0 / R0"), (0x1_06C2, "C0"), (0xF4A, "R0"),
        (0x1_06A4, "C0"), (0x1_06A5, "D0"), (0x1_06E5, "B1"), (0x2_0652, "C2"), (0x2_0655, "K0"), (0x2_06C2, "B1"), (0x2_06D6, "C1"), (0x2_06D7, "C2"),
        (0xF07, "B2"), (0xF0A, "C1"), (0xF12, "D0"), (0xF13, "E0"), (0xF24, "B0"), (0xF27, "C1"), (0xF29, "D1"), (0xF25, "M0"),
        (0xF33, "C0"), (0xF34, "D0"), (0xF41, "E0"), (0xF43, "N0"), (0xF49, "G1"), (0xF62, "B1"), (0xF64, "C1"), (0xF65, "D0"),
    ];
    const AMD: [(u32, &str); 4] = [(0x10_0F22, "B2"), (0x10_0F23, "B3"), (0x10_0F42, "C2"), (0x10_0F43, "C3")];
    let list: &[(u32, &str)] = match cpu.vendor.as_str() {
        "GenuineIntel" => &INTEL,
        "AuthenticAMD" => &AMD,
        _ => &[],
    };
    // Os bits do tipo (um OverDrive, por exemplo) não mudam a revisão.
    list.iter().find(|(signature, _)| *signature == cpu.signature & !0x3000).map_or("", |(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &[u8; 16]) -> [u32; 4] {
        [0, 4, 8, 12].map(|at| u32::from_le_bytes([t[at], t[at + 1], t[at + 2], t[at + 3]]))
    }

    #[test]
    fn pentium_iii_pelos_codigos_de_cache() {
        let cpu = read(&|leaf, _| match leaf {
            0 => [3, 0x756E_6547, 0x6C65_746E, 0x4965_6E69],
            1 => [0x673, 0, 0, 0x0387_FBFF],
            2 => [0x0302_0101, 0, 0, 0x0C04_0843],
            // Sem as folhas altas, repete a última.
            _ => [0x0302_0101, 0, 0, 0x0C04_0843],
        });
        assert_eq!((cpu.vendor.as_str(), cpu.brand.as_str(), design(&cpu)), ("GenuineIntel", "", Some(("Katmai", "250 nm"))));
        assert_eq!(cpu.caches.iter().map(|c| (c.level, c.kind, c.size >> 10)).collect::<Vec<_>>(), [(1, 2, 16), (1, 1, 16), (2, 0, 512)]);
        assert!(cpu.counts_cycles && cpu.instructions.contains(&"SSE") && !cpu.instructions.contains(&"SSE2"));
        assert_eq!((cpu.cores, cpu.threads), (1, 1));
        assert!(cpu.features.contains(&("Número de série do Pentium III", true, "ligado: qualquer programa pode ler")));
    }

    #[test]
    fn athlon_pelas_folhas_dele() {
        let cpu = read(&|leaf, _| match leaf {
            0 => [1, 0x6874_7541, 0x444D_4163, 0x6974_6E65],
            1 => [0x6A0, 0, 0, 1 << 4 | 1 << 23 | 1 << 25],
            0x8000_0000 => [0x8000_0008, 0, 0, 0],
            0x8000_0001 => [0, 0, 0, 3 << 30 | 1 << 22],
            0x8000_0002 => text(b"AMD Athlon(tm) X"),
            0x8000_0003 => text(b"P 2500+\0\0\0\0\0\0\0\0\0"),
            0x8000_0005 => [0, 0, 0x4002_0140, 0x4002_0140],
            0x8000_0006 => [0, 0, 0x0200_8140, 0],
            0x8000_0008 => [0x2022, 0, 0, 0],
            _ => [0; 4],
        });
        assert_eq!((cpu.brand.as_str(), maker(&cpu.vendor), design(&cpu)), ("AMD Athlon(tm) XP 2500+", "AMD", Some(("Barton / Thorton", "130 nm"))));
        assert_eq!(cpu.caches.iter().map(|c| (c.level, c.size >> 10, c.ways)).collect::<Vec<_>>(), [(1, 64, 2), (1, 64, 2), (2, 512, 16)]);
        assert_eq!((cpu.address, cpu.cores), ((34, 32), 1));
        assert!(cpu.instructions.contains(&"3DNow!+"));
    }

    /// Um de quatro núcleos sem Hyper-Threading, que reserva lugar para dezesseis; e o irmão com ele.
    #[test]
    fn nucleos_de_verdade() {
        for (siblings, all) in [(1, 4), (2, 8)] {
            let cpu = read(&|leaf, sub| match (leaf, sub) {
                (0, _) => [13, 0x756E_6547, 0x6C65_746E, 0x4965_6E69],
                (1, _) => [0x2_06A7, 16 << 16, 0, 1 << 28],
                (4, 0) => [0x1C00_4121, 7 << 22 | 63, 63, 0],
                (0xB, 0) => [1, siblings, 0x100, 0],
                (0xB, 1) => [4, all, 0x201, 0],
                _ => [0; 4],
            });
            assert_eq!((cpu.cores, cpu.threads, design(&cpu).map(|d| d.0)), (4, all, Some("Sandy Bridge")));
        }
    }

    #[test]
    fn nomes_das_revisoes() {
        let of = |vendor: &str, signature: u32| stepping(&Cpu { vendor: vendor.into(), signature, ..Default::default() });
        assert_eq!([of("GenuineIntel", 0x673), of("GenuineIntel", 0x1633), of("GenuineIntel", 0xF29), of("AuthenticAMD", 0x10_0F23)], ["kC0", "C0", "D1", "B3"]);
        assert_eq!([of("GenuineIntel", 0x480), of("CyrixInstead", 0x673), of("", 0)], [""; 3]);
    }

    #[test]
    fn um_486_e_um_dois_nucleos() {
        let cpu = read(&|leaf, _| match leaf {
            0 => [1, 0x756E_6547, 0x6C65_746E, 0x4965_6E69],
            1 => [0x480, 0, 0, 3],
            _ => [0; 4],
        });
        assert_eq!((design(&cpu), cpu.counts_cycles, cpu.caches.len()), (Some(("80486 DX4", "600 nm")), false, 0));
        let duo = read(&|leaf, sub| match (leaf, sub) {
            (0, _) => [10, 0x756E_6547, 0x6C65_746E, 0x4965_6E69],
            (1, _) => [0x6F6, 2 << 16, 0, 1 << 28],
            (4, 0) => [1 << 26 | 1 << 5 | 1, 7 << 22 | 63, 63, 0],
            (4, 1) => [1 << 26 | 2 << 5 | 3, 15 << 22 | 63, 4095, 0],
            _ => [0; 4],
        });
        assert_eq!((duo.cores, duo.threads, design(&duo).map(|d| d.0)), (2, 2, Some("Merom / Conroe")));
        assert_eq!(duo.caches.iter().map(|c| (c.level, c.kind, c.size >> 10, c.ways)).collect::<Vec<_>>(), [(1, 2, 32, 8), (2, 0, 4096, 16)]);
        assert!(design(&Cpu { vendor: "GenuineIntel".into(), family: 6, model: 0xFE, ..Default::default() }).is_none());
    }
}
