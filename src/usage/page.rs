//! A página "Uso por programa" e a caixa com o uso de um programa em cada hora, dia e mês.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard};

use super::{Book, F, Span, Total, around, clock, enabled};
use crate::metrics::Metrics;
use crate::perf::{bytes, decimal, thousands};
use crate::sections::{Data, Row};
use crate::sheet::{self, Page, Shape, ours, value};

pub const CELL_WEIGHS: usize = 22;
pub const CELL_GPU: usize = 36;
pub const CELL_FRONT: usize = 46;
pub const CELL_NOTES: usize = 58;
pub const CELL_COMPANY: usize = 59;
pub const CELL_PID: usize = 61;
const CELL_FIRST: usize = 62;
const CELLS: usize = 63;

/// Quantos programas aparecem de cada hora, de cada dia e de cada mês que passou.
const LISTED: usize = 12;
const NOT_TOLD: &str = "não informado";
pub const EVERYONE: &str = "Todos os programas";

const HOUR_BY_HOUR: &str = "Hora a hora";
const DAY_BY_DAY: &str = "Dia a dia";
const MONTH_BY_MONTH: &str = "Mês a mês";

/// O primeiro nível da árvore, e o botão do filtro: o período.
pub fn period_of(title: &str) -> String {
    title.split(" — ").next().unwrap_or(title).to_string()
}

/// O programa de uma linha; `None` na de todos juntos.
pub fn name_of(row: &str) -> Option<&str> {
    row.rsplit_once('|').map(|(_, name)| name).filter(|name| !name.is_empty())
}

fn time_text(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

/// O dia e a hora de um minuto (de 1970), aqui: "24/12/2026 10:20".
fn local(minute: i64) -> String {
    crate::process::local_time((minute * 60 + 11_644_473_600) * 10_000_000).get(..16).unwrap_or("").to_string()
}

/// "14:05", ou com o dia na frente, se não foi hoje.
fn moment(minute: i64, offset: i64, today: i64) -> String {
    let full = local(minute);
    let (Some(date), Some(time)) = (full.get(..5), full.get(11..)) else { return String::new() };
    if (minute * 60 + offset).div_euclid(86_400) == today { time.to_string() } else { format!("{date} {time}") }
}

fn day_text(day: i64, offset: i64) -> String {
    // Ao meio-dia: um horário de verão no caminho não troca o dia.
    local((day * 86_400 + 43_200 - offset).div_euclid(60)).get(..10).unwrap_or("").to_string()
}

fn month_text(month: i64) -> String {
    format!("{:02}/{}", month.rem_euclid(12) + 1, month.div_euclid(12))
}

fn percent(value: f64, places: usize) -> String {
    format!("{} %", decimal(value, places))
}

/// Vazio quando não houve nada: o zero em toda parte esconde o que importa.
fn some(value: u64, text: impl Fn(f64) -> String) -> String {
    if value == 0 { String::new() } else { text(value as f64) }
}

fn part(value: u64, whole: u64) -> String {
    if value == 0 || whole == 0 { String::new() } else { percent((value as f64 / whole as f64 * 100.0).min(100.0), 1) }
}

// --- O que se sabe do arquivo ----------------------------------------------------------------

/// A empresa e a descrição de cada arquivo, lidas à parte e uma vez só: na lista há programas
/// que já se fecharam.
#[derive(Default)]
struct Files {
    known: Option<HashMap<String, (String, String)>>,
    wanted: Vec<String>,
    busy: bool,
}

static FILES: Mutex<Files> = Mutex::new(Files { known: None, wanted: Vec::new(), busy: false });

fn files() -> MutexGuard<'static, Files> {
    FILES.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn about(files: &mut Files, path: &str) -> (String, String) {
    if path.is_empty() || path.starts_with("\\\\") {
        return Default::default();
    }
    if let Some(found) = files.known.as_ref().and_then(|known| known.get(path)) {
        return found.clone();
    }
    if !files.wanted.iter().any(|wanted| wanted == path) {
        files.wanted.push(path.to_string());
    }
    Default::default()
}

fn read_files() {
    loop {
        // Fica na lista enquanto é lido, para não ser pedido de novo.
        let next = {
            let mut files = files();
            let next = files.wanted.first().cloned();
            files.busy = next.is_some();
            next
        };
        let Some(path) = next else { return };
        let info = crate::process::file_info(&path);
        let mut files = files();
        files.known.get_or_insert_with(HashMap::new).insert(path.clone(), (info.company, info.description));
        files.wanted.retain(|wanted| *wanted != path);
    }
}

// --- O que se passa agora --------------------------------------------------------------------

/// O que as cópias abertas de um programa usam neste instante.
#[derive(Clone, Copy, Default)]
struct Now {
    cpu: f32,
    memory: u64,
    disk: f32,
    net: f32,
    gpu: f32,
    copies: u32,
    /// A cópia que mais ocupa memória: é a ela que o menu se refere.
    pid: u32,
    largest: u64,
}

impl Now {
    fn add(&mut self, other: &Now) {
        self.cpu += other.cpu;
        self.memory += other.memory;
        self.disk += other.disk;
        self.net += other.net;
        self.gpu = (self.gpu + other.gpu).min(100.0);
        self.copies += other.copies;
        if other.largest >= self.largest {
            (self.pid, self.largest) = (other.pid, other.largest);
        }
    }
}

fn open_now(m: &Metrics) -> HashMap<String, Now> {
    let physical = m.disk_ready == Some(true);
    let mut open: HashMap<String, Now> = HashMap::new();
    for p in m.procs.values().filter(|p| p.pid != 0 && p.ended.is_none()) {
        let memory = p.own_memory();
        let disk = if physical { p.disk.map_or(0.0, |(rates, _)| rates[0] + rates[1]) } else { p.io[0] + p.io[1] };
        let one = Now { cpu: p.cpu, memory, disk, net: p.net[0] + p.net[1], gpu: p.gpu, copies: 1, pid: p.pid, largest: memory };
        open.entry(p.name.to_lowercase()).or_default().add(&one);
    }
    open
}

// --- A página --------------------------------------------------------------------------------

/// Uma parte da página: o título, o caminho na árvore e os períodos somados nela.
struct Slice<'a> {
    title: String,
    path: Vec<String>,
    spans: Vec<&'a Span>,
    limit: usize,
    /// Vai até este instante: o que se passa agora também se mostra.
    current: bool,
    /// Os dias com que se compara (contados de 1970), se for o caso.
    compared: Option<std::ops::RangeInclusive<i64>>,
}

/// O que vale para todas as linhas da página.
struct Scene<'a> {
    book: &'a Book,
    offset: i64,
    today: i64,
    processors: f64,
    installed: u64,
    /// A rede de cada processo está sendo medida: um zero quer dizer que não usou.
    measured: bool,
    /// Este Windows não diz o que cada processo leva aos discos.
    logical: bool,
    open: HashMap<String, Now>,
    everyone: Now,
    busiest: f32,
}

/// O que se escreve de um programa, ou de todos juntos, num período.
struct Line<'a> {
    total: &'a Total,
    whole: &'a Total,
    seen: u64,
    now: Option<&'a Now>,
    /// O uso médio de costume (0 a 1 de todos os processadores), se há com que comparar.
    usual: Option<f64>,
}

impl Scene<'_> {
    fn average(&self, total: &Total, seen: u64) -> f64 {
        (total[F::Cpu] as f64 / 1e7 / seen.max(1) as f64 / self.processors * 100.0).min(100.0)
    }

    /// Os números de uma linha, na ordem das colunas; o nome e o arquivo entram depois.
    fn cells(&self, line: &Line) -> Vec<String> {
        let Line { total: t, whole, seen, now, usual } = *line;
        let mut cells = vec![String::new(); CELLS];
        let mut put = |cell: usize, text: String| cells[cell] = text;
        let at = |field: F| if t[field] == 0 { String::new() } else { moment(t[field] as i64, self.offset, self.today) };
        let size = |field: F| some(t[field], bytes);
        let rate = |value: u64| some(value, |value| format!("{}/s", bytes(value)));
        let time = |seconds: u64| some(seconds, |seconds| time_text(seconds as u64));
        let average = self.average(t, seen);
        // Sem a medição de rede por processo, zero não quer dizer que não usou.
        let net = |value: u64, text: String| if value == 0 && !self.measured { NOT_TOLD.to_string() } else { text };
        let carried = t[F::Down] + t[F::Up];
        put(1, percent(average, 2));
        put(2, time_text(t[F::Cpu] / 10_000_000));
        put(3, percent(t[F::CpuPeak] as f64 / 100.0, 1));
        put(4, if t[F::CpuPeak] > 0 { at(F::CpuPeakAt) } else { String::new() });
        put(5, thousands(t[F::Memory] / 1024));
        put(6, size(F::Read));
        put(7, size(F::Written));
        put(8, net(t[F::Down], size(F::Down)));
        put(9, net(t[F::Up], size(F::Up)));
        put(10, time_text(t[F::Open]));
        if let Some(now) = now {
            put(12, percent(now.cpu as f64, 1));
            put(13, thousands(now.memory / 1024));
            put(14, rate(now.disk as u64));
            let share = if self.everyone.disk > 0.0 { now.disk / self.everyone.disk * self.busiest } else { 0.0 };
            put(15, if share >= 0.05 { percent(share as f64, 1) } else { String::new() });
            put(16, net(now.net as u64, rate(now.net as u64)));
            put(17, if now.gpu >= 0.05 { percent(now.gpu as f64, 1) } else { String::new() });
        }
        // As partes do todo: do que foi usado, menos na memória, que é da instalada.
        let moved = |total: &Total| if whole[F::DiskRead] + whole[F::DiskWritten] > 0 { total[F::DiskRead] + total[F::DiskWritten] } else { total[F::Read] + total[F::Written] };
        put(18, part(t[F::Cpu], whole[F::Cpu]));
        put(19, part(moved(t), moved(whole)));
        let busy = t[F::Busy] as f64 / 10.0 / seen.max(1) as f64;
        put(20, if busy >= 0.005 { percent(busy.min(100.0), 2) } else { String::new() });
        put(21, part(t[F::Memory], self.installed));
        let gpu = (t[F::GpuSeen] > 0).then(|| t[F::Gpu] as f64 / 100.0 / whole[F::GpuSeen].max(1) as f64);
        put(CELL_WEIGHS, weighs([average, t[F::Memory] as f64 / self.installed.max(1) as f64 * 100.0, busy, gpu.unwrap_or(0.0)]).to_string());
        put(23, net(carried, part(carried, whole[F::Down] + whole[F::Up])));
        let disk = |field: F| if self.logical && t[field] == 0 { NOT_TOLD.to_string() } else { size(field) };
        put(24, disk(F::DiskRead));
        put(25, disk(F::DiskWritten));
        put(26, rate(moved(t) / seen.max(1)));
        put(27, rate(t[F::DiskPeak]));
        put(28, if t[F::DiskPeak] > 0 { at(F::DiskPeakAt) } else { String::new() });
        put(29, some(t[F::Operations], |value| thousands(value as u64)));
        put(30, some(t[F::MemorySum] / t[F::Open].max(1), |value| thousands(value as u64)));
        put(31, if t[F::Memory] > 0 { at(F::MemoryAt) } else { String::new() });
        put(32, some(t[F::HardFaults], |value| thousands(value as u64)));
        put(33, part(t[F::Kernel], t[F::Cpu]));
        put(34, some(t[F::Switches] / t[F::Open].max(1), |value| thousands(value as u64)));
        put(35, rate(t[F::NetPeak]));
        if let Some(gpu) = gpu.filter(|_| t[F::GpuPeak] > 0) {
            put(CELL_GPU, percent(gpu.min(100.0), 2));
            put(37, percent(t[F::GpuPeak] as f64 / 100.0, 1));
            put(38, at(F::GpuPeakAt));
        }
        put(39, size(F::GpuMemory));
        let npu = t[F::Npu] as f64 / 100.0 / whole[F::GpuSeen].max(1) as f64;
        put(40, if npu >= 0.005 { percent(npu.min(100.0), 2) } else { String::new() });
        put(41, if t[F::NetPeak] > 0 { at(F::NetPeakAt) } else { String::new() });
        put(42, some(t[F::Starts], |value| thousands(value as u64)));
        put(43, some(t[F::Copies], |value| thousands(value as u64)));
        put(44, part(t[F::Open], seen));
        put(45, at(F::Last));
        put(CELL_FRONT, time(t[F::Front] / 1000));
        put(47, time(t[F::Active] / 1000));
        put(48, some(t[F::Turns], |value| thousands(value as u64)));
        put(49, part(t[F::Front] / 1000, seen));
        for (cell, field) in [(50, F::Sound), (51, F::Camera), (52, F::Microphone), (53, F::Location)] {
            put(cell, time(t[field].min(seen)));
        }
        put(54, some(t[F::Energy] / 3600, |value| format!("{} Wh", decimal(value / 1000.0, 2))));
        put(55, some(t[F::Threads], |value| thousands(value as u64)));
        put(56, some(t[F::Handles], |value| thousands(value as u64)));
        let ratio = usual.filter(|usual| *usual >= 0.01).map(|usual| average / usual);
        put(57, ratio.map_or(String::new(), |ratio| format!("{} ×", decimal(ratio, 1))));
        put(CELL_PID, now.filter(|now| now.copies > 0).map_or(String::new(), |now| now.pid.to_string()));
        cells
    }

    /// O que chama a atenção num programa.
    fn notes(&self, first: i64, line: &Line) -> String {
        let mut notes = Vec::new();
        // "Novo" só faz sentido quando já se olhava antes de ele chegar.
        let started = self.book.programs.iter().map(|program| program.first).filter(|first| *first > 0).min().unwrap_or(0);
        const WEEK: i64 = 7 * 1440;
        let newest = self.book.programs.iter().map(|program| program.last).max().unwrap_or(0);
        if first > started + WEEK && first > newest - WEEK {
            notes.push(format!("visto pela primeira vez em {}", local(first)));
        }
        let average = self.average(line.total, line.seen);
        if line.usual.is_some_and(|usual| average >= 1.0 && average >= 3.0 * usual) {
            notes.push("usa o processador bem mais que de costume".to_string());
        }
        let grown = (line.total[F::MemorySum] / line.total[F::Open].max(1)).saturating_mul(3);
        if line.total[F::Memory] / 1024 > grown && line.total[F::Memory] > 1 << 30 {
            notes.push("a memória passou de três vezes a média".to_string());
        }
        notes.join("; ")
    }

    fn push(&self, data: &mut Data, files: &mut Files, slice: Slice) {
        let mut sums: BTreeMap<usize, Total> = BTreeMap::new();
        let mut whole = Total::default();
        for span in &slice.spans {
            whole.add(&span.all());
            span.programs.iter().for_each(|(id, total)| sums.entry(*id).or_default().add(total));
        }
        if sums.is_empty() {
            return;
        }
        let seen: u64 = slice.spans.iter().map(|span| span.seen).sum();
        let mut list: Vec<(usize, Total)> = sums.into_iter().collect();
        list.sort_by(|a, b| b.1[F::Cpu].cmp(&a.1[F::Cpu]).then(b.1[F::Memory].cmp(&a.1[F::Memory])).then(a.0.cmp(&b.0)));
        // Com três dias de fora do período já há um costume.
        let others: Vec<&Span> = slice.compared.iter().flat_map(|days| self.book.spans[1].iter().filter(|day| !days.contains(&day.at))).collect();
        let before: u64 = others.iter().map(|day| day.seen).sum();
        let usual = |cpu: u64| (others.len() >= 3 && before > 0).then(|| cpu as f64 / 1e7 / before as f64 / self.processors * 100.0);
        let path: Vec<&str> = slice.path.iter().map(String::as_str).collect();
        let group = data.group(slice.title.clone(), &path);
        let line = Line { total: &whole, whole: &whole, seen, now: slice.current.then_some(&self.everyone), usual: usual(others.iter().map(|day| day.all()[F::Cpu]).sum()) };
        let mut cells = self.cells(&line);
        cells[0] = EVERYONE.to_string();
        // O que não é de um programa só não se soma: seria um número sem sentido.
        for cell in [10, 44, 45, CELL_FRONT, 47, 48, 49, 50, 51, 52, 53, CELL_WEIGHS, CELL_PID] {
            cells[cell].clear();
        }
        cells[10] = time_text(seen);
        data.rows.push(Row { key: format!("{}|", slice.title), cells, icon: String::new(), group });
        for (id, total) in list.into_iter().take(slice.limit) {
            let program = &self.book.programs[id];
            let now = self.open.get(&program.name.to_lowercase());
            let cpu = others.iter().filter_map(|day| day.programs.get(&id)).map(|total| total[F::Cpu]).sum();
            let line = Line { total: &total, whole: &whole, seen, now: now.filter(|_| slice.current), usual: usual(cpu) };
            let mut cells = self.cells(&line);
            cells[0] = program.name.clone();
            cells[11] = program.path.clone();
            cells[CELL_NOTES] = self.notes(program.first, &line);
            (cells[CELL_COMPANY], cells[60]) = about(files, &program.path);
            cells[CELL_FIRST] = if program.first > 0 { moment(program.first, self.offset, self.today) } else { String::new() };
            // O menu vale também nas horas que passaram, se ele ainda está aberto.
            cells[CELL_PID] = now.map_or(String::new(), |now| now.pid.to_string());
            data.rows.push(Row { key: format!("{}|{}", slice.title, program.name), cells, icon: program.path.clone(), group });
        }
    }
}

/// De que recurso ele toma a maior parte; nada, se não pesa em nenhum.
fn weighs(parts: [f64; 4]) -> &'static str {
    let (place, most) = parts.into_iter().enumerate().rev().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or_default();
    if most < 1.0 { "" } else { ["Processador", "Memória", "Disco", "Placa de vídeo"][place] }
}

fn whole<'a>(title: &str, spans: Vec<&'a Span>, current: bool, compared: Option<std::ops::RangeInclusive<i64>>) -> Slice<'a> {
    Slice { title: title.to_string(), path: Vec::new(), spans, limit: usize::MAX, current, compared }
}

/// Os períodos, do que está em curso para os que passaram.
fn slices(book: &Book, now: i64, offset: i64) -> Vec<Slice<'_>> {
    let [hours, days, months] = &book.spans;
    let (hour, today) = (now.div_euclid(3600), (now + offset).div_euclid(86_400));
    let month = super::month_of(today);
    let recent = |first: i64, last: i64| days.iter().filter(|day| (today - first..=today - last).contains(&day.at)).collect::<Vec<_>>();
    let mut out = vec![whole("Nesta hora", hours.iter().filter(|span| span.at == hour).collect(), true, Some(today..=today)), whole("Hoje", recent(0, 0), true, Some(today..=today))];
    if hours.iter().any(|span| span.at < hour) {
        out.push(whole("Últimas 24 horas", hours.iter().filter(|span| span.at > hour - 24).collect(), true, Some(today - 1..=today)));
    }
    out.push(whole("Ontem", recent(1, 1), false, Some(today - 1..=today - 1)));
    // Só com mais de um dia guardado: senão seria a mesma lista outra vez.
    if days.len() > 1 {
        out.push(whole("Últimos 7 dias", recent(6, 0), true, None));
    }
    if days.iter().any(|day| day.at <= today - 7) {
        out.push(whole("Últimos 30 dias", recent(29, 0), true, None));
    }
    let mut each = |name: &str, label: String, span, current| {
        out.push(Slice { title: format!("{name} — {label}"), path: vec![name.to_string(), label], spans: vec![span], limit: LISTED, current, compared: None });
    };
    for span in hours.iter().rev().filter(|span| span.at != hour) {
        each(HOUR_BY_HOUR, moment(span.at * 60, offset, today), span, false);
    }
    for span in days.iter().rev().filter(|span| span.at < today - 1) {
        each(DAY_BY_DAY, day_text(span.at, offset), span, false);
    }
    for span in months.iter().rev().filter(|_| months.len() > 1) {
        each(MONTH_BY_MONTH, month_text(span.at), span, span.at == month);
    }
    out
}

pub fn section(m: &Metrics) -> Data {
    let mut data = Data::default();
    let (now, offset) = clock();
    if !enabled() {
        data.note = "O registro está desligado: Opções, aba Histórico.".to_string();
    }
    let book = super::book();
    let open = open_now(m);
    let mut everyone = Now::default();
    open.values().for_each(|one| everyone.add(one));
    let scene = Scene {
        book: &book,
        offset,
        today: (now + offset).div_euclid(86_400),
        processors: m.core_hist.len().max(1) as f64,
        installed: m.mem_total,
        measured: crate::etwnet::running(),
        logical: m.disk_ready == Some(false),
        open,
        everyone,
        busiest: around::busiest(m),
    };
    let mut files = files();
    for slice in slices(&book, now, offset) {
        scene.push(&mut data, &mut files, slice);
    }
    if !files.busy && !files.wanted.is_empty() {
        files.busy = std::thread::Builder::new().name("usage".into()).spawn(read_files).is_ok();
    }
    data
}

// --- Um programa, período a período ----------------------------------------------------------

pub const BY_PERIOD: Shape = Shape {
    key: "usage.periods",
    columns: &[
        ("Período", 120, false),
        ("CPU média", 80, true),
        ("Maior uso de CPU", 110, true),
        ("Maior memória (K)", 115, true),
        ("Disco", 80, true),
        ("Uso do disco", 90, true),
        ("Rede", 80, true),
        ("GPU média", 80, true),
        ("Tempo aberto", 100, true),
        ("Em uso", 100, true),
        ("Vezes aberto", 90, true),
    ],
    every: 5,
    folders: false,
};

/// As horas, os dias e os meses de um programa, do mais novo para o mais antigo.
pub fn of_program(name: &str, processors: usize) -> Page {
    let (_, offset) = clock();
    let today = (clock().0 + offset).div_euclid(86_400);
    let book = super::book();
    let Some(id) = book.ids.get(&name.to_lowercase()) else { return Page::notice("Nada foi guardado deste programa.") };
    let mut rows = Vec::new();
    for (place, group) in [HOUR_BY_HOUR, DAY_BY_DAY, MONTH_BY_MONTH].into_iter().enumerate() {
        for span in book.spans[place].iter().rev() {
            let Some(t) = span.programs.get(id) else { continue };
            let label = match place {
                0 => moment(span.at * 60, offset, today),
                1 => day_text(span.at, offset),
                _ => month_text(span.at),
            };
            let seen = span.seen.max(1) as f64;
            let number = |amount: f64, text: String| value(if amount > 0.0 { text } else { String::new() }, amount);
            let cpu = (t[F::Cpu] as f64 / 1e7 / seen / processors.max(1) as f64 * 100.0).min(100.0);
            let disk = if t[F::DiskRead] + t[F::DiskWritten] > 0 { t[F::DiskRead] + t[F::DiskWritten] } else { t[F::Read] + t[F::Written] } as f64;
            let busy = (t[F::Busy] as f64 / 10.0 / seen).min(100.0);
            let net = (t[F::Down] + t[F::Up]) as f64;
            let gpu = t[F::Gpu] as f64 / 100.0 / span.all()[F::GpuSeen].max(1) as f64;
            rows.push(sheet::row(
                group,
                [
                    value(label, span.at as f64),
                    value(percent(cpu, 2), cpu),
                    value(percent(t[F::CpuPeak] as f64 / 100.0, 1), t[F::CpuPeak] as f64),
                    value(thousands(t[F::Memory] / 1024), t[F::Memory] as f64),
                    number(disk, bytes(disk)),
                    number(busy, percent(busy, 2)),
                    number(net, bytes(net)),
                    number(gpu, percent(gpu, 2)),
                    value(time_text(t[F::Open]), t[F::Open] as f64),
                    number(t[F::Front] as f64, time_text(t[F::Front] / 1000)),
                    ours(some(t[F::Starts], |value| thousands(value as u64))),
                ],
            ));
        }
    }
    if rows.is_empty() { Page::notice("Nada foi guardado deste programa.") } else { Page { rows, pending: false } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textos() {
        assert_eq!((time_text(59), time_text(61), time_text(7265)), ("59 s".into(), "1 min 1 s".into(), "2 h 1 min".into()));
        assert_eq!((period_of("Hora a hora — 14:00"), period_of("Hoje")), (HOUR_BY_HOUR.to_string(), "Hoje".to_string()));
        assert_eq!((name_of("Hora a hora — 14:00|a.exe"), name_of("Hoje|")), (Some("a.exe"), None));
        assert_eq!((month_text(2026 * 12 + 11), month_text(2027 * 12)), ("12/2026".into(), "01/2027".into()));
        assert_eq!((part(1, 4), part(9, 4), part(0, 4), part(1, 0)), ("25,0 %".into(), "100,0 %".into(), String::new(), String::new()));
        assert_eq!((weighs([0.5, 0.2, 0.9, 0.0]), weighs([5.0, 7.0, 30.0, 2.0])), ("", "Disco"));
    }

    fn scene(book: &Book) -> Scene<'_> {
        let a = Now { cpu: 12.5, memory: 2048, disk: 3.0 * 1024.0, copies: 2, pid: 44, ..Now::default() };
        let everyone = Now { disk: 4.0 * 1024.0, ..a };
        Scene { book, offset: 0, today: 100, processors: 2.0, installed: 1 << 20, measured: true, logical: false, open: [("a.exe".to_string(), a)].into(), everyone, busiest: 80.0 }
    }

    fn day(at: i64, cpu: u64) -> Span {
        let mut total = Total::default();
        (total[F::Cpu], total[F::CpuPeak], total[F::CpuPeakAt], total[F::Open]) = (cpu * 10_000_000, 5000, at as u64 * 1440 + 65, 100);
        (total[F::Memory], total[F::Busy], total[F::DiskRead], total[F::GpuSeen], total[F::Gpu], total[F::GpuPeak]) = (1 << 18, 40_000, 3 << 20, 100, 100_000, 2000);
        let mut whole = total;
        (whole[F::Cpu], whole[F::DiskRead], whole[F::Busy]) = (4 * total[F::Cpu], 4 << 20, 50_000);
        Span { at, seen: 100, whole, programs: [(0, total)].into() }
    }

    #[test]
    fn uma_linha_por_programa_e_uma_de_todos() {
        let mut book = Book::default();
        book.id("A.exe");
        book.spans[1].extend([day(97, 10), day(98, 10), day(99, 10), day(100, 80)]);
        let scene = scene(&book);
        let mut data = Data::default();
        for slice in slices(&book, 100 * 86_400 + 60, 0) {
            scene.push(&mut data, &mut Files::default(), slice);
        }
        assert_eq!(data.groups, ["Hoje", "Ontem", "Últimos 7 dias", "Dia a dia — 09/04/1970", "Dia a dia — 08/04/1970"].map(String::from).to_vec());
        let row = data.rows.iter().find(|row| row.key == "Hoje|A.exe").unwrap();
        let shown = |cells: &[usize]| cells.iter().map(|cell| row.cells[*cell].as_str()).collect::<Vec<_>>();
        assert_eq!(row.cells.len(), crate::sections::SECTIONS[crate::sections::USAGE].columns.len());
        // 80 s em 100, de dois processadores; e o disco, 40 s ocupado por ele.
        assert_eq!(shown(&[1, 3, 18, 19, 20, 21, CELL_WEIGHS, CELL_GPU]), ["40,00 %", "50,0 %", "25,0 %", "75,0 %", "40,00 %", "25,0 %", "Processador", "10,00 %"]);
        assert_eq!(shown(&[12, 13, 14, 15, CELL_PID]), ["12,5 %", "2", "3 KB/s", "60,0 %", "44"]);
        // Oito vezes o costume dos outros três dias.
        assert_eq!((shown(&[57]), row.cells[CELL_NOTES].is_empty()), (vec!["8,0 ×"], false));
        let past = data.rows.iter().find(|row| row.key == "Ontem|A.exe").unwrap();
        assert_eq!((past.cells[12].as_str(), past.cells[CELL_PID].as_str()), ("", "44"), "o de agora não é de ontem");
        let all = data.rows.iter().find(|row| row.key == "Hoje|").unwrap();
        assert_eq!((all.cells[0].as_str(), all.cells[18].as_str(), all.cells[20].as_str(), name_of(&all.key)), (EVERYONE, "100,0 %", "50,00 %", None));
    }
}
