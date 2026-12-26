//! A página "Rede": a ficha de cada placa e o que o Windows sabe das redes em que
//! está, como a do programa principal.
//!
//! O que cada Windows conta é muito diferente. A biblioteca de rede dele (iphlpapi)
//! só existe a partir do 98 e do NT 4 com o SP4; no 95, o que há vem do registro, dos
//! contadores do sistema e do Winsock. As perguntas ao driver da placa e à rede sem
//! fio só existem no 2000 e no XP. Nada é gravado, e só as "Respostas" mandam
//! pacotes, com a opção ligada.

mod address;
mod card;
mod replies;
pub(crate) mod router;
mod system;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::disks::{Line, item, line, node, yes_no};
use crate::pages::Row;
use crate::sys::{Adapter, Counter, Sys};
use crate::text::*;
use crate::win::*;

pub use card::{driver_date, signals};
pub use replies::{Job, MEASURE, on as asks, set_measure};
pub(crate) use address::{name_server, number, own, physical, range, range_v6, text_v6};
pub(crate) use router::ask;
pub use system::{Remote, cached_names, close_remote, remote_files};

/// Uma linha e a parte do assunto em que ela fica ("" = o próprio assunto).
type Entry = (String, Line);

/// Sem as linhas que não têm valor.
fn facts(part: &str, lines: Vec<Line>) -> Vec<Entry> {
    lines.into_iter().filter(|l| !l.2.is_empty()).map(|l| (part.to_string(), l)).collect()
}

/// Os pedaços que existem, na mesma linha.
fn joined(parts: &[String]) -> String {
    parts.iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-")
}

const NOW: &str = "Agora";
const WIFI: &str = "Rede sem fio";
const ADDRESSES: &str = "Endereços";
const NAMES: &str = "Nomes (DNS)";
const REPLIES: &str = "Respostas";
const INTERFACE: &str = "Interface";
const LINK: &str = "Enlace";
const RECEIVE: &str = "Recebimento";
const SEND: &str = "Envio";
const ROUTES: &str = "Rotas";
const NEIGHBOURS: &str = "Vizinhos";
const CARD: &str = "Placa e driver";
const SETTINGS: &str = "Configurações do driver";
const COUNTERS: &str = "Contadores da placa";
const NEARBY: &str = "Redes por perto";
const SAVED: &str = "Redes salvas";

/// Os assuntos de uma placa, na ordem do programa principal.
const SUBJECTS: [&str; 16] = [NOW, WIFI, ADDRESSES, NAMES, REPLIES, INTERFACE, LINK, RECEIVE, SEND, ROUTES, NEIGHBOURS, CARD, SETTINGS, COUNTERS, NEARBY, SAVED];

const IDENTITY: &str = "Identificação";
const INTERNET: &str = "Internet";
const PROXY: &str = "Proxy";
const CACHE: &str = "Nomes guardados (DNS)";
const HOSTS: &str = "Arquivo hosts";
const PORTS: &str = "Portas redirecionadas";
const PROTOCOLS: &str = "Protocolos";
const TCP: &str = "Ajustes do TCP";
const PARTS: &str = "Componentes de rede";
const LIBRARY: &str = "Biblioteca de rede (Winsock)";
const ROUTER: &str = "Roteador";
const FIREWALL: &str = "Firewall do Windows";
const SHARES: &str = "Compartilhamentos";
const REMOTE: &str = "VPN e discagem";
const TALLY: &str = "Contadores do Windows";
const FAULTS: &str = "Falhas registradas";

/// Os do computador inteiro.
const SYSTEM_SUBJECTS: [&str; 16] = [IDENTITY, INTERNET, ROUTER, PROXY, CACHE, HOSTS, PORTS, PROTOCOLS, TCP, PARTS, LIBRARY, FIREWALL, SHARES, REMOTE, TALLY, FAULTS];
const COMPUTER: &str = "Este computador";

/// O que se sabe de uma placa, fora o que o contador dela diz.
#[derive(Default, Clone)]
struct Card {
    /// O número dela no Windows; 0 = só o registro a conhece.
    index: u32,
    /// "{4D36E972-…}" no 2000 e no XP, "El90x1" no NT 4.
    id: String,
    name: String,
    gateways: Vec<u32>,
    dns: Vec<u32>,
    entries: Vec<Entry>,
}

#[derive(Default)]
pub struct Network {
    /// O que custa pouco e muda: endereços, rotas, vizinhos, rede sem fio, conexões.
    near: Vec<Card>,
    calls: Vec<Entry>,
    near_at: Option<u32>,
    /// O que quase não muda: driver, registro, compartilhamentos, falhas.
    far: Vec<Card>,
    system: Vec<Entry>,
    far_at: Option<u32>,
    /// Os contadores do 95, 98 e Me: o programa, o nome e o contador.
    tally: Option<Vec<(String, String, Counter)>>,
    tally_at: u32,
    replies: replies::Replies,
}

/// As interfaces e a identificação de cada uma, para perguntar à placa pelo rádio.
pub fn wired() -> Vec<(u32, String)> {
    address::cards().into_iter().map(|card| (card.index, card.id)).collect()
}

const NEAR_MS: u32 = 5_000;
const FAR_MS: u32 = 60_000;

impl Network {
    /// Na próxima vez, pergunta tudo de novo.
    pub fn forget(&mut self) {
        (self.near_at, self.far_at) = (None, None);
    }

    /// Pergunta também fora da página da rede, para quem olha os sensores.
    pub fn keep_measuring(&mut self) {
        if replies::on() {
            self.gather();
            self.measure();
        }
    }

    pub fn latest(&self) -> Vec<replies::Latest> {
        self.replies.latest(&self.near)
    }

    fn gather(&mut self) {
        let now = unsafe { GetTickCount() };
        let due = |at: Option<u32>, every: u32| at.is_none_or(|at| now.wrapping_sub(at) >= every);
        if due(self.near_at, NEAR_MS) {
            self.near = address::cards();
            for card in &mut self.near {
                card.entries.extend(card::radio(&card.id));
                card.entries.extend(card::counters(&card.id));
            }
            self.calls = system::remote();
            self.near_at = Some(now);
        }
        if due(self.far_at, FAR_MS) {
            self.far = card::cards(&self.near);
            self.system = system::all();
            self.far_at = Some(now);
        }
    }

    fn measure(&mut self) -> Vec<(u32, Entry)> {
        self.replies.measure(&self.near)
    }

    /// Os contadores que o 95, o 98 e o Me mantêm da própria rede.
    fn tally(&mut self) -> Vec<Entry> {
        let now = unsafe { GetTickCount() };
        let ms = now.wrapping_sub(self.tally_at);
        self.tally_at = now;
        self.tally.get_or_insert_with(system::tally).iter_mut().filter_map(|(owner, name, counter)| Some((owner.clone(), (TALLY, name.clone(), thousands(counter.read(ms)? as u64), String::new())))).collect()
    }
}

/// Uma taxa nas duas unidades, a escolhida nas Opções primeiro.
fn pace(subject: &'static str, name: &str, bytes: u64, bits: bool) -> Line {
    line(subject, name, rate(bytes, bits), rate(bytes, !bits))
}

fn amount(subject: &'static str, name: &str, bytes: u64) -> Line {
    line(subject, name, size(bytes), format!("{} bytes", thousands(bytes)))
}

fn speed(bits: u32) -> String {
    if bits == 0 { String::new() } else { rate(bits as u64 / 8, true) }
}

/// "2 dias e 3 h", "5 h 20 min", "40 s".
fn span(seconds: u64) -> String {
    let [days, hours, minutes] = [seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60];
    match (days, hours, minutes) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, _) => format!("{minutes} min"),
        (0, ..) => format!("{hours} h {minutes} min"),
        (1, ..) => fill("1 dia e {0} h", &[&hours.to_string()]),
        _ => fill("{0} dias e {1} h", &[&days.to_string(), &hours.to_string()]),
    }
}

fn kind(code: u32) -> &'static str {
    match code {
        6 => "Ethernet",
        9 => "Token Ring",
        15 => "FDDI",
        23 => "PPP (VPN ou discagem)",
        28 => "SLIP",
        71 => "Wi-Fi",
        131 => "Túnel",
        144 => "FireWire",
        _ => "Rede",
    }
}

fn state(adapter: &Adapter) -> &'static str {
    match (adapter.admin, adapter.state) {
        (_, 4 | 5) => "Conectada",
        (false, _) => "Desativada",
        (_, 3) => "Conectando",
        (_, 2) => "Desconectada",
        _ => "Parada",
    }
}

/// O que muda a cada leitura.
fn live(a: &Adapter, ticks: u32, bits: bool) -> Vec<Entry> {
    let mut now = vec![line(NOW, "Estado", tr(state(a)), "")];
    if a.up {
        now.push(line(NOW, "Velocidade", speed(a.speed), ""));
    }
    now.push(pace(NOW, "Recebendo", a.down_rate, bits));
    now.push(pace(NOW, "Enviando", a.up_rate, bits));
    if a.up && a.speed >= 8 {
        let most = a.down_rate.max(a.up_rate);
        now.push(line(NOW, "Uso do enlace", percent(crate::sys::permille(most, a.speed as u64 / 8)), tr("o sentido que está mais cheio")));
    }
    now.push(line(NOW, "Fila de saída", fill("{0} pacotes", &[&thousands(a.queue as u64)]), tr("esperando a vez de sair")));
    if a.changed != 0 {
        now.push(line(NOW, "Última mudança de estado", ago(ticks.wrapping_sub(a.changed.wrapping_mul(10))), ""));
    }
    now.push(line(NOW, "Acompanhada há", span(a.seen.ms / 1000), tr("por este programa; os picos e as médias contam daí")));
    let first = a.mac.get(..2).and_then(|hex| u8::from_str_radix(hex, 16).ok()).unwrap_or(0);
    let made = if first & 2 != 0 { tr("inventado pelo Windows ou por um programa, e não de fábrica") } else { String::new() };
    now.extend([
        line(INTERFACE, "Dispositivo", &a.name, ""),
        line(INTERFACE, "Tipo", tr(kind(a.kind)), fill("número {0} na lista da IANA", &[&a.kind.to_string()])),
        line(INTERFACE, "Endereço físico (MAC)", &a.mac, made),
        line(INTERFACE, "Maior pacote (MTU)", if a.mtu == 0 { String::new() } else { format!("{} bytes", thousands(a.mtu as u64)) }, ""),
        line(INTERFACE, "Índice", a.index, tr("o número dela nos comandos do Windows")),
    ]);
    for (way, subject) in [RECEIVE, SEND].into_iter().enumerate() {
        let (rate, total) = if way == 0 { (a.down_rate, a.received) } else { (a.up_rate, a.sent) };
        let all = a.packets[way][0] as u64 + a.packets[way][1] as u64;
        let share = |value: u32| if value > 0 { percent(crate::sys::permille(value as u64, all + value as u64)) } else { String::new() };
        now.extend([
            pace(subject, "Agora", rate, bits),
            pace(subject, "Pico", a.seen.peak[way], bits),
            pace(subject, "Média", a.seen.bytes[way] * 1000 / a.seen.ms.max(1), bits),
            amount(subject, "Desde que este programa acompanha", a.seen.bytes[way]),
            line(subject, "Desde que a interface ligou", size(total as u64), tr("este contador do Windows volta a zero a cada 4 GB")),
            line(subject, "Pacotes por segundo", thousands(a.seen.pace[way]), fill("pico de {0}", &[&thousands(a.seen.fastest[way])])),
            line(subject, "Pacotes para uma máquina só", thousands(a.packets[way][0] as u64), "unicast"),
            line(subject, "Pacotes para várias", thousands(a.packets[way][1] as u64), tr("difusão e multidifusão")),
            line(subject, "Pacotes descartados", thousands(a.discards[way] as u64), share(a.discards[way])),
            line(subject, "Pacotes com erro", thousands(a.errors[way] as u64), share(a.errors[way])),
        ]);
    }
    now.push(line(RECEIVE, "Pacotes de protocolo desconhecido", thousands(a.unknown as u64), ""));
    facts("", now)
}

/// A data e a hora de tantos milésimos de segundo atrás.
fn ago(ms: u32) -> String {
    let (parts, mut time) = (now(), 0u64);
    if unsafe { SystemTimeToFileTime(parts.as_ptr(), &mut time) } == 0 {
        return String::new();
    }
    let (time, mut parts) = (time.saturating_sub(ms as u64 * 10_000), [0u16; 8]);
    unsafe { FileTimeToSystemTime(&time, parts.as_mut_ptr()) };
    format!("{} {}", date(&parts), clock(&parts))
}

/// Põe uma ficha na árvore: a parte, os assuntos e, se houver, a divisão de cada um.
fn arrange(rows: &mut Vec<Row>, key: &str, title: String, subjects: &[&'static str], entries: &[&Entry]) {
    rows.push(node(key, None, title));
    for &subject in subjects {
        let own: Vec<&&Entry> = entries.iter().filter(|(_, l)| l.0 == subject).collect();
        if own.is_empty() {
            continue;
        }
        let place = format!("{key}|{subject}");
        rows.push(node(&place, Some(key), tr(subject)));
        let mut parts: Vec<&str> = Vec::new();
        for (part, _) in own.iter().copied() {
            if !parts.contains(&part.as_str()) {
                parts.push(part);
            }
        }
        // As linhas do próprio assunto vêm antes das partes dele.
        parts.sort_by_key(|part| !part.is_empty());
        for part in parts {
            let inside = if part.is_empty() { place.clone() } else { format!("{place}|{part}") };
            if !part.is_empty() {
                rows.push(node(&inside, Some(&place), part.to_string()));
            }
            let first = rows.len();
            for (_, l) in own.iter().filter(|(of, _)| of == part) {
                let mut row = item(&inside, l);
                // Dois com o mesmo nome (dois servidores DNS) são duas linhas.
                let twins = rows[first..].iter().filter(|other| other.cells[0].text == l.1).count();
                if twins > 0 {
                    row.key += &format!("|{twins}");
                }
                rows.push(row);
            }
        }
    }
}

pub fn rows(sys: &mut Sys, bits: bool) -> Vec<Row> {
    sys.network.gather();
    let mut computer = Vec::new();
    match sys.net {
        Some((down, up)) => computer.extend(facts("", vec![pace(INTERNET, "Recebendo", down, bits), pace(INTERNET, "Enviando", up, bits)])),
        None => computer.extend(facts("", vec![line(INTERNET, "Tráfego das placas", tr("este Windows não informa"), "")])),
    }
    computer.extend(system::protocols());
    computer.extend(sys.network.tally());
    let ticks = unsafe { GetTickCount() };
    let measured = sys.network.measure();
    if replies::on() {
        computer.extend(sys.network.replies.router.iter().cloned());
    } else {
        computer.extend(facts("", vec![line(ROUTER, "Respostas da rede e do roteador", tr("não medidas"), tr("liga-se em Opções, aba Geral"))]));
    }
    let mut rows = Vec::new();
    let net = &sys.network;
    // As ligadas primeiro.
    for a in sys.adapters.iter().filter(|a| a.up).chain(sys.adapters.iter().filter(|a| !a.up)) {
        let near = net.near.iter().find(|card| card.index == a.index);
        let far = net.far.iter().find(|card| card.index == a.index);
        let now = live(a, ticks, bits);
        let replies = measured.iter().filter(|(index, _)| *index == a.index).map(|(_, entry)| entry);
        let all: Vec<&Entry> = now.iter().chain(near.into_iter().chain(far).flat_map(|card| &card.entries)).chain(replies).collect();
        let name = far.map(|card| card.name.as_str()).filter(|name| !name.is_empty() && *name != a.name);
        let title = name.map_or(a.name.clone(), |name| format!("{name} — {}", a.name));
        arrange(&mut rows, &format!("net{}", a.index), title, &SUBJECTS, &all);
    }
    // As que só o registro conhece: o 95 sem contadores, ou uma placa desligada.
    for (i, card) in net.far.iter().filter(|card| card.index == 0).enumerate() {
        arrange(&mut rows, &format!("card{i}"), card.name.clone(), &SUBJECTS, &card.entries.iter().collect::<Vec<_>>());
    }
    let all: Vec<&Entry> = net.system.iter().chain(&net.calls).chain(&computer).collect();
    arrange(&mut rows, "computer", tr(COMPUTER), &SYSTEM_SUBJECTS, &all);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::Node;

    #[test]
    fn a_arvore_de_uma_placa() {
        let card = Adapter { index: 2, name: "Placa".into(), up: true, state: 5, admin: true, speed: 100_000_000, down_rate: 1_250_000, mac: "02-00".into(), kind: 6, mtu: 1500, errors: [1, 0], packets: [[99, 0], [0, 0]], ..Default::default() };
        let mut entries = live(&card, 50_000, false);
        entries.extend(facts("10.0.0.7", vec![line(ADDRESSES, "Tipo", "IPv4", "")]));
        entries.extend(facts("", vec![line(ADDRESSES, "Gateway", "10.0.0.1", ""), line(ADDRESSES, "Gateway", "10.0.0.2", ""), line(ADDRESSES, "Nada", "", "")]));
        let mut rows = Vec::new();
        arrange(&mut rows, "net2", "Placa".into(), &SUBJECTS, &entries.iter().collect::<Vec<_>>());
        let nodes: Vec<&str> = rows.iter().filter(|r| r.node == Node::Fixed).map(|r| r.cells[0].text.as_str()).collect();
        assert_eq!(nodes, ["Placa", NOW, ADDRESSES, "10.0.0.7", INTERFACE, RECEIVE, SEND]);
        let value = |name: &str| rows.iter().find(|r| r.cells[0].text == name).map_or("", |r| r.cells[1].text.as_str());
        assert_eq!([value("Estado"), value("Uso do enlace"), value("Tipo"), value("Nada")], ["Conectada", &percent(100), "IPv4", ""]);
        assert_eq!(rows.iter().find(|r| r.cells[0].text == "Pacotes com erro").map(|r| r.cells[2].text.clone()), Some(percent(10)));
        for row in &rows {
            assert_eq!(rows.iter().filter(|other| other.key == row.key).count(), 1, "{}", row.key);
            assert!(row.parent.as_ref().is_none_or(|parent| rows.iter().any(|other| other.key == *parent)));
        }
    }

    #[test]
    fn estados_e_prazos() {
        let of = |admin, code| state(&Adapter { admin, state: code, ..Default::default() });
        assert_eq!([of(true, 5), of(true, 2), of(false, 0), of(true, 0)], ["Conectada", "Desconectada", "Desativada", "Parada"]);
        assert_eq!([span(40), span(3700), span(90_000), span(200_000)], ["40 s", "1 h 1 min", "1 dia e 1 h", "2 dias e 7 h"]);
    }

    /// O que esta máquina responde, para conferir no registro do teste.
    #[test]
    fn rede_desta_maquina() {
        let mut sys = Sys::new();
        let rows = rows(&mut sys, false);
        for row in &rows {
            std::println!("{}{} = {} ({})", if row.node == Node::Fixed { "# " } else { "    " }, row.cells[0].text, row.cells[1].text, row.cells[2].text);
            assert_eq!(rows.iter().filter(|other| other.key == row.key).count(), 1, "{}", row.key);
        }
        assert!(rows.iter().any(|row| row.key == "computer"));
    }
}
