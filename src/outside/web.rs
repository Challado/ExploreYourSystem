//! Endereços web: buscar uma página pequena (só leitura, nada é enviado além do endereço e da
//! chave, se houver) e achar dentro do JSON dela o dado que a pessoa escolheu.

use std::ffi::c_void;

use windows::Win32::Networking::WinHttp::*;
use windows::core::PCWSTR;

use super::{Found, Raw, Source, found, parse_raw};
use crate::json;
use crate::ui::wide;

/// Mais do que isto não é uma leitura de sensor.
const MOST: usize = 2 << 20;
/// De quantos dados de uma resposta se faz a lista, e até que profundidade.
const LEAVES: usize = 600;
const DEPTH: usize = 12;
/// Como o programa se apresenta: sem dizer nada do computador nem de quem o usa.
const AGENT: &str = "Mozilla/5.0 (compatible)";

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> Result<Self, String> {
        if handle.is_null() { Err(trouble(&windows::core::Error::from_thread())) } else { Ok(Self(handle)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// O erro do Windows, no que ele quer dizer para quem lê.
fn trouble(error: &windows::core::Error) -> String {
    match error.code().0 as u32 & 0xFFFF {
        12002 => super::NO_ANSWER.to_string(),
        12007 => super::NOT_FOUND.to_string(),
        12029 | 12030 => "não foi possível conectar".to_string(),
        12005 | 12006 => BAD_ADDRESS.to_string(),
        12175 | 12157 | 12037 | 12038 | 12044 | 12045 | 12055 | 12169 | 12170 | 12171 | 12179 => super::BAD_CERTIFICATE.to_string(),
        _ => error.message().trim().to_string(),
    }
}

pub const BAD_ADDRESS: &str = "o endereço não está certo: ele começa com http:// ou https://";

/// Separa o endereço: se é cifrado, o servidor, a porta e o caminho.
fn split(url: &str) -> Option<(bool, String, u16, String)> {
    let url = url.trim();
    let (secure, rest) = match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (true, rest),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (false, rest),
        Some(_) => return None,
        None => (false, url),
    };
    let at = rest.find(['/', '?']).unwrap_or(rest.len());
    let (server, path) = rest.split_at(at);
    let path = path.split('#').next().unwrap_or("");
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    let (host, port) = super::split_port(server, if secure { 443 } else { 80 })?;
    // Com espaço ou quebra de linha não é endereço (e poderia virar outro pedido).
    (!host.is_empty() && !url.chars().any(|c| c.is_whitespace() || c.is_control())).then_some((secure, host, port, path))
}

/// O texto de uma página. `user` e `secret`: a senha do endereço ou, sem usuário, a chave de acesso.
pub fn fetch(url: &str, user: &str, secret: &str, any_certificate: bool) -> Result<String, String> {
    let (secure, host, port, path) = split(url).ok_or(BAD_ADDRESS)?;
    unsafe {
        let agent = wide(AGENT);
        let open = |access| WinHttpOpen(PCWSTR(agent.as_ptr()), access, PCWSTR::null(), PCWSTR::null(), 0);
        // O proxy automático só existe do Windows 8.1 em diante; antes, o que está configurado.
        let session = Handle::new(open(WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY)).or_else(|_| Handle::new(open(WINHTTP_ACCESS_TYPE_DEFAULT_PROXY)))?;
        let _ = WinHttpSetTimeouts(session.0, 8000, 8000, 8000, 12000);
        let option = |handle: &Handle, id: u32, value: u32| WinHttpSetOption(Some(handle.0 as *const c_void), id, Some(&value.to_ne_bytes()));
        // O Windows 7 e o 8 já sabem o TLS 1.2, mas não o oferecem sozinhos.
        let modern = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_1 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        let _ = option(&session, WINHTTP_OPTION_SECURE_PROTOCOLS, modern | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3).or_else(|_| option(&session, WINHTTP_OPTION_SECURE_PROTOCOLS, modern));
        let connection = Handle::new(WinHttpConnect(session.0, PCWSTR(wide(&host).as_ptr()), port, 0))?;
        let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let request = Handle::new(WinHttpOpenRequest(connection.0, windows::core::w!("GET"), PCWSTR(wide(&path).as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags))?;
        if any_certificate {
            let _ = option(&request, WINHTTP_OPTION_SECURITY_FLAGS, SECURITY_FLAG_IGNORE_UNKNOWN_CA | SECURITY_FLAG_IGNORE_CERT_CN_INVALID | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE);
        }
        // Com uma senha junto, nunca seguir para outro endereço: ela iria com o pedido.
        if !secret.is_empty() || !user.is_empty() {
            let _ = option(&request, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER);
        }
        // Nem as credenciais do Windows, que ele oferece a servidores da rede local.
        let _ = option(&request, WINHTTP_OPTION_AUTOLOGON_POLICY, WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH);
        let clean = |text: &str| text.replace(['\r', '\n'], "");
        let mut headers = ["Accept:", "application/json", "\r\n"].concat();
        if !user.is_empty() {
            headers.push_str(&format!("Authorization: Basic {}\r\n", base64(format!("{user}:{secret}").as_bytes())));
        } else if !secret.is_empty() {
            headers.push_str(&format!("Authorization: Bearer {}\r\n", clean(secret)));
        }
        let headers: Vec<u16> = headers.encode_utf16().collect();
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0).map_err(|error| trouble(&error))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|error| trouble(&error))?;
        let (mut status, mut size) = (0u32, 4u32);
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut c_void), &mut size, std::ptr::null_mut()).map_err(|error| trouble(&error))?;
        match status {
            200..=299 => {}
            401 | 403 => return Err(super::REFUSED.to_string()),
            404 => return Err("o servidor respondeu, mas esta página não existe".to_string()),
            429 => return Err("o servidor pediu para esperar: perguntas demais".to_string()),
            _ => return Err(format!("o servidor respondeu com o erro {status}")),
        }
        let mut body = Vec::new();
        let mut buffer = vec![0u8; 16384];
        loop {
            let mut length = 0;
            WinHttpReadData(request.0, buffer.as_mut_ptr() as *mut c_void, buffer.len() as u32, &mut length).map_err(|error| trouble(&error))?;
            if length == 0 {
                break;
            }
            body.extend_from_slice(&buffer[..length as usize]);
            if body.len() > MOST {
                return Err("a resposta é grande demais para ser de um sensor".to_string());
            }
        }
        Ok(String::from_utf8_lossy(&body).trim_start_matches('\u{FEFF}').to_string())
    }
}

fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    data.chunks(3)
        .flat_map(|block| {
            let bits = (block[0] as u32) << 16 | (block.get(1).copied().unwrap_or(0) as u32) << 8 | block.get(2).copied().unwrap_or(0) as u32;
            std::array::from_fn::<char, 4, _>(|i| if i <= block.len() { LETTERS[(bits >> (18 - 6 * i) & 63) as usize] as char } else { '=' })
        })
        .collect()
}

/// O que vai num endereço, no lugar de um texto qualquer.
pub fn escape(text: &str) -> String {
    text.bytes().map(|byte| if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect()
}

// --- Achar um dado dentro do JSON ------------------------------------------------------------

/// Um passo do caminho: um nome ou a posição numa lista. "sala.sensores[2].temp"; um ponto ou um
/// colchete que é do próprio nome leva uma barra antes.
#[derive(PartialEq, Debug)]
enum Step {
    Name(String),
    Index(usize),
}

fn parse_path(path: &str) -> Option<Vec<Step>> {
    let mut steps = Vec::new();
    let mut name = String::new();
    let mut pending = false;
    let mut chars = path.trim().chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                name.push(chars.next()?);
                pending = true;
            }
            '.' | '[' => {
                if pending {
                    steps.push(Step::Name(std::mem::take(&mut name)));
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
    let name: String = name.chars().flat_map(|c| matches!(c, '.' | '[' | '\\').then_some('\\').into_iter().chain([c])).collect();
    if path.is_empty() { name } else { format!("{path}.{name}") }
}

/// O dado no fim do caminho; sem caminho, o próprio texto.
pub fn inside(text: &str, path: &str) -> Option<Raw> {
    let mut at = text.trim();
    for step in parse_path(path)? {
        at = match step {
            Step::Name(name) => json::members(at).into_iter().find(|(known, _)| *known == name)?.1,
            // Num objeto com nomes de número, "[2]" também serve.
            Step::Index(index) => json::items(at).get(index).copied()?,
        };
    }
    leaf(at)
}

/// Um valor simples: nem lista, nem objeto, nem nada.
fn leaf(text: &str) -> Option<Raw> {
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
    let text = text.trim();
    let mut out = Vec::new();
    walk(text, "", 0, &mut out);
    out
}

/// O nome de um dado achado, tirado do caminho: "sala.temp" vira "sala temp".
pub fn name_of(path: &str) -> String {
    let name = path.replace('\\', "").replace(['.', '[', '_'], " ").replace(']', "");
    super::clean(&name)
}

pub fn read(source: &Source, wanted: &[&str]) -> Result<Vec<Found>, String> {
    let text = fetch(&source.address, &source.user, &source.secret, source.mode == super::ANY_CERTIFICATE)?;
    if wanted.is_empty() {
        let list = leaves(&text);
        return Ok(list.into_iter().map(|(path, raw)| {
            let name = name_of(&path);
            let kind = super::guess(&path, &raw);
            let name = if name.is_empty() { "Valor".to_string() } else { name };
            Found { inside: path, ..found("", name, kind, raw, "") }
        }).collect());
    }
    Ok(wanted.iter().filter_map(|path| Some(Found { inside: path.to_string(), ..found("", *path, Kind::Plain, inside(&text, path)?, "") })).collect())
}

use crate::sensors::Kind;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enderecos() {
        assert_eq!(split("http://192.168.0.9/dados"), Some((false, "192.168.0.9".into(), 80, "/dados".into())));
        assert_eq!(split("HTTPS://casa.local:8123?x=1#parte"), Some((true, "casa.local".into(), 8123, "/?x=1".into())));
        assert_eq!(split("sensor.local/json"), Some((false, "sensor.local".into(), 80, "/json".into())));
        assert_eq!(split("http://[fe80::1]:81/a"), Some((false, "[fe80::1]".into(), 81, "/a".into())));
        for bad in ["ftp://x/", "http://", "http://a b/", "http://a/\r\nX: y", "http://a:99999/"] {
            assert_eq!(split(bad), None, "{bad}");
        }
        assert_eq!((escape("São Paulo"), base64(b"a:b"), base64(b"abcd")), ("S%C3%A3o%20Paulo".into(), "YTpi".into(), "YWJjZA==".into()));
    }

    #[test]
    fn caminhos_no_json() {
        let text = r#"{"sala":{"temp":21.5,"a.b":"-3,5","on":true,"nada":null},"lista":[{"v":1},{"v":"2.5 °C"}],"nome":"Casa"}"#;
        assert_eq!(inside(text, "sala.temp"), Some(Raw::Number(21.5)));
        assert_eq!(inside(text, "lista[1].v"), Some(Raw::Number(2.5)));
        assert_eq!(inside(text, "sala.a\\.b"), Some(Raw::Number(-3.5)));
        assert_eq!((inside(text, "sala"), inside(text, "sala.nada"), inside(text, "x.y"), inside(text, "lista[9]"), inside(text, "lista[x]")), (None, None, None, None, None));
        assert_eq!(inside(" 42.0\n", ""), Some(Raw::Number(42.0)));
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

    /// Um servidor de mentira, por uma conexão: confere o pedido e responde.
    #[test]
    fn busca_de_verdade() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        let answers = ["200 OK\r\nContent-Length: 14\r\n\r\n{\"temp\": 21.5}", "401 Unauthorized\r\nContent-Length: 0\r\n\r\n", "404 Not Found\r\nContent-Length: 0\r\n\r\n"];
        let seen = std::thread::spawn(move || {
            answers.map(|answer| {
                let (mut client, _) = server.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 2048];
                while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                    let length = client.read(&mut buffer).unwrap();
                    assert!(length > 0);
                    request.extend_from_slice(&buffer[..length]);
                }
                client.write_all(format!("HTTP/1.1 {}", answer.replacen("\r\n", "\r\nConnection: close\r\n", 1)).as_bytes()).unwrap();
                String::from_utf8(request).unwrap()
            })
        });
        let url = format!("http://{address}/estado?sala=1");
        assert_eq!(fetch(&url, "", "chave", false).as_deref(), Ok("{\"temp\": 21.5}"));
        assert_eq!(fetch(&url, "a", "b", false), Err(super::super::REFUSED.to_string()));
        assert!(fetch(&url, "", "", false).is_err());
        let seen = seen.join().unwrap();
        assert!(seen[0].starts_with("GET /estado?sala=1 HTTP/1.1") && seen[0].contains("Authorization: Bearer chave\r\n"), "{}", seen[0]);
        assert!(seen[1].contains("Authorization: Basic YTpi\r\n") && !seen[2].contains("Authorization"));
    }
}
