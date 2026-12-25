//! As seções da janela principal além de Processos e Performance: cada uma é
//! uma tabela (colunas fixas + linhas de texto) produzida por uma função.
//!
//! As rápidas ("ao vivo") rodam na thread da interface a cada poucos tiques e
//! podem consultar o coletor; as lentas rodam numa thread à parte, uma vez ao
//! abrir a seção e de novo com F5.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile,
    STGM_READ,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_BINARY,
    REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, RegCloseKey, RegCreateKeyExW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::Win32::System::Threading::{CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW};
use windows::Win32::System::RemoteDesktop::{
    WTS_SESSION_INFOW, WTSActive, WTSClientName, WTSConnected, WTSDisconnectSession, WTSDisconnected,
    WTSEnumerateSessionsW, WTSFreeMemory, WTSINFOW, WTSLogoffSession, WTSQuerySessionInformationW, WTSSessionInfo,
    WTSUserName,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, ENUM_SERVICE_TYPE, EnumServicesStatusExW, OpenSCManagerW,
    OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW, SC_ENUM_PROCESS_INFO,
    SC_MANAGER_ENUMERATE_SERVICE, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_DRIVER, SERVICE_QUERY_CONFIG,
    SERVICE_STATE_ALL, SERVICE_STOPPED, SERVICE_WIN32, ControlService, QueryServiceStatus, SC_MANAGER_CONNECT,
    SERVICE_CONTROL_STOP, SERVICE_STATUS, StartServiceW,
};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows::Win32::UI::Shell::{CSIDL_COMMON_STARTUP, CSIDL_STARTUP, IShellLinkW, SHGetFolderPathW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow, GetWindowLongW, GetWindowThreadProcessId,
    InternalGetWindowText, IsHungAppWindow, IsWindowVisible, SW_SHOWNORMAL, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

use crate::metrics::Metrics;
use crate::perf::thousands;
use crate::process;
use crate::ui::wide;

pub struct Column {
    pub title: &'static str,
    /// Largura inicial, em DIPs.
    pub width: i32,
    pub right: bool,
}

/// Colunas com o que veio do Windows ou dos programas (nomes, caminhos): não
/// se traduzem, mesmo que o texto coincida com um nosso.
const RAW: [&str; 18] = [
    "Caminho", "De", "Descrição", "Domínio", "Linha de comando", "Nome curto", "Nome da empresa", "Nome da imagem", "Nome da janela", "Nome de classe",
    "Nome do cliente", "Nome do driver", "Nome do produto", "Nome do serviço", "Para", "Sessão", "Tarefa", "Usuário",
];

impl Column {
    /// Uma célula desta coluna como aparece na tela, no idioma escolhido.
    pub fn show<'a>(&self, cell: &'a str) -> std::borrow::Cow<'a, str> {
        if RAW.contains(&self.title) && !cell.starts_with('‹') { cell.into() } else { crate::lang::tr(cell) }
    }
}

const fn column(title: &'static str, width: i32, right: bool) -> Column {
    Column { title, width, right }
}

#[derive(Clone, PartialEq, Default)]
pub struct Row {
    /// Identifica a linha entre uma leitura e outra (para manter a seleção).
    pub key: String,
    pub cells: Vec<String>,
    /// Arquivo de onde tirar o ícone; vazio = sem ícone.
    pub icon: String,
    /// Índice em `Data::groups`.
    pub group: usize,
}

/// O conteúdo de uma seção. Com `groups`, as linhas aparecem sob o título do
/// seu grupo (como "Iniciados" / "Parados" nos serviços).
#[derive(Clone, PartialEq, Default)]
pub struct Data {
    pub groups: Vec<String>,
    /// Na árvore, o caminho de cada grupo (na ordem de `groups`): a categoria, o
    /// dispositivo, o assunto. Vazio ou ausente = só o título dele.
    pub paths: Vec<Vec<String>>,
    pub rows: Vec<Row>,
    /// Ainda não há o que mostrar: a leitura corre noutra thread.
    pub pending: bool,
}

impl Data {
    /// Mais um grupo, com o caminho dele na árvore. Devolve o índice.
    pub fn group(&mut self, title: impl Into<String>, path: &[&str]) -> usize {
        self.paths.resize(self.groups.len(), Vec::new());
        self.groups.push(title.into());
        self.paths.push(path.iter().map(|step| step.to_string()).collect());
        self.groups.len() - 1
    }

    /// O caminho de um grupo na árvore.
    pub fn path(&self, group: usize) -> Vec<&str> {
        match self.paths.get(group) {
            Some(path) if !path.is_empty() => path.iter().map(String::as_str).collect(),
            _ => self.groups.get(group).map(String::as_str).into_iter().collect(),
        }
    }
}

/// Um nível da árvore acima de uma linha.
#[derive(Clone)]
pub struct Step {
    pub name: String,
    /// O lugar entre os irmãos; `LOOSE` = pela ordem alfabética.
    pub place: usize,
    pub keep: Keep,
}

/// Quando um nível aparece: o que não separa nada só gasta uma linha e um recuo.
#[derive(Clone, Copy, PartialEq)]
pub enum Keep {
    Always,
    /// Juntando mais de uma linha, e havendo outros no mesmo lugar (os tipos de
    /// medida de um dispositivo).
    Several,
    /// Juntando mais de uma linha, mas não todas (os programas, as empresas). O
    /// nome vem do Windows ou de um programa: não se traduz.
    Many,
}

/// Sem lugar marcado entre os irmãos.
pub const LOOSE: usize = usize::MAX;

impl Step {
    pub fn fixed(place: usize, name: &str) -> Step {
        Step { name: name.to_string(), place, keep: Keep::Always }
    }

    fn several(place: usize, name: impl Into<String>) -> Step {
        Step { name: name.into(), place, keep: Keep::Several }
    }

    fn many(name: impl Into<String>) -> Step {
        Step { name: name.into(), place: LOOSE, keep: Keep::Many }
    }
}

pub enum Kind {
    Processes,
    Performance,
    /// Gráficos de rede, no painel da Performance, com a ficha das placas embaixo;
    /// lida como as ao vivo.
    Network,
    /// Lida na thread da interface, a cada tantos tiques.
    Live(fn(&Metrics) -> Data, u32),
    /// Lida numa thread à parte; recebe os PIDs dos processos vivos.
    Slow(fn(Vec<u32>) -> Data),
}

pub struct Section {
    pub title: &'static str,
    pub columns: &'static [Column],
    pub kind: Kind,
}

pub const PROCESSES: usize = 0;

/// As seções, pelo número gravado nas preferências.
pub const SECTIONS: [Section; 23] = [
    Section { title: "Processos", columns: &[], kind: Kind::Processes },
    Section { title: "Performance", columns: &[], kind: Kind::Performance },
    Section {
        title: "Tarefas",
        columns: &[column("Tarefa", 340, false), column("Estado", 110, false), column("CPU", 50, true), column("Memória (K)", 90, true)],
        kind: Kind::Live(tasks, 1),
    },
    Section {
        title: "Módulos",
        columns: &[
            column("Nome da imagem", 200, false),
            column("Nome do produto", 220, false),
            column("Nome da empresa", 180, false),
            column("PIDs", 150, false),
            column("Caminho", 420, false),
        ],
        kind: Kind::Slow(modules),
    },
    Section {
        title: "Serviços",
        columns: &[
            column("Nome do serviço", 300, false),
            column("Tipo de início", 150, false),
            column("Nome curto", 170, false),
            column("Tipo de serviço", 170, false),
            column("PID", 60, true),
            column("Linha de comando", 420, false),
            column("Nome do produto", 190, false),
            column("Nome da empresa", 170, false),
            column("Descrição", 220, false),
        ],
        kind: Kind::Slow(services),
    },
    Section {
        title: "Drivers",
        columns: &[
            column("Nome do driver", 300, false),
            column("Tipo de início", 110, false),
            column("Nome curto", 150, false),
            column("Tipo de driver", 150, false),
            column("Caminho", 460, false),
            column("Nome do produto", 190, false),
            column("Nome da empresa", 170, false),
            column("Descrição", 220, false),
        ],
        kind: Kind::Slow(drivers),
    },
    Section {
        title: "Conexões",
        columns: &[
            column("Nome da imagem", 190, false),
            column("PID", 60, true),
            column("Tipo", 60, false),
            column("De", 190, false),
            column("Porta de origem", 100, true),
            column("Para", 190, false),
            column("Porta de destino", 100, true),
            column("Estado", 110, false),
        ],
        kind: Kind::Live(connections, 2),
    },
    Section {
        title: "Janelas",
        columns: &[
            column("Nome da imagem", 180, false),
            column("PID", 60, true),
            column("Nome da janela", 320, false),
            column("Nome de classe", 220, false),
            column("Vinculação", 90, true),
        ],
        kind: Kind::Live(windows, 2),
    },
    Section {
        title: "Execuções automáticas",
        columns: &[
            column("Nome do valor", 240, false),
            column("Ativo", 50, false),
            column("Nome do produto", 190, false),
            column("Nome da empresa", 170, false),
            column("Linha de comando", 440, false),
            column("Descrição", 220, false),
        ],
        kind: Kind::Slow(autoruns),
    },
    Section {
        title: "Desinstaladores",
        columns: &[
            column("Nome do produto", 300, false),
            column("Nome da empresa", 200, false),
            column("Versão", 110, false),
            column("Linha de comando", 520, false),
        ],
        kind: Kind::Slow(uninstallers),
    },
    Section {
        title: "Usuários",
        columns: &[
            column("Usuário", 200, false),
            column("ID", 50, true),
            column("Estado", 110, false),
            column("Nome do cliente", 160, false),
            column("Sessão", 120, false),
            column("Domínio", 130, false),
            column("Logon em", 140, false),
            column("Conectado em", 140, false),
            column("Ocioso há", 110, true),
            column("Processos", 80, true),
            column("CPU", 50, true),
            column("Memória (K)", 100, true),
        ],
        kind: Kind::Live(users, 5),
    },
    Section {
        title: "Rede",
        columns: &[column("Item", 300, false), column("Valor", 280, false), column("Detalhes", 520, false)],
        kind: Kind::Network,
    },
    Section {
        title: "Histórico",
        columns: &[column("Tempo", 150, false), column("Tipo", 150, false), column("Evento", 520, false), column("PID", 70, true)],
        kind: Kind::Live(crate::extras::history, 1),
    },
    Section {
        title: "Informações adicionais",
        columns: &[column("Item", 300, false), column("Valor", 760, false)],
        kind: Kind::Slow(crate::extras::information),
    },
    Section {
        title: "Arquivos abertos",
        columns: &[column("Nome da imagem", 190, false), column("PID", 70, true), column("Tipo", 80, false), column("Caminho", 760, false)],
        kind: Kind::Slow(crate::extras::open_files),
    },
    Section {
        title: "Segurança",
        columns: &[column("Item", 330, false), column("Estado", 320, false), column("Detalhes", 480, false)],
        kind: Kind::Slow(crate::extras::security),
    },
    Section {
        title: "Navegador WMI",
        columns: &[column("Nome", 340, false), column("Valor", 540, false), column("Tipo", 200, false)],
        kind: Kind::Slow(crate::extras::wmi_browser),
    },
    Section {
        title: "Imagens do sistema",
        columns: &[
            column("Imagem", 320, false),
            column("Criada em", 150, false),
            column("Conteúdo", 140, false),
            column("Itens", 360, false),
            column("Caminho", 420, false),
        ],
        kind: Kind::Live(crate::extras::images, 2),
    },
    // Fora das abas e da árvore: abre por "Comparar com a marcada".
    Section {
        title: "Comparação de imagens",
        columns: &[column("Mudança", 110, false), column("Tipo", 80, false), column("Caminho", 720, false), column("Detalhe", 320, false)],
        kind: Kind::Slow(crate::extras::comparison),
    },
    // Placas de vídeo, Direct3D, Vulkan, OpenCL, OpenGL.
    Section {
        title: "GPU e DirectX",
        columns: &[column("Item", 300, false), column("Valor", 280, false), column("Detalhes", 520, false)],
        kind: Kind::Live(crate::gpu::section, 1),
    },
    Section {
        title: "Sensores",
        columns: &[
            column("Sensor", 230, false),
            column("Agora", 120, true),
            column("Mínimo", 74, true),
            column("Médio", 74, true),
            column("Máximo", 74, true),
            column("Hora do máximo", 100, false),
            column("No popup", 80, false),
            column("Limite do fabricante", 120, true),
            column("Seu limite", 140, true),
            column("Avisa em", 230, false),
            column("Tipo", 90, false),
            column("Detalhes", 400, false),
        ],
        kind: Kind::Live(crate::sensors::section, 1),
    },
    Section {
        title: "Discos",
        columns: &[column("Item", 300, false), column("Valor", 280, false), column("Detalhes", 520, false)],
        kind: Kind::Live(crate::disks::section, 1),
    },
    Section {
        title: "Processador e placa-mãe",
        columns: &[column("Item", 300, false), column("Valor", 280, false), column("Detalhes", 520, false)],
        kind: Kind::Live(crate::hardware::section, 1),
    },
];

pub const IMAGES: usize = 17;
pub const GPU: usize = 19;
pub const SENSORS: usize = 20;
pub const DISKS: usize = 21;
pub const HARDWARE: usize = 22;
pub const COMPARISON: usize = 18;

pub const NETWORK: usize = 11;

/// A ordem das abas e do menu "Abas visíveis".
pub const NAVIGATION: [usize; 22] = [2, 0, 3, 1, 11, 22, 19, 21, 20, 4, 5, 6, 7, 14, 8, 9, 10, 15, 13, 12, 17, 16];
/// Os ramos da árvore lateral, com as seções de cada um.
pub const BRANCHES: [(&str, &[usize]); 4] = [
    ("Programas", &[2, 0, 3, 7, 14, 6]),
    ("Monitoramento", &[1, NETWORK, HARDWARE, GPU, DISKS, SENSORS]),
    ("Sistema", &[4, 5, 8, 9, 10, 15, 13, 12]),
    ("Ferramentas", &[IMAGES, 16]),
];

/// As listas de coisas que nascem e somem (conexões, janelas, serviços…), onde
/// novos e encerrados ficam destacados como nos processos. As outras são
/// fichas e registros: ali uma linha que muda é só um valor novo.
pub fn comes_and_goes(section: usize) -> bool {
    matches!(section, 2..=10 | 14 | IMAGES)
}

/// Os grupos da seção são sempre os mesmos? (Os do Navegador WMI e os da
/// comparação de imagens mudam conforme a navegação.)
pub fn steady(section: usize) -> bool {
    !matches!(section, 16 | COMPARISON)
}

/// As seções sem grupos cujas linhas se juntam pelo que dizem (veja `divide`).
pub fn divides(section: usize) -> bool {
    matches!(section, 2 | 3 | 6 | 7 | 9 | 12 | 14)
}

/// O nó de cada tipo de início, na ordem em que o Windows os usa.
const STARTS: [&str; 6] = ["Boot", "Sistema", "Automático", "Automático (atrasado)", "Manual", "Desativado"];

/// Na árvore, os níveis de uma linha abaixo do grupo dela, tirados do que ela diz.
pub fn divide(section: usize, row: &Row) -> Vec<Step> {
    let cell = |column: usize| row.cells.get(column).map_or("", String::as_str);
    let named = |name: &str| if name.is_empty() { Vec::new() } else { vec![Step::many(name)] };
    let one_of = |names: &[&str], name: &str| names.iter().position(|known| *known == name).map(|place| Step::several(place, name)).into_iter().collect();
    match section {
        // Tarefas: o programa dono da janela.
        2 => named(row.icon.rsplit('\\').next().unwrap_or("")),
        // Módulos: a empresa.
        3 => named(cell(2)),
        4 | 5 => one_of(&STARTS, cell(1)),
        // Conexões, janelas e arquivos abertos: o processo.
        6 | 7 | 14 => named(cell(0)),
        8 => autorun_steps(row),
        // Desinstaladores: a empresa.
        9 => named(cell(1)),
        // Histórico: o dia, do mais novo para o mais antigo.
        12 => {
            let day = cell(0).split(' ').next().unwrap_or("");
            let number = day.split('/').rev().fold(0usize, |all, part| all * 100 + part.parse::<usize>().unwrap_or(0));
            if day.is_empty() { Vec::new() } else { vec![Step::several(LOOSE - 1 - number, day)] }
        }
        // Informações adicionais: as unidades pelo tipo, as fontes pela família.
        13 => crate::extras::information_steps(row),
        // Navegador WMI: as classes pelo começo do nome; a definição, em duas partes.
        16 => crate::extras::wmi_steps(row),
        COMPARISON => crate::extras::comparison_steps(row),
        SENSORS => crate::sensors::branch(row).map(|(place, name)| Step::several(place, name)).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// As tarefas agendadas pela pasta delas; no Internet Explorer, pelo tipo.
fn autorun_steps(row: &Row) -> Vec<Step> {
    if let Some(path) = row.key.strip_prefix("task|x|tarefa|\\") {
        const WINDOWS: &str = "Microsoft\\Windows";
        let folder = path.rsplit_once('\\').map_or("", |(folder, _)| folder);
        return match folder.strip_prefix(WINDOWS) {
            Some(rest) if rest.is_empty() || rest.starts_with('\\') => [WINDOWS, &rest[usize::from(!rest.is_empty())..]].into_iter().filter(|name| !name.is_empty()).map(Step::many).collect(),
            _ if folder.is_empty() => Vec::new(),
            _ => vec![Step::many(folder)],
        };
    }
    let name = row.cells.first().map_or("", String::as_str);
    let kinds = [("Objeto auxiliar: ", "Objetos auxiliares"), ("Barra de ferramentas: ", "Barras de ferramentas"), ("Extensão: ", "Extensões")];
    kinds.iter().position(|(start, _)| name.starts_with(start)).map(|place| Step::several(place, kinds[place].1)).into_iter().collect()
}

/// Nomes que se repetem (duas placas de vídeo iguais) ganham o número.
pub fn tell_apart(names: Vec<String>) -> Vec<String> {
    let twin = |i: usize| names[..i].iter().filter(|other| **other == names[i]).count() + 1;
    (0..names.len()).map(|i| if twin(i) > 1 { format!("{} ({})", names[i], twin(i)) } else { names[i].clone() }).collect()
}

/// Na árvore, as linhas que podem ter esta como parte (a chave de cada uma), da
/// mais próxima para a mais distante: fica sob a primeira que estiver à vista.
pub fn whole(section: usize, row: &Row) -> Vec<String> {
    if section == SENSORS { crate::sensors::whole(row) } else { Vec::new() }
}

/// A posição da seção nas abas.
pub fn tab_of(section: usize) -> usize {
    // A comparação não tem aba: fica na das imagens.
    let section = if section == COMPARISON { IMAGES } else { section };
    NAVIGATION.iter().position(|s| *s == section).unwrap_or(0)
}

// --- Utilidades -----------------------------------------------------------------

fn text(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())])
}

/// O texto de um ponteiro para UTF-16 terminado em zero.
unsafe fn pwstr(p: PWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string().unwrap_or_default() } }
}

fn windows_directory() -> String {
    let mut buf = [0u16; 260];
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    String::from_utf16_lossy(&buf[..len.min(260)])
}

/// Troca `%VARIÁVEL%` pelo valor.
pub(crate) fn expand(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let source = wide(s);
    let mut buf = vec![0u16; 2048];
    let len = unsafe { ExpandEnvironmentStringsW(PCWSTR(source.as_ptr()), Some(&mut buf)) } as usize;
    if len == 0 || len > buf.len() { s.to_string() } else { text(&buf) }
}

/// O executável de uma linha de comando: o trecho entre aspas ou, sem aspas,
/// até o primeiro ".exe" (os caminhos podem ter espaços).
fn executable_of(command: &str) -> String {
    let command = expand(command.trim());
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    let lower = command.to_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(".exe") {
        let end = from + found + 4;
        if lower[end..].chars().next().is_none_or(|c| c == ' ' || c == ',') {
            return command[..end].to_string();
        }
        from = end;
    }
    command.split(' ').next().unwrap_or("").to_string()
}

thread_local! {
    /// Caminho do executável por PID (e instante de criação, contra reuso).
    static PATHS: RefCell<HashMap<u32, (i64, String)>> = RefCell::new(HashMap::new());
}

/// Caminho do executável de um processo, para o ícone da linha.
pub(crate) fn path_of(m: &Metrics, pid: u32) -> String {
    let Some(p) = m.procs.get(&pid) else { return String::new() };
    PATHS.with_borrow_mut(|paths| {
        if paths.len() > 4096 {
            paths.clear();
        }
        let entry = paths.entry(pid).or_insert((0, String::new()));
        if entry.0 != p.create {
            *entry = (p.create, process::image(pid).0.unwrap_or_default());
        }
        entry.1.clone()
    })
}

fn name_of(m: &Metrics, pid: u32) -> String {
    m.procs.get(&pid).map_or(String::new(), |p| p.name.clone())
}

// --- Tarefas e Janelas ----------------------------------------------------------

fn top_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` é o vetor passado logo abaixo, vivo durante a enumeração.
        unsafe { (*(lparam.0 as *mut Vec<HWND>)).push(hwnd) };
        BOOL::from(true)
    }
    let mut list: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut list as *mut Vec<HWND> as isize));
    }
    list
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // Lê direto do sistema, sem mandar mensagem para a janela (que pode estar travada).
    let len = unsafe { InternalGetWindowText(hwnd, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..len.min(512)])
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// As janelas que representam um aplicativo aberto, como na barra de tarefas.
fn tasks(m: &Metrics) -> Data {
    let mut rows = Vec::new();
    for hwnd in top_windows() {
        let shown = unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, 4);
            IsWindowVisible(hwnd).as_bool()
                && cloaked == 0
                && (ex & WS_EX_APPWINDOW.0 != 0 || (GetWindow(hwnd, GW_OWNER).is_err() && ex & WS_EX_TOOLWINDOW.0 == 0))
        };
        let title = window_title(hwnd);
        if !shown || title.is_empty() {
            continue;
        }
        let pid = window_pid(hwnd);
        let hung = unsafe { IsHungAppWindow(hwnd).as_bool() };
        let (cpu, memory) = m.procs.get(&pid).map_or((0.0, 0), |p| (p.cpu, p.working_set));
        rows.push(Row {
            key: format!("{}", hwnd.0 as usize),
            cells: vec![
                title,
                if hung { "Não respondendo" } else { "Executando" }.to_string(),
                format!("{cpu:.0}"),
                thousands(memory / 1024),
            ],
            icon: path_of(m, pid),
            group: 0,
        });
    }
    rows.sort_by_cached_key(|row| row.cells[0].to_lowercase());
    Data { groups: Vec::new(), rows, ..Default::default() }
}

/// Todas as janelas de primeiro nível visíveis.
/// As janelas que o usuário ocultou por aqui: continuam na lista, para dar
/// para mostrar de novo, e voltam a aparecer quando o programa sai.
static HIDDEN: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Anota que a janela foi ocultada (ou mostrada de novo) pelo programa.
pub fn note_hidden(hwnd: HWND, hidden: bool) {
    let mut list = HIDDEN.lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|h| *h != hwnd.0 as usize);
    if hidden {
        list.push(hwnd.0 as usize);
    }
}

/// Ao sair: mostra de novo o que ficou oculto, para nenhuma janela se perder.
pub fn show_hidden_windows() {
    let list = std::mem::take(&mut *HIDDEN.lock().unwrap_or_else(|e| e.into_inner()));
    for handle in list {
        crate::actions::show_window(HWND(handle as *mut c_void), 8); // SW_SHOWNA
    }
}

fn windows(m: &Metrics) -> Data {
    let mut rows = Vec::new();
    let all = top_windows();
    // Esquece as ocultas que deixaram de existir.
    let hidden: Vec<usize> = {
        let mut list = HIDDEN.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|h| all.iter().any(|w| w.0 as usize == *h));
        list.clone()
    };
    for hwnd in all {
        let ours = hidden.contains(&(hwnd.0 as usize));
        if !ours && !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            continue;
        }
        let pid = window_pid(hwnd);
        let mut class = [0u16; 256];
        let len = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
        rows.push(Row {
            key: format!("{}", hwnd.0 as usize),
            cells: vec![
                name_of(m, pid),
                pid.to_string(),
                if ours { format!("{} (oculta)", window_title(hwnd)) } else { window_title(hwnd) },
                String::from_utf16_lossy(&class[..len.min(256)]),
                format!("{}", hwnd.0 as usize),
            ],
            icon: path_of(m, pid),
            group: 0,
        });
    }
    rows.sort_by_cached_key(|row| (row.cells[0].to_lowercase(), row.cells[2].to_lowercase()));
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Usuários -------------------------------------------------------------------

/// A duração da coluna "Ocioso há", como horas:minutos:segundos. Os dígitos
/// lidos em sequência crescem com o tempo, e é assim que a tabela ordena as
/// colunas numéricas.
fn idle_text(seconds: u64) -> String {
    format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// Há quanto tempo não há teclado nem mouse nesta sessão, em segundos.
fn own_idle_seconds() -> Option<u64> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        GetLastInputInfo(&mut info).as_bool().then(|| {
            // O contador de 32 bits dá a volta a cada 49 dias: a subtração acompanha.
            (windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(info.dwTime) / 1000) as u64
        })
    }
}

fn users(m: &Metrics) -> Data {
    let mut rows = Vec::new();
    let own = current_session();
    unsafe {
        let (mut sessions, mut count) = (std::ptr::null_mut::<WTS_SESSION_INFOW>(), 0u32);
        if WTSEnumerateSessionsW(None, 0, 1, &mut sessions, &mut count).is_err() {
            return Data::default();
        }
        let query = |session: u32, class| {
            let (mut buffer, mut bytes) = (PWSTR::null(), 0u32);
            if WTSQuerySessionInformationW(None, session, class, &mut buffer, &mut bytes).is_err() {
                return String::new();
            }
            let value = pwstr(buffer);
            WTSFreeMemory(buffer.0 as *mut c_void);
            value
        };
        // Domínio e horários da sessão (logon, conexão, última entrada).
        let details = |session: u32| {
            let (mut buffer, mut bytes) = (PWSTR::null(), 0u32);
            if WTSQuerySessionInformationW(None, session, WTSSessionInfo, &mut buffer, &mut bytes).is_err() || buffer.is_null() {
                return None;
            }
            let info = (bytes as usize >= size_of::<WTSINFOW>()).then(|| std::ptr::read_unaligned(buffer.0 as *const WTSINFOW));
            WTSFreeMemory(buffer.0 as *mut c_void);
            info
        };
        for session in std::slice::from_raw_parts(sessions, count as usize) {
            let user = query(session.SessionId, WTSUserName);
            if user.is_empty() {
                continue; // sessões de serviço e de espera de logon
            }
            let state = match session.State {
                s if s == WTSActive => "Ativo",
                s if s == WTSConnected => "Conectado",
                s if s == WTSDisconnected => "Desconectado",
                _ => "Inativo",
            };
            let info = details(session.SessionId);
            let time = |pick: fn(&WTSINFOW) -> i64| info.as_ref().map_or(String::new(), |info| process::local_time(pick(info)));
            // A sessão em que o programa roda sabe da própria ociosidade na
            // hora; as outras, pelo horário da última entrada (o Windows nem
            // sempre o preenche em sessões locais).
            let idle = if session.SessionId == own {
                own_idle_seconds()
            } else {
                info.as_ref().filter(|info| info.LastInputTime > 0 && info.CurrentTime >= info.LastInputTime).map(|info| ((info.CurrentTime - info.LastInputTime) / 10_000_000) as u64)
            };
            // O que a sessão está gastando, somado dos processos dela.
            let (mut processes, mut cpu, mut memory) = (0u32, 0f32, 0u64);
            for p in m.procs.values().filter(|p| p.ended.is_none() && p.session == session.SessionId) {
                processes += 1;
                cpu += p.cpu;
                memory += p.working_set;
            }
            rows.push(Row {
                key: session.SessionId.to_string(),
                cells: vec![
                    user,
                    session.SessionId.to_string(),
                    state.to_string(),
                    query(session.SessionId, WTSClientName),
                    pwstr(session.pWinStationName),
                    info.as_ref().map_or(String::new(), |info| text(&info.Domain)),
                    time(|info| info.LogonTime),
                    time(|info| info.ConnectTime),
                    idle.map_or(String::new(), idle_text),
                    if processes == 0 { String::new() } else { processes.to_string() },
                    if processes == 0 { String::new() } else { format!("{cpu:.0}") },
                    if processes == 0 { String::new() } else { thousands(memory / 1024) },
                ],
                icon: String::new(),
                group: 0,
            });
        }
        WTSFreeMemory(sessions as *mut c_void);
    }
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Conexões -------------------------------------------------------------------

/// Lê uma tabela do IP Helper: devolve o buffer (alinhado a 4 bytes) com o
/// número de entradas no começo e as linhas em seguida.
fn ip_table(read: impl Fn(Option<*mut c_void>, &mut u32) -> u32) -> Option<Vec<u32>> {
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let mut size = 0u32;
    read(None, &mut size);
    for _ in 0..4 {
        let mut buf = vec![0u32; (size as usize).div_ceil(4) + 64];
        size = (buf.len() * 4) as u32;
        match read(Some(buf.as_mut_ptr() as *mut c_void), &mut size) {
            0 => return Some(buf),
            ERROR_INSUFFICIENT_BUFFER => continue,
            _ => return None,
        }
    }
    None
}

/// As linhas de uma tabela lida por `ip_table`.
unsafe fn ip_rows<T>(buf: &[u32]) -> &[T] {
    let count = (buf[0] as usize).min((buf.len() - 1) * 4 / size_of::<T>().max(1));
    unsafe { std::slice::from_raw_parts(buf.as_ptr().add(1) as *const T, count) }
}

fn port(raw: u32) -> String {
    // Vem em ordem de rede nos 16 bits baixos.
    u16::from_be(raw as u16).to_string()
}

fn tcp_state(state: u32) -> &'static str {
    match state {
        1 => "CLOSED",
        2 => "LISTENING",
        3 => "SYN_SENT",
        4 => "SYN_RCVD",
        5 => "ESTABLISHED",
        6 => "FIN_WAIT1",
        7 => "FIN_WAIT2",
        8 => "CLOSE_WAIT",
        9 => "CLOSING",
        10 => "LAST_ACK",
        11 => "TIME_WAIT",
        12 => "DELETE_TCB",
        _ => "",
    }
}

pub(crate) fn connections(m: &Metrics) -> Data {
    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    let v4 = |raw: u32| Ipv4Addr::from(raw.to_ne_bytes()).to_string();
    let v6 = |raw: [u8; 16]| Ipv6Addr::from(raw).to_string();

    let mut rows = Vec::new();
    let mut add = |kind: &str, pid: u32, from: String, from_port: String, to: String, to_port: String, state: &str| {
        let name = match pid {
            0 => "System Idle Process".to_string(),
            _ => name_of(m, pid),
        };
        rows.push(Row {
            key: format!("{kind}|{from}|{from_port}|{to}|{to_port}|{pid}"),
            cells: vec![name, pid.to_string(), kind.to_string(), from, from_port, to, to_port, state.to_string()],
            icon: path_of(m, pid),
            group: 0,
        });
    };
    unsafe {
        let tcp = |family| ip_table(|buf, size| GetExtendedTcpTable(buf, size, false, family, TCP_TABLE_OWNER_PID_ALL, 0));
        let udp = |family| ip_table(|buf, size| GetExtendedUdpTable(buf, size, false, family, UDP_TABLE_OWNER_PID, 0));
        if let Some(buf) = tcp(AF_INET) {
            for r in ip_rows::<MIB_TCPROW_OWNER_PID>(&buf) {
                let listening = r.dwState == 2;
                let (to, to_port) = if listening { (String::new(), String::new()) } else { (v4(r.dwRemoteAddr), port(r.dwRemotePort)) };
                add("TCP", r.dwOwningPid, v4(r.dwLocalAddr), port(r.dwLocalPort), to, to_port, tcp_state(r.dwState));
            }
        }
        if let Some(buf) = tcp(AF_INET6) {
            for r in ip_rows::<MIB_TCP6ROW_OWNER_PID>(&buf) {
                let listening = r.dwState == 2;
                let (to, to_port) = if listening { (String::new(), String::new()) } else { (v6(r.ucRemoteAddr), port(r.dwRemotePort)) };
                add("TCPv6", r.dwOwningPid, v6(r.ucLocalAddr), port(r.dwLocalPort), to, to_port, tcp_state(r.dwState));
            }
        }
        if let Some(buf) = udp(AF_INET) {
            for r in ip_rows::<MIB_UDPROW_OWNER_PID>(&buf) {
                add("UDP", r.dwOwningPid, v4(r.dwLocalAddr), port(r.dwLocalPort), String::new(), String::new(), "");
            }
        }
        if let Some(buf) = udp(AF_INET6) {
            for r in ip_rows::<MIB_UDP6ROW_OWNER_PID>(&buf) {
                add("UDPv6", r.dwOwningPid, v6(r.ucLocalAddr), port(r.dwLocalPort), String::new(), String::new(), "");
            }
        }
    }
    rows.sort_by_cached_key(|row| (row.cells[0].to_lowercase(), row.key.clone()));
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Serviços e Drivers ---------------------------------------------------------

fn start_type(start: u32, delayed: bool) -> &'static str {
    match start {
        0 => "Boot",
        1 => "Sistema",
        2 if delayed => "Automático (atrasado)",
        2 => "Automático",
        3 => "Manual",
        4 => "Desativado",
        _ => "",
    }
}

fn service_type(kind: u32) -> &'static str {
    match kind {
        k if k & 1 != 0 => "KERNEL_DRIVER",
        k if k & 2 != 0 => "FILE_SYSTEM_DRIVER",
        k if k & 0x10 != 0 => "WIN32_OWN_PROCESS",
        k if k & 0x20 != 0 => "WIN32_SHARE_PROCESS",
        _ => "",
    }
}

/// O arquivo de um driver como caminho comum ("C:\Windows\System32\…").
pub fn driver_path(raw: &str, name: &str) -> String {
    let windir = windows_directory();
    let lower = raw.to_lowercase();
    if raw.is_empty() {
        format!("{windir}\\System32\\drivers\\{name}.sys")
    } else if let Some(rest) = raw.strip_prefix("\\??\\") {
        rest.to_string()
    } else if lower.starts_with("\\systemroot\\") {
        format!("{windir}{}", &raw[11..])
    } else if lower.starts_with("system32\\") || lower.starts_with("syswow64\\") {
        format!("{windir}\\{raw}")
    } else {
        raw.to_string()
    }
}

struct ServiceEntry {
    name: String,
    display: String,
    kind: u32,
    running: bool,
    pid: u32,
}

fn list_services(kind: ENUM_SERVICE_TYPE, driver: bool) -> Data {
    let mut rows = Vec::new();
    unsafe {
        let Ok(manager) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE) else {
            return Data::default();
        };

        // Em pedaços de até 256 KB (o máximo por chamada), continuando de onde parou.
        let mut entries: Vec<ServiceEntry> = Vec::new();
        let mut buf = vec![0u64; 32 * 1024];
        let mut resume = 0u32;
        loop {
            let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8);
            let (mut needed, mut count) = (0u32, 0u32);
            let listed = EnumServicesStatusExW(
                manager,
                SC_ENUM_PROCESS_INFO,
                kind,
                SERVICE_STATE_ALL,
                Some(bytes),
                &mut needed,
                &mut count,
                Some(&mut resume),
                PCWSTR::null(),
            );
            let page = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize);
            for e in page {
                entries.push(ServiceEntry {
                    name: pwstr(e.lpServiceName),
                    display: pwstr(e.lpDisplayName),
                    kind: e.ServiceStatusProcess.dwServiceType.0,
                    running: e.ServiceStatusProcess.dwCurrentState != SERVICE_STOPPED,
                    pid: e.ServiceStatusProcess.dwProcessId,
                });
            }
            // Erro com `resume` diferente de zero = há mais; qualquer outro caso encerra.
            if listed.is_ok() || resume == 0 || count == 0 {
                break;
            }
        }

        let mut config = vec![0u64; 1024]; // 8 KB: o máximo que a consulta devolve
        for e in entries {
            let (mut start, mut file) = (String::new(), String::new());
            if let Ok(service) = OpenServiceW(manager, PCWSTR(wide(&e.name).as_ptr()), SERVICE_QUERY_CONFIG) {
                let mut needed = 0u32;
                let info = config.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
                if QueryServiceConfigW(service, Some(info), (config.len() * 8) as u32, &mut needed).is_ok() {
                    let raw = pwstr((*info).lpBinaryPathName);
                    let auto = (*info).dwStartType.0 == 2;
                    let mut delayed = [0u8; 8];
                    let is_delayed = auto
                        && !driver
                        && QueryServiceConfig2W(service, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(&mut delayed), &mut needed).is_ok()
                        && delayed[0] != 0;
                    start = start_type((*info).dwStartType.0, is_delayed).to_string();
                    file = if driver { driver_path(&raw, &e.name) } else { raw };
                }
                let _ = CloseServiceHandle(service);
            }
            let display = if e.display.is_empty() { e.name.clone() } else { e.display };
            let icon = if driver { file.clone() } else { executable_of(&file) };
            let mut cells = vec![display, start, e.name.clone(), service_type(e.kind).to_string()];
            if !driver {
                cells.push(if e.pid != 0 { e.pid.to_string() } else { String::new() });
            }
            cells.push(file);
            rows.push(Row { key: e.name, cells, icon, group: usize::from(!e.running) });
        }
        let _ = CloseServiceHandle(manager);
    }
    // Abrir centenas de arquivos é o que demora aqui.
    let files: Vec<&str> = rows.iter().map(|row| row.icon.as_str()).collect();
    let infos = process::file_infos(&files);
    for (row, info) in rows.iter_mut().zip(infos) {
        row.cells.extend([info.product, info.company, info.description]);
    }
    rows.sort_by_cached_key(|row| (row.group, row.cells[0].to_lowercase()));
    Data { groups: vec!["Iniciados".to_string(), "Parados".to_string()], rows, ..Default::default() }
}

fn services(_: Vec<u32>) -> Data {
    list_services(SERVICE_WIN32, false)
}

fn drivers(_: Vec<u32>) -> Data {
    list_services(SERVICE_DRIVER, true)
}

// --- Módulos --------------------------------------------------------------------

/// Todos os módulos carregados, de todos os processos que deixam consultar.
fn modules(pids: Vec<u32>) -> Data {
    struct Entry {
        name: String,
        path: String,
        pids: Vec<u32>,
    }
    let mut found: BTreeMap<String, Entry> = BTreeMap::new();
    for pid in pids {
        let Ok(list) = process::modules(pid) else { continue };
        for module in list {
            let entry = found.entry(module.path.to_lowercase()).or_insert_with(|| Entry {
                name: module.name,
                path: module.path,
                pids: Vec::new(),
            });
            if !entry.pids.contains(&pid) {
                entry.pids.push(pid);
            }
        }
    }
    let files: Vec<&str> = found.values().map(|e| e.path.as_str()).collect();
    let infos = process::file_infos(&files);
    let mut rows: Vec<Row> = found
        .into_iter()
        .zip(infos)
        .map(|((key, e), info)| {
            let mut pids: Vec<String> = e.pids.iter().take(12).map(u32::to_string).collect();
            if e.pids.len() > 12 {
                pids.push("…".to_string());
            }
            let icon = e.path.clone();
            Row { key, cells: vec![e.name, info.product, info.company, pids.join(", "), e.path], icon, group: 0 }
        })
        .collect();
    rows.sort_by_cached_key(|row| row.cells[0].to_lowercase());
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Registro -------------------------------------------------------------------

pub(crate) struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

impl Key {
    pub(crate) fn open(root: HKEY, path: &str, view: REG_SAM_FLAGS) -> Option<Self> {
        // Num Windows de 32 bits não há segunda visão: seria tudo de novo.
        if view.contains(KEY_WOW64_32KEY) && !crate::compat::windows_64() {
            return None;
        }
        let mut key = HKEY::default();
        let path = wide(path);
        unsafe { RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_READ | view, &mut key).is_ok().then_some(Self(key)) }
    }

    pub(crate) fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut buf = [0u16; 256];
        for index in 0.. {
            let mut len = buf.len() as u32;
            if unsafe { RegEnumKeyExW(self.0, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) }.is_err() {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        names
    }

    /// Todos os valores: (nome, tipo, dados).
    pub(crate) fn values(&self) -> Vec<(String, u32, Vec<u8>)> {
        const ERROR_MORE_DATA: u32 = 234;
        let mut values = Vec::new();
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u8; 4096];
        let mut index = 0;
        loop {
            let (mut name_len, mut data_len, mut kind) = (name.len() as u32, data.len() as u32, 0u32);
            let result = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if result.0 == ERROR_MORE_DATA && data_len as usize > data.len() {
                data.resize(data_len as usize, 0);
                continue;
            }
            if result.is_err() {
                break;
            }
            values.push((String::from_utf16_lossy(&name[..name_len as usize]), kind, data[..data_len as usize].to_vec()));
            index += 1;
        }
        values
    }

    fn value(&self, name: &str) -> Option<(u32, Vec<u8>)> {
        self.values().into_iter().find(|(found, ..)| found.eq_ignore_ascii_case(name)).map(|(_, kind, data)| (kind, data))
    }

    /// Um texto, ou uma lista deles ("" se não houver).
    pub(crate) fn text(&self, name: &str) -> String {
        self.value(name).map_or(String::new(), |(kind, data)| reg_list(kind, &data).join(", "))
    }

    pub(crate) fn dword(&self, name: &str) -> Option<u32> {
        self.value(name).filter(|(kind, data)| *kind == 4 && data.len() >= 4).map(|(_, data)| u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
    }

    pub(crate) fn qword(&self, name: &str) -> Option<u64> {
        self.value(name).filter(|(kind, data)| *kind == 11 && data.len() >= 8).and_then(|(_, data)| Some(u64::from_le_bytes(data[..8].try_into().ok()?)))
    }
}

/// O texto de um valor REG_SZ / REG_EXPAND_SZ.
pub(crate) fn reg_text(kind: u32, data: &[u8]) -> String {
    if kind != 1 && kind != 2 {
        return String::new();
    }
    let units: Vec<u16> = data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    text(&units)
}

/// Os textos de um valor REG_MULTI_SZ (ou o texto único de um REG_SZ).
pub(crate) fn reg_list(kind: u32, data: &[u8]) -> Vec<String> {
    if kind != 7 {
        return Some(reg_text(kind, data)).filter(|text| !text.is_empty()).into_iter().collect();
    }
    let units: Vec<u16> = data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    units.split(|unit| *unit == 0).map(String::from_utf16_lossy).filter(|text| !text.is_empty()).collect()
}

/// Um valor de uma chave: (tipo, dados).
fn reg_read(root: HKEY, path: &str, view: REG_SAM_FLAGS, name: &str) -> Option<(u32, Vec<u8>)> {
    Key::open(root, path, view)?.values().into_iter().find(|(value, _, _)| value.eq_ignore_ascii_case(name)).map(|(_, kind, data)| (kind, data))
}

/// Um valor de texto de uma chave ("" se não existe).
fn reg_string(root: HKEY, path: &str, view: REG_SAM_FLAGS, name: &str) -> String {
    reg_read(root, path, view, name).map_or(String::new(), |(kind, data)| reg_text(kind, &data))
}

/// O arquivo que implementa uma classe COM (`{clsid}`), na visão dada do registro.
fn clsid_server(clsid: &str, view: REG_SAM_FLAGS) -> String {
    ["InprocServer32", "LocalServer32"]
        .into_iter()
        .map(|kind| reg_string(HKEY_LOCAL_MACHINE, &format!("Software\\Classes\\CLSID\\{clsid}\\{kind}"), view, ""))
        .find(|server| !server.is_empty())
        .unwrap_or_default()
}

/// O arquivo de um servidor COM como está no registro: o caminho pode ter
/// espaços sem aspas, ou vir seguido de argumentos.
fn server_file(server: &str) -> String {
    let direct = expand(server.trim().trim_matches('"'));
    if std::path::Path::new(&direct).is_file() { direct } else { locate(&executable_of(server), "dll") }
}

/// O nome registrado de uma classe COM ("" se não tem).
fn clsid_name(clsid: &str, view: REG_SAM_FLAGS) -> String {
    reg_string(HKEY_LOCAL_MACHINE, &format!("Software\\Classes\\CLSID\\{clsid}"), view, "")
}

/// Acha no disco um programa ou DLL citado só pelo nome: como está, na pasta
/// do Windows ou na System32, com a extensão dada quando falta. "" se não achou.
fn locate(name: &str, extension: &str) -> String {
    let name = expand(name.trim().trim_matches('"'));
    if name.is_empty() {
        return name;
    }
    let exists = |path: &str| std::path::Path::new(path).is_file();
    let windows = windows_directory();
    let mut candidates = Vec::new();
    for base in [name.clone(), format!("{name}.{extension}")] {
        if base.contains('\\') {
            candidates.push(base);
        } else {
            candidates.push(format!("{windows}\\System32\\{base}"));
            candidates.push(format!("{windows}\\{base}"));
        }
    }
    candidates.into_iter().find(|path| exists(path)).unwrap_or_default()
}

// --- Desinstaladores ------------------------------------------------------------

fn uninstallers(_: Vec<u32>) -> Data {
    const PATH: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    let sources = [
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        ("HKLM32", HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        ("HKCU", HKEY_CURRENT_USER, REG_SAM_FLAGS(0)),
    ];
    let mut rows = Vec::new();
    for (label, root, view) in sources {
        let Some(list) = Key::open(root, PATH, view) else { continue };
        for subkey in list.subkeys() {
            let Some(key) = Key::open(root, &format!("{PATH}\\{subkey}"), view) else { continue };
            let values = key.values();
            let get = |name: &str| {
                values.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(name)).map_or(String::new(), |(_, kind, data)| reg_text(*kind, data))
            };
            let (product, uninstall) = (get("DisplayName"), get("UninstallString"));
            // Componentes internos (SystemComponent = 1) ficam de fora, como em
            // "Aplicativos instalados" do Windows.
            let component = values.iter().any(|(n, kind, data)| n.eq_ignore_ascii_case("SystemComponent") && *kind == 4 && data.first() == Some(&1));
            if product.is_empty() || uninstall.is_empty() || component {
                continue;
            }
            // O ícone declarado ("arquivo,índice") ou, na falta, o do próprio desinstalador.
            let declared = get("DisplayIcon");
            let declared = declared.trim().trim_matches('"');
            let declared = declared.rsplit_once(',').map_or(declared, |(file, index)| {
                if index.trim().trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) { file } else { declared }
            });
            let icon = if !declared.is_empty() {
                expand(declared.trim_matches('"'))
            } else if uninstall.to_lowercase().starts_with("msiexec") {
                format!("{}\\System32\\msiexec.exe", windows_directory())
            } else {
                executable_of(&uninstall)
            };
            rows.push(Row {
                key: format!("{label}\\{subkey}"),
                cells: vec![product, get("Publisher"), get("DisplayVersion"), uninstall],
                icon,
                group: 0,
            });
        }
    }
    rows.sort_by_cached_key(|row| row.cells[0].to_lowercase());
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Execuções automáticas ------------------------------------------------------

/// Os itens desligados pelo usuário (Gerenciador de Tarefas ▸ Inicializar):
/// nome → desativado. Ficam em `Explorer\StartupApproved\<lista>`.
fn startup_disabled(root: HKEY, list: &str) -> HashMap<String, bool> {
    let path = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\{list}");
    let Some(key) = Key::open(root, &path, KEY_WOW64_64KEY) else { return HashMap::new() };
    // O primeiro byte é ímpar quando o item está desativado (03) e par quando ativo (02, 06).
    key.values().into_iter().map(|(name, _, data)| (name.to_lowercase(), data.first().is_some_and(|b| b & 1 == 1))).collect()
}

/// O destino e os argumentos de um atalho (.lnk).
fn shortcut_target(link: &IShellLinkW, file: &str) -> Option<String> {
    unsafe {
        let persist: IPersistFile = link.cast().ok()?;
        persist.Load(PCWSTR(wide(file).as_ptr()), STGM_READ).ok()?;
        let mut path = [0u16; 1024];
        link.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
        let target = text(&path);
        (!target.is_empty()).then_some(target)
    }
}

fn autoruns(_: Vec<u32>) -> Data {
    let mut data = Data::default();
    // A chave da linha diz onde o item é ligado e desligado (ver `set_autorun`):
    // raiz | lista de StartupApproved | origem | nome.
    let add = |data: &mut Data, group: usize, key: String, name: String, enabled: bool, command: String, file: String| {
        let info = process::file_info(&file);
        data.rows.push(Row {
            key,
            cells: vec![name, if enabled { "Sim" } else { "Não" }.to_string(), info.product, info.company, command, info.description],
            icon: file,
            group,
        });
    };

    unsafe {
        // As pastas "Inicializar" do usuário e de todos os usuários.
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let link: Option<IShellLinkW> = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok();
        for (folder, root) in [(CSIDL_STARTUP, HKEY_CURRENT_USER), (CSIDL_COMMON_STARTUP, HKEY_LOCAL_MACHINE)] {
            let mut path = [0u16; 260];
            if SHGetFolderPathW(None, folder as i32, None, 0, &mut path).is_err() {
                continue;
            }
            let directory = text(&path);
            let disabled = startup_disabled(root, "StartupFolder");
            let place = format!("{directory}\\");
            let group = data.group(place.as_str(), &["Pastas de inicialização", &place]);
            let Ok(entries) = std::fs::read_dir(&directory) else { continue };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                // Subpastas não são executadas (há programas que guardam numa os itens desligados).
                if name.eq_ignore_ascii_case("desktop.ini") || entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let file = entry.path().to_string_lossy().to_string();
                let target = match &link {
                    Some(link) if name.to_lowercase().ends_with(".lnk") => shortcut_target(link, &file).unwrap_or(file),
                    _ => file,
                };
                let enabled = !disabled.get(&name.to_lowercase()).copied().unwrap_or(false);
                let label = if root == HKEY_LOCAL_MACHINE { "HKLM" } else { "HKCU" };
                add(&mut data, group, format!("{label}|StartupFolder|pasta|{name}"), name, enabled, target.clone(), target);
            }
        }
        drop(link);
        if initialized {
            CoUninitialize();
        }
    }

    // As chaves Run e RunOnce do registro.
    const BASE: &str = "Software\\Microsoft\\Windows\\CurrentVersion";
    let sources = [
        ("HKCU", HKEY_CURRENT_USER, KEY_WOW64_64KEY, "Run", "Run", ""),
        ("HKCU", HKEY_CURRENT_USER, KEY_WOW64_64KEY, "RunOnce", "", ""),
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "Run", "Run", ""),
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "RunOnce", "", ""),
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, "Run", "Run32", "Wow6432Node\\"),
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, "RunOnce", "", "Wow6432Node\\"),
        // As demais chaves de valores executados no logon. Sem lista de
        // aprovação: não há como desligar, só excluir.
        ("HKCU", HKEY_CURRENT_USER, KEY_WOW64_64KEY, "Policies\\Explorer\\Run", "", ""),
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "Policies\\Explorer\\Run", "", ""),
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, "Policies\\Explorer\\Run", "", "Wow6432Node\\"),
        ("HKCU", HKEY_CURRENT_USER, KEY_WOW64_64KEY, "RunServices", "", ""),
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "RunServices", "", ""),
        ("HKCU", HKEY_CURRENT_USER, KEY_WOW64_64KEY, "RunServicesOnce", "", ""),
        ("HKLM", HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "RunServicesOnce", "", ""),
    ];
    for (label, root, view, key_name, approved, node) in sources {
        let Some(key) = Key::open(root, &format!("{BASE}\\{key_name}"), view) else { continue };
        let values = key.values();
        // Só as chaves Run aparecem vazias; as outras, só quando têm algo.
        if values.is_empty() && key_name != "Run" {
            continue;
        }
        let disabled = if approved.is_empty() { HashMap::new() } else { startup_disabled(root, approved) };
        let place = format!("{label}\\Software\\{node}Microsoft\\Windows\\CurrentVersion\\{key_name}");
        let group = data.group(place.as_str(), &["Registro", &place]);
        for (name, kind, bytes) in values {
            let command = reg_text(kind, &bytes);
            if name.is_empty() || command.is_empty() {
                continue;
            }
            let enabled = !disabled.get(&name.to_lowercase()).copied().unwrap_or(false);
            let file = executable_of(&command);
            add(&mut data, group, format!("{label}|{approved}|{node}{key_name}|{name}"), name, enabled, command, file);
        }
    }

    // As tarefas agendadas (todas as pastas, ocultas incluídas).
    if let Ok(tasks) = crate::schtasks::list() {
        let group = data.group("Tarefas agendadas", &[]);
        for task in tasks {
            let info = process::file_info(&task.exe);
            let mut notes = vec![task.state.clone()];
            if !task.triggers.is_empty() {
                notes.push(task.triggers.clone());
            }
            if !task.next_run.is_empty() {
                notes.push(format!("próxima: {}", task.next_run));
            }
            data.rows.push(Row {
                key: format!("task|x|tarefa|{}", task.path),
                cells: vec![
                    task.path.trim_start_matches('\\').to_string(),
                    if task.enabled { "Sim" } else { "Não" }.to_string(),
                    info.product,
                    if info.company.is_empty() { task.author } else { info.company },
                    task.command,
                    notes.join(" · "),
                ],
                icon: task.exe,
                group,
            });
        }
    }

    // As extensões do shell aprovadas (menus de contexto, colunas, sobreposições…).
    const EXTENSIONS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions";
    for (label, root) in [("HKLM", HKEY_LOCAL_MACHINE), ("HKCU", HKEY_CURRENT_USER)] {
        let Some(key) = Key::open(root, &format!("{EXTENSIONS}\\Approved"), KEY_WOW64_64KEY) else { continue };
        let blocked: Vec<String> = [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
            .into_iter()
            .filter_map(|root| Key::open(root, &format!("{EXTENSIONS}\\Blocked"), KEY_WOW64_64KEY))
            .flat_map(|key| key.values().into_iter().map(|(name, _, _)| name.to_lowercase()))
            .collect();
        let values = key.values();
        if values.is_empty() {
            continue;
        }
        let place = format!("Extensões do shell — {label}\\{EXTENSIONS}\\Approved");
        let group = data.group(place.as_str(), &["Explorer", &place]);
        for (clsid, kind, bytes) in values {
            if !clsid.starts_with('{') {
                continue;
            }
            // O arquivo que implementa a extensão.
            let server = clsid_server(&clsid, KEY_WOW64_64KEY);
            let file = server_file(&server);
            let info = process::file_info(&file);
            let title = reg_text(kind, &bytes);
            data.rows.push(Row {
                key: format!("shellext|{label}|clsid|{clsid}"),
                cells: vec![
                    if title.is_empty() { clsid.clone() } else { title },
                    if blocked.contains(&clsid.to_lowercase()) { "Não" } else { "Sim" }.to_string(),
                    info.product,
                    info.company,
                    if server.is_empty() { clsid.clone() } else { server },
                    info.description,
                ],
                icon: file,
                group,
            });
        }
    }
    fixed_autoruns(&mut data);
    data.rows.sort_by_cached_key(|row| (row.group, row.cells[0].to_lowercase()));
    data
}

/// Uma linha de um ponto de partida que não é ligado, desligado nem excluído
/// por aqui (Winlogon, extensões do Internet Explorer, pacotes da LSA…): a
/// chave da linha guarda o caminho do registro, para abri-lo no editor.
fn fixed_row(registry: &str, id: &str, name: String, command: String, file: String) -> Row {
    let info = process::file_info(&file);
    Row {
        key: format!("fixo||{registry}|{id}"),
        cells: vec![name, "Sim".to_string(), info.product, info.company, command, info.description],
        icon: file,
        group: 0,
    }
}

/// Acrescenta um grupo com as suas linhas, dentro de uma categoria; grupo vazio
/// não aparece.
fn add_group(data: &mut Data, category: &str, title: &str, rows: Vec<Row>) {
    if rows.is_empty() {
        return;
    }
    let group = if category.is_empty() { data.group(title, &[]) } else { data.group(title, &[category, title]) };
    data.rows.extend(rows.into_iter().map(|row| Row { group, ..row }));
}

/// Os pontos de partida além das pastas, das chaves Run, das tarefas e das
/// extensões aprovadas: logon do Windows, Active Setup, Internet Explorer,
/// ganchos do Explorer, depuradores de imagem, sessão de boot, LSA e
/// monitores de impressão. Só leitura.
fn fixed_autoruns(data: &mut Data) {
    const NT: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    const CURRENT: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion";
    const CONTROL: &str = "SYSTEM\\CurrentControlSet\\Control";
    const MACHINE: &str = "HKEY_LOCAL_MACHINE";
    const USER: &str = "HKEY_CURRENT_USER";
    // As duas visões do registro de programas: 64 bits e 32 bits (WOW6432Node).
    let views = [(KEY_WOW64_64KEY, "", ""), (KEY_WOW64_32KEY, "WOW6432Node\\", " (32 bits)")];
    // Como o Editor do Registro escreve uma chave de HKLM\SOFTWARE numa visão.
    let shown = |path: &str, node: &str| format!("{MACHINE}\\{}", path.replacen("SOFTWARE\\", &format!("SOFTWARE\\{node}"), 1));
    // O primeiro programa de uma linha "a.exe, b.exe" ou "a.exe /opção".
    let first_program = |command: &str| {
        let first = command.split(',').next().unwrap_or("");
        locate(&executable_of(first), "exe")
    };

    // Logon do Windows: o shell, o que roda ao entrar e as listas antigas.
    let mut rows = Vec::new();
    let winlogon = format!("{NT}\\Winlogon");
    for (root, label, whose) in [(HKEY_LOCAL_MACHINE, MACHINE, "todos os usuários"), (HKEY_CURRENT_USER, USER, "este usuário")] {
        for value in ["Shell", "Userinit", "Taskman", "AppSetup", "VmApplet", "GinaDLL"] {
            let command = reg_string(root, &winlogon, KEY_WOW64_64KEY, value);
            if !command.trim().is_empty() {
                let registry = format!("{label}\\{winlogon}");
                rows.push(fixed_row(&registry, &format!("{whose}{value}"), format!("{value} ({whose})"), command.clone(), first_program(&command)));
            }
        }
    }
    let windows = format!("{NT}\\Windows");
    for value in ["Load", "Run"] {
        let command = reg_string(HKEY_CURRENT_USER, &windows, KEY_WOW64_64KEY, value);
        if !command.trim().is_empty() {
            rows.push(fixed_row(&format!("{USER}\\{windows}"), value, value.to_string(), command.clone(), first_program(&command)));
        }
    }
    add_group(data, "Sistema", "Logon do Windows — Winlogon e Windows NT\\CurrentVersion\\Windows", rows);

    // DLLs carregadas em todo programa com janela.
    let mut rows = Vec::new();
    for (view, node, bits) in views {
        let list = reg_string(HKEY_LOCAL_MACHINE, &windows, view, "AppInit_DLLs");
        for dll in list.split([',', ' ']).filter(|dll| !dll.is_empty()) {
            rows.push(fixed_row(&shown(&windows, node), &format!("{node}{dll}"), format!("{dll}{bits}"), dll.to_string(), locate(dll, "dll")));
        }
    }
    add_group(data, "Sistema", "AppInit_DLLs — carregadas em todos os programas", rows);

    // Active Setup: roda uma vez por usuário, no primeiro logon depois de instalado.
    let mut rows = Vec::new();
    let setup = "SOFTWARE\\Microsoft\\Active Setup\\Installed Components";
    for (view, node, bits) in views {
        let Some(list) = Key::open(HKEY_LOCAL_MACHINE, setup, view) else { continue };
        for component in list.subkeys() {
            let path = format!("{setup}\\{component}");
            let command = reg_string(HKEY_LOCAL_MACHINE, &path, view, "StubPath");
            if command.trim().is_empty() {
                continue;
            }
            let title = reg_string(HKEY_LOCAL_MACHINE, &path, view, "");
            let name = if title.is_empty() { component.clone() } else { title };
            rows.push(fixed_row(&shown(&path, node), &format!("{node}{component}"), format!("{name}{bits}"), command.clone(), first_program(&command)));
        }
    }
    add_group(data, "Sistema", "Active Setup — componentes instalados", rows);

    // Internet Explorer: objetos auxiliares, barras e botões.
    let mut rows = Vec::new();
    let helpers = format!("{CURRENT}\\Explorer\\Browser Helper Objects");
    let toolbar = "SOFTWARE\\Microsoft\\Internet Explorer\\Toolbar";
    let extensions = "SOFTWARE\\Microsoft\\Internet Explorer\\Extensions";
    let class_row = |registry: &str, id: &str, kind: &str, clsid: &str, view: REG_SAM_FLAGS, bits: &str| {
        let (server, title) = (clsid_server(clsid, view), clsid_name(clsid, view));
        let name = if title.is_empty() { clsid.to_string() } else { title };
        let file = server_file(&server);
        fixed_row(registry, id, format!("{kind}: {name}{bits}"), if server.is_empty() { clsid.to_string() } else { server }, file)
    };
    for (view, node, bits) in views {
        if let Some(list) = Key::open(HKEY_LOCAL_MACHINE, &helpers, view) {
            for clsid in list.subkeys() {
                rows.push(class_row(&shown(&format!("{helpers}\\{clsid}"), node), &format!("bho{node}{clsid}"), "Objeto auxiliar", &clsid, view, bits));
            }
        }
        if let Some(list) = Key::open(HKEY_LOCAL_MACHINE, toolbar, view) {
            for (clsid, _, _) in list.values().into_iter().filter(|(name, _, _)| name.starts_with('{')) {
                rows.push(class_row(&shown(toolbar, node), &format!("barra{node}{clsid}"), "Barra de ferramentas", &clsid, view, bits));
            }
        }
    }
    let extension_sources =
        [(HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, shown(extensions, ""), ""), (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, shown(extensions, "WOW6432Node\\"), " (32 bits)"), (HKEY_CURRENT_USER, KEY_WOW64_64KEY, format!("{USER}\\{extensions}"), " (usuário)")];
    for (root, view, registry, note) in extension_sources {
        let Some(list) = Key::open(root, extensions, view) else { continue };
        for extension in list.subkeys() {
            let path = format!("{extensions}\\{extension}");
            let get = |name: &str| reg_string(root, &path, view, name);
            let title = [get("ButtonText"), get("MenuText")].into_iter().find(|text| !text.is_empty()).unwrap_or_else(|| extension.clone());
            // O que o botão faz: um programa, um script ou uma classe COM.
            let class = [get("ClsidExtension"), get("BandCLSID")].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
            let command =
                [get("Exec"), get("Script"), if class.is_empty() { String::new() } else { clsid_server(&class, view) }].into_iter().find(|text| !text.is_empty()).unwrap_or(class);
            let file = server_file(&command);
            rows.push(fixed_row(&format!("{registry}\\{extension}"), &format!("ext{note}{extension}"), format!("Extensão: {title}{note}"), command, file));
        }
    }
    add_group(data, "", "Internet Explorer — objetos auxiliares, barras e extensões", rows);

    // Ganchos do Explorer, carregados com a área de trabalho.
    let mut rows = Vec::new();
    for (view, node, bits) in views {
        let delayed = format!("{CURRENT}\\ShellServiceObjectDelayLoad");
        if let Some(list) = Key::open(HKEY_LOCAL_MACHINE, &delayed, view) {
            for (name, kind, bytes) in list.values() {
                let clsid = reg_text(kind, &bytes);
                if clsid.starts_with('{') {
                    rows.push(class_row(&shown(&delayed, node), &format!("atraso{node}{name}"), "Objeto de serviço", &clsid, view, bits));
                }
            }
        }
        for (key_name, kind) in [("ShellExecuteHooks", "Gancho de execução"), ("SharedTaskScheduler", "Agendador compartilhado")] {
            let path = format!("{CURRENT}\\Explorer\\{key_name}");
            let Some(list) = Key::open(HKEY_LOCAL_MACHINE, &path, view) else { continue };
            for (clsid, _, _) in list.values().into_iter().filter(|(name, _, _)| name.starts_with('{')) {
                rows.push(class_row(&shown(&path, node), &format!("{key_name}{node}{clsid}"), kind, &clsid, view, bits));
            }
        }
    }
    add_group(data, "Explorer", "Explorer — objetos carregados com a área de trabalho", rows);

    // Depuradores de imagem: o programa citado roda no lugar do executável.
    let mut rows = Vec::new();
    let options = format!("{NT}\\Image File Execution Options");
    for (view, node, bits) in views {
        let Some(list) = Key::open(HKEY_LOCAL_MACHINE, &options, view) else { continue };
        for image in list.subkeys() {
            let path = format!("{options}\\{image}");
            let command = reg_string(HKEY_LOCAL_MACHINE, &path, view, "Debugger");
            if !command.trim().is_empty() {
                rows.push(fixed_row(&shown(&path, node), &format!("{node}{image}"), format!("{image}{bits}"), command.clone(), first_program(&command)));
            }
        }
    }
    add_group(data, "Sistema", "Depuradores de imagem — rodam no lugar do programa (Image File Execution Options)", rows);

    // O que o gerenciador de sessão roda antes do logon.
    let mut rows = Vec::new();
    let session = format!("{CONTROL}\\Session Manager");
    for value in ["BootExecute", "SetupExecute", "Execute", "S0InitialCommand"] {
        let Some((kind, bytes)) = reg_read(HKEY_LOCAL_MACHINE, &session, KEY_WOW64_64KEY, value) else { continue };
        for (i, command) in reg_list(kind, &bytes).into_iter().enumerate() {
            // "autocheck autochk *": o programa é a segunda palavra.
            let mut words = command.split_whitespace();
            let program = match words.next() {
                Some("autocheck") => words.next().unwrap_or(""),
                Some(word) => word,
                None => continue,
            };
            rows.push(fixed_row(&format!("{MACHINE}\\{session}"), &format!("{value}{i}"), value.to_string(), command.clone(), locate(program, "exe")));
        }
    }
    add_group(data, "Sistema", "Partida do sistema — gerenciador de sessão", rows);

    // Pacotes que a LSA carrega: veem senhas e logons.
    let mut rows = Vec::new();
    for (key_name, values) in [("Lsa", &["Authentication Packages", "Notification Packages", "Security Packages"][..]), ("Lsa\\OSConfig", &["Security Packages"][..])] {
        let path = format!("{CONTROL}\\{key_name}");
        for value in values {
            let Some((kind, bytes)) = reg_read(HKEY_LOCAL_MACHINE, &path, KEY_WOW64_64KEY, value) else { continue };
            for package in reg_list(kind, &bytes).into_iter().filter(|package| package.trim_matches('"') != "") {
                rows.push(fixed_row(&format!("{MACHINE}\\{path}"), &format!("{key_name}{value}{package}"), format!("{package} ({value})"), package.clone(), locate(&package, "dll")));
            }
        }
    }
    add_group(data, "Sistema", "LSA — pacotes de autenticação, de segurança e de aviso de senha", rows);

    // Monitores de impressão: DLLs carregadas pelo spooler.
    let mut rows = Vec::new();
    let monitors = format!("{CONTROL}\\Print\\Monitors");
    if let Some(list) = Key::open(HKEY_LOCAL_MACHINE, &monitors, KEY_WOW64_64KEY) {
        for monitor in list.subkeys() {
            let path = format!("{monitors}\\{monitor}");
            let driver = reg_string(HKEY_LOCAL_MACHINE, &path, KEY_WOW64_64KEY, "Driver");
            if !driver.is_empty() {
                rows.push(fixed_row(&format!("{MACHINE}\\{path}"), &monitor, monitor.clone(), driver.clone(), locate(&driver, "dll")));
            }
        }
    }
    add_group(data, "Sistema", "Monitores de impressão", rows);
}

// --- Ações ----------------------------------------------------------------------

/// Liga ou desliga um item de inicialização do jeito que o Gerenciador de
/// Tarefas faz: marcando-o em `Explorer\StartupApproved`. O item em si (o
/// atalho ou o valor em Run) não é apagado.
pub fn set_autorun(key: &str, enabled: bool) -> Result<(), String> {
    let mut parts = key.splitn(4, '|');
    let (label, list) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let name = parts.nth(1).unwrap_or("");
    // Tarefas agendadas são ligadas e desligadas no próprio Agendador.
    if label == "task" {
        return crate::schtasks::set_enabled(name, enabled);
    }
    if label == "shellext" {
        return set_shell_extension(list == "HKLM", name, enabled);
    }
    if list.is_empty() || name.is_empty() {
        return Err("Os itens de RunOnce rodam uma única vez; não há como desativá-los por aqui.".to_string());
    }
    let root = if label == "HKLM" { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    let path = wide(&format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\{list}"));
    // 02 = ativo; 03 = desativado, seguido de quando foi desligado (FILETIME).
    let mut data = [0u8; 12];
    data[0] = if enabled { 2 } else { 3 };
    if !enabled {
        let since_1601 = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() / 100) as u64 + 116_444_736_000_000_000;
        data[4..].copy_from_slice(&since_1601.to_le_bytes());
    }
    let explain = |code: u32| match code {
        5 => "Acesso negado: os itens de todos os usuários (HKLM) só podem ser alterados como administrador.".to_string(),
        _ => format!("Não foi possível gravar no registro (erro {code})."),
    };
    unsafe {
        let mut handle = HKEY::default();
        let status = RegCreateKeyExW(root, PCWSTR(path.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE | KEY_WOW64_64KEY, None, &mut handle, None);
        if status.is_err() {
            return Err(explain(status.0));
        }
        let handle = Key(handle);
        let status = RegSetValueExW(handle.0, PCWSTR(wide(name).as_ptr()), None, REG_BINARY, Some(&data));
        if status.is_err() {
            return Err(explain(status.0));
        }
    }
    Ok(())
}

/// Liga ou desliga uma extensão do shell pela lista de bloqueio do Windows
/// (`Shell Extensions\\Blocked`): o Explorer deixa de carregar as extensões que
/// estão nela. A extensão em si continua registrada. Vale para as janelas do
/// Explorer abertas depois da mudança.
fn set_shell_extension(machine: bool, clsid: &str, enabled: bool) -> Result<(), String> {
    const BLOCKED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked";
    let explain = |code: u32| match code {
        5 => "Acesso negado: as extensões de todos os usuários (HKLM) só podem ser alteradas como administrador.".to_string(),
        _ => format!("Não foi possível gravar no registro (erro {code})."),
    };
    let path = wide(BLOCKED);
    let value = wide(clsid);
    unsafe {
        if enabled {
            // Sai da lista de bloqueio onde quer que esteja.
            for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
                let mut handle = HKEY::default();
                let opened = RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_READ | KEY_WOW64_64KEY, &mut handle);
                if opened.is_err() {
                    continue;
                }
                let present = Key(handle).values().into_iter().any(|(name, _, _)| name.eq_ignore_ascii_case(clsid));
                if !present {
                    continue;
                }
                let mut handle = HKEY::default();
                let status = RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_SET_VALUE | KEY_WOW64_64KEY, &mut handle);
                if status.is_err() {
                    return Err(explain(status.0));
                }
                let handle = Key(handle);
                let status = windows::Win32::System::Registry::RegDeleteValueW(handle.0, PCWSTR(value.as_ptr()));
                if status.is_err() {
                    return Err(explain(status.0));
                }
            }
        } else {
            let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
            let mut handle = HKEY::default();
            let status = RegCreateKeyExW(root, PCWSTR(path.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE | KEY_WOW64_64KEY, None, &mut handle, None);
            if status.is_err() {
                return Err(explain(status.0));
            }
            let handle = Key(handle);
            // O dado é só um rótulo; o que vale é o nome do valor.
            let label: Vec<u8> = wide("Explore your System").iter().flat_map(|unit| unit.to_le_bytes()).collect();
            let status = RegSetValueExW(handle.0, PCWSTR(value.as_ptr()), None, windows::Win32::System::Registry::REG_SZ, Some(&label));
            if status.is_err() {
                return Err(explain(status.0));
            }
        }
    }
    Ok(())
}

/// Roda uma linha de comando (a de um desinstalador). Se o programa exigir
/// elevação, passa pelo shell, que mostra o pedido do Windows.
pub fn launch(command: &str) -> Result<(), String> {
    const ERROR_ELEVATION_REQUIRED: u32 = 740;
    let mut line = wide(command);
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut created = PROCESS_INFORMATION::default();
    let result = unsafe {
        CreateProcessW(PCWSTR::null(), Some(PWSTR(line.as_mut_ptr())), None, None, false, PROCESS_CREATION_FLAGS(0), None, PCWSTR::null(), &startup, &mut created)
    };
    match result {
        Ok(()) => unsafe {
            let _ = CloseHandle(created.hThread);
            let _ = CloseHandle(created.hProcess);
            Ok(())
        },
        Err(error) if error.code().0 as u32 & 0xFFFF == ERROR_ELEVATION_REQUIRED => {
            let file = executable_of(command);
            let rest = command.trim().trim_start_matches('"').strip_prefix(file.as_str()).unwrap_or("").trim_start_matches('"').trim().to_string();
            let instance = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(wide(&file).as_ptr()), PCWSTR(wide(&rest).as_ptr()), PCWSTR::null(), SW_SHOWNORMAL) };
            if instance.0 as usize > 32 { Ok(()) } else { Err("O Windows não iniciou o programa.".to_string()) }
        }
        Err(error) => Err(format!("Não foi possível iniciar o programa.\n\n{}", error.message())),
    }
}

/// Desconecta a sessão (os programas continuam abertos) ou faz logoff dela.
/// A sessão em que este programa está rodando.
pub fn current_session() -> u32 {
    let mut session = 0u32;
    unsafe {
        let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut session);
    }
    session
}

/// Abre a sombra da Área de Trabalho Remota sobre a sessão de outro usuário:
/// só ver, ou ver e controlar. Quem mostra a tela e pede a permissão é o
/// cliente do próprio Windows (`mstsc /shadow`).
pub fn shadow_session(session: u32, control: bool) -> Result<(), String> {
    let arguments = wide(&format!("/shadow:{session}{}", if control { " /control" } else { "" }));
    let instance = unsafe { ShellExecuteW(None, w!("open"), w!("mstsc.exe"), PCWSTR(arguments.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL) };
    if instance.0 as usize > 32 { Ok(()) } else { Err("O Windows não abriu a Conexão de Área de Trabalho Remota (mstsc.exe).".to_string()) }
}

pub fn end_session(session: u32, logoff: bool) -> Result<(), String> {
    let result = unsafe { if logoff { WTSLogoffSession(None, session, false) } else { WTSDisconnectSession(None, session, false) } };
    result.map_err(|error| format!("Não foi possível {} a sessão {session}.\n\n{}", if logoff { "encerrar" } else { "desconectar" }, error.message()))
}

#[derive(Clone, Copy, PartialEq)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

/// Inicia, para ou reinicia um serviço, esperando a mudança de estado.
/// Pode demorar: chamar fora da thread da interface.
pub fn control_service(name: &str, action: ServiceAction) -> Result<(), String> {
    const ACCESS: u32 = 0x0010 | 0x0020 | 0x0004; // iniciar, parar, consultar estado
    const STOPPED: u32 = 1;
    const RUNNING: u32 = 4;
    let failure = |what: &str, error: windows::core::Error| format!("{what} \"{name}\": {}", error.message());
    unsafe {
        let manager = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(|e| failure("Não foi possível abrir", e))?;
        let service = OpenServiceW(manager, PCWSTR(wide(name).as_ptr()), ACCESS);
        let _ = CloseServiceHandle(manager);
        let service = service.map_err(|e| failure("Não foi possível abrir o serviço", e))?;
        // Espera até 20 s o serviço chegar ao estado pedido.
        let wait = |wanted: u32| {
            for _ in 0..100 {
                let mut status = SERVICE_STATUS::default();
                if QueryServiceStatus(service, &mut status).is_err() || status.dwCurrentState.0 == wanted {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            false
        };
        let mut result = Ok(());
        if action != ServiceAction::Start {
            let mut status = SERVICE_STATUS::default();
            result = ControlService(service, SERVICE_CONTROL_STOP, &mut status).map_err(|e| failure("Não foi possível parar o serviço", e));
            if result.is_ok() && !wait(STOPPED) {
                result = Err(format!("O serviço \"{name}\" não parou a tempo."));
            }
        }
        if result.is_ok() && action != ServiceAction::Stop {
            result = StartServiceW(service, None).map_err(|e| failure("Não foi possível iniciar o serviço", e));
            if result.is_ok() && !wait(RUNNING) {
                result = Err(format!("O serviço \"{name}\" não iniciou a tempo."));
            }
        }
        let _ = CloseServiceHandle(service);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_arvore_lateral_tem_todas_as_abas() {
        let mut inside: Vec<usize> = BRANCHES.iter().flat_map(|(_, sections)| sections.iter().copied()).collect();
        let mut tabs = NAVIGATION.to_vec();
        inside.sort_unstable();
        tabs.sort_unstable();
        assert_eq!(inside, tabs);
    }

    #[test]
    fn niveis_das_execucoes_automaticas() {
        let steps = |key: &str, name: &str| -> Vec<String> {
            let row = Row { key: key.to_string(), cells: vec![name.to_string()], ..Default::default() };
            divide(8, &row).into_iter().map(|step| step.name).collect()
        };
        assert_eq!(steps("task|x|tarefa|\\Microsoft\\Windows\\Defrag\\ScheduledDefrag", ""), ["Microsoft\\Windows", "Defrag"]);
        assert_eq!(steps("task|x|tarefa|\\Microsoft\\WindowsX\\y", ""), ["Microsoft\\WindowsX"]);
        assert_eq!(steps("task|x|tarefa|\\Microsoft\\Windows\\y", ""), ["Microsoft\\Windows"]);
        assert!(steps("task|x|tarefa|\\Atualizar", "").is_empty());
        assert_eq!(steps("fixo||x|y", "Barra de ferramentas: Nome"), ["Barras de ferramentas"]);
        assert_eq!(tell_apart(vec!["A".into(), "B".into(), "A".into()]), ["A", "B", "A (2)"]);
    }

    fn multi(parts: &[&str]) -> Vec<u8> {
        let mut units: Vec<u16> = Vec::new();
        for part in parts {
            units.extend(part.encode_utf16());
            units.push(0);
        }
        units.push(0);
        units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
    }

    #[test]
    fn multi_sz_vira_lista_sem_vazios() {
        assert_eq!(reg_list(7, &multi(&["autocheck autochk *", "outro"])), ["autocheck autochk *", "outro"]);
        assert!(reg_list(7, &multi(&[])).is_empty());
    }

    #[test]
    fn texto_simples_vira_lista_de_um() {
        let data: Vec<u8> = "msv1_0\0".encode_utf16().flat_map(|unit| unit.to_le_bytes()).collect();
        assert_eq!(reg_list(1, &data), ["msv1_0"]);
        // Outros tipos (binário, número) não são texto.
        assert!(reg_list(4, &[1, 0, 0, 0]).is_empty());
    }

    #[test]
    fn ocioso_ordena_pelos_digitos() {
        assert_eq!(idle_text(37), "0:00:37");
        assert_eq!(idle_text(3_600 + 5 * 60 + 9), "1:05:09");
        assert_eq!(idle_text(49 * 3_600), "49:00:00");
        // Lidos como número (só os dígitos), crescem junto com o tempo.
        let digits = |seconds: u64| idle_text(seconds).replace(':', "").parse::<u64>().unwrap();
        assert!(digits(59) < digits(60) && digits(3_599) < digits(3_600) && digits(86_399) < digits(86_400));
    }

    #[test]
    fn linha_fixa_guarda_o_caminho_do_registro() {
        let row = fixed_row("HKEY_LOCAL_MACHINE\\SOFTWARE\\X", "Shell", "Shell".to_string(), "explorer.exe".to_string(), String::new());
        assert_eq!(row.key, "fixo||HKEY_LOCAL_MACHINE\\SOFTWARE\\X|Shell");
        assert_eq!(crate::actions::autorun_kind(&row.key), crate::actions::Autorun::Fixed);
        assert_eq!(crate::actions::autorun_registry_path(&row.key), "HKEY_LOCAL_MACHINE\\SOFTWARE\\X");
        // Sem lista de aprovação: a linha não tem caixa de seleção.
        assert_eq!(row.key.split('|').nth(1), Some(""));
    }
}
