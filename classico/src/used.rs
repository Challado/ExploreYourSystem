//! O que o Windows guarda sobre o uso dos programas: quantas vezes e quando cada um foi aberto
//! (a lista do menu Iniciar e a pasta Prefetch), e o que "Adicionar ou remover programas"
//! anotou de cada instalado. Do 2000 em diante; nada disso é escrito por aqui.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::config::name_of;
use crate::pages::files_in;
use crate::reg::Key;
use crate::sys::{self, u32_at, u64_at, windows};
use crate::win::*;

/// Um programa usado: o caminho (ou só o nome), quantas vezes e a última, em `FILETIME`.
#[derive(Debug, PartialEq, Clone)]
pub struct Used {
    pub path: String,
    pub times: u32,
    pub last: u64,
}

/// O menu Iniciar embaralha os nomes, trocando cada letra pela que está treze adiante.
fn unscrambled(text: &str) -> String {
    let turn = |c: char, first: u8| ((c as u8 - first + 13) % 26 + first) as char;
    text.chars().map(|c| match c {
        'a'..='z' => turn(c, b'a'),
        'A'..='Z' => turn(c, b'A'),
        _ => c,
    }).collect()
}

/// Um valor da lista: a sessão, a conta (que começa em cinco) e a última vez.
fn counted(name: &str, data: &[u8]) -> Option<Used> {
    let path = unscrambled(name);
    let path = path.strip_prefix("UEME_RUNPATH:")?;
    if data.len() != 16 || path.is_empty() {
        return None;
    }
    let (times, last) = (u32_at(data, 4).saturating_sub(5), u64_at(data, 8));
    (times > 0 && last > 0).then(|| Used { path: path.to_string(), times, last })
}

/// O que quem está usando o computador abriu pelo Explorer, do último para o primeiro.
pub fn opened() -> Vec<Used> {
    let path = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist\\{75048700-EF1F-11D0-9888-006097DEACF9}\\Count";
    let Some(key) = Key::open(HKCU, path) else { return Vec::new() };
    let mut out: Vec<Used> = key.values().into_iter().filter_map(|(name, _)| counted(&name, &key.bytes(&name)?.1)).collect();
    out.sort_by_key(|used| core::cmp::Reverse(used.last));
    out
}

/// Um arquivo da Prefetch do XP (versão 17): o programa, a última vez e quantas.
fn fetched(data: &[u8]) -> Option<Used> {
    if data.len() < 148 || u32_at(data, 0) != 17 || data[4..8] != *b"SCCA" {
        return None;
    }
    let units: Vec<u16> = data[16..76].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    let (last, times) = (u64_at(data, 120), u32_at(data, 144));
    (!units.is_empty() && last > 0 && times > 0).then(|| Used { path: String::from_utf16_lossy(&units), times, last })
}

/// O que qualquer conta abriu, do último para o primeiro; só no XP.
pub fn prefetched() -> Vec<Used> {
    if !windows().nt || (windows().major, windows().minor) < (5, 1) {
        return Vec::new();
    }
    let folder = format!("{}\\Prefetch", sys::windows_folder());
    let files = files_in(&folder).into_iter().filter(|name| name.to_ascii_lowercase().ends_with(".pf"));
    let mut out: Vec<Used> = files.filter_map(|name| fetched(&crate::image::head(&format!("{folder}\\{name}"), 148))).collect();
    out.sort_by_key(|used| core::cmp::Reverse(used.last));
    out
}

/// O que "Adicionar ou remover programas" anotou de um instalado; `None` no que ele não sabe.
#[derive(Default, Debug, PartialEq)]
pub struct Cached {
    pub size: Option<u64>,
    pub last: Option<u64>,
    pub frequency: Option<u32>,
}

/// O valor `SlowInfoCache`: o tamanho dele, se há nome, o espaço, a última vez e a frequência.
fn cached(data: &[u8]) -> Cached {
    if data.len() < 28 || u32_at(data, 0) != 0x228 {
        return Cached::default();
    }
    let (size, last, frequency) = (u64_at(data, 8), u64_at(data, 16), u32_at(data, 24));
    // Tudo em um é "não se sabe"; e nenhum programa ocupa um terabyte num Windows destes.
    Cached { size: Some(size).filter(|size| (1..1 << 40).contains(size)), last: Some(last).filter(|last| *last > 0 && *last < 1 << 62), frequency: Some(frequency).filter(|times| *times < 1 << 20 && last > 0 && last < 1 << 62) }
}

pub fn installed(name: &str) -> Cached {
    let path = format!("Software\\Microsoft\\Windows\\CurrentVersion\\App Management\\ARPCache\\{name}");
    Key::open(HKLM, &path).and_then(|key| key.bytes("SlowInfoCache")).map_or(Cached::default(), |(_, data)| cached(&data))
}

/// Os usos dos programas que moram numa pasta: quantos e o último.
pub fn within(list: &[Used], folder: &str) -> Option<(u32, u64)> {
    let folder = folder.trim().trim_matches('"').trim_end_matches('\\').to_lowercase();
    // "C:" ou a pasta do Windows inteira não são de um programa só.
    if folder.matches('\\').count() == 0 || folder == sys::windows_folder().to_lowercase() || name_of(&folder) == "system32" {
        return None;
    }
    let inside = |used: &&Used| used.path.to_lowercase().strip_prefix(&folder).is_some_and(|rest| rest.starts_with('\\'));
    list.iter().filter(inside).fold(None, |sum: Option<(u32, u64)>, used| Some(sum.map_or((used.times, used.last), |(times, last)| (times + used.times, last.max(used.last)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programas_abertos_pelo_menu() {
        let mut data = [0u8; 16];
        (data[4], data[15]) = (8, 1);
        let name = unscrambled("UEME_RUNPATH:C:\\Jogos\\a.exe");
        assert_eq!(name, "HRZR_EHACNGU:P:\\Wbtbf\\n.rkr");
        let used = counted(&name, &data).unwrap();
        assert_eq!((used.path.as_str(), used.times), ("C:\\Jogos\\a.exe", 3));
        // Outro Windows, com valores maiores; uma conta que não andou; e um atalho.
        assert!(counted(&name, &[0; 72]).is_none() && counted(&name, &[0; 16]).is_none() && counted(&unscrambled("UEME_RUNPIDL:x"), &data).is_none());
        let list = [used.clone(), Used { path: "C:\\Jogos\\b\\c.exe".into(), times: 2, last: 9 }];
        assert_eq!((within(&list, "C:\\jogos\\"), within(&list, "C:\\Jogo"), within(&list, "C:\\")), (Some((5, used.last)), None, None));
    }

    #[test]
    fn arquivos_da_prefetch() {
        let mut data = alloc::vec![0u8; 148];
        data[0] = 17;
        data[4..8].copy_from_slice(b"SCCA");
        for (at, unit) in "NOTEPAD.EXE".encode_utf16().enumerate() {
            data[16 + at * 2..18 + at * 2].copy_from_slice(&unit.to_le_bytes());
        }
        (data[120], data[144]) = (7, 4);
        assert_eq!(fetched(&data), Some(Used { path: "NOTEPAD.EXE".into(), times: 4, last: 7 }));
        data[0] = 23;
        assert!(fetched(&data).is_none() && fetched(&[]).is_none());
    }

    #[test]
    fn o_que_se_anotou_de_um_instalado() {
        let mut data = alloc::vec![0u8; 0x228];
        data[..4].copy_from_slice(&0x228u32.to_le_bytes());
        data[8..16].copy_from_slice(&5_000_000u64.to_le_bytes());
        data[16..24].copy_from_slice(&127_000_000_000_000_000u64.to_le_bytes());
        data[24] = 12;
        assert_eq!(cached(&data), Cached { size: Some(5_000_000), last: Some(127_000_000_000_000_000), frequency: Some(12) });
        data[8..28].fill(0xFF);
        assert_eq!((cached(&data), cached(&[0; 40])), (Cached::default(), Cached::default()));
    }
}
