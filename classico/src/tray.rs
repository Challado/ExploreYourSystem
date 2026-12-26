//! Os ícones da bandeja, como `trayicons` manda, e o popup que aparece sobre eles.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::{APP, App, WM_TRAY, with};
use crate::draw::{self, Frame, Picture};
use crate::limits::Unit;
use crate::past::{History, UNKNOWN};
use crate::sys::permille;
use crate::text::*;
use crate::win::*;
use crate::trayicons::{self, HEAT, OUTSIDE, Slot};
use crate::{aw, outside, sensors};

/// O que acontece ao parar o mouse num ícone, em todos eles: a chave gravada e o nome.
pub const HINTS: [(&str, &str); 2] = [("tray.hint", "Mostrar a dica ao parar o mouse nos ícones"), ("popup.on", "Mostrar o popup ao passar o mouse pelos ícones")];

pub fn hint(app: &App, which: usize) -> bool {
    app.config.on(HINTS[which].0, true)
}

/// O céu das fontes de clima consultadas: "Campinas: Nublado".
pub fn sky_text() -> Option<String> {
    let shown: Vec<String> = outside::sources().iter().filter_map(|source| Some(format!("{}: {}", source.name, tr(outside::sky(&source.id)?.0)))).collect();
    (!shown.is_empty()).then(|| shown.join(" · "))
}

/// Uma medida em até quatro letras.
fn digits(unit: Unit, value: i64) -> String {
    if let Unit::Outside(kind) = unit {
        return kind.digits(value);
    }
    let value = unit.tenths(value) / 10;
    match value {
        1000..10_000 => format!("{}.{}k", value / 1000, value % 1000 / 100),
        10_000..1_000_000 => format!("{}k", value / 1000),
        1_000_000.. => format!("{}M", value / 1_000_000),
        _ => value.to_string(),
    }
}

/// O ícone de sensores do computador ou o de uma fonte externa: ver `measure`.
fn measure_sensors(app: &App, slot: &Slot) -> ([Option<u32>; 2], [Vec<u32>; 2], String, String) {
    let (mut values, mut histories, mut label) = ([None; 2], [Vec::new(), Vec::new()], String::new());
    // De quem é o ícone: com vários na bandeja, só os números não diriam.
    let mut tip = Vec::new();
    if slot.icon == OUTSIDE {
        let name = slot.label();
        tip.push(outside::sky(&slot.id).map_or(name.clone(), |(sky, ..)| format!("{name}: {}", tr(sky))));
    }
    for (i, key) in slot.sensors(&app.config, app.sensors.all()).iter().enumerate() {
        let Some((reading, _)) = key.as_ref().and_then(|key| app.sensors.find(key)) else { continue };
        tip.push(format!("{}: {}", if slot.icon == OUTSIDE { reading.label.clone() } else { reading.short() }, reading.now()));
        if !reading.measurable() {
            continue;
        }
        if label.is_empty() {
            label = digits(reading.unit, reading.value);
        }
        let Some((_, history)) = app.sensors.past(&reading.key) else { continue };
        let trace = history.trace(60);
        let (floor, top) = crate::charts::scale(reading.unit, trace.min(), trace.max());
        let part = |v: u32| permille(v.saturating_sub(floor) as u64, (top - floor).max(1) as u64).min(1000);
        values[i] = Some(part(sensors::drawn(reading.unit, reading.value)));
        histories[i] = trace.values.iter().rev().take(32).rev().map(|v| if *v == UNKNOWN { 0 } else { part(*v) }).collect();
    }
    if label.is_empty() {
        label = "-".to_string();
    }
    // A dica dos Windows antigos tem 63 letras: fica o que couber inteiro.
    let mut text = String::new();
    for part in tip {
        let more = if text.is_empty() { part } else { format!("   {part}") };
        if text.chars().count() + more.chars().count() > 63 {
            break;
        }
        text += &more;
    }
    (values, histories, text, label)
}

/// As duas medidas de um ícone, a dica e o que o estilo de números escreve.
fn measure(app: &App, slot: &Slot) -> ([Option<u32>; 2], [Vec<u32>; 2], String, String) {
    let (sys, which) = (&app.sys, slot.icon);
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
        HEAT | OUTSIDE => measure_sensors(app, slot),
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
    for (at, value) in [(0, size as u32), (4, window as u32), (8, id), (12, 7), (16, WM_TRAY), (20, icon as u32)] {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    z(tip).copy_to(&mut data[24..size]);
    aw!(Shell_NotifyIconA / Shell_NotifyIconW(what, data.as_ptr())) != 0
}

/// Põe na bandeja os ícones de agora, e tira os que não são mais para estar lá.
pub fn update() {
    let Some((window, slots, gone)) = with(|app| {
        let slots = trayicons::wanted(&app.config);
        let numbers: Vec<u32> = slots.iter().map(Slot::number).collect();
        let gone: Vec<u32> = app.icons.iter().copied().filter(|number| !numbers.contains(number)).collect();
        app.icons.retain(|number| numbers.contains(number));
        (app.owner, slots, gone)
    }) else {
        return;
    };
    for number in gone {
        notify(2, window, number, 0, "");
    }
    for slot in slots {
        let number = slot.number();
        let Some((icon, tip, on_tray)) = with(|app| {
            let (values, histories, tip, label) = measure(app, &slot);
            let colors = [slot.color(&app.config, 0), slot.color(&app.config, 1)];
            let font = |size: i32| unsafe { CreateFontA(-size, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0, b"Tahoma\0".as_ptr()) };
            let picture = Picture { style: slot.style(&app.config), colors, values, histories, label, sky: trayicons::sky(&slot), back: 0x101820, font: &font };
            // O popup já diz tudo: a dica por cima dele só atrapalharia.
            let tip = if hint(app, 0) && !hint(app, 1) { tip } else { String::new() };
            (draw::icon(&picture), tip, app.icons.contains(&number))
        }) else {
            return;
        };
        if icon == 0 {
            continue;
        }
        // Se o Explorer reabriu, o ícone que estava lá não existe mais.
        let ok = on_tray && notify(1, window, number, icon, &tip) || notify(0, window, number, icon, &tip);
        unsafe { DestroyIcon(icon) };
        with(|app| {
            app.icons.retain(|known| *known != number);
            if ok {
                app.icons.push(number);
            }
        });
    }
}

pub fn remove() {
    let Some((window, numbers)) = with(|app| (app.owner, core::mem::take(&mut app.icons))) else { return };
    for number in numbers {
        notify(2, window, number, 0, "");
    }
}

/// O ícone que tem este número para o Windows.
pub fn slot_of(number: usize) -> Slot {
    with(|app| trayicons::wanted(&app.config)).unwrap_or_default().into_iter().find(|slot| slot.number() as usize == number).unwrap_or_else(|| Slot::one(0))
}

// --- O popup -------------------------------------------------------------------------------------

/// Cada linha: a chave, o nome e se ela já vem ligada.
pub const LINES: [(&str, &str, bool); 14] = [
    ("popup.cpu", "Utilização de CPU", true),
    ("popup.top", "Processos que mais usam CPU", true),
    ("popup.ram", "Memória RAM ocupada", true),
    ("popup.swap", "Utilização de SWAP", true),
    ("popup.disk", "Disco", true),
    ("popup.net", "Uso de rede", true),
    ("popup.address", "Endereço da rede", true),
    ("popup.battery", "Bateria", true),
    ("popup.uptime", "Sistema ligado há", true),
    ("popup.chart", "Gráfico do uso", true),
    ("popup.idle", "Sistema ocioso", true),
    ("popup.topmem", "Processos que mais usam memória", false),
    ("popup.topdisk", "Processos que mais leem e gravam", false),
    (trayicons::POPUP, "Clima e sensores externos", true),
];

/// Os sensores que a pessoa escolheu para o popup, pelas chaves deles, com um tab no meio.
pub const SENSORS: &str = "popup.sensors";
/// Mais do que isto não cabe em 640x480.
pub const MOST: usize = 8;

pub fn chosen(config: &crate::config::Config) -> Vec<String> {
    config.get(SENSORS).unwrap_or("").split('\t').filter(|key| !key.is_empty()).map(String::from).collect()
}

/// Põe ou tira um sensor do popup e grava; `false` = já são muitos.
pub fn choose(key: &str) -> bool {
    let mut list = with(|app| chosen(&app.config)).unwrap_or_default();
    match list.iter().position(|own| own == key) {
        Some(at) => drop(list.remove(at)),
        None if list.len() >= MOST => return false,
        None => list.push(key.to_string()),
    }
    crate::app::save(SENSORS, list.join("\t"));
    true
}

pub fn shows(app: &App, line: usize) -> bool {
    app.config.on(LINES[line].0, LINES[line].2)
}

/// Os três primeiros de uma medida, com ela por extenso; quem está em zero não entra.
fn first(sys: &crate::sys::Sys, measure: impl Fn(&crate::sys::Process) -> u64, text: impl Fn(u64) -> String) -> Vec<Line> {
    let mut top: Vec<_> = sys.processes.iter().filter(|p| p.pid != 0).map(|p| (measure(p), p)).filter(|(value, _)| *value > 0).collect();
    top.sort_by_key(|(value, _)| core::cmp::Reverse(*value));
    top.iter().take(3).map(|(value, p)| Line { label: format!("   {}", p.name), value: text(*value), bar: None }).collect()
}

struct Line {
    label: String,
    value: String,
    bar: Option<u32>,
}

/// As linhas que cabem agora: a escolhida que não tem leitura fica de fora.
fn lines(app: &App) -> Vec<Line> {
    let (sys, mut out) = (&app.sys, Vec::new());
    let on = |i: usize| shows(app, i);
    let line = |label: &str, value: String, bar: Option<u32>| Line { label: format!("{}:", tr(label)), value, bar };
    if on(0) {
        out.push(line(LINES[0].1, sys.cpu.map_or(tr("indisponível"), percent), sys.cpu));
    }
    if on(1) {
        out.extend(first(sys, |p| p.cpu.unwrap_or(0) as u64, |value| percent(value as u32)));
    }
    if on(2) {
        let used = permille(sys.ram_used_k as u64, sys.ram_total_k as u64);
        out.push(line(LINES[2].1, percent(used), Some(used)));
    }
    if on(11) {
        out.extend(first(sys, |p| (p.private_k.unwrap_or(p.memory_k) as u64) << 10, size));
    }
    if on(3) {
        let used = permille(sys.swap_used_k as u64, sys.swap_total_k as u64);
        out.push(line(LINES[3].1, percent(used), Some(used)));
    }
    if let Some((read, written)) = sys.disk.filter(|_| on(4)) {
        out.push(line(LINES[4].1, format!("{} / {}", rate(read, false), rate(written, false)), None));
    }
    if on(12) {
        out.extend(first(sys, |p| p.more.moved_rate, |value| rate(value, false)));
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
    // Com o popup aberto por quem acabou de mexer no mouse, menos de um minuto não diz nada.
    if let Some(seconds) = crate::users::idle().filter(|seconds| on(10) && *seconds >= 60) {
        out.push(line(LINES[10].1, duration(seconds), None));
    }
    let picked = chosen(&app.config);
    if on(13) {
        for source in outside::sources().iter().filter(|source| source.on && trayicons::in_popup(&app.config, &source.id)) {
            // Quem não responde diz isso ali mesmo, no lugar do céu.
            let now = outside::sky(&source.id).map(|(sky, ..)| tr(sky)).or_else(|| outside::trouble(source)).unwrap_or_default();
            out.push(Line { label: format!("{}:", source.name), value: now, bar: None });
            // Os que já têm a sua própria linha não aparecem duas vezes.
            let keys = Slot::source(&source.id).sensors(&app.config, app.sensors.all());
            for (reading, _) in keys.iter().flatten().filter(|key| !picked.contains(key)).filter_map(|key| app.sensors.find(key)) {
                out.push(Line { label: format!("   {}:", reading.label), value: reading.now(), bar: None });
            }
        }
    }
    for (reading, _) in picked.iter().filter_map(|key| app.sensors.find(key)) {
        let bar = matches!(reading.unit, crate::limits::Unit::PerMille).then(|| reading.value.clamp(0, 1000) as u32);
        out.push(Line { label: format!("{}:", reading.short()), value: reading.now(), bar });
    }
    out
}

/// A largura do popup em duas colunas.
const WIDE: i32 = 570;

/// O mouse passou sobre um ícone.
pub fn hover() {
    let mut at = Point::default();
    unsafe { GetCursorPos(&mut at) };
    let Some((popup, size)) = with(|app| {
        app.hover = Some(at);
        if !hint(app, 1) {
            return (0, Rect::default());
        }
        let count = lines(app).len() as i32;
        let chart = if shows(app, 9) { app.px(54) } else { 0 };
        let mut work = Rect::default();
        unsafe { SystemParametersInfoA(48, 0, &mut work as *mut Rect as *mut u8, 0) };
        let tall = |count: i32| count * app.px(18) + app.px(16) + chart;
        // Com muita coisa escolhida, numa tela de 640x480, só cabe em duas colunas.
        let (w, h) = if tall(count) > work.height() - app.px(24) { (app.px(WIDE), tall((count + 1) / 2)) } else { (app.px(290), tall(count)) };
        // Acima ou abaixo do ícone, conforme o lado da tela em que a barra está.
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
            let lines = lines(app);
            let columns = if all.width() >= app.px(WIDE) { 2 } else { 1 };
            let (half, width) = (lines.len().div_ceil(columns), all.width() / columns as i32);
            let mut y = app.px(8);
            for (at, line) in lines.iter().enumerate() {
                if at > 0 && at == half {
                    y = app.px(8);
                }
                let from = if at < half { 0 } else { width };
                let right = from + width - margin;
                let value_left = right - app.px(if line.bar.is_some() { 48 } else { 150 });
                frame.text(app.font, Rect::new(from + margin, y, if line.bar.is_some() { from + app.px(150) } else { value_left }, y + step), &line.label, dim, 0);
                frame.text(app.font, Rect::new(value_left, y, right, y + step), &line.value, text, 2);
                if let Some(part) = line.bar {
                    let bar = Rect::new(from + app.px(154), y + step / 2 - app.px(4), value_left - app.px(4), y + step / 2 + app.px(4));
                    frame.fill(Rect { right: bar.left + bar.width() * part as i32 / 1000, ..bar }, dim);
                    frame.frame(bar, frame_color);
                }
                y += step;
            }
            let y = app.px(8) + half as i32 * step;
            if shows(app, 9) {
                let chart = Rect::new(margin, y + app.px(4), all.right - margin, all.bottom - app.px(8));
                let color = Slot::one(0).color(&app.config, 0);
                frame.series(chart, app.sys.cpu_history.iter(), 1000, color, Some(draw::blend(back, color, 90)));
                frame.frame(chart, frame_color);
            }
            frame.frame(all, frame_color);
            frame.show();
        });
        EndPaint(window, &paint);
    }
}
