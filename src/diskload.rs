//! A carga de cada disco: que parte do tempo ele passou ocupado, o "tempo
//! ativo" do Gerenciador de Tarefas. A velocidade sozinha engana: um disco
//! pode estar no limite movendo poucos MB por segundo, se os pedidos forem
//! pequenos e espalhados.
//!
//! O Windows conta, por disco, o tempo ocioso e o gasto em leituras e em
//! gravações; perguntar não acorda um disco parado. Tudo corre numa thread
//! própria: um disco com defeito pode demorar a responder, e a janela não
//! espera por ele.

use crate::metrics::History;
use crate::sensors::{self, Handle, Track, u32_at, u64_at};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::System::Ioctl::IOCTL_DISK_PERFORMANCE;

/// Discos podem ser ligados e desligados.
const ENUMERATE_EVERY: Duration = Duration::from_secs(30);
/// Quanto o coletor espera pela leitura deste tique; em geral ela leva menos
/// de um milésimo. Quem passar disso entra no tique seguinte.
const PATIENCE: Duration = Duration::from_millis(15);

/// Um disco no último intervalo.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Load {
    /// O número do disco físico.
    pub number: u32,
    /// O caminho do dispositivo: é o que identifica o disco nas escolhas, porque
    /// o número pode mudar de uma partida para outra.
    pub path: String,
    /// As letras das unidades dele ("C: D:") ou "disco 1".
    pub name: String,
    pub model: String,
    /// O tempo ocupado, e a parte dele em que havia leituras e gravações em
    /// andamento (0 a 100). As duas podem correr juntas: não precisam somar o total.
    pub active: f32,
    pub read: f32,
    pub write: f32,
    /// Bytes por segundo lidos e gravados neste disco.
    pub rates: [f32; 2],
    /// Pedidos na fila agora.
    pub queue: u32,
    /// Tempo médio de cada operação, em ms, se houve alguma; e o das leituras e o
    /// das gravações.
    pub latency: Option<f32>,
    pub latencies: [Option<f32>; 2],
    /// Leituras e gravações terminadas por segundo.
    pub operations: [f32; 2],
    /// Bytes lidos e gravados, e pedidos que precisaram ser divididos, desde que o
    /// Windows começou a contar.
    pub totals: [u64; 2],
    pub splits: u32,
}

impl Load {
    /// O mesmo disco, sem medida nenhuma.
    fn identity(&self) -> Load {
        Load { number: self.number, path: self.path.clone(), name: self.name.clone(), model: self.model.clone(), ..Default::default() }
    }

    /// Como o disco aparece numa lista de escolha.
    pub fn label(&self) -> String {
        if self.model.is_empty() { self.name.clone() } else { format!("{} — {}", self.name, self.model) }
    }
}

/// Os contadores acumulados de um disco (`DISK_PERFORMANCE`), tempos em 100 ns.
#[derive(Clone, Copy, Default)]
struct Counters {
    bytes: [u64; 2],
    time: [u64; 2],
    idle: u64,
    count: [u32; 2],
    queue: u32,
    splits: u32,
    /// O relógio do Windows na hora da leitura.
    at: u64,
}

fn parse(d: &[u8]) -> Option<Counters> {
    (d.len() >= 64).then(|| Counters {
        bytes: [u64_at(d, 0), u64_at(d, 8)],
        time: [u64_at(d, 16), u64_at(d, 24)],
        idle: u64_at(d, 32),
        count: [u32_at(d, 40), u32_at(d, 44)],
        queue: u32_at(d, 48),
        splits: u32_at(d, 52),
        at: u64_at(d, 56),
    })
}

/// O que aconteceu entre duas leituras. `None`: contadores que voltaram atrás
/// ou relógio acertado no meio.
fn between(old: &Counters, new: &Counters, elapsed: Duration, last: &Load) -> Option<Load> {
    let span = new.at.checked_sub(old.at).filter(|span| *span > 0)? as f64;
    let real = elapsed.as_secs_f64() * 1e7;
    if span > real * 2.0 + 1e6 || span * 2.0 + 1e6 < real {
        return None;
    }
    let idle = new.idle.checked_sub(old.idle)? as f64;
    let time = [new.time[0].checked_sub(old.time[0])? as f64, new.time[1].checked_sub(old.time[1])? as f64];
    // Contadores de 32 bits: dão a volta.
    let each = [0, 1].map(|i| new.count[i].wrapping_sub(old.count[i]) as f64);
    let operations = each[0] + each[1];
    let wait = |i: usize| (each[i] > 0.0).then(|| (time[i] / each[i] / 1e4) as f32);
    // Nada terminou e nada espera: parado, mesmo que o disco não conte o ócio.
    let quiet = operations == 0.0 && new.queue == 0;
    let active = if quiet { 0.0 } else { (100.0 - idle / span * 100.0).clamp(0.0, 100.0) };
    // O tempo de um pedido só é contado quando ele termina, e pedidos ao mesmo
    // tempo somam mais que o intervalo: nenhum dos dois passa do tempo
    // ocupado, e juntos não ficam abaixo dele.
    let mut parts = time.map(|t| t / span * 100.0);
    let sum = parts[0] + parts[1];
    if sum < active {
        let share = match (sum > 0.0, last.read + last.write > 0.0) {
            (true, _) => parts[0] / sum,
            // Um pedido demorado, ainda em andamento: segue a divisão anterior.
            (false, true) => (last.read / (last.read + last.write)) as f64,
            (false, false) => 0.5,
        };
        parts = [active * share, active * (1.0 - share)];
    }
    let rate = |i: usize| (new.bytes[i].saturating_sub(old.bytes[i]) as f64 / span * 1e7) as f32;
    Some(Load {
        active: active as f32,
        read: parts[0].min(active) as f32,
        write: parts[1].min(active) as f32,
        rates: [rate(0), rate(1)],
        queue: new.queue,
        latencies: [wait(0), wait(1)],
        operations: each.map(|count| (count / span * 1e7) as f32),
        totals: new.bytes,
        splits: new.splits,
        latency: (operations > 0.0).then(|| ((time[0] + time[1]) / operations / 1e4) as f32),
        ..last.identity()
    })
}

// --- A thread de leitura -----------------------------------------------------------------

struct Disk {
    before: Option<(Counters, Instant)>,
    load: Load,
}

#[derive(Default)]
struct Reader {
    disks: Vec<Disk>,
    enumerated: Option<Instant>,
}

impl Reader {
    fn read(&mut self) -> Vec<Load> {
        if self.enumerated.is_none_or(|at| at.elapsed() >= ENUMERATE_EVERY) {
            self.enumerated = Some(Instant::now());
            let mut old = std::mem::take(&mut self.disks);
            for (number, path, letters) in sensors::disks_present() {
                let name = if letters.is_empty() { format!("disco {number}") } else { letters.join(" ") };
                let mut disk = match old.iter().position(|disk| disk.load.path == path) {
                    Some(index) => old.swap_remove(index),
                    None => Disk { before: None, load: Load { model: sensors::disk_model(&path), path, ..Default::default() } },
                };
                (disk.load.number, disk.load.name) = (number, name);
                self.disks.push(disk);
            }
        }
        self.disks.iter_mut().filter_map(Disk::read).collect()
    }
}

impl Disk {
    fn read(&mut self) -> Option<Load> {
        // Aberto e fechado a cada vez: um disco externo com alguém o segurando
        // não poderia ser removido com segurança.
        let now = Handle::open(&self.load.path, 0)?.ask(IOCTL_DISK_PERFORMANCE, &[], 88).and_then(|d| parse(&d))?;
        let at = Instant::now();
        if let Some((before, then)) = self.before.replace((now, at)) {
            self.load = between(&before, &now, at - then, &self.load).unwrap_or_else(|| self.load.identity());
        }
        Some(self.load.clone())
    }
}

/// A última leitura.
static LATEST: Mutex<Vec<Load>> = Mutex::new(Vec::new());

// --- O que o coletor guarda ----------------------------------------------------------------

pub struct Meter {
    pub disks: Vec<Load>,
    /// A carga de cada disco, para o gráfico da página Performance.
    pub tracks: Vec<Track>,
    /// O disco mais ocupado de cada tique: carga total, em leituras e em gravações.
    pub hist: [History; 3],
    /// De cada disco, pelo caminho: carga em leituras e em gravações, bytes
    /// lidos e gravados por segundo, carga total, tempo por operação, fila e operações por segundo.
    own: HashMap<String, [History; 8]>,
    /// Todos os discos: bytes lidos e gravados por segundo, e o maior tempo por operação.
    pub total: [History; 3],
    worker: Option<(Sender<()>, Receiver<Vec<Load>>)>,
    /// Um pedido ainda sem resposta.
    pending: bool,
}

impl Meter {
    pub fn new() -> Self {
        Self { disks: Vec::new(), tracks: Vec::new(), hist: std::array::from_fn(|_| History::new()), own: HashMap::new(), total: std::array::from_fn(|_| History::new()), worker: None, pending: false }
    }

    /// Os discos de agora, para uma lista de escolha aberta antes da primeira
    /// leitura: vale esperar um pouco mais por ela.
    pub fn ensure(&mut self) {
        if self.disks.is_empty() {
            self.read(Duration::from_millis(400));
        }
    }

    /// Pede uma leitura e espera por ela até `patience`.
    fn read(&mut self, patience: Duration) {
        let (ask, answers) = self.worker.get_or_insert_with(|| {
            let (ask, asked) = channel::<()>();
            let (answer, answers) = channel();
            std::thread::spawn(move || {
                let mut reader = Reader::default();
                while asked.recv().is_ok() {
                    if answer.send(reader.read()).is_err() {
                        break;
                    }
                }
            });
            (ask, answers)
        });
        // Com um pedido ainda sem resposta não se empilha outro.
        if !self.pending {
            self.pending = ask.send(()).is_ok();
        }
        if let Ok(disks) = answers.recv_timeout(patience) {
            self.pending = false;
            LATEST.lock().unwrap_or_else(|poison| poison.into_inner()).clone_from(&disks);
            self.disks = disks;
        }
    }

    /// Uma passada do coletor.
    pub fn sample(&mut self) {
        // Se o pedido anterior ficou sem resposta, algum disco está preso: não
        // se espera por ele de novo.
        self.read(if self.pending { Duration::ZERO } else { PATIENCE });
        let (active, read, write) = self.busiest().map_or((0.0, 0.0, 0.0), |disk| (disk.active, disk.read, disk.write));
        for (hist, value) in self.hist.iter_mut().zip([active, read, write]) {
            hist.push(value);
        }
        let sum = |i: usize| self.disks.iter().map(|disk| disk.rates[i]).fold(0.0, |all, rate| all + rate);
        let slowest = self.disks.iter().filter_map(|disk| disk.latency).fold(0.0, f32::max);
        for (hist, value) in self.total.iter_mut().zip([sum(0), sum(1), slowest]) {
            hist.push(value);
        }
        self.own.retain(|path, _| self.disks.iter().any(|disk| disk.path == *path));
        for disk in &self.disks {
            let own = self.own.entry(disk.path.clone()).or_insert_with(|| std::array::from_fn(|_| History::new()));
            for (hist, value) in own.iter_mut().zip([disk.read, disk.write, disk.rates[0], disk.rates[1], disk.active, disk.latency.unwrap_or(0.0), disk.queue as f32, disk.operations[0] + disk.operations[1]]) {
                hist.push(value);
            }
        }
        // A legenda põe os seus dois-pontos depois do nome.
        let now = self.disks.iter().map(|disk| (disk.number.to_string(), disk.name.trim_end_matches(':').to_string(), disk.active)).collect();
        sensors::record(&mut self.tracks, now);
    }

    /// Um disco pelo caminho, com os históricos dele (na ordem de `own`).
    pub fn find(&self, path: &str) -> Option<(&Load, &[History; 8])> {
        Some((self.disks.iter().find(|disk| disk.path == path)?, self.own.get(path)?))
    }

    /// O disco mais ocupado agora. `None`: o Windows não informou nenhum.
    pub fn busiest(&self) -> Option<&Load> {
        self.disks.iter().rev().max_by(|a, b| a.active.total_cmp(&b.active))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 10_000_000;

    /// Um segundo depois de `Counters::default()` com os valores dados (em %).
    fn after(idle: u64, read: u64, write: u64, operations: u32, queue: u32) -> Load {
        let old = Counters { at: 5 * SECOND, ..Default::default() };
        let part = |percent: u64| SECOND / 100 * percent;
        let new = Counters { bytes: [4096, 0], time: [part(read), part(write)], idle: part(idle), count: [operations, 0], queue, splits: 0, at: 6 * SECOND };
        between(&old, &new, Duration::from_secs(1), &Load::default()).unwrap()
    }

    fn near(load: &Load, active: f32, read: f32, write: f32) -> bool {
        (load.active - active).abs() < 0.1 && (load.read - read).abs() < 0.1 && (load.write - write).abs() < 0.1
    }

    #[test]
    fn carga_do_intervalo() {
        assert!(near(&after(100, 0, 0, 0, 0), 0.0, 0.0, 0.0));
        // Um pedido por vez: as partes somam o total.
        assert!(near(&after(40, 45, 15, 10, 0), 60.0, 45.0, 15.0));
        // Muitos ao mesmo tempo: cada parte para no tempo ocupado.
        assert!(near(&after(0, 900, 300, 500, 8), 100.0, 100.0, 100.0));
        // Um pedido longo que ainda não terminou: ocupado, sem tempo contado.
        assert!(near(&after(0, 0, 0, 0, 1), 100.0, 50.0, 50.0));
        // Um disco que não conta o ócio, sem nada a fazer.
        assert!(near(&after(0, 0, 0, 0, 0), 0.0, 0.0, 0.0));
        let load = after(40, 45, 15, 10, 0);
        assert_eq!((load.rates, load.latency), ([4096.0, 0.0], Some(60.0)));
        assert_eq!((load.operations, load.latencies, load.totals), ([10.0, 0.0], [Some(45.0), None], [4096, 0]));
    }

    #[test]
    fn relogio_e_contadores_que_voltam() {
        let (old, second) = (Counters { at: SECOND, idle: SECOND, ..Default::default() }, Duration::from_secs(1));
        let try_with = |at, idle| between(&old, &Counters { at, idle, ..old }, second, &Load::default());
        assert!(try_with(2 * SECOND, 2 * SECOND).is_some());
        assert!(try_with(SECOND, SECOND).is_none());
        assert!(try_with(3600 * SECOND, 2 * SECOND).is_none());
        assert!(try_with(2 * SECOND, 0).is_none());
    }

    #[test]
    fn mais_ocupado() {
        let mut meter = Meter::new();
        assert!(meter.busiest().is_none());
        meter.disks = [(0, 10.0), (1, 80.0), (2, 80.0)].map(|(number, active)| Load { number, active, ..Default::default() }).into();
        // No empate, o primeiro.
        assert_eq!(meter.busiest().unwrap().number, 1);
    }
}
