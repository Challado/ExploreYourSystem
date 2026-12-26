//! MQTT 3.1.1: escutar, num servidor da casa, os tópicos que a pessoa escolheu. O programa só
//! assina e recebe: não há aqui como publicar.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::wire::{self, Stream};
use super::{Found, NO_ANSWER, Raw, REFUSED, Source, Trouble, clean, found, say, web};
use crate::win::GetTickCount;

const PORT: u16 = 1883;
/// Em segundos: sem nada a dizer por este tempo, um lado pode dar o outro por morto.
const ALIVE: u16 = 60;
/// Quanto se espera a cada volta por algo que chegue.
const TURN: i32 = 500;
const PATIENCE: u32 = 8_000;
/// Uma mensagem maior que isto não é de sensor (e pode ser outro programa respondendo).
const MOST: usize = 1 << 20;
const STRANGE: &str = "quem respondeu não fala MQTT";

pub struct Client {
    stream: Stream,
    /// O que chegou e ainda não fez uma mensagem inteira.
    pending: Vec<u8>,
    sent: u32,
    heard: u32,
}

pub struct Message {
    pub topic: String,
    pub payload: Vec<u8>,
}

fn ago(since: u32) -> u32 {
    unsafe { GetTickCount() }.wrapping_sub(since)
}

fn text(value: &str) -> Vec<u8> {
    let bytes = &value.as_bytes()[..value.len().min(65535)];
    [&(bytes.len() as u16).to_be_bytes()[..], bytes].concat()
}

fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::from([kind]);
    let mut length = body.len();
    loop {
        out.push((length % 128) as u8 | if length >= 128 { 0x80 } else { 0 });
        length /= 128;
        if length == 0 {
            break;
        }
    }
    out.extend(body);
    out
}

/// A primeira mensagem de `data`: o tipo, onde começa e onde acaba o conteúdo; nada, se ainda não
/// chegou inteira.
fn frame(data: &[u8]) -> Result<Option<(u8, usize, usize)>, Trouble> {
    let mut length = 0usize;
    for i in 1..5 {
        let Some(byte) = data.get(i) else { return Ok(None) };
        length |= ((byte & 0x7F) as usize) << (7 * (i - 1));
        if byte & 0x80 == 0 {
            if length > MOST {
                return Err(say(STRANGE));
            }
            return Ok((data.len() > i + length).then_some((data[0], i + 1, i + 1 + length)));
        }
    }
    Err(say(STRANGE))
}

fn parse_publish(kind: u8, body: &[u8]) -> Option<Message> {
    let length = u16::from_be_bytes([*body.first()?, *body.get(1)?]) as usize;
    let topic = String::from_utf8_lossy(body.get(2..2 + length)?).into_owned();
    // Com garantia de entrega vem um número; assinamos sem ela, mas não custa.
    let at = 2 + length + if kind >> 1 & 3 > 0 { 2 } else { 0 };
    Some(Message { topic, payload: body.get(at..)?.to_vec() })
}

/// Um tópico de verdade, e não um padrão com curingas.
pub fn plain_topic(topic: &str) -> bool {
    !topic.is_empty() && topic.len() < 60000 && !topic.contains(['+', '#', '\0'])
}

impl Client {
    pub fn open(source: &Source) -> Result<Self, Trouble> {
        let address = source.address.trim();
        let (scheme, address) = address.split_once("://").unwrap_or(("", address));
        if scheme.eq_ignore_ascii_case("mqtts") || scheme.eq_ignore_ascii_case("ssl") {
            return Err(say(wire::NO_CIPHER));
        }
        let (ip, port) = wire::resolve(address.trim_end_matches('/'), PORT)?;
        let now = unsafe { GetTickCount() };
        let mut client = Self { stream: Stream::open(ip, port)?, pending: Vec::new(), sent: now, heard: now };
        client.greet(&source.user, &source.secret)?;
        Ok(client)
    }

    fn send(&mut self, data: &[u8]) -> Result<(), Trouble> {
        self.sent = unsafe { GetTickCount() };
        self.stream.send(data)
    }

    fn greet(&mut self, user: &str, secret: &str) -> Result<(), Trouble> {
        // O nome de cada sessão é sorteado: nada do computador, e dois monitores não se derrubam.
        let mut body = [text("MQTT"), Vec::from([4, 2]), ALIVE.to_be_bytes().to_vec(), text(&format!("monitor-{}", super::draw_id()))].concat();
        if !user.is_empty() {
            body[7] |= 0x80;
            body.extend(text(user));
            if !secret.is_empty() {
                body[7] |= 0x40;
                body.extend(text(secret));
            }
        }
        self.send(&packet(0x10, &body))?;
        match self.wait(2)?.get(1) {
            Some(0) => Ok(()),
            Some(4 | 5) => Err(say(REFUSED)),
            _ => Err(say("o servidor não aceitou a conexão")),
        }
    }

    /// Assina os tópicos; devolve os que o servidor recusou.
    pub fn subscribe(&mut self, topics: &[&str]) -> Result<Vec<String>, Trouble> {
        let mut refused = Vec::new();
        for (number, block) in topics.chunks(32).enumerate() {
            let mut body = (number as u16 + 1).to_be_bytes().to_vec();
            block.iter().for_each(|topic| body.extend([text(topic), Vec::from([0])].concat()));
            self.send(&packet(0x82, &body))?;
            // O que já chegou dos tópicos antes da resposta não se perde: fica em `pending`.
            let answer = self.wait(9)?;
            refused.extend(answer.iter().skip(2).zip(block).filter(|(code, _)| **code >= 0x80).map(|(_, topic)| topic.to_string()));
        }
        Ok(refused)
    }

    /// Espera a mensagem do tipo `wanted`, sem mexer nas outras.
    fn wait(&mut self, wanted: u8) -> Result<Vec<u8>, Trouble> {
        let start = unsafe { GetTickCount() };
        while ago(start) < PATIENCE {
            let mut at = 0;
            while let Some((kind, from, to)) = frame(&self.pending[at..])? {
                if kind >> 4 == wanted {
                    let body = self.pending[at + from..at + to].to_vec();
                    self.pending.drain(at..at + to);
                    return Ok(body);
                }
                at += to;
            }
            self.receive()?;
        }
        Err(say(NO_ANSWER))
    }

    fn receive(&mut self) -> Result<(), Trouble> {
        if let Some(data) = self.stream.receive(TURN)? {
            self.heard = unsafe { GetTickCount() };
            self.pending.extend(data);
        }
        Ok(())
    }

    /// Uma volta: o que chegou dos tópicos, e a prova de vida quando é hora.
    pub fn turn(&mut self) -> Result<Vec<Message>, Trouble> {
        if ago(self.sent) > ALIVE as u32 * 500 {
            self.send(&[0xC0, 0])?;
        }
        if ago(self.heard) > ALIVE as u32 * 1500 {
            return Err(say(NO_ANSWER));
        }
        if frame(&self.pending)?.is_none() {
            self.receive()?;
        }
        let (mut out, mut at) = (Vec::new(), 0);
        while let Some((kind, from, to)) = frame(&self.pending[at..])? {
            if kind >> 4 == 3 {
                out.extend(parse_publish(kind, &self.pending[at + from..at + to]));
            }
            at += to;
        }
        self.pending.drain(..at);
        Ok(out)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.stream.send(&[0xE0, 0]);
    }
}

pub fn value(payload: &[u8], inside: &str) -> Option<Raw> {
    web::inside(&String::from_utf8_lossy(payload), inside)
}

/// Escuta tudo por alguns segundos, para a pessoa escolher.
pub fn listen(source: &Source, seconds: u32) -> Result<Vec<Found>, Trouble> {
    let mut client = Client::open(source)?;
    if !client.subscribe(&["#"])?.is_empty() {
        return Err(say("o servidor não deixa ver a lista de tópicos: acrescente o seu à mão"));
    }
    let start = unsafe { GetTickCount() };
    let mut out: Vec<Found> = Vec::new();
    while ago(start) < seconds * 1000 && out.len() < 1000 {
        for message in client.turn()? {
            if !plain_topic(&message.topic) {
                continue;
            }
            out.retain(|known| known.place != message.topic);
            let last = message.topic.rsplit('/').next().unwrap_or("").to_string();
            for (path, raw) in web::leaves(&String::from_utf8_lossy(&message.payload)) {
                let name = web::name_of(&path);
                let name = if name.is_empty() { message.topic.replace('/', " ") } else { format!("{last} {name}") };
                let kind = super::guess(if path.is_empty() { &message.topic } else { &path }, &raw);
                out.push(Found { inside: path, ..found(message.topic.as_str(), clean(&name), kind, raw) });
            }
        }
    }
    out.sort_by(|a, b| (&a.place, &a.inside).cmp(&(&b.place, &b.inside)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacotes() {
        assert_eq!(packet(0x30, &[0; 200])[..3], [0x30, 0xC8, 0x01]);
        assert_eq!(frame(&packet(0x30, &[7; 200])), Ok(Some((0x30, 3, 203))));
        assert_eq!((frame(&[]), frame(&[0x30]), frame(&[0x30, 5, 1]), frame(&[0x30, 0x80])), (Ok(None), Ok(None), Ok(None), Ok(None)));
        assert!(frame(&[0x30, 0xFF, 0xFF, 0xFF, 0xFF, 1]).is_err() && frame(&[0x30, 0xFF, 0xFF, 0xFF, 0x7F]).is_err());
        let message = parse_publish(0x32, &[0, 3, b'a', b'/', b'b', 0, 9, b'2', b'1']).unwrap();
        assert_eq!((message.topic.as_str(), message.payload.as_slice()), ("a/b", &b"21"[..]));
        assert!(parse_publish(0x30, &[0, 9, b'a']).is_none() && parse_publish(0x30, &[]).is_none());
        assert!(plain_topic("casa/sala") && !plain_topic("casa/+/temp") && !plain_topic("#") && !plain_topic(""));
        assert_eq!(value(b"{\"t\": 21.5}", "t"), Some(Raw::Number(21_500)));
    }

    /// Um servidor de mentira: cumprimenta, aceita um tópico, recusa outro e manda duas mensagens,
    /// uma delas partida em dois pedaços.
    #[test]
    fn escuta_de_verdade() {
        use std::io::{Read, Write};
        let _library = wire::Library::start().unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap().to_string();
        let served = std::thread::spawn(move || {
            let (mut client, _) = server.accept().unwrap();
            let mut data = Vec::new();
            let next = |client: &mut std::net::TcpStream, data: &mut Vec<u8>| loop {
                if let Some((kind, from, to)) = frame(data).unwrap() {
                    let body = data[from..to].to_vec();
                    data.drain(..to);
                    return (kind, body);
                }
                let mut buffer = [0u8; 1024];
                let length = client.read(&mut buffer).unwrap();
                assert!(length > 0);
                data.extend_from_slice(&buffer[..length]);
            };
            let hello = next(&mut client, &mut data);
            client.write_all(&[0x20, 2, 0, 0]).unwrap();
            let wish = next(&mut client, &mut data);
            // Um tópico retido chega antes mesmo da resposta da assinatura.
            client.write_all(&packet(0x31, &[text("sala/temp"), b"21.5".to_vec()].concat())).unwrap();
            client.write_all(&[0x90, 4, 0, 1, 0, 0x80]).unwrap();
            let second = packet(0x30, &[text("sala/json"), b"{\"h\":55}".to_vec()].concat());
            client.write_all(&second[..5]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(700));
            client.write_all(&second[5..]).unwrap();
            (hello, wish)
        });
        let source = Source { address, user: "eu".into(), secret: "senha".into(), ..Source::new(super::super::Protocol::Mqtt) };
        let mut client = Client::open(&source).unwrap();
        assert_eq!(client.subscribe(&["sala/temp", "proibido"]).unwrap(), ["proibido"]);
        let (mut seen, mut end) = (Vec::new(), None);
        for _ in 0..20 {
            match client.turn() {
                Ok(list) => seen.extend(list.into_iter().map(|message| (message.topic, String::from_utf8(message.payload).unwrap()))),
                Err(error) => {
                    end = Some(error);
                    break;
                }
            }
        }
        assert_eq!(seen, [("sala/temp".to_string(), "21.5".to_string()), ("sala/json".to_string(), "{\"h\":55}".to_string())]);
        assert!(end.is_some(), "a conexão fechada tem de ser notada");
        let (hello, wish) = served.join().unwrap();
        assert_eq!((hello.0, hello.1[7], wish.0), (0x10, 0xC2, 0x82));
        assert!(hello.1.ends_with(&[text("eu"), text("senha")].concat()));
    }
}
