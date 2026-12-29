//! Quem está usando, e quem já usou, a câmera, o microfone e a localização. O próprio Windows
//! anota (da versão 1903 do 10 em diante) para mostrar o aviso dele na bandeja; daqui leem a
//! lista de processos, os Detalhes e a página Segurança.

use std::time::Duration;

use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_WOW64_64KEY};
use windows::Win32::System::SystemInformation::GetTickCount64;

use crate::facts::{Entry, joined, line, under};
use crate::kept::Kept;
use crate::sections::Key;

/// O nome no registro e o que se mostra, na ordem da tela.
const DEVICES: [(&str, &str); 3] = [("webcam", "Câmera"), ("microphone", "Microfone"), ("location", "Localização")];
const STORE: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore";
/// Os programas comuns ficam juntos numa chave; os da loja, cada um na sua.
const PLAIN: &str = "NonPackaged";

/// O uso que um programa fez de um dos dispositivos.
#[derive(Clone, PartialEq, Debug)]
pub struct Use {
    /// Índice em `DEVICES`.
    pub device: usize,
    /// O caminho do executável ou, da loja, a família do pacote.
    pub who: String,
    pub packaged: bool,
    /// O que a pessoa respondeu quando o Windows perguntou; `None` = não informado.
    pub allowed: Option<bool>,
    /// FILETIME, 0 = nunca. Sem fim, ainda está usando.
    pub start: i64,
    pub stop: i64,
}

static USES: Kept<Option<Vec<Use>>> = Kept::new(Duration::from_secs(5), read);

/// `None` = este Windows não anota.
fn read() -> Option<Vec<Use>> {
    let machine = Key::open(HKEY_LOCAL_MACHINE, STORE, KEY_WOW64_64KEY);
    let person = crate::person::key(STORE);
    // Das outras contas, só dá para ler as que estão com a sessão aberta.
    let others = crate::person::others().into_iter().map(|(sid, _)| Key::open(HKEY_USERS, &format!("{sid}\\{STORE}"), KEY_WOW64_64KEY));
    let mut stores: Vec<Key> = [person, machine].into_iter().flatten().collect();
    if stores.is_empty() {
        return None;
    }
    stores.extend(others.flatten());
    let booted = crate::metrics::filetime_now() - unsafe { GetTickCount64() } as i64 * 10_000;
    let mut out: Vec<Use> = Vec::new();
    for store in &stores {
        for (device, (name, _)) in DEVICES.iter().enumerate() {
            let Some(folder) = store.below(name) else { continue };
            for program in folder.subkeys() {
                if program.eq_ignore_ascii_case(PLAIN) {
                    let Some(plain) = folder.below(&program) else { continue };
                    out.extend(plain.subkeys().iter().filter_map(|name| Some(one(device, &plain.below(name)?, name.replace('#', "\\"), false, booted))));
                } else {
                    out.extend(folder.below(&program).map(|key| one(device, &key, program, true, booted)));
                }
            }
        }
    }
    Some(latest(out))
}

fn one(device: usize, key: &Key, who: String, packaged: bool, booted: i64) -> Use {
    let time = |name: &str| key.qword(name).and_then(|time| i64::try_from(time).ok()).unwrap_or(0);
    let allowed = match key.text("Value").as_str() {
        "Allow" => Some(true),
        "Deny" => Some(false),
        _ => None,
    };
    settle(Use { device, who, packaged, allowed, start: time("LastUsedTimeStart"), stop: time("LastUsedTimeStop") }, booted)
}

/// Quem usava quando o computador caiu ficou sem o fim anotado: não está usando agora. O fim
/// verdadeiro ninguém sabe, e o começo é a última notícia.
fn settle(mut found: Use, booted: i64) -> Use {
    if found.stop == 0 && found.start < booted {
        found.stop = found.start;
    }
    found
}

/// O mesmo programa em mais de uma conta: vale quem está usando e, depois, quem usou por último.
fn latest(list: Vec<Use>) -> Vec<Use> {
    let mut out: Vec<Use> = Vec::new();
    for found in list {
        match out.iter_mut().find(|known| known.device == found.device && known.who.eq_ignore_ascii_case(&found.who)) {
            Some(known) if found.order() > known.order() => *known = found,
            Some(_) => {}
            None => out.push(found),
        }
    }
    out
}

impl Use {
    pub fn now(&self) -> bool {
        self.start > 0 && self.stop == 0
    }

    fn order(&self) -> (bool, i64) {
        (self.now(), self.stop.max(self.start))
    }

    /// É este o programa? Pelo caminho ou, da loja, pelo nome inteiro do pacote.
    fn of(&self, path: &str, package: &str) -> bool {
        if self.packaged { !package.is_empty() && self.who.eq_ignore_ascii_case(&family(package)) } else { self.who.eq_ignore_ascii_case(path) }
    }
}

/// "Nome_1.2.3.0_x64__editor" → "Nome_editor", como o Windows chama todas as versões dele.
fn family(package: &str) -> String {
    let mut parts = package.split('_');
    let (name, publisher) = (parts.next().unwrap_or(""), parts.next_back().unwrap_or(""));
    format!("{name}_{publisher}")
}

/// O que um programa usa e já usou; `None` enquanto não chega.
pub fn text(path: &str, package: &str) -> Option<String> {
    let found = USES.get()?;
    Some(words(found.as_ref().as_deref().unwrap_or_default(), path, package))
}

fn words(list: &[Use], path: &str, package: &str) -> String {
    let mut own: Vec<&Use> = list.iter().filter(|found| found.start > 0 && found.of(path, package)).collect();
    own.sort_by_key(|found| (!found.now(), found.device));
    let one = |found: &&Use| format!("{}: {}", DEVICES[found.device].1, state(found));
    own.iter().map(one).collect::<Vec<_>>().join("; ")
}

fn state(found: &Use) -> String {
    match found {
        _ if found.now() => "em uso agora".to_string(),
        _ if found.start > 0 => format!("último uso em {}", crate::process::local_time(found.stop.max(found.start))),
        _ => "nunca usou".to_string(),
    }
}

/// O mesmo em linhas, para a aba Segurança dos Detalhes, que já se lê noutra thread.
pub fn of_program(path: &str, package: &str) -> Vec<(&'static str, String)> {
    let found = USES.wait();
    let own = found.as_ref().as_deref().unwrap_or_default().iter().filter(|found| found.of(path, package));
    own.map(|found| (DEVICES[found.device].1, state(found))).collect()
}

/// O programa está com a câmera, o microfone ou a localização agora?
pub fn using(path: &str, package: &str) -> bool {
    USES.get().is_some_and(|found| found.as_ref().as_deref().unwrap_or_default().iter().any(|found| found.now() && found.of(path, package)))
}

/// Qual deles: a câmera, o microfone e a localização.
pub fn devices(path: &str, package: &str) -> [bool; 3] {
    let found = USES.get();
    let list = found.as_deref().and_then(Option::as_deref).unwrap_or_default();
    std::array::from_fn(|device| list.iter().any(|found| found.device == device && found.now() && found.of(path, package)))
}

/// Há alguém usando agora? Só então vale a pena perguntar de que pacote é cada processo.
pub fn anyone() -> bool {
    USES.get().is_some_and(|found| found.as_ref().as_deref().unwrap_or_default().iter().any(Use::now))
}

/// As linhas da página Segurança: um nó para cada dispositivo.
pub fn lines() -> Vec<Entry> {
    use crate::security::{CAMERA, LOCATION, MICROPHONE};
    let found = USES.wait();
    let places = [CAMERA, MICROPHONE, LOCATION];
    let Some(list) = found.as_ref() else {
        return places.into_iter().flat_map(|place| under(place, [line("Programas que usaram", "Este Windows não informa", "")])).collect();
    };
    let mut out = Vec::new();
    for (device, place) in places.into_iter().enumerate() {
        let mut own: Vec<&Use> = list.iter().filter(|found| found.device == device).collect();
        own.sort_by_key(|found| std::cmp::Reverse(found.order()));
        if own.is_empty() {
            out.extend(under(place, [line("Programas que usaram", "Nenhum", "")]));
        }
        out.extend(under(
            place,
            own.into_iter().map(|found| {
                let name = if found.packaged { found.who.split('_').next().unwrap_or("") } else { found.who.rsplit('\\').next().unwrap_or("") };
                let allowed = match found.allowed {
                    Some(true) => "permitido",
                    Some(false) => "bloqueado",
                    None => "",
                };
                let long = if found.stop > found.start { format!("durante {}", crate::facts::lasted((found.stop - found.start) as u64 / 10_000)) } else { String::new() };
                line(name, state(found), joined([allowed.to_string(), long, found.who.clone()])).at(if found.packaged { "" } else { &found.who }).alert(found.now())
            }),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn used(device: usize, who: &str, packaged: bool, start: i64, stop: i64) -> Use {
        Use { device, who: who.to_string(), packaged, allowed: Some(true), start, stop }
    }

    #[test]
    fn usos_de_um_programa() {
        let path = "C:\\Programas\\conversa.exe";
        let list = latest(vec![
            used(1, "c:\\programas\\CONVERSA.exe", false, 500, 0),
            used(1, path, false, 900, 950),
            used(0, "Foto_abc", true, 700, 0),
            used(2, path, false, 0, 0),
        ]);
        assert_eq!(list.len(), 3);
        assert_eq!(words(&list, path, ""), "Microfone: em uso agora");
        assert_eq!(words(&list, "C:\\x\\foto.exe", "Foto_1.0.0.0_x64__abc"), "Câmera: em uso agora");
        assert_eq!(words(&list, "C:\\x\\foto.exe", ""), "");
        // O computador caiu com o programa usando: o que ficou sem fim é de antes da partida.
        assert!(!settle(used(0, path, false, 500, 0), 600).now());
        assert!(settle(used(0, path, false, 700, 0), 600).now());
        assert!(!settle(used(0, path, false, 0, 0), 600).now());
    }

    #[test]
    fn usos_deste_computador() {
        for (place, l) in lines() {
            println!("{place:?} {} = {} ({})", l.item, l.value, l.detail);
        }
    }
}
