//! A assinatura digital dos arquivos, do Windows 2000 em diante: a que vem dentro do arquivo e
//! a dos catálogos do Windows, que é como quase tudo do próprio sistema é assinado.
//!
//! Conferir é ler o arquivo inteiro: fica para uma linha de execução de baixa prioridade, uma
//! fila só, e a resposta é guardada enquanto o arquivo não mudar.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::aw;
use crate::cell::Shared;
use crate::pages::{self, Node, Row, t};
use crate::sys::{self, windows};
use crate::text::*;
use crate::win::*;

/// A coluna "Assinatura" de cada página que a tem; "Signatário" é a seguinte.
pub const COLUMNS: [(usize, usize); 9] = [(pages::TASKS, 32), (pages::WINDOWS, 31), (pages::PROCESSES, 47), (pages::MODULES, 11), (pages::SERVICES, 26), (pages::DRIVERS, 22), (pages::CONNECTIONS, 15), (pages::AUTORUNS, 9), (pages::FILES, 16)];

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Signature {
    pub code: u32,
    /// Veio de um catálogo do Windows, e não do arquivo.
    pub catalog: bool,
    pub signer: String,
}

// Os códigos do Windows que mudam a conclusão (winerror.h).
const UNREADABLE: u32 = u32::MAX;
const NO_SIGNATURE: u32 = 0x800B_0100;
const FORM_UNKNOWN: u32 = 0x800B_0003;
const PROVIDER_UNKNOWN: u32 = 0x800B_0001;
const BAD_DIGEST: u32 = 0x8009_6010;
const EXPIRED: u32 = 0x800B_0101;
const REVOKED: u32 = 0x800B_010C;
const DISTRUSTED: u32 = 0x800B_0111;
const UNTRUSTED_ROOT: u32 = 0x800B_0109;
const CHAINING: u32 = 0x800B_010A;

impl Signature {
    /// Em uma ou duas palavras, para a coluna.
    pub fn text(&self) -> &'static str {
        match self.code {
            0 => "Válida",
            NO_SIGNATURE | FORM_UNKNOWN | PROVIDER_UNKNOWN => "Sem assinatura",
            UNTRUSTED_ROOT | CHAINING => "Não confirmada",
            UNREADABLE => "Não foi possível ler",
            _ => "Inválida",
        }
    }
    /// Com o motivo, para os Detalhes.
    pub fn sentence(&self) -> &'static str {
        match self.code {
            0 if self.catalog => "Válida (num catálogo do Windows)",
            BAD_DIGEST => "Inválida: o arquivo foi alterado depois de assinado",
            EXPIRED => "Inválida: o certificado venceu",
            REVOKED => "Inválida: o certificado foi revogado",
            DISTRUSTED => "Inválida: este Windows foi instruído a recusar quem assinou",
            UNTRUSTED_ROOT => "Não confirmada: este computador não conhece a autoridade do certificado",
            CHAINING => "Não confirmada: faltam certificados neste computador para chegar à autoridade",
            _ => self.text(),
        }
    }
    fn unsigned(&self) -> bool {
        self.text() == "Sem assinatura"
    }
}

/// O 95, o 98, o Me e o NT 4 de fábrica não sabem conferir.
pub fn available() -> bool {
    windows().nt && windows().major >= 5
}

// --- A fila e o que já se sabe ---------------------------------------------------------------

struct Known {
    key: String,
    stamp: (u64, u32),
    signature: Signature,
}

#[derive(Default)]
struct State {
    /// Em ordem alfabética.
    known: Vec<Known>,
    queue: Vec<String>,
    working: bool,
}

static STATE: Shared<State> = Shared::new(State { known: Vec::new(), queue: Vec::new(), working: false });
/// Há respostas que a tela ainda não mostrou.
static FRESH: AtomicU32 = AtomicU32::new(0);

pub fn fresh() -> bool {
    FRESH.swap(0, Ordering::AcqRel) != 0
}

/// A assinatura de um arquivo; `None` = ainda não se sabe, e a conferência foi pedida.
pub fn of(path: &str) -> Option<Signature> {
    let key = path.to_uppercase();
    let (found, start) = STATE.with(|state| match state.known.binary_search_by(|known| known.key.cmp(&key)) {
        Ok(at) => (Some(state.known[at].signature.clone()), false),
        Err(_) => {
            if !state.queue.contains(&key) {
                state.queue.push(key);
            }
            (None, !core::mem::replace(&mut state.working, true))
        }
    });
    if start {
        let mut id = 0;
        let thread = unsafe { CreateThread(0, 0, work, 0, 0, &mut id) };
        if thread == 0 {
            STATE.with(|state| state.working = false);
        }
        unsafe { CloseHandle(thread) };
    }
    found
}

/// Esquece o que mudou desde a conferência: chamado quando a pessoa pede para reler.
pub fn recheck() {
    let list: Vec<(String, (u64, u32))> = STATE.with(|state| state.known.iter().map(|known| (known.key.clone(), known.stamp)).collect());
    let changed: Vec<String> = list.into_iter().filter(|(key, stamp)| sys::stamp_of(key).unwrap_or_default() != *stamp).map(|(key, _)| key).collect();
    STATE.with(|state| state.known.retain(|known| !changed.contains(&known.key)));
}

unsafe extern "system" fn work(_: usize) -> u32 {
    // Ler arquivos inteiros é trabalho de fundo: passa na frente quem usa o computador.
    unsafe { SetThreadPriority(GetCurrentThread(), -1) };
    loop {
        let next = STATE.with(|state| {
            state.working = !state.queue.is_empty();
            state.working.then(|| state.queue.remove(0))
        });
        let Some(key) = next else { return 0 };
        let (stamp, signature) = (sys::stamp_of(&key).unwrap_or_default(), check(&key));
        STATE.with(|state| {
            if let Err(at) = state.known.binary_search_by(|known| known.key.cmp(&key)) {
                state.known.insert(at, Known { key, stamp, signature });
            }
        });
        FRESH.store(1, Ordering::Release);
    }
}

/// Preenche as duas colunas nas linhas de uma página, se alguma delas está à vista: quem não
/// as pediu não paga por elas.
pub fn complete(page: usize, shown: &[usize], rows: &mut [Row]) {
    let Some((_, column)) = COLUMNS.iter().find(|(of, _)| *of == page) else { return };
    if !shown.iter().any(|at| at == column || *at == column + 1) {
        return;
    }
    for row in rows.iter_mut().filter(|row| row.node == Node::No && row.cells.len() > column + 1) {
        // Em Arquivos abertos, a linha é do arquivo e a assinatura, do programa que o abriu.
        let [verdict, signer] = texts(if page == pages::FILES { &row.cells[crate::handles::PROGRAM].text } else { &row.path });
        (row.cells[*column], row.cells[column + 1]) = (t(verdict), t(signer));
    }
}

fn texts(path: &str) -> [String; 2] {
    if !available() {
        return ["-".to_string(), "-".to_string()];
    }
    // Só o que está à mão: um arquivo de rede ou de CD demoraria para vir inteiro.
    if !sys::at_hand(path) {
        return [String::new(), String::new()];
    }
    of(path).map_or_else(|| [tr("Lendo…"), String::new()], |found| [tr(found.text()), found.signer])
}

// --- A conferência ------------------------------------------------------------------------------

/// Confere agora, na linha de execução de quem chama: primeiro a assinatura do próprio
/// arquivo e, se ela não serve, os catálogos do Windows.
pub fn check(path: &str) -> Signature {
    let name = z(path);
    let file = aw!(CreateFileA / CreateFileW(name.ptr(), 0x8000_0000, 7, 0, 3, 0, 0));
    if file == INVALID {
        return Signature { code: UNREADABLE, ..Signature::default() };
    }
    // `WINTRUST_FILE_INFO`: o tamanho, o nome, o arquivo aberto e o tipo dele, se se sabe.
    let info = [16usize, name.at(), file, 0];
    let mut own = ask(1, info.as_ptr() as usize);
    if own.code != 0 {
        if let Some(found) = catalogued(&name, file).filter(|found| found.code == 0 || own.unsigned()) {
            own = found;
        }
    }
    unsafe { CloseHandle(file) };
    own
}

/// Pergunta ao Windows e, antes de soltar a resposta, anota quem assinou. `choice`: 1 = um
/// arquivo, 2 = um catálogo.
fn ask(choice: usize, info: usize) -> Signature {
    // WINTRUST_ACTION_GENERIC_VERIFY_V2.
    let action = [0x00AA_C56Bu32, 0x11D0_CD44, 0xC000_C28C, 0xEE95_C24F];
    // `WINTRUST_DATA`: sem janela (2), sem perguntar por revogados, conferir (1) e usar só o
    // que já está neste computador.
    let mut data = [48usize, 0, 0, 2, 0, choice, info, 1, 0, 0, 0x1000, 0];
    unsafe {
        let code = WinVerifyTrust(INVALID, action.as_ptr(), data.as_mut_ptr()) as u32;
        let mut found = Signature { code, ..Signature::default() };
        if !found.unsigned() {
            found.signer = signer(data[8]);
        }
        data[7] = 2;
        WinVerifyTrust(INVALID, action.as_ptr(), data.as_mut_ptr());
        found
    }
}

unsafe fn signer(state: usize) -> String {
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        let signer = if provider == 0 { 0 } else { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) };
        let certificate = if signer == 0 { core::ptr::null() } else { WTHelperGetProvCertFromChain(signer, 0) };
        // `CRYPT_PROVIDER_CERT`: o tamanho e o certificado.
        if certificate.is_null() || *certificate.add(1) == 0 {
            return String::new();
        }
        let mut name = [0u16; 256];
        // CERT_NAME_SIMPLE_DISPLAY_TYPE.
        CertGetNameStringW(*certificate.add(1), 4, 0, 0, name.as_mut_ptr(), 255);
        from_wide(name.as_ptr()).trim().to_string()
    }
}

/// O resumo como os catálogos o escrevem: em hexadecimal, maiúsculo.
fn tag(hash: &[u8]) -> String {
    hash.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// Procura o resumo do arquivo nos catálogos do Windows. `None`: não está em nenhum.
fn catalogued(name: &Z, file: H) -> Option<Signature> {
    let (mut admin, mut hash, mut length) = (0usize, [0u8; 64], 64);
    unsafe {
        if CryptCATAdminAcquireContext(&mut admin, 0, 0) == 0 {
            return None;
        }
        let hashed = CryptCATAdminCalcHashFromFileHandle(file, &mut length, hash.as_mut_ptr(), 0) != 0 && (1..=64).contains(&length);
        let context = if hashed { CryptCATAdminEnumCatalogFromHash(admin, hash.as_ptr(), length, 0, 0) } else { 0 };
        let mut found = None;
        if context != 0 {
            // `CATALOG_INFO`: o tamanho e o caminho.
            let mut catalog = vec![0u32; 131];
            catalog[0] = 524;
            if CryptCATCatalogInfoFromContext(context, catalog.as_mut_ptr(), 0) != 0 {
                let tag = utf16(&tag(&hash[..length as usize]));
                // `WINTRUST_CATALOG_INFO`, sem o último campo, que só o Windows 8 ganhou.
                let info = [36usize, 0, catalog.as_ptr() as usize + 4, tag.as_ptr() as usize, name.at(), file, hash.as_ptr() as usize, length as usize, 0];
                found = Some(Signature { catalog: true, ..ask(2, info.as_ptr() as usize) });
            }
            CryptCATAdminReleaseCatalogContext(admin, context, 0);
        }
        CryptCATAdminReleaseContext(admin, 0);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_o_codigo_quer_dizer() {
        let text = |code: u32| Signature { code, ..Signature::default() }.text();
        assert_eq!([text(0), text(NO_SIGNATURE), text(BAD_DIGEST), text(UNTRUSTED_ROOT), text(UNREADABLE), text(5)], ["Válida", "Sem assinatura", "Inválida", "Não confirmada", "Não foi possível ler", "Inválida"]);
        assert_eq!(tag(&[0x0A, 0xFF, 0]), "0AFF00");
    }

    #[test]
    fn as_colunas_sao_as_da_assinatura() {
        for (page, column) in COLUMNS {
            assert_eq!([pages::PAGES[page].columns[column].name, pages::PAGES[page].columns[column + 1].name], ["Assinatura", "Signatário"], "{}", pages::PAGES[page].name);
        }
    }

    #[test]
    fn assinaturas_desta_maquina() {
        let folder = sys::windows_folder();
        for name in ["explorer.exe", "system32\\kernel32.dll", "system32\\nao-existe.dll"] {
            std::println!("{name}: {:?}", check(&format!("{folder}\\{name}")));
        }
        assert_eq!(check("C:\\nao\\existe.dll").code, UNREADABLE);
    }
}
