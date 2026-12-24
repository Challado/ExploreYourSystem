//! Os sensores em árvore (dispositivo, tipo de medida, sensor) dentro de uma
//! caixa de diálogo: com caixinhas, para marcar vários (os do popup), ou sem,
//! para escolher um (o dos limites). `sync` acompanha as leituras com a caixa
//! aberta: valores de agora e sensores que só aparecem depois.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, GetSysColor};
use windows::Win32::UI::Controls::{
    HTREEITEM, SetWindowTheme, TVE_EXPAND, TVGN_CARET, TVI_FIRST, TVI_LAST, TVI_ROOT, TVIF_STATE, TVIF_TEXT, TVINSERTSTRUCTW, TVINSERTSTRUCTW_0, TVIS_STATEIMAGEMASK, TVITEMW, TVM_DELETEITEM,
    TVM_ENSUREVISIBLE, TVM_EXPAND, TVM_GETITEMSTATE, TVM_GETNEXTITEM, TVM_INSERTITEMW, TVM_SETBKCOLOR, TVM_SETITEMW, TVS_CHECKBOXES, TVS_HASBUTTONS, TVS_HASLINES, TVS_LINESATROOT, TVS_SHOWSELALWAYS, WC_TREEVIEWW,
};
use windows::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetWindowLongPtrW, IsWindow, SetWindowLongPtrW, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP};
use windows::core::{PCWSTR, PWSTR, w};

use crate::lang::{localized, tr};
use crate::sensors;
use crate::ui::{Dialog, send};
use crate::with_app;

/// As imagens das caixinhas: nenhuma (nos ramos), vazia e marcada.
const NO_BOX: usize = 0;
const EMPTY: usize = 1;
const MARKED: usize = 2;

struct Leaf {
    key: String,
    text: String,
    item: isize,
    /// Fora de lugar, no alto: gravado, mas não encontrado até agora.
    absent: bool,
}

struct Tree {
    /// Com caixinhas; na ordem em que foram gravados.
    chosen: Option<Vec<String>>,
    devices: Vec<(String, isize)>,
    /// O dispositivo, a posição do tipo entre os tipos e o item do ramo.
    kinds: Vec<(isize, usize, isize)>,
    leaves: Vec<Leaf>,
}

thread_local! {
    static TREES: RefCell<HashMap<isize, Tree>> = RefCell::new(HashMap::new());
}

/// Cria a árvore numa caixa. `chosen`: com caixinhas, estes já marcados.
pub fn add(d: &Dialog, id: usize, (x, y, width, height): (i32, i32, i32, i32), chosen: Option<Vec<String>>) -> HWND {
    let style = WS_TABSTOP.0 | WS_GROUP.0 | TVS_HASBUTTONS | TVS_HASLINES | TVS_LINESATROOT | TVS_SHOWSELALWAYS;
    let tree = d.add(WC_TREEVIEWW, "", style, WS_EX_CLIENTEDGE, id, x, y, width, height);
    unsafe {
        let _ = SetWindowTheme(tree, w!("Explorer"), PCWSTR::null());
        send(tree, TVM_SETBKCOLOR, 0, GetSysColor(COLOR_WINDOW) as isize);
        if chosen.is_some() {
            // Só depois de criada: na criação as caixinhas podem não aparecer.
            SetWindowLongPtrW(tree, GWL_STYLE, GetWindowLongPtrW(tree, GWL_STYLE) | TVS_CHECKBOXES as crate::compat::WindowLong);
        }
    }
    TREES.with_borrow_mut(|trees| {
        trees.retain(|known, _| unsafe { IsWindow(Some(HWND(*known as *mut _))) }.as_bool());
        trees.insert(tree.0 as isize, Tree { chosen, devices: Vec::new(), kinds: Vec::new(), leaves: Vec::new() });
    });
    sync(tree);
    open_first(tree);
    tree
}

/// Um sensor como está agora.
struct Now {
    key: String,
    device: String,
    kind: usize,
    branch: &'static str,
    text: String,
}

/// Todos os que têm número, na ordem da lista de Sensores.
fn now(limits: bool) -> Vec<Now> {
    with_app(|app| {
        let own = if limits { sensors::limit_texts(&app.metrics) } else { HashMap::new() };
        let mut order: Vec<&str> = Vec::new();
        let probes = app.metrics.sensors.probes();
        // Os processadores lógicos ficam com o processador, como na lista.
        let processor = probes.iter().find(|(_, probe)| probe.device == "cpu").map(|(title, _)| *title);
        let mut list: Vec<(usize, Now)> = probes
            .into_iter()
            .map(|(title, probe)| {
                let title = if probe.device == sensors::CORES { processor.unwrap_or(title) } else { title };
                let place = order.iter().position(|known| *known == title).unwrap_or_else(|| {
                    order.push(title);
                    order.len() - 1
                });
                let (kind, branch) = sensors::kind_branch(probe.kind);
                let value = probe.now.map_or("sem leitura agora".to_string(), |now| probe.kind.text(now));
                let limit = own.get(&probe.key).map_or(String::new(), |limit| format!(" · {}", tr(limit)));
                (place, Now { key: probe.key.clone(), device: title.to_string(), kind, branch, text: format!("{} ({value}){limit}", probe.name) })
            })
            .collect();
        list.sort_by_key(|(place, sensor)| (*place, sensor.kind));
        list.into_iter().map(|(_, sensor)| sensor).collect()
    })
    .unwrap_or_default()
}

fn insert(tree: HWND, parent: isize, after: HTREEITEM, text: &str, image: usize) -> isize {
    let mut text = localized(text);
    let entry = TVINSERTSTRUCTW {
        hParent: HTREEITEM(parent),
        hInsertAfter: after,
        Anonymous: TVINSERTSTRUCTW_0 { item: TVITEMW { mask: TVIF_TEXT, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() } },
    };
    let item = unsafe { send(tree, TVM_INSERTITEMW, 0, &entry as *const _ as isize) };
    set_image(tree, item, image);
    item
}

fn set_image(tree: HWND, item: isize, image: usize) {
    let entry = TVITEMW { mask: TVIF_STATE, hItem: HTREEITEM(item), state: windows::Win32::UI::Controls::TREE_VIEW_ITEM_STATE_FLAGS((image << 12) as u32), stateMask: TVIS_STATEIMAGEMASK, ..Default::default() };
    unsafe { send(tree, TVM_SETITEMW, 0, &entry as *const _ as isize) };
}

fn image(tree: HWND, item: isize) -> usize {
    unsafe { send(tree, TVM_GETITEMSTATE, item as usize, TVIS_STATEIMAGEMASK.0 as isize) as usize >> 12 & 0xF }
}

/// Põe a árvore em dia com as leituras de agora. As mensagens ao controle vão
/// com o estado fora do lugar: ele pode avisar a caixa no meio delas.
pub fn sync(tree: HWND) {
    let Some(mut state) = TREES.with_borrow_mut(|trees| trees.remove(&(tree.0 as isize))) else { return };
    let boxes = state.chosen.is_some();
    let marked = |state: &Tree, key: &str| match &state.chosen {
        None => NO_BOX,
        Some(chosen) if chosen.iter().any(|known| known == key) => MARKED,
        Some(_) => EMPTY,
    };
    for sensor in now(!boxes) {
        let mut picture = marked(&state, &sensor.key);
        if let Some(at) = state.leaves.iter().position(|leaf| leaf.key == sensor.key) {
            if !state.leaves[at].absent {
                let leaf = &mut state.leaves[at];
                if leaf.text != sensor.text {
                    let mut text = localized(&sensor.text);
                    let entry = TVITEMW { mask: TVIF_TEXT, hItem: HTREEITEM(leaf.item), pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
                    unsafe { send(tree, TVM_SETITEMW, 0, &entry as *const _ as isize) };
                    leaf.text = sensor.text;
                }
                continue;
            }
            // Apareceu: sai do alto e vai para o lugar dele, como estava marcado.
            let leaf = state.leaves.remove(at);
            picture = image(tree, leaf.item);
            unsafe { send(tree, TVM_DELETEITEM, 0, leaf.item) };
        }
        let device = match state.devices.iter().find(|(title, _)| *title == sensor.device) {
            Some((_, item)) => *item,
            None => {
                let item = insert(tree, TVI_ROOT.0, TVI_LAST, &sensor.device, NO_BOX);
                state.devices.push((sensor.device.clone(), item));
                item
            }
        };
        let kind = match state.kinds.iter().find(|(up, kind, _)| *up == device && *kind == sensor.kind) {
            Some((_, _, item)) => *item,
            None => {
                let before = state.kinds.iter().filter(|(up, kind, _)| *up == device && *kind < sensor.kind).max_by_key(|(_, kind, _)| *kind);
                let item = insert(tree, device, before.map_or(TVI_FIRST, |(_, _, item)| HTREEITEM(*item)), sensor.branch, NO_BOX);
                state.kinds.push((device, sensor.kind, item));
                item
            }
        };
        let item = insert(tree, kind, TVI_LAST, &sensor.text, picture);
        if picture == MARKED {
            unsafe {
                send(tree, TVM_EXPAND, TVE_EXPAND.0 as usize, device);
                send(tree, TVM_EXPAND, TVE_EXPAND.0 as usize, kind);
            }
        }
        state.leaves.push(Leaf { key: sensor.key, text: sensor.text, item, absent: false });
    }
    // Os gravados que não estão aqui agora também aparecem, para dar para tirar.
    for key in state.chosen.iter().flatten() {
        if !state.leaves.iter().any(|leaf| leaf.key == *key) {
            let text = format!("{} (não encontrado agora)", sensors::absent_label(key));
            let item = insert(tree, TVI_ROOT.0, TVI_FIRST, &text, MARKED);
            state.leaves.push(Leaf { key: key.clone(), text, item, absent: true });
        }
    }
    if boxes {
        // A barra de espaço num ramo não pode criar uma caixinha nele.
        let branches = state.devices.iter().map(|(_, item)| *item).chain(state.kinds.iter().map(|(_, _, item)| *item));
        branches.filter(|item| image(tree, *item) != NO_BOX).for_each(|item| set_image(tree, item, NO_BOX));
    }
    TREES.with_borrow_mut(|trees| trees.insert(tree.0 as isize, state));
}

/// Sem nada marcado, o primeiro dispositivo já nasce aberto: vê-se o que há dentro.
fn open_first(tree: HWND) {
    let first = TREES.with_borrow(|trees| {
        let state = trees.get(&(tree.0 as isize))?;
        let nothing = state.chosen.as_ref().is_none_or(Vec::is_empty);
        let device = state.devices.first().filter(|_| nothing)?.1;
        let kind = state.kinds.iter().filter(|(up, _, _)| *up == device).min_by_key(|(_, kind, _)| *kind)?.2;
        Some([device, kind])
    });
    let top = unsafe {
        for item in first.into_iter().flatten() {
            send(tree, TVM_EXPAND, TVE_EXPAND.0 as usize, item);
        }
        send(tree, TVM_GETNEXTITEM, 0, 0) // TVGN_ROOT
    };
    unsafe { send(tree, TVM_ENSUREVISIBLE, 0, top) };
}

/// Os marcados: os que já estavam na ordem em que estavam, e os novos depois.
pub fn chosen(tree: HWND) -> Option<Vec<String>> {
    let (before, leaves) = TREES.with_borrow(|trees| {
        let state = trees.get(&(tree.0 as isize))?;
        Some((state.chosen.clone()?, state.leaves.iter().map(|leaf| (leaf.key.clone(), leaf.item)).collect::<Vec<_>>()))
    })?;
    let marked: Vec<String> = leaves.into_iter().filter(|(_, item)| image(tree, *item) == MARKED).map(|(key, _)| key).collect();
    Some(in_order(&before, marked))
}

fn in_order(before: &[String], marked: Vec<String>) -> Vec<String> {
    let kept = before.iter().filter(|key| marked.contains(key)).cloned();
    kept.chain(marked.iter().filter(|key| !before.contains(key)).cloned()).collect()
}

/// O sensor selecionado; `None` num ramo.
pub fn selected(tree: HWND) -> Option<String> {
    let item = unsafe { send(tree, TVM_GETNEXTITEM, TVGN_CARET as usize, 0) };
    TREES.with_borrow(|trees| trees.get(&(tree.0 as isize))?.leaves.iter().find(|leaf| leaf.item == item).map(|leaf| leaf.key.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ordem_da_escolha_fica() {
        let list = |text: &str| text.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(in_order(&list("c a x"), list("a b c d")), list("c a b d"));
        assert!(in_order(&list("a"), Vec::new()).is_empty());
    }
}
