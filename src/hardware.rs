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
//! - **O que só o driver opcional alcança** (`kernel`): os tempos da memória
//!   (`dram`), os limites do processador e, se a pessoa permitir, o chip de cada
//!   pente (`spd`).
//!
//! Só há leituras, e sem o driver falta apenas a última parte.

mod cpu;
pub(crate) mod dram;
pub mod faults;
mod guards;
mod power;
mod smbios;
pub(crate) mod spd;

use std::sync::{Arc, Mutex};

use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::Win32::System::SystemInformation::{ACPI, EnumSystemFirmwareTables, GetLogicalProcessorInformationEx, GetSystemFirmwareTable, RSMB, RelationAll};
use windows::Win32::System::Threading::{IsProcessorFeaturePresent, PROCESSOR_FEATURE_ID};

use crate::disks::Node;
use crate::extras::reg_value;
use crate::metrics::Metrics;
use crate::perf::{bytes, percent_text, thousands};
use crate::sections::{Data, Key, Row};
use crate::sensors::{self, Class, Kind, Reading, Value};
use crate::{compat, kernel};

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
const POWER: &str = "Energia";
const GUARDS: &str = "Proteções";
const PLATE: &str = "Placa e computador";
const BIOS: &str = "BIOS";
const SLOTS: &str = "Slots";
const PORTS: &str = "Conectores";
const SOLDERED: &str = "Dispositivos na placa";
const PCI: &str = "Dispositivos PCI";
const TIMINGS: &str = "Tempos";
const SUMMARY: &str = "Resumo";
const MODULES: &str = "Pentes";

/// Os assuntos, na ordem em que aparecem.
const SUBJECTS: [(&str, &str); 18] = [
    (PROCESSOR, NOW),
    (PROCESSOR, IDENTITY),
    (PROCESSOR, CORES),
    (PROCESSOR, FEATURES),
    (PROCESSOR, INSTRUCTIONS),
    (PROCESSOR, POWER),
    (PROCESSOR, GUARDS),
    (BOARD, NOW),
    (BOARD, PLATE),
    (BOARD, BIOS),
    (BOARD, SLOTS),
    (BOARD, SOLDERED),
    (BOARD, PORTS),
    (BOARD, PCI),
    (MEMORY, NOW),
    (MEMORY, SUMMARY),
    (MEMORY, TIMINGS),
    (MEMORY, MODULES),
];

/// Uma linha, com a parte do computador e o assunto dela.
type Entry = ((&'static str, &'static str), Line);

/// O que não muda.
#[derive(Default)]
struct Sheet {
    lines: Vec<Entry>,
    /// Cada pente de memória, com o nome do encaixe.
    modules: Vec<Module>,
    /// O clock do barramento, em MHz, para o multiplicador.
    bus: f32,
    /// Cada processador lógico: o núcleo e se é dos de desempenho (`None` = só há um tipo).
    members: Vec<(u32, Option<bool>)>,
    /// A memória que os pentes somam, em bytes.
    installed: u64,
}

/// Um encaixe de memória e o que o BIOS diz do pente dele.
#[derive(Default)]
struct Module {
    place: String,
    /// Vazio: não há pente.
    present: bool,
    serial: String,
    lines: Vec<Line>,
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

/// Os nomes das tabelas ACPI que o BIOS entregou ("FACP", "DMAR"…), sem repetir.
fn acpi_tables() -> Vec<String> {
    let size = unsafe { EnumSystemFirmwareTables(ACPI, None) } as usize;
    let mut buffer = vec![0u8; size];
    let got = unsafe { EnumSystemFirmwareTables(ACPI, Some(&mut buffer)) } as usize;
    let names = buffer[..got.min(size)].as_chunks::<4>().0.iter().map(|name| String::from_utf8_lossy(name).trim().to_string());
    let mut out: Vec<String> = names.filter(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic())).collect();
    out.sort();
    out.dedup();
    out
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

/// Um dispositivo presente no barramento PCI.
struct Pci {
    node: Node,
    name: String,
    /// "VEN_8086&DEV_1234", e a revisão.
    id: String,
    revision: u32,
    /// Classe e subclasse: 0x0600 é a ponte do processador.
    class: u32,
}

/// O que cada classe do barramento PCI é.
fn pci_class(class: u32) -> &'static str {
    match (class >> 8, class & 0xFF) {
        (1, 8) => "NVMe",
        (1, 6) => "SATA",
        (1, 4) => "RAID",
        (1, _) => "Armazenamento",
        (2, _) | (0x0D, _) => "Rede",
        (3, _) => "Vídeo",
        (4, 1 | 3) => "Áudio",
        (4, _) => "Multimídia",
        (5, _) => "Memória",
        (6, 0) => "Ponte do processador",
        (6, 1) => "Chipset",
        (6, 4) => "Porta PCI Express",
        (6, _) => "Ponte",
        (7, _) => "Comunicação",
        (8, _) => "Sistema",
        (9, _) => "Entrada",
        (0x0B, _) => "Processador",
        (0x0C, 3) => "USB",
        (0x0C, 5) => "SMBus",
        (0x0C, _) => "Barramento serial",
        (0x10, _) => "Criptografia",
        (0x11, _) => "Processamento de sinais",
        (0x12, _) => "Acelerador",
        _ => "Outro",
    }
}

/// O número depois de uma marca, em hexadecimal: "…&CC_0600" → 0x0600.
fn after(text: &str, mark: &str, digits: usize) -> Option<u32> {
    let start = text.find(mark)? + mark.len();
    u32::from_str_radix(text.get(start..start + digits)?, 16).ok()
}

fn pci_devices() -> Vec<Pci> {
    const ENUM: &str = "SYSTEM\\CurrentControlSet\\Enum\\PCI";
    let Some(root) = Key::open(HKEY_LOCAL_MACHINE, ENUM, KEY_WOW64_64KEY) else { return Vec::new() };
    let mut found = Vec::new();
    for model in root.subkeys() {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, &format!("{ENUM}\\{model}"), KEY_WOW64_64KEY) else { continue };
        for copy in key.subkeys() {
            let kinds = reg_value(HKEY_LOCAL_MACHINE, &format!("{ENUM}\\{model}\\{copy}"), "CompatibleIDs");
            let Some(class) = after(&kinds.to_uppercase(), "CC_", 4) else { continue };
            if let Some(node) = Node::by_id(&format!("PCI\\{model}\\{copy}")) {
                let id = model.split('&').take(2).collect::<Vec<_>>().join("&");
                found.push(Pci { name: Some(node.name()).filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone()), node, id, revision: after(&model, "REV_", 2).unwrap_or(0), class });
            }
        }
    }
    found.sort_by_cached_key(|pci| (pci.node.place(), pci.name.clone()));
    found
}

fn pci_lines(devices: &[Pci]) -> Vec<Line> {
    let names = crate::sections::tell_apart(devices.iter().map(|pci| pci.name.clone()).collect());
    let one = |(name, pci): (String, &Pci)| {
        let mut parts = Vec::new();
        if let [Some((now, _)), most] = pci.node.pci_link() {
            // O que chega a mais do que usa agora pode estar economizando, ou num slot menor.
            parts.push(match most {
                Some((most, _)) if most != now => format!("{now}; aceita até {most}"),
                _ => now,
            });
        }
        if let Some((bus, device, function)) = pci.node.place() {
            parts.push(format!("barramento {bus}, dispositivo {device}, função {function}"));
        }
        parts.push(pci.id.clone());
        parts.push(format!("revisão {:02X}", pci.revision));
        line(name, pci_class(pci.class), parts.join("; "))
    };
    names.into_iter().zip(devices).map(one).collect()
}

/// O módulo de segurança (TPM), como o Windows o vê; vazio sem um, ou sem administrador.
fn tpm() -> Vec<Line> {
    let rows = crate::wmi::query(r"root\cimv2\Security\MicrosoftTpm", "SELECT * FROM Win32_Tpm", 1).unwrap_or_default();
    let Some(row) = rows.first() else { return Vec::new() };
    let get = |name: &str| row.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value.trim());
    let version = get("SpecVersion").split(',').next().unwrap_or("").trim().to_string();
    if version.is_empty() {
        return Vec::new();
    }
    let maker = [get("ManufacturerIdTxt"), get("ManufacturerVersion")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    let on = |name: &str| matches!(get(name).to_lowercase().as_str(), "true" | "sim" | "1" | "-1");
    vec![line("TPM", version, if maker.is_empty() { String::new() } else { format!("fabricante {maker}") }), line("TPM ligado", yes_no(on("IsEnabled_InitialValue") && on("IsActivated_InitialValue")), "o BitLocker e o Windows Hello guardam as chaves nele")]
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
        if let Some(first) = update_revision("Previous Update Revision") {
            add(IDENTITY, line("Microcódigo do BIOS", format!("0x{first:X}"), if first == microcode { "o Windows não trouxe um mais novo" } else { "o Windows trocou por um mais novo" }));
        }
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
        for (name, at) in [("Número de série do processador", 0x20), ("Código do processador", 0x22), ("Patrimônio do processador", 0x21)] {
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
    if let Some((counter, crystal)) = cpu.counter {
        add(IDENTITY, line("Contador de tempo (TSC)", format!("{} MHz", decimal(counter as f64 / 1000.0)), format!("a partir de um cristal de {} MHz", decimal(crystal as f64 / 1000.0))));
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
    // O BIOS pode desligar núcleos: aí ele conta mais do que o Windows vê.
    let count = |item: &smbios::Item, short: usize, long: usize| match item.byte(short) {
        Some(0xFF) => item.word(long).unwrap_or(0) as u32,
        found => found.unwrap_or(0) as u32,
    };
    let off: u32 = sockets.iter().map(|item| (count(item, 0x23, 0x2A), count(item, 0x24, 0x2C))).map(|(all, on)| if on > 0 { all.saturating_sub(on) } else { 0 }).sum();
    if off > 0 {
        add(CORES, line("Núcleos desligados no BIOS", off, ""));
    }
    if layout.dies > layout.packages.max(1) {
        add(CORES, line("Pastilhas com núcleos", layout.dies, "o processador é montado com mais de um pedaço de silício (chiplets)"));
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
        let mut detail = format!("{ways}, linhas de {} bytes; {} ao todo", cache.line, exact(cache.size as u64 * cache.count as u64));
        if cache.shared > 1 {
            detail = format!("{detail}; cada um serve a {} processadores lógicos", cache.shared);
        }
        add(CORES, line(name, value, detail));
    }
    for tlb in &cpu.tlbs {
        let level = tlb.level;
        let name = match tlb.kind {
            1 => format!("TLB L{level} de instruções"),
            2 => format!("TLB L{level} de dados"),
            _ => format!("TLB L{level}"),
        };
        let twin = cpu.tlbs.iter().filter(|other| (other.level, other.kind) == (tlb.level, tlb.kind)).count() > 1;
        let pages = tlb.pages.join(", ");
        let name = if twin { format!("{name} ({pages})") } else { name };
        add(CORES, line(name, format!("{} entradas", thousands(tlb.entries as u64)), format!("endereços já traduzidos, para páginas de {pages}")));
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
            // PF_SECOND_LEVEL_ADDRESS_TRANSLATION.
            add(FEATURES, line("Tradução de endereços em dois níveis (SLAT)", yes_no(cpu.own_hypervisor || feature(20)), "o Hyper-V e o WSL 2 a exigem"));
        }
    }
    // Só servem se o Windows guarda os registradores delas ao trocar de programa.
    let states = compat::enabled_states();
    for (name, instruction, bits) in [("AVX aceito pelo Windows", "AVX", 0b100u64), ("AVX-512 aceito pelo Windows", "AVX-512F", 0b1110_0000), ("AMX aceito pelo Windows", "AMX-TILE", 0b11 << 17)] {
        if states != 0 && cpu.instructions.contains(&instruction) {
            add(FEATURES, line(name, yes_no(states & bits == bits), ""));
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
const FAMILIES: [(&str, fn(&str) -> bool); 8] = [
    ("Vetoriais de 64 e 128 bits", |name| ["MMX", "3DNow!", "FMA4", "XOP"].contains(&name) || name.starts_with("SSE") || name == "SSSE3"),
    ("Vetoriais de 256 bits", |name| ["AVX", "AVX2", "FMA3", "F16C", "AVX-IFMA", "AVX-NE-CONVERT"].contains(&name) || name.starts_with("AVX-VNNI")),
    ("Vetoriais de 512 bits (AVX-512)", |name| name.starts_with("AVX-512") || name == "AVX10"),
    ("Matrizes (IA)", |name| name.starts_with("AMX")),
    ("Criptografia", |name| ["AES", "VAES", "PCLMULQDQ", "VPCLMULQDQ", "GFNI", "RDRAND", "RDSEED", "SM3", "SM4"].contains(&name) || name.starts_with("SHA")),
    ("Gerais", |name| ["x86-64", "BMI1", "BMI2", "TBM", "ADX", "POPCNT", "LZCNT", "MOVBE", "CMPXCHG16B", "TSX", "APX", "CMOV", "CMPCCXADD"].contains(&name)),
    ("Memória e cache", |name| ["CLFLUSH", "CLFLUSHOPT", "CLWB", "CLZERO", "CLDEMOTE", "PREFETCHW", "PREFETCHI", "MOVDIRI", "MOVDIR64B", "ERMS", "FSRM", "WBNOINVD"].contains(&name)),
    ("Espera, relógio e sistema", |name| ["WAITPKG", "MONITOR", "MONITORX", "RDTSCP", "RDPID", "RDPRU", "XSAVE", "FSGSBASE", "INVPCID", "SERIALIZE", "HRESET", "ENQCMD", "UINTR", "PCONFIG"].contains(&name)),
];

/// A revisão do microcódigo em uso: nos Windows novos, na metade de cima.
fn microcode() -> Option<u32> {
    update_revision("Update Revision")
}

fn update_revision(value: &str) -> Option<u32> {
    let key = Key::open(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", KEY_WOW64_64KEY)?;
    let (_, _, data) = key.values().into_iter().find(|(name, ..)| name.eq_ignore_ascii_case(value))?;
    revision(&data)
}

/// Tudo zero ou tudo um é o processador sem dizer qual: numa máquina virtual, é o comum.
fn revision(data: &[u8]) -> Option<u32> {
    let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).filter(|word| !matches!(*word, 0 | u32::MAX));
    word(4).or(word(0))
}

fn board_lines(version: &str, items: &[smbios::Item], devices: &[Pci], add: &mut dyn FnMut(&'static str, Line)) {
    let first = |kind: u8| items.iter().find(|item| item.kind == kind);
    let mut texts = |subject, item: Option<&smbios::Item>, fields: &[(&str, usize)]| {
        for (label, at) in fields {
            let text = item.map(|item| item.text(*at)).unwrap_or_default();
            if !text.is_empty() {
                add(subject, line(*label, text, ""));
            }
        }
    };
    texts(PLATE, first(2), &[("Fabricante da placa-mãe", 4), ("Placa-mãe", 5), ("Versão da placa-mãe", 6), ("Número de série da placa-mãe", 7), ("Patrimônio da placa-mãe", 8), ("Lugar da placa-mãe", 0x0A)]);
    texts(PLATE, first(1), &[("Fabricante do computador", 4), ("Computador", 5), ("Família do computador", 0x1A), ("Versão do computador", 6), ("Código do modelo (SKU)", 0x19), ("Número de série do computador", 7)]);
    if let Some(kind) = first(3).and_then(|item| item.byte(5)).map(smbios::chassis).filter(|kind| !kind.is_empty()) {
        add(PLATE, line("Gabinete", kind, ""));
    }
    for (label, at) in [("Fabricante do gabinete", 4), ("Versão do gabinete", 6), ("Número de série do gabinete", 7), ("Patrimônio do gabinete", 8)] {
        let text = first(3).map(|item| item.text(at)).unwrap_or_default();
        if !text.is_empty() {
            add(PLATE, line(label, text, ""));
        }
    }
    if let Some(state) = first(3).and_then(|item| item.byte(0x0B)).map(smbios::condition).filter(|state| !state.is_empty()) {
        add(PLATE, line("Temperatura do gabinete ao ligar", state, "segundo o BIOS"));
    }
    if let Some(system) = first(1) {
        let uuid = smbios::uuid(system);
        if !uuid.is_empty() {
            add(PLATE, line("Identificador único (UUID)", uuid, ""));
        }
        if let Some(wake) = system.byte(0x18).map(smbios::wake).filter(|wake| !wake.is_empty()) {
            add(PLATE, line("O que ligou o computador", wake, ""));
        }
    }
    for supply in items.iter().filter(|item| item.kind == 39) {
        // 0x8000 é "não sei".
        if let Some(watts) = supply.word(0x0C).filter(|watts| *watts > 0 && *watts < 0x8000) {
            add(PLATE, line("Fonte de alimentação", format!("{} W", thousands(watts as u64)), [supply.text(7), supply.text(5)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")));
            break;
        }
    }
    // A ponte do processador e a do chipset, com o nome que o driver dá.
    for (class, label) in [(0x0600, "Ponte do processador"), (0x0601, "Chipset")] {
        let mut bridges: Vec<&Pci> = devices.iter().filter(|pci| pci.class == class).collect();
        bridges.dedup_by(|a, b| (&a.name, &a.id) == (&b.name, &b.id));
        for (index, pci) in bridges.into_iter().take(4).enumerate() {
            add(PLATE, line(if index == 0 { label.to_string() } else { format!("{label} ({})", index + 1) }, &pci.name, format!("{}; revisão {:02X}", pci.id, pci.revision)));
        }
    }
    let known = tpm();
    if !known.is_empty() {
        known.into_iter().for_each(|l| add(PLATE, l));
    } else if let Some(tpm) = first(43) {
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
        // Os poderes que ele declara ter, um por bit; o bit 3 é "não digo".
        let powers = bios.dword(10).unwrap_or(0);
        let has = |bit: u32| powers >> bit & 1 != 0;
        if powers != 0 && !has(3) {
            add(BIOS, line("Pode ser atualizado", yes_no(has(11)), ""));
            add(BIOS, line("Inicia pelo CD", yes_no(has(15)), ""));
        }
        // Tudo em zero é de quem não preencheu o campo.
        if let Some(more) = bios.byte(0x12).filter(|more| *more != 0) {
            add(BIOS, line("ACPI", yes_no(more & 1 != 0), "o Windows cuida da energia"));
            add(BIOS, line("USB antigo", yes_no(more & 2 != 0), "teclado e mouse USB fora do Windows"));
        }
    }
    if let Some(language) = first(13).map(|item| item.text(0x15)).filter(|text| !text.is_empty()) {
        add(BIOS, line("Idioma do BIOS", language, ""));
    }
    if let Some(raw) = first(24).and_then(|item| item.byte(4)) {
        for (label, at) in [("Senha para ligar", 6), ("Senha de administrador do BIOS", 2)] {
            let state = smbios::password(raw >> at);
            if !state.is_empty() {
                add(BIOS, line(label, state, ""));
            }
        }
    }
    let post: u32 = reg_value(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Power", "FwPOSTTime").parse().unwrap_or(0);
    if (1..600_000).contains(&post) {
        add(BIOS, line("Tempo do BIOS ao ligar", format!("{} s", decimal(post as f64 / 1000.0)), "da tecla de ligar até o Windows começar"));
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
    // Os certificados de 2011 vencem em 2026: o Windows troca pelos de 2023.
    let certificates = match reg_value(HKEY_LOCAL_MACHINE, &format!("{control}\\SecureBoot\\Servicing"), "UEFICA2023Status").to_lowercase().as_str() {
        "updated" => "Atualizados",
        "inprogress" => "Atualizando",
        "notstarted" => "Por atualizar",
        _ => "",
    };
    if !certificates.is_empty() {
        add(BIOS, line("Certificados da inicialização segura", certificates, "os de 2011 vencem em 2026; o Windows põe os de 2023 no lugar"));
    }
    let tables = acpi_tables();
    if !tables.is_empty() {
        let has = |name: &str| tables.iter().any(|known| known == name);
        add(BIOS, line("Isolamento de dispositivos (VT-d, AMD-Vi)", yes_no(has("DMAR") || has("IVRS")), "ligado no BIOS, cada dispositivo só alcança a memória que é dele"));
        add(BIOS, line("Licença do Windows no BIOS", yes_no(has("MSDM")), "a chave que veio com o computador"));
        add(BIOS, line("Tabelas ACPI", tables.len(), tables.join(", ")));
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
        let mut parts = vec![state.to_string()];
        parts.push(item.byte(6).map_or("", smbios::slot_width).to_string());
        parts.push(item.byte(8).map_or("", smbios::slot_length).to_string());
        if item.byte(0x0C).is_some_and(|flags| flags & 2 != 0) {
            parts.push("aceita trocar com o computador ligado".to_string());
        }
        // Quem está nele: o dispositivo do endereço, ou os que há atrás da porta.
        if let (Some(bus), Some(place)) = (item.byte(0x0F).filter(|bus| *bus != 0xFF), item.byte(0x10).filter(|place| *place != 0xFF)) {
            let place = (bus as u32, place as u32 >> 3, place as u32 & 7);
            let here: Vec<&Pci> = devices.iter().filter(|pci| pci.node.place() == Some(place)).collect();
            let behind = |port: &Pci| devices.iter().filter(|pci| pci.node.parent() == Some(port.node)).map(|pci| pci.name.clone()).collect::<Vec<_>>();
            for pci in here {
                parts.extend(if pci.class == 0x0604 { behind(pci) } else { vec![pci.name.clone()] });
            }
        }
        parts.retain(|part| !part.is_empty());
        names.push((if name.is_empty() { kind.clone() } else { name }, kind, parts.join("; ")));
    }
    for (name, (_, kind, state)) in crate::sections::tell_apart(names.iter().map(|(name, ..)| name.clone()).collect()).into_iter().zip(&names) {
        add(SLOTS, line(name, if kind.is_empty() { "Outro" } else { kind }, state.clone()));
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

/// O que há soldado na placa: o tipo 41 diz de cada um; o 10, mais antigo, vários de uma vez.
fn soldered_lines(items: &[smbios::Item], devices: &[Pci]) -> Vec<Line> {
    // Nome, código e quem o Windows vê naquele endereço.
    let mut found: Vec<(String, u8, String)> = Vec::new();
    for item in items.iter().filter(|item| item.kind == 41) {
        let place = item.byte(9).zip(item.byte(10)).map(|(bus, at)| (bus as u32, at as u32 >> 3, at as u32 & 7));
        let who = devices.iter().find(|pci| place.is_some() && pci.node.place() == place).map(|pci| pci.name.clone()).unwrap_or_default();
        found.push((item.text(4), item.byte(5).unwrap_or(0), who));
    }
    if found.is_empty() {
        for item in items.iter().filter(|item| item.kind == 10) {
            found.extend((4..).step_by(2).map_while(|at| Some((item.string(item.byte(at + 1)? as usize), item.byte(at)?, String::new()))));
        }
    }
    let kind = |code: u8| Some(smbios::onboard(code)).filter(|kind| !kind.is_empty()).unwrap_or("Outro");
    let names = crate::sections::tell_apart(found.iter().map(|(name, code, _)| if name.is_empty() { kind(*code).to_string() } else { name.clone() }).collect());
    let one = |(name, (_, code, who)): (String, (String, u8, String))| {
        let state = if code & 0x80 != 0 { "ligado" } else { "desligado no BIOS" };
        line(name, kind(code), if who.is_empty() { state.to_string() } else { format!("{state}; {who}") })
    };
    names.into_iter().zip(found).map(one).collect()
}

/// Os recados que o fabricante deixou na tabela.
fn maker_lines(items: &[smbios::Item]) -> Vec<Line> {
    let texts = items.iter().filter(|item| item.kind == 11).flat_map(|item| (1..=item.byte(4).unwrap_or(0) as usize).map(|index| item.string(index)));
    texts.filter(|text| !text.is_empty()).enumerate().map(|(index, text)| line(format!("Texto do fabricante {}", index + 1), text, "")).collect()
}

/// Um número com até duas casas: "2.304", "38,4".
fn decimal(value: f64) -> String {
    let text = format!("{value:.2}");
    let (whole, part) = text.split_once('.').unwrap_or((&text, ""));
    let part = part.trim_end_matches('0');
    let whole = thousands(whole.parse().unwrap_or(0));
    if part.is_empty() { whole } else { format!("{whole},{part}") }
}

/// "03/25/2024" (mês/dia/ano) → "25/03/2024".
fn day_first(text: &str) -> String {
    match text.split('/').collect::<Vec<_>>()[..] {
        [month, day, year] if month.len() == 2 && day.len() == 2 => format!("{day}/{month}/{year}"),
        _ => text.to_string(),
    }
}

/// Os pentes: o resumo de todos e a ficha de cada um.
fn memory_lines(items: &[smbios::Item]) -> (Vec<Line>, Vec<Module>) {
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
    let sheets = crate::sections::tell_apart(names).into_iter().zip(&modules).map(|(place, m)| Module { place, present: m.size > 0, serial: m.serial.clone(), lines: module_lines(m) }).collect();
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
    add("Tecnologia", m.technology.to_string(), "");
    add("Fabricante", m.maker.clone(), "");
    add("Modelo", m.part.clone(), "");
    add("Número de série", m.serial.clone(), "");
    add("Patrimônio", m.asset.clone(), "");
    add("Firmware", m.firmware.clone(), "");
    add("Fabricante do controlador de energia", m.power_maker.clone(), "o chip do pente que ajusta as tensões dele (PMIC)");
    add("Fabricante do registrador", m.clock_maker.clone(), "o chip que repete os comandos para os outros (RCD)");
    let speed = |value: u32| if value > 0 { format!("{} MT/s", thousands(value as u64)) } else { String::new() };
    add("Velocidade agora", speed(m.speed), "");
    add("Velocidade do pente", speed(m.rated), "a que ele alcança, segundo o BIOS");
    // "PC4-25600": o número é a banda, em MB/s, e a norma corta as dezenas.
    let family = match m.kind {
        "DDR2" => "PC2",
        "DDR3" | "DDR3L" => "PC3",
        "DDR4" => "PC4",
        "DDR5" => "PC5",
        _ => "",
    };
    add("Classe", if m.rated > 0 && !family.is_empty() { format!("{family}-{}", m.rated * 8 / 100 * 100) } else { String::new() }, "o nome comercial da velocidade do pente");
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

/// Os tempos de agora, do controlador de memória; sem eles, por quê.
fn timing_lines(timings: &[dram::Timings], bus: f32, missing: &str) -> Vec<Line> {
    let Some(first) = timings.first() else {
        return vec![line("CL, tRCD, tRP e tRAS", "não informados pelo Windows", missing)];
    };
    // Quase sempre todos os canais trabalham igual: uma vez basta.
    let same = timings.iter().all(|t| t == first);
    let mut out = Vec::new();
    if timings.len() > 1 {
        out.push(line("Canais lidos", timings.len(), if same { "todos trabalham com os mesmos tempos" } else { "" }));
    }
    for (index, t) in timings.iter().enumerate().take(if same { 1 } else { timings.len() }) {
        let label = |name: &str| if same { name.to_string() } else { format!("{name} — canal {}", index + 1) };
        let mut add = |name: &str, value: String, detail: String| out.push(line(label(name), value, detail));
        // Um ciclo dura 2000/MT/s nanossegundos.
        let time = |cycles: u32| if t.speed > 0 { format!("{} ns", decimal(cycles as f64 * 2000.0 / t.speed as f64)) } else { String::new() };
        add("CL-tRCD-tRP-tRAS", format!("{}-{}-{}-{}", t.cl, t.rcd, t.rp, t.ras), if t.speed > 0 { format!("em ciclos; {} até o primeiro dado", time(t.cl)) } else { "em ciclos".to_string() });
        if t.speed > 0 {
            add("Velocidade em uso", format!("{} MT/s", thousands(t.speed as u64)), format!("clock de {}", mhz(t.speed / 2)));
            if bus > 0.0 {
                add("Barramento : memória", format!("1 : {}", decimal((t.speed as f64 / 2.0 / bus as f64 * 100.0).round() / 100.0)), "quantas vezes o clock da memória passa o do barramento".to_string());
            }
        }
        if t.gear > 0 {
            add("Marcha (Gear)", t.gear.to_string(), "quantas vezes o clock da memória passa o do controlador".to_string());
        }
        for (name, cycles, why) in [
            ("CL (tCL)", t.cl, "do pedido de leitura até o dado"),
            ("tRCD", t.rcd, "de abrir uma linha até poder ler nela"),
            ("tRCD de gravação", t.rcd_write, "de abrir uma linha até poder gravar nela"),
            ("tRP", t.rp, "para fechar uma linha antes de abrir outra"),
            ("tRAS", t.ras, "o mínimo que uma linha fica aberta"),
            ("tRC", t.rc, "de abrir uma linha até abrir outra no mesmo banco"),
            ("tCWL", t.cwl, "do pedido de gravação até o dado"),
            ("tRFC", t.rfc, "a pausa de cada renovação da memória"),
            ("tREFI", t.refi, "o intervalo entre as renovações"),
        ] {
            if cycles > 0 {
                let time = time(cycles);
                add(name, thousands(cycles as u64), if time.is_empty() { why.to_string() } else { format!("{time}; {why}") });
            }
        }
        if t.command > 0 {
            add("Ciclos por comando (CR)", format!("{}T", t.command), String::new());
        }
        if let Some(on) = t.geardown {
            add("Geardown", yes_no(on).to_string(), "os comandos andam na metade do clock, para dar estabilidade".to_string());
        }
    }
    out
}

/// O que o chip SPD de um pente acrescenta à ficha dele.
fn chip_lines(sheet: &spd::Sheet, celsius: Option<f32>) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(celsius) = celsius {
        out.push(line("Temperatura", Kind::Temperature.text(celsius), "do termômetro do próprio pente"));
    }
    if let Some((week, year)) = sheet.made {
        out.push(line("Fabricado em", format!("semana {week} de {year}"), ""));
    }
    if !sheet.chips.is_empty() {
        out.push(line("Fabricante dos chips", &sheet.chips, "de quem são os chips de memória dentro do pente"));
    }
    if sheet.megabits > 0 {
        out.push(line("Chips", format!("{} Gbit", decimal(sheet.megabits as f64 / 1024.0)), format!("cada um, de {} bits", sheet.width)));
    }
    for profile in &sheet.profiles {
        let cycles = profile.cycles.map(|c| c.to_string()).join("-");
        let volts = format!("{:.2}", profile.millivolts as f32 / 1000.0).replace('.', ",");
        out.push(line(format!("Perfil {}", profile.name), format!("{} MT/s", thousands(profile.speed as u64)), format!("{cycles} (CL, tRCD, tRP, tRAS, tRC); {volts} V")));
    }
    if sheet.partial {
        out.push(line("Leitura do chip", "parcial", "a placa-mãe protege os pentes, e o resto do chip não abre"));
    }
    out
}

/// De qual encaixe é cada chip: pelo número de série; senão, pela ordem, se a conta fecha.
fn match_chips(modules: &[Module], chips: &[spd::Sheet]) -> Vec<Option<usize>> {
    let present: Vec<usize> = (0..modules.len()).filter(|i| modules[*i].present).collect();
    let plain = |text: &str| text.trim_start_matches('0').to_uppercase();
    let by_serial: Vec<Option<usize>> = chips.iter().map(|chip| present.iter().copied().find(|i| !chip.serial.is_empty() && plain(&modules[*i].serial) == plain(&chip.serial))).collect();
    if by_serial.iter().all(Option::is_none) && present.len() == chips.len() { present.into_iter().map(Some).collect() } else { by_serial }
}

/// O que o driver opcional leu: linhas que entram no fim de cada assunto.
fn direct_lines(facts: &kernel::Facts, missing: &str, sheet: &Sheet) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut add = |part, subject, l: Line| out.push(((part, subject), l));
    let limits = &facts.limits;
    if let Some(watts) = limits.watts {
        add(PROCESSOR, IDENTITY, line("TDP", format!("{} W", decimal(watts as f64)), "o consumo para que o fabricante o fez"));
    }
    if let [Some(long), short] = limits.power {
        let detail = short.map_or(String::new(), |short| format!("por instantes, até {} W", decimal(short as f64)));
        add(PROCESSOR, IDENTITY, line("Limite de consumo", format!("{} W", decimal(long as f64)), detail));
    }
    if let Some(celsius) = limits.celsius {
        add(PROCESSOR, IDENTITY, line("Temperatura máxima", Kind::Temperature.text(celsius), "ao chegar nela ele se contém"));
    }
    if limits.base > 0 {
        add(PROCESSOR, IDENTITY, line("Frequência sem turbo", mhz(limits.base), "a de agora, na configuração do BIOS"));
    }
    if limits.least > 0 {
        add(PROCESSOR, IDENTITY, line("Frequência mínima", mhz(limits.least), ""));
    }
    for (name, turbo) in [("Turbo por núcleos em uso", &limits.turbo), ("Turbo dos núcleos de eficiência", &limits.small_turbo)] {
        if let Some(fastest) = turbo.first() {
            add(PROCESSOR, IDENTITY, line(name, mhz(*fastest), format!("com 1, 2, 3… núcleos: {}", turbo.iter().map(|mhz| thousands(*mhz as u64)).collect::<Vec<_>>().join(", "))));
        }
    }
    for chip in &facts.chips {
        add(BOARD, PLATE, line("Chip de sensores", chip, "mede as ventoinhas, as tensões e as temperaturas da placa-mãe"));
    }
    if sheet.modules.iter().any(|module| module.present) {
        timing_lines(&facts.timings, sheet.bus, missing).into_iter().for_each(|l| add(MEMORY, TIMINGS, l));
        if !kernel::modules_wanted() {
            add(MEMORY, SUMMARY, line("Chip dos pentes (SPD)", "não lido", "data de fabricação, chips e perfis XMP e EXPO: ligue nas Opções, aba Sensores"));
        } else if facts.modules.is_empty() {
            add(MEMORY, SUMMARY, line("Chip dos pentes (SPD)", "não lido", if facts.modules_state.is_empty() { missing } else { facts.modules_state }));
        }
    }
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
    sheet.lines.extend(guards::lines(["AuthenticAMD", "HygonGenuine"].contains(&cpu.vendor.as_str()), !cpu.hypervisor.is_empty() && !cpu.own_hypervisor).into_iter().map(|l| ((PROCESSOR, GUARDS), l)));
    let devices = pci_devices();
    board_lines(&version, &items, &devices, &mut |subject, l| sheet.lines.push(((BOARD, subject), l)));
    sheet.lines.extend(maker_lines(&items).into_iter().map(|l| ((BOARD, PLATE), l)));
    sheet.lines.extend(faults::lines().into_iter().map(|l| ((BOARD, PLATE), l)));
    sheet.lines.extend(power::sleep_lines().into_iter().map(|l| ((BOARD, BIOS), l)));
    sheet.lines.extend(soldered_lines(&items, &devices).into_iter().map(|l| ((BOARD, SOLDERED), l)));
    sheet.lines.extend(pci_lines(&devices).into_iter().map(|l| ((BOARD, PCI), l)));
    let best = layout.classes.first().map_or(0, |(class, ..)| *class);
    sheet.members = layout.members.iter().map(|(core, class)| (*core, (layout.classes.len() > 1).then_some(*class == best))).collect();
    sheet.installed = items.iter().filter(|item| item.kind == 17).map(|item| smbios::module(item).size).sum();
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
fn live(m: &Metrics, sheet: &Sheet) -> Vec<Entry> {
    let bus = sheet.bus;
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
    for reading in sensors::readings_of(Class::Processor) {
        // O aviso de que falta o driver fala do menu da outra página.
        if reading.name == "Leitura direta" {
            add(PROCESSOR, line(&reading.name, reading_value(&reading), "as temperaturas dos núcleos e o consumo pedem o driver PawnIO: veja na seção Sensores"));
            continue;
        }
        add(PROCESSOR, reading_line(reading));
    }
    for (name, share, why) in [("Repouso leve (C1)", m.cstates[0], "pronto para voltar na hora"), ("Repouso médio (C2)", m.cstates[1], "com o clock parado"), ("Repouso profundo (C3)", m.cstates[2], "quase sem consumir; demora mais para voltar")] {
        if m.cstates.iter().any(|share| *share > 0.0) {
            add(PROCESSOR, line(name, percent_text(share as f64), why));
        }
    }
    let sets = compat::cpu_sets();
    let ranks = || sets.iter().map(|set| set.rank);
    let (best, varied) = (ranks().max(), ranks().min() != ranks().max());
    for (index, value) in m.core_mhz.iter().enumerate().filter(|_| m.mhz > 0) {
        let mut parts = Vec::new();
        if bus > 0.0 {
            parts.push(format!("× {:.1}", *value as f32 / bus).replace('.', ","));
        }
        if let Some((core, class)) = sheet.members.get(index) {
            parts.push(match class {
                Some(true) => format!("núcleo {}, de desempenho", core + 1),
                Some(false) => format!("núcleo {}, de eficiência", core + 1),
                None => format!("núcleo {}", core + 1),
            });
        }
        if let Some(set) = sets.get(index) {
            parts.extend(set.parked.then(|| "estacionado".to_string()));
            parts.extend((varied && Some(set.rank) == best).then(|| "um dos preferidos do Windows".to_string()));
        }
        add(PROCESSOR, line(format!("Processador lógico {}", index + 1), mhz(*value), parts.join("; ")));
    }
    for reading in sensors::readings_of(Class::Board) {
        add(BOARD, reading_line(reading));
    }
    // A temperatura de cada pente fica no nó dele.
    for reading in sensors::readings_of(Class::Memory).into_iter().filter(|reading| reading.kind != Kind::Temperature) {
        add(MEMORY, reading_line(reading));
    }
    if m.mem_total > 0 {
        let share = |used: u64| percent_text(used as f64 * 100.0 / m.mem_total as f64);
        add(MEMORY, line("Memória em uso", bytes(m.mem_used as f64), share(m.mem_used)));
        add(MEMORY, line("Memória disponível", bytes(m.mem_total.saturating_sub(m.mem_used) as f64), format!("de {} que o Windows pode usar", bytes(m.mem_total as f64))));
        // Sem uma parte dos pentes na tabela a conta não fecha.
        if sheet.installed > m.mem_total && sheet.installed - m.mem_total < sheet.installed / 2 {
            add(MEMORY, line("Reservada para o hardware", bytes((sheet.installed - m.mem_total) as f64), "o vídeo integrado e a placa-mãe ficam com ela"));
        }
        if m.cache > 0 {
            add(MEMORY, line("Cache do Windows", bytes(m.cache as f64), "arquivos guardados na memória, liberados se faltar"));
        }
        if m.commit_total > 0 {
            add(MEMORY, line("Memória comprometida", bytes(m.commit_used as f64), format!("de {}, com o arquivo de paginação", bytes(m.commit_total as f64))));
        }
    }
    out
}

fn reading_value(reading: &Reading) -> String {
    match &reading.value {
        Value::Number(value) => reading.kind.text(*value),
        Value::Text(text) => text.clone(),
    }
}

/// Um sensor como linha: aqui não há coluna que diga o que cada um mede.
fn reading_line(reading: Reading) -> Line {
    let (name, value) = (&reading.name, reading_value(&reading));
    let item = match reading.kind {
        Kind::Temperature => format!("Temperatura: {name}"),
        Kind::Power => format!("Consumo: {name}"),
        Kind::Voltage => format!("Tensão: {name}"),
        Kind::Clock => format!("Frequência: {name}"),
        _ => name.clone(),
    };
    line(item, value, reading.detail)
}

/// Junta as linhas, na ordem dos assuntos; `late` entra no fim de cada um, e
/// `chips` no fim da ficha de cada pente.
fn arrange(live: Vec<Entry>, sheet: &Sheet, late: &[Entry], chips: &[Vec<Line>]) -> Data {
    let mut data = Data::default();
    let push = |data: &mut Data, group: usize, scope: &str, l: &Line| {
        data.rows.push(Row { key: format!("hw|{scope}|{}", l.item), cells: vec![l.item.clone(), l.value.clone(), l.detail.clone()], icon: String::new(), group });
    };
    for subject in SUBJECTS {
        let (part, name) = subject;
        if name == MODULES {
            for (index, Module { place, lines, .. }) in sheet.modules.iter().enumerate() {
                let group = data.group(format!("{part} — {name} — {place}"), &[part, name, place]);
                lines.iter().chain(chips.get(index).into_iter().flatten()).for_each(|l| push(&mut data, group, &format!("{name}|{place}"), l));
            }
            continue;
        }
        let mut group = None;
        for (_, l) in live.iter().chain(&sheet.lines).chain(late).filter(|(of, _)| *of == subject) {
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
        Some(sheet) => {
            let (facts, missing) = (kernel::facts(), kernel::state().why_missing());
            let mut late = direct_lines(&facts, missing, &sheet);
            late.extend(power::lines().into_iter().map(|l| ((PROCESSOR, POWER), l)));
            // A temperatura de cada um vem com os sensores.
            let readings = sensors::readings_of(Class::Memory);
            let mut chips = vec![Vec::new(); sheet.modules.len()];
            for (index, (chip, place)) in facts.modules.iter().zip(match_chips(&sheet.modules, &facts.modules)).enumerate() {
                let celsius = readings.iter().find(|reading| reading.name == kernel::module_name(index)).and_then(|reading| if let Value::Number(value) = reading.value { Some(value) } else { None });
                if let Some(place) = place {
                    chips[place] = chip_lines(chip, celsius);
                }
            }
            arrange(live(m, &sheet), &sheet, &late, &chips)
        }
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
            modules: ["A1", "B1"].map(|place| Module { place: place.into(), lines: vec![line("Capacidade", "16 GB", "")], ..Default::default() }).into(),
            bus: 100.0,
            ..Default::default()
        };
        let late = [((PROCESSOR, IDENTITY), line("TDP", "45 W", ""))];
        let data = arrange(vec![((PROCESSOR, NOW), line("Uso", "3 %", ""))], &sheet, &late, &[Vec::new(), vec![line("Temperatura", "40 °C", "")]]);
        assert_eq!(data.rows.iter().map(|row| row.cells[0].as_str()).collect::<Vec<_>>(), ["Uso", "Nome", "TDP", "Tipo", "Capacidade", "Capacidade", "Temperatura"]);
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

    #[test]
    fn dispositivos_na_placa() {
        let table = [&[10u8, 8, 0, 0, 0x87, 1, 5, 0][..], b"Som\0\0", &[127, 4, 0, 0, 0, 0]].concat();
        let lines = soldered_lines(&smbios::parse(&table), &[]);
        assert_eq!(lines, [line("Som", "Áudio", "ligado"), line("Rede", "Rede", "desligado no BIOS")]);
        assert_eq!([pci_class(0x0300), pci_class(0x0108), pci_class(0xFF00)], ["Vídeo", "NVMe", "Outro"]);
    }

    #[test]
    fn chips_dos_pentes_e_tempos() {
        let modules = |serials: [&str; 3]| serials.map(|serial| Module { present: !serial.is_empty(), serial: serial.into(), ..Default::default() });
        let chip = |serial: &str| spd::Sheet { serial: serial.into(), ..Default::default() };
        // Pelo número de série, na ordem que for; sem nenhum igual, pela ordem dos ocupados.
        assert_eq!(match_chips(&modules(["0A1B", "", "FFEE"]), &[chip("FFEE"), chip("00000A1B")]), [Some(2), Some(0)]);
        assert_eq!(match_chips(&modules(["x", "", "y"]), &[chip("1"), chip("2")]), [Some(0), Some(2)]);
        assert_eq!(match_chips(&modules(["x", "", "y"]), &[chip("1")]), [None]);
        let t = dram::Timings { speed: 3200, cl: 22, rcd: 22, rp: 22, ras: 52, command: 2, ..Default::default() };
        let lines = timing_lines(&[t, t], 100.0, "");
        assert_eq!((lines[0].value.as_str(), lines[1].value.as_str(), lines[1].detail.as_str()), ("2", "22-22-22-52", "em ciclos; 13,75 ns até o primeiro dado"));
        assert_eq!((lines[3].item.as_str(), lines[3].value.as_str()), ("Barramento : memória", "1 : 16"));
        let apart = timing_lines(&[t, dram::Timings { cl: 24, ..t }], 100.0, "");
        assert!(apart.iter().any(|l| l.item == "CL (tCL) — canal 2" && l.value == "24"));
        assert_eq!(timing_lines(&[], 0.0, "sem driver")[0].detail, "sem driver");
        assert_eq!([decimal(2304.0), decimal(38.4), decimal(0.0)], ["2.304", "38,4", "0"]);
        assert_eq!((after("PCI\\VEN_8086&CC_0C0330", "CC_", 4), after("X&REV_1", "REV_", 2)), (Some(0x0C03), None));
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
        for Module { place, lines, .. } in &sheet.modules {
            lines.iter().for_each(|l| println!("{place} · {} = {} ({})", l.item, l.value, l.detail));
        }
        assert!(sheet.lines.iter().any(|((part, subject), _)| (*part, *subject) == (PROCESSOR, INSTRUCTIONS)));
    }
}
