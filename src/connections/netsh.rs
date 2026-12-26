//! O que só o `netsh`, que vem com o Windows, conta: as portas que ele separou e que nenhum
//! programa consegue abrir, e quem atende por trás do serviço HTTP do núcleo (o "System" das
//! portas 80 e 5357). O texto vem no idioma do Windows: só se usam os números, os endereços e a forma.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::kept::Kept;
use crate::process::answer;

/// Uma faixa de portas separada.
#[derive(Clone, PartialEq, Debug)]
pub struct Range {
    pub tcp: bool,
    pub v6: bool,
    pub first: u16,
    pub last: u16,
    /// Separada por um administrador, e não por um serviço.
    pub fixed: bool,
}

/// "     50000       50059     *": o começo, o fim e a marca.
fn ranges(text: &str) -> Vec<(u16, u16, bool)> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (first, last) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
            let mark = words.next();
            (first <= last && words.next().is_none() && mark.is_none_or(|mark| mark == "*")).then_some((first, last, mark.is_some()))
        })
        .collect()
}

pub static RESERVED: Kept<Vec<Range>> = Kept::new(Duration::from_secs(300), || {
    let mut out = Vec::new();
    for (family, v6) in [("ipv4", false), ("ipv6", true)] {
        for (protocol, tcp) in [("protocol=tcp", true), ("protocol=udp", false)] {
            let text = answer("netsh.exe", &["interface", family, "show", "excludedportrange", protocol]).unwrap_or_default();
            out.extend(ranges(&text).into_iter().map(|(first, last, fixed)| Range { tcp, v6, first, last, fixed }));
        }
    }
    out
});

/// Quem atende numa porta pelo HTTP do Windows: os processos e os endereços registrados.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Served {
    pub pids: Vec<u32>,
    pub addresses: Vec<String>,
}

/// A porta de "HTTP://+:80/caminho", "HTTPS://[::1]:443/" ou "HTTP://10.0.0.2:8080:10.0.0.2/".
fn port_of(address: &str) -> Option<u16> {
    let place = address.split_once("://")?.1.split('/').next()?;
    let after = if place.starts_with('[') { place.split_once(']')?.1 } else { place.find(':').map(|at| &place[at..])? };
    after.strip_prefix(':')?.split(':').next()?.parse().ok()
}

/// A vista por fila: cada fila começa sem recuo; nela vêm os processos e os endereços.
fn served(text: &str) -> BTreeMap<u16, Served> {
    let mut out: BTreeMap<u16, Served> = BTreeMap::new();
    let mut queue = Served::default();
    let mut close = |queue: &mut Served| {
        for address in &queue.addresses {
            let Some(port) = port_of(address) else { continue };
            let known = out.entry(port).or_default();
            for pid in &queue.pids {
                if !known.pids.contains(pid) {
                    known.pids.push(*pid);
                }
            }
            if !known.addresses.contains(address) {
                known.addresses.push(address.clone());
            }
        }
        *queue = Served::default();
    };
    for line in text.lines() {
        let words = line.trim();
        if !line.starts_with([' ', '\t']) && !words.is_empty() {
            close(&mut queue);
        } else if words.get(..4).is_some_and(|start| start.eq_ignore_ascii_case("http")) && words.contains("://") {
            queue.addresses.push(words.to_string());
        } else {
            // "ID: 4716, image: C:\…" nos de agora; só o número nos mais antigos.
            let number = match words.split_once(", ") {
                Some((start, _)) => start.rsplit_once(": ").map(|(_, number)| number),
                None => Some(words),
            };
            queue.pids.extend(number.filter(|number| number.len() < 8 && number.bytes().all(|b| b.is_ascii_digit())).and_then(|number| number.parse::<u32>().ok()));
        }
    }
    close(&mut queue);
    out
}

pub static HTTP: Kept<BTreeMap<u16, Served>> = Kept::new(Duration::from_secs(60), || served(&answer("netsh.exe", &["http", "show", "servicestate", "view=requestq"]).unwrap_or_default()));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portas_separadas() {
        let text = "\nProtocol tcp Port Exclusion Ranges\n\nStart Port    End Port\n----------    --------\n      5357        5357\n     50000       50059     *\n\n* - Administered port exclusions.\n";
        assert_eq!(ranges(text), [(5357, 5357, false), (50000, 50059, true)]);
        assert!(ranges("80 70\n1 2 3\n70000 70001\n").is_empty());
    }

    #[test]
    fn quem_atende_no_http() {
        let text = "\nInstantâneo do estado\n-----\n\nNome da fila: sem nome.\n    Versão: 2.0\n    Máximo: 1000\n    Processos:\n        ID: 4716, imagem: C:\\Windows\\System32\\svchost.exe\n            Serviços: SSDPSRV\n    URLs registradas:\n        HTTP://*:5357/BCF5/\n        HTTPS://[::1]:443/A/\n\nNome da fila: outra\n    IDs de processo:\n        99\n    ID da sessão: F5000002200000A0\n    URLs:\n        HTTP://*:5357/X/\n        HTTP://10.0.0.2:8080:10.0.0.2/\n";
        let found = served(text);
        assert_eq!(found.keys().copied().collect::<Vec<_>>(), [443, 5357, 8080]);
        assert_eq!(found[&5357], Served { pids: vec![4716, 99], addresses: vec!["HTTP://*:5357/BCF5/".into(), "HTTP://*:5357/X/".into()] });
        assert_eq!((found[&443].pids.clone(), found[&8080].pids.clone()), (vec![4716], vec![99]));
        assert!(served("").is_empty() && port_of("HTTP://+/x").is_none());
    }
}
