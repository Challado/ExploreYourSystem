//! "Quem está usando" no botão direito do Explorer: só a pedido. O Explorer chama este programa
//! com o caminho; se ele já está aberto, a cópia nova passa o recado e sai.

use alloc::format;
use alloc::string::String;

use crate::app::with;
use crate::reg::Key;
use crate::sys::windows;
use crate::text::*;
use crate::ui::{send, tell};
use crate::win::*;

pub const KEY: &str = "shell.who";
pub const LABEL: &str = "Mostrar \"Quem está usando\" no menu do Explorer";
/// O argumento com que o Explorer nos chama.
pub const FLAG: &str = "--who";

const PLACES: [&str; 3] = ["*", "Directory", "Drive"];
/// Reconhece o recado como nosso.
const MARK: usize = 0x4559_5357;

/// Do 2000 em diante cada conta tem o seu; antes, um só para o computador.
fn place(kind: &str) -> (H, String) {
    let new = windows().nt && windows().major >= 5;
    let own = format!("{kind}\\shell\\ExploreYourSystemClassico");
    if new { (HKCU, format!("Software\\Classes\\{own}")) } else { (HKCR, own) }
}

/// Passa o caminho à cópia já aberta.
pub fn hand_over(other: H, path: &str) {
    let text = z(path);
    // COPYDATASTRUCT: a marca, o tamanho com o zero do fim e o texto.
    let data = [MARK, text.bytes() as usize, text.at()];
    send(other, 0x4A, 0, data.as_ptr() as isize);
}

/// O recado chegou. Vem de qualquer programa: dele só se aproveita um caminho a mostrar.
pub fn received(l: isize) -> bool {
    let Some(&[mark, size, at]) = (unsafe { (l as *const [usize; 3]).as_ref() }) else { return false };
    if mark != MARK || at == 0 || size == 0 || size > 1 << 16 {
        return false;
    }
    // Os bytes são copiados um a um: nada garante que estejam alinhados, nem o zero do fim.
    let byte = |n: usize| unsafe { *(at as *const u8).add(n) };
    let path = if wide() {
        let units: alloc::vec::Vec<u16> = (0..size / 2).map(|n| u16::from_le_bytes([byte(n * 2), byte(n * 2 + 1)])).take_while(|unit| *unit != 0).collect();
        String::from_utf16_lossy(&units)
    } else {
        let bytes: alloc::vec::Vec<u8> = (0..size).map(byte).take_while(|byte| *byte != 0).chain([0]).collect();
        from_page(&bytes)
    };
    super::who::later(path);
    true
}

pub fn on() -> bool {
    with(|app| app.config.on(KEY, false)) == Some(true)
}

/// Põe ou tira o item, e grava a escolha.
pub fn set(owner: H, on: bool) {
    if !apply(on) {
        return tell(owner, &tr("Não foi possível mudar o menu do Explorer."));
    }
    crate::app::save(KEY, on as i32);
}

/// Na partida e na troca de idioma: o texto e o caminho do programa podem ter mudado, e "restaurar
/// ao padrão" desliga a escolha sem passar por aqui.
pub fn refresh() {
    let on = on();
    let (root, path) = place(PLACES[0]);
    if on || Key::open(root, &path).is_some() {
        apply(on);
    }
}

fn apply(on: bool) -> bool {
    let write = |kind: &str| {
        let (root, path) = place(kind);
        let command = format!("{path}\\command");
        if !on {
            // O NT não apaga uma chave que tenha outra dentro.
            crate::reg::delete_key(root, &command);
            crate::reg::delete_key(root, &path);
            return true;
        }
        let text = |path: &str, value: &str| Key::create(root, path).is_some_and(|key| key.set_text("", value));
        text(&path, &tr(super::who::LABEL)) && text(&command, &format!("\"{}\" {FLAG} \"%1\"", crate::config::program()))
    };
    PLACES.into_iter().all(write)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recado_de_estranho() {
        let text = z("C:\\a");
        let of = |mark: usize, size: u32| received([mark, size as usize, text.at()].as_ptr() as isize);
        assert_eq!([received(0), of(1, text.bytes()), of(MARK, 0), of(MARK, text.bytes())], [false, false, false, true]);
    }
}
