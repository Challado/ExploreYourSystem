//! O que os outros programas conseguem fazer com um arquivo que está aberto. O Windows não diz o
//! que cada um deixou repartir: o jeito é pedir para abrir, repartindo tudo, e ver o que ele
//! recusa. Nada é lido nem gravado.

use alloc::string::String;
use alloc::vec::Vec;

use crate::aw;
use crate::sys::windows;
use crate::text::*;
use crate::win::*;

/// Quanto pode demorar uma rodada: quem não teve a vez fica sem resposta.
const LIMIT: u32 = 3_000;

/// Do mais fechado ao mais aberto.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lock {
    Closed,
    ReadOnly,
    NoWrite,
    NoDelete,
    /// Mapeado na memória: abre-se, mas o Windows não o apaga.
    Mapped,
    Free,
}

impl Lock {
    pub fn text(self) -> &'static str {
        match self {
            Self::Closed => "Ninguém mais consegue abrir",
            Self::ReadOnly => "Os outros só conseguem ler",
            Self::NoWrite => "Os outros não conseguem gravar",
            Self::NoDelete => "Não dá para apagar nem renomear",
            Self::Mapped => "Não dá para apagar",
            Self::Free => "Livre para os outros",
        }
    }
    pub fn blocks(self) -> bool {
        self != Self::Free
    }
}

/// O que se conclui de cada pedido: `Some(true)` = recusado por estar em uso, `None` = não se
/// sabe (falta permissão, sumiu).
fn verdict([read, write, delete]: [Option<bool>; 3]) -> Option<Lock> {
    match [read, write, delete].map(|answer| answer == Some(true)) {
        [true, ..] => Some(Lock::Closed),
        [_, true, true] => Some(Lock::ReadOnly),
        [_, true, _] => Some(Lock::NoWrite),
        [.., true] => Some(Lock::NoDelete),
        _ => (read.is_some() && write.is_some() && delete.is_some()).then_some(Lock::Free),
    }
}

pub fn test(path: &str) -> Option<Lock> {
    let (name, nt) = (z(path), windows().nt);
    // `ERROR_SHARING_VIOLATION`. O 95, o 98 e o Me não sabem repartir a exclusão, nem abrir
    // pastas; no NT, uma pasta só abre com `FILE_FLAG_BACKUP_SEMANTICS`, e um atalho do sistema
    // de arquivos é ele mesmo.
    let ask = |access: u32| unsafe {
        let (share, flags) = if nt { (7, 0x0230_0000) } else { (3, 0) };
        let file = aw!(CreateFileA / CreateFileW(name.ptr(), access, share, 0, 3, flags, 0));
        if file == INVALID {
            return (GetLastError() == 32).then_some(true);
        }
        CloseHandle(file);
        Some(false)
    };
    if nt && ask(0x1_0003) == Some(false) {
        return Some(Lock::Free);
    }
    if nt { verdict([ask(1), ask(2), ask(0x1_0000)]) } else { verdict([ask(0x8000_0000), ask(0x4000_0000), Some(false)]) }
}

/// Pergunta de todos os que estão nos discos deste computador, até a hora de parar. As chaves
/// saem em maiúsculas e em ordem; o segundo valor diz se faltou tempo.
pub fn test_all(mut paths: Vec<String>) -> (Vec<(String, Lock)>, bool) {
    paths.retain(|path| crate::sys::at_hand(path));
    paths.sort_by_key(|path| path.to_uppercase());
    paths.dedup_by(|a, b| a.to_uppercase() == b.to_uppercase());
    let start = unsafe { GetTickCount() };
    let mut out = Vec::new();
    for path in paths {
        if unsafe { GetTickCount() }.wrapping_sub(start) > LIMIT {
            return (out, true);
        }
        out.extend(test(&path).map(|lock| (path.to_uppercase(), lock)));
    }
    (out, false)
}

pub fn of(locks: &[(String, Lock)], path: &str) -> Option<Lock> {
    let key = path.to_uppercase();
    locks.binary_search_by(|(known, _)| known.cmp(&key)).ok().map(|at| locks[at].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_se_conclui() {
        let of = |read, write, delete| verdict([read, write, delete]);
        let (no, yes) = (Some(true), Some(false));
        assert_eq!([of(no, no, no), of(yes, no, no), of(yes, no, yes), of(yes, yes, no), of(yes, yes, yes)], [Lock::Closed, Lock::ReadOnly, Lock::NoWrite, Lock::NoDelete, Lock::Free].map(Some));
        assert_eq!([of(yes, None, yes), of(None, None, None)], [None, None]);
    }

    #[test]
    fn um_arquivo_preso() {
        let path = std::format!("{}\\eys-preso.txt", std::env::temp_dir().display());
        let name = z(&path);
        let open = |share: u32| aw!(CreateFileA / CreateFileW(name.ptr(), 0x4000_0000, share, 0, 2, 0, 0));
        for (share, expected) in [(0, Lock::Closed), (1, Lock::ReadOnly), (7, Lock::Free)] {
            let file = open(share);
            assert_ne!(file, INVALID);
            assert_eq!(test(&path), Some(expected));
            unsafe { CloseHandle(file) };
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(test(&path), None);
    }
}
