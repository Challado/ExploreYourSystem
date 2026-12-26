//! Endereços web: achar dentro do JSON de uma página o dado que a pessoa escolheu.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{Found, Kind, Raw, Source, Trouble, found, parse_raw, wire};
use crate::json;

/// De quantos dados de uma resposta se faz a lista, e até que profundidade.
const LEAVES: usize = 400;
const DEPTH: usize = 12;

/// Um passo do caminho: um nome ou a posição numa lista. "sala.sensores[2].temp"; um ponto ou um
/// colchete que é do próprio nome leva uma barra antes.
#[derive(PartialEq, Debug)]
enum Step {
    Name(String),
    Index(usize),
}

fn parse_path(path: &str) -> Option<Vec<Step>> {
    let (mut steps, mut name, mut pending) = (Vec::new(), String::new(), false);
    let mut chars = path.trim().chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                name.push(chars.next()?);
                pending = true;
            }
            '.' | '[' => {
                if pending {
                    steps.push(Step::Name(core::mem::take(&mut name)));
                }
                pending = false;
                if c == '[' {
                    let digits: String = chars.by_ref().take_while(|c| *c != ']').collect();
                    steps.push(Step::Index(digits.trim().parse().ok()?));
                }
            }
            c => {
                name.push(c);
                pending = true;
            }
        }
    }
    if pending {
        steps.push(Step::Name(name));
    }
    Some(steps)
}

fn write_name(path: &str, name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if matches!(c, '.' | '[' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    if path.is_empty() { out } else { format!("{path}.{out}") }
}

/// O dado no fim do caminho; sem caminho, o próprio texto.
pub fn inside(text: &str, path: &str) -> Option<Raw> {
    let mut at = text.trim();
    for step in parse_path(path)? {
        at = match step {
            Step::Name(name) => json::members(at).into_iter().find(|(known, _)| *known == name)?.1,
            Step::Index(index) => json::items(at).get(index).copied()?,
        };
    }
    leaf(at)
}

/// Um valor simples: nem lista, nem objeto, nem nada.
pub fn leaf(text: &str) -> Option<Raw> {
    match text.as_bytes().first()? {
        b'{' | b'[' => None,
        b'"' => Some(parse_raw(&json::string(text)?)),
        _ if text == "null" => None,
        _ => Some(parse_raw(text)),
    }
}

/// Todos os dados de uma resposta, com o caminho de cada um. O que não é JSON é um dado só.
pub fn leaves(text: &str) -> Vec<(String, Raw)> {
    fn walk(text: &str, path: &str, depth: usize, out: &mut Vec<(String, Raw)>) {
        if out.len() >= LEAVES || depth > DEPTH {
            return;
        }
        match text.as_bytes().first() {
            Some(b'{') => json::members(text).into_iter().for_each(|(name, value)| walk(value, &write_name(path, &name), depth + 1, out)),
            Some(b'[') => json::items(text).into_iter().enumerate().for_each(|(index, value)| walk(value, &format!("{path}[{index}]"), depth + 1, out)),
            _ => out.extend(leaf(text).map(|raw| (path.to_string(), raw))),
        }
    }
    let mut out = Vec::new();
    walk(text.trim(), "", 0, &mut out);
    out
}

/// O nome de um dado achado, tirado do caminho: "sala.temp" vira "sala temp".
pub fn name_of(path: &str) -> String {
    super::clean(&path.replace('\\', "").replace(['.', '[', '_'], " ").replace(']', ""))
}

pub fn read(source: &Source, wanted: &[&str]) -> Result<Vec<Found>, Trouble> {
    let text = wire::fetch(&source.address, Some(source))?;
    if wanted.is_empty() {
        let list = leaves(&text);
        return Ok(list.into_iter().map(|(path, raw)| {
            let (name, kind) = (name_of(&path), super::guess(&path, &raw));
            let name = if name.is_empty() { "Valor".to_string() } else { name };
            Found { inside: path, ..found("", name, kind, raw) }
        }).collect());
    }
    Ok(wanted.iter().filter_map(|path| Some(Found { inside: path.to_string(), ..found("", *path, Kind::Plain, inside(&text, path)?) })).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caminhos_no_json() {
        let text = r#"{"sala":{"temp":21.5,"a.b":"-3,5","on":true,"nada":null},"lista":[{"v":1},{"v":"2.5 °C"}],"nome":"Casa"}"#;
        assert_eq!(inside(text, "sala.temp"), Some(Raw::Number(21_500)));
        assert_eq!(inside(text, "lista[1].v"), Some(Raw::Number(2500)));
        assert_eq!(inside(text, "sala.a\\.b"), Some(Raw::Number(-3500)));
        assert_eq!((inside(text, "sala"), inside(text, "sala.nada"), inside(text, "x.y"), inside(text, "lista[9]"), inside(text, "lista[x]")), (None, None, None, None, None));
        assert_eq!(inside(" 42.0\n", ""), Some(Raw::Number(42_000)));
        // Todo caminho listado leva de volta ao mesmo dado.
        let all = leaves(text);
        assert_eq!(all.len(), 6);
        for (path, raw) in &all {
            assert_eq!(inside(text, path).as_ref(), Some(raw), "{path}");
        }
        assert_eq!(name_of("lista[1].temp_max"), "lista 1 temp max");
        assert_eq!(leaves("ON"), [(String::new(), Raw::Switch(true))]);
        let deep = "[".repeat(5000);
        let _ = (leaves(&deep), inside(&deep, "[0][0]"));
    }
}
