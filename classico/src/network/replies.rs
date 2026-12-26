//! As respostas da rede: quanto demoram o roteador e os servidores DNS. É a única
//! parte que manda pacotes, e só com a opção ligada e a página aberta.
//!
//! Quem espera a resposta é outra linha de execução: a janela não para. Uma linha
//! por vez: ela recebe os endereços, responde e acaba. Não toca no que é da janela, nem
//! no idioma.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::*;
use crate::sys::dotted;

/// Medir as respostas da rede (e perguntar ao roteador): só se a pessoa ligar.
pub const MEASURE: &str = "net.replies";
static ON: AtomicBool = AtomicBool::new(false);

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn set_measure(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

const EVERY_MS: u32 = 5_000;
const NAMES_MS: u32 = 15_000;
const ROUTER_MS: u32 = 60_000;
const PATIENCE: u32 = 1000;

/// Um trabalho feito à parte: parado (0), em andamento (1) ou pronto (2). O que ele
/// recebe e devolve só tem um dono em cada um desses momentos.
pub struct Job<T: 'static> {
    state: AtomicU32,
    given: UnsafeCell<Vec<u32>>,
    answer: UnsafeCell<Option<T>>,
    work: fn(&[u32]) -> T,
}

unsafe impl<T> Sync for Job<T> {}

impl<T> Job<T> {
    pub const fn new(work: fn(&[u32]) -> T) -> Self {
        Self { state: AtomicU32::new(0), given: UnsafeCell::new(Vec::new()), answer: UnsafeCell::new(None), work }
    }

    /// Começa, se está parado.
    pub fn start(&'static self, given: Vec<u32>) -> bool {
        if self.state.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            return false;
        }
        unsafe {
            *self.given.get() = given;
            let mut id = 0;
            // 0x10000: ele não precisa do megabyte de costume.
            let thread = CreateThread(0, 0x10000, run::<T>, self as *const Self as usize, 0, &mut id);
            if thread == 0 {
                self.state.store(0, Ordering::Release);
            } else {
                CloseHandle(thread);
            }
            thread != 0
        }
    }

    /// Parado: aceita outro trabalho.
    pub fn idle(&self) -> bool {
        self.state.load(Ordering::Acquire) == 0
    }

    pub fn take(&self) -> Option<T> {
        if self.state.load(Ordering::Acquire) != 2 {
            return None;
        }
        let answer = unsafe { (*self.answer.get()).take() };
        self.state.store(0, Ordering::Release);
        answer
    }
}

unsafe extern "system" fn run<T: 'static>(job: usize) -> u32 {
    unsafe {
        let job = &*(job as *const Job<T>);
        let answer = (job.work)(&*job.given.get());
        *job.answer.get() = Some(answer);
        job.state.store(2, Ordering::Release);
    }
    0
}

static ECHOES: Job<Vec<(u32, Option<u32>)>> = Job::new(|all| all.iter().map(|ip| (*ip, echo(*ip))).collect());
static NAMES_JOB: Job<Vec<(u32, Option<u32>)>> = Job::new(|all| all.iter().map(|ip| (*ip, router::resolve(*ip))).collect());
static ROUTERS: Job<Vec<(u32, Vec<router::Found>)>> = Job::new(|all| all.iter().map(|ip| (*ip, router::sheet(*ip))).collect());

/// Um eco (ping): em quantos décimos de milissegundo voltou.
fn echo(ip: u32) -> Option<u32> {
    let (mut from, mut to, mut second, mut reply) = (0u64, 0u64, 0u64, [0u32; 32]);
    let good = unsafe {
        let handle = IcmpCreateFile();
        if handle == INVALID || handle == 0 {
            return None;
        }
        QueryPerformanceCounter(&mut from);
        let count = IcmpSendEcho(handle, ip, [b'e'; 32].as_ptr(), 32, 0, reply.as_mut_ptr(), 128, PATIENCE);
        QueryPerformanceCounter(&mut to);
        QueryPerformanceFrequency(&mut second);
        IcmpCloseHandle(handle);
        // Depois do endereço, o estado: 0 = respondeu.
        count > 0 && reply[1] == 0
    };
    good.then(|| if second > 0 { (to.saturating_sub(from) * 10_000 / second) as u32 } else { reply[2] * 10 })
}

/// As medidas de um destino desde que a opção foi ligada, em décimos de milissegundo.
#[derive(Default, Clone)]
struct Pace {
    sent: u32,
    lost: u32,
    last: Option<u32>,
    least: u32,
    most: u32,
    sum: u64,
    /// Dezesseis vezes o quanto uma resposta difere da anterior, em média.
    jitter: u32,
}

impl Pace {
    fn add(&mut self, reply: Option<u32>) {
        self.sent += 1;
        match reply {
            None => self.lost += 1,
            Some(took) => {
                self.least = if self.sent - self.lost == 1 { took } else { self.least.min(took) };
                self.most = self.most.max(took);
                self.sum += took as u64;
                if let Some(last) = self.last {
                    self.jitter = self.jitter - self.jitter / 16 + took.abs_diff(last);
                }
            }
        }
        self.last = reply;
    }

    fn lines(&self) -> Vec<Line> {
        let got = self.sent - self.lost;
        let ms = |value: u32| format!("{} ms", tenths(value as u64));
        let mut out = vec![line(REPLIES, "Resposta", self.last.map_or_else(|| tr("Sem resposta"), ms), if got == 0 { tr("nunca respondeu: há aparelhos que ignoram a pergunta") } else { String::new() })];
        if got > 0 {
            out.push(line(REPLIES, "Média", ms((self.sum / got as u64) as u32), ""));
            out.push(line(REPLIES, "Mais rápida e mais lenta", format!("{} – {}", ms(self.least), ms(self.most)), ""));
            out.push(line(REPLIES, "Variação", ms(self.jitter / 16), tr("o que atrapalha chamadas e jogos")));
            out.push(line(REPLIES, "Perdidas", percent(crate::sys::permille(self.lost as u64, self.sent as u64)), fill("{0} de {1} perguntas", &[&self.lost.to_string(), &self.sent.to_string()])));
        }
        out
    }
}

#[derive(Default)]
pub struct Replies {
    paces: Vec<(u32, Pace)>,
    asked: Option<u32>,
    /// Quanto cada servidor DNS demorou para responder a um nome.
    names: Vec<(u32, Option<u32>)>,
    names_asked: Option<u32>,
    routers_asked: Option<u32>,
    pub router: Vec<Entry>,
}

/// A última resposta de um destino: a placa, o endereço, se é o tempo de achar um nome, os
/// décimos de milissegundo (`None` = calou) e quantas se perderam, em milésimos.
pub struct Latest {
    pub card: u32,
    pub address: String,
    pub name: bool,
    pub took: Option<u32>,
    pub lost: u32,
}

impl Replies {
    /// Só os que já responderam alguma vez: há aparelhos que ignoram a pergunta.
    pub fn latest(&self, cards: &[Card]) -> Vec<Latest> {
        let mut out: Vec<Latest> = Vec::new();
        for card in cards.iter().filter(|card| !card.gateways.is_empty()) {
            for ip in card.gateways.iter().chain(card.dns.iter().filter(|ip| !card.gateways.contains(ip))) {
                let latest = |name, took, lost| Latest { card: card.index, address: dotted(*ip), name, took, lost };
                if let Some((_, pace)) = self.paces.iter().find(|(known, pace)| known == ip && pace.sent > pace.lost) {
                    out.push(latest(false, pace.last, crate::sys::permille(pace.lost as u64, pace.sent as u64)));
                }
                if let Some((_, took)) = self.names.iter().find(|(known, took)| known == ip && took.is_some()) {
                    out.push(latest(true, *took, 0));
                }
            }
        }
        out
    }

    /// O que já se mediu, por placa; se passou da hora, manda perguntar de novo.
    pub fn measure(&mut self, cards: &[Card]) -> Vec<(u32, Entry)> {
        // O que ficou pronto depois de desligada a opção não interessa mais.
        let (echoes, routers, names) = (ECHOES.take(), ROUTERS.take(), NAMES_JOB.take());
        if !on() {
            *self = Self::default();
            return Vec::new();
        }
        for (ip, reply) in echoes.unwrap_or_default() {
            let at = self.paces.iter().position(|(known, _)| *known == ip).unwrap_or_else(|| {
                self.paces.push((ip, Pace::default()));
                self.paces.len() - 1
            });
            self.paces[at].1.add(reply);
        }
        if let Some(names) = names {
            self.names = names;
        }
        if let Some(routers) = routers {
            self.router = routers.into_iter().flat_map(|(ip, found)| facts(&dotted(ip), found.iter().map(router::Found::line).collect())).collect();
        }
        // Sem roteador, a placa não leva a lugar nenhum.
        let mut targets: Vec<(u32, u32, &str)> = Vec::new();
        for card in cards.iter().filter(|card| !card.gateways.is_empty()) {
            targets.extend(card.gateways.iter().map(|ip| (card.index, *ip, "Roteador")));
            targets.extend(card.dns.iter().filter(|ip| !card.gateways.contains(ip)).map(|ip| (card.index, *ip, "Servidor DNS")));
        }
        let now = unsafe { GetTickCount() };
        let due = |at: Option<u32>, every: u32| at.is_none_or(|at| now.wrapping_sub(at) >= every);
        let only = |wanted: &dyn Fn(&str) -> bool| {
            let mut all: Vec<u32> = targets.iter().filter(|(.., name)| wanted(name)).map(|(_, ip, _)| *ip).collect();
            all.sort_unstable();
            all.dedup();
            all
        };
        if !targets.is_empty() && due(self.asked, EVERY_MS) {
            self.asked = Some(now);
            ECHOES.start(only(&|_| true));
        }
        let mut servers: Vec<u32> = cards.iter().filter(|card| !card.gateways.is_empty()).flat_map(|card| card.dns.iter().copied()).collect();
        servers.sort_unstable();
        servers.dedup();
        if !servers.is_empty() && due(self.names_asked, NAMES_MS) {
            self.names_asked = Some(now);
            NAMES_JOB.start(servers);
        }
        if !targets.is_empty() && due(self.routers_asked, ROUTER_MS) {
            self.routers_asked = Some(now);
            ROUTERS.start(only(&|name| name == "Roteador"));
        }
        let of = |ip: u32| {
            let mut out = self.paces.iter().find(|(known, _)| *known == ip).map_or(Vec::new(), |(_, pace)| pace.lines());
            if let Some((_, took)) = self.names.iter().find(|(known, _)| *known == ip) {
                // O roteador costuma ser também o servidor DNS: por isso, nome próprio.
                out.push(line(REPLIES, "Tempo para achar um nome", took.map_or_else(|| tr("Sem resposta"), |took| format!("{} ms", tenths(took as u64))), tr("o servidor DNS respondendo quem cuida da raiz da internet")));
            }
            out
        };
        targets.iter().flat_map(|(index, ip, name)| facts(&format!("{}: {}", tr(name), dotted(*ip)), of(*ip)).into_iter().map(|entry| (*index, entry))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_contas_das_respostas() {
        let mut pace = Pace::default();
        for reply in [Some(40), None, Some(20), Some(60)] {
            pace.add(reply);
        }
        let lines = pace.lines();
        assert_eq!(lines.iter().map(|l| l.2.as_str()).collect::<Vec<_>>()[..3], [format!("{} ms", tenths(60)), format!("{} ms", tenths(40)), format!("{} ms – {} ms", tenths(20), tenths(60))]);
        assert_eq!(lines[4].3, "1 de 4 perguntas");
        let mut dead = Pace::default();
        dead.add(None);
        assert_eq!(dead.lines().len(), 1);
    }

    #[test]
    fn um_trabalho_a_parte() {
        static SUM: Job<u32> = Job::new(|all| all.iter().sum());
        assert_eq!(SUM.take(), None);
        SUM.start(vec![1, 2, 3]);
        for _ in 0..500 {
            if let Some(sum) = SUM.take() {
                return assert_eq!(sum, 6);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("não respondeu");
    }

    #[test]
    fn um_eco_desta_maquina() {
        // Pode não haver permissão para o eco: basta não travar nem inventar.
        std::println!("eco: {:?}", echo(super::super::address::number("127.0.0.1")));
    }
}
