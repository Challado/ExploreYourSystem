//! A página Performance: os gráficos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::app::{APP, App};
use crate::aw;
use crate::draw::{BLUE, Frame, GREEN, OLIVE, RED, blend};
use crate::sys::permille;
use crate::text::*;
use crate::win::*;

/// As seções da página, na ordem: a chave gravada e o nome.
pub const SECTIONS: [(&str, &str); 7] = [
    ("charts.cpu", "Uso de CPU"),
    ("charts.cores", "Processadores lógicos"),
    ("charts.memory", "RAM / swap usadas"),
    ("charts.disk", "Disco"),
    ("charts.net", "Uso de rede"),
    ("charts.faults", "Páginas buscadas por segundo"),
    ("charts.drives", "Cada disco"),
];

const GRID: u32 = 0xDDE7F1;
const TEXT: u32 = 0x1F1F1F;
const DIM: u32 = 0x5C5C5C;

struct Chart {
    title: String,
    now: String,
    /// Valores, cor, e se a área debaixo é pintada.
    series: Vec<(Vec<u32>, u32, bool)>,
    top: u32,
    /// Quantas colunas da página ocupa (de 12).
    span: i32,
}

/// De quantas em quantas leituras vai um traço do tempo.
const MARK: i32 = 60;

fn charts(app: &App) -> Vec<Chart> {
    let (sys, mut out) = (&app.sys, Vec::new());
    let on = |i: usize| app.config.on(SECTIONS[i].0, true);
    let small = |history: &[u16]| history.iter().map(|v| *v as u32).collect::<Vec<_>>();
    if on(0) {
        let top = sys.processes.iter().filter(|p| p.pid != 0).max_by_key(|p| p.cpu).filter(|p| p.cpu.unwrap_or(0) > 0);
        let most = top.map_or(String::new(), |p| format!("   ·   {}", fill("Maior consumo: {0} ({1} %)", &[&p.name, &tenths(p.cpu.unwrap_or(0) as u64)])));
        out.push(Chart { title: tr(SECTIONS[0].1), now: format!("{}{most}", sys.cpu.map_or(tr("indisponível"), percent)), series: Vec::from([(small(&sys.cpu_history), BLUE, true)]), top: 1000, span: 12 });
    }
    if on(1) && sys.cores.len() > 1 {
        let span = match sys.cores.len() {
            2 => 6,
            3 => 4,
            4 => 3,
            _ => 2,
        };
        for (i, history) in sys.core_history.iter().enumerate() {
            out.push(Chart { title: fill("Processador lógico {0}", &[&format!("{}", i + 1)]), now: percent(sys.cores[i]), series: Vec::from([(small(history), BLUE, true)]), top: 1000, span });
        }
    }
    if on(2) {
        let (ram, swap) = (permille(sys.ram_used_k as u64, sys.ram_total_k as u64), permille(sys.swap_used_k as u64, sys.swap_total_k as u64));
        let now = format!("RAM: {} ({})   ·   Swap: {}", percent(ram), size((sys.ram_used_k as u64) << 10), percent(swap));
        out.push(Chart { title: tr(SECTIONS[2].1), now, series: Vec::from([(small(&sys.ram_history), BLUE, true), (small(&sys.swap_history), OLIVE, false)]), top: 1000, span: if on(5) && sys.faults.is_some() { 7 } else { 12 } });
    }
    if let Some(faults) = sys.faults.filter(|_| on(5)) {
        let top = sys.fault_history.iter().copied().max().unwrap_or(0).max(100);
        out.push(Chart { title: tr(SECTIONS[5].1), now: thousands(faults as u64), series: Vec::from([(sys.fault_history.clone(), OLIVE, true)]), top, span: if on(2) { 5 } else { 12 } });
    }
    let bits = app.config.on("net.bits", false);
    let pairs = [
        (3, sys.disk, &sys.read_history, &sys.write_history, ["leituras", "gravações"], [GREEN, RED], false),
        (4, sys.net, &sys.down_history, &sys.up_history, ["Recebimento", "Envio"], [BLUE, RED], bits),
    ];
    for (section, now, a, b, names, colors, bits) in pairs {
        if on(section) {
            let top = a.iter().chain(b).copied().max().unwrap_or(0).max(10_240);
            let text = now.map_or(tr("indisponível"), |(x, y)| format!("{}: {}   ·   {}: {}", tr(names[0]), rate(x, bits), tr(names[1]), rate(y, bits)));
            out.push(Chart { title: tr(SECTIONS[section].1), now: text, series: Vec::from([(a.clone(), colors[0], true), (b.clone(), colors[1], false)]), top, span: 6 });
        }
    }
    // Com um disco só, o de cima já é ele.
    if on(6) && sys.drives.len() > 1 {
        for drive in &sys.drives {
            let top = drive.read_history.iter().chain(&drive.write_history).copied().max().unwrap_or(0).max(10_240);
            let busy = drive.busy.map_or(String::new(), |busy| format!("{}   ·   ", percent(busy)));
            let name = fill("disco {0}", &[&format!("{}", drive.number)]);
            out.push(Chart { title: if drive.name.is_empty() { name } else { format!("{name}: {}", drive.name) }, now: format!("{busy}{} / {}", rate(drive.now.0, false), rate(drive.now.1, false)), series: Vec::from([(drive.read_history.clone(), GREEN, true), (drive.write_history.clone(), RED, false)]), top, span: if sys.drives.len() == 2 { 6 } else { 4 } });
        }
    }
    out
}

/// Onde fica cada gráfico: em linhas de 12 colunas, que dividem a altura toda.
fn arrange(spans: &[i32], area: Rect, gap: i32) -> Vec<Rect> {
    let mut rows: Vec<Vec<i32>> = Vec::new();
    for span in spans {
        match rows.last_mut() {
            Some(row) if row.iter().sum::<i32>() + span <= 12 => row.push(*span),
            _ => rows.push(Vec::from([*span])),
        }
    }
    let count = rows.len().max(1) as i32;
    let height = (area.height() - gap * (count + 1)) / count;
    let mut out = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        // Os que sobram numa linha se esticam até o fim dela.
        let (total, width) = (row.iter().sum::<i32>(), area.width() - gap * (row.len() as i32 + 1));
        let (mut x, y) = (area.left + gap, area.top + gap + i as i32 * (height + gap));
        for span in row {
            let w = width * span / total;
            out.push(Rect::new(x, y, x + w, y + height));
            x += w + gap;
        }
    }
    out
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    unsafe {
        match message {
            0x0F => {
                let mut info: Paint = core::mem::zeroed();
                let dc = BeginPaint(window, &mut info);
                let mut all = Rect::default();
                GetClientRect(window, &mut all);
                APP.try_with(|app| {
                    if let Some(app) = app {
                        paint(app, dc, all);
                    }
                });
                EndPaint(window, &info);
                0
            }
            0x14 => 1,
            _ => aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
        }
    }
}

/// "1:30": minutos e segundos entre a última leitura e a que veio `back` antes dela.
fn ago(times: &[u32], back: usize) -> Option<String> {
    let then = times.get(times.len().checked_sub(back + 1)?)?;
    let seconds = (times.last()?.wrapping_sub(*then) + 500) / 1000;
    Some(format!("{}:{:02}", seconds / 60, seconds % 60))
}

fn paint(app: &App, dc: H, all: Rect) {
    let frame = Frame::new(dc, all, 0xFFFFFF);
    let charts = charts(app);
    let spans: Vec<i32> = charts.iter().map(|c| c.span).collect();
    let line = app.px(16);
    for (order, (chart, area)) in charts.iter().zip(arrange(&spans, all, app.px(8))).enumerate() {
        frame.text(app.bold, Rect { bottom: area.top + line, ..area }, &chart.title, TEXT, 0);
        // Largo, o valor cabe ao lado do nome; estreito, vai na linha de baixo.
        let two = chart.span < 12;
        let row = if two { area.top + line } else { area.top };
        frame.text(app.font, Rect { left: if two { area.left } else { area.left + area.width() / 4 }, top: row, bottom: row + line, ..area }, &chart.now, DIM, if two { 0 } else { 2 });
        let plot = Rect { top: row + line + app.px(2), ..area };
        if plot.height() < app.px(8) {
            continue;
        }
        for part in 1..4 {
            let y = plot.top + plot.height() * part / 4;
            frame.fill(Rect::new(plot.left, y, plot.right, y + 1), GRID);
        }
        // Da direita, que é agora, para trás: uma leitura por ponto da tela.
        for mark in (MARK..plot.width()).step_by(MARK as usize) {
            frame.fill(Rect::new(plot.right - 1 - mark, plot.top, plot.right - mark, plot.bottom), GRID);
        }
        for (values, color, area) in &chart.series {
            frame.series(plot, values.iter().copied(), chart.top, *color, area.then(|| blend(0xFFFFFF, *color, 60)));
        }
        // Há quanto tempo foi, só no primeiro, que os outros andam juntos.
        if order == 0 && plot.height() > 2 * line {
            for mark in (MARK..plot.width() - MARK / 2).step_by(MARK as usize) {
                let x = plot.right - 1 - mark;
                if let Some(text) = ago(&app.sys.times, mark as usize) {
                    frame.text(app.font, Rect { left: x - MARK / 2, right: x + MARK / 2, top: plot.top + 1, bottom: plot.top + line }, &text, DIM, 1);
                }
            }
        }
        frame.frame(plot, BLUE);
    }
    frame.show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ha_quanto_tempo() {
        let times: Vec<u32> = (0..100u32).map(|i| (u32::MAX - 20_000).wrapping_add(i * 1003)).collect();
        assert_eq!((ago(&times, 60).as_deref(), ago(&times, 99).as_deref(), ago(&times, 100), ago(&[], 0)), (Some("1:00"), Some("1:39"), None, None));
    }

    #[test]
    fn graficos_sem_sobreposicao() {
        let all = Rect::new(0, 0, 400, 300);
        for spans in [&[12, 6, 6, 12, 6, 6][..], &[12, 2, 2, 2, 2, 2, 2, 2, 2], &[6], &[]] {
            let areas = arrange(spans, all, 8);
            assert_eq!(areas.len(), spans.len());
            for (i, a) in areas.iter().enumerate() {
                assert!(a.left >= 0 && a.top >= 0 && a.right <= all.right && a.bottom <= all.bottom);
                assert!(areas[i + 1..].iter().all(|b| b.left >= a.right || b.top >= a.bottom));
            }
        }
    }
}
