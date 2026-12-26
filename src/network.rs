//! A seção Rede: a ficha de cada placa e o que o Windows sabe das redes em que está.
//!
//! O que muda a cada instante (taxas, contadores) vem das leituras de sempre. O resto é
//! perguntado em threads próprias, e só com a página aberta: numa, o que custa pouco
//! (endereços, rotas, vizinhos, Wi-Fi), de poucos em poucos segundos; noutra, o que
//! demora (WMI, registro de eventos, compartilhamentos), ao abrir, de vez em quando e
//! no F5. Pacotes na rede só mandam as "Respostas", desligadas de fábrica; a procura por
//! redes sem fio, que o Windows faz a pedido, chama os pontos de acesso por perto.

/// Espera uma pergunta ao Windows, por até cinco segundos.
macro_rules! wait {
    ($asked:expr) => {
        $asked.ok().and_then(|pending| {
            for _ in 0..250 {
                // 0 = ainda perguntando; 1 = respondeu.
                match pending.Status().ok()?.0 {
                    0 => std::thread::sleep(std::time::Duration::from_millis(20)),
                    1 => return pending.GetResults().ok(),
                    _ => return None,
                }
            }
            None
        })
    };
}

mod address;
mod bluetooth;
mod card;
mod mobile;
mod replies;
mod services;
mod system;
mod usage;
mod wifi;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use crate::metrics::Metrics;
use crate::netinfo::Adapter;
use crate::perf::{NetView, bit_rate, bytes, link_speed, net_bits, thousands};
use crate::sections::{Data, Row};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    item: String,
    value: String,
    detail: String,
}

fn line(item: impl Into<String>, value: impl ToString, detail: impl Into<String>) -> Line {
    Line { item: item.into(), value: value.to_string(), detail: detail.into() }
}

fn yes_no(on: bool) -> &'static str {
    if on { "Sim" } else { "Não" }
}

/// O assunto, a parte dele ("" = o próprio assunto) e a linha.
pub type Entry = (&'static str, String, Line);

/// Junta linhas sob um assunto, sem as que não têm valor.
fn facts(subject: &'static str, part: &str, lines: Vec<Line>) -> Vec<Entry> {
    lines.into_iter().filter(|l| !l.value.is_empty()).map(|l| (subject, part.to_string(), l)).collect()
}

const NOW: &str = "Agora";
const WIFI: &str = "Rede sem fio";
const MOBILE: &str = "Rede celular";
const ACCESS: &str = "Rede e Internet";
const ADDRESSES: &str = "Endereços";
const NAMES: &str = "Nomes (DNS)";
const REPLIES: &str = "Respostas";
const INTERFACE: &str = "Interface";
const LINK: &str = "Enlace";
const RECEIVE: &str = "Recebimento";
const SEND: &str = "Envio";
const USAGE: &str = "Uso de dados";
const ROUTES: &str = "Rotas";
const NEIGHBOURS: &str = "Vizinhos";
const CARD: &str = "Placa e driver";
const SETTINGS: &str = "Configurações do driver";
const COUNTERS: &str = "Contadores da placa";
const BINDINGS: &str = "Itens da conexão";
const NEARBY: &str = "Redes por perto";
const SAVED: &str = "Redes salvas";

/// Os assuntos de uma placa, na ordem.
const SUBJECTS: [&str; 20] = [
    NOW, WIFI, MOBILE, ACCESS, ADDRESSES, NAMES, REPLIES, INTERFACE, LINK, RECEIVE, SEND, USAGE, ROUTES, NEIGHBOURS, CARD, SETTINGS, COUNTERS, BINDINGS, NEARBY, SAVED,
];

const IDENTITY: &str = "Identificação";
const INTERNET: &str = "Internet";
const ROUTER: &str = "Roteador";
const PROXY: &str = "Proxy";
const BLUETOOTH: &str = "Bluetooth";
const PROGRAMS: &str = "Rede por processo";
const QUESTIONS: &str = "Nomes perguntados (DNS)";
const KNOWN: &str = "Redes conhecidas";
const CACHE: &str = "Nomes guardados (DNS)";
const HOSTS: &str = "Arquivo hosts";
const CIPHERED: &str = "DNS cifrado (DoH)";
const RULES: &str = "Servidores de DNS por domínio";
const PORTS: &str = "Portas redirecionadas";
const PROTOCOLS: &str = "Protocolos";
const TCP: &str = "Ajustes do TCP";
const LIBRARY: &str = "Biblioteca de rede (Winsock)";
const SHARES: &str = "Compartilhamentos";
const REMOTE: &str = "VPN e discagem";
const FAULTS: &str = "Falhas registradas";
const NEARBY_NAMES: &str = "Nomes na rede local";
const IP: &str = "Ajustes do IP";
const PATHS: &str = "Caminhos medidos";
const NAT: &str = "Endereços repartidos (NAT)";
const SWITCHES: &str = "Equipes e comutadores virtuais";
const LIMITS: &str = "Limites de velocidade (QoS)";
const HTTP: &str = "Endereços HTTP reservados";
const BITS: &str = "Transferências em segundo plano";

/// Os do computador inteiro.
const SYSTEM_SUBJECTS: [&str; 28] = [
    IDENTITY, INTERNET, ROUTER, PROXY, BLUETOOTH, PROGRAMS, QUESTIONS, USAGE, BITS, PATHS, KNOWN, CACHE, HOSTS, CIPHERED, RULES, NEARBY_NAMES, PORTS, NAT, HTTP, LIMITS, PROTOCOLS, IP, TCP, LIBRARY, SHARES, SWITCHES, REMOTE, FAULTS,
];
/// O nó do que não é de placa nenhuma.
pub const COMPUTER: &str = "Este computador";

pub use address::{own_addresses, physical, range, span};
pub use services::{account, jobs, share_rules};
pub use mobile::strongest;
pub use system::cached_addresses;
pub use wifi::links;

/// O que uma thread trouxe: de cada placa, pelo identificador dela, e do computador.
#[derive(Default)]
struct Sheet {
    cards: HashMap<String, Vec<Entry>>,
    system: Vec<Entry>,
}

impl Sheet {
    fn add(&mut self, cards: Vec<(String, Vec<Entry>)>) {
        for (guid, entries) in cards {
            if guid == COMPUTER {
                self.system.extend(entries);
                continue;
            }
            self.cards.entry(guid.to_uppercase()).or_default().extend(entries);
        }
    }
}

struct Phase {
    sheet: Option<Arc<Sheet>>,
    at: Option<Instant>,
    loading: bool,
}

impl Phase {
    const fn new() -> Self {
        Self { sheet: None, at: None, loading: false }
    }
}

/// As três perguntas: as ligeiras, as demoradas e as que mandam pacotes.
static STATE: [Mutex<Phase>; 3] = [const { Mutex::new(Phase::new()) }; 3];
const EVERY: [Duration; 3] = [Duration::from_secs(3), Duration::from_secs(120), Duration::from_secs(5)];
const GATHER: [fn() -> Sheet; 3] = [quick, slow, replies::gather];

/// Medir as respostas da rede (e perguntar ao roteador): só se a pessoa ligar.
pub const REPLIES_KEY: &str = "net.replies";
/// O nome da opção, igual nas Opções e no menu.
pub const REPLIES_LABEL: &str = "Medir as respostas da rede e do roteador";
static MEASURE: AtomicBool = AtomicBool::new(false);

pub fn measures() -> bool {
    MEASURE.load(Ordering::Relaxed)
}

pub fn set_measure(on: bool) {
    MEASURE.store(on, Ordering::Relaxed);
    let mut phase = state(2);
    phase.at = None;
    if !on {
        phase.sheet = None;
        replies::reset();
    }
}

/// O que se mediu numa placa, na forma de sensor. Com a opção desligada, nada.
pub fn pace(guid: &str) -> Vec<crate::sensors::Reading> {
    use crate::sensors::{Kind, number, words};
    if !measures() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for found in replies::measured(guid).into_iter().filter(|found| found.alive) {
        let (time, lost) = if found.names { (format!("Nomes por {}", found.name), None) } else { (format!("Resposta de {}", found.name), Some(format!("Perdidas para {}", found.name))) };
        let detail = if found.names { "quanto o servidor DNS demora a resolver um nome" } else { "ida e volta de um eco até o roteador ou o servidor DNS" };
        out.push(match found.now {
            Some(ms) => number(time, Kind::Time, ms as f32, detail),
            None => words(time, Kind::Time, "Sem resposta", detail),
        });
        out.extend(lost.map(|name| number(name, Kind::Percent, found.lost as f32, "das perguntas desde que se começou a medir")));
    }
    out
}

/// Mantém as medidas em dia para quem as quer fora da página.
pub fn keep_measuring() {
    if measures() {
        ask(2);
    }
}

fn state(phase: usize) -> std::sync::MutexGuard<'static, Phase> {
    STATE[phase].lock().unwrap_or_else(|poison| poison.into_inner())
}

/// F5: pergunta tudo de novo.
pub fn invalidate() {
    for phase in 0..STATE.len() {
        state(phase).at = None;
    }
}

/// O que já se sabe; se passou da hora, manda perguntar de novo.
fn ask(phase: usize) -> Option<Arc<Sheet>> {
    let mut now = state(phase);
    if !now.loading && now.at.is_none_or(|at| at.elapsed() >= EVERY[phase]) {
        now.loading = true;
        std::thread::spawn(move || {
            // SAFETY: a thread é nossa; sai do COM como entrou.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let sheet = Arc::new(GATHER[phase]());
            if com {
                unsafe { CoUninitialize() };
            }
            let mut now = state(phase);
            // Desligada no meio do caminho, a resposta não interessa mais.
            now.sheet = (phase != 2 || measures()).then_some(sheet);
            (now.at, now.loading) = (Some(Instant::now()), false);
        });
    }
    now.sheet.clone()
}

/// O que custa pouco.
fn quick() -> Sheet {
    let mut sheet = Sheet::default();
    let places = address::places();
    let costs = address::metrics(&places);
    let mut routes = address::routes(|index, v6| costs.get(&(index, v6)).copied().unwrap_or(0));
    routes.extend(address::neighbours());
    let stack = address::stack();
    let names = |found: Vec<u32>| places.iter().filter(|p| found.contains(&p.index)).map(|p| p.name.clone()).collect::<Vec<_>>().join(", ");
    let access = system::access();
    let mut cards = Vec::new();
    for place in &places {
        let mut entries = place.entries.clone();
        entries.extend(routes.iter().filter(|(index, _)| *index == place.index || (*index == place.index_v6 && *index != 0)).map(|(_, entry)| entry.clone()));
        entries.extend(facts(
            INTERFACE,
            "",
            vec![
                line("Por cima dela", names(stack.iter().filter(|(_, low)| *low == place.index).map(|(high, _)| *high).collect()), "interfaces que usam esta"),
                line("Por baixo dela", names(stack.iter().filter(|(high, _)| *high == place.index).map(|(_, low)| *low).collect()), "interfaces que esta usa"),
            ],
        ));
        entries.extend(card::counters(&place.guid));
        cards.push((place.guid.clone(), entries));
    }
    sheet.add(cards);
    sheet.add(access.cards);
    sheet.add(wifi::cards());
    sheet.add(mobile::cards());
    sheet.system.extend(access.system);
    sheet.system.extend(facts(INTERNET, "", wifi::hosted()));
    sheet.system.extend(system::identity());
    sheet.system.extend(system::proxy());
    sheet.system.extend(services::paths());
    sheet.system.extend(system::remote());
    sheet
}

/// O que demora.
fn slow() -> Sheet {
    let mut sheet = Sheet::default();
    // Só o pedido: a lista nova chega na próxima leitura ligeira.
    wifi::listen();
    sheet.add(card::details());
    sheet.add(system::sharing());
    sheet.add(usage::cards());
    sheet.add(wifi::slow_cards());
    sheet.add(mobile::antennas());
    sheet.system.extend(system::names());
    sheet.system.extend(system::rules());
    sheet.system.extend(system::tcp());
    sheet.system.extend(system::library());
    sheet.system.extend(system::shares());
    sheet.system.extend(services::gather());
    sheet.system.extend(bluetooth::gather());
    sheet.system.extend(system::faults());
    sheet
}

/// Uma taxa nas duas unidades, a escolhida nas Opções primeiro.
fn both(rate: f64) -> (String, String) {
    let (b, bits) = (format!("{}/s", bytes(rate)), bit_rate(rate * 8.0));
    if net_bits() { (bits, b) } else { (b, bits) }
}

fn rate(item: &str, value: f64) -> Line {
    let (value, detail) = both(value);
    line(item, value, detail)
}

fn amount(item: impl Into<String>, count: u64) -> Line {
    line(item, bytes(count as f64), format!("{} bytes", thousands(count)))
}

fn speeds(down: u64, up: u64) -> (String, String) {
    match (down, up) {
        (0, 0) => (String::new(), String::new()),
        (down, up) if down == up => (link_speed(down), String::new()),
        (down, up) => (link_speed(down), format!("{} no envio", link_speed(up))),
    }
}

/// O que muda a cada leitura.
fn live(m: &Metrics, a: &Adapter) -> Vec<Entry> {
    let mut out = Vec::new();
    let state = match (a.connected, a.media, a.admin) {
        (true, ..) => "Conectada",
        (_, _, 2) => "Desativada",
        (_, 2, _) => "Desconectada",
        _ => "Parada",
    };
    let oper = match a.oper {
        1 => "",
        3 => "em teste",
        5 => "dormente, esperando um evento",
        6 => "falta o dispositivo",
        7 => "a interface de baixo está parada",
        _ => "",
    };
    let seconds = a.since.elapsed().as_secs().max(1);
    let (speed, detail) = speeds(a.link.1, a.link.0);
    let mut now = vec![line("Estado", state, oper), line("O que a interface assinala", a.states().join(", "), "")];
    if a.connected {
        now.push(line("Velocidade", speed, detail));
    }
    now.push(rate("Recebendo", a.down));
    now.push(rate("Enviando", a.up));
    if let Some((share, receiving)) = a.busiest() {
        now.push(line("Uso do enlace", crate::perf::percent_text(share), if receiving { "no recebimento, o sentido mais cheio" } else { "no envio, o sentido mais cheio" }));
    }
    now.push(line("Fila de saída", format!("{} pacotes", thousands(a.out_queue)), "esperando a vez de sair"));
    // Centésimos de segundo desde a partida do sistema.
    if a.last_change != 0 && m.now != 0 {
        now.push(line("Última mudança de estado", crate::process::local_time(m.now - m.tick as i64 * 10_000 + a.last_change as i64 * 100_000), ""));
    } else if let Some(at) = a.oper_changed {
        now.push(line("Última mudança de estado", crate::process::local_time(at), "vista por este programa"));
    }
    now.push(line("Acompanhada há", address::span(seconds), "por este programa; os picos e as médias contam daí"));
    out.extend(facts(NOW, "", now));
    out.extend(facts(
        INTERFACE,
        "",
        vec![
            line("Dispositivo", &a.description, ""),
            line("Tipo", a.kind, format!("número {} na lista da IANA", a.kind_code)),
            line("Placa física", yes_no(a.hardware), if a.hardware { "" } else { "virtual: feita por um programa" }),
            line("Túnel", a.tunnel_name(), "leva os pacotes por dentro de outra rede"),
            line(
                "Como se liga",
                match a.connection {
                    1 => "Sempre ligada",
                    2 => "Quando o outro lado chama",
                    3 => "Quando alguém precisa dela",
                    _ => "",
                },
                "",
            ),
            line("Endereço físico (MAC)", &a.mac, mac_note(&a.mac)),
            line("Maior pacote (MTU)", format!("{} bytes", thousands(a.mtu as u64)), ""),
            line("Índice", a.index, "o número dela nos comandos do Windows"),
            line("Identificador (GUID)", &a.guid, ""),
        ],
    ));
    for incoming in [true, false] {
        let (c, now, peak, session, packets, most) = if incoming {
            (a.incoming, a.down, a.peak_down, a.session_received, a.packets_down, a.peak_packets.0)
        } else {
            (a.outgoing, a.up, a.peak_up, a.session_sent, a.packets_up, a.peak_packets.1)
        };
        let share = |count: u64| crate::perf::percent_text(count as f64 * 100.0 / (c.unicast_packets + c.other_packets + count).max(1) as f64);
        let mut lines = vec![
            rate("Agora", now),
            rate("Pico", peak),
            rate("Média", session as f64 / seconds as f64),
            amount("Desde que este programa acompanha", session),
            amount("Desde que a interface ligou", c.octets),
            line("Pacotes por segundo", thousands(packets.round() as u64), format!("pico de {}", thousands(most.round() as u64))),
            line("Pacotes para uma máquina só", thousands(c.unicast_packets), "unicast"),
            line("Pacotes para várias", thousands(c.other_packets), "difusão e multidifusão"),
            line("Pacotes descartados", thousands(c.discards), if c.discards > 0 { share(c.discards) } else { String::new() }),
            line("Pacotes com erro", thousands(c.errors), if c.errors > 0 { share(c.errors) } else { String::new() }),
        ];
        if incoming {
            lines.push(line("Pacotes de protocolo desconhecido", thousands(c.unknown_protocols), ""));
        }
        lines.push(amount("Bytes para uma máquina só", c.unicast_octets));
        lines.push(amount("Bytes de multidifusão", c.multicast_octets));
        lines.push(amount("Bytes de difusão", c.broadcast_octets));
        out.extend(facts(if incoming { RECEIVE } else { SEND }, "", lines));
    }
    out
}

fn mac_note(mac: &str) -> &'static str {
    let first = mac.get(..2).and_then(|hex| u8::from_str_radix(hex, 16).ok()).unwrap_or(0);
    if first & 2 != 0 { "inventado pelo Windows ou por um programa, e não de fábrica" } else { "" }
}

/// O que é do computador inteiro e muda a cada leitura.
fn live_system(m: &Metrics) -> Vec<Entry> {
    let mut out = Vec::new();
    out.extend(facts(
        INTERNET,
        "",
        vec![
            rate("Recebendo", m.net_down),
            rate("Enviando", m.net_up),
            line("Pacotes por segundo", thousands((m.net.packets_down + m.net.packets_up).round() as u64), "somadas as placas físicas"),
        ],
    ));
    // Quem trafega agora vem primeiro; depois, quem mais trafegou.
    if crate::etwnet::running() {
        let mut procs: Vec<_> = m.procs.values().filter(|p| p.net_total != [0, 0]).collect();
        let now = |p: &crate::metrics::Proc| p.net[0] + p.net[1];
        procs.sort_by(|a, b| now(b).total_cmp(&now(a)).then_with(|| (b.net_total[0] + b.net_total[1]).cmp(&(a.net_total[0] + a.net_total[1]))));
        if procs.is_empty() {
            out.extend(facts(PROGRAMS, "", vec![line("Nenhum processo", "—", "ninguém trafegou desde que a medição foi ligada")]));
        }
        let pace = |rate: f32| both(rate as f64).0;
        let mut again: HashMap<u32, u64> = HashMap::new();
        for (flow, tally) in crate::etwnet::flows() {
            *again.entry(flow.pid).or_default() += tally.again;
        }
        for p in procs {
            let mut total = format!("recebeu {} e enviou {}", bytes(p.net_total[0] as f64), bytes(p.net_total[1] as f64));
            if let Some(again) = again.get(&p.pid).filter(|again| **again > 0) {
                total = format!("{total} · pacotes repetidos: {}", thousands(*again));
            }
            out.push((PROGRAMS, String::new(), line(format!("{} (PID {})", p.name, p.pid), format!("↓ {}   ↑ {}", pace(p.net[0]), pace(p.net[1])), total)));
        }
        let asked = crate::etwnet::questions();
        if asked.is_empty() {
            out.extend(facts(QUESTIONS, "", vec![line("Nenhum nome", "—", "ninguém perguntou desde que a medição foi ligada")]));
        }
        for question in asked {
            let name = m.procs.get(&question.pid).map_or(String::new(), |p| p.name.clone());
            out.push((QUESTIONS, String::new(), system::asked(&question, &name)));
        }
    } else {
        let off = |item: &str| vec![line(item, "não medida", "liga-se em Opções, aba Rede")];
        out.extend(facts(PROGRAMS, "", off("Rede por processo")));
        out.extend(facts(QUESTIONS, "", off("Nomes que cada programa pergunta")));
    }
    for (title, rows) in &m.net.protocols {
        let two = |v4: u64, v6: u64| (thousands(v4), format!("IPv4 · IPv6: {}", thousands(v6)));
        for (item, v4, v6) in rows {
            let (value, detail) = two(*v4, *v6);
            out.push((PROTOCOLS, title.to_string(), line(*item, value, detail)));
        }
        let find = |label: &str| rows.iter().find(|(item, ..)| *item == label).map(|(_, v4, v6)| (*v4, *v6));
        if let (Some(sent), Some(again)) = (find(crate::netinfo::SENT_SEGMENTS), find(crate::netinfo::REPEATED_SEGMENTS)) {
            let share = |again: u64, sent: u64| if sent > 0 { crate::perf::percent_text(again as f64 * 100.0 / sent as f64) } else { "—".to_string() };
            let detail = format!("IPv4 · IPv6: {}; desde que o computador ligou", share(again.1, sent.1));
            out.push((PROTOCOLS, title.to_string(), line("Parte dos segmentos que se repetiu", share(again.0, sent.0), detail)));
        }
    }
    if !measures() {
        out.extend(facts(ROUTER, "", vec![line("Respostas da rede e do roteador", "não medidas", "ligue nas Ferramentas de rede (botão direito) ou em Opções, aba Rede")]));
    }
    out
}

/// Põe uma ficha na árvore: a parte, o assunto e, se houver, a divisão dele.
fn arrange(data: &mut Data, part: &str, subjects: &[&'static str], sources: &[&[Entry]], icon: impl Fn(&Entry) -> String) {
    for subject in subjects {
        let mut divisions: Vec<&str> = Vec::new();
        for (_, division, _) in sources.iter().flat_map(|entries| entries.iter()).filter(|(of, ..)| of == subject) {
            if !divisions.contains(&division.as_str()) {
                divisions.push(division);
            }
        }
        // As linhas do próprio assunto vêm antes das partes dele.
        divisions.sort_by_key(|division| !division.is_empty());
        for division in divisions {
            let title = if division.is_empty() { format!("{part} — {subject}") } else { format!("{part} — {subject} — {division}") };
            let mut path = vec![part, subject];
            path.extend((!division.is_empty()).then_some(division));
            let group = data.group(title, &path);
            let mut seen: HashMap<&str, usize> = HashMap::new();
            for entry in sources.iter().flat_map(|entries| entries.iter()).filter(|(of, sub, _)| of == subject && sub == division) {
                let l = &entry.2;
                let count = seen.entry(&l.item).or_default();
                *count += 1;
                let key = format!("net|{part}|{subject}|{division}|{}|{count}", l.item);
                data.rows.push(Row { key, cells: vec![l.item.clone(), l.value.clone(), l.detail.clone()], icon: icon(entry), group });
            }
        }
    }
}

/// As pastas que este computador oferece: nome, caminho e detalhe.
pub fn shared_folders() -> Vec<(String, String, String)> {
    system::offered().into_iter().map(|l| (l.item, l.value, l.detail)).collect()
}

/// "Placa — assunto": o assunto.
pub fn subject_of(title: &str) -> String {
    title.split(" — ").nth(1).unwrap_or(title).to_string()
}

/// A placa de uma linha (`None`: ela é do computador).
pub fn card_of(key: &str) -> Option<String> {
    let name = key.strip_prefix("net|")?.split('|').next()?;
    (name != COMPUTER).then(|| name.to_string())
}

/// O processo de uma linha de "Rede por processo".
pub fn pid_of(key: &str) -> Option<u32> {
    let rest = key.strip_prefix("net|")?.split_once(PROGRAMS)?.1;
    rest.rsplit_once("(PID ")?.1.split(')').next()?.parse().ok()
}

/// A lista da página, com as placas que o seletor deixa ver.
pub fn section(m: &Metrics, view: &NetView) -> Data {
    let quick = ask(0);
    let slow = ask(1);
    let replies = measures().then(|| ask(2)).flatten();
    let sheets: Vec<&Sheet> = [&quick, &slow, &replies].into_iter().filter_map(|sheet| sheet.as_deref()).collect();
    let mut data = Data { pending: quick.is_none(), ..Default::default() };
    for a in m.net.adapters.iter().filter(|a| view.lists(a)) {
        let live = live(m, a);
        let guid = a.guid.to_uppercase();
        let mut sources: Vec<&[Entry]> = vec![&live];
        sources.extend(sheets.iter().filter_map(|sheet| sheet.cards.get(&guid)).map(Vec::as_slice));
        arrange(&mut data, &a.name, &SUBJECTS, &sources, |_| String::new());
    }
    if view.lists_computer() {
        let live = live_system(m);
        let mut sources: Vec<&[Entry]> = vec![&live];
        sources.extend(sheets.iter().map(|sheet| sheet.system.as_slice()));
        arrange(&mut data, COMPUTER, &SYSTEM_SUBJECTS, &sources, |(subject, _, l)| {
            if *subject != PROGRAMS {
                return String::new();
            }
            let pid = l.item.rsplit_once("(PID ").and_then(|(_, pid)| pid.trim_end_matches(')').parse::<u32>().ok());
            pid.and_then(|pid| m.procs.get(&pid)).map_or(String::new(), |p| crate::sections::path_of(m, p.pid))
        });
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_arvore_na_ordem_dos_assuntos() {
        let live = facts(RECEIVE, "", vec![line("Agora", "1", ""), line("Vazia", "", "")]);
        let mut sheet = facts(ADDRESSES, "10.0.0.2", vec![line("Tipo", "IPv4", "")]);
        sheet.extend(facts(ADDRESSES, "", vec![line("Gateway", "10.0.0.1", ""), line("Gateway", "10.0.0.9", "")]));
        let mut data = Data::default();
        arrange(&mut data, "Ethernet", &SUBJECTS, &[&live, &sheet], |_| String::new());
        let paths: Vec<String> = (0..data.groups.len()).map(|group| data.path(group).join(">")).collect();
        assert_eq!(paths, ["Ethernet>Endereços", "Ethernet>Endereços>10.0.0.2", "Ethernet>Recebimento"]);
        let keys: std::collections::HashSet<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!((keys.len(), data.rows.len()), (4, 4));
        assert_eq!((data.groups[1].as_str(), subject_of(&data.groups[1])), ("Ethernet — Endereços — 10.0.0.2", ADDRESSES.to_string()));
    }

    #[test]
    fn o_processo_da_linha() {
        let mut data = Data::default();
        arrange(&mut data, COMPUTER, &SYSTEM_SUBJECTS, &[&[(PROGRAMS, String::new(), line("a (b).exe (PID 42)", "", ""))]], |_| String::new());
        assert_eq!(pid_of(&data.rows[0].key), Some(42));
        assert_eq!(pid_of("net|Este computador|Internet||Recebendo|1"), None);
    }

    #[test]
    fn rede_desta_maquina() {
        for (name, gather) in [("ligeiras", quick as fn() -> Sheet), ("demoradas", slow)] {
            let started = Instant::now();
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let sheet = gather();
            println!("== {name}: {} ms", started.elapsed().as_millis());
            for (card, entries) in sheet.cards.iter().map(|(guid, entries)| (guid.as_str(), entries)).chain([(COMPUTER, &sheet.system)]) {
                for (subject, part, l) in entries {
                    println!("{card} | {subject} | {part} | {} = {} ({})", l.item, l.value, l.detail);
                }
            }
        }
    }
}
