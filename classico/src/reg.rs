//! O registro do Windows.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::aw;
use crate::text::{from_page, unz, z};
use crate::win::*;

pub struct Key(H);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    pub fn open(root: H, path: &str) -> Option<Self> {
        Self::with(root, path, 0x20019)
    }
    /// Para mudar valores.
    pub fn edit(root: H, path: &str) -> Option<Self> {
        Self::with(root, path, 0x2001F)
    }
    fn with(root: H, path: &str, access: u32) -> Option<Self> {
        let (path, mut key) = (z(path), 0);
        (aw!(RegOpenKeyExA / RegOpenKeyExW(root, path.ptr(), 0, access, &mut key)) == 0).then_some(Self(key))
    }
    pub fn create(root: H, path: &str) -> Option<Self> {
        let (path, mut key, mut what) = (z(path), 0, 0);
        (aw!(RegCreateKeyExA / RegCreateKeyExW(root, path.ptr(), 0, 0, 0, 0x2001F, 0, &mut key, &mut what)) == 0).then_some(Self(key))
    }

    /// O tipo e os bytes de um valor.
    pub fn bytes(&self, name: &str) -> Option<(u32, Vec<u8>)> {
        let name = z(name);
        let (mut kind, mut size) = (0, 0);
        // Em `HKEY_DYN_DATA` o tamanho não vem sozinho: pede-se logo com espaço.
        let mut data = vec![0u8; 1024];
        for _ in 0..3 {
            size = data.len() as u32;
            match aw!(RegQueryValueExA / RegQueryValueExW(self.0, name.ptr(), 0, &mut kind, data.as_mut_ptr(), &mut size)) {
                0 => break,
                234 if (size as usize) < 1 << 20 => data = vec![0u8; (size as usize).max(data.len() * 2)],
                _ => return None,
            }
        }
        data.truncate(size as usize);
        Some((kind, data))
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.bytes(name).map(|(kind, data)| as_text(kind, &data))
    }
    pub fn number(&self, name: &str) -> Option<u32> {
        self.bytes(name).filter(|(_, data)| data.len() >= 4).map(|(_, data)| crate::sys::u32_at(&data, 0))
    }

    pub fn set_text(&self, name: &str, value: &str) -> bool {
        let (name, value) = (z(name), z(value));
        aw!(RegSetValueExA / RegSetValueExW(self.0, name.ptr(), 0, 1, value.ptr() as *const u8, value.bytes())) == 0
    }
    pub fn delete(&self, name: &str) -> bool {
        let name = z(name);
        aw!(RegDeleteValueA / RegDeleteValueW(self.0, name.ptr())) == 0
    }

    /// Os nomes das chaves de dentro.
    pub fn keys(&self) -> Vec<String> {
        let mut list = Vec::new();
        loop {
            let (mut name, mut size) = ([0u16; 260], 260);
            if aw!(RegEnumKeyExA / RegEnumKeyExW(self.0, list.len() as u32, name.as_mut_ptr(), &mut size, 0, 0, 0, 0)) != 0 {
                return list;
            }
            list.push(unz(&name));
        }
    }

    /// Os valores: nome e texto.
    pub fn values(&self) -> Vec<(String, String)> {
        let mut list = Vec::new();
        for index in 0.. {
            let (mut name, mut size, mut kind) = (vec![0u16; 1024], 1024, 0);
            let mut data = vec![0u8; 8192];
            let mut data_size = data.len() as u32;
            match aw!(RegEnumValueA / RegEnumValueW(self.0, index, name.as_mut_ptr(), &mut size, 0, &mut kind, data.as_mut_ptr(), &mut data_size)) {
                0 => list.push((unz(&name), as_text(kind, &data[..data_size as usize]))),
                234 => {}
                _ => break,
            }
        }
        list
    }
}

fn as_text(kind: u32, data: &[u8]) -> String {
    match kind {
        1 | 2 | 7 if crate::text::wide() => {
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            unz(&units)
        }
        1 | 2 | 7 => from_page(data),
        4 => alloc::format!("{}", crate::sys::u32_at(data, 0)),
        _ => String::new(),
    }
}
