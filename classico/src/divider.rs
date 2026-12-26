//! As partes da janela: quais aparecem, e a barra que se arrasta entre a árvore lateral e a página.

use crate::app::{change, forget, with};
use crate::aw;
use crate::cell::Global;
use crate::ui::client;
use crate::win::*;
use crate::window::rearrange;

pub const CLASS: &str = "ExploreYourSystemClassicoDivisoria";
/// A largura da árvore, em pontos de uma tela comum.
pub const WIDTH: &str = "nav.width";
/// O que se pode esconder: a navegação, e a linha com o nome da página e o filtro.
pub const NAVIGATION: &str = "part.nav";
pub const TOP: &str = "part.top";
pub const PARTS: [(&str, &str); 2] = [(NAVIGATION, "Navegação"), (TOP, "Nome da página e filtro")];
/// A grossura da barra, a largura de fábrica da árvore e o mínimo de cada lado.
pub const THICK: i32 = 5;
const USUAL: i32 = 178;
const LEAST: i32 = 70;
const PAGE: i32 = 200;

/// A largura da árvore numa janela de `whole` pontos: a pedida, sem que nenhum dos lados suma.
pub fn split(wanted: Option<i32>, whole: i32, unit: i32) -> i32 {
    let s = |v: i32| v * unit / 13;
    // Sem escolha, a página fica com dois terços da janela pequena.
    let wanted = wanted.map_or(s(USUAL).min(whole / 3), |wanted| s(wanted.clamp(0, 10_000)));
    wanted.min(whole - s(PAGE) - s(THICK)).max(s(LEAST))
}

/// Onde a barra foi segurada, enquanto o botão está apertado, e se ela já andou.
static HELD: Global<Option<(i32, bool)>> = Global::new(None);

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    unsafe {
        match message {
            0x201 => {
                HELD.with(|held| *held = Some((l as i16 as i32, false)));
                SetCapture(window);
            }
            0x200 => {
                let Some((grip, _)) = HELD.with(|held| *held) else { return 0 };
                let (mut at, main) = (Point::default(), with(|app| app.main).unwrap_or(0));
                GetCursorPos(&mut at);
                ScreenToClient(main, &mut at);
                let whole = client(main).width();
                let moved = with(|app| {
                    let before = split(app.config.get(WIDTH).and_then(|v| v.parse().ok()), whole, app.unit);
                    // Guarda-se o que coube, e não onde o mouse foi parar.
                    let wanted = split(Some((at.x - grip) * 13 / app.unit), whole, app.unit);
                    if wanted != before {
                        app.config.set(WIDTH, (wanted * 13 + app.unit - 1) / app.unit);
                    }
                    wanted != before
                });
                if moved == Some(true) {
                    HELD.with(|held| *held = Some((grip, true)));
                    rearrange();
                }
            }
            0x202 => {
                ReleaseCapture();
            }
            // Largou, ou outra janela tomou o mouse.
            0x215 => {
                if HELD.with(|held| held.take()).is_some_and(|(_, moved)| moved) {
                    change(|_| {});
                }
            }
            0x203 => {
                forget(WIDTH);
                rearrange();
            }
            _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nenhum_lado_some() {
        assert_eq!((split(None, 780, 13), split(None, 420, 13)), (178, 140));
        assert_eq!((split(Some(300), 780, 13), split(Some(5000), 632, 13), split(Some(-9), 632, 13)), (300, 427, 70));
        for unit in [11, 13, 16, 26] {
            for whole in (352 * unit / 13)..1000 {
                for wanted in [None, Some(0), Some(100), Some(9999)] {
                    let width = split(wanted, whole, unit);
                    assert!(width >= 70 * unit / 13 && whole - width - 5 * unit / 13 >= 75 * unit / 13, "{wanted:?} em {whole}");
                }
            }
            // O que se guarda volta igual, ou a um ponto disso.
            for width in 70 * unit / 13..400 {
                assert!((split(Some((width * 13 + unit - 1) / unit), 5000, unit) - width).abs() <= unit / 13);
            }
        }
    }
}
