//! "Quem está usando" no botão direito do Explorer: só a pedido. O Explorer chama este programa
//! com o caminho; se ele já está aberto, a cópia nova passa o recado e sai.

use std::ffi::c_void;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Registry::{REG_SZ, RegDeleteTreeW, RegSetKeyValueW};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COPYDATA};
use windows::core::{PCWSTR, w};

use crate::ui::wide;

pub const KEY: &str = "shell.who";
pub const LABEL: &str = "Mostrar \"Quem está usando\" no menu do Explorer";
pub const NOTE: &str = "Põe o item no botão direito de arquivos, pastas e unidades, só para esta conta. No Windows 11 ele fica em \"Mostrar mais opções\".";
/// O argumento com que o Explorer nos chama.
pub const FLAG: &str = "--who";

/// Onde cada tipo de coisa guarda os itens do menu dela.
const PLACES: [&str; 3] = ["Software\\Classes\\*\\shell\\ExploreYourSystem", "Software\\Classes\\Directory\\shell\\ExploreYourSystem", "Software\\Classes\\Drive\\shell\\ExploreYourSystem"];
/// Reconhece o recado como nosso.
const MARK: usize = 0x4559_5357;
/// O maior caminho que o Windows aceita, em letras.
const LONGEST: usize = 32_767;

/// O caminho que veio na linha de comando.
pub fn asked() -> Option<String> {
    let mut args = std::env::args().skip_while(|arg| arg != FLAG);
    args.next()?;
    args.next().map(|path| clean(&path)).filter(|path| !path.is_empty())
}

/// "C:\" entre aspas chega como `C:"`: a barra escapa a aspa.
fn clean(path: &str) -> String {
    match path.strip_suffix('"') {
        Some(path) => format!("{}\\", path.trim_end_matches('\\')),
        None => path.to_string(),
    }
}

/// Passa o caminho à cópia já aberta. `wait`: ela está abrindo.
pub fn hand_over(path: &str, wait: bool) -> bool {
    let text: Vec<u16> = path.encode_utf16().take(LONGEST).collect();
    let data = COPYDATASTRUCT { dwData: MARK, cbData: text.len() as u32 * 2, lpData: text.as_ptr() as *mut c_void };
    for _ in 0..if wait { 50 } else { 1 } {
        if let Ok(other) = unsafe { FindWindowW(w!("ExploreYourSystemMain"), PCWSTR::null()) } {
            let (mut pid, mut taken) = (0, 0);
            unsafe {
                GetWindowThreadProcessId(other, Some(&mut pid));
                // Sem isto a caixa abriria atrás do Explorer.
                let _ = AllowSetForegroundWindow(pid);
                SendMessageTimeoutW(other, WM_COPYDATA, WPARAM(0), LPARAM(&data as *const _ as isize), SMTO_ABORTIFHUNG, 5000, Some(&mut taken));
            }
            return taken == 1;
        }
        if wait {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    false
}

/// O recado chegou. Vem de qualquer programa: dele só se aproveita um caminho a mostrar.
pub fn received(lparam: LPARAM) -> LRESULT {
    // SAFETY: em WM_COPYDATA, lparam aponta para um COPYDATASTRUCT que o Windows copiou para cá.
    let Some(data) = (unsafe { (lparam.0 as *const COPYDATASTRUCT).as_ref() }) else { return LRESULT(0) };
    let length = data.cbData as usize / 2;
    if data.dwData != MARK || data.lpData.is_null() || length == 0 || length > LONGEST {
        return LRESULT(0);
    }
    // SAFETY: `cbData` bytes, copiados junto; lidos um a um, sem contar com o alinhamento.
    let text: Vec<u16> = (0..length).map(|at| unsafe { (data.lpData as *const u16).add(at).read_unaligned() }).collect();
    super::who::later(String::from_utf16_lossy(&text));
    LRESULT(1)
}

pub fn on() -> bool {
    crate::with_app(|app| app.option(KEY, false)) == Some(true)
}

/// Liga ou desliga, e grava a escolha.
pub fn set(on: bool) -> Result<(), String> {
    apply(on)?;
    crate::with_app(|app| app.set_option(KEY, on));
    Ok(())
}

/// Na partida e na troca de idioma: o texto e o caminho do programa podem ter mudado, e "restaurar
/// ao padrão" desliga a escolha sem passar por aqui.
pub fn refresh() {
    let on = on();
    if on || crate::person::key(PLACES[0]).is_some() {
        let _ = apply(on);
    }
}

fn apply(on: bool) -> Result<(), String> {
    for place in PLACES {
        let (root, path) = crate::person::hive(place);
        if !on {
            // O que não existe já está fora.
            let _ = unsafe { RegDeleteTreeW(root, PCWSTR(wide(&path).as_ptr())) };
            continue;
        }
        let write = |key: &str, name: &str, text: &str| {
            let text = wide(text);
            unsafe { RegSetKeyValueW(root, PCWSTR(wide(key).as_ptr()), PCWSTR(wide(name).as_ptr()), REG_SZ.0, Some(text.as_ptr() as *const c_void), text.len() as u32 * 2) }.ok().map_err(|error| error.message())
        };
        let exe = crate::elevate::exe_path();
        write(&path, "", &crate::lang::tr(super::who::LABEL))?;
        write(&path, "Icon", &format!("\"{exe}\",0"))?;
        write(&format!("{path}\\command"), "", &format!("\"{exe}\" {FLAG} \"%1\""))?;
    }
    Ok(())
}

/// Liga ou desliga, e conta se o Windows não deixou.
pub fn choose(owner: HWND, on: bool) -> bool {
    set(on).map_err(|error| super::warn(owner, &format!("Não foi possível mudar o menu do Explorer.\n\n{error}"))).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caminho_da_linha_de_comando() {
        assert_eq!(clean("C:\\pasta\\a.txt"), "C:\\pasta\\a.txt");
        assert_eq!(clean("D:\""), "D:\\");
        assert!(asked().is_none());
    }

    #[test]
    fn recado_de_estranho() {
        assert_eq!(received(LPARAM(0)).0, 0);
        let text: Vec<u16> = "C:\\a".encode_utf16().collect();
        let mut data = COPYDATASTRUCT { dwData: 1, cbData: 8, lpData: text.as_ptr() as *mut c_void };
        assert_eq!(received(LPARAM(&data as *const _ as isize)).0, 0, "sem a nossa marca");
        (data.dwData, data.cbData) = (MARK, 0);
        assert_eq!(received(LPARAM(&data as *const _ as isize)).0, 0, "vazio");
    }
}
