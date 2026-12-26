//! "Uso por programa": quem usou o processador, a memória, os discos e a rede em cada hora
//! e em cada dia, mesmo com a janela fechada. É a resposta para "quem foi?" depois que o
//! pico passou.
//!
//! Uma leitura dos processos por minuto basta (a cada segundo, se a janela já os lê): soma-se
//! o que cada um consumiu desde a anterior. O que abre e fecha entre duas leituras escapa.
//! Guardam-se as últimas horas uma a uma e os últimos dias um a um, num arquivo ao lado das
//! configurações.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::metrics::Metrics;
use crate::sections::{Data, Row};

/// A opção que liga o registro.
pub const KEY: &str = "history.usage";
pub const LABEL: &str = "Uso de cada programa por hora e por dia (uma leitura por minuto, sempre)";
const FILE: &str = "usage.txt";

const HOURS: usize = 25;
const DAYS: usize = 31;
const MINUTES: usize = 24 * 60;
/// Quantos programas ficam de cada hora e de cada dia, por medida.
const KEPT: usize = 40;
/// Quantos aparecem de cada hora na lista.
const HOURLY: usize = 12;
/// De quantos em quantos segundos os processos são lidos, com ninguém olhando.
const EVERY: u64 = 60;
const SAVE_EVERY: u64 = 600;

/// O que se mede: a posição em `Minute::top`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Measure {
    Cpu,
    Memory,
    Disk,
    Network,
}
const MEASURES: usize = 4;

/// O que um programa (todas as cópias dele) consumiu num período.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Total {
    /// Tempo de processador, em décimos de milésimo de milésimo de segundo (100 ns).
    cpu: u64,
    /// O maior uso (0 a 100), e o minuto dele (contado de 1970).
    peak: f32,
    peak_at: i64,
    memory: u64,
    /// Lidos, gravados, recebidos e enviados.
    bytes: [u64; 4],
    /// Segundos em que esteve aberto.
    open: u64,
}

impl Total {
    fn add(&mut self, other: &Self) {
        self.cpu += other.cpu;
        if other.peak > self.peak {
            (self.peak, self.peak_at) = (other.peak, other.peak_at);
        }
        self.memory = self.memory.max(other.memory);
        self.bytes.iter_mut().zip(other.bytes).for_each(|(sum, more)| *sum += more);
        self.open += other.open;
    }

    fn of(&self, measure: usize) -> u64 {
        match measure {
            0 => self.cpu,
            1 => self.memory,
            2 => self.bytes[0] + self.bytes[1],
            _ => self.bytes[2] + self.bytes[3],
        }
    }
}

/// Uma hora ou um dia: o número dela (horas ou dias desde 1970) e quanto dela foi visto.
#[derive(Clone, Default, PartialEq, Debug)]
struct Span {
    at: i64,
    seen: u64,
    programs: HashMap<usize, Total>,
}

impl Span {
    /// Só os que mais usaram alguma coisa: o resto não responde a nenhuma pergunta.
    fn trim(&mut self) {
        let mut stays = HashSet::new();
        for measure in 0..MEASURES {
            let mut list: Vec<(u64, usize)> = self.programs.iter().map(|(id, total)| (total.of(measure), *id)).filter(|(value, _)| *value > 0).collect();
            list.sort_unstable_by(|a, b| b.cmp(a));
            stays.extend(list.into_iter().take(KEPT).map(|(_, id)| id));
        }
        self.programs.retain(|id, _| stays.contains(id));
    }
}

/// Quem mais usou cada coisa num minuto: o programa e o valor (a parte do processador,
/// os bytes na memória, os bytes por segundo).
struct Minute {
    at: i64,
    top: [Option<(usize, f64)>; MEASURES],
}

/// O último retrato de um processo.
struct Base {
    create: i64,
    program: usize,
    cpu: u64,
    bytes: [u64; 4],
}

#[derive(Default)]
struct Book {
    /// O nome e o arquivo de cada programa.
    programs: Vec<(String, String)>,
    ids: HashMap<String, usize>,
    hours: VecDeque<Span>,
    days: VecDeque<Span>,
    minutes: VecDeque<Minute>,
    /// O minuto em curso: segundos vistos e o que cada um consumiu nele.
    forming: (i64, f64, HashMap<usize, [f64; MEASURES]>),
    bases: HashMap<u32, Base>,
    /// Quando foi a última leitura, e o relógio dela (`Metrics::now`).
    last: Option<(Instant, i64)>,
}

thread_local! {
    static BOOK: RefCell<Book> = RefCell::new(Book::default());
    static ON: Cell<bool> = const { Cell::new(false) };
    static PATH: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static SAVED: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Segundos de 1970 até agora, e o que somar para ter a hora daqui.
fn clock() -> (i64, i64) {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    use windows::Win32::System::Time::SystemTimeToFileTime;
    let seconds = |time| {
        let mut file = FILETIME::default();
        let _ = unsafe { SystemTimeToFileTime(&time, &mut file) };
        (((file.dwHighDateTime as u64) << 32 | file.dwLowDateTime as u64) / 10_000_000) as i64
    };
    let (local, universal) = unsafe { (GetLocalTime(), GetSystemTime()) };
    // Os dois relógios são lidos um depois do outro: arredonda ao minuto.
    let offset = (seconds(local) - seconds(universal)).div_euclid(60) * 60 + if (seconds(local) - seconds(universal)).rem_euclid(60) > 30 { 60 } else { 0 };
    (SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64), offset)
}

pub fn enabled() -> bool {
    ON.get()
}

/// Liga ou desliga. O que já foi guardado fica; desligado, só não cresce.
pub fn set_enabled(on: bool) {
    if !on && ON.get() {
        save();
    }
    ON.set(on);
    BOOK.with_borrow_mut(|book| (book.last, book.bases) = (None, HashMap::new()));
}

/// Na partida: de onde ler, e onde guardar.
pub fn load(folder: Option<PathBuf>) {
    let path = folder.map(|folder| folder.join(FILE));
    if let Some(text) = path.as_ref().and_then(|path| std::fs::read_to_string(path).ok()) {
        BOOK.with_borrow_mut(|book| book.read(&text));
    }
    PATH.with_borrow_mut(|known| *known = path);
}

pub fn save() {
    SAVED.set(Some(Instant::now()));
    let text = BOOK.with_borrow(Book::write);
    PATH.with_borrow(|path| {
        let Some(path) = path else { return };
        // Primeiro ao lado: um desligamento no meio não deixa o arquivo pela metade.
        let beside = path.with_extension("novo");
        if std::fs::write(&beside, text).and_then(|_| std::fs::rename(&beside, path)).is_err() {
            let _ = std::fs::remove_file(&beside);
        }
    });
}

/// Esquece tudo o que foi guardado.
pub fn clear() {
    BOOK.with_borrow_mut(|book| {
        let last = book.last.take();
        let (bases, programs, ids) = (std::mem::take(&mut book.bases), std::mem::take(&mut book.programs), std::mem::take(&mut book.ids));
        *book = Book { last, bases, programs, ids, ..Book::default() };
    });
    save();
}

/// Já passou um minuto da última leitura dos processos?
pub fn due() -> bool {
    ON.get() && BOOK.with_borrow(|book| book.last.as_ref().is_none_or(|(when, _)| when.elapsed().as_secs() >= EVERY))
}

/// Os processos acabaram de ser lidos: soma o que cada um consumiu desde a última vez.
pub fn observe(m: &Metrics) {
    if !ON.get() {
        return;
    }
    let (now, offset) = clock();
    BOOK.with_borrow_mut(|book| {
        // A mesma leitura outra vez.
        if book.last.as_ref().is_some_and(|(_, when)| *when == m.now) {
            return;
        }
        let list = m.procs.values().filter(|p| p.pid != 0).map(|p| Seen {
            pid: p.pid,
            create: p.create,
            name: &p.name,
            cpu: p.cpu_time,
            memory: if p.ended.is_none() { p.own_memory() } else { 0 },
            bytes: [p.io_total[0], p.io_total[1], p.net_total[0], p.net_total[1]],
        });
        let passed = book.last.as_ref().map(|(when, _)| when.elapsed().as_secs_f64());
        let before = book.last.as_ref().map_or(i64::MAX, |(_, when)| *when);
        book.add(list, passed, before, m.core_hist.len().max(1), now, offset);
        book.last = Some((Instant::now(), m.now));
        book.bases.retain(|pid, _| m.procs.contains_key(pid));
    });
    match SAVED.get() {
        None => SAVED.set(Some(Instant::now())),
        Some(when) if when.elapsed().as_secs() >= SAVE_EVERY => save(),
        _ => {}
    }
}

/// Um processo numa leitura.
struct Seen<'a> {
    pid: u32,
    create: i64,
    name: &'a str,
    cpu: u64,
    memory: u64,
    bytes: [u64; 4],
}

impl Book {
    fn id(&mut self, name: &str) -> (usize, bool) {
        let key = name.to_lowercase();
        if let Some(id) = self.ids.get(&key) {
            return (*id, false);
        }
        self.programs.push((name.to_string(), String::new()));
        self.ids.insert(key, self.programs.len() - 1);
        (self.programs.len() - 1, true)
    }

    /// `passed`: segundos desde a leitura anterior, que foi em `before` (no relógio dos
    /// processos). `None`: não houve, e esta só serve de ponto de partida.
    fn add<'a>(&mut self, list: impl Iterator<Item = Seen<'a>>, passed: Option<f64>, before: i64, processors: usize, now: i64, offset: i64) {
        let mut sums: HashMap<usize, Total> = HashMap::new();
        for p in list {
            let known = self.bases.get(&p.pid).filter(|base| base.create == p.create);
            let (id, start) = match known {
                Some(base) => (base.program, Some((base.cpu, base.bytes))),
                None => {
                    let (id, fresh) = self.id(p.name);
                    if fresh || self.programs[id].1.is_empty() {
                        self.programs[id].1 = crate::process::image(p.pid).0.unwrap_or_default();
                    }
                    // O que nasceu depois da última leitura consumiu tudo desde então.
                    (id, (passed.is_some() && p.create > before).then_some((0, [0; 4])))
                }
            };
            self.bases.insert(p.pid, Base { create: p.create, program: id, cpu: p.cpu, bytes: p.bytes });
            let sum = sums.entry(id).or_default();
            sum.memory += p.memory;
            if let Some((cpu, bytes)) = start {
                sum.cpu += p.cpu.saturating_sub(cpu);
                for i in 0..4 {
                    sum.bytes[i] += p.bytes[i].saturating_sub(bytes[i]);
                }
            }
        }
        let Some(passed) = passed.filter(|passed| *passed > 0.2) else { return };
        // Dormindo, o computador não conta como tempo visto.
        let seen = passed.min(2.0 * EVERY as f64);
        let minute = now.div_euclid(60);
        for sum in sums.values_mut() {
            sum.peak = (sum.cpu as f64 / 1e7 / seen / processors as f64 * 100.0).min(100.0) as f32;
            sum.peak_at = minute;
            sum.open = seen.round().max(1.0) as u64;
        }
        for (spans, at, limit) in [(&mut self.hours, now.div_euclid(3600), HOURS), (&mut self.days, (now + offset).div_euclid(86_400), DAYS)] {
            // Um relógio atrasado de volta não apaga nada: soma no que está aberto.
            if spans.back().is_none_or(|last| last.at < at) {
                spans.iter_mut().rev().take(1).for_each(Span::trim);
                spans.push_back(Span { at, ..Span::default() });
            }
            while spans.front().is_some_and(|first| first.at <= at - limit as i64) {
                spans.pop_front();
            }
            if let Some(open) = spans.back_mut() {
                open.seen += seen.round().max(1.0) as u64;
                sums.iter().for_each(|(id, sum)| open.programs.entry(*id).or_default().add(sum));
            }
        }
        if self.forming.0 != minute {
            self.close_minute(processors);
            self.forming = (minute, 0.0, HashMap::new());
        }
        self.forming.1 += seen;
        for (id, sum) in &sums {
            let slot = self.forming.2.entry(*id).or_default();
            slot[0] += sum.cpu as f64 / 1e7;
            slot[1] = slot[1].max(sum.memory as f64);
            slot[2] += (sum.bytes[0] + sum.bytes[1]) as f64;
            slot[3] += (sum.bytes[2] + sum.bytes[3]) as f64;
        }
    }

    fn close_minute(&mut self, processors: usize) {
        let (at, seen, programs) = std::mem::take(&mut self.forming);
        if seen <= 0.0 {
            return;
        }
        let top = std::array::from_fn(|measure| {
            let (id, value) = programs.iter().map(|(id, values)| (*id, values[measure])).max_by(|a, b| a.1.total_cmp(&b.1))?;
            let value = match measure {
                0 => value / seen / processors as f64 * 100.0,
                1 => value,
                _ => value / seen,
            };
            (value > 0.0).then_some((id, value))
        });
        while self.minutes.len() >= MINUTES {
            self.minutes.pop_front();
        }
        self.minutes.push_back(Minute { at, top });
    }

    /// Quem mais usou, no pior minuto entre os dois (de 1970).
    fn leader(&self, measure: Measure, first: i64, last: i64) -> Option<(&str, f64)> {
        let (id, value) = self.minutes.iter().filter(|minute| (first..=last).contains(&minute.at)).filter_map(|minute| minute.top[measure as usize]).max_by(|a, b| a.1.total_cmp(&b.1))?;
        Some((self.programs[id].0.as_str(), value))
    }

    /// O arquivo: uma linha por programa, por período e por total, separadas por tabulação.
    fn write(&self) -> String {
        let used: HashSet<usize> = self.hours.iter().chain(&self.days).flat_map(|span| span.programs.keys().copied()).collect();
        let mut text = String::from("1\n");
        for id in &used {
            let (name, path) = &self.programs[*id];
            let _ = writeln!(text, "p\t{id}\t{name}\t{path}");
        }
        for (mark, spans) in [('h', &self.hours), ('d', &self.days)] {
            for span in spans {
                let mut span = span.clone();
                span.trim();
                let _ = writeln!(text, "{mark}\t{}\t{}", span.at, span.seen);
                for (id, t) in &span.programs {
                    let [read, written, down, up] = t.bytes;
                    let _ = writeln!(text, "t\t{id}\t{}\t{:.2}\t{}\t{}\t{read}\t{written}\t{down}\t{up}\t{}", t.cpu, t.peak, t.peak_at, t.memory, t.open);
                }
            }
        }
        text
    }

    /// O que não se entende fica de fora, sem perder o resto.
    fn read(&mut self, text: &str) {
        let mut lines = text.lines();
        if lines.next() != Some("1") {
            return;
        }
        let mut ids: HashMap<usize, usize> = HashMap::new();
        let mut into: Option<bool> = None;
        for line in lines {
            let parts: Vec<&str> = line.split('\t').collect();
            let number = |at: usize| parts.get(at).and_then(|part| part.parse::<u64>().ok()).unwrap_or(0);
            match parts[0] {
                "p" if parts.len() == 4 && !parts[2].is_empty() => {
                    let (id, _) = self.id(parts[2]);
                    self.programs[id].1 = parts[3].to_string();
                    ids.insert(number(1) as usize, id);
                }
                "h" | "d" if parts.len() == 3 => {
                    into = Some(parts[0] == "h");
                    let spans = if into == Some(true) { &mut self.hours } else { &mut self.days };
                    spans.push_back(Span { at: number(1) as i64, seen: number(2), programs: HashMap::new() });
                }
                "t" if parts.len() == 11 => {
                    let spans = match into {
                        Some(true) => &mut self.hours,
                        Some(false) => &mut self.days,
                        None => continue,
                    };
                    let (Some(span), Some(id)) = (spans.back_mut(), ids.get(&(number(1) as usize))) else { continue };
                    let total = Total {
                        cpu: number(2),
                        peak: parts[3].parse::<f32>().ok().filter(|peak| (0.0..=100.0).contains(peak)).unwrap_or(0.0),
                        peak_at: number(4) as i64,
                        memory: number(5),
                        bytes: [number(6), number(7), number(8), number(9)],
                        open: number(10),
                    };
                    span.programs.insert(*id, total);
                }
                _ => {}
            }
        }
    }
}

/// Quem mais usou aquilo entre `from` e `to` segundos atrás: o nome e quanto.
pub fn leader(measure: Measure, from: u64, to: u64) -> Option<(String, String)> {
    let (now, _) = clock();
    BOOK.with_borrow(|book| {
        let (name, value) = book.leader(measure, (now - from as i64).div_euclid(60), (now - to as i64).div_euclid(60))?;
        let text = match measure {
            Measure::Cpu => format!("{} %", crate::perf::decimal(value, 1)),
            Measure::Memory => crate::perf::bytes(value),
            Measure::Disk | Measure::Network => format!("{}/s", crate::perf::bytes(value)),
        };
        Some((name.to_string(), text))
    })
}

// --- A página -------------------------------------------------------------------------------

/// O primeiro nível da árvore, e o botão do filtro: o período.
pub fn period_of(title: &str) -> String {
    title.split(" — ").next().unwrap_or(title).to_string()
}

const HOUR_BY_HOUR: &str = "Hora a hora";

fn time_text(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

/// "14:05", ou com o dia na frente, se não foi hoje.
fn moment(minute: i64, offset: i64, today: i64) -> String {
    let local = minute * 60 + offset;
    let full = crate::process::local_time((minute * 60 + 11_644_473_600) * 10_000_000);
    let (Some(date), Some(time)) = (full.get(..5), full.get(11..16)) else { return String::new() };
    if local.div_euclid(86_400) == today { time.to_string() } else { format!("{date} {time}") }
}

pub fn section(m: &Metrics) -> Data {
    let mut data = Data::default();
    let (now, offset) = clock();
    let today = (now + offset).div_euclid(86_400);
    let processors = m.core_hist.len().max(1) as f64;
    let measured = crate::etwnet::running();
    if !enabled() {
        data.note = "O registro está desligado: Opções, aba Histórico.".to_string();
    }
    BOOK.with_borrow(|book| {
        let mut push = |title: String, path: &[&str], spans: &[&Span], limit: usize| {
            let mut sums: HashMap<usize, Total> = HashMap::new();
            spans.iter().flat_map(|span| &span.programs).for_each(|(id, total)| sums.entry(*id).or_default().add(total));
            let seen: u64 = spans.iter().map(|span| span.seen).sum();
            let mut list: Vec<(usize, Total)> = sums.into_iter().collect();
            if list.is_empty() {
                return;
            }
            list.sort_by(|a, b| b.1.cpu.cmp(&a.1.cpu).then(b.1.memory.cmp(&a.1.memory)).then(a.0.cmp(&b.0)));
            let group = data.group(title.clone(), path);
            for (id, t) in list.into_iter().take(limit) {
                let (name, file) = &book.programs[id];
                let average = t.cpu as f64 / 1e7 / seen.max(1) as f64 / processors * 100.0;
                let bytes = |value: u64| if value == 0 { String::new() } else { crate::perf::bytes(value as f64) };
                let cells = vec![
                    name.clone(),
                    format!("{} %", crate::perf::decimal(average, 2)),
                    time_text(t.cpu / 10_000_000),
                    format!("{} %", crate::perf::decimal(t.peak as f64, 1)),
                    if t.peak > 0.0 { moment(t.peak_at, offset, today) } else { String::new() },
                    crate::perf::thousands(t.memory / 1024),
                    bytes(t.bytes[0]),
                    bytes(t.bytes[1]),
                    // Sem a medição de rede por processo, zero não quer dizer que não usou.
                    if t.bytes[2] == 0 && !measured { "não informado".to_string() } else { bytes(t.bytes[2]) },
                    if t.bytes[3] == 0 && !measured { "não informado".to_string() } else { bytes(t.bytes[3]) },
                    time_text(t.open),
                    file.clone(),
                ];
                data.rows.push(Row { key: format!("{title}|{name}"), cells, icon: file.clone(), group });
            }
        };
        let hour = now.div_euclid(3600);
        let days = |first: i64, last: i64| book.days.iter().filter(|day| (today - first..=today - last).contains(&day.at)).collect::<Vec<_>>();
        push("Nesta hora".to_string(), &[], &book.hours.iter().filter(|span| span.at == hour).collect::<Vec<_>>(), usize::MAX);
        push("Hoje".to_string(), &[], &days(0, 0), usize::MAX);
        push("Ontem".to_string(), &[], &days(1, 1), usize::MAX);
        // Só com mais de um dia guardado: senão seria a mesma lista outra vez.
        if book.days.len() > 1 {
            push("Últimos 7 dias".to_string(), &[], &days(6, 0), usize::MAX);
        }
        if book.days.iter().any(|day| day.at <= today - 7) {
            push("Últimos 30 dias".to_string(), &[], &days(29, 0), usize::MAX);
        }
        for span in book.hours.iter().rev().filter(|span| span.at != hour) {
            let label = moment(span.at * 60, offset, today);
            push(format!("{HOUR_BY_HOUR} — {label}"), &[HOUR_BY_HOUR, &label], &[span], HOURLY);
        }
    });
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 10_000_000;

    fn seen(pid: u32, create: i64, name: &str, cpu: u64, memory: u64, read: u64) -> Seen<'_> {
        Seen { pid, create, name, cpu: cpu * SECOND, memory, bytes: [read, 0, 0, 0] }
    }

    #[test]
    fn soma_so_o_que_passou_desde_a_ultima() {
        let mut book = Book::default();
        let hour = 500_000 * 3600;
        // A primeira leitura é o ponto de partida: o que veio antes não é desta hora.
        book.add([seen(4_000_000, 1, "a.exe", 100, 10, 5)].into_iter(), None, i64::MAX, 2, hour, 0);
        assert!(book.hours.is_empty());
        // Um segundo processo do mesmo programa nasceu depois dela: entra inteiro.
        book.add([seen(4_000_000, 1, "a.exe", 106, 10, 9), seen(4_000_004, 50, "A.EXE", 6, 7, 1), seen(4_000_008, 2, "velho.exe", 900, 1, 0)].into_iter(), Some(60.0), 10, 2, hour + 60, 0);
        let total = book.hours[0].programs[&0];
        assert_eq!((total.cpu, total.memory, total.bytes[0], total.open), (12 * SECOND, 17, 5, 60));
        assert!((total.peak - 10.0).abs() < 0.01, "12 s em 60, de dois processadores");
        assert_eq!(book.hours[0].programs[&1].cpu, 0, "o que já estava aberto não conta o passado");
        // O mesmo PID, outro processo.
        book.add([seen(4_000_000, 99, "b.exe", 3, 1, 0)].into_iter(), Some(60.0), 60, 2, hour + 120, 0);
        assert_eq!(book.hours[0].programs[&2].cpu, 3 * SECOND);
        assert_eq!(book.leader(Measure::Cpu, hour / 60 + 1, hour / 60 + 1).map(|(name, value)| (name, value.round())), Some(("a.exe", 10.0)));
        assert_eq!(book.leader(Measure::Cpu, hour / 60 + 9, hour / 60 + 20), None);
    }

    #[test]
    fn horas_e_dias_saem_quando_envelhecem() {
        let mut book = Book::default();
        book.add([seen(4_000_000, 1, "a.exe", 0, 1, 0)].into_iter(), None, i64::MAX, 1, 0, 0);
        for hour in 0..24 * 40 {
            book.add([seen(4_000_000, 1, "a.exe", hour + 1, 1, 0)].into_iter(), Some(60.0), 5, 1, hour as i64 * 3600, 0);
        }
        assert_eq!((book.hours.len(), book.days.len()), (HOURS, DAYS));
        assert_eq!(book.days.back().unwrap().programs[&0].cpu, 24 * SECOND);
    }

    #[test]
    fn vai_e_volta_do_arquivo() {
        let mut book = Book::default();
        book.add([seen(4_000_000, 1, "a.exe", 1, 1, 0), seen(4_000_004, 1, "ção.exe", 1, 1, 0)].into_iter(), None, i64::MAX, 1, 7200, 3600);
        book.add([seen(4_000_000, 1, "a.exe", 9, 5, 77), seen(4_000_004, 1, "ção.exe", 2, 6, 0)].into_iter(), Some(60.0), 5, 1, 7260, 3600);
        let mut again = Book::default();
        again.read(&book.write());
        assert_eq!(again.hours.len(), 1);
        let find = |book: &Book, name: &str| book.hours[0].programs[&book.ids[name]];
        assert_eq!((find(&again, "a.exe").cpu, find(&again, "a.exe").bytes[0], find(&again, "ção.exe").memory), (8 * SECOND, 77, 6));
        assert_eq!((again.days.back().unwrap().at, again.hours[0].seen), (0, 60));
        // Um arquivo estragado não derruba nada.
        again.read("1\nt\t9\nh\tx\t\nt\t9\t9\t9\t9\t9\t9\t9\t9\t9\t9\np\t1\n");
        Book::default().read("outra coisa");
    }

    #[test]
    fn so_os_que_importam_ficam() {
        let mut span = Span::default();
        for id in 0..500 {
            span.programs.insert(id, Total { cpu: id as u64, memory: 500 - id as u64, ..Total::default() });
        }
        span.trim();
        assert_eq!(span.programs.len(), 2 * KEPT);
        assert!(span.programs.contains_key(&499) && span.programs.contains_key(&0));
    }

    #[test]
    fn textos() {
        assert_eq!((time_text(59), time_text(61), time_text(7265)), ("59 s".into(), "1 min 1 s".into(), "2 h 1 min".into()));
        assert_eq!((period_of("Hora a hora — 14:00"), period_of("Hoje")), (HOUR_BY_HOUR.to_string(), "Hoje".to_string()));
    }
}
