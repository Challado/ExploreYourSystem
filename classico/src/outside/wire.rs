//! A conversa pela rede: achar o endereço, ligar-se a ele e buscar uma página. Sem cifra: a que
//! os servidores de hoje aceitam não existe nestes Windows.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::{NO_ANSWER, NOT_FOUND, REFUSED, Source, Trouble, say};
use crate::network::router::{Socket, place};
use crate::win::wsock::*;

/// Mais do que isto não é uma leitura de sensor.
const MOST: usize = 512 << 10;
const PATIENCE: i32 = 12_000;

pub const CIPHERED: &str = "só responde com cifra (https), que este Windows não tem";
pub const NO_CIPHER: &str = "só responde com cifra (mqtts), que este Windows não tem";
pub const BAD_ADDRESS: &str = "o endereço não está certo: ele começa com http://";
const NO_CONNECTION: &str = "não foi possível conectar";

/// Enquanto existir, a biblioteca de rede está pronta nesta linha de execução.
pub struct Library;

impl Library {
    pub fn start() -> Result<Self, Trouble> {
        let mut about = [0u8; 512];
        if unsafe { WSAStartup(0x0101, about.as_mut_ptr()) } == 0 { Ok(Self) } else { Err(say(NO_CONNECTION)) }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { WSACleanup() };
    }
}

/// "casa.local:8080" separado; sem porta, a de costume.
pub fn split_port(address: &str, usual: u16) -> Option<(String, u16)> {
    let (host, port) = match address.trim().split_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (address.trim(), usual),
    };
    (!host.is_empty() && !host.contains(|c: char| c.is_whitespace() || c.is_control() || c == '/')).then(|| (host.to_string(), port))
}

/// "10.0.0.2" como o Windows o guarda.
fn numeric(host: &str) -> Option<u32> {
    let parts: Option<Vec<u8>> = host.split('.').map(|part| part.parse().ok()).collect();
    Some(u32::from_le_bytes(parts?.try_into().ok()?))
}

pub fn resolve(address: &str, usual: u16) -> Result<(u32, u16), Trouble> {
    let (host, port) = split_port(address, usual).ok_or(say(NOT_FOUND))?;
    if let Some(ip) = numeric(&host) {
        return Ok((ip, port));
    }
    let name: Vec<u8> = host.bytes().chain([0]).collect();
    // `hostent`: o quarto campo é a lista de endereços.
    let ip = unsafe {
        let entry = gethostbyname(name.as_ptr());
        let list = if entry.is_null() { core::ptr::null() } else { *entry.add(3) as *const *const u32 };
        if list.is_null() || (*list).is_null() { None } else { Some((*list).read_unaligned()) }
    };
    ip.map(|ip| (ip, port)).ok_or(say(NOT_FOUND))
}

/// Uma ligação TCP.
pub struct Stream(Socket);

impl Stream {
    pub fn open(ip: u32, port: u16) -> Result<Self, Trouble> {
        let socket = Socket::new(1).ok_or(say(NO_CONNECTION))?;
        if unsafe { connect(socket.0, place(ip, port).as_ptr(), 16) } != 0 {
            return Err(say(NO_CONNECTION));
        }
        Ok(Self(socket))
    }

    pub fn send(&self, mut data: &[u8]) -> Result<(), Trouble> {
        while !data.is_empty() {
            let sent = unsafe { send(self.0.0, data.as_ptr(), data.len() as i32, 0) };
            if sent <= 0 {
                return Err(say(super::CLOSED));
            }
            data = &data[(sent as usize).min(data.len())..];
        }
        Ok(())
    }

    /// O que chegar em `ms`: nada, se não chegou; erro, se o outro lado fechou.
    pub fn receive(&self, ms: i32) -> Result<Option<Vec<u8>>, Trouble> {
        if !self.0.ready(ms) {
            return Ok(None);
        }
        let mut buffer = vec![0u8; 8192];
        let got = unsafe { recv(self.0.0, buffer.as_mut_ptr(), buffer.len() as i32, 0) };
        if got <= 0 {
            return Err(say(super::CLOSED));
        }
        buffer.truncate(got as usize);
        Ok(Some(buffer))
    }
}

/// Separa o endereço: o servidor, a porta e o caminho.
fn split(url: &str) -> Result<(String, u16, String), Trouble> {
    let url = url.trim();
    let rest = match url.split_once("://") {
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("https") => return Err(say(CIPHERED)),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
        Some(_) => return Err(say(BAD_ADDRESS)),
        None => url,
    };
    let (server, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let path = path.split('#').next().unwrap_or("");
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    // Com espaço ou quebra de linha não é endereço (e poderia virar outro pedido).
    let good = !url.contains(|c: char| c.is_whitespace() || c.is_control());
    split_port(server, 80).filter(|_| good).map(|(host, port)| (host, port, path)).ok_or(say(BAD_ADDRESS))
}

/// O texto de uma página, com a senha ou a chave de acesso da fonte, se há.
pub fn fetch(url: &str, source: Option<&Source>) -> Result<String, Trouble> {
    let (user, secret) = source.map_or(("", ""), |source| (source.user.as_str(), source.secret.as_str()));
    let clean = |text: &str| text.replace(['\r', '\n'], "");
    let mut url = url.to_string();
    for _ in 0..4 {
        let (host, port, path) = split(&url)?;
        let (ip, _) = resolve(&host, port)?;
        let name = if port == 80 { host.clone() } else { format!("{host}:{port}") };
        let mut request = format!("GET {path} HTTP/1.0\r\nHost: {name}\r\nUser-Agent: Mozilla/4.0 (compatible)\r\nConnection: close\r\n");
        if !user.is_empty() {
            request += &format!("Authorization: Basic {}\r\n", base64(format!("{user}:{secret}").as_bytes()));
        } else if !secret.is_empty() {
            request += &format!("Authorization: Bearer {}\r\n", clean(secret));
        }
        let stream = Stream::open(ip, port)?;
        stream.send(format!("{request}\r\n").as_bytes())?;
        let mut reply = Vec::new();
        // O fim é a conexão fechada ou, se ele disse, o tamanho.
        while !whole(&reply) {
            match stream.receive(PATIENCE) {
                Ok(Some(part)) => reply.extend(part),
                Ok(None) if reply.is_empty() => return Err(say(NO_ANSWER)),
                _ => break,
            }
            if reply.len() > MOST {
                return Err(say("a resposta é grande demais para ser de um sensor"));
            }
        }
        let answer = parse(&reply)?;
        match answer.status {
            200..=299 => return Ok(String::from_utf8_lossy(&answer.body).trim_start_matches('\u{FEFF}').to_string()),
            // Com uma senha junto, nunca seguir para outro endereço: ela iria com o pedido.
            301 | 302 | 303 | 307 | 308 if user.is_empty() && secret.is_empty() && !answer.location.is_empty() => {
                url = if answer.location.starts_with('/') { format!("http://{name}{}", answer.location) } else { answer.location };
            }
            401 | 403 => return Err(say(REFUSED)),
            404 => return Err(say("o servidor respondeu, mas esta página não existe")),
            429 => return Err(say("o servidor pediu para esperar: perguntas demais")),
            status => return Err(("o servidor respondeu com o erro {0}", status.to_string())),
        }
    }
    Err(say(NO_ANSWER))
}

struct Answer {
    status: u32,
    location: String,
    body: Vec<u8>,
}

/// Onde acaba o cabeçalho.
fn head(reply: &[u8]) -> Option<usize> {
    reply.windows(4).position(|end| end == b"\r\n\r\n")
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).filter_map(|line| line.split_once(':')).find(|(known, _)| known.trim().eq_ignore_ascii_case(name)).map(|(_, value)| value.trim().to_string())
}

/// Já chegou tudo o que o servidor disse que mandaria?
fn whole(reply: &[u8]) -> bool {
    let Some(at) = head(reply) else { return false };
    let length = header(&String::from_utf8_lossy(&reply[..at]), "Content-Length").and_then(|length| length.parse::<usize>().ok());
    length.is_some_and(|length| reply.len() >= at + 4 + length)
}

fn parse(reply: &[u8]) -> Result<Answer, Trouble> {
    let strange = || say("quem respondeu não é um servidor web");
    let at = head(reply).ok_or_else(strange)?;
    let text = String::from_utf8_lossy(&reply[..at]);
    let status = text.lines().next().filter(|line| line.starts_with("HTTP/")).and_then(|line| line.split(' ').nth(1)).and_then(|code| code.parse().ok()).ok_or_else(strange)?;
    let body = &reply[at + 4..];
    let pieces = header(&text, "Transfer-Encoding").is_some_and(|kind| kind.eq_ignore_ascii_case("chunked"));
    Ok(Answer { status, location: header(&text, "Location").unwrap_or_default(), body: if pieces { join(body) } else { body.to_vec() } })
}

/// Uma resposta em pedaços: antes de cada um, o tamanho em hexadecimal.
fn join(mut body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(end) = body.windows(2).position(|end| end == b"\r\n") {
        let size = core::str::from_utf8(&body[..end]).ok().and_then(|line| usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()).unwrap_or(0);
        let from = end + 2;
        if size == 0 || body.len() - from < size {
            out.extend(if size == 0 { &[] } else { &body[from..] });
            break;
        }
        out.extend(&body[from..from + size]);
        body = body.get(from + size + 2..).unwrap_or_default();
    }
    out
}

fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for block in data.chunks(3) {
        let bits = (block[0] as u32) << 16 | (block.get(1).copied().unwrap_or(0) as u32) << 8 | block.get(2).copied().unwrap_or(0) as u32;
        (0..4).for_each(|i| out.push(if i <= block.len() { LETTERS[(bits >> (18 - 6 * i) & 63) as usize] as char } else { '=' }));
    }
    out
}

/// O que vai num endereço, no lugar de um texto qualquer.
pub fn escape(text: &str) -> String {
    text.bytes().map(|byte| if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enderecos() {
        assert_eq!(split("http://192.168.0.9/dados"), Ok(("192.168.0.9".into(), 80, "/dados".into())));
        assert_eq!(split("casa.local:8123?x=1#parte"), Ok(("casa.local".into(), 8123, "/?x=1".into())));
        assert_eq!(split("HTTPS://x/"), Err(say(CIPHERED)));
        for bad in ["ftp://x/", "http://", "http://a b/", "http://a/\r\nX: y", "http://a:99999/", ""] {
            assert_eq!(split(bad), Err(say(BAD_ADDRESS)), "{bad}");
        }
        assert_eq!((numeric("10.0.0.2"), numeric("10.0.0"), numeric("a.b.c.d")), (Some(0x0200_000A), None, None));
        assert_eq!((escape("São Paulo"), base64(b"a:b"), base64(b"abcd")), ("S%C3%A3o%20Paulo".into(), "YTpi".into(), "YWJjZA==".into()));
    }

    #[test]
    fn respostas() {
        let body = |reply: &[u8]| parse(reply).ok().map(|answer| (answer.status, String::from_utf8(answer.body).unwrap()));
        assert_eq!(body(b"HTTP/1.1 200 OK\r\nX: 1\r\n\r\n21.5"), Some((200, "21.5".into())));
        assert_eq!(body(b"HTTP/1.1 200 OK\r\ntransfer-encoding: Chunked\r\n\r\n3\r\nabc\r\n2;x\r\nde\r\n0\r\n\r\n"), Some((200, "abcde".into())));
        assert_eq!(parse(b"HTTP/1.0 302 Found\r\nLocation: /b\r\n\r\n").map(|answer| answer.location).ok(), Some("/b".into()));
        assert!(body(b"SSH-2.0\r\n\r\n").is_none() && body(b"").is_none());
        assert!(whole(b"HTTP/1.0 200\r\nContent-Length: 2\r\n\r\nab") && !whole(b"HTTP/1.0 200\r\nContent-Length: 3\r\n\r\nab") && !whole(b"HTTP/1.0 200\r\n\r\nab"));
    }

    /// Um servidor de mentira, por uma conexão: confere o pedido e responde.
    #[test]
    fn busca_de_verdade() {
        use std::io::{Read, Write};
        let _library = Library::start().unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        let answers = ["200 OK\r\nContent-Length: 14\r\n\r\n{\"temp\": 21.5}", "401 Unauthorized\r\n\r\n", "302 Found\r\nLocation: https://x/\r\n\r\n"];
        let seen = std::thread::spawn(move || {
            answers.map(|answer| {
                let (mut client, _) = server.accept().unwrap();
                let (mut request, mut buffer) = (Vec::new(), [0u8; 2048]);
                while head(&request).is_none() {
                    let length = client.read(&mut buffer).unwrap();
                    assert!(length > 0);
                    request.extend_from_slice(&buffer[..length]);
                }
                client.write_all(format!("HTTP/1.1 {answer}").as_bytes()).unwrap();
                String::from_utf8(request).unwrap()
            })
        });
        let url = format!("http://{address}/estado?sala=1");
        let source = |user: &str, secret: &str| Source { user: user.into(), secret: secret.into(), ..Source::new(super::super::Protocol::Web) };
        assert_eq!(fetch(&url, Some(&source("", "chave"))).as_deref(), Ok("{\"temp\": 21.5}"));
        assert_eq!(fetch(&url, Some(&source("a", "b"))), Err(say(REFUSED)));
        assert_eq!(fetch(&url, None), Err(say(CIPHERED)));
        let seen = seen.join().unwrap();
        assert!(seen[0].starts_with("GET /estado?sala=1 HTTP/1.0") && seen[0].contains("Authorization: Bearer chave\r\n"), "{}", seen[0]);
        assert!(seen[1].contains("Authorization: Basic YTpi\r\n") && !seen[2].contains("Authorization"));
    }
}
