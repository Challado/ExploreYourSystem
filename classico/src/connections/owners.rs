//! De quem é um endereço da Internet: a empresa e o país da rede dele. Pergunta-se, pelo servidor
//! de nomes deste computador, a uma tabela pública (a da Team Cymru, por DNS): ela fica sabendo o
//! começo dos endereços, e por isso só com a opção ligada. Do 95 ao XP o Windows não sabe pedir um
//! texto ao DNS: o pacote é feito aqui.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::cell::{Global, Shared};
use crate::network::{Job, name_server, range, range_v6};
use crate::win::wsock::{WSACleanup, WSAStartup};
use crate::win::*;

pub const KEY: &str = "net.owners";
pub const LABEL: &str = "Descobrir de quem é cada endereço da Internet";
/// O que se diz antes de ligar.
pub const NOTICE: &str = "Para saber de quem é um endereço, o programa pergunta, pelo servidor de nomes de sempre, a uma tabela pública e gratuita: a da Team Cymru. Ela fica sabendo com que redes este computador fala, e só o começo de cada endereço, nunca ele inteiro. Endereços de casa não são perguntados, e tudo só acontece com a página Conexões aberta.\n\nO país é o do registro da rede, que pode não ser aquele em que o servidor está.\n\nLigar?";
static ON: AtomicBool = AtomicBool::new(false);

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Owner {
    pub name: String,
    pub country: String,
    /// O número da rede e o bloco de endereços dela.
    pub network: String,
}

/// O nome a perguntar por um endereço: os três primeiros números dele (no IPv6, os quatro primeiros
/// grupos), que bastam para achar a rede e não dizem com que máquina se falou.
fn question(ip: &[u8]) -> Option<String> {
    match ip.len() {
        4 if range(u32::from_le_bytes([ip[0], ip[1], ip[2], ip[3]])).starts_with("público") => Some(format!("0.{}.{}.{}.origin.asn.cymru.com", ip[2], ip[1], ip[0])),
        16 if range_v6(ip).starts_with("público") => {
            let digits: Vec<String> = ip[..6].iter().flat_map(|b| [b >> 4, b & 15]).rev().map(|digit| format!("{digit:x}")).collect();
            Some(format!("{}.origin6.asn.cymru.com", digits.join(".")))
        }
        _ => None,
    }
}

/// "15169 | 8.8.8.0/24 | US | arin | 2023-12-28": o número, o bloco e o país.
fn origin(text: &str) -> Option<(u32, String, String)> {
    let mut parts = text.split('|').map(str::trim);
    // Um bloco anunciado por mais de uma rede traz os números juntos: vale o primeiro.
    let number = parts.next()?.split(' ').next()?.parse().ok()?;
    let (block, country) = (parts.next()?, parts.next()?);
    (block.contains('/') && country.len() <= 2).then(|| (number, block.to_string(), country.to_string()))
}

/// "15169 | US | arin | 2000-03-30 | GOOGLE - Google LLC, US": o nome, sem o país do fim.
fn named(text: &str) -> Option<String> {
    let name = text.splitn(5, '|').nth(4)?.trim();
    let name = name.rsplit_once(", ").filter(|(_, code)| code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())).map_or(name, |(name, _)| name);
    // "GOOGLE - Google LLC": a sigla só importa se não há nome.
    Some(name.split_once(" - ").map_or(name, |(_, long)| long).trim().to_string()).filter(|name| !name.is_empty())
}

// --- O pacote -------------------------------------------------------------------------------

/// A pergunta pelo texto (TXT) de um nome.
fn packet(name: &str) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::from([0x45, 0x59, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for part in name.split('.') {
        out.push(part.len() as u8);
        out.extend(part.as_bytes());
    }
    out.extend([0, 0, 16, 0, 1]);
    out
}

/// Pula um nome, por extenso ou apontado; devolve onde ele acaba.
fn past(reply: &[u8], mut at: usize) -> Option<usize> {
    loop {
        match *reply.get(at)? {
            0 => return Some(at + 1),
            size if size & 0xC0 != 0 => return Some(at + 2),
            size => at += 1 + size as usize,
        }
    }
}

/// O primeiro texto de uma resposta.
fn answer(reply: &[u8]) -> Option<String> {
    let word = |at: usize| Some(u16::from_be_bytes([*reply.get(at)?, *reply.get(at + 1)?]) as usize);
    let mut at = 12;
    for _ in 0..word(4)? {
        at = past(reply, at)? + 4;
    }
    for _ in 0..word(6)? {
        at = past(reply, at)?;
        let (kind, size) = (word(at)?, word(at + 8)?);
        let data = reply.get(at + 10..at + 10 + size)?;
        if kind == 16 {
            // Pedaços de até 255 letras, cada um com o tamanho na frente.
            let (mut text, mut from) = (Vec::new(), 0);
            while from < data.len() {
                let end = from + 1 + data[from] as usize;
                text.extend(data.get(from + 1..end)?);
                from = end;
            }
            return Some(String::from_utf8_lossy(&text).to_string());
        }
        at += 10 + size;
    }
    None
}

fn text_of(server: u32, name: &str) -> Option<String> {
    let question = packet(name);
    let good = |reply: &[u8]| reply.len() > 12 && reply[..2] == question[..2] && reply[2] & 0x80 != 0 && reply.get(12..question.len()).is_some_and(|echo| echo.eq_ignore_ascii_case(&question[12..]));
    crate::network::ask(server, 53, &question, 2, good).and_then(|reply| answer(&reply))
}

// --- Os países ------------------------------------------------------------------------------

static PLACES: Shared<Vec<i32>> = Shared::new(Vec::new());

unsafe extern "system" fn note(place: i32) -> i32 {
    PLACES.with(|all| all.push(place));
    1
}

/// O nome do país, na língua do Windows, pelo código de duas letras; só do XP em diante.
fn country(code: &str) -> String {
    if PLACES.with(|all| all.is_empty()) {
        // 16: os países; as outras listas são de regiões.
        unsafe { EnumSystemGeoID(16, 0, note) };
    }
    let text = |place: i32, what: u32| {
        let mut buffer = [0u16; 128];
        unsafe { GetGeoInfoW(place, what, buffer.as_mut_ptr(), 128, 0) };
        crate::text::unz(&buffer)
    };
    // 4: o código de duas letras; 8: o nome de sempre.
    let found = PLACES.with(|all| all.iter().copied().find(|place| text(*place, 4) == code)).map(|place| text(place, 8)).filter(|name| !name.is_empty());
    found.map_or_else(|| code.to_string(), |name| format!("{name} ({code})"))
}

// --- O que se sabe --------------------------------------------------------------------------

/// Cada bloco já perguntado: quando, e de quem é (`None` = ninguém o anuncia, ou não respondeu).
static KNOWN: Global<Vec<(String, u32, Option<Owner>)>> = Global::new(Vec::new());
/// Os nomes a perguntar, para a outra linha de execução.
static WANTED: Shared<Vec<String>> = Shared::new(Vec::new());
const RETRY_MS: u32 = 600_000;

static ASKED: Job<Vec<(String, Option<Owner>)>> = Job::new(|given| {
    let names = WANTED.with(core::mem::take);
    let mut about = [0u8; 512];
    let Some(server) = given.first().copied().filter(|_| unsafe { WSAStartup(0x0101, about.as_mut_ptr()) } == 0) else { return Vec::new() };
    let find = |name: &String| {
        let (number, block, code) = origin(&text_of(server, name)?)?;
        let owner = text_of(server, &format!("AS{number}.asn.cymru.com")).and_then(|text| named(&text));
        Some(Owner { name: owner.unwrap_or_default(), country: country(&code), network: format!("AS{number} · {block}") })
    };
    let found = names.into_iter().map(|name| (name.clone(), find(&name))).collect();
    unsafe { WSACleanup() };
    found
});

/// O que já se sabe de cada endereço; os que faltam são perguntados, poucos de cada vez.
pub fn of(addresses: &[Vec<u8>]) -> Vec<Option<Owner>> {
    let now = unsafe { GetTickCount() };
    let ready = ASKED.take().unwrap_or_default();
    if !on() {
        return addresses.iter().map(|_| None).collect();
    }
    KNOWN.with(|known| {
        if known.len() > 2000 {
            known.clear();
        }
        for (name, owner) in ready {
            known.retain(|(old, ..)| *old != name);
            known.push((name, now, owner));
        }
        let mut missing: Vec<String> = Vec::new();
        let out = addresses
            .iter()
            .map(|ip| {
                let name = question(ip)?;
                let found = known.iter().find(|(old, ..)| *old == name);
                if found.is_none_or(|(_, at, owner)| owner.is_none() && now.wrapping_sub(*at) >= RETRY_MS) && missing.len() < 8 && !missing.contains(&name) {
                    missing.push(name);
                }
                found.and_then(|(.., owner)| owner.clone())
            })
            .collect();
        // Com a outra ainda perguntando, estes esperam a volta seguinte.
        if !missing.is_empty() && ASKED.idle() && let Some(server) = name_server() {
            WANTED.with(|wanted| *wanted = missing);
            ASKED.start(Vec::from([server]));
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_se_pergunta() {
        assert_eq!(question(&[8, 8, 4, 7]).unwrap(), "0.4.8.8.origin.asn.cymru.com");
        let mut six = [0u8; 16];
        six[..6].copy_from_slice(&[0x20, 1, 0x48, 0x60, 0xB0, 2]);
        assert_eq!(question(&six).unwrap(), "2.0.0.b.0.6.8.4.1.0.0.2.origin6.asn.cymru.com");
        // Endereço de casa nunca se pergunta.
        assert!([[192, 168, 0, 1], [10, 0, 0, 9], [127, 0, 0, 1], [100, 64, 0, 1], [224, 0, 0, 251]].iter().all(|ip| question(ip).is_none()));
    }

    #[test]
    fn o_que_se_responde() {
        assert_eq!(origin("15169 | 8.8.8.0/24 | US | arin | 2023-12-28"), Some((15169, "8.8.8.0/24".into(), "US".into())));
        assert_eq!((origin(""), origin("NA | x"), origin("1 | 2 | 3")), (None, None, None));
        assert_eq!(named("15169 | US | arin | 2000-03-30 | GOOGLE - Google LLC, US").unwrap(), "Google LLC");
        assert_eq!((named("1 | BR | lacnic | 2000 |"), named("nada")), (None, None));
    }

    #[test]
    fn um_texto_do_dns() {
        let mut reply = packet("a.bc");
        assert_eq!(reply[12..], [1, b'a', 2, b'b', b'c', 0, 0, 16, 0, 1]);
        (reply[2], reply[7]) = (0x81, 2);
        // Um apelido antes, e o texto em dois pedaços.
        reply.extend([0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 9, 0, 2, 0xC0, 12]);
        reply.extend([0xC0, 12, 0, 16, 0, 1, 0, 0, 0, 9, 0, 6, 2, b'o', b'i', 2, b' ', b'!']);
        assert_eq!(answer(&reply).unwrap(), "oi !");
        // Cortada em qualquer lugar, não lê fora dela.
        assert!((0..reply.len()).all(|size| answer(&reply[..size]).is_none()));
    }
}
