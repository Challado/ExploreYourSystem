//! "Uso por programa": quem usou o processador, a memória, os discos, a rede e a placa de vídeo
//! em cada hora, em cada dia e em cada mês, mesmo com a janela fechada. É a resposta para "quem
//! foi?" depois que o pico passou.
//!
//! Uma leitura dos processos por minuto basta (a cada segundo, se a janela já os lê): soma-se
//! o que cada um consumiu desde a anterior. O que abre e fecha entre duas leituras escapa.
//! Guardam-se as últimas horas, os últimos dias e os últimos meses num arquivo ao lado das
//! configurações. `around.rs` acompanha o que não é de um processo só (o disco ocupado, a
//! energia, quem está em uso); `page.rs` é a página e a caixa de um programa.

mod around;
mod page;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::metrics::Metrics;
use around::Around;
pub use page::{BY_PERIOD, CELL_COMPANY, CELL_FRONT, CELL_GPU, CELL_NOTES, CELL_PID, CELL_WEIGHS, name_of, of_program, period_of, section};

/// A opção que liga o registro.
pub const KEY: &str = "history.usage";
pub const LABEL: &str = "Uso de cada programa por hora e por dia (uma leitura por minuto, sempre)";
const FILE: &str = "usage.txt";

/// Dois dias de horas, mais a que está em curso.
const HOURS: usize = 49;
const DAYS: usize = 31;
const MONTHS: usize = 13;
const MINUTES: usize = 24 * 60;
/// Quantos programas ficam, por medida, de cada hora, dia e mês que se fechou.
const KEPT: [usize; 3] = [20, 40, 60];
/// De quantos em quantos segundos os processos são lidos, com ninguém olhando.
const EVERY: u64 = 60;
const SAVE_EVERY: u64 = 900;
/// Por quantos dias se lembra quando um programa apareceu pela primeira vez.
const REMEMBER: i64 = 400;

/// O que se mede: a posição em `Minute::top`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Measure {
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
}
const MEASURES: usize = 5;

/// Os números guardados de cada programa. A ordem é a do arquivo: número novo entra no fim.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Field {
    /// Tempo de processador, em 100 ns.
    Cpu,
    /// O maior uso, em centésimos de %, e o minuto dele (contado de 1970).
    CpuPeak,
    CpuPeakAt,
    /// Bytes de todas as cópias juntas.
    Memory,
    MemoryAt,
    /// KB vezes segundos: dividido pelo tempo aberto, é a média.
    MemorySum,
    /// O que ele pediu para ler e gravar, em arquivos ou no que for.
    Read,
    Written,
    Down,
    Up,
    /// Segundos em que esteve aberto.
    Open,
    /// Tempo em modo privilegiado, em 100 ns.
    Kernel,
    /// O que de fato chegou aos discos.
    DiskRead,
    DiskWritten,
    /// Bytes por segundo, e o minuto.
    DiskPeak,
    DiskPeakAt,
    /// Milésimos de segundo de disco ocupado que cabem a ele.
    Busy,
    Operations,
    NetPeak,
    NetPeakAt,
    /// Centésimos de % vezes segundos, e em quantos segundos a placa foi medida.
    Gpu,
    GpuSeen,
    GpuPeak,
    GpuPeakAt,
    GpuMemory,
    Npu,
    HardFaults,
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
    /// Segundos.
    Sound,
    Camera,
    Microphone,
    Location,
    /// Milésimos de joule.
    Energy,
    /// O último minuto em que foi visto.
    Last,
}
use Field as F;
const FIELDS: usize = F::Last as usize + 1;

/// Os que não se somam: vale o maior, e às vezes o minuto dele vem junto.
const HIGHEST: [(Field, Option<Field>); 10] = [
    (F::CpuPeak, Some(F::CpuPeakAt)),
    (F::Memory, Some(F::MemoryAt)),
    (F::DiskPeak, Some(F::DiskPeakAt)),
    (F::NetPeak, Some(F::NetPeakAt)),
    (F::GpuPeak, Some(F::GpuPeakAt)),
    (F::GpuMemory, None),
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

impl std::ops::Index<Field> for Total {
    type Output = u64;
    fn index(&self, field: Field) -> &u64 {
        &self.0[field as usize]
    }
}

impl std::ops::IndexMut<Field> for Total {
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
        for field in [F::Open, F::GpuSeen, F::Last, F::CpuPeakAt, F::MemoryAt, F::DiskPeakAt, F::NetPeakAt, F::GpuPeakAt] {
            self[field] = before[field].max(other[field]);
        }
        for field in [F::CpuPeak, F::GpuPeak] {
            self[field] = self[field].min(10_000);
        }
    }

    /// Por que se escolhe quem fica guardado.
    fn weights(&self) -> [u64; MEASURES + 1] {
        [self[F::Cpu], self[F::Memory], self[F::Read] + self[F::Written], self[F::Down] + self[F::Up], self[F::Gpu], self[F::Front]]
    }

    /// Sem os zeros do fim.
    fn text(&self) -> String {
        let used = self.0.iter().rposition(|value| *value != 0).map_or(0, |last| last + 1);
        self.0[..used].iter().map(u64::to_string).collect::<Vec<_>>().join("\t")
    }

    fn parse(parts: &[&str]) -> Self {
        let mut total = Self::default();
        total.0.iter_mut().zip(parts).for_each(|(value, part)| *value = part.parse().unwrap_or(0));
        total[F::CpuPeak] = total[F::CpuPeak].min(10_000);
        total
    }
}

/// Uma hora, um dia ou um mês: o número dele (contado de 1970) e quanto dele foi visto.
#[derive(Clone, Default, PartialEq, Debug)]
struct Span {
    at: i64,
    seen: u64,
    /// Todos os programas juntos, também os que não ficaram guardados.
    whole: Total,
    programs: HashMap<usize, Total>,
}

impl Span {
    /// Só os que mais usaram alguma coisa: o resto não responde a nenhuma pergunta.
    fn trim(&mut self, kept: usize) {
        let mut stays = HashSet::new();
        for measure in 0..=MEASURES {
            let mut list: Vec<(u64, usize)> = self.programs.iter().map(|(id, total)| (total.weights()[measure], *id)).filter(|(value, _)| *value > 0).collect();
            list.sort_unstable_by(|a, b| b.cmp(a));
            stays.extend(list.into_iter().take(kept).map(|(_, id)| id));
        }
        self.programs.retain(|id, _| stays.contains(id));
    }

    /// O conjunto; do que foi guardado antes de haver um, a soma dos programas.
    fn all(&self) -> Total {
        if self.whole != Total::default() {
            return self.whole;
        }
        let mut whole = Total::default();
        self.programs.values().for_each(|total| whole.join(total));
        whole
    }
}

/// Quem mais usou cada coisa num minuto: o programa e o valor (a parte do processador e da
/// placa de vídeo, os bytes na memória, os bytes por segundo).
struct Minute {
    at: i64,
    top: [Option<(usize, f64)>; MEASURES],
}

/// Os contadores de um processo, que só crescem: os campos que a diferença deles enche.
const COUNTERS: [Field; 9] = [F::Cpu, F::Kernel, F::Read, F::Written, F::Down, F::Up, F::Operations, F::HardFaults, F::Switches];

/// O último retrato de um processo.
struct Base {
    create: i64,
    program: usize,
    counters: [u64; COUNTERS.len()],
    /// O que chegou aos discos; de quem nasceu sob os nossos olhos, parte do zero.
    disk: Option<[u64; 2]>,
}

/// Um programa: o nome, o arquivo e os minutos em que foi visto pela primeira e pela última vez.
#[derive(Clone, Default)]
struct Program {
    name: String,
    path: String,
    first: i64,
    last: i64,
}

#[derive(Default)]
struct Book {
    programs: Vec<Program>,
    ids: HashMap<String, usize>,
    /// As horas, os dias e os meses.
    spans: [VecDeque<Span>; 3],
    minutes: VecDeque<Minute>,
    /// O minuto em curso: segundos vistos e o que cada um consumiu nele.
    forming: (i64, f64, HashMap<usize, [f64; MEASURES]>),
    bases: HashMap<u32, Base>,
    /// Quando foi a última leitura, e o relógio dela (`Metrics::now`).
    last: Option<(Instant, i64)>,
}

/// As linhas do arquivo que abrem um período, na ordem de `Book::spans`.
const MARKS: [&str; 3] = ["h", "d", "m"];

static BOOK: LazyLock<Mutex<Book>> = LazyLock::new(Default::default);

fn book() -> MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(|poison| poison.into_inner())
}

thread_local! {
    static AROUND: RefCell<Around> = RefCell::new(Around::default());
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
    AROUND.with_borrow_mut(|around| *around = Around::default());
    let mut book = book();
    (book.last, book.bases) = (None, HashMap::new());
}

/// Na partida: de onde ler, e onde guardar.
pub fn load(folder: Option<PathBuf>) {
    let path = folder.map(|folder| folder.join(FILE));
    if let Some(text) = path.as_ref().and_then(|path| std::fs::read_to_string(path).ok()) {
        let (_, offset) = clock();
        book().read(&text, offset);
    }
    PATH.with_borrow_mut(|known| *known = path);
}

pub fn save() {
    SAVED.set(Some(Instant::now()));
    let text = book().write();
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
    {
        let mut book = book();
        let last = book.last.take();
        let (bases, mut programs, ids) = (std::mem::take(&mut book.bases), std::mem::take(&mut book.programs), std::mem::take(&mut book.ids));
        programs.iter_mut().for_each(|program| (program.first, program.last) = (0, 0));
        *book = Book { last, bases, programs, ids, ..Book::default() };
    }
    save();
}

/// Já passou um minuto da última leitura dos processos?
pub fn due() -> bool {
    ON.get() && book().last.as_ref().is_none_or(|(when, _)| when.elapsed().as_secs() >= EVERY)
}

/// Já passou um minuto desde que se leu, de cada processo, o que custa mais (os discos e a
/// placa de vídeo)? Vale com ou sem alguém olhando.
pub fn heavy_due() -> bool {
    ON.get() && AROUND.with_borrow(|around| around.heavy_due())
}

/// Os processos acabaram de ser lidos: soma o que cada um consumiu desde a última vez.
/// É chamada a cada tique, também sem leitura nova, para acompanhar o que está em volta.
pub fn observe(m: &Metrics) {
    if !ON.get() {
        return;
    }
    let (now, offset) = clock();
    let fresh = AROUND.with_borrow_mut(|around| {
        around.tick(m);
        let mut book = book();
        // A mesma leitura outra vez.
        if m.now == 0 || book.last.as_ref().is_some_and(|(_, when)| *when == m.now) {
            return false;
        }
        let reading = around.take(m);
        let graphics = reading.gpu.is_some();
        let list = m.procs.values().filter(|p| p.pid != 0).map(|p| {
            let here = |value: u64| if p.ended.is_none() { value } else { 0 };
            Seen {
                pid: p.pid,
                create: p.create,
                name: &p.name,
                counters: [p.cpu_time, p.kernel_time, p.io_total[0], p.io_total[1], p.net_total[0], p.net_total[1], p.io_ops[0] + p.io_ops[1], p.hard_faults as u64, p.switches],
                disk: p.disk.map(|(_, totals)| totals),
                memory: here(p.own_memory()),
                threads: here(p.threads as u64),
                handles: here(p.handles as u64),
                gpu: if graphics { here((p.gpu * 100.0) as u64) } else { 0 },
                gpu_memory: if graphics { here(p.gpu_memory) } else { 0 },
                npu: if graphics { here((p.npu * 100.0) as u64) } else { 0 },
            }
        });
        let passed = book.last.as_ref().map(|(when, _)| when.elapsed().as_secs_f64());
        let before = book.last.as_ref().map_or(i64::MAX, |(_, when)| *when);
        book.add(list, passed, before, m.core_hist.len().max(1), now, offset, &reading);
        book.last = Some((Instant::now(), m.now));
        book.bases.retain(|pid, _| m.procs.contains_key(pid));
        true
    });
    if !fresh {
        return;
    }
    match SAVED.get() {
        None => SAVED.set(Some(Instant::now())),
        Some(when) if when.elapsed().as_secs() >= SAVE_EVERY => save(),
        _ => {}
    }
}

/// Um processo numa leitura.
#[derive(Default)]
struct Seen<'a> {
    pid: u32,
    create: i64,
    name: &'a str,
    counters: [u64; COUNTERS.len()],
    disk: Option<[u64; 2]>,
    memory: u64,
    threads: u64,
    handles: u64,
    /// Centésimos de %.
    gpu: u64,
    gpu_memory: u64,
    npu: u64,
}

/// O mês de um dia (contado de 1970), contado do ano zero.
fn month_of(day: i64) -> i64 {
    // O ano começa em março: o dia que sobra, de quatro em quatro anos, fica no fim.
    let days = day + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    (year + era * 400) * 12 + month + 2
}

impl Book {
    fn id(&mut self, name: &str) -> (usize, bool) {
        let key = name.to_lowercase();
        if let Some(id) = self.ids.get(&key) {
            return (*id, false);
        }
        self.programs.push(Program { name: name.to_string(), ..Program::default() });
        self.ids.insert(key, self.programs.len() - 1);
        (self.programs.len() - 1, true)
    }

    /// `passed`: segundos desde a leitura anterior, que foi em `before` (no relógio dos
    /// processos). `None`: não houve, e esta só serve de ponto de partida.
    #[allow(clippy::too_many_arguments)]
    fn add<'a>(&mut self, list: impl Iterator<Item = Seen<'a>>, passed: Option<f64>, before: i64, processors: usize, now: i64, offset: i64, around: &around::Reading) {
        let mut sums: HashMap<usize, Total> = HashMap::new();
        for p in list {
            let known = self.bases.get(&p.pid).filter(|base| base.create == p.create);
            // O que nasceu depois da última leitura consumiu tudo desde então.
            let born = known.is_none() && passed.is_some() && p.create > before;
            let (id, start, disk) = match known {
                Some(base) => (base.program, Some(base.counters), base.disk),
                None => {
                    let (id, fresh) = self.id(p.name);
                    if fresh || self.programs[id].path.is_empty() {
                        self.programs[id].path = crate::process::image(p.pid).0.unwrap_or_default();
                    }
                    (id, born.then(Default::default), born.then(Default::default))
                }
            };
            self.bases.insert(p.pid, Base { create: p.create, program: id, counters: p.counters, disk: p.disk.or(disk) });
            let sum = sums.entry(id).or_default();
            sum[F::Memory] += p.memory;
            sum[F::Threads] += p.threads;
            sum[F::Handles] += p.handles;
            sum[F::GpuPeak] = (sum[F::GpuPeak] + p.gpu).min(10_000);
            sum[F::GpuMemory] += p.gpu_memory;
            sum[F::Npu] = (sum[F::Npu] + p.npu).min(10_000);
            sum[F::Copies] += u64::from(p.memory > 0 || p.threads > 0);
            sum[F::Starts] += u64::from(born);
            if let Some(start) = start {
                for ((field, now), before) in COUNTERS.into_iter().zip(p.counters).zip(start) {
                    sum[field] += now.saturating_sub(before);
                }
            }
            if let (Some(now), Some(before)) = (p.disk, disk) {
                sum[F::DiskRead] += now[0].saturating_sub(before[0]);
                sum[F::DiskWritten] += now[1].saturating_sub(before[1]);
            }
            around.credit(p.pid, sum);
        }
        let Some(passed) = passed.filter(|passed| *passed > 0.2) else { return };
        // Dormindo, o computador não conta como tempo visto.
        let seen = passed.min(2.0 * EVERY as f64);
        let seconds = seen.round().max(1.0) as u64;
        let minute = now.div_euclid(60);
        let mut whole = Total::default();
        for sum in sums.values() {
            whole.join(sum);
        }
        // Do que é do computador inteiro, a parte de cada um é a do que ele moveu ou calculou.
        let share = |total: u64, part: u64, whole: u64| if whole == 0 { 0 } else { (total as u128 * part as u128 / whole as u128) as u64 };
        let moved = |total: &Total| if around.physical { total[F::DiskRead] + total[F::DiskWritten] } else { total[F::Read] + total[F::Written] };
        let everything = (moved(&whole), whole[F::Cpu]);
        for (sum, all) in sums.values_mut().map(|sum| (sum, false)).chain([(&mut whole, true)]) {
            sum[F::CpuPeak] = (sum[F::Cpu] as f64 / 1e7 / seen / processors as f64 * 10_000.0).min(10_000.0) as u64;
            sum[F::MemorySum] = sum[F::Memory] / 1024 * seconds;
            sum[F::NetPeak] = ((sum[F::Down] + sum[F::Up]) as f64 / seen) as u64;
            if let Some(disk) = around.disk {
                sum[F::DiskPeak] = (moved(sum) as f64 / disk) as u64;
                sum[F::Busy] = if all { around.busy } else { share(around.busy, moved(sum), everything.0) };
            }
            if let Some(gpu) = around.gpu {
                sum[F::GpuSeen] = gpu.round() as u64;
                sum[F::Gpu] = (sum[F::GpuPeak] as f64 * gpu) as u64;
                sum[F::Npu] = (sum[F::Npu] as f64 * gpu) as u64;
            }
            sum[F::Energy] = if all { around.energy } else { share(around.energy, sum[F::Cpu], everything.1) };
            for at in HIGHEST.iter().filter_map(|(_, at)| *at).chain([F::Last]) {
                sum[at] = minute.max(0) as u64;
            }
            sum[F::Open] = seconds;
        }
        for id in sums.keys() {
            let program = &mut self.programs[*id];
            if program.first == 0 {
                program.first = minute;
            }
            program.last = minute;
        }
        let day = (now + offset).div_euclid(86_400);
        for (place, (at, limit)) in [(now.div_euclid(3600), HOURS), (day, DAYS), (month_of(day), MONTHS)].into_iter().enumerate() {
            let spans = &mut self.spans[place];
            // Um relógio atrasado de volta não apaga nada: soma no que está aberto.
            if spans.back().is_none_or(|last| last.at < at) {
                spans.iter_mut().rev().take(1).for_each(|span| span.trim(KEPT[place]));
                spans.push_back(Span { at, ..Span::default() });
            }
            while spans.front().is_some_and(|first| first.at <= at - limit as i64) {
                spans.pop_front();
            }
            if let Some(open) = spans.back_mut() {
                open.seen += seconds;
                open.whole.add(&whole);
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
            slot[0] += sum[F::Cpu] as f64 / 1e7;
            slot[1] = slot[1].max(sum[F::Memory] as f64);
            slot[2] += (sum[F::Read] + sum[F::Written]) as f64;
            slot[3] += (sum[F::Down] + sum[F::Up]) as f64;
            slot[4] = slot[4].max(sum[F::GpuPeak] as f64 / 100.0);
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
                1 | 4 => value,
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
        Some((self.programs[id].name.as_str(), value))
    }

    /// O arquivo: uma linha por programa, por período e por total, separadas por tabulação.
    fn write(&self) -> String {
        let used: HashSet<usize> = self.spans.iter().flatten().flat_map(|span| span.programs.keys().copied()).collect();
        let newest = self.programs.iter().map(|program| program.last).max().unwrap_or(0);
        let mut text = String::from("2\n");
        for (id, program) in self.programs.iter().enumerate() {
            // Dos que já não estão em nenhum período fica só quando apareceram.
            if used.contains(&id) || (program.last > 0 && program.last > newest - REMEMBER * 1440) {
                let _ = writeln!(text, "p\t{id}\t{}\t{}\t{}\t{}", program.name, program.path, program.first, program.last);
            }
        }
        for ((mark, spans), kept) in MARKS.iter().zip(&self.spans).zip(KEPT) {
            for span in spans {
                let mut span = span.clone();
                span.trim(kept);
                let _ = writeln!(text, "{mark}\t{}\t{}\nw\t{}", span.at, span.seen, span.whole.text());
                for (id, total) in &span.programs {
                    let _ = writeln!(text, "t\t{id}\t{}", total.text());
                }
            }
        }
        text
    }

    /// O que não se entende fica de fora, sem perder o resto. A primeira forma do arquivo
    /// (menos números, numa ordem só dela, e sem os meses) continua valendo.
    fn read(&mut self, text: &str, offset: i64) {
        let mut lines = text.lines();
        let old = match lines.next() {
            Some("1") => true,
            Some("2") => false,
            _ => return,
        };
        let mut ids: HashMap<usize, usize> = HashMap::new();
        let mut into: Option<usize> = None;
        for line in lines {
            let parts: Vec<&str> = line.split('\t').collect();
            let number = |at: usize| parts.get(at).and_then(|part| part.parse::<u64>().ok()).unwrap_or(0);
            match parts[0] {
                "p" if parts.len() >= 4 && !parts[2].is_empty() => {
                    let (id, _) = self.id(parts[2]);
                    let program = &mut self.programs[id];
                    program.path = parts[3].to_string();
                    (program.first, program.last) = (number(4) as i64, number(5) as i64);
                    ids.insert(number(1) as usize, id);
                }
                mark if MARKS.contains(&mark) && parts.len() == 3 => {
                    into = MARKS.iter().position(|known| *known == mark);
                    if let Some(place) = into {
                        self.spans[place].push_back(Span { at: number(1) as i64, seen: number(2), ..Span::default() });
                    }
                }
                "w" if !old => {
                    if let Some(span) = into.and_then(|place| self.spans[place].back_mut()) {
                        span.whole = Total::parse(&parts[1..]);
                    }
                }
                "t" if parts.len() > 2 && (!old || parts.len() == 11) => {
                    let (Some(span), Some(id)) = (into.and_then(|place| self.spans[place].back_mut()), ids.get(&(number(1) as usize))) else { continue };
                    let total = if old {
                        let mut total = Total::default();
                        let peak = parts[3].parse::<f64>().ok().filter(|peak| (0.0..=100.0).contains(peak)).unwrap_or(0.0);
                        for (field, value) in [
                            (F::Cpu, number(2)),
                            (F::CpuPeak, (peak * 100.0).round() as u64),
                            (F::CpuPeakAt, number(4)),
                            (F::Memory, number(5)),
                            (F::Read, number(6)),
                            (F::Written, number(7)),
                            (F::Down, number(8)),
                            (F::Up, number(9)),
                            (F::Open, number(10)),
                        ] {
                            total[field] = value;
                        }
                        total
                    } else {
                        Total::parse(&parts[2..])
                    };
                    span.programs.insert(*id, total);
                }
                _ => {}
            }
        }
        if old {
            self.complete(offset);
        }
    }

    /// Dos dias guardados saem os meses e, dos mais antigos, quando cada programa apareceu.
    fn complete(&mut self, offset: i64) {
        let [hours, days, months] = &mut self.spans;
        for day in days.iter() {
            let at = month_of(day.at);
            if months.back().is_none_or(|last| last.at < at) {
                months.push_back(Span { at, ..Span::default() });
            }
            let Some(month) = months.back_mut() else { continue };
            month.seen += day.seen;
            month.whole.add(&day.all());
            day.programs.iter().for_each(|(id, total)| month.programs.entry(*id).or_default().add(total));
        }
        let starts = days.iter().map(|day| ((day.at * 86_400 - offset).div_euclid(60), day)).chain(hours.iter().map(|hour| (hour.at * 60, hour)));
        for (minute, span) in starts {
            for id in span.programs.keys() {
                let program = &mut self.programs[*id];
                program.first = if program.first == 0 { minute } else { program.first.min(minute) };
                program.last = program.last.max(minute);
            }
        }
    }
}

/// Quem mais usou aquilo entre `from` e `to` segundos atrás: o nome e quanto.
pub fn leader(measure: Measure, from: u64, to: u64) -> Option<(String, String)> {
    let (now, _) = clock();
    let book = book();
    let (name, value) = book.leader(measure, (now - from as i64).div_euclid(60), (now - to as i64).div_euclid(60))?;
    let text = match measure {
        Measure::Cpu | Measure::Gpu => format!("{} %", crate::perf::decimal(value, 1)),
        Measure::Memory => crate::perf::bytes(value),
        Measure::Disk | Measure::Network => format!("{}/s", crate::perf::bytes(value)),
    };
    Some((name.to_string(), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 10_000_000;

    fn seen(pid: u32, create: i64, name: &str, cpu: u64, memory: u64, read: u64) -> Seen<'_> {
        let mut counters = [0; COUNTERS.len()];
        (counters[0], counters[2]) = (cpu * SECOND, read);
        Seen { pid, create, name, counters, memory, ..Seen::default() }
    }

    fn quiet() -> around::Reading {
        around::Reading::default()
    }

    #[test]
    fn soma_so_o_que_passou_desde_a_ultima() {
        let mut book = Book::default();
        let hour = 500_000 * 3600;
        // A primeira leitura é o ponto de partida: o que veio antes não é desta hora.
        book.add([seen(4_000_000, 1, "a.exe", 100, 10, 5)].into_iter(), None, i64::MAX, 2, hour, 0, &quiet());
        assert!(book.spans[0].is_empty());
        // Um segundo processo do mesmo programa nasceu depois dela: entra inteiro.
        book.add([seen(4_000_000, 1, "a.exe", 106, 10, 9), seen(4_000_004, 50, "A.EXE", 6, 7, 1), seen(4_000_008, 2, "velho.exe", 900, 1, 0)].into_iter(), Some(60.0), 10, 2, hour + 60, 0, &quiet());
        let total = book.spans[0][0].programs[&0];
        assert_eq!((total[F::Cpu], total[F::Memory], total[F::Read], total[F::Open]), (12 * SECOND, 17, 5, 60));
        assert_eq!((total[F::CpuPeak], total[F::Copies], total[F::Starts]), (1000, 2, 1), "12 s em 60, de dois processadores");
        assert_eq!(book.spans[0][0].programs[&1][F::Cpu], 0, "o que já estava aberto não conta o passado");
        assert_eq!((book.spans[0][0].whole[F::Cpu], book.spans[0][0].whole[F::Memory], book.spans[0][0].whole[F::Open]), (12 * SECOND, 18, 60));
        // O mesmo PID, outro processo.
        book.add([seen(4_000_000, 99, "b.exe", 3, 1, 0)].into_iter(), Some(60.0), 60, 2, hour + 120, 0, &quiet());
        assert_eq!(book.spans[0][0].programs[&2][F::Cpu], 3 * SECOND);
        assert_eq!(book.leader(Measure::Cpu, hour / 60 + 1, hour / 60 + 1).map(|(name, value)| (name, value.round())), Some(("a.exe", 10.0)));
        assert_eq!(book.leader(Measure::Cpu, hour / 60 + 9, hour / 60 + 20), None);
        assert_eq!((book.programs[0].first, book.programs[0].last), (hour / 60 + 1, hour / 60 + 1));
    }

    #[test]
    fn a_parte_de_cada_um_no_que_e_de_todos() {
        let mut book = Book::default();
        let mut list = |disk: [u64; 2], reading: &around::Reading, passed| {
            let of = |pid: u32, name: &'static str, disk| Seen { disk: Some([disk, 0]), gpu: 3000, ..seen(pid, 1, name, 0, 1, 0) };
            book.add([of(4_000_000, "a.exe", disk[0]), of(4_000_004, "b.exe", disk[1])].into_iter(), passed, 5, 1, 7200, 0, reading);
        };
        list([1000, 1000], &quiet(), None);
        // O disco ficou 30 s ocupado: três quartos do que passou por ele são do primeiro.
        list([1000 + 3_000_000, 1000 + 1_000_000], &around::Reading { disk: Some(60.0), gpu: Some(60.0), busy: 30_000, physical: true, ..quiet() }, Some(60.0));
        let span = &book.spans[1][0];
        let (a, whole) = (span.programs[&0], span.whole);
        assert_eq!((a[F::Busy], whole[F::Busy], a[F::DiskRead], a[F::DiskPeak]), (22_500, 30_000, 3_000_000, 50_000));
        assert_eq!((a[F::Gpu], a[F::GpuSeen], a[F::GpuPeak], whole[F::GpuPeak]), (180_000, 60, 3000, 6000));
    }

    #[test]
    fn horas_dias_e_meses_saem_quando_envelhecem() {
        let mut book = Book::default();
        book.add([seen(4_000_000, 1, "a.exe", 0, 1, 0)].into_iter(), None, i64::MAX, 1, 0, 0, &quiet());
        for hour in 0..24 * 500 {
            book.add([seen(4_000_000, 1, "a.exe", hour + 1, 1, 0)].into_iter(), Some(60.0), 5, 1, hour as i64 * 3600, 0, &quiet());
        }
        assert_eq!([0, 1, 2].map(|place: usize| book.spans[place].len()), [HOURS, DAYS, MONTHS]);
        assert_eq!(book.spans[1].back().unwrap().programs[&0][F::Cpu], 24 * SECOND);
    }

    #[test]
    fn meses() {
        // 1/1/1970, 31/12/1969, 29/2/2024 e 1/3/2024.
        assert_eq!([0, -1, 19_782, 19_783].map(month_of), [1970 * 12, 1970 * 12 - 1, 2024 * 12 + 1, 2024 * 12 + 2]);
    }

    #[test]
    fn vai_e_volta_do_arquivo() {
        let mut book = Book::default();
        book.add([seen(4_000_000, 1, "a.exe", 1, 1, 0), seen(4_000_004, 1, "ção.exe", 1, 1, 0)].into_iter(), None, i64::MAX, 1, 7200, 3600, &quiet());
        book.add([seen(4_000_000, 1, "a.exe", 9, 5, 77), seen(4_000_004, 1, "ção.exe", 2, 6, 0)].into_iter(), Some(60.0), 5, 1, 7260, 3600, &quiet());
        let mut again = Book::default();
        again.read(&book.write(), 3600);
        for place in 0..3 {
            let (before, after) = (&book.spans[place][0], &again.spans[place][0]);
            assert_eq!((after.at, after.seen, after.whole), (before.at, 60, before.whole));
            for name in ["a.exe", "ção.exe"] {
                assert_eq!(after.programs[&again.ids[name]], before.programs[&book.ids[name]]);
            }
        }
        assert_eq!(again.programs[again.ids["a.exe"]].first, 121);
        // Um arquivo estragado não derruba nada.
        again.read("2\nt\t9\nw\t1\nh\tx\t\nw\nt\t9\t9\t9\t9\np\t1\nt\n", 0);
        Book::default().read("outra coisa", 0);
    }

    /// O que a primeira forma do arquivo guardou continua valendo, e enche os meses.
    #[test]
    fn a_primeira_forma_do_arquivo() {
        let mut book = Book::default();
        book.read("1\np\t7\ta.exe\tC:\\a.exe\nh\t500000\t60\nt\t7\t120\t12.50\t30000000\t4096\t1\t2\t3\t4\t60\nd\t20000\t60\nt\t7\t120\t12.50\t30000000\t4096\t1\t2\t3\t4\t60\nd\t20001\t60\nt\t7\t80\t2.50\t30000000\t4096\t1\t2\t3\t4\t60\n", 0);
        let month = &book.spans[2][0];
        assert_eq!((book.spans[2].len(), month.seen, month.programs[&0][F::Cpu], month.programs[&0][F::CpuPeak]), (1, 120, 200, 1250));
        assert_eq!((month.whole[F::Up], book.spans[0][0].all()[F::Cpu]), (8, 120));
        assert_eq!((book.programs[0].first, book.programs[0].last), (20_000 * 1440, 500_000 * 60));
    }

    #[test]
    fn so_os_que_importam_ficam() {
        let mut span = Span::default();
        for id in 0..500 {
            let mut total = Total::default();
            (total[F::Cpu], total[F::Memory]) = (id as u64, 500 - id as u64);
            span.programs.insert(id, total);
        }
        span.trim(40);
        assert_eq!(span.programs.len(), 80);
        assert!(span.programs.contains_key(&499) && span.programs.contains_key(&0));
    }
}
