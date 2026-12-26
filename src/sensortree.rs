//! Os sensores em árvore (categoria, dispositivo, tipo de medida, sensor, como na
//! lista de Sensores) dentro de uma
//! caixa de diálogo: com caixinhas, para marcar vários (os do popup), ou sem,
//! para escolher um (o dos limites). `sync` acompanha as leituras com a caixa
//! aberta: valores de agora e sensores que só aparecem depois.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, GetSysColor};
use windows::Win32::UI::Controls::{
    HTREEITEM, SetWindowTheme, TVE_EXPAND, TVGN_CARET, TVGN_CHILD, TVI_FIRST, TVI_LAST, TVI_ROOT, TVIF_STATE, TVIF_TEXT, TVIS_BOLD, TVINSERTSTRUCTW, TVINSERTSTRUCTW_0, TVIS_STATEIMAGEMASK, TVITEMW, TVM_DELETEITEM,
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
    /// Os ramos em que está.
    path: Vec<String>,
    item: isize,
    /// Fora de lugar, no alto: gravado, mas não encontrado até agora.
    absent: bool,
}

struct Tree {
    /// Com caixinhas; na ordem em que foram gravados.
    chosen: Option<Vec<String>>,
    /// Os ramos: o de cima, o lugar entre os irmãos, o nome e o item.
    branches: Vec<(isize, usize, String, isize)>,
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
    // Um sensor que mudou de nome é o mesmo: fica marcado com o de agora.
    let chosen = chosen.map(|keys| {
        let known = |key: String| with_app(|app| app.metrics.sensors.find(&key).map(|probe| probe.key.clone())).flatten().unwrap_or(key);
        keys.into_iter().map(known).collect()
    });
    TREES.with_borrow_mut(|trees| {
        trees.retain(|known, _| unsafe { IsWindow(Some(HWND(*known as *mut _))) }.as_bool());
        trees.insert(tree.0 as isize, Tree { chosen, branches: Vec::new(), leaves: Vec::new() });
    });
    sync(tree);
    open_first(tree);
    tree
}

/// Um sensor como está agora.
struct Now {
    key: String,
    /// Os ramos até ele: o lugar entre os irmãos e o nome.
    path: Vec<(usize, String)>,
    /// Qual dos ramos é o dispositivo: o nome dele sai em negrito.
    device: usize,
    text: String,
}

/// Todos os que têm número, na ordem da lista de Sensores.
fn now(limits: bool) -> Vec<Now> {
    with_app(|app| {
        let own = if limits { sensors::limit_texts(&app.metrics) } else { HashMap::new() };
        let probes = app.metrics.sensors.probes();
        // Os processadores lógicos ficam com o processador, como na lista.
        let processor = probes.iter().find(|(_, probe)| probe.device == "cpu").map(|(title, _)| *title);
        let of_device = |title: &'_ str, probe: &sensors::Probe| if probe.device == sensors::CORES { processor.map(str::to_string) } else { None }.unwrap_or(title.to_string());
        let mut kinds: HashMap<(String, usize), usize> = HashMap::new();
        for (title, probe) in &probes {
            *kinds.entry((of_device(title, probe), sensors::kind_branch(probe.kind).0)).or_default() += 1;
        }
        let mut list: Vec<Now> = probes
            .into_iter()
            .map(|(title, probe)| {
                let title = of_device(title, probe);
                let (kind, branch) = sensors::kind_branch(probe.kind);
                let value = probe.now.map_or("sem leitura agora".to_string(), |now| probe.kind.text(now));
                let limit = own.get(&probe.key).map_or(String::new(), |limit| format!(" · {}", tr(limit)));
                let device = sensors::device_path(probe.class, &title);
                // Os dispositivos, na ordem da lista: a da categoria deles.
                let mut path: Vec<(usize, String)> = device.iter().enumerate().map(|(depth, name)| (if depth == 0 { probe.class as usize } else { usize::MAX }, name.to_string())).collect();
                // Um tipo com um sensor só não precisa de um ramo para ele.
                if kinds.get(&(title.clone(), kind)).is_some_and(|count| *count > 1) {
                    path.push((kind, branch.to_string()));
                }
                Now { key: probe.key.clone(), path, device: device.len() - 1, text: format!("{} ({value}){limit}", sensors::shown_name(&probe.device, &probe.name)) }
            })
            .collect();
        list.sort_by_key(|sensor| sensor.path[0].0);
        list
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
    let mut moved = false;
    for sensor in now(!boxes) {
        let mut picture = marked(&state, &sensor.key);
        if let Some(at) = state.leaves.iter().position(|leaf| leaf.key == sensor.key) {
            let stays = state.leaves[at].path.iter().eq(sensor.path.iter().map(|(_, name)| name));
            if !state.leaves[at].absent && stays {
                let leaf = &mut state.leaves[at];
                if leaf.text != sensor.text {
                    let mut text = localized(&sensor.text);
                    let entry = TVITEMW { mask: TVIF_TEXT, hItem: HTREEITEM(leaf.item), pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
                    unsafe { send(tree, TVM_SETITEMW, 0, &entry as *const _ as isize) };
                    leaf.text = sensor.text;
                }
                continue;
            }
            // Apareceu, ou o dispositivo mudou de título: vai para o lugar dele, como
            // estava marcado.
            moved = true;
            let leaf = state.leaves.remove(at);
            picture = image(tree, leaf.item);
            unsafe { send(tree, TVM_DELETEITEM, 0, leaf.item) };
        }
        let mut up = TVI_ROOT.0;
        let mut above = Vec::with_capacity(sensor.path.len());
        let path = sensor.path.iter().map(|(_, name)| name.clone()).collect();
        for (depth, (place, name)) in sensor.path.into_iter().enumerate() {
            up = match state.branches.iter().find(|(parent, _, known, _)| *parent == up && *known == name) {
                Some((_, _, _, item)) => *item,
                None => {
                    // Depois do último irmão que vem antes dele ou no mesmo lugar.
                    let before = state.branches.iter().filter(|(parent, known, _, _)| *parent == up && *known <= place).max_by_key(|(_, known, _, _)| *known);
                    let item = insert(tree, up, before.map_or(TVI_FIRST, |(_, _, _, item)| HTREEITEM(*item)), &name, NO_BOX);
                    if depth == sensor.device {
                        let entry = TVITEMW { mask: TVIF_STATE, hItem: HTREEITEM(item), state: TVIS_BOLD, stateMask: TVIS_BOLD, ..Default::default() };
                        unsafe { send(tree, TVM_SETITEMW, 0, &entry as *const _ as isize) };
                    }
                    state.branches.push((up, place, name, item));
                    item
                }
            };
            above.push(up);
        }
        let item = insert(tree, up, TVI_LAST, &sensor.text, picture);
        if picture == MARKED {
            for branch in above {
                unsafe { send(tree, TVM_EXPAND, TVE_EXPAND.0 as usize, branch) };
            }
        }
        state.leaves.push(Leaf { key: sensor.key, text: sensor.text, path, item, absent: false });
    }
    // Um ramo que ficou vazio sai, e com ele o de cima, se era só dele.
    while moved {
        let (branches, leaves) = (&state.branches, &state.leaves);
        let empty = branches.iter().position(|(_, _, _, item)| !branches.iter().any(|(parent, ..)| parent == item) && unsafe { send(tree, TVM_GETNEXTITEM, TVGN_CHILD as usize, *item) } == 0 && !leaves.iter().any(|leaf| leaf.item == *item));
        let Some(at) = empty else { break };
        let (_, _, _, item) = state.branches.remove(at);
        unsafe { send(tree, TVM_DELETEITEM, 0, item) };
    }
    // Os gravados que não estão aqui agora também aparecem, para dar para tirar.
    for key in state.chosen.iter().flatten() {
        if !state.leaves.iter().any(|leaf| leaf.key == *key) {
            let text = format!("{} (não encontrado agora)", sensors::absent_label(key));
            let item = insert(tree, TVI_ROOT.0, TVI_FIRST, &text, MARKED);
            state.leaves.push(Leaf { key: key.clone(), text, path: Vec::new(), item, absent: true });
        }
    }
    if boxes {
        // A barra de espaço num ramo não pode criar uma caixinha nele.
        let branches = state.branches.iter().map(|(_, _, _, item)| *item);
        branches.filter(|item| image(tree, *item) != NO_BOX).for_each(|item| set_image(tree, item, NO_BOX));
    }
    TREES.with_borrow_mut(|trees| trees.insert(tree.0 as isize, state));
}

/// Sem nada marcado, o primeiro dispositivo já nasce aberto: vê-se o que há dentro.
fn open_first(tree: HWND) {
    let first = TREES.with_borrow(|trees| {
        let state = trees.get(&(tree.0 as isize))?;
        let nothing = state.chosen.as_ref().is_none_or(Vec::is_empty);
        let mut open = Vec::new();
        let mut up = TVI_ROOT.0;
        while let Some((_, _, _, item)) = state.branches.iter().filter(|(parent, _, _, _)| nothing && *parent == up).min_by_key(|(_, place, _, _)| *place) {
            open.push(*item);
            up = *item;
        }
        Some(open)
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
