//! Diálogo "Limites do sensor": quando avisar de um sensor, no limite do
//! fabricante, num valor do usuário (para cima ou para baixo) ou nos dois; e
//! "Limites dos sensores", a árvore em que se escolhe o sensor.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::{NM_DBLCLK, NMHDR};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DefWindowProcW, DestroyWindow, ES_AUTOHSCROLL, ES_RIGHT, GWLP_USERDATA, GetWindowLongPtrW,
    GetWindowTextW, MB_ICONWARNING, MB_OK, MessageBoxW, PostMessageW, SetForegroundWindow, SetWindowLongPtrW, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_NOTIFY, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP,
};
use windows::core::{PCWSTR, w};

use crate::sensors::{self, Rule, Target, parse_number, write_number};
use crate::lang::localized;
use crate::ui::{self, Dialog, send};
use crate::{sensortree, with_app};

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_RESET: usize = 3;
const ID_MAKER: usize = 10;
/// Cada caixa, e o campo dela no número seguinte.
const ID_HIGH: usize = 11;
const ID_LOW: usize = 13;

const WIDTH: i32 = 430;
const HEIGHT: i32 = 246;

/// Abre o diálogo para o sensor da linha `key`.
pub fn open(owner: HWND, key: &str) {
    let Some(target) = with_app(|app| sensors::target(&app.metrics, key)).flatten() else {
        return warn(owner, "Este sensor não informa um número agora.");
    };
    let Ok(d) = Dialog::create(w!("ExploreYourSystemLimits"), "Limites do sensor", wndproc, WIDTH, HEIGHT, Some(owner), false) else {
        return;
    };
    let none = WINDOW_EX_STYLE(0);
    d.add(w!("STATIC"), &target.title, 0, none, 0, 16, 14, WIDTH - 32, 18);
    d.add(w!("STATIC"), &format!("Agora: {}", target.now), 0, none, 0, 16, 34, WIDTH - 32, 18);

    let check = WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32;
    let maker = match &target.maker {
        Some(limit) => format!("Avisar no limite do fabricante ({limit})"),
        None => "Limite do fabricante: este sensor não informa".to_string(),
    };
    let maker_box = d.add(w!("BUTTON"), &maker, check | WS_GROUP.0, none, ID_MAKER, 16, 64, WIDTH - 32, 20);
    unsafe {
        send(maker_box, BM_SETCHECK, (target.rule.maker && target.maker.is_some()) as usize, 0);
        let _ = EnableWindow(maker_box, target.maker.is_some());
    }
    for (id, y, text, value) in [(ID_HIGH, 92, "Avisar quando chegar a", target.rule.high), (ID_LOW, 120, "Avisar quando cair para", target.rule.low)] {
        let on = d.add(w!("BUTTON"), text, check, none, id, 16, y + 2, 190, 20);
        let edit = d.add(w!("EDIT"), &value.map(|value| write_number(value / target.scale)).unwrap_or_default(), WS_TABSTOP.0 | (ES_AUTOHSCROLL | ES_RIGHT) as u32, WS_EX_CLIENTEDGE, id + 1, 212, y, 80, 23);
        d.add(w!("STATIC"), target.unit, 0, none, 0, 300, y + 3, 60, 18);
        unsafe {
            send(on, BM_SETCHECK, value.is_some() as usize, 0);
            let _ = EnableWindow(edit, value.is_some());
        }
    }
    let note = if target.custom {
        "Este sensor tem limites próprios. \"Usar o padrão\" os apaga."
    } else if target.rule == Rule::default() {
        "Hoje este sensor não avisa."
    } else {
        "Hoje vale o padrão das Opções, aba Sensores."
    };
    d.add(w!("STATIC"), &format!("{note} O aviso vem se durar dez segundos, e no máximo a cada meia hora."), 0, none, 0, 16, 154, WIDTH - 32, 36);

    let y = HEIGHT - 40;
    let button = WS_TABSTOP.0 | BS_PUSHBUTTON as u32;
    let reset = d.add(w!("BUTTON"), "Usar o padrão", button | WS_GROUP.0, none, ID_RESET, 16, y, 110, 26);
    unsafe {
        let _ = EnableWindow(reset, target.custom);
    }
    d.add(w!("BUTTON"), "OK", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_OK, WIDTH - 16 - 86 - 8 - 86, y, 86, 26);
    d.add(w!("BUTTON"), "Cancelar", button, none, ID_CANCEL, WIDTH - 16 - 86, y, 86, 26);

    unsafe { SetWindowLongPtrW(d.hwnd, GWLP_USERDATA, Box::into_raw(Box::new(target)) as crate::compat::WindowLong) };
    d.show();
}

// --- Escolher o sensor --------------------------------------------------------------------

const ID_TREE: usize = 20;
const TREE_WIDTH: i32 = 460;
const TREE_HEIGHT: i32 = 440;

thread_local! {
    /// A caixa "Limites dos sensores", se está aberta.
    static CHOOSING: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

pub fn choosing() -> bool {
    CHOOSING.get() != 0
}

/// A árvore com todos os sensores e o limite de cada um: daqui se define
/// qualquer um, sem sair das Opções.
pub fn choose(owner: HWND) {
    if choosing() {
        unsafe {
            let _ = SetForegroundWindow(HWND(CHOOSING.get() as *mut _));
        }
        return;
    }
    let Ok(d) = Dialog::create(w!("ExploreYourSystemLimitList"), "Limites dos sensores", choose_proc, TREE_WIDTH, TREE_HEIGHT, Some(owner), false) else {
        return;
    };
    CHOOSING.set(d.hwnd.0 as isize);
    sensortree::add(&d, ID_TREE, (12, 12, TREE_WIDTH - 24, TREE_HEIGHT - 64), None);
    let y = TREE_HEIGHT - 38;
    let button = WS_TABSTOP.0 | BS_PUSHBUTTON as u32;
    d.add(w!("BUTTON"), "Definir limite…", WS_TABSTOP.0 | WS_GROUP.0 | BS_DEFPUSHBUTTON as u32, WINDOW_EX_STYLE(0), ID_OK, TREE_WIDTH - 12 - 86 - 8 - 130, y, 130, 26);
    d.add(w!("BUTTON"), "Fechar", button, WINDOW_EX_STYLE(0), ID_CANCEL, TREE_WIDTH - 12 - 86, y, 86, 26);
    d.show();
}

/// Um tique com a caixa aberta: os valores e os limites de agora.
pub fn tick() {
    if let Ok(tree) = ui::item(HWND(CHOOSING.get() as *mut _), ID_TREE) {
        sensortree::sync(tree);
    }
}

fn define_selected(hwnd: HWND) {
    match ui::item(hwnd, ID_TREE).ok().and_then(sensortree::selected) {
        Some(key) => open(hwnd, &key),
        None => warn(hwnd, "Selecione um sensor na lista."),
    }
}

extern "system" fn choose_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_OK => define_selected(hwnd),
                ID_CANCEL => close(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa com NMHDR.
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            // Duplo clique num sensor; num ramo, o Windows abre e fecha.
            if header.idFrom == ID_TREE && header.code == NM_DBLCLK && sensortree::selected(header.hwndFrom).is_some() {
                let _ = unsafe { PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(ID_OK), LPARAM(0)) };
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            CHOOSING.set(0);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn warn(owner: HWND, text: &str) {
    unsafe {
        MessageBoxW(Some(owner), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

fn state(hwnd: HWND) -> Option<&'static Target> {
    // SAFETY: o ponteiro foi posto por `open` e só é liberado em WM_DESTROY.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Target).as_ref() }
}

fn checked(hwnd: HWND, id: usize) -> bool {
    crate::ui::item(hwnd, id).is_ok_and(|control| unsafe { send(control, BM_GETCHECK, 0, 0) } == 1)
}

/// O valor de uma das caixas: `None` = desligada; erro = não é um número.
fn value(hwnd: HWND, id: usize, whole: bool) -> Result<Option<f32>, ()> {
    if !checked(hwnd, id) {
        return Ok(None);
    }
    let mut buffer = [0u16; 32];
    let edit = crate::ui::item(hwnd, id + 1).map_err(|_| ())?;
    let length = unsafe { GetWindowTextW(edit, &mut buffer) } as usize;
    parse_number(&String::from_utf16_lossy(&buffer[..length]), whole).map(Some).ok_or(())
}

fn accept(hwnd: HWND) {
    let Some(target) = state(hwnd) else { return };
    let scaled = |id: usize| value(hwnd, id, target.whole).map(|value| value.map(|value| value * target.scale));
    let (Ok(high), Ok(low)) = (scaled(ID_HIGH), scaled(ID_LOW)) else {
        return warn(hwnd, "Escreva o limite só com números, como 75 ou 62,5.");
    };
    if let (Some(high), Some(low)) = (high, low)
        && low >= high
    {
        return warn(hwnd, "O limite de baixo precisa ser menor que o de cima.");
    }
    // Sem o limite do fabricante agora, a escolha antiga é mantida.
    let maker = if target.maker.is_some() { checked(hwnd, ID_MAKER) } else { target.rule.maker };
    let rule = Rule { maker, low, high };
    // OK sem mudar nada não cria limites próprios.
    if rule != target.rule {
        save(target, Some(rule));
    }
    close(hwnd);
}

fn save(target: &Target, rule: Option<Rule>) {
    with_app(|app| {
        sensors::set_rule(&mut app.store, &target.key, rule);
        app.store.save();
    });
    crate::window::reload_table();
    tick();
}

fn close(hwnd: HWND) {
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_OK => accept(hwnd),
                ID_CANCEL => close(hwnd),
                ID_RESET => {
                    if let Some(target) = state(hwnd) {
                        save(target, None);
                    }
                    close(hwnd);
                }
                id @ (ID_HIGH | ID_LOW) if wparam.0 >> 16 == BN_CLICKED as usize => {
                    if let Ok(edit) = crate::ui::item(hwnd, id + 1) {
                        let _ = unsafe { EnableWindow(edit, checked(hwnd, id)) };
                    }
                }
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
            unsafe {
                let state = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Target;
                if !state.is_null() {
                    drop(Box::from_raw(state));
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
