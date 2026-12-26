//! A caixa em que a pessoa escreve uma consulta WQL; as respostas aparecem no Navegador WMI.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DLGC_WANTALLKEYS, DefWindowProcW, DestroyWindow, ES_AUTOVSCROLL, ES_MULTILINE, GetWindowTextW, MB_ICONWARNING, MB_OK, MessageBoxW, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_GETDLGCODE, WM_NCDESTROY, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use crate::lang::localized;
use crate::ui::{self, Dialog};

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_TEXT: usize = 10;
/// A última consulta, para continuar dela.
const KEY: &str = "wmi.query";

pub fn open(owner: HWND) {
    let Ok(d) = Dialog::create(w!("ExploreYourSystemWmiQuery"), "Consulta WQL", wndproc, 520, 250, Some(owner), false) else { return };
    let none = WINDOW_EX_STYLE(0);
    let last = crate::with_app(|app| app.store.get(KEY).map(str::to_string)).flatten().unwrap_or_else(|| "SELECT * FROM Win32_OperatingSystem".to_string());
    d.add(w!("STATIC"), &format!("Consulta em {}:", crate::extras::wmi_namespace()), 0, none, 0, 16, 14, 488, 20);
    let text = d.add(w!("EDIT"), &last, WS_TABSTOP.0 | WS_GROUP.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_AUTOVSCROLL) as u32, WS_EX_CLIENTEDGE, ID_TEXT, 16, 38, 488, 100);
    d.add(w!("STATIC"), "Só valem as consultas que leem: SELECT, ASSOCIATORS OF e REFERENCES OF. Uma consulta pesada pode demorar; as primeiras 1.000 respostas são mostradas.", 0, none, 0, 16, 148, 488, 52);
    d.add(w!("BUTTON"), "Consultar", WS_TABSTOP.0 | WS_GROUP.0 | BS_DEFPUSHBUTTON as u32, none, ID_OK, 520 - 16 - 96 - 8 - 96, 210, 96, 26);
    d.add(w!("BUTTON"), "Cancelar", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_CANCEL, 520 - 16 - 96, 210, 96, 26);
    let _ = unsafe { SetWindowSubclass(text, Some(one_line), 1, 0) };
    d.show();
    let _ = unsafe { SetFocus(Some(text)) };
}

/// A caixa tem várias linhas só para a consulta longa caber à vista: Enter consulta, como nas
/// outras, em vez de ficar nela.
extern "system" fn one_line(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, id: usize, _: usize) -> LRESULT {
    let answer = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    match msg {
        WM_GETDLGCODE => LRESULT(answer.0 & !(DLGC_WANTALLKEYS as isize)),
        WM_NCDESTROY => {
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(one_line), id) };
            answer
        }
        _ => answer,
    }
}

fn ask(dialog: HWND) {
    let Ok(control) = ui::item(dialog, ID_TEXT) else { return };
    let mut buffer = vec![0u16; 4096];
    let length = unsafe { GetWindowTextW(control, &mut buffer) }.max(0) as usize;
    // Numa linha só: é assim que ela aparece na lista e é gravada.
    let wql = String::from_utf16_lossy(&buffer[..length]).split_whitespace().collect::<Vec<_>>().join(" ");
    if !crate::wmi::only_reads(&wql) {
        let text = localized("Escreva uma consulta que comece por SELECT, ASSOCIATORS OF ou REFERENCES OF.");
        unsafe { MessageBoxW(Some(dialog), PCWSTR(text.as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING) };
        return;
    }
    crate::with_app(|app| {
        app.store.set(KEY, &wql);
        app.store.save();
    });
    crate::extras::wmi_ask(&wql);
    let _ = unsafe { DestroyWindow(dialog) };
    crate::window::navigate();
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match (wparam.0 >> 16 & 0xFFFF, wparam.0 & 0xFFFF) {
                (0, ID_OK) => ask(hwnd),
                (0, ID_CANCEL) => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
