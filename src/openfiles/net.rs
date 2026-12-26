//! Os arquivos daqui que outros computadores mantêm abertos, pelas pastas compartilhadas. Quem os
//! segura, aos olhos do Windows, é ele mesmo: na lista dos processos não aparecem.

use windows::Win32::NetworkManagement::NetManagement::NetApiBufferFree;
use windows::Win32::Storage::FileSystem::{FILE_INFO_3, NetFileClose, NetFileEnum};
use windows::core::PWSTR;

#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub id: u32,
    pub path: String,
    pub user: String,
    /// Leitura (1), gravação (2) e criação (4).
    pub rights: u32,
    pub locks: u32,
}

impl Remote {
    pub fn access(&self) -> String {
        // Os mesmos bits de um arquivo daqui: ler, e gravar ou acrescentar.
        crate::objects::access_text("File", self.rights & 0x7)
    }
}

pub fn list() -> Vec<Remote> {
    let mut out = Vec::new();
    unsafe {
        let text = |p: PWSTR| if p.is_null() { String::new() } else { p.to_string().unwrap_or_default() };
        let (mut data, mut read, mut total) = (std::ptr::null_mut::<u8>(), 0, 0);
        let status = NetFileEnum(None, None, None, 3, &mut data, u32::MAX, &mut read, &mut total, None);
        if !data.is_null() {
            if status == 0 || status == 234 {
                // SAFETY: o serviço põe `read` linhas do nível pedido em `data`.
                for file in std::slice::from_raw_parts(data as *const FILE_INFO_3, read as usize) {
                    out.push(Remote { id: file.fi3_id, path: text(file.fi3_pathname), user: text(file.fi3_username), rights: file.fi3_permissions.0, locks: file.fi3_num_locks });
                }
            }
            let _ = NetApiBufferFree(Some(data as *const _));
        }
    }
    // Os pipes também passam por aqui, e não são arquivos.
    out.retain(|file| file.path.as_bytes().get(1) == Some(&b':'));
    out
}

/// Fecha o arquivo que outro computador mantém aberto, se ainda é o mesmo.
pub fn close(id: u32, path: &str) -> Result<(), String> {
    if !list().iter().any(|file| file.id == id && file.path == path) {
        return Err("Esse arquivo já não está aberto pela rede. Atualize a lista.".into());
    }
    match unsafe { NetFileClose(None, id) } {
        0 => Ok(()),
        error => Err(crate::services::system_message(error)),
    }
}
