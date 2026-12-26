//! A página "Execuções automáticas": tudo o que o Windows abre sem ninguém pedir, dos
//! arquivos de partida do 95 às tarefas agendadas e às bibliotecas do logon do NT.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::com;
use crate::config::{name_of, read_file};
use crate::pages::*;
use crate::reg::Key;
use crate::sys::{self, windows};
use crate::text::*;
use crate::win::*;

mod early;
pub mod newitem;
mod points;
mod told;

pub use early::is_started;

const CURRENT: &str = "Software\\Microsoft\\Windows\\CurrentVersion";
const NT: &str = "Software\\Microsoft\\Windows NT\\CurrentVersion";
const CONTROL: &str = "System\\CurrentControlSet\\Control";
const ODD: &str = "Diferente do normal";

/// Uma linha: o nome, o que roda e o arquivo disso.
#[derive(Default)]
struct Entry {
    name: String,
    command: String,
    path: String,
    details: String,
    /// A chave ou o arquivo em que o item está, quando o alvo não o diz.
    place: String,
    /// Não é o que o Windows traz de fábrica.
    odd: bool,
    target: Target,
}

impl Entry {
    fn new(name: impl ToString, command: impl ToString) -> Self {
        let command = command.to_string();
        Self { name: name.to_string(), path: search(&executable(&command)), command, ..Self::default() }
    }
    fn dll(name: impl ToString, file: &str) -> Self {
        Self { path: library(file), ..Self::new(name, file) }
    }
}

/// O caminho de uma biblioteca, que às vezes vem sem a extensão.
fn library(file: &str) -> String {
    let file = executable(file);
    let found = search(&file);
    if found.contains('\\') || file.is_empty() || file.contains('.') { found } else { search(&format!("{file}.dll")) }
}

#[derive(Default)]
struct List(Vec<Row>, Vec<(u32, String)>, Option<Vec<Starter>>, told::Around, Vec<(String, usize)>);

/// O que inicia sozinho, para quem só quer saber se há algo novo: o que o identifica entre
/// uma leitura e outra; e o nome, o comando e o arquivo.
pub type Starter = (String, [String; 3]);

impl List {
    /// O mesmo que `add`, dizendo a chave em que todos estão.
    fn at(&mut self, home: &str, category: &str, place: &str, entries: Vec<Entry>) {
        self.add(category, place, entries.into_iter().map(|entry| if entry.place.is_empty() { Entry { place: home.to_string(), ..entry } } else { entry }).collect());
    }

    /// Um lugar, sob a categoria dele, que nasce com o primeiro.
    fn add(&mut self, category: &str, place: &str, entries: Vec<Entry>) {
        if entries.is_empty() {
            return;
        }
        if let Some(found) = &mut self.2 {
            // O que roda uma vez só é de uma instalação que terminou, não de quem fica.
            if !place.contains("Once") {
                let own = |entry: &Entry| entry.name == crate::ui::TITLE && entry.path.eq_ignore_ascii_case(&crate::config::program());
                found.extend(entries.into_iter().filter(|entry| !own(entry)).map(|entry| (starter_key(place, &entry), [entry.name, entry.command, entry.path])));
            }
            return;
        }
        let source = place;
        let (category, place, columns) = (tr(category), tr(place), PAGES[AUTORUNS].columns.len());
        if !self.0.iter().any(|row| row.key == category) {
            self.0.push(group(category.clone(), columns));
        }
        if !self.0.iter().any(|row| row.key == place) {
            self.0.push(Row { parent: Some(category), ..group(place.clone(), columns) });
        }
        for entry in entries {
            let file = sys::file(&entry.path);
            let gone = missing(&entry.path);
            let pids: Vec<u32> = if entry.path.is_empty() { Vec::new() } else { self.1.iter().filter(|(_, path)| path.eq_ignore_ascii_case(&entry.path)).map(|(pid, _)| *pid).collect() };
            let others = if counts(&entry) { self.others(&entry.path) } else { 0 };
            let more = self.3.cells(&entry, &starter_key(source, &entry), &file, pids.first().copied().unwrap_or(0), others);
            let problem = if gone.is_empty() && entry.odd { tr(ODD) } else { gone };
            let mut row = Row {
                key: format!("{place}|{}|{}", entry.name, self.0.len()),
                parent: Some(place.clone()),
                cells: vec![t(entry.name), t(&entry.command), t(file.company), t(file.description), t(entry.details), t(file.version), when(file.modified), t(problem), t(pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")), t(""), t(""), t(tr(crate::image::downloaded(&entry.path)))],
                path: entry.path,
                command: entry.command,
                target: entry.target,
                ..Row::default()
            };
            row.cells.extend(more);
            self.0.push(row);
        }
    }

    /// Quantos outros itens abrem o mesmo programa no logon. Só se sabe no fim: por isso a conta
    /// é a de uma leitura das partes que contam, feita antes.
    fn others(&self, path: &str) -> usize {
        let path = path.to_uppercase();
        self.4.iter().find(|(known, _)| *known == path).map_or(0, |(_, count)| count.saturating_sub(1))
    }
}

/// O que identifica um item entre uma leitura e outra.
fn starter_key(place: &str, entry: &Entry) -> String {
    format!("{place}|{}|{}", entry.name, entry.command).to_lowercase()
}

/// Abre um programa da pessoa no logon: só esses, se repetidos, são de estranhar.
fn counts(entry: &Entry) -> bool {
    let on = match &entry.target {
        Target::Value(_, path, _) => path.ends_with("\\Run") || path.ends_with("\\RunServices"),
        Target::File(_) => newitem::state(&entry.target) == Some(true),
        _ => false,
    };
    on && repeats(&entry.path)
}

/// Um programa que só abre outros aparece muitas vezes sem ser o mesmo.
fn repeats(path: &str) -> bool {
    const SHARED: [&str; 8] = ["rundll32.exe", "rundll.exe", "cmd.exe", "wscript.exe", "cscript.exe", "explorer.exe", "msiexec.exe", "command.com"];
    path.to_ascii_lowercase().ends_with(".exe") && !SHARED.iter().any(|name| name_of(path).eq_ignore_ascii_case(name))
}

/// Quantos itens do logon abrem cada programa.
fn repeated(library: Option<&com::Library>) -> Vec<(String, usize)> {
    let mut list = List(Vec::new(), Vec::new(), Some(Vec::new()), told::Around::default(), Vec::new());
    registry(&mut list);
    folders(&mut list, library);
    let mut out: Vec<(String, usize)> = Vec::new();
    for (_, [_, _, path]) in list.2.unwrap_or_default().into_iter().filter(|(_, [_, _, path])| repeats(path)) {
        let path = path.to_uppercase();
        match out.iter_mut().find(|(known, _)| *known == path) {
            Some((_, count)) => *count += 1,
            None => out.push((path, 1)),
        }
    }
    out
}

fn text(root: H, path: &str, name: &str) -> String {
    Key::open(root, path).and_then(|key| key.text(name)).unwrap_or_default().trim().to_string()
}

fn keys(root: H, path: &str) -> Vec<String> {
    Key::open(root, path).map(|key| key.keys()).unwrap_or_default()
}

pub fn rows() -> Vec<Row> {
    let library = com::Library::open();
    let mut list = List(Vec::new(), sys::running(), None, told::Around::read(), repeated(library.as_ref()));
    registry(&mut list);
    folders(&mut list, library.as_ref());
    newitem::set_aside(&mut list, library.as_ref());
    scheduled(&mut list, library.as_ref());
    early::started(&mut list);
    old_files(&mut list);
    if windows().nt {
        nt_only(&mut list);
    }
    extensions(&mut list);
    associations(&mut list);
    early::read(&mut list);
    points::read(&mut list);
    list.0
}

/// O que inicia com o Windows: o registro, as pastas, as tarefas, os serviços e os drivers.
pub fn starters() -> Vec<Starter> {
    let mut list = List(Vec::new(), Vec::new(), Some(Vec::new()), told::Around::default(), Vec::new());
    let library = com::Library::open();
    registry(&mut list);
    folders(&mut list, library.as_ref());
    scheduled(&mut list, library.as_ref());
    early::started(&mut list);
    list.2.unwrap_or_default()
}

/// As chaves Run de todos, a de quem está usando e a de quem ainda não entrou.
fn registry(list: &mut List) {
    for (root, short, above) in [(HKLM, "HKLM", ""), (HKCU, "HKCU", ""), (HKU, "HKU\\.DEFAULT", ".DEFAULT\\")] {
        for name in ["Run", "RunOnce", "RunServices", "RunServicesOnce", "Policies\\Explorer\\Run"] {
            let path = format!("{above}{CURRENT}\\{name}");
            let values = Key::open(root, &path).map(|key| key.values()).unwrap_or_default();
            let entries = values.into_iter().filter(|(_, command)| !command.is_empty()).map(|(value, command)| Entry { target: Target::Value(root, path.clone(), value.clone()), ..Entry::new(&value, command) });
            list.add("Registro", &format!("{short}\\…\\{name}"), entries.collect());
        }
    }
    // Do 98 em diante: cada seção é uma chave, e os valores dela rodam em ordem.
    let path = format!("{CURRENT}\\RunOnceEx");
    for section in keys(HKLM, &path) {
        let values = Key::open(HKLM, &format!("{path}\\{section}")).map(|key| key.values()).unwrap_or_default();
        // O nome vazio é o título dela, e o comando pode vir como "arquivo|função".
        list.add("Registro", "HKLM\\…\\RunOnceEx", values.into_iter().filter(|(name, value)| !name.is_empty() && !value.is_empty()).map(|(name, value)| Entry { path: library(value.split('|').next().unwrap_or("")), ..Entry::new(format!("{section}\\{name}"), &value) }).collect());
    }
}

/// As pastas "Inicializar", de quem está usando e de todos.
fn startup_folders() -> Vec<(H, String)> {
    let folders = format!("{CURRENT}\\Explorer\\Shell Folders");
    [(HKCU, "Startup"), (HKLM, "Common Startup")].into_iter().map(|(root, value)| (root, text(root, &folders, value).trim_end_matches('\\').to_string())).filter(|(_, folder)| !folder.is_empty()).collect()
}

fn folders(list: &mut List, com: Option<&com::Library>) {
    for (_, folder) in startup_folders() {
        in_folder(list, com, &folder, false);
    }
}

fn in_folder(list: &mut List, com: Option<&com::Library>, folder: &str, off: bool) {
    let entries = files_in(folder).into_iter().filter(|file| !file.eq_ignore_ascii_case("desktop.ini")).map(|file| {
        let path = format!("{folder}\\{file}");
        let to = com.filter(|_| file.to_ascii_lowercase().ends_with(".lnk")).and_then(|com| com::shortcut(com, &path));
        let (target, details) = (Target::File(path.clone()), if off { tr("Desativada") } else { String::new() });
        match to {
            Some((to, arguments)) => Entry { name: file, command: format!("\"{to}\" {arguments}").trim().to_string(), path: to, details, target, ..Entry::default() },
            None => Entry { name: file, command: format!("\"{path}\""), path, details, target, ..Entry::default() },
        }
    });
    list.add("Pastas de inicialização", folder, entries.collect());
}

/// Uma data e hora locais, ou `None` se está vazia.
fn day(parts: &[u16; 8]) -> Option<String> {
    (parts[0] != 0).then(|| format!("{} {}", date(parts), clock(parts)))
}

fn scheduled(list: &mut List, com: Option<&com::Library>) {
    let Some(tasks) = com.and_then(com::tasks) else {
        return list.add("Tarefas agendadas", "Tarefas agendadas", at_jobs());
    };
    let entries = tasks.into_iter().map(|task| {
        let mut details: Vec<String> = task.triggers.iter().filter(|text| !text.is_empty()).cloned().collect();
        // SCHED_S_TASK_DISABLED vem do estado; a marca, de quem a desligou.
        details.insert(0, if task.disabled { tr("Desativada") } else { tr(state(task.state)) });
        details.retain(|text| !text.is_empty());
        details.extend(day(&task.next).map(|at| fill("próxima: {0}", &[&at])));
        details.extend(day(&task.last).map(|at| fill("última: {0}, resultado: {1}", &[&at, &outcome(task.exit)])));
        details.extend(conditions(&task));
        details.extend([task.account, task.author, task.comment.trim().to_string()].into_iter().filter(|text| !text.is_empty()));
        if !task.folder.is_empty() {
            details.push(fill("na pasta {0}", &[&task.folder]));
        }
        let program = if task.program.contains(' ') { format!("\"{}\"", task.program) } else { task.program.clone() };
        Entry { name: task.name, command: format!("{program} {}", task.arguments).trim().to_string(), path: search(&expand(&task.program)), details: details.join(" · "), ..Entry::default() }
    });
    list.add("Tarefas agendadas", "Tarefas agendadas", entries.collect());
}

/// O estado de uma tarefa (`SCHED_S_TASK_…`); vazio no comum, que é estar pronta para a hora dela.
fn state(code: u32) -> &'static str {
    match code {
        0x4_1301 => "Em execução",
        0x4_1302 => "Desativada",
        0x4_1304 => "Sem mais execuções",
        0x4_1305 => "Sem gatilho válido",
        0x4_1307 => "Sem gatilho",
        _ => "",
    }
}

/// Como a tarefa terminou da última vez.
fn outcome(code: u32) -> String {
    match code {
        0 => tr("Concluída"),
        0x4_1300 => tr("Pronta"),
        0x4_1303 => tr("Nunca rodou"),
        0x4_1306 => tr("Encerrada por um usuário"),
        0x8004_131F => tr("Já estava em execução"),
        0xC000_013A => tr("Interrompida"),
        1..=0xFFFF => fill("Código de saída {0}", &[&code.to_string()]),
        _ if !state(code).is_empty() => tr(state(code)),
        _ => format!("0x{code:08X} {}", explain(code)).trim().to_string(),
    }
}

/// O que mais a tarefa exige para rodar, e o que a faz parar.
fn conditions(task: &com::Task) -> Vec<String> {
    const FLAGS: [(u32, &str); 9] = [
        (0x10, "só com o computador ocioso"),
        (0x20, "para se alguém voltar a usar o computador"),
        (0x800, "recomeça quando ficar ocioso de novo"),
        (0x40, "só na tomada"),
        (0x80, "para ao passar para a bateria"),
        (0x400, "só com a internet conectada"),
        (0x1000, "acorda o computador"),
        (0x2000, "só com alguém conectado"),
        (0x200, "oculta"),
    ];
    let mut out: Vec<String> = FLAGS.iter().filter(|(bit, _)| task.flags & bit != 0).map(|(_, text)| tr(text)).collect();
    // TASK_FLAG_DELETE_WHEN_DONE.
    if task.flags & 2 != 0 {
        out.push(tr("apagada depois da última vez"));
    }
    if task.flags & 0x10 != 0 && task.idle != 0 {
        out.push(fill("depois de {0} sem uso", &[&duration(task.idle as u64 * 60)]));
    }
    // Tudo em um = sem limite.
    if !matches!(task.limit, 0 | u32::MAX) {
        out.push(fill("para depois de {0}", &[&duration(task.limit as u64 / 1000)]));
    }
    out
}

/// As tarefas do comando `at`. Só onde não há o agendador novo, que as mostra também.
fn at_jobs() -> Vec<Entry> {
    let (mut at, mut read, mut total) = (0usize, 0, 0);
    let mut out = Vec::new();
    unsafe {
        if NetScheduleJobEnum(0, &mut at, u32::MAX, &mut read, &mut total, 0) != 0 || at == 0 {
            return out;
        }
        for job in core::slice::from_raw_parts(at as *const [u32; 5], read as usize) {
            let command = from_wide(job[4] as *const u16);
            out.push(Entry { details: at_time(job), ..Entry::new(format!("At{}", job[0]), command) });
        }
        NetApiBufferFree(at);
    }
    out
}

/// Quando roda: a hora, em milissegundos desde a meia-noite, os dias do mês e os da semana.
fn at_time(job: &[u32; 5]) -> String {
    let seconds = job[1] as u64 / 1000;
    let mut parts = vec![format!("{:02}:{:02}", seconds / 3600, seconds / 60 % 60)];
    let days: Vec<String> = (0..31).filter(|day| job[2] >> day & 1 != 0).map(|day| (day + 1).to_string()).collect();
    if !days.is_empty() {
        parts.push(fill("dias {0}", &[&days.join(", ")]));
    }
    // LOCALE_SABBREVDAYNAME1 é a segunda-feira, e o primeiro bit também.
    parts.extend((0..7).filter(|day| job[3] >> day & 1 != 0).map(|day| region_text(0x31 + day)));
    parts.join(", ")
}

fn read_text(path: &str) -> String {
    read_file(path).map(|bytes| from_page(&bytes)).unwrap_or_default()
}

/// O que ainda vem do MS-DOS e do Windows 3.1, em arquivos de texto.
fn old_files(list: &mut List) {
    let folder = sys::windows_folder();
    let ini = |name: &str, section: &str| ini_values(&read_text(&format!("{folder}\\{name}")), section).into_iter().filter(|(_, value)| !value.is_empty());
    let named = |names: &'static [&'static str]| move |(key, _): &(String, String)| names.iter().any(|name| key.eq_ignore_ascii_case(name));
    list.at(&format!("{folder}\\win.ini"), "Sistema", "win.ini", ini("win.ini", "windows").filter(named(&["load", "run"])).map(|(name, value)| Entry::new(name, value)).collect());
    if windows().nt {
        return;
    }
    let mut system: Vec<Entry> = ini("system.ini", "boot").filter(named(&["shell", "drivers", "scrnsave.exe"])).map(|(name, value)| Entry { odd: name.eq_ignore_ascii_case("shell") && !value.eq_ignore_ascii_case("explorer.exe"), ..Entry::new(name, value) }).collect();
    // Com asterisco, é uma parte do próprio VMM32.
    system.extend(ini("system.ini", "386enh").filter(named(&["device"])).filter(|(_, value)| !value.starts_with('*')).map(|(name, value)| Entry::new(name, value)));
    list.at(&format!("{folder}\\system.ini"), "Sistema", "system.ini", system);
    // O que se troca na próxima partida: o destino e de onde ele vem ("NUL" apaga).
    list.at(&format!("{folder}\\wininit.ini"), "Sistema", "wininit.ini", ini("wininit.ini", "rename").map(|(name, value)| Entry { name, path: value.clone(), command: value, ..Entry::default() }).collect());
    let boot = text(HKLM, &format!("{CURRENT}\\Setup"), "BootDir");
    let boot = if boot.is_empty() { "C:\\".to_string() } else { boot };
    for (name, path) in [("autoexec.bat", format!("{boot}autoexec.bat")), ("config.sys", format!("{boot}config.sys")), ("winstart.bat", format!("{folder}\\winstart.bat")), ("dosstart.bat", format!("{folder}\\dosstart.bat"))] {
        list.at(&path, "Sistema", name, batch(&read_text(&path)).into_iter().map(|(name, command)| Entry::new(name, command)).collect());
    }
}

/// As linhas que fazem algo num arquivo de lote ou no `config.sys`: o comando e o que ele carrega.
fn batch(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines().map(|line| line.trim().trim_start_matches('@').trim()) {
        let word = line.split([' ', '=', '\t']).next().unwrap_or("");
        if line.starts_with([':', ';']) || ["", "rem", "echo", "cls", "echo."].iter().any(|skip| word.eq_ignore_ascii_case(skip)) {
            continue;
        }
        // "device=C:\…", "lh C:\…" e "call x.bat": o que interessa é o que vem depois.
        let loads = ["device", "devicehigh", "install", "installhigh", "shell", "lh", "loadhigh", "call"].iter().any(|name| word.eq_ignore_ascii_case(name));
        let rest = line[word.len()..].trim_start_matches([' ', '=', '\t']);
        out.push(if loads && !rest.is_empty() { (word.to_string(), rest.to_string()) } else { (name_of(word).to_string(), line.to_string()) });
    }
    out
}

/// O que só o Windows NT tem: o logon, a sessão, a segurança e a impressão.
fn nt_only(list: &mut List) {
    let winlogon = format!("{NT}\\Winlogon");
    let mut logon = Vec::new();
    for (root, whose) in [(HKLM, "todos os usuários"), (HKCU, "este usuário")] {
        for value in ["Shell", "Userinit", "Taskman", "System", "AppSetup", "VmApplet", "GinaDLL", "UIHost"] {
            let command = text(root, &winlogon, value).trim_end_matches(',').trim_end().to_string();
            let normal = match value {
                "Shell" => root == HKLM && command.eq_ignore_ascii_case("explorer.exe"),
                "Userinit" => name_of(&command).eq_ignore_ascii_case("userinit.exe") || command.eq_ignore_ascii_case("userinit") || command.eq_ignore_ascii_case("userinit,nddeagnt.exe"),
                "Taskman" | "GinaDLL" | "System" => false,
                _ => true,
            };
            if !command.is_empty() {
                logon.push(Entry { details: tr(whose), odd: !normal, place: format!("{}\\{winlogon}", if root == HKLM { "HKLM" } else { "HKCU" }), ..Entry::new(value, command) });
            }
        }
    }
    // O equivalente do win.ini, que o NT guarda no registro de cada um.
    let old = format!("{NT}\\Windows");
    logon.extend(["Load", "Run"].into_iter().map(|value| (value, text(HKCU, &old, value))).filter(|(_, command)| !command.is_empty()).map(|(value, command)| Entry { place: format!("HKCU\\{old}"), ..Entry::new(value, command) }));
    list.at(&format!("HKLM\\{winlogon}"), "Sistema", "Logon do Windows — Winlogon e Windows NT\\CurrentVersion\\Windows", logon);

    let notify = format!("{winlogon}\\Notify");
    list.at(&format!("HKLM\\{notify}"), "Sistema", "Avisados a cada logon — Winlogon\\Notify", keys(HKLM, &notify).into_iter().map(|name| (text(HKLM, &format!("{notify}\\{name}"), "DLLName"), name)).filter(|(dll, _)| !dll.is_empty()).map(|(dll, name)| Entry::dll(name, &dll)).collect());
    let libraries = text(HKLM, &old, "AppInit_DLLs");
    list.at(&format!("HKLM\\{old}"), "Sistema", "AppInit_DLLs — carregadas em todos os programas", libraries.split([',', ' ']).filter(|dll| !dll.is_empty()).map(|dll| Entry { odd: true, ..Entry::dll(dll, dll) }).collect());

    let options = format!("{NT}\\Image File Execution Options");
    let debugged = keys(HKLM, &options).into_iter().map(|name| (text(HKLM, &format!("{options}\\{name}"), "Debugger"), name)).filter(|(command, _)| !command.is_empty());
    // O exemplo que o Windows traz ("Your Image File Name Here without a path") não vale.
    list.at(&format!("HKLM\\{options}"), "Sistema", "Depuradores de imagem — rodam no lugar do programa (Image File Execution Options)", debugged.filter(|(_, name)| !name.contains(' ')).map(|(command, name)| Entry { odd: true, ..Entry::new(name, command) }).collect());

    let mut boot = Vec::new();
    if let Some(session) = Key::open(HKLM, &format!("{CONTROL}\\Session Manager")) {
        for value in ["BootExecute", "SetupExecute", "Execute"] {
            // "autocheck autochk *": o programa é a segunda palavra.
            boot.extend(session.list(value).into_iter().map(|command| {
                let program = command.strip_prefix("autocheck ").unwrap_or(&command).split(' ').next().unwrap_or("").to_string();
                Entry { path: search(&if program.contains('.') { program } else { format!("{program}.exe") }), odd: !command.starts_with(r"autocheck autochk"), ..Entry::new(value, command) }
            }));
        }
    }
    list.at(&format!("HKLM\\{CONTROL}\\Session Manager"), "Sistema", "Partida do sistema — gerenciador de sessão", boot);

    let mut lsa = Vec::new();
    if let Some(key) = Key::open(HKLM, &format!("{CONTROL}\\Lsa")) {
        for value in ["Authentication Packages", "Notification Packages", "Security Packages"] {
            lsa.extend(key.list(value).into_iter().map(|package| Entry { details: value.to_string(), ..Entry::dll(&package, &package) }));
        }
    }
    list.at(&format!("HKLM\\{CONTROL}\\Lsa"), "Sistema", "LSA — pacotes de autenticação, de segurança e de aviso de senha", lsa);
    let monitors = format!("{CONTROL}\\Print\\Monitors");
    list.at(&format!("HKLM\\{monitors}"), "Sistema", "Monitores de impressão", keys(HKLM, &monitors).into_iter().map(|name| (text(HKLM, &format!("{monitors}\\{name}"), "Driver"), name)).filter(|(dll, _)| !dll.is_empty()).map(|(dll, name)| Entry::dll(name, &dll)).collect());
    let saver = text(HKCU, "Control Panel\\Desktop", "SCRNSAVE.EXE");
    if !saver.is_empty() {
        list.at("HKCU\\Control Panel\\Desktop", "Sistema", "Protetor de tela", vec![Entry::new(name_of(&saver), &saver)]);
    }
}

/// Uma classe registrada: o nome dela e o arquivo que a faz.
fn class(kind: &str, id: &str) -> Entry {
    let path = format!("CLSID\\{id}");
    let server = ["InprocServer32", "LocalServer32"].iter().map(|name| text(HKCR, &format!("{path}\\{name}"), "")).find(|file| !file.is_empty()).unwrap_or_default();
    let name = text(HKCR, &path, "");
    let command = if server.is_empty() { id.to_string() } else { server.clone() };
    Entry { name: if name.is_empty() { id.to_string() } else { name }, path: library(&server), command, details: tr(kind), ..Entry::default() }
}

/// O que entra dentro do Explorer e do Internet Explorer.
fn extensions(list: &mut List) {
    let setup = "Software\\Microsoft\\Active Setup\\Installed Components";
    let components = keys(HKLM, setup).into_iter().filter_map(|id| {
        let path = format!("{setup}\\{id}");
        let (command, name) = (text(HKLM, &path, "StubPath"), text(HKLM, &path, ""));
        (!command.is_empty()).then(|| Entry::new(if name.is_empty() { id } else { name }, command))
    });
    list.at(&format!("HKLM\\{setup}"), "Sistema", "Active Setup — componentes instalados", components.collect());

    let mut browser: Vec<Entry> = keys(HKLM, &format!("{CURRENT}\\Explorer\\Browser Helper Objects")).iter().map(|id| class("Objeto auxiliar", id)).collect();
    let names = |path: &str| Key::open(HKLM, path).map(|key| key.values()).unwrap_or_default();
    browser.extend(names("Software\\Microsoft\\Internet Explorer\\Toolbar").iter().filter(|(id, _)| id.starts_with('{')).map(|(id, _)| class("Barra de ferramentas", id)));
    list.at(&format!("HKLM\\{CURRENT}\\Explorer\\Browser Helper Objects"), "Internet Explorer", "Internet Explorer — objetos auxiliares, barras e extensões", browser);

    let mut shell: Vec<Entry> = names(&format!("{CURRENT}\\ShellServiceObjectDelayLoad")).iter().filter(|(_, id)| id.starts_with('{')).map(|(name, id)| Entry { name: name.clone(), ..class("Objeto de serviço", id) }).collect();
    for (key, kind) in [("ShellExecuteHooks", "Gancho de execução"), ("SharedTaskScheduler", "Agendador compartilhado")] {
        shell.extend(names(&format!("{CURRENT}\\Explorer\\{key}")).iter().filter(|(id, _)| id.starts_with('{')).map(|(id, _)| class(kind, id)));
    }
    list.at(&format!("HKLM\\{CURRENT}\\ShellServiceObjectDelayLoad"), "Explorer", "Explorer — objetos carregados com a área de trabalho", shell);
}

/// O comando que abre cada tipo de programa. Trocado, roda antes de tudo o que se abrir.
fn associations(list: &mut List) {
    let mut out = Vec::new();
    for (kind, extension) in [("exefile", ".exe"), ("comfile", ".com"), ("batfile", ".bat"), ("cmdfile", ".cmd"), ("piffile", ".pif"), ("scrfile", ".scr"), ("regfile", ".reg")] {
        // A extensão pode ter sido apontada para outro tipo.
        let used = text(HKCR, extension, "");
        if used.is_empty() {
            continue;
        }
        let command = text(HKCR, &format!("{used}\\shell\\open\\command"), "");
        let odd = !used.eq_ignore_ascii_case(kind) || !usual(kind, &command);
        let path = if command.starts_with(['"', '%']) && command.contains("%1") && !odd { String::new() } else { search(&executable(&command)) };
        out.push(Entry { name: extension.to_string(), path, command, details: used, odd, ..Entry::default() });
    }
    list.at("HKEY_CLASSES_ROOT", "Sistema", "O que abre cada tipo de programa", out);
}

/// O comando de fábrica de cada tipo de programa.
fn usual(kind: &str, command: &str) -> bool {
    let rest = |text: &str| text.trim().strip_prefix("\"%1\"").or_else(|| text.trim().strip_prefix("%1")).map(|rest| rest.trim().to_ascii_lowercase());
    match kind {
        "regfile" => name_of(&executable(command)).to_ascii_lowercase().starts_with("regedit"),
        "scrfile" => rest(command).is_some_and(|rest| rest.is_empty() || rest == "/s"),
        _ => rest(command).is_some_and(|rest| rest == "%*"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arquivos_de_lote() {
        let text = "@ECHO OFF\r\nrem nada\r\nSET BLASTER=A220 I5\r\nLH C:\\WINDOWS\\MOUSE.COM /Q\r\nC:\\DOS\\DOSKEY.COM\r\n:fim\r\nDEVICE=C:\\WINDOWS\\HIMEM.SYS";
        let found = batch(text);
        let found: Vec<(&str, &str)> = found.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(found, [("SET", "SET BLASTER=A220 I5"), ("LH", "C:\\WINDOWS\\MOUSE.COM /Q"), ("DOSKEY.COM", "C:\\DOS\\DOSKEY.COM"), ("DEVICE", "C:\\WINDOWS\\HIMEM.SYS")]);
        assert!(batch("").is_empty());
    }

    #[test]
    fn comandos_de_fabrica() {
        assert!(usual("exefile", "\"%1\" %*") && usual("comfile", "\"%1\" %*") && usual("scrfile", "\"%1\" /S") && usual("regfile", "regedit.exe \"%1\""));
        assert!(!usual("exefile", "C:\\x.exe \"%1\" %*") && !usual("exefile", "") && !usual("exefile", "\"%1\" %* & x") && !usual("regfile", "x.exe \"%1\""));
    }

    #[test]
    fn como_a_tarefa_terminou_e_o_que_exige() {
        assert_eq!([0, 7, 0x4_1303, 0x4_1302, 0xC000_013A].map(outcome), [tr("Concluída"), fill("Código de saída {0}", &["7"]), tr("Nunca rodou"), tr("Desativada"), tr("Interrompida")]);
        assert!(outcome(0x8007_0002).starts_with("0x80070002"));
        let task = com::Task { flags: 0x50, idle: 10, limit: 72 * 3_600_000, ..Default::default() };
        assert_eq!(conditions(&task).len(), 4);
        assert!(conditions(&com::Task { limit: u32::MAX, ..Default::default() }).is_empty());
    }

    #[test]
    fn hora_das_tarefas_do_at() {
        let text = at_time(&[1, 90_060_000 % 86_400_000, 0b101, 0, 0]);
        assert!(text.starts_with("01:01, ") && text.contains("1, 3"), "{text}");
        assert!(at_time(&[1, 0, 0, 1, 0]).len() > "00:00, ".len());
    }
}
