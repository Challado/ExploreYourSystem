//! Seção "Processador e placa-mãe": a ficha do processador, da placa-mãe, do BIOS
//! e de cada pente de memória, como as das placas de vídeo e dos discos.
//!
//! - **Agora** (a cada segundo): a frequência, o multiplicador, o uso, o que os
//!   sensores do processador informam e a memória em uso, do que `metrics` e
//!   `sensors` já leem.
//! - **O que não muda** (uma vez, numa thread à parte): a instrução CPUID
//!   (`cpu`), a tabela que o fabricante gravou no firmware (`smbios`), a
//!   disposição dos núcleos e dos caches e o que o registro sabe.
//!
//! Só há leituras, e nenhuma precisa de driver.

mod cpu;
mod smbios;

use std::sync::{Arc, Mutex};

use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, GetSystemFirmwareTable, RSMB, RelationAll};
use windows::Win32::System::Threading::{IsProcessorFeaturePresent, PROCESSOR_FEATURE_ID};

use crate::disks::Node;
use crate::extras::reg_value;
use crate::metrics::Metrics;
use crate::perf::{bytes, percent_text, thousands};
use crate::sections::{Data, Key, Row};
use crate::sensors::{self, Kind, Value};

#[derive(Clone, Debug, Default, PartialEq)]
struct Line {
    item: String,
    value: String,
    detail: String,
}

fn line(item: impl Into<String>, value: impl ToString, detail: impl Into<String>) -> Line {
    Line { item: item.into(), value: value.to_string(), detail: detail.into() }
}

fn yes_no(on: bool) -> &'static str {
    if on { "Sim" } else { "Não" }
}

const PROCESSOR: &str = "Processador";
const BOARD: &str = "Placa-mãe";
const MEMORY: &str = "Memória";

const NOW: &str = "Agora";
const IDENTITY: &str = "Identificação";
const CORES: &str = "Núcleos e caches";
const INSTRUCTIONS: &str = "Instruções";
const FEATURES: &str = "Recursos";
const PLATE: &str = "Placa e computador";
const BIOS: &str = "BIOS";
const SLOTS: &str = "Slots";
const PORTS: &str = "Conectores";
const SUMMARY: &str = "Resumo";
const MODULES: &str = "Pentes";

/// Os assuntos, na ordem em que aparecem.
const SUBJECTS: [(&str, &str); 12] = [
    (PROCESSOR, NOW),
    (PROCESSOR, IDENTITY),
    (PROCESSOR, CORES),
    (PROCESSOR, FEATURES),
    (PROCESSOR, INSTRUCTIONS),
    (BOARD, PLATE),
    (BOARD, BIOS),
    (BOARD, SLOTS),
    (BOARD, PORTS),
    (MEMORY, NOW),
    (MEMORY, SUMMARY),
    (MEMORY, MODULES),
];

/// Uma linha, com a parte do computador e o assunto dela.
type Entry = ((&'static str, &'static str), Line);

/// O que não muda.
#[derive(Default)]
struct Sheet {
    lines: Vec<Entry>,
    /// Cada pente de memória, com o nome do encaixe.
    modules: Vec<(String, Vec<Line>)>,
    /// O clock do barramento, em MHz, para o multiplicador.
    bus: f32,
}

struct State {
    sheet: Option<Arc<Sheet>>,
    loading: bool,
}

static STATE: Mutex<State> = Mutex::new(State { sheet: None, loading: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// F5: lê tudo de novo.
pub fn invalidate() {
    let mut state = state();
    if !state.loading {
        state.sheet = None;
    }
}

// --- O que se pergunta ao Windows ------------------------------------------------------------------

fn cpuid(leaf: u32, sub: u32) -> [u32; 4] {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::__cpuid_count;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::__cpuid_count;
    let found = __cpuid_count(leaf, sub);
    [found.eax, found.ebx, found.ecx, found.edx]
}

fn read_layout() -> cpu::Layout {
    let mut length = 0;
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationAll, None, &mut length);
        let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
        if length == 0 || GetLogicalProcessorInformationEx(RelationAll, Some(buffer.as_mut_ptr() as *mut _), &mut length).is_err() {
            return cpu::Layout::default();
        }
        let bytes: Vec<u8> = buffer.iter().flat_map(|cell| cell.to_ne_bytes()).take(length as usize).collect();
        cpu::layout(&bytes)
    }
}

/// A tabela SMBIOS e a versão dela.
fn read_smbios() -> (String, Vec<smbios::Item>) {
    let size = unsafe { GetSystemFirmwareTable(RSMB, 0, None) };
    let mut buffer = vec![0u8; size as usize];
    let got = unsafe { GetSystemFirmwareTable(RSMB, 0, Some(&mut buffer)) } as usize;
    // Um cabeçalho do Windows (oito bytes, com a versão) vem antes da tabela.
    match buffer.get(8..got.min(buffer.len())) {
        Some(table) => (format!("{}.{}", buffer[1], buffer[2]), smbios::parse(table)),
        None => Default::default(),
    }
}

/// Os dispositivos presentes no barramento PCI de uma classe ("CC_0600").
fn pci_devices(class: &str) -> Vec<(String, String)> {
    const ENUM: &str = "SYSTEM\\CurrentControlSet\\Enum\\PCI";
    let Some(root) = Key::open(HKEY_LOCAL_MACHINE, ENUM, KEY_WOW64_64KEY) else { return Vec::new() };
    let mut found = Vec::new();
    for model in root.subkeys() {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, &format!("{ENUM}\\{model}"), KEY_WOW64_64KEY) else { continue };
        for copy in key.subkeys() {
            let kinds = reg_value(HKEY_LOCAL_MACHINE, &format!("{ENUM}\\{model}\\{copy}"), "CompatibleIDs");
            if !kinds.to_uppercase().contains(class) {
                continue;
            }
            if let Some(node) = Node::by_id(&format!("PCI\\{model}\\{copy}")) {
                found.push((node.name(), model.split('&').take(2).collect::<Vec<_>>().join("&")));
            }
        }
    }
    found.retain(|(name, _)| !name.is_empty());
    found.sort();
    found.dedup();
    found
}

// --- A ficha --------------------------------------------------------------------------------------------

/// Um tamanho exato de memória ou de cache: "48 KB", "24 MB", "16 GB".
fn exact(size: u64) -> String {
    let (value, unit) = if size >= 1 << 40 && size.is_multiple_of(1 << 40) { (size >> 40, "TB") } else if size >= 1 << 30 && size.is_multiple_of(1 << 30) { (size >> 30, "GB") } else if size >= 1 << 20 && size.is_multiple_of(1 << 20) { (size >> 20, "MB") } else { (size >> 10, "KB") };
    format!("{} {unit}", thousands(value))
}

fn mhz(value: u32) -> String {
    format!("{} MHz", thousands(value as u64))
}

fn processor_lines(cpu: &cpu::Cpu, layout: &cpu::Layout, sockets: &[&smbios::Item], add: &mut dyn FnMut(&'static str, Line)) {
    let name = if cpu.brand.is_empty() { reg_value(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString") } else { cpu.brand.clone() };
    add(IDENTITY, line("Nome", name, ""));
    if let Some((design, process)) = cpu::design(cpu) {
        add(IDENTITY, line("Codinome", design, "o projeto, pelo modelo do processador"));
        add(IDENTITY, line("Processo de fabricação", process, ""));
    }
    let maker = match cpu.vendor.as_str() {
        "GenuineIntel" => "Intel",
        "AuthenticAMD" => "AMD",
        "HygonGenuine" => "Hygon",
        "CentaurHauls" | "  Shanghai  " | "Shanghai" => "Zhaoxin / VIA",
        other => other,
    };
    add(IDENTITY, line("Fabricante", maker, &cpu.vendor));
    add(IDENTITY, line("Família, modelo e revisão", format!("{} / {} / {}", cpu.family, cpu.model, cpu.stepping), format!("CPUID {:08X}: família {:X}h, modelo {:X}h", cpu.signature, cpu.family, cpu.model)));
    if let Some(microcode) = microcode() {
        add(IDENTITY, line("Microcódigo", format!("0x{microcode:X}"), "a correção que o BIOS ou o Windows carregou nele"));
    }
    for (index, item) in sockets.iter().enumerate() {
        let label = |name: &str| if sockets.len() > 1 { format!("{name} ({})", index + 1) } else { name.to_string() };
        let place = item.text(4);
        let socket = item.byte(0x19).map_or("", smbios::socket);
        if !place.is_empty() || !socket.is_empty() {
            let (value, detail) = if socket.is_empty() { (place, String::new()) } else { (socket.to_string(), place) };
            add(IDENTITY, line(label("Soquete"), value, detail));
        }
        if let Some(raw) = item.byte(0x11).filter(|raw| raw & 0x80 != 0 && raw & 0x7F != 0) {
            add(IDENTITY, line(label("Tensão declarada"), format!("{:.1} V", (raw & 0x7F) as f32 / 10.0).replace('.', ","), "a que o BIOS anotou ao ligar"));
        }
        for (name, at) in [("Número de série do processador", 0x20), ("Código do processador", 0x22)] {
            let text = item.text(at);
            if !text.is_empty() {
                add(IDENTITY, line(label(name), text, ""));
            }
        }
    }
    // Os que não a declaram: a que o Windows mediu ao ligar.
    let measured = || reg_value(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "~MHz").parse().unwrap_or(0);
    let base = if cpu.base > 0 { cpu.base } else { measured() };
    if base > 0 {
        add(IDENTITY, line("Frequência base", mhz(base), if cpu.base > 0 { "a garantida pelo fabricante" } else { "a que o Windows mediu ao ligar" }));
    }
    if cpu.max > 0 {
        add(IDENTITY, line("Frequência máxima", mhz(cpu.max), "com um núcleo só, quando há folga"));
    }
    if !cpu.hypervisor.is_empty() {
        let why = if cpu.own_hypervisor { "o próprio Windows o usa (isolamento de núcleo, WSL 2)" } else { "o Windows está numa máquina virtual" };
        add(IDENTITY, line("Hipervisor", cpu::host(&cpu.hypervisor), why));
    }

    // Núcleos e caches.
    if layout.packages > 1 {
        add(CORES, line("Processadores instalados", layout.packages, ""));
    }
    if layout.cores() > 0 {
        add(CORES, line("Núcleos", layout.cores(), ""));
        if layout.classes.len() > 1 {
            for (index, (_, cores, threads)) in layout.classes.iter().enumerate() {
                let name = if index == 0 { "Núcleos de desempenho (P)" } else { "Núcleos de eficiência (E)" };
                let name = if index > 1 { format!("{name} — {}", index) } else { name.to_string() };
                add(CORES, line(name, *cores, format!("{threads} processadores lógicos")));
            }
        }
        add(CORES, line("Processadores lógicos", layout.threads, if layout.threads > layout.cores() { "cada núcleo atende duas linhas de execução (SMT, Hyper-Threading)" } else { "" }));
    }
    if layout.nodes > 1 {
        add(CORES, line("Nós de memória (NUMA)", layout.nodes, ""));
    }
    for cache in &layout.caches {
        let level = cache.level;
        let name = match cache.kind {
            1 => format!("Cache L{level} de instruções"),
            2 => format!("Cache L{level} de dados"),
            3 => format!("Cache L{level} de micro-operações"),
            _ => format!("Cache L{level}"),
        };
        // Num híbrido, cada tipo de núcleo tem caches do seu tamanho.
        let twin = layout.caches.iter().filter(|other| (other.level, other.kind) == (cache.level, cache.kind)).count() > 1;
        let name = if twin { format!("{name} ({})", exact(cache.size as u64)) } else { name };
        let ways = if cache.ways == 0xFF { "totalmente associativo".to_string() } else { format!("{} vias", cache.ways) };
        let value = if cache.count > 1 { format!("{} × {}", cache.count, exact(cache.size as u64)) } else { exact(cache.size as u64) };
        add(CORES, line(name, value, format!("{ways}, linhas de {} bytes; {} ao todo", cache.line, exact(cache.size as u64 * cache.count as u64))));
    }
    if cpu.address.0 > 0 {
        add(CORES, line("Endereços de memória", format!("{} bits", cpu.address.0), format!("físicos, até {}; {} bits virtuais", exact(1u64 << cpu.address.0.min(63)), cpu.address.1)));
    }

    // Recursos e instruções.
    let feature = |id: u32| unsafe { IsProcessorFeaturePresent(PROCESSOR_FEATURE_ID(id)) }.as_bool();
    // PF_VIRT_FIRMWARE_ENABLED. Com o Hyper-V em uso o Windows responde que não.
    let firmware = yes_no(cpu.own_hypervisor || feature(21));
    for (name, on, why) in &cpu.features {
        add(FEATURES, line(*name, yes_no(*on), *why));
        if name.starts_with("Virtualização") && *on {
            add(FEATURES, line("Virtualização ligada no BIOS", firmware, ""));
        }
    }
    if !cpu.instructions.is_empty() {
        for (family, member) in FAMILIES {
            let list: Vec<&str> = cpu.instructions.iter().copied().filter(|name| member(name)).collect();
            if !list.is_empty() {
                // Na linha do AVX-512 o começo do nome é sempre o mesmo.
                let short: Vec<&str> = list.iter().map(|name| name.strip_prefix("AVX-512").unwrap_or(name)).collect();
                add(INSTRUCTIONS, line(family, list.len(), short.join(", ")));
            }
        }
    }
}

/// As famílias de instruções, uma por linha.
const FAMILIES: [(&str, fn(&str) -> bool); 6] = [
    ("Vetoriais de 64 e 128 bits", |name| ["MMX", "3DNow!", "FMA4", "XOP"].contains(&name) || name.starts_with("SSE") || name == "SSSE3"),
    ("Vetoriais de 256 bits", |name| ["AVX", "AVX2", "AVX-VNNI", "FMA3", "F16C"].contains(&name)),
    ("Vetoriais de 512 bits (AVX-512)", |name| name.starts_with("AVX-512") || name == "AVX10"),
    ("Matrizes (IA)", |name| name.starts_with("AMX")),
    ("Criptografia", |name| ["AES", "VAES", "PCLMULQDQ", "VPCLMULQDQ", "GFNI", "RDRAND", "RDSEED"].contains(&name) || name.starts_with("SHA")),
    ("Gerais", |name| ["x86-64", "BMI1", "BMI2", "TBM", "ADX", "POPCNT", "LZCNT", "MOVBE", "CMPXCHG16B", "TSX", "WAITPKG", "APX"].contains(&name)),
];

/// A revisão do microcódigo em uso: nos Windows novos, na metade de cima.
fn microcode() -> Option<u32> {
    let key = Key::open(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", KEY_WOW64_64KEY)?;
    let (_, _, data) = key.values().into_iter().find(|(name, ..)| name.eq_ignore_ascii_case("Update Revision"))?;
    revision(&data)
}

/// Tudo zero ou tudo um é o processador sem dizer qual: numa máquina virtual, é o comum.
fn revision(data: &[u8]) -> Option<u32> {
    let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).filter(|word| !matches!(*word, 0 | u32::MAX));
    word(4).or(word(0))
}

fn board_lines(version: &str, items: &[smbios::Item], add: &mut dyn FnMut(&'static str, Line)) {
    let first = |kind: u8| items.iter().find(|item| item.kind == kind);
    let mut texts = |subject, item: Option<&smbios::Item>, fields: &[(&str, usize)]| {
        for (label, at) in fields {
            let text = item.map(|item| item.text(*at)).unwrap_or_default();
            if !text.is_empty() {
                add(subject, line(*label, text, ""));
            }
        }
    };
    texts(PLATE, first(2), &[("Fabricante da placa-mãe", 4), ("Placa-mãe", 5), ("Versão da placa-mãe", 6), ("Número de série da placa-mãe", 7)]);
    texts(PLATE, first(1), &[("Fabricante do computador", 4), ("Computador", 5), ("Família do computador", 0x1A), ("Versão do computador", 6), ("Código do modelo (SKU)", 0x19), ("Número de série do computador", 7)]);
    if let Some(kind) = first(3).and_then(|item| item.byte(5)).map(smbios::chassis).filter(|kind| !kind.is_empty()) {
        add(PLATE, line("Gabinete", kind, ""));
    }
    // A ponte do processador e a do chipset, com o nome que o driver dá.
    for (class, label) in [("CC_0600", "Ponte do processador"), ("CC_0601", "Chipset")] {
        for (index, (name, id)) in pci_devices(class).into_iter().take(4).enumerate() {
            add(PLATE, line(if index == 0 { label.to_string() } else { format!("{label} ({})", index + 1) }, name, id));
        }
    }
    if let Some(tpm) = first(43) {
        let vendor: String = (4..8).filter_map(|at| tpm.byte(at)).filter(|c| c.is_ascii_graphic()).map(char::from).collect();
        add(PLATE, line("TPM", format!("{}.{}", tpm.byte(8).unwrap_or(0), tpm.byte(9).unwrap_or(0)), if vendor.is_empty() { String::new() } else { format!("fabricante {vendor}") }));
    }

    if let Some(bios) = first(0) {
        for (label, at) in [("Fabricante do BIOS", 4), ("Versão do BIOS", 5), ("Data do BIOS", 8)] {
            let text = bios.text(at);
            if !text.is_empty() {
                // A data vem como mês/dia/ano.
                add(BIOS, line(label, if at == 8 { day_first(&text) } else { text }, ""));
            }
        }
        for (label, at) in [("Revisão do BIOS", 0x14), ("Revisão do controlador embarcado", 0x16)] {
            if let (Some(major), Some(minor)) = (bios.byte(at).filter(|v| *v != 0xFF), bios.byte(at + 1).filter(|v| *v != 0xFF))
                && (major, minor) != (0, 0)
            {
                add(BIOS, line(label, format!("{major}.{minor}"), ""));
            }
        }
        let size = match bios.byte(9) {
            Some(0xFF) => bios.word(0x18).map(|raw| (raw as u64 & 0x3FFF) << if raw >> 14 == 1 { 30 } else { 20 }),
            Some(blocks) => Some((blocks as u64 + 1) << 16),
            None => None,
        };
        if let Some(size) = size.filter(|size| *size > 1 << 16) {
            add(BIOS, line("Tamanho do BIOS", exact(size), "o chip da placa-mãe em que ele está gravado"));
        }
        if let Some(flags) = bios.byte(0x13) {
            add(BIOS, line("Suporta UEFI", yes_no(flags & 8 != 0), ""));
        }
    }
    let control = "SYSTEM\\CurrentControlSet\\Control";
    let boot = match reg_value(HKEY_LOCAL_MACHINE, control, "PEFirmwareType").as_str() {
        "1" => "BIOS antigo (legado)",
        "2" => "UEFI",
        _ => "",
    };
    if !boot.is_empty() {
        add(BIOS, line("O Windows iniciou por", boot, ""));
    }
    let secure = reg_value(HKEY_LOCAL_MACHINE, &format!("{control}\\SecureBoot\\State"), "UEFISecureBootEnabled");
    if !secure.is_empty() {
        add(BIOS, line("Inicialização segura", if secure == "1" { "Ligada" } else { "Desligada" }, "só carrega um sistema assinado"));
    }
    if !version.is_empty() {
        add(BIOS, line("Tabela SMBIOS", version, "de onde vêm os dados da placa-mãe, do BIOS e dos pentes"));
    }

    let mut names = Vec::new();
    for item in items.iter().filter(|item| item.kind == 9) {
        let kind = item.byte(5).map(smbios::slot).unwrap_or_default();
        let name = item.text(4);
        if kind.is_empty() && name.is_empty() {
            continue;
        }
        let state = match item.byte(7) {
            Some(3) => "livre",
            Some(4) => "em uso",
            Some(5) => "indisponível",
            _ => "",
        };
        names.push((if name.is_empty() { kind.clone() } else { name }, kind, state));
    }
    for (name, (_, kind, state)) in crate::sections::tell_apart(names.iter().map(|(name, ..)| name.clone()).collect()).into_iter().zip(&names) {
        add(SLOTS, line(name, if kind.is_empty() { "Outro" } else { kind }, *state));
    }
    let ports: Vec<(String, &str)> = items
        .iter()
        .filter(|item| item.kind == 8)
        .map(|item| (Some(item.text(6)).filter(|name| !name.is_empty()).unwrap_or_else(|| item.text(4)), item.byte(8).map_or("", smbios::port)))
        .filter(|(name, _)| !name.is_empty())
        .collect();
    for (name, (_, kind)) in crate::sections::tell_apart(ports.iter().map(|(name, _)| name.clone()).collect()).into_iter().zip(&ports) {
        add(PORTS, line(name, if kind.is_empty() { "Outro" } else { kind }, ""));
    }
}

/// "03/25/2024" (mês/dia/ano) → "25/03/2024".
fn day_first(text: &str) -> String {
    match text.split('/').collect::<Vec<_>>()[..] {
        [month, day, year] if month.len() == 2 && day.len() == 2 => format!("{day}/{month}/{year}"),
        _ => text.to_string(),
    }
}

/// Os pentes: o resumo de todos e a ficha de cada um.
fn memory_lines(items: &[smbios::Item]) -> (Vec<Line>, Vec<(String, Vec<Line>)>) {
    let modules: Vec<smbios::Module> = items.iter().filter(|item| item.kind == 17).map(smbios::module).collect();
    let present: Vec<&smbios::Module> = modules.iter().filter(|m| m.size > 0).collect();
    let mut out = Vec::new();
    if present.is_empty() {
        return (out, Vec::new());
    }
    let total: u64 = present.iter().map(|m| m.size).sum();
    let kinds = |pick: fn(&smbios::Module) -> &'static str| {
        let mut list: Vec<&str> = present.iter().map(|m| pick(m)).filter(|name| !name.is_empty()).collect();
        list.dedup();
        list.join(", ")
    };
    out.push(line("Memória instalada", exact(total), kinds(|m| m.form)));
    let kind = kinds(|m| m.kind);
    if !kind.is_empty() {
        out.push(line("Tipo", kind, ""));
    }
    let speeds: Vec<u32> = present.iter().map(|m| if m.speed > 0 { m.speed } else { m.rated }).filter(|speed| *speed > 0).collect();
    let (slowest, rated) = (speeds.iter().copied().min().unwrap_or(0), present.iter().map(|m| m.rated).min().unwrap_or(0));
    if slowest > 0 {
        let note = if rated > slowest { format!("os pentes alcançam {} MT/s: veja o perfil XMP ou EXPO no BIOS", thousands(rated as u64)) } else { String::new() };
        out.push(line("Velocidade", format!("{} MT/s", thousands(slowest as u64)), note));
        out.push(line("Clock da memória", mhz(slowest / 2), "a memória DDR transfere duas vezes por ciclo"));
    }
    let channels = smbios::channels(&modules);
    if channels > 0 {
        out.push(line("Canais em uso", channels, "pelo nome que a placa-mãe dá a cada encaixe"));
        // Cada canal leva 64 bits; os do DDR5 são metade disso, aos pares.
        let width = present.iter().map(|m| m.width).filter(|bits| *bits > 0).max().unwrap_or(64);
        if slowest > 0 {
            out.push(line("Largura de banda máxima", format!("{}/s", sensors::amount(slowest as f64 * 1e6 * width as f64 / 8.0 * channels as f64)), "de todos os canais juntos, na teoria"));
        }
    }
    out.push(line("Tempos (CL, tRCD, tRP, tRAS)", "não informados pelo Windows", "ficam num chip do pente que só responde a quem escreve no barramento da placa-mãe, e este programa só lê"));
    out.push(line("Encaixes ocupados", format!("{} de {}", present.len(), modules.len()), ""));
    let board = items.iter().find(|item| item.kind == 16 && item.byte(5) == Some(3));
    if let Some(board) = board {
        let limit = match board.dword(7) {
            Some(0x8000_0000) => board.qword(0x0F).unwrap_or(0),
            kilobytes => (kilobytes.unwrap_or(0) as u64) << 10,
        };
        if limit >= total {
            out.push(line("Máximo que a placa-mãe aceita", exact(limit), "segundo o fabricante"));
        }
        let correction = match board.byte(6) {
            Some(3) => "Não tem",
            Some(4) => "Paridade",
            Some(5) => "Corrige um bit (ECC)",
            Some(6) => "Corrige vários bits (ECC)",
            _ => "",
        };
        if !correction.is_empty() {
            out.push(line("Correção de erros", correction, ""));
        }
    }
    // Vários encaixes podem ter o mesmo nome em bancos diferentes.
    let names = modules.iter().enumerate().map(|(i, m)| if m.locator.is_empty() { format!("Encaixe {}", i + 1) } else { m.locator.clone() }).collect();
    let sheets = crate::sections::tell_apart(names).into_iter().zip(&modules).map(|(name, m)| (name, module_lines(m))).collect();
    (out, sheets)
}

fn module_lines(m: &smbios::Module) -> Vec<Line> {
    let mut out = Vec::new();
    if m.size == 0 {
        out.push(line("Capacidade", "vazio", &m.bank));
        return out;
    }
    out.push(line("Capacidade", exact(m.size), &m.bank));
    let mut add = |item: &str, value: String, detail: &str| {
        if !value.is_empty() {
            out.push(line(item, value, detail));
        }
    };
    add("Tipo", [m.kind, m.form].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" "), if m.registered { "com registrador" } else { "" });
    add("Fabricante", m.maker.clone(), "");
    add("Modelo", m.part.clone(), "");
    add("Número de série", m.serial.clone(), "");
    let speed = |value: u32| if value > 0 { format!("{} MT/s", thousands(value as u64)) } else { String::new() };
    add("Velocidade agora", speed(m.speed), "");
    add("Velocidade do pente", speed(m.rated), "a que ele alcança, segundo o BIOS");
    let transfer = if m.speed > 0 { m.speed } else { m.rated };
    if transfer > 0 && m.width > 0 {
        add("Largura de banda", format!("{}/s", sensors::amount(transfer as f64 * 1e6 * m.width as f64 / 8.0)), "");
    }
    add("Ranks", if m.ranks > 0 { m.ranks.to_string() } else { String::new() }, "conjuntos de chips que o pente apresenta");
    add("Largura", if m.width > 0 { format!("{} bits", m.width) } else { String::new() }, if m.total_width > m.width { "mais os bits da correção de erros" } else { "" });
    let volts = |mv: u32| format!("{:.2} V", mv as f32 / 1000.0).replace('.', ",");
    let range = if m.range.0 > 0 && m.range.1 > m.range.0 { format!("aceita de {} a {}", volts(m.range.0), volts(m.range.1)) } else { String::new() };
    add("Tensão", if m.millivolts > 0 { volts(m.millivolts) } else { String::new() }, &range);
    out
}

fn gather() -> Sheet {
    let mut cpu = cpu::read(&cpuid);
    let layout = read_layout();
    let (version, items) = read_smbios();
    cpu.own_hypervisor &= !smbios::virtual_machine(&items);
    let sockets: Vec<&smbios::Item> = items.iter().filter(|item| item.kind == 4 && item.byte(0x18).is_none_or(|status| status & 0x40 != 0)).collect();
    let mut sheet = Sheet::default();
    processor_lines(&cpu, &layout, &sockets, &mut |subject, l| sheet.lines.push(((PROCESSOR, subject), l)));
    board_lines(&version, &items, &mut |subject, l| sheet.lines.push(((BOARD, subject), l)));
    let (summary, modules) = memory_lines(&items);
    sheet.lines.extend(summary.into_iter().map(|l| ((MEMORY, SUMMARY), l)));
    sheet.modules = modules;
    // O barramento que o processador declara; senão, o que o BIOS anotou.
    let declared = sockets.first().and_then(|item| item.word(0x12)).unwrap_or(0) as u32;
    sheet.bus = [cpu.bus, declared].into_iter().find(|mhz| (60..=400).contains(mhz)).unwrap_or(0) as f32;
    sheet
}

// --- A seção -----------------------------------------------------------------------------------------

/// O que muda a cada segundo.
fn live(m: &Metrics, bus: f32) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut add = |part, l: Line| out.push(((part, NOW), l));
    add(PROCESSOR, line("Uso", percent_text(m.cpu as f64), ""));
    if m.mhz > 0 {
        let fastest = m.core_mhz.iter().copied().max().unwrap_or(0);
        add(PROCESSOR, line("Frequência média", mhz(m.mhz), ""));
        add(PROCESSOR, line("Núcleo mais rápido", mhz(fastest), format!("a maior já vista foi {}", mhz(m.mhz_max.max(fastest)))));
        if bus > 0.0 {
            let times = |mhz: u32| format!("× {:.1}", mhz as f32 / bus).replace('.', ",");
            add(PROCESSOR, line("Multiplicador", times(fastest), format!("sobre o barramento de {}", mhz(bus as u32))));
        }
    }
    for reading in sensors::processor_readings() {
        let value = match &reading.value {
            Value::Number(value) => reading.kind.text(*value),
            Value::Text(text) => text.clone(),
        };
        // O aviso de que falta o driver fala do menu da outra página.
        if reading.name == "Leitura direta" {
            add(PROCESSOR, line(reading.name, value, "as temperaturas dos núcleos e o consumo pedem o driver PawnIO: veja na seção Sensores"));
            continue;
        }
        // Aqui não há coluna que diga o que cada um mede.
        let name = &reading.name;
        let item = match reading.kind {
            Kind::Temperature => format!("Temperatura: {name}"),
            Kind::Power => format!("Consumo: {name}"),
            Kind::Voltage => format!("Tensão: {name}"),
            _ => name.clone(),
        };
        add(PROCESSOR, line(item, value, reading.detail));
    }
    for (index, value) in m.core_mhz.iter().enumerate().filter(|_| m.mhz > 0) {
        add(PROCESSOR, line(format!("Processador lógico {}", index + 1), mhz(*value), if bus > 0.0 { format!("× {:.1}", *value as f32 / bus).replace('.', ",") } else { String::new() }));
    }
    if m.mem_total > 0 {
        let share = |used: u64| percent_text(used as f64 * 100.0 / m.mem_total as f64);
        add(MEMORY, line("Memória em uso", bytes(m.mem_used as f64), share(m.mem_used)));
        add(MEMORY, line("Memória disponível", bytes(m.mem_total.saturating_sub(m.mem_used) as f64), format!("de {} que o Windows pode usar", bytes(m.mem_total as f64))));
    }
    out
}

/// Junta as linhas, na ordem dos assuntos.
fn arrange(live: Vec<Entry>, sheet: &Sheet) -> Data {
    let mut data = Data::default();
    let push = |data: &mut Data, group: usize, scope: &str, l: &Line| {
        data.rows.push(Row { key: format!("hw|{scope}|{}", l.item), cells: vec![l.item.clone(), l.value.clone(), l.detail.clone()], icon: String::new(), group });
    };
    for subject in SUBJECTS {
        let (part, name) = subject;
        if name == MODULES {
            for (place, lines) in &sheet.modules {
                let group = data.group(format!("{part} — {name} — {place}"), &[part, name, place]);
                lines.iter().for_each(|l| push(&mut data, group, &format!("{name}|{place}"), l));
            }
            continue;
        }
        let mut group = None;
        for (_, l) in live.iter().chain(&sheet.lines).filter(|(of, _)| *of == subject) {
            let group = *group.get_or_insert_with(|| data.group(format!("{part} — {name}"), &[part, name]));
            push(&mut data, group, &format!("{part}|{name}"), l);
        }
    }
    data
}

/// "Parte — assunto": a parte do computador.
pub fn part_of(title: &str) -> String {
    title.split(" — ").next().unwrap_or(title).to_string()
}

/// "Parte — assunto": o assunto.
pub fn subject_of(title: &str) -> String {
    title.split(" — ").nth(1).unwrap_or(title).to_string()
}

pub fn section(m: &Metrics) -> Data {
    sensors::watch();
    let sheet = {
        let mut state = state();
        if state.sheet.is_none() && !state.loading {
            state.loading = true;
            std::thread::spawn(|| {
                let sheet = Arc::new(gather());
                let mut state = crate::hardware::state();
                (state.sheet, state.loading) = (Some(sheet), false);
            });
        }
        state.sheet.clone()
    };
    match sheet {
        Some(sheet) => arrange(live(m, sheet.bus), &sheet),
        None => Data { pending: true, ..Default::default() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assuntos_em_ordem_e_cada_pente_no_seu_no() {
        let sheet = Sheet {
            lines: vec![((MEMORY, SUMMARY), line("Tipo", "DDR4", "")), ((PROCESSOR, IDENTITY), line("Nome", "X", ""))],
            modules: vec![("A1".into(), vec![line("Capacidade", "16 GB", "")]), ("B1".into(), vec![line("Capacidade", "vazio", "")])],
            bus: 100.0,
        };
        let data = arrange(vec![((PROCESSOR, NOW), line("Uso", "3 %", ""))], &sheet);
        let paths: Vec<String> = (0..data.groups.len()).map(|group| data.path(group).join(">")).collect();
        assert_eq!(paths, ["Processador>Agora", "Processador>Identificação", "Memória>Resumo", "Memória>Pentes>A1", "Memória>Pentes>B1"]);
        let keys: std::collections::HashSet<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys.len(), data.rows.len());
        assert_eq!([part_of(&data.groups[4]), subject_of(&data.groups[4])], [MEMORY, MODULES]);
    }

    #[test]
    fn textos() {
        assert_eq!([exact(48 << 10), exact(1280 << 10), exact(24 << 20), exact(16 << 30)], ["48 KB", "1.280 KB", "24 MB", "16 GB"]);
        assert_eq!([day_first("03/25/2024"), day_first("2024-03-25")], ["25/03/2024", "2024-03-25"]);
        assert_eq!((revision(&[0, 0, 0, 0, 0x4E, 0, 0, 0]), revision(&[0x25, 0, 0, 0]), revision(&[0; 8])), (Some(0x4E), Some(0x25), None));
        assert_eq!(revision(&[0xFF; 8]), None);
    }

    /// Toda instrução que o programa conhece cai numa família, e numa só.
    #[test]
    fn instrucoes_nas_familias() {
        let all = cpu::read(&|leaf, _| if leaf == 0x8000_0000 { [0x8000_0020, 0, 0, 0] } else { [u32::MAX; 4] });
        assert!(all.instructions.len() > 50);
        for name in all.instructions {
            assert_eq!(FAMILIES.iter().filter(|(_, member)| member(name)).count(), 1, "{name}");
        }
    }

    /// Lê o computador em que o teste roda e o mostra (`--nocapture`).
    #[test]
    fn computador_desta_maquina() {
        let sheet = gather();
        for ((part, subject), l) in &sheet.lines {
            println!("{part} · {subject} · {} = {} ({})", l.item, l.value, l.detail);
        }
        for (name, lines) in &sheet.modules {
            lines.iter().for_each(|l| println!("{name} · {} = {} ({})", l.item, l.value, l.detail));
        }
        assert!(sheet.lines.iter().any(|((part, subject), _)| (*part, *subject) == (PROCESSOR, INSTRUCTIONS)));
    }
}
