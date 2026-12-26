//! A página "Arquivos abertos": o que cada processo mantém aberto, de quem é o programa, o que os
//! outros ainda conseguem fazer com o arquivo e quem o está segurando.
//!
//! As aberturas vêm de `handles.rs` e `objects.rs`; aqui elas viram linhas. `lock.rs` pergunta
//! pelo que está preso, `net.rs` pelo que outros computadores abriram daqui, e `who.rs` é a caixa
//! "Quem está usando", que também se abre pelo menu do Explorer (`shell.rs`).

mod lock;
mod net;
pub mod shell;
pub mod who;

use std::collections::{HashMap, HashSet};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW};
use windows::core::{PCWSTR, w};

use crate::handles::Kind;
use crate::lang::localized;
use crate::perf::thousands;
use crate::process;
use crate::sections::{Data, Row};
use crate::whose::Program;

pub use lock::Lock;

// --- As colunas ------------------------------------------------------------------------------------

pub const PATH: usize = 3;
pub const STATE: usize = 8;
pub const COMPANY: usize = 11;
pub const USER: usize = 13;
pub const PROGRAM: usize = 16;
pub const VERDICT: usize = 18;
pub const SIGNER: usize = 19;
pub const SHARED: usize = 22;
pub const LOCK: usize = 23;
pub const DRIVE: usize = 33;
const COLUMNS: usize = 34;

/// O começo da terceira parte da chave de um arquivo que só está mapeado, dos que o próprio
/// Windows mapeia em quase todo processo (fontes, tabelas de idioma: esses, só a pedido) e dos
/// que outro computador abriu.
const MAPPED: &str = "Mapped:";
const MAPPED_BY_WINDOWS: &str = "Shared:";
const REMOTE: &str = "Remote:";
const DELETED: &str = "Apagado: some quando for fechado";
const CURRENT: &str = "É a pasta atual do programa";

const MINE: &str = "Este programa";
const MAYBE: &str = "Este ou outro dos que o usam";
const ANOTHER: &str = "Outro programa";
const UNSEEN: &str = "Um programa que não se deixa consultar";

/// Os assuntos da página, na árvore.
const SUBJECTS: [&str; 6] = ["Arquivos e pastas", "Arquivos mapeados na memória", "Dispositivos", "Pipe", "Abertos por outros computadores", "Outros objetos"];

/// O tipo do objeto de uma linha que não é de arquivo nem de pasta.
pub fn object_kind(row: &Row) -> Option<&str> {
    kind_of(&row.key).filter(|kind| !kind.starts_with(MAPPED) && !kind.starts_with(REMOTE))
}

fn kind_of(key: &str) -> Option<&str> {
    key.splitn(3, ':').nth(2)
}

/// Em que assunto fica uma linha.
pub fn subject(row: &Row) -> (usize, &'static str) {
    let place = match kind_of(&row.key) {
        // A porta serial é um arquivo na chave: só o tipo a distingue.
        None => 2 * usize::from(row.cells.get(2).is_some_and(|kind| kind == Kind::Serial.text())),
        Some("Device") => 2,
        Some("Pipe") => 3,
        Some(kind) if kind.starts_with(MAPPED) || kind.starts_with(MAPPED_BY_WINDOWS) => 1,
        Some(kind) if kind.starts_with(REMOTE) => 4,
        Some(_) => 5,
    };
    (place, SUBJECTS[place])
}

/// Um arquivo já apagado que ainda ocupa espaço, por estar aberto.
pub fn deleted(row: &Row) -> bool {
    row.cells.get(STATE).is_some_and(|text| text == DELETED)
}

/// Um arquivo com que os outros programas não conseguem fazer tudo.
pub fn held(row: &Row) -> bool {
    row.cells.get(LOCK).is_some_and(|text| !text.is_empty() && text != Lock::Free.text())
}

/// Aberto em mais de um programa ao mesmo tempo.
pub fn shared(row: &Row) -> bool {
    row.cells.get(SHARED).is_some_and(|text| !text.is_empty())
}

/// O caminho de um arquivo ou de uma pasta, se é isso que a linha mostra.
pub fn file_of(key: &str, cells: &[String]) -> Option<String> {
    let disk = match kind_of(key) {
        None => cells.get(2).is_some_and(|kind| kind != Kind::Serial.text()),
        Some(kind) => [MAPPED, MAPPED_BY_WINDOWS, REMOTE].iter().any(|start| kind.starts_with(start)),
    };
    cells.get(PATH).filter(|path| disk && !path.is_empty()).cloned()
}

/// A linha tem o que fechar (o que só está mapeado, não).
pub fn closable(key: &str) -> bool {
    key.split(':').nth(1).is_some_and(|handle| handle != "0") || kind_of(key).is_some_and(|kind| kind.starts_with(REMOTE))
}

// --- Os programas ----------------------------------------------------------------------------------

/// O que se sabe de quem abriu, uma pergunta por processo.
#[derive(Default)]
struct Programs {
    known: HashMap<u32, (String, String, Program)>,
    owners: Option<HashMap<u32, String>>,
    /// O nome dos que não se deixam abrir.
    names: Option<HashMap<u32, String>>,
    services: Option<HashMap<u32, Vec<String>>>,
}

impl Programs {
    /// O nome, o caminho e o resto.
    fn get(&mut self, pid: u32) -> &(String, String, Program) {
        let (owners, names) = (&mut self.owners, &mut self.names);
        self.known.entry(pid).or_insert_with(|| {
            let path = process::image(pid).0.unwrap_or_default();
            let name = if path.is_empty() { names.get_or_insert_with(process::names).get(&pid).cloned().unwrap_or_default() } else { path.rsplit('\\').next().unwrap_or("").to_string() };
            let program = crate::whose::read(pid, &path, owners);
            (name, path, program)
        })
    }

    fn name(&mut self, pid: u32) -> String {
        self.get(pid).0.clone()
    }

    fn label(&mut self, pid: u32) -> String {
        format!("{} ({pid})", self.name(pid))
    }

    fn services(&mut self, pid: u32) -> String {
        let services = self.services.get_or_insert_with(crate::journal::services_by_process);
        services.get(&pid).map_or(String::new(), |names| names.join(", "))
    }

    /// As colunas do programa, da `COMPANY` em diante.
    fn cells(&mut self, pid: u32) -> [String; SHARED - COMPANY - 2] {
        let services = self.services(pid);
        let (_, path, program) = self.get(pid);
        [program.company.clone(), program.description.clone(), program.user.clone(), program.integrity.to_string(), program.command.clone(), path.clone(), services, String::new(), String::new()]
    }
}

/// Os serviços que moram em cada processo, para dizer o que para junto.
pub fn services_in(pid: u32) -> Vec<String> {
    crate::journal::services_by_process().remove(&pid).unwrap_or_default()
}

// --- Os textos -------------------------------------------------------------------------------------

/// Como o arquivo foi aberto (FILE_WRITE_THROUGH, FILE_SEQUENTIAL_ONLY… de ntifs.h).
fn mode_text(mode: u32) -> String {
    const KNOWN: [(u32, &str); 4] = [(0x1000, "Some ao ser fechado"), (0x2, "Grava direto no disco"), (0x8, "Sem o cache do Windows"), (0x4, "Lê do começo ao fim")];
    KNOWN.iter().filter(|(bit, _)| mode & bit != 0).map(|(_, text)| *text).collect::<Vec<_>>().join(", ")
}

/// Os atributos que dizem algo: "normal", "pasta" e "a arquivar" quase todos têm.
fn attributes_text(attributes: u32) -> String {
    const KNOWN: [(u32, &str); 10] = [
        (0x1, "Somente leitura"), (0x2, "Oculto"), (0x4, "Do sistema"), (0x100, "Temporário"), (0x200, "Esparso"), (0x400, "Link ou ponto de junção"), (0x800, "Compactado"), (0x4000, "Criptografado"),
        // OFFLINE, RECALL_ON_OPEN e RECALL_ON_DATA_ACCESS: o conteúdo não está aqui.
        (0x1000 | 0x4_0000 | 0x40_0000, "Só na nuvem"),
        (0x2000, "Fora da pesquisa"),
    ];
    KNOWN.iter().filter(|(bits, _)| attributes & bits != 0).map(|(_, text)| *text).collect::<Vec<_>>().join(", ")
}

pub fn marks_text(inherited: bool, guarded: bool) -> String {
    [(inherited, "Passa aos programas que ele abre"), (guarded, "Protegido contra fechamento")].iter().filter(|(on, _)| *on).map(|(_, text)| *text).collect::<Vec<_>>().join(", ")
}

/// O nome, a extensão e a unidade de um caminho.
fn parts(path: &str, folder: bool) -> [String; 3] {
    let name = path.trim_end_matches('\\').rsplit('\\').next().unwrap_or("");
    let extension = name.rsplit_once('.').filter(|(stem, _)| !folder && !stem.is_empty()).map_or(String::new(), |(_, extension)| extension.to_lowercase());
    let drive = match path.as_bytes() {
        [_, b':', ..] => path[..2].to_uppercase(),
        // Numa pasta de rede, o servidor e o nome repartido.
        [b'\\', b'\\', ..] => path.splitn(5, '\\').take(4).collect::<Vec<_>>().join("\\"),
        _ => String::new(),
    };
    [name.to_string(), extension, drive]
}

fn count(copies: u32) -> String {
    if copies == 0 { String::new() } else { thousands(copies as u64) }
}

// --- Quem segura o quê -----------------------------------------------------------------------------

/// Quem usa cada arquivo.
#[derive(Default)]
struct Use {
    pids: Vec<u32>,
    /// Os que participam da partilha: quem só pergunta pelos atributos não impede ninguém, e o que
    /// está só mapeado já soltou o arquivo.
    suspects: Vec<u32>,
}

fn add(list: &mut Vec<u32>, pid: u32) {
    if !list.contains(&pid) {
        list.push(pid);
    }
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

// --- A página --------------------------------------------------------------------------------------

/// O que cada processo mantém aberto: arquivos, pastas, dispositivos, pipes e os outros objetos.
pub fn section(pids: Vec<u32>) -> Data {
    let mut programs = Programs::default();
    let (files, stats) = crate::handles::open_files_stats(None);
    let (mut uses, mut folders) = (HashMap::<String, Use>::new(), HashSet::new());
    for file in files.iter().filter(|file| matches!(file.kind, Kind::File | Kind::Folder)) {
        let known = uses.entry(file.path.to_lowercase()).or_default();
        add(&mut known.pids, file.pid);
        if takes_part(file.access) {
            add(&mut known.suspects, file.pid);
        }
        if file.kind == Kind::Folder {
            folders.insert(file.pid);
        }
    }
    // Um arquivo mapeado está em uso mesmo sem identificador: sem estes, "ninguém o usa" seria engano.
    let windows = std::env::var("SystemRoot").unwrap_or_default().to_lowercase() + "\\";
    let mut mapped = Vec::new();
    for pid in pids {
        for (path, protection, size) in crate::memory::mapped_files(pid) {
            let known = uses.entry(path.to_lowercase()).or_default();
            if !known.pids.contains(&pid) {
                known.pids.push(pid);
                mapped.push((pid, path, protection, size));
            }
        }
    }
    let mut paths: HashMap<String, String> = files.iter().filter(|file| matches!(file.kind, Kind::File | Kind::Folder) && !file.deleted).map(|file| (file.path.to_lowercase(), file.path.clone())).collect();
    paths.extend(mapped.iter().filter(|(_, path, ..)| !path.to_lowercase().starts_with(&windows)).map(|(_, path, ..)| (path.to_lowercase(), path.clone())));
    let (locks, late) = lock::test_all(paths.values().cloned().collect());
    // De um arquivo preso interessa saber de todos, inclusive de quem não se deixa consultar.
    let blocked = locks.iter().filter(|(_, lock)| lock.blocks()).filter_map(|(key, _)| paths.get(key).cloned()).collect();
    for (path, pids) in lock::users_of(blocked) {
        let known = uses.entry(path).or_default();
        for pid in pids {
            if !known.pids.contains(&pid) {
                known.pids.push(pid);
                known.suspects.push(pid);
            }
        }
    }
    let current: HashMap<u32, String> = folders.into_iter().filter_map(|pid| Some((pid, current_folder(pid)?))).collect();
    // As colunas de um arquivo que dependem dos outros programas.
    let others = |programs: &mut Programs, path: &str, pid: u32, mapped: bool| -> [String; 3] {
        let key = path.to_lowercase();
        let known = uses.get(&key);
        let rest: Vec<u32> = known.map_or(Vec::new(), |known| known.pids.iter().copied().filter(|other| *other != pid).collect());
        let names = rest.into_iter().map(|other| programs.label(other)).collect::<Vec<_>>().join(", ");
        let Some(mut lock) = locks.get(&key).copied() else { return [names, String::new(), String::new()] };
        let mut by = if lock.blocks() { holder(known.map_or(&[], |known| &known.suspects), pid) } else { "" };
        if mapped && !lock.blocks() {
            (lock, by) = (Lock::Mapped, MINE);
        }
        [names, lock.text().to_string(), by.to_string()]
    };
    let mut rows = Vec::new();
    for file in files {
        let disk = matches!(file.kind, Kind::File | Kind::Folder);
        let mut cells = vec![
            programs.name(file.pid),
            file.pid.to_string(),
            file.kind.text().to_string(),
            file.path.clone(),
            crate::objects::access_text(file.kind.rights(), file.access),
            file.size.map_or(String::new(), |size| thousands(size.div_ceil(1024))),
            file.position.map_or(String::new(), |at| thousands(at / 1024)),
            format!("0x{:X}", file.handle),
            if file.deleted {
                DELETED.to_string()
            } else if file.kind == Kind::Folder && current.get(&file.pid).is_some_and(|folder| folder.eq_ignore_ascii_case(file.path.trim_end_matches('\\'))) {
                CURRENT.to_string()
            } else {
                String::new()
            },
            process::local_time(file.modified),
            file.other_end.map_or(String::new(), |pid| programs.label(pid)),
        ];
        cells.extend(programs.cells(file.pid));
        cells.extend([count(file.copies), marks_text(file.inherited, file.guarded)]);
        if disk {
            cells.extend(others(&mut programs, &file.path, file.pid, false));
            cells.extend([
                mode_text(file.mode),
                attributes_text(file.attributes),
                process::local_time(file.created),
                process::local_time(file.accessed),
                file.allocated.map_or(String::new(), |size| thousands(size.div_ceil(1024))),
                if file.names == 0 { String::new() } else { file.names.to_string() },
            ]);
            cells.extend(parts(&file.path, file.kind == Kind::Folder));
        }
        rows.push(Row {
            // O tipo no fim da chave é o que separa os outros objetos dos arquivos.
            key: if disk || file.kind == Kind::Serial { format!("{}:{}", file.pid, file.handle) } else { format!("{}:{}:{:?}", file.pid, file.handle, file.kind) },
            cells,
            icon: if disk { file.path } else { String::new() },
            group: 0,
        });
    }
    for (pid, path, protection, size) in mapped {
        let own = path.to_lowercase().starts_with(&windows);
        let mut cells = vec![String::new(); COLUMNS];
        cells[0] = programs.name(pid);
        cells[1] = pid.to_string();
        cells[2] = "Arquivo mapeado".to_string();
        cells[PATH] = path.clone();
        cells[4] = crate::memory::protection_text(protection).to_string();
        cells[5] = thousands((size as u64).div_ceil(1024));
        cells[COMPANY..SHARED - 2].clone_from_slice(&programs.cells(pid));
        cells[SHARED..SHARED + 3].clone_from_slice(&others(&mut programs, &path, pid, true));
        cells[DRIVE - 2..].clone_from_slice(&parts(&path, false));
        rows.push(Row { key: format!("{pid}:0:{}{path}", if own { MAPPED_BY_WINDOWS } else { MAPPED }), cells, icon: path, group: 0 });
    }
    for file in net::list() {
        let mut cells = vec![String::new(); COLUMNS];
        cells[0] = programs.name(4);
        cells[1] = "4".to_string();
        cells[2] = "Aberto pela rede".to_string();
        cells[PATH] = file.path.clone();
        cells[4] = file.access();
        cells[STATE] = if file.locks > 0 { format!("{} partes travadas", file.locks) } else { String::new() };
        cells[USER] = file.user.clone();
        cells[DRIVE - 2..].clone_from_slice(&parts(&file.path, false));
        rows.push(Row { key: format!("4:0:{REMOTE}{}", file.id), cells, icon: file.path, group: 0 });
    }
    let mut note = partial(&stats);
    if late {
        note.push("alguns arquivos não responderam se estão presos".to_string());
    }
    match crate::objects::list(None) {
        Some(found) => {
            if found.cut {
                note.push("há mais objetos do que cabe mostrar".to_string());
            }
            for object in found.objects {
                let access = crate::objects::access_text(&object.kind, object.access);
                let mut cells = vec![programs.name(object.pid), object.pid.to_string(), crate::objects::kind_text(&object.kind).to_string(), object.name, access, String::new(), String::new(), format!("0x{:X}", object.handle), String::new(), String::new(), String::new()];
                cells.extend(programs.cells(object.pid));
                cells.extend([count(object.copies), marks_text(object.inherited, object.guarded)]);
                rows.push(Row { key: format!("{}:{}:{}", object.pid, object.handle, object.kind), cells, icon: String::new(), group: 0 });
            }
        }
        None => note.push("este Windows não informa os identificadores abertos".to_string()),
    }
    Data { groups: Vec::new(), rows, note: note.join("; "), ..Default::default() }
}

/// A pasta em que o programa está: ele a mantém aberta, e por isso ela não se apaga.
fn current_folder(pid: u32) -> Option<String> {
    let folder = process::Parameters::of(pid)?.text(process::Parameters::CURRENT_DIRECTORY)?;
    Some(folder.trim_end_matches('\\').to_string())
}

/// O que há a dizer de cada arquivo de um processo só (a aba de Detalhes).
pub fn states(pid: u32, files: &[crate::handles::OpenFile]) -> Vec<String> {
    let disk = |file: &crate::handles::OpenFile| matches!(file.kind, Kind::File | Kind::Folder) && !file.deleted;
    let (locks, _) = lock::test_all(files.iter().filter(|file| disk(file)).map(|file| file.path.clone()).collect::<HashSet<_>>().into_iter().collect());
    let current = files.iter().any(|file| file.kind == Kind::Folder).then(|| current_folder(pid)).flatten();
    let state = |file: &crate::handles::OpenFile| {
        if file.deleted {
            return DELETED.to_string();
        }
        if file.kind == Kind::Folder && current.as_ref().is_some_and(|folder| folder.eq_ignore_ascii_case(file.path.trim_end_matches('\\'))) {
            return CURRENT.to_string();
        }
        locks.get(&file.path.to_lowercase()).filter(|lock| disk(file) && lock.blocks()).map_or(String::new(), |lock| lock.text().to_string())
    };
    files.iter().map(state).collect()
}

/// O que ficou de fora da lista de arquivos: sem isto, "ninguém o usa" poderia ser engano.
fn partial(stats: &crate::handles::ScanStats) -> Vec<String> {
    let mut out = Vec::new();
    let count = |n: usize| thousands(n as u64);
    if stats.processes_denied > 0 {
        out.push(format!("{} processos protegidos não informam os arquivos deles", count(stats.processes_denied)));
    }
    if stats.truncated {
        out.push("a leitura parou no limite de tempo".to_string());
    }
    let mute = stats.timeouts + stats.skipped_stuck;
    if mute > 0 {
        out.push(format!("{} identificadores não responderam", count(mute)));
    }
    out.push("os do próprio Windows não aparecem".to_string());
    out.push("as DLLs em uso estão em Módulos".to_string());
    out
}

// --- Soltar o arquivo ------------------------------------------------------------------------------

fn message(owner: HWND, text: &str, style: MESSAGEBOX_STYLE) -> bool {
    unsafe { MessageBoxW(Some(owner), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), style) == IDYES }
}

fn warn(owner: HWND, text: &str) {
    message(owner, text, MB_OK | MB_ICONWARNING);
}

fn confirm(owner: HWND, text: &str) -> bool {
    message(owner, text, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2)
}

/// Fecha só a abertura, sem encerrar o programa. `true` se algo mudou.
pub fn release(owner: HWND, key: &str, name: &str, path: &str) -> bool {
    let mut parts = key.split(':').map(|part| part.parse::<u64>().unwrap_or(0));
    let (pid, handle) = (parts.next().unwrap_or(0) as u32, parts.next().unwrap_or(0));
    let kind = kind_of(key);
    if let Some(id) = kind.and_then(|kind| kind.strip_prefix(REMOTE)).and_then(|id| id.parse().ok()) {
        let question = format!("Fechar este arquivo, aberto por outro computador?\n\n{path}\n\nO programa de lá não é avisado: ele pode falhar ou perder dados que ainda não gravou.");
        return confirm(owner, &question) && net::close(id, path).map_err(|error| warn(owner, &error)).is_ok();
    }
    let question = if kind.is_some() {
        format!("Fechar este objeto dentro de {name} (PID {pid})?\n\n{path}\n\nO programa não é avisado: ele pode falhar ou parar de responder.")
    } else {
        format!("Fechar este arquivo dentro de {name} (PID {pid})?\n\n{path}\n\nO programa não é avisado: ele pode falhar ou perder dados que ainda não gravou.")
    };
    if handle == 0 || !confirm(owner, &question) {
        return false;
    }
    // Só fecha se o identificador ainda aponta para o mesmo arquivo.
    let closed = match kind {
        Some(kind) if !matches!(kind, "Device" | "Pipe") => crate::objects::close(pid, handle, kind, path),
        _ => crate::handles::close_handle_checked(pid, handle, path),
    };
    closed.map_err(|error| warn(owner, &error)).is_ok()
}

/// Os processos vivos entre os pedidos, com a hora em que cada um abriu.
fn living(pids: &[u32]) -> Vec<(u32, i64, String)> {
    let own = std::process::id();
    crate::with_app(|app| {
        pids.iter().filter(|pid| **pid > 4 && **pid != own).filter_map(|pid| app.metrics.procs.get(pid)).filter(|p| p.ended.is_none()).map(|p| (p.pid, p.create, p.name.clone())).collect()
    })
    .unwrap_or_default()
}

/// Pede, como o X da janela, que os programas fechem: eles podem perguntar se salvam. Um serviço
/// não tem janela, e se para pelo Windows. `true` se algo foi pedido.
pub fn ask_to_close(owner: HWND, pids: &[u32]) -> bool {
    let (mut asked, mut mute, mut services) = (false, Vec::new(), Vec::new());
    for (pid, _, name) in living(pids) {
        if crate::actions::close_windows(pid) > 0 {
            asked = true;
            continue;
        }
        match services_in(pid) {
            inside if inside.is_empty() => mute.push(format!("{name} (PID {pid})")),
            inside => services.extend(inside),
        }
    }
    if !services.is_empty() && confirm(owner, &format!("O arquivo está com serviços do Windows, que não têm janela. Parar estes serviços?\n\n{}", services.join("\n"))) {
        asked = true;
        std::thread::spawn(move || {
            let failed: Vec<String> = services.iter().filter_map(|name| crate::sections::control_service(name, crate::sections::ServiceAction::Stop).err()).collect();
            if !failed.is_empty() {
                unsafe { MessageBoxW(None, PCWSTR(localized(&failed.join("\n")).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING) };
            }
        });
    }
    if !mute.is_empty() {
        message(owner, &format!("Estes programas não têm janela para receber o pedido:\n\n{}\n\nFeche só o arquivo, ou finalize o processo.", mute.join("\n")), MB_OK | MB_ICONINFORMATION);
    }
    asked
}

/// O que se pergunta antes de finalizar quem segura um arquivo.
fn question(path: &str, targets: &[(u32, i64, String)], services: &[String]) -> String {
    let names = targets.iter().map(|(pid, _, name)| format!("{name} (PID {pid})")).collect::<Vec<_>>().join("\n");
    let mut text = match targets {
        [_] => format!("Finalizar o processo que está com este arquivo?\n\n{path}\n\n{names}"),
        _ => format!("Finalizar os {} processos que estão com este arquivo?\n\n{path}\n\n{names}", targets.len()),
    };
    if !services.is_empty() {
        text += &format!("\n\nEstes serviços param junto: {}.", services.join(", "));
    }
    text + if targets.len() == 1 { "\n\nO que não foi salvo nele se perde." } else { "\n\nO que não foi salvo neles se perde." }
}

/// Finaliza quem está com o arquivo, depois de dizer quem são. `true` se algum terminou.
pub fn end(owner: HWND, path: &str, pids: &[u32]) -> bool {
    let targets = living(pids);
    if targets.is_empty() {
        warn(owner, "Quem está com o arquivo é o próprio Windows, este programa ou um processo que já terminou: não há o que finalizar.");
        return false;
    }
    let vital: Vec<String> = targets.iter().filter(|(pid, ..)| crate::procinfo::critical(*pid) == Some(true)).map(|(pid, _, name)| format!("{name} (PID {pid})")).collect();
    if !vital.is_empty() {
        warn(owner, &format!("Entre os que estão com o arquivo há processos essenciais para o Windows:\n\n{}\n\nFinalizá-los derrubaria o computador. Feche só o arquivo, ou reinicie o Windows.", vital.join("\n")));
        return false;
    }
    let services: Vec<String> = targets.iter().flat_map(|(pid, ..)| services_in(*pid)).collect();
    if !confirm(owner, &question(path, &targets, &services)) {
        return false;
    }
    let failed: Vec<String> = targets.iter().filter_map(|(pid, create, name)| process::terminate(*pid, *create).err().map(|error| format!("{name} (PID {pid}): {}", error.message()))).collect();
    if !failed.is_empty() {
        warn(owner, &format!("Não foi possível finalizar:\n\n{}", failed.join("\n")));
    }
    failed.len() < targets.len()
}

/// Os processos que uma linha da página diz estarem com o arquivo: o dela e os outros.
pub fn holders(cells: &[String]) -> Vec<u32> {
    let own = cells.get(1).and_then(|pid| pid.parse().ok());
    let others = cells.get(SHARED).map_or("", String::as_str).split(", ").filter_map(|label| label.rsplit_once('(')?.1.strip_suffix(')')?.parse().ok());
    own.into_iter().chain(others).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_assuntos() {
        let row = |key: &str, kind: &str| Row { key: key.into(), cells: vec![String::new(), String::new(), kind.into(), "C:\\a".into()], ..Default::default() };
        let of = |key: &str, kind: &str| subject(&row(key, kind)).1;
        assert_eq!(of("10:20", "Arquivo"), "Arquivos e pastas");
        assert_eq!(of("10:20", "Porta serial"), "Dispositivos");
        assert_eq!(of("10:20:Device", "Dispositivo"), "Dispositivos");
        assert_eq!(of("10:20:Pipe", "Pipe"), "Pipe");
        assert_eq!(of("10:0:Shared:C:\\Windows\\x", "Arquivo mapeado"), "Arquivos mapeados na memória");
        assert_eq!(of("4:0:Remote:7", "Aberto pela rede"), "Abertos por outros computadores");
        assert_eq!(of("10:20:Key", "Chave do registro"), "Outros objetos");
        assert_eq!((closable("10:20"), closable("10:0:Mapped:C:\\a"), closable("4:0:Remote:7")), (true, false, true));
        assert!(object_kind(&row("10:0:Mapped:C:\\a", "")).is_none() && object_kind(&row("4:0:Remote:7", "")).is_none());
        assert!(file_of("10:20", &row("", "Porta serial").cells).is_none() && file_of("10:20", &row("", "Pasta").cells).is_some());
    }

    #[test]
    fn quem_segura() {
        assert_eq!([holder(&[], 1), holder(&[1], 1), holder(&[1, 2], 1), holder(&[2], 1)], [UNSEEN, MINE, MAYBE, ANOTHER]);
        assert!(!takes_part(0x12_0080), "só os atributos");
        let mut cells = vec![String::new(); COLUMNS];
        cells[1] = "10".into();
        cells[SHARED] = "a (b).exe (20), c, d.exe (30)".into();
        assert_eq!(holders(&cells), [10, 20, 30]);
    }

    #[test]
    fn os_textos() {
        assert_eq!(parts("C:\\pasta\\Nota.TXT", false), ["Nota.TXT", "txt", "C:"]);
        assert_eq!(parts("\\\\servidor\\geral\\a\\b", true), ["b", "", "\\\\servidor\\geral"]);
        assert_eq!(parts("D:\\.gitignore", false)[1], "");
        assert_eq!(mode_text(0x1000 | 0x20), "Some ao ser fechado");
        assert_eq!(attributes_text(0x1 | 0x20 | 0x2), "Somente leitura, Oculto");
    }

    #[test]
    fn a_pagina_toda() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = std::env::temp_dir().join("eys-pagina.txt");
        let file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).open(&path).unwrap();
        let data = section(vec![std::process::id()]);
        println!("{} linhas; {}", data.rows.len(), data.note);
        let titles = crate::sections::SECTIONS[14].columns;
        assert_eq!(titles.len(), COLUMNS);
        assert!(data.rows.iter().all(|row| row.cells.len() <= COLUMNS && row.cells.len() > SIGNER));
        // Fora de um Windows de verdade os caminhos podem vir de outro jeito: só se cobra quando a linha existe.
        if let Some(mine) = data.rows.iter().find(|row| row.cells[PATH].to_lowercase().ends_with("eys-pagina.txt")) {
            for (title, cell) in titles.iter().zip(&mine.cells) {
                println!("{}: {cell}", title.title);
            }
            assert_eq!(mine.cells.len(), COLUMNS);
            assert!(held(mine), "aberto sem repartir");
        }
        drop(file);
        let _ = std::fs::remove_file(path);
    }
}
