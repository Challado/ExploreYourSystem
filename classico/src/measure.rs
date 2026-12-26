//! O tamanho de uma pasta, medido a pedido: ler todos os arquivos dela pode demorar, e quem
//! escolhe se vale a pena é a pessoa.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cell::Shared;
use crate::network::Job;
use crate::sys::u32_at;
use crate::text::*;
use crate::win::*;
use crate::{aw, sys};

static WANTED: Shared<String> = Shared::new(String::new());
static KNOWN: Shared<Vec<(String, u64)>> = Shared::new(Vec::new());
static WORK: Job<(String, u64)> = Job::new(|_| {
    let folder = WANTED.with(|folder| folder.clone());
    let bytes = whole(&folder);
    (folder, bytes)
});

/// A pasta de um programa instalado, se dá para medir.
pub fn folder(text: &str) -> Option<String> {
    let path = text.trim().trim_matches('"').trim_end_matches('\\');
    (path.len() > 3 && sys::at_hand(path)).then(|| path.to_string())
}

/// Começa a medir; `false` = ainda está medindo outra.
pub fn start(folder: &str) -> bool {
    let turn = WANTED.with(|wanted| core::mem::replace(wanted, folder.to_string()));
    let started = WORK.start(Vec::new());
    if !started {
        // A que está sendo medida continua sendo ela.
        WANTED.with(|wanted| *wanted = turn);
    }
    started
}

/// Uma medida ficou pronta desde a última pergunta?
pub fn fresh() -> bool {
    let Some(done) = WORK.take() else { return false };
    KNOWN.with(|known| {
        known.retain(|(folder, _)| *folder != done.0);
        known.push(done);
    });
    true
}

pub fn known(folder: &str) -> Option<u64> {
    KNOWN.with(|known| known.iter().find(|(own, _)| own.eq_ignore_ascii_case(folder)).map(|(_, bytes)| *bytes))
}

/// Tudo o que há dentro de uma pasta, sem seguir atalhos para outras.
fn whole(folder: &str) -> u64 {
    let (mut open, mut sum) = (Vec::from([folder.to_string()]), 0);
    while let Some(folder) = open.pop() {
        let pattern = z(&format!("{folder}\\*"));
        let mut data = [0u32; 160];
        let at = data.as_mut_ptr() as *mut u8;
        let find = aw!(FindFirstFileA / FindFirstFileW(pattern.ptr(), at));
        if find == INVALID {
            continue;
        }
        loop {
            // `WIN32_FIND_DATA`: os atributos, e o tamanho em duas metades.
            let bytes = unsafe { core::slice::from_raw_parts(data.as_ptr() as *const u8, 640) };
            if data[0] & 0x10 == 0 {
                sum += (u32_at(bytes, 28) as u64) << 32 | u32_at(bytes, 32) as u64;
            } else if data[0] & 0x400 == 0 {
                let name = unz(unsafe { core::slice::from_raw_parts((data.as_ptr() as *const u16).add(22), 260) });
                if !matches!(name.as_str(), "." | "..") {
                    open.push(format!("{folder}\\{name}"));
                }
            }
            if aw!(FindNextFileA / FindNextFileW(find, at)) == 0 {
                break;
            }
        }
        unsafe { FindClose(find) };
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_pastas_que_se_medem() {
        assert_eq!((folder("\"C:\\Jogos\\\"").as_deref(), folder("C:\\"), folder("")), (Some("C:\\Jogos"), None, None));
        assert!(whole(&format!("{}\\system32", sys::windows_folder())) > 0);
        assert_eq!(whole("C:\\nao\\existe"), 0);
    }
}
