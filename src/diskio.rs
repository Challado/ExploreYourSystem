//! O que cada processo leu e gravou no disco de verdade. As contagens de E/S comuns somam
//! tudo o que passou pela função de ler (rede, cache, dispositivos); estas, do Windows 8 em
//! diante e só para administradores, contam o que chegou aos discos.

use std::collections::HashMap;
use std::ffi::c_void;

/// SystemFullProcessInformation: a lista de processos, com um complemento em cada um.
const CLASS: u32 = 148;
/// Tamanhos por ponteiro: a entrada do processo sem as threads (SYSTEM_PROCESS_INFORMATION),
/// a de cada thread estendida (SYSTEM_EXTENDED_THREAD_INFORMATION) e a comum, que é o começo dela.
const PROCESS: usize = if cfg!(target_pointer_width = "64") { 0x100 } else { 0xB8 };
const THREAD: usize = if cfg!(target_pointer_width = "64") { 0x88 } else { 0x60 };
const PID: usize = if cfg!(target_pointer_width = "64") { 0x50 } else { 0x44 };
const SWITCHES: usize = if cfg!(target_pointer_width = "64") { 0x40 } else { 0x30 };

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buffer: *mut c_void, length: u32, returned: *mut u32) -> i32;
}

/// Bytes lidos e gravados nos discos desde que o processo nasceu.
pub type Counters = [u64; 2];

#[derive(Default)]
pub struct Reader {
    buffer: Vec<u64>,
}

impl Reader {
    /// Os totais de cada processo; `None` se este Windows não responde (ou não a nós).
    pub fn read(&mut self) -> Option<HashMap<u32, Counters>> {
        const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
        if self.buffer.is_empty() {
            self.buffer.resize(192 * 1024, 0);
        }
        for _ in 0..4 {
            let (length, mut needed) = ((self.buffer.len() * 8) as u32, 0u32);
            let status = unsafe { NtQuerySystemInformation(CLASS, self.buffer.as_mut_ptr() as *mut c_void, length, &mut needed) };
            if status >= 0 {
                // SAFETY: um vetor de u64 lido como bytes, dentro do que ele tem.
                let bytes = unsafe { std::slice::from_raw_parts(self.buffer.as_ptr() as *const u8, self.buffer.len() * 8) };
                return parse(&bytes[..(needed as usize).clamp(1, bytes.len())]);
            }
            if status != LENGTH_MISMATCH {
                return None;
            }
            self.buffer.resize((needed as usize).div_ceil(8).max(self.buffer.len()) + 8 * 1024, 0);
        }
        None
    }
}

/// O complemento começa logo depois das threads: bytes lidos, bytes gravados, três contagens
/// de operações e o total de trocas de contexto. Esse total nunca é menor que a soma das
/// threads vivas: é o que prova que o complemento está onde se espera.
fn parse(bytes: &[u8]) -> Option<HashMap<u32, Counters>> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let u64_at = |at: usize| Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?));
    let (mut found, mut refused, mut offset) = (HashMap::new(), 0usize, 0usize);
    loop {
        let (next, threads, pid) = (u32_at(offset)? as usize, u32_at(offset + 4)? as usize, u32_at(offset + PID)?);
        let extra = offset + PROCESS + threads.checked_mul(THREAD)?;
        let end = if next == 0 { bytes.len() } else { offset + next };
        let switches: u64 = (0..threads).map(|i| u32_at(offset + PROCESS + i * THREAD + SWITCHES).unwrap_or(0) as u64).sum();
        match (extra + 48 <= end).then(|| Some([u64_at(extra)?, u64_at(extra + 8)?, u64_at(extra + 40)?])).flatten() {
            Some([read, written, total]) if total >= switches && read < 1 << 60 && written < 1 << 60 => {
                found.insert(pid, [read, written]);
            }
            _ => refused += 1,
        }
        if next == 0 {
            break;
        }
        offset += next;
    }
    // Uma ou outra pode ter mudado no meio da leitura; metade errada é outro formato.
    (refused * 4 <= found.len()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: u32, threads: &[u32], counters: [u64; 6], last: bool) -> Vec<u8> {
        let mut b = vec![0u8; PROCESS + threads.len() * THREAD + 56];
        let size = b.len() as u32;
        b[..4].copy_from_slice(&(if last { 0 } else { size }).to_le_bytes());
        b[4..8].copy_from_slice(&(threads.len() as u32).to_le_bytes());
        b[PID..PID + 4].copy_from_slice(&pid.to_le_bytes());
        for (i, switches) in threads.iter().enumerate() {
            let at = PROCESS + i * THREAD + SWITCHES;
            b[at..at + 4].copy_from_slice(&switches.to_le_bytes());
        }
        for (i, value) in counters.iter().enumerate() {
            let at = PROCESS + threads.len() * THREAD + i * 8;
            b[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        b
    }

    #[test]
    fn complemento_de_cada_processo() {
        let bytes = [entry(4, &[10, 20], [4096, 8192, 1, 2, 0, 31], false), entry(900, &[5], [1, 2, 0, 0, 0, 5], true)].concat();
        let found = parse(&bytes).unwrap();
        assert_eq!((found[&4], found[&900]), ([4096, 8192], [1, 2]));
        // Trocas de contexto que não fecham: é outro formato, e nada aparece.
        assert!(parse(&entry(4, &[10, 20], [4096, 8192, 1, 2, 0, 3], true)).is_none());
        assert!(parse(&bytes[..40]).is_none());
        println!("{:?}", Reader::default().read().map(|all| all.len()));
    }
}
