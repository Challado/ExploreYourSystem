//! As escolhas da pessoa, num arquivo de texto: `chave=valor`, uma por linha.
//! Gravado a cada mudança. Fica ao lado do executável, se já houver um ali
//! (programa portátil); senão, na pasta de aplicativos da conta (Windows 2000 em
//! diante, e o 98 com o Internet Explorer novo); senão, na pasta do Windows.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::aw;
use crate::text::{read, z};
use crate::win::*;

const FILE: &str = "exploreyoursystem-classico.ini";

#[derive(Clone)]
pub struct Config {
    path: String,
    entries: Vec<(String, String)>,
}

impl Config {
    /// Lê o arquivo `given` ou, sem ele, o do lugar de costume.
    pub fn load(given: Option<String>) -> Self {
        let path = given.unwrap_or_else(place);
        let text = read_file(&path).map(|bytes| String::from_utf8_lossy(&bytes).to_string()).unwrap_or_default();
        let entries = text.lines().filter_map(|line| line.split_once('=')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
        let mut config = Self { path, entries };
        config.make_room();
        config
    }

    /// Os Sensores ganharam a coluna "Seu limite" antes da última e, depois, "Médio" entre
    /// o mínimo e o máximo: o que estava guardado para as outras segue com elas.
    fn make_room(&mut self) {
        const DONE: &str = "sensors.layout";
        let done = self.number(DONE, 1);
        // A versão do desenho, o lugar da coluna nova e quantas havia antes.
        for (version, place, count) in [(2, 4usize, 5usize), (3, 3, 6)] {
            if done >= version {
                continue;
            }
            for column in (place..count).rev() {
                if let Some(width) = self.get(&format!("sensors.width{column}")).map(String::from) {
                    self.set(&format!("sensors.width{}", column + 1), width);
                    self.remove(&format!("sensors.width{column}"));
                }
            }
            if let Some(columns) = self.get("sensors.columns").filter(|columns| !columns.is_empty()) {
                let mut shown: Vec<usize> = columns.split(',').filter_map(|v| v.parse().ok()).map(|v: usize| if v >= place { v + 1 } else { v }).collect();
                shown.push(place);
                shown.sort_unstable();
                self.set("sensors.columns", shown.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(","));
            }
            let sort = self.number("sensors.sort", 0);
            if sort >= place as i32 {
                self.set("sensors.sort", sort + 1);
            }
        }
        self.set(DONE, 3);
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    pub fn number(&self, key: &str, absent: i32) -> i32 {
        self.get(key).and_then(|v| v.parse().ok()).unwrap_or(absent)
    }
    pub fn on(&self, key: &str, absent: bool) -> bool {
        self.number(key, absent as i32) != 0
    }
    pub fn set(&mut self, key: &str, value: impl ToString) {
        let value = value.to_string();
        match self.entries.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => self.entries.push((key.to_string(), value)),
        }
    }

    /// As chaves que começam assim.
    pub fn names(&self, start: &str) -> Vec<String> {
        self.entries.iter().filter(|(k, _)| k.starts_with(start)).map(|(k, _)| k.clone()).collect()
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
    }

    pub fn save(&self) -> bool {
        let text: String = self.entries.iter().map(|(k, v)| format!("{k}={v}\r\n")).collect();
        write_file(&self.path, text.as_bytes())
    }
    pub fn path(&self) -> &str {
        &self.path
    }
}

fn place() -> String {
    let own = program();
    let beside = format!("{}\\{FILE}", folder_of(&own));
    if exists(&beside) {
        return beside;
    }
    let name = z("APPDATA");
    let data = read(260, |to, n| {
        aw!(GetEnvironmentVariableA / GetEnvironmentVariableW(name.ptr(), to, n));
    });
    if !data.is_empty() {
        let folder = format!("{data}\\ExploreYourSystem");
        let path = z(&folder);
        aw!(CreateDirectoryA / CreateDirectoryW(path.ptr(), 0));
        return format!("{folder}\\classico.ini");
    }
    format!("{}\\{FILE}", crate::sys::windows_folder())
}

/// O caminho deste executável.
pub fn program() -> String {
    read(260, |to, n| {
        aw!(GetModuleFileNameA / GetModuleFileNameW(0, to, n));
    })
}

pub fn folder_of(path: &str) -> &str {
    path.rfind('\\').map_or("", |at| &path[..at])
}

pub fn name_of(path: &str) -> &str {
    path.rfind('\\').map_or(path, |at| &path[at + 1..])
}

/// Abre um arquivo: `how` é 3 (só se existir) ou 2 (cria de novo).
pub fn open(path: &str, access: u32, how: u32) -> Option<H> {
    let name = z(path);
    let file = aw!(CreateFileA / CreateFileW(name.ptr(), access, 3, 0, how, 0x80, 0));
    (file != INVALID).then_some(file)
}

pub fn exists(path: &str) -> bool {
    open(path, 0x8000_0000, 3).map(|file| unsafe { CloseHandle(file) }).is_some()
}

pub fn read_file(path: &str) -> Option<Vec<u8>> {
    let file = open(path, 0x8000_0000, 3)?;
    let mut bytes = alloc::vec![0u8; unsafe { GetFileSize(file, core::ptr::null_mut()) }.min(1 << 22) as usize];
    let mut got = 0;
    unsafe {
        ReadFile(file, bytes.as_mut_ptr(), bytes.len() as u32, &mut got, 0);
        CloseHandle(file);
    }
    bytes.truncate(got as usize);
    Some(bytes)
}

pub fn write_file(path: &str, bytes: &[u8]) -> bool {
    let Some(file) = open(path, 0x4000_0000, 2) else { return false };
    let mut written = 0;
    unsafe {
        let ok = WriteFile(file, bytes.as_ptr(), bytes.len() as u32, &mut written, 0) != 0;
        CloseHandle(file);
        ok && written as usize == bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coluna_nova_nos_sensores() {
        for (before, after) in [("0,1,4", "0,1,3,5,6"), ("0,1,2", "0,1,2,3,5")] {
            let mut config = Config { path: String::new(), entries: Vec::new() };
            config.set("sensors.columns", before);
            config.set("sensors.width4", 77);
            config.make_room();
            config.make_room();
            assert_eq!((config.get("sensors.columns"), config.get("sensors.width4"), config.number("sensors.width6", 0)), (Some(after), None, 77));
        }
        // Quem já tinha a do limite só ganha a do meio.
        let mut config = Config { path: String::new(), entries: Vec::new() };
        for (key, value) in [("sensors.layout", "2"), ("sensors.columns", "0,1,3,4"), ("sensors.width3", "60"), ("sensors.sort", "3")] {
            config.set(key, value);
        }
        config.make_room();
        assert_eq!((config.get("sensors.columns"), config.get("sensors.width4"), config.get("sensors.sort")), (Some("0,1,3,4,5"), Some("60"), Some("4")));
    }
}
