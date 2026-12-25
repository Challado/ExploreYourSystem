//! Som, portas, modems e controles de jogo: o que o Windows lista deles, para as
//! Informações adicionais. Nenhuma porta é aberta: abrir uma mexe nos fios dela.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::hardware::devices::{self, Device, INFRARED, Kind, MEDIA, MODEM, PORTS};
use crate::reg::Key;
use crate::sys::{u16_at, u32_at, windows};
use crate::text::*;
use crate::win::*;

/// O grupo, o nome e o valor de cada linha; o nome já traduzido.
pub type Fact = (&'static str, String, String);

const SOUND: &str = "Áudio e vídeo";
const WIRES: &str = "Portas, modem e controle de jogo";

pub fn all() -> Vec<Fact> {
    let devices = devices::all();
    [sound(&devices), wires(&devices), games()].concat()
}

fn joined(parts: &[String]) -> String {
    parts.iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join("; ")
}

fn taken(device: &Device) -> String {
    let own = |name: &str, kind| Some(devices::written(&device.resources, kind).join(", ")).filter(|list| !list.is_empty()).map_or(String::new(), |list| format!("{name} {list}"));
    let ports = Some(devices::written(&device.resources, Kind::Ports).join(", ")).filter(|list| !list.is_empty()).map_or(String::new(), |list| fill("portas {0}", &[&list]));
    joined(&[own("IRQ", Kind::Irq), own("DMA", Kind::Dma), ports])
}

/// Pergunta de cada um: a ficha, no tamanho dela, e o nome, no lugar em que todas o têm.
fn each(count: u32, size: usize, ask: impl Fn(usize, *mut u8, u32) -> u32, about: impl Fn(&[u8]) -> String) -> Vec<(String, String)> {
    (0..count.min(32) as usize)
        .filter_map(|id| {
            let mut d = vec![0u8; size];
            (ask(id, d.as_mut_ptr(), size as u32) == 0).then(|| (from_page(&d[8..40]).trim().to_string(), about(&d)))
        })
        .collect()
}

/// A frequência, os bits e os canais mais altos dos formatos de sempre (`WAVE_FORMAT_*`).
fn best_format(formats: u32) -> String {
    let Some(bit) = (0..20).rev().find(|bit| formats & 1 << bit != 0) else { return String::new() };
    let speed = ["11", "22", "44", "48", "96"][bit / 4];
    format!("{speed} kHz, {} bits", if bit % 4 >= 2 { 16 } else { 8 })
}

fn channels(count: u16) -> String {
    match count {
        1 => tr("mono"),
        2 => tr("estéreo"),
        _ => fill("{0} canais", &[&count.to_string()]),
    }
}

fn synth(d: &[u8]) -> String {
    let kind = match u16_at(d, 40) {
        1 => "porta para um instrumento",
        2 => "sintetizador de onda quadrada",
        3 => "sintetizador FM",
        4 => "redireciona para outro",
        5 => "sintetizador FM (OPL)",
        6 => "tabela de ondas na placa",
        7 => "tabela de ondas por programa",
        _ => "sintetizador",
    };
    let voices = u16_at(d, 42);
    joined(&[tr(kind), if voices > 0 { fill("{0} vozes ao mesmo tempo", &[&u16_at(d, 44).max(voices).to_string()]) } else { String::new() }])
}

fn sound(devices: &[Device]) -> Vec<Fact> {
    let mut out: Vec<Fact> = Vec::new();
    let mine: Vec<&Device> = devices.iter().filter(|device| device.is(MEDIA) && !device.name.is_empty() && !matches!(device.bus.as_str(), "SW" | "ROOT")).collect();
    for (i, device) in mine.iter().enumerate() {
        out.push((SOUND, fill("Dispositivo de som {0}", &[&(i + 1).to_string()]), joined(&[device.name.clone(), device.driver.clone(), taken(device)])));
    }
    unsafe {
        let wave = |d: &[u8], at: usize| joined(&[best_format(u32_at(d, 40)), channels(u16_at(d, at))]);
        let lists = [
            ("Toca som", each(waveOutGetNumDevs(), 52, |id, to, size| waveOutGetDevCapsA(id, to, size), |d| wave(d, 44))),
            ("Grava som", each(waveInGetNumDevs(), 48, |id, to, size| waveInGetDevCapsA(id, to, size), |d| wave(d, 44))),
            ("Toca MIDI", each(midiOutGetNumDevs(), 52, |id, to, size| midiOutGetDevCapsA(id, to, size), synth)),
            ("Recebe MIDI", each(midiInGetNumDevs(), 44, |id, to, size| midiInGetDevCapsA(id, to, size), |_| String::new())),
            ("Mixer", each(mixerGetNumDevs(), 48, |id, to, size| mixerGetDevCapsA(id, to, size), |_| String::new())),
        ];
        for (kind, list) in lists {
            let many = list.len() > 1;
            for (i, (name, about)) in list.into_iter().enumerate() {
                let label = if many { format!("{} {}", tr(kind), i + 1) } else { tr(kind) };
                out.push((SOUND, label, joined(&[name, about])));
            }
        }
    }
    if out.is_empty() {
        out.push((SOUND, tr("Som"), tr("Nenhum")));
    }
    out
}

/// O modem, em bits por segundo: com a linha e com o computador. Os dois últimos números dos
/// oito que o INF grava.
fn modem_speeds(d: &[u8]) -> Option<(u32, u32)> {
    let (port, line) = (u32_at(d, 24), u32_at(d, 28));
    (d.len() >= 32 && (300..=10_000_000).contains(&port) && (300..=10_000_000).contains(&line)).then_some((line, port))
}

fn wires(devices: &[Device]) -> Vec<Fact> {
    let mut out: Vec<Fact> = Vec::new();
    for device in devices.iter().filter(|device| device.is(PORTS) || device.is(INFRARED)) {
        let kind = if device.is(PORTS) { "Porta" } else { "Infravermelho" };
        let name = device.key().and_then(|key| key.inside("Device Parameters")?.text("PortName")).filter(|name| !name.is_empty()).unwrap_or_else(|| tr(kind));
        out.push((WIRES, name, joined(&[device.name.clone(), taken(device)])));
    }
    // As que estão no mapa e nenhum dispositivo disse: as do NT 4, e as inventadas por programas.
    for (path, label) in [("Hardware\\DeviceMap\\SerialComm", "porta serial"), ("Hardware\\DeviceMap\\Parallel Ports", "porta paralela")] {
        for (device, name) in Key::open(HKLM, path).map(|key| key.values()).unwrap_or_default() {
            let name = name.rsplit('\\').next().unwrap_or("").trim().to_string();
            if !name.is_empty() && !out.iter().any(|known| known.1.eq_ignore_ascii_case(&name) || known.2.contains(&format!("({name})"))) {
                out.push((WIRES, name, joined(&[tr(label), device])));
            }
        }
    }
    for device in devices.iter().filter(|device| device.is(MODEM)) {
        let key = device.class_key();
        let port = key.as_ref().and_then(|key| key.text("AttachedTo")).filter(|port| !port.is_empty());
        let speeds = key.as_ref().and_then(|key| modem_speeds(&key.bytes("Properties")?.1));
        let bps = |bits: u32| format!("{} bps", thousands(bits as u64));
        let speeds = speeds.map_or(String::new(), |(line, port)| fill("até {0} na linha e {1} com o computador", &[&bps(line), &bps(port)]));
        out.push((WIRES, port.map_or_else(|| tr("Modem"), |port| fill("Modem em {0}", &[&port])), joined(&[device.name.clone(), speeds, device.driver.clone(), taken(device)])));
    }
    if out.is_empty() {
        out.push((WIRES, tr("Porta"), if windows().nt || !devices.is_empty() { tr("Nenhuma") } else { tr("este Windows não informa") }));
    }
    // Duas com o mesmo nome se distinguem pelo número.
    for i in (1..out.len()).rev() {
        let twins = out[..i].iter().filter(|other| other.1 == out[i].1).count();
        if twins > 0 {
            out[i].1 += &format!(" ({})", twins + 1);
        }
    }
    out
}

fn games() -> Vec<Fact> {
    let mut out: Vec<Fact> = Vec::new();
    for id in 0..unsafe { joyGetNumDevs() }.min(16) {
        // `JOYINFOEX` pedindo só os botões: quem não está ligado recusa.
        let (mut now, mut d) = ([0u32; 13], [0u8; 404]);
        (now[0], now[1]) = (52, 0x80);
        if unsafe { joyGetPosEx(id, now.as_mut_ptr()) } != 0 || unsafe { joyGetDevCapsA(id as usize, d.as_mut_ptr(), 404) } != 0 {
            continue;
        }
        out.push((WIRES, fill("Controle de jogo {0}", &[&(id + 1).to_string()]), game(&d)));
    }
    if out.is_empty() {
        out.push((WIRES, tr("Controle"), tr("nenhum ligado")));
    }
    out
}

/// `JOYCAPS`: o nome, os eixos e os botões.
fn game(d: &[u8]) -> String {
    joined(&[from_page(&d[4..36]).trim().to_string(), fill("{0} eixos e {1} botões", &[&u32_at(d, 104).to_string(), &u32_at(d, 60).to_string()]), if u32_at(d, 96) & 0x10 != 0 { tr("com direcional") } else { String::new() }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatos_e_modems() {
        assert_eq!([best_format(0xFFF), best_format(0x3), best_format(0)], ["44 kHz, 16 bits", "11 kHz, 8 bits", ""]);
        let mut d = Vec::new();
        [0x1C0u32, 0xFF, 0xFF, 7, 15, 0x7F7, 115_200, 56_000].iter().for_each(|v| d.extend(v.to_le_bytes()));
        assert_eq!((modem_speeds(&d), modem_speeds(&d[..20]), modem_speeds(&[0xFF; 32])), (Some((56_000, 115_200)), None, None));
        let mut d = [0u8; 404];
        d[4..11].copy_from_slice(b"Gamepad");
        (d[60], d[104], d[96]) = (4, 2, 0x10);
        assert_eq!(game(&d), joined(&["Gamepad".to_string(), fill("{0} eixos e {1} botões", &["2", "4"]), tr("com direcional")]));
        let mut d = [0u8; 52];
        (d[40], d[42], d[44]) = (3, 20, 20);
        assert!(synth(&d).starts_with(&tr("sintetizador FM")));
    }

    #[test]
    fn som_e_portas_desta_maquina() {
        for (group, name, value) in all() {
            std::println!("{group} | {name} = {value}");
        }
    }
}
