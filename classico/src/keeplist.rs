//! A caixa "Escolhas permanentes": os avisos de cada programa, aberto ou não, para ver, trocar
//! e tirar.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::alerts;
use crate::app::with;
use crate::aw;
use crate::cell::Global;
use crate::limitbox::{Kind, frame, insert};
use crate::text::*;
use crate::ui::*;
use crate::win::*;

pub const CLASS: &str = "ExploreYourSystemClassicoEscolhas";
/// O que abre a caixa, nos menus e nas Opções.
pub const OPEN: &str = "Ver as escolhas permanentes…";

const CHANGE: usize = 1;
const CLOSE: usize = 2;
const REMOVE: usize = 3;
const TREE: usize = 10;
/// Mais o que `alerts::menu` usa.
const RULE: usize = 100;

struct List {
    window: H,
    tree: H,
    /// "Avisar quando…" e "Remover", que sem nada escolhido não servem.
    buttons: [H; 2],
    /// O item, o programa e, abaixo dele, cada aviso.
    items: Vec<(H, String, Option<alerts::Kind>)>,
}

static LIST: Global<Option<List>> = Global::new(None);

fn list<R>(work: impl FnOnce(&mut List) -> R) -> Option<R> {
    LIST.try_with(|l| l.as_mut().map(work)).flatten()
}

pub fn open(owner: H) {
    if let Some(window) = list(|l| l.window) {
        unsafe { SetForegroundWindow(window) };
        return;
    }
    let Some((font, unit)) = with(|app| (app.font, app.unit)) else { return };
    let s = |v: i32| v * unit / 13;
    let made = frame(CLASS, "Escolhas permanentes", s(420), s(300), owner);
    let inside = client(made);
    let (margin, button) = (s(8), s(23));
    let (right, y) = (inside.right - margin, inside.bottom - margin - button);
    let note = tr("No botão direito de um processo, \"Avisar quando…\" põe mais um programa aqui.");
    let tall = crate::notice::height(made, font, right - margin, &note);
    let tree = control("SysTreeView32", "", 0x1_0027, Rect::new(margin, margin, right, y - tall - margin * 2), made, TREE, font);
    control("STATIC", &note, 0x80, Rect::new(margin, y - tall - margin, right, y - margin), made, 0, font);
    let push = |id: usize, text: &str, left: i32, width: i32, style: u32| control("BUTTON", &tr(text), style, Rect::new(left, y, left + width, y + button), made, id, font);
    let buttons = [push(CHANGE, "Avisar quando…", margin, s(130), 0x1_0001), push(REMOVE, "Remover", margin + s(138), s(82), 0x1_0000)];
    push(CLOSE, "Fechar", right - s(82), s(82), 0x1_0000);
    LIST.set(Some(List { window: made, tree, buttons, items: Vec::new() }));
    fill_tree(None);
    begin_dialog(made, owner, tree);
}

/// Põe na árvore o que está gravado, com `program` escolhido, se ainda está lá.
fn fill_tree(program: Option<&str>) {
    let Some((tree, buttons)) = list(|l| (l.tree, l.buttons)) else { return };
    let programs = with(|app| {
        // O nome é gravado em minúsculas; aberto, sai como é.
        let shown = |name: &String| app.sys.processes.iter().find(|p| p.name.to_lowercase() == *name).map_or(name.clone(), |p| p.name.clone());
        alerts::programs(&app.config).into_iter().map(|name| (shown(&name), alerts::of(&app.config, &name), name)).collect::<Vec<_>>()
    })
    .unwrap_or_default();
    send(tree, 0x000B, 0, 0);
    send(tree, 0x1101, 0, 0xFFFF_0000u32 as isize);
    let mut items = Vec::new();
    for (shown, rules, name) in programs {
        let branch = insert(tree, 0xFFFF_0000, &shown, Kind::Category);
        items.push((branch, name.clone(), None));
        for (kind, text) in rules {
            items.push((insert(tree, branch, &text, Kind::Sensor), name.clone(), Some(kind)));
        }
        send(tree, 0x1102, 2, branch as isize);
    }
    if let Some((item, ..)) = items.iter().find(|(_, name, _)| Some(name.as_str()) == program).or(items.first()) {
        send(tree, 0x110B, 9, *item as isize);
    }
    send(tree, 0x000B, 1, 0);
    unsafe {
        InvalidateRect(tree, core::ptr::null(), 1);
        // O teclado não fica num botão apagado.
        if items.is_empty() {
            SetFocus(tree);
        }
        for button in buttons {
            EnableWindow(button, !items.is_empty() as i32);
        }
    }
    list(|l| l.items = items);
}

/// O programa e o aviso escolhidos.
fn chosen() -> Option<(String, Option<alerts::Kind>)> {
    let tree = list(|l| l.tree)?;
    let item = send(tree, 0x110A, 9, 0) as H;
    list(|l| l.items.iter().find(|(own, ..)| *own == item).map(|(_, name, kind)| (name.to_string(), *kind))).flatten()
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    match message {
        0x111 => match (w & 0xFFFF, chosen()) {
            (CLOSE, _) => close(window),
            (CHANGE, Some((name, _))) => {
                let command = alerts::menu(RULE, &name).ask(window);
                if command >= RULE {
                    alerts::chosen(command - RULE, &name);
                    fill_tree(Some(&name));
                }
            }
            // No programa, todos os dele.
            (REMOVE, Some((name, kind))) => {
                alerts::KINDS.iter().filter(|(own, ..)| kind.is_none_or(|kind| kind == *own)).for_each(|(own, ..)| alerts::set(*own, &name, None));
                fill_tree(Some(&name));
            }
            _ => {}
        },
        0x4E if w == TREE => unsafe {
            match *(l as *const i32).add(2) {
                // Duplo clique num aviso; num programa, o Windows abre e fecha.
                -3 if chosen().is_some_and(|(_, kind)| kind.is_some()) => {
                    PostMessageA(window, 0x111, CHANGE, 0);
                }
                // A tecla Del (`NMTVKEYDOWN`).
                -412 if *(l as *const u16).add(6) == 0x2E => {
                    PostMessageA(window, 0x111, REMOVE, 0);
                }
                _ => {}
            }
        },
        0x10 => close(window),
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

fn close(window: H) {
    LIST.set(None);
    end_dialog(window);
}
