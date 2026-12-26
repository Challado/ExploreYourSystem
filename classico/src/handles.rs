//! A página "Arquivos abertos": o que cada programa mantém aberto.
//!
//! No NT, a tabela de identificadores do Windows inteiro; cada um é copiado para cá e se
//! pergunta o nome dele. Num cano (pipe) à espera de dados essa pergunta pode nunca voltar:
//! ela é feita noutra linha de execução e, se ela trava, fica para trás e nasce outra. No 95,
//! no 98 e no Me quem responde é o DOS, que diz os arquivos mas não de quem são.
//!
//! `lock.rs` pergunta o que os outros ainda conseguem fazer com cada arquivo, e `who.rs` é a
//! caixa "Quem está usando", que também se abre pelo menu do Explorer.

mod lock;
pub mod shell;
pub mod who;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

use crate::cell::Shared;
use crate::config::name_of;
use crate::pages::*;
use crate::sys::{self, u16_at, u32_at, windows};
use crate::text::*;
use crate::win::*;
use lock::Lock;

/// Quanto cada pergunta pode demorar, em ms; quantas podem travar; e a leitura toda.
const PATIENCE: u32 = 150;
const ABANDONED: u32 = 16;
const WHOLE: u32 = 8_000;
/// Mais que isto, a lista já não serve a ninguém.
const MOST: usize = 20_000;
/// Os acessos que quase só os canos têm, e que são os que travam.
const RISKY: [u32; 4] = [0x0012_019F, 0x001A_019F, 0x0012_0189, 0x0010_0000];

/// Um identificador na tabela do Windows (`SYSTEM_HANDLE_TABLE_ENTRY_INFO`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Entry {
    pid: u32,
    kind: u8,
    /// Protegido contra fechamento (1) e passado aos programas que ele abre (2).
    marks: u8,
    handle: u32,
    object: u32,
    access: u32,
}

fn parse(data: &[u8]) -> Vec<Entry> {
    let one = |e: &[u8]| Entry { pid: u16_at(e, 0) as u32, kind: e[4], marks: e[5], handle: u16_at(e, 6) as u32, object: u32_at(e, 8), access: u32_at(e, 12) };
    data.get(4..).unwrap_or_default().chunks_exact(16).take(u32_at(data, 0) as usize).map(one).collect()
}

fn table() -> Vec<Entry> {
    sys::ask(16, 256 << 10).map_or(Vec::new(), |(data, _)| parse(&data))
}

/// O que se soube de um arquivo aberto.
#[derive(Default, Clone)]
struct Answer {
    name: String,
    folder: bool,
    size: Option<u64>,
    at: Option<u64>,
    modified: u64,
    created: u64,
    accessed: u64,
    attributes: u32,
    /// Quantos nomes o arquivo tem no disco, e quanto ocupa nele.
    names: u32,
    allocated: Option<u64>,
    /// Como foi aberto (`FileModeInformation`).
    mode: u32,
}

/// Quem pergunta. O pedido e a resposta só têm um dono de cada vez, que os sinais dizem.
struct Worker {
    ask: H,
    ready: H,
    /// O identificador, já copiado para cá; zero = pode ir embora.
    order: UnsafeCell<H>,
    answer: UnsafeCell<Answer>,
}

impl Worker {
    fn start() -> Option<*mut Self> {
        unsafe {
            let made = Box::into_raw(Box::new(Self { ask: CreateEventA(0, 0, 0, 0), ready: CreateEventA(0, 0, 0, 0), order: UnsafeCell::new(0), answer: UnsafeCell::new(Answer::default()) }));
            let mut id = 0;
            let thread = CreateThread(0, 64 << 10, serve, made as usize, 0, &mut id);
            if thread == 0 {
                (*made).close();
                return None;
            }
            CloseHandle(thread);
            Some(made)
        }
    }
    unsafe fn close(&mut self) {
        unsafe {
            CloseHandle(self.ask);
            CloseHandle(self.ready);
            drop(Box::from_raw(self));
        }
    }
}

unsafe extern "system" fn serve(worker: usize) -> u32 {
    let worker = worker as *mut Worker;
    unsafe {
        loop {
            WaitForSingleObject((*worker).ask, u32::MAX);
            let handle = *(*worker).order.get();
            if handle == 0 {
                (*worker).close();
                return 0;
            }
            let answer = look(handle);
            // Se ninguém mais espera por ele, nada disto é lido: ele some com o programa.
            CloseHandle(handle);
            *(*worker).answer.get() = answer;
            SetEvent((*worker).ready);
        }
    }
}

fn look(handle: H) -> Answer {
    let mut out = Answer { name: query(handle, 1), ..Answer::default() };
    if out.name.is_empty() {
        return out;
    }
    let (mut about, mut status, mut at) = ([0u32; 13], [0u32; 2], 0u64);
    unsafe {
        // `BY_HANDLE_FILE_INFORMATION`: os atributos, as datas e o tamanho.
        if GetFileInformationByHandle(handle, about.as_mut_ptr()) != 0 {
            out.folder = about[0] & 0x10 != 0;
            let when = |at: usize| about[at] as u64 | (about[at + 1] as u64) << 32;
            (out.created, out.accessed, out.modified) = (when(1), when(3), when(5));
            (out.attributes, out.names) = (about[0], about[10]);
            out.size = (!out.folder).then_some((about[8] as u64) << 32 | about[9] as u64);
        }
        // `FilePositionInformation`.
        if !out.folder && NtQueryInformationFile(handle, status.as_mut_ptr(), &mut at, 8, 14) >= 0 {
            out.at = Some(at);
        }
        // `FileStandardInformation` (o espaço reservado vem primeiro) e `FileModeInformation`.
        let mut standard = [0u64; 3];
        if !out.folder && NtQueryInformationFile(handle, status.as_mut_ptr(), standard.as_mut_ptr(), 24, 5) >= 0 {
            out.allocated = Some(standard[0]);
        }
        let mut mode = 0u64;
        if NtQueryInformationFile(handle, status.as_mut_ptr(), &mut mode, 4, 16) >= 0 {
            out.mode = mode as u32;
        }
    }
    out
}

/// O nome de um objeto (1) ou o do tipo dele (2).
fn query(handle: H, class: u32) -> String {
    let (mut data, mut got) = (vec![0u32; 1024], 0);
    if unsafe { NtQueryObject(handle, class, data.as_mut_ptr(), 4096, &mut got) } < 0 {
        return String::new();
    }
    // Um `UNICODE_STRING` que aponta para dentro da própria resposta.
    let (from, size, at) = (data.as_ptr() as usize, (data[0] & 0xFFFF) as usize, data[1] as usize);
    if at < from || at + size > from + 4096 {
        return String::new();
    }
    String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(at as *const u16, size / 2) })
}

fn copy(process: H, handle: u32) -> H {
    let mut ours = 0;
    // DUPLICATE_SAME_ACCESS.
    unsafe { DuplicateHandle(process, handle as H, GetCurrentProcess(), &mut ours, 0, 0, 2) };
    ours
}

/// As unidades pelo nome que o núcleo lhes dá: "\Device\HarddiskVolume1" e "C:".
fn volumes() -> Vec<(String, String)> {
    let letters = (0..26).map(|n| format!("{}:", (b'A' + n) as char));
    let one = |letter: String| {
        let name = z(&letter);
        let device = read(260, |to, n| {
            unsafe { QueryDosDeviceW(name.ptr(), to, n) };
        });
        (!device.is_empty()).then_some((device, letter))
    };
    letters.filter_map(one).collect()
}

/// O caminho de sempre a partir do que o núcleo diz; `None` = não é de disco nem de rede.
fn path_of(name: &str, volumes: &[(String, String)]) -> Option<String> {
    for (device, letter) in volumes {
        if let Some(rest) = name.get(device.len()..).filter(|rest| rest.is_empty() || rest.starts_with('\\')) {
            if name[..device.len()].eq_ignore_ascii_case(device) {
                return Some(format!("{letter}{}", if rest.is_empty() { "\\" } else { rest }));
            }
        }
    }
    // Quem imita o Windows já dá o caminho pronto.
    if let Some(path) = name.strip_prefix("\\??\\").filter(|path| path.as_bytes().get(1) == Some(&b':')) {
        return Some(path.to_string());
    }
    let rest = ["\\Device\\LanmanRedirector\\", "\\Device\\Mup\\"].iter().find_map(|start| name.strip_prefix(start))?;
    // Uma unidade de rede traz a letra e a sessão dela na frente: ";Z:0\servidor\pasta".
    let rest = if rest.starts_with(';') { rest.split_once('\\')?.1 } else { rest };
    Some(format!("\\\\{rest}"))
}

/// Os objetos que vale a pena mostrar um a um, além dos arquivos, e o nome de cada tipo.
const KINDS: [(&str, &str); 11] = [
    ("Key", "Chave do registro"),
    ("Mutant", "Mutex"),
    ("Event", "Evento"),
    ("Section", "Seção de memória"),
    ("Semaphore", "Semáforo"),
    ("Timer", "Temporizador"),
    ("Directory", "Pasta de objetos"),
    ("SymbolicLink", "Atalho de objeto"),
    ("Job", "Objeto de trabalho"),
    ("Desktop", "Área de trabalho"),
    ("WindowStation", "Estação de janelas"),
];

/// O que o acesso permite, onde a máscara se resume.
fn access_text(kind: &str, access: u32) -> String {
    let (read, write) = match kind {
        "File" | "Folder" | "Key" => (1, 6),
        "Section" => (4, 2),
        _ => return format!("0x{access:X}"),
    };
    let words = if kind == "Folder" { ["Listar", "Criar"] } else { ["Leitura", "Gravação"] };
    let mut out = match (access & read != 0, access & write != 0) {
        (true, true) if kind != "Folder" => vec!["Leitura e gravação"],
        (can, may) => [(can, words[0]), (may, words[1])].iter().filter(|(on, _)| *on).map(|(_, word)| *word).collect(),
    };
    if access & 0x1_0000 != 0 {
        out.push("Exclusão");
    }
    if out.is_empty() { tr("Só consulta") } else { out.into_iter().map(tr).collect::<Vec<_>>().join(", ") }
}

/// Um arquivo ou objeto aberto.
pub struct Open {
    pub pid: u32,
    pub kind: String,
    pub path: String,
    file: bool,
    access: String,
    /// O acesso em números, para saber se ele participa da partilha.
    rights: u32,
    handle: u32,
    object: u32,
    marks: u8,
    /// Quantos identificadores, em todos os programas, levam ao mesmo objeto.
    copies: usize,
    answer: Answer,
}

/// O que ficou de fora de uma leitura.
#[derive(Default)]
struct Left {
    denied: usize,
    mute: u32,
    late: bool,
    cut: bool,
}

/// Os que já travaram uma vez: não se pergunta de novo.
static STUCK: Shared<Vec<(u32, u32, u32)>> = Shared::new(Vec::new());

/// O que está aberto em todos os programas do NT ou, com `only`, num só.
fn scan(only: Option<u32>) -> (Vec<Open>, Left) {
    let (mut out, mut left) = (Vec::new(), Left::default());
    let (volumes, own, start) = (volumes(), unsafe { GetCurrentProcessId() }, unsafe { GetTickCount() });
    // De um programa só, a pessoa está esperando a caixa abrir.
    let (most, whole) = if only.is_some() { (2, 1_000) } else { (ABANDONED, WHOLE) };
    let mut entries = table();
    let mut objects: Vec<u32> = entries.iter().map(|entry| entry.object).collect();
    objects.sort_unstable();
    // Sem o endereço do objeto, todos pareceriam o mesmo.
    let copies = |object: u32| if object == 0 { 0 } else { objects.partition_point(|other| *other <= object) - objects.partition_point(|other| *other < object) };
    // Os do próprio Windows moram no núcleo e não se copiam; os daqui não interessam.
    entries.retain(|entry| entry.pid > 8 && entry.pid != own && only.is_none_or(|pid| pid == entry.pid));
    entries.sort_by_key(|entry| (entry.pid, entry.handle));
    let (mut kinds, mut worker, mut stuck): (Vec<(u8, String)>, Option<*mut Worker>, u32) = (Vec::new(), None, 0);
    let mut owner = (0, 0);
    for entry in entries {
        if unsafe { GetTickCount() }.wrapping_sub(start) > whole || stuck >= most {
            left.late = true;
            break;
        }
        if out.len() >= MOST {
            left.cut = true;
            break;
        }
        if owner.0 != entry.pid {
            unsafe {
                CloseHandle(owner.1);
                owner = (entry.pid, OpenProcess(0x40, 0, entry.pid));
            }
            left.denied += (owner.1 == 0) as usize;
        }
        if owner.1 == 0 {
            continue;
        }
        let ours = copy(owner.1, entry.handle);
        if ours == 0 {
            continue;
        }
        let close = || unsafe { CloseHandle(ours) };
        if !kinds.iter().any(|(number, _)| *number == entry.kind) {
            kinds.push((entry.kind, query(ours, 2)));
        }
        let kind = kinds.iter().find(|(number, _)| *number == entry.kind).map_or(String::new(), |(_, name)| name.clone());
        let mut open = Open { pid: entry.pid, kind: String::new(), path: String::new(), file: kind == "File", access: String::new(), rights: entry.access, handle: entry.handle, object: entry.object, marks: entry.marks, copies: copies(entry.object), answer: Answer::default() };
        if kind != "File" {
            let name = KINDS.iter().find(|(own, _)| *own == kind).map(|(_, name)| *name);
            let path = if name.is_some() { friendly(&query(ours, 1)) } else { String::new() };
            close();
            if let Some(name) = name.filter(|_| !path.is_empty()) {
                (open.kind, open.path, open.access) = (tr(name), path, access_text(&kind, entry.access));
                out.push(open);
            }
            continue;
        }
        let mark = (entry.pid, entry.handle, entry.object);
        if RISKY.contains(&entry.access) || STUCK.with(|stuck| stuck.contains(&mark)) {
            close();
            left.mute += (!RISKY.contains(&entry.access)) as u32;
            continue;
        }
        if worker.is_none() {
            worker = Worker::start();
        }
        let Some(asker) = worker else {
            close();
            left.late = true;
            break;
        };
        let answer = unsafe {
            *(*asker).order.get() = ours;
            SetEvent((*asker).ask);
            if WaitForSingleObject((*asker).ready, PATIENCE) != 0 {
                // Travou: fica para trás, com o que é dele, e o próximo vai para outro.
                worker = None;
                stuck += 1;
                left.mute += 1;
                STUCK.with(|list| list.push(mark));
                continue;
            }
            core::mem::take(&mut *(*asker).answer.get())
        };
        let Some(path) = path_of(&answer.name, &volumes) else { continue };
        open.kind = tr(if answer.folder { "Pasta" } else { "Arquivo" });
        open.access = access_text(if answer.folder { "Folder" } else { "File" }, entry.access);
        (open.path, open.answer) = (path, answer);
        out.push(open);
    }
    unsafe {
        CloseHandle(owner.1);
        if let Some(asker) = worker {
            *(*asker).order.get() = 0;
            SetEvent((*asker).ask);
        }
    }
    // Os arquivos primeiro: são o que mais se procura.
    out.sort_by_key(|open| (open.pid, !open.file));
    (out, left)
}

/// "\REGISTRY\MACHINE\SOFTWARE" como todo mundo escreve: "HKLM\SOFTWARE".
fn friendly(name: &str) -> String {
    for (start, short) in [("\\REGISTRY\\MACHINE", "HKLM"), ("\\REGISTRY\\USER", "HKU")] {
        if name.get(..start.len()).is_some_and(|text| text.eq_ignore_ascii_case(start)) {
            return format!("{short}{}", &name[start.len()..]);
        }
    }
    name.to_string()
}

// --- As colunas e os textos ------------------------------------------------------------------

pub const PATH: usize = 3;
const STATE: usize = 9;
/// O arquivo do programa, de quem é a assinatura que a página mostra.
pub const PROGRAM: usize = 14;
const SHARED: usize = 20;
const DRIVE: usize = 31;
const COLUMNS: usize = 32;

const CURRENT: &str = "É a pasta atual do programa";
const MINE: &str = "Este programa";
const MAYBE: &str = "Este ou outro dos que o usam";
const ANOTHER: &str = "Outro programa";
const UNSEEN: &str = "Um programa que não se deixa consultar";
const MAPPED: &str = "Arquivo mapeado";
const REMOTE: &str = "Aberto pela rede";

/// Os assuntos da página, na ordem em que aparecem.
pub const SUBJECTS: [&str; 4] = ["Arquivos e pastas", "Arquivos mapeados na memória", "Abertos por outros computadores", "Outros objetos"];

/// O assunto de uma linha; o recado do fim não tem nenhum.
pub fn subject(row: &Row) -> &'static str {
    match row.target {
        _ if row.key == "nota" => "",
        Target::Remote(..) => SUBJECTS[2],
        Target::Handle(..) if row.path.is_empty() => SUBJECTS[3],
        _ if row.cells.get(2).is_some_and(|kind| kind.text == tr(MAPPED)) => SUBJECTS[1],
        _ => SUBJECTS[0],
    }
}

fn listed(known: &[(u32, &str)], bits: u32) -> String {
    known.iter().filter(|(bit, _)| bits & bit != 0).map(|(_, text)| tr(text)).collect::<Vec<_>>().join(", ")
}

/// Os atributos que dizem algo: "normal", "pasta" e "a arquivar" quase todos têm.
fn attributes_text(attributes: u32) -> String {
    listed(&[(1, "Somente leitura"), (2, "Oculto"), (4, "Do sistema"), (0x100, "Temporário"), (0x200, "Esparso"), (0x400, "Link ou ponto de junção"), (0x800, "Compactado"), (0x4000, "Criptografado"), (0x2000, "Fora da pesquisa")], attributes)
}

/// Como o arquivo foi aberto (FILE_WRITE_THROUGH, FILE_SEQUENTIAL_ONLY… de ntifs.h).
fn mode_text(mode: u32) -> String {
    listed(&[(0x1000, "Some ao ser fechado"), (0x2, "Grava direto no disco"), (0x8, "Sem o cache do Windows"), (0x4, "Lê do começo ao fim")], mode)
}

fn marks_text(marks: u8) -> String {
    listed(&[(2, "Passa aos programas que ele abre"), (1, "Protegido contra fechamento")], marks as u32)
}

/// O nome, a extensão e a unidade de um caminho.
fn parts(path: &str, folder: bool) -> [Cell; 3] {
    let name = name_of(path.trim_end_matches('\\'));
    let extension = name.rsplit_once('.').filter(|(stem, _)| !folder && !stem.is_empty()).map_or(String::new(), |(_, extension)| extension.to_lowercase());
    let drive = match path.as_bytes() {
        [_, b':', ..] => path[..2].to_uppercase(),
        // Numa pasta de rede, o servidor e o nome repartido.
        [b'\\', b'\\', ..] => path.splitn(5, '\\').take(4).collect::<Vec<_>>().join("\\"),
        _ => String::new(),
    };
    [t(name), t(extension), t(drive)]
}

// --- Os programas ----------------------------------------------------------------------------

/// O que se sabe de quem abriu, uma pergunta por processo.
struct Programs {
    names: Vec<(u32, String)>,
    hosts: Vec<(u32, String)>,
    known: Vec<(u32, sys::Info)>,
}

impl Programs {
    fn new() -> Self {
        let list = if windows().nt { sys::nt_processes() } else { sys::classic_processes() };
        let known = if windows().nt { Vec::new() } else { list.iter().map(|p| (p.pid, sys::about(p.pid, &p.info.path))).collect() };
        Self { names: list.into_iter().map(|p| (p.pid, p.name)).collect(), hosts: crate::services::hosts(), known }
    }
    fn name(&self, pid: u32) -> String {
        self.names.iter().find(|(own, _)| *own == pid).map_or(String::new(), |(_, name)| name.clone())
    }
    fn label(&self, pid: u32) -> String {
        format!("{} ({})", self.name(pid), id(pid).text)
    }
    fn services(&self, pid: u32) -> String {
        self.hosts.iter().find(|(own, _)| *own == pid).map_or(String::new(), |(_, names)| names.clone())
    }
    fn info(&mut self, pid: u32) -> &sys::Info {
        let at = self.known.iter().position(|(own, _)| *own == pid).unwrap_or_else(|| {
            self.known.push((pid, sys::about(pid, "")));
            self.known.len() - 1
        });
        &self.known[at].1
    }
    /// Da empresa às marcas da assinatura, que `signature.rs` preenche.
    fn cells(&mut self, pid: u32) -> [Cell; 8] {
        let services = self.services(pid);
        let info = self.info(pid);
        [t(&info.company), t(&info.description), t(&info.user), t(&info.command), t(&info.path), t(services), t(""), t("")]
    }
}

// --- Quem segura o quê -----------------------------------------------------------------------

/// Quem usa cada arquivo: o caminho em maiúsculas, os programas e, entre eles, os que participam
/// da partilha. Quem só pergunta pelos atributos não impede ninguém.
type Use = (String, Vec<u32>, Vec<u32>);

fn note_use(uses: &mut Vec<Use>, path: &str, pid: u32, suspect: bool) -> bool {
    let key = path.to_uppercase();
    let at = uses.binary_search_by(|(known, ..)| known.cmp(&key)).unwrap_or_else(|at| {
        uses.insert(at, (key, Vec::new(), Vec::new()));
        at
    });
    let (_, pids, suspects) = &mut uses[at];
    let new = !pids.contains(&pid);
    if new {
        pids.push(pid);
    }
    if suspect && !suspects.contains(&pid) {
        suspects.push(pid);
    }
    new
}

/// FILE_READ_DATA, WRITE_DATA, APPEND_DATA, EXECUTE ou DELETE.
fn takes_part(access: u32) -> bool {
    access & 0x1_0027 != 0
}

/// Quem impede, do ponto de vista de uma linha.
fn holder(suspects: &[u32], pid: u32) -> &'static str {
    match suspects {
        [] => UNSEEN,
        [only] if *only == pid => MINE,
        list if list.contains(&pid) => MAYBE,
        _ => ANOTHER,
    }
}

/// Os outros que o usam, o que se consegue fazer com ele e quem impede.
fn others(uses: &[Use], locks: &[(String, Lock)], programs: &Programs, path: &str, pid: u32, mapped: bool) -> [Cell; 3] {
    let key = path.to_uppercase();
    let known = uses.binary_search_by(|(known, ..)| known.cmp(&key)).ok().map(|at| &uses[at]);
    let names = known.map_or(Vec::new(), |(_, pids, _)| pids.iter().filter(|other| **other != pid).map(|other| programs.label(*other)).collect()).join(", ");
    let Some(mut lock) = lock::of(locks, path) else { return [t(names), t(""), t("")] };
    let mut by = if lock.blocks() { holder(known.map_or(&[], |(.., suspects)| suspects), pid) } else { "" };
    if mapped && !lock.blocks() {
        (lock, by) = (Lock::Mapped, MINE);
    }
    [t(names), t(tr(lock.text())), t(tr(by))]
}

/// Os arquivos que um programa mapeou na memória, fora os programas e as DLLs: o caminho, a
/// proteção e o tamanho. Só no NT.
fn mapped(pid: u32, volumes: &[(String, String)]) -> Vec<(String, u32, u32)> {
    let mut out: Vec<(String, u32, u32)> = Vec::new();
    let process = if windows().nt { unsafe { OpenProcess(0x410, 0, pid) } } else { 0 };
    if process == 0 {
        return out;
    }
    let (mut at, mut last) = (0usize, 0);
    for _ in 0..8192 {
        // `MEMORY_BASIC_INFORMATION`: base, a base do pedido, a proteção dele, tamanho, estado,
        // proteção e tipo.
        let mut region = [0u32; 7];
        if unsafe { VirtualQueryEx(process, at, region.as_mut_ptr(), 28) } == 0 || region[3] == 0 {
            break;
        }
        if region[6] == 0x4_0000 && region[1] != last {
            last = region[1];
            let name = read(260, |to, size| unsafe {
                GetMappedFileNameW(process, at, to, size);
            });
            if let Some(path) = path_of(&name, volumes).filter(|path| !path.ends_with('\\')) {
                out.push((path, region[2], region[3]));
            }
        }
        let Some(next) = (region[0] as usize).checked_add(region[3] as usize).filter(|next| *next > at) else { break };
        at = next;
    }
    unsafe { CloseHandle(process) };
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

fn protection(protect: u32) -> String {
    tr(match protect & 0xFF {
        0x04 | 0x40 => "Leitura e gravação",
        0x08 | 0x80 => "Cópia ao gravar",
        _ => "Leitura",
    })
}

/// Os arquivos e as pastas que um programa tem abertos, para os Detalhes dele: o caminho e o
/// resto; no 95, 98 e Me não há como saber.
pub fn files_of(pid: u32) -> Vec<(String, String)> {
    if !windows().nt || pid <= 8 {
        return Vec::new();
    }
    let files: Vec<Open> = scan(Some(pid)).0.into_iter().filter(|open| open.file).collect();
    let (locks, _) = lock::test_all(files.iter().map(|open| open.path.clone()).collect());
    let current = sys::Parameters::of(pid).folder;
    let one = |open: Open| {
        let state = if is_current(&open, &current) { tr(CURRENT) } else { lock::of(&locks, &open.path).filter(|lock| lock.blocks()).map_or(String::new(), |lock| tr(lock.text())) };
        let about = [open.kind, open.access, state, marks_text(open.marks)];
        (open.path, about.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))
    };
    files.into_iter().map(one).collect()
}

/// A pasta em que o programa está: ele a mantém aberta, e por isso ela não se apaga.
fn is_current(open: &Open, folder: &str) -> bool {
    open.answer.folder && !folder.is_empty() && open.path.trim_end_matches('\\').eq_ignore_ascii_case(folder.trim_end_matches('\\'))
}

fn kilo(bytes: Option<u64>) -> Cell {
    bytes.map_or_else(Cell::default, |bytes| valued(thousands(bytes.div_ceil(1024)), bytes))
}

/// A linha de um arquivo de que se sabe pouco: o começo e o fim das colunas.
fn plain(name: String, pid: Cell, kind: &str, path: &str, access: String) -> Vec<Cell> {
    let mut cells = vec![Cell::default(); COLUMNS];
    (cells[0], cells[1], cells[2], cells[PATH], cells[4]) = (t(name), pid, t(tr(kind)), t(path), t(access));
    for (at, cell) in (DRIVE - 2..).zip(parts(path, false)) {
        cells[at] = cell;
    }
    cells
}

fn remote_rows() -> Vec<Row> {
    let one = |file: crate::network::Remote| {
        let mut cells = plain(String::new(), t("-"), REMOTE, &file.path, access_text("File", file.rights & 7));
        cells[STATE] = t(if file.locks > 0 { fill("{0} partes travadas", &[&file.locks.to_string()]) } else { String::new() });
        cells[12] = t(&file.user);
        Row { key: format!("rede{}|{}", file.id, file.path), cells, target: Target::Remote(file.id, file.path.clone()), path: file.path, ..Row::default() }
    };
    crate::network::remote_files().into_iter().map(one).collect()
}

pub fn rows() -> Vec<Row> {
    let columns = PAGES[FILES].columns.len();
    let (mut rows, mut notes) = (Vec::new(), Vec::new());
    if windows().nt {
        let (list, left) = scan(None);
        if list.is_empty() {
            return vec![note(tr("este Windows não informa os arquivos abertos"), columns)];
        }
        let mut programs = Programs::new();
        let mut uses = Vec::new();
        for open in list.iter().filter(|open| open.file) {
            note_use(&mut uses, &open.path, open.pid, takes_part(open.rights));
        }
        // Um arquivo mapeado está em uso mesmo sem identificador: sem estes, "ninguém o usa"
        // seria engano. Os que o próprio Windows mapeia em quase todo programa só fariam volume.
        let (volumes, own) = (volumes(), format!("{}\\", sys::windows_folder().to_uppercase()));
        let mut views = Vec::new();
        for (pid, _) in programs.names.iter().filter(|(pid, _)| *pid > 8) {
            for (path, protect, size) in mapped(*pid, &volumes) {
                if note_use(&mut uses, &path, *pid, false) && !path.to_uppercase().starts_with(&own) {
                    views.push((*pid, path, protect, size));
                }
            }
        }
        let paths = list.iter().filter(|open| open.file).map(|open| &open.path).chain(views.iter().map(|(_, path, ..)| path)).cloned().collect();
        let (locks, slow) = lock::test_all(paths);
        let mut current = (0, String::new());
        for open in list {
            if open.answer.folder && current.0 != open.pid {
                current = (open.pid, sys::Parameters::of(open.pid).folder);
            }
            let answer = &open.answer;
            let mut cells = vec![
                t(programs.name(open.pid)),
                id(open.pid),
                t(&open.kind),
                t(&open.path),
                t(&open.access),
                kilo(answer.size),
                kilo(answer.at),
                valued(format!("0x{:X}", open.handle), open.handle),
                when(Some(answer.modified)),
                t(if is_current(&open, &current.1) { tr(CURRENT) } else { String::new() }),
            ];
            cells.extend(programs.cells(open.pid));
            cells.extend([if open.copies == 0 { t("") } else { n(open.copies) }, t(marks_text(open.marks))]);
            if open.file {
                cells.extend(others(&uses, &locks, &programs, &open.path, open.pid, false));
                cells.extend([t(mode_text(answer.mode)), t(attributes_text(answer.attributes)), when(Some(answer.created)), when(Some(answer.accessed)), kilo(answer.allocated), if answer.names > 0 { n(answer.names) } else { t("") }]);
                cells.extend(parts(&open.path, answer.folder));
            }
            cells.resize(COLUMNS, Cell::default());
            rows.push(Row {
                key: format!("{}:{:X}", open.pid, open.handle),
                cells,
                path: if open.file { open.path } else { String::new() },
                pid: open.pid,
                target: Target::Handle(open.pid, open.handle, open.object),
                ..Row::default()
            });
        }
        for (pid, path, protect, size) in views {
            let mut cells = plain(programs.name(pid), id(pid), MAPPED, &path, protection(protect));
            cells[5] = kilo(Some(size as u64));
            for (at, cell) in (10..).zip(programs.cells(pid)) {
                cells[at] = cell;
            }
            for (at, cell) in (SHARED..).zip(others(&uses, &locks, &programs, &path, pid, true)) {
                cells[at] = cell;
            }
            rows.push(Row { key: format!("{pid}:0|{path}"), cells, path, pid, ..Row::default() });
        }
        rows.extend(remote_rows());
        if left.denied > 0 {
            notes.push(fill("{0} processos protegidos não informam os arquivos deles", &[&left.denied.to_string()]));
        }
        if left.mute > 0 {
            notes.push(fill("{0} identificadores não responderam", &[&left.mute.to_string()]));
        }
        notes.extend([(left.late, "a leitura parou no limite de tempo"), (left.cut, "há mais objetos do que cabe mostrar"), (slow, "alguns arquivos não responderam se estão presos")].iter().filter(|(on, _)| *on).map(|(_, text)| tr(text)));
        notes.extend(["os do próprio Windows não aparecem", "as DLLs em uso estão em Módulos"].map(tr));
    } else {
        let list: Vec<_> = fixed_drives().into_iter().flat_map(|letter| old_files(letter).into_iter().enumerate().map(move |(at, file)| (letter, at, file))).collect();
        let (locks, _) = lock::test_all(list.iter().map(|(_, _, (path, ..))| path.clone()).collect());
        for (letter, at, (path, mode, kind)) in list {
            let (modified, size) = sys::stamp_of(&path).map_or((None, None), |(at, size)| (Some(at), Some(size)));
            let mut cells = plain(name_of(&path).to_string(), t("-"), kind, &path, old_access(mode));
            (cells[5], cells[8]) = (kilo(size.map(u64::from)), when(modified));
            cells[SHARED + 1] = t(lock::of(&locks, &path).map_or(String::new(), |lock| tr(lock.text())));
            rows.push(Row { key: format!("{letter}{at}|{path}"), cells, path, ..Row::default() });
        }
        rows.extend(remote_rows());
        if rows.is_empty() {
            return vec![note(tr("este Windows não informa os arquivos abertos"), columns)];
        }
        notes.push(tr("este Windows diz o que está aberto, mas não em qual programa"));
    }
    rows.push(note(notes.join("; "), columns));
    rows
}

/// Os programas que uma linha da página diz estarem com o arquivo: o dela e os outros.
pub fn holders(row: &Row) -> Vec<u32> {
    let others = row.cells.get(SHARED).map_or("", |cell| cell.text.as_str()).split(", ").filter_map(|label| label.rsplit_once('(')?.1.strip_suffix(')')?.parse().ok());
    core::iter::once(row.pid).chain(others).filter(|pid| *pid != 0).collect()
}

/// O recado vai na coluna mais larga: na primeira não caberia.
fn note(text: String, columns: usize) -> Row {
    let mut cells = vec![Cell::default(); columns];
    (cells[0], cells[3]) = (t(tr("Observação")), t(text));
    Row { key: "nota".into(), cells, ..Row::default() }
}

/// Fecha o identificador dentro do outro programa, se ele ainda leva ao mesmo objeto.
pub fn close(pid: u32, handle: u32, object: u32) -> bool {
    if !table().iter().any(|entry| (entry.pid, entry.handle, entry.object) == (pid, handle, object)) {
        return false;
    }
    unsafe {
        let process = OpenProcess(0x40, 0, pid);
        if process == 0 {
            return false;
        }
        let mut ours = 0;
        // DUPLICATE_CLOSE_SOURCE.
        let ok = DuplicateHandle(process, handle as H, GetCurrentProcess(), &mut ours, 0, 0, 1) != 0;
        CloseHandle(ours);
        CloseHandle(process);
        ok
    }
}

// --- 95, 98 e Me ---------------------------------------------------------------------------

/// As unidades de disco fixo: perguntar a um disquete ligaria o motor dele.
fn fixed_drives() -> Vec<char> {
    let there = unsafe { GetLogicalDrives() };
    let letters = (0..26u8).filter(|n| there >> n & 1 != 0).map(|n| (b'A' + n) as char);
    letters.filter(|letter| unsafe { GetDriveTypeA([*letter as u8, b':', b'\\', 0].as_ptr()) } == 3).collect()
}

/// A função 440Dh/6Dh do DOS 7: um arquivo aberto por chamada, até ela recusar. O caminho, o
/// modo em que foi aberto e o que ele é.
fn old_files(letter: char) -> Vec<(String, u32, &'static str)> {
    let mut out = Vec::new();
    let device = unsafe { CreateFileA(c"\\\\.\\vwin32".as_ptr() as T, 0, 3, 0, 3, 0, 0) };
    if device == INVALID {
        return out;
    }
    // Nas unidades FAT32 a categoria é outra, e só ela serve em algumas versões.
    let mut category = 0x086D;
    while out.len() < 4096 {
        let mut path = [0u8; 520];
        let mut registers = [letter as u32 - 'A' as u32 + 1, path.as_mut_ptr() as usize as u32, category, 0x440D, 0, out.len() as u32, 1];
        let (mut answer, mut got) = ([0u32; 7], 0);
        let ok = unsafe { DeviceIoControl(device, 1, registers.as_mut_ptr() as *const u8, 28, answer.as_mut_ptr() as *mut u8, 28, &mut got, 0) };
        // O DOS escreveu em `path`, sem que o compilador saiba.
        let path: [u8; 520] = unsafe { core::ptr::read_volatile(&path) };
        if ok == 0 || answer[6] & 1 != 0 || path[0] == 0 {
            if out.is_empty() && category == 0x086D {
                category = 0x486D;
                continue;
            }
            break;
        }
        out.push((dos_text(&path), answer[3] & 0xFFFF, old_kind(answer[2] & 0xFFFF)));
    }
    unsafe { CloseHandle(device) };
    out
}

/// O DOS escreve na página de código dele, que nos acentos não é a do Windows.
fn dos_text(text: &[u8]) -> String {
    let size = text.iter().position(|byte| *byte == 0).unwrap_or(text.len());
    let mut out = vec![0u8; size + 1];
    unsafe { OemToCharBuffA(text.as_ptr(), out.as_mut_ptr(), size as u32) };
    from_page(&out)
}

fn old_kind(kind: u32) -> &'static str {
    match kind {
        1 => "Arquivo mapeado",
        2 => "Programa ou biblioteca",
        4 => "Arquivo de troca",
        _ => "Arquivo",
    }
}

fn old_access(mode: u32) -> String {
    tr(match mode & 7 {
        1 => "Gravação",
        2 => "Leitura e gravação",
        _ => "Leitura",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tabela_de_identificadores() {
        let mut data = vec![0u8; 4 + 40];
        data[0] = 5;
        data[4..20].copy_from_slice(&[0x34, 0x12, 0, 0, 28, 1, 0x4C, 0, 1, 2, 3, 0x80, 0x89, 1, 0x12, 0]);
        // O número diz cinco, mas só cabem dois.
        let list = parse(&data);
        assert_eq!((list.len(), list[0]), (2, Entry { pid: 0x1234, kind: 28, marks: 1, handle: 0x4C, object: 0x8003_0201, access: 0x12_0189 }));
        assert!(parse(&[]).is_empty());
    }

    #[test]
    fn caminhos_do_nucleo() {
        let volumes = [("\\Device\\HarddiskVolume1".to_string(), "C:".to_string())];
        let path = |name: &str| path_of(name, &volumes);
        assert_eq!(path("\\Device\\HarddiskVolume1\\a.txt").as_deref(), Some("C:\\a.txt"));
        assert_eq!(path("\\Device\\HarddiskVolume1").as_deref(), Some("C:\\"));
        assert_eq!(path("\\Device\\HarddiskVolume12\\a.txt"), None);
        assert_eq!(path("\\Device\\LanmanRedirector\\casa\\fotos").as_deref(), Some("\\\\casa\\fotos"));
        assert_eq!(path("\\Device\\LanmanRedirector\\;Z:0\\casa\\fotos").as_deref(), Some("\\\\casa\\fotos"));
        assert_eq!(path("\\Device\\NamedPipe\\x"), None);
        assert_eq!([friendly("\\Registry\\Machine\\Software"), friendly("\\BaseNamedObjects\\x")], ["HKLM\\Software", "\\BaseNamedObjects\\x"]);
    }

    #[test]
    fn o_que_o_acesso_permite() {
        assert_eq!(access_text("File", 0x12_019F), tr("Leitura e gravação"));
        assert_eq!(access_text("Folder", 0x10_0001), tr("Listar"));
        assert_eq!((access_text("File", 0x10_0080), access_text("Event", 0x1F)), (tr("Só consulta"), "0x1F".to_string()));
        assert_eq!([old_access(0x40), old_access(0x42), old_access(0x21)], ["Leitura", "Leitura e gravação", "Gravação"].map(tr));
    }

    #[test]
    fn quem_segura() {
        assert_eq!([holder(&[], 1), holder(&[1], 1), holder(&[1, 2], 1), holder(&[2], 1)], [UNSEEN, MINE, MAYBE, ANOTHER]);
        assert!(!takes_part(0x12_0080) && takes_part(0x12_0089));
        let mut uses = Vec::new();
        assert!(note_use(&mut uses, "C:\\b", 1, true) && note_use(&mut uses, "c:\\B", 2, false) && !note_use(&mut uses, "C:\\b", 1, true) && note_use(&mut uses, "C:\\a", 1, false));
        assert_eq!((uses.len(), &uses[1]), (2, &("C:\\B".to_string(), vec![1, 2], vec![1])));
        let mut cells = vec![Cell::default(); COLUMNS];
        cells[SHARED] = t("a (b).exe (20), c, d.exe (30)");
        assert_eq!(holders(&Row { pid: 10, cells, ..Row::default() }), [10, 20, 30]);
    }

    #[test]
    fn os_textos() {
        let texts = |path: &str, folder: bool| parts(path, folder).map(|cell| cell.text);
        assert_eq!(texts("C:\\pasta\\Nota.TXT", false), ["Nota.TXT", "txt", "C:"]);
        assert_eq!(texts("\\\\servidor\\geral\\a\\b", true), ["b", "", "\\\\servidor\\geral"]);
        assert_eq!((mode_text(0x1020), attributes_text(0x23)), (tr("Some ao ser fechado"), [tr("Somente leitura"), tr("Oculto")].join(", ")));
        assert_eq!(PAGES[FILES].columns.len(), COLUMNS);
    }

    #[test]
    fn o_que_esta_aberto_nesta_maquina() {
        let started = unsafe { GetTickCount() };
        for row in rows().iter().take(12) {
            std::println!("{}", row.cells.iter().map(|cell| cell.text.clone()).collect::<Vec<_>>().join(" | "));
        }
        assert!(unsafe { GetTickCount() }.wrapping_sub(started) < WHOLE + 6_000);
    }
}
