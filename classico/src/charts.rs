//! A página Performance: os gráficos, os números de agora e quem mais consome.

mod blocks;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::{APP, App, forget, save, with};
use crate::aw;
use crate::cell::Global;
use crate::draw::{BLUE, Frame, GREEN, OLIVE, RED, blend, spot};
use crate::limits::Unit;
use crate::past::{History, PERIODS, Trace, UNKNOWN};
use crate::sensors::{chart_setting, undrawn};
use crate::sys::permille;
use crate::text::*;
use crate::ui::{Menu, copy};
use crate::win::*;

/// As seções da página: a chave gravada e o nome. A ordem na página é a de `items`.
pub const SECTIONS: [(&str, &str); 17] = [
    ("charts.cpu", "Uso de CPU"),
    ("charts.cores", "Processadores lógicos"),
    ("charts.memory", "RAM / swap usadas"),
    ("charts.disk", "Disco"),
    ("charts.net", "Uso de rede"),
    ("charts.faults", "Páginas buscadas por segundo"),
    ("charts.drives", "Cada disco"),
    ("charts.io", "E/S: leituras, gravações, outros"),
    ("charts.sensors", "Temperaturas e consumo"),
    ("charts.numbers", "Números de agora"),
    ("charts.top", "Quem mais consome agora"),
    ("charts.clock", "Frequência do processador"),
    ("charts.kernel", "Tempo do Windows e dos drivers"),
    ("charts.activity", "Ritmo do Windows"),
    ("charts.counts", "Processos, threads e identificadores"),
    ("charts.composition", "Composição da memória"),
    ("charts.response", "Resposta e velocidade dos discos"),
];

const GRID: u32 = 0xDDE7F1;
const TEXT: u32 = 0x1F1F1F;
const DIM: u32 = 0x5C5C5C;
const PALETTE: [u32; 8] = [BLUE, RED, GREEN, OLIVE, 0x8E44AD, 0xE67E22, 0x16A085, 0x5D6D7E];
/// Quantas curvas cabem num gráfico, e quantas linhas a legenda dele.
const MOST: usize = 12;
const LEGEND_ROWS: i32 = 3;

/// Onde está o mouse, quanto a página rolou e a altura dela toda.
static MOUSE: Global<Option<Point>> = Global::new(None);
static SCROLL: Global<i32> = Global::new(0);

struct Series {
    name: String,
    trace: Trace,
    color: u32,
    /// A área debaixo é pintada.
    filled: bool,
    unit: Unit,
    /// Como se escreve o valor de agora.
    now: String,
}

struct Chart {
    title: String,
    series: Vec<Series>,
    /// Uma linha a mais depois dos valores.
    note: String,
    top: u32,
    /// Quantas colunas da página ocupa (de 12).
    span: i32,
}

enum Item {
    Chart(Chart),
    Block(blocks::Block),
}

/// O que cada gráfico precisa saber para nascer.
struct Maker<'a> {
    app: &'a App,
    period: usize,
    items: Vec<Item>,
}

impl Maker<'_> {
    fn on(&self, section: &str) -> bool {
        self.app.config.on(SECTIONS.iter().find(|(key, _)| key.strip_prefix("charts.") == Some(section)).map_or("", |s| s.0), true)
    }

    fn series(&self, name: &str, history: &History, color: u32, filled: bool, unit: Unit) -> Series {
        let now = history.last().map_or("—".to_string(), |now| unit.text(undrawn(unit, now)));
        Series { name: name.to_string(), trace: history.trace(self.period), color, filled, unit, now }
    }

    /// `least`: a escala nunca é menor que isto; sem limite de cima, um pouco mais que o maior valor.
    fn chart(&mut self, title: String, series: Vec<Series>, least: u32, most: Option<u32>, span: i32) {
        let peak = series.iter().map(|one| one.trace.max()).max().unwrap_or(0);
        let top = most.unwrap_or_else(|| (peak as u64 * 11 / 10).min(UNKNOWN as u64) as u32).max(least);
        self.items.push(Item::Chart(Chart { title, series, note: String::new(), top, span }));
    }

    fn one(&mut self, title: String, history: &History, color: u32, unit: Unit, least: u32, most: Option<u32>, span: i32) {
        let series = Vec::from([self.series(&title, history, color, true, unit)]);
        self.chart(title, series, least, most, span);
    }

    /// As medidas que a página Sensores também tem; as que este Windows não informa não vêm.
    fn measures(&self, keys: &[(&str, &'static str)]) -> Vec<Series> {
        let found = keys.iter().filter_map(|(key, name)| self.app.sensors.past(key).map(|past| (name, past))).enumerate();
        found.map(|(i, (name, (unit, history)))| self.series(&tr(name), history, PALETTE[i % PALETTE.len()], i == 0, *unit)).collect()
    }

    /// Um gráfico para cada medida, na mesma linha.
    fn each(&mut self, keys: &[(&str, &'static str)]) {
        let found = self.measures(keys);
        let span = 12 / (found.len().max(1) as i32);
        for mut series in found {
            (series.color, series.filled) = (BLUE, true);
            self.chart(series.name.clone(), Vec::from([series]), 10, None, span);
        }
    }

    /// Todas as medidas de uma unidade num gráfico só.
    fn every(&mut self, title: &'static str, wanted: Unit, least: u32, span: i32) {
        let app = self.app;
        let found: Vec<Series> = app.sensors.all().iter().filter(|(reading, _)| reading.unit == wanted).take(MOST).enumerate()
            .filter_map(|(i, (reading, _))| {
                let name = if reading.device == reading.label { reading.label.clone() } else { format!("{}: {}", reading.device, reading.label) };
                app.sensors.past(&reading.key).map(|(unit, history)| self.series(&name, history, PALETTE[i % PALETTE.len()], false, *unit))
            })
            .collect();
        if !found.is_empty() {
            self.chart(tr(title), found, least, None, span);
        }
    }
}

fn items(app: &App) -> Vec<Item> {
    let sys = &app.sys;
    let mut make = Maker { app, period: PERIODS[period(app)], items: Vec::new() };
    if make.on("cpu") {
        make.one(tr("Uso de CPU"), &sys.cpu_history, BLUE, Unit::PerMille, 1000, Some(1000), 12);
        let top = sys.processes.iter().filter(|p| p.pid != 0).max_by_key(|p| p.cpu).filter(|p| p.cpu.unwrap_or(0) > 0);
        if let (Some(process), Some(Item::Chart(chart))) = (top, make.items.last_mut()) {
            chart.note = fill("Maior consumo: {0} ({1} %)", &[&process.name, &tenths(process.cpu.unwrap_or(0) as u64)]);
        }
    }
    if make.on("cores") && sys.cores.len() > 1 {
        let span = match sys.cores.len() {
            2 => 6,
            3 => 4,
            4 => 3,
            _ => 2,
        };
        for (i, history) in sys.core_history.iter().enumerate() {
            make.one(fill("Processador lógico {0}", &[&(i + 1).to_string()]), history, BLUE, Unit::PerMille, 1000, Some(1000), span);
        }
    }
    if make.on("numbers") {
        make.items.push(Item::Block(blocks::numbers(app)));
    }
    if make.on("top") {
        make.items.push(Item::Block(blocks::consumers(app)));
    }
    let (clock, kernel) = (
        if make.on("clock") { make.measures(&[("cpu|Frequência", "Frequência do processador")]) } else { Vec::new() },
        if make.on("kernel") { make.measures(&[("cpu|Tempo privilegiado", "Tempo privilegiado"), ("cpu|Tempo em DPC", "Tempo em DPC"), ("cpu|Tempo em interrupções", "Tempo em interrupções")]) } else { Vec::new() },
    );
    let span = if clock.is_empty() || kernel.is_empty() { 12 } else { 6 };
    if !clock.is_empty() {
        make.chart(tr("Frequência do processador"), clock, 100, None, span);
    }
    if !kernel.is_empty() {
        make.chart(tr("Tempo do Windows e dos drivers"), kernel, 50, None, span);
    }
    if make.on("activity") {
        make.each(&[("cpu|Trocas de contexto por segundo", "Trocas de contexto por segundo"), ("cpu|Chamadas ao sistema por segundo", "Chamadas ao sistema por segundo"), ("cpu|Interrupções por segundo", "Interrupções por segundo")]);
    }
    if make.on("counts") {
        make.each(&[("windows|Processos", "Processos"), ("windows|Threads", "Threads"), ("windows|Identificadores", "Identificadores")]);
    }
    let faults = make.on("faults") && sys.faults.is_some();
    if make.on("memory") {
        let series = Vec::from([make.series("RAM", &sys.ram_history, BLUE, true, Unit::PerMille), make.series("Swap", &sys.swap_history, OLIVE, false, Unit::PerMille)]);
        make.chart(tr("RAM / swap usadas"), series, 1000, Some(1000), if faults { 6 } else { 12 });
    }
    if faults {
        let span = if make.on("memory") { 6 } else { 12 };
        make.one(tr("Páginas buscadas por segundo"), &sys.fault_history, OLIVE, Unit::Count, 100, None, span);
    }
    if make.on("composition") {
        make.items.push(Item::Block(blocks::composition(app)));
    }
    if make.on("io") && sys.files.is_some() {
        for (history, name) in sys.file_history.iter().zip(["Leituras E/S", "Gravações E/S", "Outros E/S"]) {
            make.one(tr(name), history, BLUE, Unit::Rate, 10_240, None, 4);
        }
    }
    if make.on("disk") {
        let series = Vec::from([make.series(&tr("leituras"), &sys.read_history, GREEN, true, Unit::Rate), make.series(&tr("gravações"), &sys.write_history, RED, false, Unit::Rate)]);
        make.chart(tr("Disco"), series, 10_240, None, if make.on("net") { 6 } else { 12 });
    }
    if make.on("net") {
        let unit = Unit::Traffic(app.config.on("net.bits", false));
        let series = Vec::from([make.series(&tr("Recebimento"), &sys.down_history, BLUE, true, unit), make.series(&tr("Envio"), &sys.up_history, RED, false, unit)]);
        make.chart(tr("Uso de rede"), series, 10_240, None, if make.on("disk") { 6 } else { 12 });
    }
    let named = |drive: &crate::sys::Drive| {
        let name = fill("disco {0}", &[&drive.number.to_string()]);
        if drive.name.is_empty() { name } else { format!("{name}: {}", drive.name) }
    };
    // Com um disco só, o de cima já é ele.
    if make.on("drives") && sys.drives.len() > 1 {
        for drive in &sys.drives {
            let series = Vec::from([make.series(&tr("leituras"), &drive.read_history, GREEN, true, Unit::Rate), make.series(&tr("gravações"), &drive.write_history, RED, false, Unit::Rate)]);
            make.chart(named(drive), series, 10_240, None, if sys.drives.len() == 2 { 6 } else { 4 });
        }
    }
    if make.on("response") && !sys.drives.is_empty() {
        for (title, unit, least, most) in [("Carga dos discos (tempo ocupado)", Unit::PerMille, 1000, Some(1000)), ("Tempo por operação dos discos", Unit::Wait, 100, None)] {
            let series = sys.drives.iter().take(MOST).enumerate().map(|(i, drive)| {
                let history = if unit == Unit::Wait { &drive.wait_history } else { &drive.load_history };
                make.series(&named(drive), history, PALETTE[i % PALETTE.len()], sys.drives.len() == 1, unit)
            });
            let series = series.collect();
            make.chart(tr(title), series, least, most, 6);
        }
    }
    if make.on("sensors") {
        let has = |unit: Unit| app.sensors.all().iter().any(|(reading, _)| reading.unit == unit);
        let span = if has(Unit::Celsius) && has(Unit::Power) { 6 } else { 12 };
        make.every("Temperaturas", Unit::Celsius, 60, span);
        make.every("Consumo", Unit::Power, 1000, span);
    }
    // Os que a pessoa acrescentou; o de um sensor ausente continua ali, e diz isso.
    let chosen = app.config.names("chart.");
    let span = if chosen.len() == 1 { 12 } else { 6 };
    for (i, setting) in chosen.iter().enumerate() {
        let (reading, past) = app.sensors.charted(setting);
        let name = match reading {
            Some(reading) => full_name(reading),
            None => absent(app.config.get(setting).unwrap_or("")),
        };
        let color = PALETTE[i % PALETTE.len()];
        match past {
            Some((unit, history)) => {
                let most = matches!(unit, Unit::PerMille).then_some(1000).or(matches!(unit, Unit::Percent).then_some(100));
                make.one(name, history, color, *unit, 1, most, span);
            }
            None => make.chart(name, Vec::new(), 1, None, span),
        }
    }
    make.items
}

fn full_name(reading: &crate::sensors::Reading) -> String {
    if reading.device.is_empty() || reading.device == reading.label { reading.label.clone() } else { format!("{}: {}", reading.device, reading.label) }
}

fn absent(name: &str) -> String {
    format!("{name} ({})", tr("ausente"))
}

/// A posição do período escolhido em `PERIODS`.
fn period(app: &App) -> usize {
    (app.config.number("charts.period", 2).max(0) as usize).min(PERIODS.len() - 1)
}

/// Quantos milésimos de segundo há entre um lado e o outro do gráfico.
fn lasting(period: usize, every: u32) -> u64 {
    let join = History::default().trace(period).every;
    (period - join) as u64 * every as u64
}

/// "30 s", "5 min", "1 h": o período em palavras.
fn period_name(period: usize, every: u32) -> String {
    span_text(period as u64 * every as u64 / 1000)
}

fn span_text(seconds: u64) -> String {
    match seconds {
        s if s >= 3600 && s % 3600 == 0 => format!("{} h", s / 3600),
        s if s >= 3600 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        s if s >= 60 && s % 60 == 0 => format!("{} min", s / 60),
        s if s >= 60 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{s} s"),
    }
}

/// De quantos em quantos segundos vai um traço do tempo, para eles não se amontoarem.
fn step(seconds: u64, width: i32, apart: i32) -> u64 {
    const STEPS: [u64; 13] = [10, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14_400, 43_200, 86_400];
    STEPS.into_iter().find(|step| step * width.max(1) as u64 >= apart as u64 * seconds.max(1)).unwrap_or(STEPS[12])
}

/// O que cada linha ocupa: em gráficos, que dividem a altura que sobra, ou num bloco, com a dele.
struct Place {
    area: Rect,
    item: usize,
}

/// Onde fica cada coisa, em linhas de 12 colunas. `fixed`: a altura de um bloco; a dos
/// gráficos é a mesma para todos, nunca menos que `least`. Devolve também a altura de tudo.
fn arrange(spans: &[(i32, Option<i32>)], width: i32, height: i32, gap: i32, least: i32) -> (Vec<Place>, i32) {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for (i, (span, fixed)) in spans.iter().enumerate() {
        match rows.last_mut() {
            Some(row) if fixed.is_none() && row.iter().map(|j| spans[*j].0).sum::<i32>() + span <= 12 => row.push(i),
            _ => rows.push(Vec::from([i])),
        }
    }
    let fixed: i32 = spans.iter().filter_map(|(_, fixed)| *fixed).sum();
    let stretching = rows.iter().filter(|row| spans[row[0]].1.is_none()).count() as i32;
    let each = ((height - fixed - gap * (rows.len() as i32 + 1)) / stretching.max(1)).max(least);
    let (mut out, mut y) = (Vec::new(), gap);
    for row in rows {
        // Os que sobram numa linha se esticam até o fim dela.
        let total: i32 = row.iter().map(|i| spans[*i].0).sum();
        let (inside, tall) = (width - gap * (row.len() as i32 + 1), spans[row[0]].1.unwrap_or(each));
        let mut x = gap;
        for i in row {
            let w = inside * spans[i].0 / total;
            out.push(Place { area: Rect::new(x, y, x + w, y + tall), item: i });
            x += w + gap;
        }
        y += tall + gap;
    }
    (out, y)
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    unsafe {
        let mouse = || Point { x: l as i16 as i32, y: (l >> 16) as i16 as i32 };
        match message {
            0x0F => {
                let mut info: Paint = core::mem::zeroed();
                let dc = BeginPaint(window, &mut info);
                let mut all = Rect::default();
                GetClientRect(window, &mut all);
                let scroll = SCROLL.with(|scroll| *scroll);
                let tall = APP.try_with(|app| app.as_ref().map(|app| paint(app, dc, all, scroll))).flatten();
                EndPaint(window, &info);
                // Só agora: a barra que aparece ou some manda mensagens.
                if let Some(tall) = tall {
                    fit(window, tall, all.height());
                }
                0
            }
            0x14 => 1,
            0x05 => {
                InvalidateRect(window, core::ptr::null(), 0);
                0
            }
            0x200 => {
                MOUSE.with(|at| *at = Some(mouse()));
                // O 95 não avisa quando o mouse sai: pergunta-se de vez em quando.
                SetTimer(window, 1, 300, 0);
                InvalidateRect(window, core::ptr::null(), 0);
                0
            }
            0x113 => {
                let (mut at, mut area) = (Point::default(), Rect::default());
                GetCursorPos(&mut at);
                GetWindowRect(window, &mut area);
                if at.x < area.left || at.x >= area.right || at.y < area.top || at.y >= area.bottom {
                    KillTimer(window, 1);
                    MOUSE.with(|at| *at = None);
                    InvalidateRect(window, core::ptr::null(), 0);
                }
                0
            }
            0x201 => {
                SetFocus(window);
                0
            }
            // Setas, Page Up e Page Down, Home e End.
            0x100 => {
                let how = match w {
                    0x26 => 0,
                    0x28 => 1,
                    0x21 => 2,
                    0x22 => 3,
                    0x24 => 6,
                    0x23 => 7,
                    _ => return 0,
                };
                scroll(window, how, 0);
                0
            }
            0x115 => {
                scroll(window, w & 0xFFFF, 0);
                0
            }
            0x20A => {
                scroll(window, 8, -((w >> 16) as i16 as i32) / 2);
                0
            }
            _ => aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
        }
    }
}

/// Acerta a barra de rolagem à altura da página.
fn fit(window: H, tall: i32, view: i32) {
    let at = SCROLL.with(|scroll| {
        let before = *scroll;
        *scroll = before.min(tall - view).max(0);
        (*scroll, *scroll != before)
    });
    // Limites, página e posição.
    let info = [28, 7, 0, tall.max(1) as u32 - 1, view.max(0) as u32, at.0 as u32, 0];
    unsafe {
        SetScrollInfo(window, 1, &info, 1);
        if at.1 {
            InvalidateRect(window, core::ptr::null(), 0);
        }
    }
}

/// `how` é o código da barra: 0 e 1 uma linha, 2 e 3 uma página, 4 e 5 onde a mão a põe, 6 e
/// 7 os extremos; 8 anda `by`.
fn scroll(window: H, how: usize, by: i32) {
    let mut info = [28u32, 0x17, 0, 0, 0, 0, 0];
    unsafe { GetScrollInfo(window, 1, &mut info) };
    let (most, page, at, hand) = (info[3] as i32 + 1 - info[4] as i32, info[4] as i32, info[5] as i32, info[6] as i32);
    let to = match how {
        0 => at - 40,
        1 => at + 40,
        2 => at - page * 9 / 10,
        3 => at + page * 9 / 10,
        4 | 5 => hand,
        6 => 0,
        7 => most,
        8 => at + by,
        _ => return,
    };
    SCROLL.with(|scroll| *scroll = to.min(most).max(0));
    unsafe { InvalidateRect(window, core::ptr::null(), 0) };
}

/// Uma curva sob o mouse.
struct Line {
    color: u32,
    name: String,
    /// O valor ali, a média e o maior do período.
    texts: [String; 3],
    value: u32,
}

struct Probe {
    x: i32,
    plot: Rect,
    /// Há quantos milésimos de segundo foi.
    ago: u64,
    lines: Vec<Line>,
}

/// Desenha a página, rolada, e devolve a altura dela toda.
fn paint(app: &App, dc: H, all: Rect, scroll: i32) -> i32 {
    let frame = Frame::new(dc, all, 0xFFFFFF);
    let items = items(app);
    let columns = all.width();
    let spans: Vec<_> = items.iter().map(|item| match item {
        Item::Chart(chart) => (chart.span, None),
        Item::Block(block) => (12, Some(block.height(app, columns - 2 * app.px(8)))),
    }).collect();
    let (places, tall) = arrange(&spans, all.width(), all.height(), app.px(8), app.px(96));
    let mouse = MOUSE.with(|at| *at);
    let (mut probe, mut first) = (None, true);
    for place in places {
        let area = Rect { top: place.area.top - scroll, bottom: place.area.bottom - scroll, ..place.area };
        let shown = area.bottom > 0 && area.top < all.bottom;
        match &items[place.item] {
            Item::Block(block) if shown => block.draw(app, &frame, area),
            Item::Chart(chart) => {
                if shown {
                    draw_chart(app, &frame, chart, area, first, mouse, &mut probe);
                }
                first = false;
            }
            _ => {}
        }
    }
    if let Some(probe) = probe {
        tooltip(app, &frame, probe, all, mouse.unwrap_or_default().y);
    }
    frame.show();
    tall
}

/// Os pedaços da legenda: onde começa cada um, e em que linha.
fn flow(widths: &[i32], first: i32, whole: i32, gap: i32) -> Vec<(i32, i32)> {
    let (mut x, mut row, mut out) = (first, 0, Vec::new());
    for width in widths {
        if x > 0 && x + width > whole {
            (x, row) = (0, row + 1);
        }
        out.push((x, row));
        x += width + gap;
    }
    out
}

fn draw_chart(app: &App, frame: &Frame, chart: &Chart, area: Rect, first: bool, mouse: Option<Point>, probe: &mut Option<Probe>) {
    let (line, s) = (app.px(16), |v: i32| app.px(v));
    frame.text(app.bold, Rect { bottom: area.top + line, ..area }, &chart.title, TEXT, 0);
    // Largo, os valores cabem ao lado do nome; estreito, vão na linha de baixo.
    let alone = chart.series.len() == 1;
    let mut texts: Vec<(String, Option<u32>)> = chart.series.iter().map(|one| if alone { (one.now.clone(), None) } else { (format!("{}: {}", one.name, one.now), Some(one.color)) }).collect();
    if !chart.note.is_empty() {
        texts.push((chart.note.clone(), None));
    }
    if chart.series.is_empty() {
        texts.push((tr("indisponível"), None));
    }
    let square = |color: &Option<u32>| if color.is_some() { s(12) } else { 0 };
    let widths: Vec<i32> = texts.iter().map(|(text, color)| frame.width(app.font, text) + square(color) + 2).collect();
    let beside = frame.width(app.bold, &chart.title) + s(16);
    let whole: i32 = widths.iter().map(|w| w + s(12)).sum();
    let (from, top) = if beside + whole <= area.width() { (beside, area.top) } else { (0, area.top + line) };
    let places = flow(&widths, from, area.width(), s(12));
    let rows = places.iter().map(|p| p.1).max().unwrap_or(0).min(LEGEND_ROWS - 1);
    for ((text, color), ((x, row), width)) in texts.iter().zip(places.into_iter().zip(&widths)) {
        if row > rows {
            break;
        }
        let (left, top) = (area.left + x, top + row * line);
        if let Some(color) = color {
            frame.fill(Rect::new(left, top + s(4), left + s(8), top + s(12)), *color);
        }
        frame.text(app.font, Rect::new(left + square(color), top, (left + width).min(area.right), top + line), text, DIM, 0);
    }
    let plot = Rect { top: top + (rows + 1) * line + s(2), ..area };
    if plot.height() < s(8) {
        return;
    }
    for part in 1..4 {
        let y = plot.top + plot.height() * part / 4;
        frame.fill(Rect::new(plot.left, y, plot.right, y + 1), GRID);
    }
    // Da direita, que é agora, para trás.
    let whole = lasting(PERIODS[period(app)], app.sys.every);
    let seconds = (whole / 1000).max(1);
    let apart = step(seconds, plot.width(), s(56));
    let marks = (1..).map(|i| i * apart).take_while(|mark| *mark < seconds);
    let place = |mark: u64| plot.right - 1 - (mark * plot.width() as u64 / seconds) as i32;
    for mark in marks.clone() {
        let x = place(mark);
        frame.fill(Rect::new(x, plot.top, x + 1, plot.bottom), GRID);
    }
    for one in &chart.series {
        let light = blend(0xFFFFFF, one.color, 110);
        frame.curve(plot, &one.trace.peaks, one.trace.wide, chart.top, light, None);
        frame.curve(plot, &one.trace.values, one.trace.wide, chart.top, one.color, one.filled.then(|| blend(0xFFFFFF, one.color, 60)));
    }
    if let Some(one) = chart.series.first().filter(|_| plot.height() > 2 * line) {
        frame.text(app.font, Rect { top: plot.top + 1, bottom: plot.top + line, right: plot.right - s(4), ..plot }, &one.unit.text(undrawn(one.unit, chart.top)), DIM, 2);
        // Há quanto tempo foi, só no primeiro, que os outros andam juntos.
        for mark in marks.filter(|_| first) {
            let x = place(mark);
            if x - s(26) > plot.left {
                frame.text(app.font, Rect::new(x - s(28), plot.bottom - line, x + s(28), plot.bottom - 1), &span_text(mark), DIM, 1);
            }
        }
    }
    frame.frame(plot, BLUE);
    let Some(at) = mouse.filter(|at| at.x >= plot.left && at.x < plot.right && at.y >= plot.top && at.y < plot.bottom) else { return };
    let mut lines = Vec::new();
    let (mut x, mut ago) = (at.x, 0);
    for one in &chart.series {
        let wide = one.trace.wide;
        let spot_at = nearest(plot, wide, at.x);
        (x, ago) = (spot(plot, wide, spot_at), (wide - 1 - spot_at) as u64 * one.trace.every as u64 * app.sys.every as u64);
        let value = (spot_at + one.trace.values.len()).checked_sub(wide).and_then(|i| one.trace.values.get(i)).copied().unwrap_or(UNKNOWN);
        let say = |value: Option<u32>| value.map_or("—".to_string(), |value| one.unit.text(undrawn(one.unit, value)));
        let average = one.trace.average();
        lines.push(Line { color: one.color, name: one.name.clone(), texts: [say(Some(value).filter(|v| *v != UNKNOWN)), say(average), say(average.map(|_| one.trace.max()))], value });
    }
    if !lines.is_empty() {
        *probe = Some(Probe { x, plot, ago, lines });
    }
}

/// O ponto de `wide` mais perto de `x`.
fn nearest(plot: Rect, wide: usize, x: i32) -> usize {
    let width = (plot.width() as i64 - 1).max(1);
    ((((x - plot.left) as i64 * (wide as i64 - 1) + width / 2) / width).max(0) as usize).min(wide - 1)
}

/// O traço no ponto sob o mouse e o quadro com os valores dali.
fn tooltip(app: &App, frame: &Frame, mut probe: Probe, all: Rect, mouse: i32) {
    let (row, s) = (app.px(16), |v: i32| app.px(v));
    frame.fill(Rect { left: probe.x, right: probe.x + 1, ..probe.plot }, 0x7F7F7F);
    // As maiores primeiro; o que não teve leitura vai para o fim.
    if probe.lines.len() > 1 {
        probe.lines.sort_by_key(|line| core::cmp::Reverse(line.value.wrapping_add(1)));
    }
    let parts = now();
    let today = parts[4] as i64 * 3600 + parts[5] as i64 * 60 + parts[6] as i64;
    let second = (today - (probe.ago / 1000) as i64).rem_euclid(86_400) as u64;
    let mut when = format!("{:02}:{:02}:{:02}", second / 3600, second / 60 % 60, second % 60);
    if probe.ago >= 1000 {
        when = format!("{when} · {}", fill("há {0}", &[&span_text(probe.ago / 1000)]));
    }
    let titles = ["Valor", "Média", "Máximo"].map(tr);
    let columns = [0, 1, 2].map(|i| probe.lines.iter().map(|line| &line.texts[i]).chain([&titles[i]]).map(|text| frame.width(app.font, text)).max().unwrap_or(0) + s(10));
    let name = probe.lines.iter().map(|line| frame.width(app.font, &line.name) + s(14)).chain([frame.width(app.font, &when)]).max().unwrap_or(0) + s(4);
    let name = name.min(all.width() - columns.iter().sum::<i32>() - s(16)).max(s(40));
    let (width, height) = (name + columns.iter().sum::<i32>() + s(10), row * (1 + probe.lines.len() as i32) + s(6));
    // Ao lado do ponto, sem cobri-lo, e sempre dentro da página.
    let left = if probe.x + s(12) + width <= all.right { probe.x + s(12) } else { (probe.x - s(12) - width).max(0) };
    let top = (mouse + s(14)).min(all.bottom - height).max(0);
    let area = Rect::new(left, top, left + width, top + height);
    frame.fill(area, 0xFFFFFF);
    frame.frame(area, BLUE);
    let mut y = top + s(3);
    let cells = |y: i32, texts: &[String; 3], strong: bool| {
        let mut right = left + s(5) + name;
        for (i, text) in texts.iter().enumerate() {
            right += columns[i];
            frame.text(app.font, Rect::new(right - columns[i], y, right, y + row), text, if strong && i == 0 { TEXT } else { DIM }, 2);
        }
    };
    frame.text(app.font, Rect::new(left + s(5), y, left + s(5) + name, y + row), &when, TEXT, 0);
    cells(y, &titles, false);
    for line in &probe.lines {
        y += row;
        frame.fill(Rect::new(left + s(5), y + s(4), left + s(13), y + s(12)), line.color);
        frame.text(app.font, Rect::new(left + s(17), y, left + s(5) + name, y + row), &line.name, TEXT, 0);
        cells(y, &line.texts, true);
    }
}

/// O que a página mostra: as seções, o período, os gráficos que a pessoa acrescenta.
pub fn menu(owner: H, menu: Menu) {
    const PERIOD: usize = 40;
    const COPY: usize = 50;
    const OWN: usize = 100;
    let Some((shown, chosen, every, now)) = with(|app| {
        let shown = SECTIONS.map(|(key, _)| app.config.on(key, true));
        let chosen: Vec<(String, String)> = app.config.names("chart.").into_iter().map(|key| (app.config.get(&key).unwrap_or("").to_string(), key)).map(|(name, key)| (key, name)).collect();
        (shown, chosen, app.sys.every, period(app))
    }) else {
        return;
    };
    for (i, (_, name)) in SECTIONS.iter().enumerate() {
        menu.check(i + 1, name, shown[i]);
    }
    let periods = Menu::popup();
    for (i, period) in PERIODS.into_iter().enumerate() {
        periods.check(PERIOD + i, &period_name(period, every), i == now);
    }
    // Os sensores, nos mesmos ramos da página deles; no fim, os escolhidos que sumiram.
    let mut list: Vec<(String, String)> = Vec::new();
    let own = Menu::popup();
    with(|app| {
        let all = app.sensors.all();
        let is_on = |key: &str| chosen.iter().any(|(setting, _)| *setting == chart_setting(key));
        let mut roots: Vec<&'static str> = Vec::new();
        all.iter().for_each(|(reading, _)| if !roots.contains(&reading.root) { roots.push(reading.root) });
        for root in roots {
            let here: Vec<_> = all.iter().map(|(reading, _)| reading).filter(|reading| reading.root == root).collect();
            let branch = Menu::popup();
            let mut groups: Vec<&str> = Vec::new();
            here.iter().for_each(|reading| if !groups.contains(&reading.group.as_str()) { groups.push(&reading.group) });
            for group in &groups {
                let inside: Vec<_> = here.iter().filter(|reading| reading.group == *group).collect();
                // O que é do ramo todo fica direto nele.
                let own = *group != root && groups.len() > 1;
                let leaf = if own { Menu::popup() } else { Menu(branch.0) };
                for reading in &inside {
                    leaf.check(OWN + list.len(), &reading.label, is_on(&reading.key));
                    list.push((chart_setting(&reading.key), full_name(reading)));
                }
                if own {
                    branch.sub_marked(&inside[0].device, leaf, inside.iter().any(|reading| is_on(&reading.key)));
                }
            }
            own.sub_marked(&crate::sensors::root_name(root), branch, here.iter().any(|reading| is_on(&reading.key)));
        }
    });
    for (setting, name) in chosen.iter().filter(|(setting, _)| !list.iter().any(|(there, _)| there == setting)).cloned().collect::<Vec<_>>() {
        own.check(OWN + list.len(), &absent(&name), true);
        list.push((setting, name));
    }
    menu.line().sub("Período dos gráficos", periods).sub_marked("+ Novo gráfico", own, !chosen.is_empty()).item(COPY, "Copiar os números de agora");
    match menu.ask(owner) {
        0 => {}
        id @ PERIOD..COPY => save("charts.period", id - PERIOD),
        COPY => {
            if let Some(text) = with(|app| blocks::numbers(app).text()) {
                copy(owner, &text);
            }
        }
        id if id >= OWN => {
            let Some((setting, name)) = list.get(id - OWN) else { return };
            if chosen.iter().any(|(there, _)| there == setting) { forget(setting) } else { save(setting, name) }
        }
        id => {
            if let Some(((key, _), on)) = SECTIONS.iter().zip(shown).nth(id - 1) {
                save(key, !on as i32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_tempo_na_grade() {
        assert_eq!([10, 60, 90, 600, 3600, 5400].map(span_text), ["10 s", "1 min", "1 min 30 s", "10 min", "1 h", "1 h 30 min"]);
        assert_eq!((step(599, 600, 56), step(599, 100, 56), step(86_000, 600, 56)), (60, 600, 14_400));
        assert_eq!((lasting(60, 1000), lasting(PERIODS[3], 1000), period_name(PERIODS[4], 500)), (59_000, 3_588_000, "12 h".to_string()));
    }

    #[test]
    fn o_ponto_sob_o_mouse() {
        let plot = Rect::new(10, 0, 611, 50);
        for wide in [60, 300, 600] {
            assert_eq!((nearest(plot, wide, 10), nearest(plot, wide, 610), nearest(plot, wide, 5000)), (0, wide - 1, wide - 1));
            for at in 0..wide {
                assert_eq!(nearest(plot, wide, spot(plot, wide, at)), at);
            }
        }
    }

    #[test]
    fn a_legenda_quebra_a_linha() {
        assert_eq!(flow(&[50, 50, 80], 0, 120, 10), [(0, 0), (60, 0), (0, 1)]);
        assert_eq!(flow(&[50], 100, 120, 10), [(0, 1)]);
        assert_eq!(flow(&[500, 10], 0, 120, 10), [(0, 0), (0, 1)]);
    }

    #[test]
    fn graficos_sem_sobreposicao() {
        let charts = |spans: &[i32]| spans.iter().map(|span| (*span, None)).collect::<Vec<_>>();
        let mut mixed = charts(&[12, 6, 6, 4, 4, 4]);
        mixed.insert(2, (12, Some(70)));
        for spans in [charts(&[12, 6, 6, 12, 6, 6]), charts(&[12, 2, 2, 2, 2, 2, 2, 2, 2]), charts(&[6]), Vec::new(), mixed] {
            for (height, least) in [(300, 10), (300, 90)] {
                let (places, tall) = arrange(&spans, 400, height, 8, least);
                assert_eq!(places.len(), spans.len());
                assert!(least > 10 || tall <= height, "cabe tudo quando dá");
                for (i, a) in places.iter().map(|place| place.area).enumerate() {
                    assert!(a.left >= 0 && a.top >= 0 && a.right <= 400 && a.bottom <= tall);
                    assert!(spans[i].1.is_some() || a.height() >= least);
                    assert!(places[i + 1..].iter().all(|b| b.area.left >= a.right || b.area.top >= a.bottom));
                }
            }
        }
    }
}
