//! As janelas abertas: a página Tarefas (as da barra de tarefas) e a página Janelas (todas). As
//! duas contam as mesmas coisas de cada uma.
//!
//! O que depende de outro programa responder é perguntado noutra linha de execução: um
//! programa travado não pode travar este.

mod deep;
pub mod focus;
pub mod locate;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::aw;
use crate::pages::*;
use crate::sys::{Sys, windows};
use crate::text::*;
use crate::win::*;

/// Os assuntos da página Janelas, na ordem em que aparecem.
pub const SUBJECTS: [&str; 4] = ["À mostra", "Em outra área de trabalho", "Ocultas", "Só recebem mensagens"];

/// A coluna "Área de trabalho à parte" da página Janelas.
const APART: usize = 24;

/// O assunto de uma linha.
pub fn subject(row: &Row) -> &'static str {
    let apart = row.cells.get(APART).is_some_and(|cell| !cell.text.is_empty());
    SUBJECTS[if messages_only(row.window) { 3 } else if unsafe { IsWindowVisible(row.window) } == 0 { 2 } else { usize::from(apart) }]
}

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
pub fn tasks(sys: &Sys) -> Vec<Row> {
    let mine = unsafe { GetCurrentProcessId() };
    let is_task = |&window: &H| unsafe { IsWindowVisible(window) != 0 && GetWindow(window, 4) == 0 && GetWindowLongA(window, -20) & 0x80 == 0 && pid_of(window) != mine };
    let scene = Scene::now(windows_open(), Vec::new());
    let shown: Vec<H> = scene.all.iter().copied().filter(is_task).collect();
    shown.into_iter().map(|window| (window, title(window))).filter(|(_, title)| !title.is_empty() && title != "Program Manager").map(|(window, name)| {
        let pid = pid_of(window);
        let (cpu, memory) = sys.process(pid).map_or((None, None), |p| (p.cpu, Some(p.memory_k)));
        window_row(sys, window, pid, |image| {
            let mut cells = vec![t(name), t(tr(if hung(window) { "Não respondendo" } else { "Executando" })), t(image), id(pid), t(class_of(window)), t(window_state(window))];
            cells.extend(facts(sys, window, pid, &scene));
            cells.extend([maybe(cpu, |v| Cell { text: if v == 0 { String::new() } else { tenths(v as u64) }, number: Some(v as i64) }), maybe(memory, n)]);
            cells
        })
    }).collect()
}

fn window_row(sys: &Sys, window: H, pid: u32, cells: impl FnOnce(String) -> Vec<Cell>) -> Row {
    let process = sys.process(pid);
    Row { key: format!("{window:X}"), cells: cells(sys.process_name(pid)), path: process.map_or(String::new(), |p| p.info.path.clone()), pid, window, ..Row::default() }
}

unsafe extern "system" fn count(_: H, total: isize) -> i32 {
    unsafe { *(total as *mut u32) += 1 };
    1
}

unsafe extern "system" fn monitor_of(monitor: H, _: H, _: *mut Rect, found: isize) -> i32 {
    unsafe { (*(found as *mut Vec<H>)).push(monitor) };
    1
}

/// A janela onde moram as que existem só para trocar mensagens, nunca na tela; do 2000 em
/// diante.
fn message_windows() -> Vec<H> {
    let (mut list, mut last) = (Vec::new(), 0);
    if windows().nt && windows().major >= 5 {
        while list.len() < 4096 {
            last = unsafe { FindWindowExA(-3, last, 0, 0) };
            if last == 0 {
                break;
            }
            list.push(last);
        }
    }
    list
}

fn messages_only(window: H) -> bool {
    // GetAncestor (o pai de verdade): nas outras, a área de trabalho.
    static HOME: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    use core::sync::atomic::Ordering;
    if !windows().nt || windows().major < 5 {
        return false;
    }
    let mut home = HOME.load(Ordering::Relaxed);
    if home == 0 {
        // Todas têm o mesmo pai: basta uma para saber qual é.
        let one = unsafe { FindWindowExA(-3, 0, 0, 0) };
        home = if one == 0 { 1 } else { unsafe { GetAncestor(one, 1) }.max(1) };
        HOME.store(home, Ordering::Relaxed);
    }
    home > 1 && home != unsafe { GetDesktopWindow() } && unsafe { GetAncestor(window, 1) } == home
}

/// Ocupa o monitor inteiro, sem moldura nem barra de título?
fn full_screen(window: H) -> bool {
    let (mut area, mut about) = (Rect::default(), [40u32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    unsafe {
        if GetWindowLongA(window, -16) as u32 & 0xC0_0000 == 0xC0_0000 || GetWindowRect(window, &mut area) == 0 {
            return false;
        }
        let screen = if GetMonitorInfoA(MonitorFromWindow(window, 0), about.as_mut_ptr()) != 0 {
            Rect::new(about[1] as i32, about[2] as i32, about[3] as i32, about[4] as i32)
        } else {
            Rect::new(0, 0, GetSystemMetrics(0), GetSystemMetrics(1))
        };
        // A própria área de trabalho também ocupa tudo.
        covers(&area, &screen) && !matches!(class_of(window).as_str(), "Progman" | "WorkerW" | "#32769")
    }
}

pub fn covers(area: &Rect, screen: &Rect) -> bool {
    screen.width() > 0 && area.left <= screen.left && area.top <= screen.top && area.right >= screen.right && area.bottom >= screen.bottom
}

pub fn class_of(window: H) -> String {
    read(260, |to, n| {
        aw!(GetClassNameA / GetClassNameW(window, to, n as i32));
    })
}

/// O lugar e o tamanho; de uma minimizada, os de quando ela voltar: até lá ela mora fora da tela.
pub fn area_of(window: H) -> Rect {
    let mut area = Rect::default();
    unsafe {
        GetWindowRect(window, &mut area);
        // `WINDOWPLACEMENT`: o lugar normal são os quatro últimos números.
        let mut place = [44u32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        if IsIconic(window) != 0 && GetWindowPlacement(window, place.as_mut_ptr()) != 0 {
            area = Rect::new(place[7] as i32, place[8] as i32, place[9] as i32, place[10] as i32);
        }
    }
    area
}

/// Os bits do estilo de uma janela, nas palavras de quem a vê.
pub fn style_of(style: u32, extended: u32) -> String {
    let caption = style & 0xC0_0000 == 0xC0_0000;
    [
        (caption, "barra de título"),
        (style & 0x4_0000 != 0, "borda que se arrasta"),
        (style & 0x80_0000 != 0 && !caption, "borda fina"),
        (style & 0x8_0000 != 0, "menu de sistema"),
        (style & 0x4000_0000 == 0 && style & 0x2_0000 != 0, "botão de minimizar"),
        (style & 0x4000_0000 == 0 && style & 0x1_0000 != 0, "botão de maximizar"),
        (style & 0x20_0000 != 0, "rolagem vertical"),
        (style & 0x10_0000 != 0, "rolagem horizontal"),
        (style & 0x8000_0000 != 0, "solta (popup)"),
        (style & 0x4000_0000 != 0, "filha"),
        (extended & 0x10 != 0, "aceita arquivos arrastados"),
        (extended & 0x4_0000 != 0, "sempre na barra de tarefas"),
        (extended & 0x40_0000 != 0, "da direita para a esquerda"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, text)| tr(text))
    .collect::<Vec<_>>()
    .join(", ")
}

/// O que se sabe de uma janela agora: visível ou não, o tamanho em que está e o que ela tem
/// de diferente das outras.
pub fn window_state(window: H) -> String {
    let style = unsafe { GetWindowLongA(window, -20) };
    let first = unsafe { if messages_only(window) { "só de mensagens" } else if IsWindowVisible(window) == 0 { "oculta" } else if IsIconic(window) != 0 { "minimizada" } else if full_screen(window) { "em tela cheia" } else if IsZoomed(window) != 0 { "maximizada" } else { "visível" } };
    let marks = [(style & 8 != 0, "sempre à frente"), (style & 0x80 != 0, "de ferramentas"), (style & 0x8_0000 != 0, "transparente"), (style & 0x20 != 0, "deixa passar os cliques")];
    let mut found: Vec<String> = hung(window).then_some("Não respondendo").into_iter().chain([first]).chain(marks.into_iter().filter(|(on, _)| *on).map(|(_, text)| text)).map(tr).collect();
    let (mut color, mut opacity, mut used) = (0, 0u8, 0);
    if unsafe { GetLayeredWindowAttributes(window, &mut color, &mut opacity, &mut used) } != 0 && used & 2 != 0 {
        found.push(fill("opacidade de {0}%", &[&(opacity as u32 * 100 / 255).to_string()]));
    }
    found.join(", ")
}

/// O que está valendo para todas as janelas neste instante.
struct Scene {
    /// Na ordem em que o Windows as conta: de cima para baixo.
    all: Vec<H>,
    /// As que estão à vista, na mesma ordem.
    order: Vec<H>,
    /// As de outra área de trabalho do NT, e o nome dela.
    apart: Vec<(H, String)>,
    monitors: Vec<H>,
    front: H,
    copied: H,
    uses: Vec<focus::Use>,
}

impl Scene {
    fn now(all: Vec<H>, apart: Vec<(H, String)>) -> Self {
        let mut monitors: Vec<H> = Vec::new();
        unsafe { EnumDisplayMonitors(0, 0, monitor_of, &mut monitors as *mut _ as isize) };
        let order = all.iter().copied().filter(|&window| unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 }).collect();
        let (front, copied) = unsafe { (GetForegroundWindow(), GetClipboardOwner()) };
        deep::ask(&all);
        Self { all, order, apart, monitors, front, copied, uses: focus::uses() }
    }
}

fn size_text(area: &Rect) -> String {
    if area.width() > 0 || area.height() > 0 { format!("{} × {}", area.width(), area.height()) } else { String::new() }
}

/// O nome de um idioma, como o Windows o escreve.
fn language(code: u32) -> String {
    let mut name = [0u8; 100];
    if code == 0 || unsafe { GetLocaleInfoA(code, 2, name.as_mut_ptr(), 100) } == 0 { String::new() } else { from_page(&name) }
}

/// Do tamanho em diante, as colunas que as duas páginas têm em comum.
fn facts(sys: &Sys, window: H, pid: u32, scene: &Scene) -> Vec<Cell> {
    let (area, mut children, mut inside) = (area_of(window), 0u32, Rect::default());
    let thread = unsafe { GetWindowThreadProcessId(window, core::ptr::null_mut()) };
    let owner = unsafe {
        EnumChildWindows(window, count, &mut children as *mut _ as isize);
        GetClientRect(window, &mut inside);
        GetWindow(window, 4)
    };
    let owner = if owner == 0 { String::new() } else { Some(title(owner)).filter(|name| !name.is_empty()).unwrap_or_else(|| format!("{owner:08X}")) };
    // Com um monitor só (e no 95 e no NT 4, que não sabem de outros), não há o que dizer.
    let on = unsafe { MonitorFromWindow(window, 0) };
    let monitor = scene.monitors.iter().position(|m| *m == on).filter(|_| scene.monitors.len() > 1);
    let unicode = if windows().nt { if unsafe { IsWindowUnicode(window) } != 0 { "Unicode" } else { "ANSI" } } else { "" };
    let (style, extended) = unsafe { (GetWindowLongA(window, -16) as u32, GetWindowLongA(window, -20) as u32) };
    let (visible, small) = unsafe { (IsWindowVisible(window) != 0, IsIconic(window) != 0) };
    let apart = scene.apart.iter().find(|(other, _)| *other == window).map_or("", |(_, name)| name.as_str());
    // `GUITHREADINFO`: o que a thread dela está fazendo, do 98 e do NT 4 (SP3) em diante.
    let mut gui = [48u32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let known = unsafe { GetGUIThreadInfo(thread, gui.as_mut_ptr()) } != 0;
    let within = |other: u32| known && other != 0 && (other as H == window || unsafe { IsChild(window, other as H) } != 0);
    let (flags, active, focused, menu, moved) = (gui[1], gui[2], gui[3], gui[5], gui[6]);
    let notes = [
        (window == scene.front, "é a janela em uso"),
        (window == scene.copied, "foi dela a última cópia para a área de transferência"),
        (flags & 0x14 != 0 && (within(menu) || within(active)), "está com um menu aberto"),
        (flags & 2 != 0 && within(moved), "está sendo movida ou mudando de tamanho"),
        (visible && !small && apart.is_empty() && area.width() > 0 && area.height() > 0 && locate::lost(&area), "fora de todos os monitores"),
        (style & 0x800_0000 != 0, "não aceita cliques nem teclas agora"),
        (unsafe { GetWindowRgnBox(window, &mut Rect::default()) } == 3, "tem contorno próprio, que não é um retângulo"),
    ];
    let notes = notes.into_iter().filter(|(is, _)| *is).map(|(_, text)| tr(text)).collect::<Vec<_>>().join(" · ");
    let answer = deep::of(window);
    let guests = answer.guests.iter().map(|pid| format!("{} ({})", sys.process_name(*pid), id(*pid).text)).collect::<Vec<_>>().join(", ");
    let used = scene.uses.iter().find(|used| used.window == window);
    let info = sys.process(pid).map(|p| p.info.clone()).unwrap_or_default();
    vec![
        valued(format!("{} × {} ({}, {})", area.width(), area.height(), area.left, area.top), area.width() as i64 * area.height() as i64),
        valued(format!("{window:08X}"), window),
        n(children),
        id(thread),
        t(owner),
        monitor.map_or_else(Cell::default, |at| n(at + 1)),
        t(unicode),
        t(style_of(style, extended)),
        t(notes),
        t(guests),
        scene.order.iter().position(|other| *other == window).map_or_else(Cell::default, |at| n(at + 1)),
        t(if small { String::new() } else { size_text(&inside) }),
        answer.response(),
        t(used.map_or(String::new(), focus::Use::last_text)),
        used.map_or_else(Cell::default, |used| valued(duration(used.seconds()), used.seconds())),
        used.map_or_else(Cell::default, |used| n(used.times)),
        t(if within(focused) { class_of(focused as H) } else { String::new() }),
        t(language(unsafe { GetKeyboardLayout(thread) } as u32 & 0xFFFF)),
        t(&answer.module),
        t(apart),
        t(&answer.hotkey),
        t(&info.company),
        t(&info.description),
        t(&info.user),
        t(&info.path),
        t(&info.command),
        Cell::default(), // a assinatura e o signatário: quem os põe é a janela
        Cell::default(),
    ]
}

/// Todas as janelas de primeiro nível, as que só recebem mensagens e as das áreas de trabalho
/// que não são a que se vê.
pub fn rows(sys: &Sys) -> Vec<Row> {
    let mut all = windows_open();
    let apart = deep::apart();
    all.extend(apart.iter().map(|(window, _)| *window));
    let messages = message_windows();
    let scene = Scene::now(all, apart);
    scene
        .all
        .iter()
        .chain(&messages)
        .map(|&window| {
            let pid = pid_of(window);
            window_row(sys, window, pid, |image| {
                let mut cells = vec![t(title(window)), t(class_of(window)), t(window_state(window)), t(image), id(pid)];
                cells.extend(facts(sys, window, pid, &scene));
                cells
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colunas_das_duas_paginas() {
        let names = |page: usize| PAGES[page].columns.iter().map(|column| column.name).collect::<Vec<_>>();
        let (tasks, all) = (names(TASKS), names(WINDOWS));
        // Do tamanho ao signatário, as mesmas, na mesma ordem.
        assert_eq!(tasks[6..34], all[5..33]);
        assert_eq!(all[APART], "Área de trabalho à parte");
        assert_eq!((tasks[4], tasks[5], all[1], all[2]), ("Nome de classe", "Situação", "Nome de classe", "Estado"));
        let sys = Sys::default();
        let scene = Scene::now(windows_open(), Vec::new());
        assert_eq!(facts(&sys, unsafe { GetDesktopWindow() }, 0, &scene).len(), 28);
        for row in rows(&sys) {
            assert_eq!(row.cells.len(), all.len());
        }
    }
}
