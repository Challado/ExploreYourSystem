//! "Uso por programa": quem usou o processador, a memória e os discos em cada hora e em cada
//! dia, mesmo com a janela fechada. É a resposta para "quem foi?" depois que o pico passou.
//!
//! A cada leitura dos processos (uma por minuto, no mínimo) soma-se o que cada um consumiu
//! desde a anterior. O que abre e fecha entre duas leituras escapa. Guardam-se as últimas
//! horas, os últimos dias e os últimos meses num arquivo ao lado das configurações.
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
const MONTHS: usize = 13;
const MINUTES: usize = 24 * 60;
const DAY: u32 = 24 * 60;
/// Quantos programas ficam, por medida, de cada hora, dia e mês que se fechou.
const KEPT: [usize; 3] = [12, 20, 25];
/// Quantos aparecem na lista de cada hora, dia e mês que passou.
const LISTED: usize = 8;
/// Por quantos dias se lembra quando um programa apareceu pela primeira vez.
const REMEMBER: u32 = 400;
/// De quanto em quanto os processos são lidos, com ninguém olhando, e o arquivo é gravado.
const EVERY: u32 = 60_000;
const SAVE_EVERY: u32 = 600_000;
/// Sem teclado nem mouse por mais que isto, em segundos, a pessoa não está mexendo.
const STILL: u64 = 30;
/// Os nós dos períodos que passaram, na ordem de `Book::spans`.
const NODES: [&str; 3] = ["Hora a hora", "Dia a dia", "Mês a mês"];
const EVERYONE: &str = "Todos os programas";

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

/// Os números guardados de cada programa. A ordem é a do arquivo: número novo entra no fim.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Field {
    /// Tempo de processador, em 100 ns.
    Cpu,
    /// O maior uso, em milésimos, e o minuto dele.
    Peak,
    PeakAt,
    /// KB de todas as cópias juntas.
    Memory,
    MemoryAt,
    /// KB vezes segundos: dividido pelo tempo aberto, é a média.
    MemorySum,
    Read,
    Written,
    /// Milésimos de segundo em que esteve aberto.
    Open,
    /// Tempo em modo privilegiado, em 100 ns.
    Kernel,
    /// Milésimos de segundo de disco ocupado que cabem a ele.
    Busy,
    Calls,
    /// Bytes lidos e gravados por segundo, e o minuto.
    Moved,
    MovedAt,
    Faults,
    Switches,
    Threads,
    Handles,
    Copies,
    /// Quantas vezes foi aberto.
    Starts,
    /// Milésimos de segundo com uma janela dele em uso, os com a pessoa mexendo, e quantas vezes.
    Front,
    Active,
    Turns,
    /// O último minuto em que foi visto.
    Last,
}
use Field as F;
const FIELDS: usize = F::Last as usize + 1;

/// Os que não se somam: vale o maior, e às vezes o minuto dele vem junto.
const HIGHEST: [(Field, Option<Field>); 7] = [
    (F::Peak, Some(F::PeakAt)),
    (F::Memory, Some(F::MemoryAt)),
    (F::Moved, Some(F::MovedAt)),
    (F::Threads, None),
    (F::Handles, None),
    (F::Copies, None),
    (F::Last, None),
];

/// O que um programa (todas as cópias dele) consumiu num período.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Total([u64; FIELDS]);

impl Default for Total {
    fn default() -> Self {
        Self([0; FIELDS])
    }
}

impl core::ops::Index<Field> for Total {
    type Output = u64;
    fn index(&self, field: Field) -> &u64 {
        &self.0[field as usize]
    }
}

impl core::ops::IndexMut<Field> for Total {
    fn index_mut(&mut self, field: Field) -> &mut u64 {
        &mut self.0[field as usize]
    }
}

impl Total {
    /// Junta o que veio depois.
    fn add(&mut self, other: &Self) {
        let before = *self;
        self.0.iter_mut().zip(other.0).for_each(|(sum, more)| *sum = sum.saturating_add(more));
        for (field, at) in HIGHEST {
            let later = other[field] > before[field];
            self[field] = before[field].max(other[field]);
            if let Some(at) = at {
                self[at] = if later { other[at] } else { before[at] };
            }
        }
    }

    /// Junta o que aconteceu ao mesmo tempo, noutro programa: os maiores também se somam (é o
    /// teto do conjunto), menos o tempo, que é um só.
    fn join(&mut self, other: &Self) {
        let before = *self;
        self.0.iter_mut().zip(other.0).for_each(|(sum, more)| *sum = sum.saturating_add(more));
        for field in [F::Open, F::Last, F::PeakAt, F::MemoryAt, F::MovedAt] {
            self[field] = before[field].max(other[field]);
        }
        self[F::Peak] = self[F::Peak].min(1000);
    }

    /// Por que se escolhe quem fica guardado.
    fn weights(&self) -> [u64; MEASURES + 1] {
        [self[F::Cpu], self[F::Memory], self[F::Read] + self[F::Written], self[F::Front]]
    }

    /// Sem os zeros do fim.
    fn text(&self) -> String {
        let used = self.0.iter().rposition(|value| *value != 0).map_or(0, |last| last + 1);
        self.0[..used].iter().map(|value| value.to_string()).collect::<Vec<_>>().join("\t")
    }

    fn parse(parts: &[&str]) -> Self {
        let mut total = Self::default();
        total.0.iter_mut().zip(parts).for_each(|(value, part)| *value = part.parse().unwrap_or(0));
        total[F::Peak] = total[F::Peak].min(1000);
        // Um número absurdo viraria uma data que não existe.
        for at in HIGHEST.iter().filter_map(|(_, at)| *at).chain([F::Last]) {
            total[at] = total[at].min(MOST_MINUTES);
        }
        total
    }
}

/// Uns três mil anos.
const MOST_MINUTES: u64 = 1 << 30;

type Programs<V> = Vec<(usize, V)>;

/// A conta do programa `id`, que nasce zerada.
fn slot<V: Default>(list: &mut Programs<V>, id: usize) -> &mut V {
    let at = list.iter().position(|(own, _)| *own == id).unwrap_or_else(|| {
        list.push((id, V::default()));
        list.len() - 1
    });
    &mut list[at].1
}

/// Uma hora, um dia ou um mês: o número dele e quantos milésimos de segundo dele foram vistos.
#[derive(Clone, Default, PartialEq, Debug)]
struct Span {
    at: u32,
    seen: u64,
    /// Todos os programas juntos, também os que não ficaram guardados.
    whole: Total,
    programs: Programs<Total>,
}

impl Span {
    /// Só os que mais usaram alguma coisa: o resto não responde a nenhuma pergunta.
    fn trim(&mut self, kept: usize) {
        let mut stays: Vec<usize> = Vec::new();
        for measure in 0..=MEASURES {
            let mut list: Vec<(u64, usize)> = self.programs.iter().map(|(id, total)| (total.weights()[measure], *id)).filter(|(value, _)| *value > 0).collect();
            list.sort_unstable_by(|a, b| b.cmp(a));
            stays.extend(list.into_iter().take(kept).map(|(_, id)| id));
        }
        self.programs.retain(|(id, _)| stays.contains(id));
        self.programs.shrink_to_fit();
    }

    /// O conjunto; do que foi guardado antes de haver um, a soma dos programas.
    fn all(&self) -> Total {
        if self.whole != Total::default() {
            return self.whole;
        }
        let mut whole = Total::default();
        self.programs.iter().for_each(|(_, total)| whole.join(total));
        whole
    }
}

/// O mês de um dia (contado de 1601), contado do ano zero.
fn month_of(day: u32) -> u32 {
    // O ano começa em março: o dia que sobra, de quatro em quatro anos, fica no fim.
    let days = day + 584_694;
    let (era, of_era) = (days / 146_097, days % 146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    (year + era * 400) * 12 + (5 * of_year + 2) / 153 + 2
}

/// O período `at`, no lugar dele: um relógio acertado para trás não apaga os outros. Os
/// velhos saem e, se ainda são muitos, os mais distantes de agora.
fn span_of(spans: &mut Vec<Span>, at: u32, limit: usize, kept: usize) -> &mut Span {
    if !spans.iter().any(|span| span.at == at) {
        spans.iter_mut().for_each(|span| span.trim(kept));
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

/// Os contadores de um processo, que só crescem: os campos que a diferença deles enche.
const COUNTERS: [Field; 7] = [F::Cpu, F::Kernel, F::Read, F::Written, F::Calls, F::Faults, F::Switches];

/// O último retrato de um processo.
struct Base {
    pid: u32,
    started: u64,
    program: usize,
    counters: [u64; COUNTERS.len()],
}

/// Um programa: o nome, o que o arquivo dele diz e os minutos em que foi visto pela primeira e
/// pela última vez.
#[derive(Clone, Default)]
struct Program {
    name: String,
    path: String,
    company: String,
    description: String,
    first: u32,
    last: u32,
}

/// O que não é de um processo só, desde a leitura anterior deles.
struct Around {
    last: Option<u32>,
    /// Milésimos de segundo de disco ocupado; `None` = este Windows não conta.
    busy: Option<u64>,
    /// De cada processo: milésimos com a janela em uso, os com a pessoa mexendo e as vezes.
    front: Vec<(u32, [u64; 3])>,
    before: u32,
}

impl Around {
    const fn new() -> Self {
        Self { last: None, busy: None, front: Vec::new(), before: 0 }
    }
}

struct Book {
    on: bool,
    path: String,
    processors: u32,
    programs: Vec<Program>,
    /// As horas, os dias e os meses.
    spans: [Vec<Span>; 3],
    minutes: Vec<Minute>,
    forming: Forming,
    around: Around,
    /// Quem mais usava o processador em cada uma das últimas leituras: a batida do relógio, o
    /// programa e quanto. Vale mesmo com o registro desligado.
    near: Vec<(u32, usize, u32)>,
    bases: Vec<Base>,
    /// A última leitura: a batida do relógio e a hora (`FILETIME`).
    last: Option<(u32, u64)>,
    saved: Option<u32>,
}

/// As linhas do arquivo que abrem um período, na ordem de `Book::spans`.
const MARKS: [&str; 3] = ["h", "d", "m"];

impl Book {
    const fn new() -> Self {
        Self {
            on: false,
            path: String::new(),
            processors: 1,
            programs: Vec::new(),
            spans: [const { Vec::new() }; 3],
            minutes: Vec::new(),
            forming: Forming { at: 0, seen: 0, programs: Vec::new() },
            around: Around::new(),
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
        (book.spans, book.minutes) = Default::default();
        book.programs.iter_mut().for_each(|program| (program.first, program.last) = (0, 0));
        book.forming = Forming { at: 0, seen: 0, programs: Vec::new() };
        book.save();
    });
}

/// Já passou um minuto da última leitura dos processos?
pub fn due(on: bool) -> bool {
    on && BOOK.with(|book| book.last.is_none_or(|(when, _)| unsafe { GetTickCount() }.wrapping_sub(when) >= EVERY))
}

/// Que parte do tempo o disco mais ocupado de agora passou trabalhando, em milésimos.
fn busiest(sys: &Sys) -> Option<u32> {
    sys.drives.iter().filter_map(|drive| drive.rates.as_ref()?.busy).max()
}

/// A cada tique, com ou sem leitura dos processos: o disco ocupado e a janela em uso.
pub fn pulse(sys: &Sys, on: bool) {
    let (tick, busy) = (unsafe { GetTickCount() }, busiest(sys));
    let pid = if on { crate::windowlist::pid_of(unsafe { GetForegroundWindow() }) } else { 0 };
    let moving = crate::users::idle().is_none_or(|idle| idle <= STILL);
    BOOK.with(|book| {
        let around = &mut book.around;
        // Um tique atrasado (o computador dormiu) não conta além disto.
        let passed = around.last.replace(tick).map_or(0, |last| tick.wrapping_sub(last).min(10_000)) as u64;
        if !on {
            return;
        }
        if let Some(busy) = busy {
            *around.busy.get_or_insert(0) += busy as u64 * passed / 1000;
        }
        if pid != 0 {
            let at = around.front.iter().position(|(own, _)| *own == pid).unwrap_or_else(|| {
                around.front.push((pid, [0; 3]));
                around.front.len() - 1
            });
            let front = &mut around.front[at].1;
            front[0] += passed;
            front[1] += if moving { passed } else { 0 };
            front[2] += (pid != around.before) as u64;
        }
        around.before = pid;
    });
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
            about: [&p.info.path, &p.info.company, &p.info.description],
            counters: [p.time.unwrap_or(0), p.more.kernel, p.read.unwrap_or(0), p.written.unwrap_or(0), p.more.calls.map_or(0, |calls| calls[0] + calls[1]), p.more.faults as u64, p.more.switches as u64],
            memory_k: p.private_k.unwrap_or(p.memory_k),
            threads: p.threads,
            handles: p.handles.unwrap_or(0),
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
#[derive(Default)]
struct Seen<'a> {
    pid: u32,
    started: u64,
    name: &'a str,
    /// O caminho, a empresa e a descrição.
    about: [&'a str; 3],
    counters: [u64; COUNTERS.len()],
    memory_k: u32,
    threads: u32,
    handles: u32,
}

impl Book {
    fn id(&mut self, name: &str) -> usize {
        self.programs.iter().position(|own| own.name.eq_ignore_ascii_case(name)).unwrap_or_else(|| {
            self.programs.push(Program { name: name.to_string(), ..Program::default() });
            self.programs.len() - 1
        })
    }

    /// `passed`: há quanto foi a leitura anterior, que se fez em `before` (no relógio dos
    /// processos). `None`: não houve, e esta só serve de ponto de partida.
    fn add<'a>(&mut self, list: impl Iterator<Item = Seen<'a>>, passed: Option<u32>, before: u64, minute: u32) {
        let mut sums: Programs<Total> = Vec::new();
        let mut bases = Vec::new();
        let (front, busy) = (core::mem::take(&mut self.around.front), self.around.busy.as_mut().map(core::mem::take).unwrap_or(0));
        for p in list {
            // No 95, 98 e Me não há a hora do início: vale o nome.
            let known = self.bases.iter().find(|base| base.pid == p.pid && base.started == p.started && self.programs[base.program].name == p.name).map(|base| (base.program, base.counters));
            // O que nasceu depois da última leitura consumiu tudo desde então.
            let born = known.is_none() && passed.is_some() && p.started > before;
            let (id, start) = match known {
                Some((id, counters)) => (id, Some(counters)),
                None => {
                    let id = self.id(p.name);
                    let program = &mut self.programs[id];
                    for (own, told) in [&mut program.path, &mut program.company, &mut program.description].into_iter().zip(p.about) {
                        if own.is_empty() {
                            *own = told.replace(['\t', '\r', '\n'], " ");
                        }
                    }
                    (id, born.then(Default::default))
                }
            };
            bases.push(Base { pid: p.pid, started: p.started, program: id, counters: p.counters });
            let sum = slot(&mut sums, id);
            sum[F::Memory] += p.memory_k as u64;
            sum[F::Threads] += p.threads as u64;
            sum[F::Handles] += p.handles as u64;
            sum[F::Copies] += 1;
            // No 95, 98 e Me quem não estava na leitura anterior também acabou de abrir.
            sum[F::Starts] += (born || known.is_none() && passed.is_some() && p.started == 0) as u64;
            for ((field, now), before) in COUNTERS.into_iter().zip(p.counters).zip(start.unwrap_or(p.counters)) {
                sum[field] += now.saturating_sub(before);
            }
            if let Some((_, front)) = front.iter().find(|(pid, _)| *pid == p.pid) {
                [F::Front, F::Active, F::Turns].into_iter().zip(front).for_each(|(field, value)| sum[field] += *value);
            }
        }
        self.bases = bases;
        // Dormindo, o computador não conta como tempo visto.
        let Some(seen) = passed.map(|passed| passed.min(2 * EVERY) as u64) else { return };
        let mut whole = Total::default();
        sums.iter().for_each(|(_, sum)| whole.join(sum));
        let moved = |total: &Total| total[F::Read] + total[F::Written];
        let everything = moved(&whole);
        for (sum, all) in sums.iter_mut().map(|(_, sum)| (sum, false)).chain([(&mut whole, true)]) {
            sum[F::Peak] = permille(sum[F::Cpu], seen * 10_000 * self.processors as u64) as u64;
            sum[F::MemorySum] = sum[F::Memory] * seen / 1000;
            sum[F::Moved] = moved(sum) * 1000 / seen.max(1);
            // Do disco, a parte de cada um é a do que ele moveu.
            sum[F::Busy] = if all { busy } else { busy * (moved(sum) >> 10) / (everything >> 10).max(1) };
            for at in HIGHEST.iter().filter_map(|(_, at)| *at).chain([F::Last]) {
                sum[at] = minute as u64;
            }
            sum[F::Open] = seen;
        }
        for (id, _) in &sums {
            let program = &mut self.programs[*id];
            if program.first == 0 {
                program.first = minute;
            }
            program.last = minute;
        }
        for (place, (at, limit)) in [(minute / 60, HOURS), (minute / DAY, DAYS), (month_of(minute / DAY), MONTHS)].into_iter().enumerate() {
            let open = span_of(&mut self.spans[place], at, limit, KEPT[place]);
            open.seen += seen;
            open.whole.add(&whole);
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
            values[0] += sum[F::Cpu];
            values[1] = values[1].max(sum[F::Memory]);
            values[2] += moved(sum);
        }
    }

    /// Quem mais usou, no pior minuto entre os dois.
    fn leader(&self, measure: Measure, first: u32, last: u32) -> Option<(&str, u32)> {
        let now = (self.forming.seen > 0).then(|| (self.forming.at, self.forming.top(self.processors)));
        let all = self.minutes.iter().map(|minute| (minute.at, minute.top)).chain(now);
        let (id, value) = all.filter(|(at, _)| (first..=last).contains(at)).filter_map(|(_, top)| top[measure as usize]).max_by_key(|(_, value)| *value)?;
        Some((self.programs[id].name.as_str(), value))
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
        for ((mark, spans), kept) in MARKS.iter().zip(&self.spans).zip(KEPT) {
            for span in spans {
                let mut span = span.clone();
                span.trim(kept);
                body += &format!("{mark}\t{}\t{}\r\nw\t{}\r\n", span.at, span.seen, span.whole.text());
                for (id, total) in &span.programs {
                    if !used.contains(id) {
                        used.push(*id);
                    }
                    body += &format!("t\t{id}\t{}\r\n", total.text());
                }
            }
        }
        let newest = self.programs.iter().map(|program| program.last).max().unwrap_or(0);
        let mut names = String::new();
        for (id, p) in self.programs.iter().enumerate() {
            // Dos que já não estão em nenhum período fica só quando apareceram.
            if used.contains(&id) || (p.last > 0 && p.last + REMEMBER * DAY > newest) {
                names += &format!("p\t{id}\t{}\t{}\t{}\t{}\t{}\t{}\r\n", p.name, p.path, p.first, p.last, p.company, p.description);
            }
        }
        format!("2\r\n{names}{body}")
    }

    /// O que não se entende fica de fora, sem perder o resto. A primeira forma do arquivo
    /// (menos números, numa ordem só dela, e sem os meses) continua valendo.
    fn read(&mut self, text: &str) {
        let mut lines = text.lines();
        let old = match lines.next() {
            Some("1") => true,
            Some("2") => false,
            _ => return,
        };
        let mut ids: Programs<usize> = Vec::new();
        let mut into: Option<usize> = None;
        for line in lines {
            let parts: Vec<&str> = line.split('\t').collect();
            let long = |at: usize| parts.get(at).and_then(|part| part.parse::<u64>().ok()).unwrap_or(0);
            let short = |at: usize| long(at).min(MOST_MINUTES) as u32;
            match parts[0] {
                "p" if parts.len() >= 4 && !parts[2].is_empty() => {
                    let id = self.id(parts[2]);
                    let text = |at: usize| parts.get(at).map_or(String::new(), |part| part.to_string());
                    let program = &mut self.programs[id];
                    (program.path, program.company, program.description) = (text(3), text(6), text(7));
                    (program.first, program.last) = (short(4), short(5));
                    ids.push((long(1) as usize, id));
                }
                mark if MARKS.contains(&mark) => {
                    // Um número absurdo viraria uma data que não existe.
                    into = MARKS.iter().position(|known| *known == mark).filter(|_| parts.len() == 3 && (1..1 << 24).contains(&short(1)));
                    if let Some(place) = into {
                        self.spans[place].push(Span { at: short(1), seen: long(2), ..Span::default() });
                    }
                }
                "w" if !old => {
                    if let Some(span) = into.and_then(|place| self.spans[place].last_mut()) {
                        span.whole = Total::parse(&parts[1..]);
                    }
                }
                "t" if parts.len() > 2 && (!old || parts.len() == 9) => {
                    let (Some(span), Some((_, id))) = (into.and_then(|place| self.spans[place].last_mut()), ids.iter().find(|(own, _)| *own == long(1) as usize)) else { continue };
                    let total = if old {
                        let mut total = Total::default();
                        for (at, field) in [F::Cpu, F::Peak, F::PeakAt, F::Memory, F::Read, F::Written, F::Open].into_iter().enumerate() {
                            total[field] = long(at + 2);
                        }
                        (total[F::Peak], total[F::PeakAt]) = (total[F::Peak].min(1000), total[F::PeakAt].min(MOST_MINUTES));
                        total
                    } else {
                        Total::parse(&parts[2..])
                    };
                    span.programs.push((*id, total));
                }
                _ => {}
            }
        }
        if old {
            self.complete();
        }
    }

    /// Dos dias guardados saem os meses e, dos mais antigos, quando cada programa apareceu.
    fn complete(&mut self) {
        let [hours, days, months] = &mut self.spans;
        for day in days.iter() {
            let at = month_of(day.at);
            if months.last().is_none_or(|last| last.at < at) {
                months.push(Span { at, ..Span::default() });
            }
            let Some(month) = months.last_mut() else { continue };
            month.seen += day.seen;
            month.whole.add(&day.all());
            day.programs.iter().for_each(|(id, total)| slot(&mut month.programs, *id).add(total));
        }
        for (minute, span) in days.iter().map(|day| (day.at * DAY, day)).chain(hours.iter().map(|hour| (hour.at * 60, hour))) {
            for (id, _) in &span.programs {
                let program = &mut self.programs[*id];
                program.first = if program.first == 0 { minute } else { program.first.min(minute) };
                program.last = program.last.max(minute);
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
        let (name, value) = exact.map(|(_, id, cpu)| (book.programs[*id].name.as_str(), *cpu)).or_else(|| book.leader(measure, at(ago + length), at(ago)))?;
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

/// O que este Windows conta de cada processo. O que ele não conta não é zero.
#[derive(Clone, Copy)]
struct Told {
    /// O tempo de processador, as trocas de contexto e as falhas: só no NT.
    timed: bool,
    /// Os bytes e as operações: do 2000 em diante.
    counted: bool,
}

/// O que as cópias abertas de um programa usam neste instante.
#[derive(Clone, Copy, Default)]
struct Now {
    /// Em milésimos.
    cpu: u32,
    memory_k: u32,
    moved: u64,
    /// A cópia que mais ocupa memória: é a ela que o menu se refere.
    pid: u32,
    largest: u32,
}

fn open_now(sys: &Sys) -> Vec<(String, Now)> {
    let mut open: Vec<(String, Now)> = Vec::new();
    for p in sys.processes.iter().filter(|p| p.pid != 0) {
        let at = open.iter().position(|(name, _)| name.eq_ignore_ascii_case(&p.name)).unwrap_or_else(|| {
            open.push((p.name.clone(), Now::default()));
            open.len() - 1
        });
        let (now, memory_k) = (&mut open[at].1, p.private_k.unwrap_or(p.memory_k));
        now.cpu = (now.cpu + p.cpu.unwrap_or(0)).min(1000);
        now.memory_k = now.memory_k.saturating_add(memory_k);
        now.moved += p.more.io_rate.unwrap_or(0);
        if memory_k >= now.largest {
            (now.pid, now.largest) = (p.pid, memory_k);
        }
    }
    open
}

/// O que vale para todas as linhas da página.
struct Scene {
    minute: u32,
    told: Told,
    installed_k: u64,
    open: Vec<(String, Now)>,
    everyone: Now,
    /// O disco mais ocupado de agora, em milésimos.
    busiest: Option<u32>,
}

pub fn rows(sys: &Sys) -> Vec<Row> {
    let nt = windows().nt;
    let open = open_now(sys);
    let mut everyone = Now::default();
    for (_, now) in &open {
        everyone.cpu = (everyone.cpu + now.cpu).min(1000);
        everyone.memory_k = everyone.memory_k.saturating_add(now.memory_k);
        everyone.moved += now.moved;
    }
    let scene = Scene { minute: minute(), told: Told { timed: nt, counted: nt && windows().major >= 5 }, installed_k: sys.ram_total_k as u64, open, everyone, busiest: busiest(sys) };
    BOOK.with(|book| book.rows(&scene))
}

/// O que uma linha conta: o programa (ou todos juntos), o conjunto e o período.
struct Line<'a> {
    total: &'a Total,
    whole: &'a Total,
    seen: u64,
    now: Option<&'a Now>,
    /// O uso médio de costume, em centésimos de um por cento.
    usual: Option<u64>,
}

/// Uma parte do todo, em milésimos; vazia quando não houve nada.
fn part(value: u64, whole: u64) -> Cell {
    // Sem estourar: do que passa de 2^50, os últimos bits não fazem falta.
    let (value, whole) = if whole >> 50 > 0 { (value >> 12, whole >> 12) } else { (value, whole) };
    let share = permille(value, whole);
    valued(if share == 0 { String::new() } else { percent(share) }, share)
}

fn some(value: u64, text: impl Fn(u64) -> String) -> Cell {
    valued(if value == 0 { String::new() } else { text(value) }, value)
}

/// De que recurso ele toma a maior parte (em centésimos de um por cento); nada, se não pesa.
fn weighs(parts: [u64; 3]) -> &'static str {
    let most = (0..3).rev().max_by_key(|at| parts[*at]).unwrap_or(0);
    if parts[most] < 100 { "" } else { ["Processador", "Memória", "Disco"][most] }
}

fn month_text(month: u32) -> String {
    format!("{:02}/{}", month % 12 + 1, month / 12)
}

fn day_text(day: u32) -> String {
    let mut parts = [0u16; 8];
    unsafe { FileTimeToSystemTime(&(day as u64 * DAY as u64 * 600_000_000), parts.as_mut_ptr()) };
    date(&parts)
}

/// O nome de uma hora, de um dia ou de um mês.
fn label(place: usize, at: u32, today: u32) -> String {
    match place {
        0 => moment_of(at * 60, today),
        1 => day_text(at),
        _ => month_text(at),
    }
}

/// O uso de um programa em cada hora, dia e mês, para a caixa de detalhes dele: o título de
/// cada parte e as linhas dela.
pub fn periods(name: &str) -> Vec<(&'static str, Vec<(String, String)>)> {
    let nt = windows().nt;
    BOOK.with(|book| book.periods(name, minute() / DAY, Told { timed: nt, counted: nt && windows().major >= 5 }))
}

impl Book {
    fn periods(&self, name: &str, today: u32, told: Told) -> Vec<(&'static str, Vec<(String, String)>)> {
        let of = |(place, title): (usize, &'static str)| {
            let line = |span: &Span| {
                let id = self.programs.iter().position(|program| program.name.eq_ignore_ascii_case(name))?;
                let t = &span.programs.iter().find(|(own, _)| *own == id)?.1;
                let mut parts = Vec::new();
                if told.timed {
                    parts.push(format!("CPU {}", hundredths(self.average(t, span.seen))));
                }
                parts.push(fill("memória {0}", &[&size(t[F::Memory] << 10)]));
                if told.counted && t[F::Read] + t[F::Written] > 0 {
                    parts.push(fill("disco {0}", &[&size(t[F::Read] + t[F::Written])]));
                }
                if t[F::Front] >= 1000 {
                    parts.push(fill("em uso {0}", &[&time_text(t[F::Front] / 1000)]));
                }
                Some((label(place, span.at, today), parts.join(" · ")))
            };
            (title, self.spans[place].iter().rev().filter_map(line).collect())
        };
        NODES.into_iter().enumerate().map(of).collect()
    }

    /// Em centésimos de um por cento de todos os processadores.
    fn average(&self, total: &Total, seen: u64) -> u64 {
        (total[F::Cpu] / (seen * self.processors as u64).max(1)).min(10_000)
    }

    fn cells(&self, line: &Line, scene: &Scene, columns: usize) -> Vec<Cell> {
        let Line { total: sum, whole, seen, now, usual } = *line;
        let (today, told) = (scene.minute / DAY, scene.told);
        let unknown = || Cell { text: tr("não informado"), number: Some(-1) };
        let time = |cell: Cell| if told.timed { cell } else { unknown() };
        let bytes = |cell: Cell| if told.counted { cell } else { unknown() };
        // Quem não tem o que contar não tem hora.
        let at = |value: Field, at: Field| if sum[value] > 0 && sum[at] > 0 { valued(moment_of(sum[at] as u32, today), sum[at]) } else { valued(String::new(), 0) };
        let count = |value: u64| some(value, |value| thousands(value));
        let moved = |total: &Total| total[F::Read] + total[F::Written];
        let average = self.average(sum, seen);
        let known = scene.busiest.is_some() || whole[F::Busy] > 0;
        let busy = (sum[F::Busy] * 10_000 / seen).min(10_000);
        let mut cells = vec![Cell::default(); columns];
        let mut put = |at: usize, cell: Cell| cells[at] = cell;
        put(1, time(valued(hundredths(average), average)));
        put(2, time(valued(time_text(sum[F::Cpu] / 10_000_000), sum[F::Cpu])));
        put(3, time(valued(percent(sum[F::Peak] as u32), sum[F::Peak])));
        put(4, time(at(F::Peak, F::PeakAt)));
        put(5, n(sum[F::Memory]));
        put(6, bytes(some(sum[F::Read], size)));
        put(7, bytes(some(sum[F::Written], size)));
        // Nenhum destes Windows conta a rede de cada programa.
        put(8, unknown());
        put(9, unknown());
        put(10, valued(time_text(sum[F::Open] / 1000), sum[F::Open]));
        if let Some(now) = now {
            put(12, time(valued(percent(now.cpu), now.cpu)));
            put(13, n(now.memory_k));
            put(14, bytes(some(now.moved, |value| rate(value, false))));
            if let Some(busiest) = scene.busiest {
                let share = busiest as u64 * (now.moved >> 4) / (scene.everyone.moved >> 4).max(1);
                put(15, bytes(some(share, |share| percent(share as u32))));
            } else {
                put(15, unknown());
            }
        }
        put(16, time(part(sum[F::Cpu], whole[F::Cpu])));
        put(17, bytes(part(moved(sum), moved(whole))));
        put(18, if known { bytes(some(busy, hundredths)) } else { unknown() });
        put(19, part(sum[F::Memory], scene.installed_k));
        put(20, t(tr(weighs([average, sum[F::Memory] * 10_000 / scene.installed_k.max(1), busy]))));
        put(21, bytes(some(moved(sum) / (seen / 1000).max(1), |value| rate(value, false))));
        put(22, bytes(some(sum[F::Moved], |value| rate(value, false))));
        put(23, bytes(at(F::Moved, F::MovedAt)));
        put(24, bytes(count(sum[F::Calls])));
        put(25, count(sum[F::MemorySum] / (sum[F::Open] / 1000).max(1)));
        put(26, at(F::Memory, F::MemoryAt));
        put(27, time(count(sum[F::Faults])));
        put(28, time(part(sum[F::Kernel], sum[F::Cpu])));
        put(29, time(count(sum[F::Switches] / (sum[F::Open] / 1000).max(1))));
        put(30, count(sum[F::Starts]));
        put(31, count(sum[F::Copies]));
        put(32, part(sum[F::Open], seen));
        put(33, at(F::Last, F::Last));
        let lasted = |ms: u64| valued(if ms < 1000 { String::new() } else { time_text(ms / 1000) }, ms);
        put(34, lasted(sum[F::Front]));
        put(35, lasted(sum[F::Active]));
        put(36, count(sum[F::Turns]));
        put(37, part(sum[F::Front], seen));
        put(38, count(sum[F::Threads]));
        put(39, time(count(sum[F::Handles])));
        let ratio = usual.filter(|usual| *usual >= 1).map_or(0, |usual| average * 10 / usual);
        put(40, time(some(ratio, |ratio| format!("{} ×", tenths(ratio)))));
        cells
    }

    /// O que chama a atenção num programa.
    fn notes(&self, first: u32, line: &Line) -> String {
        let mut notes = Vec::new();
        // "Novo" só faz sentido quando já se olhava antes de ele chegar.
        let started = self.programs.iter().map(|program| program.first).filter(|first| *first > 0).min().unwrap_or(0);
        let newest = self.programs.iter().map(|program| program.last).max().unwrap_or(0);
        if first > started + 7 * DAY && first + 7 * DAY > newest {
            notes.push(fill("visto pela primeira vez em {0}", &[&day_text(first / DAY)]));
        }
        let average = self.average(line.total, line.seen);
        if line.usual.is_some_and(|usual| average >= 100 && average >= 3 * usual) {
            notes.push(tr("usa o processador bem mais que de costume"));
        }
        notes.join("; ")
    }

    fn rows(&self, scene: &Scene) -> Vec<Row> {
        let minute = scene.minute;
        let (columns, today, hour) = (PAGES[USAGE].columns.len(), minute / DAY, minute / 60);
        // No alto e inteiro: a frase não cabe numa linha desta coluna.
        let mut out: Vec<Row> = if self.on { Vec::new() } else { wrapped(&tr("O registro está desligado: Opções, aba Histórico."), 30).into_iter().map(|line| pages::group(line, columns)).collect() };
        // `current`: vai até este instante, e o que se passa agora também se mostra.
        // `compared`: os dias de dentro dele; o costume sai dos outros.
        let mut push = |title: String, parent: Option<&str>, spans: &[&Span], limit: usize, current: bool, compared: Option<(u32, u32)>| {
            let mut sums: Programs<Total> = Vec::new();
            let mut whole = Total::default();
            for span in spans {
                whole.add(&span.all());
                span.programs.iter().for_each(|(id, total)| slot(&mut sums, *id).add(total));
            }
            if sums.is_empty() {
                return;
            }
            let seen = spans.iter().map(|span| span.seen).sum::<u64>().max(1);
            sums.sort_by(|a, b| b.1[F::Cpu].cmp(&a.1[F::Cpu]).then(b.1[F::Memory].cmp(&a.1[F::Memory])).then(a.0.cmp(&b.0)));
            // Com três dias de fora do período já há um costume.
            let others: Vec<&Span> = compared.iter().flat_map(|(first, last)| self.spans[1].iter().filter(|day| !(*first..=*last).contains(&day.at))).collect();
            let before = others.iter().map(|day| day.seen).sum::<u64>();
            let usual = |id: usize| {
                let mut all = Total::default();
                others.iter().flat_map(|day| &day.programs).filter(|(own, _)| *own == id).for_each(|(_, total)| all[F::Cpu] += total[F::Cpu]);
                (others.len() >= 3).then(|| self.average(&all, before))
            };
            let key = format!("{}|{title}", parent.unwrap_or(""));
            out.push(Row { key: key.clone(), parent: parent.map(String::from), ..pages::group(title, columns) });
            let line = Line { total: &whole, whole: &whole, seen, now: current.then_some(&scene.everyone), usual: None };
            let mut cells = self.cells(&line, scene, columns);
            // O que não é de um programa só não se soma: seria um número sem sentido.
            for cell in [20, 32, 33, 34, 35, 36, 37] {
                cells[cell] = Cell::default();
            }
            cells[0] = t(tr(EVERYONE));
            cells[10] = valued(time_text(seen / 1000), seen);
            out.push(Row { key: format!("{key}|"), parent: Some(key.clone()), cells, ..Row::default() });
            for (id, sum) in sums.into_iter().take(limit) {
                let program = &self.programs[id];
                let now = scene.open.iter().find(|(name, _)| name.eq_ignore_ascii_case(&program.name)).map(|(_, now)| now);
                let line = Line { total: &sum, whole: &whole, seen, now: now.filter(|_| current), usual: usual(id) };
                let mut cells = self.cells(&line, scene, columns);
                cells[0] = t(&program.name);
                cells[11] = t(&program.path);
                cells[41] = t(self.notes(program.first, &line));
                (cells[42], cells[43]) = (t(&program.company), t(&program.description));
                // Vale também nas horas que passaram, se ele ainda está aberto.
                let pid = now.map_or(0, |now| now.pid);
                cells[44] = if pid == 0 { valued(String::new(), 0) } else { pages::id(pid) };
                cells[45] = if program.first > 0 { valued(moment_of(program.first, today), program.first) } else { valued(String::new(), 0) };
                out.push(Row { key: format!("{key}|{}", program.name), parent: Some(key.clone()), cells, path: program.path.clone(), pid, ..Row::default() });
            }
        };
        let [hours, all_days, _] = &self.spans;
        let days = |first: u32, last: u32| all_days.iter().filter(|day| (today.saturating_sub(first)..=today.saturating_sub(last)).contains(&day.at)).collect::<Vec<_>>();
        push(tr("Nesta hora"), None, &hours.iter().filter(|span| span.at == hour).collect::<Vec<_>>(), usize::MAX, true, Some((today, today)));
        push(tr("Hoje"), None, &days(0, 0), usize::MAX, true, Some((today, today)));
        if hours.iter().any(|span| span.at < hour && span.at + 24 > hour) {
            push(tr("Últimas 24 horas"), None, &hours.iter().filter(|span| span.at + 24 > hour && span.at <= hour).collect::<Vec<_>>(), usize::MAX, true, Some((today - 1, today)));
        }
        push(tr("Ontem"), None, &days(1, 1), usize::MAX, false, Some((today - 1, today - 1)));
        // Só com mais de um dia guardado: senão seria a mesma lista outra vez.
        if all_days.len() > 1 {
            push(tr("Últimos 7 dias"), None, &days(6, 0), usize::MAX, true, None);
        }
        if all_days.iter().any(|day| day.at + 7 <= today) {
            push(tr("Últimos 30 dias"), None, &days(29, 0), usize::MAX, true, None);
        }
        let month = month_of(today);
        // A hora em curso, hoje e ontem já estão em cima; um mês só seria a mesma lista.
        let ends = [hour, today.saturating_sub(1), if self.spans[2].len() > 1 { month + 1 } else { 0 }];
        let past = |place: usize| self.spans[place].iter().rev().filter(move |span| span.at < ends[place] && !span.programs.is_empty());
        for (place, node) in NODES.into_iter().enumerate() {
            for span in past(place) {
                push(label(place, span.at, today), Some(node), &[span], LISTED, place == 2 && span.at == month, None);
            }
        }
        for node in NODES {
            if let Some(at) = out.iter().position(|row| row.parent.as_deref() == Some(node)) {
                out.insert(at, Row { key: node.to_string(), ..pages::group(tr(node), columns) });
            }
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
        Seen { pid, started, name, counters: [cpu * SECOND, 0, read, 0, 0, 0, 0], memory_k, ..Seen::default() }
    }

    fn scene(minute: u32, told: bool) -> Scene {
        let now = Now { cpu: 125, memory_k: 7, moved: 3 << 10, pid: 40, largest: 7 };
        Scene { minute, told: Told { timed: told, counted: told }, installed_k: 90, open: vec![("A.EXE".to_string(), now)], everyone: Now { moved: 4 << 10, ..now }, busiest: Some(800) }
    }

    #[test]
    fn soma_so_o_que_passou_desde_a_ultima() {
        let mut book = Book { processors: 2, ..Book::new() };
        // A primeira leitura é o ponto de partida: o que veio antes não é desta hora.
        book.add([seen(40, 1, "a.exe", 100, 10, 5)].into_iter(), None, u64::MAX, NOON);
        assert!(book.spans[0].is_empty());
        // Um segundo processo do mesmo programa nasceu depois dela: entra inteiro.
        book.add([seen(40, 1, "a.exe", 106, 10, 9), seen(44, 50, "A.EXE", 6, 7, 1), seen(48, 2, "velho.exe", 900, 1, 0)].into_iter(), Some(60_000), 10, NOON + 1);
        let total = book.spans[0][0].programs[0].1;
        assert_eq!((total[F::Cpu], total[F::Memory], total[F::Read], total[F::Open], total[F::Peak]), (12 * SECOND, 17, 5, 60_000, 100), "12 s em 60, de dois processadores");
        assert_eq!((total[F::Copies], total[F::Starts], book.spans[0][0].whole[F::Memory], book.programs[0].first), (2, 1, 18, NOON + 1));
        assert_eq!(book.spans[0][0].programs[1].1[F::Cpu], 0, "o que já estava aberto não conta o passado");
        // O mesmo PID, outro processo.
        book.add([seen(40, 99, "b.exe", 3, 1, 0)].into_iter(), Some(60_000), 60, NOON + 2);
        assert_eq!(book.spans[0][0].programs[2].1[F::Cpu], 3 * SECOND);
        assert_eq!(book.leader(Measure::Cpu, NOON + 1, NOON + 1), Some(("a.exe", 100)));
        assert_eq!(book.leader(Measure::Cpu, NOON + 2, NOON + 20), Some(("b.exe", 25)), "o minuto em curso também conta");
        assert_eq!(book.leader(Measure::Cpu, NOON + 9, NOON + 20), None);
    }

    #[test]
    fn a_parte_de_cada_um_no_que_e_de_todos() {
        let mut book = Book::new();
        book.add([seen(40, 1, "a.exe", 0, 1, 0), seen(44, 1, "b.exe", 0, 1, 0)].into_iter(), None, u64::MAX, NOON);
        (book.around.busy, book.around.front) = (Some(30_000), vec![(44, [9000, 4000, 2])]);
        book.add([seen(40, 1, "a.exe", 0, 1, 3 << 20), seen(44, 1, "b.exe", 0, 1, 1 << 20)].into_iter(), Some(60_000), 5, NOON + 1);
        let span = &book.spans[1][0];
        let (a, b) = (span.programs[0].1, span.programs[1].1);
        assert_eq!((a[F::Busy], b[F::Busy], span.whole[F::Busy]), (22_500, 7500, 30_000));
        assert_eq!((a[F::Front], b[F::Front], b[F::Active], b[F::Turns], book.around.busy), (0, 9000, 4000, 2, Some(0)));
    }

    #[test]
    fn leituras_de_meio_segundo_somam_meio_segundo() {
        let mut book = Book { on: true, ..Book::new() };
        for i in 0..=120 {
            book.add([Seen { counters: [i * SECOND / 4, 0, 0, 0, 0, 0, 0], ..seen(40, 1, "a.exe", 0, 1, 0) }].into_iter(), (i > 0).then_some(500), 5, NOON);
        }
        assert_eq!((book.spans[0][0].seen, book.spans[0][0].programs[0].1[F::Open]), (60_000, 60_000));
        assert_eq!(book.rows(&scene(NOON, true))[2].cells[1].number, Some(5000), "metade do tempo");
    }

    #[test]
    fn horas_dias_e_meses_saem_quando_envelhecem() {
        let mut book = Book::new();
        for hour in 0..24 * 420u32 {
            book.add([seen(40, 1, "a.exe", hour as u64, 1, 0)].into_iter(), (hour > 0).then_some(60_000), 5, 150_000 * DAY + hour * 60);
        }
        assert_eq!([0, 1, 2].map(|place: usize| book.spans[place].len()), [HOURS, DAYS, MONTHS]);
        let days = &book.spans[1];
        assert_eq!(days.last().unwrap().programs[0].1[F::Cpu], 24 * SECOND);
        // O relógio acertado para trás abre o lugar dele, sem apagar os outros nem somar neles.
        let last = days.last().unwrap().clone();
        book.add([seen(40, 1, "a.exe", 20_000, 1, 0)].into_iter(), Some(60_000), 5, 100_000 * DAY);
        assert_eq!((book.spans[1][0].at, book.spans[1].len()), (100_000, DAYS));
        book.add([seen(40, 1, "a.exe", 20_001, 1, 0)].into_iter(), Some(60_000), 5, (last.at + 1) * DAY);
        assert!(book.spans[1][0].at > 100_000, "de volta à data certa, o errado envelhece");
    }

    #[test]
    fn meses() {
        // 1/1/1601, 1/1/1970, 29/2/2024 e 1/3/2024.
        assert_eq!([0, 134_774, 154_556, 154_557].map(month_of), [1601 * 12, 1970 * 12, 2024 * 12 + 1, 2024 * 12 + 2]);
        assert_eq!((month_text(1997 * 12 + 11), month_text(1998 * 12)), ("12/1997".into(), "01/1998".into()));
    }

    #[test]
    fn vai_e_volta_do_arquivo() {
        let mut book = Book::new();
        book.add([seen(40, 1, "a.exe", 1, 1, 0), seen(44, 1, "ção.exe", 1, 1, 0)].into_iter(), None, u64::MAX, NOON);
        book.add([seen(40, 1, "a.exe", 9, 5, 77), Seen { about: ["C:\\x", "Uma\tempresa", ""], ..seen(44, 60, "ção.exe", 2, 6, 0) }].into_iter(), Some(60_000), 5, NOON + 1);
        let mut again = Book::new();
        again.read(&book.write());
        let find = |book: &Book, place: usize, name: &str| book.spans[place][0].programs.iter().find(|(id, _)| book.programs[*id].name == name).unwrap().1;
        for place in 0..3 {
            assert_eq!((find(&again, place, "a.exe"), find(&again, place, "ção.exe")), (find(&book, place, "a.exe"), find(&book, place, "ção.exe")));
            assert_eq!((again.spans[place][0].at, again.spans[place][0].whole), (book.spans[place][0].at, book.spans[place][0].whole));
        }
        let program = again.programs.iter().find(|program| program.name == "ção.exe").unwrap();
        assert_eq!((program.first, program.company.as_str(), program.path.as_str()), (NOON + 1, "Uma empresa", "C:\\x"));
        // Um arquivo estragado não derruba nada.
        let before = again.spans[0].len();
        again.read("2\nt\t9\nw\t1\nh\tx\t\nw\nt\t9\t9\t9\t9\t9\t9\t9\t9\np\t1\nh\t99999999999\t1\nw\t4\n");
        Book::new().read("outra coisa");
        assert_eq!(again.spans[0].len(), before);
    }

    /// O que a primeira forma do arquivo guardou continua valendo, e enche os meses.
    #[test]
    fn a_primeira_forma_do_arquivo() {
        let mut book = Book::new();
        book.read("1\r\np\t7\ta.exe\tC:\\a.exe\r\nd\t150000\t60000\r\nt\t7\t120\t125\t9\t4096\t1\t2\t60000\r\nd\t150001\t60000\r\nt\t7\t80\t25\t9\t4096\t1\t2\t60000\r\n");
        let (month, total) = (&book.spans[2][0], book.spans[2][0].programs[0].1);
        assert_eq!((book.spans[2].len(), month.seen, total[F::Cpu], total[F::Peak], month.whole[F::Written]), (1, 120_000, 200, 125, 4));
        assert_eq!((book.programs[0].first, book.programs[0].last), (150_000 * DAY, 150_001 * DAY));
    }

    #[test]
    fn so_os_que_importam_ficam() {
        let mut span = Span::default();
        for id in 0..500 {
            let mut total = Total::default();
            (total[F::Cpu], total[F::Memory]) = (id as u64, 500 - id as u64);
            span.programs.push((id, total));
        }
        span.trim(25);
        assert_eq!(span.programs.len(), 50);
        assert!(span.programs.iter().any(|(id, _)| *id == 499) && span.programs.iter().any(|(id, _)| *id == 0));
    }

    #[test]
    fn o_que_nao_se_conta_nao_e_zero() {
        let mut book = Book { on: true, ..Book::new() };
        assert_eq!(book.rows(&scene(NOON, true)).len(), 1);
        for hour in 0..2 {
            book.add([seen(40, 1, "a.exe", 0, 9, 0)].into_iter(), None, u64::MAX, NOON + hour * 60);
            book.add([seen(40, 1, "a.exe", 6, 9, 0)].into_iter(), Some(60_000), 5, NOON + hour * 60);
        }
        let rows = book.rows(&scene(NOON + 60, false));
        let shape: Vec<(&str, bool)> = rows.iter().map(|row| (row.cells[0].text.as_str(), row.node == Node::Fixed)).collect();
        let of = |title| [(title, true), (EVERYONE, false), ("a.exe", false)];
        assert_eq!(shape, [of("Nesta hora").to_vec(), of("Hoje").to_vec(), of("Últimas 24 horas").to_vec(), vec![("Hora a hora", true)], of("12:00").to_vec()].concat());
        assert!([1, 2, 3, 4, 6, 7, 8, 9, 12, 14, 16, 17].iter().all(|i| rows[2].cells[*i].text == "não informado"));
        assert!(rows.iter().filter_map(|row| row.parent.as_ref()).all(|up| rows.iter().any(|row| row.key == *up)));
        let told = book.rows(&scene(NOON + 60, true));
        let cells = |row: usize, list: &[usize]| list.iter().map(|at| told[row].cells[*at].text.clone()).collect::<Vec<_>>();
        assert_eq!((told[2].cells[1].number, told[2].cells[6].text.as_str(), told[5].cells[2].text.as_str()), (Some(1000), "", "12 s"));
        let point = region(0xE, ",");
        assert_eq!(cells(2, &[13, 15, 16, 19, 44]), ["7".to_string(), format!("60{point}0 %"), format!("100{point}0 %"), format!("10{point}0 %"), "40".to_string()]);
        // O de agora não aparece numa hora que passou, mas o menu vale nela.
        assert_eq!((told.last().unwrap().cells[12].text.as_str(), told.last().unwrap().pid), ("", 40));
        assert_eq!(book.periods("A.exe", (NOON + 60) / DAY, Told { timed: true, counted: true }).iter().map(|(_, lines)| lines.len()).collect::<Vec<_>>(), [2, 1, 1]);
    }

    #[test]
    fn textos() {
        assert_eq!(wrapped("O registro está desligado: Opções, aba Histórico.", 30), ["O registro está desligado:", "Opções, aba Histórico."]);
        assert_eq!((time_text(59), time_text(61), time_text(7265)), ("59 s".into(), "1 min 1 s".into(), "2 h 1 min".into()));
        assert_eq!(moment_of(NOON + 5, 150_000), "12:05");
        assert!(moment_of(NOON + 5, 150_001).ends_with(" 12:05") && moment_of(NOON, 150_001).len() > 8);
        assert_eq!((weighs([50, 20, 90]), weighs([500, 700, 3000])), ("", "Disco"));
    }

    /// Toda coluna tem um lugar, e um só.
    #[test]
    fn a_ordem_das_colunas() {
        let mut places: Vec<usize> = (0..PAGES[USAGE].columns.len()).map(|column| pages::place_of(USAGE, column)).collect();
        places.sort_unstable();
        assert_eq!(places, (0..PAGES[USAGE].columns.len()).collect::<Vec<_>>());
    }
}
