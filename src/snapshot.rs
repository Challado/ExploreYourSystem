//! Imagens do sistema (snapshots): grava em arquivo o estado de um conjunto de
//! pastas e/ou chaves do registro, lista as imagens salvas e compara duas delas
//! (o que foi adicionado / removido / alterado).
//!
//! Formato do arquivo (.snap): texto UTF-8, uma linha por registro, campos
//! separados por TAB.
//!
//! ```text
//! EXPLOREYOURSYSTEM-SNAPSHOT \t 1 \t <F|R|B> \t <unix> \t <arquivos> \t <chaves> \t <valores> \t <nome>
//! R \t <D|K|S> \t <raiz> \t <0|1 = com as subpastas> [\t <excluída>]…    (o que esta imagem cobre)
//! D \t <caminho completo da pasta>
//! F \t <nome> \t <tamanho> \t <última gravação (FILETIME)> \t <atributos> \t <criação> \t <versão>
//!                                                                (arquivo da última pasta "D")
//! K \t <caminho completo da chave>
//! V \t <nome> \t <tipo> \t <tamanho> \t <hash FNV-1a dos dados> [\t <dados em texto>]  (valor da última chave "K")
//! S \t <assunto>                                                 (o que está em funcionamento)
//! I \t <nome> \t <como está>                                     (item do último "S")
//! E \t <total de registros>                                       (fim; sem ela o arquivo está truncado)
//! ```
//!
//! As contagens do cabeçalho têm largura fixa (12 dígitos) e são regravadas no
//! final, então `list` só precisa ler a primeira linha.
//!
//! Os dados só vão com os valores pequenos, e nunca com os que têm nome de senha. O campo é
//! opcional: as imagens de antes dele continuam abrindo, e quem não o conhece o ignora. O mesmo
//! vale para as linhas "R", "S" e "I" e para os três últimos campos de "F": uma imagem sem "R" é
//! das que ainda não olhavam as raízes de `added_folders` e `added_keys`. Na comparação só entra
//! o que as duas imagens cobrem; o resto apareceria como adicionado sem ter sido.
//!
//! Ordem: a varredura já percorre tudo ordenado (em cada pasta/chave: primeiro
//! os arquivos/valores, depois as subpastas/subchaves, por nome), de modo que
//! `compare` é uma única fusão sequencial dos dois arquivos, sem carregá-los.
//!
//! A criação usa várias threads (ver "Gravação"); o arquivo gerado é idêntico
//! ao da varredura sequencial. Do resto do programa, só o que diz de quem é o
//! registro, por onde se lê o `System32` e a versão de um arquivo (`person`,
//! `compat` e `process`); o que está em funcionamento vem de `state`.

mod state;

use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering as Atomico};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS, FILETIME, SYSTEMTIME};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE,
    KEY_WOW64_64KEY, REG_SAM_FLAGS, RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW,
    RegQueryInfoKeyW,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::core::{PCWSTR, PWSTR};

const MAGIC: &str = "EXPLOREYOURSYSTEM-SNAPSHOT";
/// Cabeçalho das imagens gravadas antes da troca de nome do programa.
const OLD_MAGIC: &str = "SYSEXPLORER-SNAPSHOT";
const VERSION: &str = "1";
const EXT: &str = "snap";
/// Profundidade máxima da varredura (protege a pilha contra árvores absurdas).
const MAX_DEPTH: usize = 512;
/// Buffer de dados usado na primeira tentativa de leitura de cada valor.
const SMALL_DATA: usize = 2048;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

// ───────────────────────────── API pública ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scope {
    Files,
    Registry,
    Both,
}

#[derive(Clone, Debug)]
pub struct Info {
    pub path: PathBuf,
    pub name: String,
    /// "dd/mm/aaaa hh:mm:ss", hora local.
    pub created: String,
    pub scope: Scope,
    pub files: u64,
    pub keys: u64,
    pub values: u64,
    /// O tamanho do próprio arquivo da imagem, em bytes.
    pub size: u64,
}

#[derive(Default)]
pub struct Progress {
    /// Itens (pastas, arquivos, chaves e valores) já gravados.
    pub items: AtomicU64,
    /// Ponha em `true` (de outra thread) para interromper a criação.
    pub cancel: AtomicBool,
}

impl Progress {
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Change {
    Added,
    Removed,
    Modified,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Item {
    File,
    Folder,
    Key,
    Value,
    /// Uma porta à escuta.
    Port,
    Account,
    Group,
    /// Um serviço em execução.
    Service,
}

#[derive(Clone, Debug)]
pub struct Difference {
    pub change: Change,
    pub item: Item,
    pub path: String,
    /// Ex.: "12.345 → 13.001 bytes", "dados alterados", "".
    pub detail: String,
}

/// Cria `<dir>\<nome saneado>.snap` com as raízes padrão e devolve o `Info`.
/// Se `progress.cancel` for ligado, apaga o arquivo parcial e devolve
/// `Err("Cancelado")`. Bloqueia até terminar: chame fora da thread da interface.
pub fn create(dir: &Path, name: &str, scope: Scope, progress: &Progress) -> Result<Info, String> {
    create_impl(dir, name, scope, &default_folders(), &default_keys(), progress)
}

/// Igual a `create`, com raízes explícitas: pastas varridas recursivamente e
/// raízes do registro como (hive, subchave), hive em {"HKLM", "HKCU"}.
#[allow(dead_code)]
pub fn create_with(
    dir: &Path,
    name: &str,
    scope: Scope,
    folders: &[PathBuf],
    keys: &[(&str, String)],
    progress: &Progress,
) -> Result<Info, String> {
    let folders: Vec<FolderRoot> = folders
        .iter()
        .map(|p| FolderRoot { path: p.to_string_lossy().into_owned(), recursive: true })
        .collect();
    let keys: Vec<KeyRoot> = keys
        .iter()
        .map(|(h, s)| KeyRoot { hive: h.to_string(), subkey: s.clone(), exclude: Vec::new() })
        .collect();
    create_impl(dir, name, scope, &folders, &keys, progress)
}

/// O que uma imagem guarda; `None` = não é uma imagem.
pub fn scope_of(path: &Path) -> Option<Scope> {
    read_header(path).map(|header| header.scope)
}

/// Imagens encontradas em `dir`, da mais nova para a mais antiga (lê só o
/// cabeçalho de cada arquivo).
pub fn list(dir: &Path) -> Vec<Info> {
    // (criação, última gravação do arquivo) para ordenar; a 2ª só desempata.
    let mut found: Vec<(u64, u64, Info)> = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    for entry in rd.flatten() {
        let path = entry.path();
        let is_snap = path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXT));
        if !is_snap {
            continue;
        }
        if let Some(h) = read_header(&path) {
            let (written, size) = entry.metadata().map(|m| (m.last_write_time(), m.file_size())).unwrap_or_default();
            found.push((h.unix, written, h.into_info(path, size)));
        }
    }
    found.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)).then_with(|| cmp_name(&a.2.name, &b.2.name)));
    found.into_iter().map(|(_, _, i)| i).collect()
}

/// Diferenças de `old` para `new`, no máximo `limit` (0 = sem limite), na
/// ordem da árvore (pasta/chave, seus arquivos/valores, depois os filhos).
/// Fusão sequencial dos dois arquivos: a memória usada é só a do resultado.
/// Se as imagens têm escopos diferentes, compara apenas a parte em comum.
pub fn compare(old: &Path, new: &Path, limit: usize) -> Result<Vec<Difference>, String> {
    let mut a = Reader::open(old)?;
    let mut b = Reader::open(new)?;
    let files = has_files(a.scope) && has_files(b.scope);
    let reg = has_registry(a.scope) && has_registry(b.scope);
    let live = a.live() && b.live();
    if !files && !reg && !live {
        return Err("As imagens não têm conteúdo em comum (uma é de arquivos e a outra do registro)".into());
    }
    a.want = [files, reg, live];
    b.want = [files, reg, live];

    let mut out = Vec::new();
    let mut has_a = a.next()?;
    let mut has_b = b.next()?;
    while (has_a || has_b) && (limit == 0 || out.len() < limit) {
        let ord = match (has_a, has_b) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => a.cmp_key(&b),
        };
        match ord {
            Ordering::Less => {
                if b.covers(a.domain, &a.cont, a.leaf) {
                    out.push(a.difference(Change::Removed, a.describe()));
                }
                has_a = a.next()?;
            }
            Ordering::Greater => {
                if a.covers(b.domain, &b.cont, b.leaf) {
                    out.push(b.difference(Change::Added, b.describe()));
                }
                has_b = b.next()?;
            }
            Ordering::Equal => {
                if let Some(detail) = modified(&a, &b) {
                    out.push(b.difference(Change::Modified, detail));
                }
                has_a = a.next()?;
                has_b = b.next()?;
            }
        }
    }
    Ok(out)
}

/// Apaga uma imagem (só aceita arquivos .snap com cabeçalho válido).
pub fn delete(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err("A imagem não existe mais".into());
    }
    let is_snap = path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXT));
    if !is_snap || read_header(path).is_none() {
        return Err("O arquivo não é uma imagem do sistema válida".into());
    }
    fs::remove_file(path).map_err(|e| format!("Não foi possível excluir a imagem: {e}"))
}

// ───────────────────────────── Raízes padrão ─────────────────────────────

struct FolderRoot {
    path: String,
    /// `false` = só o primeiro nível (arquivos e nomes das subpastas).
    recursive: bool,
}

struct KeyRoot {
    hive: String,
    subkey: String,
    /// Caminhos completos ("HKLM\\SOFTWARE\\Classes") que não são varridos.
    exclude: Vec<String>,
}

fn default_folders() -> Vec<FolderRoot> {
    let env = |n: &str| std::env::var(n).ok().filter(|v| !v.trim().is_empty());
    let mut v = Vec::new();
    let mut add = |path: String, recursive: bool| v.push(FolderRoot { path, recursive });
    // Um programa de 32 bits recebe a pasta dos 32 pelos dois primeiros nomes.
    let programs = env("ProgramW6432").or_else(|| env("ProgramFiles"));
    if let Some(p) = programs.clone() {
        add(p, true);
    }
    if let Some(p) = env("ProgramFiles(x86)").filter(|p| Some(p) != programs.as_ref()) {
        add(p, true);
    }
    if let Some(p) = env("ProgramData") {
        add(format!("{p}\\Microsoft\\Windows\\Start Menu"), true);
    }
    if let Some(p) = crate::person::folder("AppData").map(|p| p.to_string_lossy().into_owned()).or_else(|| env("APPDATA")) {
        add(format!("{p}\\Microsoft\\Windows\\Start Menu"), true);
    }
    if let Some(w) = env("WINDIR").or_else(|| env("SystemRoot")) {
        add(format!("{w}\\System32\\drivers"), true);
        // System32 NÃO é varrida por inteiro: são dezenas de milhares de arquivos
        // em repositórios do próprio Windows (DriverStore, config, winevt, catroot,
        // LogFiles...) que mudam o tempo todo, deixariam a imagem lenta e a
        // comparação cheia de ruído. O primeiro nível já mostra o que interessa
        // (DLL/EXE/SYS que instaladores e malware soltam ali) e "drivers" vai inteira.
        add(format!("{w}\\System32"), false);
    }
    v.extend(added_folders());
    v
}

/// As pastas que as primeiras imagens não olhavam.
fn added_folders() -> Vec<FolderRoot> {
    let mut v = Vec::new();
    if let Some(w) = windows_folder() {
        // As tarefas agendadas são um arquivo cada uma. Do resto, só o primeiro nível, pelo
        // mesmo motivo do System32.
        v.push(FolderRoot { path: format!("{w}\\System32\\Tasks"), recursive: true });
        v.push(FolderRoot { path: format!("{w}\\SysWOW64"), recursive: false });
        v.push(FolderRoot { path: w, recursive: false });
    }
    // Onde se instalam os programas de uma conta só.
    if let Some(p) = crate::person::folder("Local AppData") {
        v.push(FolderRoot { path: format!("{}\\Programs", p.to_string_lossy()), recursive: true });
    }
    v
}

fn windows_folder() -> Option<String> {
    ["WINDIR", "SystemRoot"].iter().find_map(|name| std::env::var(name).ok().filter(|value| !value.trim().is_empty()))
}

fn default_keys() -> Vec<KeyRoot> {
    let root = |hive: &str, subkey: &str, exclude: &[&str]| KeyRoot {
        hive: hive.into(),
        subkey: subkey.into(),
        exclude: exclude.iter().map(|s| s.to_string()).collect(),
    };
    let mut v = vec![
        // "Classes" fica de fora por ser enorme (e WOW6432Node\Classes é só um
        // link para Classes\WOW6432Node). WOW6432Node entra pela visão de 64 bits.
        root("HKLM", "SOFTWARE", &["HKLM\\SOFTWARE\\Classes", "HKLM\\SOFTWARE\\WOW6432Node\\Classes"]),
        root("HKLM", "SYSTEM\\CurrentControlSet\\Services", &[]),
        root("HKLM", "SYSTEM\\CurrentControlSet\\Control\\Session Manager", &[]),
        root("HKCU", "Software", &["HKCU\\Software\\Classes"]),
    ];
    v.extend(added_keys());
    v
}

/// As chaves que as primeiras imagens não olhavam: segurança, impressão, modo de segurança,
/// acesso remoto, variáveis e, de "Classes", só por onde um programa entra nos outros (os
/// verbos e as extensões do Explorador, os protocolos e os componentes COM).
fn added_keys() -> Vec<KeyRoot> {
    const TYPES: [&str; 9] = ["*", "AllFilesystemObjects", "Directory", "Directory\\Background", "DesktopBackground", "Drive", "Folder", "exefile", "lnkfile"];
    const OTHERS: [&str; 6] = ["CLSID", "WOW6432Node\\CLSID", "Protocols\\Filter", "Protocols\\Handler", "batfile\\shell", "cmdfile\\shell"];
    let root = |hive: &str, subkey: String| KeyRoot { hive: hive.into(), subkey, exclude: Vec::new() };
    let mut v: Vec<KeyRoot> = ["Lsa", "Print", "SafeBoot", "Terminal Server"].iter().map(|name| root("HKLM", format!("SYSTEM\\CurrentControlSet\\Control\\{name}"))).collect();
    v.push(root("HKCU", "Environment".to_string()));
    for (hive, classes) in [("HKLM", "SOFTWARE\\Classes"), ("HKCU", "Software\\Classes")] {
        v.extend(TYPES.iter().flat_map(|kind| ["shell", "shellex"].map(|part| root(hive, format!("{classes}\\{kind}\\{part}")))));
        v.extend(OTHERS.iter().map(|name| root(hive, format!("{classes}\\{name}"))));
    }
    v
}

// ───────────────────────────── Ordenação ─────────────────────────────

/// Ordem dos nomes: sem diferenciar maiúsculas ASCII e, no empate, byte a byte.
/// É uma ordem total (nomes que só diferem na caixa continuam distintos), usada
/// tanto na varredura quanto na comparação.
fn cmp_name(a: &str, b: &str) -> Ordering {
    let (x, y) = (a.as_bytes(), b.as_bytes());
    for (p, q) in x.iter().zip(y) {
        let (p, q) = (p.to_ascii_lowercase(), q.to_ascii_lowercase());
        if p != q {
            return p.cmp(&q);
        }
    }
    x.len().cmp(&y.len()).then_with(|| x.cmp(y))
}

/// Ordem dos caminhos: componente a componente (o pai vem antes dos filhos).
fn cmp_path(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (mut x, mut y) = (a.split('\\'), b.split('\\'));
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => {
                let o = cmp_name(p, q);
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// Árvore das raízes pedidas: permite percorrer raízes disjuntas ou aninhadas
/// (System32 só no 1º nível + System32\drivers inteira) numa única passada
/// ordenada, sem repetir nada.
struct Node {
    name: String,
    mark: Option<Mark>,
    kids: Vec<Node>,
}

struct Mark {
    recursive: bool,
    exclude: Vec<String>,
}

impl Node {
    fn new(name: &str) -> Node {
        Node { name: name.to_string(), mark: None, kids: Vec::new() }
    }

    fn insert(&mut self, comps: &[&str], mark: Mark) {
        match comps.split_first() {
            None => match &mut self.mark {
                // Raiz repetida: vale a varredura mais ampla.
                Some(m) => {
                    m.recursive |= mark.recursive;
                    m.exclude.retain(|e| mark.exclude.iter().any(|x| x.eq_ignore_ascii_case(e)));
                }
                None => self.mark = Some(mark),
            },
            Some((first, rest)) => {
                let i = match self.kids.iter().position(|k| same_name(&k.name, first)) {
                    Some(i) => i,
                    None => {
                        self.kids.push(Node::new(first));
                        self.kids.len() - 1
                    }
                };
                self.kids[i].insert(rest, mark);
            }
        }
    }

    fn sort(&mut self) {
        self.kids.sort_by(|a, b| cmp_name(&a.name, &b.name));
        for k in &mut self.kids {
            k.sort();
        }
    }

    fn kid(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find(|k| same_name(&k.name, name))
    }
}

// ───────────────────────────── Gravação ─────────────────────────────
//
// A varredura é dividida entre várias threads sem perder a ordem: cada tarefa
// percorre uma subárvore e produz "pedaços" (bytes já prontos ou a saída de uma
// subtarefa); a thread principal vai gravando os pedaços na ordem, à medida
// que ficam prontos. Uma tarefa só se divide quando há threads sem serviço.
//
// Memória: o que fica pronto adiantado espera em memória até a gravação chegar
// lá. Ao atingir MAX_BUFFERED, as threads deixam o trabalho adiantado e só
// pegam tarefas "próximas" (dentro da subárvore que a gravação está esperando).

enum Stop {
    Cancel,
    Io(io::Error),
}

impl From<io::Error> for Stop {
    fn from(e: io::Error) -> Self {
        Stop::Io(e)
    }
}

/// Tamanho a partir do qual o buffer de uma tarefa vira um pedaço pronto.
const FLUSH: usize = 64 * 1024;
/// Teto de bytes prontos e ainda não gravados: acima disso as threads só
/// pegam tarefas próximas do ponto de gravação (limita a memória).
const MAX_BUFFERED: usize = 32 << 20;

static THREADS: AtomicUsize = AtomicUsize::new(0);

/// Número de threads de varredura: 0 = automático (núcleos - 1, no máximo 8);
/// 1 = sequencial, sem criar threads.
#[allow(dead_code)]
pub fn set_threads(n: usize) {
    THREADS.store(n, Atomico::Relaxed);
}

/// 0 = modo direto (sequencial, gravando direto no arquivo).
fn worker_threads() -> usize {
    let n = match THREADS.load(Atomico::Relaxed) {
        0 => std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).saturating_sub(1).clamp(1, 8),
        n => n.min(32),
    };
    if n <= 1 { 0 } else { n }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

enum Part {
    Bytes(Vec<u8>),
    Sub(Arc<Slot>),
}

/// Saída de uma tarefa: os pedaços vão sendo publicados enquanto ela roda,
/// para a gravação não ter de esperar a tarefa inteira.
#[derive(Default)]
struct Slot {
    state: Mutex<SlotState>,
    ready: Condvar,
}

#[derive(Default)]
struct SlotState {
    parts: VecDeque<Part>,
    done: bool,
}

impl Slot {
    fn push(&self, parts: impl IntoIterator<Item = Part>) {
        lock(&self.state).parts.extend(parts);
        self.ready.notify_all();
    }

    fn finish(&self) {
        lock(&self.state).done = true;
        self.ready.notify_all();
    }

    /// Próximo pedaço sem esperar: `Err` = ainda não há, `Ok(None)` = acabou.
    fn try_next(&self) -> Result<Option<Part>, ()> {
        let mut st = lock(&self.state);
        match st.parts.pop_front() {
            Some(p) => Ok(Some(p)),
            None if st.done => Ok(None),
            None => Err(()),
        }
    }

    /// Próximo pedaço, esperando se for preciso; `None` = a tarefa acabou.
    fn next(&self) -> Option<Part> {
        let mut st = lock(&self.state);
        loop {
            if let Some(p) = st.parts.pop_front() {
                return Some(p);
            }
            if st.done {
                return None;
            }
            st = self.ready.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Arquivo lido: nome, tamanho, última gravação (FILETIME), atributos e criação (FILETIME).
type FileRec = (String, u64, u64, u32, u64);
/// Subpasta a visitar: nome gravado, caminho real e se é junção/link.
type DirSub = (String, PathBuf, bool);
/// Subchave a visitar: nome gravado e, só quando ele não serve para abrir a
/// chave (foi alterado por `clean` ou não era UTF-16 válido), o nome original
/// (UTF-16 com zero final).
type KeySub = (String, Option<Vec<u16>>);

enum Work<'a> {
    DirRoot(&'a Node),
    Dirs { parent: String, subs: Vec<DirSub>, depth: usize },
    KeyRoot(&'a Node),
    Keys { parent: Arc<Key>, path: String, subs: Vec<KeySub>, node: Option<&'a Node>, exclude: &'a [String], depth: usize },
}

struct Job<'a> {
    /// 0 = pastas, 1 = registro.
    domain: u8,
    /// Primeiro caminho que a tarefa grava (a fila atende o mais antigo na ordem
    /// final primeiro, para a gravação não ficar esperando).
    first: String,
    work: Work<'a>,
    slot: Arc<Slot>,
    /// Criada dentro da subárvore que a gravação estava esperando: fica antes,
    /// na ordem final, de tudo o que está adiantado, e pode rodar mesmo com a
    /// memória no teto.
    near: bool,
}

impl Ord for Job<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        // Invertido: o BinaryHeap devolve o "maior", que deve ser o primeiro na ordem.
        other.domain.cmp(&self.domain).then_with(|| cmp_path(&other.first, &self.first))
    }
}

impl PartialOrd for Job<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Job<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Job<'_> {}

/// Estado comum às threads de varredura.
struct Shared<'a> {
    progress: &'a Progress,
    threads: usize,
    queue: Mutex<BinaryHeap<Job<'a>>>,
    wake: Condvar,
    /// Threads paradas em `pop`, sem tarefa que possam pegar.
    idle: AtomicUsize,
    /// Bytes prontos e ainda não gravados.
    buffered: AtomicUsize,
    /// Saída (endereço do `Slot`) pela qual a gravação está parada esperando.
    awaited: AtomicUsize,
    /// Fim do trabalho (ou erro): as threads param o que estão fazendo e saem.
    closed: AtomicBool,
    /// Alguma tarefa foi interrompida: a imagem não está completa.
    aborted: AtomicBool,
    files: AtomicU64,
    keys: AtomicU64,
    values: AtomicU64,
    total: AtomicU64,
}

impl<'a> Shared<'a> {
    fn new(progress: &'a Progress, threads: usize) -> Self {
        Shared {
            progress,
            threads,
            queue: Mutex::new(BinaryHeap::new()),
            wake: Condvar::new(),
            idle: AtomicUsize::new(0),
            buffered: AtomicUsize::new(0),
            awaited: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            aborted: AtomicBool::new(false),
            files: AtomicU64::new(0),
            keys: AtomicU64::new(0),
            values: AtomicU64::new(0),
            total: AtomicU64::new(0),
        }
    }

    /// Há threads sem serviço? (então vale a pena dividir a tarefa atual)
    fn hungry(&self) -> bool {
        self.idle.load(Atomico::Relaxed) > 0
    }

    fn is_awaited(&self, slot: &Arc<Slot>) -> bool {
        self.awaited.load(Atomico::Relaxed) == Arc::as_ptr(slot) as usize
    }

    fn stopping(&self) -> bool {
        self.progress.cancel.load(Atomico::Relaxed) || self.closed.load(Atomico::Relaxed)
    }

    fn push(&self, jobs: Vec<Job<'a>>) {
        let mut q = lock(&self.queue);
        q.extend(jobs);
        drop(q);
        self.wake.notify_all();
    }

    /// Próxima tarefa (bloqueia); `None` quando o trabalho foi encerrado.
    fn pop(&self) -> Option<Job<'a>> {
        let mut q = lock(&self.queue);
        loop {
            if self.closed.load(Atomico::Relaxed) {
                return None;
            }
            let full = self.buffered.load(Atomico::Relaxed) >= MAX_BUFFERED;
            let take = match q.peek() {
                None => false,
                // Memória no teto: só serve tarefa próxima ou a que destrava a
                // gravação (ambas, se estão na fila, vêm antes das adiantadas).
                Some(job) => !full || job.near || self.is_awaited(&job.slot),
            };
            if take {
                return q.pop();
            }
            self.idle.fetch_add(1, Atomico::Relaxed);
            q = self.wake.wait(q).unwrap_or_else(|e| e.into_inner());
            self.idle.fetch_sub(1, Atomico::Relaxed);
        }
    }

    /// Acorda as threads paradas em `pop` para reavaliarem a situação.
    fn nudge(&self) {
        drop(lock(&self.queue));
        self.wake.notify_all();
    }

    fn close(&self) {
        let q = lock(&self.queue);
        self.closed.store(true, Atomico::Relaxed);
        drop(q);
        self.wake.notify_all();
    }
}

/// Uma thread de varredura (ou a própria thread chamadora, no modo direto).
struct Worker<'a, 's> {
    sh: &'s Shared<'a>,
    /// Modo direto: grava no arquivo em vez de acumular pedaços.
    direct: Option<&'s mut BufWriter<File>>,
    cur: Vec<u8>,
    /// Saída da tarefa em andamento (modo paralelo).
    slot: Option<Arc<Slot>>,
    /// A tarefa em andamento é "próxima" (ver `Job::near`).
    near: bool,
    bufs: RegBufs,
    files: u64,
    keys: u64,
    values: u64,
    total: u64,
}

impl<'a, 's> Worker<'a, 's> {
    fn new(sh: &'s Shared<'a>, direct: Option<&'s mut BufWriter<File>>) -> Self {
        Worker {
            sh,
            direct,
            cur: Vec::new(),
            slot: None,
            near: false,
            // Nome de valor: até 16.383 caracteres; os dados crescem conforme preciso.
            bufs: RegBufs { name: vec![0u16; 16384], data: vec![0u8; SMALL_DATA], wide: Vec::new() },
            files: 0,
            keys: 0,
            values: 0,
            total: 0,
        }
    }

    fn tick(&mut self) -> Result<(), Stop> {
        self.total += 1;
        self.sh.progress.items.fetch_add(1, Atomico::Relaxed);
        if self.sh.stopping() {
            return Err(Stop::Cancel);
        }
        if self.cur.len() >= FLUSH {
            self.flush()?;
        }
        Ok(())
    }

    /// Entrega o que está no buffer (ao arquivo ou à saída da tarefa).
    fn flush(&mut self) -> Result<(), Stop> {
        if self.cur.is_empty() {
            return Ok(());
        }
        if let Some(w) = &mut self.direct {
            w.write_all(&self.cur)?;
            self.cur.clear();
        } else if let Some(slot) = &self.slot {
            // Pedaços do tamanho exato: o que espera em memória não desperdiça espaço.
            let bytes = if self.cur.len() < FLUSH / 2 {
                let copy = self.cur.clone();
                self.cur.clear();
                copy
            } else {
                std::mem::replace(&mut self.cur, Vec::with_capacity(FLUSH + 1024))
            };
            self.sh.buffered.fetch_add(bytes.len(), Atomico::Relaxed);
            slot.push([Part::Bytes(bytes)]);
        } else {
            self.cur.clear();
        }
        Ok(())
    }

    fn line(&mut self, kind: &[u8], path: &str) {
        self.cur.extend_from_slice(kind);
        self.cur.extend_from_slice(path.as_bytes());
        self.cur.push(b'\n');
    }

    fn dir(&mut self, path: &str) -> Result<(), Stop> {
        self.tick()?;
        self.line(b"D\t", path);
        Ok(())
    }

    fn file(&mut self, (name, size, mtime, attributes, created): &FileRec, version: &str) -> Result<(), Stop> {
        self.tick()?;
        self.files += 1;
        let _ = writeln!(self.cur, "F\t{name}\t{size}\t{mtime}\t{attributes:x}\t{created}\t{}", clean(version)); // em memória: não falha
        Ok(())
    }

    fn key(&mut self, path: &str) -> Result<(), Stop> {
        self.tick()?;
        self.keys += 1;
        self.line(b"K\t", path);
        Ok(())
    }

    fn value(&mut self, (name, ty, len, hash, data): &ValueRec) -> Result<(), Stop> {
        self.tick()?;
        self.values += 1;
        let _ = writeln!(self.cur, "V\t{}\t{ty}\t{len}\t{hash:016x}{}", escape(name), data.as_ref().map_or(String::new(), |data| format!("\t{}", escape(data))));
        Ok(())
    }

    /// Vale dividir o resto do trabalho agora? (só no modo paralelo)
    fn should_split(&mut self) -> bool {
        if self.sh.threads == 0 {
            return false;
        }
        self.check_near();
        self.sh.hungry()
    }

    /// Se a gravação está parada esperando esta tarefa, ela (e tudo o que ela
    /// dividir daqui em diante) passa a ser "próxima".
    fn check_near(&mut self) {
        if !self.near && self.slot.as_ref().is_some_and(|s| self.sh.is_awaited(s)) {
            self.near = true;
        }
    }

    /// Passa o resto do trabalho para outras threads: a saída delas entra, em
    /// ordem, no ponto atual da saída desta tarefa.
    fn split(&mut self, mut jobs: Vec<Job<'a>>) {
        let _ = self.flush(); // só há divisão no modo paralelo, onde flush não falha
        self.check_near();
        for job in &mut jobs {
            job.near = self.near;
        }
        if let Some(slot) = &self.slot {
            slot.push(jobs.iter().map(|j| Part::Sub(j.slot.clone())));
        }
        self.sh.push(jobs);
    }

    /// Soma as contagens locais nas globais.
    fn settle(&mut self) {
        self.sh.files.fetch_add(std::mem::take(&mut self.files), Atomico::Relaxed);
        self.sh.keys.fetch_add(std::mem::take(&mut self.keys), Atomico::Relaxed);
        self.sh.values.fetch_add(std::mem::take(&mut self.values), Atomico::Relaxed);
        self.sh.total.fetch_add(std::mem::take(&mut self.total), Atomico::Relaxed);
    }

    fn run(&mut self, job: Job<'a>) {
        let Job { first, work, slot, near, .. } = job;
        self.near = near || self.sh.is_awaited(&slot);
        self.slot = Some(slot);
        let res = if self.sh.stopping() {
            Err(Stop::Cancel)
        } else {
            match work {
                Work::DirRoot(node) => visit_dir_node(self, node, &first, false),
                Work::Dirs { parent, subs, depth } => process_dirs(self, &parent, subs, true, None, depth),
                Work::KeyRoot(node) => visit_key_node(self, node, &first),
                Work::Keys { parent, path, subs, node, exclude, depth } => {
                    process_keys(self, &parent, &path, subs, node, exclude, depth)
                }
            }
        };
        if res.is_err() {
            self.sh.aborted.store(true, Atomico::Relaxed);
        }
        let _ = self.flush();
        self.settle();
        // Sempre encerra a saída: a gravação pode estar esperando por isto.
        if let Some(slot) = self.slot.take() {
            slot.finish();
        }
    }
}

fn header_line(scope: Scope, unix: u64, files: u64, keys: u64, values: u64, name: &str) -> String {
    let s = match scope {
        Scope::Files => "F",
        Scope::Registry => "R",
        Scope::Both => "B",
    };
    format!("{MAGIC}\t{VERSION}\t{s}\t{unix}\t{files:012}\t{keys:012}\t{values:012}\t{}\n", escape(name))
}

fn has_files(s: Scope) -> bool {
    s != Scope::Registry
}

fn has_registry(s: Scope) -> bool {
    s != Scope::Files
}

fn create_impl(
    dir: &Path,
    name: &str,
    scope: Scope,
    folders: &[FolderRoot],
    keys: &[KeyRoot],
    progress: &Progress,
) -> Result<Info, String> {
    if has_registry(scope) {
        for k in keys {
            if hive_handle(&k.hive, "").is_none() {
                return Err(format!("Raiz do registro inválida: {} (use HKLM ou HKCU)", k.hive));
            }
        }
    }
    fs::create_dir_all(dir).map_err(|e| format!("Não foi possível criar a pasta das imagens: {e}"))?;

    let shown = match name.trim() {
        "" => "Imagem",
        n => n,
    };
    let (path, tmp) = unique_path(dir, &sanitize(shown));
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);

    // Grava num arquivo temporário e só renomeia no fim: `list` nunca vê uma
    // imagem pela metade.
    match write_snapshot(&tmp, shown, scope, unix, folders, keys, progress) {
        Ok((files, keys, values)) => {
            if let Err(e) = fs::rename(&tmp, &path) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("Não foi possível gravar a imagem: {e}"));
            }
            let size = fs::metadata(&path).map_or(0, |data| data.file_size());
            Ok(Info { size, path, name: shown.to_string(), created: format_local(unix), scope, files, keys, values })
        }
        Err(stop) => {
            let _ = fs::remove_file(&tmp);
            Err(match stop {
                Stop::Cancel => "Cancelado".to_string(),
                Stop::Io(e) => format!("Não foi possível gravar a imagem: {e}"),
            })
        }
    }
}

/// Raízes marcadas da árvore, na ordem final, com o caminho de cada uma.
fn collect_roots<'a>(node: &'a Node, path: &str, domain: u8, out: &mut Vec<(u8, &'a Node, String)>) {
    if node.mark.is_some() {
        out.push((domain, node, path.to_string()));
    } else {
        for k in &node.kids {
            collect_roots(k, &format!("{path}\\{}", k.name), domain, out);
        }
    }
}

fn write_snapshot(
    tmp: &Path,
    name: &str,
    scope: Scope,
    unix: u64,
    folders: &[FolderRoot],
    keys: &[KeyRoot],
    progress: &Progress,
) -> Result<(u64, u64, u64), Stop> {
    let file = File::create(tmp)?;
    let mut w = BufWriter::with_capacity(1 << 20, file);
    // Cabeçalho provisório, com as contagens zeradas (mesmo tamanho do final).
    w.write_all(header_line(scope, unix, 0, 0, 0, name).as_bytes())?;

    // Primeiro o que está em funcionamento agora: a varredura pode levar minutos.
    let live = state::read();
    for f in folders.iter().filter(|_| has_files(scope)) {
        writeln!(w, "R\tD\t{}\t{}", clean(f.path.trim_end_matches('\\')), f.recursive as u8)?;
    }
    for k in keys.iter().filter(|_| has_registry(scope)) {
        writeln!(w, "R\tK\t{}\\{}\t1{}", k.hive, clean(k.subkey.trim_matches('\\')), k.exclude.iter().map(|path| format!("\t{path}")).collect::<String>())?;
    }
    for (subject, _) in &live {
        writeln!(w, "R\tS\t{subject}\t1")?;
    }

    let mut dir_tree = Node::new("");
    if has_files(scope) {
        for f in folders {
            let p = clean(f.path.replace('/', "\\").trim_end_matches('\\'));
            if p.is_empty() {
                continue;
            }
            let comps: Vec<&str> = p.split('\\').collect();
            dir_tree.insert(&comps, Mark { recursive: f.recursive, exclude: Vec::new() });
        }
        dir_tree.sort();
    }
    let mut key_tree = Node::new("");
    if has_registry(scope) {
        for k in keys {
            let sub = clean(k.subkey.replace('/', "\\").trim_matches('\\'));
            let mut comps: Vec<&str> = vec![k.hive.as_str()];
            comps.extend(sub.split('\\').filter(|c| !c.is_empty()));
            key_tree.insert(&comps, Mark { recursive: true, exclude: k.exclude.clone() });
        }
        key_tree.sort();
    }
    let mut roots: Vec<(u8, &Node, String)> = Vec::new();
    for k in &dir_tree.kids {
        collect_roots(k, &k.name, 0, &mut roots);
    }
    for k in &key_tree.kids {
        collect_roots(k, &k.name, 1, &mut roots);
    }

    let sh = Shared::new(progress, worker_threads());
    if sh.threads == 0 {
        // Modo direto: tudo nesta thread, gravando conforme anda.
        let mut worker = Worker::new(&sh, Some(&mut w));
        for (domain, node, path) in &roots {
            if *domain == 0 {
                visit_dir_node(&mut worker, node, path, false)?;
            } else {
                visit_key_node(&mut worker, node, path)?;
            }
        }
        worker.flush()?;
        worker.settle();
    } else {
        write_parallel(&sh, roots, &mut w)?;
    }

    for (subject, items) in &live {
        writeln!(w, "S\t{subject}")?;
        for (name, how) in items {
            writeln!(w, "I\t{}\t{}", escape(name), escape(how))?;
        }
    }
    writeln!(w, "E\t{}", sh.total.load(Atomico::Relaxed))?;
    let counts =
        (sh.files.load(Atomico::Relaxed), sh.keys.load(Atomico::Relaxed), sh.values.load(Atomico::Relaxed));
    let mut file = w.into_inner().map_err(|e| Stop::Io(e.into_error()))?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(header_line(scope, unix, counts.0, counts.1, counts.2, name).as_bytes())?;
    file.flush()?;
    Ok(counts)
}

fn write_parallel<'a>(
    sh: &Shared<'a>,
    roots: Vec<(u8, &'a Node, String)>,
    w: &mut BufWriter<File>,
) -> Result<(), Stop> {
    // Uma tarefa por raiz; a saída final é a das raízes, em ordem.
    let top = Arc::new(Slot::default());
    let mut jobs = Vec::with_capacity(roots.len());
    for (domain, node, path) in roots {
        let work = if domain == 0 { Work::DirRoot(node) } else { Work::KeyRoot(node) };
        jobs.push(Job { domain, first: path, work, slot: Arc::new(Slot::default()), near: false });
    }
    top.push(jobs.iter().map(|j| Part::Sub(j.slot.clone())));
    top.finish();
    sh.push(jobs);

    std::thread::scope(|scope| {
        let mut spawned = 0;
        let mut spawn_error = None;
        for _ in 0..sh.threads {
            let r = std::thread::Builder::new().name("snapshot".into()).spawn_scoped(scope, || {
                let mut worker = Worker::new(sh, None);
                while let Some(job) = sh.pop() {
                    worker.run(job);
                }
            });
            match r {
                Ok(_) => spawned += 1,
                Err(e) => spawn_error = Some(e),
            }
        }
        let res = match spawn_error {
            Some(e) if spawned == 0 => Err(Stop::Io(e)),
            _ => write_parts(sh, top, w),
        };
        sh.close();
        res
    })
}

/// Grava os pedaços na ordem, esperando os que ainda não ficaram prontos.
fn write_parts(sh: &Shared, top: Arc<Slot>, w: &mut BufWriter<File>) -> Result<(), Stop> {
    let mut stack = vec![top];
    while let Some(slot) = stack.last() {
        let part = match slot.try_next() {
            Ok(part) => part,
            Err(()) => {
                // Avisa por qual saída a gravação está esperando (ver `pop`).
                sh.awaited.store(Arc::as_ptr(slot) as usize, Atomico::Relaxed);
                sh.nudge();
                let part = slot.next();
                sh.awaited.store(0, Atomico::Relaxed);
                part
            }
        };
        if sh.aborted.load(Atomico::Relaxed) || sh.progress.cancel.load(Atomico::Relaxed) {
            return Err(Stop::Cancel);
        }
        match part {
            None => {
                stack.pop();
            }
            Some(Part::Sub(sub)) => stack.push(sub),
            Some(Part::Bytes(bytes)) => {
                w.write_all(&bytes)?;
                let before = sh.buffered.fetch_sub(bytes.len(), Atomico::Relaxed);
                if before >= MAX_BUFFERED && before - bytes.len() < MAX_BUFFERED {
                    sh.nudge(); // saiu do teto: as threads voltam a pegar tarefas
                }
            }
        }
    }
    Ok(())
}

/// Divide `rest` em até 2×threads grupos de irmãos consecutivos.
fn group_size(sh: &Shared, len: usize) -> usize {
    len.div_ceil(sh.threads.max(1) * 2).max(1)
}

// ───────────────────────────── Pastas ─────────────────────────────

/// Caminho para a API: "C:" precisa virar "C:\", e o `System32` ser o de verdade.
fn os_path(path: &str) -> PathBuf {
    if path.ends_with(':') {
        return PathBuf::from(format!("{path}\\"));
    }
    match crate::compat::native(&format!("{path}\\")) {
        std::borrow::Cow::Owned(real) if crate::compat::foreign() => PathBuf::from(real.trim_end_matches('\\')),
        _ => PathBuf::from(path),
    }
}

fn visit_dir_node<'a>(w: &mut Worker<'a, '_>, node: &'a Node, path: &str, emitted: bool) -> Result<(), Stop> {
    match &node.mark {
        Some(m) => {
            let os = os_path(path);
            if emitted || fs::metadata(&os).is_ok_and(|md| md.is_dir()) {
                walk_dir(w, path, &os, m.recursive, !emitted, Some(node), 0)?;
            }
        }
        None => {
            for k in &node.kids {
                visit_dir_node(w, k, &format!("{path}\\{}", k.name), false)?;
            }
        }
    }
    Ok(())
}

/// Arquivos (nome, tamanho, última gravação) e subpastas de uma pasta, em ordem.
/// Fica fora da função recursiva para não pesar na pilha.
#[inline(never)]
fn list_dir(os: &Path) -> Option<(Vec<FileRec>, Vec<DirSub>)> {
    let rd = fs::read_dir(os).ok()?;
    let mut files: Vec<FileRec> = Vec::new();
    let mut dirs: Vec<DirSub> = Vec::new();
    for entry in rd {
        let Ok(entry) = entry else { continue };
        // No Windows estes metadados já vêm da própria listagem (sem outra chamada).
        let Ok(md) = entry.metadata() else { continue };
        let attr = md.file_attributes();
        let os_name = entry.file_name();
        let name = clean(&os_name.to_string_lossy());
        if attr & FILE_ATTRIBUTE_DIRECTORY != 0 {
            dirs.push((name, os.join(&os_name), attr & FILE_ATTRIBUTE_REPARSE_POINT != 0));
        } else {
            files.push((name, md.file_size(), md.last_write_time(), attr, md.creation_time()));
        }
    }
    files.sort_unstable_by(|a, b| cmp_name(&a.0, &b.0));
    files.dedup_by(|a, b| a.0 == b.0);
    dirs.sort_unstable_by(|a, b| cmp_name(&a.0, &b.0));
    dirs.dedup_by(|a, b| a.0 == b.0);
    Some((files, dirs))
}

/// Nas pastas do Windows guarda-se a versão de cada programa: são poucos milhares, e é onde um
/// trocado por outro mais importa. Nas dos programas, abrir cada um levaria minutos num HD.
fn keeps_versions(path: &str) -> bool {
    windows_folder().is_some_and(|w| path.get(..w.len()).is_some_and(|start| start.eq_ignore_ascii_case(&w)))
}

fn versions(os: &Path, files: &[FileRec]) -> Vec<String> {
    let has = |name: &str| name.rsplit_once('.').is_some_and(|(_, end)| ["exe", "dll", "sys", "ocx", "cpl", "scr", "drv"].iter().any(|one| end.eq_ignore_ascii_case(one)));
    // Vazio para os que não têm: a leitura deles volta na hora.
    let paths: Vec<String> = files.iter().map(|file| if has(&file.0) { os.join(&file.0).to_string_lossy().into_owned() } else { String::new() }).collect();
    crate::process::file_infos(&paths.iter().map(String::as_str).collect::<Vec<_>>()).into_iter().map(|info| info.version).collect()
}

/// Grava a pasta: ela mesma (se `emit_self`), os arquivos em ordem e depois as
/// subpastas em ordem. Pastas ilegíveis são puladas em silêncio.
fn walk_dir<'a>(
    w: &mut Worker<'a, '_>,
    path: &str,
    os: &Path,
    recursive: bool,
    emit_self: bool,
    node: Option<&'a Node>,
    depth: usize,
) -> Result<(), Stop> {
    if emit_self {
        w.dir(path)?;
    }
    let Some((files, dirs)) = list_dir(os) else { return Ok(()) };
    let versions = if keeps_versions(path) { versions(os, &files) } else { Vec::new() };
    for (index, file) in files.iter().enumerate() {
        w.file(file, versions.get(index).map_or("", |version| version.as_str()))?;
    }
    drop(files);
    process_dirs(w, path, dirs, recursive, node, depth)
}

/// Visita as subpastas `dirs` de `path` (que está na profundidade `depth`).
fn process_dirs<'a>(
    w: &mut Worker<'a, '_>,
    path: &str,
    mut dirs: Vec<DirSub>,
    recursive: bool,
    node: Option<&'a Node>,
    depth: usize,
) -> Result<(), Stop> {
    let mut i = 0;
    while i < dirs.len() {
        if recursive && dirs.len() - i >= 2 && w.should_split() {
            // Há threads paradas: entrega o que falta a elas.
            let mut rest = dirs.split_off(i).into_iter();
            let per = group_size(w.sh, rest.len());
            let mut jobs = Vec::new();
            loop {
                let subs: Vec<DirSub> = rest.by_ref().take(per).collect();
                let Some(head) = subs.first() else { break };
                let first = format!("{path}\\{}", head.0);
                let work = Work::Dirs { parent: path.to_string(), subs, depth };
                jobs.push(Job { domain: 0, first, work, slot: Arc::new(Slot::default()), near: false });
            }
            w.split(jobs);
            return Ok(());
        }
        let (name, child_os, reparse) = &dirs[i];
        i += 1;
        let child = format!("{path}\\{name}");
        w.dir(&child)?;
        if recursive {
            // Junções e links simbólicos são registrados mas não seguidos.
            if !*reparse && depth < MAX_DEPTH {
                walk_dir(w, &child, child_os, true, false, None, depth + 1)?;
            }
        } else if let Some(k) = node.and_then(|n| n.kid(name)) {
            // Subpasta que também é (ou contém) uma raiz pedida.
            visit_dir_node(w, k, &child, true)?;
        }
    }
    Ok(())
}

// ───────────────────────────── Registro ─────────────────────────────

/// Handle de chave aberta, fechado ao sair de escopo.
struct Key(HKEY);

// SAFETY: handles do registro são objetos do kernel, utilizáveis de qualquer thread.
unsafe impl Send for Key {}
unsafe impl Sync for Key {}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: handle obtido de RegOpenKeyExW e ainda não fechado.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

struct RegBufs {
    name: Vec<u16>,
    data: Vec<u8>,
    /// Nome da subchave a abrir, em UTF-16.
    wide: Vec<u16>,
}

/// A raiz e o caminho nela. "HKCU" é o de quem usa o computador, não o da conta elevada.
fn hive_handle(hive: &str, sub: &str) -> Option<(HKEY, String)> {
    if hive.eq_ignore_ascii_case("HKLM") {
        Some((HKEY_LOCAL_MACHINE, sub.to_string()))
    } else if hive.eq_ignore_ascii_case("HKCU") {
        Some(crate::person::hive(sub))
    } else {
        None
    }
}

/// Abre só para leitura, sempre na visão de 64 bits.
fn open_key(parent: HKEY, sub: &[u16]) -> Option<Key> {
    let sam: REG_SAM_FLAGS = KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS | KEY_WOW64_64KEY;
    let mut h = HKEY::default();
    // SAFETY: `sub` termina em zero e `h` é um ponteiro de saída válido.
    let r = unsafe { RegOpenKeyExW(parent, PCWSTR(sub.as_ptr()), None, sam, &mut h) };
    (r == ERROR_SUCCESS).then(|| Key(h))
}

fn open_path(path: &str) -> Option<Key> {
    let (hive, sub) = path.split_once('\\').unwrap_or((path, ""));
    let (root, sub) = hive_handle(hive, sub)?;
    let wide: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
    open_key(root, &wide)
}

fn visit_key_node<'a>(w: &mut Worker<'a, '_>, node: &'a Node, path: &str) -> Result<(), Stop> {
    match &node.mark {
        Some(m) => {
            if let Some(key) = open_path(path) {
                walk_key(w, &Arc::new(key), path, Some(node), &m.exclude, 0)?;
            }
        }
        None => {
            for k in &node.kids {
                visit_key_node(w, k, &format!("{path}\\{}", k.name))?;
            }
        }
    }
    Ok(())
}

/// Valor lido: nome, tipo, tamanho, hash dos dados e os dados em texto, se couberem.
type ValueRec = (String, u32, u32, u64, Option<String>);

/// Até este tamanho os dados vão para a imagem, para a comparação dizer de quanto para quanto.
const KEPT_DATA: usize = 64;

/// Senhas e chaves de acesso nunca vão para um arquivo: o nome já as denuncia.
fn secret(name: &str) -> bool {
    let name = name.to_lowercase();
    ["pass", "pwd", "senha", "secret", "token", "credential", "apikey", "api_key", "access_key", "accesskey", "privatekey", "cookie", "auth", "serial", "productkey", "license"].iter().any(|word| name.contains(word))
}

/// Os dados de um valor em texto; `None` = grandes demais ou secretos.
fn shown_data(name: &str, ty: u32, data: &[u8]) -> Option<String> {
    if data.len() > KEPT_DATA || secret(name) {
        return None;
    }
    let units = || data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
    let number = |bytes: &[u8]| bytes.iter().rev().fold(0u64, |total, &byte| total << 8 | u64::from(byte));
    Some(match (ty, data.len()) {
        (1 | 2 | 6, _) => String::from_utf16_lossy(&units().take_while(|&c| c != 0).collect::<Vec<_>>()),
        (7, _) => String::from_utf16_lossy(&units().collect::<Vec<_>>()).split('\0').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("; "),
        (4, 4) | (11, 8) => match number(data) {
            small @ 0..=9 => small.to_string(),
            large => format!("{large} (0x{large:X})"),
        },
        (5, 4) => data.iter().fold(0u32, |total, &byte| total << 8 | u32::from(byte)).to_string(),
        _ => data.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(" "),
    })
}

/// Lê os valores e os nomes das subchaves de uma chave aberta, já em ordem.
/// Fica fora da função recursiva para não pesar na pilha.
#[inline(never)]
fn read_key(key: &Key, bufs: &mut RegBufs, cancel: &AtomicBool) -> (Vec<ValueRec>, Vec<KeySub>) {
    // Quantidades e tamanhos máximos: os buffers são passados à API com o
    // tamanho justo (com tamanhos enormes cada chamada fica várias vezes mais
    // lenta) e as listas são lidas sem a chamada extra de "acabou".
    let (mut n_subs, mut n_values, mut max_name, mut max_data) = (0u32, 0u32, 0u32, 0u32);
    // SAFETY: todos os ponteiros de saída apontam para variáveis locais.
    let info = unsafe {
        RegQueryInfoKeyW(
            key.0,
            None,
            None,
            None,
            Some(&mut n_subs),
            None,
            None,
            Some(&mut n_values),
            Some(&mut max_name),
            Some(&mut max_data),
            None,
            None,
        )
    };
    if info != ERROR_SUCCESS {
        // Sem a consulta: lê até a API dizer que acabou.
        (n_subs, n_values, max_name, max_data) = (u32::MAX, u32::MAX, u32::MAX, SMALL_DATA as u32);
    }

    let mut values: Vec<ValueRec> = Vec::with_capacity((n_values as usize).min(4096));
    let mut name_cap = max_name.saturating_add(2).min(bufs.name.len() as u32);
    // Os dados são lidos com um buffer pequeno; só os valores grandes (raros)
    // repetem a chamada com o tamanho exato.
    let small = (max_data.saturating_add(2) as usize).min(SMALL_DATA);
    let mut data_cap = small;
    let mut index = 0u32;
    while index < n_values {
        if bufs.data.len() < data_cap {
            bufs.data.resize(data_cap, 0);
        }
        let mut name_len = name_cap;
        let mut data_len = data_cap as u32;
        let mut ty = 0u32;
        // SAFETY: os buffers têm pelo menos os tamanhos informados em name_len/data_len.
        let r = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(bufs.name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut ty),
                Some(bufs.data.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if r == ERROR_MORE_DATA {
            // Não coube: aumenta o que faltou e repete o mesmo índice.
            let full = bufs.name.len() as u32;
            if data_len as usize > data_cap {
                data_cap = data_len as usize + 2;
            } else if name_cap < full {
                name_cap = full;
            } else {
                index += 1;
                data_cap = small;
            }
            continue;
        }
        if r != ERROR_SUCCESS {
            break; // ERROR_NO_MORE_ITEMS (ou a chave sumiu no meio)
        }
        let name = String::from_utf16_lossy(&bufs.name[..(name_len as usize).min(bufs.name.len())]);
        let data = &bufs.data[..(data_len as usize).min(bufs.data.len())];
        let shown = shown_data(&name, ty, data);
        values.push((name, ty, data_len, fnv1a(data), shown));
        index += 1;
        data_cap = small;
        if cancel.load(Atomico::Relaxed) {
            break;
        }
    }
    values.sort_unstable_by(|a, b| cmp_name(&a.0, &b.0));
    values.dedup_by(|a, b| a.0 == b.0);

    // Subchaves: nome para gravar/ordenar + nome original (UTF-16) para abrir.
    // O nome de uma chave tem no máximo 255 caracteres.
    let mut subs: Vec<KeySub> = Vec::with_capacity((n_subs as usize).min(4096));
    let mut index = 0u32;
    while index < n_subs {
        let mut name_len = 260u32;
        // SAFETY: o buffer tem bem mais que os 260 caracteres informados.
        let r = unsafe {
            RegEnumKeyExW(key.0, index, Some(PWSTR(bufs.name.as_mut_ptr())), &mut name_len, None, None, None, None)
        };
        index += 1;
        if r == ERROR_MORE_DATA {
            continue;
        }
        if r != ERROR_SUCCESS {
            break;
        }
        let raw = &bufs.name[..(name_len as usize).min(bufs.name.len())];
        match String::from_utf16(raw) {
            Ok(name) if !name.contains(['\t', '\n', '\r']) => subs.push((name, None)),
            _ => {
                let mut wide = Vec::with_capacity(raw.len() + 1);
                wide.extend_from_slice(raw);
                wide.push(0);
                subs.push((clean(&String::from_utf16_lossy(raw)), Some(wide)));
            }
        }
    }
    subs.sort_unstable_by(|a, b| cmp_name(&a.0, &b.0));
    subs.dedup_by(|a, b| a.0 == b.0);
    (values, subs)
}

/// Grava a chave, seus valores em ordem e depois as subchaves em ordem.
/// Chaves que não abrem são puladas.
fn walk_key<'a>(
    w: &mut Worker<'a, '_>,
    key: &Arc<Key>,
    path: &str,
    node: Option<&'a Node>,
    exclude: &'a [String],
    depth: usize,
) -> Result<(), Stop> {
    w.key(path)?;
    let (values, subs) = read_key(key, &mut w.bufs, &w.sh.progress.cancel);
    for value in &values {
        w.value(value)?;
    }
    drop(values);
    process_keys(w, key, path, subs, node, exclude, depth)
}

/// Visita as subchaves `subs` da chave `path` (que está na profundidade `depth`).
fn process_keys<'a>(
    w: &mut Worker<'a, '_>,
    key: &Arc<Key>,
    path: &str,
    mut subs: Vec<KeySub>,
    node: Option<&'a Node>,
    exclude: &'a [String],
    depth: usize,
) -> Result<(), Stop> {
    let mut i = 0;
    while i < subs.len() {
        if subs.len() - i >= 2 && w.should_split() {
            // Há threads paradas: entrega o que falta a elas.
            let mut rest = subs.split_off(i).into_iter();
            let per = group_size(w.sh, rest.len());
            let mut jobs = Vec::new();
            loop {
                let group: Vec<KeySub> = rest.by_ref().take(per).collect();
                let Some(head) = group.first() else { break };
                let first = format!("{path}\\{}", head.0);
                let work =
                    Work::Keys { parent: key.clone(), path: path.to_string(), subs: group, node, exclude, depth };
                jobs.push(Job { domain: 1, first, work, slot: Arc::new(Slot::default()), near: false });
            }
            w.split(jobs);
            return Ok(());
        }
        let (name, original) = &subs[i];
        i += 1;
        let child = format!("{path}\\{name}");
        let kid = node.and_then(|n| n.kid(name));
        if !exclude.is_empty() && exclude.iter().any(|e| e.eq_ignore_ascii_case(&child)) {
            // Subárvore excluída; só entra se houver outra raiz pedida lá dentro.
            if let Some(k) = kid {
                visit_key_node(w, k, &child)?;
            }
            continue;
        }
        if depth >= MAX_DEPTH {
            continue;
        }
        let opened = match original {
            Some(wide) => open_key(key.0, wide),
            None => {
                w.bufs.wide.clear();
                w.bufs.wide.extend(name.encode_utf16());
                w.bufs.wide.push(0);
                open_key(key.0, &w.bufs.wide)
            }
        };
        if let Some(sub) = opened {
            walk_key(w, &Arc::new(sub), &child, kid, exclude, depth + 1)?;
        }
    }
    Ok(())
}

fn fnv1a(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// ───────────────────────────── Texto ─────────────────────────────

/// Nomes de pasta/arquivo/chave não passam por escape (a "\" é o separador);
/// TAB e quebras de linha, raríssimos, viram símbolos visíveis.
fn clean(s: &str) -> String {
    if !s.contains(['\t', '\n', '\r']) {
        return s.to_string();
    }
    s.chars()
        .map(|c| match c {
            '\t' => '\u{2409}',
            '\n' => '\u{240A}',
            '\r' => '\u{240D}',
            c => c,
        })
        .collect()
}

/// Escape dos nomes de valor (podem conter qualquer coisa): \\ \t \n \r.
fn escape(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains(['\\', '\t', '\n', '\r']) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    std::borrow::Cow::Owned(o)
}

fn unescape_into(s: &str, out: &mut String) {
    out.clear();
    if !s.contains('\\') {
        out.push_str(s);
        return;
    }
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
}

/// Nome do arquivo: mantém letras, dígitos, espaço, "-" e "_"; o resto vira "_".
fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' })
        .take(100)
        .collect();
    let s = s.trim();
    if s.is_empty() {
        return "Imagem".to_string();
    }
    // Nomes de dispositivo (CON, NUL, COM1...) não servem como nome de arquivo.
    let up = s.to_ascii_uppercase();
    let numbered = |p: &str| up.len() == 4 && up.starts_with(p) && up.as_bytes()[3].is_ascii_digit();
    if matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        return format!("_{s}");
    }
    s.to_string()
}

/// Primeiro nome livre: "x.snap", "x (2).snap", "x (3).snap"... (+ o temporário).
fn unique_path(dir: &Path, stem: &str) -> (PathBuf, PathBuf) {
    let mut n = 1u32;
    loop {
        let base = if n == 1 { stem.to_string() } else { format!("{stem} ({n})") };
        let path = dir.join(format!("{base}.{EXT}"));
        let tmp = dir.join(format!("{base}.{EXT}.tmp"));
        if !path.exists() && !tmp.exists() {
            return (path, tmp);
        }
        n += 1;
    }
}

/// Separador de milhar brasileiro: 1234567 -> "1.234.567".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

fn bytes_text(n: u64) -> String {
    format!("{} {}", thousands(n), if n == 1 { "byte" } else { "bytes" })
}

/// Hora local "dd/mm/aaaa hh:mm:ss" a partir do tempo Unix.
fn format_local(unix: u64) -> String {
    let ticks = unix.saturating_add(11_644_473_600).saturating_mul(10_000_000);
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: ponteiros para estruturas locais válidas.
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err() {
            return String::new();
        }
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            local = utc;
        }
    }
    format!(
        "{:02}/{:02}/{:04} {:02}:{:02}:{:02}",
        local.wDay, local.wMonth, local.wYear, local.wHour, local.wMinute, local.wSecond
    )
}

fn reg_type_name(ty: u64) -> String {
    let n = match ty {
        0 => "REG_NONE",
        1 => "REG_SZ",
        2 => "REG_EXPAND_SZ",
        3 => "REG_BINARY",
        4 => "REG_DWORD",
        5 => "REG_DWORD_BIG_ENDIAN",
        6 => "REG_LINK",
        7 => "REG_MULTI_SZ",
        8 => "REG_RESOURCE_LIST",
        9 => "REG_FULL_RESOURCE_DESCRIPTOR",
        10 => "REG_RESOURCE_REQUIREMENTS_LIST",
        11 => "REG_QWORD",
        _ => return format!("tipo 0x{ty:X}"),
    };
    n.to_string()
}

// ───────────────────────────── Leitura ─────────────────────────────

struct Header {
    scope: Scope,
    unix: u64,
    files: u64,
    keys: u64,
    values: u64,
    name: String,
}

impl Header {
    fn into_info(self, path: PathBuf, size: u64) -> Info {
        let name = if self.name.is_empty() {
            path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            self.name
        };
        Info {
            path,
            name,
            created: format_local(self.unix),
            scope: self.scope,
            files: self.files,
            keys: self.keys,
            values: self.values,
            size,
        }
    }
}

fn parse_header(line: &str) -> Option<Header> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let mut f = line.splitn(8, '\t');
    if !matches!(f.next()?, MAGIC | OLD_MAGIC) || f.next()? != VERSION {
        return None;
    }
    let scope = match f.next()? {
        "F" => Scope::Files,
        "R" => Scope::Registry,
        "B" => Scope::Both,
        _ => return None,
    };
    let unix = f.next()?.parse().ok()?;
    let files = f.next()?.parse().ok()?;
    let keys = f.next()?.parse().ok()?;
    let values = f.next()?.parse().ok()?;
    let mut name = String::new();
    unescape_into(f.next().unwrap_or(""), &mut name);
    Some(Header { scope, unix, files, keys, values, name })
}

/// Lê só a primeira linha do arquivo.
fn read_header(path: &Path) -> Option<Header> {
    let file = File::open(path).ok()?;
    let mut line = String::new();
    BufReader::with_capacity(4096, file.take(8192)).read_line(&mut line).ok()?;
    parse_header(&line)
}

/// Leitor sequencial de uma imagem: mantém só o registro atual.
struct Reader {
    r: BufReader<File>,
    shown: String,
    scope: Scope,
    /// O que interessa à comparação: [arquivos, registro, em funcionamento].
    want: [bool; 3],
    /// O que a imagem cobre; vazio = é das primeiras, que não o diziam.
    roots: Vec<Root>,
    line: String,
    ended: bool,
    skipping: bool,
    /// Registro atual: 0 = pastas/arquivos, 1 = registro, 2 = em funcionamento.
    domain: u8,
    kind: u8,
    /// Pasta ou chave atual (a dona dos "F"/"V" seguintes).
    cont: String,
    /// `true` se o registro atual é um arquivo/valor de `cont`.
    leaf: bool,
    name: String,
    spare: String,
    nums: [u64; 3],
    /// Os dados do valor, a versão do arquivo ou o estado do item, quando a imagem os guarda.
    data: Option<String>,
    /// Do arquivo: atributos e criação, quando a imagem os guarda.
    marks: Option<(u32, u64)>,
}

/// Uma raiz que a imagem percorreu.
struct Root {
    domain: u8,
    path: String,
    recursive: bool,
    exclude: Vec<String>,
}

/// "R \t K \t HKLM\SOFTWARE \t 1 \t HKLM\SOFTWARE\Classes".
fn parse_root(line: &str) -> Option<Root> {
    let mut fields = line.trim_end_matches('\n').split('\t').skip(1);
    let domain = match fields.next()? {
        "D" => 0,
        "K" => 1,
        "S" => 2,
        _ => return None,
    };
    Some(Root { domain, path: fields.next()?.to_string(), recursive: fields.next()? == "1", exclude: fields.map(str::to_string).collect() })
}

/// `path` é `root` ou está abaixo dela? Devolve o que sobra ("" = é ela mesma).
fn below<'a>(root: &str, path: &'a str) -> Option<&'a str> {
    let rest = path.get(root.len()..)?;
    (path.get(..root.len())?.eq_ignore_ascii_case(root) && (rest.is_empty() || rest.starts_with('\\'))).then(|| rest.trim_start_matches('\\'))
}

/// Um item (`leaf`, se é arquivo ou valor de `path`) está no que estas raízes percorrem?
fn covered(roots: &[Root], domain: u8, path: &str, leaf: bool) -> bool {
    roots.iter().filter(|root| root.domain == domain).any(|root| match below(&root.path, path) {
        Some("") => true,
        // Do primeiro nível só se anotam os nomes das subpastas.
        Some(rest) if !root.recursive => !leaf && !rest.contains('\\'),
        Some(_) => !root.exclude.iter().any(|out| below(out, path).is_some()),
        None => false,
    })
}

/// As raízes que as primeiras imagens não tinham.
fn added_roots() -> &'static [Root] {
    static ROOTS: std::sync::OnceLock<Vec<Root>> = std::sync::OnceLock::new();
    ROOTS.get_or_init(|| {
        let folders = added_folders().into_iter().map(|root| Root { domain: 0, path: root.path, recursive: root.recursive, exclude: Vec::new() });
        let keys = added_keys().into_iter().map(|root| Root { domain: 1, path: format!("{}\\{}", root.hive, root.subkey), recursive: true, exclude: Vec::new() });
        folders.chain(keys).collect()
    })
}

impl Reader {
    fn open(path: &Path) -> Result<Reader, String> {
        let shown = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let file = File::open(path).map_err(|e| format!("Não foi possível abrir a imagem {shown}: {e}"))?;
        let mut r = BufReader::with_capacity(1 << 20, file);
        let mut line = String::new();
        let header = match r.by_ref().take(8192).read_line(&mut line) {
            Ok(_) => parse_header(&line),
            Err(_) => None,
        };
        let Some(header) = header else {
            return Err(format!("O arquivo {shown} não é uma imagem do sistema válida"));
        };
        // As raízes vêm logo depois do cabeçalho.
        let mut roots = Vec::new();
        while r.fill_buf().is_ok_and(|next| next.first() == Some(&b'R')) {
            line.clear();
            r.read_line(&mut line).map_err(|e| format!("Não foi possível abrir a imagem {shown}: {e}"))?;
            roots.extend(parse_root(&line));
        }
        Ok(Reader {
            r,
            shown,
            scope: header.scope,
            want: [true; 3],
            roots,
            line,
            ended: false,
            skipping: false,
            domain: 0,
            kind: 0,
            cont: String::new(),
            leaf: false,
            name: String::new(),
            spare: String::new(),
            nums: [0; 3],
            data: None,
            marks: None,
        })
    }

    /// Guarda também o que estava em funcionamento?
    fn live(&self) -> bool {
        self.roots.iter().any(|root| root.domain == 2)
    }

    /// Se o item existisse, esta imagem o teria?
    fn covers(&self, domain: u8, path: &str, leaf: bool) -> bool {
        if self.roots.is_empty() { !covered(added_roots(), domain, path, leaf) } else { covered(&self.roots, domain, path, leaf) }
    }

    fn bad(&self) -> String {
        format!("A imagem {} está incompleta ou corrompida", self.shown)
    }

    /// Avança para o próximo registro de interesse; `false` no fim do arquivo.
    /// Confere a ordem enquanto lê: a fusão depende dela.
    fn next(&mut self) -> Result<bool, String> {
        if self.ended {
            return Ok(false);
        }
        let mut line = std::mem::take(&mut self.line);
        let res = self.next_line(&mut line);
        self.line = line;
        res
    }

    fn next_line(&mut self, line: &mut String) -> Result<bool, String> {
        loop {
            line.clear();
            match self.r.read_line(line) {
                Ok(0) | Err(_) => return Err(self.bad()), // acabou sem a linha "E"
                Ok(_) => {}
            }
            let l = line.strip_suffix('\n').unwrap_or(line);
            let b = l.as_bytes();
            let kind = b.first().copied().unwrap_or(0);
            if kind == b'E' {
                self.ended = true;
                return Ok(false);
            }
            if b.get(1) != Some(&b'\t') {
                return Err(self.bad());
            }
            let rest = &l[2..];
            match kind {
                b'D' | b'K' | b'S' => {
                    let domain = domain_of(kind);
                    self.skipping = !self.want[domain as usize];
                    if self.skipping {
                        continue;
                    }
                    if !self.cont.is_empty() {
                        let ord = self.domain.cmp(&domain).then_with(|| cmp_path(&self.cont, rest));
                        if ord != Ordering::Less {
                            return Err(self.bad());
                        }
                    }
                    self.domain = domain;
                    self.kind = kind;
                    self.cont.clear();
                    self.cont.push_str(rest);
                    self.leaf = false;
                    self.name.clear();
                    return Ok(true);
                }
                b'F' | b'V' | b'I' => {
                    if self.skipping {
                        continue;
                    }
                    let domain = domain_of(kind);
                    if self.cont.is_empty() || domain != self.domain {
                        return Err(self.bad());
                    }
                    let mut f = rest.split('\t');
                    let raw_name = f.next().unwrap_or("");
                    if kind != b'F' {
                        unescape_into(raw_name, &mut self.spare);
                    } else {
                        self.spare.clear();
                        self.spare.push_str(raw_name);
                    }
                    if self.leaf && cmp_name(&self.name, &self.spare) != Ordering::Less {
                        return Err(self.bad());
                    }
                    std::mem::swap(&mut self.name, &mut self.spare);
                    let mut nums = [0u64; 3];
                    let count = match kind {
                        b'F' => 2,
                        b'V' => 3,
                        _ => 0,
                    };
                    for (i, n) in nums.iter_mut().enumerate().take(count) {
                        let field = f.next().ok_or_else(|| self.bad())?;
                        let parsed = if kind == b'V' && i == 2 {
                            u64::from_str_radix(field, 16)
                        } else {
                            field.parse::<u64>()
                        };
                        *n = parsed.map_err(|_| self.bad())?;
                    }
                    self.nums = nums;
                    self.marks = if kind == b'F' { f.next().zip(f.next()).and_then(|(attributes, created)| Some((u32::from_str_radix(attributes, 16).ok()?, created.parse().ok()?))) } else { None };
                    self.data = f.next().map(|raw| {
                        let mut data = String::new();
                        unescape_into(raw, &mut data);
                        data
                    });
                    self.kind = kind;
                    self.leaf = true;
                    return Ok(true);
                }
                _ => continue, // tipo de registro desconhecido: ignora
            }
        }
    }

    /// Ordem do registro atual em relação ao de outro leitor.
    fn cmp_key(&self, other: &Reader) -> Ordering {
        self.domain
            .cmp(&other.domain)
            .then_with(|| cmp_path(&self.cont, &other.cont))
            .then_with(|| match (self.leaf, other.leaf) {
                (false, false) => Ordering::Equal,
                (false, true) => Ordering::Less,
                (true, false) => Ordering::Greater,
                (true, true) => cmp_name(&self.name, &other.name),
            })
    }

    fn item(&self) -> Item {
        match self.kind {
            b'I' | b'S' => match self.cont.as_str() {
                state::PORTS => Item::Port,
                state::ACCOUNTS => Item::Account,
                state::GROUPS => Item::Group,
                _ => Item::Service,
            },
            b'D' => Item::Folder,
            b'F' => Item::File,
            b'K' => Item::Key,
            _ => Item::Value,
        }
    }

    fn path(&self) -> String {
        if self.kind == b'I' {
            self.name.clone()
        } else if !self.leaf {
            self.cont.clone()
        } else if self.kind == b'V' && self.name.is_empty() {
            format!("{}\\(Padrão)", self.cont)
        } else {
            format!("{}\\{}", self.cont, self.name)
        }
    }

    /// Detalhe de um item adicionado/removido.
    fn describe(&self) -> String {
        match self.kind {
            b'F' => bytes_text(self.nums[0]),
            b'I' => self.data.clone().unwrap_or_default(),
            b'V' => {
                let what = format!("{}, {}", reg_type_name(self.nums[0]), bytes_text(self.nums[1]));
                match self.data.as_deref().filter(|data| !data.is_empty()) {
                    Some(data) => format!("{what}: {data}"),
                    None => what,
                }
            }
            _ => String::new(),
        }
    }

    fn difference(&self, change: Change, detail: String) -> Difference {
        Difference { change, item: self.item(), path: self.path(), detail }
    }
}

fn domain_of(kind: u8) -> u8 {
    match kind {
        b'D' | b'F' => 0,
        b'K' | b'V' => 1,
        _ => 2,
    }
}

/// Os atributos que dizem algo de um arquivo; os outros (arquivamento, indexação) mudam sozinhos.
fn attributes(bits: u32) -> &'static str {
    match (bits & 2 != 0, bits & 4 != 0, bits & 1 != 0) {
        (false, false, false) => "nenhum",
        (true, false, false) => "oculto",
        (false, true, false) => "do sistema",
        (false, false, true) => "somente leitura",
        (true, true, false) => "oculto e do sistema",
        (true, false, true) => "oculto e somente leitura",
        (false, true, true) => "do sistema e somente leitura",
        (true, true, true) => "oculto, do sistema e somente leitura",
    }
}

/// Mesmo item nas duas imagens: devolve o detalhe se algo mudou.
fn modified(a: &Reader, b: &Reader) -> Option<String> {
    match a.kind {
        b'F' => {
            // Só se as duas imagens guardam a versão, e o arquivo a tem nas duas.
            let versions = a.data.as_deref().zip(b.data.as_deref()).filter(|(old, new)| old != new && !old.is_empty() && !new.is_empty());
            let base = if a.nums[0] != b.nums[0] {
                format!("{} → {}", thousands(a.nums[0]), bytes_text(b.nums[0]))
            } else if a.nums[1] != b.nums[1] {
                "data de modificação alterada".to_string()
            } else {
                let (old, new) = a.marks.zip(b.marks)?;
                return if let Some((old, new)) = versions {
                    Some(format!("trocado: versão {old} → {new}, com o mesmo tamanho e a mesma data"))
                } else if attributes(old.0) != attributes(new.0) {
                    Some(format!("atributos: {} → {}", attributes(old.0), attributes(new.0)))
                } else if old.1 != new.1 {
                    // Outro arquivo com o nome dele: a data de criação não acompanha a imitação.
                    Some("trocado por outro com o mesmo tamanho e a mesma data".to_string())
                } else {
                    None
                };
            };
            Some(match versions {
                Some((old, new)) => format!("{base}, versão {old} → {new}"),
                None => base,
            })
        }
        b'I' => (a.data != b.data).then(|| format!("{} → {}", a.data.as_deref().unwrap_or(""), b.data.as_deref().unwrap_or(""))),
        b'V' => {
            if a.nums[0] != b.nums[0] {
                Some(format!("tipo: {} → {}", reg_type_name(a.nums[0]), reg_type_name(b.nums[0])))
            } else if (a.nums[1], a.nums[2]) != (b.nums[1], b.nums[2])
                && let (Some(old), Some(new)) = (&a.data, &b.data)
                && old != new
            {
                let shown = |text: &str| if text.is_empty() { "(vazio)".to_string() } else { text.to_string() };
                Some(format!("{} → {}", shown(old), shown(new)))
            } else if a.nums[1] != b.nums[1] {
                Some(format!("{} → {}", thousands(a.nums[1]), bytes_text(b.nums[1])))
            } else if a.nums[2] != b.nums[2] {
                Some("dados alterados".to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_BINARY, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RegCreateKeyW, RegDeleteTreeW, RegSetValueExW};

    #[test]
    fn dados_pequenos_em_texto() {
        let text = |text: &str| text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        assert_eq!(shown_data("a", 1, &text("Olá")).as_deref(), Some("Olá"));
        assert_eq!(shown_data("a", 7, &text("um\0dois\0")).as_deref(), Some("um; dois"));
        assert_eq!([shown_data("a", 4, &[1, 0, 0, 0]), shown_data("a", 4, &[0, 1, 0, 0]), shown_data("a", 5, &[0, 0, 1, 0])], [Some("1".to_string()), Some("256 (0x100)".to_string()), Some("256".to_string())]);
        assert_eq!(shown_data("a", 3, &[10, 255]).as_deref(), Some("0A FF"));
        // Grandes demais, e o que tem nome de senha: só tamanho e resumo.
        assert_eq!((shown_data("a", 3, &[0; 65]), shown_data("DefaultPassword", 1, &text("x"))), (None, None));
    }

    #[test]
    fn o_que_cada_imagem_cobre() {
        let roots: Vec<Root> = [
            "R\tD\tC:\\Windows\t0\n",
            "R\tD\tC:\\Windows\\System32\\Tasks\t1\n",
            "R\tK\tHKLM\\SOFTWARE\t1\tHKLM\\SOFTWARE\\Classes\n",
            "R\tK\tHKLM\\SOFTWARE\\Classes\\CLSID\t1\n",
            "R\tX\ty\t1\n",
        ]
        .iter()
        .filter_map(|line| parse_root(line))
        .collect();
        assert_eq!(roots.len(), 4);
        let is = |domain, path, leaf| covered(&roots, domain, path, leaf);
        assert!(is(0, "c:\\windows", true) && is(0, "C:\\Windows\\System32", false) && is(0, "C:\\Windows\\System32\\Tasks\\a\\b", true));
        assert!(!is(0, "C:\\Windows\\System32", true) && !is(0, "C:\\Windows\\a\\b", false) && !is(0, "C:\\WindowsX", false));
        assert!(is(1, "HKLM\\SOFTWARE\\Um", true) && is(1, "HKLM\\SOFTWARE\\Classes\\CLSID\\{a}", false));
        assert!(!is(1, "HKLM\\SOFTWARE\\Classes\\.txt", false) && !is(2, "ports", false));
    }

    /// Uma imagem das primeiras, sem raízes, atributos nem o que estava em funcionamento.
    #[test]
    fn imagem_antiga_com_uma_nova() {
        let dir = std::env::temp_dir().join(format!("eys-antiga-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let environment = "K\tHKCU\\Environment\nV\tTEMP\t1\t4\t0\tx\n";
        let write = |name: &str, body: &str| {
            let path = dir.join(name);
            fs::write(&path, format!("{MAGIC}\t1\tB\t0\t000000000000\t000000000000\t000000000000\tx\n{body}E\t1\n")).unwrap();
            path
        };
        let old = write("a.snap", "D\tC:\\X\nF\ta\t1\t2\nF\tb\t1\t2\n");
        let new = write("b.snap", &format!("R\tD\tC:\\X\t1\nR\tK\tHKCU\\Environment\t1\nR\tS\tports\t1\nD\tC:\\X\nF\ta\t1\t2\t20\t5\t1.0\nF\tc\t7\t2\t20\t5\t\n{environment}S\tports\nI\tTCP 80\ta.exe\n"));
        let later = write("c.snap", &format!("R\tD\tC:\\X\t1\nR\tK\tHKCU\\Environment\t1\nR\tS\tports\t1\nD\tC:\\X\nF\ta\t1\t2\t20\t5\t2.0\nF\tc\t7\t2\t22\t5\t\n{environment}S\tports\nI\tTCP 80\tb.exe\nI\tTCP 81\tc.exe\n"));
        let found = |old: &Path, new: &Path| compare(old, new, 0).unwrap().into_iter().map(|one| (one.change, one.item, one.path, one.detail)).collect::<Vec<_>>();
        let first = found(&old, &new);
        let second = found(&new, &later);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(first, [(Change::Removed, Item::File, "C:\\X\\b".into(), "1 byte".into()), (Change::Added, Item::File, "C:\\X\\c".into(), "7 bytes".into())]);
        assert_eq!(
            second,
            [
                (Change::Modified, Item::File, "C:\\X\\a".into(), "trocado: versão 1.0 → 2.0, com o mesmo tamanho e a mesma data".to_string()),
                (Change::Modified, Item::File, "C:\\X\\c".into(), "atributos: nenhum → oculto".into()),
                (Change::Modified, Item::Port, "TCP 80".into(), "a.exe → b.exe".into()),
                (Change::Added, Item::Port, "TCP 81".into(), "c.exe".into()),
            ]
        );
    }

    /// Duas imagens de uma chave e de uma pasta que o próprio teste cria.
    #[test]
    fn comparacao_diz_de_quanto_para_quanto() {
        const KEY: &str = "Software\\EysTesteImagem";
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let set = |name: &str, kind: REG_VALUE_TYPE, data: &[u8]| unsafe {
            let mut key = HKEY::default();
            assert_eq!(RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(wide(KEY).as_ptr()), &mut key), ERROR_SUCCESS);
            assert_eq!(RegSetValueExW(key, PCWSTR(wide(name).as_ptr()), None, kind, Some(data)), ERROR_SUCCESS);
            let _ = RegCloseKey(key);
        };
        let text = |text: &str| wide(text).into_iter().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let dir = std::env::temp_dir().join(format!("eys-imagem-{}", std::process::id()));
        let folder = dir.join("pasta");
        fs::create_dir_all(&folder).unwrap();
        let take = |name: &str| create_with(&dir, name, Scope::Both, std::slice::from_ref(&folder), &[("HKCU", KEY.to_string())], &Progress::default()).unwrap().path;
        set("numero", REG_DWORD, &1u32.to_le_bytes());
        set("texto", REG_SZ, &text("a\tb"));
        set("Password", REG_SZ, &text("segredo"));
        set("grande", REG_BINARY, &[1; 100]);
        fs::write(folder.join("a.txt"), "1").unwrap();
        let old = take("antes");
        set("numero", REG_DWORD, &0u32.to_le_bytes());
        set("texto", REG_SZ, &text("c"));
        set("Password", REG_SZ, &text("trocado"));
        set("grande", REG_BINARY, &[2; 100]);
        set("novo", REG_DWORD, &7u32.to_le_bytes());
        fs::write(folder.join("a.txt"), "123").unwrap();
        let new = take("depois");
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(wide(KEY).as_ptr())) };
        let saved = fs::read_to_string(&new).unwrap();
        let found: Vec<(String, String)> = compare(&old, &new, 0).unwrap().into_iter().filter(|one| matches!(one.item, Item::File | Item::Folder | Item::Key | Item::Value)).map(|one| (one.path.rsplit('\\').next().unwrap().to_string(), one.detail)).collect();
        let _ = fs::remove_dir_all(&dir);
        let pairs: Vec<(&str, &str)> = found.iter().map(|(name, detail)| (name.as_str(), detail.as_str())).collect();
        assert_eq!(
            pairs,
            [("a.txt", "1 → 3 bytes"), ("grande", "dados alterados"), ("novo", "REG_DWORD, 4 bytes: 7"), ("numero", "1 → 0"), ("Password", "dados alterados"), ("texto", "a\tb → c")]
        );
        assert!(!saved.contains("trocado"));
    }
}
