//! O que mexe com o sono do computador: quem não o deixa dormir, os despertadores marcados e os
//! aparelhos que podem acordá-lo (o único que se muda, pelo botão direito).
//!
//! Os dois primeiros só o `powercfg`, que vem com o Windows, conta por inteiro. O texto dele vem no
//! idioma do Windows, mas a ordem dos blocos e os colchetes são sempre os mesmos.

use windows::Win32::System::Power::{DevicePowerClose, DevicePowerEnumDevices, DevicePowerOpen, DevicePowerSetDeviceState};
use windows::core::PCWSTR;

use crate::facts::{Entry, Line, joined, line, under};
use crate::information::{HOLDERS, TIMERS, WAKERS};

/// Os pedidos, na ordem em que o Windows os lista.
const REQUESTS: [&str; 6] = ["Mantém a tela ligada", "Mantém o computador acordado", "Trabalha com a tela apagada", "Continua em execução", "Pede mais desempenho", "Mantém a tela de bloqueio"];

/// Quem pediu algo, e por quê.
#[derive(Default, PartialEq, Debug)]
struct Asker {
    /// O bloco em que está (o índice em `REQUESTS`).
    block: usize,
    kind: String,
    /// O caminho e o que mais vem na linha dele.
    who: String,
    why: Vec<String>,
}

/// "[PROCESS] \Device\…\a.exe" → o tipo e o resto.
fn bracketed(text: &str) -> Option<(&str, &str)> {
    let start = text.find('[')?;
    let (kind, rest) = text[start + 1..].split_once(']')?;
    (!kind.is_empty() && kind.len() < 40 && !kind.contains('\\')).then_some((kind, rest.trim()))
}

fn requests(text: &str) -> Vec<Asker> {
    let mut out: Vec<Asker> = Vec::new();
    let (mut block, mut fresh, mut open) = (None::<usize>, true, false);
    for text in text.lines().map(str::trim) {
        if text.is_empty() {
            (fresh, open) = (true, false);
        } else if fresh && text.ends_with(':') && !text.starts_with('[') {
            block = Some(block.map_or(0, |block| block + 1));
            fresh = false;
        } else if let (true, Some(block), Some((kind, who))) = (text.starts_with('['), block, bracketed(text)) {
            out.push(Asker { block, kind: kind.to_string(), who: who.to_string(), why: Vec::new() });
            (fresh, open) = (false, true);
        } else if let (true, Some(last)) = (open, out.last_mut()) {
            last.why.push(text.to_string());
        } else {
            fresh = false;
        }
    }
    out
}

/// Os despertadores: quem marcou, e o que o Windows diz deles (a hora e o motivo).
fn timers(text: &str) -> Vec<Asker> {
    let mut out: Vec<Asker> = Vec::new();
    for text in text.lines().map(str::trim).filter(|text| !text.is_empty()) {
        if let Some((kind, rest)) = bracketed(text) {
            // O caminho acaba no ".exe" e no nome do serviço, se há.
            let end = rest.to_lowercase().find(".exe").map_or(0, |at| at + 4);
            let end = match rest.get(end..).map(str::trim_start) {
                Some(more) if more.starts_with('(') => rest.len() - more.len() + more.find(')').map_or(0, |at| at + 1),
                _ => end,
            };
            let (who, when) = rest.split_at(end);
            let who = if who.is_empty() { rest } else { who };
            out.push(Asker { block: 0, kind: kind.to_string(), who: who.trim().to_string(), why: Some(when.trim().to_string()).filter(|when| !when.is_empty()).into_iter().collect() });
        } else if let Some(last) = out.last_mut() {
            last.why.push(text.to_string());
        }
    }
    out
}

fn kind(text: &str) -> String {
    match text.to_uppercase().as_str() {
        "PROCESS" => "programa".to_string(),
        "SERVICE" => "serviço".to_string(),
        "DRIVER" => "driver".to_string(),
        // Noutro idioma, como o Windows o escreve.
        _ => text.to_lowercase(),
    }
}

fn shown(asker: Asker, value: &str) -> Line {
    let drives = crate::etwproc::drives();
    let who = crate::etwproc::with_drive(&asker.who, &drives);
    // "C:\Windows\System32\svchost.exe (wuauserv)": o serviço é o que interessa.
    let (path, inside) = match who.strip_suffix(')').and_then(|who| who.rsplit_once(" (")) {
        Some((path, inside)) if path.contains(":\\") => (path.to_string(), inside.to_string()),
        _ => (who.clone(), String::new()),
    };
    let file = path.contains(":\\").then(|| path.clone()).unwrap_or_default();
    let name = if !inside.is_empty() { inside } else if file.is_empty() { who } else { file.rsplit('\\').next().unwrap_or(&file).to_string() };
    line(name, value, joined([kind(&asker.kind), asker.why.join(" ")])).at(file)
}

/// Os que pedem a mesma coisa pelo mesmo motivo, numa linha só, e quantos são.
fn gathered(list: Vec<Asker>) -> Vec<(Asker, usize)> {
    let mut out: Vec<(Asker, usize)> = Vec::new();
    for asker in list {
        match out.iter_mut().find(|(known, _)| *known == asker) {
            Some((_, times)) => *times += 1,
            None => out.push((asker, 1)),
        }
    }
    out
}

fn repeated(line: Line, times: usize) -> Line {
    let detail = if times > 1 { joined([line.detail, format!("{times}×")]) } else { line.detail };
    Line { detail, ..line }
}

/// O que o `powercfg` responde; `None` se ele não respondeu (sem administrador, por exemplo).
fn powercfg(question: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    use windows::Win32::Globalization::{CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let folder = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let answer = std::process::Command::new(format!("{folder}\\System32\\powercfg.exe")).arg(question).stdin(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW).output().ok()?;
    if !answer.status.success() || answer.stdout.is_empty() {
        return None;
    }
    let mut wide = vec![0u16; answer.stdout.len() + 1];
    let length = unsafe { MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), &answer.stdout, Some(&mut wide)) };
    Some(String::from_utf16_lossy(&wide[..length.max(0) as usize]))
}

const UNKNOWN: &str = "não informado";

pub fn holders() -> Vec<Entry> {
    let one = |value: &str, detail: &str| vec![line("Programas, serviços e drivers", value, detail)];
    let holding = match powercfg("/requests") {
        None => one(UNKNOWN, "o Windows só conta a um administrador"),
        Some(text) => match requests(&text) {
            list if list.is_empty() => one("Nenhum", ""),
            list => gathered(list).into_iter().map(|(asker, times)| { let what = REQUESTS.get(asker.block).copied().unwrap_or("Pede algo ao Windows"); repeated(shown(asker, what), times) }).collect(),
        },
    };
    let ringing = match powercfg("/waketimers") {
        None => one(UNKNOWN, "o Windows só conta a um administrador"),
        Some(text) => match timers(&text) {
            list if list.is_empty() => one("Nenhum", ""),
            list => list.into_iter().map(|asker| shown(asker, "Vai acordar o computador")).collect(),
        },
    };
    [under(HOLDERS, holding), under(TIMERS, ringing)].concat()
}

// --- Os aparelhos -----------------------------------------------------------------------------

const PRESENT: u32 = 0x2000_0000;
const ENABLED: u32 = 0x0800_0000;
const PROGRAMMABLE: u32 = 0x0400_0000;

fn devices(wanted: u32) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for index in 0..512 {
        let mut name = [0u16; 512];
        let mut size = std::mem::size_of_val(&name) as u32;
        // SAFETY: o tamanho, em bytes, é o do espaço passado.
        if unsafe { DevicePowerEnumDevices(index, PRESENT | wanted, 0, Some(name.as_mut_ptr().cast()), &mut size) } == 0 {
            break;
        }
        out.push(String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]));
    }
    out
}

pub const ALLOWED: &str = "Permitido";
const FORBIDDEN: &str = "Proibido";

pub fn wakers() -> Vec<Entry> {
    if !crate::compat::real_windows() {
        return Vec::new();
    }
    let (enabled, able) = unsafe {
        let _ = DevicePowerOpen(None);
        let found = (devices(ENABLED), devices(PROGRAMMABLE));
        let _ = DevicePowerClose();
        found
    };
    let mut names: Vec<&String> = enabled.iter().chain(&able).filter(|name| !name.is_empty()).collect();
    names.sort();
    names.dedup();
    // Os que estão ligados mas não se mudam não dão a escolha.
    let lines = names.into_iter().map(|name| line(name.clone(), if enabled.contains(name) { ALLOWED } else { FORBIDDEN }, if able.contains(name) { "" } else { FIXED }));
    under(WAKERS, lines)
}

const FIXED: &str = "o Windows não deixa mudar";

/// A linha é de um aparelho que se pode permitir ou proibir? O nome dele e se está permitido.
pub fn waker<'a>(key: &str, cells: &'a [String]) -> Option<(&'a str, bool)> {
    let ours = key.split('|').nth(1) == Some(WAKERS.0) && key.split('|').nth(2) == Some(WAKERS.1);
    let [name, value, detail, ..] = cells else { return None };
    (ours && detail != FIXED && (value == ALLOWED || value == FORBIDDEN)).then_some((name.as_str(), value == ALLOWED))
}

/// Deixa, ou não, o aparelho acordar o computador.
pub fn allow(name: &str, on: bool) -> Result<(), String> {
    const SET_WAKE: u32 = 1;
    const CLEAR_WAKE: u32 = 2;
    let wide = crate::ui::wide(name);
    let code = unsafe {
        let _ = DevicePowerOpen(None);
        let code = DevicePowerSetDeviceState(PCWSTR(wide.as_ptr()), if on { SET_WAKE } else { CLEAR_WAKE }, None);
        let _ = DevicePowerClose();
        code
    };
    if code == 0 { Ok(()) } else { Err(windows::Win32::Foundation::WIN32_ERROR(code).to_hresult().message()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quem_segura_o_computador() {
        let text = "ANZEIGE:\r\n[PROCESS] \\Device\\HarddiskVolume3\\Musik\\a b.exe\r\nVideo Wake Lock\r\n\r\nSYSTEM:\r\n[DRIVER] Placa de som (HDAUDIO\\FUNC_01)\r\nAn audio stream is currently in use.\r\n[SERVICE] \\Device\\HarddiskVolume3\\Windows\\System32\\svchost.exe (wuauserv)\r\n\r\nAWAYMODE:\r\nKeine.\r\n\r\nEXECUTION:\r\nKeine.\r\n";
        let found = requests(text);
        assert_eq!(found.iter().map(|asker| (asker.block, asker.kind.as_str())).collect::<Vec<_>>(), [(0, "PROCESS"), (1, "DRIVER"), (1, "SERVICE")]);
        assert_eq!((found[0].who.as_str(), found[0].why.join("")), ("\\Device\\HarddiskVolume3\\Musik\\a b.exe", "Video Wake Lock".to_string()));
        assert!(found[2].why.is_empty());
        let service = shown(Asker { kind: "SERVICE".into(), who: "C:\\Windows\\System32\\svchost.exe (wuauserv)".into(), ..Default::default() }, "x");
        assert_eq!((service.item.as_str(), service.detail.as_str(), service.file.as_str()), ("wuauserv", "serviço", "C:\\Windows\\System32\\svchost.exe"));
        let driver = shown(Asker { kind: "DRIVER".into(), who: "Placa de som (HDAUDIO\\FUNC_01)".into(), ..Default::default() }, "x");
        assert_eq!((driver.item.as_str(), driver.file.as_str()), ("Placa de som (HDAUDIO\\FUNC_01)", ""));
        assert!(requests("DISPLAY:\nNone.\n\nSYSTEM:\nNone.\n").is_empty() && requests("").is_empty());
    }

    #[test]
    fn pedidos_iguais_numa_linha_so() {
        let found = gathered(requests("SYSTEM:\n[DRIVER] Legacy Kernel Caller\n[DRIVER] Legacy Kernel Caller\n[DRIVER] Legacy Kernel Caller\n\nEXECUTION:\n[DRIVER] Legacy Kernel Caller\n"));
        assert_eq!(found.iter().map(|(asker, times)| (asker.block, *times)).collect::<Vec<_>>(), [(0, 3), (1, 1)]);
        let lines: Vec<String> = found.into_iter().map(|(asker, times)| repeated(shown(asker, "x"), times).detail).collect();
        assert_eq!(lines, ["driver · 3×", "driver"]);
    }

    #[test]
    fn despertadores() {
        let found = timers("Timer set by [SERVICE] \\Device\\HarddiskVolume3\\Windows\\System32\\svchost.exe (SystemEventsBroker) expires at 02:05:34 on 02/01/2027.\n  Reason: Windows will execute 'NT TASK\\x' scheduled task.\n\n");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].who, "\\Device\\HarddiskVolume3\\Windows\\System32\\svchost.exe (SystemEventsBroker)");
        assert_eq!(found[0].why, ["expires at 02:05:34 on 02/01/2027.", "Reason: Windows will execute 'NT TASK\\x' scheduled task."]);
        assert!(timers("There are no active wake timers in the system.").is_empty());
    }

    #[test]
    fn so_os_aparelhos_se_mudam() {
        let cells = |value: &str, detail: &str| vec!["Teclado".to_string(), value.to_string(), detail.to_string()];
        let key = format!("info|{}|{}||Teclado|1", WAKERS.0, WAKERS.1);
        assert_eq!(waker(&key, &cells(ALLOWED, "")), Some(("Teclado", true)));
        assert_eq!(waker(&key, &cells(FORBIDDEN, "")), Some(("Teclado", false)));
        assert_eq!(waker(&key, &cells(ALLOWED, FIXED)), None);
        assert_eq!(waker("info|Sistema|Windows||Teclado|1", &cells(ALLOWED, "")), None);
    }

    /// Só pergunta: o que este computador responde.
    #[test]
    fn pergunta_ao_windows() {
        for (place, l) in holders().into_iter().chain(wakers()) {
            println!("{place:?} {} = {} ({})", l.item, l.value, l.detail);
        }
    }
}
