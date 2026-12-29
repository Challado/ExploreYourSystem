//! O que está em volta dos processos e se reparte entre eles: o tempo em que os discos
//! estiveram ocupados, a energia do processador, a janela em uso, o som, a câmera, o microfone
//! e a localização.
//!
//! A cada tique só se olha o que já se sabe. O que custa (os discos e a placa de vídeo de cada
//! processo, o som) é pedido uma vez por minuto.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::w;

use super::{EVERY, Field as F, Total};
use crate::metrics::Metrics;

/// Um tique atrasado (o computador dormiu) não conta além disto, em segundos.
const LATE: f64 = 10.0;
/// Sem teclado nem mouse por mais que isto, em segundos, a pessoa não está mexendo.
const STILL: u64 = 30;

#[derive(Default)]
pub struct Around {
    last: Option<Instant>,
    /// Quando se leu o que custa mais, e quantas leituras dos discos e da placa houve até ali.
    heavy: Option<Instant>,
    disk: Option<(Instant, u32)>,
    gpu: Option<(Instant, u32)>,
    busy: f64,
    energy: f64,
    /// De cada processo: milésimos com a janela em uso, os com a pessoa mexendo e as vezes.
    front: HashMap<u32, [f64; 3]>,
    before: u32,
    /// Quando se perguntou do som e dos dispositivos, e se a resposta já foi contada.
    asked: Option<(Instant, bool)>,
    credited: Option<Instant>,
    uses: HashMap<u32, [u64; USES.len()]>,
}

const USES: [F; 4] = [F::Sound, F::Camera, F::Microphone, F::Location];

/// O que se juntou desde a leitura anterior.
#[derive(Default)]
pub struct Reading {
    /// Há quantos segundos os discos e a placa de vídeo tinham sido lidos; `None` = não foram.
    pub disk: Option<f64>,
    pub gpu: Option<f64>,
    /// Milésimos de segundo de disco ocupado e milésimos de joule.
    pub busy: u64,
    pub energy: u64,
    /// O Windows diz o que cada processo levou aos discos (senão vale o que ele pediu).
    pub physical: bool,
    pub front: HashMap<u32, [f64; 3]>,
    pub uses: HashMap<u32, [u64; USES.len()]>,
}

impl Reading {
    /// Dá a um programa o que é de um processo dele.
    pub fn credit(&self, pid: u32, total: &mut Total) {
        if let Some(front) = self.front.get(&pid) {
            for (field, value) in [F::Front, F::Active, F::Turns].into_iter().zip(front) {
                total[field] += *value as u64;
            }
        }
        if let Some(uses) = self.uses.get(&pid) {
            for (field, value) in USES.into_iter().zip(uses) {
                // Duas cópias ao mesmo tempo não são o dobro do tempo.
                total[field] = total[field].max(*value);
            }
        }
    }
}

/// O processo da janela em uso. A moldura dos aplicativos da loja é de outro programa: quem
/// interessa é o dono da janela que está dentro dela.
fn in_front() -> u32 {
    let owner = |hwnd| {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        pid
    };
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return 0;
        }
        FindWindowExW(Some(hwnd), None, w!("Windows.UI.Core.CoreWindow"), None).ok().map(owner).filter(|pid| *pid != 0).unwrap_or_else(|| owner(hwnd))
    }
}

impl Around {
    pub fn heavy_due(&self) -> bool {
        self.heavy.is_none_or(|when| when.elapsed().as_secs() >= EVERY)
    }

    /// A cada tique, com ou sem leitura dos processos.
    pub fn tick(&mut self, m: &Metrics) {
        let now = Instant::now();
        let passed = self.last.replace(now).map_or(0.0, |last| now.duration_since(last).as_secs_f64().min(LATE));
        self.busy += busiest(m) as f64 / 100.0 * passed * 1000.0;
        if let Some(watts) = m.sensors.power_hist.last().filter(|watts| watts.is_finite() && *watts > 0.0) {
            self.energy += watts as f64 * passed * 1000.0;
        }
        let pid = in_front();
        if pid != 0 {
            let moving = crate::accounts::own_idle_seconds().is_none_or(|idle| idle <= STILL);
            let front = self.front.entry(pid).or_default();
            front[0] += passed * 1000.0;
            front[1] += if moving { passed * 1000.0 } else { 0.0 };
            front[2] += f64::from(pid != self.before);
        }
        self.before = pid;
        self.listen(m);
    }

    /// O som, a câmera, o microfone e a localização: pergunta uma vez por minuto e conta quando
    /// a resposta, que vem de outra thread, já chegou.
    fn listen(&mut self, m: &Metrics) {
        match self.asked {
            Some((when, false)) if when.elapsed().as_millis() >= 1500 => {
                self.asked = Some((when, true));
                let passed = self.credited.replace(when).map_or(EVERY, |before| when.duration_since(before).as_secs().min(2 * EVERY));
                let playing: HashSet<u32> = crate::sound::sounding().into_iter().collect();
                let watched = crate::consent::anyone();
                for p in m.procs.values().filter(|p| p.ended.is_none()) {
                    let devices = if watched { crate::procinfo::devices(p, &crate::sections::path_of(m, p.pid)) } else { [false; 3] };
                    let now = [playing.contains(&p.pid), devices[0], devices[1], devices[2]];
                    if now.contains(&true) {
                        let uses = self.uses.entry(p.pid).or_default();
                        uses.iter_mut().zip(now).filter(|(_, now)| *now).for_each(|(sum, _)| *sum += passed);
                    }
                }
            }
            Some((when, _)) if when.elapsed().as_secs() < EVERY => {}
            _ => {
                self.asked = Some((Instant::now(), false));
                (crate::sound::sounding(), crate::consent::anyone());
            }
        }
    }

    /// Os processos foram lidos: entrega o que se juntou e recomeça.
    pub fn take(&mut self, m: &Metrics) -> Reading {
        let now = Instant::now();
        // A primeira leitura de cada um é só o ponto de partida.
        let since = |last: &mut Option<(Instant, u32)>, count: u32| {
            let before = last.filter(|(_, known)| *known != count);
            if before.is_some() || last.is_none() {
                *last = (count > 0).then_some((now, count));
            }
            before.map(|(when, _)| now.duration_since(when).as_secs_f64()).filter(|passed| *passed > 0.2).map(|passed| passed.min(2.0 * EVERY as f64))
        };
        let physical = m.disk_ready != Some(false);
        // Sem o que chega aos discos vale o que se pediu, que vem em toda leitura.
        let asked = if physical { m.disk_reads } else { self.disk.map_or(0, |(_, count)| count) + 1 };
        let starting = self.disk.is_none();
        let disk = since(&mut self.disk, asked);
        let gpu = since(&mut self.gpu, m.gpu_reads);
        if m.want_disk && m.want_gpu {
            self.heavy = Some(now);
        }
        let busy = if disk.is_some() || starting { std::mem::take(&mut self.busy) } else { 0.0 };
        Reading {
            disk,
            gpu,
            busy: busy as u64,
            energy: std::mem::take(&mut self.energy) as u64,
            physical,
            front: std::mem::take(&mut self.front),
            uses: std::mem::take(&mut self.uses),
        }
    }
}

/// Que parte do tempo o disco mais ocupado de agora passou trabalhando (0 a 100).
pub fn busiest(m: &Metrics) -> f32 {
    m.disks.disks.iter().map(|disk| disk.active).fold(0.0, f32::max)
}
