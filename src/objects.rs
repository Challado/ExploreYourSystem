//! Os outros objetos que um processo mantém abertos (chaves do registro, eventos, seções de
//! memória, processos…), quantos há de cada tipo, e os objetos de trabalho em que ele está.
//! Os arquivos são de `handles.rs`, que sabe perguntar por eles sem travar; estes respondem
//! na hora.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;

use windows::Win32::Foundation::{DUPLICATE_CLOSE_SOURCE, DUPLICATE_HANDLE_OPTIONS, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS,
    JobObjectBasicAccountingInformation, JobObjectBasicUIRestrictions, JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation, QueryInformationJobObject,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessId, GetProcessIdOfThread, GetThreadId, PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, THREAD_QUERY_LIMITED_INFORMATION,
};

use crate::handles::{Entrada, entradas, tabela};
use crate::metrics::UnicodeString;
use crate::process::{self, Owned};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryObject(object: HANDLE, class: u32, buffer: *mut c_void, length: u32, returned: *mut u32) -> i32;
}

/// Um objeto com nome (ou que leva a um processo) aberto num processo.
#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub pid: u32,
    pub handle: u64,
    /// O nome do tipo como o Windows o chama ("Key", "Mutant").
    pub kind: String,
    pub name: String,
    pub access: u32,
    pub inherited: bool,
    pub guarded: bool,
    /// Quantos identificadores, no computador inteiro, levam a ele.
    pub copies: u32,
}

/// Os tipos que vale a pena mostrar um a um. "File" fica com `handles.rs`.
const KINDS: [&str; 15] = [
    "Key", "Mutant", "Event", "Section", "Semaphore", "Timer", "Directory", "SymbolicLink", "Job", "Desktop", "WindowStation", "ALPC Port", "Process", "Thread", "Token",
];
/// Mais que isto, a lista já não serve a ninguém.
const MOST: usize = 60_000;

/// O nome de um tipo de objeto na tela; os que não têm tradução corrente ficam como são.
pub fn kind_text(kind: &str) -> &str {
    match kind {
        "File" => "Arquivo",
        "Key" => "Chave do registro",
        "Mutant" => "Mutex",
        "Event" => "Evento",
        "Section" => "Seção de memória",
        "Semaphore" => "Semáforo",
        "Timer" => "Temporizador",
        "Directory" => "Pasta de objetos",
        "SymbolicLink" => "Atalho de objeto",
        "Job" => "Objeto de trabalho",
        "Desktop" => "Área de trabalho",
        "WindowStation" => "Estação de janelas",
        "ALPC Port" => "Porta de comunicação (ALPC)",
        "Process" => "Processo",
        "Thread" => "Thread",
        "Token" => "Token de acesso",
        other => other,
    }
}

/// O tipo "File" do Windows, quando o que está aberto é uma pasta.
pub const FOLDER: &str = "Folder";

/// O que o acesso permite. Nos tipos cuja máscara não se resume, vale o número.
pub fn access_text(kind: &str, access: u32) -> String {
    let (read, write, execute) = match kind {
        // FILE_READ_DATA; FILE_WRITE_DATA e FILE_APPEND_DATA; FILE_EXECUTE.
        "File" | FOLDER => (0x1, 0x6, 0x20),
        // KEY_QUERY_VALUE; KEY_SET_VALUE e KEY_CREATE_SUB_KEY.
        "Key" => (0x1, 0x6, 0),
        // SECTION_MAP_READ, SECTION_MAP_WRITE, SECTION_MAP_EXECUTE.
        "Section" => (0x4, 0x2, 0x8),
        _ => return format!("0x{access:X}"),
    };
    // Numa pasta os mesmos bits querem dizer outra coisa.
    let words = if kind == FOLDER { ["Listar", "Criar", "Passar por ela"] } else { ["Leitura", "Gravação", "Execução"] };
    let mut out = match (access & read != 0, access & write != 0) {
        (true, true) if kind != FOLDER => vec!["Leitura e gravação"],
        (true, true) => vec![words[0], words[1]],
        (true, false) => vec![words[0]],
        (false, true) => vec![words[1]],
        (false, false) => vec![],
    };
    if access & execute != 0 {
        out.push(words[2]);
    }
    if access & 0x1_0000 != 0 {
        out.push("Exclusão");
    }
    if out.is_empty() { "Só consulta".to_string() } else { out.join(", ") }
}

/// Um texto que o `NtQueryObject` devolve (nome do objeto, 1; nome do tipo, 2): a resposta
/// começa por um UNICODE_STRING que aponta para dentro dela mesma.
fn query(object: HANDLE, class: u32) -> Option<String> {
    let mut buffer = vec![0u64; 512];
    for _ in 0..2 {
        let mut needed = 0u32;
        let bytes = buffer.len() * 8;
        let status = unsafe { NtQueryObject(object, class, buffer.as_mut_ptr().cast(), bytes as u32, &mut needed) };
        if status >= 0 {
            // SAFETY: a resposta começa por essa estrutura; o texto só é lido se cai dentro do espaço.
            let text = unsafe { &*(buffer.as_ptr() as *const UnicodeString) };
            let (from, start) = (buffer.as_ptr() as usize, text.buffer as usize);
            let inside = start >= from && start + text.length as usize <= from + bytes;
            return (inside && text.length > 0).then(|| unsafe { text.to_string() });
        }
        if needed as usize <= bytes || needed > 1 << 17 {
            return None;
        }
        buffer = vec![0u64; (needed as usize).div_ceil(8) + 8];
    }
    None
}

/// O nome de um objeto já copiado para cá; vazio não é nome.
pub fn name_of(object: HANDLE) -> Option<String> {
    query(object, 1)
}

/// Copia para cá um identificador de outro processo.
fn copy(process: HANDLE, handle: usize, access: Option<u32>) -> Option<Owned> {
    let mut ours = HANDLE::default();
    let options = if access.is_some() { DUPLICATE_HANDLE_OPTIONS(0) } else { DUPLICATE_SAME_ACCESS };
    unsafe { DuplicateHandle(process, HANDLE(handle as *mut c_void), GetCurrentProcess(), &mut ours, access.unwrap_or(0), false, options) }.ok()?;
    Some(Owned(ours))
}

/// Os processos donos, abertos uma vez cada.
#[derive(Default)]
struct Owners(HashMap<u32, Option<Owned>>);

impl Owners {
    fn get(&mut self, pid: u32) -> Option<HANDLE> {
        self.0.entry(pid).or_insert_with(|| process::open(pid, PROCESS_DUP_HANDLE).ok()).as_ref().map(|process| process.0)
    }

    fn denied(&self) -> usize {
        self.0.values().filter(|process| process.is_none()).count()
    }
}

/// O nome de cada tipo pelo número dele, que muda de um Windows para outro: pergunta-se a um
/// identificador de cada um.
fn kinds(entries: &[Entrada], owners: &mut Owners) -> HashMap<u16, String> {
    let (mut names, mut tries): (HashMap<u16, String>, HashMap<u16, u32>) = Default::default();
    for entry in entries {
        if names.contains_key(&entry.type_index) || entry.pid <= 4 {
            continue;
        }
        let tries = tries.entry(entry.type_index).or_default();
        *tries += 1;
        // Há tipos que não se deixam copiar: não vale tentar em todos.
        if *tries > 24 {
            continue;
        }
        if let Some(name) = owners.get(entry.pid as u32).and_then(|process| copy(process, entry.handle, Some(0)).or_else(|| copy(process, entry.handle, None))).and_then(|ours| query(ours.0, 2)) {
            names.insert(entry.type_index, name);
        }
    }
    names
}

/// "\REGISTRY\MACHINE\SOFTWARE" como todo mundo escreve: "HKLM\SOFTWARE".
fn friendly(kind: &str, name: String) -> String {
    if kind != "Key" {
        return name;
    }
    let starts = [("\\REGISTRY\\MACHINE", "HKLM"), ("\\REGISTRY\\USER", "HKU")];
    for (start, short) in starts {
        if name.get(..start.len()).is_some_and(|text| text.eq_ignore_ascii_case(start)) {
            return format!("{short}{}", &name[start.len()..]);
        }
    }
    name
}

/// O que diz um identificador: o nome do objeto ou, nos que não têm, a quem ele leva.
fn describe(kind: &str, process: HANDLE, entry: &Entrada, names: &mut HashMap<u32, String>) -> Option<String> {
    let mut program = |pid: u32| names.entry(pid).or_insert_with(|| process::image(pid).0.map_or(String::new(), |path| path.rsplit('\\').next().unwrap_or("").to_string())).clone();
    match kind {
        "Process" => {
            let ours = copy(process, entry.handle, Some(PROCESS_QUERY_LIMITED_INFORMATION.0))?;
            let pid = unsafe { GetProcessId(ours.0) };
            // O de si mesmo não diz nada a ninguém.
            (pid != 0 && pid != entry.pid as u32).then(|| format!("{} ({pid})", program(pid)))
        }
        "Thread" => {
            let ours = copy(process, entry.handle, Some(THREAD_QUERY_LIMITED_INFORMATION.0))?;
            let (pid, thread) = unsafe { (GetProcessIdOfThread(ours.0), GetThreadId(ours.0)) };
            (pid != 0 && pid != entry.pid as u32).then(|| format!("{} ({pid}), TID {thread}", program(pid)))
        }
        "Token" => {
            let ours = copy(process, entry.handle, None)?;
            let user = crate::procinfo::token_information(ours.0, windows::Win32::Security::TokenUser)?;
            // SAFETY: a classe TokenUser devolve um TOKEN_USER, num espaço alinhado.
            let name = process::account(unsafe { (*(user.as_ptr() as *const windows::Win32::Security::TOKEN_USER)).User.Sid });
            (!name.is_empty()).then_some(name)
        }
        _ => query(copy(process, entry.handle, None)?.0, 1).map(|name| friendly(kind, name)),
    }
}

/// O resultado de uma varredura.
#[derive(Default, Debug)]
pub struct Found {
    pub objects: Vec<Object>,
    /// Quantos identificadores há de cada tipo, com os sem nome.
    pub counts: BTreeMap<String, u32>,
    /// Processos que não se deixam consultar.
    pub denied: usize,
    /// Havia mais do que cabe mostrar.
    pub cut: bool,
}

/// Os objetos com nome de um processo ou, sem `only`, de todos. `None` se o Windows não dá a tabela.
pub fn list(only: Option<u32>) -> Option<Found> {
    let table = tabela()?;
    let entries = entradas(&table);
    let (mut owners, mut names, mut out) = (Owners::default(), HashMap::new(), Found::default());
    let wanted = |entry: &&Entrada| only.is_none_or(|pid| pid as usize == entry.pid);
    let kinds = match only {
        // De um processo só, os tipos dele bastam.
        Some(_) => kinds(&entries.iter().filter(wanted).copied().collect::<Vec<_>>(), &mut owners),
        None => kinds(entries, &mut owners),
    };
    let mut copies: HashMap<usize, u32> = HashMap::new();
    for entry in entries.iter().filter(|entry| entry.object != 0) {
        *copies.entry(entry.object).or_default() += 1;
    }
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for entry in entries.iter().filter(wanted) {
        let kind = kinds.get(&entry.type_index).map_or("", String::as_str);
        *out.counts.entry(kind.to_string()).or_default() += 1;
        // Os do próprio Windows (0 e 4) moram no kernel e não se copiam.
        if !KINDS.contains(&kind) || entry.pid <= 4 {
            continue;
        }
        if out.objects.len() >= MOST {
            out.cut = true;
            continue;
        }
        // O mesmo objeto aberto várias vezes no mesmo processo conta uma vez na lista.
        if entry.object != 0 && !seen.insert((entry.pid, entry.object)) {
            continue;
        }
        let Some(name) = owners.get(entry.pid as u32).and_then(|process| describe(kind, process, entry, &mut names)) else { continue };
        out.objects.push(Object { pid: entry.pid as u32, handle: entry.handle as u64, kind: kind.to_string(), name, access: entry.access, inherited: entry.inherited(), guarded: entry.guarded(), copies: copies.get(&entry.object).copied().unwrap_or(0) });
    }
    out.denied = owners.denied();
    Some(out)
}

/// Fecha o identificador dentro do outro processo, se ele ainda leva ao mesmo objeto.
pub fn close(pid: u32, handle: u64, kind: &str, name: &str) -> Result<(), String> {
    let text = |e: windows::core::Error| e.message().trim_end().to_string();
    if pid <= 4 || pid == std::process::id() {
        return Err("Não é possível fechar identificadores do sistema.".into());
    }
    let owner = process::open(pid, PROCESS_DUP_HANDLE).map_err(text)?;
    let entry = Entrada::of(pid, handle);
    if describe(kind, owner.0, &entry, &mut HashMap::new()).as_deref() != Some(name) {
        return Err(format!("O identificador 0x{handle:X} do processo {pid} não leva mais a esse objeto. Atualize a lista."));
    }
    let mut ours = HANDLE::default();
    unsafe { DuplicateHandle(owner.0, HANDLE(handle as usize as *mut c_void), GetCurrentProcess(), &mut ours, 0, false, DUPLICATE_CLOSE_SOURCE | DUPLICATE_SAME_ACCESS) }.map_err(text)?;
    drop(Owned(ours));
    Ok(())
}

// --- Objetos de trabalho -------------------------------------------------------------------------

/// Um objeto de trabalho em que o processo está, e o que ele impõe.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Job {
    pub name: String,
    pub active: u32,
    pub total: u32,
    /// O que os processos dele já gastaram, com os que terminaram: no usuário e no kernel (100 ns).
    pub time: [u64; 2],
    /// O máximo de memória que o conjunto já teve ao mesmo tempo, e o de um processo só.
    pub peaks: [u64; 2],
    /// Os limites ligados: o que limita e a quanto.
    pub limits: Vec<(&'static str, String)>,
}

fn ask<T: Default>(job: HANDLE, class: JOBOBJECTINFOCLASS) -> Option<T> {
    let mut value = T::default();
    unsafe { QueryInformationJobObject(Some(job), class, (&raw mut value).cast(), size_of::<T>() as u32, None) }.ok()?;
    Some(value)
}

fn megabytes(bytes: usize) -> String {
    format!("{} K", crate::perf::thousands(bytes as u64 / 1024))
}

/// A classe pelo nome que ela tem no resto do programa.
fn priority_class(class: u32) -> String {
    crate::window::PRIORITIES.iter().find(|(_, known, _)| *known == class).map_or_else(|| format!("0x{class:X}"), |(name, ..)| name.to_string())
}

/// O que os programas do conjunto ficam proibidos de fazer (JOB_OBJECT_UILIMIT_*, winnt.h).
fn restrictions(bits: u32) -> String {
    const KNOWN: [(u32, &str); 8] = [
        (0x1, "não usa janelas de outros programas"),
        (0x2, "não lê a área de transferência"),
        (0x4, "não escreve na área de transferência"),
        (0x8, "não muda os parâmetros do sistema"),
        (0x10, "não muda a resolução da tela"),
        (0x20, "tem uma tabela própria de nomes globais"),
        (0x40, "não cria nem troca de área de trabalho"),
        (0x80, "não encerra a sessão nem desliga o computador"),
    ];
    let mut out: Vec<String> = KNOWN.iter().filter(|(bit, _)| bits & bit != 0).map(|(_, text)| text.to_string()).collect();
    let rest = bits & !KNOWN.iter().fold(0, |all, (bit, _)| all | bit);
    if rest != 0 {
        out.push(format!("0x{rest:X}"));
    }
    out.join("; ")
}

/// Os limites ligados (JOB_OBJECT_LIMIT_*, winnt.h).
fn limits(info: &JOBOBJECT_EXTENDED_LIMIT_INFORMATION) -> Vec<(&'static str, String)> {
    let basic = &info.BasicLimitInformation;
    let on = |bit: u32| basic.LimitFlags.0 & bit != 0;
    let yes = || "Sim".to_string();
    let seconds = |time: i64| format!("{} s", crate::perf::thousands(time.max(0) as u64 / 10_000_000));
    [
        (0x100, "Memória de cada processo", megabytes(info.ProcessMemoryLimit)),
        (0x200, "Memória do conjunto", megabytes(info.JobMemoryLimit)),
        (0x1, "Mem usada", format!("{} – {}", megabytes(basic.MinimumWorkingSetSize), megabytes(basic.MaximumWorkingSetSize))),
        (0x2, "Tempo de CPU de cada processo", seconds(basic.PerProcessUserTimeLimit)),
        (0x4, "Tempo de CPU do conjunto", seconds(basic.PerJobUserTimeLimit)),
        (0x8, "Processos ao mesmo tempo", basic.ActiveProcessLimit.to_string()),
        (0x10, "Processadores", crate::actions::cpu_list(basic.Affinity as u64)),
        (0x20, "Classe de prioridade", priority_class(basic.PriorityClass)),
        (0x80, "Classe de agendamento", basic.SchedulingClass.to_string()),
        (0x400, "Encerra sem avisar o que falhar", yes()),
        (0x800, "Um processo novo pode sair do conjunto", yes()),
        (0x1000, "Os processos novos ficam fora do conjunto", yes()),
        (0x2000, "Encerra todos quando o dono fecha", yes()),
    ]
    .into_iter()
    .filter(|(bit, ..)| on(*bit))
    .map(|(_, title, value)| (title, value))
    .collect()
}

/// O teto de processador: bits (1 ligado, 2 por peso, 4 teto rígido, 16 faixa) e o valor.
fn processor(flags: u32, value: u32) -> Option<(&'static str, String)> {
    let percent = |rate: u32| format!("{} %", rate as f64 / 100.0).replace('.', ",");
    match flags {
        _ if flags & 1 == 0 => None,
        _ if flags & 2 != 0 => Some(("Peso na divisão do processador (1 a 9)", value.to_string())),
        _ if flags & 16 != 0 => Some(("Uso do processador", format!("{} – {}", percent(value & 0xFFFF), percent(value >> 16)))),
        _ => Some(("Uso máximo do processador", percent(value))),
    }
}

/// Os objetos de trabalho em que o processo está: procura-se um identificador de cada um, em
/// qualquer processo, e pergunta-se ao Windows se ele está ali.
pub fn jobs_of(pid: u32) -> Vec<Job> {
    let Some(table) = tabela() else { return Vec::new() };
    let entries = entradas(&table);
    let Ok(process) = process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return Vec::new() };
    let mut owners = Owners::default();
    let kinds = kinds(entries, &mut owners);
    let Some(index) = kinds.iter().find(|(_, name)| *name == "Job").map(|(index, _)| *index) else { return Vec::new() };
    let mut seen = HashSet::new();
    let mut jobs = Vec::new();
    for entry in entries.iter().filter(|entry| entry.type_index == index && entry.pid > 4) {
        if entry.object != 0 && seen.contains(&entry.object) {
            continue;
        }
        // JOB_OBJECT_QUERY
        let Some(job) = owners.get(entry.pid as u32).and_then(|owner| copy(owner, entry.handle, Some(4))) else { continue };
        seen.insert(entry.object);
        let mut inside = windows::core::BOOL::default();
        if unsafe { IsProcessInJob(process.0, Some(job.0), &mut inside) }.is_err() || !inside.as_bool() {
            continue;
        }
        let mut found = Job { name: query(job.0, 1).unwrap_or_default(), ..Default::default() };
        if let Some(count) = ask::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>(job.0, JobObjectBasicAccountingInformation) {
            (found.active, found.total) = (count.ActiveProcesses, count.TotalProcesses);
            found.time = [count.TotalUserTime, count.TotalKernelTime].map(|time| time.max(0) as u64);
        }
        if let Some(info) = ask::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(job.0, JobObjectExtendedLimitInformation) {
            found.limits = limits(&info);
            found.peaks = [info.PeakJobMemoryUsed as u64, info.PeakProcessMemoryUsed as u64];
        }
        // Do Windows 8 em diante.
        if let Some([flags, value]) = ask::<[u32; 2]>(job.0, JobObjectCpuRateControlInformation) {
            found.limits.extend(processor(flags, value));
        }
        if let Some(screen) = ask::<JOBOBJECT_BASIC_UI_RESTRICTIONS>(job.0, JobObjectBasicUIRestrictions)
            && screen.UIRestrictionsClass.0 != 0
        {
            found.limits.push(("Restrições de janela", restrictions(screen.UIRestrictionsClass.0)));
        }
        jobs.push(found);
    }
    jobs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acessos_e_nomes() {
        assert_eq!(access_text("File", 0x12_0089), "Leitura");
        assert_eq!(access_text("File", 0x13_019F), "Leitura e gravação, Exclusão");
        assert_eq!(access_text("File", 0x10_0080), "Só consulta");
        assert_eq!(access_text("Section", 0xE), "Leitura e gravação, Execução");
        assert_eq!(access_text("Mutant", 0x1F_0001), "0x1F0001");
        assert_eq!(friendly("Key", "\\REGISTRY\\MACHINE\\SOFTWARE".into()), "HKLM\\SOFTWARE");
        assert_eq!(friendly("Key", "\\Registry\\User\\S-1-5-18".into()), "HKU\\S-1-5-18");
        assert_eq!(friendly("Event", "\\REGISTRY\\MACHINE".into()), "\\REGISTRY\\MACHINE");
    }

    #[test]
    fn limites_do_objeto_de_trabalho() {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        assert!(limits(&info).is_empty());
        info.BasicLimitInformation.LimitFlags.0 = 0x2208;
        info.BasicLimitInformation.ActiveProcessLimit = 4;
        info.JobMemoryLimit = 64 << 20;
        let found = limits(&info);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0], ("Memória do conjunto", "65.536 K".to_string()));
        // As classes e as proibições em palavras, e em número só o que não se conhece.
        assert_eq!((priority_class(0x4000), priority_class(0x20), priority_class(7)), ("Abaixo do normal".into(), "Normal".into(), "0x7".into()));
        assert_eq!(restrictions(0x81), "não usa janelas de outros programas; não encerra a sessão nem desliga o computador");
        assert_eq!(restrictions(0x1000), "0x1000");
        assert_eq!(processor(0, 5), None);
        assert_eq!(processor(5, 5000).unwrap().1, "50 %");
        assert_eq!(processor(17, 1000 | 2550 << 16).unwrap().1, "10 % – 25,5 %");
        assert_eq!(processor(3, 7).unwrap().1, "7");
    }

    #[test]
    fn objetos_deste_processo() {
        let Some(found) = list(Some(std::process::id())) else { return println!("sem tabela") };
        println!("{:?} negados {}", found.counts, found.denied);
        for object in found.objects.iter().take(20) {
            println!("{object:?}");
        }
        println!("{:?}", jobs_of(std::process::id()));
    }
}
