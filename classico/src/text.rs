//! Textos: a ida e a volta entre o programa (UTF-8) e o Windows, os idiomas, e
//! números, datas e tamanhos por extenso.
//!
//! O Windows NT (NT 4, 2000 e XP) guarda tudo em Unicode; o 95, o 98 e o Me, na
//! página de código da região. [`Z`] é um texto já no formato do Windows em uso,
//! e `aw!` escolhe a função que combina com ele.
//!
//! Os idiomas são os mesmos do programa principal (`../idiomas`), mais os poucos
//! textos que só existem aqui (`idiomas`): o `build.rs` separa os que aparecem
//! neste código. No 95, 98 e Me só entram na lista os idiomas que a página de
//! código da região consegue escrever.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use crate::win::*;

include!(concat!(env!("OUT_DIR"), "/idiomas.rs"));

/// Chama a versão "W" no Windows NT e a "A" nos outros.
#[macro_export]
macro_rules! aw {
    ($a:ident / $w:ident ($($x:expr),* $(,)?)) => { unsafe { if $crate::text::wide() { $w($($x),*) } else { $a($($x),*) } } };
}

/// Um texto pronto para o Windows, com o zero do fim: UTF-16 no NT, e nos outros
/// os bytes da página de código (dois em cada casa).
pub struct Z(Vec<u16>);

impl Z {
    pub fn ptr(&self) -> T {
        self.0.as_ptr()
    }
    /// Endereço, para as estruturas.
    pub fn at(&self) -> usize {
        self.0.as_ptr() as usize
    }
    /// Quantos bytes ocupa, com o zero do fim.
    pub fn bytes(&self) -> u32 {
        if wide() { self.0.len() as u32 * 2 } else { (0..).take_while(|&i| self.byte(i) != 0).count() as u32 + 1 }
    }
    fn byte(&self, i: usize) -> u8 {
        self.0[i / 2].to_le_bytes()[i % 2]
    }
    /// Copia para um campo de tamanho fixo, em bytes, sempre com o zero no fim.
    pub fn copy_to(&self, field: &mut [u8]) {
        let unit = if wide() { 2 } else { 1 };
        let bytes: Vec<u8> = self.0.iter().flat_map(|c| c.to_le_bytes()).collect();
        let n = (self.bytes() as usize - unit).min(field.len() - unit);
        field[..n].copy_from_slice(&bytes[..n]);
        field[n..].fill(0);
    }
}

pub fn wide() -> bool {
    crate::sys::windows().nt
}

/// Um texto já traduzido (ou que não se traduz) no formato do Windows.
pub fn z(text: &str) -> Z {
    if wide() {
        return Z(text.encode_utf16().chain([0]).collect());
    }
    let bytes = to_page(text).0;
    Z(bytes.chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).chain([0]).collect())
}

/// Os bytes na página de código da região, e se algum caractere não coube nela.
fn to_page(text: &str) -> (Vec<u8>, bool) {
    if text.is_ascii() {
        return (text.as_bytes().to_vec(), false);
    }
    let units: Vec<u16> = text.encode_utf16().map(plain).collect();
    let mut bytes = vec![0u8; units.len() * 2 + 2];
    let mut lost = 0;
    let n = unsafe { WideCharToMultiByte(0, 0, units.as_ptr(), units.len() as i32, bytes.as_mut_ptr(), bytes.len() as i32, core::ptr::null(), &mut lost) };
    bytes.truncate(n.max(0) as usize);
    (bytes, lost != 0)
}

/// Sinais que as páginas de código antigas não têm, pelo mais parecido.
fn plain(unit: u16) -> u16 {
    match unit {
        0x25B8 => b'>' as u16,           // ▸
        0x2192 => b'>' as u16,           // →
        0x00A0 | 0x202F | 0x2009 | 0x200A => b' ' as u16,
        0x2212 => b'-' as u16,
        0x02BB | 0x02BC => b'\'' as u16,
        other => other,
    }
}

/// Lê um texto que o Windows escreveu em `buffer`.
pub fn unz(buffer: &[u16]) -> String {
    if wide() {
        let n = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        return String::from_utf16_lossy(&buffer[..n]);
    }
    let bytes = unsafe { core::slice::from_raw_parts(buffer.as_ptr() as *const u8, buffer.len() * 2) };
    from_page(bytes)
}

/// Um texto da página de código da região, até o zero.
pub fn from_page(bytes: &[u8]) -> String {
    let n = bytes.iter().position(|c| *c == 0).unwrap_or(bytes.len());
    let bytes = &bytes[..n];
    if bytes.is_ascii() {
        return String::from_utf8_lossy(bytes).to_string();
    }
    let mut units = vec![0u16; n];
    let got = unsafe { MultiByteToWideChar(0, 0, bytes.as_ptr(), n as i32, units.as_mut_ptr(), n as i32) };
    String::from_utf16_lossy(&units[..got.max(0) as usize])
}

/// Um texto da página de código que termina em zero.
pub unsafe fn from_page_pointer(at: *const u8) -> String {
    let n = (0..65536).take_while(|&i| unsafe { *at.add(i) } != 0).count();
    from_page(unsafe { core::slice::from_raw_parts(at, n) })
}

/// Um texto para as funções que só existem no Windows NT.
/// Os bytes de um arquivo de texto que o Bloco de Notas deste Windows abre: a
/// página de código no 95, 98 e Me, UTF-16 no NT 4 e UTF-8 do 2000 em diante.
pub fn file_bytes(text: &str) -> Vec<u8> {
    let system = crate::sys::windows();
    if !system.nt {
        let mut bytes = to_page(text).0;
        while bytes.last() == Some(&0) {
            bytes.pop();
        }
        return bytes;
    }
    if system.major < 5 {
        return [0xFEFFu16].into_iter().chain(text.encode_utf16()).flat_map(|c| c.to_le_bytes()).collect();
    }
    [&[0xEF, 0xBB, 0xBF], text.as_bytes()].concat()
}

pub fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Um texto apontado por uma estrutura do Windows NT.
pub unsafe fn from_wide(at: *const u16) -> String {
    if at.is_null() {
        return String::new();
    }
    let n = (0..32768).take_while(|&i| unsafe { *at.add(i) } != 0).count();
    String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(at, n) })
}

/// Troca "%SystemRoot%" e as outras variáveis pelo que valem.
pub fn expand(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let from = z(text);
    read(1024, |to, n| {
        aw!(ExpandEnvironmentStringsA / ExpandEnvironmentStringsW(from.ptr(), to, n));
    })
}

/// O que um número de erro do Windows quer dizer, nas palavras dele.
pub fn explain(code: u32) -> String {
    let text = read(512, |to, n| {
        aw!(FormatMessageA / FormatMessageW(0x1200, 0, code, 0, to, n, 0));
    });
    text.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches('.').to_string()
}

/// Os segundos desde 1970 (UTC), como o `FILETIME`.
pub fn since_1970(seconds: u32) -> u64 {
    (seconds as u64 + 11_644_473_600) * 10_000_000
}

/// Lê um texto por uma função que recebe o espaço e o tamanho.
pub fn read(size: usize, call: impl FnOnce(*mut u16, u32)) -> String {
    let mut buffer = vec![0u16; size + 1];
    call(buffer.as_mut_ptr(), size as u32);
    unz(&buffer)
}

// --- Idiomas -----------------------------------------------------------------

/// O idioma em uso, pela posição em `LANGUAGES` (0 = português, o original).
///
/// Um ponteiro, e não um `Global`: as páginas demoradas são lidas noutra linha de execução.
/// A lista do idioma de antes fica: alguém pode estar com ela, e trocar de idioma é raro.
static LANGUAGE: AtomicPtr<Vec<&'static str>> = AtomicPtr::new(core::ptr::null_mut());

/// O código do idioma principal de cada região do Windows (`PRIMARYLANGID`).
const REGIONS: &[(u16, &str)] = &[
    (0x36, "af"), (0x5E, "am"), (0x01, "ar"), (0x2C, "az"), (0x23, "be"), (0x02, "bg"), (0x45, "bn"), (0x03, "ca"), (0x05, "cs"), (0x06, "da"),
    (0x07, "de"), (0x08, "el"), (0x0A, "es"), (0x25, "et"), (0x29, "fa"), (0x0B, "fi"), (0x64, "fil"), (0x0C, "fr"), (0x3C, "ga"), (0x0D, "he"),
    (0x39, "hi"), (0x0E, "hu"), (0x2B, "hy"), (0x21, "id"), (0x0F, "is"), (0x10, "it"), (0x11, "ja"), (0x37, "ka"), (0x3F, "kk"), (0x53, "km"),
    (0x12, "ko"), (0x40, "ky"), (0x6E, "lb"), (0x54, "lo"), (0x27, "lt"), (0x26, "lv"), (0x2F, "mk"), (0x50, "mn"), (0x3E, "ms"), (0x3A, "mt"),
    (0x55, "my"), (0x14, "nb"), (0x61, "ne"), (0x13, "nl"), (0x15, "pl"), (0x63, "ps"), (0x16, "pt"), (0x18, "ro"), (0x19, "ru"), (0x5B, "si"),
    (0x1B, "sk"), (0x24, "sl"), (0x77, "so"), (0x1C, "sq"), (0x1D, "sv"), (0x41, "sw"), (0x49, "ta"), (0x28, "tg"), (0x1E, "th"), (0x42, "tk"),
    (0x1F, "tr"), (0x22, "uk"), (0x20, "ur"), (0x43, "uz"), (0x2A, "vi"),
];

/// O idioma do Windows: o código usado em `LANGUAGES`.
fn code_of(region: u16) -> &'static str {
    let (primary, sub) = (region & 0x3FF, region >> 10);
    match (primary, sub) {
        (0x04, 1 | 3 | 5) => "zh-Hant",
        (0x04, _) => "zh-Hans",
        (0x1A, 2 | 6) => "sr-Latn",
        (0x1A, 3 | 7) => "sr",
        (0x1A, 5 | 8) => "bs",
        (0x1A, _) => "hr",
        _ => REGIONS.iter().find(|(id, _)| *id == primary).map_or("en", |(_, code)| code),
    }
}

/// Dá para escrever este idioma neste Windows?
fn fits(texts: &str) -> bool {
    wide() || !to_page(texts).1
}

/// Os idiomas que este Windows consegue escrever: posição e nome.
pub fn languages() -> Vec<(usize, &'static str)> {
    LANGUAGES
        .iter()
        .enumerate()
        .filter(|(_, (code, name, texts))| *code == "en" || fits(texts) && fits(name))
        .map(|(i, (_, name, _))| (i, *name))
        .collect()
}

/// O idioma em uso, pela posição em `LANGUAGES`.
static IN_USE: AtomicUsize = AtomicUsize::new(0);

/// O código do idioma em uso.
pub fn language() -> &'static str {
    code(IN_USE.load(Ordering::Relaxed))
}

pub fn code(position: usize) -> &'static str {
    LANGUAGES[position].0
}

/// Passa a usar o idioma `choice`; vazio, ou um que não cabe aqui, é o do Windows.
pub fn set_language(choice: &str) {
    let find = |code: &str| LANGUAGES.iter().find(|(c, ..)| *c == code).filter(|(_, _, texts)| fits(texts));
    let chosen = find(choice).or_else(|| find(code_of(unsafe { GetUserDefaultLangID() }))).or_else(|| LANGUAGES.iter().find(|(c, ..)| *c == "en"));
    let texts = chosen.map_or("", |l| l.2);
    IN_USE.store(chosen.and_then(|own| LANGUAGES.iter().position(|l| l.0 == own.0)).unwrap_or(0), Ordering::Relaxed);
    let list = if texts.is_empty() { core::ptr::null_mut() } else { Box::into_raw(Box::new(texts.split('\0').collect())) };
    LANGUAGE.store(list, Ordering::Release);
}

/// O texto no idioma escolhido. O `&` do atalho dos menus não conta.
pub fn tr(text: &str) -> String {
    let translated = |text: &str| {
        let at = KEYS.binary_search(&text).ok()?;
        unsafe { LANGUAGE.load(Ordering::Acquire).as_ref() }.and_then(|texts| texts.get(at)).map(|t| t.to_string())
    };
    if let Some(found) = translated(text) {
        return found;
    }
    if text.contains('&') {
        let bare = text.replace('&', "");
        if let Some(found) = translated(&bare) {
            // Mantém a letra do atalho, se ela existir na tradução.
            let key = text.split('&').nth(1).and_then(|rest| rest.chars().next());
            return match key.and_then(|key| found.char_indices().find(|(_, c)| c.eq_ignore_ascii_case(&key))) {
                Some((at, _)) => format!("{}&{}", &found[..at], &found[at..]),
                None => found,
            };
        }
    }
    text.to_string()
}

/// Uma frase com lugares (`{0}`, `{1}`), traduzida e preenchida.
pub fn fill(text: &str, values: &[&str]) -> String {
    let mut out = tr(text);
    for (i, value) in values.iter().enumerate() {
        out = out.replace(&format!("{{{i}}}"), value);
    }
    out
}

/// O texto traduzido, já no formato do Windows.
pub fn tz(text: &str) -> Z {
    z(&tr(text))
}

// --- Números, tamanhos e datas -------------------------------------------------

/// O sinal da região: 0xE é o decimal, 0xF o de milhar.
pub fn region(kind: u32, absent: &str) -> String {
    let mut buffer = [0u8; 16];
    if unsafe { GetLocaleInfoA(0x400, kind, buffer.as_mut_ptr(), 16) } == 0 { absent.to_string() } else { from_page(&buffer) }
}

/// Um inteiro com o separador de milhar da região.
pub fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let separator = region(0xF, ".");
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push_str(&separator);
        }
        out.push(c);
    }
    out
}

/// Um número em décimos ("12,3").
pub fn tenths(value: u64) -> String {
    format!("{}{}{}", thousands(value / 10), region(0xE, ","), value % 10)
}

/// Um percentual em décimos ("12,3 %").
pub fn percent(value: u32) -> String {
    format!("{} %", tenths(value as u64))
}

/// Bytes na unidade que couber.
pub fn size(bytes: u64) -> String {
    scaled(bytes, 1024, &["B", "KB", "MB", "GB", "TB"])
}

fn scaled(value: u64, step: u64, units: &[&str]) -> String {
    let (mut whole, mut unit) = (value * 10, 0);
    while whole >= step * 10 && unit + 1 < units.len() {
        whole /= step;
        unit += 1;
    }
    if unit == 0 || whole >= 1000 { format!("{} {}", thousands(whole / 10), units[unit]) } else { format!("{} {}", tenths(whole), units[unit]) }
}

/// Bytes por segundo, ou bits, conforme a opção.
pub fn rate(bytes: u64, in_bits: bool) -> String {
    if in_bits { scaled(bytes * 8, 1000, &["bps", "kbps", "Mbps", "Gbps"]) } else { format!("{}/s", size(bytes)) }
}

/// Segundos como "2 d 03:04:05".
pub fn duration(seconds: u64) -> String {
    let clock = format!("{:02}:{:02}:{:02}", seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    if seconds >= 86400 { format!("{} d {clock}", seconds / 86400) } else { clock }
}

/// A data e a hora de um `FILETIME` (UTC), no formato da região.
pub fn moment(time: u64) -> String {
    let (mut local, mut parts) = (0u64, [0u16; 8]);
    unsafe {
        FileTimeToLocalFileTime(&time, &mut local);
        FileTimeToSystemTime(&local, parts.as_mut_ptr());
    }
    format!("{} {}", date(&parts), clock(&parts))
}

/// A hora de agora, como `FILETIME` (UTC).
pub fn present() -> u64 {
    let mut time = 0;
    unsafe {
        SystemTimeToFileTime(now().as_ptr(), &mut time);
        LocalFileTimeToFileTime(&time, &mut time);
    }
    time
}

/// Uma data e hora em partes como um número só, para ordenar.
pub fn file_time(parts: &[u16; 8]) -> u64 {
    let mut time = 0;
    unsafe { SystemTimeToFileTime(parts.as_ptr(), &mut time) };
    time
}

pub fn now() -> [u16; 8] {
    let mut parts = [0u16; 8];
    unsafe { GetLocalTime(parts.as_mut_ptr()) };
    parts
}

pub fn clock(parts: &[u16; 8]) -> String {
    format!("{:02}:{:02}:{:02}", parts[4], parts[5], parts[6])
}

pub fn date(parts: &[u16; 8]) -> String {
    let mut buffer = [0u8; 40];
    let got = unsafe { GetDateFormatA(0x400, 1, parts.as_ptr(), 0, buffer.as_mut_ptr(), 40) };
    if got == 0 { format!("{:02}/{:02}/{}", parts[3], parts[1], parts[0]) } else { from_page(&buffer) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tamanhos() {
        assert_eq!(scaled(0, 1024, &["B", "KB"]), "0 B");
        assert_eq!(scaled(1023, 1024, &["B", "KB"]), format!("{} B", thousands(1023)));
        assert!(size(1536).ends_with("5 KB"));
        assert_eq!(size(300 << 20), "300 MB");
        assert_eq!(duration(90061), "1 d 01:01:01");
    }

    #[test]
    fn idiomas_completos_e_na_ordem() {
        assert!(KEYS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(LANGUAGES[0].0, "pt");
        assert!(LANGUAGES.len() > 70);
        for (code, _, texts) in &LANGUAGES[1..] {
            assert_eq!(texts.split('\0').count(), KEYS.len(), "{code}");
        }
        for (_, code) in REGIONS {
            assert!(LANGUAGES.iter().any(|(c, ..)| c == code), "{code}");
        }
    }

    #[test]
    fn traduz_com_atalho_e_lugares() {
        set_language("en");
        assert_eq!(tr("Processos"), "Processes");
        assert_eq!(tr("&Processos"), "&Processes");
        assert_eq!(tr("chrome.exe"), "chrome.exe");
        assert_eq!(fill("Finalizar {0}?", &["a.exe"]), "End a.exe?");
        set_language("pt");
        assert_eq!(tr("Processos"), "Processos");
        assert_eq!(code_of(0x416), "pt");
        assert_eq!(code_of(0x404), "zh-Hant");
        assert_eq!(code_of(0x81A), "sr-Latn");
    }

    #[test]
    fn campo_de_tamanho_fixo() {
        let mut field = [9u8; 8];
        z("abcdefgh").copy_to(&mut field);
        assert_eq!(&field[6..], if wide() { &[0, 0] } else { &[b'g', 0] });
    }
}
