//! As seções que vieram depois das primeiras: Histórico de ações e
//! Informações adicionais (as demais entram mais abaixo).

use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::core::PCWSTR;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

use crate::metrics::Metrics;
use crate::perf::thousands;
use crate::process;
use crate::sections::{Data, Keep, Key, Row, Step, reg_text};

// --- Histórico de ações -----------------------------------------------------------

/// Registrar processos no histórico mesmo sem janela nem popup abertos.
static HISTORY_BACKGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_history_background(on: bool) {
    HISTORY_BACKGROUND.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn history_background() -> bool {
    HISTORY_BACKGROUND.load(std::sync::atomic::Ordering::Relaxed)
}

static HISTORY_CONNECTIONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// As conexões TCP vistas na última leitura: chave → (texto, pid, executável, quando se abriu).
static CONNECTIONS: Mutex<Option<std::collections::HashMap<String, (String, u32, String, i64)>>> = Mutex::new(None);

/// Liga ou desliga o registro de conexões TCP no histórico.
pub fn set_history_connections(on: bool) {
    HISTORY_CONNECTIONS.store(on, std::sync::atomic::Ordering::Relaxed);
    if !on {
        // Ao religar, a primeira leitura volta a ser só a referência.
        if let Ok(mut seen) = CONNECTIONS.lock() {
            *seen = None;
        }
    }
}

pub fn history_connections() -> bool {
    HISTORY_CONNECTIONS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Compara as conexões TCP de agora com as da leitura anterior e anota no
/// histórico as que abriram e as que fecharam. A primeira leitura só serve de
/// referência (o que já estava aberto não é novidade).
pub fn track_connections(m: &mut Metrics) {
    let mut now = std::collections::HashMap::new();
    // Só TCP com os dois lados: escutas e UDP não são "conexões".
    for socket in crate::connections::sockets().iter().filter(|socket| socket.tcp && socket.remote.is_some()) {
        let name = if socket.pid == 0 { "System Idle Process".to_string() } else { crate::sections::name_of(m, socket.pid) };
        let since = if socket.since > 0 { socket.since } else { m.now };
        now.insert(socket.key(), (socket.text(&name), socket.pid, crate::sections::path_of(m, socket.pid), since));
    }
    let Ok(mut seen) = CONNECTIONS.lock() else { return };
    if let Some(before) = seen.as_ref() {
        for (key, (text, pid, path, _)) in &now {
            if !before.contains_key(key) {
                m.note("Conexão aberta", text.clone(), *pid, path.clone());
            }
        }
        for (key, (text, pid, path, since)) in before {
            if !now.contains_key(key) {
                let lasted = crate::network::span((m.now - since).max(0) as u64 / 10_000_000);
                m.note("Conexão fechada", format!("{text} · durou {lasted}"), *pid, path.clone());
            }
        }
    }
    *seen = Some(now);
}

/// Os eventos que o coletor anotou (processos que abriram e fecharam) e os que o
/// Windows guarda, do mais novo para o mais antigo.
pub fn history(m: &Metrics) -> Data {
    let told = crate::journal::entries();
    let mut rows: Vec<(i64, Row)> = m
        .history
        .iter()
        .rev()
        .filter(|event| !crate::journal::told(event.at, &event.text, &told))
        .map(|event| {
            let pid = if event.pid == 0 { String::new() } else { event.pid.to_string() };
            let cells = vec![process::local_time(event.at), event.kind.to_string(), event.text.clone(), pid, event.detail.clone()];
            (event.at, Row { key: event.seq.to_string(), cells, icon: event.path.clone(), group: 0 })
        })
        .collect();
    rows.extend(told.iter().map(|entry| {
        let cells = vec![process::local_time(entry.at), entry.kind.to_string(), entry.text.clone(), String::new(), entry.detail.clone()];
        (entry.at, Row { key: entry.key.clone(), cells, icon: entry.path.clone(), group: 0 })
    }));
    rows.extend(crate::used::before(m));
    // Os da mesma hora ficam na ordem em que foram anotados.
    rows.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    Data { groups: Vec::new(), rows: rows.into_iter().map(|(_, row)| row).collect(), ..Default::default() }
}

// --- Arquivos abertos ---------------------------------------------------------------

/// O começo da terceira parte da chave de um arquivo que só está mapeado, e o dos que o próprio
/// Windows mapeia em quase todo processo (fontes, tabelas de idioma): esses, só a pedido.
const MAPPED: &str = "Mapped:";
const MAPPED_BY_WINDOWS: &str = "Shared:";
const DELETED: &str = "Apagado: some quando for fechado";

/// O que cada processo mantém aberto: arquivos, pastas, dispositivos, pipes e os outros objetos.
pub fn open_files(pids: Vec<u32>) -> Data {
    let mut names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let (files, stats) = crate::handles::open_files_stats(None);
    let mut name_of = |pid: u32| names.entry(pid).or_insert_with(|| process::image(pid).0.map_or(String::new(), |path| path.rsplit('\\').next().unwrap_or("").to_string())).clone();
    let open: std::collections::HashSet<(u32, String)> = files.iter().map(|file| (file.pid, file.path.to_lowercase())).collect();
    use crate::handles::Kind;
    let mut rows: Vec<Row> = files
        .into_iter()
        .map(|file| {
            let disk = matches!(file.kind, Kind::File | Kind::Folder);
            Row {
                // O tipo no fim da chave é o que separa os outros objetos dos arquivos.
                key: if disk || file.kind == Kind::Serial { format!("{}:{}", file.pid, file.handle) } else { format!("{}:{}:{:?}", file.pid, file.handle, file.kind) },
                cells: vec![
                    name_of(file.pid),
                    file.pid.to_string(),
                    file.kind.text().to_string(),
                    file.path.clone(),
                    crate::objects::access_text(file.kind.rights(), file.access),
                    file.size.map_or(String::new(), |size| thousands(size.div_ceil(1024))),
                    file.position.map_or(String::new(), |at| thousands(at / 1024)),
                    format!("0x{:X}", file.handle),
                    if file.deleted { DELETED.to_string() } else { String::new() },
                    process::local_time(file.modified),
                    file.other_end.map_or(String::new(), |pid| format!("{} ({pid})", name_of(pid))),
                ],
                icon: if disk { file.path } else { String::new() },
                group: 0,
            }
        })
        .collect();
    // Um arquivo mapeado está em uso mesmo sem identificador: sem estes, "ninguém o usa" seria engano.
    let windows = std::env::var("SystemRoot").unwrap_or_default().to_lowercase() + "\\";
    for pid in pids {
        for (path, protection, size) in crate::memory::mapped_files(pid) {
            let lower = path.to_lowercase();
            if open.contains(&(pid, lower.clone())) {
                continue;
            }
            let mark = if lower.starts_with(&windows) { MAPPED_BY_WINDOWS } else { MAPPED };
            rows.push(Row {
                key: format!("{pid}:0:{mark}{path}"),
                cells: vec![
                    name_of(pid),
                    pid.to_string(),
                    "Arquivo mapeado".to_string(),
                    path.clone(),
                    crate::memory::protection_text(protection).to_string(),
                    thousands((size as u64).div_ceil(1024)),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                ],
                icon: path,
                group: 0,
            });
        }
    }
    let others = crate::objects::list(None);
    let mut note = partial(&stats);
    match others {
        Some(found) => {
            if found.cut {
                note.push("há mais objetos do que cabe mostrar".to_string());
            }
            rows.extend(found.objects.into_iter().map(|object| {
                let name = name_of(object.pid);
                let access = crate::objects::access_text(&object.kind, object.access);
                Row {
                    key: format!("{}:{}:{}", object.pid, object.handle, object.kind),
                    cells: vec![name, object.pid.to_string(), crate::objects::kind_text(&object.kind).to_string(), object.name, access, String::new(), String::new(), format!("0x{:X}", object.handle), String::new(), String::new(), String::new()],
                    icon: String::new(),
                    group: 0,
                }
            }));
        }
        None => note.push("este Windows não informa os identificadores abertos".to_string()),
    }
    Data { groups: Vec::new(), rows, note: note.join("; "), ..Default::default() }
}

/// O tipo do objeto de uma linha que não é de arquivo nem de pasta.
pub fn object_kind(row: &Row) -> Option<&str> {
    row.key.splitn(3, ':').nth(2).filter(|kind| !kind.starts_with(MAPPED))
}

/// Um arquivo já apagado que ainda ocupa espaço, por estar aberto.
pub fn deleted(row: &Row) -> bool {
    row.cells.get(8).is_some_and(|text| text == DELETED)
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

// --- O que outras páginas também usam ----------------------------------------------

/// O que o BIOS diz da máquina, pelo nome que o Windows dá.
pub fn bios_value(name: &str) -> String {
    reg_value(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\BIOS", name)
}

/// Um valor do registro como texto (REG_SZ, REG_EXPAND_SZ ou REG_DWORD).
pub fn reg_value(root: HKEY, path: &str, name: &str) -> String {
    let Some(key) = Key::open(root, path, KEY_WOW64_64KEY) else { return String::new() };
    key.values()
        .into_iter()
        .find(|(value, _, _)| value.eq_ignore_ascii_case(name))
        .map(|(_, kind, data)| match kind {
            4 if data.len() >= 4 => u32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string(),
            _ => reg_text(kind, &data),
        })
        .unwrap_or_default()
}

/// O espaço livre e o total de uma unidade ("C:\\"), em bytes.
pub fn free_space(root: &str) -> Option<(u64, u64)> {
    let path: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
    let (mut free, mut total) = (0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), None, Some(&mut total), Some(&mut free)) }.ok()?;
    (total > 0).then_some((free, total))
}

// --- Navegador WMI -----------------------------------------------------------------

/// Onde o navegador está: o espaço de nomes e, se houver, a classe aberta ou a consulta feita.
struct WmiView {
    namespace: String,
    class: Option<String>,
    query: Option<String>,
}

static WMI: Mutex<WmiView> = Mutex::new(WmiView { namespace: String::new(), class: None, query: None });

fn wmi_view() -> std::sync::MutexGuard<'static, WmiView> {
    let mut view = WMI.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if view.namespace.is_empty() {
        view.namespace = r"root\CIMV2".to_string();
    }
    view
}

/// Segue uma linha do navegador: entra num espaço de nomes, abre uma classe
/// ou volta. Devolve se havia para onde ir.
pub fn wmi_open(key: &str) -> bool {
    let mut view = wmi_view();
    if let Some(namespace) = key.strip_prefix("ns:") {
        view.namespace = namespace.to_string();
        (view.class, view.query) = (None, None);
    } else if let Some(class) = key.strip_prefix("class:").or_else(|| key.strip_prefix(PARENT)) {
        (view.class, view.query) = (Some(class.to_string()), None);
    } else if key == "back" {
        (view.class, view.query) = (None, None);
    } else {
        return false;
    }
    true
}

/// As linhas que levam à classe-mãe e à caixa da consulta.
pub const PARENT: &str = "parent:";
pub const QUERY: &str = "query";

/// O espaço de nomes aberto, onde a consulta escrita é feita.
pub fn wmi_namespace() -> String {
    wmi_view().namespace.clone()
}

/// Mostra as respostas de uma consulta escrita pela pessoa.
pub fn wmi_ask(wql: &str) {
    let mut view = wmi_view();
    (view.class, view.query) = (None, Some(wql.to_string()));
}

/// Quantas respostas de uma consulta escrita são mostradas.
const ANSWERS: usize = 1000;

fn wmi_row(key: String, name: String, value: String, kind: &str, group: usize) -> Row {
    Row { key, cells: vec![name, value, kind.to_string(), String::new()], icon: String::new(), group }
}

/// O tipo de uma propriedade, com a unidade, e se é das que identificam a instância.
fn wmi_kind(one: &crate::wmi::Property) -> String {
    let kind = if one.units.is_empty() { one.kind.clone() } else { format!("{} ({})", one.kind, one.units) };
    if one.key { format!("{kind}, propriedade-chave") } else { kind }
}

/// As instâncias que vieram, cada uma num grupo.
fn wmi_instances(data: &mut Data, answer: Result<Vec<Vec<(String, String)>>, String>, limit: usize, info: Option<&crate::wmi::ClassInfo>) {
    let known: std::collections::HashMap<&str, &crate::wmi::Property> = info.map_or_else(Default::default, |info| info.properties.iter().map(|one| (one.name.as_str(), one)).collect());
    let group = data.groups.len();
    match answer {
        Ok(instances) if instances.is_empty() => {
            data.groups.push("Instâncias".to_string());
            data.rows.push(wmi_row("none".to_string(), "Nenhuma instância".to_string(), String::new(), "", group));
        }
        Ok(instances) => {
            let total = instances.len();
            for (index, instance) in instances.into_iter().enumerate() {
                let caption = ["Name", "Caption", "DeviceID", "Description", "displayName"]
                    .iter()
                    .find_map(|wanted| instance.iter().find(|(name, value)| name.eq_ignore_ascii_case(wanted) && !value.is_empty()))
                    .map_or(String::new(), |(_, value)| format!(": {value}"));
                let more = if total == limit { " (lista limitada)" } else { "" };
                let title = format!("Instância {} de {total}{more}{caption}", index + 1);
                let group = data.group(title.as_str(), &["Instâncias", &title]);
                for (name, value) in instance {
                    let about = known.get(name.as_str());
                    let value = about.and_then(|one| one.named(&value)).map(|text| format!("{value} ({text})")).unwrap_or(value);
                    let mut line = wmi_row(format!("i{index}:{name}"), name.clone(), value, &about.map_or(String::new(), |one| wmi_kind(one)), group);
                    line.cells[3] = about.map_or(String::new(), |one| one.description.replace(['\r', '\n'], " "));
                    data.rows.push(line);
                }
            }
        }
        Err(error) => {
            data.groups.push("Instâncias".to_string());
            data.rows.push(wmi_row("error2".to_string(), "Não foi possível consultar as instâncias".to_string(), error, "", group));
        }
    }
}

pub fn wmi_browser(_: Vec<u32>) -> Data {
    let (namespace, class, asked) = {
        let view = wmi_view();
        (view.namespace.clone(), view.class.clone(), view.query.clone())
    };
    let mut data = Data::default();
    let row = wmi_row;
    let described = |mut row: Row, text: &str| {
        row.cells[3] = text.replace(['\r', '\n'], " ");
        row
    };
    if let Some(wql) = asked {
        data.groups.push("Navegação".to_string());
        data.rows.push(row("back".to_string(), format!("‹ Voltar para as classes de {namespace}"), String::new(), "", 0));
        data.rows.push(row(QUERY.to_string(), "Mudar a consulta WQL…".to_string(), wql.clone(), "Consulta", 0));
        // A caixa já conferiu; aqui de novo, porque é daqui que ela sai para o Windows.
        let answer = if crate::wmi::only_reads(&wql) { crate::wmi::query(&namespace, &wql, ANSWERS) } else { Err("só valem consultas que leem: SELECT, ASSOCIATORS OF e REFERENCES OF".to_string()) };
        let info = crate::wmi::class_of(&wql).and_then(|class| crate::wmi::class_info(&namespace, class).ok());
        wmi_instances(&mut data, answer, ANSWERS, info.as_ref());
        return data;
    }
    let Some(class) = class else {
        // A lista do espaço de nomes: os filhos dele e as classes.
        data.groups.push(format!("Espaços de nomes em {namespace}"));
        if let Some((parent, _)) = namespace.rsplit_once('\\') {
            data.rows.push(row(format!("ns:{parent}"), format!("‹ Subir para {parent}"), String::new(), "Espaço de nomes", 0));
        }
        data.rows.push(row(QUERY.to_string(), "Escrever uma consulta WQL…".to_string(), String::new(), "Consulta", 0));
        for child in crate::wmi::namespaces(&namespace).unwrap_or_default() {
            data.rows.push(row(format!("ns:{namespace}\\{child}"), child, String::new(), "Espaço de nomes", 0));
        }
        data.groups.push(format!("Classes de {namespace} (duplo clique abre)"));
        match crate::wmi::classes(&namespace, false) {
            Ok(classes) => data.rows.extend(classes.into_iter().map(|class| row(format!("class:{class}"), class, String::new(), "Classe", 1))),
            Err(error) => data.rows.push(row("error".to_string(), "Não foi possível listar as classes".to_string(), error, "", 1)),
        }
        return data;
    };

    data.groups.push("Navegação".to_string());
    data.rows.push(row("back".to_string(), format!("‹ Voltar para as classes de {namespace}"), String::new(), "", 0));
    // O tipo, a unidade, a descrição e os nomes dos valores vêm da definição da classe.
    let info = crate::wmi::class_info(&namespace, &class);
    const LIMIT: usize = 200;
    wmi_instances(&mut data, crate::wmi::query(&namespace, &format!("SELECT * FROM {class}"), LIMIT), LIMIT, info.as_ref().ok());
    // Por último, a definição da classe.
    let group = data.groups.len();
    data.groups.push(format!("{class}: propriedades e métodos"));
    match &info {
        Ok(info) => {
            if !info.parent.is_empty() {
                data.rows.push(row(format!("{PARENT}{}", info.parent), "Classe-mãe".to_string(), info.parent.clone(), "Classe", group));
            }
            data.rows.push(row("provider".to_string(), "Provedor".to_string(), if info.provider.is_empty() { "Nenhum: ela só guarda o que lhe gravaram".to_string() } else { info.provider.clone() }, "", group));
            if !info.description.is_empty() {
                data.rows.push(described(row("about".to_string(), class.clone(), String::new(), "Classe", group), &info.description));
            }
            data.rows.extend(info.properties.iter().map(|one| {
                let values: Vec<String> = one.values.iter().map(|(value, name)| if value == name { name.clone() } else { format!("{value} = {name}") }).collect();
                described(row(format!("p:{}", one.name), one.name.clone(), values.join(", "), &wmi_kind(one), group), &one.description)
            }));
            data.rows.extend(info.methods.iter().map(|(name, text)| described(row(format!("m:{name}"), format!("{name}()"), String::new(), "Método", group), text)));
        }
        Err(error) => data.rows.push(row("error".to_string(), "Não foi possível ler a classe".to_string(), error.clone(), "", group)),
    }
    data
}

/// Na árvore: as classes pelo começo do nome ("Win32", e dentro dele
/// "Win32_PerfRawData") e a definição de uma em propriedades e métodos.
pub fn wmi_steps(row: &Row) -> Vec<Step> {
    let several = |place, name: &str| vec![Step { name: name.to_string(), place, keep: Keep::Several }];
    if let Some(class) = row.key.strip_prefix("class:") {
        let start = class.len() - class.trim_start_matches('_').len();
        // Os cortes em cada "_", depois do primeiro nome.
        let cuts: Vec<usize> = class[start..].match_indices('_').map(|(at, _)| start + at).take(2).collect();
        let whole = if cuts.is_empty() && start > 0 { vec![&class[..start]] } else { cuts.iter().map(|&at| &class[..at]).collect() };
        return whole.into_iter().map(|name| Step { name: name.to_string(), place: crate::sections::LOOSE, keep: Keep::Many }).collect();
    }
    match row.key.split_once(':') {
        Some(("p", _)) => several(0, "Propriedades"),
        Some(("m", _)) => several(1, "Métodos"),
        _ => Vec::new(),
    }
}

/// Na árvore da comparação: o que houve e com o quê.
pub fn comparison_steps(row: &Row) -> Vec<Step> {
    const CHANGES: [(&str, &str); 3] = [("Adicionado", "Adicionados"), ("Removido", "Removidos"), ("Alterado", "Alterados")];
    const ITEMS: [(&str, &str); 8] = [
        ("Pasta", "Pastas"),
        ("Arquivo", "Arquivos"),
        ("Chave", "Chaves"),
        ("Valor", "Valores"),
        ("Porta à escuta", "Portas à escuta"),
        ("Conta", "Contas"),
        ("Grupo", "Grupos"),
        ("Serviço em execução", "Serviços em execução"),
    ];
    let step = |names: &[(&str, &str)], cell: usize| {
        let place = names.iter().position(|(one, _)| row.cells.get(cell).is_some_and(|text| text == one))?;
        Some(Step { name: names[place].1.to_string(), place, keep: Keep::Several })
    };
    [step(&CHANGES, 0), step(&ITEMS, 1)].into_iter().flatten().collect()
}

// --- Imagens do sistema --------------------------------------------------------------

/// Uma imagem sendo criada em segundo plano.
struct Creating {
    name: String,
    progress: Arc<crate::snapshot::Progress>,
    /// O resultado, quando a criação termina com erro.
    error: Option<String>,
    done: bool,
    /// Uma passageira, só para ver o que mudou desde esta outra até agora.
    since: Option<String>,
}

static CREATING: Mutex<Option<Creating>> = Mutex::new(None);
/// A imagem marcada para comparação (caminho do arquivo).
static MARKED: Mutex<Option<String>> = Mutex::new(None);
/// As duas imagens da comparação aberta: (antiga, nova).
static COMPARING: Mutex<Option<(String, String)>> = Mutex::new(None);
/// A imagem passageira do estado de agora, aberta: o Windows a apaga ao se soltar o arquivo,
/// mesmo que o programa morra.
static PRESENT: Mutex<Option<(String, std::fs::File)>> = Mutex::new(None);
/// A pasta das imagens, ao lado do arquivo de configurações.
static IMAGES_DIR: OnceLock<PathBuf> = OnceLock::new();

fn lock<T>(mutex: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Diz onde as imagens ficam (chamado uma vez, na partida).
pub fn set_images_dir(dir: PathBuf) {
    let _ = IMAGES_DIR.set(dir);
}

fn images_dir() -> PathBuf {
    IMAGES_DIR.get().cloned().unwrap_or_else(|| std::env::temp_dir().join("ExploreYourSystem").join("snapshots"))
}

fn scope_label(scope: crate::snapshot::Scope) -> &'static str {
    match scope {
        crate::snapshot::Scope::Files => "Arquivos",
        crate::snapshot::Scope::Registry => "Registro",
        crate::snapshot::Scope::Both => "Arquivos e registro",
    }
}

/// As imagens guardadas e, no alto, a que está sendo criada.
pub fn images(_: &Metrics) -> Data {
    let mut rows = Vec::new();
    {
        let mut creating = lock(&CREATING);
        if let Some(state) = creating.as_ref() {
            let items = thousands(state.progress.items.load(Ordering::Relaxed));
            let (status, detail) = match (&state.error, state.done) {
                (Some(error), _) => ("Falhou", error.clone()),
                (None, true) if state.since.is_some() => ("Concluída", "duplo clique mostra o que mudou".to_string()),
                (None, true) => ("Concluída", String::new()),
                (None, false) => ("Criando…", format!("{items} itens lidos (botão direito ▸ Cancelar criação)")),
            };
            rows.push(Row { key: "creating".to_string(), cells: vec![state.name.clone(), status.to_string(), String::new(), detail, String::new(), String::new()], icon: String::new(), group: 0 });
            // Concluída sem erro: a linha some e a imagem aparece na lista.
            if state.done && state.error.is_none() && state.since.is_none() {
                rows.clear();
                *creating = None;
            }
        }
    }
    let marked = lock(&MARKED).clone();
    for info in crate::snapshot::list(&images_dir()) {
        let path = info.path.to_string_lossy().into_owned();
        let mut content = Vec::new();
        if info.files > 0 {
            content.push(format!("{} arquivos", thousands(info.files)));
        }
        if info.keys > 0 {
            content.push(format!("{} chaves", thousands(info.keys)));
            content.push(format!("{} valores", thousands(info.values)));
        }
        let name = if marked.as_deref() == Some(path.as_str()) { format!("{} (marcada para comparar)", info.name) } else { info.name };
        rows.push(Row { key: path.clone(), cells: vec![name, info.created, scope_label(info.scope).to_string(), content.join(", "), path.clone(), crate::perf::bytes(info.size as f64)], icon: path, group: 0 });
    }
    Data { groups: Vec::new(), rows, ..Default::default() }
}

/// Começa a criar uma imagem em segundo plano. `scope`: 0 arquivos, 1 registro, 2 ambos.
pub fn create_image(scope: usize) -> Result<(), String> {
    let scope = [crate::snapshot::Scope::Files, crate::snapshot::Scope::Registry, crate::snapshot::Scope::Both][scope.min(2)];
    start_image(scope, None, || {})
}

/// Compara a imagem `path` com o computador como está: lê tudo de novo, sem guardar nada, e
/// chama `ready` (noutra thread) quando dá para mostrar.
pub fn compare_now(path: &str, ready: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let scope = crate::snapshot::scope_of(std::path::Path::new(path)).ok_or_else(|| "O arquivo não é uma imagem do sistema válida".to_string())?;
    start_image(scope, Some(path.to_string()), ready)
}

/// A comparação com o estado de agora está pronta? Se sim, passa a ser a da página.
pub fn show_present() -> bool {
    let mut creating = lock(&CREATING);
    let Some(old) = creating.as_ref().filter(|state| state.done && state.error.is_none()).and_then(|state| state.since.clone()) else { return false };
    let Some(new) = lock(&PRESENT).as_ref().map(|(path, _)| path.clone()) else { return false };
    *creating = None;
    *lock(&COMPARING) = Some((old, new));
    true
}

/// Segura a imagem passageira: ela some do disco quando a próxima tomar o lugar ou o programa sair.
fn hold(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE_AND_READ: u32 = 0x0001_0000 | 0x8000_0000;
    const DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let file = std::fs::OpenOptions::new().access_mode(DELETE_AND_READ).custom_flags(DELETE_ON_CLOSE).open(path)?;
    *lock(&PRESENT) = Some((path.to_string_lossy().into_owned(), file));
    Ok(())
}

fn start_image(scope: crate::snapshot::Scope, since: Option<String>, ready: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let mut creating = lock(&CREATING);
    if creating.as_ref().is_some_and(|state| !state.done) {
        return Err("Já há uma imagem sendo criada.".to_string());
    }
    // Agora, em FILETIME (centenas de nanossegundos desde 1601).
    let since_1601 = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() / 100) as i64 + 116_444_736_000_000_000;
    let now = process::local_time(since_1601);
    // "19/12/2026 10:45:02" → "2026-12-19 10.45.02" (ordena e serve de nome de arquivo).
    let stamp = match (now.get(6..10), now.get(3..5), now.get(0..2), now.get(11..)) {
        (Some(year), Some(month), Some(day), Some(time)) => format!("{year}-{month}-{day} {}", time.replace(':', ".")),
        _ => now.replace(['/', ':'], "-"),
    };
    let name = format!("{stamp} {}", if since.is_some() { "o estado de agora" } else { scope_label(scope) });
    let progress = Arc::new(crate::snapshot::Progress::default());
    *creating = Some(Creating { name: name.clone(), progress: progress.clone(), error: None, done: false, since: since.clone() });
    drop(creating);
    let dir = if since.is_some() { std::env::temp_dir().join("ExploreYourSystem") } else { images_dir() };
    let spawned = std::thread::Builder::new().name("imagem".into()).spawn(move || {
        let _ = std::fs::create_dir_all(&dir);
        let mut result = crate::snapshot::create(&dir, &name, scope, &progress);
        if since.is_some()
            && let Ok(info) = &result
            && let Err(error) = hold(&info.path)
        {
            let _ = std::fs::remove_file(&info.path);
            result = Err(format!("Não foi possível gravar a imagem: {error}"));
        }
        let worked = result.is_ok();
        if let Some(state) = lock(&CREATING).as_mut() {
            state.done = true;
            state.error = result.err().filter(|error| error != "Cancelado");
            if !worked {
                state.since = None;
            }
        }
        if worked {
            ready();
        }
    });
    if spawned.is_err() {
        *lock(&CREATING) = None;
        return Err("Não foi possível iniciar a criação da imagem.".to_string());
    }
    Ok(())
}

/// Há uma imagem sendo criada agora?
pub fn creating_image() -> bool {
    lock(&CREATING).as_ref().is_some_and(|state| !state.done)
}

pub fn cancel_image() {
    if let Some(state) = lock(&CREATING).as_ref() {
        state.progress.cancel.store(true, Ordering::Relaxed);
    }
}

/// Marca (ou desmarca) a imagem que será comparada com outra.
pub fn mark_image(path: &str) {
    let mut marked = lock(&MARKED);
    *marked = if marked.as_deref() == Some(path) { None } else { Some(path.to_string()) };
}

pub fn marked_image() -> Option<String> {
    lock(&MARKED).clone()
}

/// Prepara a comparação entre a imagem marcada e `path` (a mais antiga das
/// duas vem primeiro: os nomes começam pela data).
pub fn compare_images(path: &str) -> bool {
    let Some(marked) = marked_image().filter(|marked| marked != path) else { return false };
    let (old, new) = if marked.as_str() <= path { (marked, path.to_string()) } else { (path.to_string(), marked) };
    *lock(&COMPARING) = Some((old, new));
    true
}

pub fn delete_image(path: &str) -> Result<(), String> {
    let mut marked = lock(&MARKED);
    if marked.as_deref() == Some(path) {
        *marked = None;
    }
    crate::snapshot::delete(std::path::Path::new(path))
}

/// As diferenças entre as duas imagens escolhidas.
pub fn comparison(_: Vec<u32>) -> Data {
    const LIMIT: usize = 50_000;
    let mut data = Data { groups: vec!["Navegação".to_string()], rows: Vec::new(), ..Default::default() };
    data.rows.push(Row {
        key: "back".to_string(),
        cells: vec!["‹ Voltar".to_string(), String::new(), "para a lista de imagens do sistema (duplo clique ou Enter)".to_string(), String::new()],
        icon: String::new(),
        group: 0,
    });
    let Some((old, new)) = lock(&COMPARING).clone() else { return data };
    let name = |path: &str| std::path::Path::new(path).file_stem().map_or(String::new(), |stem| stem.to_string_lossy().into_owned());
    match crate::snapshot::compare(std::path::Path::new(&old), std::path::Path::new(&new), LIMIT) {
        Ok(differences) => {
            let more = if differences.len() >= LIMIT { " — lista limitada" } else { "" };
            data.groups.push(format!("De \"{}\" para \"{}\"{more}", name(&old), name(&new)));
            if differences.is_empty() {
                data.rows.push(Row { key: "same".to_string(), cells: vec!["Nenhuma diferença".to_string(), String::new(), String::new(), String::new()], icon: String::new(), group: 1 });
            }
            for (index, difference) in differences.into_iter().enumerate() {
                let change = match difference.change {
                    crate::snapshot::Change::Added => "Adicionado",
                    crate::snapshot::Change::Removed => "Removido",
                    crate::snapshot::Change::Modified => "Alterado",
                };
                let (item, on_disk) = match difference.item {
                    crate::snapshot::Item::File => ("Arquivo", true),
                    crate::snapshot::Item::Folder => ("Pasta", true),
                    crate::snapshot::Item::Key => ("Chave", false),
                    crate::snapshot::Item::Value => ("Valor", false),
                    crate::snapshot::Item::Port => ("Porta à escuta", false),
                    crate::snapshot::Item::Account => ("Conta", false),
                    crate::snapshot::Item::Group => ("Grupo", false),
                    crate::snapshot::Item::Service => ("Serviço em execução", false),
                };
                // Só o que ainda existe em disco serve para Explorar e Propriedades.
                let icon = if on_disk && difference.change != crate::snapshot::Change::Removed { difference.path.clone() } else { String::new() };
                data.rows.push(Row { key: index.to_string(), cells: vec![change.to_string(), item.to_string(), difference.path, difference.detail], icon, group: 1 });
            }
        }
        Err(error) => {
            data.groups.push("Comparação".to_string());
            data.rows.push(Row { key: "error".to_string(), cells: vec!["Não foi possível comparar".to_string(), String::new(), error, String::new()], icon: String::new(), group: 1 });
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(steps: Vec<Step>) -> Vec<String> {
        steps.into_iter().map(|step| step.name).collect()
    }

    fn row(key: &str, cells: &[&str], icon: &str) -> Row {
        Row { key: key.to_string(), cells: cells.iter().map(|cell| cell.to_string()).collect(), icon: icon.to_string(), group: 0 }
    }

    #[test]
    fn niveis_do_wmi_e_da_comparacao() {
        for (class, path) in [
            ("Win32_Process", &["Win32"][..]),
            ("Win32_PerfRawData_PerfOS_Memory", &["Win32", "Win32_PerfRawData"]),
            ("__Event", &["__"]),
            ("__NAMESPACE_X", &["__NAMESPACE"]),
            ("StdRegProv", &[]),
        ] {
            assert_eq!(names(wmi_steps(&row(&format!("class:{class}"), &[class], ""))), path);
        }
        assert_eq!(names(wmi_steps(&row("m:Create", &["Create()"], ""))), ["Métodos"]);
        assert!(wmi_steps(&row("i0:Name", &["Name"], "")).is_empty());
        assert_eq!(names(comparison_steps(&row("0", &["Removido", "Chave"], ""))), ["Removidos", "Chaves"]);
        assert!(comparison_steps(&row("back", &["‹ Voltar", ""], "")).is_empty());
    }
}
