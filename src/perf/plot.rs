//! Uma curva do histórico no período escolhido, e o que ela vale onde o mouse está.

use super::*;

/// De quantos em quantos segundos podem ir as linhas da grade do tempo.
pub const STEPS: [i32; 13] = [10, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14_400, 43_200, 86_400];

/// Quantas linhas cabem no quadro do mouse: num gráfico com um traço por processador
/// aparecem as maiores.
const LINES: usize = 12;

/// Quantos segundos vão de um lado ao outro de um gráfico com este período.
pub fn seconds(period: usize) -> f32 {
    let every = if period <= HISTORY { 1 } else { period / crate::metrics::LONG_POINTS };
    (period - every) as f32 * interval()
}

/// O período em palavras: depende do intervalo entre as leituras.
pub fn period_label(period: usize) -> String {
    let seconds = period as f64 * interval() as f64;
    let number = |value: f64| if (value - value.round()).abs() < 0.05 { format!("{value:.0}") } else { decimal(value, 1) };
    match seconds {
        s if s < 60.0 => format!("{} s", number(s)),
        s if s < 3600.0 => format!("{} min", number(s / 60.0)),
        s if s <= 172_800.0 => format!("{} h", number(s / 3600.0)),
        s => format!("{} dias", number(s / 86_400.0)),
    }
}

/// Como uma curva aparece, e como se escreve um valor dela.
pub struct Look<'a> {
    pub name: String,
    pub color: u32,
    /// A principal do gráfico: é nela que o tipo escolhido aparece (ver `series`).
    pub main: bool,
    /// Do valor para a altura, de 0 a 1.
    pub map: &'a dyn Fn(f32) -> f32,
    pub say: &'a dyn Fn(f32) -> String,
}

/// Uma curva sob o mouse: o valor ali, a média e o maior do período.
struct Line {
    color: u32,
    name: String,
    value: f32,
    texts: [String; 3],
}

pub struct Probe {
    area: Rect,
    /// O lugar do ponto, em DIPs, e há quantas leituras ele foi lido.
    x: f32,
    back: usize,
    /// Quantas leituras há em cada ponto. Com uma só, sabe-se quem mais usava o processador nela.
    every: usize,
    /// O que o gráfico mede, se há quem mais o consome.
    leader: Option<Measure>,
    lines: Vec<Line>,
}

impl Painter<'_> {
    /// O maior valor do período.
    pub fn peak(&self, history: &History) -> f32 {
        history.trace(self.period).max()
    }

    /// Uma curva numa escala que começa no zero.
    #[allow(clippy::too_many_arguments)]
    pub fn curve(&mut self, history: &History, scale: f32, g: Rect, color: u32, main: bool, name: &str, unit: Unit) -> Result<()> {
        let map = |v: f32| if scale > 0.0 { v / scale } else { 0.0 };
        self.plot(history, g, &Look { name: name.to_string(), color, main, map: &map, say: &|v| unit_text(unit, v) })
    }

    pub fn plot(&mut self, history: &History, g: Rect, look: &Look) -> Result<()> {
        let trace = history.trace(self.period);
        let count = trace.values.len();
        if let Some(peaks) = &trace.peaks {
            self.faint = true;
            let drawn = self.series(peaks.iter().map(|v| (look.map)(*v)), count, 1.0, g, look.color, false);
            self.faint = false;
            drawn?;
        }
        self.series(trace.values.iter().map(|v| (look.map)(*v)), count, 1.0, g, look.color, look.main)?;

        let Some((x, y)) = self.mouse else { return Ok(()) };
        if x < g.left || x >= g.right || y < g.top || y >= g.bottom || count < 2 {
            return Ok(());
        }
        let dx = (g.right - g.left - 2.0) / (count - 1) as f32;
        let index = (((x - g.left - 1.0) / dx).round().max(0.0) as usize).min(count - 1);
        let back = (count - 1 - index) * trace.every;
        let known: Vec<f32> = trace.values.iter().copied().filter(|v| !v.is_nan()).collect();
        let say = |value: f32| if value.is_nan() { "—".to_string() } else { (look.say)(value) };
        let average = if known.is_empty() { f32::NAN } else { known.iter().sum::<f32>() / known.len() as f32 };
        let line = Line { color: look.color, name: look.name.clone(), value: trace.values[index], texts: [say(trace.values[index]), say(average), say(if known.is_empty() { f32::NAN } else { trace.max() })] };
        let probe = self.probe.get_or_insert_with(|| Probe { area: g, x: g.left + 1.0 + index as f32 * dx, back, every: trace.every, leader: None, lines: Vec::new() });
        probe.lines.push(line);
        Ok(())
    }

    /// O gráfico recém-desenhado é do consumo de `measure`: o quadro diz também quem mais consumia.
    pub fn mark_leader(&mut self, g: Rect, measure: Measure) {
        if let Some(probe) = self.probe.as_mut().filter(|probe| probe.area.left == g.left && probe.area.top == g.top) {
            probe.leader = Some(measure);
        }
    }

    /// A linha no ponto sob o mouse e o quadro com os valores dali.
    pub fn tooltip(&mut self, m: &Metrics, view: Rect) {
        let Some(mut probe) = self.probe.take() else { return };
        let gfx = self.gfx;
        self.fill(Rect { left: probe.x.floor(), top: probe.area.top, right: probe.x.floor() + 1.0, bottom: probe.area.bottom }, rgb(0x1F1F1F, 0.55));
        if probe.lines.len() > LINES {
            // O que não teve leitura vai para o fim.
            probe.lines.sort_by(|a, b| b.value.max(f32::MIN).total_cmp(&a.value.max(f32::MIN)));
            probe.lines.truncate(LINES);
        }
        let ago = probe.back as f32 * interval();
        let now = unsafe { GetLocalTime() };
        let second = (now.wHour as i32 * 3600 + now.wMinute as i32 * 60 + now.wSecond as i32 - ago as i32).rem_euclid(86_400);
        let mut when = format!("{:02}:{:02}:{:02}", second / 3600, second / 60 % 60, second % 60);
        if ago >= 1.0 {
            when = format!("{when} · {}", crate::lang::tr(&format!("há {}", brief_time(ago as u64))));
        }
        // Do instante, se a lista de processos era lida; senão, do minuto (ou dos minutos) do ponto.
        let exact = (probe.leader == Some(Measure::Cpu) && probe.every == 1).then(|| m.leader(probe.back)).flatten().map(|(name, cpu)| (name.to_string(), format!("{} %", decimal(cpu as f64, 2))));
        let length = (probe.every - 1) as f32 * interval();
        let leader = exact.or_else(|| crate::usage::leader(probe.leader?, (ago + length) as u64, ago as u64)).map(|(name, amount)| format!("Maior consumo: {name} ({amount})"));

        const NAME: f32 = 190.0;
        const VALUE: f32 = 78.0;
        const ROW: f32 = 15.0;
        let (width, height) = (NAME + 3.0 * VALUE + 26.0, 8.0 + ROW * (1 + probe.lines.len() + usize::from(leader.is_some())) as f32);
        // Ao lado do ponto, sem cobri-lo, e sempre dentro da parte à vista.
        let left = if probe.x + 14.0 + width <= view.right { probe.x + 14.0 } else { (probe.x - 14.0 - width).max(2.0) };
        let mouse = self.mouse.map_or(probe.area.top, |(_, y)| y);
        let top = (mouse + 14.0).min(view.bottom - height - 2.0).max(view.top + 2.0);
        let area = Rect { left, top, right: left + width, bottom: top + height };
        self.fill(Rect { left: left + 2.0, top: top + 2.0, right: area.right + 2.0, bottom: area.bottom + 2.0 }, rgb(0x000000, 0.12));
        self.fill(area, rgb(0xFFFFFF, 0.97));
        self.frame(area);
        let mut y = top + 3.0;
        let column = |i: usize| (left + 22.0 + NAME + i as f32 * VALUE, left + 18.0 + NAME + (i + 1) as f32 * VALUE);
        self.text(&when, &gfx.left, left + 6.0, y, left + 22.0 + NAME, y + ROW, TEXT);
        for (i, title) in ["Valor", "Média", "Máximo"].into_iter().enumerate() {
            let (from, to) = column(i);
            self.text(title, &gfx.right, from, y, to, y + ROW, TEXT_DIM);
        }
        y += ROW;
        for line in &probe.lines {
            self.fill(Rect { left: left + 6.0, top: y + 3.0, right: left + 15.0, bottom: y + 12.0 }, rgb(line.color, 1.0));
            self.text(&line.name, &gfx.left, left + 20.0, y, left + 20.0 + NAME, y + ROW, TEXT);
            for (i, text) in line.texts.iter().enumerate() {
                let (from, to) = column(i);
                self.text(text, &gfx.right, from, y, to, y + ROW, if i == 0 { TEXT } else { TEXT_DIM });
            }
            y += ROW;
        }
        if let Some(leader) = leader {
            self.text(&leader, &gfx.left, left + 6.0, y, area.right - 4.0, y + ROW, TEXT);
        }
        self.probe = Some(probe);
    }
}

/// "35 s", "4 min", "1 h 20 min".
fn brief_time(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cada_periodo_tem_nome_e_grade() {
        set_interval(1000);
        assert_eq!(PERIODS.map(period_label), ["1 min", "5 min", "10 min", "1 h", "24 h"]);
        for period in PERIODS {
            assert!(STEPS.iter().any(|step| seconds(period) / *step as f32 <= 12.0));
        }
        assert_eq!((seconds(60), seconds(PERIODS[3])), (59.0, 3588.0));
    }
}
