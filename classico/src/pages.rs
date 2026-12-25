//! As páginas: o que cada lista mostra e de onde vem.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::aw;
use crate::config::{folder_of, name_of};
use crate::reg::Key;
use crate::sensors::Sensors;
use crate::sys::{self, Sys, snapshot, u16_at, u32_at, windows};
use crate::text::*;
use crate::win::*;

pub struct Column {
    pub name: &'static str,
    /// Em pontos de uma tela comum (96 por polegada).
    pub width: i32,
    pub right: bool,
    /// Aparece sem que a pessoa peça.
    pub shown: bool,
}

const fn col(name: &'static str, width: i32) -> Column {
    Column { name, width, right: false, shown: true }
}
const fn num(name: &'static str, width: i32) -> Column {
    Column { name, width, right: true, shown: true }
}
const fn more(column: Column) -> Column {
    Column { shown: false, ..column }
}

pub struct Page {
    /// O nome gravado nas opções.
    pub key: &'static str,
    pub name: &'static str,
    /// O ramo dela na árvore lateral (`BRANCHES`).
    pub branch: usize,
    /// De quantos em quantos segundos se relê; 0 = só quando a pessoa pede.
    pub every: u32,
    /// A coluna por que a lista começa ordenada (negativo: na ordem em que vem).
    pub sort: i32,
    pub columns: &'static [Column],
}

pub const TASKS: usize = 0;
pub const PROCESSES: usize = 1;
pub const MODULES: usize = 2;
pub const CHARTS: usize = 3;
pub const NETWORK: usize = 4;
pub const HARDWARE: usize = 5;
pub const DISKS: usize = 6;
pub const SENSORS: usize = 7;
pub const SERVICES: usize = 8;
pub const DRIVERS: usize = 9;
pub const CONNECTIONS: usize = 10;
pub const WINDOWS: usize = 11;
pub const AUTORUNS: usize = 12;
pub const UNINSTALL: usize = 13;
pub const USERS: usize = 14;
pub const INFO: usize = 15;
pub const HISTORY: usize = 16;
/// A coluna "Seu limite" dos Sensores: um clique nela o define.
pub const LIMIT: usize = 4;

/// Os ramos da árvore lateral, os mesmos do programa principal.
pub const BRANCHES: [&str; 3] = ["Programas", "Monitoramento", "Sistema"];

/// Os assuntos das colunas de Processos, no menu delas: o nome e as posições.
pub const SUBJECTS: [(&str, &[usize]); 6] = [
    ("Processo", &[0, 1, 8, 16, 11]),
    ("Arquivo", &[6, 7, 14, 15]),
    ("Segurança", &[5, 12]),
    ("Processador", &[2, 9, 13, 4]),
    ("Memória", &[3, 10]),
    ("E/S", &[17, 18]),
];

pub static PAGES: [Page; 17] = [
    Page { key: "tasks", name: "Tarefas", branch: 0, every: 1, sort: 0, columns: &[col("Tarefa", 330), col("Estado", 110), col("Nome da imagem", 120), num("PID", 80)] },
    Page {
        key: "processes",
        name: "Processos",
        branch: 0,
        every: 1,
        sort: 0,
        columns: &[
            col("Nome da imagem", 190),
            num("PID", 80),
            num("CPU", 60),
            num("Mem usada (K)", 100),
            num("Threads", 60),
            col("Usuário", 90),
            col("Descrição", 180),
            col("Caminho", 260),
            more(num("PID do pai", 80)),
            more(num("Tempo CPU", 80)),
            more(num("Tam. VM (K)", 90)),
            more(num("Identificadores", 80)),
            more(num("Sessão", 60)),
            more(col("Prioridade", 90)),
            more(col("Nome da empresa", 140)),
            more(col("Linha de comando", 260)),
            more(col("Horário de inicialização", 130)),
            more(num("Dados lidos E/S (K)", 90)),
            more(num("Dados gravados E/S (K)", 90)),
        ],
    },
    Page {
        key: "modules",
        name: "Módulos",
        branch: 0,
        every: 0,
        sort: 0,
        columns: &[col("Nome da imagem", 140), col("Descrição", 180), col("Nome da empresa", 130), col("PIDs", 140), col("Caminho", 280)],
    },
    Page { key: "charts", name: "Performance", branch: 1, every: 1, sort: -1, columns: &[] },
    Page {
        key: "network",
        name: "Rede",
        branch: 1,
        every: 1,
        sort: 0,
        columns: &[
            col("Interface", 220),
            num("Recebendo", 80),
            num("Enviando", 80),
            num("Total recebido", 90),
            num("Total enviado", 90),
            num("Velocidade", 80),
            col("Endereços IPv4", 110),
            col("Endereço físico (MAC)", 120),
            col("Estado", 80),
            num("Pacotes com erro", 80),
        ],
    },
    Page { key: "hardware", name: "Processador e placa-mãe", branch: 1, every: 1, sort: -1, columns: &[col("Item", 230), col("Valor", 200), col("Detalhes", 300)] },
    Page { key: "disks", name: "Discos", branch: 1, every: 2, sort: -1, columns: &[col("Item", 260), col("Valor", 150), col("Detalhes", 300)] },
    Page { key: "sensors", name: "Sensores", branch: 1, every: 1, sort: -1, columns: &[col("Sensor", 200), num("Agora", 90), num("Mínimo", 80), num("Máximo", 80), num("Seu limite", 130), col("Detalhes", 200)] },
    Page {
        key: "services",
        name: "Serviços",
        branch: 2,
        every: 0,
        sort: 0,
        columns: &[col("Nome do serviço", 230), col("Estado", 80), col("Tipo de início", 90), col("Nome curto", 110), col("Linha de comando", 260)],
    },
    Page {
        key: "drivers",
        name: "Drivers",
        branch: 2,
        every: 0,
        sort: 0,
        columns: &[col("Nome do driver", 210), col("Estado", 80), col("Tipo de início", 90), col("Nome curto", 110), col("Caminho", 260)],
    },
    Page {
        key: "connections",
        name: "Conexões",
        branch: 0,
        every: 2,
        sort: -1,
        columns: &[
            col("Nome da imagem", 180),
            num("PID", 80),
            col("Tipo", 50),
            col("De", 110),
            num("Porta de origem", 70),
            col("Para", 110),
            num("Porta de destino", 70),
            col("Estado", 100),
        ],
    },
    Page {
        key: "windows",
        name: "Janelas",
        branch: 0,
        every: 0,
        sort: 0,
        columns: &[col("Nome da janela", 260), col("Nome de classe", 150), col("Estado", 80), col("Nome da imagem", 120), num("PID", 80)],
    },
    Page {
        key: "autoruns",
        name: "Execuções automáticas",
        branch: 2,
        every: 0,
        sort: -1,
        columns: &[col("Nome do valor", 230), col("Linha de comando", 300), col("Nome da empresa", 130), col("Descrição", 160)],
    },
    Page {
        key: "uninstall",
        name: "Desinstaladores",
        branch: 2,
        every: 0,
        sort: 0,
        columns: &[col("Nome do produto", 260), col("Nome da empresa", 140), col("Versão", 90), col("Linha de comando", 260)],
    },
    Page { key: "users", name: "Usuários", branch: 2, every: 0, sort: 0, columns: &[col("Usuário", 150), num("ID", 50), col("Estado", 110), col("Sessão", 120), col("Nome do cliente", 120), col("Domínio", 120)] },
    Page { key: "info", name: "Informações adicionais", branch: 2, every: 0, sort: -1, columns: &[col("Item", 260), col("Valor", 420)] },
    Page { key: "history", name: "Histórico", branch: 2, every: 1, sort: -1, columns: &[col("Tempo", 130), col("Evento", 130), col("Nome da imagem", 240), num("PID", 80), col("Caminho", 300)] },
];

#[derive(Clone, PartialEq, Default)]
pub struct Cell {
    pub text: String,
    /// Por onde se ordena, quando o texto não serve.
    pub number: Option<i64>,
}

/// O que uma linha representa, para os comandos do menu.
#[derive(Clone, PartialEq, Default)]
pub enum Target {
    #[default]
    Nothing,
    Service(String),
    /// Um valor do registro: raiz, chave e nome.
    Value(H, String, String),
    File(String),
    Session(u32),
    Connection([u32; 5]),
    Sensor(String),
}

/// Se a linha é só um nó da árvore, que some na lista corrida.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Node {
    #[default]
    No,
    /// Fica no lugar em que a página o pôs, qualquer que seja a ordem.
    Fixed,
    /// Vai para onde a ordem mandar.
    Loose,
}

#[derive(Clone, PartialEq, Default)]
pub struct Row {
    /// Identifica a linha entre uma leitura e outra.
    pub key: String,
    /// A linha de cima na árvore.
    pub parent: Option<String>,
    pub node: Node,
    pub cells: Vec<Cell>,
    /// O arquivo que dá o ícone.
    pub path: String,
    pub pid: u32,
    pub window: H,
    /// A linha de comando, onde ela é o que interessa.
    pub command: String,
    pub target: Target,
}

fn t(text: impl ToString) -> Cell {
    Cell { text: text.to_string(), number: None }
}
fn n(value: impl TryInto<i64>) -> Cell {
    let value = value.try_into().unwrap_or(i64::MAX);
    Cell { text: thousands(value.max(0) as u64), number: Some(value) }
}
/// Um número de identificação, sem separador de milhar. Os do Windows 95 são
/// endereços embaralhados: em hexadecimal, como todo mundo os mostra.
fn id(value: u32) -> Cell {
    Cell { text: if windows().nt { value.to_string() } else { format!("{value:08X}") }, number: Some(value as i64) }
}
fn valued(text: String, value: impl TryInto<i64>) -> Cell {
    Cell { text, number: value.try_into().ok() }
}
fn maybe<V>(value: Option<V>, make: impl FnOnce(V) -> Cell) -> Cell {
    value.map_or(Cell { text: "-".to_string(), number: Some(-1) }, make)
}

/// O grupo a que as linhas seguintes pertencem.
fn group(name: String, columns: usize) -> Row {
    let mut cells = vec![Cell::default(); columns];
    cells[0].text = name.clone();
    Row { key: name, cells, node: Node::Fixed, ..Row::default() }
}

/// Uma linha só, dizendo por que não há mais nada.
fn message(text: &str, columns: usize) -> Vec<Row> {
    vec![Row { node: Node::No, ..group(tr(text), columns) }]
}

/// Um nível a mais na árvore: as linhas de mesmo nome (o que `name` diz) ficam
/// sob um nó, dentro de onde já estavam. Quem está sozinho não ganha nó, e um
/// nó com tudo dentro não existe: só gastaria uma linha e um recuo. Com `places`,
/// os nomes têm ordem certa; sem, são os programas e as empresas.
fn divide(rows: &mut Vec<Row>, places: &[&str], name: impl Fn(&Row) -> String) {
    // O nó de cima, o nome e quantas linhas, na ordem em que apareceram.
    let mut found: Vec<(Option<String>, String, usize)> = Vec::new();
    let at = |found: &[(Option<String>, String, usize)], row: &Row, name: &str| found.iter().position(|(up, known, _)| known == name && *up == row.parent);
    for row in rows.iter().filter(|row| row.node == Node::No) {
        let own = name(row);
        match at(&found, row, &own) {
            Some(i) => found[i].2 += 1,
            None => found.push((row.parent.clone(), own, 1)),
        }
    }
    let kept = |i: usize| {
        let (up, name, count) = &found[i];
        let alone = found.iter().filter(|(other, ..)| other == up).count() < 2;
        !name.is_empty() && !alone && *count > 1
    };
    let key = |up: &Option<String>, name: &str| format!("{}\t{name}", up.as_deref().unwrap_or(""));
    for row in rows.iter_mut().filter(|row| row.node == Node::No) {
        let own = name(row);
        if let Some(i) = at(&found, row, &own).filter(|&i| kept(i)) {
            row.parent = Some(key(&found[i].0, &own));
        }
    }
    let columns = rows.first().map_or(1, |row| row.cells.len());
    let mut nodes: Vec<usize> = (0..found.len()).filter(|&i| kept(i)).collect();
    nodes.sort_by_key(|&i| places.iter().position(|place| tr(place) == found[i].1));
    let node = if places.is_empty() { Node::Loose } else { Node::Fixed };
    rows.extend(nodes.into_iter().map(|i| {
        let (up, name, _) = &found[i];
        Row { key: key(up, name), parent: up.clone(), node, ..group(name.clone(), columns) }
    }));
}

/// Os níveis que cada página ganha pelo que as linhas dizem, como no programa
/// principal: o programa dono, a empresa, o estado, o dia.
fn arrange(page: usize, rows: &mut Vec<Row>) {
    let cell = |column: usize| move |row: &Row| row.cells.get(column).map_or(String::new(), |cell| cell.text.clone());
    match page {
        TASKS | MODULES => divide(rows, &[], cell(2)),
        CONNECTIONS => divide(rows, &[], cell(0)),
        WINDOWS => divide(rows, &[], cell(3)),
        UNINSTALL => divide(rows, &[], cell(1)),
        SERVICES | DRIVERS => {
            divide(rows, &["Iniciados", "Parados"], |row| match row.cells.get(1).map_or("", |cell| cell.text.as_str()) {
                "" => String::new(),
                state => tr(if state == tr("Parado") { "Parados" } else { "Iniciados" }),
            });
            divide(rows, &START, cell(2));
        }
        // Cada dia é um nó, do mais novo para o mais antigo: a ordem das linhas.
        HISTORY => {
            divide(rows, &[], |row| row.cells[0].text.split(' ').next().unwrap_or("").to_string());
            rows.iter_mut().filter(|row| row.node == Node::Loose).for_each(|row| row.node = Node::Fixed);
        }
        _ => {}
    }
}

pub fn load(page: usize, sys: &mut Sys, sensors: &Sensors, bits: bool) -> Vec<Row> {
    let mut rows = match page {
        TASKS => tasks(sys),
        PROCESSES => processes(sys),
        MODULES => modules(sys),
        NETWORK => network(sys, bits),
        SENSORS => sensors.rows(),
        DISKS => sys.disks.rows(),
        HARDWARE => sys.hardware.rows(crate::hardware::Load { cpu: sys.cpu, cores: &sys.cores, used: sys.ram_used_k, total: sys.ram_total_k, logical: sys.processors, board: &sensors.board_now() }),
        SERVICES => services(0x30),
        DRIVERS => if windows().nt { services(0x0B) } else { virtual_drivers() },
        CONNECTIONS => connections(sys),
        WINDOWS => all_windows(sys),
        AUTORUNS => autoruns(),
        UNINSTALL => uninstallers(),
        USERS => users(),
        INFO => information(sys),
        HISTORY => history(sys),
        _ => Vec::new(),
    };
    arrange(page, &mut rows);
    rows
}

// --- Janelas e tarefas ------------------------------------------------------------------

unsafe extern "system" fn collect(window: H, list: isize) -> i32 {
    unsafe { (*(list as *mut Vec<H>)).push(window) };
    1
}

pub fn windows_open() -> Vec<H> {
    let mut list: Vec<H> = Vec::new();
    unsafe { EnumWindows(collect, &mut list as *mut _ as isize) };
    list
}

pub fn title(window: H) -> String {
    read(260, |to, n| {
        aw!(GetWindowTextA / GetWindowTextW(window, to, n as i32));
    })
}

pub fn pid_of(window: H) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pid
}

fn hung(window: H) -> bool {
    unsafe {
        if windows().nt { IsHungAppWindow(window) != 0 } else { IsHungThread(GetWindowThreadProcessId(window, core::ptr::null_mut())) != 0 }
    }
}

/// O que a barra de tarefas mostraria: visível, com título, sem dono.
fn tasks(sys: &Sys) -> Vec<Row> {
    let mine = unsafe { GetCurrentProcessId() };
    let is_task = |&window: &H| unsafe { IsWindowVisible(window) != 0 && GetWindow(window, 4) == 0 && GetWindowLongA(window, -20) & 0x80 == 0 && pid_of(window) != mine };
    windows_open().into_iter().filter(is_task).map(|window| (window, title(window))).filter(|(_, title)| !title.is_empty() && title != "Program Manager").map(|(window, name)| {
        let pid = pid_of(window);
        window_row(sys, window, pid, |image| vec![t(name), t(tr(if hung(window) { "Não respondendo" } else { "Executando" })), t(image), id(pid)])
    }).collect()
}

fn window_row(sys: &Sys, window: H, pid: u32, cells: impl FnOnce(String) -> Vec<Cell>) -> Row {
    let process = sys.process(pid);
    Row { key: format!("{window:X}"), cells: cells(sys.process_name(pid)), path: process.map_or(String::new(), |p| p.info.path.clone()), pid, window, ..Row::default() }
}

fn all_windows(sys: &Sys) -> Vec<Row> {
    windows_open()
        .into_iter()
        .map(|window| {
            let pid = pid_of(window);
            let class = read(260, |to, n| {
                aw!(GetClassNameA / GetClassNameW(window, to, n as i32));
            });
            let state = unsafe { if IsWindowVisible(window) == 0 { "oculta" } else if IsIconic(window) != 0 { "minimizada" } else { "visível" } };
            window_row(sys, window, pid, |image| vec![t(title(window)), t(class), t(tr(state)), t(image), id(pid)])
        })
        .collect()
}

// --- Processos e módulos -------------------------------------------------------------------

pub fn process_key(pid: u32) -> String {
    format!("{pid:X}")
}

fn processes(sys: &Sys) -> Vec<Row> {
    sys.processes
        .iter()
        .map(|p| {
            // Pai que abriu depois do filho é outro processo com o número reaproveitado.
            let parent = sys.process(p.parent).filter(|above| above.pid != p.pid && above.started <= p.started);
            let info = &p.info;
            Row {
                key: process_key(p.pid),
                parent: parent.map(|above| process_key(above.pid)),
                cells: vec![
                    t(&p.name),
                    id(p.pid),
                    maybe(p.cpu, |v| Cell { text: if v == 0 { String::new() } else { tenths(v as u64) }, number: Some(v as i64) }),
                    n(p.memory_k),
                    n(p.threads),
                    t(&info.user),
                    t(&info.description),
                    t(&info.path),
                    id(p.parent),
                    maybe(p.time, |v| valued(duration(v / 10_000_000), v)),
                    maybe(p.private_k, n),
                    maybe(p.handles, n),
                    maybe(p.session, n),
                    t(tr(sys::priority(p.pid))),
                    t(&info.company),
                    t(&info.command),
                    if p.started == 0 { t("") } else { valued(moment(p.started), p.started) },
                    maybe(p.read, |v| n(v >> 10)),
                    maybe(p.written, |v| n(v >> 10)),
                ],
                path: info.path.clone(),
                pid: p.pid,
                ..Row::default()
            }
        })
        .collect()
}

/// Os arquivos carregados por um processo.
pub fn modules_of(pid: u32) -> Vec<String> {
    let mut list = Vec::new();
    if !windows().nt {
        snapshot(8, pid, 548, Module32First, Module32Next, |entry| list.push(from_page(&entry[288..])));
        return list;
    }
    unsafe {
        let process = OpenProcess(0x410, 0, pid);
        if process == 0 {
            return list;
        }
        let (mut handles, mut needed) = (vec![0; 1024], 0);
        if EnumProcessModules(process, handles.as_mut_ptr(), 4096, &mut needed) != 0 {
            for module in &handles[..(needed as usize / 4).min(1024)] {
                let path = read(260, |to, n| {
                    GetModuleFileNameExW(process, *module, to, n);
                });
                list.push(path.strip_prefix("\\??\\").unwrap_or(&path).to_string());
            }
        }
        CloseHandle(process);
    }
    list
}

fn modules(sys: &Sys) -> Vec<Row> {
    let mut found: Vec<(String, String, Vec<u32>)> = Vec::new();
    for process in &sys.processes {
        for path in modules_of(process.pid).into_iter().filter(|p| !p.is_empty()) {
            let key = path.to_uppercase();
            match found.binary_search_by(|(k, ..)| k.cmp(&key)) {
                Ok(at) => found[at].2.push(process.pid),
                Err(at) => found.insert(at, (key, path, vec![process.pid])),
            }
        }
    }
    found
        .into_iter()
        .map(|(key, path, pids)| {
            let (company, description) = sys::file_version(&path);
            let list = pids.iter().map(|pid| id(*pid).text).collect::<Vec<_>>().join(", ");
            Row { key, cells: vec![t(name_of(&path)), t(description), t(company), t(list), t(&path)], pid: pids[0], path, ..Row::default() }
        })
        .collect()
}

// --- Rede -----------------------------------------------------------------------------------

fn network(sys: &Sys, bits: bool) -> Vec<Row> {
    if !sys.lists_adapters {
        let mut rows = message("Este Windows não informa isto.", 10);
        if let Some((down, up)) = sys.net {
            rows[0].cells[1] = valued(rate(down, bits), down);
            rows[0].cells[2] = valued(rate(up, bits), up);
        }
        return rows;
    }
    sys.adapters
        .iter()
        .map(|a| Row {
            key: a.index.to_string(),
            cells: vec![
                t(&a.name),
                valued(rate(a.down_rate, bits), a.down_rate),
                valued(rate(a.up_rate, bits), a.up_rate),
                valued(size(a.received as u64), a.received),
                valued(size(a.sent as u64), a.sent),
                valued(rate(a.speed as u64 / 8, true), a.speed),
                t(a.addresses.join(", ")),
                t(&a.mac),
                t(tr(if a.up { "Conectada" } else { "Desconectada" })),
                n(a.errors),
            ],
            ..Row::default()
        })
        .collect()
}

const STATES: [&str; 13] =
    ["", "CLOSED", "LISTENING", "SYN_SENT", "SYN_RCVD", "ESTABLISHED", "FIN_WAIT1", "FIN_WAIT2", "CLOSE_WAIT", "CLOSING", "LAST_ACK", "TIME_WAIT", "DELETE_TCB"];

/// As tabelas de conexões, com ou sem o dono de cada uma: bytes e tamanho da linha.
fn socket_table(tcp: bool) -> Option<(Vec<u8>, usize)> {
    let plain = if tcp { 20 } else { 8 };
    let extended = sys::table(|to, size| unsafe { if tcp { GetExtendedTcpTable(to, size, 1, 2, 5, 0) } else { GetExtendedUdpTable(to, size, 1, 2, 1, 0) } });
    if let Some(data) = extended {
        return Some((data, plain + 4));
    }
    // Windows XP sem atualizações.
    unsafe {
        let (heap, mut at) = (GetProcessHeap(), core::ptr::null_mut::<u32>());
        let code = if tcp { AllocateAndGetTcpExTableFromStack(&mut at, 1, heap, 0, 2) } else { AllocateAndGetUdpExTableFromStack(&mut at, 1, heap, 0, 2) };
        if code == 0 && !at.is_null() {
            let length = 4 + *at as usize * (plain + 4);
            let data = core::slice::from_raw_parts(at as *const u8, length).to_vec();
            HeapFree(heap, 0, at as *mut u8);
            return Some((data, plain + 4));
        }
    }
    sys::table(|to, size| unsafe { if tcp { GetTcpTable(to, size, 1) } else { GetUdpTable(to, size, 1) } }).map(|data| (data, plain))
}

fn connections(sys: &Sys) -> Vec<Row> {
    let port = |raw: u32| (raw as u16).swap_bytes();
    let (mut rows, mut known) = (Vec::new(), false);
    for tcp in [true, false] {
        let Some((data, size)) = socket_table(tcp) else { continue };
        known = true;
        let owned = size % 8 == if tcp { 0 } else { 4 };
        for row in data[4.min(data.len())..].chunks_exact(size).take(u32_at(&data, 0) as usize) {
            let at = |i: usize| u32_at(row, i * 4);
            let (state, first) = if tcp { (at(0) as usize, 1) } else { (0, 0) };
            let pid = owned.then(|| at(size / 4 - 1));
            let (from, from_port) = (at(first), port(at(first + 1)));
            let (to, to_port) = if tcp && state != 2 { (sys::dotted(at(3)), n(port(at(4)))) } else { (String::new(), t("")) };
            let process = pid.and_then(|pid| sys.process(pid));
            rows.push(Row {
                key: format!("{tcp}{from:X}:{from_port}:{to}:{}", to_port.text),
                cells: vec![
                    t(process.map_or("", |p| &p.name)),
                    maybe(pid, id),
                    t(if tcp { "TCP" } else { "UDP" }),
                    t(sys::dotted(from)),
                    valued(from_port.to_string(), from_port),
                    t(to),
                    Cell { text: to_port.number.map_or(String::new(), |v| v.to_string()), number: to_port.number },
                    t(STATES.get(state).unwrap_or(&"")),
                ],
                path: process.map_or(String::new(), |p| p.info.path.clone()),
                pid: pid.unwrap_or(0),
                target: if tcp && state != 2 { Target::Connection([12, at(1), at(2), at(3), at(4)]) } else { Target::Nothing },
                ..Row::default()
            });
        }
    }
    if known { rows } else { message("Este Windows não informa isto.", 8) }
}

// --- Serviços e drivers ----------------------------------------------------------------------

/// Os serviços (0x30) ou os drivers (0x0B) do Windows NT.
fn services(kind: u32) -> Vec<Row> {
    let mut rows = Vec::new();
    unsafe {
        let manager = OpenSCManagerA(0, 0, 5);
        if manager == 0 {
            return message("Este Windows não informa isto.", 5);
        }
        let (mut needed, mut count, mut resume) = (0, 0, 0);
        let mut data = vec![0u32; 16 << 10];
        loop {
            let ok = EnumServicesStatusW(manager, kind, 3, data.as_mut_ptr() as *mut u8, data.len() as u32 * 4, &mut needed, &mut count, &mut resume);
            // Cada registro: nome curto, nome por extenso e sete números de estado.
            for entry in data.chunks_exact(9).take(count as usize) {
                let (short, long) = (from_wide(entry[0] as *const u16), from_wide(entry[1] as *const u16));
                let (start, path) = service_config(manager, entry[0] as *const u16);
                let state = match entry[3] {
                    1 => "Parado",
                    4 => "Executando",
                    7 => "Pausado",
                    _ => "Mudando de estado",
                };
                rows.push(Row {
                    key: short.clone(),
                    cells: vec![t(long), t(tr(state)), t(tr(START.get(start as usize).unwrap_or(&""))), t(&short), t(&path)],
                    path: executable(&path),
                    target: Target::Service(short),
                    ..Row::default()
                });
            }
            if ok != 0 || GetLastError() != 234 || count == 0 {
                break;
            }
        }
        CloseServiceHandle(manager);
    }
    rows
}

pub const START: [&str; 5] = ["Boot", "Sistema", "Automático", "Manual", "Desativado"];

unsafe fn service_config(manager: H, name: *const u16) -> (u32, String) {
    unsafe {
        let service = OpenServiceW(manager, name, 1);
        if service == 0 {
            return (9, String::new());
        }
        let (mut data, mut needed) = (vec![0u32; 2048], 0);
        let ok = QueryServiceConfigW(service, data.as_mut_ptr() as *mut u8, 8192, &mut needed);
        CloseServiceHandle(service);
        if ok == 0 { (9, String::new()) } else { (data[1], from_wide(data[3] as *const u16)) }
    }
}

/// Os drivers virtuais (VxD) do Windows 95, 98 e Me.
fn virtual_drivers() -> Vec<Row> {
    let root = "System\\CurrentControlSet\\Services\\VxD";
    let Some(key) = Key::open(HKLM, root) else { return Vec::new() };
    key.keys()
        .into_iter()
        .map(|name| {
            let entry = Key::open(HKLM, &format!("{root}\\{name}"));
            let file = entry.as_ref().and_then(|e| e.text("StaticVxD")).unwrap_or_default();
            let start = entry.and_then(|e| e.bytes("Start")).map_or(9, |(_, data)| data.first().copied().unwrap_or(9));
            Row { key: name.clone(), cells: vec![t(&name), t(""), t(tr(START.get(start as usize).unwrap_or(&""))), t(&name), t(file)], ..Row::default() }
        })
        .collect()
}

// --- Execuções automáticas e desinstaladores ----------------------------------------------------

/// O executável de uma linha de comando.
pub fn executable(command: &str) -> String {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    let lower = command.to_ascii_lowercase();
    let end = [".exe", ".sys", ".dll", ".com", ".bat"].iter().filter_map(|e| lower.find(e).map(|at| at + 4)).min();
    let path = end.map_or(command.split(' ').next().unwrap_or(""), |end| &command[..end]);
    let path = path.strip_prefix("\\??\\").unwrap_or(path);
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("\\systemroot\\") {
        return format!("{}{}", sys::windows_folder(), &path[11..]);
    }
    if lower.starts_with("%systemroot%\\") {
        return format!("{}{}", sys::windows_folder(), &path[12..]);
    }
    if lower.starts_with("system32\\") { format!("{}\\{path}", sys::windows_folder()) } else { path.to_string() }
}

fn autorun(parent: &str, name: &str, command: &str, target: Target) -> Row {
    let path = search(&executable(command));
    let (company, description) = sys::file_version(&path);
    Row {
        key: format!("{parent}|{name}"),
        parent: Some(parent.to_string()),
        cells: vec![t(name), t(command), t(company), t(description)],
        path,
        command: command.to_string(),
        target,
        ..Row::default()
    }
}

/// Um programa pelo nome, procurado nas pastas de costume.
pub fn search(name: &str) -> String {
    if name.is_empty() || name.contains('\\') {
        return name.to_string();
    }
    let wanted = z(name);
    let found = read(260, |to, n| {
        let mut part = 0;
        aw!(SearchPathA / SearchPathW(0, wanted.ptr(), 0, n, to, &mut part));
    });
    if found.is_empty() { name.to_string() } else { found }
}

fn autoruns() -> Vec<Row> {
    let mut rows = Vec::new();
    // Um lugar, sob a categoria dele, que nasce com o primeiro.
    let under = |rows: &mut Vec<Row>, category: &str, place: &str| {
        let category = tr(category);
        if !rows.iter().any(|row| row.key == category) {
            rows.push(group(category.clone(), 4));
        }
        rows.push(Row { parent: Some(category), ..group(place.to_string(), 4) });
    };
    for (root, short) in [(HKLM, "HKLM"), (HKCU, "HKCU")] {
        for name in ["Run", "RunOnce", "RunServices", "RunServicesOnce"] {
            let path = format!("Software\\Microsoft\\Windows\\CurrentVersion\\{name}");
            let values = Key::open(root, &path).map(|key| key.values()).unwrap_or_default();
            if values.is_empty() {
                continue;
            }
            let place = format!("{short}\\…\\{name}");
            under(&mut rows, "Registro", &place);
            rows.extend(values.into_iter().map(|(value, command)| autorun(&place, &value, &command, Target::Value(root, path.clone(), value.clone()))));
        }
    }
    let folders = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Shell Folders";
    for (root, value) in [(HKCU, "Startup"), (HKLM, "Common Startup")] {
        let folder = Key::open(root, folders).and_then(|key| key.text(value)).unwrap_or_default();
        let files = if folder.is_empty() { Vec::new() } else { files_in(&folder) };
        let files: Vec<String> = files.into_iter().filter(|f| !f.eq_ignore_ascii_case("desktop.ini")).collect();
        if !files.is_empty() {
            under(&mut rows, "Pastas de inicialização", &folder);
            rows.extend(files.into_iter().map(|file| {
                let path = format!("{folder}\\{file}");
                Row { path: path.clone(), ..autorun(&folder, &file, &format!("\"{path}\""), Target::File(path.clone())) }
            }));
        }
    }
    // O que ainda vem do Windows 3.1, no win.ini, e o que o NT abre no logon.
    let ini = format!("{}\\win.ini", sys::windows_folder());
    let text = crate::config::read_file(&ini).map(|bytes| from_page(&bytes)).unwrap_or_default();
    let old = ini_values(&text, "windows").into_iter().filter(|(k, v)| (k.eq_ignore_ascii_case("load") || k.eq_ignore_ascii_case("run")) && !v.is_empty()).collect::<Vec<_>>();
    if !old.is_empty() {
        under(&mut rows, "Sistema", "win.ini");
        rows.extend(old.into_iter().map(|(name, command)| autorun("win.ini", &name, &command, Target::Nothing)));
    }
    if let Some(key) = Key::open(HKLM, "Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon") {
        under(&mut rows, "Sistema", "Winlogon");
        rows.extend(["Shell", "Userinit"].iter().filter_map(|name| Some((name, key.text(name)?))).map(|(name, command)| autorun("Winlogon", name, command.trim_end_matches(','), Target::Nothing)));
    }
    rows
}

/// As linhas `chave=valor` de uma seção de um arquivo `.ini`.
fn ini_values(text: &str, section: &str) -> Vec<(String, String)> {
    let mut inside = false;
    let mut found = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[') {
            inside = name.trim_end_matches(']').eq_ignore_ascii_case(section);
        } else if let Some((key, value)) = line.split_once('=').filter(|_| inside) {
            found.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    found
}

/// Os arquivos de uma pasta, sem as subpastas.
fn files_in(folder: &str) -> Vec<String> {
    let mut list = Vec::new();
    let pattern = z(&format!("{folder}\\*"));
    let mut data = [0u32; 160];
    let at = data.as_mut_ptr() as *mut u8;
    let find = aw!(FindFirstFileA / FindFirstFileW(pattern.ptr(), at));
    if find == INVALID {
        return list;
    }
    loop {
        if data[0] & 0x10 == 0 {
            list.push(unz(unsafe { core::slice::from_raw_parts((data.as_ptr() as *const u16).add(22), 260) }));
        }
        if aw!(FindNextFileA / FindNextFileW(find, at)) == 0 {
            break;
        }
    }
    unsafe { FindClose(find) };
    list
}

fn uninstallers() -> Vec<Row> {
    let path = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    let mut rows = Vec::new();
    for root in [HKLM, HKCU] {
        let Some(key) = Key::open(root, path) else { continue };
        for name in key.keys() {
            let Some(entry) = Key::open(root, &format!("{path}\\{name}")) else { continue };
            let text = |value: &str| entry.text(value).unwrap_or_default();
            let (product, command) = (text("DisplayName"), text("UninstallString"));
            if product.is_empty() || command.is_empty() {
                continue;
            }
            rows.push(Row { key: format!("{root:X}{name}"), cells: vec![t(product), t(text("Publisher")), t(text("DisplayVersion")), t(&command)], path: search(&executable(&command)), command, ..Row::default() });
        }
    }
    rows
}

// --- Usuários -------------------------------------------------------------------------------------

fn users() -> Vec<Row> {
    let mut rows = Vec::new();
    unsafe {
        let (mut list, mut count) = (core::ptr::null_mut(), 0);
        if WTSEnumerateSessionsW(0, 0, 1, &mut list, &mut count) != 0 {
            for entry in core::slice::from_raw_parts(list, count as usize * 3).chunks_exact(3) {
                let ask = |class: u32| {
                    let (mut text, mut size) = (core::ptr::null_mut(), 0);
                    if WTSQuerySessionInformationW(0, entry[0], class, &mut text, &mut size) == 0 {
                        return String::new();
                    }
                    let found = from_wide(text);
                    WTSFreeMemory(text as *mut u32);
                    found
                };
                let user = ask(5);
                if user.is_empty() {
                    continue;
                }
                let state = if entry[2] == 0 { "Ativo" } else { "Desconectado" };
                rows.push(Row {
                    key: entry[0].to_string(),
                    cells: vec![t(user), valued(entry[0].to_string(), entry[0]), t(tr(state)), t(from_wide(entry[1] as *const u16)), t(ask(10)), t(ask(7))],
                    target: Target::Session(entry[0]),
                    ..Row::default()
                });
            }
            WTSFreeMemory(list);
        }
    }
    if rows.is_empty() {
        // Sem sessões (95, 98, Me, NT 4): quem está usando o computador.
        rows.push(Row { key: "0".to_string(), cells: vec![t(user_name()), t(""), t(tr("Ativo")), t(""), t(computer_name()), t("")], ..Row::default() });
    }
    rows
}

pub fn user_name() -> String {
    read(256, |to, n| {
        let mut size = n;
        aw!(GetUserNameA / GetUserNameW(to, &mut size));
    })
}

pub fn computer_name() -> String {
    read(256, |to, n| {
        let mut size = n;
        aw!(GetComputerNameA / GetComputerNameW(to, &mut size));
    })
}

// --- Informações adicionais ---------------------------------------------------------------------------

struct Facts(Vec<Row>, String);

impl Facts {
    fn group(&mut self, name: &str) {
        self.1 = tr(name);
        self.0.push(group(self.1.clone(), 2));
    }
    fn add(&mut self, name: &str, value: impl ToString) {
        let value = value.to_string();
        if !value.trim().is_empty() {
            let name = tr(name);
            self.0.push(Row { key: format!("{}|{name}", self.1), parent: Some(self.1.clone()), cells: vec![t(name), t(value.trim())], ..Row::default() });
        }
    }
}

fn information(sys: &Sys) -> Vec<Row> {
    let w = windows();
    let mut facts = Facts(Vec::new(), String::new());
    let version = if w.nt { "Software\\Microsoft\\Windows NT\\CurrentVersion" } else { "Software\\Microsoft\\Windows\\CurrentVersion" };
    let from = |path: &str, name: &str| Key::open(HKLM, path).and_then(|key| key.text(name)).unwrap_or_default();

    facts.group("Sistema operacional");
    facts.add("Sistema operacional", format!("{} {}", sys::windows_name(), sys::service_pack()));
    facts.add("Versão", format!("{}.{}.{}", w.major, w.minor, w.build));
    facts.add("Proprietário registrado", from(version, "RegisteredOwner"));
    facts.add("Organização registrada", from(version, "RegisteredOrganization"));
    facts.add("Pasta do Windows", sys::windows_folder());
    facts.add("Nome do computador", computer_name());
    facts.add("Usuário", user_name());
    facts.add("Sistema ligado há", duration(unsafe { GetTickCount() } as u64 / 1000));
    facts.add("Internet Explorer", from("Software\\Microsoft\\Internet Explorer", "Version"));
    facts.add("DirectX", from("Software\\Microsoft\\DirectX", "Version"));

    facts.group("Processador");
    let cpu = "Hardware\\Description\\System\\CentralProcessor\\0";
    let name = from(cpu, "ProcessorNameString");
    facts.add("Modelo", if name.is_empty() { from(cpu, "Identifier") } else { name });
    facts.add("Fabricante", from(cpu, "VendorIdentifier"));
    if let Some(mhz) = Key::open(HKLM, cpu).and_then(|key| key.number("~MHz")) {
        facts.add("Frequência", format!("{mhz} MHz"));
    }
    facts.add("Processadores lógicos", sys.processors);

    facts.group("Placa-mãe");
    let (board, pnp) = ("Hardware\\Description\\System", "Enum\\Root\\*PNP0C01\\0000");
    facts.add("Fabricante do BIOS", from(pnp, "BIOSName"));
    facts.add("Versão do BIOS", if w.nt { from(board, "SystemBiosVersion") } else { from(pnp, "BIOSVersion") });
    facts.add("Data do BIOS", if w.nt { from(board, "SystemBiosDate") } else { from(pnp, "BIOSDate") });

    facts.group("Memória");
    facts.add("Memória física", fill("{0} livres de {1}", &[&size(((sys.ram_total_k - sys.ram_used_k) as u64) << 10), &size((sys.ram_total_k as u64) << 10)]));
    facts.add("Arquivo de paginação + RAM", fill("{0} livres de {1}", &[&size(((sys.swap_total_k - sys.swap_used_k) as u64) << 10), &size((sys.swap_total_k as u64) << 10)]));

    facts.group("Placas de vídeo (GPU)");
    let class = if w.nt { "System\\CurrentControlSet\\Control\\Class\\{4D36E968-E325-11CE-BFC1-08002BE10318}" } else { "System\\CurrentControlSet\\Services\\Class\\Display" };
    for key in Key::open(HKLM, class).map(|key| key.keys()).unwrap_or_default().iter().filter(|key| key.starts_with("00")) {
        facts.add("Placa", from(&format!("{class}\\{key}"), "DriverDesc"));
    }
    unsafe {
        let dc = GetDC(0);
        facts.add("Resolução", format!("{} × {}, {}", GetSystemMetrics(0), GetSystemMetrics(1), fill("{0} bits por pixel", &[&(GetDeviceCaps(dc, 12) * GetDeviceCaps(dc, 14)).to_string()])));
        ReleaseDC(0, dc);
    }

    facts.group("Unidades");
    for drive in drives() {
        let name = if drive.label.is_empty() { tr(drive.kind) } else { format!("{} ({})", tr(drive.kind), drive.label) };
        let space = drive.space.map_or(String::new(), |(free, total)| fill("{0} livres de {1}", &[&size(free), &size(total)]));
        facts.add(&format!("{}:", drive.letter), format!("{name}   {}   {space}", drive.system));
    }

    facts.group("Idioma");
    facts.add("Página de código", unsafe { GetACP() });
    facts.add("País", region_text(6));
    facts.add("Idioma", region_text(2));
    // Um título sem nada embaixo não diz nada.
    let used: Vec<String> = facts.0.iter().filter_map(|row| row.parent.clone()).collect();
    facts.0.retain(|row| row.parent.is_some() || used.contains(&row.key));
    facts.0
}

fn region_text(kind: u32) -> String {
    let mut buffer = [0u8; 100];
    unsafe { GetLocaleInfoA(0x400, kind, buffer.as_mut_ptr(), 100) };
    from_page(&buffer)
}

pub struct Drive {
    pub letter: char,
    pub kind: &'static str,
    pub label: String,
    pub system: String,
    pub space: Option<(u64, u64)>,
}

pub fn drives() -> Vec<Drive> {
    let present = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| present >> i & 1 != 0)
        .map(|i| {
            let root = [b'A' + i, b':', b'\\', 0];
            let which = unsafe { GetDriveTypeA(root.as_ptr()) };
            let kind = match which {
                2 => "Removível",
                3 => "Disco local",
                4 => "Rede",
                5 => "CD-ROM",
                6 => "Disco em memória",
                _ => "Desconhecida",
            };
            let mut drive = Drive { letter: (b'A' + i) as char, kind, label: String::new(), system: String::new(), space: None };
            // Disquete e CD não: ligariam o motor só para dizer que estão vazios.
            if matches!(which, 3 | 6) {
                let (mut label, mut system, mut a, mut b, mut c) = ([0u16; 64], [0u16; 64], 0, 0, 0);
                unsafe { GetVolumeInformationA(root.as_ptr(), label.as_mut_ptr(), 128, &mut a, &mut b, &mut c, system.as_mut_ptr(), 128) };
                let bytes = |units: &[u16; 64]| from_page(&units.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<_>>());
                (drive.label, drive.system) = (bytes(&label), bytes(&system));
                drive.space = free_space(&root);
            }
            drive
        })
        .collect()
}

pub fn free_space(root: &[u8]) -> Option<(u64, u64)> {
    let (mut mine, mut total, mut free) = (0u64, 0u64, 0u64);
    unsafe {
        if GetDiskFreeSpaceExA(root.as_ptr(), &mut mine, &mut total, &mut free) != 0 {
            return Some((free, total));
        }
        let (mut sectors, mut bytes, mut open, mut all) = (0, 0, 0, 0);
        let cluster = |n: u32, sectors: u32, bytes: u32| n as u64 * sectors as u64 * bytes as u64;
        (GetDiskFreeSpaceA(root.as_ptr(), &mut sectors, &mut bytes, &mut open, &mut all) != 0).then(|| (cluster(open, sectors, bytes), cluster(all, sectors, bytes)))
    }
}

fn history(sys: &Sys) -> Vec<Row> {
    sys.events
        .iter()
        .enumerate()
        .rev()
        .map(|(i, e)| Row {
            key: format!("{i}{}{}", e.pid, clock(&e.when)),
            cells: vec![valued(format!("{} {}", date(&e.when), clock(&e.when)), i), t(tr(e.what)), t(&e.name), if e.pid == 0 { Cell::default() } else { id(e.pid) }, t(&e.path)],
            path: e.path.clone(),
            ..Row::default()
        })
        .collect()
}

/// A pasta de um arquivo, se ele tiver uma.
pub fn folder(path: &str) -> Option<&str> {
    Some(folder_of(path)).filter(|f| !f.is_empty())
}

/// Dois bytes de um texto em ordem trocada, como os discos gravam os nomes.
pub fn swapped(data: &[u8], words: core::ops::Range<usize>) -> String {
    let bytes: Vec<u8> = words.flat_map(|w| u16_at(data, w * 2).to_be_bytes()).collect();
    from_page(&bytes).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executavel_da_linha_de_comando() {
        assert_eq!(executable("\"C:\\Meus Programas\\a.exe\" /x"), "C:\\Meus Programas\\a.exe");
        assert_eq!(executable("C:\\Meus Programas\\a.EXE /x"), "C:\\Meus Programas\\a.EXE");
        assert_eq!(executable("internat.exe"), "internat.exe");
        assert_eq!(executable("scanregw /autorun"), "scanregw");
        assert!(executable("system32\\drivers\\a.sys").ends_with("\\system32\\drivers\\a.sys"));
        assert_eq!(executable(""), "");
    }

    #[test]
    fn niveis_pelo_que_as_linhas_dizem() {
        let row = |key: &str, owner: &str, state: &str| Row { key: key.to_string(), cells: vec![t(key), t(owner), t(state)], ..Row::default() };
        let shape = |rows: &[Row]| rows.iter().map(|r| format!("{}<{}", r.cells[0].text, r.parent.as_deref().unwrap_or("-").replace('\t', "/"))).collect::<Vec<_>>().join(" ");
        let owner = |row: &Row| row.cells[1].text.clone();
        let state = |row: &Row| row.cells[2].text.clone();
        let mut rows = vec![row("1", "a", ""), row("2", "b", ""), row("3", "a", ""), row("4", "", "")];
        divide(&mut rows, &[], owner);
        assert_eq!(shape(&rows), "1</a 2<- 3</a 4<- a<-", "só quem tem mais de uma linha");
        let mut rows = vec![row("1", "a", ""), row("2", "a", "")];
        divide(&mut rows, &[], owner);
        assert_eq!(shape(&rows), "1<- 2<-", "um nó com tudo dentro não diria nada");
        // Dois níveis: o segundo nasce dentro do primeiro.
        let mut rows = vec![row("1", "y", "s"), row("2", "x", "s"), row("3", "x", "r"), row("4", "x", "s")];
        divide(&mut rows, &["x", "y"], owner);
        divide(&mut rows, &["r", "s"], state);
        assert_eq!(shape(&rows), "1<- 2</x/s 3</x 4</x/s x<- s</x");
    }

    #[test]
    fn secao_de_ini() {
        let text = "[fontes]\r\nrun=nada\r\n[Windows]\r\nload=\r\nrun = a.exe\r\n[x]\r\nrun=b";
        assert_eq!(ini_values(text, "windows"), [("load".to_string(), String::new()), ("run".to_string(), "a.exe".to_string())]);
    }

    #[test]
    fn toda_coluna_de_processos_tem_um_assunto() {
        let mut all: Vec<usize> = SUBJECTS.iter().flat_map(|(_, inside)| inside.iter().copied()).collect();
        all.sort();
        assert_eq!(all, (0..PAGES[PROCESSES].columns.len()).collect::<Vec<_>>());
    }

    #[test]
    fn toda_pagina_responde_com_as_suas_colunas() {
        let (mut sys, mut sensors) = (Sys::new(), Sensors::new());
        sys.read_processes();
        sensors.update(&sys, &crate::config::Config::load(Some("Z:\\nao\\existe.ini".to_string())), true);
        for (i, page) in PAGES.iter().enumerate() {
            for row in load(i, &mut sys, &sensors, false) {
                assert_eq!(row.cells.len(), page.columns.len(), "{}", page.name);
            }
        }
        assert_eq!(PAGES[PROCESSES].key, "processes");
        assert_eq!(PAGES[HISTORY].key, "history");
        assert_eq!(PAGES[INFO].key, "info");
        assert_eq!(PAGES[SENSORS].key, "sensors");
        assert_eq!(PAGES[DISKS].key, "disks");
        assert_eq!(PAGES[HARDWARE].key, "hardware");
    }
}
