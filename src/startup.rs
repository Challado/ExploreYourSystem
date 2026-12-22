//! Iniciar com o Windows sem privilégios: o valor em `Run` do registro da
//! conta atual, o mesmo que o Gerenciador de Tarefas mostra em "Aplicativos de
//! inicialização". Como administrador quem inicia é a tarefa agendada (ver
//! `elevate`), porque o Windows não eleva o que está em `Run`.

use std::ffi::c_void;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_USERS, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
use windows::core::{PCWSTR, w};

use crate::ui::wide;

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
/// Onde o Gerenciador de Tarefas anota o que o usuário desativou.
const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const NAME: PCWSTR = w!("Explore your System");

/// Como o programa vai abrir, conforme as opções e a conta.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Plan {
    /// Junto com o Windows.
    pub autostart: bool,
    /// Pedindo privilégios de administrador.
    pub admin: bool,
    /// A conta de quem usa é de administrador: eleva a si mesma. Se não é, a
    /// elevação vem de outra conta, com senha, toda vez.
    pub own_admin: bool,
}

impl Plan {
    /// Quem inicia é a tarefa agendada (senão, o registro da conta).
    pub fn by_task(&self) -> bool {
        self.admin && self.own_admin
    }

    /// O que vai acontecer, para a caixa de Opções.
    pub fn text(&self, user: &str) -> String {
        match (self.autostart, self.admin, self.own_admin) {
            (true, false, _) => format!("Vai iniciar com o Windows, com o usuário normal ({user}), sem privilégios de administrador."),
            (true, true, true) => format!("Vai iniciar com o Windows, como administrador ({user}), sem perguntar nada."),
            (true, true, false) => {
                format!("Vai iniciar com o Windows e pedir a senha de um administrador toda vez, porque esta conta ({user}) não é de administrador. Se você recusar, abre com o usuário normal.")
            }
            (false, false, _) => format!("Não inicia com o Windows. Quando você abrir, roda com o usuário normal ({user}), sem privilégios de administrador."),
            (false, true, true) => format!("Não inicia com o Windows. Quando você abrir, roda como administrador ({user}), sem perguntar nada."),
            (false, true, false) => {
                format!("Não inicia com o Windows. Quando você abrir, pede a senha de um administrador, porque esta conta ({user}) não é de administrador.")
            }
        }
    }
}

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
    let (root, key) = place(RUN);
    let status = unsafe { RegSetKeyValueW(root, PCWSTR(key.as_ptr()), NAME, REG_SZ.0, Some(text.as_ptr() as *const c_void), text.len() as u32 * 2) };
    check(status)?;
    // Se estava desativado no Gerenciador de Tarefas, o pedido de agora vale.
    remove(APPROVED)
}

/// Uma chave do registro de quem está usando o computador, que não é a deste
/// processo quando outra conta emprestou os privilégios.
fn place(key: &str) -> (HKEY, Vec<u16>) {
    match crate::elevate::owner() {
        Some(sid) => (HKEY_USERS, wide(&format!("{sid}\\{key}"))),
        None => (HKEY_CURRENT_USER, wide(key)),
    }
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
    let (root, key) = place(RUN);
    let status = unsafe { RegGetValueW(root, PCWSTR(key.as_ptr()), NAME, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr() as *mut c_void), Some(&mut size)) };
    status.is_ok().then(|| String::from_utf16_lossy(&buffer[..(size as usize / 2).saturating_sub(1)]))
}

fn turned_off() -> bool {
    let mut data = [0u8; 12];
    let mut size = data.len() as u32;
    let (root, key) = place(APPROVED);
    let status = unsafe { RegGetValueW(root, PCWSTR(key.as_ptr()), NAME, RRF_RT_REG_BINARY, None, Some(data.as_mut_ptr() as *mut c_void), Some(&mut size)) };
    // Ímpar = desativado.
    status.is_ok() && data[0] & 1 == 1
}

fn remove(key: &str) -> Result<(), String> {
    let (root, key) = place(key);
    let status = unsafe { RegDeleteKeyValueW(root, PCWSTR(key.as_ptr()), NAME) };
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND { Ok(()) } else { check(status) }
}

fn check(status: WIN32_ERROR) -> Result<(), String> {
    status.ok().map_err(|error| error.message())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tarefa só serve à conta que é de administrador, e o texto diz com
    /// que privilégios o programa abre.
    #[test]
    fn plano_de_inicio() {
        let plan = |autostart, admin, own_admin| Plan { autostart, admin, own_admin };
        assert!(plan(true, true, true).by_task());
        assert!(!plan(true, true, false).by_task() && !plan(true, false, true).by_task());
        assert!(plan(true, true, true).text("ana").starts_with("Vai iniciar com o Windows, como administrador (ana)"));
        for own_admin in [true, false] {
            assert!(plan(true, false, own_admin).text("ana").starts_with("Vai iniciar com o Windows, com o usuário normal (ana)"));
        }
        assert!(plan(true, true, false).text("ana").contains("senha de um administrador toda vez"));
        assert!(plan(false, true, true).text("ana").starts_with("Não inicia"));
    }

    #[test]
    fn linha_de_comando() {
        assert_eq!(command_line("C:\\Meus Programas\\x.exe", None), "\"C:\\Meus Programas\\x.exe\"");
        assert_eq!(command_line("C:\\x.exe", Some("D:\\a b.ini")), "\"C:\\x.exe\" --config \"D:\\a b.ini\"");
    }
}
