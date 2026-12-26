//! O que o Windows guarda ao lado de um executável: de onde foi baixado (a marca que o
//! navegador deixa), o modo de compatibilidade pedido para ele e o resumo SHA-256, que
//! identifica o arquivo em qualquer computador.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash,
    BCryptFinishHash, BCryptHashData, BCryptOpenAlgorithmProvider,
};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
use windows::core::PCWSTR;

use crate::kept::Kept;

// --- De onde veio ------------------------------------------------------------------------

/// A marca que o navegador, o correio e o descompactador deixam no arquivo: a zona e, às
/// vezes, os endereços.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Origin {
    pub zone: Option<u32>,
    /// O endereço do arquivo, sem o que vem depois do "?".
    pub from: String,
    /// A página em que estava o endereço.
    pub page: String,
}

impl Origin {
    pub fn zone_text(&self) -> &'static str {
        match self.zone {
            Some(0) => "deste computador",
            Some(1) => "da rede local",
            Some(2) => "de um site confiável",
            Some(3) => "da Internet",
            Some(4) => "de um site restrito",
            _ => "",
        }
    }

    pub fn text(&self) -> String {
        let place = if self.from.is_empty() { &self.page } else { &self.from };
        match (self.zone_text(), place.as_str()) {
            (zone, "") => zone.to_string(),
            ("", place) => place.to_string(),
            (zone, place) => format!("{zone}: {place}"),
        }
    }
}

/// A marca de um arquivo; vazia se ele não tem (veio de outro jeito, ou alguém a tirou).
pub fn of(path: &str) -> Origin {
    static KNOWN: Mutex<Option<HashMap<String, Origin>>> = Mutex::new(None);
    if path.is_empty() {
        return Origin::default();
    }
    if let Some(found) = KNOWN.lock().ok().and_then(|known| known.as_ref()?.get(path).cloned()) {
        return found;
    }
    let mut data = Vec::new();
    let read = std::fs::File::open(format!("{}:Zone.Identifier", crate::compat::native(path))).and_then(|file| file.take(16 << 10).read_to_end(&mut data));
    let found = read.map_or(Origin::default(), |_| parse(&data));
    if let Ok(mut known) = KNOWN.lock() {
        let known = known.get_or_insert_with(HashMap::new);
        if known.len() > 8192 {
            known.clear();
        }
        known.insert(path.to_string(), found.clone());
    }
    found
}

fn parse(data: &[u8]) -> Origin {
    let text = match data {
        [0xFF, 0xFE, rest @ ..] => String::from_utf16_lossy(&rest.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<_>>()),
        _ => String::from_utf8_lossy(data).trim_start_matches('\u{feff}').to_string(),
    };
    let (mut out, mut inside) = (Origin::default(), false);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line.eq_ignore_ascii_case("[ZoneTransfer]");
        } else if let Some((name, value)) = line.split_once('=').filter(|_| inside) {
            match name.trim().to_ascii_lowercase().as_str() {
                "zoneid" => out.zone = value.trim().parse().ok().filter(|zone| *zone <= 4),
                "hosturl" => out.from = address(value.trim()),
                "referrerurl" => out.page = address(value.trim()),
                _ => {}
            }
        }
    }
    out
}

/// O endereço sem usuário, senha e parâmetros: ali costuma vir uma credencial de uso único.
fn address(text: &str) -> String {
    let text = text.split(['?', '#']).next().unwrap_or("");
    // "about:internet" é o que se escreve quando não se quer dizer de onde.
    if text.to_ascii_lowercase().starts_with("about:") {
        return String::new();
    }
    let Some((scheme, rest)) = text.split_once("://") else { return text.chars().take(400).collect() };
    let (host, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    format!("{scheme}://{host}{path}").chars().take(400).collect()
}

// --- Modo de compatibilidade --------------------------------------------------------------

/// O que se marcou na aba "Compatibilidade" das propriedades, por programa (em minúsculas).
static LAYERS: Kept<HashMap<String, String>> = Kept::new(Duration::from_secs(10), || {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
    const PATH: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers";
    let mut out: HashMap<String, String> = HashMap::new();
    // O que vale para todas as contas e o que vale para uma se somam.
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let Some(key) = crate::sections::Key::open(root, PATH, KEY_WOW64_64KEY) else { continue };
        for (path, kind, data) in key.values() {
            let words = out.entry(path.to_lowercase()).or_default();
            words.push(' ');
            words.push_str(&crate::sections::reg_text(kind, &data));
        }
    }
    out
});

/// O modo de compatibilidade de um programa ("" = nenhum); `None` enquanto não chega.
pub fn compatibility(path: &str) -> Option<String> {
    Some(LAYERS.get()?.get(&path.to_lowercase()).map_or(String::new(), |words| layers(words)))
}

pub fn compatibility_now(path: &str) -> String {
    LAYERS.wait().get(&path.to_lowercase()).map_or(String::new(), |words| layers(words))
}

/// Marcado, na aba "Compatibilidade", para rodar como administrador.
pub fn raised(path: &str) -> bool {
    LAYERS.wait().get(&path.to_lowercase()).is_some_and(|words| words.split_whitespace().any(|word| word.eq_ignore_ascii_case("RUNASADMIN")))
}

fn layers(words: &str) -> String {
    const KNOWN: [(&str, &str); 27] = [
        ("WIN95", "Windows 95"),
        ("WIN98", "Windows 98/Me"),
        ("NT4SP5", "Windows NT 4.0 SP5"),
        ("WIN2000", "Windows 2000"),
        ("WINXPSP2", "Windows XP SP2"),
        ("WINXPSP3", "Windows XP SP3"),
        ("WINSRV03SP1", "Windows Server 2003 SP1"),
        ("WINSRV08SP1", "Windows Server 2008 SP1"),
        ("VISTARTM", "Windows Vista"),
        ("VISTASP1", "Windows Vista SP1"),
        ("VISTASP2", "Windows Vista SP2"),
        ("WIN7RTM", "Windows 7"),
        ("WIN8RTM", "Windows 8"),
        ("RUNASADMIN", "sempre como administrador"),
        ("RUNASHIGHEST", "com o maior poder da conta"),
        ("RUNASINVOKER", "sem pedir elevação"),
        ("256COLOR", "256 cores"),
        ("16BITCOLOR", "65.536 cores"),
        ("640X480", "tela de 640 × 480"),
        ("DISABLETHEMES", "sem temas visuais"),
        ("DISABLEDWM", "sem composição da área de trabalho"),
        ("DISABLEDXMAXIMIZEDWINDOWEDMODE", "sem otimizações de tela inteira"),
        ("HIGHDPIAWARE", "escala feita pelo programa"),
        ("DPIUNAWARE", "escala feita pelo Windows"),
        ("GDIDPISCALING", "escala feita pelo Windows, com texto nítido"),
        ("PERPROCESSSYSTEMDPIFORCEON", "escala da tela em que é aberto"),
        ("PERPROCESSSYSTEMDPIFORCEOFF", "escala da tela da entrada no Windows"),
    ];
    let mut out: Vec<String> = Vec::new();
    // As duas juntas são uma escolha só da caixa do Windows.
    let words = words.to_ascii_uppercase().replace("GDIDPISCALING DPIUNAWARE", "GDIDPISCALING");
    for word in words.split_whitespace() {
        // "~", "$", "#" e "^" dizem de onde veio a escolha, não o que ela é.
        let word = word.trim_start_matches(['~', '$', '#', '^', '!']);
        if word.is_empty() {
            continue;
        }
        let text = KNOWN.iter().find(|(name, _)| *name == word).map_or(word, |(_, text)| *text).to_string();
        if !out.contains(&text) {
            out.push(text);
        }
    }
    out.join("; ")
}

// --- SHA-256 --------------------------------------------------------------------------------

type Stamp = (u64, u64);

#[derive(Default)]
struct Sums {
    /// Pelo caminho: como o arquivo estava e a soma ("" = não se pôde ler), com a hora.
    known: HashMap<String, (Stamp, Arc<str>, Instant)>,
    queue: VecDeque<String>,
    asked: HashSet<String>,
    working: bool,
}

static SUMS: Mutex<Option<Sums>> = Mutex::new(None);
/// De quanto em quanto tempo se confere se o arquivo ainda é o mesmo.
const CHECK: Duration = Duration::from_secs(60);

/// A soma do arquivo, feita quando alguém pede para ver e só uma por vez; `None` enquanto lê.
pub fn sha256(path: &str) -> Option<Arc<str>> {
    if path.is_empty() {
        return Some("".into());
    }
    let mut guard = SUMS.lock().unwrap_or_else(|poison| poison.into_inner());
    let sums = guard.get_or_insert_with(Sums::default);
    let known = sums.known.get(path).map(|(_, sum, at)| (sum.clone(), at.elapsed() > CHECK));
    if known.as_ref().is_none_or(|(_, old)| *old) && sums.asked.insert(path.to_string()) {
        sums.queue.push_back(path.to_string());
        if !sums.working {
            sums.working = std::thread::Builder::new().spawn(add_up).is_ok();
        }
    }
    known.map(|(sum, _)| sum)
}

fn add_up() {
    // Ler arquivos inteiros é trabalho de fundo: passa na frente quem está usando o computador.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    loop {
        let (path, before) = {
            let mut guard = SUMS.lock().unwrap_or_else(|poison| poison.into_inner());
            let Some(sums) = guard.as_mut() else { return };
            let Some(path) = sums.queue.pop_front() else {
                sums.working = false;
                return;
            };
            let before = sums.known.get(&path).map(|(stamp, sum, _)| (*stamp, sum.clone()));
            (path, before)
        };
        let stamp = stamp(&path);
        let sum = match before {
            Some((old, sum)) if old == stamp && !sum.is_empty() => sum,
            _ => hash(&path).unwrap_or_default().into(),
        };
        let mut guard = SUMS.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(sums) = guard.as_mut() {
            sums.asked.remove(&path);
            sums.known.insert(path, (stamp, sum, Instant::now()));
        }
    }
}

fn stamp(path: &str) -> Stamp {
    use std::os::windows::fs::MetadataExt;
    std::fs::metadata(&*crate::compat::native(path)).map_or((0, 0), |meta| (meta.len(), meta.last_write_time()))
}

fn hash(path: &str) -> Option<String> {
    let mut file = std::fs::File::open(&*crate::compat::native(path)).ok()?;
    let (mut algorithm, mut hash) = (BCRYPT_ALG_HANDLE::default(), BCRYPT_HASH_HANDLE::default());
    let (mut sum, mut piece) = ([0u8; 32], vec![0u8; 256 << 10]);
    // SAFETY: os dois identificadores se fecham aqui mesmo, tenha ou não dado certo.
    let done = unsafe {
        BCryptOpenAlgorithmProvider(&mut algorithm, BCRYPT_SHA256_ALGORITHM, PCWSTR::null(), BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0)).ok().ok()?;
        let mut done = BCryptCreateHash(algorithm, &mut hash, None, None, 0).is_ok();
        while done {
            match file.read(&mut piece) {
                Ok(0) => break,
                Ok(length) => done = BCryptHashData(hash, &piece[..length], 0).is_ok(),
                Err(_) => done = false,
            }
        }
        done = done && BCryptFinishHash(hash, &mut sum, 0).is_ok();
        if !hash.is_invalid() {
            let _ = BCryptDestroyHash(hash);
        }
        let _ = BCryptCloseAlgorithmProvider(algorithm, 0);
        done
    };
    done.then(|| sum.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marca_de_baixado() {
        let found = parse(b"[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://exemplo.com/baixar\r\nHostUrl=https://ana:senha@arquivos.exemplo.com/a/b.exe?assinatura=segredo#x\r\n");
        assert_eq!(found, Origin { zone: Some(3), from: "https://arquivos.exemplo.com/a/b.exe".into(), page: "https://exemplo.com/baixar".into() });
        assert_eq!(found.text(), "da Internet: https://arquivos.exemplo.com/a/b.exe");
        assert_eq!(parse(b"[ZoneTransfer]\nZoneId=3\nHostUrl=about:internet\n").text(), "da Internet");
        assert_eq!(parse(b"ZoneId=3\n[Outra]\nZoneId=1"), Origin::default());
        assert_eq!(parse(b"[ZoneTransfer]\nZoneId=77").text(), "");
        let wide: Vec<u8> = [0xFF, 0xFE].into_iter().chain("[ZoneTransfer]\r\nZoneId=1".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(parse(&wide).text(), "da rede local");
    }

    #[test]
    fn palavras_da_compatibilidade() {
        assert_eq!(layers(" ~ WIN7RTM RUNASADMIN"), "Windows 7; sempre como administrador");
        assert_eq!(layers("~ GDIDPISCALING DPIUNAWARE"), "escala feita pelo Windows, com texto nítido");
        assert_eq!(layers("$ ~ NovaPalavra #WIN8RTM ~ WIN8RTM"), "NOVAPALAVRA; Windows 8");
        assert_eq!(layers(" ~ "), "");
    }

    #[test]
    fn soma_de_um_arquivo() {
        let path = std::env::temp_dir().join("eys-soma.txt");
        std::fs::write(&path, "abc").unwrap();
        let path = path.to_string_lossy().into_owned();
        assert_eq!(hash(&path).as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let found = (0..300).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            sha256(&path)
        });
        assert_eq!(found.as_deref().map(|sum| &sum[..8]), Some("ba7816bf"));
        let _ = std::fs::remove_file(&path);
        assert_eq!(hash(&path), None);
    }
}
