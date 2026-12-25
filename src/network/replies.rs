//! As respostas da rede: quanto demoram o roteador e os servidores DNS, e o que o próprio
//! roteador conta de si (o endereço público, o tempo ligado, as portas abertas).
//!
//! É a única parte que manda pacotes na rede, e só com a opção ligada e alguém olhando (a página Rede ou
//! a Sensores, ou um sensor destes no ícone, no popup ou com limite). Só fala
//! com o roteador e com os servidores que a placa já usa (a estes, pergunta só pela raiz dos
//! nomes, nunca por um que a pessoa visitou); do roteador só se lê, e a
//! resposta que não vem dele, ou que não tem o formato esperado, é ignorada.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, TcpStream, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::NetworkManagement::IpHelper::{Icmp6CreateFile, Icmp6SendEcho2, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho};
use windows::Win32::Networking::WinSock::{AF_INET6, SOCKADDR_IN6};

use super::address::{self, span};
use super::{Entry, Line, REPLIES, ROUTER, Sheet, facts, line};
use crate::perf::{bytes, link_speed};

const PATIENCE: u32 = 1000;
/// De quanto em quanto se pergunta ao roteador.
const ROUTER_EVERY: Duration = Duration::from_secs(60);

/// As medidas de um destino desde que a opção foi ligada.
#[derive(Default, Clone)]
struct Pace {
    sent: u32,
    lost: u32,
    last: Option<f64>,
    least: f64,
    most: f64,
    sum: f64,
    /// Quanto uma resposta difere da anterior, em média.
    jitter: f64,
    /// Quantos saltos restavam à última resposta (TTL).
    left: Option<u8>,
    /// Quando se perguntou pela última vez.
    at: Option<Instant>,
}

impl Pace {
    fn add(&mut self, reply: Option<f64>) {
        self.sent += 1;
        self.at = Some(Instant::now());
        match reply {
            None => self.lost += 1,
            Some(ms) => {
                let got = self.sent - self.lost;
                self.least = if got == 1 { ms } else { self.least.min(ms) };
                self.most = self.most.max(ms);
                self.sum += ms;
                if let Some(last) = self.last {
                    self.jitter += ((ms - last).abs() - self.jitter) / 16.0;
                }
            }
        }
        self.last = reply;
    }

    fn lines(&self) -> Vec<Line> {
        let got = self.sent - self.lost;
        let ms = |value: f64| format!("{value:.1} ms").replace('.', ",");
        let mut out = vec![line("Resposta", self.last.map_or("Sem resposta".to_string(), ms), if got == 0 { "nunca respondeu: há aparelhos que ignoram a pergunta" } else { "" })];
        if got > 0 {
            out.push(line("Média", ms(self.sum / got as f64), ""));
            out.push(line("Mais rápida e mais lenta", format!("{} – {}", ms(self.least), ms(self.most)), ""));
            out.push(line("Variação", ms(self.jitter), "o que atrapalha chamadas e jogos"));
            out.push(line("Perdidas", crate::perf::percent_text(self.lost as f64 * 100.0 / self.sent as f64), format!("{} de {} perguntas", self.lost, self.sent)));
            if let Some(left) = self.left {
                out.push(line("Roteadores no caminho", hops(left), format!("estimados: a resposta chegou com TTL {left}")));
            }
        }
        out
    }

    /// As contas de um servidor DNS: o que importa dele é resolver, e não responder ao eco.
    fn names(&self) -> Vec<Line> {
        let ms = |value: f64| format!("{value:.1} ms").replace('.', ",");
        let got = self.sent - self.lost;
        let detail = if got == 0 { "nunca respondeu por um nome".to_string() } else { format!("em média, {}; ficaram sem resposta {} de {} perguntas", ms(self.sum / got as f64), self.lost, self.sent) };
        vec![line("Resolve nomes em", self.last.map_or("Sem resposta".to_string(), ms), detail)]
    }
}

/// Quantos roteadores a resposta atravessou: cada um tira 1 da conta, que os sistemas
/// começam em 64, 128 ou 255.
fn hops(left: u8) -> u8 {
    [64, 128, 255].into_iter().find(|start| left <= *start).unwrap_or(255) - left
}

/// O pedido mais neutro que há: quem cuida da raiz dos nomes. Não conta nada da pessoa.
fn root_question(id: u16) -> [u8; 17] {
    let [high, low] = id.to_be_bytes();
    // Um pedido, com repasse; a raiz é um nome vazio; tipo NS (2), classe Internet (1).
    [high, low, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1]
}

/// A resposta é deste pedido, e o servidor o atendeu (erro 0).
fn root_answer(id: u16, reply: &[u8]) -> bool {
    reply.len() >= 12 && reply[..2] == id.to_be_bytes() && reply[2] & 0x80 != 0 && reply[3] & 0x0F == 0
}

/// Em quantos milissegundos um servidor DNS responde por um nome.
fn resolve(ip: IpAddr, scope: u32) -> Option<f64> {
    let own: IpAddr = if ip.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let to = match ip {
        IpAddr::V4(ip) => SocketAddr::from((ip, 53)),
        IpAddr::V6(ip) => SocketAddrV6::new(ip, 53, 0, if ip.segments()[0] & 0xFFC0 == 0xFE80 { scope } else { 0 }).into(),
    };
    let socket = UdpSocket::bind((own, 0)).ok()?;
    // O relógio dá um número diferente a cada pedido.
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |now| (now.subsec_nanos() / 100) as u16);
    let started = Instant::now();
    socket.send_to(&root_question(id), to).ok()?;
    let mut buffer = [0u8; 2048];
    loop {
        let left = Duration::from_millis(PATIENCE as u64).checked_sub(started.elapsed()).filter(|left| !left.is_zero())?;
        socket.set_read_timeout(Some(left)).ok()?;
        let (length, from) = socket.recv_from(&mut buffer).ok()?;
        if from.ip() == ip && root_answer(id, &buffer[..length]) {
            return Some(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
}

/// Um eco (ping): em quantos milissegundos voltou e quantos saltos restavam à resposta.
fn echo(ip: IpAddr, scope: u32) -> Option<(f64, Option<u8>)> {
    const DATA: [u8; 32] = [b'e'; 32];
    // A resposta, os dados de volta e a folga que o Windows pede.
    let mut reply = [0u64; 32];
    let size = size_of_val(&reply) as u32;
    let started = Instant::now();
    // SAFETY: os buffers vivem até a volta das chamadas, que esperam a resposta.
    let mut left = None;
    let answered = unsafe {
        match ip {
            IpAddr::V4(ip) => {
                let handle = IcmpCreateFile().ok()?;
                let count = IcmpSendEcho(handle, u32::from_ne_bytes(ip.octets()), DATA.as_ptr().cast(), DATA.len() as u16, None, reply.as_mut_ptr().cast(), size, PATIENCE);
                let _ = IcmpCloseHandle(handle);
                // As opções, com o TTL primeiro, vêm depois do ponteiro dos dados.
                left = bytes_of(&reply).get(16 + size_of::<usize>()).copied().filter(|left| count > 0 && *left > 0);
                // Depois do endereço, o estado: 0 = respondeu.
                count > 0 && crate::sensors::u32_at(bytes_of(&reply), 4) == 0
            }
            IpAddr::V6(ip) => {
                let handle = Icmp6CreateFile().ok()?;
                let from = SOCKADDR_IN6 { sin6_family: AF_INET6, ..Default::default() };
                let mut to = from;
                to.sin6_addr.u.Byte = ip.octets();
                to.Anonymous.sin6_scope_id = if ip.segments()[0] & 0xFFC0 == 0xFE80 { scope } else { 0 };
                let count = Icmp6SendEcho2(handle, None, None, None, &from, &to, DATA.as_ptr().cast(), DATA.len() as u16, None, reply.as_mut_ptr().cast(), size, PATIENCE);
                let _ = IcmpCloseHandle(handle);
                // O endereço compactado tem 26 bytes; o estado vem alinhado, no 28.
                count > 0 && crate::sensors::u32_at(bytes_of(&reply), 28) == 0
            }
        }
    };
    answered.then(|| (started.elapsed().as_secs_f64() * 1000.0, left))
}

fn bytes_of(words: &[u64]) -> &[u8] {
    // SAFETY: os mesmos bytes, só vistos um a um.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), size_of_val(words)) }
}

/// A placa, o destino e se é a conta dos nomes (ou a do eco).
type Paces = HashMap<(String, IpAddr, bool), Pace>;
static PACES: Mutex<Option<Paces>> = Mutex::new(None);
/// Quando se perguntou aos roteadores, e o que disseram.
static ROUTERS: Mutex<(Option<Instant>, Vec<Entry>)> = Mutex::new((None, Vec::new()));

fn routers() -> std::sync::MutexGuard<'static, (Option<Instant>, Vec<Entry>)> {
    ROUTERS.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// O que se mediu numa placa: de quem, em quantos milissegundos (vazio = sem resposta) e quanto se
/// perdeu, em %.
pub struct Measured {
    pub name: String,
    pub names: bool,
    pub now: Option<f64>,
    pub lost: f64,
    /// Já respondeu alguma vez? Há aparelhos que ignoram a pergunta.
    pub alive: bool,
}

/// Um destino medido há mais do que isto já não é da rede de agora.
const STALE: Duration = Duration::from_secs(60);

pub fn measured(guid: &str) -> Vec<Measured> {
    let Ok(all) = PACES.lock() else { return Vec::new() };
    let mut out: Vec<Measured> = all
        .iter()
        .flatten()
        .filter(|((card, ..), pace)| card.eq_ignore_ascii_case(guid) && pace.at.is_some_and(|at| at.elapsed() < STALE))
        .map(|((_, ip, names), pace)| Measured { name: ip.to_string(), names: *names, now: pace.last, lost: pace.lost as f64 * 100.0 / pace.sent.max(1) as f64, alive: pace.lost < pace.sent })
        .collect();
    out.sort_by(|a, b| (a.names, &a.name).cmp(&(b.names, &b.name)));
    out
}

/// Ao desligar e ligar, as contas começam de novo.
pub fn reset() {
    if let Ok(mut all) = PACES.lock() {
        *all = None;
    }
    *routers() = (None, Vec::new());
}

pub fn gather() -> Sheet {
    let mut sheet = Sheet::default();
    let places = address::places();
    let mut targets = Vec::new();
    for place in &places {
        // Sem roteador, a placa não leva a lugar nenhum.
        if place.gateways.is_empty() {
            continue;
        }
        let named = place.gateways.iter().map(|ip| (*ip, "Roteador")).chain(place.dns.iter().filter(|ip| !place.gateways.contains(ip)).map(|ip| (*ip, "Servidor DNS")));
        targets.extend(named.map(|(ip, name)| (place, ip, name)));
    }
    type Reply = (Option<(f64, Option<u8>)>, Option<Option<f64>>);
    let replies: Vec<Reply> = std::thread::scope(|scope| {
        // O roteador também pode ser o servidor DNS.
        let asked: Vec<_> = targets
            .iter()
            .map(|(place, ip, _)| (scope.spawn(|| echo(*ip, place.index_v6)), place.dns.contains(ip).then(|| scope.spawn(|| resolve(*ip, place.index_v6)))))
            .collect();
        asked.into_iter().map(|(echo, names)| (echo.join().unwrap_or(None), names.map(|names| names.join().unwrap_or(None)))).collect()
    });
    if let Ok(mut all) = PACES.lock() {
        let paces = all.get_or_insert_default();
        let mut cards: HashMap<String, Vec<Entry>> = HashMap::new();
        for ((place, ip, name), (reply, names)) in targets.iter().zip(replies) {
            let pace = paces.entry((place.guid.clone(), *ip, false)).or_default();
            pace.add(reply.map(|(ms, _)| ms));
            pace.left = reply.and_then(|(_, left)| left).or(pace.left);
            let mut lines = pace.lines();
            if let Some(names) = names {
                let pace = paces.entry((place.guid.clone(), *ip, true)).or_default();
                pace.add(names);
                lines.extend(pace.names());
            }
            cards.entry(place.guid.clone()).or_default().extend(facts(REPLIES, &format!("{name}: {ip}"), lines));
        }
        sheet.add(cards.into_iter().collect());
    }
    // O roteador pode demorar a responder: numa thread, para não atrasar as medidas.
    let mut known = routers();
    if known.0.is_none_or(|at| at.elapsed() >= ROUTER_EVERY) {
        known.0 = Some(Instant::now());
        let mut found: Vec<Ipv4Addr> = Vec::new();
        for gateway in places.iter().flat_map(|place| &place.gateways) {
            if let IpAddr::V4(ip) = gateway
                && !found.contains(ip)
            {
                found.push(*ip);
            }
        }
        std::thread::spawn(move || {
            let entries = found.iter().flat_map(|ip| facts(ROUTER, &ip.to_string(), router(*ip))).collect();
            routers().1 = entries;
        });
    }
    sheet.system.extend(known.1.iter().cloned());
    sheet
}

// --- O roteador -----------------------------------------------------------------------

/// A resposta do NAT-PMP ao pedido do endereço público: 12 bytes.
fn public_address(reply: &[u8]) -> Option<(Ipv4Addr, u32)> {
    let good = reply.len() >= 12 && reply[0] == 0 && reply[1] == 128 && reply[2..4] == [0, 0];
    good.then(|| (Ipv4Addr::new(reply[8], reply[9], reply[10], reply[11]), u32::from_be_bytes([reply[4], reply[5], reply[6], reply[7]])))
}

/// Pergunta por UDP e espera a resposta, que só vale se vier do próprio roteador.
fn ask(router: Ipv4Addr, port: u16, question: &[u8], good: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    let mut buffer = [0u8; 2048];
    // Um pacote pode se perder: duas tentativas.
    for _ in 0..2 {
        socket.send_to(question, (router, port)).ok()?;
        while let Ok((length, from)) = socket.recv_from(&mut buffer) {
            if from.ip() == IpAddr::V4(router) && good(&buffer[..length]) {
                return Some(buffer[..length].to_vec());
            }
        }
    }
    None
}

/// "http://10.0.0.1:5000/x.xml", se for do próprio roteador: a porta e o caminho.
fn own_address(url: &str, router: Ipv4Addr) -> Option<(u16, String)> {
    let rest = url.trim().strip_prefix("http://")?;
    let (host, path) = rest.split_once('/').map_or((rest, String::new()), |(host, path)| (host, path.to_string()));
    let (name, port) = host.split_once(':').map_or((host, Some(80)), |(name, port)| (name, port.parse().ok()));
    (name.parse::<Ipv4Addr>().ok()? == router).then_some((port?, format!("/{path}")))
}

/// Uma página do roteador, até 256 KB; só o corpo.
fn fetch(router: Ipv4Addr, port: u16, request: &str) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(&SocketAddr::from((router, port)), Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    stream.set_write_timeout(Some(Duration::from_secs(3))).ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    let mut reply = Vec::new();
    // Quem não fecha a conexão no fim estoura o tempo: vale o que chegou.
    let _ = stream.take(256 << 10).read_to_end(&mut reply);
    let reply = String::from_utf8_lossy(&reply).into_owned();
    let (head, body) = reply.split_once("\r\n\r\n")?;
    head.lines().next()?.contains(" 200").then(|| body.to_string())
}

/// O texto dentro da primeira marca com este nome.
pub(super) fn tag(xml: &str, name: &str) -> String {
    let inside = xml.split_once(&format!("<{name}>")).and_then(|(_, rest)| rest.split_once(&format!("</{name}>"))).map_or("", |(inside, _)| inside);
    let mut text = inside.trim().to_string();
    for (code, sign) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")] {
        text = text.replace(code, sign);
    }
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// Um serviço do roteador: o tipo e onde se pergunta.
fn services(xml: &str) -> Vec<(String, String)> {
    xml.split("<service>").skip(1).map(|part| (tag(part, "serviceType"), tag(part, "controlURL"))).filter(|(kind, url)| !kind.is_empty() && !url.is_empty()).collect()
}

struct Service {
    router: Ipv4Addr,
    port: u16,
    path: String,
    kind: String,
}

impl Service {
    /// Só perguntas ("Get…"): nada do roteador é mudado.
    fn get(&self, action: &str, arguments: &str) -> Option<String> {
        debug_assert!(action.starts_with("Get"));
        let kind = &self.kind;
        let body = format!(
            "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{kind}\">{arguments}</u:{action}></s:Body></s:Envelope>"
        );
        let head = format!(
            "POST {} HTTP/1.0\r\nHost: {}:{}\r\nContent-Type: text/xml; charset=\"utf-8\"\r\nSOAPAction: \"{kind}#{action}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.path,
            self.router,
            self.port,
            body.len()
        );
        fetch(self.router, self.port, &(head + &body))
    }
}

fn state(word: &str) -> String {
    match word {
        "Connected" | "Up" => "Conectada".to_string(),
        "Disconnected" | "Down" => "Desconectada".to_string(),
        "Connecting" | "Initializing" => "Conectando".to_string(),
        other => other.to_string(),
    }
}

fn flag(word: &str) -> &'static str {
    match word {
        "1" | "true" | "yes" => "Sim",
        "0" | "false" | "no" => "Não",
        _ => "",
    }
}

/// A linha telefônica, como a vê o roteador: taxas em kbps, margem e perda em décimos de dB.
fn dsl(xml: &str) -> Vec<Line> {
    let number = |name: &str| tag(xml, name).parse::<i64>().ok().filter(|value| *value > 0);
    let speed = |name: &str| number(name).map_or(String::new(), |kbps| link_speed(kbps as u64 * 1000));
    let tenths = |name: &str| number(name).map_or(String::new(), |value| format!("{:.1} dB", value as f64 / 10.0).replace('.', ","));
    let both = |item: &str, down: String, up: String| {
        let detail = if up.is_empty() { up } else { format!("{up} no envio") };
        line(item, down, detail)
    };
    vec![
        line("Linha DSL", state(&tag(xml, "NewStatus")), tag(xml, "NewLineEncoding")),
        both("Taxa da linha DSL", speed("NewDownstreamCurrRate"), speed("NewUpstreamCurrRate")),
        both("A maior taxa que a linha aguenta", speed("NewDownstreamMaxRate"), speed("NewUpstreamMaxRate")),
        both("Margem sobre o ruído", tenths("NewDownstreamNoiseMargin"), tenths("NewUpstreamNoiseMargin")),
        both("Perda na linha", tenths("NewDownstreamAttenuation"), tenths("NewUpstreamAttenuation")),
    ]
}

fn mapping(xml: &str) -> Option<Line> {
    let (port, protocol) = (tag(xml, "NewExternalPort"), tag(xml, "NewProtocol"));
    if port.is_empty() {
        return None;
    }
    let to = format!("{}:{}", tag(xml, "NewInternalClient"), tag(xml, "NewInternalPort"));
    let off = if tag(xml, "NewEnabled") == "0" { "desligada" } else { "" };
    let detail = [tag(xml, "NewPortMappingDescription"), off.to_string()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    Some(line(format!("Porta aberta {port} ({protocol})"), to, detail))
}

/// O que o roteador conta pelo UPnP.
fn gateway_lines(router: Ipv4Addr) -> Vec<Line> {
    let search = |target: &str| format!("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {target}\r\n\r\n");
    let found = ["urn:schemas-upnp-org:device:InternetGatewayDevice:1", "urn:schemas-upnp-org:device:InternetGatewayDevice:2"].iter().find_map(|target| {
        let reply = ask(router, 1900, search(target).as_bytes(), |reply| reply.starts_with(b"HTTP/1.1 200"))?;
        let reply = String::from_utf8_lossy(&reply).into_owned();
        let place = reply.lines().find_map(|l| l.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("location")).map(|(_, url)| url.trim().to_string()))?;
        own_address(&place, router)
    });
    let Some((port, path)) = found else { return vec![line("Conversa com programas (UPnP)", "Não responde", "desligada no roteador, ou ele não tem")] };
    let Some(sheet) = fetch(router, port, &format!("GET {path} HTTP/1.0\r\nHost: {router}:{port}\r\nConnection: close\r\n\r\n")) else { return Vec::new() };
    let mut out = vec![
        line("Nome", tag(&sheet, "friendlyName"), ""),
        line("Fabricante", tag(&sheet, "manufacturer"), ""),
        line("Modelo", tag(&sheet, "modelName"), tag(&sheet, "modelDescription")),
        line("Número do modelo", tag(&sheet, "modelNumber"), ""),
        line("Número de série", tag(&sheet, "serialNumber"), ""),
        line("Conversa com programas (UPnP)", "Ligada", "programas da rede podem abrir portas no roteador"),
    ];
    for (kind, url) in services(&sheet) {
        let (port, path) = if url.starts_with("http://") {
            let Some(own) = own_address(&url, router) else { continue };
            own
        } else {
            (port, format!("/{}", url.trim_start_matches('/')))
        };
        let service = Service { router, port, path, kind: kind.clone() };
        if kind.contains(":WANIPConnection:") || kind.contains(":WANPPPConnection:") {
            if let Some(reply) = service.get("GetExternalIPAddress", "") {
                let ip = tag(&reply, "NewExternalIPAddress");
                let note = ip.parse().map_or("", |ip| address::range(IpAddr::V4(ip)));
                out.push(line("Endereço na Internet", ip, note));
            }
            if let Some(reply) = service.get("GetStatusInfo", "") {
                out.push(line("Conexão com o provedor", state(&tag(&reply, "NewConnectionStatus")), ""));
                out.push(line("Conectado há", tag(&reply, "NewUptime").parse().map_or(String::new(), span), ""));
            }
            if let Some(reply) = service.get("GetNATRSIPStatus", "") {
                out.push(line("Reparte um endereço entre os aparelhos (NAT)", flag(&tag(&reply, "NewNATEnabled")), ""));
            }
            // A lista acaba quando o roteador recusa o número pedido.
            out.extend((0..64).map_while(|index| mapping(&service.get("GetGenericPortMappingEntry", &format!("<NewPortMappingIndex>{index}</NewPortMappingIndex>"))?)));
        } else if kind.contains(":WANDSLInterfaceConfig:") {
            // Nem todo roteador com DSL conta: sem a resposta, as linhas não aparecem.
            out.extend(service.get("GetInfo", "").map_or(Vec::new(), |reply| dsl(&reply)));
        } else if kind.contains(":WANIPv6FirewallControl:") {
            if let Some(reply) = service.get("GetFirewallStatus", "") {
                out.push(line("Firewall do IPv6", if tag(&reply, "NewFirewallEnabled").is_empty() { flag(&tag(&reply, "FirewallEnabled")) } else { flag(&tag(&reply, "NewFirewallEnabled")) }, "no roteador"));
                let opens = [tag(&reply, "NewInboundPinholeAllowed"), tag(&reply, "InboundPinholeAllowed")].concat();
                out.push(line("Programas podem abrir passagens no IPv6", flag(&opens), "no roteador"));
            }
        } else if kind.contains(":WANCommonInterfaceConfig:") {
            if let Some(reply) = service.get("GetCommonLinkProperties", "") {
                let speed = |name: &str| tag(&reply, name).parse::<u64>().ok().filter(|bits| *bits > 0).map_or(String::new(), link_speed);
                out.push(line("Tipo do acesso", tag(&reply, "NewWANAccessType"), ""));
                out.push(line("Cabo do provedor", state(&tag(&reply, "NewPhysicalLinkStatus")), ""));
                out.push(line("Velocidade para receber", speed("NewLayer1DownstreamMaxBitRate"), "a que o roteador informa"));
                out.push(line("Velocidade para enviar", speed("NewLayer1UpstreamMaxBitRate"), "a que o roteador informa"));
            }
            for (item, action, name) in [("Recebido pelo roteador", "GetTotalBytesReceived", "NewTotalBytesReceived"), ("Enviado pelo roteador", "GetTotalBytesSent", "NewTotalBytesSent")] {
                if let Some(count) = service.get(action, "").and_then(|reply| tag(&reply, name).parse::<u64>().ok()) {
                    out.push(line(item, bytes(count as f64), "de todos os aparelhos da rede; muitos recomeçam do zero a cada 4 GB"));
                }
            }
        }
    }
    out
}

fn router(ip: Ipv4Addr) -> Vec<Line> {
    let mut out = gateway_lines(ip);
    // Quem não fala UPnP pode falar NAT-PMP, bem mais simples.
    if !out.iter().any(|l| l.item == "Endereço na Internet" && !l.value.is_empty())
        && let Some((public, age)) = ask(ip, 5351, &[0, 0], |reply| public_address(reply).is_some()).and_then(|reply| public_address(&reply))
    {
        out.push(line("Endereço na Internet", public, address::range(IpAddr::V4(public))));
        out.push(line("Tabela de portas em pé há", span(age as u64), "NAT-PMP"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_contas_das_respostas() {
        let mut pace = Pace::default();
        for reply in [Some(4.0), None, Some(2.0), Some(6.0)] {
            pace.add(reply);
        }
        let lines = pace.lines();
        assert_eq!(lines.iter().map(|l| l.value.as_str()).collect::<Vec<_>>()[..3], ["6,0 ms", "4,0 ms", "2,0 ms – 6,0 ms"]);
        assert_eq!(lines[4].detail, "1 de 4 perguntas");
        let mut dead = Pace::default();
        dead.add(None);
        assert_eq!(dead.lines().len(), 1);
    }

    #[test]
    fn o_pedido_da_raiz() {
        assert_eq!(root_question(0x1234)[..6], [0x12, 0x34, 1, 0, 0, 1]);
        assert_eq!([root_answer(0x1234, &[0x12, 0x34, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]), root_answer(0x1234, &[0x12, 0x35, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]), root_answer(0x1234, &root_question(0x1234))], [true, false, false]);
        // Recusado (5): respondeu, mas não resolve.
        assert!(!root_answer(1, &[0, 1, 0x81, 0x85, 0, 1, 0, 0, 0, 0, 0, 0]));
        assert_eq!([hops(64), hops(57), hops(118), hops(255), hops(250)], [0, 7, 10, 0, 5]);
        let mut pace = Pace::default();
        pace.add(Some(14.0));
        pace.add(None);
        assert_eq!(pace.names(), [line("Resolve nomes em", "Sem resposta", "em média, 14,0 ms; ficaram sem resposta 1 de 2 perguntas")]);
    }

    #[test]
    fn a_linha_dsl() {
        let xml = "<NewStatus>Up</NewStatus><NewDownstreamCurrRate>51392</NewDownstreamCurrRate><NewUpstreamCurrRate>10047</NewUpstreamCurrRate><NewDownstreamNoiseMargin>90</NewDownstreamNoiseMargin><NewUpstreamNoiseMargin>80</NewUpstreamNoiseMargin>";
        let lines = facts(ROUTER, "", dsl(xml));
        assert_eq!(lines.iter().map(|(_, _, l)| l.item.as_str()).collect::<Vec<_>>(), ["Linha DSL", "Taxa da linha DSL", "Margem sobre o ruído"]);
        assert_eq!((lines[2].2.value.as_str(), lines[2].2.detail.as_str()), ("9,0 dB", "8,0 dB no envio"));
    }

    #[test]
    fn so_o_proprio_roteador() {
        let router = Ipv4Addr::new(192, 168, 0, 1);
        assert_eq!(own_address("http://192.168.0.1:5000/a/b.xml", router), Some((5000, "/a/b.xml".to_string())));
        assert_eq!(own_address("http://192.168.0.1", router), Some((80, "/".to_string())));
        assert_eq!([own_address("http://10.0.0.9/x", router), own_address("https://192.168.0.1/x", router), own_address("http://site.com/x", router)], [None, None, None]);
    }

    #[test]
    fn as_respostas_do_roteador() {
        assert_eq!(public_address(&[0, 128, 0, 0, 0, 0, 0, 60, 8, 8, 4, 4]), Some((Ipv4Addr::new(8, 8, 4, 4), 60)));
        assert_eq!(public_address(&[0, 128, 0, 3, 0, 0, 0, 60, 8, 8, 4, 4]), None);
        let xml = "<root><modelName>A &amp; B</modelName><service><serviceType>urn:x:WANIPConnection:1</serviceType><controlURL>/ctl</controlURL></service></root>";
        assert_eq!((tag(xml, "modelName"), tag(xml, "nada")), ("A & B".to_string(), String::new()));
        assert_eq!(services(xml), [("urn:x:WANIPConnection:1".to_string(), "/ctl".to_string())]);
        let entry = "<NewExternalPort>80</NewExternalPort><NewProtocol>TCP</NewProtocol><NewInternalPort>8080</NewInternalPort><NewInternalClient>10.0.0.3</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>web</NewPortMappingDescription>";
        assert_eq!(mapping(entry), Some(line("Porta aberta 80 (TCP)", "10.0.0.3:8080", "web")));
        assert_eq!(mapping("<errorCode>713</errorCode>"), None);
    }
}
