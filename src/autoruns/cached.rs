//! As tarefas que estão gravadas, e o Agendador roda, mas não aparecem em lista nenhuma: sem o
//! descritor de segurança, nem o Windows as mostra. É assim que alguém esconde uma.

use std::collections::HashSet;

use windows::Win32::System::Registry::KEY_WOW64_64KEY;

use super::points::{NT, shown};
use super::{Finder, Item, open};

const WHEN: &str = "O Agendador sabe quando, mas não diz";

/// Compara o que está gravado com o que o Agendador mostra.
pub(super) fn hidden(finder: &Finder) -> Vec<Item> {
    let base = format!("{NT}\\Schedule\\TaskCache");
    // Sem a lista do Agendador inteira, que só um administrador recebe, todas pareceriam escondidas.
    if !crate::elevate::is_elevated() {
        return Vec::new();
    }
    let Ok(known) = crate::schtasks::list() else { return Vec::new() };
    let known: HashSet<String> = known.into_iter().map(|task| task.path.to_lowercase()).collect();
    if known.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut waiting = vec![String::new()];
    while let Some(folder) = waiting.pop() {
        let path = format!("{base}\\Tree{folder}");
        let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
        waiting.extend(key.subkeys().into_iter().map(|name| format!("{folder}\\{name}")));
        // Só uma tarefa tem identificador; uma pasta, não.
        let id = key.text("Id");
        if id.is_empty() || known.contains(&folder.to_lowercase()) {
            continue;
        }
        let Some(task) = open("HKLM", &format!("{base}\\Tasks\\{id}"), KEY_WOW64_64KEY) else { continue };
        let (_, actions) = task.value("Actions").unwrap_or_default();
        let command = action(&actions);
        let mut item = Item::fixed(&shown(&path, ""), &id, folder.trim_start_matches('\\'), command.as_str(), finder.program(&command), WHEN).changed(key.written());
        item.state = "Escondida do Agendador".to_string();
        out.push(item.note(if key.value("SD").is_none() { "sem descritor de segurança: ninguém consegue vê-la nem apagá-la pelo Agendador" } else { "" }).note(task.text("Author")));
    }
    out
}

/// O primeiro programa, de como o Agendador grava as ações: a versão, o papel de quem as roda e, para
/// cada ação, a marca, o nome dela e os textos, cada um com o comprimento na frente. O formato
/// não é documentado: o que não se reconhece fica vazio.
fn action(bytes: &[u8]) -> String {
    const PROGRAM: u16 = 0x6666;
    let take = |at: &mut usize, count: usize| {
        let part = bytes.get(*at..at.checked_add(count)?)?;
        *at += count;
        Some(part)
    };
    let word = |at: &mut usize| {
        let length = u32::from_le_bytes(take(at, 4)?.try_into().ok()?) as usize;
        let units: Vec<u16> = take(at, length)?.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
    };
    let program = || {
        let mut at = 2;
        word(&mut at)?;
        let mark = take(&mut at, 2)?;
        (u16::from_le_bytes([mark[0], mark[1]]) == PROGRAM).then_some(())?;
        word(&mut at)?;
        let (path, arguments) = (word(&mut at)?, word(&mut at)?);
        Some(format!("{path} {arguments}").trim().to_string())
    };
    program().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acao_gravada() {
        let text = |text: &str| {
            let units: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            [&(units.len() as u32).to_le_bytes()[..], &units].concat()
        };
        let bytes = [&3u16.to_le_bytes()[..], &text("Author"), &0x6666u16.to_le_bytes(), &text(""), &text("C:\\a b\\x.exe"), &text("/s"), &text("")].concat();
        assert_eq!(action(&bytes), "C:\\a b\\x.exe /s");
        // Outra ação (uma classe COM), cortada no meio, vazia.
        let other = [&3u16.to_le_bytes()[..], &text("SYSTEM"), &0x7777u16.to_le_bytes()].concat();
        assert_eq!(action(&other), "");
        assert_eq!(action(&bytes[..40]), "");
        assert_eq!(action(&[3, 0, 255, 255, 255, 255]), "");
        assert_eq!(action(&[]), "");
    }

    #[test]
    fn as_de_verdade() {
        for item in hidden(&Finder::new()) {
            println!("{} {}", item.name, item.command);
        }
    }
}
