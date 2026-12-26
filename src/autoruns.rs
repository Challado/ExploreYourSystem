//! Execuções automáticas: tudo o que o Windows carrega ou roda sem ninguém pedir. As
//! pastas "Inicializar", as chaves Run, as tarefas agendadas, os aplicativos da Loja e
//! os eventos do WMI estão aqui; o que o sistema e o Explorer carregam, em `points` e
//! em `explorer`.
//!
//! Também aqui, as ações sobre cada linha: a chave dela diz de quem é e de onde vem.

use std::collections::HashMap;
use std::path::Path;

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::System::Registry::{
    HKEY, KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_BINARY, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_QWORD, REG_SAM_FLAGS, REG_VALUE_TYPE,
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::{CSIDL_COMMON_STARTUP, IShellLinkW, SHGetFolderPathW, ShellLink};
use windows::core::{Interface, PCWSTR};

use crate::perf::thousands;
use crate::sections::{Data, Key, Row, executable_of, reg_text, windows_directory};
use crate::ui::wide;
use crate::{person, process};

mod browsers;
mod cached;
mod early;
mod explorer;
pub mod newitem;
mod points;
mod seldom;
mod told;

/// As colunas da seção, na ordem de `sections::SECTIONS`.
pub const CELL_ACTIVE: usize = 1;
pub const CELL_COMPANY: usize = 3;
pub const CELL_COMMAND: usize = 4;
pub const CELL_STATE: usize = 6;
pub const CELL_RESULT: usize = 10;
pub const CELL_ACCOUNT: usize = 11;
const CELL_DETAILS: usize = 19;
/// Os PIDs de quem roda o arquivo da linha, separados por vírgula.
pub const CELL_RUNNING: usize = 22;
pub const CELL_IMPACT: usize = 23;
pub const CELL_NOTES: usize = 24;
pub const CELL_DELAY: usize = 25;
pub const CELL_SEEN: usize = 30;
const CELL_WRITERS: usize = 32;
pub const CELL_ORIGIN: usize = 33;
#[cfg(test)]
pub const CELLS: usize = 42;
/// As que começam escondidas: o que é do arquivo e do processo, e onde o item mora.
pub const TUCKED: [usize; 19] = [14, 15, 18, 21, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 41];

/// O estado de quem aponta para um arquivo que já não existe.
pub const MISSING: &str = "Arquivo não encontrado";

const CURRENT: &str = "Software\\Microsoft\\Windows\\CurrentVersion";
const LOGON: &str = "Ao fazer logon";
const ONCE: &str = "Uma vez, no próximo logon";

// --- Uma linha --------------------------------------------------------------------

/// Um ponto de partida, antes de virar linha.
#[derive(Clone, Default)]
struct Item {
    /// Onde ele é ligado e desligado (ver `set`): de quem | lista de aprovação | origem | nome.
    key: String,
    name: String,
    off: bool,
    command: String,
    found: Found,
    /// "" = o que o arquivo declara.
    company: String,
    description: String,
    state: String,
    when: String,
    last: String,
    next: String,
    result: String,
    account: String,
    disabled: String,
    changed: String,
    details: Vec<String>,
    /// "" = a que o arquivo declara.
    version: String,
    /// O processo dele, se já se sabe qual (o de um serviço); 0 = se procura pelo arquivo.
    pid: u32,
    /// De quem é o tempo gasto na partida ("" = quem usa o computador); `None` = não se mede.
    weighs: Option<String>,
}

impl Item {
    fn new(key: String, name: impl Into<String>, command: impl Into<String>, found: Found, when: &str) -> Self {
        Self { key, name: name.into(), command: command.into(), found, when: when.to_string(), ..Default::default() }
    }

    /// O que não é ligado, desligado nem excluído por aqui (Winlogon, LSA…): a chave da
    /// linha guarda o caminho do registro, para abri-lo no editor.
    fn fixed(registry: &str, id: &str, name: impl Into<String>, command: impl Into<String>, found: Found, when: &str) -> Self {
        Self::new(format!("fixo||{registry}|{id}"), name, command, found, when)
    }

    fn changed(mut self, time: i64) -> Self {
        self.changed = process::local_time(time);
        self
    }

    /// A chave guarda várias entradas, e o registro só diz quando ela mudou: esta mudou
    /// nesse dia ou antes.
    fn changed_by(mut self, time: i64) -> Self {
        self.changed = Some(process::local_time(time)).filter(|text| !text.is_empty()).map_or(String::new(), |text| format!("≤ {text}"));
        self
    }

    /// Existe, mas não vale: o motivo.
    fn ignored(mut self, off: bool, why: &str) -> Self {
        if off {
            (self.off, self.state) = (true, why.to_string());
        }
        self
    }

    fn note(mut self, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        if !detail.is_empty() {
            self.details.push(detail);
        }
        self
    }
}

/// Junta as linhas de um grupo, dentro de uma categoria; grupo vazio não aparece.
fn add_group(data: &mut Data, items: &mut Vec<(usize, Item)>, category: &[&str], title: &str, new: Vec<Item>) {
    if new.is_empty() {
        return;
    }
    let path: Vec<&str> = category.iter().copied().chain([title]).collect();
    let group = data.group(title, if category.is_empty() { &[] } else { &path });
    items.extend(new.into_iter().map(|item| (group, item)));
}

/// Lê os arquivos citados (de uma vez, que é o demorado) e monta as linhas. Sem `around`, só o
/// que o aviso de item novo precisa.
fn finish(data: &mut Data, items: Vec<(usize, Item)>, running: &HashMap<String, Vec<u32>>, around: Option<&Around>) {
    let mut files: Vec<String> = items.iter().map(|(_, item)| item.found.file.clone()).filter(|file| !file.is_empty() && !is_network(file)).collect();
    files.sort_unstable();
    files.dedup();
    let paths: Vec<&str> = files.iter().map(String::as_str).collect();
    let known: HashMap<&str, crate::services::File> = match around {
        Some(_) => paths.iter().copied().zip(crate::services::files(&paths)).collect(),
        None => paths.iter().copied().zip(process::file_infos(&paths).into_iter().map(|info| crate::services::File { info, ..Default::default() })).collect(),
    };
    let weights = weights();
    let places = same(&items);
    for (group, item) in items {
        let file = known.get(item.found.file.as_str()).cloned().unwrap_or_default();
        let weight = item.weighs.as_deref().and_then(|sid| {
            let sid = if sid.is_empty() { crate::elevate::person_sid() } else { sid.to_string() };
            weights.get(&sid)?.get(&item.found.file.to_lowercase()).copied()
        });
        let state = if item.found.missing && item.state.is_empty() { MISSING.to_string() } else { item.state.clone() };
        let mut details = item.details.clone();
        if item.found.missing && state != MISSING {
            details.insert(0, "arquivo não encontrado".to_string());
        }
        let more = around.map_or_else(Default::default, |around| around.cells(&item, &file, running, &places));
        let last = if item.last.is_empty() { around.map_or(String::new(), |around| crate::facts::when(around.told.opened(&item))) } else { item.last };
        let pids = if item.pid != 0 { item.pid.to_string() } else { running.get(&item.found.file.to_lowercase()).map_or(String::new(), |pids| pids_text(pids)) };
        let info = file.info;
        let mut cells = vec![
            item.name,
            if item.off { "Não" } else { "Sim" }.to_string(),
            info.product,
            if info.company.is_empty() { item.company } else { info.company },
            item.command,
            if item.description.is_empty() { info.description } else { item.description },
            state,
            item.when,
            last,
            item.next,
            item.result,
            item.account,
            item.disabled,
            item.changed,
            if item.version.is_empty() { info.version } else { item.version },
            file.date,
            weight.map_or(String::new(), |(micros, _)| thousands(micros / 1000)),
            weight.map_or(String::new(), |(_, bytes)| thousands(bytes / 1024)),
            item.found.file.clone(),
            details.join(" · "),
            // A assinatura e quem assinou: `sections::SIGNED`.
            String::new(),
            String::new(),
            pids,
            weight.map_or("", |(micros, bytes)| impact(micros, bytes)).to_string(),
        ];
        cells.extend(more);
        data.rows.push(Row { key: item.key, cells, icon: item.found.file, group });
    }
}

/// Quantas linhas do logon rodam o mesmo programa com os mesmos argumentos: por arquivo.
fn same(items: &[(usize, Item)]) -> HashMap<String, usize> {
    let mut out: HashMap<String, usize> = HashMap::new();
    for (_, item) in items.iter().filter(|(_, item)| counts(item)) {
        *out.entry(item.found.file.to_lowercase()).or_default() += 1;
    }
    out
}

/// Abre um programa da pessoa no logon: só esses, se repetidos, são de estranhar.
fn counts(item: &Item) -> bool {
    let shared = ["\\cmd.exe", "\\wscript.exe", "\\cscript.exe", "\\powershell.exe", "\\pwsh.exe", "\\explorer.exe", "\\msiexec.exe", "\\conhost.exe", "\\mshta.exe"];
    let file = item.found.file.to_lowercase();
    !item.off && !file.is_empty() && file.ends_with(".exe") && item.when.contains(LOGON) && matches!(origin(&item.key), Origin::Registry | Origin::Folder | Origin::Task | Origin::Store) && !shared.iter().any(|end| file.ends_with(end))
}

/// O que se pergunta uma vez só para completar todas as linhas.
struct Around {
    told: told::Told,
    logons: HashMap<u32, i64>,
    boot: i64,
    /// O último uso de cada programa, anotado pelo Explorer e pelo Windows.
    used: HashMap<String, i64>,
}

/// As colunas depois do impacto.
const MORE: usize = 18;

impl Around {
    fn read() -> Self {
        let mut used: HashMap<String, i64> = HashMap::new();
        for one in crate::used::read() {
            let last = used.entry(one.path.to_lowercase()).or_default();
            *last = (*last).max(one.last);
        }
        Self { told: told::Told::read(), logons: told::logons(), boot: told::boot(), used }
    }

    fn cells(&self, item: &Item, file: &crate::services::File, running: &HashMap<String, Vec<u32>>, places: &HashMap<String, usize>) -> [String; MORE] {
        let path = item.found.file.to_lowercase();
        let pid = if item.pid != 0 { item.pid } else { running.get(&path).and_then(|pids| pids.first().copied()).unwrap_or(0) };
        let live = if pid == 0 { Default::default() } else { told::live(pid) };
        let others = if counts(item) { places.get(&path).map_or(0, |count| count - 1) } else { 0 };
        let there = |text: String| if file.found { text } else { String::new() };
        let program = path.ends_with(".exe");
        [
            told::notes(item, file, others),
            self.told.delay(&item.found.file),
            crate::facts::when(live.started),
            told::after(&live, &self.logons, self.boot),
            if live.memory == 0 { String::new() } else { thousands(live.memory / 1024) },
            if live.started == 0 { String::new() } else { crate::window::clock(live.cpu) },
            crate::facts::when(crate::discovered::seen(&format!("inicio:{}", item.key))),
            whereabouts(&item.key),
            file.writers.clone(),
            there(if file.found { crate::origin::of(&item.found.file).text() } else { String::new() }),
            there(thousands(file.size.div_ceil(1024))),
            crate::facts::when(file.created),
            file.machine(),
            file.built(),
            file.oldest(),
            file.guards(),
            if program { crate::facts::when(self.used.get(&path).copied().unwrap_or(0)) } else { String::new() },
            if program && file.found { crate::origin::compatibility_now(&item.found.file) } else { String::new() },
        ]
    }
}

/// Onde o item está guardado: a chave do registro, a pasta, o Agendador, o arquivo.
fn whereabouts(key: &str) -> String {
    let (_, _, source, name) = parts(key);
    match origin(key) {
        Origin::Folder => link_file(key).unwrap_or_default(),
        Origin::Task => format!("{}\\System32\\Tasks{name}", windows_directory()),
        Origin::Service => format!("HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\{name}"),
        _ => registry_path(key).unwrap_or_else(|| source.split_once(':').filter(|(kind, _)| kind.len() > 1).map_or("", |(_, place)| place).to_string()),
    }
}

/// O item chama a atenção.
pub fn noted(row: &Row) -> bool {
    row.cells.get(CELL_NOTES).is_some_and(|notes| !notes.is_empty())
}

/// Apareceu na lista nos últimos sete dias (e não quando a lista toda foi vista pela primeira vez).
pub fn recent(row: &Row) -> bool {
    const WEEK: i64 = 7 * 24 * 3600 * 10_000_000;
    let since = crate::metrics::filetime_now() - WEEK;
    row.cells.get(CELL_SEEN).is_some_and(|cell| !cell.is_empty()) && {
        let seen = crate::discovered::seen(&format!("inicio:{}", row.key));
        seen > since.max(crate::discovered::first("inicio:") + 10 * 60 * 10_000_000)
    }
}

/// O Windows anotou que ele atrasou a partida: o que passou do normal vem depois dos dois-pontos.
pub fn delayed(row: &Row) -> bool {
    row.cells.get(CELL_DELAY).is_some_and(|cell| cell.contains(": "))
}

pub fn is_driver(key: &str) -> bool {
    matches!(parts(key), ("servico", _, "driver", _))
}

/// O tipo de inicialização de agora, como nas páginas Serviços e Drivers.
pub fn service_start(key: &str) -> &'static str {
    let Some(entry) = service_name(key).and_then(|name| open("HKLM", &format!("SYSTEM\\CurrentControlSet\\Services\\{name}"), KEY_WOW64_64KEY)) else { return "" };
    crate::services::start_type(entry.dword("Start").unwrap_or(u32::MAX), entry.dword("DelayedAutostart") == Some(1))
}

/// Outras contas podem trocar o arquivo, ou ele veio da Internet.
pub fn exposed(row: &Row) -> bool {
    [CELL_WRITERS, CELL_ORIGIN].iter().any(|cell| row.cells.get(*cell).is_some_and(|text| !text.is_empty()))
}

/// O serviço ou driver de uma linha.
pub fn service_name(key: &str) -> Option<&str> {
    matches!(origin(key), Origin::Service).then(|| parts(key).3)
}

/// Os processos abertos agora, pelo arquivo deles em minúsculas.
fn running(pids: &[u32]) -> HashMap<String, Vec<u32>> {
    let mut out: HashMap<String, Vec<u32>> = HashMap::new();
    for pid in pids {
        if let Some(path) = process::image(*pid).0 {
            out.entry(path.to_lowercase()).or_default().push(*pid);
        }
    }
    out.values_mut().for_each(|pids| pids.sort_unstable());
    out
}

/// "120, 4512"; de quem abre dezenas de processos, só os primeiros e quantos faltam.
fn pids_text(pids: &[u32]) -> String {
    const SHOWN: usize = 6;
    let first = pids.iter().take(SHOWN).map(u32::to_string).collect::<Vec<_>>().join(", ");
    if pids.len() > SHOWN { format!("{first} e mais {}", pids.len() - SHOWN) } else { first }
}

/// O primeiro dos processos que rodam o arquivo da linha (0 = nenhum).
pub fn pid(cells: &[String]) -> u32 {
    cells.get(CELL_RUNNING).and_then(|cell| cell.split(',').next()?.trim().parse().ok()).unwrap_or(0)
}

/// O arquivo da linha está rodando agora.
pub fn is_running(row: &Row) -> bool {
    pid(&row.cells) != 0
}

/// O peso na partida, com os limites que a Microsoft publica para o "impacto na inicialização":
/// alto, mais de 1 s de processador ou de 3 MB de disco; baixo, menos de 300 ms e de 300 KB.
fn impact(micros: u64, bytes: u64) -> &'static str {
    match (micros, bytes) {
        (1_000_001.., _) | (_, 3_145_729..) => "Alto",
        (300_000.., _) | (_, 307_200..) => "Médio",
        _ => "Baixo",
    }
}

/// Quando o arquivo mudou ("" se não dá para saber).
fn file_date(file: &str) -> String {
    use std::os::windows::fs::MetadataExt;
    std::fs::metadata(Path::new(&*crate::compat::native(file))).map_or(String::new(), |data| process::local_time(data.last_write_time() as i64))
}

pub fn section(pids: Vec<u32>) -> Data {
    let mut data = Data::default();
    let mut items = Vec::new();
    let finder = Finder::new();
    let apps = crate::programs::packages();

    // Os registros de eventos demoram: são lidos enquanto o resto é procurado.
    let around = std::thread::spawn(Around::read);

    folders(&mut data, &mut items, &finder);
    run_keys(&mut data, &mut items, &finder);
    tasks(&mut data, &mut items, &finder);
    store_tasks(&mut data, &mut items, &apps);
    early::read(&mut data, &mut items, &finder);
    explorer::read(&mut data, &mut items, &finder);
    points::read(&mut data, &mut items, &finder);
    subscriptions(&mut data, &mut items, &finder);
    // Fala com o serviço de transferências, que pede o COM.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    seldom::read(&mut data, &mut items, &finder);
    if com {
        unsafe { CoUninitialize() };
    }
    browsers::read(&mut data, &mut items, &finder);
    others(&mut data, &mut items, &finder);

    finish(&mut data, items, &running(&pids), Some(&around.join().unwrap_or_else(|_| Around { told: Default::default(), logons: HashMap::new(), boot: 0, used: HashMap::new() })));
    data.rows.sort_by_cached_key(|row| (row.group, row.cells[0].to_lowercase()));
    data
}

/// O que o Windows abre sozinho a cada vez: as pastas de inicialização, o registro, as tarefas
/// agendadas, os aplicativos da Loja, os serviços e os drivers automáticos. Sem o que roda uma vez só, que some depois.
pub fn starters() -> Vec<Row> {
    let mut data = Data::default();
    let mut items = Vec::new();
    let finder = Finder::new();
    folders(&mut data, &mut items, &finder);
    run_keys(&mut data, &mut items, &finder);
    tasks(&mut data, &mut items, &finder);
    store_tasks(&mut data, &mut items, &crate::programs::packages());
    early::started(&mut data, &mut items);
    items.retain(|(_, item)| item.when != ONCE && item.when != "");
    finish(&mut data, items, &HashMap::new(), None);
    data.rows
}

// --- Achar o arquivo de um comando ------------------------------------------------

/// O arquivo que um comando usa, e se ele falta no disco.
#[derive(Clone, Default, Debug, PartialEq)]
struct Found {
    file: String,
    missing: bool,
}

struct Finder {
    windows: String,
    /// As pastas do PATH deste processo, só as locais.
    path: Vec<String>,
    /// O perfil da conta de que são os comandos ("" = de quem usa o computador).
    profile: String,
}

impl Finder {
    fn new() -> Self {
        let path = std::env::var("PATH").unwrap_or_default();
        let path = path.split(';').map(|folder| folder.trim().trim_matches('"').trim_end_matches('\\').to_string()).filter(|folder| folder.get(1..2) == Some(":")).collect();
        Self { windows: windows_directory(), path, profile: String::new() }
    }

    fn of(&self, profile: &str) -> Self {
        Self { windows: self.windows.clone(), path: self.path.clone(), profile: profile.to_string() }
    }

    /// O programa de uma linha de comando. Se for o `rundll32`, vale a DLL que ele chama.
    fn program(&self, command: &str) -> Found {
        let found = self.look(command, "exe", false);
        if !found.file.to_lowercase().ends_with("\\rundll32.exe") {
            return found;
        }
        let command = person::expand_in(&self.profile, command.trim());
        let Some(at) = command.to_ascii_lowercase().find("rundll32") else { return found };
        let rest = &command[at + "rundll32".len()..];
        let rest = rest.get(..4).filter(|end| end.eq_ignore_ascii_case(".exe")).map_or(rest, |_| &rest[4..]).trim_start_matches('"').trim_start();
        let library = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next().unwrap_or(""),
            None => rest.split(',').next().unwrap_or(""),
        };
        // "/d" e afins vêm antes da DLL: aí não se adivinha.
        if library.trim().is_empty() || library.starts_with(['/', '-']) { found } else { self.look(library, "dll", false) }
    }

    /// A DLL de um servidor COM, de um pacote da LSA, de um monitor… No registro de 32
    /// bits, o `System32` escrito é o `SysWOW64` de verdade.
    fn library(&self, command: &str, narrow: bool) -> Found {
        self.look(command, "dll", narrow)
    }

    fn look(&self, command: &str, extension: &str, narrow: bool) -> Found {
        let text = person::expand_in(&self.profile, command.trim());
        let text = text.strip_prefix("\\??\\").unwrap_or(&text).trim();
        let text = match text.get(..12) {
            Some(start) if start.eq_ignore_ascii_case("\\SystemRoot\\") => format!("{}\\{}", self.windows, &text[12..]),
            _ => text.to_string(),
        };
        let quoted = text.strip_prefix('"').map(|rest| rest.split('"').next().unwrap_or(rest).trim());
        let whole = quoted.unwrap_or(&text);
        if whole.is_empty() {
            return Found::default();
        }
        if is_network(whole) {
            // Perguntar à rede poderia travar por muito tempo.
            return Found { file: executable_of(&text), missing: false };
        }
        let mut candidates = vec![whole];
        if quoted.is_none() {
            // Sem aspas, os argumentos vêm colados: valem os pedaços, como para o Windows.
            candidates.extend(whole.match_indices([' ', ',']).map(|(at, _)| whole[..at].trim_end()).filter(|part| !part.is_empty()));
        }
        if let Some(file) = candidates.iter().find_map(|candidate| self.existing(candidate, extension, narrow)) {
            return Found { file, missing: false };
        }
        let guess = if quoted.is_some() { whole.to_string() } else { executable_of(&text) };
        Found { file: guess, missing: true }
    }

    /// O caminho inteiro do arquivo citado, se ele existe.
    fn existing(&self, name: &str, extension: &str, narrow: bool) -> Option<String> {
        let real = |path: String| {
            let system = format!("{}\\system32\\", self.windows).to_lowercase();
            if narrow && path.to_lowercase().starts_with(&system) {
                let other = format!("{}\\SysWOW64\\{}", self.windows, path.get(system.len()..)?);
                if Path::new(&other).is_file() {
                    return Some(other);
                }
            }
            Path::new(&*crate::compat::native(&path)).is_file().then_some(path)
        };
        let either = |path: String| real(path.clone()).or_else(|| real(format!("{path}.{extension}")));
        if name.get(1..2) == Some(":") {
            return either(name.to_string());
        }
        if name.starts_with('\\') {
            return either(format!("{}{name}", self.windows.get(..2)?));
        }
        if name.contains([':', '/', '"', '*', '?', '|', '<', '>']) {
            return None;
        }
        let system = [format!("{}\\System32", self.windows), self.windows.clone()];
        let near = system.iter().chain(&self.path).find_map(|folder| either(format!("{folder}\\{name}")));
        near.or_else(|| {
            // O que o Executar do Windows também acha: "App Paths".
            let name = if name.contains('.') { name.to_string() } else { format!("{name}.{extension}") };
            ["HKCU", "HKLM"].iter().find_map(|label| real(person::expand(text_of(label, &format!("{CURRENT}\\App Paths\\{name}"), KEY_WOW64_64KEY, "").trim().trim_matches('"'))))
        })
    }
}

/// Caminho de rede (`\\servidor\pasta`), que exigiria esperar por ela.
fn is_network(path: &str) -> bool {
    let upper = path.replace('/', "\\").to_uppercase();
    match upper.strip_prefix("\\\\") {
        // `\\?\C:\…` e `\\.\…` são locais; `\\?\UNC\…` é rede.
        Some(rest) if rest.starts_with("?\\") || rest.starts_with(".\\") => rest[2..].starts_with("UNC\\"),
        Some(_) => true,
        None => false,
    }
}

// --- Registro ---------------------------------------------------------------------

/// Uma chave do que é de todos, de quem usa o computador ou de outra conta.
fn open(label: &str, path: &str, view: REG_SAM_FLAGS) -> Option<Key> {
    let (root, path) = person::place(label, path);
    Key::open(root, &path, view)
}

/// Um texto do registro ("" se não há).
fn text_of(label: &str, path: &str, view: REG_SAM_FLAGS, name: &str) -> String {
    open(label, path, view).and_then(|key| key.value(name)).map_or(String::new(), |(kind, data)| reg_text(kind, &data))
}

/// O nome de um caminho como aparece nos títulos ("HKCU\Software\…").
fn titled(label: &str, path: &str) -> String {
    match label.strip_prefix("HKU:") {
        Some(sid) => format!("HKU\\{sid}\\{path}"),
        None => format!("{label}\\{path}"),
    }
}

/// O que vem antes do caminho na chave de uma extensão de 32 bits: a de 64 mora no mesmo.
const NARROW: &str = "32:";

/// O arquivo de uma classe COM, o nome dela e se é de fato registrada.
struct Class {
    server: String,
    title: String,
}

fn class(clsid: &str, view: REG_SAM_FLAGS) -> Class {
    let mut class = Class { server: String::new(), title: String::new() };
    for label in ["HKCU", "HKLM"] {
        let path = format!("Software\\Classes\\CLSID\\{clsid}");
        if class.title.is_empty() {
            class.title = text_of(label, &path, view, "");
        }
        for kind in ["InprocServer32", "LocalServer32"] {
            if !class.server.is_empty() {
                break;
            }
            let Some(key) = open(label, &format!("{path}\\{kind}"), view) else { continue };
            class.server = key.text("");
            // As classes feitas em .NET passam pelo carregador dele: o arquivo é outro.
            if class.server.to_lowercase().ends_with("mscoree.dll") {
                let code = key.text("CodeBase");
                if let Some(path) = code.get(..8).filter(|start| start.eq_ignore_ascii_case("file:///")).map(|_| code[8..].replace('/', "\\")) {
                    class.server = path;
                }
            }
        }
    }
    class
}

/// Um item que o registro cita pelo CLSID.
fn class_item(key: String, name: &str, clsid: &str, view: REG_SAM_FLAGS, finder: &Finder, when: &str) -> Item {
    let class = class(clsid, view);
    let found = finder.library(&class.server, view == KEY_WOW64_32KEY);
    let name = [name, &class.title, clsid].into_iter().find(|text| !text.trim().is_empty()).unwrap_or(clsid).trim().to_string();
    let lost = class.server.is_empty();
    let mut item = Item::new(key, name, if lost { clsid.to_string() } else { class.server }, found, when);
    if lost {
        item.state = "Classe não registrada".to_string();
    }
    item
}

/// Os itens desligados pelo usuário (Gerenciador de Tarefas ▸ Inicializar) e quando.
/// Ficam em `Explorer\StartupApproved\<lista>`.
fn disabled(label: &str, list: &str) -> HashMap<String, String> {
    let Some(key) = open(label, &format!("{CURRENT}\\Explorer\\StartupApproved\\{list}"), KEY_WOW64_64KEY).filter(|_| !list.is_empty()) else { return HashMap::new() };
    key.values().into_iter().filter_map(|(name, _, data)| Some((name.to_lowercase(), disabled_at(&data)?))).collect()
}

/// O primeiro byte é ímpar quando o item está desativado (03) e par quando ativo (02,
/// 06). Depois de quatro bytes vem quando foi desligado; sem data, "".
fn disabled_at(data: &[u8]) -> Option<String> {
    data.first().filter(|first| *first & 1 == 1)?;
    let time = data.get(4..12).and_then(|bytes| bytes.try_into().ok()).map_or(0, i64::from_le_bytes);
    // O formato não é documentado: só vale uma data plausível, do Windows 8 até amanhã.
    Some(if (129_900_000_000_000_000..=now() + 864_000_000_000).contains(&time) { process::local_time(time) } else { String::new() })
}

fn now() -> i64 {
    // SAFETY: só lê o relógio.
    let clock = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    (clock.dwHighDateTime as i64) << 32 | clock.dwLowDateTime as i64
}

/// Marca o item desligado pela lista de aprovação.
fn approve(mut item: Item, disabled: &HashMap<String, String>, name: &str) -> Item {
    if let Some(at) = disabled.get(&name.to_lowercase()) {
        (item.off, item.state, item.disabled) = (true, "Desativado pelo usuário".to_string(), at.clone());
    }
    item
}

// --- Pastas "Inicializar" ---------------------------------------------------------

/// A pasta "Inicializar" de todos ou de uma conta, mesmo que ela não esteja aberta.
fn startup_folder(label: &str, profile: &str) -> Option<String> {
    if label == "HKLM" {
        let mut path = [0u16; 260];
        unsafe { SHGetFolderPathW(None, CSIDL_COMMON_STARTUP as i32, None, 0, &mut path).ok()? };
        return Some(String::from_utf16_lossy(&path[..path.iter().position(|c| *c == 0)?]));
    }
    if label == "HKCU" {
        return person::folder("Startup").map(|folder| folder.to_string_lossy().into_owned()).or_else(|| Some(format!("{}\\{STARTUP}", person::profile())));
    }
    let raw = text_of(label, &format!("{CURRENT}\\Explorer\\User Shell Folders"), KEY_WOW64_64KEY, "Startup");
    let own = raw.get(..13).filter(|start| start.eq_ignore_ascii_case("%USERPROFILE%")).map(|_| format!("{profile}{}", &raw[13..]));
    own.or_else(|| (!profile.is_empty()).then(|| format!("{profile}\\{STARTUP}")))
}

const STARTUP: &str = "AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup";

/// Os atalhos e arquivos de uma pasta "Inicializar".
fn folder_items(label: &str, directory: &str, links: &Links, finder: &Finder) -> Vec<Item> {
    let disabled = disabled(label, "StartupFolder");
    let Ok(entries) = std::fs::read_dir(directory) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        // Subpastas não são executadas (há programas que guardam numa os itens desligados).
        if name.eq_ignore_ascii_case("desktop.ini") || entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let file = entry.path().to_string_lossy().to_string();
        let (command, found) = match links.target(&file).filter(|_| name.to_lowercase().ends_with(".lnk")) {
            Some((target, arguments)) => {
                let found = finder.program(&format!("\"{target}\" {arguments}"));
                (format!("{target} {arguments}").trim().to_string(), found)
            }
            None => (file.clone(), Found { file: file.clone(), missing: false }),
        };
        let mut item = Item::new(format!("{label}|StartupFolder|pasta|{name}"), name.as_str(), command, found, LOGON);
        item.changed = file_date(&file);
        out.push(approve(item, &disabled, &name));
    }
    out
}

/// Quem lê os atalhos. O COM da thread sai junto.
struct Links {
    link: Option<IShellLinkW>,
    initialized: bool,
}

impl Links {
    fn new() -> Self {
        unsafe {
            let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            Self { link: CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok(), initialized }
        }
    }

    /// O destino e os argumentos de um atalho (.lnk).
    fn target(&self, file: &str) -> Option<(String, String)> {
        let link = self.link.as_ref()?;
        let read = |buf: &[u16]| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
        unsafe {
            let persist: IPersistFile = link.cast().ok()?;
            persist.Load(PCWSTR(wide(file).as_ptr()), STGM_READ).ok()?;
            let (mut path, mut arguments) = ([0u16; 1024], [0u16; 2048]);
            link.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
            let _ = link.GetArguments(&mut arguments);
            Some((read(&path), read(&arguments).trim().to_string())).filter(|(target, _)| !target.is_empty())
        }
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        self.link = None;
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

fn folders(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    let links = Links::new();
    for label in ["HKCU", "HKLM"] {
        let Some(directory) = startup_folder(label, "") else { continue };
        let found: Vec<Item> = folder_items(label, &directory, &links, finder).into_iter().map(|item| own(item, label)).collect();
        // Vazia, a pasta também aparece: é onde se procura primeiro.
        let place = format!("{directory}\\");
        let group = data.group(place.as_str(), &["Pastas de inicialização", &place]);
        items.extend(found.into_iter().map(|item| (group, item)));
    }
}

/// De quem é o que roda no logon, e o tempo gasto na partida.
fn own(mut item: Item, label: &str) -> Item {
    item.account = match label.strip_prefix("HKU:") {
        Some(sid) => person::account(sid),
        None if label == "HKLM" => "todos os usuários".to_string(),
        None => crate::elevate::owner_name(),
    };
    item.weighs = Some(label.strip_prefix("HKU:").unwrap_or("").to_string());
    item
}

// --- Chaves Run -------------------------------------------------------------------

/// As chaves de valores executados no logon: a visão, a chave, a lista de aprovação
/// (sem ela não há como desligar, só excluir), o nó de 32 bits e quando rodam.
const RUN: [(REG_SAM_FLAGS, &str, &str, &str, &str); 8] = [
    (KEY_WOW64_64KEY, "Run", "Run", "", LOGON),
    (KEY_WOW64_64KEY, "RunOnce", "", "", ONCE),
    (KEY_WOW64_32KEY, "Run", "Run32", "Wow6432Node\\", LOGON),
    (KEY_WOW64_32KEY, "RunOnce", "", "Wow6432Node\\", ONCE),
    (KEY_WOW64_64KEY, "Policies\\Explorer\\Run", "", "", LOGON),
    (KEY_WOW64_32KEY, "Policies\\Explorer\\Run", "", "Wow6432Node\\", LOGON),
    (KEY_WOW64_64KEY, "RunServices", "", "", LOGON),
    (KEY_WOW64_64KEY, "RunServicesOnce", "", "", ONCE),
];

/// Os valores de uma chave Run; `None` se a chave não existe.
fn run_items(label: &str, (view, name, approved, node, when): (REG_SAM_FLAGS, &str, &str, &str, &str), finder: &Finder) -> Option<Vec<Item>> {
    let key = open(label, &format!("{CURRENT}\\{name}"), view)?;
    let (values, written) = (key.values(), key.written());
    let disabled = disabled(label, approved);
    let single = values.len() == 1;
    let items = values.into_iter().filter_map(|(value, kind, bytes)| {
        let command = reg_text(kind, &bytes);
        if value.is_empty() || command.is_empty() {
            return None;
        }
        let found = finder.program(&command);
        let item = Item::new(format!("{label}|{approved}|{node}{name}|{value}"), value.as_str(), command, found, when);
        // Os sinais que o RunOnce entende no começo do nome.
        let item = match (when == ONCE, value.chars().next()) {
            (true, Some('*')) => item.note("roda também no modo de segurança"),
            (true, Some('!')) => item.note("só sai da lista depois de rodar até o fim"),
            _ => item,
        };
        let item = if single { item.changed(written) } else { item.changed_by(written) };
        Some(own(approve(item, &disabled, &value), label))
    });
    Some(items.collect())
}

fn run_keys(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    for source in RUN {
        for label in ["HKCU", "HKLM"] {
            let (view, name, _, node, _) = source;
            // O que é de cada conta não tem visão de 32 bits: seria tudo de novo.
            if label == "HKCU" && view == KEY_WOW64_32KEY {
                continue;
            }
            let Some(new) = run_items(label, source, finder) else { continue };
            // Só as chaves Run aparecem vazias; as outras, só quando têm algo.
            if new.is_empty() && name != "Run" {
                continue;
            }
            let place = format!("{label}\\Software\\{node}Microsoft\\Windows\\CurrentVersion\\{name}");
            let group = data.group(place.as_str(), &["Registro", &place]);
            items.extend(new.into_iter().map(|item| (group, item)));
        }
    }
    add_group(data, items, &["Registro"], "Desativados na Configuração do Sistema (msconfig)", configured(finder));
    // RunOnceEx: uma subchave por etapa, com vários comandos em cada uma.
    for (view, node) in [(KEY_WOW64_64KEY, ""), (KEY_WOW64_32KEY, "Wow6432Node\\")] {
        let base = format!("{CURRENT}\\RunOnceEx");
        let Some(list) = open("HKLM", &base, view) else { continue };
        let mut new = Vec::new();
        for step in list.subkeys() {
            let path = format!("{base}\\{step}");
            let Some(key) = open("HKLM", &path, view) else { continue };
            for (value, kind, bytes) in key.values() {
                let command = reg_text(kind, &bytes);
                if value.is_empty() || command.is_empty() {
                    continue;
                }
                // "||arquivo.dll|função|argumentos" chama uma DLL; o resto é um programa.
                let found = match command.trim_start_matches('|').split_once('|') {
                    Some((library, _)) => finder.library(library, view == KEY_WOW64_32KEY),
                    None => finder.program(&command),
                };
                let registry = person::shown("HKLM", &path.replacen("Software\\", &format!("Software\\{node}"), 1));
                let item = Item::fixed(&registry, &format!("{step}{value}"), format!("{step} \\ {value}"), command, found, ONCE);
                new.push(own(item.changed_by(key.written()), "HKLM"));
            }
        }
        let place = format!("HKLM\\Software\\{node}Microsoft\\Windows\\CurrentVersion\\RunOnceEx");
        add_group(data, items, &["Registro"], &place, new);
    }
}

/// O que alguém desligou na Configuração do Sistema do Windows 7: ela tira a entrada do lugar e
/// a guarda aqui, com o dia em que fez isso. Depois dele, quem desliga é o Gerenciador de Tarefas.
fn configured(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for list in ["startupreg", "startupfolder"] {
        let base = format!("SOFTWARE\\Microsoft\\Shared Tools\\MSConfig\\{list}");
        for name in open("HKLM", &base, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{base}\\{name}");
            let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
            let (command, title) = (key.text("command"), key.text("item"));
            let found = finder.program(&command);
            // De onde saiu: a chave Run ou o atalho.
            let from = if list == "startupreg" { format!("{}\\{}", key.text("hkey"), key.text("key")) } else { key.text("path") };
            let mut item = Item::fixed(&person::shown("HKLM", &path), "msconfig", if title.is_empty() { name } else { title }, command, found, LOGON).note(from.trim_matches('\\'));
            (item.off, item.state) = (true, "Desativado pelo usuário".to_string());
            let part = |name: &str| key.dword(name).unwrap_or(0);
            item.disabled = clock([part("YEAR"), part("MONTH"), part("DAY"), part("HOUR"), part("MINUTE"), part("SECOND")]);
            out.push(item);
        }
    }
    out
}

/// Uma data em partes, já na hora daqui ("" se ela não existe).
fn clock([year, month, day, hour, minute, second]: [u32; 6]) -> String {
    let real = (2000..=9999).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day) && hour < 24 && minute < 60 && second < 60;
    if real { format!("{day:02}/{month:02}/{year} {hour:02}:{minute:02}:{second:02}") } else { String::new() }
}

/// O que é de outras contas: as pastas de todas, e o registro das que estão abertas (as
/// que têm sessão ou programa rodando). Abrir as outras seria mexer nos arquivos delas.
fn others(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    let links = Links::new();
    let people = person::others().into_iter().chain(["S-1-5-18", "S-1-5-19", "S-1-5-20"].map(|sid| (sid.to_string(), String::new())));
    for (sid, profile) in people {
        let label = person::label(&sid);
        let finder = &finder.of(&profile);
        let who = person::account(&sid);
        let category = ["Outros usuários", who.as_str()];
        if let Some(directory) = startup_folder(&label, &profile).filter(|_| !profile.is_empty()) {
            let new = folder_items(&label, &directory, &links, finder).into_iter().map(|item| own(item, &label)).collect();
            add_group(data, items, &category, &format!("{directory}\\"), new);
        }
        for source in RUN.into_iter().filter(|(view, ..)| *view == KEY_WOW64_64KEY) {
            let new = run_items(&label, source, finder).unwrap_or_default();
            add_group(data, items, &category, &titled(&label, &format!("{CURRENT}\\{}", source.1)), new);
        }
        let new = points::of_account(&label, finder).into_iter().map(|item| own(item, &label)).collect();
        add_group(data, items, &category, &format!("Logon do Windows — {}", person::shown(&label, "")), new);
    }
}

// --- Tarefas agendadas ------------------------------------------------------------

/// As tarefas agendadas (todas as pastas, ocultas incluídas).
fn tasks(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    use crate::schtasks::Action;
    let Ok(tasks) = crate::schtasks::list() else { return };
    let mut new = Vec::new();
    for task in tasks {
        let name = task.path.trim_start_matches('\\');
        let several = task.actions.len();
        // Uma tarefa sem ação também aparece.
        let actions = if several == 0 { vec![None] } else { task.actions.iter().map(Some).collect() };
        for (index, action) in actions.into_iter().enumerate() {
            let (mut command, mut found, mut note) = (String::new(), Found::default(), String::new());
            match action {
                Some(Action::Run { path, arguments, folder }) => {
                    command = format!("{path} {arguments}").trim().to_string();
                    let quoted = if path.starts_with('"') || is_network(path) { path.clone() } else { format!("\"{path}\"") };
                    found = finder.program(&format!("{quoted} {arguments}"));
                    if found.missing {
                        // Há quem escreva o comando inteiro no lugar do caminho.
                        found = Some(finder.program(path)).filter(|other| !other.missing).unwrap_or(found);
                    }
                    if !folder.is_empty() {
                        note = format!("começa em {folder}");
                    }
                }
                Some(Action::Class { id, data }) => {
                    let known = [KEY_WOW64_64KEY, KEY_WOW64_32KEY].into_iter().map(|view| (view, class(id, view))).find(|(_, class)| !class.server.is_empty());
                    let title = known.as_ref().map_or(String::new(), |(_, class)| class.title.clone());
                    if let Some((view, class)) = known {
                        found = finder.library(&class.server, view == KEY_WOW64_32KEY);
                        command = class.server;
                    }
                    note = ["chama uma classe COM".to_string(), title, id.clone(), data.clone()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                }
                Some(Action::Mail(to)) => note = format!("envia um e-mail para {to}"),
                Some(Action::Message(title)) => note = format!("mostra uma mensagem: {title}"),
                None => note = "sem ação".to_string(),
            }
            let place = if index == 0 { "x".to_string() } else { format!("x{}", index + 1) };
            let title = if index == 0 { name.to_string() } else { format!("{name} (ação {})", index + 1) };
            let mut item = Item::new(format!("task|{place}|tarefa|{}", task.path), title, command, found, &task.triggers).note(note);
            if several > 1 && index == 0 {
                item = item.note(format!("{several} ações, uma por linha"));
            }
            item.off = !task.enabled;
            (item.state, item.last, item.next, item.result) = (task.state.clone(), task.last_run.clone(), task.next_run.clone(), task.result.clone());
            (item.account, item.company, item.description) = (task.account.clone(), task.author.clone(), task.description.clone());
            item.details.extend(task.details.iter().cloned());
            item.weighs = task.triggers.contains(LOGON).then(String::new);
            // O arquivo da tarefa muda quando ela muda.
            item.changed = file_date(&format!("{}\\System32\\Tasks\\{name}", finder.windows));
            new.push(item);
        }
    }
    add_group(data, items, &[], "Tarefas agendadas", new);
}

// --- Aplicativos da Loja ----------------------------------------------------------

const APPS: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\SystemAppData";

/// O estado de uma tarefa de inicialização da Loja (`StartupTaskState`): ligada? e por quê.
fn store_state(state: u32) -> Option<(bool, &'static str)> {
    Some(match state {
        0 => (false, "Desativado"),
        1 => (false, "Desativado pelo usuário"),
        2 => (true, ""),
        3 => (false, "Desativado por política"),
        4 => (true, "Ativado por política"),
        _ => return None,
    })
}

fn store_tasks(data: &mut Data, items: &mut Vec<(usize, Item)>, apps: &[crate::programs::Package]) {
    let Some(list) = open("HKCU", APPS, KEY_WOW64_64KEY) else { return };
    let mut new = Vec::new();
    for family in list.subkeys() {
        let Some(app) = open("HKCU", &format!("{APPS}\\{family}"), KEY_WOW64_64KEY) else { continue };
        let package = apps.iter().find(|package| package.family.eq_ignore_ascii_case(&family) && !package.framework && !package.resource);
        let mut manifest = None;
        for task in app.subkeys() {
            let Some(key) = open("HKCU", &format!("{APPS}\\{family}\\{task}"), KEY_WOW64_64KEY) else { continue };
            // Só a subchave de uma tarefa tem um estado.
            let Some((state, (on, why))) = key.dword("State").and_then(|state| Some((state, store_state(state)?))) else { continue };
            let manifest = manifest.get_or_insert_with(|| package.map(|package| std::fs::read_to_string(format!("{}\\AppxManifest.xml", package.folder)).unwrap_or_default()).unwrap_or_default());
            let file = package.and_then(|package| Some(format!("{}\\{}", package.folder, startup_program(manifest, &task)?.replace('/', "\\"))));
            let found = file.map_or_else(Found::default, |file| Found { missing: !Path::new(&*crate::compat::native(&file)).is_file(), file });
            // Quem manda numa política não é a pessoa: sem caixa de seleção.
            let list = if state < 3 { "x" } else { "" };
            let name = package.map_or(family.as_str(), |package| package.name.as_str());
            let command = if found.file.is_empty() { family.clone() } else { found.file.clone() };
            let mut item = own(Item::new(format!("loja|{list}|{family}|{task}"), name, command, found, LOGON), "HKCU").note(task.as_str()).changed(key.written());
            (item.off, item.state) = (!on, why.to_string());
            item.company = package.map_or(String::new(), |package| package.publisher.clone());
            item.disabled = key.qword("LastDisabledTime").or(key.dword("LastDisabledTime").map(u64::from)).filter(|_| !on).map_or(String::new(), since_1970);
            new.push(item);
        }
    }
    add_group(data, items, &[], "Aplicativos da Loja", new);
}

/// Segundos desde 1970 em data e hora daqui; o que não é plausível fica vazio.
fn since_1970(seconds: u64) -> String {
    if !(1_300_000_000..=4_000_000_000).contains(&seconds) {
        return String::new();
    }
    process::local_time((seconds as i64 + 11_644_473_600) * 10_000_000)
}

/// O programa que uma tarefa de inicialização roda, segundo o manifesto do pacote.
fn startup_program(manifest: &str, task: &str) -> Option<String> {
    let mark = format!("TaskId=\"{task}\"");
    let at = manifest.find(&mark)?;
    manifest[..at].rfind("StartupTask")?;
    // O da extensão dela; sem um, o do aplicativo.
    let attribute = |tag: &str| {
        let from = manifest[..at].rfind(tag)?;
        let text = &manifest[from..from + manifest[from..].find('>')?];
        let value = &text[text.find("Executable=\"")? + "Executable=\"".len()..];
        Some(value[..value.find('"')?].to_string())
    };
    attribute(":Extension ").or_else(|| attribute("<Application ")).filter(|program| !program.is_empty())
}

// --- Eventos do WMI ---------------------------------------------------------------

type Instance = Vec<(String, String)>;

/// Um dado de uma instância do WMI.
fn field<'a>(instance: &'a Instance, name: &str) -> &'a str {
    instance.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map_or("", |(_, value)| value)
}

/// `\\.\root\x:Classe.Name="nome"` em (classe, nome).
fn reference(text: &str) -> Option<(String, String)> {
    let (class, name) = text.split_once(".Name=\"")?;
    let class = class.rsplit([':', '\\']).next()?;
    Some((class.to_lowercase(), name.strip_suffix('"')?.replace("\\\"", "\"").replace("\\\\", "\\").to_lowercase()))
}

/// Cada tipo de consumidor, o que ele faz e onde está o que ele roda.
const CONSUMERS: [(&str, &str, &[&str]); 5] = [
    ("CommandLineEventConsumer", "roda um programa", &["CommandLineTemplate", "ExecutablePath"]),
    ("ActiveScriptEventConsumer", "roda um script", &["ScriptFileName", "ScriptText"]),
    ("NTEventLogEventConsumer", "escreve no registro de eventos", &["SourceName"]),
    ("LogFileEventConsumer", "escreve num arquivo", &["Filename"]),
    ("SMTPEventConsumer", "manda um e-mail", &["ToLine"]),
];

/// As assinaturas permanentes: código que o próprio WMI roda quando algo acontece.
fn subscriptions(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    let mut new = Vec::new();
    for namespace in ["root\\subscription", "root\\default", "root\\cimv2"] {
        let ask = |class: &str| crate::wmi::query(namespace, &format!("SELECT * FROM {class}"), 500).unwrap_or_default();
        let consumers: Vec<_> = CONSUMERS.iter().flat_map(|kind| ask(kind.0).into_iter().map(move |instance| (kind, instance))).collect();
        if consumers.is_empty() {
            continue;
        }
        new.extend(consumer_items(namespace, &consumers, &ask("__EventFilter"), &ask("__FilterToConsumerBinding"), finder));
    }
    add_group(data, items, &["Sistema"], "Eventos do WMI — consumidores permanentes", new);
}

fn consumer_items(namespace: &str, consumers: &[(&(&str, &str, &[&str]), Instance)], filters: &[Instance], bindings: &[Instance], finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for ((class, does, sources), instance) in consumers {
        let name = field(instance, "Name");
        let me = (class.to_lowercase(), name.to_lowercase());
        // Sem uma ligação a um filtro, nada o chama.
        let queries: Vec<&str> = bindings
            .iter()
            .filter(|binding| reference(field(binding, "Consumer")).as_ref() == Some(&me))
            .filter_map(|binding| reference(field(binding, "Filter")))
            .filter_map(|(_, wanted)| filters.iter().find(|filter| field(filter, "Name").to_lowercase() == wanted))
            .map(|filter| field(filter, "Query"))
            .collect();
        let command = sources.iter().map(|source| field(instance, source)).find(|text| !text.trim().is_empty()).unwrap_or("");
        let command = command.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(1000).collect::<String>();
        let found = match *class {
            "CommandLineEventConsumer" => {
                let path = field(instance, "ExecutablePath");
                finder.program(if path.is_empty() { &command } else { path })
            }
            "ActiveScriptEventConsumer" if !field(instance, "ScriptFileName").is_empty() => finder.look(field(instance, "ScriptFileName"), "vbs", false),
            _ => Found::default(),
        };
        let creator: Vec<u8> = field(instance, "CreatorSID").split(", ").filter_map(|byte| byte.parse().ok()).collect();
        let mut item = Item::new(format!("fixo||wmi:{namespace}|{class}{name}"), name, command, found, &queries.join("; ")).ignored(queries.is_empty(), "Sem evento que o chame");
        item.account = person::name_of(&creator).unwrap_or_default();
        out.push(item.note(*does).note(field(instance, "ScriptingEngine")).note(namespace));
    }
    out
}

// --- Quanto pesa na partida -------------------------------------------------------

/// O que cada programa gastou nos primeiros 90 segundos do último logon, por conta: o
/// processador, em microssegundos, e o disco, em bytes. É a medida que o Windows faz para
/// o "impacto na inicialização"; o arquivo não é documentado, e só vale se for como se conhece.
fn weights() -> HashMap<String, HashMap<String, (u64, u64)>> {
    let folder = format!("{}\\System32\\WDI\\LogFiles\\StartupInfo\\", windows_directory());
    let mut newest: HashMap<String, (std::time::SystemTime, std::path::PathBuf)> = HashMap::new();
    let Ok(entries) = std::fs::read_dir(&*crate::compat::native(&folder)) else { return HashMap::new() };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some((sid, rest)) = name.split_once('_') else { continue };
        let Some(time) = entry.metadata().ok().filter(|data| data.len() < 16 << 20 && rest.to_lowercase().ends_with(".xml")).and_then(|data| data.modified().ok()) else { continue };
        if newest.get(sid).is_none_or(|(known, _)| *known < time) {
            newest.insert(sid.to_string(), (time, entry.path()));
        }
    }
    newest.into_iter().filter_map(|(sid, (_, file))| Some((sid, parse_weights(&decode(&std::fs::read(file).ok()?))))).collect()
}

/// UTF-16 com a marca do começo, ou UTF-8.
fn decode(bytes: &[u8]) -> String {
    match bytes.strip_prefix(&[0xFF, 0xFE]) {
        Some(wide) => String::from_utf16_lossy(&wide.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<_>>()),
        None => String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)).into_owned(),
    }
}

fn parse_weights(xml: &str) -> HashMap<String, (u64, u64)> {
    let mut out: HashMap<String, (u64, u64)> = HashMap::new();
    for process in xml.split("<Process ").skip(1) {
        let Some(name) = process.split_once("Name=\"").and_then(|(_, rest)| rest.split('"').next()) else { continue };
        // Só na unidade esperada: outra seria outro número.
        let amount = |tag: &str, unit: &str| -> Option<u64> {
            let (_, rest) = process.split_once(&format!("<{tag} "))?;
            let (attributes, rest) = rest.split_once('>')?;
            attributes.contains(&format!("Units=\"{unit}\"")).then(|| rest.split('<').next()?.trim().parse().ok())?
        };
        let (Some(cpu), Some(disk)) = (amount("CpuUsage", "us"), amount("DiskUsage", "bytes")) else { continue };
        let name = name.replace("&amp;", "&").replace("&apos;", "'").to_lowercase();
        let total = out.entry(name).or_default();
        (total.0, total.1) = (total.0.saturating_add(cpu), total.1.saturating_add(disk));
    }
    out
}

// --- Os níveis da árvore e os filtros ---------------------------------------------

/// O caminho da tarefa agendada de uma linha ("\Microsoft\Windows\…").
pub fn task_path(key: &str) -> Option<&str> {
    matches!(parts(key), ("task", ..)).then(|| parts(key).3)
}

/// O arquivo que a linha cita não existe.
pub fn lost(row: &Row) -> bool {
    row.cells.get(CELL_STATE).is_some_and(|state| state == MISSING) || row.cells.get(CELL_DETAILS).is_some_and(|details| details.starts_with("arquivo não encontrado"))
}

/// A tarefa terminou mal da última vez.
pub fn failed(row: &Row) -> bool {
    row.cells.get(CELL_RESULT).is_some_and(|result| crate::schtasks::failed(result))
}

/// O estado de um item: ativo ou não; `None` se não há como ligá-lo e desligá-lo
/// (RunOnce não tem lista de aprovação).
pub fn state(key: &str, cells: &[String]) -> Option<bool> {
    (!parts(key).1.is_empty()).then(|| cells.get(CELL_ACTIVE).is_some_and(|c| c == "Sim"))
}

// --- Ações ------------------------------------------------------------------------

/// As partes da chave de uma linha: "de quem|lista de aprovação|origem|nome".
fn parts(key: &str) -> (&str, &str, &str, &str) {
    let mut parts = key.splitn(4, '|');
    (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""))
}

/// De onde vem o item.
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Origin {
    /// Atalho ou arquivo numa pasta "Inicializar".
    Folder,
    /// Valor numa chave Run ou RunOnce.
    Registry,
    /// Tarefa agendada.
    Task,
    /// Extensão do shell.
    Extension,
    /// Tarefa de inicialização de um aplicativo da Loja.
    Store,
    /// Ponto de partida só de leitura (Winlogon, Internet Explorer, LSA…):
    /// a origem da chave é o caminho do registro.
    Fixed,
    /// Serviço ou driver automático: muda-se o tipo de inicialização dele.
    Service,
}

pub fn origin(key: &str) -> Origin {
    match parts(key) {
        ("task", ..) => Origin::Task,
        ("shellext", ..) => Origin::Extension,
        ("loja", ..) => Origin::Store,
        ("fixo", ..) => Origin::Fixed,
        ("servico", ..) => Origin::Service,
        (_, _, "pasta", _) => Origin::Folder,
        _ => Origin::Registry,
    }
}

/// O arquivo de um item das pastas "Inicializar".
pub fn link_file(key: &str) -> Option<String> {
    let (label, _, _, name) = parts(key);
    let profile = label.strip_prefix("HKU:").and_then(|sid| person::others().into_iter().find(|(known, _)| known == sid)).map_or(String::new(), |(_, profile)| profile);
    Some(format!("{}\\{name}", startup_folder(label, &profile)?))
}

/// O caminho da chave do registro em que o item mora, como o Editor do Registro o
/// escreve; `None` se ele não mora no registro.
pub fn registry_path(key: &str) -> Option<String> {
    let (label, _, source, name) = parts(key);
    match origin(key) {
        // As outras são de uma classe do WMI ou de um arquivo.
        Origin::Fixed => source.starts_with("HKEY_").then(|| source.to_string()),
        // As da lista de aprovação têm só o nome dela; as outras, a chave que as registra.
        Origin::Extension => Some(source.trim_start_matches(NARROW).to_string()).filter(|path| path.starts_with("HKEY_")),
        Origin::Service => Some(format!("HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\{name}")),
        Origin::Store => Some(person::shown("HKCU", &format!("{APPS}\\{source}\\{name}"))),
        Origin::Registry => {
            let (node, name) = source.strip_prefix("Wow6432Node\\").map_or(("", source), |name| ("Wow6432Node\\", name));
            Some(person::shown(label, &format!("Software\\{node}Microsoft\\Windows\\CurrentVersion\\{name}")))
        }
        _ => None,
    }
}

pub fn explain(code: u32) -> String {
    match code {
        2 => "A entrada não existe mais.".to_string(),
        5 => "Acesso negado: o que vale para todos os usuários (HKLM) só pode ser alterado como administrador.".to_string(),
        _ => format!("Não foi possível gravar no registro (erro {code})."),
    }
}

/// Abre uma chave para escrever, na raiz de quem é a entrada.
fn writable(label: &str, path: &str, view: REG_SAM_FLAGS, create: bool) -> Result<Key, String> {
    let (root, path) = person::place(label, path);
    let (path, access) = (wide(&path), KEY_SET_VALUE | view);
    let mut handle = HKEY::default();
    let status = unsafe {
        if create {
            RegCreateKeyExW(root, PCWSTR(path.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, access, None, &mut handle, None)
        } else {
            RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, access, &mut handle)
        }
    };
    if status.is_err() { Err(explain(status.0)) } else { Ok(Key::own(handle)) }
}

fn write(key: &Key, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<(), String> {
    let status = unsafe { RegSetValueExW(key.raw(), PCWSTR(wide(name).as_ptr()), None, kind, Some(data)) };
    if status.is_err() { Err(explain(status.0)) } else { Ok(()) }
}

fn erase(key: &Key, name: &str) -> Result<(), String> {
    let status = unsafe { RegDeleteValueW(key.raw(), PCWSTR(wide(name).as_ptr())) };
    if status.is_err() { Err(explain(status.0)) } else { Ok(()) }
}

/// Liga ou desliga um item de inicialização do jeito que o Gerenciador de
/// Tarefas faz: marcando-o em `Explorer\StartupApproved`. O item em si (o
/// atalho ou o valor em Run) não é apagado.
pub fn set(key: &str, enabled: bool) -> Result<(), String> {
    let (label, list, source, name) = parts(key);
    match origin(key) {
        // Tarefas agendadas são ligadas e desligadas no próprio Agendador.
        Origin::Task => return crate::schtasks::set_enabled(name, enabled),
        Origin::Extension => return set_extension(list, name, enabled),
        Origin::Store if !list.is_empty() => {
            // Os estados 1 (desligada pela pessoa) e 2 (ligada), como nas Configurações.
            let task = writable("HKCU", &format!("{APPS}\\{source}\\{name}"), KEY_WOW64_64KEY, false)?;
            write(&task, "State", REG_DWORD, &(if enabled { 2u32 } else { 1 }).to_le_bytes())?;
            if enabled {
                return write(&task, "UserEnabledStartupOnce", REG_DWORD, &1u32.to_le_bytes());
            }
            // O formato da data não é documentado: ela só é atualizada se já existe, como está.
            let seconds = (now() / 10_000_000 - 11_644_473_600) as u64;
            return match open("HKCU", &format!("{APPS}\\{source}\\{name}"), KEY_WOW64_64KEY).and_then(|key| key.value("LastDisabledTime")).map(|(kind, _)| REG_VALUE_TYPE(kind)) {
                Some(REG_DWORD) => write(&task, "LastDisabledTime", REG_DWORD, &(seconds as u32).to_le_bytes()),
                Some(REG_QWORD) => write(&task, "LastDisabledTime", REG_QWORD, &seconds.to_le_bytes()),
                _ => Ok(()),
            };
        }
        Origin::Service => return Err("Um serviço ou driver se desliga pelo tipo de inicialização dele, no botão direito.".to_string()),
        Origin::Folder | Origin::Registry if !list.is_empty() && !name.is_empty() => {}
        _ => return Err("Os itens de RunOnce rodam uma única vez; não há como desativá-los por aqui.".to_string()),
    }
    // 02 = ativo; 03 = desativado, seguido de quando foi desligado (FILETIME).
    let mut data = [0u8; 12];
    data[0] = if enabled { 2 } else { 3 };
    if !enabled {
        data[4..].copy_from_slice(&now().to_le_bytes());
    }
    write(&writable(label, &format!("{CURRENT}\\Explorer\\StartupApproved\\{list}"), KEY_WOW64_64KEY, true)?, name, REG_BINARY, &data)
}

/// Liga ou desliga uma extensão do shell pela lista de bloqueio do Windows
/// (`Shell Extensions\Blocked`): o Explorer deixa de carregar as extensões que
/// estão nela. A extensão em si continua registrada. Vale para as janelas do
/// Explorer abertas depois da mudança. As duas visões do registro têm cada uma a
/// sua lista: a de 32 bits é a que leem os programas de 32 bits.
fn set_extension(label: &str, clsid: &str, enabled: bool) -> Result<(), String> {
    const VIEWS: [REG_SAM_FLAGS; 2] = [KEY_WOW64_64KEY, KEY_WOW64_32KEY];
    const BLOCKED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked";
    if !enabled {
        // O dado é só um rótulo; o que vale é o nome do valor.
        let data: Vec<u8> = wide("Explore your System").iter().flat_map(|unit| unit.to_le_bytes()).collect();
        for view in VIEWS {
            write(&writable(label, BLOCKED, view, true)?, clsid, windows::Win32::System::Registry::REG_SZ, &data)?;
        }
        return Ok(());
    }
    // Sai da lista de bloqueio onde quer que esteja.
    for (label, view) in ["HKCU", "HKLM"].into_iter().flat_map(|label| VIEWS.map(|view| (label, view))) {
        if open(label, BLOCKED, view).is_some_and(|key| key.values().iter().any(|(name, ..)| name.eq_ignore_ascii_case(clsid))) {
            erase(&writable(label, BLOCKED, view, false)?, clsid)?;
        }
    }
    Ok(())
}

/// Tira um item da inicialização de vez: apaga o valor do registro, manda o
/// atalho para a Lixeira ou exclui a tarefa agendada.
pub fn delete(key: &str) -> Result<(), String> {
    let (label, list, source, name) = parts(key);
    match origin(key) {
        Origin::Extension => Err("Extensões do shell não são excluídas por aqui: desative-a, ou desinstale o programa que a registrou.".to_string()),
        Origin::Store | Origin::Fixed | Origin::Service => Err("Este ponto de partida não é excluído por aqui: o Windows ou o programa dono depende da entrada. Abra-o no Editor do Registro.".to_string()),
        Origin::Task => match crate::actions::run_hidden(&format!("schtasks.exe /delete /tn \"{name}\" /f"), 20)? {
            0 => Ok(()),
            _ => Err("O Agendador de Tarefas recusou a exclusão: a tarefa pede permissão de administrador ou não existe mais.".to_string()),
        },
        Origin::Folder => {
            let file = link_file(key).ok_or("A pasta Inicializar não foi encontrada.")?;
            crate::actions::recycle(&file)
        }
        Origin::Registry => {
            let (view, value) = source.strip_prefix("Wow6432Node\\").map_or((KEY_WOW64_64KEY, source), |value| (KEY_WOW64_32KEY, value));
            erase(&writable(label, &format!("{CURRENT}\\{value}"), view, false)?, name)?;
            // A marca de ligado/desligado que sobraria sem dono.
            if !list.is_empty()
                && let Ok(approved) = writable(label, &format!("{CURRENT}\\Explorer\\StartupApproved\\{list}"), KEY_WOW64_64KEY, false)
            {
                let _ = erase(&approved, name);
            }
            Ok(())
        }
    }
}

/// Roda agora o que a linha roda.
pub fn run(key: &str, command: &str) -> Result<(), String> {
    match origin(key) {
        Origin::Task => crate::actions::task_run(parts(key).3),
        // O atalho em si, para valerem os parâmetros e a pasta dele.
        Origin::Folder => crate::actions::open_path(&link_file(key).ok_or("A pasta Inicializar não foi encontrada.")?),
        Origin::Registry => crate::sections::launch(command),
        Origin::Extension | Origin::Fixed | Origin::Store | Origin::Service => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chave_diz_de_onde_e_de_quem() {
        let kinds = [("HKCU|Run|Run|X", Origin::Registry), ("HKLM|StartupFolder|pasta|x.lnk", Origin::Folder), ("task|x2|tarefa|\\X", Origin::Task), ("shellext|HKLM|clsid|{0}", Origin::Extension), ("loja|x|F|T", Origin::Store), ("fixo||HKEY_LOCAL_MACHINE\\X|Shell", Origin::Fixed)];
        for (key, kind) in kinds {
            assert_eq!(origin(key), kind, "{key}");
        }
        assert_eq!(registry_path("fixo||HKEY_LOCAL_MACHINE\\X|Shell").as_deref(), Some("HKEY_LOCAL_MACHINE\\X"));
        assert_eq!(registry_path("shellext|HKLM|32:HKEY_LOCAL_MACHINE\\X|{0}").as_deref(), Some("HKEY_LOCAL_MACHINE\\X"));
        assert_eq!(registry_path("shellext|HKLM|clsid|{0}"), None);
        assert_eq!(registry_path("fixo||wmi:root\\subscription|X"), None);
        assert_eq!(registry_path("HKLM|Run32|Wow6432Node\\Run|X").as_deref(), Some(r"HKEY_LOCAL_MACHINE\Software\Wow6432Node\Microsoft\Windows\CurrentVersion\Run"));
        assert_eq!(registry_path("HKU:S-1-5-21-9|Run|Run|X").as_deref(), Some(r"HKEY_USERS\S-1-5-21-9\Software\Microsoft\Windows\CurrentVersion\Run"));
        assert_eq!((task_path("task|x2|tarefa|\\A\\B"), task_path("HKCU|Run|Run|X")), (Some("\\A\\B"), None));
        // Sem lista de aprovação, a linha não tem caixa de seleção, nem como ser excluída a fixa.
        assert_eq!(state("fixo||X|Shell", &[]), None);
        assert_eq!(state("HKCU|Run|Run|X", &["X".into(), "Sim".into()]), Some(true));
        assert!(delete("fixo||X|Shell").is_err() && delete("loja|x|F|T").is_err() && set("HKLM||RunOnce|X", false).is_err());
    }

    #[test]
    fn quando_foi_desativado() {
        let at = |first: u8, time: i64| [&[first, 0, 0, 0][..], &time.to_le_bytes()].concat();
        assert_eq!(disabled_at(&at(2, 0)), None);
        assert_eq!(disabled_at(&at(6, 133_000_000_000_000_000)), None);
        assert!(disabled_at(&at(3, 133_000_000_000_000_000)).is_some_and(|text| text.contains("/2022")));
        // Data impossível ou ausente: desativado, sem dizer quando.
        for wrong in [at(3, 0), at(3, i64::MAX), at(3, -1), vec![3], vec![9, 0, 0]] {
            assert_eq!(disabled_at(&wrong).as_deref(), Some(""));
        }
        assert_eq!(disabled_at(&[]), None);
        assert_eq!((since_1970(0), since_1970(u64::MAX)), (String::new(), String::new()));
        assert!(since_1970(1_700_000_000).contains("11/2023"));
    }

    #[test]
    fn tarefa_da_loja() {
        let manifest = r#"<Package><Applications><Application Id="App" Executable="app.exe" EntryPoint="x"><Extensions>
            <uap5:Extension Category="windows.startupTask" Executable="sub\inicio.exe" EntryPoint="y"><uap5:StartupTask TaskId="Um" Enabled="true"/></uap5:Extension>
            </Extensions></Application><Application Id="B" Executable="b.exe"><Extensions><desktop:Extension Category="windows.startupTask"><desktop:StartupTask TaskId="Dois"/></desktop:Extension></Extensions></Application></Applications></Package>"#;
        assert_eq!(startup_program(manifest, "Um").as_deref(), Some("sub\\inicio.exe"));
        assert_eq!(startup_program(manifest, "Dois").as_deref(), Some("b.exe"));
        assert_eq!(startup_program(manifest, "Tres"), None);
        assert_eq!((store_state(1), store_state(2), store_state(9)), (Some((false, "Desativado pelo usuário")), Some((true, "")), None));
    }

    #[test]
    fn consumidores_do_wmi() {
        let instance = |fields: &[(&str, &str)]| fields.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect::<Instance>();
        assert_eq!(reference(r#"\\PC\root\subscription:__EventFilter.Name="A \"b\"""#), Some(("__eventfilter".into(), "a \"b\"".into())));
        assert_eq!(reference("x"), None);
        let consumers = [(&CONSUMERS[0], instance(&[("Name", "Atualiza"), ("CommandLineTemplate", "X:\\nada.exe  -a"), ("CreatorSID", "1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0")])), (&CONSUMERS[1], instance(&[("Name", "Solto"), ("ScriptText", "a\nb")]))];
        let filters = [instance(&[("Name", "F"), ("Query", "select * from X")])];
        let bindings = [instance(&[("Consumer", r#"CommandLineEventConsumer.Name="Atualiza""#), ("Filter", r#"__EventFilter.Name="F""#)])];
        let items = consumer_items("root\\subscription", &consumers, &filters, &bindings, &Finder::new());
        assert_eq!((items[0].when.as_str(), items[0].off, items[0].command.as_str(), items[0].found.missing), ("select * from X", false, "X:\\nada.exe -a", true));
        assert_eq!((items[1].off, items[1].state.as_str(), items[1].command.as_str()), (true, "Sem evento que o chame", "a b"));
        assert_eq!(registry_path(&items[0].key), None);
    }

    #[test]
    fn peso_na_partida() {
        let xml = r#"<StartupData><Process Name="C:\X\A.exe" PID="1"><DiskUsage Units="bytes">2048</DiskUsage><CpuUsage Units="us">1500000</CpuUsage></Process>
            <Process Name="C:\X\a.exe" PID="2"><DiskUsage Units="bytes">1024</DiskUsage><CpuUsage Units="us">500000</CpuUsage></Process>
            <Process Name="C:\Y.exe" PID="3"><DiskUsage Units="KB">1</DiskUsage><CpuUsage Units="us">1</CpuUsage></Process><Process PID="4"></Process></StartupData>"#;
        let read = parse_weights(xml);
        assert_eq!(read.get("c:\\x\\a.exe"), Some(&(2_000_000, 3072)));
        assert_eq!(read.len(), 1, "outra unidade é recusada");
        let wide: Vec<u8> = [0xFFu8, 0xFE].into_iter().chain("á<".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!((decode(&wide), decode("á".as_bytes())), ("á<".to_string(), "á".to_string()));
    }

    #[test]
    fn impacto_e_processos() {
        assert_eq!([impact(1_000_001, 0), impact(0, 4 << 20), impact(1_000_000, 0), impact(300_000, 0), impact(0, 300 << 10), impact(299_999, 1024)], ["Alto", "Alto", "Médio", "Médio", "Médio", "Baixo"]);
        assert_eq!((pids_text(&[4, 80]).as_str(), pids_text(&[1, 2, 3, 4, 5, 6, 7, 8]).as_str()), ("4, 80", "1, 2, 3, 4, 5, 6 e mais 2"));
        let mut row = Row { cells: vec![String::new(); CELLS], ..Default::default() };
        assert!(!is_running(&row));
        row.cells[CELL_RUNNING] = "4512, 80".into();
        assert_eq!(pid(&row.cells), 4512);
        assert_eq!((clock([2014, 3, 9, 8, 5, 0]).as_str(), clock([0; 6]).as_str(), clock([2014, 13, 1, 0, 0, 0]).as_str()), ("09/03/2014 08:05:00", "", ""));
    }

    #[test]
    fn arquivo_de_um_comando() {
        let folder = std::env::temp_dir().join("eys teste, achar");
        let _ = std::fs::create_dir_all(&folder);
        let (program, library) = (folder.join("um programa.exe"), folder.join("lib.dll"));
        std::fs::write(&program, "x").unwrap();
        std::fs::write(&library, "x").unwrap();
        let (program, library) = (program.to_string_lossy().into_owned(), library.to_string_lossy().into_owned());
        let finder = Finder::new();
        let there = |file: &str| Found { file: file.to_string(), missing: false };
        assert_eq!(finder.program(&format!("\"{program}\" /x")), there(&program));
        assert_eq!(finder.program(&format!("{program} /x -y")), there(&program), "sem aspas");
        assert_eq!(finder.program(&format!("\\??\\{program}")), there(&program));
        assert_eq!(finder.program(&format!("rundll32.exe \"{library}\",Entrada 1")), there(&library));
        assert_eq!(finder.program(program.trim_end_matches(".exe")), there(&program));
        assert_eq!(finder.program("\"C:\\não existe\\a.exe\" /x"), Found { file: "C:\\não existe\\a.exe".into(), missing: true });
        // À rede não se pergunta, e o que não é caminho não vira um.
        assert!(!finder.program(r"\\servidor\x\a.exe /b").missing);
        assert_eq!(finder.program("  "), Found::default());
        assert!(is_network(r"\\?\UNC\s\x") && !is_network(r"\\?\C:\x") && !is_network("C:\\x"));
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn execucoes_desta_maquina() {
        let data = section(Vec::new());
        assert!(data.rows.iter().all(|row| row.cells.len() == CELLS && row.group < data.groups.len()));
        let mut keys: Vec<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count, "cada linha tem a sua chave");
        for row in &data.rows {
            println!("{} | {}", data.groups[row.group], row.cells.join(" | "));
        }
    }
}
