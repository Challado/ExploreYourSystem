//! O que já passou de cada medida: as últimas leituras uma a uma e, para trás delas, pontos
//! que juntam várias, com a média e a maior.

use alloc::vec::Vec;

/// Uma leitura que não veio.
pub const UNKNOWN: u32 = u32::MAX;
/// Quantas leituras ficam guardadas uma a uma.
pub const NEAR: usize = 600;
/// Quantos pontos têm os períodos longos, e quantas leituras cada ponto junta.
const POINTS: usize = 300;
const EVERY: [u32; 2] = [12, 288];
/// Os períodos dos gráficos, em leituras.
pub const PERIODS: [usize; 5] = [60, 300, 600, 3600, 86_400];

#[derive(Clone, Default)]
struct Long {
    points: Vec<(u32, u32)>,
    sum: u64,
    known: u32,
    top: u32,
    count: u32,
}

impl Long {
    fn point(&self) -> (u32, u32) {
        if self.known == 0 { (UNKNOWN, UNKNOWN) } else { ((self.sum / self.known as u64) as u32, self.top) }
    }

    fn push(&mut self, value: u32, every: u32) {
        if value != UNKNOWN {
            self.sum += value as u64;
            self.known += 1;
            self.top = self.top.max(value);
        }
        self.count += 1;
        if self.count == every {
            let point = self.point();
            keep(&mut self.points, point, POINTS);
            *self = Self { points: core::mem::take(&mut self.points), ..Self::default() };
        }
    }
}

fn keep<V>(list: &mut Vec<V>, value: V, most: usize) {
    if list.len() >= most {
        list.remove(0);
    }
    list.push(value);
}

#[derive(Clone, Default)]
pub struct History {
    near: Vec<u32>,
    long: [Long; 2],
}

/// Uma curva: os valores, da mais antiga à mais nova, e as maiores leituras de cada ponto.
#[derive(Default)]
pub struct Trace {
    pub values: Vec<u32>,
    pub peaks: Vec<u32>,
    /// Quantos pontos o período inteiro tem, e quantas leituras cada um junta.
    pub wide: usize,
    pub every: usize,
}

impl Trace {
    pub fn max(&self) -> u32 {
        self.values.iter().chain(&self.peaks).copied().filter(|v| *v != UNKNOWN).max().unwrap_or(0)
    }

    /// O menor; `UNKNOWN`, se não há nenhum.
    pub fn min(&self) -> u32 {
        self.values.iter().copied().min().unwrap_or(UNKNOWN)
    }

    pub fn average(&self) -> Option<u32> {
        let known = || self.values.iter().filter(|v| **v != UNKNOWN);
        let count = known().count() as u64;
        (count > 0).then(|| (known().map(|v| *v as u64).sum::<u64>() / count) as u32)
    }
}

impl History {
    pub fn push(&mut self, value: u32) {
        keep(&mut self.near, value, NEAR);
        for (long, every) in self.long.iter_mut().zip(EVERY) {
            long.push(value, every);
        }
    }

    /// Leituras que faltaram: o computador dormiu.
    pub fn skip(&mut self, count: usize) {
        for _ in 0..count.min(PERIODS[4]) {
            self.push(UNKNOWN);
        }
    }

    /// As leituras uma a uma, da mais antiga à mais nova; zero onde uma não veio.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = u32> + '_ {
        self.near.iter().map(|v| if *v == UNKNOWN { 0 } else { *v })
    }

    pub fn last(&self) -> Option<u32> {
        self.near.last().copied().filter(|v| *v != UNKNOWN)
    }

    pub fn trace(&self, period: usize) -> Trace {
        if period <= NEAR {
            let values = self.near[self.near.len().saturating_sub(period)..].to_vec();
            return Trace { values, peaks: Vec::new(), wide: period, every: 1 };
        }
        let which = (period > PERIODS[3]) as usize;
        let long = &self.long[which];
        let mut points = long.points.clone();
        // O que ainda não encheu um ponto também conta.
        if long.count > 0 {
            keep(&mut points, long.point(), POINTS);
        }
        Trace { values: points.iter().map(|p| p.0).collect(), peaks: points.iter().map(|p| p.1).collect(), wide: POINTS, every: EVERY[which] as usize }
    }
}

/// Quantas leituras faltaram num intervalo; uma demora de poucos segundos não conta.
pub fn missed(elapsed: u32, usual: u32) -> usize {
    if usual == 0 || elapsed < 5000 || elapsed < usual.saturating_mul(5) { 0 } else { (elapsed / usual - 1) as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodos() {
        let mut history = History::default();
        assert_eq!((history.trace(60).max(), history.trace(60).average(), history.last()), (0, None, None));
        for i in 0..30 {
            history.push(i);
        }
        let near = history.trace(60);
        assert_eq!((near.values.len(), near.wide, near.max(), near.average()), (30, 60, 29, Some(14)));
        let hour = history.trace(PERIODS[3]);
        assert_eq!((&hour.values[..], &hour.peaks[..], hour.every), (&[5, 17, 26][..], &[11, 23, 29][..], 12));
        assert_eq!(history.trace(PERIODS[4]).values, [14]);
        for i in 0..700 {
            history.push(i);
        }
        assert_eq!((history.iter().count(), history.trace(300).values[0]), (NEAR, 400));
    }

    #[test]
    fn um_tempo_sem_leituras() {
        let mut history = History::default();
        history.push(5);
        history.skip(24);
        assert_eq!((history.last(), history.iter().last()), (None, Some(0)));
        let hour = history.trace(PERIODS[3]);
        assert_eq!((hour.values, hour.peaks), ([5, UNKNOWN, UNKNOWN].to_vec(), [5, UNKNOWN, UNKNOWN].to_vec()));
        assert_eq!([missed(1050, 1000), missed(4000, 500), missed(9000, 2000), missed(61_000, 1000), missed(61_000, 0)], [0, 0, 0, 60, 0]);
    }
}
