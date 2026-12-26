//! As janelas abertas: a página Tarefas (as que representam um programa, como na barra de
//! tarefas) e a página Janelas (todas). As duas contam as mesmas coisas de cada janela.
//!
//! O que depende de outro programa responder (a área de trabalho em que ela está, o
//! identificador do aplicativo) é perguntado numa thread à parte: um Explorer travado não
//! pode travar esta janela.

mod deep;
pub mod focus;
pub mod locate;

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{COMPLEXREGION, GetMonitorInfoW, GetWindowRgnBox, MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromRect};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PropVariantToString;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::DataExchange::{GetClipboardOwner, GetOpenClipboardWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GA_ROOT, GUI_INMENUMODE, GUI_INMOVESIZE, GUI_POPUPMENUMODE, GUITHREADINFO, GetClientRect, GetGUIThreadInfo, FindWindowExW, GA_PARENT, GW_OWNER, GetAncestor, GetDlgCtrlID, HWND_MESSAGE, WS_CAPTION, WS_VISIBLE, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetLayeredWindowAttributes, GetWindow, GetWindowDisplayAffinity, GetWindowLongW, GetWindowPlacement,
    GetWindowRect, GetWindowThreadProcessId, InternalGetWindowText, IsHungAppWindow, IsIconic, IsWindow, IsWindowUnicode, IsWindowVisible, IsZoomed, LWA_ALPHA, WINDOWPLACEMENT, WS_DISABLED, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, GUID};

use crate::metrics::Metrics;
use crate::perf::thousands;
use crate::sections::{Data, Row, name_of, path_of, text};
use crate::sheet::{Page, Shape as SheetShape, ours, raw, row, value};

/// A primeira das colunas que as duas páginas têm em comum; as outras vêm na ordem de `Facts::cells`.
pub const TASK_FACTS: usize = 8;
pub const WINDOW_FACTS: usize = 5;
/// A posição, a partir da primeira comum.
pub const SITUATION: usize = 0;
const TOPMOST: usize = 4;
const CAPTURE: usize = 5;
pub const MONITOR: usize = 3;
const NOTES: usize = 12;
pub const DESKTOP: usize = 13;
/// Depois das que só dependem da janela (`facts`), as do programa dela (`of_program`).
const PROGRAM: usize = 31;
pub const COMPANY: usize = PROGRAM;
pub const USER: usize = PROGRAM + 2;
pub const VERDICT: usize = PROGRAM + 6;

const HIDDEN: &str = "Oculta";
/// Não é de tela: existe para receber mensagens de outras partes do programa.
const MESSAGES: &str = "Só recebe mensagens";
const ELSEWHERE: &str = "Em outra área de trabalho";
const APART_TEXT: &str = "Numa área de trabalho à parte";
const HUNG: &str = "não está respondendo";
const OURS: &str = "ocultada por aqui";
const CLIPBOARD_OWNER: &str = "foi dela a última cópia para a área de transferência";
const CLIPBOARD_OPEN: &str = "está com a área de transferência aberta: ninguém mais consegue copiar ou colar";

// --- As janelas que nós ocultamos ------------------------------------------------------------

/// As janelas que o usuário ocultou por aqui: continuam na lista, para dar
/// para mostrar de novo, e voltam a aparecer quando o programa sai.
static OURS_HIDDEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn ours_hidden() -> std::sync::MutexGuard<'static, Vec<usize>> {
    OURS_HIDDEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Anota que a janela foi ocultada (ou mostrada de novo) pelo programa.
pub fn note_hidden(hwnd: HWND, hidden: bool) {
    let mut list = ours_hidden();
    list.retain(|h| *h != hwnd.0 as usize);
    if hidden {
        list.push(hwnd.0 as usize);
    }
}

/// Ao sair: mostra de novo o que ficou oculto, para nenhuma janela se perder.
pub fn show_hidden_windows() {
    let list = std::mem::take(&mut *ours_hidden());
    for handle in list {
        crate::actions::show_window(HWND(handle as *mut c_void), 8); // SW_SHOWNA
    }
}

// --- O que é perguntado à parte -----------------------------------------------------------------

#[derive(Clone, Default)]
struct Answer {
    at: Option<Instant>,
    /// Em outra área de trabalho virtual (Windows 10 em diante).
    elsewhere: bool,
    /// O nome da área de trabalho virtual em que ela está.
    desktop: String,
    app: String,
    children: u32,
    /// Os programas que têm janelas dentro dela sem ser o dono.
    guests: String,
    /// Em quanto tempo o programa atendeu; vazio nas que não estão à vista.
    response: String,
    module: String,
    hotkey: String,
}

#[derive(Default)]
struct Answers {
    known: Option<HashMap<usize, Answer>>,
    asking: bool,
}

static ANSWERS: Mutex<Answers> = Mutex::new(Answers { known: None, asking: false });
/// De quanto em quanto se pergunta de novo sobre a mesma janela, e sobre quantas por vez.
const AGAIN: Duration = Duration::from_secs(8);
const AT_ONCE: usize = 300;

fn answers() -> std::sync::MutexGuard<'static, Answers> {
    ANSWERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// O que já se sabe das janelas; as que faltam ou envelheceram são perguntadas.
fn ask(windows: &[HWND]) -> HashMap<usize, Answer> {
    let mut state = answers();
    let known = state.known.get_or_insert_with(HashMap::new);
    known.retain(|handle, _| windows.iter().any(|w| w.0 as usize == *handle));
    let copy = known.clone();
    let mut old: Vec<(Option<Instant>, usize)> = windows.iter().map(|w| (copy.get(&(w.0 as usize)).and_then(|a| a.at), w.0 as usize)).filter(|(at, _)| at.is_none_or(|at| at.elapsed() > AGAIN)).collect();
    if !old.is_empty() && !state.asking {
        state.asking = true;
        // Primeiro as que ninguém perguntou ainda, depois as mais antigas.
        old.sort_unstable();
        let handles: Vec<usize> = old.into_iter().take(AT_ONCE).map(|(_, handle)| handle).collect();
        std::thread::spawn(move || {
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            {
                let desktops: Option<IVirtualDesktopManager> = (crate::compat::version() >= (10, 0)).then(|| unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) }.ok()).flatten();
                let names = if desktops.is_some() { desktop_names() } else { Vec::new() };
                for handle in handles {
                    let found = question(HWND(handle as *mut c_void), desktops.as_ref(), &names);
                    answers().known.get_or_insert_with(HashMap::new).insert(handle, found);
                }
            }
            if com {
                unsafe { CoUninitialize() };
            }
            answers().asking = false;
        });
    }
    copy
}

/// As áreas de trabalho virtuais, na ordem em que aparecem, com o nome que a pessoa lhes deu ou,
/// sem ele, o número, como no próprio Windows.
fn desktop_names() -> Vec<(GUID, String)> {
    const DESKTOPS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops";
    let ids = crate::person::key(DESKTOPS).and_then(|key| key.value("VirtualDesktopIDs")).map_or(Vec::new(), |(_, data)| desktop_ids(&data));
    let named = |(index, id): (usize, GUID)| {
        let name = crate::person::value(&format!("{DESKTOPS}\\Desktops\\{{{id:?}}}"), "Name");
        (id, if name.is_empty() { format!("Área de trabalho {}", index + 1) } else { name })
    };
    ids.into_iter().enumerate().map(named).collect()
}

/// A lista gravada: um GUID atrás do outro. Pela metade, não é ela.
fn desktop_ids(data: &[u8]) -> Vec<GUID> {
    if data.len() % 16 != 0 {
        return Vec::new();
    }
    let one = |b: &[u8]| GUID::from_values(u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u16::from_le_bytes([b[4], b[5]]), u16::from_le_bytes([b[6], b[7]]), b[8..16].try_into().unwrap_or_default());
    data.chunks_exact(16).map(one).collect()
}

fn question(hwnd: HWND, desktops: Option<&IVirtualDesktopManager>, names: &[(GUID, String)]) -> Answer {
    /// Quantas são e de que outros programas.
    struct Count {
        pid: u32,
        children: u32,
        others: Vec<u32>,
    }
    unsafe extern "system" fn count(child: HWND, total: LPARAM) -> BOOL {
        // SAFETY: é o contador logo abaixo, vivo durante a enumeração.
        let total = unsafe { &mut *(total.0 as *mut Count) };
        total.children += 1;
        let pid = pid_of(child);
        if pid != 0 && pid != total.pid && !total.others.contains(&pid) {
            total.others.push(pid);
        }
        BOOL::from(true)
    }
    let mut total = Count { pid: pid_of(hwnd), children: 0, others: Vec::new() };
    unsafe {
        let _ = EnumChildWindows(Some(hwnd), Some(count), LPARAM(&mut total as *mut Count as isize));
        // Só as escondidas pelo Windows podem estar em outra área; ele responde "zero" para as
        // que não são de área nenhuma.
        let id = desktops.filter(|_| IsWindowVisible(hwnd).as_bool()).and_then(|d| d.GetWindowDesktopId(hwnd).ok()).filter(|id| *id != GUID::zeroed());
        let elsewhere = cloaked(hwnd) != 0 && id.is_some() && desktops.is_some_and(|d| !d.IsWindowOnCurrentVirtualDesktop(hwnd).is_ok_and(|here| here.as_bool()));
        let desktop = id.and_then(|id| names.iter().find(|(known, _)| *known == id)).map_or(String::new(), |(_, name)| name.clone());
        let app = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd).and_then(|store| store.GetValue(&PKEY_AppUserModel_ID)).map_or(String::new(), |value| {
            let mut buffer = [0u16; 260];
            if PropVariantToString(&value, &mut buffer).is_ok() { text(&buffer) } else { String::new() }
        });
        // Só às que estão à vista: uma suspensa pelo Windows não responderia mesmo.
        let live = IsWindowVisible(hwnd).as_bool() && cloaked(hwnd) == 0;
        let taken = live.then(|| deep::response(hwnd));
        Answer {
            at: Some(Instant::now()),
            elsewhere,
            desktop,
            app,
            children: total.children,
            guests: deep::guests(&total.others),
            response: taken.map_or(String::new(), deep::response_text),
            module: deep::module(hwnd, total.pid),
            hotkey: if taken.flatten().is_some() { deep::hotkey(hwnd) } else { String::new() },
        }
    }
}

// --- Uma janela ------------------------------------------------------------------------------------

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

/// As que nunca vão à tela e só servem para receber mensagens: o Windows as guarda à parte.
fn message_windows() -> Vec<HWND> {
    let (mut list, mut last) = (Vec::new(), None);
    // Uma que se fecha no meio do caminho interrompe a volta; e nenhuma lista chega a tanto.
    while let Ok(next) = unsafe { FindWindowExW(Some(HWND_MESSAGE), last, None, None) }
        && !next.is_invalid()
        && list.len() < 20_000
    {
        list.push(next);
        last = Some(next);
    }
    list
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // Lê direto do sistema, sem mandar mensagem para a janela (que pode estar travada).
    let len = unsafe { InternalGetWindowText(hwnd, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..len.min(512)])
}

/// O nome pelo qual se fala de uma janela: o título, a classe ou, sem eles, o número.
pub fn called(handle: usize) -> String {
    let hwnd = HWND(handle as *mut c_void);
    let title = window_title(hwnd);
    [format!("\"{title}\""), class_of(hwnd)].into_iter().find(|name| name.len() > 2).unwrap_or_else(|| handle_text(handle))
}

fn class_of(hwnd: HWND) -> String {
    let mut class = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
    String::from_utf16_lossy(&class[..len.min(256)])
}

/// Por que o Windows a esconde de quem olha, mesmo "visível": 1 = o próprio programa, 2 = o
/// Windows, 4 = por causa da janela dona; 0 = não esconde.
fn cloaked(hwnd: HWND) -> u32 {
    let mut value = 0u32;
    let _ = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut value as *mut u32 as *mut c_void, 4) };
    value
}

/// O número de uma janela, como nos outros programas e nos registros: em hexadecimal.
pub fn handle_text(handle: usize) -> String {
    // Só os 32 bits de baixo contam, também num Windows de 64.
    format!("0x{:08X}", handle as u32)
}

/// O que está valendo para todas as janelas neste instante.
struct Scene {
    foreground: usize,
    clipboard: usize,
    clipboard_open: usize,
    ours: Vec<usize>,
    /// As que só recebem mensagens.
    messages: Vec<usize>,
    answers: HashMap<usize, Answer>,
    uses: HashMap<usize, focus::Use>,
    /// As que estão à vista, da que cobre todas para a que fica embaixo de todas.
    order: Vec<usize>,
    /// As de outra área de trabalho do Windows, e o nome dela.
    apart: Vec<(usize, String)>,
}

impl Scene {
    fn now(windows: &[HWND], apart: Vec<(usize, String)>) -> Self {
        // Esquece as ocultas que deixaram de existir.
        let ours = {
            let mut list = ours_hidden();
            list.retain(|h| windows.iter().any(|w| w.0 as usize == *h));
            list.clone()
        };
        let handle = |found: windows::core::Result<HWND>| found.map_or(0, |hwnd| hwnd.0 as usize);
        // O Windows as enumera de cima para baixo.
        let shown = |hwnd: &&HWND| unsafe { IsWindowVisible(**hwnd).as_bool() && !IsIconic(**hwnd).as_bool() } && cloaked(**hwnd) == 0 && !apart.iter().any(|(handle, _)| *handle == hwnd.0 as usize);
        let order = windows.iter().filter(shown).map(|hwnd| hwnd.0 as usize).collect();
        unsafe { Self { uses: focus::uses(), order, apart, foreground: GetForegroundWindow().0 as usize, clipboard: handle(GetClipboardOwner()), clipboard_open: handle(GetOpenClipboardWindow()), ours, messages: Vec::new(), answers: ask(windows) } }
    }
}

/// O que muda a situação de uma janela.
#[derive(Default, Clone, Copy)]
struct Shape {
    visible: bool,
    minimized: bool,
    maximized: bool,
    cloaked: u32,
    elsewhere: bool,
    /// Cobre o monitor inteiro, barra de tarefas e tudo.
    full: bool,
    messages: bool,
    /// Numa área de trabalho que não é a que se vê.
    apart: bool,
}

fn situation(shape: Shape) -> &'static str {
    match shape {
        Shape { messages: true, .. } => MESSAGES,
        Shape { visible: false, .. } => HIDDEN,
        Shape { apart: true, .. } => APART_TEXT,
        Shape { elsewhere: true, .. } => ELSEWHERE,
        Shape { cloaked: 2, .. } => "Suspensa pelo Windows",
        Shape { cloaked: 1.., .. } => "Escondida pelo programa",
        Shape { minimized: true, .. } => "Minimizada",
        Shape { full: true, .. } => "Em tela cheia",
        Shape { maximized: true, .. } => "Maximizada",
        _ => "Na tela",
    }
}

/// Uma janela que toma o monitor todo. A maximizada também o cobre quando a barra de tarefas se
/// esconde sozinha, mas essa tem título; e a que deixa os cliques passarem é só um enfeite por cima.
fn covers(area: &RECT, monitor: &RECT, maximized: bool, style: u32, ex: u32) -> bool {
    let titled = style & WS_CAPTION.0 == WS_CAPTION.0;
    area.left <= monitor.left && area.top <= monitor.top && area.right >= monitor.right && area.bottom >= monitor.bottom && !(maximized && titled) && ex & WS_EX_TRANSPARENT.0 == 0
}

/// Os bits de estilo em palavras (WS_*, WS_EX_*, winuser.h); os que não dizem nada a quem olha
/// ficam só no número.
fn style_text(style: u32, ex: u32) -> String {
    let child = style & 0x4000_0000 != 0;
    let bits: [(bool, &str); 28] = [
        (style & 0x8000_0000 != 0, "solta"),
        (child, "dentro de outra"),
        (style & 0xC0_0000 == 0xC0_0000, "com barra de título"),
        (style & 0xC0_0000 == 0x80_0000, "com borda fina"),
        (style & 0xC0_0000 == 0x40_0000, "com borda de diálogo"),
        (style & 0x8_0000 != 0, "com menu de sistema"),
        (style & 0x4_0000 != 0, "muda de tamanho"),
        // Numa janela filha os mesmos dois bits querem dizer outra coisa.
        (!child && style & 0x2_0000 != 0, "com botão de minimizar"),
        (!child && style & 0x1_0000 != 0, "com botão de maximizar"),
        (child && style & 0x1_0000 != 0, "alcançada pelo Tab"),
        (style & 0x20_0000 != 0, "com rolagem vertical"),
        (style & 0x10_0000 != 0, "com rolagem horizontal"),
        (ex & 0x8 != 0, "sempre no topo"),
        (ex & 0x10 != 0, "aceita arquivos arrastados"),
        (ex & 0x20 != 0, "pintada depois das de baixo"),
        (ex & 0x40 != 0, "documento dentro do programa"),
        (ex & 0x80 != 0, "de ferramentas"),
        (ex & 0x200 != 0, "com borda rebaixada"),
        (ex & 0x400 != 0, "com botão de ajuda"),
        (ex & 0x2000 != 0, "lida da direita para a esquerda"),
        (ex & 0x4000 != 0, "com a rolagem à esquerda"),
        (ex & 0x1_0000 != 0, "o Tab passa pelos controles dela"),
        (ex & 0x4_0000 != 0, "sempre na barra de tarefas"),
        (ex & 0x8_0000 != 0, "em camada, com opacidade própria"),
        (ex & 0x20_0000 != 0, "desenhada pelo próprio programa, sem cópia no Windows"),
        (ex & 0x40_0000 != 0, "espelhada da direita para a esquerda"),
        (ex & 0x200_0000 != 0, "pintada de uma vez, sem piscar"),
        (ex & 0x800_0000 != 0, "não recebe o teclado ao ser clicada"),
    ];
    bits.iter().filter(|(on, _)| *on).map(|(_, text)| *text).collect::<Vec<_>>().join("; ")
}

/// O que ela mostra a quem grava ou fotografa a tela.
fn capture(affinity: u32) -> &'static str {
    match affinity {
        0 => "",
        1 => "Sai em preto",
        0x11 => "Não aparece",
        _ => "Protegida",
    }
}

/// O lugar e o tamanho; da minimizada, que vai para fora da tela, os de quando ela voltar.
fn place(hwnd: HWND) -> RECT {
    let mut area = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut area);
        if IsIconic(hwnd).as_bool() {
            let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(hwnd, &mut placement).is_ok() {
                area = placement.rcNormalPosition;
            }
        }
    }
    area
}

/// Mostra onde a janela está, com uma moldura em volta. `false` = não há onde: ela não está à vista.
pub fn point_out(hwnd: HWND) -> bool {
    let area = seen(hwnd).unwrap_or_else(|| place(hwnd));
    let shown = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() } && cloaked(hwnd) == 0 && !locate::lost(&area);
    if shown {
        locate::point_out(area);
    }
    shown
}

/// A parte que se vê, sem a sombra e a borda invisível que o Windows põe em volta.
fn seen(hwnd: HWND) -> Option<RECT> {
    let mut area = RECT::default();
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut area as *mut RECT as *mut c_void, size_of::<RECT>() as u32) }.ok()?;
    (area.right > area.left).then_some(area)
}

fn size_text(width: i32, height: i32) -> String {
    if width > 0 || height > 0 { format!("{width} × {height}") } else { String::new() }
}

/// O idioma do teclado de uma thread, com o nome que o Windows lhe dá.
fn keyboard(thread: u32) -> String {
    static NAMES: Mutex<Vec<(u16, String)>> = Mutex::new(Vec::new());
    let language = unsafe { GetKeyboardLayout(thread) }.0 as usize as u16;
    if language == 0 {
        return String::new();
    }
    let mut names = NAMES.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((_, name)) = names.iter().find(|(known, _)| *known == language) {
        return name.clone();
    }
    let name = crate::information::language_name(language);
    names.push((language, name.clone()));
    name
}

/// As colunas em comum, a partir de `TASK_FACTS` ou de `WINDOW_FACTS`.
fn facts(hwnd: HWND, scene: &Scene) -> Vec<String> {
    let handle = hwnd.0 as usize;
    let answer = scene.answers.get(&handle).cloned().unwrap_or_default();
    let apart = scene.apart.iter().find(|(other, _)| *other == handle).map(|(_, name)| name.clone());
    let used = scene.uses.get(&handle).copied().unwrap_or_default();
    unsafe {
        let (style, ex) = (GetWindowLongW(hwnd, GWL_STYLE) as u32, GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        let mut shape = Shape { visible: IsWindowVisible(hwnd).as_bool(), minimized: IsIconic(hwnd).as_bool(), maximized: IsZoomed(hwnd).as_bool(), cloaked: cloaked(hwnd), elsewhere: answer.elsewhere, full: false, messages: scene.messages.contains(&handle), apart: apart.is_some() };
        let area = place(hwnd);
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let monitor = MonitorFromRect(&area, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let screen = if !monitor.is_invalid() && GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() { text(&info.szDevice).trim_start_matches("\\\\.\\DISPLAY").to_string() } else { String::new() };
        // A própria área de trabalho também cobre a tela.
        shape.full = !screen.is_empty() && covers(&area, &info.monitorInfo.rcMonitor, shape.maximized, style, ex) && !matches!(class_of(hwnd).as_str(), "Progman" | "WorkerW");
        let mut affinity = 0;
        let _ = GetWindowDisplayAffinity(hwnd, &mut affinity);
        let opacity = if ex & WS_EX_LAYERED.0 != 0 {
            let (mut alpha, mut flags) = (0u8, Default::default());
            // As que se desenham com transparência por ponto não têm um valor só.
            (GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok() && flags & LWA_ALPHA == LWA_ALPHA).then(|| format!("{}%", (alpha as u32 * 100 + 127) / 255))
        } else {
            None
        };
        let owner = GetWindow(hwnd, GW_OWNER).ok().filter(|owner| !owner.is_invalid());
        let thread = GetWindowThreadProcessId(hwnd, None);

        // O que a thread dela está fazendo: o controle com o teclado, um menu aberto.
        let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let known = GetGUIThreadInfo(thread, &mut gui).is_ok();
        let within = |other: HWND| known && !other.is_invalid() && GetAncestor(other, GA_ROOT) == hwnd;
        let focused = if within(gui.hwndFocus) { class_of(gui.hwndFocus) } else { String::new() };
        let menu = gui.flags.0 & (GUI_INMENUMODE.0 | GUI_POPUPMENUMODE.0) != 0 && (within(gui.hwndMenuOwner) || within(gui.hwndActive));
        let (mut client, mut contour) = (RECT::default(), RECT::default());
        let _ = GetClientRect(hwnd, &mut client);

        let mut notes = Vec::new();
        for (is, note) in [
            (scene.ours.contains(&handle), OURS),
            (handle == scene.foreground, "é a janela em uso"),
            (handle == scene.clipboard, CLIPBOARD_OWNER),
            (handle == scene.clipboard_open, CLIPBOARD_OPEN),
            (IsHungAppWindow(hwnd).as_bool(), HUNG),
            (menu, "está com um menu aberto"),
            (gui.flags.0 & GUI_INMOVESIZE.0 != 0 && within(gui.hwndMoveSize), "está sendo movida ou mudando de tamanho"),
            (shape.visible && !shape.minimized && shape.cloaked == 0 && !shape.apart && screen.is_empty() && width > 0 && height > 0, "fora de todos os monitores"),
            (style & WS_DISABLED.0 != 0, "não aceita cliques nem teclas agora"),
            (ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_LAYERED.0 != 0, "deixa os cliques passarem"),
            (ex & WS_EX_NOACTIVATE.0 != 0, "nunca recebe o teclado ao ser clicada"),
            (ex & WS_EX_TOOLWINDOW.0 != 0, "janela de ferramentas, fora da barra de tarefas"),
            (GetWindowRgnBox(hwnd, &mut contour) == COMPLEXREGION, "tem contorno próprio, que não é um retângulo"),
            (!IsWindowUnicode(hwnd).as_bool(), "de um programa antigo, sem Unicode"),
        ] {
            if is {
                notes.push(note);
            }
        }
        vec![
            situation(shape).to_string(),
            size_text(width, height),
            if shape.minimized { String::new() } else { format!("{}, {}", area.left, area.top) },
            screen,
            if ex & WS_EX_TOPMOST.0 != 0 { "Sim".to_string() } else { String::new() },
            capture(affinity).to_string(),
            opacity.unwrap_or_default(),
            thread.to_string(),
            owner.map_or(String::new(), |owner| [window_title(owner), handle_text(owner.0 as usize)].into_iter().find(|name| !name.is_empty()).unwrap_or_default()),
            if answer.children == 0 { String::new() } else { answer.children.to_string() },
            answer.app,
            format!("0x{style:08X} + 0x{ex:08X}"),
            notes.join("; "),
            answer.desktop,
            crate::compat::window_dpi(hwnd).map_or(String::new(), |dpi| format!("{}%", (dpi * 100 + 48) / 96)),
            style_text(style, ex),
            answer.guests,
            scene.order.iter().position(|other| *other == handle).map_or(String::new(), |place| (place + 1).to_string()),
            if shape.minimized { String::new() } else { size_text(client.right, client.bottom) },
            seen(hwnd).filter(|_| shape.visible && !shape.minimized).map_or(String::new(), |area| size_text(area.right - area.left, area.bottom - area.top)),
            answer.response,
            match used {
                focus::Use { now: true, .. } => "agora".to_string(),
                focus::Use { last: 0, .. } => String::new(),
                focus::Use { last, .. } => crate::process::local_time(last),
            },
            if used.times == 0 { String::new() } else { crate::network::span(used.spent.as_secs()) },
            if used.times == 0 { String::new() } else { used.times.to_string() },
            focused,
            keyboard(thread),
            crate::procinfo::dpi_text(crate::compat::window_dpi_awareness(hwnd)).to_string(),
            deep::layer_text(crate::compat::window_band(hwnd)),
            answer.module,
            apart.unwrap_or_default(),
            answer.hotkey,
        ]
    }
}

/// O programa dela, nas colunas do fim; a assinatura e o signatário, quem os põe é a janela.
fn of_program(m: &Metrics, pid: u32) -> [String; 8] {
    let program = crate::whose::of(m, pid);
    [program.company, program.description, program.user, program.integrity.to_string(), program.command, path_of(m, pid), String::new(), String::new()]
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// Os assuntos em que as janelas se dividem, na ordem.
pub const SUBJECTS: [&str; 4] = ["À mostra", "Em outra área de trabalho", "Ocultas", "Só recebem mensagens"];

/// O assunto de uma situação.
pub fn subject(situation: &str) -> usize {
    match situation {
        MESSAGES => 3,
        HIDDEN => 2,
        ELSEWHERE | APART_TEXT => 1,
        _ => 0,
    }
}

// --- As páginas ---------------------------------------------------------------------------------------

/// As janelas que representam um aplicativo aberto, como na barra de tarefas, também as que
/// estão em outra área de trabalho.
pub fn tasks(m: &Metrics) -> Data {
    let mut rows = Vec::new();
    let all = top_windows();
    let scene = Scene::now(&all, Vec::new());
    for hwnd in all {
        let shown = unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            IsWindowVisible(hwnd).as_bool()
                && (cloaked(hwnd) == 0 || scene.answers.get(&(hwnd.0 as usize)).is_some_and(|answer| answer.elsewhere))
                && (ex & WS_EX_APPWINDOW.0 != 0 || (GetWindow(hwnd, GW_OWNER).is_err() && ex & WS_EX_TOOLWINDOW.0 == 0))
        };
        let title = window_title(hwnd);
        if !shown || title.is_empty() {
            continue;
        }
        let pid = pid_of(hwnd);
        let hung = unsafe { IsHungAppWindow(hwnd).as_bool() };
        let (cpu, memory) = m.procs.get(&pid).map_or((0.0, 0), |p| (p.cpu, p.working_set));
        let mut cells = vec![
            title,
            if hung { "Não respondendo" } else { "Executando" }.to_string(),
            format!("{cpu:.0}"),
            thousands(memory / 1024),
            name_of(m, pid),
            pid.to_string(),
            class_of(hwnd),
            handle_text(hwnd.0 as usize),
        ];
        cells.extend(facts(hwnd, &scene));
        cells.extend(of_program(m, pid));
        rows.push(Row { key: format!("{}", hwnd.0 as usize), cells, icon: path_of(m, pid), group: 0 });
    }
    crate::whose::forget(m);
    rows.sort_by_cached_key(|row| row.cells[0].to_lowercase());
    Data { groups: Vec::new(), rows, ..Default::default() }
}

/// As janelas das outras áreas de trabalho do Windows, com o nome da de cada uma.
fn apart_windows() -> Vec<(usize, String)> {
    let known = deep::apart();
    known.iter().flat_map(|(name, list)| list.iter().map(|handle| (*handle, name.clone()))).filter(|(handle, _)| unsafe { IsWindow(Some(HWND(*handle as *mut c_void))) }.as_bool()).collect()
}

/// Todas as janelas de primeiro nível; as ocultas ficam atrás do filtro "Com as ocultas".
pub fn windows(m: &Metrics) -> Data {
    let mut rows = Vec::new();
    let mut all = top_windows();
    let messages = message_windows();
    // Quem copiou por último costuma ser uma janela que nem entra na lista do Windows.
    for hwnd in unsafe { [GetClipboardOwner(), GetOpenClipboardWindow()] }.into_iter().flatten() {
        if !hwnd.is_invalid() && !all.contains(&hwnd) && !messages.contains(&hwnd) && unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            all.push(hwnd);
        }
    }
    // As de uma área de trabalho que não é a que se vê: só o Windows, ou quem quer se esconder.
    let apart = apart_windows();
    all.extend(apart.iter().map(|(handle, _)| HWND(*handle as *mut c_void)).filter(|hwnd| !messages.contains(hwnd)));
    let mut scene = Scene::now(&all, apart);
    all.extend(&messages);
    scene.messages = messages.iter().map(|hwnd| hwnd.0 as usize).collect();
    for hwnd in all {
        let pid = pid_of(hwnd);
        let mut cells = vec![name_of(m, pid), pid.to_string(), window_title(hwnd), class_of(hwnd), handle_text(hwnd.0 as usize)];
        cells.extend(facts(hwnd, &scene));
        cells.extend(of_program(m, pid));
        rows.push(Row { key: format!("{}", hwnd.0 as usize), cells, icon: path_of(m, pid), group: 0 });
    }
    crate::whose::forget(m);
    rows.sort_by_cached_key(|row| (row.cells[0].to_lowercase(), row.cells[2].to_lowercase()));
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- As de um processo -----------------------------------------------------------------------------------

/// O que há na página, com o que interessa primeiro; a imagem e o PID são os da caixa.
pub const OF_PROCESS: SheetShape = SheetShape {
    key: "details.windows",
    columns: &[
        ("Nome da janela", 230, false),
        ("Situação", 140, false),
        ("Tamanho", 90, false),
        ("Posição", 80, false),
        ("Detalhes", 240, false),
        ("Nome de classe", 180, false),
        ("Vinculação", 90, false),
        ("Área de trabalho virtual", 150, false),
        ("Monitor", 60, true),
        ("Sempre no topo", 100, false),
        ("Nas capturas de tela", 130, false),
        ("Opacidade", 70, true),
        ("Escala da janela", 100, true),
        ("Thread", 70, true),
        ("Janela dona", 180, false),
        ("Janelas filhas", 90, true),
        ("Identificador do aplicativo", 220, false),
        ("Estilo", 180, false),
        ("O que o estilo diz", 360, false),
        ("Programas dentro dela", 200, false),
        ("Ordem na tela", 80, true),
        ("Tempo de resposta", 110, true),
        ("Em uso pela última vez", 130, false),
        ("Tempo em uso", 90, true),
        ("Vezes em uso", 80, true),
        ("Controle com o teclado", 150, false),
        ("Idioma do teclado", 150, false),
        ("Tamanho à vista", 100, false),
        ("Área interna", 100, false),
        ("Escala da tela", 130, false),
        ("Camada", 160, false),
        ("Módulo da janela", 260, false),
        ("Área de trabalho à parte", 140, false),
        ("Tecla de atalho", 120, false),
    ],
    every: 3,
    folders: false,
};
/// O dado de `facts` em cada coluna; `None` = o título, a classe e o número, que não vêm dali.
const ORDER_OF_PROCESS: [Option<usize>; 34] = [None, Some(0), Some(1), Some(2), Some(12), None, None, Some(13), Some(3), Some(4), Some(5), Some(6), Some(14), Some(7), Some(8), Some(9), Some(10), Some(11), Some(15), Some(16), Some(17), Some(20), Some(21), Some(22), Some(23), Some(24), Some(25), Some(19), Some(18), Some(26), Some(27), Some(28), Some(29), Some(30)];

pub fn of_process(pid: u32) -> Page {
    let top = top_windows();
    let messages = message_windows();
    let apart = apart_windows();
    let top: Vec<HWND> = top.into_iter().chain(apart.iter().map(|(handle, _)| HWND(*handle as *mut c_void))).collect();
    let mut scene = Scene::now(&top, apart);
    scene.messages = messages.iter().map(|hwnd| hwnd.0 as usize).collect();
    // O que é de um nome nosso ou do Windows, como na página das janelas.
    const RAW: [usize; 12] = [3, 7, 8, 10, 11, 13, 16, 24, 25, 28, 29, 30];
    let mut rows: Vec<_> = top
        .into_iter()
        .chain(messages)
        .filter(|hwnd| pid_of(*hwnd) == pid)
        .map(|hwnd| {
            let facts = facts(hwnd, &scene);
            let mut own = [window_title(hwnd), class_of(hwnd), handle_text(hwnd.0 as usize)].into_iter();
            let cells = ORDER_OF_PROCESS.iter().map(|which| match which {
                None => raw(own.next().unwrap_or_default()),
                Some(at) if RAW.contains(at) => raw(facts[*at].clone()),
                Some(at) => ours(facts[*at].clone()),
            });
            row(SUBJECTS[subject(&facts[SITUATION])], cells)
        })
        .collect();
    if rows.is_empty() {
        return Page::notice("Ele não tem janelas.");
    }
    rows.sort_by_key(|row| SUBJECTS.iter().position(|group| *group == row.group));
    Page { rows, pending: false }
}

// --- As de dentro, uma a uma ------------------------------------------------------------------------------

pub const INSIDE: SheetShape = SheetShape {
    key: "windows.inside",
    columns: &[
        ("Nome de classe", 190, false),
        ("Texto", 220, false),
        ("Situação", 90, false),
        ("Tamanho", 90, false),
        ("Posição", 80, false),
        ("Dentro de", 90, false),
        ("Vinculação", 90, false),
        ("Número do controle", 90, true),
        ("PID", 60, true),
        ("Thread", 70, true),
        ("O que o estilo diz", 320, false),
    ],
    every: 5,
    folders: false,
};

/// Os controles e as janelas dentro de uma, em qualquer profundidade. O texto é o que o Windows
/// guarda: o que alguém digitou num campo não vem.
pub fn inside(handle: usize) -> Page {
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` é o vetor passado logo abaixo, vivo durante a enumeração.
        unsafe { (*(lparam.0 as *mut Vec<HWND>)).push(hwnd) };
        BOOL::from(true)
    }
    let owner = HWND(handle as *mut c_void);
    if !unsafe { IsWindow(Some(owner)) }.as_bool() {
        return Page::notice("A janela já foi fechada.");
    }
    let mut list: Vec<HWND> = Vec::new();
    let mut origin = RECT::default();
    unsafe {
        let _ = EnumChildWindows(Some(owner), Some(each), LPARAM(&mut list as *mut Vec<HWND> as isize));
        let _ = GetWindowRect(owner, &mut origin);
    }
    if list.is_empty() {
        return Page::notice("Não há janelas dentro desta: ela se desenha sozinha.");
    }
    let rows = list.into_iter().map(|hwnd| unsafe {
        let (style, ex) = (GetWindowLongW(hwnd, GWL_STYLE) as u32, GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        let mut area = RECT::default();
        let _ = GetWindowRect(hwnd, &mut area);
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let mut pid = 0u32;
        let thread = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let parent = GetAncestor(hwnd, GA_PARENT);
        let id = GetDlgCtrlID(hwnd);
        row("", [
            raw(class_of(hwnd)),
            raw(window_title(hwnd)),
            ours(if style & WS_VISIBLE.0 == 0 { HIDDEN } else if !IsWindowVisible(hwnd).as_bool() { "Dentro de uma oculta" } else { "Visível" }),
            value(format!("{width} × {height}"), width as f64 * height as f64),
            // Contada do canto da janela de fora, que é a que se vê.
            ours(format!("{}, {}", area.left - origin.left, area.top - origin.top)),
            raw(if parent == owner { String::new() } else { handle_text(parent.0 as usize) }),
            raw(handle_text(hwnd.0 as usize)),
            value(if id == 0 { String::new() } else { id.to_string() }, id as f64),
            value(pid.to_string(), pid as f64),
            value(thread.to_string(), thread as f64),
            ours(style_text(style, ex)),
        ])
    });
    Page { rows: rows.collect(), pending: false }
}

// --- Para os filtros ------------------------------------------------------------------------------------

fn fact(row: &Row, first: usize, which: usize) -> &str {
    row.cells.get(first + which).map_or("", String::as_str)
}

/// Só aparece a pedido: oculta, e sem nada que a faça interessar.
pub fn hidden(row: &Row) -> bool {
    let notes = fact(row, WINDOW_FACTS, NOTES);
    matches!(fact(row, WINDOW_FACTS, SITUATION), HIDDEN | MESSAGES) && ![OURS, CLIPBOARD_OWNER, CLIPBOARD_OPEN].iter().any(|note| notes.contains(note))
}

pub fn topmost(row: &Row) -> bool {
    !fact(row, WINDOW_FACTS, TOPMOST).is_empty()
}

/// As janelas de um programa que não responde, em qualquer das duas páginas.
pub fn hung(row: &Row) -> bool {
    [TASK_FACTS, WINDOW_FACTS].iter().any(|first| fact(row, *first, NOTES).contains(HUNG))
}

pub fn protected(row: &Row) -> bool {
    !fact(row, WINDOW_FACTS, CAPTURE).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn situacao_de_uma_janela() {
        let shown = Shape { visible: true, ..Default::default() };
        assert_eq!(situation(Shape::default()), "Oculta");
        assert_eq!(situation(shown), "Na tela");
        assert_eq!(situation(Shape { minimized: true, ..shown }), "Minimizada");
        // Escondida pelo Windows: noutra área de trabalho, ou suspensa; e a minimizada de lá
        // também está lá.
        assert_eq!(situation(Shape { cloaked: 2, elsewhere: true, minimized: true, ..shown }), "Em outra área de trabalho");
        assert_eq!([1, 2, 4].map(|cloaked| situation(Shape { cloaked, ..shown })), ["Escondida pelo programa", "Suspensa pelo Windows", "Escondida pelo programa"]);
        assert_eq!(situation(Shape { full: true, maximized: true, ..shown }), "Em tela cheia");
        assert_eq!(situation(Shape { messages: true, ..Default::default() }), "Só recebe mensagens");
        assert_eq!([0, 1, 0x11, 9].map(capture), ["", "Sai em preto", "Não aparece", "Protegida"]);
        assert_eq!((handle_text(0x50A2C), handle_text(0xFFFF_FFFF)), ("0x00050A2C".into(), "0xFFFFFFFF".into()));
    }

    #[test]
    fn tela_cheia_e_estilo() {
        let monitor = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let around = RECT { left: -8, top: -8, right: 1928, bottom: 1088 };
        assert!(covers(&monitor, &monitor, false, 0x9000_0000, 0));
        // Um jogo sem borda, maximizado, também é; a comum, com a barra de tarefas escondida, não.
        assert!(covers(&around, &monitor, true, 0x9000_0000, 0) && !covers(&around, &monitor, true, 0x90CF_0000, 0));
        assert!(!covers(&RECT { bottom: 1040, ..monitor }, &monitor, false, 0, 0) && !covers(&monitor, &monitor, false, 0, 0x20));
        assert_eq!(style_text(0x14CF_0000, 0x100), "com barra de título; com menu de sistema; muda de tamanho; com botão de minimizar; com botão de maximizar");
        assert_eq!(style_text(0x5001_0000, 0x208), "dentro de outra; alcançada pelo Tab; sempre no topo; com borda rebaixada");
    }

    #[test]
    fn areas_de_trabalho() {
        let data: Vec<u8> = (1..=32).collect();
        let found = desktop_ids(&data);
        assert_eq!(found.len(), 2);
        assert_eq!(format!("{:?}", found[0]), "04030201-0605-0807-090A-0B0C0D0E0F10");
        assert!(desktop_ids(&data[..17]).is_empty() && desktop_ids(&[]).is_empty());
        println!("{:?}", desktop_names());
    }

    #[test]
    fn janelas_desta_maquina() {
        let m = Metrics::new();
        // As respostas à parte chegam depois da primeira leitura.
        windows(&m);
        std::thread::sleep(Duration::from_millis(500));
        for (section, first, data) in [(7, WINDOW_FACTS, windows(&m)), (2, TASK_FACTS, tasks(&m))] {
            let titles: Vec<&str> = crate::sections::SECTIONS[section].columns.iter().map(|c| c.title).collect();
            assert_eq!((titles[first + SITUATION], titles[first + TOPMOST], titles[first + CAPTURE], titles[first + NOTES]), ("Situação", "Sempre no topo", "Nas capturas de tela", "Detalhes"));
            assert_eq!([MONITOR, DESKTOP, COMPANY, USER, VERDICT].map(|which| titles[first + which]), ["Monitor", "Área de trabalho virtual", "Nome da empresa", "Usuário", "Assinatura"]);
            for row in &data.rows {
                assert_eq!(row.cells.len(), titles.len());
                println!("  de dentro: {}", inside(row.key.parse().unwrap()).rows.len());
                println!("{}", row.cells.iter().zip(&titles).filter(|(cell, _)| !cell.is_empty()).map(|(cell, title)| format!("{title}={cell}")).collect::<Vec<_>>().join(" | "));
            }
        }
    }
}
