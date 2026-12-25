//! Os ícones da bandeja e o popup que aparece sobre eles.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::{APP, App, WM_TRAY, with};
use crate::draw::{self, Frame, Picture};
use crate::past::History;
use crate::sys::permille;
use crate::text::*;
use crate::win::*;
use crate::{aw, sensors};

pub struct Icon {
    /// O começo das chaves gravadas: `tray.cpu`, `tray.cpu.style`, `tray.cpu.color1`…
    pub key: &'static str,
    pub name: &'static str,
    /// O nome da caixinha nas Opções; vazio no principal, que está sempre lá.
    pub show: &'static str,
    pub colors: [u32; 2],
    pub labels: [&'static str; 2],
}

pub static ICONS: [Icon; 4] = [
    Icon { key: "tray.cpu", name: "Ícone principal (CPU)", show: "", colors: [0x40D68A, 0xFFC83D], labels: ["CPU", ""] },
    Icon { key: "tray.memory", name: "Ícone de memória", show: "Mostrar o ícone de memória", colors: [0xB48CFF, 0xFF9F40], labels: ["RAM", "SWAP"] },
    Icon { key: "tray.disk", name: "Ícone de disco", show: "Mostrar o ícone de disco", colors: [0x40D68A, 0xFF6060], labels: ["leituras", "gravações"] },
    Icon { key: "tray.network", name: "Ícone de rede", show: "Mostrar o ícone de rede", colors: [0x50B4FF, 0xFFB050], labels: ["Recebimento", "Envio"] },
];

impl Icon {
    pub fn shown(&self, app: &App) -> bool {
        self.show.is_empty() || app.config.on(self.key, false)
    }
    pub fn style(&self, app: &App) -> i32 {
        app.config.number(&format!("{}.style", self.key), 0)
    }
    pub fn color(&self, app: &App, i: usize) -> u32 {
        app.config.number(&format!("{}.color{}", self.key, i + 1), self.colors[i] as i32) as u32
    }
}

/// As duas medidas de um ícone, a dica e o que o estilo de números escreve.
fn measure(app: &App, which: usize) -> ([Option<u32>; 2], [Vec<u32>; 2], String, String) {
    let sys = &app.sys;
    let last = |history: &History, count: usize| {
        let mut values: Vec<u32> = history.iter().rev().take(count).collect();
        values.reverse();
        values
    };
    let small = |history: &History| last(history, 32);
    // Disco e rede não têm um "cheio": a escala é o maior valor do último minuto.
    let scaled = |history: &History, top: u32| small(history).into_iter().map(|v| permille(v as u64, top as u64)).collect::<Vec<_>>();
    let peak = |a: &History, b: &History| a.trace(60).max().max(b.trace(60).max()).max(10_240);
    match which {
        0 => {
            let value = sys.cpu.unwrap_or(0);
            ([Some(value), None], [small(&sys.cpu_history), Vec::new()], format!("CPU: {}", percent(value)), (value / 10).to_string())
        }
        1 => {
            let (ram, swap) = (permille(sys.ram_used_k as u64, sys.ram_total_k as u64), permille(sys.swap_used_k as u64, sys.swap_total_k as u64));
            ([Some(ram), Some(swap)], [small(&sys.ram_history), small(&sys.swap_history)], format!("RAM: {}   SWAP: {}", percent(ram), percent(swap)), (ram / 10).to_string())
        }
        _ => {
            let (now, a, b, names) = if which == 2 {
                (sys.disk, &sys.read_history, &sys.write_history, ["leituras", "gravações"])
            } else {
                (sys.net, &sys.down_history, &sys.up_history, ["Recebimento", "Envio"])
            };
            let (first, second) = now.unwrap_or_default();
            let bits = which == 3 && app.config.on("net.bits", false);
            let top = peak(a, b);
            let tip = format!("{}: {}   {}: {}", tr(names[0]), rate(first, bits), tr(names[1]), rate(second, bits));
            let mb = (first + second) >> 20;
            let label = if mb > 0 { mb.min(999).to_string() } else { format!("{}k", ((first + second) >> 10).min(99)) };
            ([Some(permille(first, top as u64)), Some(permille(second, top as u64))], [scaled(a, top), scaled(b, top)], tip, label)
        }
    }
}

/// A estrutura do ícone, na primeira versão dela: a única que o 95 conhece.
fn notify(what: u32, window: H, id: u32, icon: H, tip: &str) -> bool {
    let size = if wide() { 152 } else { 88 };
    let mut data = [0u8; 152];
    for (at, value) in [(0, size as u32), (4, window as u32), (8, id + 1), (12, 7), (16, WM_TRAY), (20, icon as u32)] {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    z(tip).copy_to(&mut data[24..size]);
    aw!(Shell_NotifyIconA / Shell_NotifyIconW(what, data.as_ptr())) != 0
}

/// Põe na bandeja os ícones de agora, e tira os que a pessoa desligou.
pub fn update() {
    for which in 0..ICONS.len() {
        let Some((window, icon, tip, on_tray)) = with(|app| {
            let window = app.owner;
            let entry = &ICONS[which];
            if !entry.shown(app) {
                return (window, 0, String::new(), app.icons[which]);
            }
            let (values, histories, tip, label) = measure(app, which);
            let colors = [entry.color(app, 0), entry.color(app, 1)];
            let font = |size: i32| unsafe { CreateFontA(-size, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0, b"Tahoma\0".as_ptr()) };
            let picture = Picture { style: entry.style(app), colors, values, histories, label, back: 0x101820, font: &font };
            (window, draw::icon(&picture), tip, app.icons[which])
        }) else {
            return;
        };
        if icon == 0 {
            if on_tray {
                notify(2, window, which as u32, 0, "");
                with(|app| app.icons[which] = false);
            }
            continue;
        }
        // O popup já diz tudo: a dica por cima dele só atrapalharia.
        let tip = if with(|app| app.config.on("popup.on", true)) == Some(true) { String::new() } else { tip };
        // Se o Explorer reabriu, o ícone que estava lá não existe mais.
        let ok = on_tray && notify(1, window, which as u32, icon, &tip) || notify(0, window, which as u32, icon, &tip);
        unsafe { DestroyIcon(icon) };
        with(|app| app.icons[which] = ok);
    }
}

pub fn remove() {
    for which in 0..ICONS.len() {
        if let Some(window) = with(|app| core::mem::take(&mut app.icons[which]).then_some(app.owner)).flatten() {
            notify(2, window, which as u32, 0, "");
        }
    }
}

// --- O popup -------------------------------------------------------------------------------------

pub const LINES: [(&str, &str); 10] = [
    ("popup.cpu", "Utilização de CPU"),
    ("popup.top", "Processos que mais usam CPU"),
    ("popup.ram", "Memória RAM ocupada"),
    ("popup.swap", "Utilização de SWAP"),
    ("popup.disk", "Disco"),
    ("popup.net", "Uso de rede"),
    ("popup.address", "Endereço da rede"),
    ("popup.battery", "Bateria"),
    ("popup.uptime", "Sistema ligado há"),
    ("popup.chart", "Gráfico do uso"),
];

struct Line {
    label: String,
    value: String,
    bar: Option<u32>,
}

/// As linhas que cabem agora: a escolhida que não tem leitura fica de fora.
fn lines(app: &App) -> Vec<Line> {
    let (sys, mut out) = (&app.sys, Vec::new());
    let on = |i: usize| app.config.on(LINES[i].0, true);
    let line = |label: &str, value: String, bar: Option<u32>| Line { label: format!("{}:", tr(label)), value, bar };
    if on(0) {
        out.push(line(LINES[0].1, sys.cpu.map_or(tr("indisponível"), percent), sys.cpu));
    }
    if on(1) {
        let mut top: Vec<_> = sys.processes.iter().filter(|p| p.pid != 0 && p.cpu.unwrap_or(0) > 0).collect();
        top.sort_by_key(|p| core::cmp::Reverse(p.cpu));
        out.extend(top.iter().take(3).map(|p| Line { label: format!("   {}", p.name), value: percent(p.cpu.unwrap_or(0)), bar: None }));
    }
    if on(2) {
        let used = permille(sys.ram_used_k as u64, sys.ram_total_k as u64);
        out.push(line(LINES[2].1, percent(used), Some(used)));
    }
    if on(3) {
        let used = permille(sys.swap_used_k as u64, sys.swap_total_k as u64);
        out.push(line(LINES[3].1, percent(used), Some(used)));
    }
    if let Some((read, written)) = sys.disk.filter(|_| on(4)) {
        out.push(line(LINES[4].1, format!("{} / {}", rate(read, false), rate(written, false)), None));
    }
    let bits = app.config.on("net.bits", false);
    if let Some((down, up)) = sys.net.filter(|_| on(5)) {
        out.push(line(LINES[5].1, format!("{} / {}", rate(down, bits), rate(up, bits)), None));
    }
    if let Some(address) = sys.adapters.iter().filter(|a| a.up).find_map(|a| a.addresses.first()).filter(|_| on(6)) {
        out.push(line(LINES[6].1, address.clone(), None));
    }
    if let Some(battery) = sensors::battery().filter(|_| on(7)) {
        out.push(line(LINES[7].1, format!("{} %", battery.percent), Some(battery.percent * 10)));
    }
    if on(8) {
        out.push(line(LINES[8].1, duration(crate::sys::uptime()), None));
    }
    out
}

/// O mouse passou sobre um ícone.
pub fn hover() {
    let mut at = Point::default();
    unsafe { GetCursorPos(&mut at) };
    let Some((popup, size)) = with(|app| {
        app.hover = Some(at);
        if !app.config.on("popup.on", true) {
            return (0, Rect::default());
        }
        let count = lines(app).len() as i32;
        let chart = if app.config.on(LINES[9].0, true) { app.px(54) } else { 0 };
        let (w, h) = (app.px(290), count * app.px(18) + app.px(16) + chart);
        // Acima ou abaixo do ícone, conforme o lado da tela em que a barra está.
        let mut work = Rect::default();
        unsafe { SystemParametersInfoA(48, 0, &mut work as *mut Rect as *mut u8, 0) };
        let left = (at.x - w / 2).min(work.right - w).max(work.left);
        let top = if at.y > (work.top + work.bottom) / 2 { (at.y - h - app.px(12)).min(work.bottom - h) } else { (at.y + app.px(20)).max(work.top) };
        (app.popup, Rect::new(left, top, left + w, top + h))
    }) else {
        return;
    };
    if popup != 0 {
        unsafe {
            // HWND_TOPMOST, sem ativar.
            SetWindowPos(popup, -1, size.left, size.top, size.width(), size.height(), 0x10 | 0x40);
            InvalidateRect(popup, core::ptr::null(), 0);
            SetTimer(popup, 1, 250, 0);
        }
    }
}

pub unsafe extern "system" fn popup_call(window: H, message: u32, w: usize, l: isize) -> isize {
    unsafe {
        match message {
            0x0F => {
                paint(window);
                return 0;
            }
            0x14 => return 1, // o quadro inteiro já vem pintado
            0x113 => {
                // Não há aviso de que o mouse saiu do ícone: ele saiu se não está
                // mais onde o último aviso o viu.
                let mut at = Point::default();
                GetCursorPos(&mut at);
                let gone = with(|app| app.hover.is_none_or(|seen| (seen.x - at.x).abs() > 4 || (seen.y - at.y).abs() > 4)).unwrap_or(false);
                if gone {
                    KillTimer(window, 1);
                    ShowWindow(window, 0);
                }
                return 0;
            }
            0x201 => {
                ShowWindow(window, 0);
                return 0;
            }
            _ => {}
        }
        aw!(DefWindowProcA / DefWindowProcW(window, message, w, l))
    }
}

fn paint(window: H) {
    unsafe {
        let mut paint: Paint = core::mem::zeroed();
        let dc = BeginPaint(window, &mut paint);
        let mut all = Rect::default();
        GetClientRect(window, &mut all);
        APP.try_with(|app| {
            let Some(app) = app else { return };
            let dark = app.config.on("popup.dark", true);
            let (back, text, dim, frame_color) = if dark { (0x1A1A1A, 0xF0F0F0, 0xA0A0A0, 0x606060) } else { (0xF6F6F6, 0x101010, 0x606060, 0x909090) };
            let frame = Frame::new(dc, all, back);
            let (margin, step) = (app.px(10), app.px(18));
            let mut y = app.px(8);
            for line in lines(app) {
                let value_left = all.right - margin - app.px(if line.bar.is_some() { 48 } else { 150 });
                frame.text(app.font, Rect::new(margin, y, if line.bar.is_some() { app.px(150) } else { value_left }, y + step), &line.label, dim, 0);
                frame.text(app.font, Rect::new(value_left, y, all.right - margin, y + step), &line.value, text, 2);
                if let Some(part) = line.bar {
                    let bar = Rect::new(app.px(154), y + step / 2 - app.px(4), value_left - app.px(4), y + step / 2 + app.px(4));
                    frame.fill(Rect { right: bar.left + bar.width() * part as i32 / 1000, ..bar }, dim);
                    frame.frame(bar, frame_color);
                }
                y += step;
            }
            if app.config.on(LINES[9].0, true) {
                let chart = Rect::new(margin, y + app.px(4), all.right - margin, all.bottom - app.px(8));
                let color = ICONS[0].color(app, 0);
                frame.series(chart, app.sys.cpu_history.iter(), 1000, color, Some(draw::blend(back, color, 90)));
                frame.frame(chart, frame_color);
            }
            frame.frame(all, frame_color);
            frame.show();
        });
        EndPaint(window, &paint);
    }
}
