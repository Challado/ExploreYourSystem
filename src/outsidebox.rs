//! As caixas dos sensores externos (`outside`): "Sensores externos", com as fontes cadastradas; a de
//! uma fonte, em que se diz de onde vem e se marcam os sensores dela; e a de um sensor, com o nome,
//! a medida e a conta. Procurar cidades e sensores demora: acontece em outra thread, e a resposta
//! volta por `WM_DONE`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Controls::{
    LIST_VIEW_ITEM_STATE_FLAGS, LVCF_TEXT, LVCF_WIDTH, LVCOLUMNW, LVIF_STATE, LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED, LVIS_STATEIMAGEMASK, LVITEMW, LVM_DELETEALLITEMS, LVM_GETITEMSTATE, LVM_GETNEXTITEM,
    LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE, LVM_SETITEMTEXTW, LVN_ITEMCHANGED, LVN_KEYDOWN, LVNI_SELECTED, LVS_EX_CHECKBOXES, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT,
    LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, NM_DBLCLK, NMHDR, NMLISTVIEW, NMLVKEYDOWN, WC_LISTVIEWW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus, VK_DELETE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL, CB_SETDROPPEDWIDTH, CB_SHOWDROPDOWN,
    CBN_EDITCHANGE, CBN_SELCHANGE, CBS_AUTOHSCROLL, CBS_DROPDOWN, CBS_DROPDOWNLIST, CreatePopupMenu, DefWindowProcW, DestroyMenu, DestroyWindow, ES_AUTOHSCROLL, ES_PASSWORD, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO, MF_STRING, MessageBoxW, PostMessageW, SW_SHOWNORMAL, SetForegroundWindow, SetWindowTextW, TPM_RETURNCMD, TrackPopupMenu, WINDOW_EX_STYLE,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_NOTIFY, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP, WS_VSCROLL,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::lang::{localized, tr};
use crate::outside::{self, Found, Item, KINDS, PACES, PROTOCOLS, Protocol, Raw, Source, weather};
use crate::sensors::Kind;
use crate::ui::{self, Dialog, send, wide};
use crate::trayicons::{self, Slot};
use crate::with_app;

/// O item dos menus e o botão das Opções que abrem a lista.
pub const LABEL: &str = "Sensores externos (clima, SNMP, MQTT)…";

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;

const PLAIN: WINDOW_EX_STYLE = WINDOW_EX_STYLE(0);
const BUTTON: u32 = WS_TABSTOP.0 | BS_PUSHBUTTON as u32;
const CHECK: u32 = WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32;
const EDIT: u32 = WS_TABSTOP.0 | ES_AUTOHSCROLL as u32;
const DROP: u32 = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
const LIST: u32 = WS_TABSTOP.0 | WS_GROUP.0 | LVS_REPORT | LVS_SHOWSELALWAYS;

// --- O que as três usam -------------------------------------------------------------------------

fn warn(owner: HWND, text: &str) {
    unsafe {
        MessageBoxW(Some(owner), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

fn text_of(dialog: HWND, id: usize) -> String {
    let Ok(control) = ui::item(dialog, id) else { return String::new() };
    unsafe {
        let mut buffer = vec![0u16; GetWindowTextLengthW(control).max(0) as usize + 1];
        let length = GetWindowTextW(control, &mut buffer).max(0) as usize;
        String::from_utf16_lossy(&buffer[..length]).trim().to_string()
    }
}

/// Um texto que não é do programa: vai como é, sem tradução.
fn set_plain(dialog: HWND, id: usize, text: &str) {
    if let Ok(control) = ui::item(dialog, id) {
        let _ = unsafe { SetWindowTextW(control, PCWSTR(wide(text).as_ptr())) };
    }
}

fn checked(dialog: HWND, id: usize) -> bool {
    ui::item(dialog, id).is_ok_and(|control| unsafe { send(control, BM_GETCHECK, 0, 0) } == 1)
}

fn picked(dialog: HWND, id: usize) -> Option<usize> {
    usize::try_from(unsafe { send(ui::item(dialog, id).ok()?, CB_GETCURSEL, 0, 0) }).ok()
}

fn enable(dialog: HWND, id: usize, on: bool) {
    if let Ok(control) = ui::item(dialog, id) {
        let _ = unsafe { EnableWindow(control, on) };
    }
}

fn columns(d: &Dialog, list: HWND, titles: &[(&str, i32)], key: &str, boxes: bool) {
    unsafe {
        let style = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | if boxes { LVS_EX_CHECKBOXES } else { 0 };
        send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, style as isize);
        for (i, (title, width)) in titles.iter().enumerate() {
            let mut text = localized(title);
            let column = LVCOLUMNW { mask: LVCF_TEXT | LVCF_WIDTH, cx: ui::column_width(title, *width, d.dpi).max(d.px(*width)), pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
            send(list, LVM_INSERTCOLUMNW, i, &column as *const _ as isize);
        }
    }
    ui::restore_widths(list, key);
}

/// Refaz uma lista com caixas de seleção, mantendo a linha escolhida.
fn fill(list: HWND, rows: &[(bool, Vec<String>)], select: Option<usize>) {
    unsafe {
        send(list, LVM_DELETEALLITEMS, 0, 0);
        for (at, (on, cells)) in rows.iter().enumerate() {
            for (column, cell) in cells.iter().enumerate() {
                let mut text = localized(cell);
                let item = LVITEMW { mask: LVIF_TEXT, iItem: at as i32, iSubItem: column as i32, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
                send(list, if column == 0 { LVM_INSERTITEMW } else { LVM_SETITEMTEXTW }, at, &item as *const _ as isize);
            }
            state(list, at, if *on { 2 << 12 } else { 1 << 12 }, LVIS_STATEIMAGEMASK.0);
        }
        if let Some(at) = select.filter(|at| *at < rows.len()) {
            state(list, at, LVIS_SELECTED.0 | LVIS_FOCUSED.0, LVIS_SELECTED.0 | LVIS_FOCUSED.0);
        }
    }
}

fn state(list: HWND, at: usize, state: u32, mask: u32) {
    let item = LVITEMW { mask: LVIF_STATE, state: LIST_VIEW_ITEM_STATE_FLAGS(state), stateMask: LIST_VIEW_ITEM_STATE_FLAGS(mask), ..Default::default() };
    unsafe { send(list, LVM_SETITEMSTATE, at, &item as *const _ as isize) };
}

fn ticked(list: HWND, at: usize) -> bool {
    (unsafe { send(list, LVM_GETITEMSTATE, at, LVIS_STATEIMAGEMASK.0 as isize) } as u32) >> 12 == 2
}

fn selected(dialog: HWND, id: usize) -> Option<usize> {
    usize::try_from(unsafe { send(ui::item(dialog, id).ok()?, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize) }).ok()
}

/// A marcação de uma linha mudou (e não a seleção, nem a lista sendo feita)?
fn tick_of(change: &NMLISTVIEW) -> Option<(usize, bool)> {
    let image = |state: u32| (state & LVIS_STATEIMAGEMASK.0) >> 12;
    let (old, new) = (image(change.uOldState), image(change.uNewState));
    (change.uChanged.0 & LVIF_STATE.0 != 0 && old != 0 && new != 0 && old != new).then(|| (change.iItem.max(0) as usize, new == 2))
}

/// O menu de um botão, logo abaixo dele.
fn button_menu(dialog: HWND, id: usize, items: &[&str]) -> Option<usize> {
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(ui::item(dialog, id).ok()?, &mut rect).ok()?;
        let menu = CreatePopupMenu().ok()?;
        for (index, text) in items.iter().enumerate() {
            let _ = AppendMenuW(menu, MF_STRING, index + 1, PCWSTR(localized(text).as_ptr()));
        }
        let at = POINT { x: rect.left, y: rect.bottom };
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD, at.x, at.y, None, dialog, None).0 as usize;
        let _ = DestroyMenu(menu);
        chosen.checked_sub(1)
    }
}

fn close(dialog: HWND) {
    let _ = unsafe { DestroyWindow(dialog) };
}

// --- A lista das fontes --------------------------------------------------------------------------

const ID_LIST: usize = 10;
const ID_ADD: usize = 11;
const ID_EDIT: usize = 12;
const ID_REMOVE: usize = 13;
const ID_NOW: usize = 14;
const ID_NOTE: usize = 15;

const ID_ICON: usize = 16;
const ID_POPUP: usize = 17;

const WIDTH: i32 = 800;
const HEIGHT: i32 = 420;
const KEY: &str = "outsidelist";
const COLUMNS: [(&str, i32); 6] = [("Nome", 160), ("Tipo", 120), ("Endereço ou lugar", 180), ("Sensores", 70), ("Aparece em", 120), ("Situação", 105)];
const NOTE: &str = "O tempo lá fora, aparelhos da rede, a casa inteligente ou qualquer endereço que responda com números. O programa só lê: nada é mudado neles.";
const UNCHECKED: &str = "Desmarcada, a fonte não é consultada.";

/// O que a caixinha da lista faz, no menu do ícone.
pub const POLL_LABEL: &str = "Consultar esta fonte";
const ICON_LABEL: &str = "Mostrar na bandeja, num ícone só dela";

/// O que é tudo isto, para quem ainda não tem fonte escolhida.
fn note() -> String {
    format!("{} {}", tr(NOTE), tr(UNCHECKED))
}

thread_local! {
    static OPEN: Cell<isize> = const { Cell::new(0) };
    static SOURCES: RefCell<Vec<Source>> = const { RefCell::new(Vec::new()) };
    /// As linhas como estão na tela, para só mexer nelas quando mudam.
    static SHOWN: RefCell<Vec<(bool, Vec<String>)>> = const { RefCell::new(Vec::new()) };
}

pub fn is_open() -> bool {
    OPEN.get() != 0
}

/// Abre a lista, ou traz para a frente a que já está aberta.
pub fn open(owner: HWND) {
    if is_open() {
        let _ = unsafe { SetForegroundWindow(HWND(OPEN.get() as *mut c_void)) };
        return;
    }
    let Ok(d) = Dialog::create(w!("ExploreYourSystemOutside"), "Sensores externos", list_proc, WIDTH, HEIGHT, Some(owner), false) else { return };
    let list = d.add(WC_LISTVIEWW, "", LIST | LVS_SINGLESEL, WS_EX_CLIENTEDGE, ID_LIST, 12, 12, WIDTH - 24, HEIGHT - 164);
    columns(&d, list, &COLUMNS, KEY, true);
    d.add(w!("STATIC"), &note(), 0, PLAIN, ID_NOTE, 12, HEIGHT - 98, WIDTH - 24, 52);
    // Do que está escolhido na lista.
    d.add(w!("BUTTON"), ICON_LABEL, CHECK | WS_GROUP.0, PLAIN, ID_ICON, 12, HEIGHT - 146, WIDTH - 24, 20);
    d.add(w!("BUTTON"), "Mostrar no popup", CHECK, PLAIN, ID_POPUP, 12, HEIGHT - 122, WIDTH - 24, 20);
    let y = HEIGHT - 38;
    for (id, text, x, width) in [(ID_ADD, "Acrescentar ▾", 12, 126), (ID_EDIT, "Editar…", 144, 96), (ID_REMOVE, "Remover", 246, 96), (ID_NOW, "Ler agora", 348, 96)] {
        d.add(w!("BUTTON"), text, BUTTON | if id == ID_ADD { WS_GROUP.0 } else { 0 }, PLAIN, id, x, y, width, 26);
    }
    d.add(w!("BUTTON"), "Fechar", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, PLAIN, ID_CANCEL, WIDTH - 12 - 96, y, 96, 26);
    SOURCES.set(with_app(|app| outside::load(&app.store)).unwrap_or_default());
    SHOWN.set(Vec::new());
    OPEN.set(d.hwnd.0 as isize);
    refresh();
    buttons(d.hwnd);
    d.show();
    let _ = unsafe { SetFocus(Some(list)) };
}

fn row(source: &Source) -> (bool, Vec<String>) {
    let place = if source.place == weather::FOLLOW { "Onde este computador está".to_string() } else { source.address.clone() };
    let (icon, popup) = places(&source.id);
    let shown = match (icon, popup) {
        (true, true) => "Bandeja e popup",
        (true, false) => "Bandeja",
        (false, true) => "Popup",
        (false, false) => "Só na página Sensores",
    };
    (source.on, vec![source.name.clone(), source.protocol.title().to_string(), place, source.items.len().to_string(), shown.to_string(), outside::status(source).0])
}

/// Se uma fonte tem ícone na bandeja, e se aparece no popup.
fn places(id: &str) -> (bool, bool) {
    with_app(|app| (app.option(&Slot::source(id).show_key(), false), app.settings.shows(crate::settings::Line::Outside) && app.option(&trayicons::popup_key(id), true))).unwrap_or_default()
}

/// A situação de cada fonte muda sozinha: chamada a cada tique com a caixa aberta.
pub fn refresh() {
    let dialog = HWND(OPEN.get() as *mut c_void);
    let Ok(list) = ui::item(dialog, ID_LIST) else { return };
    let rows: Vec<_> = SOURCES.with_borrow(|sources| sources.iter().map(row).collect());
    let same = SHOWN.with_borrow(|shown| *shown == rows);
    if !same {
        let select = selected(dialog, ID_LIST);
        SHOWN.set(rows.clone());
        fill(list, &rows, select);
    }
    explain(dialog);
    boxes(dialog);
}

/// As caixinhas de baixo são da fonte escolhida.
fn boxes(dialog: HWND) {
    let (icon, popup) = chosen(dialog).map_or((false, false), |id| places(&id));
    for (id, on) in [(ID_ICON, icon), (ID_POPUP, popup)] {
        if let Ok(control) = ui::item(dialog, id) {
            unsafe { send(control, BM_SETCHECK, on as usize, 0) };
        }
    }
}

/// A fonte escolhida na lista.
fn chosen(dialog: HWND) -> Option<String> {
    selected(dialog, ID_LIST).and_then(|at| SOURCES.with_borrow(|sources| sources.get(at).map(|source| source.id.clone())))
}

/// O porquê da situação da fonte escolhida; sem nenhuma, o que é tudo isto.
fn explain(dialog: HWND) {
    let detail = selected(dialog, ID_LIST).and_then(|at| SOURCES.with_borrow(|sources| sources.get(at).map(|source| outside::status(source).1)));
    let text = detail.filter(|detail| !detail.is_empty()).unwrap_or_else(note);
    // O detalhe é o mesmo da lista de sensores, onde começa com minúscula.
    let text = tr(&text);
    let mut rest = text.chars();
    let text: String = rest.next().into_iter().flat_map(char::to_uppercase).chain(rest).collect();
    ui::set_text(dialog, ID_NOTE, &text);
}

fn buttons(dialog: HWND) {
    let some = selected(dialog, ID_LIST).is_some();
    for id in [ID_EDIT, ID_REMOVE, ID_ICON, ID_POPUP] {
        // Um botão cinza com o foco deixaria o teclado sem resposta.
        if !some && let (Ok(button), Ok(list)) = (ui::item(dialog, id), ui::item(dialog, ID_LIST)) && unsafe { GetFocus() } == button {
            let _ = unsafe { SetFocus(Some(list)) };
        }
        enable(dialog, id, some);
    }
}

/// Grava o que está na lista e põe tudo em dia com ela.
fn save() {
    let sources = SOURCES.with_borrow(Clone::clone);
    with_app(|app| {
        let renames = outside::renames(&outside::load(&app.store), &sources);
        outside::save(&mut app.store, sources);
        if !renames.is_empty() {
            outside::rename(&mut app.store, &renames);
            app.settings = crate::settings::PopupSettings::load(&app.store);
            if let Some(window) = app.window.as_mut() {
                window.perf.layout = crate::perf::Layout::load(&app.store);
            }
            crate::sensors::load_rules(&app.store);
        }
        app.metrics.sensors.forget_outside();
        app.refresh_icons();
        app.redraw_outside();
    });
    refresh();
    crate::window::reload_table();
}

/// A fonte que a caixa dela devolve: uma nova ou a mesma, mudada.
fn put(source: Source) {
    let at = SOURCES.with_borrow_mut(|sources| match sources.iter().position(|known| known.id == source.id) {
        Some(at) => {
            sources[at] = source;
            at
        }
        None => {
            sources.push(source);
            sources.len() - 1
        }
    });
    save();
    if let Ok(list) = ui::item(HWND(OPEN.get() as *mut c_void), ID_LIST) {
        state(list, at, LVIS_SELECTED.0 | LVIS_FOCUSED.0, LVIS_SELECTED.0 | LVIS_FOCUSED.0);
    }
}

fn remove(dialog: HWND) {
    let Some(at) = selected(dialog, ID_LIST) else { return };
    let Some(name) = SOURCES.with_borrow(|sources| sources.get(at).map(|source| source.name.clone())) else { return };
    let question = format!("Remover {name}? Os sensores dela saem das listas e do popup, e o ícone, da bandeja.");
    if unsafe { MessageBoxW(Some(dialog), PCWSTR(localized(&question).as_ptr()), w!("Explore your System"), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) } != IDYES {
        return;
    }
    SOURCES.with_borrow_mut(|sources| {
        if at < sources.len() {
            sources.remove(at);
        }
    });
    save();
    buttons(dialog);
}

/// Abre o cadastro de uma fonte, pelo ícone dela.
pub fn open_source(owner: HWND, id: &str) {
    open(owner);
    let dialog = HWND(OPEN.get() as *mut c_void);
    let Some((at, source)) = SOURCES.with_borrow(|sources| sources.iter().enumerate().find(|(_, source)| source.id == id).map(|(at, source)| (at, source.clone()))) else { return };
    if let Ok(list) = ui::item(dialog, ID_LIST) {
        state(list, at, LVIS_SELECTED.0 | LVIS_FOCUSED.0, LVIS_SELECTED.0 | LVIS_FOCUSED.0);
        edit(dialog, source, false);
    }
}

/// Passa a consultar uma fonte ou deixa de consultá-la; o cadastro e as escolhas ficam.
pub fn set_polled(id: &str, on: bool) {
    // Com a lista aberta, é ela que se muda: fechada, a que está gravada.
    if !is_open() {
        SOURCES.set(with_app(|app| outside::load(&app.store)).unwrap_or_default());
    }
    let changed = SOURCES.with_borrow_mut(|sources| sources.iter_mut().find(|source| source.id == id).is_some_and(|source| std::mem::replace(&mut source.on, on) != on));
    if changed {
        save();
    }
}

fn edit_selected(dialog: HWND) {
    if let Some(source) = selected(dialog, ID_LIST).and_then(|at| SOURCES.with_borrow(|sources| sources.get(at).cloned())) {
        edit(dialog, source, false);
    }
}

extern "system" fn list_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_ADD => {
                    if let Some(at) = button_menu(hwnd, ID_ADD, &PROTOCOLS.map(|(.., title)| title)) {
                        edit(hwnd, Source::new(PROTOCOLS[at].0), true);
                    }
                }
                ID_EDIT => edit_selected(hwnd),
                ID_REMOVE => remove(hwnd),
                ID_NOW => outside::hurry(),
                ID_ICON => {
                    if let Some(id) = chosen(hwnd) {
                        trayicons::set_shown(&Slot::source(&id), checked(hwnd, ID_ICON));
                    }
                }
                ID_POPUP => {
                    if let Some(id) = chosen(hwnd) {
                        trayicons::set_popup(&id, checked(hwnd, ID_POPUP));
                    }
                }
                ID_CANCEL => close(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa com NMHDR; o código
            // diz qual é o resto dela.
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            match header.code {
                _ if header.idFrom != ID_LIST => {}
                LVN_ITEMCHANGED => {
                    let tick = tick_of(unsafe { &*(lparam.0 as *const NMLISTVIEW) });
                    let changed = tick.is_some_and(|(at, on)| SOURCES.with_borrow_mut(|sources| sources.get_mut(at).is_some_and(|source| std::mem::replace(&mut source.on, on) != on)));
                    if changed {
                        save();
                    }
                    buttons(hwnd);
                    explain(hwnd);
                    boxes(hwnd);
                }
                LVN_KEYDOWN if unsafe { &*(lparam.0 as *const NMLVKEYDOWN) }.wVKey == VK_DELETE.0 => remove(hwnd),
                NM_DBLCLK => edit_selected(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(list) = ui::item(hwnd, ID_LIST) {
                ui::remember_widths(list, KEY, COLUMNS.len());
            }
            ui::forget(hwnd);
            OPEN.set(0);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

// --- Uma fonte -------------------------------------------------------------------------------------

const ID_NAME: usize = 20;
const ID_ADDRESS: usize = 21;
const ID_CITIES: usize = 22;
const ID_FOLLOW: usize = 23;
const ID_USER: usize = 24;
const ID_SECRET: usize = 25;
const ID_MODE: usize = 26;
const ID_EVERY: usize = 27;
const ID_ITEMS: usize = 28;
const ID_SEARCH: usize = 29;
const ID_HAND: usize = 30;
const ID_CHANGE: usize = 31;
const ID_STATUS: usize = 32;
const ID_TRAY: usize = 33;
const ID_CREDIT: usize = 34;
const ID_IN_POPUP: usize = 35;

const SOURCE_WIDTH: i32 = 660;
const FIELD: i32 = 150;
const ITEMS_KEY: &str = "outsideitems";
const ITEM_COLUMNS: [(&str, i32); 4] = [("Sensor", 220), ("Medida", 110), ("Valor agora", 110), ("Onde está", 150)];

/// A resposta de uma procura, para a caixa que a pediu.
enum Answer {
    Cities(Result<Vec<(String, String)>, String>),
    Here(Result<String, String>),
    Items(Result<Vec<Found>, String>),
}
const WM_DONE: u32 = WM_APP + 30;
static ANSWERS: Mutex<Vec<(usize, Answer)>> = Mutex::new(Vec::new());

/// Uma linha da lista de sensores da fonte.
#[derive(Clone)]
struct Line {
    on: bool,
    item: Item,
    raw: Option<Raw>,
}

struct Editing {
    dialog: isize,
    source: Source,
    fresh: bool,
    lines: Vec<Line>,
    /// As cidades da lista, na ordem dela.
    cities: Vec<(String, String)>,
    /// O número da procura em curso (0 = nenhuma): uma resposta de outra não interessa mais.
    ticket: usize,
}

thread_local! {
    static EDITING: RefCell<Option<Editing>> = const { RefCell::new(None) };
    static TICKETS: Cell<usize> = const { Cell::new(0) };
}

fn editing<T>(work: impl FnOnce(&mut Editing) -> T) -> Option<T> {
    EDITING.with_borrow_mut(|editing| editing.as_mut().map(work))
}

fn edit(owner: HWND, source: Source, fresh: bool) {
    if let Some(dialog) = editing(|editing| editing.dialog) {
        let _ = unsafe { SetForegroundWindow(HWND(dialog as *mut c_void)) };
        return;
    }
    let protocol = source.protocol;
    // Tudo o que está em cima da lista, para saber a altura da caixa.
    let above = match protocol {
        Protocol::Weather => 238,
        Protocol::Snmp => 214,
        Protocol::Mqtt => 184,
        Protocol::Web => 214,
    };
    let height = above + 22 + 180 + 34 + 42 + 48 + 44;
    let title = match protocol {
        Protocol::Weather => "Clima",
        Protocol::Snmp => "Aparelho da rede (SNMP)",
        Protocol::Mqtt => "Servidor MQTT",
        Protocol::Web => "Endereço web (JSON)",
    };
    let Ok(d) = Dialog::create(w!("ExploreYourSystemOutsideSource"), title, source_proc, SOURCE_WIDTH, height, Some(owner), false) else { return };
    let wide_field = SOURCE_WIDTH - 16 - FIELD;
    let mut y = 12;
    let label = |text: &str, y: i32| {
        d.add(w!("STATIC"), text, 0, PLAIN, 0, 16, y + 3, FIELD - 20, 18);
    };
    let field = |id: usize, text: &str, y: i32, width: i32, extra: u32| d.add(w!("EDIT"), text, EDIT | extra, WS_EX_CLIENTEDGE, id, FIELD, y, width, 23);
    let combo = |id: usize, y: i32, width: i32, items: &[&str], selected: usize| unsafe {
        let control = d.add(w!("COMBOBOX"), "", DROP, PLAIN, id, FIELD, y, width, 260);
        items.iter().for_each(|text| {
            send(control, CB_ADDSTRING, 0, localized(text).as_ptr() as isize);
        });
        send(control, CB_SETCURSEL, selected.min(items.len() - 1), 0);
    };
    label("Nome:", y);
    field(ID_NAME, &source.name, y, wide_field, WS_GROUP.0);
    y += 30;
    let note = match protocol {
        Protocol::Weather => {
            label("Lugar:", y);
            let place = d.add(w!("COMBOBOX"), "", WS_TABSTOP.0 | WS_VSCROLL.0 | (CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32, PLAIN, ID_ADDRESS, FIELD, y, wide_field - 158, 260);
            let _ = unsafe { SetWindowTextW(place, PCWSTR(wide(&source.address).as_ptr())) };
            d.add(w!("BUTTON"), "Procurar a cidade", BUTTON, PLAIN, ID_CITIES, SOURCE_WIDTH - 16 - 150, y - 1, 150, 26);
            y += 30;
            let follow = d.add(w!("BUTTON"), "Onde este computador está, pela localização do Windows", CHECK, PLAIN, ID_FOLLOW, FIELD, y, wide_field, 20);
            unsafe { send(follow, BM_SETCHECK, (source.place == weather::FOLLOW) as usize, 0) };
            y += 26;
            label("Serviço:", y);
            let services: Vec<&str> = std::iter::once(weather::AUTOMATIC).chain(weather::SERVICES.iter().map(|service| service.name)).collect();
            combo(ID_MODE, y, wide_field, &services, source.mode as usize);
            y += 28;
            d.add(w!("STATIC"), "", 0, PLAIN, ID_CREDIT, FIELD, y, wide_field, 32);
            y += 36;
            "Vai para o serviço só a posição do lugar, arredondada para perto de um quilômetro. São gratuitos e sem cadastro."
        }
        Protocol::Snmp => {
            label("Endereço:", y);
            field(ID_ADDRESS, &source.address, y, wide_field, 0);
            y += 30;
            label("Comunidade:", y);
            field(ID_SECRET, &source.secret, y, 180, 0);
            y += 30;
            label("Versão:", y);
            combo(ID_MODE, y, 180, &["2c", "1 (aparelhos antigos)"], source.mode as usize);
            y += 28;
            "Roteadores, nobreaks de rede, impressoras, NAS: o SNMP costuma vir desligado neles. A comunidade é a senha de leitura (\"public\", se vazia) e viaja sem cifra."
        }
        Protocol::Mqtt => {
            label("Servidor:", y);
            field(ID_ADDRESS, &source.address, y, wide_field, 0);
            y += 30;
            label("Usuário e senha:", y);
            field(ID_USER, &source.user, y, 180, 0);
            let half = d.add(w!("EDIT"), &source.secret, EDIT | ES_PASSWORD as u32, WS_EX_CLIENTEDGE, ID_SECRET, FIELD + 188, y, 180, 23);
            debug_assert!(!half.is_invalid() || crate::window::OFFSCREEN.load(std::sync::atomic::Ordering::Relaxed));
            y += 30;
            label("Segurança:", y);
            combo(ID_MODE, y, wide_field, &["Sem cifra (dentro de casa)", "Cifrada (TLS)", "Cifrada (TLS), aceitando o certificado do próprio aparelho"], source.mode as usize);
            y += 28;
            "O programa só escuta os tópicos marcados, nunca publica. Procurar escuta todos por seis segundos: aparece o que passar, e o que o servidor guarda."
        }
        Protocol::Web => {
            label("Endereço:", y);
            field(ID_ADDRESS, if source.address.is_empty() { "http://" } else { &source.address }, y, wide_field, 0);
            y += 30;
            label("Usuário e senha:", y);
            field(ID_USER, &source.user, y, 180, 0);
            d.add(w!("EDIT"), &source.secret, EDIT | ES_PASSWORD as u32, WS_EX_CLIENTEDGE, ID_SECRET, FIELD + 188, y, 180, 23);
            y += 30;
            label("Certificado:", y);
            combo(ID_MODE, y, wide_field, &["O Windows tem de confiar nele", "Aceitar o do próprio aparelho"], if source.mode == outside::ANY_CERTIFICATE { 1 } else { 0 });
            y += 28;
            "Uma página que responda em JSON ou só com um número. Sem usuário, a senha vai como chave de acesso (Bearer). Prefira https:// quando houver senha."
        }
    };
    if protocol != Protocol::Mqtt {
        y += 2;
        label("Ler a cada:", y);
        let paces = paces(protocol);
        let names: Vec<&str> = paces.iter().map(|(name, _)| *name).collect();
        combo(ID_EVERY, y, 180, &names, paces.iter().position(|(_, seconds)| *seconds >= source.every).unwrap_or(names.len() - 1));
        y += 28;
    }
    d.add(w!("STATIC"), note, 0, PLAIN, 0, 16, y + 2, SOURCE_WIDTH - 32, above - y - 8);
    y = above;
    let heading = d.add(w!("STATIC"), "Sensores: marque os que quer ver", 0, PLAIN, 0, 16, y, SOURCE_WIDTH - 32, 18);
    ui::fit_font(heading, d.dpi, true);
    y += 22;
    let list = d.add(WC_LISTVIEWW, "", LIST | LVS_SINGLESEL, WS_EX_CLIENTEDGE, ID_ITEMS, 16, y, SOURCE_WIDTH - 32, 174);
    columns(&d, list, &ITEM_COLUMNS, ITEMS_KEY, true);
    y += 180;
    d.add(w!("BUTTON"), "Procurar o que há", BUTTON | WS_GROUP.0, PLAIN, ID_SEARCH, 16, y, 150, 26);
    if protocol != Protocol::Weather {
        d.add(w!("BUTTON"), "Acrescentar à mão…", BUTTON, PLAIN, ID_HAND, 172, y, 150, 26);
    }
    d.add(w!("BUTTON"), "Nome, medida e conta…", BUTTON, PLAIN, ID_CHANGE, if protocol == Protocol::Weather { 172 } else { 328 }, y, 170, 26);
    y += 34;
    d.add(w!("STATIC"), "", 0, PLAIN, ID_STATUS, 16, y, SOURCE_WIDTH - 32, 36);
    y += 42;
    // Quem cadastra quer ver: a fonte nova já vem marcada.
    let (icon, popup) = if fresh { (true, true) } else { places(&source.id) };
    for (id, text, on) in [(ID_TRAY, ICON_LABEL, icon), (ID_IN_POPUP, "Mostrar no popup", popup)] {
        let control = d.add(w!("BUTTON"), text, CHECK, PLAIN, id, 16, y, SOURCE_WIDTH - 32, 20);
        unsafe { send(control, BM_SETCHECK, on as usize, 0) };
        y += 22;
    }
    d.add(w!("BUTTON"), "OK", WS_TABSTOP.0 | WS_GROUP.0 | BS_DEFPUSHBUTTON as u32, PLAIN, ID_OK, SOURCE_WIDTH - 16 - 86 - 8 - 86, height - 38, 86, 26);
    d.add(w!("BUTTON"), "Cancelar", BUTTON, PLAIN, ID_CANCEL, SOURCE_WIDTH - 16 - 86, height - 38, 86, 26);

    let lines: Vec<Line> = source.items.iter().map(|item| Line { on: true, item: item.clone(), raw: None }).collect();
    let search = !lines.is_empty();
    EDITING.set(Some(Editing { dialog: d.hwnd.0 as isize, source, fresh, lines, cities: Vec::new(), ticket: 0 }));
    credit(d.hwnd);
    follow(d.hwnd);
    show_lines(d.hwnd, None);
    if fresh {
        ui::set_text(d.hwnd, ID_STATUS, first_step(protocol));
    }
    d.show();
    if let Ok(control) = ui::item(d.hwnd, if fresh { ID_ADDRESS } else { ID_NAME }) {
        let _ = unsafe { SetFocus(Some(control)) };
    }
    // Uma fonte já cadastrada mostra logo o valor de cada um; o MQTT, só quando se pede.
    if search && protocol != Protocol::Mqtt {
        look(d.hwnd);
    }
}

fn first_step(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Weather => "Escreva a cidade e use \"Procurar a cidade\", ou marque a localização do Windows.",
        _ => "Escreva o endereço e use \"Procurar o que há\".",
    }
}

/// Os intervalos que servem: os serviços de clima não se consultam a cada minuto.
fn paces(protocol: Protocol) -> &'static [(&'static str, u32)] {
    let from = if protocol == Protocol::Weather { PACES.iter().position(|(_, seconds)| *seconds >= outside::LEAST_WEATHER).unwrap_or(0) } else { 0 };
    &PACES[from..]
}

/// De quem são os dados do serviço de clima escolhido.
fn credit(dialog: HWND) {
    let text = match picked(dialog, ID_MODE).and_then(|at| at.checked_sub(1)).and_then(|at| weather::SERVICES.get(at)) {
        Some(service) => service.note,
        None => "Open-Meteo.com (CC BY 4.0), wttr.in e 7timer.info, nesta ordem: se um não responde, vai o seguinte.",
    };
    ui::set_text(dialog, ID_CREDIT, text);
}

/// Com a localização do Windows, o lugar não se escreve.
fn follow(dialog: HWND) {
    let follow = checked(dialog, ID_FOLLOW);
    enable(dialog, ID_CITIES, !follow);
    if editing(|editing| editing.source.protocol) == Some(Protocol::Weather) {
        enable(dialog, ID_ADDRESS, !follow);
    }
}

/// O que está nos campos, por cima do que a fonte já era.
fn gathered(dialog: HWND) -> Option<Source> {
    let mut source = editing(|editing| editing.source.clone())?;
    source.name = outside::clean(&text_of(dialog, ID_NAME));
    let address = text_of(dialog, ID_ADDRESS);
    source.address = if address == "http://" { String::new() } else { address };
    (source.user, source.secret) = (text_of(dialog, ID_USER), text_of(dialog, ID_SECRET));
    let mode = picked(dialog, ID_MODE).unwrap_or(0) as u8;
    source.mode = if source.protocol == Protocol::Web && mode == 1 { outside::ANY_CERTIFICATE } else { mode };
    if let Some((_, seconds)) = picked(dialog, ID_EVERY).and_then(|at| paces(source.protocol).get(at)) {
        source.every = *seconds;
    }
    if source.protocol == Protocol::Weather && checked(dialog, ID_FOLLOW) {
        source.place = weather::FOLLOW.to_string();
    } else if source.place == weather::FOLLOW {
        source.place.clear();
    }
    Some(source)
}

/// O que falta para se poder perguntar à fonte.
fn missing(source: &Source) -> Option<&'static str> {
    match source.protocol {
        Protocol::Weather if source.place.is_empty() => Some("Escolha antes o lugar: escreva a cidade e use \"Procurar a cidade\"."),
        Protocol::Weather => None,
        _ if source.address.is_empty() => Some("Escreva antes o endereço."),
        _ => None,
    }
}

/// Faz algo demorado fora da thread da interface; a resposta chega por `WM_DONE`.
fn ask(dialog: HWND, status: &str, work: impl FnOnce() -> Answer + Send + 'static) {
    let ticket = TICKETS.get() + 1;
    TICKETS.set(ticket);
    editing(|editing| editing.ticket = ticket);
    ui::set_text(dialog, ID_STATUS, status);
    let target = dialog.0 as isize;
    std::thread::spawn(move || {
        let answer = work();
        ANSWERS.lock().unwrap_or_else(|poison| poison.into_inner()).push((ticket, answer));
        let _ = unsafe { PostMessageW(Some(HWND(target as *mut c_void)), WM_DONE, WPARAM(ticket), LPARAM(0)) };
    });
}

/// Procura os sensores que a fonte oferece.
fn look(dialog: HWND) {
    let Some(source) = gathered(dialog) else { return };
    if let Some(missing) = missing(&source) {
        return warn(dialog, missing);
    }
    let status = if source.protocol == Protocol::Mqtt { "Escutando por seis segundos…" } else { "Procurando…" };
    ask(dialog, status, move || Answer::Items(outside::discover(&source)));
}

fn answered(dialog: HWND, ticket: usize) {
    let answer = {
        let mut answers = ANSWERS.lock().unwrap_or_else(|poison| poison.into_inner());
        let found = answers.iter().position(|(known, _)| *known == ticket);
        found.map(|at| answers.swap_remove(at).1)
    };
    let Some(answer) = answer.filter(|_| editing(|editing| std::mem::take(&mut editing.ticket) == ticket) == Some(true)) else { return };
    let failed = |error: &str| ui::set_text(dialog, ID_STATUS, &format!("Não deu certo: {error}."));
    match answer {
        Answer::Cities(Err(error)) | Answer::Here(Err(error)) | Answer::Items(Err(error)) if editing(|editing| editing.source.place == weather::FOLLOW) != Some(true) || error.is_empty() => failed(&error),
        Answer::Cities(Err(error)) | Answer::Items(Err(error)) => failed(&error),
        Answer::Here(Err(error)) => {
            failed(&error);
            uncheck_follow(dialog);
            offer_settings(dialog);
        }
        Answer::Here(Ok(_)) => look(dialog),
        Answer::Cities(Ok(list)) if list.is_empty() => ui::set_text(dialog, ID_STATUS, "Nenhum lugar com este nome. Escreva só o nome da cidade."),
        Answer::Cities(Ok(list)) => {
            let Ok(combo) = ui::item(dialog, ID_ADDRESS) else { return };
            unsafe {
                send(combo, CB_RESETCONTENT, 0, 0);
                list.iter().for_each(|(name, _)| {
                    send(combo, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
                });
                send(combo, CB_SETDROPPEDWIDTH, 420, 0);
            }
            let one = list.len() == 1;
            editing(|editing| editing.cities = list);
            unsafe { send(combo, CB_SETCURSEL, 0, 0) };
            choose_city(dialog);
            if !one {
                // Há várias cidades com o mesmo nome: a lista aberta mostra que se pode trocar.
                let _ = unsafe { SetFocus(Some(combo)) };
                unsafe { send(combo, CB_SHOWDROPDOWN, 1, 0) };
            }
        }
        Answer::Items(Ok(list)) => {
            let count = list.len();
            merge(dialog, list);
            ui::set_text(dialog, ID_STATUS, if count == 0 { "Respondeu, mas sem nada que sirva de sensor." } else { "Marque os sensores que quer ver e confirme com OK." });
        }
    }
}

fn uncheck_follow(dialog: HWND) {
    if let Ok(control) = ui::item(dialog, ID_FOLLOW) {
        unsafe { send(control, BM_SETCHECK, 0, 0) };
    }
    editing(|editing| editing.source.place.clear());
    follow(dialog);
}

/// O Windows não disse onde está: do 10 em diante, a permissão fica nas Configurações dele.
fn offer_settings(dialog: HWND) {
    if crate::compat::build() < 10240 {
        return;
    }
    let text = "O Windows não informou onde o computador está. A localização pode estar desligada nas Configurações dele, ou só para aplicativos da área de trabalho.\n\nAbrir as Configurações?";
    if unsafe { MessageBoxW(Some(dialog), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_YESNO | MB_ICONQUESTION) } == IDYES {
        unsafe { ShellExecuteW(Some(dialog), w!("open"), w!("ms-settings:privacy-location"), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    }
}

/// A cidade escolhida na lista passa a ser o lugar da fonte, e já se procura o tempo dela.
fn choose_city(dialog: HWND) {
    let Some(at) = picked(dialog, ID_ADDRESS) else { return };
    let chosen = editing(|editing| {
        let city = editing.cities.get(at).cloned()?;
        // O nome sugerido acompanha a cidade, a menos que a pessoa tenha dado o dela.
        let before = editing.source.address.split(',').next().unwrap_or("").to_string();
        (editing.source.address, editing.source.place) = city.clone();
        Some((city.0.split(',').next().unwrap_or("").to_string(), before))
    });
    let Some(Some((name, before))) = chosen else { return };
    let now = text_of(dialog, ID_NAME);
    if now.is_empty() || now == before {
        set_plain(dialog, ID_NAME, &name);
    }
    look(dialog);
}

/// Junta o que foi achado ao que já está na lista: os escolhidos ficam, com o valor de agora.
fn merge(dialog: HWND, found: Vec<Found>) {
    let select = selected(dialog, ID_ITEMS);
    editing(|editing| {
        editing.lines.iter_mut().for_each(|line| line.raw = None);
        // Os que se acharam antes e não se marcaram dão lugar aos de agora.
        editing.lines.retain(|line| line.on);
        let untouched = editing.fresh && editing.lines.is_empty();
        for found in found {
            match editing.lines.iter_mut().find(|line| line.item.place == found.place && line.item.inside == found.inside) {
                Some(line) => line.raw = Some(found.raw),
                None => {
                    let usual = editing.source.protocol == Protocol::Weather && untouched && weather::usual(&found.place);
                    editing.lines.push(Line { on: usual, item: Item::from(&found), raw: Some(found.raw) });
                }
            }
        }
    });
    show_lines(dialog, select);
}

fn cells(protocol: Protocol, line: &Line) -> Vec<String> {
    let value = line.raw.as_ref().map_or(String::new(), |raw| match line.item.reading(raw, "").value {
        crate::sensors::Value::Number(value) => line.item.kind.text(value),
        crate::sensors::Value::Text(text) => text,
    });
    let place = match protocol {
        // O lugar interno dos que o programa conhece não diz nada a ninguém.
        Protocol::Weather => String::new(),
        Protocol::Snmp if outside::parse_oid(&line.item.place).is_none() => String::new(),
        _ if line.item.inside.is_empty() => line.item.place.clone(),
        _ if line.item.place.is_empty() => line.item.inside.clone(),
        _ => format!("{} · {}", line.item.place, line.item.inside),
    };
    vec![line.item.name.clone(), line.item.kind.label().to_string(), value, place]
}

fn show_lines(dialog: HWND, select: Option<usize>) {
    let Ok(list) = ui::item(dialog, ID_ITEMS) else { return };
    let rows = editing(|editing| editing.lines.iter().map(|line| (line.on, cells(editing.source.protocol, line))).collect::<Vec<_>>()).unwrap_or_default();
    fill(list, &rows, select);
    enable(dialog, ID_CHANGE, select.is_some_and(|at| at < rows.len()));
}

/// Dois sensores com o mesmo nome e a mesma medida seriam um só: o segundo leva um número.
fn tell_apart(items: &mut [Item]) {
    for at in 1..items.len() {
        let (before, rest) = items.split_at_mut(at);
        let item = &mut rest[0];
        let base = item.name.clone();
        let mut number = 1;
        while before.iter().any(|known| known.kind == item.kind && known.name == item.name) {
            number += 1;
            item.name = format!("{base} ({number})");
        }
    }
}

fn accept(dialog: HWND) {
    let Some(mut source) = gathered(dialog) else { return };
    if let Some(missing) = missing(&source) {
        return warn(dialog, missing);
    }
    source.items = editing(|editing| editing.lines.iter().filter(|line| line.on).map(|line| line.item.clone()).collect()).unwrap_or_default();
    if source.items.is_empty() {
        return warn(dialog, "Marque ao menos um sensor. Se a lista está vazia, use \"Procurar o que há\".");
    }
    tell_apart(&mut source.items);
    if source.name.is_empty() {
        source.name = match source.protocol {
            Protocol::Weather if source.place == weather::FOLLOW => tr("Clima daqui").into_owned(),
            Protocol::Weather => outside::clean(source.address.split(',').next().unwrap_or("")),
            _ => outside::clean(source.address.split("://").last().unwrap_or("").split('/').next().unwrap_or("")),
        };
    }
    let (icon, popup, id) = (checked(dialog, ID_TRAY), checked(dialog, ID_IN_POPUP), source.id.clone());
    close(dialog);
    // Só o que mudou: mostrar a primeira fonte liga também a parte delas no popup.
    let before = places(&id);
    let known = SOURCES.with_borrow(|sources| sources.iter().any(|source| source.id == id));
    put(source);
    if !known || before.0 != icon {
        trayicons::set_shown(&Slot::source(&id), icon);
    }
    if !known || before.1 != popup {
        trayicons::set_popup(&id, popup);
    }
}

extern "system" fn source_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let code = (wparam.0 >> 16) as u32;
            match wparam.0 & 0xFFFF {
                ID_OK => {
                    // Enter no campo do lugar procura a cidade: é o que se espera dele.
                    let typing = unsafe { GetFocus() };
                    let place = ui::item(hwnd, ID_ADDRESS).is_ok_and(|combo| typing != combo && unsafe { windows::Win32::UI::WindowsAndMessaging::IsChild(combo, typing) }.as_bool());
                    if place && editing(|editing| editing.source.place.is_empty()) == Some(true) { search_city(hwnd) } else { accept(hwnd) }
                }
                ID_CANCEL => close(hwnd),
                ID_CITIES => search_city(hwnd),
                ID_ADDRESS if code == CBN_SELCHANGE && editing(|editing| !editing.cities.is_empty()) == Some(true) => choose_city(hwnd),
                // Outro nome escrito: a posição guardada já não é a deste lugar.
                ID_ADDRESS if code == CBN_EDITCHANGE => {
                    editing(|editing| {
                        if editing.source.protocol == Protocol::Weather {
                            editing.source.place.clear();
                        }
                    });
                }
                ID_FOLLOW if code == BN_CLICKED => {
                    follow(hwnd);
                    if checked(hwnd, ID_FOLLOW) {
                        editing(|editing| editing.source.place = weather::FOLLOW.to_string());
                        let owner = hwnd.0 as isize;
                        ask(hwnd, "Perguntando ao Windows onde o computador está…", move || Answer::Here(weather::here(Some(HWND(owner as *mut c_void)))));
                    } else {
                        editing(|editing| editing.source.place.clear());
                    }
                }
                ID_MODE if code == CBN_SELCHANGE => credit(hwnd),
                ID_SEARCH => look(hwnd),
                ID_HAND => {
                    if let Some(protocol) = editing(|editing| editing.source.protocol) {
                        change(hwnd, None, Item { place: String::new(), inside: String::new(), name: String::new(), kind: Kind::Plain, factor: 1.0, offset: 0.0 }, None, protocol);
                    }
                }
                ID_CHANGE => change_selected(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DONE => {
            answered(hwnd, wparam.0);
            LRESULT(0)
        }
        WM_NOTIFY => {
            // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa com NMHDR.
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            match header.code {
                _ if header.idFrom != ID_ITEMS => {}
                LVN_ITEMCHANGED => {
                    // A lista avisa também enquanto é feita, com o estado emprestado: daí o `ticked`.
                    let tick = tick_of(unsafe { &*(lparam.0 as *const NMLISTVIEW) });
                    if let Some((at, _)) = tick {
                        let on = ticked(header.hwndFrom, at);
                        EDITING.with(|editing| {
                            if let Ok(mut editing) = editing.try_borrow_mut()
                                && let Some(line) = editing.as_mut().and_then(|editing| editing.lines.get_mut(at))
                            {
                                line.on = on;
                            }
                        });
                    }
                    enable(hwnd, ID_CHANGE, selected(hwnd, ID_ITEMS).is_some());
                }
                NM_DBLCLK => change_selected(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(list) = ui::item(hwnd, ID_ITEMS) {
                ui::remember_widths(list, ITEMS_KEY, ITEM_COLUMNS.len());
            }
            ui::forget(hwnd);
            EDITING.set(None);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn search_city(dialog: HWND) {
    let name = text_of(dialog, ID_ADDRESS);
    // "Campinas, São Paulo, Brasil" foi escrito pela lista: procura-se pelo nome.
    let name = name.split(',').next().unwrap_or("").trim().to_string();
    if name.chars().count() < 2 {
        return warn(dialog, "Escreva o nome da cidade.");
    }
    ask(dialog, "Procurando a cidade…", move || Answer::Cities(weather::cities(&name)));
}

// --- Um sensor --------------------------------------------------------------------------------------

const ID_ITEM_NAME: usize = 40;
const ID_KIND: usize = 41;
const ID_FACTOR: usize = 42;
const ID_OFFSET: usize = 43;
const ID_PLACE: usize = 44;
const ID_INSIDE: usize = 45;
const ITEM_WIDTH: i32 = 480;

struct Changing {
    dialog: isize,
    owner: isize,
    at: Option<usize>,
    item: Item,
    raw: Option<Raw>,
    protocol: Protocol,
}

thread_local! {
    static CHANGING: RefCell<Option<Changing>> = const { RefCell::new(None) };
}

fn change_selected(dialog: HWND) {
    let Some(at) = selected(dialog, ID_ITEMS) else { return };
    if let Some(Some((line, protocol))) = editing(|editing| Some((editing.lines.get(at)?.clone(), editing.source.protocol))) {
        change(dialog, Some(at), line.item, line.raw, protocol);
    }
}

/// Um número como a pessoa escreve, com vírgula.
fn write_number(value: f64) -> String {
    value.to_string().replace('.', ",")
}

fn change(owner: HWND, at: Option<usize>, item: Item, raw: Option<Raw>, protocol: Protocol) {
    if let Some(dialog) = CHANGING.with_borrow(|changing| changing.as_ref().map(|changing| changing.dialog)) {
        let _ = unsafe { SetForegroundWindow(HWND(dialog as *mut c_void)) };
        return;
    }
    // Onde está: só no que a pessoa escreveu (ou vai escrever), não no que o programa já conhece.
    let place = match protocol {
        Protocol::Weather => None,
        Protocol::Snmp if at.is_some() && outside::parse_oid(&item.place).is_none() => None,
        Protocol::Snmp => Some("Número (OID):"),
        Protocol::Mqtt => Some("Tópico:"),
        Protocol::Web => None,
    };
    let inside = matches!(protocol, Protocol::Mqtt | Protocol::Web);
    let height = 12 + 30 * (4 + place.is_some() as i32 + inside as i32) + if inside { 36 } else { 0 } + 72 + 44;
    let Ok(d) = Dialog::create(w!("ExploreYourSystemOutsideItem"), "Sensor externo", item_proc, ITEM_WIDTH, height, Some(owner), false) else { return };
    let mut y = 12;
    let row = |text: &str, y: i32| {
        d.add(w!("STATIC"), text, 0, PLAIN, 0, 16, y + 3, 138, 18);
    };
    let edit = |id: usize, text: &str, y: i32, width: i32| d.add(w!("EDIT"), text, EDIT, WS_EX_CLIENTEDGE, id, 158, y, width, 23);
    let full = ITEM_WIDTH - 16 - 158;
    row("Nome:", y);
    edit(ID_ITEM_NAME, &tr(&item.name), y, full);
    y += 30;
    if let Some(text) = place {
        row(text, y);
        edit(ID_PLACE, &item.place, y, full);
        y += 30;
    }
    if inside {
        row("Caminho no JSON:", y);
        edit(ID_INSIDE, &item.inside, y, full);
        d.add(w!("STATIC"), "Vazio, se a resposta é só o valor. Senão, os nomes com pontos: sala.temperatura, ou lista[0].valor", 0, PLAIN, 0, 158, y + 27, full, 32);
        y += 66;
    }
    row("Medida:", y);
    let combo = d.add(w!("COMBOBOX"), "", DROP, PLAIN, ID_KIND, 158, y, full, 300);
    for (kind, _, unit) in KINDS {
        let text = if unit.is_empty() { kind.label().to_string() } else { format!("{} ({unit})", kind.label()) };
        unsafe { send(combo, CB_ADDSTRING, 0, localized(&text).as_ptr() as isize) };
    }
    unsafe { send(combo, CB_SETCURSEL, KINDS.iter().position(|(kind, ..)| *kind == item.kind).unwrap_or(0), 0) };
    y += 30;
    row("Multiplicar por:", y);
    edit(ID_FACTOR, &write_number(item.factor), y, 100);
    y += 30;
    row("E somar:", y);
    edit(ID_OFFSET, &write_number(item.offset), y, 100);
    y += 32;
    d.add(w!("STATIC"), "A conta leva o número lido para a unidade da medida: de décimos para graus, multiplique por 0,1; de Fahrenheit, por 0,5556 e some −17,78. Trocar a medida começa os gráficos de novo.", 0, PLAIN, 0, 16, y, ITEM_WIDTH - 32, 66);
    d.add(w!("BUTTON"), "OK", WS_TABSTOP.0 | WS_GROUP.0 | BS_DEFPUSHBUTTON as u32, PLAIN, ID_OK, ITEM_WIDTH - 16 - 86 - 8 - 86, height - 38, 86, 26);
    d.add(w!("BUTTON"), "Cancelar", BUTTON, PLAIN, ID_CANCEL, ITEM_WIDTH - 16 - 86, height - 38, 86, 26);
    CHANGING.set(Some(Changing { dialog: d.hwnd.0 as isize, owner: owner.0 as isize, at, item, raw, protocol }));
    d.show();
}

/// "0,1", "-17.78" ou "−17,78".
fn read_number(text: &str) -> Option<f64> {
    text.trim().replace(',', ".").replace('−', "-").parse::<f64>().ok().filter(|value| value.is_finite())
}

fn accept_item(dialog: HWND) {
    let Some((at, mut item, raw, protocol, owner)) = CHANGING.with_borrow(|changing| changing.as_ref().map(|c| (c.at, c.item.clone(), c.raw.clone(), c.protocol, c.owner))) else { return };
    let before = (item.place.clone(), item.inside.clone());
    if ui::item(dialog, ID_PLACE).is_ok() {
        item.place = text_of(dialog, ID_PLACE);
        match protocol {
            Protocol::Snmp => match outside::parse_oid(&item.place) {
                Some(oid) => item.place = oid.iter().map(u32::to_string).collect::<Vec<_>>().join("."),
                None => return warn(dialog, "O número (OID) é como 1.3.6.1.2.1.1.3.0: só algarismos e pontos."),
            },
            _ if !outside::plain_topic(&item.place) => return warn(dialog, "Escreva o tópico inteiro, sem os curingas + e #."),
            _ => {}
        }
    }
    if ui::item(dialog, ID_INSIDE).is_ok() {
        item.inside = text_of(dialog, ID_INSIDE);
    }
    let name = outside::clean(&text_of(dialog, ID_ITEM_NAME));
    // Na língua da pessoa, o nome mostrado é a tradução: sem mexer nele, fica o original.
    if name != tr(&item.name) || item.name.is_empty() {
        item.name = name;
    }
    if item.name.is_empty() {
        return warn(dialog, "Dê um nome ao sensor.");
    }
    if let Some((kind, ..)) = picked(dialog, ID_KIND).and_then(|at| KINDS.get(at)) {
        item.kind = *kind;
    }
    let (Some(factor), Some(offset)) = (read_number(&text_of(dialog, ID_FACTOR)), read_number(&text_of(dialog, ID_OFFSET))) else {
        return warn(dialog, "Escreva a conta só com números, como 0,1 ou −5.");
    };
    (item.factor, item.offset) = (factor, offset);
    let raw = raw.filter(|_| before == (item.place.clone(), item.inside.clone()));
    let owner = HWND(owner as *mut c_void);
    close(dialog);
    let place = editing(|editing| {
        let line = Line { on: true, item, raw };
        match at.filter(|at| *at < editing.lines.len()) {
            Some(at) => {
                editing.lines[at] = line;
                at
            }
            None => {
                // O que se escreve à mão vem primeiro: no fim de uma lista longa não se veria.
                editing.lines.insert(0, line);
                0
            }
        }
    });
    show_lines(owner, place);
}

extern "system" fn item_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_OK => accept_item(hwnd),
                ID_CANCEL => close(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            CHANGING.set(None);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nomes_repetidos_e_numeros() {
        let item = |name: &str, kind| Item { place: String::new(), inside: String::new(), name: name.into(), kind, factor: 1.0, offset: 0.0 };
        let mut items = [item("A", Kind::Plain), item("A", Kind::Plain), item("A", Kind::Power), item("A", Kind::Plain)];
        tell_apart(&mut items);
        assert_eq!(items.map(|item| item.name), ["A", "A (2)", "A", "A (3)"]);
        assert_eq!((read_number("0,1"), read_number("−17,78"), read_number("x"), read_number("inf")), (Some(0.1), Some(-17.78), None, None));
        assert_eq!(read_number(&write_number(-0.5)), Some(-0.5));
        assert_eq!(paces(Protocol::Weather)[0].1, outside::LEAST_WEATHER);
    }

    #[test]
    fn titulos_tem_traducao() {
        let catalog = include_str!("../idiomas/en.po");
        let kinds = KINDS.iter().map(|(kind, ..)| kind.label());
        let texts = COLUMNS.iter().chain(&ITEM_COLUMNS).map(|(title, _)| *title).chain(kinds).chain(PACES.iter().map(|(name, _)| *name)).chain([NOTE, UNCHECKED, LABEL, weather::AUTOMATIC]);
        for text in texts.chain(PROTOCOLS.iter().map(|(.., title)| *title).filter(|title| !matches!(*title, "SNMP" | "MQTT"))) {
            assert!(catalog.lines().any(|line| line == format!("msgid \"{text}\"")), "{text}");
        }
    }
}
