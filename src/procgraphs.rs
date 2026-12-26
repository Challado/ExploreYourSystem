//! Os gráficos de um processo, nos Detalhes: processador, memória, E/S, disco, rede e placa
//! de vídeo, no último minuto, na última hora e no último dia. Tudo é guardado desde que a
//! janela se abre; a pessoa escolhe o que se desenha. É um controle só, que divide o espaço.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DefWindowProcW, DestroyMenu, GetClientRect, IDC_ARROW, LoadCursorW, MF_SEPARATOR, RegisterClassExW, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, WINDOW_EX_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_MOUSEMOVE, WM_PAINT, WNDCLASSEXW,
};
use windows::core::{PCWSTR, w};
use windows_numerics::Vector2;

use crate::canvas::{Align, Canvas, Frame};
use crate::metrics::Proc;
use crate::perf;
use crate::ui::Dialog;
use crate::with_app;

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Percent,
    Bytes,
    /// Bytes por segundo.
    Rate,
    /// Idem, na medida de rede das Opções.
    Traffic,
}

struct Measure {
    /// Nome no arquivo de configurações.
    key: &'static str,
    title: &'static str,
    /// As duas linhas do gráfico; vazias, é uma só.
    parts: [&'static str; 2],
    unit: Unit,
    /// Aparece por padrão?
    shown: bool,
}

const fn measure(key: &'static str, title: &'static str, parts: [&'static str; 2], unit: Unit, shown: bool) -> Measure {
    Measure { key, title, parts, unit, shown }
}

const COUNT: usize = 7;
const DISK: usize = 3;
const MEASURES: [Measure; COUNT] = [
    measure("cpu", "Uso de CPU", ["", ""], Unit::Percent, true),
    measure("memory", "Memória", ["Em uso", "Privada"], Unit::Bytes, true),
    measure("io", "E/S", ["Lido", "Gravado"], Unit::Rate, true),
    measure("disk", "Disco", ["Lido", "Gravado"], Unit::Rate, true),
    measure("net", "Rede", ["Recebido", "Enviado"], Unit::Traffic, true),
    measure("gpu", "Uso da GPU", ["", ""], Unit::Percent, true),
    measure("gpu_memory", "Memória da GPU", ["Dedicada", "Compartilhada"], Unit::Bytes, false),
];

/// Os períodos: a chave, o título, quantos segundos cobre, quantos cada ponto junta e se
/// aparece por padrão.
const PERIODS: [(&str, &str, u32, u32, bool); 3] =
    [("minute", "Último minuto", 60, 1, true), ("hour", "Última hora", 3600, 60, true), ("day", "Último dia", 86_400, 600, false)];

/// As medidas de um instante; NaN = não se sabe (ainda, ou neste Windows).
pub type Values = [[f32; 2]; COUNT];

/// O que se guarda de um processo a cada tique. `gpu` e `net`: essas leituras estão valendo.
pub fn values(p: &Proc, gpu: bool, net: bool) -> Values {
    const NO: f32 = f32::NAN;
    let when = |on: bool, pair: [f32; 2]| if on { pair } else { [NO; 2] };
    [
        [p.cpu, NO],
        [p.working_set as f32, p.private_bytes as f32],
        [p.io[0], p.io[1]],
        p.disk.map_or([NO; 2], |(rate, _)| rate),
        when(net, p.net),
        when(gpu, [p.gpu, NO]),
        when(gpu, [p.gpu_memory as f32, p.gpu_shared as f32]),
    ]
}

// --- A escolha -----------------------------------------------------------------------------

#[derive(Clone, PartialEq, Debug)]
struct Choice {
    measures: [bool; COUNT],
    periods: [bool; PERIODS.len()],
}

impl Choice {
    fn standard() -> Self {
        Self { measures: MEASURES.map(|m| m.shown), periods: PERIODS.map(|(.., shown)| shown) }
    }

    fn from(measures: Option<&str>, periods: Option<&str>) -> Self {
        let standard = Self::standard();
        let has = |list: &str, key: &str| list.split(',').any(|known| known == key);
        Self {
            measures: measures.map_or(standard.measures, |list| MEASURES.map(|m| has(list, m.key))),
            periods: periods.map_or(standard.periods, |list| PERIODS.map(|(key, ..)| has(list, key))),
        }
    }

    fn keys(&self) -> [String; 2] {
        let join = |list: Vec<&str>| list.join(",");
        [
            join(MEASURES.iter().zip(self.measures).filter(|(_, on)| *on).map(|(m, _)| m.key).collect()),
            join(PERIODS.iter().zip(self.periods).filter(|(_, on)| *on).map(|(p, _)| p.0).collect()),
        ]
    }

    fn toggle(&mut self, command: usize) {
        match command.checked_sub(1) {
            Some(i) if i < COUNT => self.measures[i] ^= true,
            Some(i) if i < COUNT + PERIODS.len() => self.periods[i - COUNT] ^= true,
            _ => {}
        }
    }
}

const MEASURES_KEY: &str = "details.graphs";
const PERIODS_KEY: &str = "details.periods";

thread_local! {
    /// Vale para todas as janelas; `None` até a primeira se abrir.
    static CHOICE: RefCell<Option<Choice>> = const { RefCell::new(None) };
    static BOARDS: RefCell<HashMap<isize, Board>> = RefCell::new(HashMap::new());
}

fn choice() -> Choice {
    if let Some(choice) = CHOICE.with_borrow(Clone::clone) {
        return choice;
    }
    let choice = with_app(|app| Choice::from(app.store.get(MEASURES_KEY), app.store.get(PERIODS_KEY))).unwrap_or_else(Choice::standard);
    CHOICE.set(Some(choice.clone()));
    choice
}

/// Algum gráfico aberto mostra o que o processo lê e grava nos discos?
pub fn wants_disk() -> bool {
    // Aqui o estado do programa está emprestado: antes de a escolha ser lida, não há o que ver.
    CHOICE.with_borrow(|choice| choice.as_ref().is_some_and(|choice| choice.measures[DISK]))
}

/// O menu com o que se desenha; cada escolha é gravada na hora.
pub fn menu(owner: HWND, at: POINT) {
    let mut now = choice();
    let command = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, m) in MEASURES.iter().enumerate() {
            crate::branch::check(menu, i + 1, m.title, now.measures[i]);
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        for (i, (_, title, ..)) in PERIODS.iter().enumerate() {
            crate::branch::check(menu, COUNT + i + 1, title, now.periods[i]);
        }
        let _ = SetForegroundWindow(owner);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, owner, None).0 as usize;
        let _ = DestroyMenu(menu);
        command
    };
    if command == 0 {
        return;
    }
    now.toggle(command);
    let [measures, periods] = now.keys();
    with_app(|app| {
        app.store.set(MEASURES_KEY, measures);
        app.store.set(PERIODS_KEY, periods);
        app.store.save();
    });
    CHOICE.set(Some(now));
    let boards: Vec<isize> = BOARDS.with_borrow(|boards| boards.keys().copied().collect());
    for board in boards {
        let _ = unsafe { InvalidateRect(Some(HWND(board as *mut _)), None, false) };
    }
}

// --- O que se guarda --------------------------------------------------------------------------

/// Os pontos de um período, do mais antigo ao mais novo, com a hora (ms desde a partida).
#[derive(Default)]
struct Series {
    points: VecDeque<(u64, Values)>,
    /// O ponto em formação: quando começou, a soma e quantos valores entraram em cada medida.
    since: Option<u64>,
    sum: [[f64; 2]; COUNT],
    count: [[u32; 2]; COUNT],
}

impl Series {
    fn push(&mut self, period: usize, tick: u64, values: &Values) {
        let (_, _, span, step, _) = PERIODS[period];
        let since = *self.since.get_or_insert(tick);
        for (m, pair) in values.iter().enumerate() {
            for (i, value) in pair.iter().enumerate().filter(|(_, value)| !value.is_nan()) {
                self.sum[m][i] += *value as f64;
                self.count[m][i] += 1;
            }
        }
        // Os de um minuto guardam cada leitura; os longos, a média de cada trecho.
        if step == 1 || tick.saturating_sub(since) >= step as u64 * 1000 {
            let point = self.forming();
            self.points.push_back((tick, point));
            (self.since, self.sum, self.count) = (None, Default::default(), Default::default());
        }
        // O que saiu pela esquerda ainda dá o começo da linha: fica um a mais.
        let oldest = tick.saturating_sub((span + step) as u64 * 1000);
        while self.points.front().is_some_and(|(at, _)| *at < oldest) {
            self.points.pop_front();
        }
    }

    fn forming(&self) -> Values {
        std::array::from_fn(|m| std::array::from_fn(|i| if self.count[m][i] == 0 { f32::NAN } else { (self.sum[m][i] / self.count[m][i] as f64) as f32 }))
    }

    /// Todos os pontos, também o em formação, para os longos não ficarem vazios no começo.
    fn all(&self, now: u64) -> Vec<(u64, Values)> {
        let mut out: Vec<_> = self.points.iter().copied().collect();
        if self.since.is_some() {
            out.push((now, self.forming()));
        }
        out
    }
}

struct Board {
    canvas: Canvas,
    series: [Series; PERIODS.len()],
    now: u64,
    /// O tipo de gráfico escolhido na página Performance.
    style: u8,
    mouse: Option<(f32, f32)>,
    /// A janela por dentro, em pixels, e em DIPs: para achar o mouse.
    scale: f32,
}

pub const CLASS: PCWSTR = w!("ExploreYourSystemGraph");

/// Cria o quadro dos gráficos dentro de um diálogo.
pub fn add(d: &Dialog, id: usize, x: i32, y: i32, width: i32, height: i32) -> HWND {
    unsafe {
        // Na segunda vez a classe já existe e o registro falha: tudo bem.
        RegisterClassExW(&WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(proc), hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), lpszClassName: CLASS, ..Default::default() });
    }
    // Lida já: quem decide o que o coletor lê não pode perguntar às configurações.
    choice();
    let hwnd = d.add(CLASS, "", 0, WINDOW_EX_STYLE(0), id, x, y, width, height);
    if let Some(canvas) = Canvas::new() {
        let board = Board { canvas, series: Default::default(), now: 0, style: 0, mouse: None, scale: 1.0 };
        BOARDS.with_borrow_mut(|boards| boards.insert(hwnd.0 as isize, board));
    }
    hwnd
}

pub fn push(hwnd: HWND, tick: u64, values: &Values, style: u8) {
    BOARDS.with_borrow_mut(|boards| {
        let Some(board) = boards.get_mut(&(hwnd.0 as isize)) else { return };
        (board.now, board.style) = (tick, style);
        for (period, series) in board.series.iter_mut().enumerate() {
            series.push(period, tick, values);
        }
    });
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

/// Solta os alvos dos gráficos (a opção da GPU mudou).
pub fn release() {
    BOARDS.with_borrow_mut(|boards| boards.values_mut().for_each(|board| board.canvas.release()));
}

// --- O desenho --------------------------------------------------------------------------------

// Cores em 0xRRGGBB.
const BACK: u32 = 0xFFFFFF;
const GRID: u32 = 0xE6E6E6;
const BORDER: u32 = 0xA0A0A0;
/// A linha e a área de cada uma das duas partes de um gráfico.
const LINES: [u32; 2] = [0x209020, 0xB05A10];
const FILL: u32 = 0xCDEFCD;
const BARS: u32 = 0x8CC98C;
const TEXT: u32 = 0x505050;
const SIZE: f32 = 12.0;

/// O teto da escala: o menor valor "redondo" que comporta o pico.
fn ceiling(unit: Unit, peak: f32) -> f32 {
    if unit == Unit::Percent {
        return [1.0, 2.0, 5.0, 10.0, 25.0, 50.0].into_iter().find(|&top| peak <= top).unwrap_or(100.0);
    }
    let mut unit = 1024.0f32;
    loop {
        for step in [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0] {
            if peak <= step * unit || unit > 1e15 {
                return step * unit;
            }
        }
        unit *= 1024.0;
    }
}

fn show(unit: Unit, value: f32) -> String {
    match unit {
        _ if value.is_nan() => "não informado".to_string(),
        Unit::Percent => format!("{value:.1}%").replace('.', ","),
        Unit::Bytes => perf::bytes(value as f64),
        Unit::Rate => format!("{}/s", perf::bytes(value as f64)),
        Unit::Traffic => perf::traffic(value as f64),
    }
}

/// "Lido: 1,2 MB/s", ou só o valor quando a linha é uma.
fn part_text(m: &Measure, part: usize, value: f32) -> String {
    let value = show(m.unit, value);
    if m.parts[part].is_empty() { value } else { format!("{}: {value}", m.parts[part]) }
}

/// O que se diz de um instante: cada parte, ou uma vez só que nada se sabe.
fn told(m: &Measure, pair: [f32; 2]) -> Vec<String> {
    if pair.iter().all(|value| value.is_nan()) { vec![show(m.unit, f32::NAN)] } else { (0..parts_of(m)).map(|part| part_text(m, part, pair[part])).collect() }
}

fn parts_of(m: &Measure) -> usize {
    if m.parts[1].is_empty() { 1 } else { 2 }
}

/// O lugar de cada gráfico: as medidas em linhas, os períodos em colunas.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Cell {
    measure: usize,
    period: usize,
    /// O alto da linha, onde vai o nome e o valor.
    title: f32,
    area: [f32; 4],
}

fn cells(choice: &Choice, width: f32, height: f32) -> Vec<Cell> {
    const HEAD: f32 = 18.0;
    const TITLE: f32 = 17.0;
    const GAP: f32 = 8.0;
    let on = |list: &[bool]| list.iter().enumerate().filter(|(_, on)| **on).map(|(i, _)| i).collect::<Vec<_>>();
    let (rows, columns) = (on(&choice.measures), on(&choice.periods));
    let (each_w, each_h) = ((width + GAP) / columns.len().max(1) as f32, (height - HEAD) / rows.len().max(1) as f32);
    let mut out = Vec::new();
    for (r, &measure) in rows.iter().enumerate() {
        for (c, &period) in columns.iter().enumerate() {
            let (left, title) = (c as f32 * each_w, HEAD + r as f32 * each_h);
            out.push(Cell { measure, period, title, area: [left, title + TITLE, left + each_w - GAP, title + each_h - 3.0] });
        }
    }
    out
}

/// Onde fica uma hora, e a hora de um lugar: a direita é agora.
fn x_of(area: &[f32; 4], span: u32, ago: u64) -> f32 {
    area[2] - ago as f32 / (span as f32 * 1000.0) * (area[2] - area[0])
}

/// O ponto mais perto do mouse.
fn nearest(area: &[f32; 4], span: u32, now: u64, points: &[(u64, Values)], x: f32) -> Option<usize> {
    let far = |i: usize| (x_of(area, span, now.saturating_sub(points[i].0)) - x).abs();
    (0..points.len()).filter(|&i| now.saturating_sub(points[i].0) <= span as u64 * 1000).min_by(|&a, &b| far(a).total_cmp(&far(b)))
}

fn paint(f: &mut Frame, choice: &Choice, series: &[Vec<(u64, Values)>], now: u64, style: u8, mouse: Option<(f32, f32)>) {
    let cells = cells(choice, f.width, f.height);
    if cells.is_empty() {
        f.text("Nenhum gráfico escolhido: use o botão de baixo.", 4.0, 0.0, f.width, 40.0, TEXT, SIZE, false, Align::Left);
        return;
    }
    let inside = |cell: &&Cell| mouse.is_some_and(|(x, y)| x >= cell.area[0] && x <= cell.area[2] && y >= cell.title && y <= cell.area[3]);
    let hovered = cells.iter().find(inside).copied();
    let first = (cells[0].period, cells[0].measure);
    for cell in &cells {
        let m = &MEASURES[cell.measure];
        let points = &series[cell.period];
        if cell.measure == first.1 {
            f.text(PERIODS[cell.period].1, cell.area[0], 0.0, cell.area[2], 16.0, TEXT, SIZE, true, Align::Left);
        }
        // O nome e o valor de agora ficam uma vez por linha: valem para todos os períodos.
        if cell.period == first.0 {
            let mut x = cell.area[0];
            let (top, bottom) = (cell.title, cell.title + 16.0);
            f.text(m.title, x, top, f.width, bottom, TEXT, SIZE, false, Align::Left);
            x += f.measure(m.title, SIZE, false) + 14.0;
            let latest = series.iter().find_map(|points| points.last()).map_or([f32::NAN; 2], |(_, values)| values[cell.measure]);
            for (i, text) in told(m, latest).into_iter().enumerate() {
                f.text(&text, x, top, f.width, bottom, LINES[i], SIZE, false, Align::Left);
                x += f.measure(&text, SIZE, false) + 14.0;
            }
        }
        let [left, top, right, bottom] = cell.area;
        f.clipped(left, top, right + 0.5, bottom + 0.5, |f| plot(f, cell, points, now, style));
    }
    if let Some(cell) = hovered {
        point_out(f, &cell, &cells, &series[cell.period], now, mouse.map_or(0.0, |(x, _)| x));
    }
}

fn plot(f: &mut Frame, cell: &Cell, points: &[(u64, Values)], now: u64, style: u8) {
    let m = &MEASURES[cell.measure];
    let [left, top, right, bottom] = cell.area;
    let (_, _, span, step, _) = PERIODS[cell.period];
    let height = (bottom - top).max(1.0);
    f.crisp(true);
    for i in 1..4 {
        let y = (top + height * i as f32 / 4.0).round() + 0.5;
        f.line(left, y, right, y, GRID, 1.0);
    }
    for i in 1..6 {
        let x = (left + (right - left) * i as f32 / 6.0).round() + 0.5;
        f.line(x, top, x, bottom, GRID, 1.0);
    }
    let peak = points.iter().flat_map(|(_, values)| values[cell.measure]).filter(|value| !value.is_nan()).fold(0.0f32, f32::max);
    let ceiling = ceiling(m.unit, peak);
    for part in 0..parts_of(m) {
        // Onde faltam pontos (o computador dormiu, a leitura não veio) a linha se interrompe.
        let mut runs: Vec<Vec<Vector2>> = vec![Vec::new()];
        let mut before: Option<u64> = None;
        for (at, values) in points {
            let value = values[cell.measure][part];
            if value.is_nan() || before.is_some_and(|before| at - before > step as u64 * 4000) {
                runs.push(Vec::new());
            }
            if value.is_nan() {
                before = None;
                continue;
            }
            before = Some(*at);
            let x = x_of(&cell.area, span, now.saturating_sub(*at)).max(left);
            runs.last_mut().unwrap().push(Vector2::new(x, bottom - value.clamp(0.0, ceiling) / ceiling * height));
        }
        f.crisp(false);
        // Como nos gráficos da Performance: barras, linha ou área sob a linha. A segunda parte
        // é sempre linha, para não esconder a primeira.
        let thick = ((right - left) * step as f32 / span as f32 - 1.0).max(1.0);
        for curve in runs.iter().filter(|curve| !curve.is_empty()) {
            if style == 2 && part == 0 {
                for point in curve {
                    f.fill((point.x - thick).max(left), point.y, point.x, bottom, BARS);
                }
                continue;
            }
            if style == 0 && part == 0 && curve.len() > 1 {
                let mut area = curve.clone();
                area.push(Vector2::new(curve[curve.len() - 1].x, bottom));
                area.push(Vector2::new(curve[0].x, bottom));
                f.polygon(&area, FILL);
            }
            match curve.as_slice() {
                // Um ponto só não faz linha: um traço curto diz que ele existe.
                [only] => f.line((only.x - 2.0).max(left), only.y, only.x, only.y, LINES[part], 1.5),
                curve => f.polyline(curve, LINES[part], 1.5),
            }
        }
    }
    f.crisp(true);
    f.text(&format!("escala {}", show(m.unit, ceiling).replace(",0%", "%")), left + 4.0, top + 1.0, right - 4.0, (top + 14.0).min(bottom), TEXT, 10.0, false, Align::Left);
    f.outline(left, top, right, bottom, BORDER, 1.0);
}

/// A linha no ponto sob o mouse, em todas as medidas do mesmo período, e a caixa com a hora
/// e o valor.
fn point_out(f: &mut Frame, cell: &Cell, all: &[Cell], points: &[(u64, Values)], now: u64, mouse: f32) {
    let m = &MEASURES[cell.measure];
    let span = PERIODS[cell.period].2;
    let Some(at) = nearest(&cell.area, span, now, points, mouse) else { return };
    let (tick, values) = points[at];
    let x = x_of(&cell.area, span, now.saturating_sub(tick)).clamp(cell.area[0] + 0.5, cell.area[2] - 0.5);
    for other in all.iter().filter(|other| other.period == cell.period) {
        f.line(x, other.area[1], x, other.area[3], TEXT, 1.0);
    }
    let ago = now.saturating_sub(tick) / 1000;
    let mut lines = vec![(if ago == 0 { "agora".to_string() } else { format!("há {}", crate::network::span(ago)) }, TEXT)];
    lines.extend(told(m, values[cell.measure]).into_iter().zip(LINES));
    const LINE: f32 = 15.0;
    let width = lines.iter().map(|(text, _)| f.measure(text, SIZE, false)).fold(0.0, f32::max) + 12.0;
    let height = lines.len() as f32 * LINE + 6.0;
    let left = if x + 8.0 + width <= f.width { x + 8.0 } else { (x - 8.0 - width).max(0.0) };
    let top = (cell.area[1] + 2.0).min(f.height - height).max(0.0);
    f.fill(left, top, left + width, top + height, BACK);
    f.outline(left, top, left + width, top + height, BORDER, 1.0);
    for (i, (text, color)) in lines.iter().enumerate() {
        let y = top + 3.0 + i as f32 * LINE;
        f.text(text, left + 6.0, y, left + width, y + LINE, *color, SIZE, false, Align::Left);
    }
}

extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let key = hwnd.0 as isize;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let choice = choice();
            let painted = BOARDS.with_borrow_mut(|boards| {
                let Board { canvas, series, now, style, mouse, scale } = boards.get_mut(&key)?;
                let series: Vec<_> = series.iter().map(|series| series.all(*now)).collect();
                let mut client = RECT::default();
                let _ = unsafe { GetClientRect(hwnd, &mut client) };
                canvas.paint(hwnd, BACK, |f| {
                    *scale = if client.right > 0 { f.width / client.right as f32 } else { 1.0 };
                    paint(f, &choice, &series, *now, *style, *mouse);
                });
                Some(())
            });
            if painted.is_none() {
                let _ = unsafe { ValidateRect(Some(hwnd), None) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE | WM_MOUSELEAVE => {
            let place = |shift: u32| ((lparam.0 >> shift) & 0xFFFF) as i16 as f32;
            let entered = BOARDS.with_borrow_mut(|boards| {
                let board = boards.get_mut(&key)?;
                let entered = board.mouse.is_none();
                board.mouse = (msg == WM_MOUSEMOVE).then(|| (place(0) * board.scale, place(16) * board.scale));
                Some(entered)
            });
            unsafe {
                if msg == WM_MOUSEMOVE && entered == Some(true) {
                    let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = TrackMouseEvent(&mut track);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            BOARDS.with_borrow_mut(|boards| boards.remove(&key));
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu(value: f32) -> Values {
        let mut values = [[f32::NAN; 2]; COUNT];
        values[0][0] = value;
        values
    }

    #[test]
    fn pontos_de_cada_periodo() {
        let mut all: [Series; 3] = Default::default();
        for second in 0..=200u64 {
            all.iter_mut().enumerate().for_each(|(period, series)| series.push(period, second * 1000, &cpu(if second < 60 { 10.0 } else { 20.0 })));
        }
        // O minuto guarda cada leitura dele, com uma folga na esquerda.
        assert_eq!((all[0].points.len(), all[0].points[0].0, all[0].all(200_000).len()), (62, 139_000, 62));
        // A hora fecha um ponto por minuto, com a média, e mostra também o que está em formação.
        assert_eq!(all[1].points.len(), 3);
        assert!((all[1].points[0].1[0][0] - (600.0 + 20.0) / 61.0).abs() < 0.01);
        assert_eq!(all[1].all(200_000).last().map(|(at, values)| (*at, values[0][0])), Some((200_000, 20.0)));
        // O que ninguém soube continua sem valor, e não vira zero.
        assert!(all[1].points[0].1[4][0].is_nan());
        assert_eq!((all[2].points.len(), all[2].all(200_000).len()), (0, 1));
    }

    #[test]
    fn escalas_e_textos() {
        assert_eq!((ceiling(Unit::Percent, 0.0), ceiling(Unit::Percent, 12.0), ceiling(Unit::Percent, 80.0)), (1.0, 25.0, 100.0));
        assert_eq!((ceiling(Unit::Bytes, 0.0), ceiling(Unit::Rate, 3000.0), ceiling(Unit::Bytes, 600.0 * 1048576.0)), (1024.0, 5120.0, 1073741824.0));
        assert_eq!(part_text(&MEASURES[0], 0, 12.34), "12,3%");
        assert_eq!(part_text(&MEASURES[2], 1, 2048.0), "Gravado: 2 KB/s");
        assert_eq!(part_text(&MEASURES[DISK], 0, f32::NAN), "Lido: não informado");
        assert_eq!((told(&MEASURES[DISK], [f32::NAN; 2]), told(&MEASURES[DISK], [0.0, f32::NAN]).len()), (vec!["não informado".to_string()], 2));
        assert_eq!(MEASURES[DISK].key, "disk");
    }

    #[test]
    fn a_escolha_se_grava() {
        let mut choice = Choice::from(None, None);
        assert_eq!(choice, Choice::standard());
        choice.toggle(1);
        choice.toggle(COUNT + 3);
        choice.toggle(0);
        choice.toggle(99);
        let [measures, periods] = choice.keys();
        assert_eq!((measures.as_str(), periods.as_str()), ("memory,io,disk,net,gpu", "minute,hour,day"));
        assert_eq!(Choice::from(Some(&measures), Some(&periods)), choice);
        // Tudo desligado é uma escolha, não a falta dela.
        assert!(cells(&Choice::from(Some(""), None), 600.0, 400.0).is_empty());
    }

    #[test]
    fn lugares_e_mouse() {
        let choice = Choice::from(Some("cpu,net"), Some("minute,hour"));
        let cells = cells(&choice, 600.0, 400.0);
        assert_eq!(cells.iter().map(|cell| (cell.measure, cell.period)).collect::<Vec<_>>(), [(0, 0), (0, 1), (4, 0), (4, 1)]);
        assert!(cells.iter().all(|cell| cell.area[2] <= 600.0 && cell.area[3] <= 400.0 && cell.area[1] < cell.area[3]));
        let area = [0.0, 0.0, 600.0, 50.0];
        let points: Vec<_> = (0..60).map(|second| (second * 1000, cpu(second as f32))).collect();
        // A direita é agora; o meio, meio minuto atrás.
        assert_eq!(nearest(&area, 60, 59_000, &points, 600.0), Some(59));
        assert_eq!(nearest(&area, 60, 59_000, &points, 301.0), Some(29));
        assert_eq!(nearest(&area, 60, 59_000, &[], 300.0), None);
        assert_eq!(nearest(&area, 60, 600_000, &points, 300.0), None);
    }
}
