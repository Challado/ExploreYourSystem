//! A memória de um processo por dentro: o mapa das regiões, o que é dividido com outros
//! programas, os arquivos mapeados e o que o carregador do Windows anota de cada módulo
//! (quando e por que entrou, e os que já saíram).

use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_FREE, MEM_IMAGE, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQueryEx};
use windows::Win32::System::ProcessStatus::{K32GetMappedFileNameW, K32QueryWorkingSet};
use windows::Win32::System::Threading::{OpenThread, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, THREAD_QUERY_INFORMATION};
use windows::core::PCWSTR;

use crate::process::{self, Owned};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationThread(thread: HANDLE, class: u32, buffer: *mut c_void, length: u32, returned: *mut u32) -> i32;
    fn NtQueryInformationProcess(process: HANDLE, class: u32, buffer: *mut c_void, length: u32, returned: *mut u32) -> i32;
    fn RtlGetUnloadEventTraceEx(size: *mut *const u32, count: *mut *const u32, trace: *mut *const c_void);
}

const WIDE: bool = cfg!(target_pointer_width = "64");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Private,
    Image,
    Mapped,
}

/// Um pedaço contínuo da memória do processo, com a mesma proteção.
#[derive(Clone, PartialEq, Debug)]
pub struct Region {
    pub at: usize,
    pub size: usize,
    /// O começo da reserva de que ele faz parte.
    pub base: usize,
    pub kind: Kind,
    /// Só reservado: ainda não ocupa nada.
    pub reserved: bool,
    /// PAGE_*.
    pub protection: u32,
    /// O arquivo mapeado ali.
    pub file: String,
    /// A thread de que esta é a pilha.
    pub stack: Option<u32>,
    /// Está na lista de áreas (heaps) do processo.
    pub heap: bool,
}

impl Region {
    /// Pode-se gravar nele e executar o que foi gravado: raro em programa comum.
    pub fn risky(&self) -> bool {
        !self.reserved && self.protection & 0xC0 != 0
    }
}

/// O que se pode fazer num pedaço de memória (PAGE_*, winnt.h).
pub fn protection_text(protection: u32) -> &'static str {
    let guard = protection & 0x100 != 0;
    match protection & 0xFF {
        _ if guard => "Guarda",
        0x01 => "Nenhum acesso",
        0x02 => "Leitura",
        0x04 => "Leitura e gravação",
        0x08 => "Cópia ao gravar",
        0x10 => "Execução",
        0x20 => "Leitura e execução",
        0x40 => "Leitura, gravação e execução",
        0x80 => "Execução com cópia ao gravar",
        _ => "",
    }
}

fn open(pid: u32) -> Option<Owned> {
    process::open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ).ok()
}

fn read<T: Copy>(process: HANDLE, address: usize, out: &mut [T]) -> bool {
    unsafe { ReadProcessMemory(process, address as *const c_void, out.as_mut_ptr().cast(), size_of_val(out), None).is_ok() }
}

/// Um endereço guardado na memória do processo, do tamanho que ele usa.
fn pointer(process: HANDLE, at: usize, wide: bool) -> Option<usize> {
    let mut bytes = [0u8; 8];
    let size = if wide { 8 } else { 4 };
    read(process, at, &mut bytes[..size]).then(|| u64::from_le_bytes(bytes) as usize)
}

/// Um dos blocos do processo (PEB) e o tamanho dos endereços dentro dele.
#[derive(Clone, Copy)]
struct Side {
    peb: usize,
    wide: bool,
}

/// Um programa de 32 bits num Windows de 64 tem dois blocos, cada um com o seu carregador e as
/// suas áreas: o do próprio Windows e, por último, o que o programa enxerga.
fn sides(pid: u32, process: HANDLE) -> Vec<Side> {
    let mut out: Vec<Side> = process::peb(pid).map(|peb| Side { peb, wide: WIDE }).into_iter().collect();
    let mut small = 0usize;
    // ProcessWow64Information: zero quando não é o caso.
    if WIDE && unsafe { NtQueryInformationProcess(process, 26, (&raw mut small).cast(), size_of::<usize>() as u32, std::ptr::null_mut()) } >= 0 && small != 0 {
        out.push(Side { peb: small, wide: false });
    }
    out
}

/// O mapa inteiro. `None` se o processo não se deixa consultar.
pub fn map(pid: u32) -> Option<Vec<Region>> {
    let process = open(pid)?;
    let drives = drives();
    let (mut at, mut out) = (0usize, Vec::new());
    let mut names: HashMap<usize, String> = HashMap::new();
    loop {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        if unsafe { VirtualQueryEx(process.0, Some(at as *const c_void), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 || info.RegionSize == 0 {
            break;
        }
        if info.State != MEM_FREE {
            let base = info.AllocationBase as usize;
            let kind = if info.Type == MEM_IMAGE { Kind::Image } else if info.Type == MEM_MAPPED { Kind::Mapped } else { Kind::Private };
            let file = if kind == Kind::Private { String::new() } else { names.entry(base).or_insert_with(|| mapped_file(process.0, info.BaseAddress as usize, &drives)).clone() };
            out.push(Region {
                at: info.BaseAddress as usize,
                size: info.RegionSize,
                base,
                kind,
                reserved: info.State != MEM_COMMIT,
                protection: info.Protect.0,
                file,
                stack: None,
                heap: false,
            });
        }
        let Some(next) = (info.BaseAddress as usize).checked_add(info.RegionSize) else { break };
        at = next;
    }
    let bases: HashMap<usize, u32> = stacks(pid, process.0).into_iter().filter_map(|(at, thread)| Some((find(&out, at)?.base, thread))).collect();
    let heaps: Vec<usize> = sides(pid, process.0).into_iter().flat_map(|side| heaps(process.0, side)).collect();
    for region in &mut out {
        region.stack = bases.get(&region.base).copied();
        region.heap = heaps.contains(&region.base);
    }
    (!out.is_empty()).then_some(out)
}

/// Os arquivos de dados que o processo mapeou na memória: usa-os sem ter um identificador aberto.
/// Cada um com o acesso do primeiro pedaço e o tamanho mapeado.
pub fn mapped_files(pid: u32) -> Vec<(String, u32, usize)> {
    let Some(process) = open(pid) else { return Vec::new() };
    let (drives, mut at, mut out) = (drives(), 0usize, Vec::<(usize, String, u32, usize)>::new());
    loop {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        if unsafe { VirtualQueryEx(process.0, Some(at as *const c_void), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 || info.RegionSize == 0 {
            break;
        }
        if info.State == MEM_COMMIT && info.Type == MEM_MAPPED {
            let base = info.AllocationBase as usize;
            match out.last_mut().filter(|(last, ..)| *last == base) {
                Some((.., size)) => *size += info.RegionSize,
                None => out.push((base, mapped_file(process.0, info.BaseAddress as usize, &drives), info.Protect.0, info.RegionSize)),
            }
        }
        let Some(next) = (info.BaseAddress as usize).checked_add(info.RegionSize) else { break };
        at = next;
    }
    let mut files: Vec<(String, u32, usize)> = Vec::new();
    for (_, path, protection, size) in out.into_iter().filter(|(_, path, ..)| !path.is_empty()) {
        match files.iter_mut().find(|(known, ..)| known.eq_ignore_ascii_case(&path)) {
            Some((.., all)) => *all += size,
            None => files.push((path, protection, size)),
        }
    }
    files
}

fn find(regions: &[Region], at: usize) -> Option<&Region> {
    let index = regions.partition_point(|region| region.at <= at).checked_sub(1)?;
    regions.get(index).filter(|region| at - region.at < region.size)
}

/// O limite de cima da pilha de cada thread: o primeiro dado do bloco dela (NT_TIB, winnt.h).
fn stacks(pid: u32, process: HANDLE) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    for thread in crate::actions::all_threads().remove(&pid).unwrap_or_default() {
        let Some(block) = thread_block(thread) else { continue };
        let mut tib = [0usize; 3]; // ExceptionList, StackBase, StackLimit
        if read(process, block, &mut tib) && tib[1] > tib[2] {
            out.push((tib[1] - 1, thread));
        }
        // Num programa de 32 bits o primeiro campo leva ao outro bloco da thread, que aponta
        // para si mesmo no sétimo; a pilha que ele usa é a de lá.
        let mut small = [0u32; 7];
        if WIDE && u32::try_from(tib[0]).is_ok_and(|at| at != 0) && read(process, tib[0], &mut small) && small[6] as usize == tib[0] && small[1] > small[2] {
            out.push((small[1] as usize - 1, thread));
        }
    }
    out
}

/// O endereço do bloco de uma thread (TEB), que é o segundo campo de THREAD_BASIC_INFORMATION.
pub fn thread_block(thread: u32) -> Option<usize> {
    let handle = Owned(unsafe { OpenThread(THREAD_QUERY_INFORMATION, false, thread) }.ok()?);
    let mut basic = [0usize; if WIDE { 6 } else { 7 }];
    let done = unsafe { NtQueryInformationThread(handle.0, 0, basic.as_mut_ptr().cast(), size_of_val(&basic) as u32, std::ptr::null_mut()) };
    (done >= 0 && basic[1] != 0).then_some(basic[1])
}

/// O serviço em nome do qual uma thread trabalha, num processo que hospeda vários. A marca fica
/// num lugar não documentado do bloco da thread; o próprio Windows diz se ela é de algum serviço.
pub fn thread_service(pid: u32, thread: u32) -> Option<String> {
    const TAG: usize = if WIDE { 0x1720 } else { 0xF60 };
    if !same_bits(pid) {
        return None;
    }
    let (process, block) = (open(pid)?, thread_block(thread)?);
    let mut tag = [0usize; 1];
    (read(process.0, block + TAG, &mut tag) && tag[0] != 0).then(|| u32::try_from(tag[0]).ok())?.and_then(|tag| crate::compat::service_of_tag(pid, tag))
}

/// As áreas (heaps) que o processo tem, pela lista na PEB. O número delas e o lugar da lista
/// não são documentados: só vale o endereço em que se acha a marca de uma área.
fn heaps(process: HANDLE, side: Side) -> Vec<usize> {
    let (count_at, list_at, mark_at) = if side.wide { (0xE8, 0xF0, 0x10) } else { (0x88, 0x90, 0x8) };
    let mut count = [0u32; 1];
    let Some(list) = pointer(process, side.peb + list_at, side.wide) else { return Vec::new() };
    if !read(process, side.peb + count_at, &mut count) || count[0] == 0 || count[0] > 4096 {
        return Vec::new();
    }
    let step = if side.wide { 8 } else { 4 };
    let mut heaps = vec![0u8; count[0] as usize * step];
    if !read(process, list, &mut heaps) {
        return Vec::new();
    }
    let mut heaps: Vec<usize> = heaps.chunks_exact(step).map(|bytes| bytes.iter().rev().fold(0u64, |all, &byte| all << 8 | byte as u64) as usize).collect();
    heaps.retain(|heap| {
        let mut mark = [0u32; 1];
        // As duas espécies: a de sempre e a segmentada, do Windows 10.
        *heap != 0 && read(process, heap + mark_at, &mut mark) && matches!(mark[0], 0xFFEE_FFEE | 0xDDEE_DDEE)
    });
    heaps
}

/// As letras de unidade e o dispositivo de cada uma, para trocar um pelo outro.
fn drives() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for letter in b'A'..=b'Z' {
        let name = [letter as u16, b':' as u16, 0];
        let mut target = [0u16; 1024];
        let length = unsafe { QueryDosDeviceW(PCWSTR(name.as_ptr()), Some(&mut target)) } as usize;
        let end = target.iter().position(|&c| c == 0).unwrap_or(0);
        if length > 0 && end > 0 {
            out.push((String::from_utf16_lossy(&target[..end]), format!("{}:", letter as char)));
        }
    }
    out
}

fn mapped_file(process: HANDLE, at: usize, drives: &[(String, String)]) -> String {
    let mut buffer = vec![0u16; 4096];
    let length = unsafe { K32GetMappedFileNameW(process, at as *const c_void, &mut buffer) } as usize;
    with_drive(String::from_utf16_lossy(&buffer[..length.min(buffer.len())]), drives)
}

/// "\Device\HarddiskVolume3\Windows\x.nls" pelo nome de sempre: "C:\Windows\x.nls".
fn with_drive(path: String, drives: &[(String, String)]) -> String {
    for (device, letter) in drives {
        if let Some(rest) = path.strip_prefix(device.as_str())
            && rest.starts_with('\\')
        {
            return format!("{letter}{rest}");
        }
    }
    // O mesmo caminho, como o kernel o escreve.
    path.strip_prefix("\\??\\").map(str::to_string).unwrap_or(path)
}

/// A memória em uso contada página a página, em bytes: só deste processo, que pode ser
/// dividida, e que outro processo de fato usa agora.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Shares {
    pub private: u64,
    pub shareable: u64,
    pub shared: u64,
}

pub fn shares(pid: u32) -> Option<Shares> {
    let process = open(pid)?;
    let mut pages = vec![0usize; 64 * 1024];
    for _ in 0..4 {
        let done = unsafe { K32QueryWorkingSet(process.0, pages.as_mut_ptr().cast(), size_of_val(&pages[..]) as u32) }.as_bool();
        let count = pages[0];
        if done {
            return Some(add_up(&pages[1..(count + 1).min(pages.len())]));
        }
        // ERROR_BAD_LENGTH: não coube, e o primeiro número diz quantas são.
        if count < pages.len() || count > 1 << 26 {
            return None;
        }
        pages = vec![0usize; count + count / 8 + 1024];
    }
    None
}

/// Cada página é um número: 5 bits de proteção, 3 de quantos a dividem (até 7) e 1 que diz
/// se ela pode ser dividida (PSAPI_WORKING_SET_BLOCK).
fn add_up(pages: &[usize]) -> Shares {
    let mut out = Shares::default();
    for page in pages {
        if page >> 8 & 1 == 0 {
            out.private += 4096;
        } else {
            out.shareable += 4096;
            if page >> 5 & 7 > 1 {
                out.shared += 4096;
            }
        }
    }
    out
}

// --- O que o carregador anota --------------------------------------------------------------------

/// O que o Windows sabe de um módulo carregado, além de onde ele está.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Loaded {
    /// Quantos pedidos o seguram; `None` quando fica até o fim do programa.
    pub count: Option<u32>,
    pub pinned: bool,
    /// Quando entrou (FILETIME) e por quê. Do Windows 8 em diante.
    pub time: Option<i64>,
    pub reason: Option<u32>,
}

pub fn reason_text(reason: Option<u32>) -> &'static str {
    match reason {
        Some(0) => "O programa precisa dele",
        Some(1 | 2) => "Outro módulo o repassa",
        Some(3) => "Na primeira vez que foi usado",
        Some(4) => "A pedido, durante a execução",
        Some(5) => "Só como imagem",
        Some(6) => "Só como dados",
        Some(7 | 8) => "Enclave",
        _ => "",
    }
}

/// Os lugares em LDR_DATA_TABLE_ENTRY, conforme o tamanho do ponteiro e o Windows.
struct Places {
    base: usize,
    old_count: usize,
    node: usize,
    node_count: usize,
    time: usize,
    reason: usize,
    length: usize,
}

const fn places(wide: bool) -> Places {
    if wide {
        Places { base: 0x30, old_count: 0x6C, node: 0x98, node_count: 0x18, time: 0x100, reason: 0x10C, length: 0x110 }
    } else {
        Places { base: 0x18, old_count: 0x38, node: 0x50, node_count: 0x0C, time: 0x88, reason: 0x94, length: 0x98 }
    }
}

/// Um endereço de 32 ou de 64 bits dentro de um bloco já lido.
fn word(bytes: &[u8], at: usize, wide: bool) -> usize {
    bytes[at..at + if wide { 8 } else { 4 }].iter().rev().fold(0u64, |all, &byte| all << 8 | byte as u64) as usize
}

/// O que está numa ficha do carregador. A parte nova (do Windows 8) não é documentada: a hora
/// de carga tem de cair entre o nascimento do processo e agora, senão ela não vale nada.
fn entry(bytes: &[u8], wide: bool, new: bool, born: i64, now: i64) -> (usize, usize, Loaded) {
    let places = places(wide);
    let base = word(bytes, places.base, wide);
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap_or_default());
    let mut out = Loaded::default();
    if !new {
        let count = u32_at(places.old_count) as u16;
        out.pinned = count == u16::MAX;
        out.count = (!out.pinned && count > 0).then_some(count as u32);
        return (base, 0, out);
    }
    let time = i64::from_le_bytes(bytes[places.time..places.time + 8].try_into().unwrap_or_default());
    // Os relógios andam para trás um pouco quando o Windows acerta a hora.
    if time < born - 100_000_000 || time > now + 100_000_000 {
        return (base, 0, out);
    }
    out.time = Some(time);
    out.reason = Some(u32_at(places.reason)).filter(|reason| *reason <= 8);
    (base, word(bytes, places.node, wide), out)
}

/// A ficha de cada módulo, pelo endereço em que ele está. Vazio se o processo não se deixa ler.
pub fn loader(pid: u32, born: i64) -> HashMap<usize, Loaded> {
    let mut out = HashMap::new();
    let Some(process) = open(pid) else { return out };
    // O programa está nas duas listas: fica o que diz a de 32 bits, que vem por último.
    for side in sides(pid, process.0) {
        modules_of(process.0, side, born, &mut out);
    }
    out
}

fn modules_of(process: HANDLE, side: Side, born: i64, out: &mut HashMap<usize, Loaded>) {
    let places = places(side.wide);
    let new = crate::compat::version() >= (6, 2);
    let now = crate::metrics::filetime_now();
    // PEB → PEB_LDR_DATA → a lista na ordem de carga (InLoadOrderModuleList).
    let (ldr_at, list_at) = if side.wide { (0x18, 0x10) } else { (0x0C, 0x0C) };
    let Some(head) = pointer(process, side.peb + ldr_at, side.wide).filter(|at| *at != 0).map(|at| at + list_at) else { return };
    let Some(mut at) = pointer(process, head, side.wide) else { return };
    // No Windows 7 a ficha acaba antes: lê-se só o que há nela.
    let mut bytes = vec![0u8; if new { places.length } else { places.old_count + 4 }];
    for _ in 0..4096 {
        if at == head || at == 0 || !read(process, at, &mut bytes) {
            break;
        }
        let (base, node, mut found) = entry(&bytes, side.wide, new, born, now);
        let mut count = [0u32; 1];
        if node != 0 && read(process, node + places.node_count, &mut count) {
            found.pinned = count[0] == u32::MAX;
            found.count = (count[0] > 0 && count[0] < 1 << 20).then_some(count[0]);
        }
        out.insert(base, found);
        at = word(&bytes, 0, side.wide);
    }
}

/// Um módulo que o processo já soltou.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Unloaded {
    pub name: String,
    pub at: usize,
    pub size: usize,
    /// A ordem em que saíram.
    pub order: u32,
    /// A data gravada no cabeçalho dele, em segundos desde 1970.
    pub stamp: u32,
}

/// Os últimos módulos descarregados: a ntdll guarda uma volta deles em cada processo, no mesmo
/// endereço em todos os de mesmo número de bits.
pub fn unloaded(pid: u32) -> Vec<Unloaded> {
    let same = same_bits(pid);
    let Some(process) = open(pid) else { return Vec::new() };
    let places = if same {
        let (mut size, mut count, mut trace): (*const u32, *const u32, *const c_void) = (std::ptr::null(), std::ptr::null(), std::ptr::null());
        unsafe { RtlGetUnloadEventTraceEx(&mut size, &mut count, &mut trace) };
        Some([size as usize, count as usize, trace as usize])
    } else if WIDE {
        trace_places(pid, process.0)
    } else {
        None
    };
    let Some([size, count, trace]) = places.filter(|places| places.iter().all(|at| *at != 0)) else { return Vec::new() };
    let wide = same && WIDE;
    let (mut each, mut many) = ([0u32; 1], [0u32; 1]);
    if !read(process.0, size, &mut each) || !read(process.0, count, &mut many) {
        return Vec::new();
    }
    let Some(list) = pointer(process.0, trace, wide).filter(|at| *at != 0) else { return Vec::new() };
    let each = each[0] as usize;
    if !(entry_length(wide)..=512).contains(&each) || many[0] == 0 || many[0] > 1024 {
        return Vec::new();
    }
    let mut bytes = vec![0u8; each * many[0] as usize];
    if !read(process.0, list, &mut bytes) {
        return Vec::new();
    }
    let mut found: Vec<Unloaded> = bytes.chunks_exact(each).filter_map(|bytes| unloaded_entry(bytes, wide)).collect();
    found.sort_by_key(|module| module.order);
    found
}

/// Num processo de 32 bits dentro do Windows de 64 a ntdll é outra, que não se pode chamar
/// daqui: lê-se nela a função que diz onde estão os três dados.
fn trace_places(pid: u32, process: HANDLE) -> Option<[usize; 3]> {
    let library = process::modules(pid).ok()?.into_iter().find(|module| module.name.eq_ignore_ascii_case("ntdll.dll") && u32::try_from(module.base).is_ok())?;
    let within = |at: usize| (library.base..library.base + library.size as usize).contains(&at);
    let function = library.base + crate::pe::export(|at, out| read(process, library.base + at as usize, out), "RtlGetUnloadEventTraceEx")? as usize;
    let mut code = [0u8; 64];
    let found = (within(function) && read(process, function, &mut code)).then(|| told_places(&code))??;
    found.iter().all(|at| within(*at)).then_some(found)
}

/// Os três endereços que a função escreve onde cada argumento manda. Só se entendem as poucas
/// instruções de que ela é feita: qualquer outra, e nada se conclui.
fn told_places(code: &[u8]) -> Option<[usize; 3]> {
    let mut out = [0usize; 3];
    // Em cada registrador, o argumento que está nele.
    let mut held = [None::<usize>; 8];
    let mut rest = code;
    loop {
        let used = match rest {
            [0x8B, 0xFF, ..] | [0x8B, 0xEC, ..] => 2,
            [0x50..=0x5F, ..] => 1,
            // mov registrador, [ebp + x]
            [0x8B, form, at, ..] if form & 0xC7 == 0x45 => {
                held[(form >> 3 & 7) as usize] = (at.checked_sub(8)? / 4).try_into().ok();
                3
            }
            // mov registrador, [esp + x]
            [0x8B, form, 0x24, at, ..] if form & 0xC7 == 0x44 => {
                held[(form >> 3 & 7) as usize] = (at.checked_sub(4)? / 4).try_into().ok();
                4
            }
            // mov dword ptr [registrador], endereço
            [0xC7, to @ (0..=3 | 6 | 7), a, b, c, d, ..] => {
                *out.get_mut(held[*to as usize]?)? = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
                6
            }
            [0xC2 | 0xC3, ..] => return out.iter().all(|at| *at != 0).then_some(out),
            _ => return None,
        };
        rest = &rest[used..];
    }
}

/// RTL_UNLOAD_EVENT_TRACE até o fim do nome: endereço, tamanho, ordem, data, soma e 32 letras.
const fn entry_length(wide: bool) -> usize {
    if wide { 92 } else { 84 }
}

fn unloaded_entry(bytes: &[u8], wide: bool) -> Option<Unloaded> {
    let pointer = if wide { 8 } else { 4 };
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap_or_default());
    let name: Vec<u16> = bytes[2 * pointer + 12..entry_length(wide)].chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).take_while(|&c| c != 0).collect();
    let name = String::from_utf16(&name).ok()?;
    let found = Unloaded { name, at: word(bytes, 0, wide), size: word(bytes, pointer, wide), order: u32_at(2 * pointer), stamp: u32_at(2 * pointer + 4) };
    (found.at != 0 && found.size != 0 && !found.name.is_empty()).then_some(found)
}

/// O processo tem o mesmo número de bits que este programa?
pub fn same_bits(pid: u32) -> bool {
    let bits = crate::actions::platform(pid).bits;
    bits.is_empty() || (bits == "64 bits") == WIDE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caminho_com_letra() {
        let drives = [("\\Device\\HarddiskVolume1".to_string(), "C:".to_string())];
        assert_eq!(with_drive("\\Device\\HarddiskVolume1\\a.nls".into(), &drives), "C:\\a.nls");
        assert_eq!(with_drive("\\??\\C:\\a.nls".into(), &drives), "C:\\a.nls");
        assert_eq!(with_drive("\\Device\\HarddiskVolume12\\a.nls".into(), &drives), "\\Device\\HarddiskVolume12\\a.nls");
    }

    #[test]
    fn paginas_divididas() {
        // Privada; dividível de um só; dividida por três.
        let pages = [4 | 1 << 5, 2 | 1 << 5 | 1 << 8, 2 | 3 << 5 | 1 << 8];
        assert_eq!(add_up(&pages), Shares { private: 4096, shareable: 8192, shared: 4096 });
    }

    #[test]
    fn ficha_do_carregador() {
        // A de 64 bits e a de um programa de 32 dentro do Windows de 64.
        for wide in [WIDE, false] {
            let places = places(wide);
            let mut bytes = vec![0u8; places.length];
            let put = |bytes: &mut [u8], at: usize, value: &[u8]| bytes[at..at + value.len()].copy_from_slice(value);
            put(&mut bytes, places.base, &0x40_0000u32.to_le_bytes());
            put(&mut bytes, places.node, &0x1234u32.to_le_bytes());
            put(&mut bytes, places.old_count, &3u32.to_le_bytes());
            put(&mut bytes, places.time, &2_000_000_000i64.to_le_bytes());
            put(&mut bytes, places.reason, &4u32.to_le_bytes());
            let (base, _, old) = entry(&bytes, wide, false, 0, 0);
            assert_eq!((base, old.count, old.time), (0x40_0000, Some(3), None));
            let (_, node, new) = entry(&bytes, wide, true, 1_000_000_000, 3_000_000_000);
            assert_eq!((node, new.time, new.reason), (0x1234, Some(2_000_000_000), Some(4)));
            // A hora fora da vida do processo derruba tudo o que não é documentado.
            assert_eq!(entry(&bytes, wide, true, 5_000_000_000, 6_000_000_000).2, Loaded::default());
        }
    }

    #[test]
    fn modulo_descarregado() {
        for (wide, pointer) in [(WIDE, size_of::<usize>()), (false, 4)] {
            let mut bytes = vec![0u8; entry_length(wide) + 8];
            bytes[1] = 0x10;
            bytes[pointer + 1] = 0x20;
            bytes[2 * pointer] = 7;
            for (i, c) in "a.dll".encode_utf16().enumerate() {
                bytes[2 * pointer + 12 + i * 2..][..2].copy_from_slice(&c.to_le_bytes());
            }
            assert_eq!(unloaded_entry(&bytes, wide), Some(Unloaded { name: "a.dll".into(), at: 0x1000, size: 0x2000, order: 7, stamp: 0 }));
            assert_eq!(unloaded_entry(&vec![0; entry_length(wide)], wide), None);
        }
    }

    #[test]
    fn a_funcao_que_diz_onde_estao() {
        // mov edi,edi; push ebp; mov ebp,esp; e, de cada argumento, mov eax,[ebp+x]; mov [eax],y.
        let mut code = vec![0x8B, 0xFF, 0x55, 0x8B, 0xEC];
        for (argument, place) in [(8u8, 0x11u8), (16, 0x33), (12, 0x22)] {
            code.extend([0x8B, 0x45, argument, 0xC7, 0x00, place, 0, 0, 0x77]);
        }
        code.extend([0x5D, 0xC2, 0x0C, 0x00]);
        assert_eq!(told_places(&code), Some([0x7700_0011, 0x7700_0022, 0x7700_0033]));
        // Sem moldura: mov ecx,[esp+4]; mov [ecx],y; faltam dois.
        assert_eq!(told_places(&[0x8B, 0x4C, 0x24, 4, 0xC7, 0x01, 1, 0, 0, 0, 0xC2, 0x0C, 0]), None);
        // Uma instrução desconhecida, ou um texto que acaba antes.
        assert_eq!((told_places(&[0x8B, 0xFF, 0xE8, 1, 2, 3, 4]), told_places(&[0x8B, 0xFF])), (None, None));
    }

    #[test]
    fn memoria_deste_processo() {
        let me = std::process::id();
        let map = map(me).unwrap();
        println!("{} regioes, {} com arquivo, {:?}", map.len(), map.iter().filter(|r| !r.file.is_empty()).count(), shares(me));
        println!("pilhas {:?} areas {}", map.iter().filter_map(|r| r.stack).collect::<Vec<_>>(), map.iter().filter(|r| r.heap).count());
        println!("{:?}", loader(me, 0).values().take(4).collect::<Vec<_>>());
        println!("{:?}", unloaded(me));
        println!("{:?}", mapped_files(me));
        assert!(map.iter().any(|r| r.kind == Kind::Image));
        let local = 0u8;
        assert!(find(&map, &local as *const u8 as usize).is_some_and(|r| r.kind == Kind::Private));
    }
}
