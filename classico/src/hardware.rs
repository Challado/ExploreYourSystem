//! A página "Processador e placa-mãe": a ficha do processador, da placa-mãe, do
//! BIOS e de cada pente de memória, como a do programa principal.
//!
//! De onde vem: a instrução CPUID (que os 386 e os primeiros 486 não têm), a
//! tabela SMBIOS que o fabricante gravou no BIOS e o registro. No 95, 98 e Me o
//! BIOS está à vista na memória; no XP o Windows guarda uma cópia da tabela; no NT
//! e no 2000 ela se lê, só para leitura, pela memória física. Nada é gravado.

mod chip;
mod smbios;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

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
const SUMMARY: &str = "Resumo";
const MODULES: &str = "Pentes";

/// As partes e os assuntos de cada uma, na ordem em que aparecem.
const PARTS: [(&str, &[&str]); 3] = [
    (PROCESSOR, &[NOW, IDENTITY, CORES, FEATURES, INSTRUCTIONS]),
    (BOARD, &[PLATE, BIOS, SLOTS, PORTS]),
    (MEMORY, &[NOW, SUMMARY, MODULES]),
];

const CPU_KEY: &str = "Hardware\\Description\\System\\CentralProcessor\\0";

#[derive(Default)]
pub struct Hardware {
    /// O que não muda, por parte.
    sheet: Option<Sheet>,
    /// O contador de ciclos do processador e o relógio, na última leitura.
    clock: Option<(u64, u64)>,
}

#[derive(Default)]
struct Sheet {
    lines: Vec<(&'static str, Line)>,
    /// Cada pente, com o nome do encaixe.
    modules: Vec<(String, Vec<Line>)>,
    /// O clock do barramento, em MHz.
    bus: u32,
    counts_cycles: bool,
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

/// Os dispositivos PCI em uso de uma classe ("CC_0600"), com o nome que o driver dá.
fn pci_devices(class: &str) -> Vec<(String, String)> {
    let nt = windows().nt;
    let base = if nt { "System\\CurrentControlSet\\Enum\\PCI" } else { "Enum\\PCI" };
    // No 95, 98 e Me, os que estão no computador agora.
    let present: Vec<String> = if nt {
        Vec::new()
    } else {
        let list = "Config Manager\\Enum";
        let keys = Key::open(HKDYN, list).map(|key| key.keys()).unwrap_or_default();
        keys.iter().filter_map(|name| Key::open(HKDYN, &format!("{list}\\{name}"))?.text("HardWareKey")).map(|id| id.to_ascii_uppercase()).collect()
    };
    let mut found = Vec::new();
    for model in Key::open(HKLM, base).map(|key| key.keys()).unwrap_or_default() {
        for copy in Key::open(HKLM, &format!("{base}\\{model}")).map(|key| key.keys()).unwrap_or_default() {
            let path = format!("{base}\\{model}\\{copy}");
            let Some(key) = Key::open(HKLM, &path) else { continue };
            // Uma lista de textos, em letras de um ou de dois bytes.
            let kinds: String = ["CompatibleIDs", "HardwareID"].iter().filter_map(|name| key.bytes(name)).flat_map(|(_, data)| data).filter(|b| *b != 0).map(char::from).collect();
            let here = if nt { Key::open(HKLM, &format!("{path}\\Control")).is_some() } else { present.is_empty() || present.contains(&format!("PCI\\{model}\\{copy}").to_ascii_uppercase()) };
            let name = key.text("DeviceDesc").unwrap_or_default();
            let entry = (name, model.split('&').take(2).collect::<Vec<_>>().join("&"));
            if here && kinds.to_ascii_uppercase().contains(class) && !entry.0.is_empty() && !found.contains(&entry) {
                found.push(entry);
            }
        }
    }
    found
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
    let update = Key::open(HKLM, CPU_KEY).and_then(|key| key.bytes("Update Revision")).filter(|(_, data)| data.len() >= 8).map_or(0, |(_, data)| [u32_at(&data, 4), u32_at(&data, 0)].into_iter().find(|v| !matches!(*v, 0 | u32::MAX)).unwrap_or(0));
    if update != 0 {
        add(IDENTITY, "Microcódigo", format!("0x{update:X}"), tr("a correção que o BIOS ou o Windows carregou nele"));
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
        for (name, at) in [("Número de série do processador", 0x20), ("Código do processador", 0x22)] {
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
    // Nos antigos, o segundo cache ficava na placa-mãe: só o BIOS sabe dele.
    for item in items.iter().filter(|item| item.kind == 7) {
        let (level, size) = (item.word(5).unwrap_or(0) as u8 % 8 + 1, item.word(9).unwrap_or(0));
        let bytes = if size & 0x8000 != 0 { (size as u64 & 0x7FFF) << 16 } else { (size as u64) << 10 };
        if bytes > 0 && !cpu.caches.iter().any(|cache| cache.level == level) {
            add(CORES, &fill("Cache L{0}", &[&level.to_string()]), whole(bytes), tr("segundo o BIOS"));
        }
    }
    if cpu.address.0 > 0 {
        add(CORES, "Endereços de memória", fill("{0} bits", &[&cpu.address.0.to_string()]), fill("físicos, até {0}", &[&whole(1u64 << cpu.address.0.min(63))]));
    }
    for (name, on, why) in &cpu.features {
        add(FEATURES, name, yes_no(*on), tr(why));
    }
    for (family, names) in chip::FAMILIES {
        let list: Vec<&str> = names.iter().copied().filter(|name| cpu.instructions.contains(name)).collect();
        if !list.is_empty() {
            add(INSTRUCTIONS, family, list.len().to_string(), list.join(", "));
        }
    }
    out
}

fn board_lines(version: &str, items: &[smbios::Item]) -> Vec<Line> {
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
    let text = |item: Option<&smbios::Item>, at: usize| item.map_or(none(), |item| item.text(at));
    for (name, at) in [("Fabricante da placa-mãe", 4), ("Placa-mãe", 5), ("Versão da placa-mãe", 6), ("Número de série da placa-mãe", 7)] {
        add(PLATE, &tr(name), text(first(2), at), none());
    }
    for (name, at) in [("Fabricante do computador", 4), ("Computador", 5), ("Família do computador", 0x1A), ("Versão do computador", 6), ("Código do modelo (SKU)", 0x19), ("Número de série do computador", 7)] {
        add(PLATE, &tr(name), text(first(1), at), none());
    }
    add(PLATE, &tr("Gabinete"), first(3).and_then(|item| item.byte(5)).map_or(none(), |code| tr(smbios::chassis(code))), none());
    for (class, name) in [("CC_0600", "Ponte do processador"), ("CC_0601", "Chipset")] {
        for (device, id) in pci_devices(class).into_iter().take(4) {
            add(PLATE, &tr(name), device, id);
        }
    }

    // Sem a tabela, o que o Windows anotou.
    let nt = windows().nt;
    let (system, pnp) = ("Hardware\\Description\\System", "Enum\\Root\\*PNP0C01\\0000");
    let or = |value: String, other: String| if value.is_empty() { other } else { value };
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
    add(BIOS, &tr("Tabela SMBIOS"), version.to_string(), tr("de onde vêm os dados da placa-mãe, do BIOS e dos pentes"));

    for slot in items.iter().filter(|item| item.kind == 9) {
        let kind = or(slot.byte(5).map(smbios::slot).unwrap_or_default(), tr("Outro"));
        let state = match slot.byte(7) {
            Some(3) => tr("livre"),
            Some(4) => tr("em uso"),
            Some(5) => tr("indisponível"),
            _ => none(),
        };
        add(SLOTS, &or(slot.text(4), kind.clone()), kind, state);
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
    if let Some(board) = items.iter().find(|item| item.kind == 16 && item.byte(5) == Some(3)) {
        let limit = board.dword(7).filter(|kilobytes| *kilobytes != 0x8000_0000).map_or(0, |kilobytes| (kilobytes as u64) << 10);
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
        sheets.push((if twins > 0 { format!("{name} ({})", twins + 1) } else { name }, module_lines(module)));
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
    add("Velocidade do pente", speed(m, m.speed), tr("a que ele alcança, segundo o BIOS"));
    add("Tempo de acesso", if m.nanoseconds > 0 { format!("{} ns", m.nanoseconds) } else { String::new() }, String::new());
    add("Largura", if m.width > 0 { fill("{0} bits", &[&m.width.to_string()]) } else { String::new() }, if m.total_width > m.width { tr("mais os bits da correção de erros") } else { String::new() });
    out
}

fn gather(logical: u32) -> Sheet {
    let cpu = if has_cpuid() { chip::read(&cpuid) } else { chip::Cpu::default() };
    let (version, items) = read_smbios();
    let mut sheet = Sheet { counts_cycles: cpu.counts_cycles, ..Default::default() };
    sheet.lines.extend(processor_lines(&cpu, &items, logical).into_iter().map(|l| (PROCESSOR, l)));
    sheet.lines.extend(board_lines(&version, &items).into_iter().map(|l| (BOARD, l)));
    let (summary, modules) = memory_lines(&items);
    sheet.lines.extend(summary.into_iter().map(|l| (MEMORY, l)));
    sheet.modules = modules;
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
        if let Some(clock) = sheet.counts_cycles.then(clock).flatten() {
            let mut per_second = 0;
            unsafe { QueryPerformanceFrequency(&mut per_second) };
            if let Some(found) = self.clock.and_then(|before| frequency(before, clock, per_second)) {
                now.push((PROCESSOR, line(NOW, "Frequência", mhz(found), tr("contando os ciclos do processador"))));
                if sheet.bus > 0 {
                    now.push((PROCESSOR, line(NOW, "Multiplicador", times(found, sheet.bus), fill("sobre o barramento de {0}", &[&mhz(sheet.bus)]))));
                }
            }
            self.clock = Some(clock);
        }
        if load.cores.len() > 1 {
            for (index, used) in load.cores.iter().enumerate() {
                now.push((PROCESSOR, (NOW, fill("Processador lógico {0}", &[&(index + 1).to_string()]), percent(*used), String::new())));
            }
        }
        if load.total > 0 {
            let bytes = |kilobytes: u32| size((kilobytes as u64) << 10);
            now.push((MEMORY, line(NOW, "Memória em uso", bytes(load.used), percent((load.used as u64 * 1000 / load.total as u64) as u32))));
            now.push((MEMORY, line(NOW, "Memória disponível", bytes(load.total - load.used.min(load.total)), fill("de {0} que o Windows pode usar", &[&bytes(load.total)]))));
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
                    rows.push(node(&inside, Some(&key), place.clone()));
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
    fn frequencia_pelos_ciclos() {
        assert_eq!(frequency((0, 0), (450_000_000, 1_193_182), 1_193_182), Some(450));
        assert_eq!(frequency((0, 0), (450_000_000, 1000), 1_193_182), None, "cedo demais");
        assert_eq!(frequency((9, 9), (8, 8), 1_193_182), None, "o contador voltou");
        assert_eq!((times(450, 100), times(733, 133)), (format!("× {}", tenths(45)), format!("× {}", tenths(55))));
        assert_eq!((whole(512 << 10), whole(3 << 29), whole(1 << 30)), ("512 KB".into(), format!("{} MB", thousands(1536)), "1 GB".into()));
        assert_eq!((day_first("03/25/1999"), day_first("25.03.99")), ("25/03/1999".into(), "25.03.99".into()));
    }

    /// Um computador de 1999, com dois pentes e um encaixe vazio.
    #[test]
    fn ficha_de_um_computador() {
        let items = smbios::parse(&smbios::tests::computer());
        let cpu = chip::Cpu { vendor: "GenuineIntel".into(), signature: 0x673, family: 6, model: 7, stepping: 3, caches: vec![chip::Cache { level: 1, kind: 2, size: 16 << 10, ways: 4, line: 32 }], cores: 1, ..Default::default() };
        let (summary, modules) = memory_lines(&items);
        let mut sheet = Sheet { modules, ..Default::default() };
        sheet.lines.extend(processor_lines(&cpu, &items, 1).into_iter().map(|l| (PROCESSOR, l)));
        sheet.lines.extend(board_lines("2.3", &items).into_iter().map(|l| (BOARD, l)));
        sheet.lines.extend(summary.into_iter().map(|l| (MEMORY, l)));
        let rows = arrange(&[], &sheet);
        let value = |name: &str| rows.iter().find(|row| row.node == crate::pages::Node::No && row.cells[0].text == name).map_or("", |row| row.cells[1].text.as_str());
        assert_eq!([value("Codinome"), value("Soquete"), value("Cache L1 de dados"), value("Cache L2")], ["Katmai", "Slot 1", "16 KB", "512 KB"]);
        assert_eq!([value("Placa-mãe"), value("Data do BIOS"), value("PCI 1 (2)"), value("Encaixes ocupados")], ["P2B-F", "25/03/1999", "PCI", "2 de 3"]);
        assert_eq!([value("Memória instalada"), value("Velocidade")], ["192 MB", "100 MHz"]);
        for row in &rows {
            assert_eq!(rows.iter().filter(|other| other.key == row.key).count(), 1, "{}", row.key);
            assert!(row.parent.as_ref().is_none_or(|parent| rows.iter().any(|other| other.key == *parent)));
        }
    }
}
