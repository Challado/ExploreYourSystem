//! As caixas dos limites: "Limites do sensor", de um só, e "Limites dos
//! sensores", a árvore em que se escolhe qual.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::{forget, save, with};
use crate::aw;
use crate::cell::Global;
use crate::limits::{self, Rule, Unit};
use crate::pages::title;
use crate::sensors::limits_text;
use crate::text::*;
use crate::ui::*;
use crate::win::*;
use crate::window::device_color;

pub const CLASS: &str = "ExploreYourSystemClassicoLimite";
pub const LIST_CLASS: &str = "ExploreYourSystemClassicoLimites";

const OK: usize = 1;
const CANCEL: usize = 2;
const RESET: usize = 3;
const HIGH: usize = 11;
const LOW: usize = 13;
const TREE: usize = 20;

/// O sensor cuja caixa está aberta.
struct Target {
    window: H,
    key: String,
    unit: Unit,
    rule: Rule,
    /// As caixinhas e os campos, o de cima primeiro.
    checks: [H; 2],
    edits: [H; 2],
}

static TARGET: Global<Option<Target>> = Global::new(None);

fn target<R>(work: impl FnOnce(&mut Target) -> R) -> Option<R> {
    TARGET.try_with(|t| t.as_mut().map(work)).flatten()
}

/// A moldura de uma caixa com `width` × `height` por dentro.
pub fn frame(class: &str, name: &str, width: i32, height: i32, owner: H) -> H {
    let (edge, caption) = unsafe { (GetSystemMetrics(7) * 2, GetSystemMetrics(8) * 2 + GetSystemMetrics(4)) };
    window(class, &tr(name), 0x80C8_0000, 0x1, centered(width + edge, height + caption), owner, 0)
}

/// Abre a caixa do sensor `key`.
pub fn open(owner: H, key: &str) {
    if target(|_| ()).is_some() {
        return;
    }
    let Some((font, unit, found, own)) = with(|app| (app.font, app.unit, app.sensors.find(key).cloned(), limits::rule(&app.config, key).is_some())) else { return };
    let Some((reading, in_force)) = found.filter(|(reading, _)| reading.measurable()) else {
        return tell(owner, &tr("Este sensor não informa um número agora."));
    };
    let pick = |below: bool| in_force.iter().find(|limit| limit.below == below).map(|limit| limit.tenths);
    let rule = Rule { low: pick(true), high: pick(false) };
    let s = |v: i32| v * unit / 13;
    let (width, height) = (s(400), s(196));
    let made = frame(CLASS, "Limites do sensor", width, height, owner);
    let inside = client(made);
    let area = |x: i32, y: i32, w: i32, h: i32| Rect::new(s(x), s(y), (s(x) + s(w)).min(inside.right), s(y) + s(h));
    let label = |text: &str, at: Rect| control("STATIC", text, 0x80, at, made, 0, font);
    label(&format!("{} — {}", reading.label, reading.device), area(12, 10, 376, 16));
    label(&fill("Agora: {0}", &[&reading.now()]), area(12, 27, 376, 16));
    let (mut checks, mut edits) = ([0; 2], [0; 2]);
    for (i, (id, y, text, value)) in [(HIGH, 52, "Avisar quando chegar a", rule.high), (LOW, 78, "Avisar quando cair para", rule.low)].into_iter().enumerate() {
        checks[i] = control("BUTTON", &tr(text), 0x1_0003, area(12, y + 2, 236, 17), made, id, font);
        edits[i] = control("EDIT", &value.map(limits::number).unwrap_or_default(), 0x1_0082, area(250, y, 76, 21), made, id + 1, font);
        label(reading.unit.name(), area(332, y + 3, 56, 16));
        send(checks[i], 0xF1, value.is_some() as usize, 0);
        unsafe { EnableWindow(edits[i], value.is_some() as i32) };
    }
    let note = if own {
        "Este sensor tem limites próprios. \"Usar o padrão\" os apaga."
    } else if rule == Rule::default() {
        "Hoje este sensor não avisa."
    } else {
        "Hoje vale o padrão das Opções, aba Sensores."
    };
    label(&fill("{0} O aviso vem se durar dez segundos, e no máximo a cada meia hora.", &[&tr(note)]), area(12, 108, 376, 46));
    let reset = control("BUTTON", &tr("Usar o padrão"), 0x1_0000, area(12, 163, 150, 23), made, RESET, font);
    unsafe { EnableWindow(reset, own as i32) };
    for (id, text, x, style) in [(OK, "OK".to_string(), 220, 0x1_0001), (CANCEL, tr("Cancelar"), 306, 0x1_0000)] {
        control("BUTTON", &text, style, area(x, 163, 82, 23), made, id, font);
    }
    TARGET.set(Some(Target { window: made, key: reading.key.clone(), rule, unit: reading.unit, checks, edits }));
    begin_dialog(made, owner, checks[0]);
}

fn accept() {
    let Some((window, checks, edits, key, before, unit)) = target(|t| (t.window, t.checks, t.edits, t.key.clone(), t.rule, t.unit)) else { return };
    let mut values = [None; 2];
    for i in 0..2 {
        if send(checks[i], 0xF0, 0, 0) != 1 {
            continue;
        }
        values[i] = limits::parse_in(&title(edits[i]), unit);
        if values[i].is_none() {
            tell(window, &tr("Escreva o limite só com números, como 75 ou 62,5."));
            unsafe { SetFocus(edits[i]) };
            return;
        }
    }
    let [high, low] = values;
    if let (Some(high), Some(low)) = (high, low)
        && low >= high
    {
        return tell(window, &tr("O limite de baixo precisa ser menor que o de cima."));
    }
    // OK sem mudar nada não cria limites próprios.
    let rule = Rule { low, high };
    if rule != before {
        save(&limits::setting(&key), limits::write(rule));
        changed(&key);
    }
    close(window);
}

/// O limite de `key` mudou: as telas mostram o novo.
fn changed(key: &str) {
    with(|app| {
        app.sensors.guard.forget(key);
        app.read_sensors();
    });
    tick();
    if with(|app| app.page) == Some(crate::pages::SENSORS) {
        crate::window::refresh(true);
    }
}

fn close(window: H) {
    TARGET.set(None);
    end_dialog(window);
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    match message {
        0x111 => match w & 0xFFFF {
            OK => accept(),
            CANCEL => close(window),
            RESET => {
                if let Some(key) = target(|t| t.key.clone()) {
                    forget(&limits::setting(&key));
                    changed(&key);
                }
                close(window);
            }
            id @ (HIGH | LOW) if w >> 16 == 0 => {
                let i = (id - HIGH) / 2;
                if let Some((check, edit)) = target(|t| (t.checks[i], t.edits[i])) {
                    unsafe { EnableWindow(edit, (send(check, 0xF0, 0, 0) == 1) as i32) };
                }
            }
            _ => {}
        },
        0x10 => close(window),
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

// --- A árvore ------------------------------------------------------------------------------------------

struct List {
    window: H,
    /// Escolhe o que vai ao popup, em vez dos limites.
    popup: bool,
    tree: H,
    /// O sensor, o item dele e o texto que está lá.
    items: Vec<(String, H, String)>,
}

static LIST: Global<Option<List>> = Global::new(None);

fn list<R>(work: impl FnOnce(&mut List) -> R) -> Option<R> {
    LIST.try_with(|l| l.as_mut().map(work)).flatten()
}

pub fn choosing() -> bool {
    list(|_| ()).is_some()
}

/// De quem é um sensor: o ramo, e o grupo nele. O grupo separa dois discos do mesmo modelo.
struct Device {
    root: &'static str,
    group: String,
    name: String,
}

/// Cada sensor de agora: o aparelho, a chave e o que mostrar dele.
fn entries() -> Vec<(Device, String, String)> {
    let popup = list(|l| l.popup).unwrap_or(false);
    with(|app| {
        let describe = |unit: Unit, limits: &[limits::Limit]| if limits.is_empty() { String::new() } else { format!(" · {}", limits_text(unit, limits)) };
        let chosen = popup.then(|| crate::tray::chosen(&app.config));
        app.sensors
            .all()
            .iter()
            .filter(|(r, _)| r.measurable())
            .map(|(r, limits)| {
                // Uma caixinha escrita: a dos ramos de verdade só existe do IE 3 em diante.
                let mark = chosen.as_ref().map_or("", |list| if list.contains(&r.key) { "[x] " } else { "[  ] " });
                let limits = if popup { String::new() } else { describe(r.unit, limits) };
                (Device { root: r.root, group: r.group.clone(), name: r.device.clone() }, r.key.clone(), format!("{mark}{} ({}){limits}", r.label, r.now()))
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Todos os sensores e o limite de cada um: daqui se define qualquer um.
pub fn choose(owner: H) {
    show(owner, false);
}

/// A mesma árvore, para escolher os sensores que o popup mostra.
pub fn pick(owner: H) {
    show(owner, true);
}

fn show(owner: H, popup: bool) {
    if let Some(window) = list(|l| l.window) {
        unsafe { SetForegroundWindow(window) };
        return;
    }
    let Some((font, unit)) = with(|app| (app.font, app.unit)) else { return };
    let s = |v: i32| v * unit / 13;
    let made = frame(LIST_CLASS, if popup { "Sensores no popup" } else { "Limites dos sensores" }, s(420), s(340), owner);
    let inside = client(made);
    let (margin, button) = (s(8), s(23));
    // Ramos, linhas e botões de abrir, e a escolha sempre à vista.
    let tree = control("SysTreeView32", "", 0x1_0027, Rect::new(margin, margin, inside.right - margin, inside.bottom - margin * 2 - button), made, TREE, font);
    LIST.set(Some(List { window: made, popup, tree, items: Vec::new() }));
    // Lê na hora, com os discos: a página de Sensores pode nunca ter sido aberta.
    with(|app| app.read_sensors());
    fill_tree(tree);
    let y = inside.bottom - margin - button;
    let right = inside.right - margin;
    for (id, text, left, width, style) in [(OK, if popup { "Pôr ou tirar" } else { "Definir limite…" }, s(82 + 8 + 130), s(130), 0x1_0001), (CANCEL, "Fechar", s(82), s(82), 0x1_0000)] {
        control("BUTTON", &tr(text), style, Rect::new(right - left, y, right - left + width, y + button), made, id, font);
    }
    begin_dialog(made, owner, tree);
}

/// O que é um ramo da árvore: a categoria, em negrito; o aparelho, também em azul; ou o sensor.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Sensor,
    Category,
    Device,
}

pub fn insert(tree: H, parent: H, text: &str, kind: Kind) -> H {
    let text = z(text);
    // TVINSERTSTRUCT: em que ramo, no fim dele, e o item com texto, estado e o que ele é.
    let state = if kind == Kind::Sensor { 0 } else { 0x30 };
    let item = [parent, 0xFFFF_0002, 1 | 4 | 8, 0, state, 0x30, text.at(), 0, 0, 0, 0, kind as usize];
    send_text(tree, 0x1100, 0x1132, 0, item.as_ptr() as isize) as H
}

fn fill_tree(tree: H) {
    let (mut root, mut device, mut trunk, mut branch, mut items) = ("", String::new(), 0, 0, Vec::new());
    send(tree, 0x000B, 0, 0);
    send(tree, 0x1101, 0, 0xFFFF_0000u32 as isize);
    let mut branches = Vec::new();
    for (of, key, text) in entries() {
        // Os mesmos ramos da página de Sensores: os discos juntos, as placas de rede também.
        if of.root != root {
            trunk = insert(tree, 0xFFFF_0000, &crate::sensors::root_name(of.root), Kind::Category);
            branches.push(trunk);
            (root, branch, device) = (of.root, trunk, of.root.to_string());
        }
        if of.group != device {
            branch = insert(tree, trunk, &of.name, Kind::Device);
            branches.push(branch);
            device = of.group;
        }
        let item = insert(tree, branch, &text, Kind::Sensor);
        items.push((key, item, text));
    }
    // Só agora: um ramo ainda vazio não abre.
    for branch in &branches {
        send(tree, 0x1102, 2, *branch as isize);
    }
    if let Some(first) = branches.first() {
        send(tree, 0x1114, 0, *first as isize);
    }
    if let Some((_, item, _)) = items.first() {
        send(tree, 0x110B, 9, *item as isize);
    }
    send(tree, 0x000B, 1, 0);
    unsafe { InvalidateRect(tree, core::ptr::null(), 1) };
    list(|l| l.items = items);
}

/// Um tique com a caixa aberta: os valores e os limites de agora.
pub fn tick() {
    let Some((tree, items)) = list(|l| (l.tree, l.items.clone())) else { return };
    let now = entries();
    if now.len() != items.len() || now.iter().zip(&items).any(|(a, b)| a.1 != b.0) {
        // Um sensor apareceu ou sumiu.
        return fill_tree(tree);
    }
    for (at, ((_, _, text), (_, item, shown))) in now.into_iter().zip(items).enumerate() {
        if text != shown {
            let new = z(&text);
            let change = [1, item, 0, 0, new.at(), 0, 0, 0, 0, 0];
            send_text(tree, 0x110D, 0x113F, 0, change.as_ptr() as isize);
            list(|l| l.items[at].2 = text);
        }
    }
}

fn define(window: H) {
    let Some(tree) = list(|l| l.tree) else { return };
    let chosen = send(tree, 0x110A, 9, 0) as H;
    match list(|l| l.items.iter().find(|(_, item, _)| *item == chosen).map(|(key, ..)| key.clone())).flatten() {
        Some(key) if list(|l| l.popup) == Some(true) => {
            if !crate::tray::choose(&key) {
                tell(window, &fill("O popup mostra até {0} sensores.", &[&crate::tray::MOST.to_string()]));
            }
            tick();
        }
        Some(key) => open(window, &key),
        None => tell(window, &tr("Selecione um sensor na lista.")),
    }
}

pub unsafe extern "system" fn list_call(window: H, message: u32, w: usize, l: isize) -> isize {
    let close = || {
        LIST.set(None);
        end_dialog(window);
    };
    match message {
        0x111 => match w & 0xFFFF {
            OK => define(window),
            CANCEL => close(),
            _ => {}
        },
        // Duplo clique num sensor; num ramo, o Windows abre e fecha.
        0x4E if w == TREE && unsafe { *(l as *const i32).add(2) } == -3 => {
            let tree = list(|l| l.tree).unwrap_or(0);
            let chosen = send(tree, 0x110A, 9, 0) as H;
            if list(|l| l.items.iter().any(|(_, item, _)| *item == chosen)) == Some(true) {
                unsafe { PostMessageA(window, 0x111, OK, 0) };
            }
        }
        // `NMTVCUSTOMDRAW`: antes da árvore, perguntar por ramo; antes de um, a cor dele. O
        // escolhido fica com as da escolha.
        0x4E if w == TREE && unsafe { *(l as *const i32).add(2) } == -12 => unsafe {
            let request = l as *mut u32;
            match (*request.add(3), device_color()) {
                (1, Some(_)) => return 0x20,
                (0x1_0001, Some(color)) if *request.add(11) == Kind::Device as u32 && *request.add(10) & 1 == 0 => *request.add(12) = color,
                _ => {}
            }
        },
        0x10 => close(),
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}
