//! O que o próprio arquivo de um programa diz dele: se é do MS-DOS, do Windows de 16 bits ou
//! do de 32, e se abre janelas ou é de console. E o que o Windows anotou sobre o arquivo: se
//! veio da Internet e em que modo de compatibilidade abre.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::reg::Key;
use crate::sys::{self, u16_at, u32_at, windows};
use crate::text::*;
use crate::win::*;

/// O tipo de programa e a plataforma, em português; vazios se o arquivo não é um executável
/// conhecido.
pub fn kind(head: &[u8]) -> (&'static str, &'static str) {
    if !matches!(head.get(..2), Some(b"MZ" | b"ZM")) {
        return ("", "");
    }
    let new = u32_at(head, 0x3C) as usize;
    match head.get(new..new.saturating_add(4)) {
        Some([b'P', b'E', 0, 0]) => {
            let platform = match u16_at(head, new + 4) {
                0x8664 | 0x0200 => "64 bits",
                _ => "32 bits",
            };
            let kind = match u16_at(head, new + 0x5C) {
                1 => "Nativo (kernel)",
                2 => "Janelas",
                3 => "Console",
                7 => "POSIX",
                _ => "",
            };
            (kind, platform)
        }
        // O sistema a que se destina: 1 = OS/2, 4 = modo 386.
        Some([b'N', b'E', ..]) if head.get(new + 0x36) == Some(&1) => ("OS/2", "16 bits"),
        Some([b'N', b'E', ..]) => ("Janelas", "16 bits"),
        Some([b'L', b'E' | b'X', ..]) => ("", ""),
        // Passou do que se leu: não se sabe. Dentro dele e sem outra marca, é do MS-DOS.
        None if new >= 0x40 && new < 1 << 28 && head.len() >= HEAD => ("", ""),
        _ => ("Console", "MS-DOS"),
    }
}

const HEAD: usize = 4096;

/// O começo de um arquivo, até `size` bytes.
pub fn head(path: &str, size: usize) -> Vec<u8> {
    part(path, 0, size)
}

/// Um pedaço de um arquivo, a partir de `from`.
fn part(path: &str, from: u32, size: usize) -> Vec<u8> {
    let name = z(path);
    let file = crate::aw!(CreateFileA / CreateFileW(name.ptr(), 0x8000_0000, 3, 0, 3, 0, 0));
    if file == INVALID {
        return Vec::new();
    }
    let (mut bytes, mut got) = (alloc::vec![0u8; size], 0);
    unsafe {
        if from != 0 {
            SetFilePointer(file, from as i32, 0, 0);
        }
        ReadFile(file, bytes.as_mut_ptr(), size as u32, &mut got, 0);
        CloseHandle(file);
    }
    bytes.truncate(got as usize);
    bytes
}

pub fn kind_of(path: &str) -> (&'static str, &'static str) {
    about(path).0
}

/// O tipo e a plataforma, e a versão do Windows mais antiga em que o arquivo diz abrir.
pub fn about(path: &str) -> ((&'static str, &'static str), (u16, u16)) {
    let head = head(path, HEAD);
    // Um ".com" do MS-DOS não tem cabeçalho nenhum.
    let kind = match kind(&head) {
        ("", "") if path.to_ascii_lowercase().ends_with(".com") => ("Console", "MS-DOS"),
        found => found,
    };
    (kind, oldest(&head))
}

/// Quando o arquivo foi compilado, em `FILETIME`. `None` quando não é um PE, ou quando o campo
/// guarda outra coisa: um resumo do conteúdo, nas compilações que se repetem iguais.
pub fn built(path: &str) -> Option<u64> {
    stamped(&head(path, HEAD), |from, size| part(path, from, size), crate::text::present())
}

fn stamped(d: &[u8], part: impl Fn(u32, usize) -> Vec<u8>, now: u64) -> Option<u64> {
    let at = u32_at(d, 0x3C) as usize;
    if d.get(..2) != Some(b"MZ") || d.get(at..at.checked_add(0x100)?)?.get(..4) != Some(b"PE\0\0") {
        return None;
    }
    let stamp = u32_at(d, at + 8);
    let when = since_1970(stamp);
    // Antes de 1993 não havia este formato; no futuro, o campo é outra coisa.
    if stamp < 725_846_400 || when > now {
        return None;
    }
    // A sétima pasta é a de depuração; uma entrada do tipo 16 avisa que ali não há data.
    let folder = at + 24 + if u16_at(d, at + 24) == 0x20B { 112 } else { 96 } + 6 * 8;
    let (debug, length) = (u32_at(d, folder), u32_at(d, folder + 4).min(28 * 32) as usize);
    let table = at + 24 + u16_at(d, at + 20) as usize;
    let place = (0..(u16_at(d, at + 6) as usize).min(96)).map(|i| table + i * 40).find_map(|s| {
        let (start, size) = (u32_at(d, s + 12), u32_at(d, s + 16));
        (debug != 0 && debug >= start && debug - start < size).then(|| debug - start + u32_at(d, s + 20))
    });
    let repeatable = place.is_some_and(|place| part(place, length).chunks_exact(28).any(|entry| u32_at(entry, 12) == 16));
    (!repeatable).then_some(when)
}

fn oldest(head: &[u8]) -> (u16, u16) {
    if head.get(..2) != Some(b"MZ") || head.len() < 0x40 {
        return (0, 0);
    }
    let new = u32_at(head, 0x3C) as usize;
    match head.get(new..new.saturating_add(0x60)) {
        Some(found) if found.starts_with(b"PE\0\0") => (u16_at(found, 0x48), u16_at(found, 0x4A)),
        // Os do Windows 3.1 e de antes: primeiro o número menor.
        Some(found) if found.starts_with(b"NE") && found[0x36] == 2 => (found[0x3F] as u16, found[0x3E] as u16),
        _ => (0, 0),
    }
}

/// Pelo nome com que o Windows foi vendido; sem um, o número.
pub fn oldest_text(version: (u16, u16)) -> String {
    match version {
        (0, _) => "",
        (4, 0) => "Windows 95 / NT 4.0",
        (4, 10) => "Windows 98",
        (4, 90) => "Windows Me",
        (5, 0) => "Windows 2000",
        (5, 1) => "Windows XP",
        (5, 2) => "Windows XP x64 / Server 2003",
        (6, 0) => "Windows Vista",
        (6, 1) => "Windows 7",
        (6, 2) => "Windows 8",
        (6, 3) => "Windows 8.1",
        (10, 0) => "Windows 10",
        (major, minor) => return format!("{major}.{minor}"),
    }
    .into()
}

/// O que o Windows XP com o SP2 grava ao lado de um arquivo que veio de fora: a zona.
pub fn downloaded(path: &str) -> &'static str {
    // Só o NTFS guarda, e só um caminho completo aceita o sufixo.
    if !windows().nt || windows().major < 5 || !sys::at_hand(path) {
        return "";
    }
    zone(&from_page(&head(&format!("{path}:Zone.Identifier"), 1024)))
}

fn zone(text: &str) -> &'static str {
    let id = crate::pages::ini_values(text, "ZoneTransfer").into_iter().find(|(name, _)| name.eq_ignore_ascii_case("ZoneId"));
    match id.as_ref().map_or("", |(_, value)| value.as_str()) {
        "3" => "Sim",
        "4" => "Sim, de um lugar que o Windows considera perigoso",
        _ => "",
    }
}

/// O modo de compatibilidade escolhido para um programa, por quem está usando o computador ou
/// para todos; do XP em diante.
pub fn compatibility(path: &str) -> String {
    if path.is_empty() || !windows().nt || windows().major < 5 {
        return String::new();
    }
    let key = "Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers";
    [HKCU, HKLM].into_iter().find_map(|root| Key::open(root, key)?.text(path)).map_or(String::new(), |text| layers(&text))
}

fn layers(text: &str) -> String {
    let one = |name: &str| match name.to_ascii_uppercase().as_str() {
        "WIN95" => "Windows 95".into(),
        "WIN98" => "Windows 98 / Me".into(),
        "NT4SP5" => "Windows NT 4.0 (SP5)".into(),
        "WIN2000" => "Windows 2000".into(),
        "256COLOR" => tr("256 cores"),
        "640X480" => "640 × 480".into(),
        "DISABLETHEMES" => tr("sem temas visuais"),
        _ => name.into(),
    };
    text.split_whitespace().map(one).collect::<Vec<String>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(new: u32, mark: &[u8], fields: &[(usize, u16)]) -> Vec<u8> {
        let mut bytes = alloc::vec![0u8; 512];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3C..0x40].copy_from_slice(&new.to_le_bytes());
        bytes[new as usize..new as usize + mark.len()].copy_from_slice(mark);
        for (at, value) in fields {
            bytes[new as usize + at..new as usize + at + 2].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn quando_foi_compilado() {
        let file = |stamp: u32, kind: u32| {
            let mut b = alloc::vec![0u8; 0x400];
            let mut put = |at: usize, bytes: &[u8]| b[at..at + bytes.len()].copy_from_slice(bytes);
            put(0, b"MZ");
            put(0x3C, &0x80u32.to_le_bytes());
            put(0x80, b"PE\0\0\x4C\x01\x01\0");
            put(0x88, &stamp.to_le_bytes());
            put(0x94, &224u16.to_le_bytes());
            put(0x98, &0x10Bu16.to_le_bytes());
            put(0x98 + 96 + 48, &0x1010u32.to_le_bytes());
            put(0x98 + 96 + 52, &28u32.to_le_bytes());
            for (at, value) in [(12, 0x1000u32), (16, 0x200), (20, 0x200)] {
                put(0x98 + 224 + at, &value.to_le_bytes());
            }
            put(0x21C, &kind.to_le_bytes());
            b
        };
        let ask = |b: &[u8]| stamped(b, |from, size| b.get(from as usize..from as usize + size).unwrap_or(&[]).to_vec(), since_1970(1_200_000_000));
        assert_eq!(ask(&file(996_000_000, 2)), Some(since_1970(996_000_000)));
        // Um resumo no lugar da data, uma data do futuro, uma velha demais e o que não é um PE.
        assert_eq!([ask(&file(996_000_000, 16)), ask(&file(1_300_000_000, 2)), ask(&file(5, 2)), ask(b"MZ"), ask(&[])], [None; 5]);
    }

    #[test]
    fn tipos_de_programa() {
        assert_eq!(kind(&file(0x80, b"PE\0\0", &[(4, 0x14C), (0x5C, 2)])), ("Janelas", "32 bits"));
        assert_eq!(kind(&file(0x80, b"PE\0\0", &[(4, 0x8664), (0x5C, 3)])), ("Console", "64 bits"));
        assert_eq!(kind(&file(0x80, b"NE", &[(0x36, 2)])), ("Janelas", "16 bits"));
        assert_eq!(kind(&file(0x80, b"NE", &[(0x36, 1)])), ("OS/2", "16 bits"));
        assert_eq!(kind(&file(0x80, b"LE", &[])), ("", ""));
        assert_eq!(kind(&file(0x80, b"??", &[])), ("Console", "MS-DOS"));
        // O começo novo além do que se leu, um texto e um arquivo vazio.
        let mut far = alloc::vec![0u8; HEAD];
        far[..2].copy_from_slice(b"MZ");
        far[0x3C..0x40].copy_from_slice(&0x2000u32.to_le_bytes());
        assert_eq!([kind(&far), kind(b"nada"), kind(b"")], [("", ""); 3]);
        assert_eq!([oldest(&far), oldest(b"nada"), oldest(b"")], [(0, 0); 3]);
        assert_eq!(oldest(&file(0x80, b"PE\0\0", &[(0x48, 4), (0x4A, 10)])), (4, 10));
        assert_eq!(oldest(&file(0x80, b"NE", &[(0x36, 2), (0x3E, 10), (0x3F, 3)])), (3, 10));
        assert_eq!([oldest_text((3, 10)), oldest_text((5, 1)), oldest_text((0, 0))], ["3.10", "Windows XP", ""]);
    }

    #[test]
    fn de_onde_veio_e_como_abre() {
        assert_eq!([zone("[ZoneTransfer]\r\nZoneId=3\r\n"), zone("[ZoneTransfer]\r\nZoneId=1"), zone("")], ["Sim", "", ""]);
        assert_eq!(layers("WIN98 256COLOR"), format!("Windows 98 / Me, {}", tr("256 cores")));
        assert_eq!(layers("Outro"), "Outro");
    }

    #[test]
    fn programas_desta_maquina() {
        for name in ["explorer.exe", "system32\\cmd.exe", "system32\\drivers\\ndis.sys"] {
            std::println!("{name}: {:?}", kind_of(&format!("{}\\{name}", sys::windows_folder())));
        }
        assert_eq!((kind_of("C:\\nao\\existe.exe"), downloaded("C:\\nao\\existe.exe")), (("", ""), ""));
    }
}
