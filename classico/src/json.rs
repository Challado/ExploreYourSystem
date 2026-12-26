//! O pouco de JSON de que o programa precisa: achar um dado no meio de um arquivo grande sem
//! interpretar o resto. Cada valor é um pedaço do próprio texto, e só o que se pede é lido.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Onde acaba o valor que começa em `at` (o primeiro byte dele); `None` se está cortado.
fn end(bytes: &[u8], at: usize) -> Option<usize> {
    let string = |from: usize| {
        let mut i = from + 1;
        loop {
            match bytes.get(i)? {
                b'\\' => i += 2,
                b'"' => return Some(i + 1),
                _ => i += 1,
            }
        }
    };
    match bytes.get(at)? {
        b'"' => string(at),
        b'{' | b'[' => {
            let (mut depth, mut i) = (0usize, at);
            loop {
                match bytes.get(i)? {
                    b'"' => {
                        i = string(i)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        b',' | b'}' | b']' | b':' => None,
        _ => Some(bytes[at..].iter().position(|b| matches!(b, b',' | b'}' | b']') || b.is_ascii_whitespace()).map_or(bytes.len(), |length| at + length)),
    }
}

fn blank(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

/// Os valores de uma lista, ou os nomes e os valores de um objeto (alternados), até o fim ou
/// até o primeiro erro.
fn parts(text: &str, open: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut at = blank(bytes, 0);
    let mut out = Vec::new();
    if bytes.get(at) != Some(&open) {
        return out;
    }
    at += 1;
    loop {
        at = blank(bytes, at);
        while matches!(bytes.get(at), Some(b',' | b':')) {
            at = blank(bytes, at + 1);
        }
        let Some(stop) = end(bytes, at) else { return out };
        out.push(&text[at..stop]);
        at = stop;
    }
}

/// Os valores de uma lista.
pub fn items(text: &str) -> Vec<&str> {
    parts(text, b'[')
}

/// Os nomes e os valores de um objeto.
pub fn members(text: &str) -> Vec<(String, &str)> {
    parts(text, b'{').chunks_exact(2).filter_map(|pair| Some((string(pair[0])?, pair[1]))).collect()
}

/// O valor no fim de um caminho de nomes.
pub fn at<'a>(text: &'a str, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(text, |text, name| parts(text, b'{').chunks_exact(2).find(|pair| string(pair[0]).as_deref() == Some(*name)).map(|pair| pair[1]))
}

/// O texto de um valor entre aspas; `None` se ele é outra coisa.
pub fn string(text: &str) -> Option<String> {
    let inner = text.trim().strip_prefix('"')?.strip_suffix('"')?;
    if !inner.contains('\\') {
        return Some(inner.to_string());
    }
    let mut units: Vec<u16> = Vec::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            units.extend(c.encode_utf16(&mut [0; 2]).iter());
            continue;
        }
        units.push(match chars.next()? {
            'n' => 10,
            't' => 9,
            'r' => 13,
            'b' => 8,
            'f' => 12,
            'u' => {
                let digits: String = chars.by_ref().take(4).collect();
                (digits.len() == 4).then(|| u16::from_str_radix(&digits, 16).ok())??
            }
            other => other as u32 as u16,
        });
    }
    Some(String::from_utf16_lossy(&units))
}

/// O texto no fim de um caminho ("" se não há, ou não é texto).
pub fn text(json: &str, path: &[&str]) -> String {
    at(json, path).and_then(string).unwrap_or_default()
}

#[cfg(test)]
pub fn number(json: &str, path: &[&str]) -> Option<i64> {
    at(json, path)?.parse().ok()
}

#[cfg(test)]
pub fn flag(json: &str, path: &[&str]) -> Option<bool> {
    at(json, path)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_o_que_se_pede() {
        let json = r#" { "a" : { "b\"}" : [1, {"x":"]"}, "dois"], "c": -5 , "d":true}, "é": "l\u00ed\n\ud83d\ude00\\", "vazio": {}, "nada":null } "#;
        assert_eq!((number(json, &["a", "c"]), flag(json, &["a", "d"])), (Some(-5), Some(true)));
        assert_eq!(items(at(json, &["a", "b\"}"]).unwrap()), ["1", r#"{"x":"]"}"#, "\"dois\""]);
        assert_eq!(text(json, &["é"]), "lí\n😀\\");
        assert_eq!(members(json).iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["a", "é", "vazio", "nada"]);
        assert!(members(at(json, &["vazio"]).unwrap()).is_empty());
        assert_eq!((at(json, &["a", "z"]), at(json, &["é", "x"]), text(json, &["a", "c"])), (None, None, String::new()));
    }

    #[test]
    fn cortado_ou_errado_nao_trava() {
        for json in ["", "{", "[", "{\"a\"", "{\"a\":", "{\"a\":{", "[1,", "{]", "[\"\\", "}", "{\"a\":\"\\u12", "[[[[", ",,,"] {
            let _ = (items(json), members(json), at(json, &["a", "b"]), string(json));
        }
        assert_eq!((items("[1, 2"), string("\"\\u12\"")), (vec!["1", "2"], None));
    }
}
