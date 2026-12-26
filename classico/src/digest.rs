//! O resumo de um arquivo (SHA-1 e SHA-256), pela biblioteca do próprio Windows: serve para
//! conferir se ele é igual ao de outro computador.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::aw;
use crate::text::z;
use crate::win::*;

/// O nome, o número do cálculo e o tipo de provedor que o faz: o SHA-256 é do XP com o SP3.
const KINDS: [(&str, u32, u32); 2] = [("SHA-1", 0x8004, 1), ("SHA-256", 0x800C, 24)];

/// Um cálculo em andamento.
struct Hash {
    provider: usize,
    hash: usize,
}

impl Hash {
    fn new(kind: u32, provider: u32) -> Option<Self> {
        let mut out = Self { provider: 0, hash: 0 };
        unsafe {
            // CRYPT_VERIFYCONTEXT: sem usar chave nenhuma da pessoa.
            (CryptAcquireContextA(&mut out.provider, 0, 0, provider, 0xF000_0000) != 0 && CryptCreateHash(out.provider, kind, 0, 0, &mut out.hash) != 0).then_some(out)
        }
    }
    fn add(&self, data: &[u8]) -> bool {
        unsafe { CryptHashData(self.hash, data.as_ptr(), data.len() as u32, 0) != 0 }
    }
    fn finish(&self) -> String {
        let (mut bytes, mut size) = ([0u8; 32], 32);
        // HP_HASHVAL.
        if unsafe { CryptGetHashParam(self.hash, 2, bytes.as_mut_ptr(), &mut size, 0) } == 0 {
            return String::new();
        }
        bytes[..size.min(32) as usize].iter().map(|byte| alloc::format!("{byte:02x}")).collect()
    }
}

impl Drop for Hash {
    fn drop(&mut self) {
        unsafe {
            CryptDestroyHash(self.hash);
            CryptReleaseContext(self.provider, 0);
        }
    }
}

/// Os que este Windows sabe calcular.
pub fn kinds() -> Vec<&'static str> {
    KINDS.iter().filter(|(_, kind, provider)| Hash::new(*kind, *provider).is_some()).map(|(name, ..)| *name).collect()
}

/// Os resumos de um arquivo, na ordem de `kinds`; vazio se não deu para ler, ou se `stop`
/// mandou parar no meio.
pub fn of(path: &str, stop: impl Fn() -> bool) -> Vec<String> {
    let all: Vec<Hash> = KINDS.iter().filter_map(|(_, kind, provider)| Hash::new(*kind, *provider)).collect();
    let name = z(path);
    let file = aw!(CreateFileA / CreateFileW(name.ptr(), 0x8000_0000, 3, 0, 3, 0x0800_0000, 0));
    if file == INVALID {
        return Vec::new();
    }
    let (mut data, mut whole) = (vec![0u8; 64 << 10], false);
    while !stop() {
        let mut got = 0;
        if unsafe { ReadFile(file, data.as_mut_ptr(), data.len() as u32, &mut got, 0) } == 0 {
            break;
        }
        if got == 0 {
            whole = true;
            break;
        }
        if !all.iter().all(|hash| hash.add(&data[..got as usize])) {
            break;
        }
    }
    unsafe { CloseHandle(file) };
    if whole { all.iter().map(Hash::finish).collect() } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumos_conhecidos() {
        // Os exemplos publicados com o padrão, do texto "abc".
        for (kind, expected) in [(0, "a9993e364706816aba3e25717850c26c9cd0d89d"), (1, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")] {
            let hash = Hash::new(KINDS[kind].1, KINDS[kind].2).unwrap();
            assert!(hash.add(b"abc"));
            assert_eq!(hash.finish(), expected);
        }
        assert!(of("C:\\nao\\existe", || false).is_empty());
        let own = alloc::format!("{}\\system32\\kernel32.dll", crate::sys::windows_folder());
        assert!(of(&own, || true).is_empty() && of(&own, || false).len() == kinds().len());
    }
}
