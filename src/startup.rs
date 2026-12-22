//! Iniciar com o Windows sem privilégios: o valor em `Run` do registro da
//! conta atual, o mesmo que o Gerenciador de Tarefas mostra em "Aplicativos de
//! inicialização". Como administrador quem inicia é a tarefa agendada (ver
//! `elevate`), porque o Windows não eleva o que está em `Run`.

use std::ffi::c_void;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
use windows::core::{PCWSTR, w};

use crate::ui::wide;

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// Onde o Gerenciador de Tarefas anota o que o usuário desativou.
const APPROVED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const NAME: PCWSTR = w!("Explore your System");

/// O programa inicia com esta conta? (Falso também se o Gerenciador de Tarefas
/// o desativou.)
pub fn enabled() -> bool {
    command().is_some() && !turned_off()
}

/// Liga ou desliga.
pub fn set(on: bool) -> Result<(), String> {
    if !on {
        remove(APPROVED)?;
        return remove(RUN);
    }
    let text = wide(&own_command());
    let status = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(text.as_ptr() as *const c_void), text.len() as u32 * 2) };
    check(status)?;
    // Se estava desativado no Gerenciador de Tarefas, o pedido de agora vale.
    remove(APPROVED)
}

/// Na partida: corrige o caminho, se o programa mudou de pasta, ou tira o
/// valor, se quem inicia agora é a tarefa agendada.
pub fn refresh(by_task: bool) {
    let Some(current) = command() else { return };
    if by_task {
        let _ = set(false);
    } else if !current.eq_ignore_ascii_case(&own_command()) && !turned_off() {
        let _ = set(true);
    }
}

fn own_command() -> String {
    let config = crate::config_arguments().windows(2).find(|pair| pair[0] == "--config").map(|pair| pair[1].clone());
    // A partida pelo Windows não tem a pasta atual de agora.
    let config = config.and_then(|path| std::path::absolute(path).ok()).map(|path| path.display().to_string());
    command_line(&crate::elevate::exe_path(), config.as_deref())
}

fn command_line(exe: &str, config: Option<&str>) -> String {
    match config {
        Some(config) => format!("\"{exe}\" --config \"{config}\""),
        None => format!("\"{exe}\""),
    }
}

/// O comando gravado.
fn command() -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size = size_of_val(&buffer) as u32;
    let status = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr() as *mut c_void), Some(&mut size)) };
    status.is_ok().then(|| String::from_utf16_lossy(&buffer[..(size as usize / 2).saturating_sub(1)]))
}

fn turned_off() -> bool {
    let mut data = [0u8; 12];
    let mut size = data.len() as u32;
    let status = unsafe { RegGetValueW(HKEY_CURRENT_USER, APPROVED, NAME, RRF_RT_REG_BINARY, None, Some(data.as_mut_ptr() as *mut c_void), Some(&mut size)) };
    // Ímpar = desativado.
    status.is_ok() && data[0] & 1 == 1
}

fn remove(key: PCWSTR) -> Result<(), String> {
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, NAME) };
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND { Ok(()) } else { check(status) }
}

fn check(status: WIN32_ERROR) -> Result<(), String> {
    status.ok().map_err(|error| error.message())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linha_de_comando() {
        assert_eq!(command_line("C:\\Meus Programas\\x.exe", None), "\"C:\\Meus Programas\\x.exe\"");
        assert_eq!(command_line("C:\\x.exe", Some("D:\\a b.ini")), "\"C:\\x.exe\" --config \"D:\\a b.ini\"");
    }
}
