//! "Uso por programa": quem usou o processador, a memória e os discos em cada hora e em cada
//! dia, mesmo com a janela fechada. É a resposta para "quem foi?" depois que o pico passou.
//!
//! A cada leitura dos processos (uma por minuto, no mínimo) soma-se o que cada um consumiu
//! desde a anterior. O que abre e fecha entre duas leituras escapa. Guardam-se as últimas horas
//! uma a uma e os últimos dias um a um, num arquivo ao lado das configurações.
//!
//! O tempo é o do relógio da parede, em minutos desde 1601.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::cell::Global;
use crate::config;
use crate::pages::{self, Cell, Node, PAGES, Row, USAGE, n, t, valued};
use crate::sys::{Sys, permille, windows};
use crate::text::*;
use crate::win::*;

/// A opção que liga o registro.
pub const KEY: &str = "history.usage";
pub const LABEL: &str = "Uso de cada programa por hora e por dia (uma leitura por minuto, sempre)";

const HOURS: usize = 25;
const DAYS: usize = 31;
const MINUTES: usize = 24 * 60;
const DAY: u32 = 24 * 60;
/// Quantos programas ficam de cada hora e de cada dia, por medida, e quantos aparecem de cada
/// hora na lista.
const KEPT: usize = 25;
const HOURLY: usize = 8;
/// De quanto em quanto os processos são lidos, com ninguém olhando, e o arquivo é gravado.
const EVERY: u32 = 60_000;
const SAVE_EVERY: u32 = 600_000;
const HOUR_BY_HOUR: &str = "Hora a hora";

/// O que se mede: a posição em `Minute::top`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Measure {
    /// Em milésimos da máquina.
    Cpu,
    /// Em KB.
    Memory,
    /// Bytes por segundo, lidos e gravados.
    Disk,
}
const MEASURES: usize = 3;

/// O que um programa (todas as cópias dele) consumiu num período.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Total {
    /// Tempo de processador, em décimos de milésimo de milésimo de segundo (100 ns).
    cpu: u64,
    /// O maior uso, em milésimos, e o minuto dele.
    peak: u32,
    peak_at: u32,
    memory_k: u32,
    /// Lidos e gravados.
    bytes: [u64; 2],
    /// Milésimos de segundo em que esteve aberto.
    open: u64,
}

impl Total {
    fn add(&mut self, other: &Self) {
        self.cpu += other.cpu;
        if other.peak > self.peak {
            (self.peak, self.peak_at) = (other.peak, other.peak_at);
        }
        self.memory_k = self.memory_k.max(other.memory_k);
        self.bytes[0] += other.bytes[0];
        self.bytes[1] += other.bytes[1];
        self.open += other.open;
    }

    fn of(&self, measure: usize) -> u64 {
        match measure {
            0 => self.cpu,
            1 => self.memory_k as u64,
            _ => self.bytes[0] + self.bytes[1],
        }
    }
}

type Programs<V> = Vec<(usize, V)>;

/// A conta do programa `id`, que nasce zerada.
fn slot<V: Default>(list: &mut Programs<V>, id: usize) -> &mut V {
    let at = list.iter().position(|(own, _)| *own == id).unwrap_or_else(|| {
        list.push((id, V::default()));
        list.len() - 1
    });
    &mut list[at].1
}

/// Uma hora ou um dia: o número dele e quantos milésimos de segundo dele foram vistos.
#[derive(Clone, Default, PartialEq, Debug)]
struct Span {
    at: u32,
    seen: u64,
    programs: Programs<Total>,
}

impl Span {
    /// Só os que mais usaram alguma coisa: o resto não responde a nenhuma pergunta.
    fn trim(&mut self) {
        let mut stays: Vec<usize> = Vec::new();
        for measure in 0..MEASURES {
            let mut list: Vec<(u64, usize)> = self.programs.iter().map(|(id, total)| (total.of(measure), *id)).filter(|(value, _)| *value > 0).collect();
            list.sort_unstable_by(|a, b| b.cmp(a));
            stays.extend(list.into_iter().take(KEPT).map(|(_, id)| id));
        }
        self.programs.retain(|(id, _)| stays.contains(id));
    }
}

/// O período `at`, no lugar dele: um relógio acertado para trás não apaga os outros. Os
/// velhos saem e, se ainda são muitos, os mais distantes de agora.
fn span_of(spans: &mut Vec<Span>, at: u32, limit: usize) -> &mut Span {
    if !spans.iter().any(|span| span.at == at) {
        spans.iter_mut().for_each(Span::trim);
        spans.push(Span { at, ..Span::default() });
        spans.sort_by_key(|span| span.at);
        spans.retain(|span| span.at + limit as u32 > at);
        while spans.len() > limit {
            spans.pop();
        }
    }
    let place = spans.iter().position(|span| span.at == at).unwrap_or(0);
    &mut spans[place]
}

type Top = [Option<(usize, u32)>; MEASURES];

/// Quem mais usou cada coisa num minuto.
struct Minute {
    at: u32,
    top: Top,
}

/// O minuto em curso: quanto se viu dele e o que cada um consumiu.
struct Forming {
    at: u32,
    seen: u64,
    programs: Programs<[u64; MEASURES]>,
}

impl Forming {
    fn top(&self, processors: u32) -> Top {
        core::array::from_fn(|measure| {
            let (value, id) = self.programs.iter().map(|(id, values)| (values[measure], *id)).max()?;
            let value = match measure {
                0 => permille(value, self.seen * 10_000 * processors as u64) as u64,
                1 => value,
                _ => value * 1000 / self.seen.max(1),
            };
            (value > 0).then_some((id, value.min(u32::MAX as u64) as u32))
        })
    }
}

/// O último retrato de um processo.
struct Base {
    pid: u32,
    started: u64,
    program: usize,
    cpu: u64,
    bytes: [u64; 2],
}

struct Book {
    on: bool,
    path: String,
    processors: u32,
    /// O nome e o arquivo de cada programa.
    programs: Vec<(String, String)>,
    hours: Vec<Span>,
    days: Vec<Span>,
    minutes: Vec<Minute>,
    forming: Forming,
    /// Quem mais usava o processador em cada uma das últimas leituras: a batida do relógio, o
    /// programa e quanto. Vale mesmo com o registro desligado.
    near: Vec<(u32, usize, u32)>,
    bases: Vec<Base>,
    /// A última leitura: a batida do relógio e a hora (`FILETIME`).
    last: Option<(u32, u64)>,
    saved: Option<u32>,
}

impl Book {
    const fn new() -> Self {
        Self {
            on: false,
            path: String::new(),
            processors: 1,
            programs: Vec::new(),
            hours: Vec::new(),
            days: Vec::new(),
            minutes: Vec::new(),
            forming: Forming { at: 0, seen: 0, programs: Vec::new() },
            near: Vec::new(),
            bases: Vec::new(),
            last: None,
            saved: None,
        }
    }
}

static BOOK: Global<Book> = Global::new(Book::new());

/// O minuto de agora no relógio da parede.
fn minute() -> u32 {
    (file_time(&now()) / 600_000_000) as u32
}

/// Na partida: de onde ler, e onde guardar. `ini` é o arquivo das configurações.
pub fn load(ini: &str) {
    BOOK.with(|book| {
        book.path = config::beside(ini, "usage.txt");
        // Um desligamento no meio da troca deixa só o novo.
        if let Some(bytes) = config::read_file(&book.path).or_else(|| config::read_file(&fresh_name(&book.path))) {
            book.read(&String::from_utf8_lossy(&bytes));
        }
    });
}

fn fresh_name(path: &str) -> String {
    format!("{path}.novo")
}

pub fn save() {
    BOOK.with(|book| {
        if book.on {
            book.save();
        }
    });
}

/// Esquece tudo o que foi guardado.
pub fn clear() {
    BOOK.with(|book| {
        (book.hours, book.days, book.minutes) = Default::default();
        book.forming = Forming { at: 0, seen: 0, programs: Vec::new() };
        book.save();
    });
}

/// Já passou um minuto da última leitura dos processos?
pub fn due(on: bool) -> bool {
    on && BOOK.with(|book| book.last.is_none_or(|(when, _)| unsafe { GetTickCount() }.wrapping_sub(when) >= EVERY))
}

/// Os processos acabaram de ser lidos: soma o que cada um consumiu desde a última vez.
pub fn observe(sys: &Sys, on: bool) {
    let tick = unsafe { GetTickCount() };
    BOOK.with(|book| {
        book.processors = sys.processors.max(1);
        if let Some((cpu, p)) = sys.processes.iter().filter(|p| p.pid != 0).filter_map(|p| Some((p.cpu.filter(|cpu| *cpu > 0)?, p))).max_by_key(|(cpu, _)| *cpu) {
            let id = book.id(&p.name);
            if book.near.len() >= crate::past::NEAR {
                book.near.remove(0);
            }
            book.near.push((tick, id, cpu));
        }
        if book.on != on {
            // O que já foi guardado fica; desligado, só não cresce.
            if book.on {
                book.save();
            }
            (book.on, book.last) = (on, None);
            book.bases.clear();
        }
        if !on {
            return;
        }
        let passed = book.last.map(|(when, _)| tick.wrapping_sub(when));
        // Duas seguidas são a mesma: a próxima conta as duas.
        if passed.is_some_and(|passed| passed < 200) {
            return;
        }
        let list = sys.processes.iter().filter(|p| p.pid != 0).map(|p| Seen {
            pid: p.pid,
            started: p.started,
            name: &p.name,
            path: &p.info.path,
            cpu: p.time.unwrap_or(0),
            memory_k: p.private_k.unwrap_or(p.memory_k),
            bytes: [p.read.unwrap_or(0), p.written.unwrap_or(0)],
        });
        let before = book.last.map_or(u64::MAX, |(_, when)| when);
        book.add(list, passed, before, minute());
        book.last = Some((tick, present()));
        match book.saved {
            None => book.saved = Some(tick),
            Some(when) if tick.wrapping_sub(when) >= SAVE_EVERY => book.save(),
            _ => {}
        }
    });
}

/// Um processo numa leitura.
struct Seen<'a> {
    pid: u32,
    started: u64,
    name: &'a str,
    path: &'a str,
    cpu: u64,
    memory_k: u32,
    bytes: [u64; 2],
}

impl Book {
    fn id(&mut self, name: &str) -> usize {
        self.programs.iter().position(|(own, _)| own.eq_ignore_ascii_case(name)).unwrap_or_else(|| {
            self.programs.push((name.to_string(), String::new()));
            self.programs.len() - 1
        })
    }

    /// `passed`: há quanto foi a leitura anterior, que se fez em `before` (no relógio dos
    /// processos). `None`: não houve, e esta só serve de ponto de partida.
    fn add<'a>(&mut self, list: impl Iterator<Item = Seen<'a>>, passed: Option<u32>, before: u64, minute: u32) {
        let mut sums: Programs<Total> = Vec::new();
        let mut bases = Vec::new();
        for p in list {
            // No 95, 98 e Me não há a hora do início: vale o nome.
            let known = self.bases.iter().find(|base| base.pid == p.pid && base.started == p.started && self.programs[base.program].0 == p.name).map(|base| (base.program, base.cpu, base.bytes));
            let (id, start) = match known {
                Some((id, cpu, bytes)) => (id, Some((cpu, bytes))),
                None => {
                    let id = self.id(p.name);
                    if self.programs[id].1.is_empty() {
                        self.programs[id].1 = p.path.to_string();
                    }
                    // O que nasceu depois da última leitura consumiu tudo desde então.
                    (id, (passed.is_some() && p.started > before).then_some((0, [0; 2])))
                }
            };
            bases.push(Base { pid: p.pid, started: p.started, program: id, cpu: p.cpu, bytes: p.bytes });
            let sum = slot(&mut sums, id);
            sum.memory_k = sum.memory_k.saturating_add(p.memory_k);
            if let Some((cpu, bytes)) = start {
                sum.cpu += p.cpu.saturating_sub(cpu);
                for i in 0..2 {
                    sum.bytes[i] += p.bytes[i].saturating_sub(bytes[i]);
                }
            }
        }
        self.bases = bases;
        // Dormindo, o computador não conta como tempo visto.
        let Some(seen) = passed.map(|passed| passed.min(2 * EVERY) as u64) else { return };
        for (_, sum) in &mut sums {
            (sum.peak, sum.peak_at, sum.open) = (permille(sum.cpu, seen * 10_000 * self.processors as u64), minute, seen);
        }
        for (spans, at, limit) in [(&mut self.hours, minute / 60, HOURS), (&mut self.days, minute / DAY, DAYS)] {
            let open = span_of(spans, at, limit);
            open.seen += seen;
            sums.iter().for_each(|(id, sum)| slot(&mut open.programs, *id).add(sum));
        }
        if self.forming.at != minute {
            if self.forming.seen > 0 {
                if self.minutes.len() >= MINUTES {
                    self.minutes.remove(0);
                }
                self.minutes.push(Minute { at: self.forming.at, top: self.forming.top(self.processors) });
            }
            self.forming = Forming { at: minute, seen: 0, programs: Vec::new() };
        }
        self.forming.seen += seen;
        for (id, sum) in &sums {
            let values = slot(&mut self.forming.programs, *id);
            values[0] += sum.cpu;
            values[1] = values[1].max(sum.memory_k as u64);
            values[2] += sum.bytes[0] + sum.bytes[1];
        }
    }

    /// Quem mais usou, no pior minuto entre os dois.
    fn leader(&self, measure: Measure, first: u32, last: u32) -> Option<(&str, u32)> {
        let now = (self.forming.seen > 0).then(|| (self.forming.at, self.forming.top(self.processors)));
        let all = self.minutes.iter().map(|minute| (minute.at, minute.top)).chain(now);
        let (id, value) = all.filter(|(at, _)| (first..=last).contains(at)).filter_map(|(_, top)| top[measure as usize]).max_by_key(|(_, value)| *value)?;
        Some((self.programs[id].0.as_str(), value))
    }

    fn save(&mut self) {
        self.saved = Some(unsafe { GetTickCount() });
        // Primeiro ao lado: um desligamento no meio não deixa o arquivo pela metade.
        let fresh = fresh_name(&self.path);
        if !self.path.is_empty() && config::write_file(&fresh, self.write().as_bytes()) {
            config::replace(&fresh, &self.path);
        }
    }

    /// O arquivo: uma linha por programa, por período e por total, separadas por tabulação.
    fn write(&self) -> String {
        let mut used: Vec<usize> = Vec::new();
        let mut body = String::new();
        for (mark, spans) in [('h', &self.hours), ('d', &self.days)] {
            for span in spans {
                let mut span = span.clone();
                span.trim();
                body += &format!("{mark}\t{}\t{}\r\n", span.at, span.seen);
                for (id, t) in &span.programs {
                    if !used.contains(id) {
                        used.push(*id);
                    }
                    body += &format!("t\t{id}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\r\n", t.cpu, t.peak, t.peak_at, t.memory_k, t.bytes[0], t.bytes[1], t.open);
                }
            }
        }
        let names: String = used.iter().map(|id| format!("p\t{id}\t{}\t{}\r\n", self.programs[*id].0, self.programs[*id].1)).collect();
        format!("1\r\n{names}{body}")
    }

    /// O que não se entende fica de fora, sem perder o resto.
    fn read(&mut self, text: &str) {
        let mut lines = text.lines();
        if lines.next() != Some("1") {
            return;
        }
        let mut ids: Programs<usize> = Vec::new();
        let mut into: Option<bool> = None;
        for line in lines {
            let parts: Vec<&str> = line.split('\t').collect();
            let long = |at: usize| parts.get(at).and_then(|part| part.parse::<u64>().ok()).unwrap_or(0);
            let short = |at: usize| long(at).min(u32::MAX as u64) as u32;
            match parts[0] {
                "p" if parts.len() == 4 && !parts[2].is_empty() => {
                    let id = self.id(parts[2]);
                    self.programs[id].1 = parts[3].to_string();
                    ids.push((long(1) as usize, id));
                }
                // Um número absurdo viraria uma data que não existe.
                "h" | "d" if parts.len() == 3 && (1..1 << 24).contains(&short(1)) => {
                    into = Some(parts[0] == "h");
                    let spans = if parts[0] == "h" { &mut self.hours } else { &mut self.days };
                    spans.push(Span { at: short(1), seen: long(2), programs: Vec::new() });
                }
                "h" | "d" => into = None,
                "t" if parts.len() == 9 => {
                    let spans = match into {
                        Some(true) => &mut self.hours,
                        Some(false) => &mut self.days,
                        None => continue,
                    };
                    let (Some(span), Some((_, id))) = (spans.last_mut(), ids.iter().find(|(own, _)| *own == long(1) as usize)) else { continue };
                    let total = Total { cpu: long(2), peak: short(3).min(1000), peak_at: short(4), memory_k: short(5), bytes: [long(6), long(7)], open: long(8) };
                    span.programs.push((*id, total));
                }
                _ => {}
            }
        }
    }
}

/// Quem mais usou aquilo há `ago` milésimos de segundo, num ponto que junta `length` deles: o
/// nome e quanto.
pub fn leader(measure: Measure, ago: u64, length: u64, every: u32) -> Option<(String, String)> {
    let seconds = file_time(&now()) / 10_000_000;
    let at = |back: u64| (seconds.saturating_sub(back / 1000) / 60) as u32;
    BOOK.try_with(|book| {
        // Do instante, se os processos foram lidos nele; senão, do minuto (ou dos minutos).
        let exact = (measure == Measure::Cpu && length == 0).then(|| book.near.last().map(|last| last.0)).flatten().and_then(|last| {
            let wanted = last.wrapping_sub(ago as u32);
            let apart = |tick: u32| (tick.wrapping_sub(wanted) as i32).unsigned_abs();
            book.near.iter().min_by_key(|one| apart(one.0)).filter(|one| apart(one.0) <= every / 2 + 200)
        });
        let (name, value) = exact.map(|(_, id, cpu)| (book.programs[*id].0.as_str(), *cpu)).or_else(|| book.leader(measure, at(ago + length), at(ago)))?;
        let text = match measure {
            Measure::Cpu => percent(value),
            Measure::Memory => size((value as u64) << 10),
            Measure::Disk => rate(value as u64, false),
        };
        Some((name.to_string(), text))
    })
    .flatten()
}

// --- A página -------------------------------------------------------------------------------

fn time_text(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

/// "14:05", ou com o dia na frente, se não foi hoje.
fn moment_of(minute: u32, today: u32) -> String {
    let time = format!("{:02}:{:02}", minute / 60 % 24, minute % 60);
    if minute / DAY == today {
        return time;
    }
    let mut parts = [0u16; 8];
    unsafe { FileTimeToSystemTime(&(minute as u64 * 600_000_000), parts.as_mut_ptr()) };
    format!("{} {time}", date(&parts))
}

/// A parte do processador em centésimos de um por cento: a média costuma ser pequena.
fn hundredths(value: u64) -> String {
    format!("{}{}{:02} %", value / 100, region(0xE, ","), value % 100)
}

/// O texto em linhas de até `most` letras, sem partir palavra.
fn wrapped(text: &str, most: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= most => *line += &format!(" {word}"),
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

pub fn rows() -> Vec<Row> {
    BOOK.with(|book| book.rows(minute(), windows().nt, windows().nt && windows().major >= 5))
}

impl Book {
    /// `timed` e `counted`: este Windows conta o tempo de processador e os bytes de cada
    /// processo? O que ele não conta não é zero.
    fn rows(&self, minute: u32, timed: bool, counted: bool) -> Vec<Row> {
        let (columns, today, hour) = (PAGES[USAGE].columns.len(), minute / DAY, minute / 60);
        // No alto e inteiro: a frase não cabe numa linha desta coluna.
        let mut out: Vec<Row> = if self.on { Vec::new() } else { wrapped(&tr("O registro está desligado: Opções, aba Histórico."), 30).into_iter().map(|line| pages::group(line, columns)).collect() };
        let unknown = || Cell { text: tr("não informado"), number: Some(-1) };
        let mut push = |title: String, parent: Option<&str>, spans: &[&Span], limit: usize| {
            let mut sums: Programs<Total> = Vec::new();
            spans.iter().flat_map(|span| &span.programs).for_each(|(id, total)| slot(&mut sums, *id).add(total));
            if sums.is_empty() {
                return;
            }
            let seen = spans.iter().map(|span| span.seen).sum::<u64>().max(1);
            sums.sort_by(|a, b| b.1.cpu.cmp(&a.1.cpu).then(b.1.memory_k.cmp(&a.1.memory_k)).then(a.0.cmp(&b.0)));
            let key = format!("{}|{title}", parent.unwrap_or(""));
            out.push(Row { key: key.clone(), parent: parent.map(String::from), ..pages::group(title, columns) });
            for (id, sum) in sums.into_iter().take(limit) {
                let (name, path) = &self.programs[id];
                let time = |cell: Cell| if timed { cell } else { unknown() };
                let bytes = |value: u64| if !counted { unknown() } else { valued(if value == 0 { String::new() } else { size(value) }, value) };
                let average = sum.cpu / (seen * self.processors as u64).max(1);
                let cells = vec![
                    t(name),
                    time(valued(hundredths(average), average)),
                    time(valued(time_text(sum.cpu / 10_000_000), sum.cpu)),
                    time(valued(percent(sum.peak), sum.peak)),
                    time(if sum.peak > 0 { valued(moment_of(sum.peak_at, today), sum.peak_at) } else { valued(String::new(), 0) }),
                    n(sum.memory_k),
                    bytes(sum.bytes[0]),
                    bytes(sum.bytes[1]),
                    // Nenhum destes Windows conta a rede de cada programa.
                    unknown(),
                    unknown(),
                    valued(time_text(sum.open / 1000), sum.open),
                    t(path),
                ];
                out.push(Row { key: format!("{key}|{name}"), parent: Some(key.clone()), cells, path: path.clone(), ..Row::default() });
            }
        };
        let days = |first: u32, last: u32| self.days.iter().filter(|day| (today.saturating_sub(first)..=today.saturating_sub(last)).contains(&day.at)).collect::<Vec<_>>();
        push(tr("Nesta hora"), None, &self.hours.iter().filter(|span| span.at == hour).collect::<Vec<_>>(), usize::MAX);
        push(tr("Hoje"), None, &days(0, 0), usize::MAX);
        push(tr("Ontem"), None, &days(1, 1), usize::MAX);
        // Só com mais de um dia guardado: senão seria a mesma lista outra vez.
        if self.days.len() > 1 {
            push(tr("Últimos 7 dias"), None, &days(6, 0), usize::MAX);
        }
        if self.days.iter().any(|day| day.at + 7 <= today) {
            push(tr("Últimos 30 dias"), None, &days(29, 0), usize::MAX);
        }
        let past: Vec<&Span> = self.hours.iter().rev().filter(|span| span.at < hour && !span.programs.is_empty()).collect();
        for span in &past {
            push(moment_of(span.at * 60, today), Some(HOUR_BY_HOUR), &[*span], HOURLY);
        }
        if !past.is_empty() {
            let at = out.iter().position(|row| row.parent.as_deref() == Some(HOUR_BY_HOUR)).unwrap_or(0);
            out.insert(at, Row { key: HOUR_BY_HOUR.to_string(), ..pages::group(tr(HOUR_BY_HOUR), columns) });
        }
        if out.is_empty() {
            // A primeira leitura é só o ponto de partida.
            out = pages::message("medindo…", columns);
        }
        debug_assert!(out.iter().all(|row| row.node == Node::Fixed || row.cells.len() == columns));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 10_000_000;
    /// Meio-dia de um dia qualquer.
    const NOON: u32 = 150_000 * DAY + 720;

    fn seen(pid: u32, started: u64, name: &str, cpu: u64, memory_k: u32, read: u64) -> Seen<'_> {
        Seen { pid, started, name, path: "", cpu: cpu * SECOND, memory_k, bytes: [read, 0] }
    }

    #[test]
    fn soma_so_o_que_passou_desde_a_ultima() {
        let mut book = Book { processors: 2, ..Book::new() };
        // A primeira leitura é o ponto de partida: o que veio antes não é desta hora.
        book.add([seen(40, 1, "a.exe", 100, 10, 5)].into_iter(), None, u64::MAX, NOON);
        assert!(book.hours.is_empty());
        // Um segundo processo do mesmo programa nasceu depois dela: entra inteiro.
        book.add([seen(40, 1, "a.exe", 106, 10, 9), seen(44, 50, "A.EXE", 6, 7, 1), seen(48, 2, "velho.exe", 900, 1, 0)].into_iter(), Some(60_000), 10, NOON + 1);
        let total = book.hours[0].programs[0].1;
        assert_eq!((total.cpu, total.memory_k, total.bytes[0], total.open, total.peak), (12 * SECOND, 17, 5, 60_000, 100), "12 s em 60, de dois processadores");
        assert_eq!(book.hours[0].programs[1].1.cpu, 0, "o que já estava aberto não conta o passado");
        // O mesmo PID, outro processo.
        book.add([seen(40, 99, "b.exe", 3, 1, 0)].into_iter(), Some(60_000), 60, NOON + 2);
        assert_eq!(book.hours[0].programs[2].1.cpu, 3 * SECOND);
        assert_eq!(book.leader(Measure::Cpu, NOON + 1, NOON + 1), Some(("a.exe", 100)));
        assert_eq!(book.leader(Measure::Cpu, NOON + 2, NOON + 20), Some(("b.exe", 25)), "o minuto em curso também conta");
        assert_eq!(book.leader(Measure::Cpu, NOON + 9, NOON + 20), None);
    }

    #[test]
    fn leituras_de_meio_segundo_somam_meio_segundo() {
        let mut book = Book { on: true, ..Book::new() };
        for i in 0..=120 {
            book.add([Seen { cpu: i * SECOND / 4, ..seen(40, 1, "a.exe", 0, 1, 0) }].into_iter(), (i > 0).then_some(500), 5, NOON);
        }
        assert_eq!((book.hours[0].seen, book.hours[0].programs[0].1.open), (60_000, 60_000));
        assert_eq!(book.rows(NOON, true, true)[1].cells[1].number, Some(5000), "metade do tempo");
    }

    #[test]
    fn horas_e_dias_saem_quando_envelhecem() {
        let mut book = Book::new();
        for hour in 0..24 * 40u32 {
            book.add([seen(40, 1, "a.exe", hour as u64, 1, 0)].into_iter(), (hour > 0).then_some(60_000), 5, 150_000 * DAY + hour * 60);
        }
        assert_eq!((book.hours.len(), book.days.len()), (HOURS, DAYS));
        assert_eq!(book.days.last().unwrap().programs[0].1.cpu, 24 * SECOND);
        // O relógio acertado para trás abre o lugar dele, sem apagar os outros nem somar neles.
        let last = book.days.last().unwrap().clone();
        book.add([seen(40, 1, "a.exe", 2000, 1, 0)].into_iter(), Some(60_000), 5, 100_000 * DAY);
        assert_eq!((book.days[0].at, book.days.len()), (100_000, DAYS));
        book.add([seen(40, 1, "a.exe", 2001, 1, 0)].into_iter(), Some(60_000), 5, (last.at + 1) * DAY);
        assert!(book.days[0].at > 100_000, "de volta à data certa, o errado envelhece");
    }

    #[test]
    fn vai_e_volta_do_arquivo() {
        let mut book = Book::new();
        book.add([seen(40, 1, "a.exe", 1, 1, 0), seen(44, 1, "ção.exe", 1, 1, 0)].into_iter(), None, u64::MAX, NOON);
        book.add([seen(40, 1, "a.exe", 9, 5, 77), seen(44, 1, "ção.exe", 2, 6, 0)].into_iter(), Some(60_000), 5, NOON + 1);
        let mut again = Book::new();
        again.read(&book.write());
        let find = |book: &Book, name: &str| book.hours[0].programs.iter().find(|(id, _)| book.programs[*id].0 == name).unwrap().1;
        assert_eq!((find(&again, "a.exe"), find(&again, "ção.exe")), (find(&book, "a.exe"), find(&book, "ção.exe")));
        assert_eq!((again.days[0].at, again.hours[0].seen), (150_000, 60_000));
        // Um arquivo estragado não derruba nada.
        let before = again.hours.len();
        again.read("1\nt\t9\nh\tx\t\nt\t9\t9\t9\t9\t9\t9\t9\t9\np\t1\nh\t99999999999\t1\n");
        Book::new().read("outra coisa");
        assert_eq!(again.hours.len(), before);
    }

    #[test]
    fn so_os_que_importam_ficam() {
        let mut span = Span::default();
        span.programs = (0..500).map(|id| (id, Total { cpu: id as u64, memory_k: 500 - id as u32, ..Total::default() })).collect();
        span.trim();
        assert_eq!(span.programs.len(), 2 * KEPT);
        assert!(span.programs.iter().any(|(id, _)| *id == 499) && span.programs.iter().any(|(id, _)| *id == 0));
    }

    #[test]
    fn o_que_nao_se_conta_nao_e_zero() {
        let mut book = Book { on: true, ..Book::new() };
        assert_eq!(book.rows(NOON, true, true).len(), 1);
        for hour in 0..2 {
            book.add([seen(40, 1, "a.exe", 0, 9, 0)].into_iter(), None, u64::MAX, NOON + hour * 60);
            book.add([seen(40, 1, "a.exe", 6, 9, 0)].into_iter(), Some(60_000), 5, NOON + hour * 60);
        }
        let rows = book.rows(NOON + 60, false, false);
        let shape: Vec<(&str, bool)> = rows.iter().map(|row| (row.cells[0].text.as_str(), row.node == Node::Fixed)).collect();
        assert_eq!(shape, [("Nesta hora", true), ("a.exe", false), ("Hoje", true), ("a.exe", false), ("Hora a hora", true), ("12:00", true), ("a.exe", false)]);
        assert!([1, 2, 3, 4, 6, 7, 8, 9].iter().all(|i| rows[1].cells[*i].text == "não informado"));
        assert!(rows.iter().filter_map(|row| row.parent.as_ref()).all(|up| rows.iter().any(|row| row.key == *up)));
        let told = book.rows(NOON + 60, true, true);
        assert_eq!((told[1].cells[1].number, told[1].cells[6].text.as_str(), told[3].cells[2].text.as_str()), (Some(1000), "", "12 s"));
    }

    #[test]
    fn textos() {
        assert_eq!(wrapped("O registro está desligado: Opções, aba Histórico.", 30), ["O registro está desligado:", "Opções, aba Histórico."]);
        assert_eq!((time_text(59), time_text(61), time_text(7265)), ("59 s".into(), "1 min 1 s".into(), "2 h 1 min".into()));
        assert_eq!(moment_of(NOON + 5, 150_000), "12:05");
        assert!(moment_of(NOON + 5, 150_001).ends_with(" 12:05") && moment_of(NOON, 150_001).len() > 8);
    }
}
