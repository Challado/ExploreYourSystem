//! Os leitores de CD, DVD e Blu-ray: o que leem e gravam, a velocidade e a região. Só se
//! pergunta ao aparelho, nunca ao disco que está dentro: nada gira.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::{CONNECTION, FEATURES, IDENTITY, Line, about, ask, bus, line, wiring};
use crate::config::open;
use crate::sys::{u16_at, u32_at, windows};
use crate::text::*;
use crate::win::*;

pub struct Optical {
    pub number: u8,
    pub name: String,
    pub letters: Vec<char>,
    pub lines: Vec<Line>,
}

fn big(d: &[u8], at: usize) -> u16 {
    u16_at(d, at).swap_bytes()
}

/// Cada formato, na ordem em que se lê, e o que o identifica: os números de perfil do
/// padrão MMC.
const PROFILES: [(&str, &[u16]); 17] = [
    ("CD-ROM", &[0x08]),
    ("CD-R", &[0x09]),
    ("CD-RW", &[0x0A]),
    ("DVD-ROM", &[0x10]),
    ("DVD-R", &[0x11]),
    ("DVD-RAM", &[0x12]),
    ("DVD-RW", &[0x13, 0x14]),
    ("DVD-R DL", &[0x15, 0x16]),
    ("DVD+RW", &[0x1A]),
    ("DVD+R", &[0x1B]),
    ("DVD+RW DL", &[0x2A]),
    ("DVD+R DL", &[0x2B]),
    ("BD-ROM", &[0x40]),
    ("BD-R", &[0x41, 0x42]),
    ("BD-RE", &[0x43]),
    ("HD DVD-ROM", &[0x50]),
    ("HD DVD-R", &[0x51, 0x52]),
];

/// `GET CONFIGURATION`: o perfil do disco que está dentro e, na característica 0, todos os
/// que o aparelho trata.
fn formats(d: &[u8]) -> Option<(Vec<&'static str>, &'static str)> {
    let size = u32::from_be_bytes(d.get(..4)?.try_into().ok()?) as usize + 4;
    let list = d.get(12..(12 + *d.get(11)? as usize).min(size).min(d.len()))?;
    if big(d, 8) != 0 || list.len() < 4 {
        return None;
    }
    let known: Vec<u16> = list.chunks_exact(4).map(|one| big(one, 0)).collect();
    let named = |number: u16| PROFILES.iter().find(|(_, numbers)| numbers.contains(&number)).map_or("", |(name, _)| *name);
    Some((PROFILES.iter().filter(|(_, numbers)| numbers.iter().any(|n| known.contains(n))).map(|(name, _)| *name).collect(), named(big(d, 6))))
}

/// A página 2Ah do `MODE SENSE`: o que lê e grava, as velocidades e a memória.
fn capabilities(d: &[u8]) -> Vec<Line> {
    let start = 8 + big(d, 6) as usize;
    let Some(page) = d.get(start..).filter(|page| page.len() >= 16 && page[0] & 0x3F == 0x2A && page[1] >= 14) else { return Vec::new() };
    let kinds = |bits: u8, list: &[(u8, &str)]| list.iter().filter(|(bit, _)| bits & 1 << bit != 0).map(|(_, name)| name.to_string()).collect::<Vec<_>>().join(", ");
    // 1× do CD são 176,4 KB por segundo.
    let speed = |at: usize| (big(page, at) >= 100).then(|| fill("{0}× em CD", &[&((big(page, at) as u32 * 10 + 882) / 1764).to_string()]));
    let none = String::new;
    let mut out = Vec::new();
    let mut add = |subject, name: &str, value: Option<String>, detail: String| out.extend(value.filter(|value| !value.is_empty()).map(|value| line(subject, name, value, detail)));
    add(FEATURES, "Lê", Some(kinds(page[2], &[(0, "CD-R"), (1, "CD-RW"), (3, "DVD-ROM"), (4, "DVD-R"), (5, "DVD-RAM")])), none());
    add(FEATURES, "Grava", Some(Some(kinds(page[3], &[(0, "CD-R"), (1, "CD-RW"), (4, "DVD-R"), (5, "DVD-RAM")])).filter(|list| !list.is_empty()).unwrap_or_else(|| tr("Nada"))), none());
    add(FEATURES, "Velocidade de leitura", speed(8), speed(14).map_or(none(), |now| fill("agora, {0}", &[&now])));
    add(FEATURES, "Velocidade de gravação", speed(18).filter(|_| page[3] != 0), none());
    add(FEATURES, "Memória cache", Some(big(page, 12)).filter(|kb| *kb > 0).map(|kb| size((kb as u64) << 10)), none());
    out
}

/// A região dos DVD de filme, da chave que o aparelho dá sem disco nenhum dentro: quantas
/// trocas restam, o estado e um bit desligado na região que ele aceita.
fn region(d: &[u8]) -> Option<Line> {
    let key = d.get(24..28)?;
    if key[2] == 0 {
        return Some(line(FEATURES, "Região do DVD", tr("qualquer uma"), ""));
    }
    let allowed: Vec<String> = (0..8).filter(|bit| key[1] & 1 << bit == 0).map(|bit| (bit + 1).to_string()).collect();
    let left = (key[0] & 7).to_string();
    Some(match key[0] >> 6 {
        0 => line(FEATURES, "Região do DVD", tr("nenhuma escolhida ainda"), fill("trocas que restam: {0}", &[&left])),
        _ => line(FEATURES, "Região do DVD", allowed.join(", "), fill("trocas que restam: {0}", &[&left])),
    })
}

/// `SCSI_PASS_THROUGH` com um comando que só pergunta: o cabeçalho, onde o aparelho põe a
/// queixa, e a resposta, tudo no mesmo pedaço.
fn asked(device: H, command: &[u8], room: usize) -> Option<Vec<u8>> {
    let mut packet = vec![0u8; 80 + room];
    packet[0] = 44;
    (packet[6], packet[7], packet[8]) = (command.len() as u8, 32, 1);
    for (at, value) in [(12, room as u32), (16, 5), (20, 80), (24, 44)] {
        packet[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    packet[28..28 + command.len()].copy_from_slice(command);
    ask(device, 0x4D004, &packet, packet.len()).filter(|d| d.len() > 80 && d[2] == 0).map(|d| d[80..].to_vec())
}

/// Os leitores deste computador. `letters`: as unidades de CD, cada uma com o número do
/// aparelho em que está.
pub fn all(letters: &[(char, u8)]) -> Vec<Optical> {
    if !windows().nt {
        let named = super::listed("CDROM").into_iter().enumerate();
        return named.map(|(i, (name, letters, _))| Optical { number: i as u8, lines: vec![line(IDENTITY, "Modelo", &name, "")], name, letters }).collect();
    }
    (0..8).filter_map(|number| {
        let path = format!("\\\\.\\CdRom{number}");
        // Sem pedir leitura, o Windows nem olha se há disco.
        let device = open(&path, 0, 3)?;
        let (about, wire) = (about(device), wiring(device));
        unsafe { CloseHandle(device) };
        let mut lines = Vec::new();
        let name = about.as_ref().map(|about| about.name.clone()).filter(|name| !name.is_empty()).or_else(|| wire.as_ref().map(|wire| wire.name.clone())).filter(|name| !name.is_empty()).unwrap_or_else(|| tr("Leitor sem nome"));
        lines.push(line(IDENTITY, "Modelo", &name, ""));
        if let Some(about) = about {
            lines.extend(Some(about.version).filter(|text| !text.is_empty()).map(|text| line(IDENTITY, "Firmware", text, "")));
            lines.extend(Some(bus(about.bus)).filter(|name| !name.is_empty()).map(|name| line(CONNECTION, "Barramento", name, "")));
        }
        lines.extend(wire.map(|wire| wire.line()));
        if let Some(device) = open(&path, 0xC000_0000, 3).or_else(|| open(&path, 0x8000_0000, 3)) {
            // Qual característica (0) e só ela (2).
            if let Some((all, inside)) = ask(device, 0x24058, &[0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 512).and_then(|d| formats(&d)) {
                lines.push(line(FEATURES, "Trabalha com", all.join(", "), ""));
                lines.push(line(FEATURES, "Dentro agora", if inside.is_empty() { tr("Nada") } else { inside.to_string() }, ""));
            }
            lines.extend(asked(device, &[0x5A, 8, 0x2A, 0, 0, 0, 0, 0, 128, 0], 128).map(|d| capabilities(&d)).unwrap_or_default());
            let mut key = [0u8; 28];
            (key[0], key[8]) = (28, 8);
            // Um leitor que não é de DVD recusa.
            lines.extend(ask(device, 0x33_5004, &key, 28).and_then(|d| region(&d)));
            unsafe { CloseHandle(device) };
        }
        Some(Optical { number, name, letters: letters.iter().filter(|(_, at)| *at == number).map(|(letter, _)| *letter).collect(), lines })
    }).collect()
}

/// Em que leitor está uma unidade, sem mexer nele.
pub fn place(letter: char) -> Option<u8> {
    let device = open(&format!("\\\\.\\{letter}:"), 0, 3)?;
    let number = ask(device, 0x2D1080, &[], 12).filter(|d| d.len() == 12 && u32_at(d, 0) == 2).map(|d| u32_at(&d, 4) as u8);
    unsafe { CloseHandle(device) };
    number
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(lines: &'a [Line], name: &str) -> &'a str {
        lines.iter().find(|l| l.1 == name).map_or("", |l| &l.2)
    }

    #[test]
    fn um_gravador_de_dvd() {
        let mut d = vec![0u8, 0, 0, 20, 0, 0, 0, 0x10, 0, 0, 3, 12];
        d.extend([0, 0x10, 1, 0, 0, 0x14, 0, 0, 0, 0x09, 0, 0]);
        assert_eq!(formats(&d), Some((vec!["CD-R", "DVD-ROM", "DVD-RW"], "DVD-ROM")));
        assert!(formats(&d[..10]).is_none() && formats(&[]).is_none());

        let mut d = vec![0u8; 40];
        d[8..12].copy_from_slice(&[0x2A, 20, 0b1011, 0b11]);
        for (at, value) in [(16, 8467u16), (20, 2048), (22, 1764), (26, 7056)] {
            d[at..at + 2].copy_from_slice(&value.to_be_bytes());
        }
        let lines = capabilities(&d);
        assert_eq!([value(&lines, "Lê"), value(&lines, "Grava"), value(&lines, "Velocidade de leitura"), value(&lines, "Velocidade de gravação")], ["CD-R, CD-RW, DVD-ROM", "CD-R, CD-RW", "48× em CD", "40× em CD"]);
        assert_eq!(value(&lines, "Memória cache"), size(2 << 20));
        assert!(capabilities(&d[..20]).is_empty() && capabilities(&[]).is_empty());
    }

    #[test]
    fn regiao_do_dvd() {
        let mut d = vec![0u8; 28];
        (d[24], d[25], d[26]) = (0x40 | 4, !0b1000, 1);
        assert_eq!(region(&d).map(|l| (l.2, l.3)), Some(("4".to_string(), fill("trocas que restam: {0}", &["4"]))));
        d[26] = 0;
        assert_eq!(region(&d).map(|l| l.2), Some(tr("qualquer uma")));
        assert!(region(&d[..20]).is_none());
    }

    #[test]
    fn leitores_desta_maquina() {
        for one in all(&[]) {
            std::println!("{} {} {:?} {:?}", one.number, one.name, one.letters, one.lines);
        }
    }
}
