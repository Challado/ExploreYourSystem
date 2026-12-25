//! O que o Windows já anotou de defeito: erros que o próprio hardware acusou, telas
//! azuis e desligamentos no susto. Tudo do registro de eventos do sistema.

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::EventLog::{EVT_HANDLE, EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender, EvtRenderEventXml};
use windows::Win32::System::Time::SystemTimeToFileTime;
use windows::core::HSTRING;

use super::{Line, line};
use crate::perf::thousands;

/// O nome, quem anota, o que se procura e o que dizer quando não há.
pub type Fault = (&'static str, &'static str, &'static str);

const FAULTS: [Fault; 3] = [
    ("Erros de hardware registrados", "Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (Level=1 or Level=2 or Level=3)", "Nenhum"),
    ("Telas azuis", "Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting'] and (EventID=1001)", "Nenhuma"),
    ("Desligamentos inesperados", "Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41)", "Nenhum"),
];

struct Event(EVT_HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { EvtClose(self.0) };
    }
}

impl Event {
    fn query(channel: &str, filter: &str, newest_first: bool) -> Option<Self> {
        let flags = EvtQueryChannelPath.0 | if newest_first { EvtQueryReverseDirection.0 } else { 0 };
        unsafe { EvtQuery(None, &HSTRING::from(channel), &HSTRING::from(filter), flags) }.ok().map(Self)
    }

    /// Os próximos eventos da busca, até 64.
    fn next(&self) -> Vec<Self> {
        let (mut found, mut count) = ([0isize; 64], 0);
        match unsafe { EvtNext(self.0, &mut found, 2000, 0, &mut count) } {
            Ok(()) => found[..(count as usize).min(64)].iter().map(|raw| Self(EVT_HANDLE(*raw))).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Quando aconteceu, no horário daqui.
    fn when(&self) -> String {
        let (mut used, mut properties) = (0, 0);
        unsafe {
            // A primeira chamada só diz o tamanho.
            let _ = EvtRender(None, self.0, EvtRenderEventXml.0, 0, None, &mut used, &mut properties);
            let mut text = vec![0u16; used as usize / 2 + 1];
            if used == 0 || EvtRender(None, self.0, EvtRenderEventXml.0, used, Some(text.as_mut_ptr().cast()), &mut used, &mut properties).is_err() {
                return String::new();
            }
            moment(&String::from_utf16_lossy(&text)).unwrap_or_default()
        }
    }
}

/// "2026-12-24T10:20:30.123Z" (sempre em UTC), de dentro do texto de um evento.
fn stamp(event: &str) -> Option<[u16; 6]> {
    let rest = &event[event.find("SystemTime=")? + 12..];
    let mut parts = rest.split(|c: char| !c.is_ascii_digit()).map(|part| part.parse().ok());
    let mut out = [0; 6];
    for part in &mut out {
        *part = parts.next()??;
    }
    Some(out)
}

fn moment(event: &str) -> Option<String> {
    let [year, month, day, hour, minute, second] = stamp(event)?;
    let utc = SYSTEMTIME { wYear: year, wMonth: month, wDay: day, wHour: hour, wMinute: minute, wSecond: second, ..Default::default() };
    let mut time = FILETIME::default();
    unsafe { SystemTimeToFileTime(&utc, &mut time) }.ok()?;
    Some(crate::process::local_time((time.dwHighDateTime as i64) << 32 | time.dwLowDateTime as i64)).filter(|text| !text.is_empty())
}

pub(super) fn lines() -> Vec<Line> {
    count("System", &FAULTS).into_iter().map(|(item, value, detail)| line(item, value, detail)).collect()
}

/// Conta os eventos de um registro: o nome, quantos e desde quando.
pub fn count(channel: &str, faults: &[Fault]) -> Vec<(&'static str, String, String)> {
    // Sem o começo do registro, "nenhum" não quer dizer nada.
    let Some(since) = Event::query(channel, "*", false).and_then(|all| all.next().first().map(Event::when)).filter(|text| !text.is_empty()) else { return Vec::new() };
    let mut out = Vec::new();
    for (name, filter, none) in faults.iter().copied() {
        let Some(found) = Event::query(channel, &format!("*[System[{filter}]]"), true) else { continue };
        let (mut total, mut last) = (0u64, String::new());
        loop {
            let some = found.next();
            if some.is_empty() {
                break;
            }
            if total == 0 {
                last = some[0].when();
            }
            total += some.len() as u64;
        }
        out.push(if total == 0 {
            (name, none.to_string(), format!("o registro do Windows vem desde {since}"))
        } else {
            (name, thousands(total), format!("o último em {last}; o registro do Windows vem desde {since}"))
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hora_de_um_evento() {
        let event = "<System><Provider Name='x'/><TimeCreated SystemTime='2026-02-03T04:05:06.1234567Z'/></System>";
        assert_eq!(stamp(event), Some([2026, 2, 3, 4, 5, 6]));
        assert_eq!((stamp("<System/>"), stamp("SystemTime='")), (None, None));
        for l in lines() {
            println!("{} = {} ({})", l.item, l.value, l.detail);
        }
    }
}
