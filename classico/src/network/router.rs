//! O que o próprio roteador conta de si: o endereço público, o tempo ligado, as
//! portas abertas. Só se lê, e a resposta que não vem dele, ou que não tem o
//! formato esperado, é ignorada. Roda fora da linha de execução da janela: por isso não
//! traduz nada (o idioma é dela), só entrega o que achou.

use super::address::{number, range};
use super::*;
use crate::sys::{dotted, u32_at};
use crate::win::wsock::*;

/// O que se achou, ainda sem idioma nem unidade.
#[derive(Debug, PartialEq)]
pub enum Value {
    /// O que o roteador escreveu, que não se traduz.
    Own(String),
    Say(&'static str),
    Seconds(u64),
    Bits(u64),
    Bytes(u64),
}
use Value::*;

#[derive(Debug, PartialEq)]
pub struct Found {
    name: &'static str,
    /// O que vai nos lugares do nome.
    places: Vec<String>,
    value: Value,
    /// Uma explicação nossa, e a que o roteador deu.
    note: &'static str,
    own_note: String,
}

fn found(name: &'static str, value: Value, note: &'static str) -> Found {
    Found { name, places: Vec::new(), value, note, own_note: String::new() }
}

impl Found {
    pub fn line(&self) -> Line {
        let places: Vec<&str> = self.places.iter().map(String::as_str).collect();
        let value = match &self.value {
            Own(text) => text.clone(),
            Say(text) => tr(text),
            Seconds(seconds) => span(*seconds),
            Bits(0) => String::new(),
            Bits(bits) => rate(bits / 8, true),
            Bytes(bytes) => size(*bytes),
        };
        let note = if self.note.is_empty() { String::new() } else { tr(self.note) };
        (ROUTER, fill(self.name, &places), value, joined(&[self.own_note.clone(), note]))
    }
}

pub(crate) struct Socket(pub(crate) H);

impl Drop for Socket {
    fn drop(&mut self) {
        unsafe { closesocket(self.0) };
    }
}

impl Socket {
    /// 1 = TCP, 2 = UDP.
    pub(crate) fn new(kind: i32) -> Option<Self> {
        let socket = unsafe { socket(2, kind, 0) };
        (socket != INVALID && socket != 0).then_some(Self(socket))
    }

    /// Espera até haver o que ler.
    pub(crate) fn ready(&self, ms: i32) -> bool {
        let mut set = [0usize; 65];
        (set[0], set[1]) = (1, self.0);
        unsafe { select(0, set.as_mut_ptr(), 0, 0, [ms / 1000, ms % 1000 * 1000].as_ptr()) > 0 }
    }
}

/// `sockaddr_in`.
pub(crate) fn place(ip: u32, port: u16) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0] = 2;
    out[2..4].copy_from_slice(&port.to_be_bytes());
    out[4..8].copy_from_slice(&ip.to_le_bytes());
    out
}

/// Um pacote pode se perder.
const TWICE: u32 = 2;

/// Pergunta por UDP e espera a resposta, que só vale se vier do próprio roteador.
pub(crate) fn ask(router: u32, port: u16, question: &[u8], tries: u32, good: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    let socket = Socket::new(2)?;
    let to = place(router, port);
    let mut buffer = vec![0u8; 2048];
    for _ in 0..tries {
        unsafe { sendto(socket.0, question.as_ptr(), question.len() as i32, 0, to.as_ptr(), 16) };
        while socket.ready(500) {
            let (mut from, mut room) = ([0u8; 16], 16);
            let got = unsafe { recvfrom(socket.0, buffer.as_mut_ptr(), buffer.len() as i32, 0, from.as_mut_ptr(), &mut room) };
            if got <= 0 {
                break;
            }
            let reply = &buffer[..got as usize];
            if u32_at(&from, 4) == router && good(reply) {
                return Some(reply.to_vec());
            }
        }
    }
    None
}

/// "http://10.0.0.1:5000/x.xml", se for do próprio roteador: a porta e o caminho.
fn own_address(url: &str, router: u32) -> Option<(u16, String)> {
    let rest = url.trim().strip_prefix("http://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (name, port) = host.split_once(':').map_or((host, Some(80)), |(name, port)| (name, port.parse().ok()));
    (number(name) == router && router != 0).then_some((port?, format!("/{path}")))
}

/// Uma página do roteador, até 256 KB; só o corpo.
fn fetch(router: u32, port: u16, request: &str) -> Option<String> {
    let socket = Socket::new(1)?;
    unsafe {
        if connect(socket.0, place(router, port).as_ptr(), 16) != 0 || send(socket.0, request.as_ptr(), request.len() as i32, 0) != request.len() as i32 {
            return None;
        }
    }
    let (mut reply, mut buffer) = (Vec::new(), vec![0u8; 4096]);
    // Quem não fecha a conexão no fim estoura o tempo: vale o que chegou.
    while reply.len() < 256 << 10 && socket.ready(3000) {
        let got = unsafe { recv(socket.0, buffer.as_mut_ptr(), buffer.len() as i32, 0) };
        if got <= 0 {
            break;
        }
        reply.extend(&buffer[..got as usize]);
    }
    let reply = String::from_utf8_lossy(&reply);
    let (head, body) = reply.split_once("\r\n\r\n")?;
    head.lines().next()?.contains(" 200").then(|| body.to_string())
}

/// O texto dentro da primeira marca com este nome.
fn tag(xml: &str, name: &str) -> String {
    let inside = xml.split_once(&format!("<{name}>")).and_then(|(_, rest)| rest.split_once(&format!("</{name}>"))).map_or("", |(inside, _)| inside);
    let mut text = inside.trim().to_string();
    for (code, sign) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")] {
        text = text.replace(code, sign);
    }
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// Os serviços do roteador: o tipo de cada um e onde se pergunta.
fn services(xml: &str) -> Vec<(String, String)> {
    xml.split("<service>").skip(1).map(|part| (tag(part, "serviceType"), tag(part, "controlURL"))).filter(|(kind, url)| !kind.is_empty() && !url.is_empty()).collect()
}

/// Uma pergunta a um serviço. Só perguntas ("Get…"): nada do roteador é mudado.
fn get(router: u32, (port, path): &(u16, String), kind: &str, action: &str, arguments: &str) -> Option<String> {
    let body = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{kind}\">{arguments}</u:{action}></s:Body></s:Envelope>"
    );
    let head = format!(
        "POST {path} HTTP/1.0\r\nHost: {}:{port}\r\nContent-Type: text/xml; charset=\"utf-8\"\r\nSOAPAction: \"{kind}#{action}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        dotted(router),
        body.len()
    );
    fetch(router, *port, &(head + &body))
}

fn state(word: String) -> Value {
    match word.as_str() {
        "Connected" | "Up" => Say("Conectada"),
        "Disconnected" | "Down" => Say("Desconectada"),
        "Connecting" | "Initializing" => Say("Conectando"),
        _ => Own(word),
    }
}

fn mapping(xml: &str) -> Option<Found> {
    let (port, protocol) = (tag(xml, "NewExternalPort"), tag(xml, "NewProtocol"));
    if port.is_empty() {
        return None;
    }
    let to = format!("{}:{}", tag(xml, "NewInternalClient"), tag(xml, "NewInternalPort"));
    let off = if tag(xml, "NewEnabled") == "0" { "desligada" } else { "" };
    Some(Found { places: vec![port, protocol], own_note: tag(xml, "NewPortMappingDescription"), ..found("Porta aberta {0} ({1})", Own(to), off) })
}

/// O que o roteador conta pelo UPnP.
fn gateway(router: u32) -> Vec<Found> {
    let upnp = "Conversa com programas (UPnP)";
    let place = [1, 2].iter().find_map(|version| {
        let search = format!("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:{version}\r\n\r\n");
        let reply = ask(router, 1900, search.as_bytes(), TWICE, |reply| reply.starts_with(b"HTTP/1.1 200"))?;
        let reply = String::from_utf8_lossy(&reply).to_string();
        let url = reply.lines().find_map(|l| l.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("location")).map(|(_, url)| url.trim().to_string()))?;
        own_address(&url, router)
    });
    let Some((port, path)) = place else { return vec![found(upnp, Say("Não responde"), "desligada no roteador, ou ele não tem")] };
    let Some(sheet) = fetch(router, port, &format!("GET {path} HTTP/1.0\r\nHost: {}:{port}\r\nConnection: close\r\n\r\n", dotted(router))) else { return Vec::new() };
    let own = |name: &str| Own(tag(&sheet, name));
    let mut out = vec![
        found("Nome", own("friendlyName"), ""),
        found("Fabricante", own("manufacturer"), ""),
        Found { own_note: tag(&sheet, "modelDescription"), ..found("Modelo", own("modelName"), "") },
        found("Número do modelo", own("modelNumber"), ""),
        found("Número de série", own("serialNumber"), ""),
        found(upnp, Say("Ligada"), "programas da rede podem abrir portas no roteador"),
    ];
    for (kind, url) in services(&sheet) {
        let place = if url.starts_with("http://") {
            let Some(own) = own_address(&url, router) else { continue };
            own
        } else {
            (port, format!("/{}", url.trim_start_matches('/')))
        };
        let get = |action: &str, arguments: &str| get(router, &place, &kind, action, arguments);
        if kind.contains(":WANIPConnection:") || kind.contains(":WANPPPConnection:") {
            if let Some(reply) = get("GetExternalIPAddress", "") {
                let ip = tag(&reply, "NewExternalIPAddress");
                let note = if number(&ip) != 0 { range(number(&ip)) } else { "" };
                out.push(found("Endereço na Internet", Own(ip), note));
            }
            if let Some(reply) = get("GetStatusInfo", "") {
                out.push(found("Conexão com o provedor", state(tag(&reply, "NewConnectionStatus")), ""));
                out.extend(tag(&reply, "NewUptime").parse().ok().map(|seconds| found("Conectado há", Seconds(seconds), "")));
            }
            // A lista acaba quando o roteador recusa o número pedido.
            out.extend((0..64).map_while(|index| mapping(&get("GetGenericPortMappingEntry", &format!("<NewPortMappingIndex>{index}</NewPortMappingIndex>"))?)));
        } else if kind.contains(":WANCommonInterfaceConfig:") {
            if let Some(reply) = get("GetCommonLinkProperties", "") {
                let speed = |name: &str| Bits(tag(&reply, name).parse().unwrap_or(0));
                out.push(found("Tipo do acesso", Own(tag(&reply, "NewWANAccessType")), ""));
                out.push(found("Cabo do provedor", state(tag(&reply, "NewPhysicalLinkStatus")), ""));
                out.push(found("Velocidade para receber", speed("NewLayer1DownstreamMaxBitRate"), "a que o roteador informa"));
                out.push(found("Velocidade para enviar", speed("NewLayer1UpstreamMaxBitRate"), "a que o roteador informa"));
            }
            for (name, action, field) in [("Recebido pelo roteador", "GetTotalBytesReceived", "NewTotalBytesReceived"), ("Enviado pelo roteador", "GetTotalBytesSent", "NewTotalBytesSent")] {
                if let Some(count) = get(action, "").and_then(|reply| tag(&reply, field).parse::<u64>().ok()) {
                    out.push(found(name, Bytes(count), "de todos os aparelhos da rede; muitos recomeçam do zero a cada 4 GB"));
                }
            }
        }
    }
    out
}

/// A resposta do NAT-PMP ao pedido do endereço público: 12 bytes.
fn public_address(reply: &[u8]) -> Option<(u32, u32)> {
    let good = reply.len() >= 12 && reply[..4] == [0, 128, 0, 0];
    good.then(|| (u32_at(reply, 8), u32::from_be(u32_at(reply, 4))))
}

/// A pergunta "quem cuida da raiz?" (o nome vazio, tipo NS): todo servidor DNS sabe, e
/// nenhum nome de ninguém sai daqui.
const ROOT: [u8; 17] = [0x45, 0x79, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1];

/// É a resposta àquela pergunta, e sem recusa?
fn resolved(reply: &[u8]) -> bool {
    reply.len() >= 12 && reply[..2] == ROOT[..2] && reply[2] & 0x80 != 0 && reply[3] & 15 == 0
}

/// Em quantos décimos de milissegundo um servidor DNS responde a um nome. Uma pergunta só: a
/// espera por uma que se perdeu não entra na conta.
pub fn resolve(server: u32) -> Option<u32> {
    let (mut about, mut from, mut to, mut second) = ([0u8; 512], 0u64, 0u64, 0u64);
    if unsafe { WSAStartup(0x0101, about.as_mut_ptr()) } != 0 {
        return None;
    }
    unsafe { QueryPerformanceCounter(&mut from) };
    let good = ask(server, 53, &ROOT, 1, resolved).is_some();
    unsafe {
        QueryPerformanceCounter(&mut to);
        QueryPerformanceFrequency(&mut second);
        WSACleanup();
    }
    (good && second > 0).then(|| (to.saturating_sub(from) * 10_000 / second) as u32)
}

pub fn sheet(router: u32) -> Vec<Found> {
    let mut about = [0u8; 512];
    if unsafe { WSAStartup(0x0101, about.as_mut_ptr()) } != 0 {
        return Vec::new();
    }
    let mut out = gateway(router);
    // Quem não fala UPnP pode falar NAT-PMP, bem mais simples.
    if !out.iter().any(|l| l.name == "Endereço na Internet" && l.value != Own(String::new()))
        && let Some((public, age)) = ask(router, 5351, &[0, 0], TWICE, |reply| public_address(reply).is_some()).and_then(|reply| public_address(&reply))
    {
        out.push(found("Endereço na Internet", Own(dotted(public)), range(public)));
        out.push(Found { own_note: "NAT-PMP".to_string(), ..found("Tabela de portas em pé há", Seconds(age as u64), "") });
    }
    unsafe { WSACleanup() };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resposta_de_um_nome() {
        let mut reply = ROOT.to_vec();
        assert!(!resolved(&reply));
        reply[2] = 0x81;
        assert!(resolved(&reply));
        reply[3] = 0x82;
        assert!(!resolved(&reply) && !resolved(&reply[..11]) && !resolved(&[]));
    }

    #[test]
    fn so_o_proprio_roteador() {
        let router = number("192.168.0.1");
        assert_eq!(own_address("http://192.168.0.1:5000/a/b.xml", router), Some((5000, "/a/b.xml".to_string())));
        assert_eq!(own_address("http://192.168.0.1", router), Some((80, "/".to_string())));
        assert_eq!([own_address("http://10.0.0.9/x", router), own_address("https://192.168.0.1/x", router), own_address("http://site.com/x", 0)], [None, None, None]);
        assert_eq!(place(router, 1900), [2, 0, 7, 108, 192, 168, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn as_respostas_do_roteador() {
        assert_eq!(public_address(&[0, 128, 0, 0, 0, 0, 0, 60, 8, 8, 4, 4]), Some((number("8.8.4.4"), 60)));
        assert_eq!(public_address(&[0, 128, 0, 3, 0, 0, 0, 60, 8, 8, 4, 4]), None);
        let xml = "<root><modelName>A &amp; B</modelName><service><serviceType>urn:x:WANIPConnection:1</serviceType><controlURL>/ctl</controlURL></service></root>";
        assert_eq!((tag(xml, "modelName"), tag(xml, "nada")), ("A & B".to_string(), String::new()));
        assert_eq!(services(xml), [("urn:x:WANIPConnection:1".to_string(), "/ctl".to_string())]);
        let entry = "<NewExternalPort>80</NewExternalPort><NewProtocol>TCP</NewProtocol><NewInternalPort>8080</NewInternalPort><NewInternalClient>10.0.0.3</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>web</NewPortMappingDescription>";
        assert_eq!(mapping(entry).map(|found| found.line()), Some((ROUTER, "Porta aberta 80 (TCP)".to_string(), "10.0.0.3:8080".to_string(), "web".to_string())));
        assert_eq!(mapping("<errorCode>713</errorCode>"), None);
    }
}
