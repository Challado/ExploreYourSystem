//! A página "Processador e placa-mãe": a ficha do processador, da placa-mãe, do
//! BIOS e de cada pente de memória, como a do programa principal.
//!
//! De onde vem: a instrução CPUID (que os 386 e os primeiros 486 não têm), a
//! tabela SMBIOS que o fabricante gravou no BIOS e o registro. No 95, 98 e Me o
//! BIOS está à vista na memória; no XP o Windows guarda uma cópia da tabela; no NT
//! e no 2000 ela se lê, só para leitura, pela memória física. Nada é gravado.

mod chip;
pub mod devices;
mod smbios;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use devices::{Device, Kind};

use crate::disks::{Line, item, line, node, yes_no};
use crate::pages::Row;
use crate::reg::Key;
use crate::sys::{u32_at, windows};
use crate::text::*;
use crate::win::*;

const PROCESSOR: &str = "Processador";
const BOARD: &str = "Placa-mãe";
const MEMORY: &str = "Memória";

const NOW: &str = "Agora";
const IDENTITY: &str = "Identificação";
const CORES: &str = "Núcleos e caches";
const FEATURES: &str = "Recursos";
const INSTRUCTIONS: &str = "Instruções";
const PLATE: &str = "Placa e computador";
const BIOS: &str = "BIOS";
const SLOTS: &str = "Slots";
const PORTS: &str = "Conectores";
const SOLDERED: &str = "Dispositivos na placa";
const DECLARED: &str = "Sensores declarados pelo BIOS";
const TROUBLED: &str = "Dispositivos com problema";
const PCI: &str = "Dispositivos PCI";
const ISA: &str = "Dispositivos ISA";
const PCMCIA: &str = "Dispositivos PCMCIA";
const USB: &str = "Dispositivos USB";
const TAKEN: &str = "O que cada dispositivo ocupa";
const INTERRUPTS: &str = "Interrupções (IRQ)";
const SUMMARY: &str = "Resumo";
const MODULES: &str = "Pentes";

/// As partes e os assuntos de cada uma, na ordem em que aparecem.
const PARTS: [(&str, &[&str]); 3] = [
    (PROCESSOR, &[NOW, IDENTITY, CORES, FEATURES, INSTRUCTIONS]),
    (BOARD, &[NOW, TROUBLED, PLATE, BIOS, SLOTS, SOLDERED, PORTS, DECLARED, PCI, ISA, PCMCIA, USB, INTERRUPTS, TAKEN]),
    (MEMORY, &[NOW, SUMMARY, MODULES]),
];

const CPU_KEY: &str = "Hardware\\Description\\System\\CentralProcessor\\0";

#[derive(Default)]
pub struct Hardware {
    /// O que não muda, por parte.
    sheet: Option<Sheet>,
    /// O contador de ciclos do processador e o relógio, na última leitura.
    clock: Clock,
}

/// A frequência de agora, entre uma leitura e a seguinte.
#[derive(Default)]
pub struct Clock {
    before: Option<(u64, u64)>,
    /// O processador conta os ciclos? Pergunta-se uma vez.
    counts: Option<bool>,
    last: Option<u32>,
}

impl Clock {
    /// Em MHz, com o que se sabe dela. No 2000 e no XP o Windows diz a escolhida pela
    /// economia de energia; nos outros, contam-se os ciclos.
    pub fn read(&mut self) -> Option<(u32, String)> {
        let mut info = [0u32; 6 * 32];
        // `ProcessorInformation`: número, a maior, a de agora, o limite e os repousos.
        if unsafe { CallNtPowerInformation(11, 0, 0, info.as_mut_ptr(), core::mem::size_of_val(&info) as u32) } == 0
            && let Some(found) = chosen(&info)
        {
            return Some(found);
        }
        if !*self.counts.get_or_insert_with(|| has_cpuid() && chip::read(&cpuid).counts_cycles) {
            return None;
        }
        let now = clock()?;
        let mut per_second = 0;
        unsafe { QueryPerformanceFrequency(&mut per_second) };
        match self.before.map(|before| frequency(before, now, per_second)) {
            // Cedo demais: vale a última, e o intervalo continua.
            Some(None) if self.before.is_some_and(|before| now.0 > before.0 && now.1 > before.1) => {}
            found => (self.before, self.last) = (Some(now), found.flatten()),
        }
        self.last.map(|found| (found, tr("contando os ciclos do processador")))
    }
}

fn chosen(info: &[u32]) -> Option<(u32, String)> {
    let (top, now, limit) = (info[1], info[2], info[3]);
    (now > 0 && top >= now).then(|| (now, if limit > 0 && limit < top { fill("de {0}; o Windows a limita a {1}", &[&mhz(top), &mhz(limit)]) } else { fill("de {0}", &[&mhz(top)]) }))
}

#[derive(Default)]
struct Sheet {
    lines: Vec<(&'static str, Line)>,
    /// Cada pente, com o nome do encaixe.
    modules: Vec<(String, Vec<Line>)>,
    /// O clock do barramento, em MHz.
    bus: u32,
    /// O que os pentes somam, em KB.
    installed: u32,
}

// --- O que se pergunta ao processador e ao Windows ------------------------------------------------

/// O 386 e os primeiros 486 não têm a instrução CPUID: neles este bit não muda.
fn has_cpuid() -> bool {
    let (before, after): (u32, u32);
    unsafe {
        core::arch::asm!(
            "pushfd", "pop {a}", "mov {b}, {a}", "xor {b}, 0x200000",
            "push {b}", "popfd", "pushfd", "pop {b}", "push {a}", "popfd",
            a = out(reg) before, b = out(reg) after
        );
    }
    (before ^ after) & 0x20_0000 != 0
}

fn cpuid(leaf: u32, sub: u32) -> [u32; 4] {
    let found = core::arch::x86::__cpuid_count(leaf, sub);
    [found.eax, found.ebx, found.ecx, found.edx]
}

/// Os ciclos do processador e o relógio do Windows, no mesmo instante.
fn clock() -> Option<(u64, u64)> {
    let mut now = 0;
    unsafe {
        // Cada processador tem o seu contador: pergunta-se sempre ao primeiro.
        let thread = GetCurrentThread();
        let before = SetThreadAffinityMask(thread, 1);
        let there = QueryPerformanceCounter(&mut now) != 0;
        let cycles = core::arch::x86::_rdtsc();
        if before != 0 {
            SetThreadAffinityMask(thread, before);
        }
        there.then_some((cycles, now))
    }
}

/// A frequência entre duas leituras, em MHz; `None` se não faz sentido.
fn frequency(before: (u64, u64), now: (u64, u64), per_second: u64) -> Option<u32> {
    let (cycles, ticks) = (now.0.checked_sub(before.0)?, now.1.checked_sub(before.1)?);
    // Menos de 200 ms medem mal.
    if per_second == 0 || ticks < per_second / 5 {
        return None;
    }
    let microseconds = ticks.checked_mul(1_000_000)? / per_second;
    let mhz = (cycles + microseconds / 2) / microseconds.max(1);
    (10..=10_000).contains(&mhz).then_some(mhz as u32)
}

/// Copia um pedaço da memória do BIOS, sem derrubar o programa se não houver.
fn first_megabyte() -> Vec<u8> {
    const START: usize = 0xE_0000;
    const SIZE: usize = 0x2_0000;
    let mut out = vec![0u8; SIZE];
    let copy = |from: usize, out: &mut [u8]| unsafe {
        for page in 0..SIZE / 4096 {
            let mut got = 0;
            ReadProcessMemory(GetCurrentProcess(), from + page * 4096, out[page * 4096..].as_mut_ptr(), 4096, &mut got);
        }
    };
    if !windows().nt {
        copy(START, &mut out);
        return out;
    }
    unsafe {
        let name: Vec<u16> = "\\Device\\PhysicalMemory".encode_utf16().collect();
        let text = [(name.len() * 2) | (name.len() * 2) << 16, name.as_ptr() as usize];
        // OBJECT_ATTRIBUTES: tamanho, raiz, nome, sem diferenciar maiúsculas.
        let about = [24usize, 0, text.as_ptr() as usize, 0x40, 0, 0];
        let mut section = 0;
        if NtOpenSection(&mut section, 4, about.as_ptr()) < 0 {
            return Vec::new();
        }
        let (mut base, mut size, mut at) = (0, SIZE, START as u64);
        let mapped = NtMapViewOfSection(section, GetCurrentProcess(), &mut base, 0, SIZE, &mut at, &mut size, 1, 0, 2) >= 0;
        if mapped {
            copy(base, &mut out);
            NtUnmapViewOfSection(GetCurrentProcess(), base);
        }
        CloseHandle(section);
        if mapped { out } else { Vec::new() }
    }
}

/// A tabela SMBIOS: a cópia que o Windows guarda ou a do próprio BIOS.
fn read_smbios() -> (String, Vec<smbios::Item>) {
    let kept = Key::open(HKLM, "System\\CurrentControlSet\\Services\\mssmbios\\Data").and_then(|key| key.bytes("SMBiosData"));
    if let Some((_, data)) = kept.filter(|(_, data)| data.len() > 8) {
        return (format!("{}.{}", data[1], data[2]), smbios::parse(&data[8..]));
    }
    smbios::find(&first_megabyte(), 0xE_0000)
}

fn registry(path: &str, name: &str) -> String {
    Key::open(HKLM, path).and_then(|key| key.text(name)).unwrap_or_default()
}

/// O que cada classe do barramento PCI é.
fn pci_class(class: u32) -> &'static str {
    match (class >> 8, class & 0xFF) {
        (1, 1) => "IDE",
        (1, 6) => "SATA",
        (1, 0) => "SCSI",
        (1, _) => "Armazenamento",
        (2, _) => "Rede",
        (0 | 3, _) => "Vídeo",
        (4, 1 | 3) => "Áudio",
        (4, _) => "Multimídia",
        (6, 0) => "Ponte do processador",
        (6, 1) => "Chipset",
        (6, _) => "Ponte",
        (7, _) => "Comunicação",
        (8, _) => "Sistema",
        (0x0C, 0) => "FireWire",
        (0x0C, 3) => "USB",
        (0x0C, 5) => "SMBus",
        _ => "Outro",
    }
}

// --- A ficha ------------------------------------------------------------------------------------------

/// Um tamanho exato de memória ou de cache: "48 KB", "24 MB", "16 GB".
fn whole(size: u64) -> String {
    let (value, unit) = match size {
        _ if size >= 1 << 30 && size.is_multiple_of(1 << 30) => (size >> 30, "GB"),
        _ if size >= 1 << 20 && size.is_multiple_of(1 << 20) => (size >> 20, "MB"),
        _ => (size >> 10, "KB"),
    };
    format!("{} {unit}", thousands(value))
}

fn mhz(value: u32) -> String {
    format!("{} MHz", thousands(value as u64))
}

fn times(mhz: u32, bus: u32) -> String {
    format!("× {}", tenths(((mhz * 10 + bus / 2) / bus) as u64))
}

fn processor_lines(cpu: &chip::Cpu, items: &[smbios::Item], logical: u32) -> Vec<Line> {
    let mut out = Vec::new();
    let mut add = |subject, name: &str, value: String, detail: String| {
        if !value.is_empty() {
            out.push(line(subject, name, value, detail));
        }
    };
    let none = String::new;
    let design = chip::design(cpu);
    let named = [cpu.brand.clone(), registry(CPU_KEY, "ProcessorNameString"), design.map_or(none(), |d| d.0.to_string()), registry(CPU_KEY, "Identifier")];
    add(IDENTITY, "Nome", named.into_iter().find(|name| !name.is_empty()).unwrap_or_else(|| tr("Este processador não diz quem é (não tem a instrução CPUID).")), none());
    if let Some((name, process)) = design {
        add(IDENTITY, "Codinome", name.to_string(), tr("o projeto, pelo modelo do processador"));
        add(IDENTITY, "Processo de fabricação", process.to_string(), none());
    }
    let vendor = if cpu.vendor.is_empty() { registry(CPU_KEY, "VendorIdentifier") } else { cpu.vendor.clone() };
    add(IDENTITY, "Fabricante", chip::maker(&vendor).to_string(), vendor);
    if cpu.signature != 0 {
        let detail = fill("CPUID {0}: família {1}h, modelo {2}h", &[&format!("{:08X}", cpu.signature), &format!("{:X}", cpu.family), &format!("{:X}", cpu.model)]);
        add(IDENTITY, "Família, modelo e revisão", format!("{} / {} / {}", cpu.family, cpu.model, cpu.stepping), detail);
    }
    add(IDENTITY, "Nome da revisão", chip::stepping(cpu).to_string(), tr("o nome que o fabricante dá a esta revisão"));
    let revision = |name: &str| Key::open(HKLM, CPU_KEY).and_then(|key| key.bytes(name)).filter(|(_, data)| data.len() >= 8).map_or(0, |(_, data)| [u32_at(&data, 4), u32_at(&data, 0)].into_iter().find(|v| !matches!(*v, 0 | u32::MAX)).unwrap_or(0));
    let update = revision("Update Revision");
    if update != 0 {
        add(IDENTITY, "Microcódigo", format!("0x{update:X}"), tr("a correção que o BIOS ou o Windows carregou nele"));
        let first = revision("Previous Update Revision");
        if first != 0 {
            add(IDENTITY, "Microcódigo do BIOS", format!("0x{first:X}"), tr(if first == update { "o Windows não trouxe um mais novo" } else { "o Windows trocou por um mais novo" }));
        }
    }
    let sockets: Vec<&smbios::Item> = items.iter().filter(|item| item.kind == 4 && item.byte(0x18).is_none_or(|status| status & 0x40 != 0)).collect();
    for (index, item) in sockets.iter().enumerate() {
        let label = |name: &str| if sockets.len() > 1 { format!("{} ({})", tr(name), index + 1) } else { tr(name) };
        let (place, socket) = (item.text(4), item.byte(0x19).map_or("", smbios::socket));
        let (value, detail) = if socket.is_empty() { (place, none()) } else { (match socket.strip_prefix("Soquete ") {
            Some(number) => fill("Soquete {0}", &[number]),
            None => tr(socket),
        }, place) };
        add(IDENTITY, &label("Soquete"), value, detail);
        if let Some(raw) = item.byte(0x11).filter(|raw| raw & 0x80 != 0 && raw & 0x7F != 0) {
            add(IDENTITY, &label("Tensão declarada"), format!("{} V", tenths((raw & 0x7F) as u64)), tr("a que o BIOS anotou ao ligar"));
        }
        if let Some(fastest) = item.word(0x14).filter(|v| *v > 0 && *v < 10_000) {
            add(IDENTITY, &label("Frequência máxima"), mhz(fastest as u32), tr("a maior que a placa-mãe aceita, segundo o BIOS"));
        }
        for (name, at) in [("Número de série do processador", 0x20), ("Código do processador", 0x22), ("Patrimônio do processador", 0x21)] {
            add(IDENTITY, &label(name), item.text(at), none());
        }
    }
    if let Some(measured) = Key::open(HKLM, CPU_KEY).and_then(|key| key.number("~MHz")).filter(|v| *v > 0) {
        add(IDENTITY, "Frequência base", mhz(measured), tr("a que o Windows mediu ao ligar"));
    }
    if !cpu.hypervisor.is_empty() {
        add(IDENTITY, "Hipervisor", cpu.hypervisor.clone(), tr("o Windows está numa máquina virtual"));
    }

    if cpu.cores > 0 {
        add(CORES, "Núcleos", cpu.cores.to_string(), none());
    }
    add(CORES, "Processadores lógicos", logical.to_string(), if cpu.threads > cpu.cores.max(1) { tr("cada núcleo atende duas linhas de execução (SMT, Hyper-Threading)") } else { none() });
    let board = |level: u8| items.iter().filter(move |item| item.kind == 7 && item.word(5).unwrap_or(0) as u8 % 8 + 1 == level);
    for cache in &cpu.caches {
        let name = match cache.kind {
            1 => "Cache L{0} de instruções",
            2 => "Cache L{0} de dados",
            3 => "Cache L{0} de micro-operações",
            _ => "Cache L{0}",
        };
        let ways = match cache.ways {
            0 => none(),
            0xFF => tr("totalmente associativo"),
            ways => fill("{0} vias", &[&ways.to_string()]),
        };
        let lines = if cache.line > 0 { fill("linhas de {0} bytes", &[&cache.line.to_string()]) } else { none() };
        // O de micro-operações se conta em milhares delas.
        let value = if cache.kind == 3 { fill("{0} mil micro-operações", &[&(cache.size >> 10).to_string()]) } else { whole(cache.size as u64) };
        add(CORES, &fill(name, &[&cache.level.to_string()]), value, [ways, lines].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", "));
    }
    // Como cada nível grava e se corrige: só o BIOS diz.
    for level in 1..=3 {
        if let Some(item) = board(level).next().filter(|_| cpu.caches.iter().any(|cache| cache.level == level)) {
            let known: Vec<String> = smbios::cache(item).into_iter().map(tr).collect();
            add(CORES, &fill("Cache L{0}, segundo o BIOS", &[&level.to_string()]), known.join(", "), none());
        }
    }
    // Nos antigos, o segundo cache ficava na placa-mãe: só o BIOS sabe dele.
    for item in items.iter().filter(|item| item.kind == 7) {
        let (level, size) = (item.word(5).unwrap_or(0) as u8 % 8 + 1, item.word(9).unwrap_or(0));
        let bytes = if size & 0x8000 != 0 { (size as u64 & 0x7FFF) << 16 } else { (size as u64) << 10 };
        if bytes > 0 && !cpu.caches.iter().any(|cache| cache.level == level) {
            add(CORES, &fill("Cache L{0}", &[&level.to_string()]), whole(bytes), [tr("segundo o BIOS")].into_iter().chain(smbios::cache(item).into_iter().map(tr)).chain(item.byte(0x0F).filter(|time| *time > 0).map(|time| format!("{time} ns"))).collect::<Vec<_>>().join(", "));
        }
    }
    for (level, kind, entries, pages) in &cpu.tlbs {
        let name = match kind {
            1 => "TLB L{0} de instruções",
            2 => "TLB L{0} de dados",
            _ => "TLB L{0}",
        };
        let twin = cpu.tlbs.iter().filter(|other| (other.0, other.1) == (*level, *kind)).count() > 1;
        let name = fill(name, &[&level.to_string()]);
        add(CORES, &if twin { format!("{name} ({pages})") } else { name }, fill("{0} entradas", &[&entries.to_string()]), fill("endereços já traduzidos, para páginas de {0}", &[pages]));
    }
    if cpu.address.0 > 0 {
        add(CORES, "Endereços de memória", fill("{0} bits", &[&cpu.address.0.to_string()]), fill("físicos, até {0}", &[&whole(1u64 << cpu.address.0.min(63))]));
    }
    for (name, on, why) in &cpu.features {
        add(FEATURES, name, yes_no(*on), tr(why));
    }
    let policy = ["Desligada", "Ligada para todos", "Só para o Windows", "Todos, menos os escolhidos"].get(unsafe { GetSystemDEPPolicy() } as usize);
    add(FEATURES, "Prevenção de execução de dados (DEP)", policy.map_or(none(), |text| tr(text)), tr("quais programas o Windows impede de executar dados"));
    for (family, names) in chip::FAMILIES {
        let list: Vec<&str> = names.iter().copied().filter(|name| cpu.instructions.contains(name)).collect();
        if !list.is_empty() {
            add(INSTRUCTIONS, family, list.len().to_string(), list.join(", "));
        }
    }
    out
}

/// Os segundos desde 1970 (UTC), no formato da região.
pub fn stamp(seconds: u32) -> String {
    crate::text::moment((seconds as u64 + 11_644_473_600) * 10_000_000)
}

/// Um registro do diário do NT: a hora, o número, quem anotou e os textos.
#[derive(PartialEq, Debug)]
pub struct Event<'a> {
    pub time: u32,
    pub id: u32,
    pub source: &'a [u8],
    texts: &'a [u8],
}

impl Event<'_> {
    /// Os textos que entram na frase do evento, em ordem.
    pub fn texts(&self) -> Vec<String> {
        self.texts.split(|b| *b == 0).map(from_page).collect()
    }
}

/// Os registros de um pedaço do diário.
fn events(mut data: &[u8]) -> Vec<Event<'_>> {
    let mut out = Vec::new();
    while data.len() >= 56 {
        let dword = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let size = dword(0) as usize;
        if size < 56 || size > data.len() || data[4..8] != *b"LfLe" {
            break;
        }
        let name = &data[56..size];
        let source = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
        // Quantos textos, e onde começam: vão até os dados do evento.
        let texts = if dword(24) >> 16 > 0 { data[..size].get(dword(36) as usize..size - 4) } else { None };
        out.push(Event { time: dword(12), id: dword(20) & 0xFFFF, source, texts: texts.unwrap_or(&[]) });
        data = &data[size..];
    }
    out
}

/// Quantos eventos de cada tipo o registro do sistema tem e quando foi o último, e desde
/// quando o Windows anota.
pub fn count_events(wanted: &[(&[u8], &[u32])]) -> Option<(u32, Vec<(u32, u32)>)> {
    let mut found = vec![(0, 0); wanted.len()];
    let since = each_event(|event| {
        if let Some(kind) = wanted.iter().position(|(name, ids)| *name == event.source && ids.contains(&event.id)) {
            let (total, last) = &mut found[kind];
            if *total == 0 {
                *last = event.time;
            }
            *total += 1;
        }
    })?;
    Some((since, found))
}

/// Passa por todos os do sistema, do mais novo para o mais velho, e diz a hora do mais
/// velho. O 95, o 98 e o Me não têm esse registro.
pub fn each_event(mut each: impl FnMut(&Event)) -> Option<u32> {
    let mut since = None;
    unsafe {
        let log = OpenEventLogA(0, c"System".as_ptr() as *const u8);
        if log == 0 {
            return None;
        }
        let mut data = vec![0u8; 64 << 10];
        let (mut read, mut needed) = (0, 0);
        // Em ordem, do mais novo para o mais velho.
        while ReadEventLogA(log, 1 | 8, 0, data.as_mut_ptr(), data.len() as u32, &mut read, &mut needed) != 0 && read > 0 {
            for event in events(&data[..(read as usize).min(data.len())]) {
                since = Some(event.time);
                each(&event);
            }
        }
        CloseEventLog(log);
    }
    since
}

/// Telas azuis e desligamentos no susto: quantos, o último e, das primeiras, o código.
fn faults() -> Option<(u32, [(u32, u32); 2], String)> {
    let (mut found, mut code) = ([(0, 0); 2], String::new());
    let since = each_event(|event| {
        let kind = match (event.source, event.id) {
            (b"Save Dump", 1001) => 0,
            (b"EventLog", 6008) => 1,
            _ => return,
        };
        if found[kind].0 == 0 {
            found[kind].1 = event.time;
            if kind == 0 {
                code = event.texts().into_iter().next().unwrap_or_default();
            }
        }
        found[kind].0 += 1;
    })?;
    Some((since, found, code))
}

/// "0x0000000a (0x…, …)": o código e o nome que a Microsoft lhe dá.
fn crash(text: &str) -> Option<(String, &'static str)> {
    let digits = text.trim().strip_prefix("0x")?.split(|c: char| !c.is_ascii_hexdigit()).next()?;
    let code = u32::from_str_radix(digits, 16).ok()?;
    let name = match code & 0x0FFF_FFFF {
        0x0A => "IRQL_NOT_LESS_OR_EQUAL",
        0x19 => "BAD_POOL_HEADER",
        0x1A => "MEMORY_MANAGEMENT",
        0x1E => "KMODE_EXCEPTION_NOT_HANDLED",
        0x23 => "FAT_FILE_SYSTEM",
        0x24 => "NTFS_FILE_SYSTEM",
        0x2E => "DATA_BUS_ERROR",
        0x3F => "NO_MORE_SYSTEM_PTES",
        0x4E => "PFN_LIST_CORRUPT",
        0x50 => "PAGE_FAULT_IN_NONPAGED_AREA",
        0x77 => "KERNEL_STACK_INPAGE_ERROR",
        0x7A => "KERNEL_DATA_INPAGE_ERROR",
        0x7B => "INACCESSIBLE_BOOT_DEVICE",
        0x7E => "SYSTEM_THREAD_EXCEPTION_NOT_HANDLED",
        0x7F => "UNEXPECTED_KERNEL_MODE_TRAP",
        0x8E => "KERNEL_MODE_EXCEPTION_NOT_HANDLED",
        0x9C => "MACHINE_CHECK_EXCEPTION",
        0x9F => "DRIVER_POWER_STATE_FAILURE",
        0xC2 => "BAD_POOL_CALLER",
        0xD1 => "DRIVER_IRQL_NOT_LESS_OR_EQUAL",
        0xEA => "THREAD_STUCK_IN_DEVICE_DRIVER",
        0xF4 => "CRITICAL_OBJECT_TERMINATION",
        _ => "",
    };
    Some((format!("0x{code:08X}"), name))
}

/// Como o NT trata a placa-mãe (a HAL), escolhido na instalação: explica por que um computador
/// não se desliga sozinho ou só usa um processador. Do 2000 em diante.
fn abstraction() -> (String, String) {
    const CLASS: &str = "{4D36E966-E325-11CE-BFC1-08002BE10318}";
    if !windows().nt {
        return Default::default();
    }
    let root = "System\\CurrentControlSet\\Enum\\Root";
    // O computador é um "dispositivo" sem barramento; a classe guarda também os que já foram.
    let kinds = Key::open(HKLM, root).map_or(Vec::new(), |key| key.keys());
    let device = kinds.iter().filter_map(|kind| Key::open(HKLM, &format!("{root}\\{kind}\\0000"))).find_map(|key| key.text("Driver").filter(|driver| driver.to_ascii_uppercase().starts_with(CLASS)));
    let driver = device.unwrap_or_else(|| format!("{CLASS}\\0000"));
    let Some(key) = Key::open(HKLM, &format!("System\\CurrentControlSet\\Control\\Class\\{driver}")) else { return Default::default() };
    (key.text("DriverDesc").unwrap_or_default(), tr(layer(&key.text("MatchingDeviceId").unwrap_or_default())))
}

fn layer(id: &str) -> &'static str {
    match id.to_ascii_lowercase().as_str() {
        "acpiapic_mp" => "com ACPI e APIC, para vários processadores",
        "acpiapic_up" => "com ACPI e APIC, para um processador",
        "acpiapic" => "com ACPI e APIC",
        "acpipic_up" => "com ACPI e sem APIC, para um processador",
        "mps_mp" => "sem ACPI e com APIC, para vários processadores",
        "mps_up" => "sem ACPI e com APIC, para um processador",
        "e_isa_up" => "sem ACPI nem APIC: o computador pode não se desligar sozinho",
        _ => "",
    }
}

fn board_lines(version: &str, items: &[smbios::Item], devices: &[Device]) -> Vec<Line> {
    let first = |kind: u8| items.iter().find(|item| item.kind == kind);
    let mut out: Vec<Line> = Vec::new();
    let mut add = |subject, name: &str, value: String, detail: String| {
        if !value.is_empty() {
            // Dois slots podem ter o mesmo nome.
            let twins = out.iter().filter(|l| l.0 == subject && (l.1 == name || l.1.starts_with(&format!("{name} (")))).count();
            out.push((subject, if twins > 0 { format!("{name} ({})", twins + 1) } else { name.to_string() }, value, detail));
        }
    };
    let none = String::new;
    let or = |value: String, other: String| if value.is_empty() { other } else { value };
    let text = |item: Option<&smbios::Item>, at: usize| item.map_or(none(), |item| item.text(at));
    for (name, at) in [("Fabricante da placa-mãe", 4), ("Placa-mãe", 5), ("Versão da placa-mãe", 6), ("Número de série da placa-mãe", 7), ("Patrimônio da placa-mãe", 8), ("Lugar da placa-mãe", 0x0A)] {
        add(PLATE, &tr(name), text(first(2), at), none());
    }
    for (name, at) in [("Fabricante do computador", 4), ("Computador", 5), ("Família do computador", 0x1A), ("Versão do computador", 6), ("Código do modelo (SKU)", 0x19), ("Número de série do computador", 7)] {
        add(PLATE, &tr(name), text(first(1), at), none());
    }
    add(PLATE, &tr("Gabinete"), first(3).and_then(|item| item.byte(5)).map_or(none(), |code| tr(smbios::chassis(code))), none());
    for (name, at) in [("Fabricante do gabinete", 4), ("Versão do gabinete", 6), ("Número de série do gabinete", 7), ("Patrimônio do gabinete", 8)] {
        add(PLATE, &tr(name), text(first(3), at), none());
    }
    add(PLATE, &tr("Temperatura do gabinete ao ligar"), first(3).and_then(|item| item.byte(0x0B)).map_or(none(), |code| tr(smbios::condition(code))), tr("segundo o BIOS"));
    if let Some(system) = first(1) {
        add(PLATE, &tr("Identificador único (UUID)"), smbios::uuid(system), none());
        add(PLATE, &tr("O que ligou o computador"), system.byte(0x18).map_or(none(), |code| tr(smbios::wake(code))), none());
    }
    if let Some((supply, watts)) = items.iter().filter(|item| item.kind == 39).find_map(|item| Some((item, item.word(0x0C).filter(|watts| *watts > 0 && *watts < 0x8000)?))) {
        add(PLATE, &tr("Fonte de alimentação"), format!("{} W", thousands(watts as u64)), [supply.text(7), supply.text(5)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" "));
    }
    let (layer, detail) = abstraction();
    add(PLATE, &tr("Camada do hardware (HAL)"), layer, detail);
    let joined = |parts: &[String]| parts.iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join("; ");
    let revised = |pci: &Device| joined(&[pci.id.clone(), fill("revisão {0}", &[&pci.revision]), pci.driver.clone()]);
    for (class, name) in [(0x0600, "Ponte do processador"), (0x0601, "Chipset")] {
        let mut bridges: Vec<&Device> = devices.iter().filter(|pci| pci.class == class).collect();
        bridges.dedup_by(|one, other| one.name == other.name && one.id == other.id && one.revision == other.revision);
        for pci in bridges.into_iter().take(4) {
            add(PLATE, &tr(name), pci.name.clone(), revised(pci));
        }
    }
    let texts = items.iter().filter(|item| item.kind == 11).flat_map(|item| (1..=item.byte(4).unwrap_or(0) as usize).map(|index| item.string(index)));
    for (index, text) in texts.filter(|text| !text.is_empty()).enumerate() {
        add(PLATE, &fill("Texto do fabricante {0}", &[&(index + 1).to_string()]), text, none());
    }
    if let Some((since, faults, code)) = faults() {
        let since = stamp(since);
        for ((name, none), (total, last)) in [("Telas azuis", "Nenhuma"), ("Desligamentos inesperados", "Nenhum")].into_iter().zip(faults) {
            if total == 0 {
                add(PLATE, &tr(name), tr(none), fill("o registro do Windows vem desde {0}", &[&since]));
            } else {
                add(PLATE, &tr(name), thousands(total as u64), fill("o último em {0}; o registro do Windows vem desde {1}", &[&stamp(last), &since]));
            }
        }
        if let Some((code, name)) = crash(&code) {
            add(PLATE, &tr("Código da última tela azul"), code, name.to_string());
        }
    }
    for device in devices {
        match device.bus.as_str() {
            "PCI" => add(PCI, &device.name, tr(pci_class(device.class)), revised(device)),
            "ISAPNP" | "ISA" | "EISA" | "MCA" => add(ISA, &device.name, or(device.driver.clone(), "—".to_string()), device.path.clone()),
            "PCMCIA" => add(PCMCIA, &device.name, or(device.driver.clone(), "—".to_string()), device.path.clone()),
            "USB" | "USBSTOR" => add(USB, &device.name, or(device.driver.clone(), "—".to_string()), device.path.clone()),
            _ => {}
        }
    }
    for device in devices.iter().filter(|device| device.problem.unwrap_or(0) != 0) {
        let code = device.problem.unwrap_or(0).to_string();
        add(TROUBLED, &device.name, tr(devices::problem(device.problem.unwrap_or(0))), joined(&[fill("código {0}", &[&code]), device.path.clone()]));
    }
    // "Nenhum" só vale se o Windows respondeu de alguém.
    if devices.iter().any(|device| device.problem.is_some()) && devices.iter().all(|device| device.problem.unwrap_or(0) == 0) {
        add(TROUBLED, &tr(TROUBLED), tr("Nenhum"), none());
    }
    for (number, users, fine) in devices::interrupts(devices) {
        let detail = if users.len() > 1 { if fine { tr("repartida: todos aceitam") } else { tr("conflito: nem todos aceitam repartir") } } else { none() };
        add(INTERRUPTS, &format!("IRQ {number}"), users.join(", "), detail);
    }
    for device in devices.iter().filter(|device| !device.resources.is_empty()) {
        let own = |kind| devices::written(&device.resources, kind).join(", ");
        let named = |text: &str, kind| Some(own(kind)).filter(|list| !list.is_empty()).map_or(none(), |list| fill(text, &[&list]));
        let mut parts: Vec<String> = [(Kind::Irq, "IRQ"), (Kind::Dma, "DMA")].map(|(kind, name)| Some(own(kind)).filter(|list| !list.is_empty()).map_or(none(), |list| format!("{name} {list}"))).into_iter().chain([named("portas {0}", Kind::Ports), named("memória {0}", Kind::Memory)]).filter(|part| !part.is_empty()).collect();
        if !parts.is_empty() {
            let first = parts.remove(0);
            add(TAKEN, &device.name, first, parts.join("; "));
        }
    }
    if devices.iter().all(|device| device.resources.is_empty()) {
        add(TAKEN, &tr(TAKEN), tr("este Windows não informa"), none());
    }

    // Sem a tabela, o que o Windows anotou.
    let nt = windows().nt;
    let (system, pnp) = ("Hardware\\Description\\System", "Enum\\Root\\*PNP0C01\\0000");
    add(BIOS, &tr("Fabricante do BIOS"), or(text(first(0), 4), registry(pnp, "BIOSName")), none());
    add(BIOS, &tr("Versão do BIOS"), or(text(first(0), 5), if nt { registry(system, "SystemBiosVersion") } else { registry(pnp, "BIOSVersion") }), none());
    add(BIOS, &tr("Data do BIOS"), day_first(&or(text(first(0), 8), if nt { registry(system, "SystemBiosDate") } else { registry(pnp, "BIOSDate") })), none());
    if let Some(bios) = first(0) {
        if let Some(blocks) = bios.byte(9).filter(|blocks| !matches!(blocks, 0 | 0xFF)) {
            add(BIOS, &tr("Tamanho do BIOS"), whole((blocks as u64 + 1) << 16), tr("o chip da placa-mãe em que ele está gravado"));
        }
        // Os poderes que ele declara ter, um por bit.
        let has = |bit: u32| bios.dword(10 + bit as usize / 32 * 4).unwrap_or(0) >> (bit % 32) & 1 != 0;
        if !has(3) {
            let kinds = [(4, "ISA"), (5, "MCA"), (6, "EISA"), (7, "PCI"), (8, "PCMCIA"), (9, "Plug and Play"), (10, "APM"), (20, "ESCD")];
            add(BIOS, &tr("Suporta"), kinds.iter().filter(|(bit, _)| has(*bit)).map(|(_, name)| *name).collect::<Vec<_>>().join(", "), none());
            add(BIOS, &tr("Pode ser atualizado"), yes_no(has(11)), none());
            add(BIOS, &tr("Inicia pelo CD"), yes_no(has(15)), none());
        }
        // Tudo em zero é de quem não preencheu o campo.
        if let Some(more) = bios.byte(0x12).filter(|more| *more != 0) {
            add(BIOS, "ACPI", yes_no(more & 1 != 0), tr("o Windows cuida da energia"));
            add(BIOS, &tr("USB antigo"), yes_no(more & 2 != 0), tr("teclado e mouse USB fora do Windows"));
        }
    }
    let mut power = [0u8; 256];
    // Um byte para cada poder: os estados S1 a S4 vêm depois dos botões e da tampa.
    if unsafe { GetPwrCapabilities(power.as_mut_ptr()) } != 0 {
        let states = [(3, "S1"), (4, "S2"), (5, "S3")].into_iter().filter(|(at, _)| power[*at] != 0).map(|(_, name)| name).collect::<Vec<_>>().join(", ");
        let how = if power[5] != 0 { "só a memória continua ligada" } else if states.is_empty() { "nem o BIOS nem o driver de vídeo oferecem" } else { "o processador para, mas quase tudo continua ligado" };
        add(BIOS, &tr("Suspensão"), or(states, tr("Não")), tr(how));
        let (can, kept) = (power[6] != 0, power[8] != 0);
        add(BIOS, &tr("Hibernação"), yes_no(can && kept), tr(if can && !kept { "o computador aceita, mas está desligada no Windows" } else { "guarda a memória no disco e desliga" }));
    }
    add(BIOS, &tr("Idioma do BIOS"), text(first(13), 0x15), none());
    if let Some(raw) = first(24).and_then(|item| item.byte(4)) {
        for (name, at) in [("Senha para ligar", 6), ("Senha de administrador do BIOS", 2)] {
            add(BIOS, &tr(name), tr(smbios::password(raw >> at)), none());
        }
    }
    add(BIOS, &tr("Tabela SMBIOS"), version.to_string(), tr("de onde vêm os dados da placa-mãe, do BIOS e dos pentes"));

    for slot in items.iter().filter(|item| item.kind == 9) {
        let kind = or(slot.byte(5).map(smbios::slot).unwrap_or_default(), tr("Outro"));
        let state = match slot.byte(7) {
            Some(3) => tr("livre"),
            Some(4) => tr("em uso"),
            Some(5) => tr("indisponível"),
            _ => none(),
        };
        let mut parts = vec![state, slot.byte(6).map_or("", smbios::slot_width).to_string(), tr(slot.byte(8).map_or("", smbios::slot_length))];
        if slot.byte(0x0C).is_some_and(|flags| flags & 2 != 0) {
            parts.push(tr("aceita trocar com o computador ligado"));
        }
        parts.retain(|part| !part.is_empty());
        add(SLOTS, &or(slot.text(4), kind.clone()), kind, parts.join("; "));
    }
    // O que há soldado na placa: o tipo 41 diz de cada um; o 10, mais antigo, vários de uma vez.
    let mut soldered: Vec<(String, u8)> = items.iter().filter(|item| item.kind == 41).map(|item| (item.text(4), item.byte(5).unwrap_or(0))).collect();
    if soldered.is_empty() {
        for item in items.iter().filter(|item| item.kind == 10) {
            soldered.extend((4..).step_by(2).map_while(|at| Some((item.string(item.byte(at + 1)? as usize), item.byte(at)?))));
        }
    }
    for (name, code) in soldered {
        let kind = tr(Some(smbios::onboard(code)).filter(|kind| !kind.is_empty()).unwrap_or("Outro"));
        add(SOLDERED, &or(name, kind.clone()), kind, tr(if code & 0x80 != 0 { "ligado" } else { "desligado no BIOS" }));
    }
    for probe in smbios::probes(items) {
        let unit = |value: i32| match probe.kind {
            27 => format!("{} RPM", thousands(value.max(0) as u64)),
            28 => format!("{}{} °C", if value < 0 { "-" } else { "" }, tenths(value.unsigned_abs() as u64)),
            kind => format!("{}{} {}", if value < 0 { "-" } else { "" }, thousands(value.unsigned_abs() as u64), if kind == 26 { "mV" } else { "mA" }),
        };
        let kind = tr(match probe.kind {
            26 => "Tensão",
            27 => "Ventoinha",
            28 => "Temperatura",
            _ => "Corrente",
        });
        let limits = match (probe.least, probe.most) {
            (Some(least), Some(most)) => fill("de {0} a {1}", &[&unit(least), &unit(most)]),
            (None, Some(most)) => fill("até {0}", &[&unit(most)]),
            _ => none(),
        };
        let (value, detail) = probe.nominal.map_or((limits.clone(), none()), |value| (unit(value), limits));
        let name = if probe.name.is_empty() { kind.clone() } else { format!("{kind}: {}", probe.name) };
        add(DECLARED, &name, value, detail);
    }
    for port in items.iter().filter(|item| item.kind == 8) {
        let name = or(port.text(6), port.text(4));
        if !name.is_empty() {
            add(PORTS, &name, tr(port.byte(8).map(smbios::port).filter(|kind| !kind.is_empty()).unwrap_or("Outro")), none());
        }
    }
    out
}

/// "03/25/1999" (mês/dia/ano) → "25/03/1999"; dois algarismos ficam como vieram.
fn day_first(text: &str) -> String {
    match text.split('/').collect::<Vec<_>>()[..] {
        [month, day, year] if month.len() == 2 && day.len() == 2 => format!("{day}/{month}/{year}"),
        _ => text.to_string(),
    }
}

/// A velocidade como se fala dela: a das DDR conta duas vezes por ciclo.
fn speed(module: &smbios::Module, value: u32) -> String {
    if value == 0 { String::new() } else { format!("{} {}", thousands(value as u64), if module.kind.starts_with("DDR") { "MT/s" } else { "MHz" }) }
}

fn memory_lines(items: &[smbios::Item]) -> (Vec<Line>, Vec<(String, Vec<Line>)>) {
    let modules = smbios::modules(items);
    let present: Vec<&smbios::Module> = modules.iter().filter(|m| m.size > 0).collect();
    let mut out = Vec::new();
    if present.is_empty() {
        return (out, Vec::new());
    }
    let mut add = |name: &str, value: String, detail: String| {
        if !value.is_empty() {
            out.push(line(SUMMARY, name, value, detail));
        }
    };
    let total: u64 = present.iter().map(|m| m.size).sum();
    let kinds = |pick: fn(&smbios::Module) -> &str| {
        let mut list: Vec<String> = Vec::new();
        for name in present.iter().map(|m| tr(pick(m))) {
            if !name.is_empty() && !list.contains(&name) {
                list.push(name);
            }
        }
        list.join(", ")
    };
    add("Memória instalada", whole(total), kinds(|m| m.form));
    add("Tipo", kinds(|m| m.kind), String::new());
    if let Some(slowest) = present.iter().filter(|m| m.speed > 0).min_by_key(|m| m.speed) {
        add("Velocidade", speed(slowest, slowest.speed), String::new());
    }
    add("Encaixes ocupados", fill("{0} de {1}", &[&present.len().to_string(), &modules.len().to_string()]), String::new());
    // Uma placa de dois processadores tem um conjunto de encaixes para cada um.
    let boards: Vec<&smbios::Item> = items.iter().filter(|item| item.kind == 16 && item.byte(5) == Some(3)).collect();
    if let Some(board) = boards.first() {
        let limit = boards.iter().filter_map(|board| board.dword(7)).filter(|kilobytes| *kilobytes != 0x8000_0000).map(|kilobytes| (kilobytes as u64) << 10).sum::<u64>();
        if limit >= total {
            add("Máximo que a placa-mãe aceita", whole(limit), tr("segundo o fabricante"));
        }
        let correction = match board.byte(6) {
            Some(3) => "Não tem",
            Some(4) => "Paridade",
            Some(5) => "Corrige um bit (ECC)",
            Some(6) => "Corrige vários bits (ECC)",
            _ => "",
        };
        add("Correção de erros", tr(correction), String::new());
    }
    let mut sheets: Vec<(String, Vec<Line>)> = Vec::new();
    for (index, module) in modules.iter().enumerate() {
        let name = if module.place.is_empty() { fill("Encaixe {0}", &[&(index + 1).to_string()]) } else { module.place.clone() };
        let twins = sheets.iter().filter(|(other, _)| *other == name || other.starts_with(&format!("{name} ("))).count();
        let mut lines = module_lines(module);
        if let Some((first, last, shared)) = smbios::mapped(items, module).filter(|_| module.size > 0) {
            lines.push(line(MODULES, "Endereços", fill("de {0} a {1}", &[&whole(first), &whole(last)]), if shared { tr("intercalado com outro pente") } else { String::new() }));
        }
        let fault = smbios::fault(items, module);
        if !fault.is_empty() {
            lines.push(line(MODULES, "Erro que o BIOS anotou", tr(fault), ""));
        }
        sheets.push((if twins > 0 { format!("{name} ({})", twins + 1) } else { name }, lines));
    }
    (out, sheets)
}

fn module_lines(m: &smbios::Module) -> Vec<Line> {
    if m.size == 0 {
        return vec![line(MODULES, "Capacidade", tr("vazio"), &m.bank)];
    }
    let mut out = vec![line(MODULES, "Capacidade", whole(m.size), &m.bank)];
    let mut add = |name: &str, value: String, detail: String| {
        if !value.is_empty() {
            out.push(line(MODULES, name, value, detail));
        }
    };
    add("Tipo", [tr(m.kind), tr(m.form)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" "), if m.registered { tr("com registrador") } else { String::new() });
    add("Fabricante", m.maker.clone(), String::new());
    add("Modelo", m.part.clone(), String::new());
    add("Número de série", m.serial.clone(), String::new());
    add("Patrimônio", m.asset.clone(), String::new());
    // "PC100" até o SDRAM; nas DDR o número é a banda, em MB/s, e a norma corta as dezenas.
    let class = match m.kind {
        _ if m.speed == 0 => String::new(),
        "SDRAM" => format!("PC{}", m.speed),
        "DDR" => format!("PC-{}", m.speed * 8 / 100 * 100),
        "DDR2" => format!("PC2-{}", m.speed * 8 / 100 * 100),
        "DDR3" => format!("PC3-{}", m.speed * 8 / 100 * 100),
        _ => String::new(),
    };
    add("Classe", class, tr("o nome comercial da velocidade do pente"));
    add("Velocidade do pente", speed(m, m.speed), tr("a que ele alcança, segundo o BIOS"));
    add("Tempo de acesso", if m.nanoseconds > 0 { format!("{} ns", m.nanoseconds) } else { String::new() }, String::new());
    add("Largura", if m.width > 0 { fill("{0} bits", &[&m.width.to_string()]) } else { String::new() }, if m.total_width > m.width { tr("mais os bits da correção de erros") } else { String::new() });
    out
}

fn gather(logical: u32) -> Sheet {
    let cpu = if has_cpuid() { chip::read(&cpuid) } else { chip::Cpu::default() };
    let (version, items) = read_smbios();
    let mut sheet = Sheet::default();
    sheet.lines.extend(processor_lines(&cpu, &items, logical).into_iter().map(|l| (PROCESSOR, l)));
    sheet.lines.extend(board_lines(&version, &items, &devices::all()).into_iter().map(|l| (BOARD, l)));
    let (summary, modules) = memory_lines(&items);
    sheet.lines.extend(summary.into_iter().map(|l| (MEMORY, l)));
    sheet.modules = modules;
    sheet.installed = smbios::modules(&items).iter().map(|m| (m.size >> 10) as u32).sum();
    let bus = items.iter().find(|item| item.kind == 4).and_then(|item| item.word(0x12)).unwrap_or(0) as u32;
    sheet.bus = if (20..=400).contains(&bus) { bus } else { 0 };
    sheet
}

// --- A página -----------------------------------------------------------------------------------------

/// O que a página precisa do resto do programa: uso (em décimos de %), de cada
/// processador e da memória, em KB.
pub struct Load<'a> {
    pub cpu: Option<u32>,
    pub cores: &'a [u32],
    pub used: u32,
    pub total: u32,
    pub logical: u32,
    /// O que os sensores da placa-mãe dizem agora: nome, valor e detalhe.
    pub board: &'a [(String, String, String)],
    pub pace: crate::sys::Pace,
    pub shares: Option<crate::sys::Shares>,
    /// Threads prontas, à espera de um processador.
    pub waiting: u32,
    /// Os objetos de desenho e de janela, e quem mais tem.
    pub objects: Option<[(u32, String, u32); 2]>,
}

impl Hardware {
    pub fn forget(&mut self) {
        self.sheet = None;
    }

    pub fn rows(&mut self, load: Load) -> Vec<Row> {
        let sheet = &*self.sheet.get_or_insert_with(|| gather(load.logical));
        let mut now: Vec<(&'static str, Line)> = Vec::new();
        if let Some(cpu) = load.cpu {
            now.push((PROCESSOR, line(NOW, "Uso", percent(cpu), "")));
        }
        if let Some((found, detail)) = self.clock.read() {
            now.push((PROCESSOR, line(NOW, "Frequência", mhz(found), detail)));
            if sheet.bus > 0 {
                now.push((PROCESSOR, line(NOW, "Multiplicador", times(found, sheet.bus), fill("sobre o barramento de {0}", &[&mhz(sheet.bus)]))));
            }
        }
        // As temperaturas, ventoinhas e tensões, como na página Sensores.
        for (label, value, detail) in load.board {
            now.push((BOARD, (NOW, label.clone(), value.clone(), detail.clone())));
        }
        // O esquema escolhido no Painel de Controle, da conta que está usando.
        let schemes = "Control Panel\\PowerCfg";
        if let Some(scheme) = Key::open(HKCU, schemes).and_then(|key| key.text("CurrentPowerPolicy")).and_then(|now| Key::open(HKCU, &format!("{schemes}\\PowerPolicies\\{now}"))?.text("Name")).filter(|name| !name.is_empty()) {
            now.push((PROCESSOR, line(NOW, "Plano de energia", scheme, tr("escolhe-se nas Opções de Energia do Windows"))));
        }
        if load.cores.len() > 1 {
            for (index, used) in load.cores.iter().enumerate() {
                now.push((PROCESSOR, (NOW, fill("Processador lógico {0}", &[&(index + 1).to_string()]), percent(*used), String::new())));
            }
        }
        let mut rate = |part, name: &str, count: Option<u32>, detail: &str| now.extend(count.map(|count| (part, line(NOW, name, thousands(count as u64), tr(detail)))));
        rate(PROCESSOR, "Trocas de contexto por segundo", load.pace.switches, "quantas vezes o processador passou de uma thread a outra");
        rate(PROCESSOR, "Chamadas ao sistema por segundo", load.pace.calls, "pedidos dos programas ao Windows");
        rate(PROCESSOR, "Interrupções por segundo", load.pace.interrupts, "o hardware pedindo atenção");
        rate(PROCESSOR, "Threads à espera de um processador", load.pace.switches.map(|_| load.waiting), "sempre acima de zero, falta processador");
        if load.total > 0 {
            let bytes = |kilobytes: u32| size((kilobytes as u64) << 10);
            now.push((MEMORY, line(NOW, "Memória em uso", bytes(load.used), percent((load.used as u64 * 1000 / load.total as u64) as u32))));
            now.push((MEMORY, line(NOW, "Memória disponível", bytes(load.total - load.used.min(load.total)), fill("de {0} que o Windows pode usar", &[&bytes(load.total)]))));
            // Sem uma parte dos pentes na tabela a conta não fecha.
            if sheet.installed > load.total && sheet.installed - load.total < sheet.installed / 2 {
                now.push((MEMORY, line(NOW, "Reservada para o hardware", bytes(sheet.installed - load.total), tr("o vídeo integrado e a placa-mãe ficam com ela"))));
            }
            if let Some(shares) = load.shares {
                now.push((MEMORY, line(NOW, "Memória comprometida", bytes(shares.commit), fill("de {0}; o pico foi {1}", &[&bytes(shares.limit), &bytes(shares.peak)]))));
                for (name, amount, detail) in [("Pool paginado", shares.paged, "do Windows e dos drivers; pode ir para o disco"), ("Pool não paginado", shares.nonpaged, "do Windows e dos drivers; fica sempre na RAM"), ("Código do Windows na RAM", shares.code, ""), ("Drivers na RAM", shares.drivers, "")] {
                    if amount > 0 {
                        now.push((MEMORY, line(NOW, name, bytes(amount), if detail.is_empty() { String::new() } else { tr(detail) })));
                    }
                }
                if shares.cache > 0 {
                    now.push((MEMORY, line(NOW, "Cache de arquivos", bytes(shares.cache), fill("o pico foi {0}", &[&bytes(shares.cache_peak)]))));
                }
            }
        }
        for (name, count) in [("Páginas lidas do disco por segundo", load.pace.page_in), ("Páginas gravadas no disco por segundo", load.pace.page_out), ("Páginas descartadas por segundo", load.pace.dropped)] {
            now.extend(count.map(|count| (MEMORY, line(NOW, name, thousands(count as u64), ""))));
        }
        for (name, (total, most, count)) in ["Objetos GDI", "Objetos de usuário"].into_iter().zip(load.objects.unwrap_or_default()).filter(|(_, (total, ..))| *total > 0) {
            now.push((MEMORY, line(NOW, name, thousands(total as u64), fill("quem mais tem: {0}, {1}", &[&most, &thousands(count as u64)]))));
        }
        for (name, left) in ["Recursos do sistema livres", "Recursos de desenho (GDI) livres", "Recursos de janela (USER) livres"].into_iter().zip(crate::sys::resources().into_iter().flatten()) {
            now.push((MEMORY, line(NOW, name, format!("{left} %"), tr("abaixo de 20 %, feche programas"))));
        }
        arrange(&now, sheet)
    }
}

fn arrange(now: &[(&'static str, Line)], sheet: &Sheet) -> Vec<Row> {
    let mut rows = Vec::new();
    for (part, subjects) in PARTS {
        rows.push(node(part, None, tr(part)));
        for &subject in subjects {
            let key = format!("{part}|{subject}");
            if subject == MODULES {
                if !sheet.modules.is_empty() {
                    rows.push(node(&key, Some(part), tr(subject)));
                }
                for (place, lines) in &sheet.modules {
                    let inside = format!("{key}|{place}");
                    rows.push(Row { device: true, ..node(&inside, Some(&key), place.clone()) });
                    lines.iter().for_each(|l| rows.push(item(&inside, l)));
                }
                continue;
            }
            let own: Vec<&Line> = now.iter().chain(&sheet.lines).filter(|(of, l)| *of == part && l.0 == subject).map(|(_, l)| l).collect();
            if !own.is_empty() {
                rows.push(node(&key, Some(part), tr(subject)));
                own.into_iter().for_each(|l| rows.push(item(&key, l)));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camada_do_hardware() {
        assert_eq!((layer("ACPIAPIC_MP"), layer("outra")), ("com ACPI e APIC, para vários processadores", ""));
        std::println!("{:?}", abstraction());
    }

    #[test]
    fn registro_de_eventos() {
        let mut data = vec![0u8; 72];
        data[0] = 72;
        data[4..8].copy_from_slice(b"LfLe");
        data[12] = 9;
        data[20..24].copy_from_slice(&(0x8000_0000u32 | 6008).to_le_bytes());
        data[56..64].copy_from_slice(b"EventLog");
        let two = [data.clone(), data.clone(), vec![72, 0, 0]].concat();
        assert_eq!(events(&two).iter().map(|event| (event.time, event.id, event.source, event.texts().len())).collect::<Vec<_>>(), [(9, 6008, &b"EventLog"[..], 1); 2]);
        // Com dois textos, entre o nome de quem anotou e o tamanho repetido do fim.
        let mut full = data.clone();
        full.truncate(68);
        full.extend(b"0x0000000a (0x1)\0C:\\MEMORY.DMP\0");
        full.extend([0; 5]);
        let size = full.len() as u32;
        full[..4].copy_from_slice(&size.to_le_bytes());
        (full[26], full[36]) = (2, 68);
        assert_eq!(events(&full)[0].texts()[..2], ["0x0000000a (0x1)", "C:\\MEMORY.DMP"]);
        assert_eq!((crash("0x0000000a (0x1)"), crash("x")), (Some(("0x0000000A".into(), "IRQL_NOT_LESS_OR_EQUAL")), None));
        data[0] = 20;
        assert!(events(&data).is_empty());
    }

    #[test]
    fn frequencia_pelos_ciclos() {
        assert_eq!(frequency((0, 0), (450_000_000, 1_193_182), 1_193_182), Some(450));
        assert_eq!(frequency((0, 0), (450_000_000, 1000), 1_193_182), None, "cedo demais");
        assert_eq!(frequency((9, 9), (8, 8), 1_193_182), None, "o contador voltou");
        assert_eq!(chosen(&[0, 1600, 600, 1600, 1, 1]), Some((600, format!("de {}", mhz(1600)))));
        assert_eq!(chosen(&[0, 1600, 600, 800, 1, 1]).map(|found| found.1), Some(format!("de {}; o Windows a limita a 800 MHz", mhz(1600))));
        assert_eq!(chosen(&[0; 6]), None);
        assert_eq!((times(450, 100), times(733, 133)), (format!("× {}", tenths(45)), format!("× {}", tenths(55))));
        assert_eq!((whole(512 << 10), whole(3 << 29), whole(1 << 30)), ("512 KB".into(), format!("{} MB", thousands(1536)), "1 GB".into()));
        assert_eq!((day_first("03/25/1999"), day_first("25.03.99")), ("25/03/1999".into(), "25.03.99".into()));
    }

    /// Um computador de 1999, com dois pentes e um encaixe vazio.
    #[test]
    fn ficha_de_um_computador() {
        let items = smbios::parse(&smbios::tests::computer());
        let cpu = chip::Cpu { vendor: "GenuineIntel".into(), signature: 0x673, family: 6, model: 7, stepping: 3, caches: vec![chip::Cache { level: 1, kind: 2, size: 16 << 10, ways: 4, line: 32 }], cores: 1, ..Default::default() };
        let devices = [("Placa de rede", 0x0200), ("Ponte", 0x0600)].map(|(name, class)| Device { bus: "PCI".into(), name: name.into(), id: "VEN_1&DEV_2".into(), revision: "0A".into(), class, ..Default::default() });
        let (summary, modules) = memory_lines(&items);
        let mut sheet = Sheet { modules, ..Default::default() };
        sheet.lines.extend(processor_lines(&cpu, &items, 1).into_iter().map(|l| (PROCESSOR, l)));
        sheet.lines.extend(board_lines("2.3", &items, &devices).into_iter().map(|l| (BOARD, l)));
        sheet.lines.extend(summary.into_iter().map(|l| (MEMORY, l)));
        let rows = arrange(&[], &sheet);
        let value = |name: &str| rows.iter().find(|row| row.node == crate::pages::Node::No && row.cells[0].text == name).map_or("", |row| row.cells[1].text.as_str());
        assert_eq!([value("Codinome"), value("Soquete"), value("Cache L1 de dados"), value("Cache L2")], ["Katmai", "Slot 1", "16 KB", "512 KB"]);
        assert_eq!([value("Placa-mãe"), value("Data do BIOS"), value("PCI 1 (2)"), value("Encaixes ocupados")], ["P2B-F", "25/03/1999", "PCI", "2 de 3"]);
        assert_eq!([value("Memória instalada"), value("Velocidade"), value("Classe")], ["192 MB", "100 MHz", "PC100"]);
        assert_eq!([value("Som da placa"), value("Rede da placa"), value("Placa de rede"), value("Texto do fabricante 1"), value("O que ligou o computador")], ["Áudio", "Rede", "Rede", "Lote 7", "Botão de ligar"]);
        assert_eq!(value("Identificador único (UUID)"), "04030201-0605-0807-090A-0B0C0D0E0F10");
        for row in &rows {
            assert_eq!(rows.iter().filter(|other| other.key == row.key).count(), 1, "{}", row.key);
            assert!(row.parent.as_ref().is_none_or(|parent| rows.iter().any(|other| other.key == *parent)));
        }
    }
}
