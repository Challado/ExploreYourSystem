//! O que se sabe de uma janela perguntando ao programa dela, ou abrindo o processo: tudo aqui
//! roda na thread à parte, nunca na da tela.

use std::ffi::c_void;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HMODULE, HWND, LPARAM, WPARAM};
use windows::Win32::System::ProcessStatus::K32GetModuleFileNameExW;
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_CONTROL_FLAGS, EnumDesktopWindows, EnumDesktopsW, GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenDesktopW, UOI_NAME};
use windows::Win32::System::Threading::{GetCurrentThreadId, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MAPVK_VK_TO_VSC, MapVirtualKeyW};
use windows::Win32::UI::WindowsAndMessaging::{GET_CLASS_LONG_INDEX, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETHOTKEY, WM_NULL};
use windows::core::{BOOL, PCWSTR};

use crate::kept::Kept;
use crate::ui::wide;

/// Quanto se espera por um programa. Quem demora mais do que isso está parado para quem usa.
const PATIENCE: u32 = 500;

/// Quanto o programa levou para atender a janela, em milésimos; `None` = não atendeu a tempo.
/// O pedido (`WM_NULL`) não faz nada: só entra na fila, como um clique.
pub fn response(hwnd: HWND) -> Option<f64> {
    let start = Instant::now();
    ask(hwnd, WM_NULL).map(|_| start.elapsed().as_secs_f64() * 1000.0)
}

fn ask(hwnd: HWND, message: u32) -> Option<usize> {
    let mut answer = 0usize;
    let done = unsafe { SendMessageTimeoutW(hwnd, message, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, PATIENCE, Some(&mut answer)) };
    (done.0 != 0).then_some(answer)
}

pub fn response_text(taken: Option<f64>) -> String {
    match taken {
        None => format!("mais de {PATIENCE} ms"),
        Some(ms) if ms < 1.0 => "menos de 1 ms".to_string(),
        Some(ms) => format!("{ms:.0} ms"),
    }
}

/// A combinação de teclas que traz a janela para a frente, posta por um atalho do Windows.
pub fn hotkey(hwnd: HWND) -> String {
    ask(hwnd, WM_GETHOTKEY).map_or(String::new(), |answer| hotkey_text(answer as u32, key_name))
}

fn hotkey_text(answer: u32, name: impl Fn(u32, bool) -> String) -> String {
    let (key, with) = (answer & 0xFF, answer >> 8 & 0xFF);
    if key == 0 {
        return String::new();
    }
    // HOTKEYF_CONTROL, HOTKEYF_ALT, HOTKEYF_SHIFT e HOTKEYF_EXT.
    let held = [(2, 0x11), (4, 0x12), (1, 0x10)].into_iter().filter(|(bit, _)| with & bit != 0).map(|(_, key)| name(key, false));
    held.chain([name(key, with & 8 != 0)]).collect::<Vec<_>>().join(" + ")
}

/// O nome da tecla no teclado de quem usa.
fn key_name(key: u32, extended: bool) -> String {
    let mut text = [0u16; 64];
    let place = unsafe { MapVirtualKeyW(key, MAPVK_VK_TO_VSC) } << 16 | u32::from(extended) << 24;
    let length = unsafe { GetKeyNameTextW(place as i32, &mut text) }.max(0) as usize;
    if length == 0 { format!("0x{key:02X}") } else { String::from_utf16_lossy(&text[..length.min(64)]) }
}

/// A biblioteca ou o programa cujo código desenha a janela: a de um complemento diz de quem é.
pub fn module(hwnd: HWND, pid: u32) -> String {
    /// `GCLP_HMODULE`.
    const MODULE: GET_CLASS_LONG_INDEX = GET_CLASS_LONG_INDEX(-16);
    #[cfg(target_pointer_width = "64")]
    let base = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassLongPtrW(hwnd, MODULE) };
    #[cfg(target_pointer_width = "32")]
    let base = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassLongW(hwnd, MODULE) } as usize;
    if base == 0 {
        return String::new();
    }
    let Ok(process) = crate::process::open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ) else { return String::new() };
    let mut path = [0u16; 1024];
    let length = unsafe { K32GetModuleFileNameExW(Some(process.0), Some(HMODULE(base as *mut c_void)), &mut path) } as usize;
    String::from_utf16_lossy(&path[..length.min(path.len())])
}

/// "nome.exe (PID)" de cada programa que tem janelas dentro desta sem ser o dono dela: o
/// aplicativo da loja numa moldura do Windows, o documento dentro de outro programa.
pub fn guests(pids: &[u32]) -> String {
    let named = |pid: &u32| {
        let path = crate::process::image(*pid).0.unwrap_or_default();
        format!("{} ({pid})", path.rsplit('\\').next().unwrap_or(""))
    };
    pids.iter().map(named).collect::<Vec<_>>().join(", ").trim().to_string()
}

// --- As áreas de trabalho à parte -----------------------------------------------------------------

/// Uma área de trabalho que não é a que se vê, e as janelas dela: a do logon, a da proteção de
/// tela e as que um programa cria para esconder as suas.
type Apart = Vec<(String, Vec<usize>)>;

static APART: Kept<Apart> = Kept::new(Duration::from_secs(10), read_apart);

pub fn apart() -> Arc<Apart> {
    APART.get().unwrap_or_default()
}

fn desktop_name(desktop: HDESK) -> String {
    let mut name = [0u16; 256];
    let _ = unsafe { GetUserObjectInformationW(HANDLE(desktop.0), UOI_NAME, Some(name.as_mut_ptr() as *mut c_void), 512, None) };
    crate::sections::text(&name)
}

unsafe extern "system" fn each_desktop(name: PCWSTR, list: LPARAM) -> BOOL {
    // SAFETY: o vetor é o de `read_apart`, vivo durante a enumeração.
    unsafe { (*(list.0 as *mut Vec<String>)).push(name.to_string().unwrap_or_default()) };
    BOOL::from(true)
}

unsafe extern "system" fn each_window(hwnd: HWND, list: LPARAM) -> BOOL {
    // SAFETY: idem.
    unsafe { (*(list.0 as *mut Vec<usize>)).push(hwnd.0 as usize) };
    BOOL::from(true)
}

fn read_apart() -> Apart {
    /// `DESKTOP_READOBJECTS | DESKTOP_ENUMERATE`: só olhar.
    const LOOK: u32 = 0x1 | 0x40;
    let mut names: Vec<String> = Vec::new();
    // SAFETY: as listas vivem até o fim de cada enumeração; cada área aberta é fechada.
    unsafe {
        let ours = GetThreadDesktop(GetCurrentThreadId()).map(desktop_name).unwrap_or_default();
        let _ = EnumDesktopsW(GetProcessWindowStation().ok(), Some(each_desktop), LPARAM(&mut names as *mut Vec<String> as isize));
        names.retain(|name| !name.eq_ignore_ascii_case(&ours));
        names
            .into_iter()
            .filter_map(|name| {
                let desktop = OpenDesktopW(PCWSTR(wide(&name).as_ptr()), DESKTOP_CONTROL_FLAGS(0), false, LOOK).ok()?;
                let mut list: Vec<usize> = Vec::new();
                let _ = EnumDesktopWindows(Some(desktop), Some(each_window), LPARAM(&mut list as *mut Vec<usize> as isize));
                let _ = CloseDesktop(desktop);
                (!list.is_empty()).then_some((name, list))
            })
            .collect()
    }
}

/// Em que camada do Windows ela fica: as de uma mais alta cobrem as de baixo, também as que
/// ficam "sempre no topo". Só as conhecidas (os números são do próprio Windows).
pub fn layer_text(layer: Option<u32>) -> String {
    match layer {
        None | Some(0) => String::new(),
        Some(1) => "Comum".to_string(),
        Some(2) => "De acessibilidade, acima de todas".to_string(),
        Some(3) => "Do teclado na tela".to_string(),
        Some(4) => "Das notificações".to_string(),
        Some(5..=13) => "Dos menus e painéis do Windows".to_string(),
        Some(14) => "Do aviso de ativação do Windows".to_string(),
        Some(16) => "Das ferramentas do sistema".to_string(),
        Some(17 | 18) => "Da tela de bloqueio".to_string(),
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teclas_e_tempos() {
        let name = |key: u32, extended: bool| format!("{key:X}{}", if extended { "e" } else { "" });
        assert_eq!(hotkey_text(0, name), "");
        assert_eq!(hotkey_text(0x0600 | 0x4E, name), "11 + 12 + 4E");
        assert_eq!(hotkey_text(0x0900 | 0x25, name), "10 + 25e");
        assert_eq!([Some(0.2), Some(12.4), None].map(response_text), ["menos de 1 ms", "12 ms", "mais de 500 ms"]);
        assert_eq!([None, Some(1), Some(16), Some(99)].map(layer_text), ["", "Comum", "Das ferramentas do sistema", "99"]);
        println!("{:?}", read_apart().iter().map(|(name, list)| (name.clone(), list.len())).collect::<Vec<_>>());
    }
}
