//! O que os outros programas conseguem fazer com um arquivo que está aberto. O Windows não diz o
//! que cada um deixou repartir: o jeito é pedir para abrir, repartindo tudo, e ver o que ele
//! recusa. Nada é lido nem gravado.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_SHARING_VIOLATION, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, OPEN_EXISTING,
};
use windows::core::PCWSTR;

use crate::process::Owned;
use crate::ui::wide;

/// Teto de tempo de uma rodada: quem não respondeu fica sem resposta.
const LIMIT: Duration = Duration::from_secs(4);
const WORKERS: usize = 4;

/// Do mais fechado ao mais aberto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

const READ: u32 = 0x1;
const WRITE: u32 = 0x2;
const DELETE: u32 = 0x1_0000;

/// O que se conclui de cada pedido: `Some(true)` = recusado por estar em uso, `None` = não se
/// sabe (falta permissão, sumiu).
fn verdict(read: Option<bool>, write: Option<bool>, delete: Option<bool>) -> Option<Lock> {
    let held = |answer: Option<bool>| answer == Some(true);
    match (held(read), held(write), held(delete)) {
        (true, ..) => Some(Lock::Closed),
        (_, true, true) => Some(Lock::ReadOnly),
        (_, true, _) => Some(Lock::NoWrite),
        (.., true) => Some(Lock::NoDelete),
        _ => (read.is_some() && write.is_some() && delete.is_some()).then_some(Lock::Free),
    }
}

/// O caminho como as funções do Windows o aceitam em qualquer tamanho.
pub(super) fn long(path: &str) -> Vec<u16> {
    let real = crate::compat::native(path);
    wide(&if real.as_bytes().get(1) == Some(&b':') { format!("\\\\?\\{real}") } else { real.to_string() })
}

/// Abre repartindo tudo; o erro é o do Windows.
pub(super) fn open(path: &str, access: u32) -> Result<Owned, u32> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    unsafe { CreateFileW(PCWSTR(long(path).as_ptr()), access, share, None, OPEN_EXISTING, flags, None::<HANDLE>) }.map(Owned).map_err(|error| error.code().0 as u32 & 0xFFFF)
}

/// Pergunta de um arquivo ou pasta. Pode demorar: há quem precise largar o arquivo antes.
pub fn test(path: &str) -> Option<Lock> {
    // Quase tudo está livre, e um pedido só responde às três perguntas.
    if open(path, READ | WRITE | DELETE).is_ok() {
        return Some(Lock::Free);
    }
    let ask = |access: u32| match open(path, access) {
        Ok(_) => Some(false),
        Err(error) => (error == ERROR_SHARING_VIOLATION.0).then_some(true),
    };
    verdict(ask(READ), ask(WRITE), ask(DELETE))
}

/// Só nas unidades deste computador: pela rede o pedido iria a outro, e num disco óptico não há
/// o que travar.
fn testable(path: &str, kinds: &mut HashMap<u8, bool>) -> bool {
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    const RAMDISK: u32 = 6;
    let [letter, b':', b'\\', ..] = path.as_bytes() else { return false };
    *kinds.entry(letter.to_ascii_uppercase()).or_insert_with(|| {
        let root = wide(&format!("{}:\\", *letter as char));
        matches!(unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) }, REMOVABLE | FIXED | RAMDISK)
    })
}

struct Round {
    paths: Vec<String>,
    next: AtomicUsize,
    over: AtomicBool,
}

/// Pergunta de todos, em algumas threads e com hora para acabar. Os que não responderam ficam de
/// fora; o segundo valor diz se foi o tempo que faltou.
pub fn test_all(paths: Vec<String>) -> (HashMap<String, Lock>, bool) {
    let mut kinds = HashMap::new();
    let paths: Vec<String> = paths.into_iter().filter(|path| testable(path, &mut kinds)).collect();
    let (total, round) = (paths.len(), Arc::new(Round { paths, next: AtomicUsize::new(0), over: AtomicBool::new(false) }));
    let (tell, answers) = mpsc::channel::<(usize, Option<Lock>)>();
    for _ in 0..WORKERS.min(total) {
        let (round, tell) = (round.clone(), tell.clone());
        // A que ficar presa numa pergunta é deixada para trás, e sai sozinha quando ela voltar.
        let _ = std::thread::Builder::new().name("locks".into()).stack_size(256 * 1024).spawn(move || {
            while !round.over.load(Ordering::Relaxed) {
                let index = round.next.fetch_add(1, Ordering::Relaxed);
                let Some(path) = round.paths.get(index) else { break };
                if tell.send((index, test(path))).is_err() {
                    break;
                }
            }
        });
    }
    drop(tell);
    let (start, mut found, mut done) = (Instant::now(), HashMap::new(), 0);
    while done < total {
        let Ok((index, lock)) = answers.recv_timeout(LIMIT.saturating_sub(start.elapsed())) else { break };
        done += 1;
        if let Some(lock) = lock {
            found.insert(round.paths[index].to_lowercase(), lock);
        }
    }
    round.over.store(true, Ordering::Relaxed);
    (found, done < total)
}

/// Os processos que o próprio Windows diz estarem com o arquivo (`FileProcessIdsUsingFileInformation`,
/// do Vista em diante), inclusive os que não se deixam consultar. Vazio também quando ele não diz.
pub fn users(path: &str) -> Vec<u32> {
    // Só os atributos: assim o pedido não disputa o arquivo com ninguém.
    let Ok(file) = open(path, 0x80) else { return Vec::new() };
    let mut buffer = vec![0usize; 512];
    let mut status = [0usize; 2];
    let done = unsafe { crate::handles::NtQueryInformationFile(file.0, &mut status, buffer.as_mut_ptr().cast(), size_of_val(buffer.as_slice()) as u32, 47) };
    if done < 0 {
        return Vec::new();
    }
    // O número deles (32 bits, no espaço de um ponteiro) e depois cada um.
    let count = (buffer[0] & 0xFFFF_FFFF).min(buffer.len() - 1);
    let own = std::process::id();
    buffer[1..=count].iter().map(|pid| *pid as u32).filter(|pid| *pid != own && *pid != 0).collect()
}

/// O mesmo com limite de tempo, para muitos caminhos de uma vez.
pub fn users_of(paths: Vec<String>) -> HashMap<String, Vec<u32>> {
    let found = Arc::new(Mutex::new(HashMap::new()));
    let (theirs, (tell, done)) = (found.clone(), mpsc::channel::<()>());
    let _ = std::thread::Builder::new().name("file-users".into()).spawn(move || {
        for path in paths {
            let pids = users(&path);
            if let Ok(mut found) = theirs.lock() {
                found.insert(path.to_lowercase(), pids);
            }
        }
        let _ = tell.send(());
    });
    let _ = done.recv_timeout(Duration::from_secs(2));
    found.lock().map(|mut found| std::mem::take(&mut *found)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn o_que_se_conclui() {
        let (held, free) = (Some(true), Some(false));
        assert_eq!(verdict(held, held, held), Some(Lock::Closed));
        assert_eq!(verdict(free, held, held), Some(Lock::ReadOnly));
        assert_eq!(verdict(free, held, None), Some(Lock::NoWrite));
        assert_eq!(verdict(free, None, held), Some(Lock::NoDelete));
        assert_eq!(verdict(free, free, free), Some(Lock::Free));
        assert_eq!(verdict(free, None, free), None, "sem permissão para gravar não se sabe");
    }

    #[test]
    fn de_verdade() {
        let path = std::env::temp_dir().join("eys-trava.txt");
        let text = path.display().to_string();
        std::fs::write(&path, "x").unwrap();
        assert_eq!(test(&text), Some(Lock::Free));
        for (share, lock) in [(0, Lock::Closed), (1, Lock::ReadOnly), (3, Lock::NoDelete), (5, Lock::NoWrite), (7, Lock::Free)] {
            let file = std::fs::OpenOptions::new().read(true).share_mode(share).open(&path).unwrap();
            assert_eq!(test(&text), Some(lock), "repartindo {share}");
            let (all, late) = test_all(vec![text.clone(), "\\\\servidor\\x".into()]);
            assert_eq!((all.get(&text.to_lowercase()), all.len(), late), (Some(&lock), 1, false));
            drop(file);
        }
        println!("{:?}", users(&text));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(test(&text), None, "o que não existe não está travado");
    }
}
