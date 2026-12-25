//! O registro de eventos do Windows NT: quem anotou, quando, o número e os textos. O 95, o
//! 98 e o Me não têm um.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::sys::{u16_at, u32_at};
use crate::text::from_page;
use crate::win::*;

pub struct Entry {
    /// Segundos desde 1970.
    pub time: u32,
    pub id: u32,
    pub source: String,
    pub texts: Vec<String>,
}

impl Entry {
    pub fn text(&self, at: usize) -> &str {
        self.texts.get(at).map_or("", |text| text.trim())
    }
}

/// Os eventos que interessam, do mais novo para o mais velho, e desde quando o Windows
/// anota; `None` = este não tem o registro, ou não deixa ler.
pub fn read(log: &[u8], wanted: &[(&str, &[u32])]) -> Option<(u32, Vec<Entry>)> {
    let (mut since, mut out) = (0, Vec::new());
    unsafe {
        let log = OpenEventLogA(0, log.as_ptr());
        if log == 0 {
            return None;
        }
        let mut data = vec![0u8; 64 << 10];
        let (mut read, mut needed) = (0, 0);
        while ReadEventLogA(log, 1 | 8, 0, data.as_mut_ptr(), data.len() as u32, &mut read, &mut needed) != 0 && read > 0 {
            parse(&data[..(read as usize).min(data.len())], wanted, &mut since, &mut out);
        }
        CloseEventLog(log);
    }
    Some((since, out))
}

/// Os registros `EVENTLOGRECORD` de um pedaço.
fn parse(mut data: &[u8], wanted: &[(&str, &[u32])], since: &mut u32, out: &mut Vec<Entry>) {
    while data.len() >= 56 {
        let size = u32_at(data, 0) as usize;
        if size < 56 || size > data.len() || data[4..8] != *b"LfLe" {
            return;
        }
        let (entry, rest) = data.split_at(size);
        data = rest;
        let until = |at: usize| entry.get(at..).unwrap_or_default().split(|b| *b == 0).next().unwrap_or_default();
        *since = u32_at(entry, 12);
        let (id, source) = (u32_at(entry, 20) & 0xFFFF, until(56));
        if !wanted.iter().any(|(name, ids)| name.as_bytes().eq_ignore_ascii_case(source) && (ids.is_empty() || ids.contains(&id))) {
            continue;
        }
        let mut texts = Vec::new();
        let mut at = u32_at(entry, 36) as usize;
        for _ in 0..u16_at(entry, 26).min(64) {
            let text = until(at);
            at += text.len() + 1;
            texts.push(from_page(text));
        }
        out.push(Entry { time: *since, id, source: String::from_utf8_lossy(source).to_string(), texts });
    }
}

#[cfg(test)]
pub fn record(time: u32, id: u32, source: &str, texts: &[&str], extra: &[u8]) -> Vec<u8> {
    let mut e = vec![0u8; 56];
    e.extend(source.bytes().chain([0]).chain(*b"PC\0"));
    let strings = e.len() as u32;
    texts.iter().for_each(|text| e.extend(text.bytes().chain([0])));
    let binary = e.len() as u32;
    e.extend(extra);
    e.resize(e.len().next_multiple_of(4) + 4, 0);
    let size = e.len() as u32;
    e[4..8].copy_from_slice(b"LfLe");
    e[26] = texts.len() as u8;
    for (at, value) in [(0, size), (12, time), (20, 0x4000_0000 | id), (36, strings), (48, extra.len() as u32), (52, binary)] {
        e[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registros_do_nt() {
        let data = [record(30, 7034, "Service Control Manager", &["Spooler", "3"], &[]), record(20, 1, "Outro", &["x"], &[]), record(10, 1001, "Save Dump", &["0x0000009f", "C:\\a.dmp"], b"xyz")].concat();
        let (mut since, mut out) = (0, Vec::new());
        parse(&data, &[("service control manager", &[7034]), ("Save Dump", &[])], &mut since, &mut out);
        assert_eq!((since, out.len()), (10, 2));
        assert_eq!((out[0].id, out[0].time, out[0].text(0), out[0].text(1), out[0].text(9)), (7034, 30, "Spooler", "3", ""));
        assert_eq!((out[1].source.as_str(), out[1].text(1)), ("Save Dump", "C:\\a.dmp"));
        // Um registro cortado, ou com lixo, para a leitura sem inventar.
        parse(&data[..40], &[("Save Dump", &[])], &mut since, &mut out);
        parse(&[9; 80], &[("Save Dump", &[])], &mut since, &mut out);
        assert_eq!(out.len(), 2);
    }
}
