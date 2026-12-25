//! A saúde dos discos SAS e SCSI, pelas páginas de registro da norma ("LOG
//! SENSE"). Só se lê: nenhum comando daqui muda nada no disco.

use super::*;

/// O pedido de uma página, com 512 bytes de resposta, no máximo. O 0x40 pede os
/// valores acumulados.
pub(super) fn log_sense(page: u8) -> [u8; 10] {
    [0x4D, 0, 0x40 | page, 0, 0, 0, 0, 2, 0, 0]
}

/// O pedido da lista de setores que o disco trocou depois de sair da fábrica: só o
/// cabeçalho, que diz o tamanho dela.
pub(super) const GROWN_DEFECTS: [u8; 10] = [0x37, 0, 0x08, 0, 0, 0, 0, 0, 4, 0];

/// Os parâmetros de uma página: o número e os dados de cada um. `None` se a
/// resposta não é dessa página.
fn parameters(page: u8, reply: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    if reply.first()? & 0x3F != page {
        return None;
    }
    let length = u16::from_be_bytes([*reply.get(2)?, *reply.get(3)?]) as usize;
    let mut rest = reply.get(4..(4 + length).min(reply.len()))?;
    let mut out = Vec::new();
    while rest.len() >= 4 {
        let end = 4 + rest[3] as usize;
        let Some(data) = rest.get(4..end) else { break };
        out.push((u16::from_be_bytes([rest[0], rest[1]]), data));
        rest = &rest[end..];
    }
    Some(out)
}

/// Um número de até oito bytes, do maior para o menor.
fn big(data: &[u8]) -> u64 {
    data.iter().rev().take(8).rev().fold(0, |sum, byte| sum << 8 | *byte as u64)
}

/// A temperatura, o limite dela e a saúde. `page` pede uma página de registro e
/// `defects` a contagem dos setores trocados; `None` = o disco não respondeu nada.
pub(super) fn health(mut page: impl FnMut(u8) -> Option<Vec<u8>>, defects: Option<Vec<u8>>) -> Option<(Option<f32>, Option<f32>, Vec<Reading>)> {
    let mut pages: HashMap<(u8, u16), Vec<u8>> = HashMap::new();
    for number in [0x2F, 0x0D, 0x11, 0x02, 0x03, 0x05, 0x0E, 0x15] {
        let reply = page(number);
        for (code, data) in reply.as_deref().and_then(|reply| parameters(number, reply)).unwrap_or_default() {
            pages.insert((number, code), data.to_vec());
        }
    }
    if pages.is_empty() {
        return None;
    }
    let field = |page: u8, code: u16, range: std::ops::Range<usize>| pages.get(&(page, code)).and_then(|data| data.get(range)).map(big);
    let celsius = |value: Option<u64>| value.filter(|value| (1..=150).contains(value)).map(|value| value as f32);
    let temperature = celsius(field(0x0D, 0, 1..2)).or(celsius(field(0x2F, 0, 2..3)));
    let limit = celsius(field(0x0D, 1, 1..2)).filter(|limit| *limit >= 40.0);
    let mut out = Vec::new();
    // O código que o disco daria no aviso de falha: 0x5D = previu, 0x0B = alerta.
    out.extend(field(0x2F, 0, 0..1).map(|code| match code {
        0 => words("Estado", Kind::Health, "Sem alertas", "o que o próprio disco declara"),
        0x0B => words("Estado", Kind::Health, WARNING, "o que o próprio disco declara"),
        _ => words("Estado", Kind::Health, FAILING, "o próprio disco avisa: faça uma cópia do que importa"),
    }));
    out.extend(field(0x11, 1, 3..4).map(|used| number("Vida útil usada", Kind::Life, used as f32, LIFE_USED)));
    if let Some(reply) = defects.filter(|reply| reply.len() >= 4) {
        // Cada setor ocupa quatro bytes no formato curto e oito nos outros.
        let each = if reply[1] & 7 == 0 { 4 } else { 8 };
        out.push(number("Setores realocados", Kind::Count, (big(&reply[2..4]) / each) as f32, "trocados por outros da reserva depois de sair da fábrica"));
    }
    let bad: Vec<u64> = [0x03, 0x02, 0x05].into_iter().filter_map(|page| pages.get(&(page, 6)).map(|data| big(data))).collect();
    if !bad.is_empty() {
        out.push(number("Erros de dados", Kind::Count, bad.iter().sum::<u64>() as f32, "leituras e gravações que o disco não conseguiu corrigir"));
    }
    for (name, page) in [("Total gravado", 0x02), ("Total lido", 0x03)] {
        out.extend(pages.get(&(page, 5)).map(|data| big(data)).filter(|total| *total > 0).map(|total| words(name, Kind::Health, amount(total as f64), "")));
    }
    out.extend(field(0x15, 0, 0..4).filter(|minutes| *minutes > 0).map(|minutes| words("Tempo ligado", Kind::Health, hours(minutes / 60), "")));
    out.extend(field(0x0E, 4, 0..4).map(|count| number("Partidas do motor", Kind::Count, count as f32, "")));
    out.extend(field(0x0E, 6, 0..4).map(|count| number("Recolhimentos da cabeça", Kind::Count, count as f32, "")));
    if !out.iter().any(|reading| reading.name == "Estado") {
        out.insert(0, words("Estado", Kind::Health, NOT_REPORTED, ""));
    }
    Some((temperature, limit, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(number: u8, parameters: &[(u16, &[u8])]) -> Vec<u8> {
        let body: Vec<u8> = parameters.iter().flat_map(|(code, data)| [&code.to_be_bytes()[..], &[0, data.len() as u8], data].concat()).collect();
        let mut out = [&[number, 0][..], &(body.len() as u16).to_be_bytes(), &body].concat();
        out.resize(512, 0);
        out
    }

    #[test]
    fn saude_de_um_sas() {
        let reply = |number: u8| {
            Some(match number {
                0x0D => page(number, &[(0, &[0, 38]), (1, &[0, 65])]),
                0x11 => page(number, &[(1, &[0, 0, 0, 7])]),
                0x2F => page(number, &[(0, &[0, 0, 38, 0])]),
                0x02 => page(number, &[(5, &[0, 0, 0x5A, 0xF3, 0x10, 0x7A, 0x40, 0]), (6, &[0, 0, 0, 0])]),
                0x03 => page(number, &[(6, &[0, 0, 0, 2])]),
                0x15 => page(number, &[(0, &[0, 0, 0x17, 0x70, 0, 0])]),
                _ => return None,
            })
        };
        let (celsius, limit, out) = health(reply, Some(vec![0, 8, 0, 12])).unwrap();
        assert_eq!((celsius, limit), (Some(38.0), Some(65.0)));
        let value = |name: &str| out.iter().find(|r| r.name == name).map(|r| r.value.clone());
        assert_eq!(value("Estado"), Some(Value::Text("Sem alertas".into())));
        assert_eq!(value("Vida útil usada"), Some(Value::Number(7.0)));
        assert_eq!(value("Setores realocados"), Some(Value::Number(3.0)));
        assert_eq!(value("Erros de dados"), Some(Value::Number(2.0)));
        assert_eq!(value("Total gravado"), Some(Value::Text("100 TB".into())));
        assert_eq!(value("Tempo ligado"), Some(Value::Text("100 h (4 dias)".into())));
    }

    #[test]
    fn respostas_que_nao_servem() {
        assert!(health(|_| None, None).is_none());
        // Outra página no lugar da pedida, e uma cortada no meio.
        assert!(health(|_| Some(vec![0; 512]), None).is_none());
        assert_eq!(parameters(0x0D, &[0x0D, 0, 0, 40, 0, 0, 0, 2, 0, 30, 0, 1]).unwrap(), [(0, &[0u8, 30][..])]);
        // A que o disco prevê falhar.
        let (.., out) = health(|number| (number == 0x2F).then(|| page(number, &[(0, &[0x5D, 0, 0, 0])])), None).unwrap();
        assert_eq!(out[0].value, Value::Text(FAILING.into()));
    }
}
