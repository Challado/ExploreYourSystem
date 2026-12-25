//! As janelas abertas: a página Tarefas (as que representam um programa, como na barra de
//! tarefas) e a página Janelas (todas). As duas contam as mesmas coisas de cada janela.
//!
//! O que depende de outro programa responder (a área de trabalho em que ela está, o
//! identificador do aplicativo) é perguntado numa thread à parte: um Explorer travado não
//! pode travar esta janela.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromRect};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PropVariantToString;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::DataExchange::{GetClipboardOwner, GetOpenClipboardWindow};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetLayeredWindowAttributes, GetWindow, GetWindowDisplayAffinity, GetWindowLongW, GetWindowPlacement,
    GetWindowRect, GetWindowThreadProcessId, InternalGetWindowText, IsHungAppWindow, IsIconic, IsWindow, IsWindowUnicode, IsWindowVisible, IsZoomed, LWA_ALPHA, WINDOWPLACEMENT, WS_DISABLED, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, GUID};

use crate::metrics::Metrics;
use crate::perf::thousands;
use crate::sections::{Data, Row, name_of, path_of, text};

/// A primeira das colunas que as duas páginas têm em comum; as outras vêm na ordem de `Facts::cells`.
pub const TASK_FACTS: usize = 8;
pub const WINDOW_FACTS: usize = 5;
/// A posição, a partir da primeira comum.
pub const SITUATION: usize = 0;
const TOPMOST: usize = 4;
const CAPTURE: usize = 5;
const NOTES: usize = 12;

const HIDDEN: &str = "Oculta";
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
    app: String,
    children: u32,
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
                for handle in handles {
                    let found = question(HWND(handle as *mut c_void), desktops.as_ref());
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

fn question(hwnd: HWND, desktops: Option<&IVirtualDesktopManager>) -> Answer {
    unsafe extern "system" fn count(_: HWND, total: LPARAM) -> BOOL {
        // SAFETY: é o contador logo abaixo, vivo durante a enumeração.
        unsafe { *(total.0 as *mut u32) += 1 };
        BOOL::from(true)
    }
    let mut children = 0u32;
    unsafe {
        let _ = EnumChildWindows(Some(hwnd), Some(count), LPARAM(&mut children as *mut u32 as isize));
        // Só as escondidas pelo Windows podem estar em outra área; ele responde "zero" para as
        // que não são de área nenhuma.
        let elsewhere = cloaked(hwnd) != 0
            && desktops.is_some_and(|d| !d.IsWindowOnCurrentVirtualDesktop(hwnd).is_ok_and(|here| here.as_bool()) && d.GetWindowDesktopId(hwnd).is_ok_and(|id| id != GUID::zeroed()));
        let app = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd).and_then(|store| store.GetValue(&PKEY_AppUserModel_ID)).map_or(String::new(), |value| {
            let mut buffer = [0u16; 260];
            if PropVariantToString(&value, &mut buffer).is_ok() { text(&buffer) } else { String::new() }
        });
        Answer { at: Some(Instant::now()), elsewhere, app, children }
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

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // Lê direto do sistema, sem mandar mensagem para a janela (que pode estar travada).
    let len = unsafe { InternalGetWindowText(hwnd, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..len.min(512)])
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
    answers: HashMap<usize, Answer>,
}

impl Scene {
    fn now(windows: &[HWND]) -> Self {
        // Esquece as ocultas que deixaram de existir.
        let ours = {
            let mut list = ours_hidden();
            list.retain(|h| windows.iter().any(|w| w.0 as usize == *h));
            list.clone()
        };
        let handle = |found: windows::core::Result<HWND>| found.map_or(0, |hwnd| hwnd.0 as usize);
        unsafe { Self { foreground: GetForegroundWindow().0 as usize, clipboard: handle(GetClipboardOwner()), clipboard_open: handle(GetOpenClipboardWindow()), ours, answers: ask(windows) } }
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
}

fn situation(shape: Shape) -> &'static str {
    match shape {
        Shape { visible: false, .. } => HIDDEN,
        Shape { elsewhere: true, .. } => "Em outra área de trabalho",
        Shape { cloaked: 2, .. } => "Suspensa pelo Windows",
        Shape { cloaked: 1.., .. } => "Escondida pelo programa",
        Shape { minimized: true, .. } => "Minimizada",
        Shape { maximized: true, .. } => "Maximizada",
        _ => "Na tela",
    }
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

/// As colunas em comum, a partir de `TASK_FACTS` ou de `WINDOW_FACTS`.
fn facts(hwnd: HWND, scene: &Scene) -> Vec<String> {
    let handle = hwnd.0 as usize;
    let answer = scene.answers.get(&handle).cloned().unwrap_or_default();
    unsafe {
        let (style, ex) = (GetWindowLongW(hwnd, GWL_STYLE) as u32, GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        let shape = Shape { visible: IsWindowVisible(hwnd).as_bool(), minimized: IsIconic(hwnd).as_bool(), maximized: IsZoomed(hwnd).as_bool(), cloaked: cloaked(hwnd), elsewhere: answer.elsewhere };
        let mut area = RECT::default();
        let _ = GetWindowRect(hwnd, &mut area);
        if shape.minimized {
            // Minimizada ela vai para fora da tela: vale o lugar para onde volta.
            let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(hwnd, &mut placement).is_ok() {
                area = placement.rcNormalPosition;
            }
        }
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let monitor = MonitorFromRect(&area, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let screen = if !monitor.is_invalid() && GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() { text(&info.szDevice).trim_start_matches("\\\\.\\DISPLAY").to_string() } else { String::new() };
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

        let mut notes = Vec::new();
        for (is, note) in [
            (scene.ours.contains(&handle), OURS),
            (handle == scene.foreground, "é a janela em uso"),
            (handle == scene.clipboard, CLIPBOARD_OWNER),
            (handle == scene.clipboard_open, CLIPBOARD_OPEN),
            (IsHungAppWindow(hwnd).as_bool(), "não está respondendo"),
            (shape.visible && !shape.minimized && shape.cloaked == 0 && screen.is_empty() && width > 0 && height > 0, "fora de todos os monitores"),
            (style & WS_DISABLED.0 != 0, "não aceita cliques nem teclas agora"),
            (ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_LAYERED.0 != 0, "deixa os cliques passarem"),
            (ex & WS_EX_NOACTIVATE.0 != 0, "nunca recebe o teclado ao ser clicada"),
            (ex & WS_EX_TOOLWINDOW.0 != 0, "janela de ferramentas, fora da barra de tarefas"),
            (!IsWindowUnicode(hwnd).as_bool(), "de um programa antigo, sem Unicode"),
        ] {
            if is {
                notes.push(note);
            }
        }
        vec![
            situation(shape).to_string(),
            if width > 0 || height > 0 { format!("{width} × {height}") } else { String::new() },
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
        ]
    }
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

// --- As páginas ---------------------------------------------------------------------------------------

/// As janelas que representam um aplicativo aberto, como na barra de tarefas, também as que
/// estão em outra área de trabalho.
pub fn tasks(m: &Metrics) -> Data {
    let mut rows = Vec::new();
    let all = top_windows();
    let scene = Scene::now(&all);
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
        rows.push(Row { key: format!("{}", hwnd.0 as usize), cells, icon: path_of(m, pid), group: 0 });
    }
    rows.sort_by_cached_key(|row| row.cells[0].to_lowercase());
    Data { groups: Vec::new(), rows, ..Default::default() }
}

/// Todas as janelas de primeiro nível; as ocultas ficam atrás do filtro "Com as ocultas".
pub fn windows(m: &Metrics) -> Data {
    let mut rows = Vec::new();
    let mut all = top_windows();
    // Quem copiou por último costuma ser uma janela que nem entra na lista do Windows.
    for hwnd in unsafe { [GetClipboardOwner(), GetOpenClipboardWindow()] }.into_iter().flatten() {
        if !hwnd.is_invalid() && !all.contains(&hwnd) && unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            all.push(hwnd);
        }
    }
    let scene = Scene::now(&all);
    for hwnd in all {
        let pid = pid_of(hwnd);
        let mut cells = vec![name_of(m, pid), pid.to_string(), window_title(hwnd), class_of(hwnd), handle_text(hwnd.0 as usize)];
        cells.extend(facts(hwnd, &scene));
        rows.push(Row { key: format!("{}", hwnd.0 as usize), cells, icon: path_of(m, pid), group: 0 });
    }
    rows.sort_by_cached_key(|row| (row.cells[0].to_lowercase(), row.cells[2].to_lowercase()));
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Para os filtros ------------------------------------------------------------------------------------

fn fact(row: &Row, first: usize, which: usize) -> &str {
    row.cells.get(first + which).map_or("", String::as_str)
}

/// Só aparece a pedido: oculta, e sem nada que a faça interessar.
pub fn hidden(row: &Row) -> bool {
    let notes = fact(row, WINDOW_FACTS, NOTES);
    fact(row, WINDOW_FACTS, SITUATION) == HIDDEN && ![OURS, CLIPBOARD_OWNER, CLIPBOARD_OPEN].iter().any(|note| notes.contains(note))
}

pub fn topmost(row: &Row) -> bool {
    !fact(row, WINDOW_FACTS, TOPMOST).is_empty()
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
        assert_eq!([0, 1, 0x11, 9].map(capture), ["", "Sai em preto", "Não aparece", "Protegida"]);
        assert_eq!((handle_text(0x50A2C), handle_text(0xFFFF_FFFF)), ("0x00050A2C".into(), "0xFFFFFFFF".into()));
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
            for row in &data.rows {
                assert_eq!(row.cells.len(), titles.len());
                println!("{}", row.cells.iter().zip(&titles).filter(|(cell, _)| !cell.is_empty()).map(|(cell, title)| format!("{title}={cell}")).collect::<Vec<_>>().join(" | "));
            }
        }
    }
}
