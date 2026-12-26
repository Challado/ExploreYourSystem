//! De quem é um endereço da Internet: a rede que o anuncia, a empresa dela e o país em que foi
//! registrada. Pergunta-se, pelo servidor de nomes de sempre, a uma tabela pública (a da Team
//! Cymru, por DNS): ela fica sabendo o começo dos endereços, e por isso só com a opção ligada.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Globalization::{EnumSystemGeoID, GEO_FRIENDLYNAME, GEO_ISO2, GEOCLASS_NATION, GetGeoInfoW, SYSGEOTYPE};
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_YESNO, MessageBoxW};
use windows::core::PCWSTR;

use crate::lang::localized;

pub const KEY: &str = "net.owners";
pub const LABEL: &str = "Descobrir de quem é cada endereço da Internet";
static ON: AtomicBool = AtomicBool::new(false);

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Ligar pede um "sim": alguém de fora fica sabendo algo de quem usa o computador.
pub fn accept(owner: HWND) -> bool {
    let text = localized(
        "Para saber de quem é um endereço, o programa pergunta, pelo servidor de nomes de sempre, a uma tabela pública e gratuita: a da Team Cymru. Ela fica sabendo com que redes este computador fala, e só o começo de cada endereço, nunca ele inteiro. Endereços de casa não são perguntados, e tudo só acontece com a página Conexões aberta.\n\nO país é o do registro da rede, que pode não ser aquele em que o servidor está.\n\nLigar?",
    );
    unsafe { MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), PCWSTR(localized(LABEL).as_ptr()), MB_YESNO | MB_ICONQUESTION) == IDYES }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Owner {
    pub name: String,
    pub country: String,
    /// O número da rede e o bloco de endereços dela.
    pub network: String,
}

/// O que se perguntou de cada bloco (`None` = ninguém o anuncia, ou não respondeu).
type Known = HashMap<String, (Instant, Option<Owner>)>;
static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);
/// O que não respondeu se pergunta de novo.
const RETRY: Duration = Duration::from_secs(600);

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// O nome a perguntar por um endereço: os três primeiros números dele (no IPv6, os quatro primeiros
/// grupos), que bastam para achar a rede e não dizem com que máquina se falou.
fn question(ip: IpAddr) -> Option<String> {
    if !crate::network::range(ip).starts_with("público") {
        return None;
    }
    Some(match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            format!("0.{c}.{b}.{a}.origin.asn.cymru.com")
        }
        IpAddr::V6(ip) => {
            let digits: Vec<String> = ip.octets()[..6].iter().flat_map(|b| [b >> 4, b & 15]).rev().map(|digit| format!("{digit:x}")).collect();
            format!("{}.origin6.asn.cymru.com", digits.join("."))
        }
    })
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

/// O nome de cada país, na língua do Windows, pelo código de duas letras.
fn countries() -> &'static HashMap<String, String> {
    static NAMES: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
        static PLACES: Mutex<Vec<i32>> = Mutex::new(Vec::new());
        unsafe extern "system" fn note(place: i32) -> windows::core::BOOL {
            PLACES.lock().unwrap_or_else(|poison| poison.into_inner()).push(place);
            true.into()
        }
        let _ = unsafe { EnumSystemGeoID(GEOCLASS_NATION.0 as u32, 0, Some(note)) };
        let places = std::mem::take(&mut *PLACES.lock().unwrap_or_else(|poison| poison.into_inner()));
        let text = |place: i32, what: SYSGEOTYPE| {
            let mut buffer = [0u16; 128];
            let length = unsafe { GetGeoInfoW(place, what, Some(&mut buffer), 0) };
            String::from_utf16_lossy(&buffer[..(length.max(1) as usize - 1).min(buffer.len())])
        };
        places.into_iter().map(|place| (text(place, GEO_ISO2), text(place, GEO_FRIENDLYNAME))).filter(|(code, name)| code.len() == 2 && !name.is_empty()).collect()
    });
    &NAMES
}

fn country(code: &str) -> String {
    countries().get(code).map_or_else(|| code.to_string(), |name| format!("{name} ({code})"))
}

/// O que já se sabe de um endereço; o segundo diz se ainda falta perguntar.
pub fn of(ip: IpAddr) -> (Option<Owner>, bool) {
    let Some(name) = question(ip).filter(|_| on()) else { return (None, false) };
    match known().get(&name) {
        Some((_, Some(owner))) => (Some(owner.clone()), false),
        Some((at, None)) => (None, at.elapsed() >= RETRY),
        None => (None, true),
    }
}

/// Pergunta por um endereço. Demora: noutra thread.
pub fn ask(ip: IpAddr) {
    let Some(name) = question(ip).filter(|_| on()) else { return };
    if known().get(&name).is_some_and(|(at, owner)| owner.is_some() || at.elapsed() < RETRY) {
        return;
    }
    let first = |name: &str| crate::compat::name_texts(name).unwrap_or_default().into_iter().next();
    let owner = first(&name).and_then(|text| origin(&text)).map(|(number, block, code)| Owner {
        name: first(&format!("AS{number}.asn.cymru.com")).and_then(|text| named(&text)).unwrap_or_default(),
        country: country(&code),
        network: format!("AS{number} · {block}"),
    });
    let mut known = known();
    if known.len() > 4000 {
        known.clear();
    }
    known.insert(name, (Instant::now(), owner));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_se_pergunta() {
        let of = |ip: &str| question(ip.parse().unwrap());
        // O último número não vai: não se conta com que máquina se falou.
        assert_eq!(of("8.8.4.7").unwrap(), "0.4.8.8.origin.asn.cymru.com");
        assert_eq!(of("2001:4860:b002::68").unwrap(), "2.0.0.b.0.6.8.4.1.0.0.2.origin6.asn.cymru.com");
        // Endereço de casa nunca se pergunta.
        assert!(["192.168.0.1", "10.0.0.9", "127.0.0.1", "fe80::1", "100.64.0.1", "224.0.0.251", "::1"].iter().all(|ip| of(ip).is_none()));
    }

    #[test]
    fn o_que_se_responde() {
        assert_eq!(origin("15169 | 8.8.8.0/24 | US | arin | 2023-12-28"), Some((15169, "8.8.8.0/24".into(), "US".into())));
        assert_eq!(origin("23028 1239 | 216.90.108.0/24 | US | arin | 1998-09-25").unwrap().0, 23028);
        assert_eq!((origin(""), origin("NA | x"), origin("1 | 2 | 3")), (None, None, None));
        assert_eq!(named("15169 | US | arin | 2000-03-30 | GOOGLE - Google LLC, US").unwrap(), "Google LLC");
        assert_eq!(named("1 | BR | lacnic | 2000-03-30 | Provedor, SA, BR").unwrap(), "Provedor, SA");
        assert_eq!((named("1 | BR | lacnic | 2000 |"), named("nada")), (None, None));
    }

    #[test]
    fn paises() {
        println!("{:?} {:?}", country("BR"), country("??"));
        assert_eq!(country("??"), "??");
    }
}
