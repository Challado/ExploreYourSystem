//! MQTT 3.1.1: escutar, num servidor da casa ou de fora, os tópicos que a pessoa escolheu. O
//! programa só assina e recebe: não há aqui como publicar.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use super::{Found, NO_ANSWER, Raw, Source, found, web};

const PORT: u16 = 1883;
const SECURE_PORT: u16 = 8883;
const ALIVE: u16 = 60;
/// O que se espera por uma mensagem antes de ver se é hora de fazer outra coisa.
const TURN: Duration = Duration::from_millis(500);
const PATIENCE: Duration = Duration::from_secs(8);
/// Uma mensagem de sensor é pequena: as maiores passam sem ser guardadas.
const MOST: usize = 1 << 20;

trait Wire: Read + Write + Send {}
impl<T: Read + Write + Send> Wire for T {}

pub struct Client {
    wire: Box<dyn Wire>,
    pending: Vec<u8>,
    /// Quando se mandou algo pela última vez, e quando chegou.
    sent: Instant,
    heard: Instant,
}

/// Uma mensagem que chegou num tópico.
pub struct Message {
    pub topic: String,
    pub payload: Vec<u8>,
}

fn text(value: &str) -> Vec<u8> {
    let bytes = &value.as_bytes()[..value.len().min(65535)];
    [&(bytes.len() as u16).to_be_bytes()[..], bytes].concat()
}

fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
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

/// O primeiro pacote inteiro de `data`: o tipo, onde começa o conteúdo e onde acaba. `None`:
/// falta um pedaço; erro: não é MQTT.
fn frame(data: &[u8]) -> Result<Option<(u8, usize, usize)>, ()> {
    let mut length = 0usize;
    for i in 1..5 {
        let Some(byte) = data.get(i) else { return Ok(None) };
        length |= ((byte & 0x7F) as usize) << (7 * (i - 1));
        if byte & 0x80 == 0 {
            if length > MOST {
                return Err(());
            }
            return Ok((data.len() > i + length).then_some((data[0], i + 1, i + 1 + length)));
        }
    }
    Err(())
}

fn parse_publish(kind: u8, body: &[u8]) -> Option<Message> {
    let length = u16::from_be_bytes([*body.first()?, *body.get(1)?]) as usize;
    let topic = String::from_utf8_lossy(body.get(2..2 + length)?).into_owned();
    // Com garantia de entrega vem um número; assinamos sem ela, mas não custa.
    let at = 2 + length + if kind >> 1 & 3 > 0 { 2 } else { 0 };
    Some(Message { topic, payload: body.get(at..)?.to_vec() })
}

/// Um tópico que serve: inteiro, sem os curingas.
pub fn plain_topic(topic: &str) -> bool {
    !topic.is_empty() && topic.len() < 60000 && !topic.contains(['+', '#', '\0'])
}

impl Client {
    pub fn open(source: &Source) -> Result<Self, String> {
        let address = source.address.trim();
        let (scheme, address) = address.split_once("://").unwrap_or(("", address));
        let secure = source.mode != 0 || scheme.eq_ignore_ascii_case("mqtts") || scheme.eq_ignore_ascii_case("ssl");
        let address = address.trim_end_matches('/');
        let port = if secure { SECURE_PORT } else { PORT };
        let to = super::resolve(address, port)?;
        let stream = TcpStream::connect_timeout(&to, PATIENCE).map_err(|error| super::explain(&error))?;
        let _ = stream.set_nodelay(true);
        let _ = (stream.set_read_timeout(Some(PATIENCE)), stream.set_write_timeout(Some(PATIENCE)));
        let quick = stream.try_clone().map_err(|error| super::explain(&error))?;
        let wire: Box<dyn Wire> = if secure {
            let (host, _) = super::split_port(address, port).ok_or(super::NOT_FOUND)?;
            Box::new(super::tls::Secure::connect(stream, host.trim_matches(['[', ']']), source.mode == super::ANY_CERTIFICATE).map_err(|error| super::explain(&error))?)
        } else {
            Box::new(stream)
        };
        let mut client = Self { wire, pending: Vec::new(), sent: Instant::now(), heard: Instant::now() };
        client.greet(&source.user, &source.secret)?;
        let _ = quick.set_read_timeout(Some(TURN));
        Ok(client)
    }

    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.sent = Instant::now();
        self.wire.write_all(data).and_then(|()| self.wire.flush()).map_err(|error| super::explain(&error))
    }

    fn greet(&mut self, user: &str, secret: &str) -> Result<(), String> {
        // O nome de cada sessão é sorteado: nada do computador, e dois monitores não se derrubam.
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_nanos() as u64) ^ (std::process::id() as u64) << 40;
        let mut body = [text("MQTT"), vec![4, 2], ALIVE.to_be_bytes().to_vec(), text(&format!("monitor-{:012x}", seed & 0xFFFF_FFFF_FFFF))].concat();
        if !user.is_empty() {
            body[7] |= 0x80;
            body.extend(text(user));
            if !secret.is_empty() {
                body[7] |= 0x40;
                body.extend(text(secret));
            }
        }
        self.send(&packet(0x10, &body))?;
        let (kind, answer) = self.wait(|kind| kind >> 4 == 2)?;
        match answer.get(1) {
            Some(0) if kind >> 4 == 2 => Ok(()),
            Some(4 | 5) => Err(super::REFUSED.to_string()),
            _ => Err("o servidor não aceitou a conexão".to_string()),
        }
    }

    /// Assina os tópicos. O servidor pode recusar alguns: volta quais.
    pub fn subscribe(&mut self, topics: &[&str]) -> Result<Vec<String>, String> {
        let mut refused = Vec::new();
        for (number, block) in topics.chunks(32).enumerate() {
            let id = (number as u16 + 1).to_be_bytes();
            let body = [id.to_vec(), block.iter().flat_map(|topic| [text(topic), vec![0]].concat()).collect()].concat();
            self.send(&packet(0x82, &body))?;
            // O que já chegou dos tópicos antes da resposta não se perde: fica em `pending`.
            let (_, answer) = self.wait(|kind| kind >> 4 == 9)?;
            refused.extend(answer.iter().skip(2).zip(block).filter(|(code, _)| **code >= 0x80).map(|(_, topic)| topic.to_string()));
        }
        Ok(refused)
    }

    /// Espera um tipo de pacote, deixando os outros na fila.
    fn wait(&mut self, serves: impl Fn(u8) -> bool) -> Result<(u8, Vec<u8>), String> {
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            let mut at = 0;
            while let Some((kind, from, to)) = frame(&self.pending[at..]).map_err(|()| STRANGE)? {
                if serves(kind) {
                    let body = self.pending[at + from..at + to].to_vec();
                    self.pending.drain(at..at + to);
                    return Ok((kind, body));
                }
                at += to;
            }
            self.receive()?;
        }
        Err(NO_ANSWER.to_string())
    }

    /// O que houver na rede, para `pending`. Sem nada por `TURN`, volta vazio.
    fn receive(&mut self) -> Result<(), String> {
        let mut buffer = [0u8; 16384];
        match self.wire.read(&mut buffer) {
            Ok(0) => Err(CLOSED.to_string()),
            Ok(length) => {
                self.heard = Instant::now();
                self.pending.extend_from_slice(&buffer[..length]);
                Ok(())
            }
            Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => Ok(()),
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => Err(CLOSED.to_string()),
            Err(error) => Err(super::explain(&error)),
        }
    }

    /// Uma volta: mantém a conexão viva e devolve o que chegou.
    pub fn turn(&mut self) -> Result<Vec<Message>, String> {
        if self.sent.elapsed() > Duration::from_secs(ALIVE as u64 / 2) {
            self.send(&[0xC0, 0])?;
        }
        if self.heard.elapsed() > Duration::from_secs(ALIVE as u64 * 3 / 2) {
            return Err(NO_ANSWER.to_string());
        }
        if frame(&self.pending) == Ok(None) {
            self.receive()?;
        }
        let (mut out, mut at) = (Vec::new(), 0);
        while let Some((kind, from, to)) = frame(&self.pending[at..]).map_err(|()| STRANGE)? {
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
        let _ = self.wire.write_all(&[0xE0, 0]);
    }
}

const CLOSED: &str = "o servidor fechou a conexão";
const STRANGE: &str = "quem respondeu não fala MQTT";

/// O dado de uma mensagem: ela toda, ou o que está no fim do caminho.
pub fn value(payload: &[u8], inside: &str) -> Option<Raw> {
    let text = String::from_utf8_lossy(payload);
    web::inside(&text, inside)
}

/// Escuta tudo por uns segundos e lista o que passou: é o "Procurar" da caixa.
pub fn listen(source: &Source, seconds: u64) -> Result<Vec<Found>, String> {
    let mut client = Client::open(source)?;
    if !client.subscribe(&["#"])?.is_empty() {
        return Err("o servidor não deixa ver a lista de tópicos: acrescente o seu à mão".to_string());
    }
    let start = Instant::now();
    let mut out: Vec<Found> = Vec::new();
    while start.elapsed() < Duration::from_secs(seconds) && out.len() < 2000 {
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
                out.push(Found { inside: path, ..found(&message.topic, super::clean(&name), kind, raw, "") });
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
        assert_eq!((frame(&[0x30, 0xFF, 0xFF, 0xFF, 0xFF, 1]), frame(&[0x30, 0xFF, 0xFF, 0xFF, 0x7F])), (Err(()), Err(())));
        let message = parse_publish(0x32, &[0, 3, b'a', b'/', b'b', 0, 9, b'2', b'1']).unwrap();
        assert_eq!((message.topic.as_str(), message.payload.as_slice()), ("a/b", &b"21"[..]));
        assert!(parse_publish(0x30, &[0, 9, b'a']).is_none() && parse_publish(0x30, &[]).is_none());
        assert!(plain_topic("casa/sala") && !plain_topic("casa/+/temp") && !plain_topic("#") && !plain_topic(""));
        assert_eq!(value(b"{\"t\": 21.5}", "t"), Some(Raw::Number(21.5)));
    }

    /// Um servidor de mentira: aceita, confere quem entra e publica duas mensagens, a segunda em
    /// dois pedaços.
    #[test]
    fn escuta_de_verdade() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap().to_string();
        let served = std::thread::spawn(move || {
            let (mut client, _) = server.accept().unwrap();
            let mut data = Vec::new();
            let next = |client: &mut TcpStream, data: &mut Vec<u8>| loop {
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
            std::thread::sleep(Duration::from_millis(700));
            client.write_all(&second[5..]).unwrap();
            (hello, wish)
        });
        let source = Source { address, user: "eu".into(), secret: "senha".into(), ..Source::new(super::super::Protocol::Mqtt) };
        let mut client = Client::open(&source).unwrap();
        assert_eq!(client.subscribe(&["sala/temp", "proibido"]).unwrap(), ["proibido"]);
        let mut seen = Vec::new();
        let mut end = None;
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
