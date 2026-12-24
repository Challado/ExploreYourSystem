//! Diálogo "Enviar mensagem": escreve um aviso que aparece na tela de uma
//! sessão de usuário (seção Usuários), como o do Gerenciador de Tarefas.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::RemoteDesktop::WTSSendMessageW;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DefWindowProcW, DestroyWindow, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, GWLP_USERDATA,
    GetWindowLongPtrW, GetWindowTextW, MB_ICONWARNING, MB_OK, MESSAGEBOX_RESULT, MessageBoxW, SetWindowLongPtrW, WINDOW_EX_STYLE,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use crate::lang::localized;
use crate::ui::{self, Dialog, wide};

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_TITLE: usize = 10;
const ID_TEXT: usize = 11;

/// Abre o diálogo para a sessão `session` do usuário `user`.
pub fn open(owner: HWND, session: u32, user: &str) {
    let Ok(d) = Dialog::create(w!("ExploreYourSystemMessage"), "Enviar mensagem", wndproc, 420, 250, Some(owner), false) else {
        return;
    };
    let none = WINDOW_EX_STYLE(0);
    d.add(w!("STATIC"), &format!("Mensagem para {user} (sessão {session}):"), 0, none, 0, 16, 14, 388, 20);
    d.add(w!("STATIC"), "Título:", 0, none, 0, 16, 44, 60, 20);
    let title = d.add(w!("EDIT"), "Mensagem do Explore your System", WS_TABSTOP.0 | WS_GROUP.0 | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, ID_TITLE, 80, 41, 324, 23);
    let style = WS_TABSTOP.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32;
    let text = d.add(w!("EDIT"), "", style, WS_EX_CLIENTEDGE, ID_TEXT, 16, 74, 388, 122);
    d.add(w!("BUTTON"), "Enviar", WS_TABSTOP.0 | WS_GROUP.0 | BS_DEFPUSHBUTTON as u32, none, ID_OK, 420 - 16 - 86 - 8 - 86, 210, 86, 26);
    d.add(w!("BUTTON"), "Cancelar", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_CANCEL, 420 - 16 - 86, 210, 86, 26);
    let _ = title;
    unsafe {
        SetWindowLongPtrW(d.hwnd, GWLP_USERDATA, session as crate::compat::WindowLong);
        d.show();
        let _ = SetFocus(Some(text));
    }
}

const ID_PASSWORD: usize = 12;

/// Abre o diálogo "Conectar": traz a sessão de outro usuário para esta tela,
/// como o "Conectar" do Gerenciador de Tarefas. Pede a senha daquele usuário.
pub fn open_connect(owner: HWND, session: u32, user: &str) {
    let Ok(d) = Dialog::create(w!("ExploreYourSystemConnect"), "Conectar à sessão", connect_proc, 400, 168, Some(owner), false) else {
        return;
    };
    let none = WINDOW_EX_STYLE(0);
    let prompt = format!("Trazer a sessão {session}, de {user}, para esta tela. A sua sessão atual fica desconectada (os programas continuam abertos).");
    d.add(w!("STATIC"), &prompt, 0, none, 0, 16, 14, 368, 52);
    d.add(w!("STATIC"), "Senha desse usuário:", 0, none, 0, 16, 78, 130, 20);
    let password = d.add(w!("EDIT"), "", WS_TABSTOP.0 | WS_GROUP.0 | ES_AUTOHSCROLL as u32 | 0x0020, WS_EX_CLIENTEDGE, ID_PASSWORD, 150, 75, 234, 23); // ES_PASSWORD
    d.add(w!("BUTTON"), "Conectar", WS_TABSTOP.0 | WS_GROUP.0 | BS_DEFPUSHBUTTON as u32, none, ID_OK, 400 - 16 - 86 - 8 - 86, 128, 86, 26);
    d.add(w!("BUTTON"), "Cancelar", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_CANCEL, 400 - 16 - 86, 128, 86, 26);
    unsafe {
        SetWindowLongPtrW(d.hwnd, GWLP_USERDATA, session as crate::compat::WindowLong);
        d.show();
        let _ = SetFocus(Some(password));
    }
}

fn connect(dialog: HWND) {
    let session = unsafe { GetWindowLongPtrW(dialog, GWLP_USERDATA) } as u32;
    let mut password = wide(&text_of(dialog, ID_PASSWORD));
    // u32::MAX = a sessão em que este programa está.
    let result = unsafe { windows::Win32::System::RemoteDesktop::WTSConnectSessionW(session, u32::MAX, PCWSTR(password.as_ptr()), false) };
    // A senha não fica na memória além do necessário.
    password.fill(0);
    match result {
        Ok(()) => unsafe {
            let _ = DestroyWindow(dialog);
        },
        Err(error) => warn(dialog, &format!("Não foi possível conectar à sessão {session}.\n\n{}", error.message())),
    }
}

extern "system" fn connect_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            if (wparam.0 >> 16) & 0xFFFF == 0 {
                match wparam.0 & 0xFFFF {
                    ID_OK => connect(hwnd),
                    ID_CANCEL => unsafe {
                        let _ = DestroyWindow(hwnd);
                    },
                    _ => {}
                }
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
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn text_of(dialog: HWND, id: usize) -> String {
    let Ok(control) = crate::ui::item(dialog, id) else { return String::new() };
    let mut buffer = vec![0u16; 4096];
    let len = unsafe { GetWindowTextW(control, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..len])
}

fn warn(owner: HWND, text: &str) {
    unsafe {
        MessageBoxW(Some(owner), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

/// Envia o que foi escrito. Não espera a resposta do outro usuário.
fn send_message(dialog: HWND) {
    let session = unsafe { GetWindowLongPtrW(dialog, GWLP_USERDATA) } as u32;
    let (title, text) = (text_of(dialog, ID_TITLE), text_of(dialog, ID_TEXT));
    if text.trim().is_empty() {
        warn(dialog, "Escreva a mensagem antes de enviar.");
        return;
    }
    let (mut title, mut text) = (wide(&title), wide(&text));
    let mut response = MESSAGEBOX_RESULT(0);
    let sent = unsafe {
        WTSSendMessageW(
            None,
            session,
            PCWSTR(title.as_mut_ptr()),
            ((title.len() - 1) * 2) as u32,
            PCWSTR(text.as_mut_ptr()),
            ((text.len() - 1) * 2) as u32,
            MB_OK,
            0,
            &mut response,
            false,
        )
    };
    match sent {
        Ok(()) => unsafe {
            let _ = DestroyWindow(dialog);
        },
        Err(error) => warn(dialog, &format!("Não foi possível enviar a mensagem para a sessão {session}.\n\n{}", error.message())),
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            // Só cliques (os campos de texto também mandam WM_COMMAND, com outros códigos).
            if (wparam.0 >> 16) & 0xFFFF == 0 {
                match wparam.0 & 0xFFFF {
                    ID_OK => send_message(hwnd),
                    ID_CANCEL => unsafe {
                        let _ = DestroyWindow(hwnd);
                    },
                    _ => {}
                }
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
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
