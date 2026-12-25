//! A assinatura digital de um arquivo: se confere, e de quem é.
//!
//! Quem usa pergunta por [`of`], que nunca espera: devolve o que já se sabe ou
//! `None`, e a conferência (que lê o arquivo inteiro) corre numa thread daqui.
//! O que foi conferido fica guardado enquanto o arquivo tiver o mesmo tamanho e
//! a mesma data. Nada é perguntado à internet: vale o que este computador sabe.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FILETIME, HANDLE, HWND};
use windows::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext, CryptCATAdminCalcHashFromFileHandle, CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows::Win32::Security::Cryptography::{CERT_CONTEXT, CERT_NAME_ISSUER_FLAG, CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL,
    WTD_CHOICE_CATALOG, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
use windows::core::{GUID, PCWSTR};

/// O que se conclui da assinatura de um arquivo.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Verdict {
    /// Assinado, íntegro e por quem este Windows confia.
    Valid,
    /// Assinado, mas a assinatura não vale: o arquivo mudou, o certificado venceu ou foi recusado.
    Invalid,
    /// Assinado, por quem este computador não tem como confirmar.
    Unconfirmed,
    Unsigned,
    /// O arquivo não pôde ser lido.
    Unreadable,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Signature {
    pub verdict: Verdict,
    /// O nome no certificado de quem assinou ("" = não há).
    pub signer: String,
    /// Quem emitiu esse certificado.
    pub issuer: String,
    /// O carimbo de tempo da assinatura, FILETIME (0 = sem carimbo).
    pub signed: i64,
    /// A assinatura está num catálogo do Windows, e não no próprio arquivo.
    pub catalog: bool,
    /// O código com que o Windows recusou (0 = aceita).
    pub code: u32,
}

impl Signature {
    fn bare(verdict: Verdict, code: u32) -> Self {
        Self { verdict, signer: String::new(), issuer: String::new(), signed: 0, catalog: false, code }
    }

    /// Uma palavra, para uma célula ou um filtro rápido.
    pub fn text(&self) -> &'static str {
        match self.verdict {
            Verdict::Valid => "Válida",
            Verdict::Invalid => "Inválida",
            Verdict::Unconfirmed => "Não confirmada",
            Verdict::Unsigned => "Sem assinatura",
            Verdict::Unreadable => "Não foi possível ler",
        }
    }

    /// A frase inteira, com o motivo, para uma ficha.
    pub fn sentence(&self) -> &'static str {
        match (self.verdict, self.code) {
            (Verdict::Valid, _) if self.catalog => "Válida (num catálogo do Windows)",
            (Verdict::Valid, _) => "Válida",
            (Verdict::Invalid, BAD_DIGEST) => "Inválida: o arquivo foi alterado depois de assinado",
            (Verdict::Invalid, EXPIRED) => "Inválida: o certificado venceu",
            (Verdict::Invalid, REVOKED) => "Inválida: o certificado foi revogado",
            (Verdict::Invalid, DISTRUSTED) => "Inválida: este Windows foi instruído a recusar quem assinou",
            (Verdict::Unconfirmed, UNTRUSTED_ROOT) => "Não confirmada: este computador não conhece a autoridade do certificado",
            (Verdict::Unconfirmed, CHAINING) => "Não confirmada: faltam certificados neste computador para chegar à autoridade",
            _ => self.text(),
        }
    }
}

/// O que mostrar enquanto a resposta não chega.
pub const WAITING: &str = "Lendo…";

/// O texto de uma célula "Assinatura".
pub fn cell(path: &str) -> &'static str {
    if path.is_empty() { "" } else { of(path).map_or(WAITING, |found| found.text()) }
}

/// O texto de uma célula "Signatário".
pub fn signer_cell(path: &str) -> String {
    if path.is_empty() { String::new() } else { of(path).map_or(WAITING.to_string(), |found| found.signer.clone()) }
}

// Os códigos do Windows que mudam a conclusão (winerror.h).
const NO_SIGNATURE: u32 = 0x800B_0100;
const FORM_UNKNOWN: u32 = 0x800B_0003;
const PROVIDER_UNKNOWN: u32 = 0x800B_0001;
const BAD_DIGEST: u32 = 0x8009_6010;
const EXPIRED: u32 = 0x800B_0101;
const REVOKED: u32 = 0x800B_010C;
const DISTRUSTED: u32 = 0x800B_0111;
const UNTRUSTED_ROOT: u32 = 0x800B_0109;
const CHAINING: u32 = 0x800B_010A;

fn verdict(code: u32) -> Verdict {
    match code {
        0 => Verdict::Valid,
        NO_SIGNATURE | FORM_UNKNOWN | PROVIDER_UNKNOWN => Verdict::Unsigned,
        UNTRUSTED_ROOT | CHAINING => Verdict::Unconfirmed,
        _ => Verdict::Invalid,
    }
}

// --- A fila e o que já se sabe ------------------------------------------------------------

/// De quanto em quanto tempo se olha se um arquivo conhecido mudou.
const RECHECK: Duration = Duration::from_secs(60);
/// Quantas conferências ao mesmo tempo.
const WORKERS: usize = 2;
/// Quantos arquivos lembrar, para não crescer sem fim.
const LIMIT: usize = 20_000;

struct Known {
    size: u64,
    date: u64,
    signature: Arc<Signature>,
    checked: Instant,
}

#[derive(Default)]
struct State {
    known: HashMap<String, Known>,
    queue: VecDeque<String>,
    /// Na fila ou sendo conferidos agora.
    asked: HashSet<String>,
    workers: usize,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static WORK: Condvar = Condvar::new();

fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.lock().ok().map(|mut state| f(state.get_or_insert_with(State::default)))
}

/// A assinatura do arquivo; `None` = ainda não se sabe (e a conferência foi pedida).
pub fn of(path: &str) -> Option<Arc<Signature>> {
    if path.is_empty() {
        return None;
    }
    let key = path.to_lowercase();
    with(|state| {
        let known = state.known.get(&key).map(|known| (known.signature.clone(), known.checked.elapsed() > RECHECK));
        if known.as_ref().is_none_or(|(_, old)| *old) && state.asked.insert(key.clone()) {
            state.queue.push_back(key);
            if state.workers < WORKERS && std::thread::Builder::new().spawn(work).is_ok() {
                state.workers += 1;
            }
            WORK.notify_one();
        }
        known.map(|(signature, _)| signature)
    })
    .flatten()
}

fn work() {
    // Ler arquivos inteiros é trabalho de fundo: passa na frente quem está usando o computador.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    loop {
        let Ok(mut guard) = STATE.lock() else { return };
        let path = loop {
            let Some(state) = guard.as_mut() else { return };
            if let Some(path) = state.queue.pop_front() {
                break path;
            }
            // Sem serviço por um tempo, a thread vai embora; outra nasce quando precisar.
            let Ok((again, waited)) = WORK.wait_timeout(guard, Duration::from_secs(20)) else { return };
            guard = again;
            let Some(state) = guard.as_mut() else { return };
            if waited.timed_out() && state.queue.is_empty() {
                state.workers -= 1;
                return;
            }
        };
        let before = guard.as_ref().and_then(|state| state.known.get(&path)).map(|known| (known.size, known.date, known.signature.clone()));
        drop(guard);
        let (size, date) = stamp(&path);
        let signature = match before {
            Some((old_size, old_date, signature)) if (old_size, old_date) == (size, date) && signature.verdict != Verdict::Unreadable => signature,
            _ => Arc::new(check(&path)),
        };
        with(|state| {
            state.asked.remove(&path);
            if state.known.len() >= LIMIT {
                state.known.clear();
            }
            state.known.insert(path, Known { size, date, signature, checked: Instant::now() });
        });
    }
}

/// O tamanho e a data do arquivo, que dizem se ele ainda é o que foi conferido.
fn stamp(path: &str) -> (u64, u64) {
    use std::os::windows::fs::MetadataExt;
    std::fs::metadata(&*crate::compat::native(path)).map_or((0, 0), |meta| (meta.len(), meta.last_write_time()))
}

// --- A conferência ----------------------------------------------------------------------------

/// Confere agora, na thread de quem chama: primeiro a assinatura que vem dentro
/// do arquivo e, se ela não serve, os catálogos do Windows (é assim que quase
/// tudo do próprio sistema é assinado).
pub fn check(path: &str) -> Signature {
    let Ok(file) = std::fs::File::open(&*crate::compat::native(path)) else { return Signature::bare(Verdict::Unreadable, 0) };
    let handle = HANDLE(file.as_raw_handle());
    let name = wide(path);
    let own = embedded(&name, handle);
    if own.verdict == Verdict::Valid {
        return own;
    }
    catalogued(&name, handle).filter(|found| found.verdict == Verdict::Valid || own.verdict == Verdict::Unsigned).unwrap_or(own)
}

fn wide(path: &str) -> Vec<u16> {
    std::ffi::OsStr::new(path).encode_wide().chain(Some(0)).collect()
}

/// Só no Windows 8 as estruturas ganharam o último campo; o 7 recebe o tamanho antigo.
fn size_for<T>(last: usize) -> u32 {
    if crate::compat::version() >= (6, 2) { size_of::<T>() as u32 } else { last as u32 }
}

fn embedded(name: &[u16], file: HANDLE) -> Signature {
    let mut info = WINTRUST_FILE_INFO { cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32, pcwszFilePath: PCWSTR(name.as_ptr()), hFile: file, ..Default::default() };
    ask(WINTRUST_DATA { dwUnionChoice: WTD_CHOICE_FILE, Anonymous: WINTRUST_DATA_0 { pFile: &mut info }, ..Default::default() })
}

/// Pergunta ao Windows e, antes de soltar a resposta, anota quem assinou.
fn ask(mut data: WINTRUST_DATA) -> Signature {
    data.cbStruct = size_for::<WINTRUST_DATA>(std::mem::offset_of!(WINTRUST_DATA, pSignatureSettings));
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
    let mut action: GUID = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // Sem janela e sem perguntas: (HWND)-1 é o que diz isso.
    let nobody = HWND(-1isize as *mut c_void);
    unsafe {
        let code = WinVerifyTrust(nobody, &mut action, &mut data as *mut _ as *mut c_void) as u32;
        let mut signature = Signature::bare(verdict(code), code);
        if signature.verdict != Verdict::Unsigned {
            signer(data.hWVTStateData, &mut signature);
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(nobody, &mut action, &mut data as *mut _ as *mut c_void);
        signature
    }
}

/// O nome de quem assinou, o de quem emitiu o certificado e o carimbo de tempo.
unsafe fn signer(state: HANDLE, signature: &mut Signature) {
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() {
            return;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        let Some(signer) = signer.as_ref() else { return };
        if signer.csCertChain > 0
            && let Some(first) = signer.pasCertChain.as_ref()
        {
            signature.signer = name_of(first.pCert, 0);
            signature.issuer = name_of(first.pCert, CERT_NAME_ISSUER_FLAG);
        }
        // Sem carimbo, essa data é só a de agora.
        if signer.csCounterSigners > 0 {
            signature.signed = date(signer.sftVerifyAsOf);
        }
    }
}

fn date(time: FILETIME) -> i64 {
    ((time.dwHighDateTime as i64) << 32) | time.dwLowDateTime as i64
}

unsafe fn name_of(certificate: *const CERT_CONTEXT, flags: u32) -> String {
    if certificate.is_null() {
        return String::new();
    }
    let mut buffer = [0u16; 512];
    let length = unsafe { CertGetNameStringW(certificate, CERT_NAME_SIMPLE_DISPLAY_TYPE, flags, None, Some(&mut buffer)) } as usize;
    String::from_utf16_lossy(&buffer[..length.saturating_sub(1).min(buffer.len())]).trim().to_string()
}

/// Procura o resumo do arquivo nos catálogos do Windows. `None`: não está em nenhum.
fn catalogued(name: &[u16], file: HANDLE) -> Option<Signature> {
    // Os catálogos de hoje usam SHA-256; os mais velhos (e os do Windows 7), SHA-1.
    [true, false].into_iter().find_map(|modern| {
        let admin = if modern { crate::compat::catalog_sha256()? } else { sha1_catalogs()? };
        let found = unsafe { in_catalogs(admin, modern, name, file) };
        unsafe {
            let _ = CryptCATAdminReleaseContext(admin, 0);
        }
        found
    })
}

fn sha1_catalogs() -> Option<isize> {
    let mut admin = 0isize;
    unsafe { CryptCATAdminAcquireContext(&mut admin, None, None) }.ok()?;
    Some(admin)
}

unsafe fn in_catalogs(admin: isize, modern: bool, name: &[u16], file: HANDLE) -> Option<Signature> {
    let mut hash = [0u8; 64];
    let mut length = hash.len() as u32;
    unsafe {
        let done = if modern {
            crate::compat::catalog_hash(admin, file, &mut length, hash.as_mut_ptr())
        } else {
            CryptCATAdminCalcHashFromFileHandle(file, &mut length, Some(hash.as_mut_ptr()), None).as_bool()
        };
        if !done || length == 0 || length as usize > hash.len() {
            return None;
        }
        let hash = &mut hash[..length as usize];
        let context = CryptCATAdminEnumCatalogFromHash(admin, hash, None, None);
        if context == 0 {
            return None;
        }
        let mut info = CATALOG_INFO { cbStruct: size_of::<CATALOG_INFO>() as u32, ..Default::default() };
        let found = CryptCATCatalogInfoFromContext(context, &mut info, 0).is_ok().then(|| {
            let tag = wide(&tag(hash));
            let mut member = WINTRUST_CATALOG_INFO {
                cbStruct: size_for::<WINTRUST_CATALOG_INFO>(std::mem::offset_of!(WINTRUST_CATALOG_INFO, hCatAdmin)),
                pcwszCatalogFilePath: PCWSTR(info.wszCatalogFile.as_ptr()),
                pcwszMemberTag: PCWSTR(tag.as_ptr()),
                pcwszMemberFilePath: PCWSTR(name.as_ptr()),
                hMemberFile: file,
                pbCalculatedFileHash: hash.as_mut_ptr(),
                cbCalculatedFileHash: hash.len() as u32,
                hCatAdmin: admin,
                ..Default::default()
            };
            let signature = ask(WINTRUST_DATA { dwUnionChoice: WTD_CHOICE_CATALOG, Anonymous: WINTRUST_DATA_0 { pCatalog: &mut member }, ..Default::default() });
            Signature { catalog: true, ..signature }
        });
        let _ = CryptCATAdminReleaseCatalogContext(admin, context, 0);
        found
    }
}

/// O nome com que um arquivo aparece num catálogo: o resumo dele em hexadecimal.
fn tag(hash: &[u8]) -> String {
    hash.iter().map(|byte| format!("{byte:02X}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conclusao_de_cada_codigo() {
        assert_eq!(verdict(0), Verdict::Valid);
        assert_eq!(verdict(NO_SIGNATURE), Verdict::Unsigned);
        assert_eq!(verdict(FORM_UNKNOWN), Verdict::Unsigned);
        assert_eq!(verdict(UNTRUSTED_ROOT), Verdict::Unconfirmed);
        assert_eq!(verdict(BAD_DIGEST), Verdict::Invalid);
        assert_eq!(Signature::bare(Verdict::Invalid, 0x8009_6004).sentence(), "Inválida");
        assert!(Signature::bare(Verdict::Invalid, BAD_DIGEST).sentence().contains("alterado"));
        assert_eq!(tag(&[0x0A, 0xFF, 0x00]), "0AFF00");
    }

    #[test]
    fn sem_assinatura_e_sem_arquivo() {
        let folder = std::env::temp_dir().join(format!("assinatura-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("solto.exe");
        std::fs::write(&file, b"MZ nada aqui").unwrap();
        let path = file.to_string_lossy().to_string();
        assert_eq!(check(&path).verdict, Verdict::Unsigned);
        // A primeira pergunta não espera; a resposta chega depois.
        let mut found = of(&path);
        assert!(found.is_none());
        for _ in 0..200 {
            if found.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
            found = of(&path);
        }
        assert_eq!(found.unwrap().text(), "Sem assinatura");
        assert_eq!(check(&folder.join("não existe.exe").to_string_lossy()).verdict, Verdict::Unreadable);
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(of("").is_none());
    }

    #[test]
    fn assinaturas_desta_maquina() {
        let system = std::env::var("SystemRoot").unwrap_or_default();
        for name in ["explorer.exe", "System32\\kernel32.dll", "System32\\notepad.exe", "System32\\drivers\\ntfs.sys"] {
            let path = format!("{system}\\{name}");
            println!("{path}: {:?}", check(&path));
        }
    }
}
