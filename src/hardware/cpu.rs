//! O que o processador diz de si pela instrução CPUID, e o que se sabe do
//! projeto pelo modelo dele. Só interpreta: quem chama a instrução passa o
//! leitor, e os testes passam um de mentira.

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
    /// Frequências declaradas, em MHz: base, máxima e do barramento.
    pub base: u32,
    pub max: u32,
    pub bus: u32,
    /// Bits de endereço: físico e virtual.
    pub address: (u32, u32),
    /// Quem hospeda o Windows, se é uma máquina virtual (ou o Hyper-V dele).
    pub hypervisor: String,
    /// O hipervisor é o do próprio Windows, que o usa para se proteger.
    pub own_hypervisor: bool,
    /// O contador de tempo e o cristal de que ele sai, em kHz.
    pub counter: Option<(u32, u32)>,
    /// Os cofres de endereços já traduzidos (TLB).
    pub tlbs: Vec<Tlb>,
    /// O que os caches do núcleo que respondeu têm e o Windows não conta.
    pub traits: Vec<Trait>,
    /// A versão do AVX10; 0 = não tem.
    pub avx10: u32,
}

/// Um cache pela própria instrução (folha 4 da Intel, 8000001Dh da AMD).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trait {
    pub level: u32,
    /// Como em `Cache`.
    pub kind: u32,
    pub size: u32,
    pub sets: u32,
    /// O que está nos níveis de baixo está também nele.
    pub inclusive: bool,
}

fn traits(number: u32, leaf: impl Fn(u32, u32) -> [u32; 4]) -> Vec<Trait> {
    let mut out = Vec::new();
    for sub in 0..16 {
        let [about, shape, sets, more] = leaf(number, sub);
        // 1 dados, 2 instruções, 3 os dois; 0 é o fim da lista.
        let kind = match about & 0x1F {
            1 => 2,
            2 => 1,
            3 => 0,
            _ => break,
        };
        let part = |from: u32, bits: u32| (shape >> from & ((1 << bits) - 1)) as u64 + 1;
        let size = (part(0, 12) * part(12, 10) * part(22, 10)).saturating_mul(sets as u64 + 1);
        if let Ok(size) = u32::try_from(size) {
            out.push(Trait { level: about >> 5 & 7, kind, size, sets: sets.saturating_add(1), inclusive: more & 2 != 0 });
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tlb {
    pub level: u32,
    /// Como em `Cache`: 0 = unificado, 1 = instruções, 2 = dados.
    pub kind: u32,
    pub entries: u32,
    /// Os tamanhos de página que cabem nele.
    pub pages: Vec<&'static str>,
}

/// Um código da folha 2 que fala de TLB: o que guarda, entradas e páginas.
fn coded(code: u8) -> Option<(u32, u32, &'static str)> {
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

/// Os TLB de um Intel (folha 18h) ou de um AMD (80000005h e 80000006h).
fn tlbs(amd: bool, leaf: impl Fn(u32, u32) -> [u32; 4]) -> Vec<Tlb> {
    let mut out: Vec<Tlb> = Vec::new();
    if amd {
        let (first, second) = (leaf(0x8000_0005, 0)[1], leaf(0x8000_0006, 0)[1]);
        // Do Zen 5 em diante os do segundo nível vêm em múltiplos de 32, e este bit avisa.
        let scale = if leaf(0x8000_0021, 0)[0] >> 14 & 1 != 0 { 32 } else { 1 };
        for (level, kind, entries) in [(1, 2, first >> 16 & 0xFF), (1, 1, first & 0xFF), (2, 2, (second >> 16 & 0xFFF) * scale), (2, 1, (second & 0xFFF) * scale)] {
            if entries > 0 {
                out.push(Tlb { level, kind, entries, pages: vec!["4 KB"] });
            }
        }
        return out;
    }
    // Os de antes da folha 18h dizem por códigos de um byte, na folha 2.
    if leaf(0, 0)[0] < 0x18 {
        for (index, register) in leaf(2, 0).into_iter().enumerate().filter(|(_, register)| register >> 31 == 0) {
            let found = register.to_le_bytes().into_iter().skip((index == 0) as usize).filter_map(coded);
            out.extend(found.map(|(kind, entries, pages)| Tlb { level: 1, kind, entries, pages: vec![pages] }));
        }
    }
    for sub in 0..=leaf(0x18, 0)[0].min(16) {
        let [_, shape, sets, about] = leaf(0x18, sub);
        let kind = match about & 0x1F {
            1 | 4 => 2,
            2 => 1,
            3 => 0,
            // Vazio, ou só para gravações.
            _ => continue,
        };
        let pages = [(0, "4 KB"), (1, "2 MB"), (2, "4 MB"), (3, "1 GB")].into_iter().filter(|(bit, _)| shape >> bit & 1 != 0).map(|(_, name)| name).collect();
        let entries = (shape >> 16).saturating_mul(sets);
        if (1..100_000).contains(&entries) {
            out.push(Tlb { level: about >> 5 & 7, kind, entries, pages });
        }
    }
    out.sort_by_key(|tlb| (tlb.level, [2, 1, 0][tlb.kind as usize]));
    out.dedup_by(|a, b| (a.level, a.kind, &a.pages) == (b.level, b.kind, &b.pages));
    out
}

/// Um texto guardado em registradores de quatro letras.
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
    let one = leaf(1, 0);
    let seven = leaf(7, 0);
    let seven1 = if seven[0] >= 1 { leaf(7, 1) } else { [0; 4] };
    let six = leaf(6, 0);
    let ext = leaf(0x8000_0001, 0);
    let signature = one[0];
    let family = signature >> 8 & 0xF;
    let vendor = letters(&[zero[1], zero[3], zero[2]]);
    let amd = vendor == "AuthenticAMD" || vendor == "HygonGenuine";
    let intel = vendor == "GenuineIntel";
    let bit = |register: u32, n: u32| register >> n & 1 != 0;
    let sized = leaf(0x8000_0008, 0);
    // O que só os AMD contam aqui, e as partes novas do AMX, numa folha que só existe com ele.
    let late = if amd { leaf(0x8000_0021, 0)[0] } else { 0 };
    let tiles = if bit(seven[3], 24) && leaf(0x1E, 0)[0] >= 1 { leaf(0x1E, 1)[0] } else { 0 };
    // O AVX e o que vem dele só valem com o sistema guardando os registradores:
    // o que se mostra é o que o processador tem.
    let instructions = [
        (bit(one[3], 23), "MMX"),
        (bit(ext[3], 31), "3DNow!"),
        (bit(one[3], 25), "SSE"),
        (bit(one[3], 26), "SSE2"),
        (bit(one[2], 0), "SSE3"),
        (bit(one[2], 9), "SSSE3"),
        (bit(one[2], 19), "SSE4.1"),
        (bit(one[2], 20), "SSE4.2"),
        (bit(ext[2], 6), "SSE4a"),
        (bit(ext[3], 29), "x86-64"),
        (bit(one[2], 25), "AES"),
        (bit(seven[2], 9), "VAES"),
        (bit(one[2], 1), "PCLMULQDQ"),
        (bit(seven[2], 10), "VPCLMULQDQ"),
        (bit(seven[1], 29), "SHA"),
        (bit(seven1[0], 0), "SHA-512"),
        (bit(seven1[0], 1), "SM3"),
        (bit(seven1[0], 2), "SM4"),
        (bit(seven[2], 8), "GFNI"),
        (bit(one[2], 28), "AVX"),
        (bit(seven[1], 5), "AVX2"),
        (bit(seven1[0], 4), "AVX-VNNI"),
        (bit(seven1[3], 4), "AVX-VNNI-INT8"),
        (bit(seven1[3], 10), "AVX-VNNI-INT16"),
        (bit(seven1[3], 5), "AVX-NE-CONVERT"),
        (bit(seven1[0], 23), "AVX-IFMA"),
        (bit(seven[1], 16), "AVX-512F"),
        (bit(seven[1], 17), "AVX-512DQ"),
        (bit(seven[1], 30), "AVX-512BW"),
        (bit(seven[1], 31), "AVX-512VL"),
        (bit(seven[1], 28), "AVX-512CD"),
        (bit(seven[1], 21), "AVX-512IFMA"),
        (bit(seven[2], 1), "AVX-512VBMI"),
        (bit(seven[2], 6), "AVX-512VBMI2"),
        (bit(seven[2], 11), "AVX-512VNNI"),
        (bit(seven[2], 12), "AVX-512BITALG"),
        (bit(seven[2], 14), "AVX-512VPOPCNTDQ"),
        (bit(seven[3], 8), "AVX-512VP2INTERSECT"),
        (bit(seven1[0], 5), "AVX-512BF16"),
        (bit(seven[3], 23), "AVX-512FP16"),
        (bit(seven1[3], 19), "AVX10"),
        (bit(seven[3], 24), "AMX-TILE"),
        (bit(seven[3], 25), "AMX-INT8"),
        (bit(seven[3], 22), "AMX-BF16"),
        (bit(seven1[0], 21), "AMX-FP16"),
        (bit(seven1[3], 8), "AMX-COMPLEX"),
        (bit(tiles, 4), "AMX-FP8"),
        (bit(tiles, 7), "AMX-AVX512"),
        (bit(tiles, 8), "AMX-MOVRS"),
        (bit(seven1[3], 21), "APX"),
        (bit(one[2], 12), "FMA3"),
        (bit(ext[2], 16), "FMA4"),
        (bit(ext[2], 11), "XOP"),
        (bit(one[2], 29), "F16C"),
        (bit(seven[1], 3), "BMI1"),
        (bit(seven[1], 8), "BMI2"),
        (bit(ext[2], 21), "TBM"),
        (bit(seven[1], 19), "ADX"),
        (bit(one[2], 23), "POPCNT"),
        (bit(ext[2], 5), "LZCNT"),
        (bit(one[2], 22), "MOVBE"),
        (bit(one[2], 13), "CMPXCHG16B"),
        (bit(one[2], 30), "RDRAND"),
        (bit(seven[1], 18), "RDSEED"),
        (bit(seven[1], 11), "TSX"),
        (bit(seven[2], 5), "WAITPKG"),
        (bit(one[3], 15), "CMOV"),
        (bit(seven1[0], 7), "CMPCCXADD"),
        (bit(one[3], 19), "CLFLUSH"),
        (bit(seven[1], 23), "CLFLUSHOPT"),
        (bit(seven[1], 24), "CLWB"),
        (bit(sized[1], 0) && amd, "CLZERO"),
        (bit(seven[2], 25), "CLDEMOTE"),
        (bit(ext[2], 8), "PREFETCHW"),
        (bit(seven1[3], 14) || bit(late, 20), "PREFETCHI"),
        (bit(seven1[0], 31), "MOVRS"),
        (bit(seven[2], 27), "MOVDIRI"),
        (bit(seven[2], 28), "MOVDIR64B"),
        (bit(seven[1], 9), "ERMS"),
        (bit(seven[3], 4), "FSRM"),
        (bit(sized[1], 9), "WBNOINVD"),
        (bit(one[2], 3), "MONITOR"),
        (bit(ext[2], 29) && amd, "MONITORX"),
        (bit(ext[3], 27), "RDTSCP"),
        (bit(seven[2], 22), "RDPID"),
        (bit(sized[1], 4) && amd, "RDPRU"),
        (bit(one[2], 26), "XSAVE"),
        (bit(seven[1], 0), "FSGSBASE"),
        (bit(seven[1], 10), "INVPCID"),
        (bit(seven[3], 14), "SERIALIZE"),
        (bit(seven1[0], 22), "HRESET"),
        (bit(seven[2], 29), "ENQCMD"),
        (bit(seven[3], 5) && intel, "UINTR"),
        (bit(seven[3], 18) && intel, "PCONFIG"),
        (bit(seven1[0], 18), "LKGS"),
        (bit(seven1[0], 19), "WRMSRNS"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    let mut features = vec![
        ("Bit NX", bit(ext[3], 20), "impede que dados sejam executados como código (DEP)"),
        ("SMEP", bit(seven[1], 7), "o kernel não executa código de programa"),
        ("SMAP", bit(seven[1], 20), "o kernel não lê dados de programa sem querer"),
        ("UMIP", bit(seven[2], 2), "esconde dos programas os endereços do kernel"),
        ("Pilha protegida (CET)", bit(seven[2], 7), "protege o endereço de retorno das funções"),
        ("Contador de tempo invariável", bit(leaf(0x8000_0007, 0)[3], 8), "o relógio interno não muda com a frequência"),
        ("Chaves de proteção de memória (PKU)", bit(seven[2], 3), "um programa protege partes da própria memória"),
        ("Etiquetas de processo (PCID)", bit(one[2], 17), "trocar de programa não esvazia os endereços já traduzidos"),
        ("Páginas de 1 GB", bit(ext[3], 26), "bancos de dados e máquinas virtuais gastam menos com endereços"),
        ("Endereços de 57 bits (LA57)", bit(seven[2], 16), "um programa pode enxergar até 128 PB"),
        ("Endereços com etiqueta (LAM)", bit(seven1[0], 26), "um programa guarda dados nos bits que sobram de um endereço"),
        ("Endereços do kernel fora de alcance (LASS)", bit(seven1[0], 6), "um programa nem chega a tentar ler os endereços do kernel"),
        ("Interrupções pela forma nova (FRED)", bit(seven1[0], 17), "entrar no kernel e sair dele fica mais rápido e mais simples"),
        ("x2APIC", bit(one[2], 21), "interrupções com mais de 255 processadores lógicos"),
    ];
    if intel {
        features.extend([
            ("Virtualização (VT-x)", bit(one[2], 5), "máquinas virtuais, WSL 2, isolamento de núcleo"),
            ("SpeedStep (EIST)", bit(one[2], 7), "baixa a frequência quando sobra folga"),
            ("Turbo Boost", bit(six[0], 1), "passa da frequência base quando há folga"),
            ("Turbo Boost Max 3.0", bit(six[0], 14), "os melhores núcleos sobem mais"),
            ("Frequência pelo próprio processador (HWP)", bit(six[0], 7), "ele mesmo escolhe a frequência, mais depressa que o Windows"),
            ("Núcleos de dois tipos (híbrido)", bit(seven[3], 15), "uns para desempenho, outros para economia"),
            ("Thread Director", bit(six[0], 23), "diz ao Windows que tipo de núcleo serve a cada tarefa"),
            ("SGX", bit(seven[1], 2), "áreas de memória que nem o sistema lê"),
            ("Memória cifrada (TME)", bit(seven[2], 13), ""),
            ("Key Locker", bit(seven[2], 23), "guarda uma chave AES sem a deixar na memória"),
        ]);
    }
    if amd {
        let crypt = leaf(0x8000_001F, 0)[0];
        features.extend([
            ("Virtualização (AMD-V)", bit(ext[2], 2), "máquinas virtuais, WSL 2, isolamento de núcleo"),
            ("Core Performance Boost", bit(leaf(0x8000_0007, 0)[3], 9), "passa da frequência base quando há folga"),
            ("Frequência pedida ao processador (CPPC)", bit(sized[1], 27), "ele mesmo escolhe a frequência, mais depressa que o Windows"),
            ("Memória cifrada (SME)", bit(crypt, 0), ""),
            ("Máquinas virtuais cifradas (SEV)", bit(crypt, 1), ""),
            ("Registradores cifrados (SEV-ES)", bit(crypt, 3), ""),
            ("Memória de hóspede conferida (SEV-SNP)", bit(crypt, 4), ""),
        ]);
    }
    let brand = letters(&[leaf(0x8000_0002, 0), leaf(0x8000_0003, 0), leaf(0x8000_0004, 0)].concat());
    let clocks = leaf(0x16, 0);
    let sizes = sized[0];
    // O contador anda num múltiplo de um cristal, quando o processador diz os dois.
    let [under, over, crystal, _] = leaf(0x15, 0);
    let counter = if under > 0 && over > 0 && crystal > 0 { Some(((crystal as u64 * over as u64 / under as u64 / 1000) as u32, crystal / 1000)) } else { None };
    let hypervisor = if bit(one[2], 31) { letters(&id(0x4000_0000, 0)[1..]) } else { String::new() };
    // Quem pode criar partições é o Windows de fora, não um hóspede.
    let own_hypervisor = hypervisor == "Microsoft Hv" && bit(id(0x4000_0003, 0)[1], 0);
    if own_hypervisor {
        // O Hyper-V em uso esconde do Windows a virtualização que ele mesmo ocupa.
        features.iter_mut().filter(|(name, ..)| name.starts_with("Virtualização")).for_each(|(_, on, _)| *on = true);
    }
    Cpu {
        vendor,
        brand,
        signature,
        family: if family == 0xF { family + (signature >> 20 & 0xFF) } else { family },
        model: if family == 6 || family == 0xF { (signature >> 4 & 0xF) | (signature >> 16 & 0xF) << 4 } else { signature >> 4 & 0xF },
        stepping: signature & 0xF,
        instructions,
        features,
        base: clocks[0] & 0xFFFF,
        max: clocks[1] & 0xFFFF,
        bus: clocks[2] & 0xFFFF,
        address: (sizes & 0xFF, sizes >> 8 & 0xFF),
        hypervisor,
        own_hypervisor,
        counter,
        tlbs: if amd || intel { tlbs(amd, leaf) } else { Vec::new() },
        // Na AMD só com as extensões de topologia; antes delas a folha é outra coisa.
        traits: if intel { traits(4, leaf) } else if amd && bit(ext[2], 22) { traits(0x8000_001D, leaf) } else { Vec::new() },
        avx10: if bit(seven1[3], 19) { leaf(0x24, 0)[1] & 0xFF } else { 0 },
    }
}

/// O nome da revisão, como nas listas de correções da Intel; com mais de um, a instrução não
/// os separa. O que não está aqui não aparece.
pub fn revision(cpu: &Cpu) -> Option<&'static str> {
    if (cpu.vendor.as_str(), cpu.family) != ("GenuineIntel", 6) {
        return None;
    }
    Some(match (cpu.model, cpu.stepping) {
        (0x2A, 7) => "D2 / G1 / Q0",
        (0x2D, 6) => "C1 / M0",
        (0x2D, 7) => "C2 / M1",
        (0x37, 8) => "C0",
        (0x37, 9) => "D0",
        (0x3A, 9) => "E1 / L1",
        (0x3C, 3) => "C0",
        (0x3D, 4) => "E0 / F0",
        (0x3E, 4) => "C1 / M1 / S1",
        (0x3E, 7) => "D1",
        (0x3F, 4) => "E0",
        (0x45, 1) => "C0 / D0",
        (0x46, 1) => "C0",
        (0x47, 1) => "E0 / G0",
        (0x4C, 3) => "C0",
        (0x4C, 4) => "D0",
        (0x4D, 8) => "B0 / C0",
        (0x4E, 3) => "D0 / K1",
        (0x4F, 1) => "B0 / M0 / R0",
        (0x55, 3) => "B1",
        (0x55, 4) => "H0 / M0 / U0",
        (0x55, 5) => "A0",
        (0x55, 6) => "B0",
        (0x55, 7) => "B1",
        (0x55, 0xB) => "A1",
        (0x56, 2) => "V1",
        (0x56, 3) => "V2 / V3",
        (0x56, 4) => "Y0",
        (0x56, 5) => "A1",
        (0x5C, 9) => "D0",
        (0x5C, 0xA) => "E0",
        (0x5E, 3) => "N0 / R0 / S0",
        (0x5F, 1) => "B0",
        (0x66, 3) => "D0",
        (0x6A, 5) => "C0",
        (0x6A, 6) => "D0",
        (0x6C, 1) => "B0",
        (0x7A, 1) => "B0",
        (0x7A, 8) => "R0",
        (0x7E, 5) => "D1",
        (0x86, 4) => "B0",
        (0x86, 5) => "B1",
        (0x8A, 1) => "B2 / B3",
        (0x8C, 1) => "B0 / B1",
        (0x8C, 2) => "C0",
        (0x8D, 1) => "R0",
        (0x8E, 9) => "H0 / J1",
        (0x8E, 0xA) => "D0 / Y0",
        (0x8E, 0xB) => "W0",
        (0x8E, 0xC | 0xD) => "V0",
        (0x8F, 4) => "E0",
        (0x8F, 5) => "E2",
        (0x8F, 6) => "E3",
        (0x8F, 7) => "E4 / S2",
        (0x8F, 8) => "E5 / S3 / B3",
        (0x96, 1) => "B1",
        (0x97, 2) => "C0",
        (0x97, 5) => "H0",
        (0x9A, 3) => "L0",
        (0x9A, 4) => "R0",
        (0x9C, 0) => "A0 / A1",
        (0x9E, 9) => "B0 / H0",
        (0x9E, 0xA) => "U0",
        (0x9E, 0xB) => "B0",
        (0x9E, 0xC) => "P0",
        (0x9E, 0xD) => "R0",
        (0xA5, 2) => "R1",
        (0xA5, 3) => "G1",
        (0xA5, 5) => "Q0",
        (0xA6, 0) => "A0",
        (0xA6, 1) => "K1",
        (0xA7, 1) => "B0",
        (0xAA, 4) => "C0",
        (0xAD, 1) => "B0 / H0",
        (0xAE, 1) => "B0 / B1",
        (0xAF, 3) => "C0",
        (0xB5, 0) => "A0 / A1",
        (0xB7, 1) => "B0 / S0",
        (0xBA, 2) => "J0",
        (0xBA, 3) => "Q0",
        (0xBD, 1) => "B0",
        (0xBE, 0) => "A0 / N0",
        (0xBF, 2) => "C0",
        (0xBF, 5) => "H0",
        (0xC5, 2) => "A1",
        (0xC6, 2) => "B0",
        (0xCC, 2) => "A0 / B0",
        (0xCC, 3) => "A1",
        (0xCF, 1) => "A0",
        (0xCF, 2) => "A1",
        _ => return None,
    })
}

/// O nome de quem hospeda a máquina virtual, pela assinatura dele.
pub fn host(signature: &str) -> &str {
    match signature {
        "Microsoft Hv" => "Hyper-V (Microsoft)",
        "VMwareVMware" => "VMware",
        "VBoxVBoxVBox" => "VirtualBox (Oracle)",
        "KVMKVMKVM" => "KVM",
        "XenVMMXenVMM" => "Xen",
        "prl hyperv" | "lrpepyh vr" => "Parallels",
        "TCGTCGTCGTCG" => "QEMU",
        other => other,
    }
}

/// De que tipo é o núcleo que respondeu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Breed {
    pub kind: &'static str,
    /// O número que o fabricante dá à variante do projeto; vazio nos que não o dizem.
    pub variant: Option<u32>,
    /// Há um cache L3 ao alcance dele: os de baixo consumo, numa pastilha à parte, não têm.
    pub third: bool,
}

/// Folha 1Ah da Intel e 80000026h da AMD: cada núcleo só fala de si.
pub fn breed(id: Reader) -> Option<Breed> {
    let zero = id(0, 0);
    let vendor = letters(&[zero[1], zero[3], zero[2]]);
    if vendor == "GenuineIntel" && zero[0] >= 0x1A {
        let about = id(0x1A, 0)[0];
        let kind = match about >> 24 {
            0x20 => "Eficiência (Intel Atom)",
            0x40 => "Desempenho (Intel Core)",
            _ => return None,
        };
        let third = traits(4, id).iter().any(|cache| cache.level == 3);
        return Some(Breed { kind, variant: Some(about & 0xFF_FFFF), third });
    }
    if vendor == "AuthenticAMD" && (0x8000_0026..0x8000_1000).contains(&id(0x8000_0000, 0)[0]) {
        let [about, core, ..] = id(0x8000_0026, 0);
        // Sem o bit 30 todos os núcleos são iguais, e o campo do tipo não vale.
        let kind = match core >> 28 {
            _ if about >> 30 & 1 == 0 => return None,
            0 => "Desempenho",
            1 => "Eficiência",
            2 => "Baixo consumo",
            _ => return None,
        };
        let third = traits(0x8000_001D, id).iter().any(|cache| cache.level == 3);
        return Some(Breed { kind, variant: Some(core >> 24 & 0xF), third });
    }
    None
}

/// O nome do projeto e o processo de fabricação, pelo fabricante, a família, o
/// modelo e a revisão. O que não está aqui não aparece: nada é adivinhado. O processo
/// vem vazio quando nem o fabricante o confirmou.
pub fn design(cpu: &Cpu) -> Option<(&'static str, &'static str)> {
    const I14: &str = "14 nm (Intel)";
    const I10: &str = "10 nm (Intel)";
    const I7: &str = "Intel 7 (10 nm)";
    const I18: &str = "Intel 18A";
    const I22: &str = "22 nm (Intel)";
    const I32: &str = "32 nm (Intel)";
    const I45: &str = "45 nm (Intel)";
    const I90: &str = "90 nm (Intel)";
    const I65: &str = "65 nm (Intel)";
    const T7: &str = "7 nm (TSMC)";
    const T6: &str = "6 nm (TSMC)";
    const T5: &str = "5 nm (TSMC)";
    const T4: &str = "4 nm (TSMC)";
    const G14: &str = "14 nm (GlobalFoundries)";
    const G12: &str = "12 nm (GlobalFoundries)";
    const G28: &str = "28 nm (GlobalFoundries)";
    const G32: &str = "32 nm (GlobalFoundries)";
    match (cpu.vendor.as_str(), cpu.family, cpu.model) {
        ("GenuineIntel", 6, model) => Some(match (model, cpu.stepping) {
            (0x0D, _) => ("Dothan", I90),
            (0x0E, _) => ("Yonah", I65),
            (0x0F | 0x16, _) => ("Core (Merom / Conroe)", I65),
            (0x17 | 0x1D, _) => ("Core (Penryn / Wolfdale)", I45),
            (0x1A | 0x1E | 0x1F | 0x2E, _) => ("Nehalem", I45),
            (0x25 | 0x2C | 0x2F, _) => ("Westmere", I32),
            (0x2A, _) => ("Sandy Bridge", I32),
            (0x2D, _) => ("Sandy Bridge-E", I32),
            (0x3A, _) => ("Ivy Bridge", I22),
            (0x3E, _) => ("Ivy Bridge-E", I22),
            (0x3C | 0x45 | 0x46, _) => ("Haswell", I22),
            (0x3F, _) => ("Haswell-E", I22),
            (0x3D | 0x47, _) => ("Broadwell", I14),
            (0x4F | 0x56, _) => ("Broadwell-E", I14),
            (0x4E | 0x5E, _) => ("Skylake", I14),
            (0x55, 0..=4) => ("Skylake-X", I14),
            (0x55, 5..=9) => ("Cascade Lake", I14),
            (0x55, _) => ("Cooper Lake", I14),
            (0x8E | 0x9E, 0..=9) => ("Kaby Lake", I14),
            (0x9E, _) => ("Coffee Lake", I14),
            (0x8E, 10) => ("Kaby Lake Refresh / Coffee Lake-U", I14),
            (0x8E, 11) => ("Whiskey Lake", I14),
            (0x8E, _) => ("Whiskey Lake / Comet Lake", I14),
            (0xA5 | 0xA6, _) => ("Comet Lake", I14),
            (0x66, _) => ("Cannon Lake", I10),
            (0x7D | 0x7E, _) => ("Ice Lake", I10),
            (0x6A | 0x6C, _) => ("Ice Lake-SP", I10),
            (0x8C | 0x8D, _) => ("Tiger Lake", I10),
            (0xA7, _) => ("Rocket Lake", I14),
            (0x8F, _) => ("Sapphire Rapids", I7),
            (0xCF, _) => ("Emerald Rapids", I7),
            (0xAD | 0xAE, _) => ("Granite Rapids", "Intel 3"),
            (0xAF, _) => ("Sierra Forest", "Intel 3"),
            (0x97 | 0x9A, _) => ("Alder Lake", I7),
            (0xBE, _) => ("Alder Lake-N", I7),
            (0xB7 | 0xBA | 0xBF, _) => ("Raptor Lake", I7),
            (0xAA | 0xAC, _) => ("Meteor Lake", "Intel 4"),
            (0xC5 | 0xC6, _) => ("Arrow Lake", "3 nm (TSMC)"),
            // O dos notebooks finos sai das fábricas da própria Intel.
            (0xB5, _) => ("Arrow Lake-U", "Intel 3"),
            (0xBD, _) => ("Lunar Lake", "3 nm (TSMC)"),
            (0xCC | 0xE5, _) => ("Panther Lake", I18),
            (0xD5, _) => ("Wildcat Lake", I18),
            (0xD7, _) => ("Bartlett Lake", ""),
            (0xDD, _) => ("Clearwater Forest", I18),
            (0xB6, _) => ("Grand Ridge", "Intel 4"),
            (0x57, _) => ("Knights Landing", I14),
            (0x85, _) => ("Knights Mill", I14),
            (0x8A, _) => ("Lakefield", I10),
            (0x1C | 0x26, _) => ("Bonnell", I45),
            (0x27 | 0x35 | 0x36, _) => ("Saltwell", I32),
            (0x37 | 0x4A | 0x4D | 0x5A | 0x5D, _) => ("Silvermont", I22),
            (0x4C, _) => ("Airmont", I14),
            (0x5C | 0x5F, _) => ("Goldmont", I14),
            (0x7A, _) => ("Goldmont Plus", I14),
            (0x86, _) => ("Tremont (Snow Ridge)", I10),
            (0x96, _) => ("Tremont (Elkhart Lake)", I10),
            (0x9C, _) => ("Tremont (Jasper Lake)", I10),
            _ => return None,
        }),
        ("GenuineIntel", 0xF, model) => Some(match model {
            2 => ("Northwood", "130 nm (Intel)"),
            3 | 4 => ("Prescott", I90),
            6 => ("Cedar Mill / Presler", I65),
            _ => return None,
        }),
        // Depois da família 6 a Intel recomeçou a contagem.
        ("GenuineIntel", 0x12, 1 | 3) => Some(("Nova Lake", "")),
        ("GenuineIntel", 0x13, 1) => Some(("Diamond Rapids", "")),
        // O primeiro Zen, feito sob licença.
        ("HygonGenuine", 0x18, 0) => Some(("Dhyana", "")),
        ("AuthenticAMD", family, model) => Some(match (family, model) {
            (0xF, 0x00..=0x0F) => ("K8", "130 nm (AMD)"),
            (0xF, 0x10..=0x5F) => ("K8", "90 nm (AMD)"),
            (0xF, 0x60..=0x7F) => ("K8", "65 nm (AMD)"),
            (0x10, 0x02) => ("K10", "65 nm (AMD)"),
            (0x10, 0x04 | 0x05 | 0x06 | 0x08 | 0x09) => ("K10", "45 nm (GlobalFoundries)"),
            (0x10, 0x0A) => ("K10 (Thuban)", "45 nm (GlobalFoundries)"),
            (0x12, _) => ("K10 (Llano)", G32),
            (0x14, _) => ("Bobcat", "40 nm (TSMC)"),
            (0x15, 0x00 | 0x01) => ("Bulldozer", G32),
            (0x15, 0x02) => ("Piledriver", G32),
            (0x15, 0x10..=0x1F) => ("Piledriver (Trinity / Richland)", G32),
            (0x15, 0x30..=0x3F) => ("Steamroller (Kaveri)", G28),
            (0x15, 0x60..=0x6F) => ("Excavator (Carrizo / Bristol Ridge)", G28),
            (0x15, 0x70..=0x7F) => ("Excavator (Stoney Ridge)", G28),
            (0x16, 0x00..=0x0F) => ("Jaguar (Kabini)", "28 nm (TSMC)"),
            (0x16, 0x30..=0x3F) => ("Puma (Beema / Mullins)", "28 nm (GlobalFoundries)"),
            (0x17, 0x01) => ("Zen (Summit Ridge / Naples)", G14),
            (0x17, 0x08) => ("Zen+ (Pinnacle Ridge)", G12),
            (0x17, 0x11) => ("Zen (Raven Ridge)", G14),
            (0x17, 0x18) => ("Zen+ (Picasso)", G12),
            (0x17, 0x20) => ("Zen (Dali)", G14),
            (0x17, 0x31) => ("Zen 2 (Castle Peak / Rome)", T7),
            (0x17, 0x60) => ("Zen 2 (Renoir)", T7),
            (0x17, 0x68) => ("Zen 2 (Lucienne)", T7),
            (0x17, 0x71) => ("Zen 2 (Matisse)", T7),
            (0x17, 0x90) => ("Zen 2 (Van Gogh)", T7),
            (0x17, 0x91) => ("Zen 2 (Van Gogh)", ""),
            (0x17, 0xA0) => ("Zen 2 (Mendocino)", T6),
            (0x19, 0x01) => ("Zen 3 (Milan)", T7),
            (0x19, 0x08) => ("Zen 3 (Chagall)", T7),
            (0x19, 0x21) => ("Zen 3 (Vermeer)", T7),
            (0x19, 0x44) => ("Zen 3+ (Rembrandt)", T6),
            (0x19, 0x50) => ("Zen 3 (Cezanne)", T7),
            (0x19, 0x11) => ("Zen 4 (Genoa)", T5),
            (0x19, 0x18) => ("Zen 4 (Storm Peak)", T5),
            (0x19, 0x61) => ("Zen 4 (Raphael)", T5),
            (0x19, 0x74 | 0x75 | 0x78 | 0x7C) => ("Zen 4 (Phoenix / Hawk Point)", T4),
            (0x19, 0xA0..=0xAF) => ("Zen 4c (Bergamo)", T5),
            (0x1A, 0x02) => ("Zen 5 (Turin)", T4),
            (0x1A, 0x08) => ("Zen 5 (Shimada Peak)", T4),
            (0x1A, 0x11) => ("Zen 5c (Turin Dense)", "3 nm (TSMC)"),
            (0x1A, 0x24) => ("Zen 5 (Strix Point)", T4),
            (0x1A, 0x44) => ("Zen 5 (Granite Ridge)", T4),
            (0x1A, 0x60 | 0x68) => ("Zen 5 (Krackan Point)", T4),
            (0x1A, 0x70) => ("Zen 5 (Strix Halo)", T4),
            _ => return None,
        }),
        _ => None,
    }
}

// --- A disposição: núcleos, nós e caches ----------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cache {
    pub level: u8,
    /// 0 = unificado, 1 = instruções, 2 = dados, 3 = micro-operações.
    pub kind: u32,
    pub size: u32,
    /// 255 = qualquer lugar serve.
    pub ways: u8,
    pub line: u16,
    /// Quantos iguais há.
    pub count: u32,
    /// Quantos processadores lógicos dividem cada um.
    pub shared: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub packages: u32,
    pub nodes: u32,
    pub threads: u32,
    /// Os núcleos de cada classe, da mais rápida para a mais econômica, e quantas
    /// linhas de execução ela tem.
    pub classes: Vec<(u8, u32, u32)>,
    pub caches: Vec<Cache>,
    /// Pedaços de silício com núcleos (dies ou chiplets).
    pub dies: u32,
    /// Cada processador lógico, na ordem do Windows: o número do núcleo e a classe.
    pub members: Vec<(u32, u8)>,
    /// O cache L3 de cada processador lógico: a posição em `thirds`; vazio se há um só.
    pub shares: Vec<Option<usize>>,
    /// O tamanho de cada cache L3, em bytes, na ordem dos processadores que o usam.
    pub thirds: Vec<u32>,
}

impl Layout {
    pub fn cores(&self) -> u32 {
        self.classes.iter().map(|(_, cores, _)| cores).sum()
    }
}

/// `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX`, todos os assuntos de uma vez.
pub fn layout(mut bytes: &[u8]) -> Layout {
    let mut out = Layout::default();
    let mut members = Vec::new();
    // Cada L3: o grupo e a máscara de quem o usa, e o tamanho.
    let mut thirds: Vec<(u8, usize, u32)> = Vec::new();
    let ones = |b: &[u8], at: usize| b.get(at..at + size_of::<usize>()).map_or(0, |mask| mask.iter().map(|byte| byte.count_ones()).sum::<u32>());
    let word = |b: &[u8], at: usize| b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    while bytes.len() >= 8 {
        let size = word(bytes, 4) as usize;
        if size < 8 || size > bytes.len() {
            break;
        }
        let b = &bytes[..size];
        match word(b, 0) {
            // Um núcleo: a classe no byte 9, e a máscara das linhas dele em 32.
            0 if size >= 32 + size_of::<usize>() => {
                let threads = ones(b, 32);
                out.threads += threads;
                // O grupo vem logo depois da máscara.
                let group = b.get(32 + size_of::<usize>()).copied().unwrap_or(0);
                let place = out.cores();
                members.extend((0..size_of::<usize>() * 8).filter(|bit| b[32 + bit / 8] >> (bit % 8) & 1 != 0).map(|bit| (group, bit, place, b[9])));
                match out.classes.iter_mut().find(|(class, ..)| *class == b[9]) {
                    Some(class) => (class.1, class.2) = (class.1 + 1, class.2 + threads),
                    None => out.classes.push((b[9], 1, threads)),
                }
            }
            1 => out.nodes += 1,
            2 if size >= 20 => {
                if b[8] == 3 && size >= 40 + size_of::<usize>() + 2 {
                    let mut mask = [0; size_of::<usize>()];
                    mask.copy_from_slice(&b[40..40 + size_of::<usize>()]);
                    thirds.push((b[40 + size_of::<usize>()], usize::from_le_bytes(mask), word(b, 12)));
                }
                let cache = Cache { level: b[8], ways: b[9], line: u16::from_le_bytes([b[10], b[11]]), size: word(b, 12), kind: word(b, 16), count: 1, shared: ones(b, 40) };
                match out.caches.iter_mut().find(|known| Cache { count: 1, ..(**known).clone() } == cache) {
                    Some(known) => known.count += 1,
                    None => out.caches.push(cache),
                }
            }
            3 => out.packages += 1,
            5 => out.dies += 1,
            _ => {}
        }
        bytes = &bytes[size..];
    }
    members.sort_unstable();
    if thirds.len() > 1 {
        thirds.sort_by_key(|(group, mask, _)| (*group, mask.trailing_zeros()));
        out.shares = members.iter().map(|(group, bit, ..)| thirds.iter().position(|(of, mask, _)| of == group && mask >> bit & 1 != 0)).collect();
        out.thirds = thirds.into_iter().map(|(.., size)| size).collect();
    }
    out.members = members.into_iter().map(|(_, _, core, class)| (core, class)).collect();
    out.classes.sort_by_key(|(class, ..)| std::cmp::Reverse(*class));
    // O de dados antes do de instruções, como todos o escrevem; os maiores na frente.
    out.caches.sort_by_key(|c| (c.level, [2, 1, 0, 3][c.kind.min(3) as usize], std::cmp::Reverse(c.size)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um processador de mentira: um Tiger Lake-H.
    fn tiger(leaf: u32, sub: u32) -> [u32; 4] {
        let text = |t: &[u8; 16]| [0, 4, 8, 12].map(|at| u32::from_le_bytes([t[at], t[at + 1], t[at + 2], t[at + 3]]));
        match (leaf, sub) {
            (0, _) => [0x1B, 0x756E_6547, 0x6C65_746E, 0x4965_6E69],
            (1, _) => [0x0008_06D1, 0, 1 | 1 << 5 | 1 << 19 | 1 << 25 | 1 << 28, 1 << 23 | 1 << 25 | 1 << 26],
            (6, _) => [1 << 1 | 1 << 7, 0, 0, 0],
            (7, 0) => [0, 1 << 5 | 1 << 16, 1 << 7, 0],
            (4, 0) => [1 | 1 << 5, 11 << 22 | 63, 63, 0],
            (4, 1) => [3 | 3 << 5, 11 << 22 | 63, 32767, 2],
            (0x15, _) => [2, 192, 24_000_000, 0],
            (0x16, _) => [2300, 4600, 100, 0],
            (0x18, 0) => [3, 0, 0, 0],
            (0x18, 1) => [0, 1 | 8 << 16, 16, 2 | 1 << 5],
            (0x18, 2) => [0, 1 | 4 << 16, 16, 4 | 1 << 5],
            (0x18, 3) => [0, 3 | 8 << 16, 256, 3 | 2 << 5],
            (0x8000_0000, _) => [0x8000_0008, 0, 0, 0],
            (0x8000_0001, _) => [0, 0, 1 << 5, 1 << 20 | 1 << 29],
            (0x8000_0002, _) => text(b"  11th Gen Intel"),
            (0x8000_0003, _) => text(b"(R) Core(TM) i7-"),
            (0x8000_0004, _) => text(b"11800H @ 2.30GHz"),
            (0x8000_0008, _) => [48 << 8 | 39, 0, 0, 0],
            _ => [0; 4],
        }
    }

    #[test]
    fn tlb_em_multiplos_de_32() {
        let entries = |flags: u32| -> Vec<u32> {
            let leaf = move |number: u32, _: u32| match number {
                0x8000_0005 => [0, 96 << 16 | 64, 0, 0],
                0x8000_0006 => [0, 128 << 16 | 64, 0, 0],
                0x8000_0021 => [flags, 0, 0, 0],
                _ => [0; 4],
            };
            tlbs(true, leaf).iter().map(|tlb| tlb.entries).collect()
        };
        assert_eq!(entries(1 << 14), [96, 64, 4096, 2048]);
        assert_eq!(entries(0), [96, 64, 128, 64]);
    }

    #[test]
    fn processador_pela_instrucao() {
        let cpu = read(&tiger);
        assert_eq!((cpu.vendor.as_str(), cpu.brand.as_str()), ("GenuineIntel", "11th Gen Intel(R) Core(TM) i7-11800H @ 2.30GHz"));
        assert_eq!((cpu.family, cpu.model, cpu.stepping), (6, 0x8D, 1));
        assert_eq!(design(&cpu), Some(("Tiger Lake", "10 nm (Intel)")));
        assert_eq!(cpu.instructions, ["MMX", "SSE", "SSE2", "SSE3", "SSE4.1", "x86-64", "AES", "AVX", "AVX2", "AVX-512F", "LZCNT"]);
        assert_eq!((cpu.base, cpu.max, cpu.bus, cpu.address), (2300, 4600, 100, (39, 48)));
        let has = |name: &str| cpu.features.iter().find(|(known, ..)| known.starts_with(name)).map(|(_, on, _)| *on);
        assert_eq!((has("Virtualização"), has("Turbo Boost Max"), has("Core Performance")), (Some(true), Some(false), None));
        assert!(cpu.hypervisor.is_empty() && !cpu.own_hypervisor);
        assert_eq!(cpu.counter, Some((2_304_000, 24_000)));
        let tlbs: Vec<_> = cpu.tlbs.iter().map(|tlb| (tlb.level, tlb.kind, tlb.entries, tlb.pages.len())).collect();
        assert_eq!(tlbs, [(1, 2, 64, 1), (1, 1, 128, 1), (2, 0, 2048, 2)]);
        assert_eq!(cpu.traits, [Trait { level: 1, kind: 2, size: 48 << 10, sets: 64, inclusive: false }, Trait { level: 3, kind: 0, size: 24 << 20, sets: 32768, inclusive: true }]);
        assert_eq!((revision(&cpu), cpu.avx10), (Some("R0"), 0));
        assert_eq!(revision(&Cpu { stepping: 9, ..cpu.clone() }), None);
        // Com o Hyper-V do próprio Windows, a virtualização some da resposta.
        let hidden = read(&|leaf, sub| match leaf {
            1 => [0x0008_06D1, 0, 1 << 31, 0],
            0x4000_0000 => [0x4000_0006, 0x7263_694D, 0x666F_736F, 0x7648_2074],
            0x4000_0003 => [0, 1, 0, 0],
            _ => tiger(leaf, sub),
        });
        assert!(hidden.own_hypervisor && host(&hidden.hypervisor) == "Hyper-V (Microsoft)" && hidden.features.iter().any(|(name, on, _)| *on && name.starts_with("Virtualização")));
    }

    #[test]
    fn tipo_do_nucleo() {
        // Um híbrido da Intel: o de eficiência não tem L3.
        let intel = |about: u32, caches: u32| {
            move |leaf: u32, sub: u32| match leaf {
                0 => [0x1F, 0x756E_6547, 0x6C65_746E, 0x4965_6E69],
                4 if sub < caches => [3 | (sub + 1) << 5, 63, 63, 0],
                0x1A => [about, 0, 0, 0],
                _ => [0; 4],
            }
        };
        assert_eq!(breed(&intel(0x4000_0003, 3)), Some(Breed { kind: "Desempenho (Intel Core)", variant: Some(3), third: true }));
        assert_eq!(breed(&intel(0x2000_0002, 2)), Some(Breed { kind: "Eficiência (Intel Atom)", variant: Some(2), third: false }));
        assert_eq!(breed(&intel(0, 3)), None);
        let amd = |about: u32, core: u32| {
            move |leaf: u32, _: u32| match leaf {
                0 => [0x10, 0x6874_7541, 0x444D_4163, 0x6974_6E65],
                0x8000_0000 => [0x8000_0028, 0, 0, 0],
                0x8000_0026 => [about, core, 0, 0],
                _ => [0; 4],
            }
        };
        assert_eq!(breed(&amd(1 << 30, 1 << 28 | 1 << 24)).map(|b| (b.kind, b.variant)), Some(("Eficiência", Some(1))));
        // Sem o aviso de que há mais de um tipo, o zero não quer dizer nada.
        assert_eq!(breed(&amd(0, 0)), None);
    }

    /// Os bits que só um dos fabricantes usa, e a folha das partes novas do AMX.
    #[test]
    fn instrucoes_novas() {
        let intel = read(&|leaf, sub| match (leaf, sub) {
            (0, _) => [0x20, 0x756E_6547, 0x6C65_746E, 0x4965_6E69],
            (7, 0) => [1, 0, 0, 1 << 24],
            (7, 1) => [1 << 6 | 1 << 17 | 1 << 26 | 1 << 31, 0, 0, 0],
            (0x1E, 0) => [1, 0, 0, 0],
            (0x1E, 1) => [1 << 4 | 1 << 5 | 1 << 6 | 1 << 8, 0, 0, 0],
            _ => [0; 4],
        });
        assert_eq!(intel.instructions, ["AMX-TILE", "AMX-FP8", "AMX-MOVRS", "MOVRS"]);
        assert_eq!(intel.features.iter().filter(|(_, on, _)| *on).count(), 3);
        let amd = |flags: u32| {
            read(&move |leaf, _| match leaf {
                0 => [0x10, 0x6874_7541, 0x444D_4163, 0x6974_6E65],
                0x8000_0000 => [0x8000_0028, 0, 0, 0],
                0x8000_0021 => [flags, 0, 0, 0],
                _ => [0; 4],
            })
        };
        assert_eq!((amd(1 << 20).instructions, amd(0).instructions.len()), (vec!["PREFETCHI"], 0));
    }

    #[test]
    fn modelo_desconhecido_nao_vira_palpite() {
        let cpu = |vendor: &str, family, model| Cpu { vendor: vendor.into(), family, model, ..Default::default() };
        assert_eq!(design(&cpu("AuthenticAMD", 0x19, 0x61)), Some(("Zen 4 (Raphael)", "5 nm (TSMC)")));
        assert_eq!(design(&cpu("GenuineIntel", 6, 0xB5)), Some(("Arrow Lake-U", "Intel 3")));
        // A família vem somada: 0Fh mais a estendida.
        let nova = read(&|leaf, _| match leaf {
            0 => [1, 0x756E_6547, 0x6C65_746E, 0x4965_6E69],
            1 => [0x0030_0F10, 0, 0, 0],
            _ => [0; 4],
        });
        assert_eq!((nova.family, nova.model, design(&nova)), (18, 1, Some(("Nova Lake", ""))));
        assert_eq!(design(&cpu("GenuineIntel", 0x13, 1)), Some(("Diamond Rapids", "")));
        assert_eq!(design(&cpu("AuthenticAMD", 0x1A, 8)), Some(("Zen 5 (Shimada Peak)", "4 nm (TSMC)")));
        assert!(design(&cpu("GenuineIntel", 0x12, 6)).is_none() && design(&cpu("HygonGenuine", 0x18, 4)).is_none());
        assert!(design(&cpu("AuthenticAMD", 0x2F, 1)).is_none() && design(&cpu("GenuineIntel", 6, 0xFE)).is_none());
        // Um processador que só conhece a folha 0.
        let old = read(&|leaf, _| if leaf == 0 { [0, 1, 2, 3] } else { [0; 4] });
        assert!(old.instructions.is_empty() && old.brand.is_empty());
    }

    #[test]
    fn nucleos_e_caches() {
        let mut bytes = Vec::new();
        let mut core = |class: u8, mask: u8| {
            let mut b = vec![0u8; 48];
            b[4] = 48;
            (b[9], b[32]) = (class, mask);
            bytes.extend(b);
        };
        core(1, 3);
        core(1, 12);
        core(0, 16);
        for (level, kind, size) in [(3u8, 0u32, 24u32 << 20), (1, 1, 32 << 10), (1, 2, 48 << 10), (1, 2, 48 << 10)] {
            let mut b = vec![0u8; 56];
            (b[0], b[4], b[8], b[9], b[10]) = (2, 56, level, 12, 64);
            b[12..16].copy_from_slice(&size.to_le_bytes());
            b[16..20].copy_from_slice(&kind.to_le_bytes());
            bytes.extend(b);
        }
        let found = layout(&bytes);
        assert_eq!((found.cores(), found.threads, found.classes.as_slice()), (3, 5, &[(1, 2, 4), (0, 1, 1)][..]));
        let caches: Vec<_> = found.caches.iter().map(|c| (c.level, c.kind, c.size >> 10, c.count)).collect();
        assert_eq!(caches, [(1, 2, 48, 2), (1, 1, 32, 1), (3, 0, 24 << 10, 1)]);
        assert_eq!(found.members, [(0, 1), (0, 1), (1, 1), (1, 1), (2, 0)]);
        assert!(found.shares.is_empty() && found.thirds.is_empty());
        assert_eq!(layout(&[1, 0, 0, 0, 200]), Layout::default());
        // Dois L3 de tamanhos diferentes, o segundo dos processadores 2 a 4.
        for (mask, size) in [(0b11100u8, 96u32 << 20), (0b11, 32 << 20)] {
            let mut b = vec![0u8; 56];
            (b[0], b[4], b[8], b[9], b[10], b[40]) = (2, 56, 3, 16, 64, mask);
            b[12..16].copy_from_slice(&size.to_le_bytes());
            bytes.extend(b);
        }
        let start = bytes.len() - 112;
        let two = layout(&[&bytes[..144], &bytes[start..]].concat());
        assert_eq!((two.shares, two.thirds), (vec![Some(0), Some(0), Some(1), Some(1), Some(1)], vec![32 << 20, 96 << 20]));
    }
}
