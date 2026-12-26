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
mod declared;
pub(crate) mod dram;
pub mod faults;
mod guards;
mod pci;
mod power;
mod reserved;
mod smbios;
pub(crate) mod spd;
mod uefi;
mod usb;

pub use faults::noted;

use std::sync::{Arc, Mutex};

use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::Win32::System::SystemInformation::{ACPI, EnumSystemFirmwareTables, GROUP_AFFINITY, GetLogicalProcessorInformationEx, GetSystemFirmwareTable, RSMB, RelationAll};
use windows::Win32::System::Threading::{GetCurrentThread, IsProcessorFeaturePresent, PROCESSOR_FEATURE_ID, SetThreadGroupAffinity};

use crate::disks::Node;
use crate::extras::reg_value;
use crate::metrics::Metrics;
use crate::perf::{bytes, percent_text, thousands};
use crate::sections::{Data, Key, Row};
use crate::sensors::{self, Class, Kind, Reading, Value};
use crate::{compat, kernel};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    item: String,
    pub value: String,
    pub detail: String,
}

fn line(item: impl Into<String>, value: impl ToString, detail: impl Into<String>) -> Line {
    Line { item: item.into(), value: value.to_string(), detail: detail.into() }
}

/// Um tempo comprido: "7 h 52 min".
fn span(seconds: u64) -> String {
    match (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, minutes) => format!("{minutes} min"),
        (0, hours, minutes) => format!("{hours} h {minutes} min"),
        (1, hours, _) => format!("1 dia e {hours} h"),
        (days, hours, _) => format!("{days} dias e {hours} h"),
    }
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
const USB: &str = "Dispositivos USB";
const RESERVED: &str = "Recursos reservados";
const FAULTS: &str = "Falhas registradas";
const TIMINGS: &str = "Tempos";
const SUMMARY: &str = "Resumo";
const MODULES: &str = "Pentes";

/// Os assuntos, na ordem em que aparecem.
const SUBJECTS: [(&str, &str); 22] = [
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
    (BOARD, USB),
    (BOARD, RESERVED),
    (BOARD, POWER),
    (BOARD, FAULTS),
    (MEMORY, NOW),
    (MEMORY, SUMMARY),
    (MEMORY, TIMINGS),
    (MEMORY, MODULES),
];

/// Uma linha, com a parte do computador e o assunto dela.
type Entry = ((&'static str, &'static str), Line);

/// Um nó dentro de um assunto: um dispositivo, um hub, uma lista de acontecimentos.
#[derive(Default)]
struct Twig {
    subject: (&'static str, &'static str),
    path: Vec<String>,
    lines: Vec<Line>,
}

/// O que não muda.
#[derive(Default)]
struct Sheet {
    lines: Vec<Entry>,
    twigs: Vec<Twig>,
    /// O cache L3 de cada processador lógico, quando há mais de um: o número e o tamanho.
    thirds: Vec<Option<(usize, u32)>>,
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
    /// O que demora mais: os registros do Windows, os hubs USB e as variáveis do UEFI.
    more: Option<Arc<Sheet>>,
    loading: bool,
}

static STATE: Mutex<State> = Mutex::new(State { sheet: None, more: None, loading: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// F5: lê tudo de novo.
pub fn invalidate() {
    let mut state = state();
    if !state.loading {
        (state.sheet, state.more) = (None, None);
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

/// O tipo que cada núcleo diz ter, na ordem dos processadores lógicos do Windows. A instrução
/// responde pelo núcleo em que cai: uma thread passa por todos.
fn read_breeds() -> Vec<Option<cpu::Breed>> {
    let visit = || {
        let mut found = Vec::new();
        for (group, count) in crate::counters::groups().into_iter().enumerate() {
            for bit in 0..*count {
                // Num Windows de 64 bits o programa de 32 não alcança os de cima.
                let mask = 1usize.checked_shl(bit).unwrap_or(0);
                let place = GROUP_AFFINITY { Mask: mask, Group: group as u16, ..Default::default() };
                let there = mask != 0 && unsafe { SetThreadGroupAffinity(GetCurrentThread(), &place, None) }.as_bool();
                found.push(there.then(|| cpu::breed(&cpuid)).flatten());
            }
        }
        found
    };
    std::thread::spawn(visit).join().unwrap_or_default()
}

/// "1–12, 17, 18": os números, com as sequências encurtadas.
fn spans(numbers: &[usize]) -> String {
    let mut parts: Vec<(usize, usize)> = Vec::new();
    for number in numbers {
        match parts.last_mut() {
            Some((_, end)) if *end + 1 == *number => *end = *number,
            _ => parts.push((*number, *number)),
        }
    }
    parts.into_iter().map(|(start, end)| if end > start + 1 { format!("{start}–{end}") } else if end > start { format!("{start}, {end}") } else { start.to_string() }).collect::<Vec<_>>().join(", ")
}

/// Os tipos de núcleo que o próprio processador declara, com quantos há de cada um.
fn breed_lines(breeds: &[Option<cpu::Breed>], members: &[(u32, u8)]) -> Vec<Line> {
    let mut kinds: Vec<cpu::Breed> = breeds.iter().flatten().copied().collect();
    kinds.sort_unstable();
    kinds.dedup();
    let thirds = kinds.iter().any(|breed| breed.third);
    let one = |breed: cpu::Breed| {
        let places: Vec<usize> = (0..breeds.len()).filter(|index| breeds[*index] == Some(breed)).collect();
        let mut cores: Vec<u32> = places.iter().filter_map(|index| members.get(*index)).map(|(core, _)| *core).collect();
        cores.sort_unstable();
        cores.dedup();
        let mut parts = vec![format!("processadores lógicos {}", spans(&places.iter().map(|index| index + 1).collect::<Vec<_>>()))];
        parts.extend((thirds && !breed.third).then(|| "sem o cache L3 dos outros".to_string()));
        parts.extend(breed.variant.map(|variant| format!("variante {variant} do projeto")));
        (breed.kind, cores.len(), parts.join("; "))
    };
    let found: Vec<_> = kinds.into_iter().map(one).collect();
    let names = crate::sections::tell_apart(found.iter().map(|(kind, ..)| format!("Tipo declarado pelo núcleo: {kind}")).collect());
    names.into_iter().zip(found).map(|(name, (_, cores, detail))| line(name, if cores == 1 { "1 núcleo".to_string() } else { format!("{cores} núcleos") }, detail)).collect()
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

/// Uma tabela ACPI inteira; vazia se o BIOS não a entregou.
fn acpi_table(name: [u8; 4]) -> Vec<u8> {
    let id = u32::from_le_bytes(name);
    let size = unsafe { GetSystemFirmwareTable(ACPI, id, None) } as usize;
    let mut buffer = vec![0u8; size.min(1 << 20)];
    let got = unsafe { GetSystemFirmwareTable(ACPI, id, Some(&mut buffer)) } as usize;
    buffer.truncate(got.min(size));
    buffer
}

/// O programa que o fabricante guardou no BIOS, se há.
pub fn planted() -> Line {
    declared::planted(&if acpi_tables().iter().any(|name| name == "WPBT") { acpi_table(*b"WPBT") } else { Vec::new() })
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

fn pci_twigs(devices: &[Pci]) -> Vec<Twig> {
    let names = crate::sections::tell_apart(devices.iter().map(|pci| pci.name.clone()).collect());
    let one = |(name, pci): (String, &Pci)| Twig { subject: (BOARD, PCI), path: vec![name], lines: pci::sheet(pci) };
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
    let place = declared::inside_processor(get("ManufacturerIdTxt")).unwrap_or("");
    let about = [if maker.is_empty() { String::new() } else { format!("fabricante {maker}") }, place.to_string()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("; ");
    vec![line("TPM", version, about), line("TPM ligado", yes_no(on("IsEnabled_InitialValue") && on("IsActivated_InitialValue")), "o BitLocker e o Windows Hello guardam as chaves nele")]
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

fn processor_lines(cpu: &cpu::Cpu, layout: &cpu::Layout, items: &[smbios::Item], sockets: &[&smbios::Item], add: &mut dyn FnMut(&'static str, Line)) {
    let name = if cpu.brand.is_empty() { reg_value(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString") } else { cpu.brand.clone() };
    add(IDENTITY, line("Nome", name, ""));
    if let Some((design, process)) = cpu::design(cpu) {
        add(IDENTITY, line("Codinome", design, "o projeto, pelo modelo do processador"));
        if !process.is_empty() {
            add(IDENTITY, line("Processo de fabricação", process, ""));
        }
    }
    if let Some(stepping) = cpu::revision(cpu) {
        add(IDENTITY, line("Revisão do projeto", stepping, "a letra e o número do fabricante (stepping)"));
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
        // Os soquetes novos vêm por escrito, num campo do fim.
        let written = if item.byte(0x19) == Some(0xFF) { item.text(0x32) } else { String::new() };
        let socket = if written.is_empty() { item.byte(0x19).map_or("", smbios::socket) } else { &written };
        if !place.is_empty() || !socket.is_empty() {
            let (value, detail) = if socket.is_empty() { (place, String::new()) } else { (socket.to_string(), place) };
            add(IDENTITY, line(label("Soquete"), value, detail));
        }
        if let Some(raw) = item.byte(0x11).filter(|raw| raw & 0x80 != 0 && raw & 0x7F != 0) {
            add(IDENTITY, line(label("Tensão declarada"), format!("{:.1} V", (raw & 0x7F) as f32 / 10.0).replace('.', ","), "a que o BIOS anotou ao ligar"));
        }
        declared::socket(item).into_iter().for_each(|l| add(IDENTITY, Line { item: label(&l.item), ..l }));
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
        let mut parts = vec![format!("{ways}, linhas de {} bytes", cache.line), format!("{} ao todo", exact(cache.size as u64 * cache.count as u64))];
        if cache.shared > 1 {
            parts.push(format!("cada um serve a {} processadores lógicos", cache.shared));
        }
        // O CPUID fala do núcleo em que a leitura caiu: só vale para o cache do mesmo tamanho.
        if let Some(known) = cpu.traits.iter().find(|known| (known.level, known.kind, known.size) == (level as u32, cache.kind, cache.size)) {
            parts.push(format!("{} conjuntos", thousands(known.sets as u64)));
            if level > 1 {
                parts.push(if known.inclusive { "repete o que está nos caches de baixo (inclusivo)" } else { "não repete tudo o que está nos caches de baixo" }.to_string());
            }
        }
        // A tabela da placa junta os caches de instruções e de dados numa linha só.
        parts.extend(declared::cache(items, level));
        add(CORES, line(name, value, parts.join("; ")));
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
    let firmware = cpu.own_hypervisor || feature(21);
    // Numa máquina virtual o "não" é só o que ela deixa ver, e não o que o processador tem.
    let guest = !cpu.hypervisor.is_empty() && !cpu.own_hypervisor;
    for (name, on, why) in &cpu.features {
        add(FEATURES, line(*name, yes_no(*on), *why));
        if name.starts_with("Virtualização") && *on {
            if firmware || !guest {
                add(FEATURES, line("Virtualização ligada no BIOS", yes_no(firmware), ""));
            }
            // PF_SECOND_LEVEL_ADDRESS_TRANSLATION.
            let levels = cpu.own_hypervisor || feature(20);
            if levels || !guest {
                add(FEATURES, line("Tradução de endereços em dois níveis (SLAT)", yes_no(levels), "o Hyper-V e o WSL 2 a exigem"));
            }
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
                let mut parts = vec![short.join(", ")];
                if cpu.avx10 > 0 && list.contains(&"AVX10") {
                    parts.push(format!("AVX10 versão {}", cpu.avx10));
                }
                add(INSTRUCTIONS, line(family, list.len(), parts.join("; ")));
            }
        }
    }
}

/// O que o BIOS declarou do processador ao Windows na última partida.
fn boot_lines(cpu_max: u32, found: &[faults::Capability]) -> Vec<Entry> {
    let mut out = Vec::new();
    let Some(first) = found.first() else { return out };
    // Os AMD não dizem a frequência máxima pela instrução; o firmware a declara ao Windows.
    let most = found.iter().map(|c| c.most).max().unwrap_or(0);
    if cpu_max == 0 && most > first.nominal {
        out.push(((PROCESSOR, IDENTITY), line("Frequência máxima", mhz(most), "a que o BIOS declarou ao Windows nesta partida")));
    }
    let way = match first.way {
        1 => ("Estados do ACPI", "o Windows escolhe entre as frequências que o BIOS ofereceu"),
        2 => ("Controle da placa-mãe (PCC)", "o Windows pede, e a placa-mãe decide"),
        3 => ("CPPC", "o Windows pede um desempenho, e o processador acha a frequência"),
        4 => ("Driver do fabricante", "um complemento do Windows (PEP) cuida disso"),
        _ => return out,
    };
    out.push(((PROCESSOR, POWER), line("Controle da frequência", way.0, way.1)));
    out
}

/// As famílias de instruções, uma por linha.
const FAMILIES: [(&str, fn(&str) -> bool); 8] = [
    ("Vetoriais de 64 e 128 bits", |name| ["MMX", "3DNow!", "FMA4", "XOP"].contains(&name) || name.starts_with("SSE") || name == "SSSE3"),
    ("Vetoriais de 256 bits", |name| ["AVX", "AVX2", "FMA3", "F16C", "AVX-IFMA", "AVX-NE-CONVERT"].contains(&name) || name.starts_with("AVX-VNNI")),
    ("Vetoriais de 512 bits (AVX-512)", |name| name.starts_with("AVX-512") || name == "AVX10"),
    ("Matrizes (IA)", |name| name.starts_with("AMX")),
    ("Criptografia", |name| ["AES", "VAES", "PCLMULQDQ", "VPCLMULQDQ", "GFNI", "RDRAND", "RDSEED", "SM3", "SM4"].contains(&name) || name.starts_with("SHA")),
    ("Gerais", |name| ["x86-64", "BMI1", "BMI2", "TBM", "ADX", "POPCNT", "LZCNT", "MOVBE", "CMPXCHG16B", "TSX", "APX", "CMOV", "CMPCCXADD"].contains(&name)),
    ("Memória e cache", |name| ["CLFLUSH", "CLFLUSHOPT", "CLWB", "CLZERO", "CLDEMOTE", "PREFETCHW", "PREFETCHI", "MOVRS", "MOVDIRI", "MOVDIR64B", "ERMS", "FSRM", "WBNOINVD"].contains(&name)),
    ("Espera, relógio e sistema", |name| ["WAITPKG", "MONITOR", "MONITORX", "RDTSCP", "RDPID", "RDPRU", "XSAVE", "FSGSBASE", "INVPCID", "SERIALIZE", "HRESET", "ENQCMD", "UINTR", "PCONFIG", "LKGS", "WRMSRNS"].contains(&name)),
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
    declared::board(items).into_iter().for_each(|l| add(PLATE, l));
    if let Some(profile) = declared::profile(&acpi_table(*b"FACP")) {
        add(PLATE, profile);
    }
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
    declared::chassis(items).into_iter().for_each(|l| add(PLATE, l));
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
    declared::probes(items).into_iter().for_each(|l| add(PLATE, l));
    declared::management(items).into_iter().for_each(|l| add(PLATE, l));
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
    declared::firmware(items).into_iter().for_each(|l| add(BIOS, l));
    declared::boot(items).into_iter().for_each(|l| add(BIOS, l));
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
        add(BIOS, planted());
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
        parts.extend(declared::slot(&smbios::slot_extra(item)));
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
    let one = |item: &smbios::Item| {
        let shape = |at: usize| item.byte(at).map_or("", smbios::connector);
        // Um conector tem o lado de fora do gabinete, o de dentro, ou os dois.
        let (inner, outer) = (item.text(4), item.text(6));
        let parts = match (shape(5), shape(7)) {
            ("", "") => String::new(),
            (inside, "") => format!("por dentro: {inside}"),
            ("", outside) => format!("por fora: {outside}"),
            (inside, outside) => format!("por dentro: {inside}; por fora: {outside}"),
        };
        (if outer.is_empty() { inner } else { outer }, item.byte(8).map_or("", smbios::port), parts)
    };
    let ports: Vec<(String, &str, String)> = items.iter().filter(|item| item.kind == 8).map(one).filter(|(name, ..)| !name.is_empty()).collect();
    for (name, (_, kind, parts)) in crate::sections::tell_apart(ports.iter().map(|(name, ..)| name.clone()).collect()).into_iter().zip(&ports) {
        add(PORTS, line(name, if kind.is_empty() { "Outro" } else { kind }, parts));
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

/// Os tempos dos limites de consumo vão de milésimos a minutos.
fn brief(seconds: f32) -> String {
    if seconds < 1.0 { format!("{} ms", decimal(seconds as f64 * 1000.0)) } else { format!("{} s", decimal(seconds as f64)) }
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
pub fn day_first(text: &str) -> String {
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
    // Um computador com dois processadores declara um banco de encaixes para cada um.
    let (_, limit, code) = smbios::arrays(items);
    if limit >= total {
        out.push(line("Máximo que a placa-mãe aceita", exact(limit), "segundo o fabricante"));
    }
    let correction = match code {
        3 => "Não tem",
        4 => "Paridade",
        5 => "Corrige um bit (ECC)",
        6 => "Corrige vários bits (ECC)",
        _ => "",
    };
    if !correction.is_empty() {
        out.push(line("Correção de erros", correction, ""));
    }
    out.extend(declared::arrays(items));
    // Vários encaixes podem ter o mesmo nome em bancos diferentes.
    let names = modules.iter().enumerate().map(|(i, m)| if m.locator.is_empty() { format!("Encaixe {}", i + 1) } else { m.locator.clone() }).collect();
    let own = items.iter().filter(|item| item.kind == 17);
    let lines = |m: &smbios::Module, item: &smbios::Item| [module_lines(m), declared::module(items, item)].concat();
    let sheets = crate::sections::tell_apart(names).into_iter().zip(modules.iter().zip(own)).map(|(place, (m, item))| Module { place, present: m.size > 0, serial: m.serial.clone(), lines: lines(m, item) }).collect();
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
        return vec![line("CL, tRCD, tRP, tRAS", "não informados pelo Windows", missing)];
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
            ("tRRD_S", t.rrd, "entre abrir linhas em grupos de bancos diferentes"),
            ("tRRD_L", t.rrd_same, "entre abrir linhas no mesmo grupo de bancos"),
            ("tFAW", t.faw, "a janela em que cabem no máximo quatro aberturas"),
            ("tWR", t.wr, "de gravar até poder fechar a linha"),
            ("tWTR_S", t.wtr, "de gravar até ler em outro grupo de bancos"),
            ("tWTR_L", t.wtr_same, "de gravar até ler no mesmo grupo de bancos"),
            ("tRTP", t.rtp, "de ler até poder fechar a linha"),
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
    if let Some(stepping) = sheet.stepping {
        out.push(line("Revisão dos chips", format!("{stepping:02X}"), "a que o fabricante gravou, em hexadecimal"));
    }
    if let Some(plant) = sheet.plant {
        out.push(line("Fábrica", format!("{plant:02X}"), "o número que o fabricante dá ao lugar em que o pente foi feito"));
    }
    if let Some((name, about)) = sheet.shape {
        out.push(line("Tipo do pente", name, about));
    }
    if sheet.height > 0 {
        out.push(line("Altura", format!("até {} mm", sheet.height), "a do pente, sem o dissipador que o fabricante tenha posto"));
    }
    for (role, maker, model) in &sheet.helpers {
        out.push(line(*role, maker, model));
    }
    let promised = |profile: &spd::Profile| {
        let cycles = profile.cycles.map(|c| c.to_string());
        let mut parts = vec![format!("{} (CL, tRCD, tRP, tRAS, tRC); {} V", [&[profile.cl()][..], &cycles[1..]].concat().join("-"), decimal(profile.millivolts as f64 / 1000.0))];
        for (name, millivolts) in [("VDDQ", profile.others[0]), ("VPP", profile.others[1])] {
            if (900..=2500).contains(&millivolts) {
                parts.push(format!("{name} {} V", decimal(millivolts as f64 / 1000.0)));
            }
        }
        (format!("{} MT/s", thousands(profile.speed as u64)), parts.join("; "))
    };
    for profile in &sheet.profiles {
        let (value, detail) = promised(profile);
        out.push(line(format!("Perfil {}", profile.name), value, detail));
    }
    // As menores que a do perfil, da mais rápida: o que ele faz numa placa que não o acompanha.
    let top = sheet.profiles.first().map_or(0, |profile| profile.speed);
    for step in sheet.steps.iter().rev().filter(|step| step.speed < top) {
        let (value, detail) = promised(step);
        out.push(line(format!("Tabela JEDEC: {value}"), format!("CL {}", step.cl()), detail));
    }
    if !sheet.latencies.is_empty() {
        out.push(line("CL aceitos", sheet.latencies.len(), sheet.latencies.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")));
    }
    if sheet.cycle > 0 {
        out.push(line("Ciclo mais curto", format!("{} ns", fine(sheet.cycle)), "o tCK mínimo do perfil JEDEC"));
    }
    for (name, time) in &sheet.times {
        out.push(line(format!("{name} mínimo"), format!("{} ns", fine(*time)), minimum(name)));
    }
    if sheet.revision > 0 {
        out.push(line("Revisão do SPD", format!("{}.{}", sheet.revision >> 4, sheet.revision & 0xF), "a da norma que o chip segue"));
    }
    if sheet.partial {
        out.push(line("Leitura do chip", "parcial", "a placa-mãe protege os pentes, e o resto do chip não abre"));
    }
    out
}

/// Picossegundos em nanossegundos, com até três casas: "0,625".
fn fine(time: u32) -> String {
    let text = format!("{}.{:03}", time / 1000, time % 1000);
    text.trim_end_matches('0').trim_end_matches('.').replace('.', ",")
}

/// O que cada um dos tempos mínimos do chip mede.
fn minimum(name: &str) -> &'static str {
    match name {
        "tRFC" => "a pausa de cada renovação da memória",
        "tRFC2" | "tRFC4" => "a pausa quando ela se renova mais vezes, em partes menores",
        "tRFCsb" => "a pausa de renovar um banco só",
        "tFAW" => "a janela em que cabem no máximo quatro aberturas",
        "tRRD" => "entre abrir linhas em bancos diferentes",
        "tRRD_S" => "entre abrir linhas em grupos de bancos diferentes",
        "tRRD_L" => "entre abrir linhas no mesmo grupo de bancos",
        "tWR" => "de gravar até poder fechar a linha",
        "tWTR" => "de gravar até poder ler",
        "tWTR_S" => "de gravar até ler em outro grupo de bancos",
        "tWTR_L" => "de gravar até ler no mesmo grupo de bancos",
        "tRTP" => "de ler até poder fechar a linha",
        _ => "",
    }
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
    if let [Some(long), short] = limits.window {
        let detail = short.map_or(String::new(), |short| format!("o de instantes, sobre {}", brief(short)));
        add(PROCESSOR, IDENTITY, line("Tempo da conta do limite", brief(long), detail));
    }
    if let Some(locked) = limits.locked {
        add(PROCESSOR, IDENTITY, line("Limites de consumo travados", yes_no(locked), if locked { "a placa-mãe não deixa programa nenhum mudá-los até reiniciar" } else { "um programa do fabricante pode mudá-los" }));
    }
    if let Some((turbo, power)) = limits.open {
        add(PROCESSOR, IDENTITY, line("Turbo ajustável", yes_no(turbo), "o fabricante deixa mudar os multiplicadores do turbo"));
        add(PROCESSOR, IDENTITY, line("TDP ajustável", yes_no(power), "o fabricante deixa mudar os limites de consumo"));
    }
    if let Some(amperes) = limits.amperes {
        add(PROCESSOR, IDENTITY, line("Limite de corrente", format!("{} A", decimal(amperes as f64)), "o que a placa-mãe declara aguentar"));
    }
    if limits.ring.1 > 0 {
        add(PROCESSOR, IDENTITY, line("Frequência do anel", mhz(limits.ring.1), format!("o maior que a placa-mãe permite; o menor é {}", mhz(limits.ring.0))));
    }
    // Os núcleos que nunca foram segurados não ocupam uma linha cada um.
    for (core, now, before) in limits.contained.iter().filter(|(core, now, before)| core.is_empty() || !now.is_empty() || !before.is_empty()) {
        let text = |list: &[&'static str]| if list.is_empty() { "nada".to_string() } else { list.join(", ") };
        let name = if core.is_empty() { "Segura o processador agora".to_string() } else { format!("Segura agora: {core}") };
        add(PROCESSOR, NOW, line(name, text(now), format!("já o segurou, desde a partida ou desde que zeraram o registro: {}", text(before))));
    }
    if !limits.contained.is_empty() && limits.contained.iter().all(|(_, _, before)| before.is_empty()) {
        add(PROCESSOR, NOW, line("Núcleos segurados desde a partida", "nenhum", "nem calor, nem consumo, nem corrente"));
    }
    if let Some(best) = limits.notes.iter().map(|(_, notes)| notes[0]).max() {
        // Todas iguais não escolhe ninguém.
        let varied = limits.notes.iter().any(|(_, notes)| notes[0] != best);
        let who: Vec<&str> = limits.notes.iter().filter(|(_, notes)| notes[0] == best).map(|(name, _)| name.as_str()).collect();
        add(PROCESSOR, CORES, line("Maior nota do fabricante (CPPC)", best, if varied { format!("melhores núcleos: {}", who.join(", ")) } else { "todos os núcleos têm a mesma".to_string() }));
        for (name, [note, nominal, thrifty, least]) in &limits.notes {
            add(PROCESSOR, CORES, line(format!("Nota do fabricante: {name}"), note, format!("na mesma escala: {nominal} na frequência nominal, {thrifty} na mais econômica e {least} na menor")));
        }
    }
    if let Some(celsius) = limits.celsius {
        let detail = if limits.sooner > 0 { format!("ao chegar nela ele se contém; o fabricante do computador (ou o BIOS) a baixou, e o processador aceitaria {}", Kind::Temperature.text(celsius + limits.sooner as f32)) } else { "ao chegar nela ele se contém".to_string() };
        add(PROCESSOR, IDENTITY, line("Temperatura máxima", Kind::Temperature.text(celsius), detail));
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
    processor_lines(&cpu, &layout, &items, &sockets, &mut |subject, l| sheet.lines.push(((PROCESSOR, subject), l)));
    sheet.lines.extend(breed_lines(&read_breeds(), &layout.members).into_iter().map(|l| ((PROCESSOR, CORES), l)));
    sheet.lines.extend(guards::lines(["AuthenticAMD", "HygonGenuine"].contains(&cpu.vendor.as_str()), !cpu.hypervisor.is_empty() && !cpu.own_hypervisor).into_iter().map(|l| ((PROCESSOR, GUARDS), l)));
    let devices = pci_devices();
    board_lines(&version, &items, &devices, &mut |subject, l| sheet.lines.push(((BOARD, subject), l)));
    sheet.lines.extend(maker_lines(&items).into_iter().map(|l| ((BOARD, PLATE), l)));
    sheet.lines.extend(power::sleep_lines().into_iter().map(|l| ((BOARD, POWER), l)));
    sheet.lines.extend(soldered_lines(&items, &devices).into_iter().map(|l| ((BOARD, SOLDERED), l)));
    sheet.twigs = pci_twigs(&devices);
    sheet.thirds = layout.shares.iter().map(|share| share.and_then(|index| Some((index, *layout.thirds.get(index)?)))).collect();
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

/// A segunda parte: o que o Windows demora a responder.
fn gather_more() -> Sheet {
    let mut sheet = Sheet::default();
    let devices = pci_devices();
    let named = |place: (u32, u32, u32)| devices.iter().find(|pci| pci.node.place() == Some(place)).map(|pci| pci.name.clone());
    let (lines, lists) = reserved::sheet();
    sheet.lines.extend(lines.into_iter().map(|l| ((BOARD, RESERVED), l)));
    // Uma lista sem nada já está dita nas linhas do assunto.
    sheet.twigs.extend(lists.into_iter().filter(|(_, lines)| !lines.is_empty()).map(|(name, lines)| Twig { subject: (BOARD, RESERVED), path: vec![name.to_string()], lines }));
    sheet.lines.extend(faults::lines(&named).into_iter().map(|l| ((BOARD, FAULTS), l)));
    sheet.lines.extend(uefi::lines().into_iter().map(|l| ((BOARD, BIOS), l)));
    let processors = crate::counters::groups().iter().sum::<u32>() as usize;
    sheet.lines.extend(boot_lines(cpu::read(&cpuid).max, &faults::capabilities(processors)));
    sheet.twigs.extend(usb::routers().into_iter().map(|(path, lines)| Twig { subject: (BOARD, USB), path, lines }));
    sheet.twigs.extend(usb::tree().into_iter().map(|(path, lines)| Twig { subject: (BOARD, USB), path, lines }));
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
        if m.counters.effective > 0 {
            add(PROCESSOR, line(sensors::live::EFFECTIVE, mhz(m.counters.effective), "a média, contando o tempo em repouso"));
        }
        add(PROCESSOR, line("Núcleo mais rápido", mhz(fastest), format!("a maior já vista foi {}", mhz(m.mhz_max.max(fastest)))));
        if bus > 0.0 {
            let times = |mhz: u32| format!("× {:.1}", mhz as f32 / bus).replace('.', ",");
            add(PROCESSOR, line("Multiplicador", times(fastest), format!("sobre o barramento de {}", mhz(bus as u32))));
        }
    }
    let counters = &m.counters;
    // Com mais de um cache L3 (chiplets), quanto trabalha cada grupo de núcleos que divide um.
    let mut shared: Vec<(usize, u32, f32, u32)> = Vec::new();
    for (index, third) in sheet.thirds.iter().enumerate() {
        let (Some((number, size)), Some(load)) = (third, m.core_usage.get(index)) else { continue };
        match shared.iter_mut().find(|(known, ..)| known == number) {
            Some(group) => (group.2, group.3) = (group.2 + *load, group.3 + 1),
            None => shared.push((*number, *size, *load, 1)),
        }
    }
    shared.sort_by_key(|(number, ..)| *number);
    for (number, size, sum, count) in shared {
        add(PROCESSOR, line(format!("Uso dos núcleos do cache L3 nº {}", number + 1), percent_text((sum / count as f32) as f64), format!("{count} processadores lógicos dividem {} de L3", exact(size as u64))));
    }
    for (name, count) in [("Processos", m.live as u64), ("Threads", m.threads as u64), ("Identificadores", m.handles as u64)] {
        add(PROCESSOR, line(name, thousands(count), ""));
    }
    let rate = |value: f32| format!("{}/s", thousands(value.max(0.0) as u64));
    for (name, value, why) in [
        ("Trocas de contexto", rate(counters.rates[2]), "quantas vezes por segundo um processador passou de uma thread para outra"),
        ("Chamadas ao sistema", rate(counters.rates[3]), "pedidos por segundo dos programas ao núcleo do Windows"),
        ("Interrupções", rate(counters.rates[4]), "por segundo, de todos os dispositivos e do relógio"),
        ("Fila do processador", thousands(counters.queue as u64), "threads prontas, esperando um processador livre"),
    ] {
        add(PROCESSOR, line(name, value, why));
    }
    if let Some((coarsest, finest, now)) = compat::timer_resolution() {
        let time = |ticks: u32| format!("{} ms", decimal(ticks as f64 / 10_000.0));
        add(PROCESSOR, line("Relógio do Windows", time(now), format!("vai de {} a {}; quanto menor, mais vezes o processador acorda", time(finest), time(coarsest))));
    }
    let [drawing, windows] = crate::counters::session_objects();
    for (name, (now, most)) in [("Objetos de desenho (GDI) da sessão", drawing), ("Objetos de janela (USER) da sessão", windows)] {
        if now > 0 {
            add(PROCESSOR, line(name, thousands(now as u64), if most >= now { format!("o maior desde o logon foi {}", thousands(most as u64)) } else { String::new() }));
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
        if let Some(effective) = counters.core_effective.get(index).filter(|mhz| **mhz > 0) {
            parts.push(format!("{} efetivos", mhz(*effective)));
        }
        if let Some(Some((number, size))) = sheet.thirds.get(index) {
            parts.push(format!("L3 nº {} ({})", number + 1, exact(*size as u64)));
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
    if counters.commit_peak > 0 {
        add(MEMORY, line("Maior memória comprometida", bytes(counters.commit_peak as f64), "desde que o Windows iniciou"));
    }
    match &counters.lists {
        Some(lists) => {
            add(MEMORY, line("Memória em espera", bytes(lists.waiting() as f64), "guarda o que já foi lido, e é cedida na hora a quem precisar"));
            // As prioridades de 0 a 7, em três degraus.
            for (name, from, to) in [("Em espera, prioridade baixa", 0, 4), ("Em espera, prioridade normal", 4, 6), ("Em espera, prioridade alta", 6, 8)] {
                add(MEMORY, line(name, bytes(lists.standby[from..to].iter().sum::<u64>() as f64), format!("prioridades {from} a {}", to - 1)));
            }
            add(MEMORY, line("Memória modificada", bytes(lists.modified as f64), "falta gravar no disco antes de ser cedida"));
            add(MEMORY, line("Memória livre", bytes(lists.unused() as f64), "sem nada dentro"));
            add(MEMORY, line("Memória com defeito", bytes(lists.bad as f64), if lists.bad > 0 { "o Windows tirou estas páginas de uso: teste os pentes" } else { "o Windows não tirou nenhuma página de uso" }));
        }
        None => add(MEMORY, line("Memória em espera, modificada e livre", "não informado", "este Windows só o conta a um administrador")),
    }
    if let Some(compressed) = counters.compressed {
        add(MEMORY, line("Memória comprimida", bytes(compressed as f64), "o Windows a encolheu para não a mandar ao disco"));
    }
    for (name, value, why) in [("Pool paginado", counters.pools[0], "memória do núcleo que pode ir ao disco"), ("Pool não paginado", counters.pools[1], "memória do núcleo que fica sempre na RAM")] {
        add(MEMORY, line(name, bytes(value as f64), why));
    }
    if counters.page_files.is_empty() {
        add(MEMORY, line("Arquivo de paginação", "nenhum", "sem ele, a memória comprometida não passa da instalada"));
    }
    for file in &counters.page_files {
        add(MEMORY, line(format!("Arquivo de paginação: {}", file.path), bytes(file.used as f64), format!("de {}; o maior uso foi {}", bytes(file.size as f64), bytes(file.peak as f64))));
    }
    add(MEMORY, line("Páginas lidas do disco", rate(counters.rates[0]), "por segundo; muitas o tempo todo é memória que falta"));
    add(MEMORY, line("Páginas gravadas no disco", rate(counters.rates[1]), ""));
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

/// Os assuntos que só a segunda parte preenche.
const LATER: [&str; 3] = [USB, RESERVED, FAULTS];

/// Junta as linhas, na ordem dos assuntos; `late` entra no fim de cada um, e
/// `chips` no fim da ficha de cada pente. `more` é a segunda parte, que pode não ter chegado.
fn arrange(live: Vec<Entry>, sheet: &Sheet, more: Option<&Sheet>, late: &[Entry], chips: &[Vec<Line>]) -> Data {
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
        let waiting = [(subject, line("Ainda lendo", "", "o Windows demora a responder isto"))];
        let waiting = if more.is_none() && LATER.contains(&name) { &waiting[..] } else { &[] };
        let second = more.map_or(&[][..], |more| &more.lines);
        for (_, l) in live.iter().chain(&sheet.lines).chain(second).chain(late).chain(waiting).filter(|(of, _)| *of == subject) {
            let group = *group.get_or_insert_with(|| data.group(format!("{part} — {name}"), &[part, name]));
            push(&mut data, group, &format!("{part}|{name}"), l);
        }
        for twig in sheet.twigs.iter().chain(more.into_iter().flat_map(|more| &more.twigs)).filter(|twig| twig.subject == subject) {
            let path: Vec<&str> = [part, name].into_iter().chain(twig.path.iter().map(String::as_str)).collect();
            let group = data.group(path.join(" — "), &path);
            let scope = path[1..].join("|");
            twig.lines.iter().for_each(|l| push(&mut data, group, &scope, l));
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

/// A ficha, pedida a quem demora (numa thread própria) na primeira vez.
fn sheets() -> (Option<Arc<Sheet>>, Option<Arc<Sheet>>) {
    let mut state = state();
    if state.sheet.is_none() && !state.loading {
        state.loading = true;
        std::thread::spawn(|| {
            let sheet = Arc::new(gather());
            crate::hardware::state().sheet = Some(sheet);
            let more = Arc::new(gather_more());
            let mut state = crate::hardware::state();
            (state.more, state.loading) = (Some(more), false);
        });
    }
    (state.sheet.clone(), state.more.clone())
}

/// O que a página Performance mostra da ficha.
#[derive(Clone, Default)]
pub struct Brief {
    /// Nome e valor, como na ficha, na ordem dela.
    pub processor: Vec<(String, String)>,
    pub memory: Vec<(String, String)>,
    /// Cada processador lógico é dos de desempenho? `None`: só há um tipo de núcleo.
    pub kinds: Vec<Option<bool>>,
    /// A memória que os pentes somam, em bytes.
    pub installed: u64,
}

/// `None` enquanto a ficha não chega.
pub fn summary() -> Option<Brief> {
    let sheet = sheets().0?;
    const PROCESSOR_FACTS: [&str; 7] = ["Nome", "Frequência base", "Frequência máxima", "Processadores instalados", "Núcleos", "Processadores lógicos", "Virtualização ligada no BIOS"];
    const MEMORY_FACTS: [&str; 5] = ["Memória instalada", "Tipo", "Velocidade", "Canais em uso", "Encaixes ocupados"];
    let pick = |part: &str, wanted: &dyn Fn(&str) -> bool| {
        let own = sheet.lines.iter().filter(|(subject, line)| subject.0 == part && wanted(&line.item));
        own.map(|(_, line)| (line.item.clone(), line.value.clone())).collect::<Vec<_>>()
    };
    Some(Brief {
        processor: pick(PROCESSOR, &|name| PROCESSOR_FACTS.contains(&name) || name.starts_with("Cache L")),
        memory: pick(MEMORY, &|name| MEMORY_FACTS.contains(&name)),
        kinds: sheet.members.iter().map(|(_, kind)| *kind).collect(),
        installed: sheet.installed,
    })
}

pub fn section(m: &Metrics) -> Data {
    sensors::watch();
    let (sheet, more) = sheets();
    match sheet {
        Some(sheet) => {
            let (facts, missing) = (kernel::facts(), kernel::state().why_missing());
            let mut late = direct_lines(&facts, missing, &sheet);
            late.extend(power::lines().into_iter().map(|l| ((PROCESSOR, POWER), l)));
            late.extend(power::others().into_iter().map(|l| ((BOARD, POWER), l)));
            // A temperatura de cada um vem com os sensores.
            let readings = sensors::readings_of(Class::Memory);
            let mut chips = vec![Vec::new(); sheet.modules.len()];
            for (index, (chip, place)) in facts.modules.iter().zip(match_chips(&sheet.modules, &facts.modules)).enumerate() {
                let celsius = readings.iter().find(|reading| reading.name == kernel::module_name(index)).and_then(|reading| if let Value::Number(value) = reading.value { Some(value) } else { None });
                if let Some(place) = place {
                    chips[place] = chip_lines(chip, celsius);
                }
            }
            arrange(live(m, &sheet), &sheet, more.as_deref(), &late, &chips)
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
        let more = Sheet { lines: vec![((BOARD, FAULTS), line("Travamentos", "nenhum", ""))], twigs: vec![Twig { subject: (BOARD, USB), path: vec!["Raiz".into(), "Hub".into()], lines: vec![line("Portas", 4, "")] }], ..Default::default() };
        let data = arrange(vec![((PROCESSOR, NOW), line("Uso", "3 %", ""))], &sheet, Some(&more), &late, &[Vec::new(), vec![line("Temperatura", "40 °C", "")]]);
        assert_eq!(data.rows.iter().map(|row| row.cells[0].as_str()).collect::<Vec<_>>(), ["Uso", "Nome", "TDP", "Portas", "Travamentos", "Tipo", "Capacidade", "Capacidade", "Temperatura"]);
        let paths: Vec<String> = (0..data.groups.len()).map(|group| data.path(group).join(">")).collect();
        assert_eq!(paths, ["Processador>Agora", "Processador>Identificação", "Placa-mãe>Dispositivos USB>Raiz>Hub", "Placa-mãe>Falhas registradas", "Memória>Resumo", "Memória>Pentes>A1", "Memória>Pentes>B1"]);
        let keys: std::collections::HashSet<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys.len(), data.rows.len());
        assert_eq!([part_of(&data.groups[6]), subject_of(&data.groups[6])], [MEMORY, MODULES]);
        // Antes de a segunda parte chegar, os assuntos dela avisam.
        let early = arrange(Vec::new(), &sheet, None, &[], &[]);
        assert_eq!(early.rows.iter().filter(|row| row.cells[0] == "Ainda lendo").count(), LATER.len());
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

    #[test]
    fn tipos_de_nucleo() {
        let of = |kind, third| Some(cpu::Breed { kind, variant: Some(2), third });
        let (fast, small, low) = (of("A", true), of("B", true), of("B", false));
        // Um núcleo com duas linhas, dois de eficiência e um sem L3.
        let lines = breed_lines(&[fast, fast, small, small, low, None], &[(0, 1), (0, 1), (1, 0), (2, 0), (3, 0)]);
        assert_eq!(lines.iter().map(|l| l.value.as_str()).collect::<Vec<_>>(), ["1 núcleo", "1 núcleo", "2 núcleos"]);
        assert_eq!(lines[1].detail, "processadores lógicos 5; sem o cache L3 dos outros; variante 2 do projeto");
        assert_eq!(lines[2].detail, "processadores lógicos 3, 4; variante 2 do projeto");
        assert_eq!((spans(&[1, 2, 3, 5, 7, 8]), breed_lines(&[None], &[]).len()), ("1–3, 5, 7, 8".to_string(), 0));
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
        let more = gather_more();
        for ((part, subject), l) in &more.lines {
            println!("{part} · {subject} · {} = {} ({})", l.item, l.value, l.detail);
        }
        for twig in sheet.twigs.iter().chain(&more.twigs) {
            twig.lines.iter().for_each(|l| println!("{} · {} · {} = {} ({})", twig.subject.1, twig.path.join(" > "), l.item, l.value, l.detail));
        }
        for ((part, subject), l) in &sheet.lines {
            println!("{part} · {subject} · {} = {} ({})", l.item, l.value, l.detail);
        }
        for Module { place, lines, .. } in &sheet.modules {
            lines.iter().for_each(|l| println!("{place} · {} = {} ({})", l.item, l.value, l.detail));
        }
        assert!(sheet.lines.iter().any(|((part, subject), _)| (*part, *subject) == (PROCESSOR, INSTRUCTIONS)));
    }
}
