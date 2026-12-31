//! A ordem das linhas quando se clica num título: uma regra só para todas as listas.
//!
//! Número e data valem pelo que são (`Cell::number`); texto segue o alfabeto, sem separar
//! maiúscula nem acento e com os números de dentro contando como números ("Núcleo 2" antes de
//! "Núcleo 10"). Quem não tem número, numa coluna deles, fica antes dos que têm.

use alloc::string::String;
use core::cmp::Ordering;

use crate::pages::Cell;

/// O que uma célula vale na comparação.
pub struct Key(Option<i64>, String);

impl Key {
    pub fn of(cell: &Cell) -> Self {
        Self(cell.number, if cell.number.is_some() { String::new() } else { plain(&cell.text) })
    }

    pub fn compare(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0).then_with(|| natural(&self.1, &other.1))
    }
}

/// Sem maiúsculas e sem os acentos das letras latinas: "Área" fica entre "Antes" e "Baixo".
pub fn plain(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).map(|c| if c.is_ascii() { c } else { base(c) }).collect()
}

fn base(letter: char) -> char {
    match letter {
        'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => 'c',
        'ď' | 'đ' => 'd',
        'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ğ' | 'ĝ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ł' | 'ĺ' | 'ļ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ț' | 'ŧ' => 't',
        'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'ё' => 'е',
        'й' => 'и',
        _ => letter,
    }
}

/// Letra a letra, mas cada sequência de algarismos vale o número que ela escreve.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else { return a.len().cmp(&b.len()) };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let run = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
            let ((left, a_rest), (right, b_rest)) = (a.split_at(run(a)), b.split_at(run(b)));
            let (own, other) = (left.trim_start_matches('0'), right.trim_start_matches('0'));
            // Sem os zeros da frente, o mais comprido é o maior.
            let order = own.len().cmp(&other.len()).then_with(|| own.cmp(other)).then_with(|| left.len().cmp(&right.len()));
            if order.is_ne() {
                return order;
            }
            (a, b) = (a_rest, b_rest);
        } else if x != y {
            return x.cmp(&y);
        } else {
            (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::{n, t};

    #[test]
    fn a_ordem_do_que_se_le() {
        let cells = [t(""), t("10.0.9"), t("10.0.22"), t("Antes"), t("área"), t("Baixo"), t("Núcleo 2"), t("núcleo 10"), n(-1), n(9), n(1234)];
        for pair in cells.windows(2) {
            let (a, b) = (Key::of(&pair[0]), Key::of(&pair[1]));
            assert_eq!((a.compare(&b), b.compare(&a)), (Ordering::Less, Ordering::Greater), "{} {}", pair[0].text, pair[1].text);
        }
        assert_eq!(natural(&plain("ÁGUA"), &plain("agua")), Ordering::Equal);
    }
}
