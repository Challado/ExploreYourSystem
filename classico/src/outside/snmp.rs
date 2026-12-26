//! SNMP (v1 e v2c): perguntar a um roteador, a um nobreak de rede, a uma impressora ou a um NAS o
//! que ele mede. Só há pedidos de leitura aqui: nenhum que mude algo no aparelho.
//!
//! O que os aparelhos informam de um jeito comum (portas, uso, nobreak, tinta, termômetros) vem das
//! tabelas públicas deles, uma por assunto de `SUBJECTS`; o resto, pelo número (OID) que a pessoa der.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::{Found, Kind, NO_ANSWER, Raw, Trouble, clean, found, parse_raw, say, wire};
use crate::network::router::{Socket, place};
use crate::win::wsock::{recvfrom, sendto};
use crate::win::{GetTickCount, Sleep};

const PORT: u16 = 161;
const PATIENCE: u32 = 1500;
const TRIES: usize = 3;
/// De quantas linhas de uma tabela se cuida: um comutador grande tem centenas de portas.
const MOST: usize = 128;

type Oid = Vec<u32>;

#[derive(Clone, PartialEq, Debug)]
enum Data {
    /// Em milésimos.
    Number(i64),
    /// Um contador, com quantos bits ele tem.
    Counter(u64, u32),
    /// Em centésimos de segundo.
    Ticks(u32),
    Text(Vec<u8>),
    Oid(Oid),
    /// O aparelho não tem isto.
    Absent,
}

impl Data {
    fn number(&self) -> Option<i64> {
        match self {
            Data::Number(value) => Some(*value),
            Data::Counter(value, _) => Some(thousand((*value).min(i64::MAX as u64) as i64)),
            Data::Ticks(value) => Some(thousand(*value as i64)),
            Data::Text(_) => match self.raw() {
                Raw::Number(value) => Some(value),
                _ => None,
            },
            _ => None,
        }
    }

    fn text(&self) -> String {
        match self {
            Data::Text(bytes) => clean(&String::from_utf8_lossy(bytes)),
            Data::Oid(oid) => write_oid(oid),
            Data::Number(value) => (value / 1000).to_string(),
            _ => String::new(),
        }
    }

    fn raw(&self) -> Raw {
        match self {
            Data::Text(_) => parse_raw(&self.text()),
            Data::Oid(oid) => Raw::Text(write_oid(oid)),
            other => other.number().map_or(Raw::Text(String::new()), Raw::Number),
        }
    }
}

fn thousand(value: i64) -> i64 {
    value.saturating_mul(1000)
}

/// Um número de ponto flutuante de 32 bits, em milésimos, sem usar o ponto flutuante.
fn floating(bits: u32) -> i64 {
    let (power, part) = ((bits >> 23 & 0xFF) as i32, bits & 0x7F_FFFF);
    if power == 0 || power == 0xFF {
        return 0;
    }
    let value = (part | 0x80_0000) as i64 * 1000;
    let value = match power - 150 {
        up @ 0..=28 => value << up,
        down @ -62..0 => (value + (1 << (-down - 1))) >> -down,
        up if up > 0 => i64::MAX,
        _ => 0,
    };
    if bits >> 31 == 1 { -value } else { value }
}

// --- O formato das mensagens (ASN.1 BER) ---------------------------------------------------

const SEQUENCE: u8 = 0x30;
const GET: u8 = 0xA0;
const NEXT: u8 = 0xA1;
const RESPONSE: u8 = 0xA2;
const BULK: u8 = 0xA5;

fn tagged(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match body.len() {
        length @ 0..=127 => out.push(length as u8),
        length @ 128..=255 => out.extend([0x81, length as u8]),
        length => out.extend([0x82, (length >> 8) as u8, length as u8]),
    }
    out.extend(body);
    out
}

fn integer(value: i32) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    // O menor número de bytes que ainda guarda o sinal.
    let skip = (0..3).take_while(|i| (bytes[*i] == 0 && bytes[i + 1] < 0x80) || (bytes[*i] == 0xFF && bytes[i + 1] >= 0x80)).count();
    tagged(0x02, &bytes[skip..])
}

fn oid_bytes(oid: &[u32]) -> Vec<u8> {
    let mut body = Vec::new();
    let first = oid.first().copied().unwrap_or(0).saturating_mul(40).saturating_add(oid.get(1).copied().unwrap_or(0));
    for part in core::iter::once(first).chain(oid.iter().skip(2).copied()) {
        let groups = (32 - (part | 1).leading_zeros()).div_ceil(7);
        body.extend((0..groups).rev().map(|group| (part >> (7 * group)) as u8 & 0x7F | if group > 0 { 0x80 } else { 0 }));
    }
    tagged(0x06, &body)
}

/// Um pedido. `kind` é `GET`, `NEXT` ou `BULK` (este com quantas linhas trazer de cada vez).
fn request(version: u8, community: &str, id: i32, kind: u8, oids: &[&[u32]], rows: i32) -> Vec<u8> {
    let list: Vec<u8> = oids.iter().flat_map(|oid| tagged(SEQUENCE, &[oid_bytes(oid), vec![0x05, 0]].concat())).collect();
    let body = [integer(id), integer(0), integer(if kind == BULK { rows } else { 0 }), tagged(SEQUENCE, &list)].concat();
    tagged(SEQUENCE, &[integer(version as i32), tagged(0x04, community.as_bytes()), tagged(kind, &body)].concat())
}

/// O primeiro valor de `data`: o tipo, o conteúdo e o que vem depois.
fn take(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = data.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let count = (first & 0x7F) as usize;
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        (rest[..count].iter().fold(0usize, |sum, byte| sum << 8 | *byte as usize), &rest[count..])
    };
    (rest.len() >= length).then(|| (tag, &rest[..length], &rest[length..]))
}

fn signed(body: &[u8]) -> Option<i64> {
    let start = if *body.first()? >= 0x80 { -1i64 } else { 0 };
    (body.len() <= 8).then(|| body.iter().fold(start, |sum, byte| sum << 8 | *byte as i64))
}

fn unsigned(body: &[u8]) -> Option<u64> {
    let body = if body.len() == 9 && body[0] == 0 { &body[1..] } else { body };
    (!body.is_empty() && body.len() <= 8).then(|| body.iter().fold(0, |sum, byte| sum << 8 | *byte as u64))
}

fn read_oid(body: &[u8]) -> Option<Oid> {
    let mut parts = Vec::new();
    let mut part = 0u64;
    for byte in body {
        part = part << 7 | (byte & 0x7F) as u64;
        if part > u32::MAX as u64 {
            return None;
        }
        if byte & 0x80 == 0 {
            parts.push(part as u32);
            part = 0;
        }
    }
    let first = *parts.first()?;
    let root = (first / 40).min(2);
    let mut oid = vec![root, first - root * 40];
    oid.extend(&parts[1..]);
    Some(oid)
}

fn read_data(tag: u8, body: &[u8]) -> Option<Data> {
    Some(match tag {
        0x02 => Data::Number(thousand(signed(body)?)),
        0x04 => Data::Text(body.to_vec()),
        0x06 => Data::Oid(read_oid(body)?),
        0x40 if body.len() == 4 => Data::Text(format!("{}.{}.{}.{}", body[0], body[1], body[2], body[3]).into_bytes()),
        0x41 => Data::Counter(unsigned(body)?, 32),
        0x42 => Data::Number(thousand(unsigned(body)? as i64)),
        0x43 => Data::Ticks(unsigned(body)? as u32),
        0x46 => Data::Counter(unsigned(body)?, 64),
        // Um número com casas, embrulhado: o jeito dos agentes mais comuns do Linux.
        0x44 if body.len() == 7 && body[..3] == [0x9F, 0x78, 0x04] => Data::Number(floating(u32::from_be_bytes([body[3], body[4], body[5], body[6]]))),
        _ => Data::Absent,
    })
}

struct Reply {
    id: i32,
    /// 0 = tudo certo; 2 = o aparelho não tem um dos pedidos (só na versão 1), o de número `at`.
    error: i64,
    at: i64,
    rows: Vec<(Oid, Data)>,
}

fn parse_reply(data: &[u8]) -> Option<Reply> {
    let (tag, body, _) = take(data)?;
    let (_, _, rest) = take(body)?;
    let (_, _, rest) = take(rest)?;
    let (kind, body, _) = take(rest)?;
    if tag != SEQUENCE || kind != RESPONSE {
        return None;
    }
    let (_, id, rest) = take(body)?;
    let (_, error, rest) = take(rest)?;
    let (_, at, rest) = take(rest)?;
    let (_, mut list, _) = take(rest)?;
    let mut rows = Vec::new();
    while !list.is_empty() {
        let (_, pair, rest) = take(list)?;
        list = rest;
        let (tag, name, value) = take(pair)?;
        let (kind, value, _) = take(value)?;
        if tag != 0x06 {
            return None;
        }
        rows.push((read_oid(name)?, read_data(kind, value)?));
    }
    Some(Reply { id: signed(id)? as i32, error: signed(error)?, at: signed(at)?, rows })
}

/// "1.3.6.1.2.1.1.3.0", com ou sem o ponto da frente.
pub fn parse_oid(text: &str) -> Option<Vec<u32>> {
    let text = text.trim().trim_start_matches('.');
    let oid: Option<Oid> = text.split('.').map(|part| part.parse().ok()).collect();
    oid.filter(|oid| (3..=128).contains(&oid.len()) && oid[0] <= 2 && (oid[0] == 2 || oid[1] < 40))
}

fn write_oid(oid: &[u32]) -> String {
    oid.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

// --- A conversa ------------------------------------------------------------------------------

/// Um aparelho, e o que se guarda dele de uma leitura para a outra.
pub struct Session {
    socket: Socket,
    to: (u32, u16),
    community: String,
    /// 0 = v1; 1 = v2c, como vão na mensagem.
    version: u8,
    /// O número do último pedido.
    number: i32,
    /// Os contadores da última vez: a velocidade é a diferença.
    counters: Vec<(String, u64, u32)>,
}

impl Session {
    pub fn open(address: &str, community: &str, old: bool) -> Result<Self, Trouble> {
        let to = wire::resolve(address, PORT)?;
        let socket = Socket::new(2).ok_or(say(NO_ANSWER))?;
        let community = if community.is_empty() { "public" } else { community };
        Ok(Self { socket, to, community: community.to_string(), version: if old { 0 } else { 1 }, number: unsafe { GetTickCount() } as i32 & 0x3FFF_FFFF, counters: Vec::new() })
    }

    fn ask(&mut self, kind: u8, oids: &[&[u32]], rows: i32) -> Result<Reply, Trouble> {
        self.number = self.number.wrapping_add(1) & 0x7FFF_FFFF;
        let message = request(self.version, &self.community, self.number, kind, oids, rows);
        let to = place(self.to.0, self.to.1);
        let mut buffer = vec![0u8; 65536];
        for _ in 0..TRIES {
            unsafe { sendto(self.socket.0, message.as_ptr(), message.len() as i32, 0, to.as_ptr(), 16) };
            let start = unsafe { GetTickCount() };
            while let Some(left) = PATIENCE.checked_sub(unsafe { GetTickCount() }.wrapping_sub(start)).filter(|left| *left > 0) {
                if !self.socket.ready(left as i32) {
                    break;
                }
                let (mut from, mut room) = ([0u8; 16], 16);
                let got = unsafe { recvfrom(self.socket.0, buffer.as_mut_ptr(), buffer.len() as i32, 0, from.as_mut_ptr(), &mut room) };
                if got <= 0 {
                    // Uma porta fechada, ou um pacote maior que o espaço.
                    unsafe { Sleep(100) };
                    break;
                }
                // Só vale a resposta deste pedido, de quem se perguntou: uma atrasada, do anterior, é ignorada.
                if from[4..8] == to[4..8] && let Some(reply) = parse_reply(&buffer[..got as usize]).filter(|reply| reply.id == self.number) {
                    return Ok(reply);
                }
            }
        }
        Err(say(NO_ANSWER))
    }

    /// Os valores de alguns números; o que o aparelho não tem vem como `Absent`.
    fn get(&mut self, oids: &[&[u32]]) -> Result<Vec<Data>, Trouble> {
        let mut out = Vec::new();
        for block in oids.chunks(16) {
            let mut wanted: Vec<usize> = (0..block.len()).collect();
            let mut values = vec![Data::Absent; block.len()];
            while !wanted.is_empty() {
                let reply = self.ask(GET, &wanted.iter().map(|index| block[*index]).collect::<Vec<_>>(), 0)?;
                if reply.error != 0 {
                    // Na versão 1, um que falte derruba o pedido inteiro: sem ele, o resto vem.
                    let bad = usize::try_from(reply.at - 1).ok().filter(|bad| *bad < wanted.len());
                    match bad {
                        Some(bad) if reply.error == 2 => {
                            wanted.remove(bad);
                            continue;
                        }
                        _ => return Err(("o aparelho recusou o pedido (erro {0})", reply.error.to_string())),
                    }
                }
                for (oid, data) in reply.rows {
                    if let Some(index) = block.iter().position(|asked| *asked == oid) {
                        values[index] = data;
                    }
                }
                break;
            }
            out.extend(values);
        }
        Ok(out)
    }

    fn one(&mut self, oid: &[u32]) -> Option<Data> {
        self.get(&[oid]).ok()?.into_iter().next().filter(|data| *data != Data::Absent)
    }

    /// Uma coluna de uma tabela: o que vem depois dela no número (a linha) e o valor.
    fn column(&mut self, root: &[u32]) -> Result<Vec<(Oid, Data)>, Trouble> {
        let mut out: Vec<(Oid, Data)> = Vec::new();
        let mut last = root.to_vec();
        loop {
            let reply = self.ask(if self.version == 0 { NEXT } else { BULK }, &[&last], 24)?;
            if reply.error != 0 || reply.rows.is_empty() {
                return Ok(out);
            }
            for (oid, data) in reply.rows {
                // Fora da coluna, ou andando para trás (há agentes assim): acabou.
                if !oid.starts_with(root) || oid <= last || data == Data::Absent || out.len() >= MOST {
                    return Ok(out);
                }
                out.push((oid[root.len()..].to_vec(), data));
                last = oid;
            }
        }
    }

    /// Quanto um contador andou por segundo desde a última vez, em milésimos.
    fn rate(&mut self, key: &str, data: &Data) -> Option<i64> {
        let Data::Counter(now, bits) = data else { return None };
        let at = unsafe { GetTickCount() };
        let Some(known) = self.counters.iter_mut().find(|(known, ..)| known == key) else {
            self.counters.push((key.to_string(), *now, at));
            return None;
        };
        let (before, when) = (core::mem::replace(&mut known.1, *now), core::mem::replace(&mut known.2, at));
        let ms = at.wrapping_sub(when) as u64;
        let moved = if *bits == 32 { (*now as u32).wrapping_sub(before as u32) as u64 } else { now.checked_sub(before)? };
        // Um contador zerado (o aparelho reiniciou) não é um pico: mais que 200 GB/s não existe.
        (ms >= 500 && moved / ms < 200_000_000).then(|| (moved * 1000 / ms * 1000) as i64)
    }
}

// --- Os assuntos -------------------------------------------------------------------------------

/// O começo do lugar de cada assunto, e quem o lê. Com um sensor escolhido, só os assuntos dos
/// escolhidos são perguntados.
type Read = fn(&mut Session) -> Result<Vec<Found>, Trouble>;
const SUBJECTS: [(&str, Read); 8] = [("sys", system), ("cpu", processor), ("store", storage), ("ups", ups), ("printer", printer), ("probe", probes), ("maker", makers), ("if", interfaces)];

const SYSTEM: [u32; 7] = [1, 3, 6, 1, 2, 1, 1];
const HOST: [u32; 7] = [1, 3, 6, 1, 2, 1, 25];
const UCD: [u32; 7] = [1, 3, 6, 1, 4, 1, 2021];

fn under(root: &[u32], rest: &[u32]) -> Oid {
    [root, rest].concat()
}

/// `a` vezes `times`, sobre `whole`, sem estourar.
fn part(a: i64, times: i64, whole: i64) -> i64 {
    a.checked_mul(times).map_or_else(|| a / (whole / times).max(1), |all| all / whole.max(1))
}

/// O número vezes dez elevado a `power`.
fn scaled(value: i64, power: i32) -> i64 {
    let tens = 10i64.saturating_pow(power.unsigned_abs());
    if power < 0 { value / tens } else { value.saturating_mul(tens) }
}

/// O texto de uma linha, ou o número dela, se não tem.
fn label(names: &[(Oid, Data)], row: &[u32]) -> String {
    names.iter().find(|(known, _)| known == row).map(|(_, data)| data.text()).filter(|name| !name.is_empty()).unwrap_or_else(|| write_oid(row))
}

fn of(rows: &[(Oid, Data)], row: &[u32]) -> Option<i64> {
    rows.iter().find(|(known, _)| known == row)?.1.number()
}

fn system(s: &mut Session) -> Result<Vec<Found>, Trouble> {
    let wanted = [under(&SYSTEM, &[1, 0]), under(&SYSTEM, &[3, 0]), under(&SYSTEM, &[5, 0]), under(&SYSTEM, &[6, 0]), under(&HOST, &[1, 1, 0])];
    let values = s.get(&wanted.iter().map(Vec::as_slice).collect::<Vec<_>>())?;
    let mut out = Vec::new();
    for (place, name, data) in [("sys:name", "Nome do aparelho", &values[2]), ("sys:about", "Modelo", &values[0]), ("sys:where", "Onde está", &values[3])] {
        if !data.text().is_empty() {
            out.push(found(place, name, Kind::State, Raw::Text(data.text())));
        }
    }
    // O do computador; na falta dele, o do agente que responde.
    let ticks = [&values[4], &values[1]].into_iter().find_map(|data| if let Data::Ticks(ticks) = data { Some(*ticks) } else { None });
    out.extend(ticks.map(|ticks| found("sys:uptime", "Ligado há", Kind::Span, Raw::Number(ticks as i64 / 6))));
    Ok(out)
}

fn processor(s: &mut Session) -> Result<Vec<Found>, Trouble> {
    let loads: Vec<i64> = s.column(&under(&HOST, &[3, 3, 1, 2]))?.iter().filter_map(|(_, data)| data.number()).collect();
    let load = if loads.is_empty() { s.one(&under(&UCD, &[11, 11, 0])).and_then(|idle| idle.number()).map(|idle| 100_000 - idle) } else { Some(loads.iter().sum::<i64>() / loads.len() as i64) };
    Ok(load.filter(|load| (0..=100_000).contains(load)).map(|load| found("cpu", "Uso do processador", Kind::Percent, Raw::Number(load))).into_iter().collect())
}

fn storage(s: &mut Session) -> Result<Vec<Found>, Trouble> {
    let column = |n: u32| under(&HOST, &[2, 3, 1, n]);
    let kinds = s.column(&column(2))?;
    if kinds.is_empty() {
        return Ok(Vec::new());
    }
    let (names, units, sizes, used) = (s.column(&column(3))?, s.column(&column(4))?, s.column(&column(5))?, s.column(&column(6))?);
    let mut out = Vec::new();
    for (row, kind) in &kinds {
        // Memória, memória virtual e discos: o resto (caches) não é espaço que acabe.
        let Data::Oid(kind) = kind else { continue };
        if !matches!(kind.last(), Some(2..=4)) {
            continue;
        }
        let (Some(size), Some(used)) = (of(&sizes, row).filter(|size| *size > 0), of(&used, row)) else { continue };
        let (name, unit) = (label(&names, row), of(&units, row).unwrap_or(1000));
        // Tudo em milésimos: a conta inteira cabe em 64 bits até 9 milhões de TB.
        let bytes = |blocks: i64| crate::text::size((blocks / 1000).max(0) as u64 * (unit / 1000).max(1) as u64);
        out.push(found(format!("store:{name}"), ["Uso de {0}", &name].join("|"), Kind::Percent, Raw::Number(part(used, 100_000, size))).noted("{0} de {1}", [bytes(used), bytes(size)]));
    }
    Ok(out)
}

const UPS: [u32; 8] = [1, 3, 6, 1, 2, 1, 33, 1];

fn ups(s: &mut Session) -> Result<Vec<Found>, Trouble> {
    // Da tabela pública dos nobreaks: o número, o nome, o tipo e por quanto se multiplica.
    const SCALARS: [(&str, [u32; 3], &'static str, Kind, i64, i64); 5] = [
        ("ups:charge", [2, 4, 0], "Carga da bateria", Kind::Percent, 1, 1),
        ("ups:left", [2, 3, 0], "Autonomia", Kind::Span, 1, 1),
        ("ups:volts", [2, 5, 0], "Tensão da bateria", Kind::Voltage, 1, 10),
        ("ups:heat", [2, 7, 0], "Temperatura da bateria", Kind::Temperature, 1, 1),
        ("ups:away", [2, 2, 0], "Tempo na bateria", Kind::Span, 1, 60),
    ];
    const LINES: [(&str, [u32; 4], &'static str, Kind, i64, i64); 5] = [
        ("ups:in", [3, 3, 1, 3], "Tensão de entrada", Kind::Voltage, 1, 1),
        ("ups:out", [4, 4, 1, 2], "Tensão de saída", Kind::Voltage, 1, 1),
        ("ups:amps", [4, 4, 1, 3], "Corrente de saída", Kind::Current, 1, 10),
        ("ups:watts", [4, 4, 1, 4], "Consumo na saída", Kind::Power, 1, 1),
        ("ups:load", [4, 4, 1, 5], "Carga na saída", Kind::Percent, 1, 1),
    ];
    const SOURCES: [&str; 7] = ["Outra", "Nenhuma", "Tomada", "Desvio", "Bateria", "Elevando a tensão", "Reduzindo a tensão"];
    let status = s.one(&under(&UPS, &[2, 1, 0]));
    let mut out = Vec::new();
    if status.is_none() {
        // Sem a tabela comum, a do fabricante mais conhecido, que é a mesma há décadas.
        const APC: [u32; 13] = [1, 3, 6, 1, 4, 1, 318, 1, 1, 1, 2, 2, 0];
        let oid = |n: u32| under(&APC[..12], &[n, 0]);
        let Some(charge) = s.one(&oid(1)).and_then(|data| data.number()).filter(|charge| (0..=100_000).contains(charge)) else { return Ok(out) };
        out.push(found("ups:charge", "Carga da bateria", Kind::Percent, Raw::Number(charge)));
        // 255 é como ele diz que não tem o termômetro.
        out.extend(s.one(&oid(2)).and_then(|data| data.number()).filter(|heat| (1000..150_000).contains(heat)).map(|heat| found("ups:heat", "Temperatura da bateria", Kind::Temperature, Raw::Number(heat))));
        if let Some(Data::Ticks(ticks)) = s.one(&oid(3)) {
            out.push(found("ups:left", "Autonomia", Kind::Span, Raw::Number(ticks as i64 / 6)));
        }
        return Ok(out);
    }
    if let Some(source) = s.one(&under(&UPS, &[4, 1, 0])).and_then(|data| data.number()).and_then(|source| SOURCES.get((source / 1000 - 1) as usize)) {
        out.push(found("ups:source", "Alimentado por", Kind::State, Raw::Text(source.to_string())));
    }
    let oids: Vec<Oid> = SCALARS.iter().map(|(_, rest, ..)| under(&UPS, rest)).collect();
    for ((place, _, name, kind, times, over), data) in SCALARS.iter().zip(s.get(&oids.iter().map(Vec::as_slice).collect::<Vec<_>>())?) {
        out.extend(data.number().map(|value| found(*place, *name, *kind, Raw::Number(value * times / over))));
    }
    for (place, column, name, kind, times, over) in LINES {
        let rows = s.column(&under(&UPS, &column))?;
        for (row, data) in &rows {
            let Some(value) = data.number() else { continue };
            let which = write_oid(row);
            // Um nobreak trifásico tem uma linha por fase.
            let (place, name) = if rows.len() > 1 { (format!("{place}:{which}"), ["{0}, fase {1}", name, &which.to_string()].join("|")) } else { (place.to_string(), name.to_string()) };
            out.push(found(place, name, kind, Raw::Number(value * times / over)));
        }
    }
    Ok(out)
}

const PRINTER: [u32; 7] = [1, 3, 6, 1, 2, 1, 43];

fn printer(s: &mut Session) -> Result<Vec<Found>, Trouble> {
    let mut out: Vec<Found> = s.column(&under(&PRINTER, &[10, 2, 1, 4]))?.iter().take(1).filter_map(|(_, data)| data.number()).map(|pages| found("printer:pages", "Páginas impressas", Kind::Count, Raw::Number(pages)).noted("desde que foi fabricada", Default::default())).collect();
    let supply = |n: u32| under(&PRINTER, &[11, 1, 1, n]);
    let levels = s.column(&supply(9))?;
    if levels.is_empty() {
        return Ok(out);
    }
    let (names, full) = (s.column(&supply(6))?, s.column(&supply(8))?);
    for (row, level) in &levels {
        // Negativos: a impressora não sabe (−2) ou só diz que ainda há (−3).
        let (Some(level), Some(full)) = (level.number().filter(|level| *level >= 0), of(&full, row).filter(|full| *full > 0)) else { continue };
        let name = label(&names, row);
        out.push(found(format!("printer:{name}"), name, Kind::Life, Raw::Number(part(level, 100_000, full).min(100_000))).noted("quanto resta, pela impressora", Default::default()));
    }
    Ok(out)
}

/// O tipo de medida e por quanto se multiplica, na tabela pública dos sensores: tipo, potência de
/// mil (9 = unidades) e casas depois da vírgula. A escala sai como potência de dez.
fn probe_scale(kind: i64, power: i64, places: i64) -> Option<(Kind, i32)> {
    let kind = match kind {
        3 | 4 => Kind::Voltage,
        5 => Kind::Current,
        6 => Kind::Power,
        8 => Kind::Temperature,
        9 => Kind::Humidity,
        10 => Kind::Fan,
        12 => Kind::Switch,
        _ => return None,
    };
    ((1..=17).contains(&power) && (-8..=9).contains(&places)).then(|| (kind, 3 * (power as i32 - 9) - places as i32))
}

fn probes(s: &mut Session) -> Result<Vec<Found>, Trouble> {
    const ENTITY: [u32; 7] = [1, 3, 6, 1, 2, 1, 99];
    const PHYSICAL: [u32; 11] = [1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1];
    const BOARD: [u32; 3] = [13, 16, 0];
    let mut out: Vec<Found> = Vec::new();
    let mut add = |name: String, kind: Kind, value: i64| {
        // Dois com o mesmo nome (acontece) são dois sensores.
        let count = out.iter().filter(|known| known.name == name || known.name.starts_with(&format!("{name} ("))).count();
        let name = if count > 0 { format!("{name} ({})", count + 1) } else { name };
        let raw = if kind == Kind::Switch { Raw::Switch(value == 1000) } else { Raw::Number(value) };
        out.push(found(format!("probe:{name}"), name, kind, raw));
    };
    let column = |n: u32| under(&ENTITY, &[1, 1, 1, n]);
    let kinds = s.column(&column(1))?;
    if !kinds.is_empty() {
        let (powers, places, values, states) = (s.column(&column(2))?, s.column(&column(3))?, s.column(&column(4))?, s.column(&column(5))?);
        let (names, about) = (s.column(&under(&PHYSICAL, &[7]))?, s.column(&under(&PHYSICAL, &[2]))?);
        for (row, kind) in &kinds {
            let read = |rows: &[(Oid, Data)]| of(rows, row).map(|value| value / 1000);
            let (Some(kind), Some(power), Some(value)) = (kind.number(), read(&powers), of(&values, row)) else { continue };
            // Só os que o próprio aparelho diz que estão lendo.
            if read(&states).is_some_and(|state| state != 1) {
                continue;
            }
            let Some((kind, scale)) = probe_scale(kind / 1000, power, read(&places).unwrap_or(0)) else { continue };
            let name = Some(label(&names, row)).filter(|name| *name != write_oid(row)).unwrap_or_else(|| label(&about, row));
            add(name, kind, if kind == Kind::Switch { value } else { scaled(value, scale) });
        }
    }
    for (table, kind, scale) in [(2, Kind::Temperature, -3), (3, Kind::Fan, 0), (4, Kind::Voltage, -3)] {
        let root = |n: u32| under(&UCD, &[BOARD[0], BOARD[1], table, 1, n]);
        let values = s.column(&root(3))?;
        if values.is_empty() {
            continue;
        }
        let names = s.column(&root(2))?;
        for (row, value) in &values {
            if let Some(value) = value.number() {
                add(label(&names, row), kind, scaled(value, scale));
            }
        }
    }
    Ok(out)
}

fn makers(s: &mut Session) -> Result<Vec<Found>, Trouble> {
    let mut out = Vec::new();
    // NAS da Synology e roteadores da MikroTik: o que os fabricantes documentam.
    const SYNOLOGY: [u32; 7] = [1, 3, 6, 1, 4, 1, 6574];
    const MIKROTIK: [u32; 10] = [1, 3, 6, 1, 4, 1, 14988, 1, 1, 3];
    let heat = |data: Option<Data>, scale: i32| data.and_then(|data| data.number()).map(|value| scaled(value, scale)).filter(|celsius| (-40_000..150_000).contains(celsius) && *celsius != 0);
    if let Some(celsius) = heat(s.one(&under(&SYNOLOGY, &[1, 2, 0])), 0) {
        out.push(found("maker:system", "Temperatura do sistema", Kind::Temperature, Raw::Number(celsius)));
        let names = s.column(&under(&SYNOLOGY, &[2, 1, 1, 2]))?;
        for (row, data) in s.column(&under(&SYNOLOGY, &[2, 1, 1, 6]))? {
            if let Some(celsius) = heat(Some(data), 0) {
                let name = label(&names, &row);
                out.push(found(format!("maker:{name}"), format!("Temperatura: {{0}}|{name}"), Kind::Temperature, Raw::Number(celsius)));
            }
        }
    }
    let mut mikrotik = |rest: u32, place: &str, name: &'static str| out.extend(heat(s.one(&under(&MIKROTIK, &[rest, 0])), -1).map(|celsius| found(place, name, Kind::Temperature, Raw::Number(celsius))));
    mikrotik(10, "maker:board", "Temperatura da placa");
    mikrotik(11, "maker:cpu", "Temperatura do processador");
    Ok(out)
}

fn interfaces(s: &mut Session) -> Result<Vec<Found>, Trouble> {
    const TABLE: [u32; 10] = [1, 3, 6, 1, 2, 1, 2, 2, 1, 0];
    const WIDE: [u32; 11] = [1, 3, 6, 1, 2, 1, 31, 1, 1, 1, 0];
    let old = |n: u32| under(&TABLE[..9], &[n]);
    let wide = |n: u32| under(&WIDE[..10], &[n]);
    let states = s.column(&old(8))?;
    if states.is_empty() {
        return Ok(Vec::new());
    }
    let mut names = s.column(&wide(1))?;
    if names.is_empty() {
        names = s.column(&old(2))?;
    }
    // Os contadores largos não dão a volta; um aparelho antigo só tem os de 32 bits.
    let both = |s: &mut Session, long: Oid, short: Oid| s.column(&long).and_then(|rows| if rows.is_empty() { s.column(&short) } else { Ok(rows) });
    let (received, sent) = (both(s, wide(6), old(10))?, both(s, wide(10), old(16))?);
    let mut out = Vec::new();
    for (row, state) in &states {
        let name = label(&names, row);
        let up = state.number() == Some(1000);
        out.push(found(format!("if:{name}:state"), ["{0}, ligada", &name].join("|"), Kind::Switch, Raw::Switch(up)));
        for (rows, way, text) in [(&received, "in", "{0}, recebendo"), (&sent, "out", "{0}, enviando")] {
            let place = format!("if:{name}:{way}");
            let Some((_, data)) = rows.iter().find(|(known, _)| known == row) else { continue };
            if let Some(rate) = s.rate(&place, data) {
                out.push(found(place, format!("{text}|{name}"), Kind::Traffic, Raw::Number(rate)));
            } else if !up {
                out.push(found(place, format!("{text}|{name}"), Kind::Traffic, Raw::Number(0)));
            }
        }
    }
    Ok(out)
}

/// O que é preciso para os escolhidos (`places`); sem nenhum, tudo o que o aparelho informa.
pub fn read(s: &mut Session, places: &[&str]) -> Result<Vec<Found>, Trouble> {
    let subject = |place: &str| place.split(':').next().unwrap_or("").to_string();
    let mut out = Vec::new();
    if places.is_empty() {
        // O primeiro diz se há alguém respondendo.
        system(s)?;
        interfaces(s)?;
        unsafe { Sleep(1100) };
    }
    for (name, read) in SUBJECTS {
        if places.is_empty() || places.iter().any(|place| subject(place) == name) {
            out.extend(read(s)?);
        }
    }
    let own: Vec<(&&str, Oid)> = places.iter().filter_map(|place| Some((place, parse_oid(place)?))).collect();
    for ((place, _), data) in own.iter().zip(s.get(&own.iter().map(|(_, oid)| oid.as_slice()).collect::<Vec<_>>())?) {
        if data != Data::Absent {
            out.push(found(**place, place.to_string(), Kind::Plain, data.raw()));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(id: i32, rows: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let list: Vec<u8> = rows.iter().flat_map(|(oid, value)| tagged(SEQUENCE, &[oid_bytes(&parse_oid(oid).unwrap()), value.clone()].concat())).collect();
        let body = [integer(id), integer(0), integer(0), tagged(SEQUENCE, &list)].concat();
        tagged(SEQUENCE, &[integer(1), tagged(4, b"public"), tagged(RESPONSE, &body)].concat())
    }

    #[test]
    fn mensagens() {
        // O pedido mais comum que há, byte a byte.
        let known = [0x30, 0x26, 0x02, 0x01, 0x01, 0x04, 0x06, b'p', b'u', b'b', b'l', b'i', b'c', 0xA0, 0x19, 0x02, 0x01, 0x05, 0x02, 0x01, 0x00, 0x02, 0x01, 0x00, 0x30, 0x0E, 0x30, 0x0C, 0x06, 0x08, 0x2B, 6, 1, 2, 1, 1, 3, 0, 0x05, 0x00];
        assert_eq!(request(1, "public", 5, GET, &[&[1, 3, 6, 1, 2, 1, 1, 3, 0]], 0), known);
        for value in [0, 1, 127, 128, 255, 256, -1, -128, -129, 65536, i32::MAX, i32::MIN] {
            let bytes = integer(value);
            assert_eq!(signed(take(&bytes).unwrap().1), Some(value as i64), "{value}");
        }
        for oid in ["1.3.6.1.4.1.14988.1.1.3.10.0", "2.100.3.4294967295", "1.3.128.16384"] {
            let bytes = oid_bytes(&parse_oid(oid).unwrap());
            assert_eq!(write_oid(&read_oid(take(&bytes).unwrap().1).unwrap()), oid);
        }
        assert_eq!((parse_oid("x"), parse_oid("1.3"), parse_oid(".1.3.6.1").is_some(), parse_oid("1.50.1")), (None, None, true, None));
        let reply = parse_reply(&answer(77, &[("1.3.6.1.1", integer(-5)), ("1.3.6.1.2", tagged(0x46, &[0, 255, 255, 255, 255, 255, 255, 255, 255])), ("1.3.6.1.3", tagged(0x44, &[0x9F, 0x78, 4, 0x41, 0xC8, 0, 0])), ("1.3.6.1.4", vec![0x80, 0]), ("1.3.6.1.5", tagged(4, b"21.5"))])).unwrap();
        assert_eq!((reply.id, reply.error), (77, 0));
        assert_eq!(reply.rows.iter().map(|(_, data)| data.clone()).collect::<Vec<_>>(), [Data::Number(-5000), Data::Counter(u64::MAX, 64), Data::Number(25_000), Data::Absent, Data::Text(b"21.5".to_vec())]);
        assert_eq!(reply.rows[4].1.number(), Some(21_500));
    }

    #[test]
    fn resposta_cortada_ou_errada_nao_trava() {
        let good = answer(1, &[("1.3.6.1.1", integer(5)), ("1.3.6.1.2", tagged(4, &[b'x'; 300]))]);
        for length in 0..good.len() {
            let _ = parse_reply(&good[..length]);
        }
        for at in 0..good.len() {
            for change in [0u8, 0x7F, 0x80, 0x84, 0xFF] {
                let mut bad = good.clone();
                bad[at] = change;
                let _ = parse_reply(&bad);
            }
        }
        assert!(parse_reply(&[]).is_none() && read_oid(&[]).is_none() && signed(&[]).is_none());
    }

    /// Um aparelho de mentira na própria máquina: responde pela lista, em ordem.
    fn device(rows: Vec<(&'static str, Vec<u8>)>) -> String {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap().to_string();
        let mut rows: Vec<(Oid, Vec<u8>)> = rows.into_iter().map(|(oid, value)| (parse_oid(oid).unwrap(), value)).collect();
        rows.sort();
        std::thread::spawn(move || {
            let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(20)));
            let mut buffer = [0u8; 4096];
            while let Ok((length, from)) = socket.recv_from(&mut buffer) {
                let (_, body, _) = take(&buffer[..length]).unwrap();
                let (_, _, rest) = take(body).unwrap();
                let (_, _, rest) = take(rest).unwrap();
                let (kind, body, _) = take(rest).unwrap();
                let (_, id, rest) = take(body).unwrap();
                let (_, _, rest) = take(rest).unwrap();
                let (_, _, rest) = take(rest).unwrap();
                let (_, mut list, _) = take(rest).unwrap();
                let mut out: Vec<u8> = Vec::new();
                while !list.is_empty() {
                    let (_, pair, rest) = take(list).unwrap();
                    list = rest;
                    let asked = read_oid(take(pair).unwrap().1).unwrap();
                    let mut push = |oid: &[u32], value: &[u8]| out.extend(tagged(SEQUENCE, &[oid_bytes(oid), value.to_vec()].concat()));
                    if kind == GET {
                        push(&asked, rows.iter().find(|(oid, _)| *oid == asked).map_or(&[0x81, 0][..], |(_, value)| value));
                    } else {
                        let next: Vec<_> = rows.iter().filter(|(oid, _)| *oid > asked).take(5).collect();
                        next.iter().for_each(|(oid, value)| push(oid, value));
                        if next.is_empty() {
                            push(&asked, &[0x82, 0]);
                        }
                    }
                }
                let body = [tagged(2, id), integer(0), integer(0), tagged(SEQUENCE, &out)].concat();
                let _ = socket.send_to(&tagged(SEQUENCE, &[integer(1), tagged(4, b"public"), tagged(RESPONSE, &body)].concat()), from);
            }
        });
        address
    }

    #[test]
    fn nobreak_e_impressora() {
        let text = |text: &str| tagged(4, text.as_bytes());
        let gauge = |value: u8| tagged(0x42, &[value]);
        let address = device(vec![
            ("1.3.6.1.2.1.1.1.0", text("Aparelho de teste")),
            ("1.3.6.1.2.1.1.3.0", tagged(0x43, &[0, 0x5B, 0x8D, 0x80])),
            ("1.3.6.1.2.1.1.5.0", text("sala")),
            ("1.3.6.1.2.1.33.1.2.1.0", integer(2)),
            ("1.3.6.1.2.1.33.1.2.3.0", integer(42)),
            ("1.3.6.1.2.1.33.1.2.4.0", integer(97)),
            ("1.3.6.1.2.1.33.1.2.5.0", integer(272)),
            ("1.3.6.1.2.1.33.1.3.3.1.3.1", integer(220)),
            ("1.3.6.1.2.1.33.1.4.1.0", integer(5)),
            ("1.3.6.1.2.1.33.1.4.4.1.5.1", integer(31)),
            ("1.3.6.1.2.1.43.10.2.1.4.1.1", tagged(0x41, &[0x30, 0x39])),
            ("1.3.6.1.2.1.43.11.1.1.6.1.1", text("Toner preto\0")),
            ("1.3.6.1.2.1.43.11.1.1.6.1.2", text("Fusor")),
            ("1.3.6.1.2.1.43.11.1.1.8.1.1", integer(8000)),
            ("1.3.6.1.2.1.43.11.1.1.8.1.2", integer(100)),
            ("1.3.6.1.2.1.43.11.1.1.9.1.1", integer(2000)),
            ("1.3.6.1.2.1.43.11.1.1.9.1.2", integer(-3)),
            ("1.3.6.1.2.1.99.1.1.1.1.7", integer(8)),
            ("1.3.6.1.2.1.99.1.1.1.2.7", integer(9)),
            ("1.3.6.1.2.1.99.1.1.1.3.7", integer(1)),
            ("1.3.6.1.2.1.99.1.1.1.4.7", integer(315)),
            ("1.3.6.1.2.1.99.1.1.1.5.7", integer(1)),
            ("1.3.6.1.2.1.47.1.1.1.1.7.7", text("Entrada de ar")),
            ("1.3.6.1.2.1.25.3.3.1.2.1", integer(10)),
            ("1.3.6.1.2.1.25.3.3.1.2.2", integer(30)),
            ("1.3.6.1.4.1.9.9.1.0", gauge(7)),
        ]);
        let _library = wire::Library::start().unwrap();
        let mut session = Session::open(&address, "", false).unwrap();
        let list = read(&mut session, &[]).unwrap();
        let of = |place: &str| list.iter().find(|found| found.place == place).map(|found| (found.name.as_str(), found.raw.clone()));
        assert_eq!(of("sys:uptime"), Some(("Ligado há", Raw::Number(1_000_000))));
        assert_eq!(of("sys:name"), Some(("Nome do aparelho", Raw::Text("sala".into()))));
        assert_eq!(of("ups:charge"), Some(("Carga da bateria", Raw::Number(97_000))));
        assert_eq!(of("ups:source"), Some(("Alimentado por", Raw::Text("Bateria".into()))));
        assert_eq!(of("ups:in"), Some(("Tensão de entrada", Raw::Number(220_000))));
        assert_eq!(of("ups:volts"), Some(("Tensão da bateria", Raw::Number(27_200))));
        assert_eq!(of("printer:Toner preto"), Some(("Toner preto", Raw::Number(25_000))));
        assert_eq!((of("printer:Fusor"), of("printer:pages").is_some()), (None, true), "um nível que a impressora não sabe não vira número");
        assert_eq!(of("probe:Entrada de ar"), Some(("Entrada de ar", Raw::Number(31_500))));
        assert_eq!(of("cpu"), Some(("Uso do processador", Raw::Number(20_000))));
        // Só o que foi escolhido, com um número próprio e um que ele não tem.
        let list = read(&mut session, &["ups:left", "1.3.6.1.4.1.9.9.1.0", "1.3.6.1.4.1.9.9.2.0"]).unwrap();
        assert!(list.iter().all(|found| found.place.starts_with("ups:") || found.place == "1.3.6.1.4.1.9.9.1.0") && list.last().unwrap().raw == Raw::Number(7000));
    }

    #[test]
    fn velocidade_das_portas() {
        let _library = wire::Library::start().unwrap();
        let mut session = Session::open("127.0.0.1:9", "", true).unwrap();
        assert_eq!(session.rate("a", &Data::Counter(u32::MAX as u64 - 10, 32)), None, "a primeira só guarda");
        session.counters[0].2 = session.counters[0].2.wrapping_sub(2000);
        let rate = session.rate("a", &Data::Counter(1989, 32)).unwrap();
        assert!((980_000..=1_000_000).contains(&rate), "o contador deu a volta: {rate}");
        session.counters.push(("b".into(), 5000, unsafe { GetTickCount() }.wrapping_sub(2000)));
        assert_eq!(session.rate("b", &Data::Counter(10, 64)), None, "um contador zerado não é um pico");
    }

    #[test]
    fn contas_inteiras() {
        assert_eq!((probe_scale(8, 9, 0), probe_scale(4, 8, 0)), (Some((Kind::Temperature, 0)), Some((Kind::Voltage, -3))));
        assert_eq!((probe_scale(2, 9, 0), probe_scale(8, 0, 0), probe_scale(8, 9, 99)), (None, None, None));
        assert_eq!((scaled(31_500, -1), scaled(5, 3), scaled(5, 60)), (3150, 5000, i64::MAX));
        assert_eq!((part(50, 100_000, 200), part(i64::MAX / 2, 100_000, i64::MAX)), (25_000, 50_000));
        assert_eq!([21.5f32, -0.25, 1e6, 0.0004, 0.0, f32::NAN].map(|value| floating(value.to_bits())), [21_500, -250, 1_000_000_000, 0, 0, 0]);
    }
}
