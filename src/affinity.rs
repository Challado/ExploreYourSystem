//! Diálogo "Afinidade do processo": uma caixa por processador lógico, para
//! escolher de uma vez em quais o processo pode executar.


use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DefWindowProcW, DestroyWindow,
    GWLP_USERDATA, GetWindowLongPtrW, MB_ICONWARNING, MB_OK, MessageBoxW, SetWindowLongPtrW,
    WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WS_GROUP, WS_TABSTOP,
};
use windows::core::{PCWSTR, w};

use crate::process;
use crate::lang::localized;
use crate::ui::{self, Dialog, send};

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_ALL: usize = 3;
const ID_NONE: usize = 4;
/// Mais o número do processador lógico.
const ID_CPU: usize = 100;

/// Um texto que não cabe termina em reticências (`SS_ENDELLIPSIS`, do Windows).
const SS_ENDELLIPSIS: u32 = 0x4000;

/// Largura de uma caixa e quantas por linha.
const CELL: i32 = 78;
const PER_ROW: usize = 8;

enum Target {
    Process { pid: u32, create: i64, name: String },
    /// As escolhas permanentes de um ou mais programas, abertos ou não.
    Kept(Vec<crate::keep::Rule>),
}

/// De quem é a afinidade em edição. Fica guardado na própria janela.
struct State {
    target: Target,
    /// Processadores existentes na máquina.
    system: usize,
}

/// Abre o diálogo para o processo. Sem acesso à afinidade atual, avisa e desiste.
pub fn open(owner: HWND, pid: u32, create: i64, name: &str) {
    let Some((mask, system)) = process::affinity(pid) else {
        warn(owner, &format!("Não foi possível ler a afinidade de {name} (PID {pid}): acesso negado."));
        return;
    };
    let prompt = format!("Processadores em que {name} (PID {pid}) pode executar:");
    show(owner, &prompt, mask, State { target: Target::Process { pid, create, name: name.to_string() }, system });
}

/// Abre o diálogo para trocar escolhas permanentes; começa com os da primeira.
pub fn open_kept(owner: HWND, rules: Vec<crate::keep::Rule>) {
    let (Some(first), Some((_, system))) = (rules.first(), process::affinity(std::process::id())) else { return };
    let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
    let prompt = format!("Processadores permitidos para {}:", names.join(", "));
    let mask = first.value;
    show(owner, &prompt, mask, State { target: Target::Kept(rules), system });
}

fn show(owner: HWND, prompt: &str, mask: usize, state: State) {
    let system = state.system;
    let cpus: Vec<usize> = (0..usize::BITS as usize).filter(|cpu| system >> cpu & 1 == 1).collect();
    let columns = cpus.len().clamp(4, PER_ROW);
    let rows = cpus.len().div_ceil(columns) as i32;
    // Com poucos processadores, quem manda são os quatro botões.
    let width = (32 + columns as i32 * CELL).max(16 + 74 + 6 + 74 + 16 + 86 + 8 + 86 + 16);
    let height = 48 + rows * 24 + 58;

    let Ok(d) = Dialog::create(w!("ExploreYourSystemAffinity"), "Afinidade do processo", wndproc, width, height, Some(owner), false) else {
        return;
    };
    let none = WINDOW_EX_STYLE(0);
    d.add(w!("STATIC"), prompt, SS_ENDELLIPSIS, none, 0, 16, 14, width - 32, 20);

    for (i, &cpu) in cpus.iter().enumerate() {
        let (column, row) = ((i % columns) as i32, (i / columns) as i32);
        let group = if i == 0 { WS_GROUP.0 } else { 0 };
        let style = WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32 | group;
        let check = d.add(w!("BUTTON"), &format!("CPU {cpu}"), style, none, ID_CPU + cpu, 16 + column * CELL, 42 + row * 24, CELL - 4, 20);
        unsafe { send(check, BM_SETCHECK, mask >> cpu & 1, 0) };
    }

    let y = height - 40;
    let button = WS_TABSTOP.0 | BS_PUSHBUTTON as u32;
    d.add(w!("BUTTON"), "Todos", button | WS_GROUP.0, none, ID_ALL, 16, y, 74, 26);
    d.add(w!("BUTTON"), "Nenhum", button, none, ID_NONE, 96, y, 74, 26);
    d.add(w!("BUTTON"), "OK", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_OK, width - 16 - 86 - 8 - 86, y, 86, 26);
    d.add(w!("BUTTON"), "Cancelar", button, none, ID_CANCEL, width - 16 - 86, y, 86, 26);

    unsafe { SetWindowLongPtrW(d.hwnd, GWLP_USERDATA, Box::into_raw(Box::new(state)) as crate::compat::WindowLong) };
    d.show();
}

fn warn(owner: HWND, text: &str) {
    let text = localized(text);
    unsafe {
        MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

fn state(hwnd: HWND) -> Option<&'static State> {
    // SAFETY: o ponteiro foi posto por `open` e só é liberado em WM_DESTROY.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State).as_ref() }
}

fn each_cpu(hwnd: HWND, system: usize, mut f: impl FnMut(usize, HWND)) {
    for cpu in (0..usize::BITS as usize).filter(|cpu| system >> cpu & 1 == 1) {
        if let Ok(check) = crate::ui::item(hwnd, ID_CPU + cpu) {
            f(cpu, check);
        }
    }
}

fn accept(hwnd: HWND) {
    let Some(state) = state(hwnd) else { return };
    let mut mask = 0usize;
    each_cpu(hwnd, state.system, |cpu, check| {
        if unsafe { send(check, BM_GETCHECK, 0, 0) } == 1 {
            mask |= 1 << cpu;
        }
    });
    if mask == 0 {
        warn(hwnd, "Selecione pelo menos um processador.");
        return;
    }
    match &state.target {
        Target::Process { pid, create, name } => {
            if let Err(error) = process::set_affinity(*pid, *create, mask) {
                warn(hwnd, &format!("Não foi possível alterar a afinidade de {name} (PID {pid}).\n\n{}", error.message()));
                return;
            }
            // Com a afinidade permanente ligada, a regra acompanha a escolha.
            if crate::keep::affinity_rule(name).is_some() {
                crate::keep::set_affinity(name, Some(mask));
            }
        }
        Target::Kept(rules) => rules.iter().for_each(|rule| crate::keep::set_value(rule, mask)),
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_OK => accept(hwnd),
                ID_CANCEL => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                id @ (ID_ALL | ID_NONE) => {
                    if let Some(state) = state(hwnd) {
                        each_cpu(hwnd, state.system, |_, check| unsafe {
                            send(check, BM_SETCHECK, (id == ID_ALL) as usize, 0);
                        });
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            unsafe {
                let state = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut State;
                if !state.is_null() {
                    drop(Box::from_raw(state));
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
