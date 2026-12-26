//! Cartões SD em leitores ligados ao próprio barramento SD: quem fez, quando e as classes de
//! velocidade. O leitor USB não repassa estes comandos. Só leituras: a identificação (CMD10) e
//! o estado (ACMD13) do cartão.

use super::{Line, line};
use crate::compat;
use crate::sensors::{Handle, u32_at};

const COMMAND: u32 = 0x79E84;

/// O pedido ao driver: o cabeçalho, do tamanho que o Windows (e não este programa) usa, a
/// descrição do comando e o lugar da resposta.
fn request(wide: bool, command: u8, own: bool, block: bool, room: usize) -> (usize, Vec<u8>) {
    let header = if wide { 24usize } else { 20 };
    let mut out = vec![0u8; header];
    out[0..2].copy_from_slice(&(header as u16).to_le_bytes());
    // 3: um comando para o cartão. A descrição dele tem 20 bytes.
    out[4..8].copy_from_slice(&3u32.to_le_bytes());
    out[8..10].copy_from_slice(&20u16.to_le_bytes());
    out[12..16].copy_from_slice(&(room as u32).to_le_bytes());
    // Comando, classe, leitura, um bloco ou só a linha de comando, e o tipo da resposta.
    for field in [command as u32, own as u32, 1, if block { 2 } else { 1 }, if block { 2 } else { 4 }] {
        out.extend(field.to_le_bytes());
    }
    let start = out.len();
    out.resize(start + room, 0);
    (start, out)
}

fn ask(card: &Handle, command: u8, own: bool, block: bool, room: usize) -> Option<Vec<u8>> {
    let (start, request) = request(compat::windows_64(), command, own, block, room);
    let reply = card.ask(COMMAND, &request, request.len())?;
    reply.get(start..start + room).map(<[u8]>::to_vec)
}

/// As linhas do cartão; vazio se o leitor não repassa os comandos ou se a resposta não confere.
pub fn lines(card: &Handle) -> Vec<Line> {
    let mut out = ask(card, 10, false, false, 16).map(|d| identity(&d)).unwrap_or_default();
    // Só um SD tem este registro; o eMMC, que se identifica de outro jeito, não.
    let Some(status) = ask(card, 13, true, true, 64) else { return Vec::new() };
    out.extend(speed(&status));
    out
}

/// A identificação de 16 bytes. Há leitores que a entregam de trás para a frente e sem a soma do
/// fim, que o chip deles já conferiu: vale a única forma em que tudo faz sentido.
fn identity(d: &[u8]) -> Vec<Line> {
    if d.len() != 16 {
        return Vec::new();
    }
    let back: Vec<u8> = d.iter().rev().copied().collect();
    let forms: Vec<Vec<u8>> = [d, &back].into_iter().flat_map(|d| [d[..15].to_vec(), d[1..].to_vec()]).filter(|d| sane(d)).collect();
    let [d] = &forms[..] else { return Vec::new() };
    let text = |from: usize, to: usize| String::from_utf8_lossy(&d[from..to]).trim().to_string();
    let (year, month) = (2000 + ((d[13] as u32 & 0xF) << 4 | d[14] as u32 >> 4), d[14] & 0xF);
    let big = u32::from_be_bytes([d[9], d[10], d[11], d[12]]);
    let maker = text(1, 3);
    vec![
        line("Fabricante do cartão", if maker.is_empty() { format!("{:02X}h", d[0]) } else { format!("{maker} ({:02X}h)", d[0]) }, "o código que a associação dos cartões SD deu a ele"),
        line("Modelo gravado no cartão", text(3, 8), format!("revisão {}.{}", d[8] >> 4, d[8] & 0xF)),
        line("Número de série do cartão", format!("{big:08X}"), ""),
        line("Fabricado em", format!("{month:02}/{year}"), ""),
    ]
}

/// Quinze bytes: o fabricante, duas letras, cinco do modelo, a revisão, a série e a data.
fn sane(d: &[u8]) -> bool {
    let plain = |b: &u8| (0x20..0x7F).contains(b);
    let (reserved, month) = (d[13] >> 4, d[14] & 0xF);
    d[0] != 0 && d[1..3].iter().all(|b| plain(b) || *b == 0) && d[3..8].iter().all(plain) && d[3..8].iter().any(u8::is_ascii_alphanumeric) && reserved == 0 && (1..=12).contains(&month)
}

/// As classes, do estado de 512 bits, em que o primeiro byte é o mais alto.
fn speed(d: &[u8]) -> Option<Line> {
    if d.len() != 64 || u32_at(d, 0) == u32::MAX {
        return None;
    }
    let mut parts = Vec::new();
    // Bits 447:440: um código, e não a velocidade.
    parts.extend(match d[8] {
        code @ 1..=3 => Some(format!("C{}", code * 2)),
        4 => Some("C10".to_string()),
        _ => None,
    });
    parts.extend(Some(d[14] >> 4).filter(|grade| matches!(grade, 1 | 3)).map(|grade| format!("U{grade}")));
    parts.extend(Some(d[15]).filter(|class| matches!(class, 6 | 10 | 30 | 60 | 90)).map(|class| format!("V{class}")));
    (!parts.is_empty()).then(|| line("Classes de velocidade", parts.join(", "), "o mínimo que ele garante ao gravar sem parar: o número é em MB/s, menos no U, que é em dezenas"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cartao_sd() {
        // Fabricante 03h, "SD", "SC64G", 8.0, a série e março de 2021 (15h, 3), com a soma no fim.
        let card = [3, b'S', b'D', b'S', b'C', b'6', b'4', b'G', 0x80, 0x12, 0x34, 0xAB, 0xCD, 0x01, 0x53, 0x7F];
        let texts = |d: &[u8]| identity(d).into_iter().map(|l| l.value).collect::<Vec<_>>();
        let expected = ["SD (03h)", "SC64G", "1234ABCD", "03/2021"];
        assert_eq!(texts(&card), expected);
        // Ao contrário, e sem a soma: um zero no lugar dela.
        let mut back: Vec<u8> = card[..15].iter().rev().copied().collect();
        back.push(0);
        assert_eq!(texts(&back), expected);
        assert!(identity(&[0; 16]).is_empty() && identity(&[0xFF; 16]).is_empty() && identity(&card[..8]).is_empty());
        let mut status = [0u8; 64];
        (status[8], status[14], status[15]) = (4, 0x39, 30);
        assert_eq!(speed(&status).unwrap().value, "C10, U3, V30");
        assert!(speed(&[0; 64]).is_none() && speed(&[0xFF; 64]).is_none());
        // O lugar de cada campo do pedido, no Windows de 64 e no de 32 bits.
        let (start, ask) = request(true, 13, true, true, 64);
        assert_eq!((start, ask.len(), ask[0], ask[4], ask[8], ask[12], ask[24], ask[28], ask[36], ask[40]), (44, 108, 24, 3, 20, 64, 13, 1, 2, 2));
        assert_eq!(request(false, 10, false, false, 16).0, 40);
    }
}
