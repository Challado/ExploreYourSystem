//! Histórico de arquivos: o que foi criado, excluído ou renomeado nos discos
//! fixos. Uma thread por disco fica parada em `ReadDirectoryChangesW`; os
//! avisos vão para uma fila curta que o programa esvazia a cada leitura.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, GetDriveTypeW, GetLogicalDrives, OPEN_EXISTING, ReadDirectoryChangesW,
};
use windows::Win32::System::IO::CancelIoEx;
use windows::core::PCWSTR;

/// O que aconteceu e com qual caminho.
pub struct Change {
    pub what: &'static str,
    pub path: String,
}

/// Quantos avisos a fila guarda entre duas leituras; o resto só é contado.
const QUEUE: usize = 400;

/// Pastas de arquivos temporários e de cache: mudam o tempo todo e afogariam
/// o histórico. Comparadas em minúsculas.
const NOISE: [&str; 14] = [
    "\\appdata\\local\\temp\\",
    "\\windows\\temp\\",
    "\\windows\\prefetch\\",
    "\\windows\\softwaredistribution\\",
    "\\windows\\serviceprofiles\\",
    "\\$recycle.bin\\",
    "\\system volume information\\",
    "\\inetcache\\",
    "\\cache\\",
    "\\code cache\\",
    "\\gpucache\\",
    "\\cache_data\\",
    "\\programdata\\microsoft\\",
    "\\appdata\\local\\microsoft\\",
];

struct Watcher {
    /// O identificador da pasta raiz, como número (HANDLE não é `Send`).
    handle: isize,
    thread: JoinHandle<()>,
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static WATCHERS: Mutex<Vec<Watcher>> = Mutex::new(Vec::new());
static CHANGES: Mutex<Vec<Change>> = Mutex::new(Vec::new());
/// Avisos que não couberam na fila desde a última leitura.
static DROPPED: AtomicUsize = AtomicUsize::new(0);

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Liga ou desliga o acompanhamento dos discos fixos.
pub fn set_enabled(on: bool) {
    let Ok(mut watchers) = WATCHERS.lock() else { return };
    if on == ENABLED.load(Ordering::Relaxed) {
        return;
    }
    ENABLED.store(on, Ordering::Relaxed);
    if on {
        for root in fixed_drives() {
            let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
            const FILE_LIST_DIRECTORY: u32 = 1;
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
            // FILE_FLAG_BACKUP_SEMANTICS é o que permite abrir uma pasta.
            let Ok(handle) = (unsafe { CreateFileW(PCWSTR(wide.as_ptr()), FILE_LIST_DIRECTORY, share, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, None) })
            else {
                continue;
            };
            let number = handle.0 as isize;
            let spawned = std::thread::Builder::new().name("filewatch".into()).spawn(move || watch(number, root));
            match spawned {
                Ok(thread) => watchers.push(Watcher { handle: number, thread }),
                Err(_) => unsafe {
                    let _ = CloseHandle(handle);
                },
            }
        }
    } else {
        // Cancela a espera de cada thread, aguarda todas e só então fecha.
        for watcher in watchers.iter() {
            unsafe {
                let _ = CancelIoEx(HANDLE(watcher.handle as *mut c_void), None);
            }
        }
        for watcher in watchers.drain(..) {
            let _ = watcher.thread.join();
            unsafe {
                let _ = CloseHandle(HANDLE(watcher.handle as *mut c_void));
            }
        }
        if let Ok(mut changes) = CHANGES.lock() {
            changes.clear();
        }
        DROPPED.store(0, Ordering::Relaxed);
    }
}

/// Os avisos acumulados e quantos ficaram de fora por falta de espaço.
pub fn drain() -> (Vec<Change>, usize) {
    let changes = CHANGES.lock().map(|mut list| std::mem::take(&mut *list)).unwrap_or_default();
    (changes, DROPPED.swap(0, Ordering::Relaxed))
}

/// As raízes dos discos fixos ("C:\").
fn fixed_drives() -> Vec<String> {
    const DRIVE_FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| format!("{}:\\", (b'A' + bit) as char))
        .filter(|root| {
            let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
            unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) == DRIVE_FIXED }
        })
        .collect()
}

/// A thread de um disco: espera mudanças e enfileira as que interessam.
fn watch(handle: isize, root: String) {
    let handle = HANDLE(handle as *mut c_void);
    // Alinhado em 4 bytes, como a estrutura dos avisos pede.
    let mut buffer = vec![0u32; 16 * 1024];
    let mut renamed_from = String::new();
    while ENABLED.load(Ordering::Relaxed) {
        let mut bytes = 0u32;
        let read = unsafe {
            ReadDirectoryChangesW(
                handle,
                buffer.as_mut_ptr() as *mut c_void,
                (buffer.len() * 4) as u32,
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                Some(&mut bytes),
                None,
                None,
            )
        };
        // Cancelado (o acompanhamento foi desligado) ou o disco sumiu.
        if read.is_err() {
            break;
        }
        // Zero bytes: houve mudanças demais para o buffer; elas se perderam.
        if bytes == 0 {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let data = buffer.as_ptr() as *const u8;
        let mut offset = 0usize;
        loop {
            // Cabeçalho: próximo (u32), ação (u32), tamanho do nome em bytes (u32), nome.
            if offset + 12 > bytes as usize {
                break;
            }
            // SAFETY: o deslocamento foi conferido contra o que a chamada devolveu.
            let (next, action, length) = unsafe {
                let header = data.add(offset) as *const u32;
                (*header as usize, *header.add(1), *header.add(2) as usize)
            };
            if offset + 12 + length > bytes as usize {
                break;
            }
            let name = unsafe { std::slice::from_raw_parts(data.add(offset + 12) as *const u16, length / 2) };
            let path = format!("{root}{}", String::from_utf16_lossy(name));
            match action {
                1 => push("Criado", path),
                2 => push("Excluído", path),
                // O nome antigo vem num aviso e o novo no seguinte.
                4 => renamed_from = path,
                5 => {
                    let from = std::mem::take(&mut renamed_from);
                    let old = from.rsplit('\\').next().unwrap_or("").to_string();
                    push_text("Renomeado", path, old);
                }
                _ => {}
            }
            if next == 0 {
                break;
            }
            offset += next;
        }
    }
}

fn noisy(path: &str) -> bool {
    let lower = path.to_lowercase();
    NOISE.iter().any(|part| lower.contains(part))
}

fn push(what: &'static str, path: String) {
    push_text(what, path, String::new());
}

/// Enfileira um aviso; `old` é o nome anterior, numa renomeação.
fn push_text(what: &'static str, path: String, old: String) {
    if noisy(&path) {
        return;
    }
    let Ok(mut changes) = CHANGES.lock() else { return };
    if changes.len() >= QUEUE {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let path = if old.is_empty() { path } else { format!("{path}|{old}") };
    changes.push(Change { what, path });
}
