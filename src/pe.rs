//! O que um executável ou DLL diz de si no cabeçalho (o formato PE, documentado pela
//! Microsoft): para que processador é, quando foi compilado, que defesas aceita.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::MetadataExt;

/// O cabeçalho, interpretado.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Header {
    /// IMAGE_FILE_MACHINE_*.
    pub machine: u16,
    /// IMAGE_SUBSYSTEM_*.
    pub subsystem: u16,
    /// IMAGE_DLLCHARACTERISTICS_*.
    pub traits: u16,
    /// Quando foi compilado, FILETIME; `None` quando o campo guarda outra coisa.
    pub built: Option<i64>,
    /// É código .NET.
    pub net: bool,
}

/// O arquivo por fora e por dentro. Datas em FILETIME, 0 = não se sabe.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct File {
    pub size: u64,
    pub created: i64,
    pub modified: i64,
    pub header: Option<Header>,
}

thread_local! {
    /// Cada arquivo é lido uma vez: em uso, ele não muda.
    static KNOWN: RefCell<HashMap<String, File>> = RefCell::new(HashMap::new());
}

/// O arquivo, lido na primeira vez e lembrado por esta thread.
pub fn known(path: &str) -> File {
    if path.is_empty() {
        return File::default();
    }
    if let Some(found) = KNOWN.with_borrow(|known| known.get(path).cloned()) {
        return found;
    }
    let found = read(path);
    KNOWN.with_borrow_mut(|known| {
        if known.len() > 4096 {
            known.clear();
        }
        known.insert(path.to_string(), found.clone());
    });
    found
}

pub fn read(path: &str) -> File {
    let Ok(mut file) = std::fs::File::open(&*crate::compat::native(path)) else { return File::default() };
    let Ok(meta) = file.metadata() else { return File::default() };
    let header = parse(|at, out| file.seek(SeekFrom::Start(at)).is_ok() && file.read_exact(out).is_ok(), crate::metrics::filetime_now());
    File { size: meta.len(), created: meta.creation_time() as i64, modified: meta.last_write_time() as i64, header }
}

/// Onde está uma função que o módulo publica, contado do começo dele. `read` lê da cópia que
/// está na memória de um processo, onde cada parte já está no lugar.
pub fn export(mut read: impl FnMut(u32, &mut [u8]) -> bool, wanted: &str) -> Option<u32> {
    let mut number = |at: u32| {
        let mut bytes = [0u8; 4];
        read(at, &mut bytes).then(|| u32::from_le_bytes(bytes))
    };
    if number(0)? as u16 != 0x5A4D {
        return None;
    }
    let nt = number(60)?;
    if number(nt)? != 0x4550 {
        return None;
    }
    // O cabeçalho opcional muda de tamanho com os bits; a primeira das pastas é a do que ele publica.
    let wide = number(nt + 24)? as u16 == 0x20B;
    let table = number(nt + 24 + if wide { 112 } else { 96 })?;
    if table == 0 {
        return None;
    }
    let (count, functions, names, orders) = (number(table + 24)?.min(1 << 16), number(table + 28)?, number(table + 32)?, number(table + 36)?);
    // Os nomes estão em ordem alfabética.
    let (mut low, mut high) = (0, count);
    while low < high {
        let middle = (low + high) / 2;
        let at = number(names + middle * 4)?;
        let mut name = Vec::new();
        while name.len() <= wanted.len() && !name.contains(&0) {
            name.extend(number(at + name.len() as u32)?.to_le_bytes());
        }
        name.truncate(name.iter().position(|&c| c == 0).unwrap_or(name.len()));
        match name.as_slice().cmp(wanted.as_bytes()) {
            std::cmp::Ordering::Less => low = middle + 1,
            std::cmp::Ordering::Greater => high = middle,
            std::cmp::Ordering::Equal => {
                let order = number(orders + middle * 2)? & 0xFFFF;
                return number(functions + order * 4).filter(|at| *at != 0);
            }
        }
    }
    None
}

/// A cópia do módulo que está na memória de um processo tem o mesmo cabeçalho, mas as
/// posições são as de memória: aqui só se lê do arquivo.
fn parse(mut read: impl FnMut(u64, &mut [u8]) -> bool, now: i64) -> Option<Header> {
    let mut dos = [0u8; 64];
    if !read(0, &mut dos) || dos[..2] != *b"MZ" {
        return None;
    }
    let at = u32::from_le_bytes(dos[60..64].try_into().ok()?) as u64;
    // Assinatura (4), cabeçalho COFF (20) e o opcional, que tem 224 ou 240 bytes.
    let mut nt = [0u8; 24 + 240];
    let short = !read(at, &mut nt);
    if short && !read(at, &mut nt[..24 + 224]) || nt[..4] != *b"PE\0\0" {
        return None;
    }
    let u16_at = |at: usize| u16::from_le_bytes([nt[at], nt[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([nt[at], nt[at + 1], nt[at + 2], nt[at + 3]]);
    let optional = u16_at(20) as u64;
    // PE32 ou PE32+: as pastas de dados começam 16 bytes depois no segundo.
    let folders = 24 + match u16_at(24) {
        0x10B => 96,
        0x20B => 112,
        _ => return None,
    };
    let folder = |index: usize| if u32_at(folders - 4) as usize > index { (u32_at(folders + index * 8), u32_at(folders + index * 8 + 4)) } else { (0, 0) };
    let (debug, net) = (folder(6), folder(14));
    let (machine, sections, stamp) = (u16_at(4), u16_at(6), u32_at(8));
    let (subsystem, traits) = (u16_at(24 + 68), u16_at(24 + 70));

    // Uma compilação reproduzível põe um resumo do conteúdo no lugar da data, e avisa com
    // uma entrada do tipo 16 na pasta de depuração.
    let mut table = vec![0u8; sections.min(96) as usize * 40];
    let mut repeatable = false;
    if debug.0 != 0 && read(at + 24 + optional, &mut table) {
        let word = |at: usize| u32::from_le_bytes([table[at], table[at + 1], table[at + 2], table[at + 3]]);
        let place = (0..table.len() / 40).map(|i| i * 40).find_map(|i| {
            let (start, size, raw) = (word(i + 12), word(i + 16).max(word(i + 8)), word(i + 20));
            (debug.0 >= start && debug.0 < start.saturating_add(size)).then(|| (debug.0 - start) as u64 + raw as u64)
        });
        let mut entries = vec![0u8; (debug.1 as usize).min(28 * 32) / 28 * 28];
        if let Some(place) = place
            && read(place, &mut entries)
        {
            repeatable = entries.chunks_exact(28).any(|entry| entry[12..16] == 16u32.to_le_bytes());
        }
    }
    let date = stamp as i64 * 10_000_000 + 116_444_736_000_000_000;
    // Antes de 1993 não havia este formato; no futuro, o campo é outra coisa.
    let sane = stamp >= 725_846_400 && date <= now;
    Some(Header { machine, subsystem, traits, built: (sane && !repeatable).then_some(date), net: net.0 != 0 })
}

/// O processador para que um executável foi feito.
pub fn machine_text(machine: u16) -> &'static str {
    match machine {
        0x014C => "x86",
        0x8664 => "x64",
        0xAA64 => "ARM64",
        0x01C0 | 0x01C2 | 0x01C4 => "ARM",
        0x0200 => "Itanium",
        _ => "",
    }
}

impl Header {
    pub fn subsystem_text(&self) -> &'static str {
        match self.subsystem {
            1 => "Nativo (kernel)",
            2 => "Janelas",
            3 => "Console",
            7 => "POSIX",
            9 => "Windows CE",
            10..=13 => "Firmware (EFI)",
            14 => "Xbox",
            16 => "Inicialização do Windows",
            _ => "",
        }
    }

    /// As defesas que o arquivo aceita, pelas siglas de sempre.
    pub fn guards(&self) -> String {
        let bits = [(0x0040, "ASLR"), (0x0020, "ASLR de 64 bits"), (0x0100, "DEP"), (0x4000, "CFG"), (0x0080, "assinatura exigida"), (0x1000, "AppContainer")];
        let on: Vec<&str> = bits.iter().filter(|(bit, _)| self.traits & bit != 0).map(|(_, name)| *name).collect();
        if on.is_empty() { "Nenhuma".to_string() } else { on.join(", ") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 133_800_000_000_000_000;

    /// Um executável de mentira: x64, com uma seção que contém a pasta de depuração.
    fn image(stamp: u32, debug_kind: u32) -> Vec<u8> {
        let mut b = vec![0u8; 0x600];
        let mut put = |at: usize, bytes: &[u8]| b[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"MZ");
        put(60, &0x80u32.to_le_bytes());
        put(0x80, b"PE\0\0");
        put(0x84, &0x8664u16.to_le_bytes());
        put(0x86, &1u16.to_le_bytes());
        put(0x88, &stamp.to_le_bytes());
        put(0x94, &240u16.to_le_bytes());
        let optional = 0x98;
        put(optional, &0x20Bu16.to_le_bytes());
        put(optional + 68, &3u16.to_le_bytes());
        put(optional + 70, &0x4160u16.to_le_bytes());
        put(optional + 108, &16u32.to_le_bytes());
        put(optional + 112 + 6 * 8, &0x1010u32.to_le_bytes());
        put(optional + 112 + 6 * 8 + 4, &28u32.to_le_bytes());
        put(optional + 112 + 14 * 8, &0x1100u32.to_le_bytes());
        let section = optional + 240;
        put(section + 8, &0x200u32.to_le_bytes());
        put(section + 12, &0x1000u32.to_le_bytes());
        put(section + 16, &0x200u32.to_le_bytes());
        put(section + 20, &0x400u32.to_le_bytes());
        put(0x410 + 12, &debug_kind.to_le_bytes());
        b
    }

    fn of(b: &[u8]) -> Option<Header> {
        parse(|at, out| b.get(at as usize..at as usize + out.len()).map(|part| out.copy_from_slice(part)).is_some(), NOW)
    }

    #[test]
    fn cabecalho() {
        // 01/01/2020 00:00:00 UTC.
        let header = of(&image(1_577_836_800, 2)).unwrap();
        assert_eq!((header.machine, header.subsystem, header.net), (0x8664, 3, true));
        assert_eq!(header.built, Some(132_223_104_000_000_000));
        assert_eq!(header.guards(), "ASLR, ASLR de 64 bits, DEP, CFG");
        // Compilação reproduzível, data no futuro e data impossível: não há data.
        assert_eq!(of(&image(1_577_836_800, 16)).unwrap().built, None);
        assert_eq!(of(&image(0xF000_0000, 2)).unwrap().built, None);
        assert_eq!(of(&image(5, 2)).unwrap().built, None);
        assert!(of(b"MZ").is_none() && of(&image(0, 2)[..0x100]).is_none());
        assert_eq!(Header::default().guards(), "Nenhuma");
    }

    #[test]
    fn funcao_publicada() {
        // De 32 bits, com três nomes: a posição do nome leva à ordem, e ela à função.
        let mut b = vec![0u8; 0x400];
        let mut numbers = vec![(0, 0x5A4D), (60, 0x40), (0x40, 0x4550), (0x58, 0x10B), (0x58 + 96, 0x100)];
        numbers.extend([(0x118, 3), (0x11C, 0x140), (0x120, 0x160), (0x124, 0x180)]);
        numbers.extend([(0x140, 0x1111), (0x144, 0x2222), (0x148, 0x3333), (0x160, 0x200), (0x164, 0x210), (0x168, 0x220)]);
        for (at, number) in numbers {
            b[at..at + 4].copy_from_slice(&(number as u32).to_le_bytes());
        }
        for (i, name) in [&b"Aa"[..], b"NtTudo", b"Rtl"].into_iter().enumerate() {
            b[0x200 + i * 16..][..name.len()].copy_from_slice(name);
            b[0x180 + i * 2] = 2 - i as u8;
        }
        let find = |name: &str| export(|at, out| b.get(at as usize..at as usize + out.len()).map(|part| out.copy_from_slice(part)).is_some(), name);
        assert_eq!((find("Aa"), find("NtTudo"), find("Rtl"), find("NtTud"), find("Z")), (Some(0x3333), Some(0x2222), Some(0x1111), None, None));
        assert_eq!(export(|_, _| false, "Aa"), None);
    }

    #[test]
    fn funcao_da_ntdll_carregada() {
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let library = unsafe { GetModuleHandleW(windows::core::w!("ntdll.dll")) }.unwrap();
        let address = unsafe { GetProcAddress(library, windows::core::s!("NtQuerySystemInformation")) }.unwrap() as usize;
        // SAFETY: a biblioteca está na memória deste processo, e as posições vêm do cabeçalho dela.
        let read = |at: u32, out: &mut [u8]| unsafe {
            std::ptr::copy_nonoverlapping((library.0 as *const u8).add(at as usize), out.as_mut_ptr(), out.len());
            true
        };
        assert_eq!(export(read, "NtQuerySystemInformation").map(|at| at as usize + library.0 as usize), Some(address));
    }

    #[test]
    fn executavel_desta_maquina() {
        let me = std::env::current_exe().unwrap().to_string_lossy().to_string();
        let file = known(&me);
        println!("{file:?}");
        assert!(file.size > 0 && file.header.is_some());
        assert_eq!(machine_text(file.header.unwrap().machine), if cfg!(target_pointer_width = "64") { "x64" } else { "x86" });
    }
}
