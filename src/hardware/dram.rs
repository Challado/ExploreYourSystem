//! Os tempos em que a memória trabalha agora, pelos registradores do controlador
//! de memória, que hoje fica dentro do processador. Aqui só se interpreta: quem lê
//! é `kernel`, pelo driver opcional, e só lê.
//!
//! Cada geração guarda os campos em lugares próprios. Processador que não está nas
//! tabelas, ou resposta que não faz sentido, não mostra nada: nada é adivinhado.

/// Os tempos de um canal, em ciclos do clock da memória; 0 = não informado.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timings {
    /// Milhões de transferências por segundo.
    pub speed: u32,
    pub cl: u32,
    pub rcd: u32,
    /// Para gravar, nos que o separam.
    pub rcd_write: u32,
    pub rp: u32,
    pub ras: u32,
    pub rc: u32,
    pub cwl: u32,
    pub rfc: u32,
    pub refi: u32,
    /// Ciclos por comando: 1 = 1T, 2 = 2T.
    pub command: u32,
    /// Quantas vezes o clock da memória passa o do controlador.
    pub gear: u32,
    pub geardown: Option<bool>,
    /// Entre abrir linhas de grupos de bancos diferentes e do mesmo grupo.
    pub rrd: u32,
    pub rrd_same: u32,
    /// A janela em que cabem quatro aberturas.
    pub faw: u32,
    pub wr: u32,
    pub wtr: u32,
    pub wtr_same: u32,
    pub rtp: u32,
}

impl Timings {
    /// Tempos que uma memória de verdade poderia ter.
    fn sane(self) -> Option<Self> {
        let fits = (3..=100).contains(&self.cl)
            && (3..=120).contains(&self.rcd)
            && (3..=120).contains(&self.rp)
            && (8..=300).contains(&self.ras)
            && self.ras >= self.rcd
            && (self.rfc == 0 || self.rfc >= 30);
        // Dos secundários, o que não faria sentido some sozinho, sem levar o resto.
        let within = |value: u32, least: u32, most: u32| if (least..=most).contains(&value) { value } else { 0 };
        let (rrd, faw) = (within(self.rrd, 2, 40), within(self.faw, 8, 200));
        fits.then_some(Self {
            speed: if (400..=20_000).contains(&self.speed) { self.speed } else { 0 },
            rrd,
            rrd_same: within(self.rrd_same, rrd.max(2), 40),
            // Quatro aberturas não cabem em menos que três intervalos.
            faw: if faw >= rrd * 3 { faw } else { 0 },
            wr: within(self.wr, 4, 200),
            wtr: within(self.wtr, 1, 64),
            wtr_same: within(self.wtr_same, self.wtr.max(2), 100),
            rtp: within(self.rtp, 3, 64),
            refi: within(self.refi, 500, 262_143),
            ..self
        })
    }
}

/// Os bits de `low` a `high`, inclusive.
fn bits(raw: u64, low: u32, high: u32) -> u32 {
    (raw >> low & ((1u64 << (high - low + 1)) - 1)) as u32
}

/// Ciclos por comando, nas duas codificações da Intel.
fn command(code: u32, old: bool) -> u32 {
    match (code, old) {
        (0, _) | (3, false) => 1,
        (2, true) | (1, false) => 2,
        (3, true) | (2, false) => 3,
        _ => 0,
    }
}

/// De quem é o desenho dos registradores.
#[derive(Clone, Copy, PartialEq)]
enum Generation {
    Sandy,
    Haswell,
    Skylake,
    Rocket,
    Tiger,
    Alder,
    Meteor,
}

fn generation(model: u32) -> Option<Generation> {
    Some(match model {
        0x2A | 0x3A => Generation::Sandy,
        0x3C | 0x45 | 0x46 | 0x3D | 0x47 => Generation::Haswell,
        0x4E | 0x5E | 0x8E | 0x9E | 0xA5 | 0xA6 => Generation::Skylake,
        0xA7 => Generation::Rocket,
        0x8C | 0x8D => Generation::Tiger,
        0x97 | 0x9A | 0xB7 | 0xBA | 0xBE | 0xBF => Generation::Alder,
        0xAA | 0xAC | 0xB5 | 0xC5 | 0xC6 => Generation::Meteor,
        _ => return None,
    })
}

/// Um Intel da família 6: cada canal que responde, com o nome dele. `read` lê 32 bits
/// de uma posição da janela do controlador.
pub fn intel(model: u32, read: impl Fn(u32) -> Option<u32>) -> Vec<Timings> {
    let Some(generation) = generation(model) else { return Vec::new() };
    let wide = |at: u32| Some(read(at)? as u64 | (read(at + 4)? as u64) << 32);
    let narrow = |at: u32| read(at).map(u64::from);
    use Generation::*;
    let speed = match generation {
        Sandy | Haswell => narrow(0x5E04).map(|raw| rate(bits(raw, 0, 7), bits(raw, 8, 11) == 1, 2)),
        Skylake => narrow(0x5918).map(|raw| rate(bits(raw, 0, 6), bits(raw, 7, 7) == 1, 2)),
        Rocket | Tiger | Alder => narrow(0x5918).map(|raw| rate(bits(raw, 2, 9), bits(raw, 10, 10) == 1, 2)),
        // Aqui a relação com o que os pentes fazem não está documentada.
        Meteor => None,
    }
    .unwrap_or(0);
    let bases: &[u32] = match generation {
        // Dois canais num controlador só.
        Sandy | Haswell | Skylake | Rocket => &[0x4000, 0x4400],
        // Dois controladores, cada um com os seus.
        Tiger => &[0x4000, 0x4400, 0x1_4000, 0x1_4400],
        Alder | Meteor => &[0xE000, 0xE800, 0x1_E000, 0x1_E800],
    };
    let channel = |base: u32| {
        let first = wide(base)?;
        // Canal desligado: tudo zero ou tudo um.
        if first as u32 == 0 || first as u32 == u32::MAX {
            return None;
        }
        let mut t = Timings { speed, ..Default::default() };
        match generation {
            Sandy => {
                (t.rcd, t.rp, t.cl, t.cwl, t.ras) = (bits(first, 0, 3), bits(first, 4, 7), bits(first, 8, 11), bits(first, 12, 15), bits(first, 16, 23));
                let more = narrow(base + 4)?;
                t.command = command(bits(more, 30, 31), true);
                (t.rrd, t.rtp, t.wtr, t.faw, t.wr) = (bits(more, 0, 3), bits(more, 4, 7), bits(more, 12, 15), bits(more, 16, 23), bits(more, 24, 28));
                let refresh = narrow(base + 0x298)?;
                (t.refi, t.rfc) = (bits(refresh, 0, 15), bits(refresh, 16, 24));
            }
            Haswell => {
                (t.rcd, t.rp, t.ras) = (bits(first, 0, 4), bits(first, 5, 9), bits(first, 10, 15));
                let more = narrow(base + 4)?;
                t.command = command(bits(more, 30, 31), true);
                (t.rtp, t.rrd, t.faw) = (bits(first, 16, 19), bits(first, 26, 29), bits(more, 4, 11));
                let ranks = narrow(base + 0x14)?;
                (t.cl, t.cwl) = (bits(ranks, 0, 4), bits(ranks, 5, 9));
                let refresh = narrow(base + 0x298)?;
                (t.refi, t.rfc) = (bits(refresh, 0, 15), bits(refresh, 16, 24));
            }
            Skylake => {
                // O tRCD de leitura é sempre igual ao tRP.
                (t.rp, t.rcd, t.ras) = (bits(first, 0, 5), bits(first, 0, 5), bits(first, 8, 14));
                let act = narrow(base + 4)?;
                (t.rcd_write, t.rtp) = (bits(act, 21, 26), bits(first, 16, 19));
                (t.faw, t.rrd_same, t.rrd) = (bits(act, 0, 6), bits(act, 8, 12), bits(act, 13, 17));
                let odt = narrow(base + 0x70)?;
                (t.cl, t.cwl) = (bits(odt, 16, 20), bits(odt, 21, 25));
                t.command = command(bits(narrow(base + 0x1C)?, 2, 3), false);
                let refresh = narrow(base + 0x23C)?;
                (t.refi, t.rfc) = (bits(refresh, 0, 15), bits(refresh, 16, 25));
            }
            Rocket => {
                (t.rp, t.rcd, t.ras, t.rtp) = (bits(first, 0, 5), bits(first, 0, 5), bits(first, 9, 15), bits(first, 16, 20));
                let act = narrow(base + 4)?;
                (t.faw, t.rrd_same, t.rrd) = (bits(act, 0, 6), bits(act, 8, 12), bits(act, 13, 17));
                let odt = narrow(base + 0x70)?;
                (t.cl, t.cwl) = (bits(odt, 16, 21), bits(odt, 22, 27));
                let schedule = narrow(base + 0x88)?;
                (t.command, t.gear) = (command(bits(schedule, 3, 4), false), 1 + bits(schedule, 31, 31));
                let refresh = narrow(base + 0x23C)?;
                (t.refi, t.rfc) = (bits(refresh, 0, 15), bits(refresh, 16, 25));
            }
            Tiger => {
                (t.rp, t.ras, t.rcd) = (bits(first, 0, 6), bits(first, 33, 40), bits(first, 41, 47));
                let odt = narrow(base + 0x70)?;
                (t.cl, t.cwl) = (bits(odt, 16, 22), bits(odt, 23, 29));
                let schedule = narrow(base + 0x88)?;
                (t.command, t.gear) = (command(bits(schedule, 3, 4), false), 1 + bits(schedule, 31, 31));
                let refresh = narrow(base + 0x23C)?;
                (t.refi, t.rfc) = (bits(refresh, 0, 16), bits(refresh, 17, 28));
            }
            Alder => {
                (t.rp, t.rcd_write, t.ras, t.rcd) = (bits(first, 0, 7), bits(first, 24, 31), bits(first, 42, 50), bits(first, 51, 58));
                t.rtp = bits(first, 13, 19);
                let act = narrow(base + 8)?;
                (t.faw, t.rrd_same, t.rrd) = (bits(act, 0, 8), bits(act, 9, 14), bits(act, 15, 21));
                let odt = narrow(base + 0x70)?;
                (t.cl, t.cwl) = (bits(odt, 16, 22), bits(odt, 24, 31));
                let schedule = narrow(base + 0x88)?;
                t.command = command(bits(schedule, 3, 4), false);
                t.gear = if bits(schedule, 15, 15) == 1 { 4 } else { 1 + bits(schedule, 31, 31) };
                let refresh = narrow(base + 0x43C)?;
                (t.refi, t.rfc) = (bits(refresh, 0, 17), bits(refresh, 18, 30));
            }
            Meteor => {
                (t.rp, t.ras) = (bits(first, 10, 17), bits(first, 45, 53));
                let act = wide(base + 0x138)?;
                (t.rcd, t.rcd_write) = (bits(act, 22, 29), bits(act, 32, 39));
                let cas = narrow(base + 0x70)?;
                (t.cl, t.cwl) = (bits(cas, 16, 22), bits(cas, 24, 31));
                let schedule = narrow(base + 0x88)?;
                (t.command, t.gear) = (1 + bits(schedule, 3, 3), if bits(schedule, 31, 31) == 1 { 4 } else { 2 });
                let refresh = narrow(base + 0x4A0)?;
                (t.refi, t.rfc) = (bits(refresh, 0, 17), bits(refresh, 18, 30));
            }
        }
        t.sane()
    };
    bases.iter().filter_map(|base| channel(*base)).collect()
}

/// `ratio` vezes 133,33 MHz (ou 100), `times` transferências por ciclo.
fn rate(ratio: u32, hundred: bool, times: u32) -> u32 {
    if hundred { ratio * 100 * times } else { (ratio * 400 * times + 1) / 3 }
}

/// Um AMD Zen: cada canal que responde. `read` lê um registrador da malha interna.
pub fn amd(family: u32, model: u32, read: impl Fn(u32) -> Option<u32>) -> Vec<Timings> {
    // Os que nasceram com a memória DDR5 (ou LPDDR5) mudaram alguns campos de lugar.
    let new = matches!((family, model), (0x17, 0xA0..=0xAF) | (0x19, 0x10..=0x1F | 0x40..=0x4F | 0x60..=0x7F | 0xA0..=0xAF) | (0x1A, _));
    if !new && !matches!((family, model), (0x17, _) | (0x19, 0x00..=0x0F | 0x20..=0x2F | 0x50..=0x5F)) {
        return Vec::new();
    }
    let channels = if new { 12 } else { 8 };
    (0..channels)
        .filter_map(|channel| {
            let at = |register: u32| read(0x0005_0000 + (channel << 20) + register).filter(|raw| *raw != u32::MAX).map(u64::from);
            // O canal está em uso?
            if at(0x104)? >> 31 & 1 == 0 {
                return None;
            }
            let (setup, first, second) = (at(0x200)?, at(0x204)?, at(0x208)?);
            let mut t = Timings {
                cl: bits(first, 0, 5),
                ras: bits(first, 8, 14),
                rcd: bits(first, 16, 21),
                rcd_write: bits(first, 24, 29),
                rc: bits(second, 0, 7),
                rp: bits(second, 16, 21),
                cwl: at(0x214).map_or(0, |raw| bits(raw, 0, 5)),
                ..Default::default()
            };
            let field = |register: u32, low: u32, high: u32| at(register).map_or(0, |raw| bits(raw, low, high));
            (t.rrd, t.rrd_same, t.rtp) = (field(0x20C, 0, 4), field(0x20C, 8, 12), field(0x20C, 24, 28));
            (t.faw, t.wtr, t.wtr_same) = (field(0x210, 0, 7), field(0x214, 8, 12), field(0x214, 16, 22));
            (t.wr, t.refi) = (field(0x218, 0, 7), field(0x230, 0, 15));
            // Cada pente do canal tem o seu; vale o primeiro preenchido.
            let refresh = [0x260, 0x264].into_iter().find_map(|register| at(register).filter(|raw| *raw != 0)).unwrap_or(0);
            let stretch = |code: u32| [1, 0, 2, 0][code as usize];
            if new {
                (t.speed, t.command, t.geardown) = (bits(setup, 0, 15) * 2, stretch(bits(setup, 16, 17)), Some(bits(setup, 18, 18) == 1));
                t.rfc = bits(refresh, 0, 15);
            } else {
                (t.speed, t.command, t.geardown) = ((bits(setup, 0, 6) * 200 + 1) / 3, stretch(bits(setup, 9, 10)), Some(bits(setup, 11, 11) == 1));
                t.rfc = bits(refresh, 0, 10);
            }
            t.sane()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um Tiger Lake-H com DDR4-3200 CL22 nos dois controladores, um canal em cada.
    #[test]
    fn intel_de_notebook() {
        let first = 22u64 | 52 << 33 | 22 << 41;
        let window = move |at: u32| {
            Some(match at & 0xFFFF {
                0x5918 => 12 << 2,
                0x4000 => first as u32,
                0x4004 => (first >> 32) as u32,
                0x4070 => 22 << 16 | 16 << 23,
                0x4088 => 1 << 3,
                0x423C => 12480 | 560 << 17,
                _ => 0,
            })
        };
        let found = intel(0x8D, window);
        assert_eq!(found.len(), 2);
        let t = found[0];
        assert_eq!((t.speed, t.cl, t.rcd, t.rp, t.ras, t.cwl, t.rfc, t.refi, t.command, t.gear), (3200, 22, 22, 22, 52, 16, 560, 12480, 2, 1));
        // Processador fora da tabela, ou janela que não responde.
        assert!(intel(0x7E, window).is_empty() && intel(0x8D, |_| None).is_empty() && intel(0x8D, |_| Some(u32::MAX)).is_empty() && intel(0x97, |_| Some(0)).is_empty());
    }

    #[test]
    fn intel_de_mesa() {
        // Skylake com DDR4-2666 CL19 em 1T.
        let skylake = |at: u32| {
            Some(match at {
                0x5918 => 10,
                0x4000 => 19 | 43 << 8,
                0x4070 => 19 << 16 | 18 << 21,
                0x423C => 10400 | 467 << 16,
                _ => 0,
            })
        };
        let found = intel(0x9E, skylake);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].speed, found[0].cl, found[0].rcd, found[0].ras, found[0].cwl, found[0].rfc, found[0].command), (2667, 19, 19, 43, 18, 467, 1));
        // Alder Lake com DDR5-4800 CL40 em 2T, na marcha 2.
        let first = 39u64 | 39 << 24 | 77 << 42 | 39 << 51;
        let alder = move |at: u32| {
            Some(match at {
                0x5918 => 18 << 2,
                0xE000 => first as u32,
                0xE004 => (first >> 32) as u32,
                0xE008 => 32 | 12 << 9 | 8 << 15,
                0xE070 => 40 << 16 | 38 << 24,
                0xE088 => 1 << 3 | 1 << 31,
                0xE43C => 9360 | 708 << 18,
                _ => 0,
            })
        };
        let t = intel(0x97, alder)[0];
        assert_eq!((t.speed, t.cl, t.rcd, t.rcd_write, t.rp, t.ras, t.cwl, t.rfc, t.command, t.gear), (4800, 40, 39, 39, 39, 77, 38, 708, 2, 2));
        assert_eq!((t.faw, t.rrd, t.rrd_same, t.rtp), (32, 8, 12, 0));
    }

    #[test]
    fn amd_ddr4_e_ddr5() {
        // Zen 3 com DDR4-3600 CL16 nos dois canais.
        let zen3 = |at: u32| {
            Some(match (at >> 20, at & 0xFFF) {
                (0 | 1, 0x104) => 1 << 31,
                (0 | 1, 0x200) => 54 | 1 << 11,
                (0 | 1, 0x204) => 16 | 36 << 8 | 19 << 16 | 16 << 24,
                (0 | 1, 0x208) => 56 | 16 << 16,
                (0 | 1, 0x20C) => 4 | 6 << 8 | 8 << 24,
                (0 | 1, 0x210) => 16,
                (0 | 1, 0x214) => 16 | 4 << 8 | 12 << 16,
                (0 | 1, 0x218) => 12,
                (0 | 1, 0x230) => 14029,
                (0 | 1, 0x260) => 630 | 468 << 11,
                _ => 0,
            })
        };
        let found = amd(0x19, 0x21, zen3);
        assert_eq!(found.len(), 2);
        let t = found[0];
        assert_eq!((t.speed, t.cl, t.rcd, t.rcd_write, t.rp, t.ras, t.rc, t.cwl, t.rfc, t.command, t.geardown), (3600, 16, 19, 16, 16, 36, 56, 16, 630, 1, Some(true)));
        assert_eq!((t.rrd, t.rrd_same, t.faw, t.wr, t.wtr, t.wtr_same, t.rtp, t.refi), (4, 6, 16, 12, 4, 12, 8, 14029));
        // Um secundário que não cabe some; os outros ficam.
        let odd = Timings { faw: 3, wr: 250, refi: 2, ..t }.sane().unwrap();
        assert_eq!((odd.faw, odd.wr, odd.refi, odd.rrd, odd.cl), (0, 0, 0, 4, 16));
        // Zen 4 com DDR5-6000 CL30.
        let zen4 = |at: u32| {
            Some(match (at >> 20, at & 0xFFF) {
                (0, 0x104) => 1 << 31,
                (0, 0x200) => 3000 | 2 << 16,
                (0, 0x204) => 30 | 76 << 8 | 36 << 16 | 36 << 24,
                (0, 0x208) => 112 | 36 << 16,
                (0, 0x264) => 884 | 480 << 16,
                _ => 0,
            })
        };
        let t = amd(0x19, 0x61, zen4)[0];
        assert_eq!((t.speed, t.cl, t.rcd, t.rp, t.ras, t.rfc, t.command, t.geardown), (6000, 30, 36, 36, 76, 884, 2, Some(false)));
        assert!(amd(0x15, 0x02, zen4).is_empty() && amd(0x19, 0x61, |_| Some(u32::MAX)).is_empty() && amd(0x19, 0x61, |_| None).is_empty());
    }
}
