//! O formato de cada aparelho: onde está cada medida no recado que ele manda, e a pergunta a
//! fazer aos que não falam sozinhos.

use super::*;
use crate::firmware::Seen;

/// O que se guarda de um aparelho de uma volta para a outra.
#[derive(Default)]
pub struct Memory {
    pub last: Vec<Reading>,
    /// Quando chegou a última medida, e quando se começou a esperar.
    at: Option<Instant>,
    since: Option<Instant>,
    woken: Option<Instant>,
    seen: Seen,
    /// Já passou água alguma vez por cada medidor?
    flowed: u8,
    /// Os dois recados da NZXT: rotações, e tensões com correntes.
    halves: [Vec<u8>; 2],
    ready: bool,
}

impl Memory {
    /// Faz tempo que nada chega?
    pub fn stale(&self) -> bool {
        self.at.or(self.since).is_some_and(|at| at.elapsed() > Duration::from_secs(25))
    }

    fn fan(&mut self, out: &mut Vec<Reading>, index: usize, name: String, rpm: u16) -> bool {
        let rpm = self.seen.rpm(index, rpm as f32);
        out.extend(rpm.map(|rpm| number(name, Kind::Fan, rpm, "")));
        rpm.is_some()
    }

    /// Um medidor que nunca passou de zero não está ligado; um que parou, sim.
    fn flow(&mut self, out: &mut Vec<Reading>, index: usize, name: &str, tenths: u16) {
        if !(1..=20_000).contains(&tenths) && tenths != 0 {
            return;
        }
        self.flowed |= ((tenths > 0) as u8) << index;
        if self.flowed >> index & 1 != 0 {
            out.push(number(name, Kind::Flow, tenths as f32 / 10.0, ""));
        }
    }
}

/// Onde ficam, a partir do começo de uma ventoinha: rotação, tensão, corrente e consumo.
type Shape = [usize; 4];
const COMMON: Shape = [8, 2, 4, 6];

/// O recado de um aparelho da Aquacomputer: números de 16 bits.
#[derive(Default)]
struct Aqua {
    /// Onde começam as temperaturas, e os nomes; os nomes que faltam são "Sensor N".
    heat: &'static [(usize, usize, &'static [&'static str])],
    fans: &'static [(usize, &'static str)],
    shape: Shape,
    flows: &'static [usize],
    rails: &'static [(usize, &'static str)],
}

const PUMP: &str = "Bomba";
const LIQUID: &str = "Líquido";
const OUTSIDE: &str = "Sensor externo";
const VIRTUAL: &str = "Sensor virtual {0}";
const FLOW: &str = "Vazão";

const AQUAERO: Aqua = Aqua { heat: &[(0x65, 8, &[]), (0x85, 8, &[VIRTUAL]), (0x95, 4, &[VIRTUAL])], fans: &[(0x167, ""), (0x173, ""), (0x17F, ""), (0x18B, "")], shape: [0, 4, 6, 8], flows: &[0xF9, 0xFB], rails: &[] };
const D5: Aqua = Aqua { heat: &[(0x57, 1, &[LIQUID]), (0x3F, 8, &[VIRTUAL])], fans: &[(0x6C, PUMP), (0x5F, "")], shape: COMMON, flows: &[], rails: &[(0x39, "+5 V"), (0x37, "+12 V")] };
const FARBWERK: Aqua = Aqua { heat: &[(0x2F, 4, &[])], fans: &[], shape: COMMON, flows: &[], rails: &[] };
const FARBWERK_360: Aqua = Aqua { heat: &[(0x32, 4, &[]), (0x3A, 16, &[VIRTUAL])], ..FARBWERK };
const OCTO: Aqua = Aqua {
    heat: &[(0x3D, 4, &[]), (0x45, 16, &[VIRTUAL])],
    fans: &[(0x7D, ""), (0x8A, ""), (0x97, ""), (0xA4, ""), (0xB1, ""), (0xBE, ""), (0xCB, ""), (0xD8, "")],
    shape: COMMON,
    flows: &[0x7B],
    rails: &[],
};
const QUADRO: Aqua = Aqua { heat: &[(0x34, 4, &[]), (0x3C, 16, &[VIRTUAL])], fans: &[(0x70, ""), (0x7D, ""), (0x8A, ""), (0x97, "")], shape: COMMON, flows: &[0x6E], rails: &[] };
const FLOW_NEXT: Aqua = Aqua { heat: &[(85, 2, &[LIQUID, OUTSIDE])], fans: &[], shape: COMMON, flows: &[81], rails: &[(97, "+5 V"), (99, "+5 V do USB")] };
const LEAKSHIELD: Aqua = Aqua { heat: &[(265, 1, &[]), (287, 1, &["Sensor 2"])], fans: &[], shape: COMMON, flows: &[111], rails: &[] };
const STREAM: Aqua = Aqua { heat: &[(0x2D, 2, &[LIQUID, OUTSIDE])], fans: &[(0x41, "")], shape: [6, 2, 0, 4], flows: &[0x37], rails: &[(0x3D, PUMP)] };

/// Em cada temperatura, isto é "sem sensor".
const NOTHING: u16 = 0x7FFF;

impl Aqua {
    fn end(&self) -> usize {
        let heat = self.heat.iter().map(|(at, count, _)| at + count * 2);
        let fans = self.fans.iter().map(|(at, _)| at + 10);
        heat.chain(fans).chain(self.flows.iter().map(|at| at + 2)).chain(self.rails.iter().map(|(at, _)| at + 2)).max().unwrap_or(0)
    }

    fn readings(&self, data: &[u8], memory: &mut Memory) -> Option<Vec<Reading>> {
        (data.len() >= self.end()).then_some(())?;
        let word = |at: usize| u16::from_be_bytes([data[at], data[at + 1]]);
        let mut out = Vec::new();
        let mut made = 0;
        for (at, count, names) in self.heat {
            for index in 0..*count {
                let name = match names.get(index) {
                    _ if *names == [VIRTUAL] => {
                        made += 1;
                        format!("Sensor virtual {made}")
                    }
                    Some(name) => name.to_string(),
                    None => format!("Sensor {}", index + 1),
                };
                out.extend(heat(&name, word(at + index * 2)));
            }
        }
        let several = self.fans.iter().filter(|(_, name)| name.is_empty()).count() > 1;
        for (index, (at, name)) in self.fans.iter().enumerate() {
            let name = match *name {
                "" if several => format!("Ventoinha {}", index + 1),
                "" => "Ventoinha".to_string(),
                name => name.to_string(),
            };
            let [speed, volts, amps, watts] = self.shape.map(|part| word(at + part));
            if memory.fan(&mut out, index, name.clone(), speed) {
                electric(&mut out, &name, volts, amps, watts);
            }
        }
        for (index, at) in self.flows.iter().enumerate() {
            memory.flow(&mut out, index, &if self.flows.len() > 1 { format!("Vazão {}", index + 1) } else { FLOW.to_string() }, word(*at));
        }
        out.extend(self.rails.iter().map(|(at, name)| (name, word(*at) as f32 / 100.0)).filter(|(_, volts)| (1.0..20.0).contains(volts)).map(|(name, volts)| number(*name, Kind::Voltage, volts, "")));
        Some(out)
    }
}

/// Centésimos de grau.
fn heat(name: &str, raw: u16) -> Option<Reading> {
    let celsius = raw as i16 as f32 / 100.0;
    (raw != NOTHING && (-40.0..=150.0).contains(&celsius) && raw != 0).then(|| number(name, Kind::Temperature, celsius, ""))
}

/// Tensão e consumo em centésimos; corrente em miliampères.
fn electric(out: &mut Vec<Reading>, name: &str, volts: u16, amps: u16, watts: u16) {
    out.push(number(name, Kind::Voltage, volts as f32 / 100.0, ""));
    out.push(number(name, Kind::Current, amps as f32 / 1000.0, ""));
    out.push(number(name, Kind::Power, watts as f32 / 100.0, ""));
}

/// O que só um modelo tem.
fn special(kind: u16, data: &[u8], memory: &mut Memory, out: &mut Vec<Reading>) {
    let word = |at: usize| data.get(at..at + 2).map_or(NOTHING, |pair| u16::from_be_bytes([pair[0], pair[1]]));
    match kind {
        0xF012 => {
            // O calor que a água leva só se calcula com os dois sensores.
            if word(87) != NOTHING && word(91) < 10_000 {
                out.push(number("Calor retirado pela água", Kind::Power, word(91) as f32, "calculado pelo aparelho, da vazão e das duas temperaturas"));
            }
            if word(89) <= 100 {
                out.push(number("Qualidade da água", Kind::Percent, word(89) as f32, ""));
            }
            if word(95) != NOTHING {
                out.push(words("Condutividade da água", Kind::Health, format!("{:.1} µS/cm", word(95) as f32 / 1000.0).replace('.', ","), ""));
            }
        }
        0xF014 => {
            let bar = |at: usize| word(at) as i16 as f32 / 10.0;
            let want = format!("o aparelho quer {}, entre {} e {}", Kind::Pressure.text(bar(293)), Kind::Pressure.text(bar(291)), Kind::Pressure.text(bar(295)));
            out.push(number("Pressão no circuito de água", Kind::Pressure, bar(285), want));
            let (whole, now) = (word(313), word(311));
            if whole > 0 && whole != NOTHING && now <= whole {
                out.push(number("Nível do reservatório", Kind::Percent, now as f32 * 100.0 / whole as f32, format!("{now} de {whole} ml")));
            }
        }
        0xF00B => {
            // A bomba, fora do bloco das ventoinhas.
            if memory.fan(out, 8, PUMP.to_string(), word(0x51)) {
                out.push(number(PUMP, Kind::Current, word(0x53) as f32 / 1000.0, ""));
                out.push(number(PUMP, Kind::Power, word(0x55) as f32 / 100.0, ""));
            }
            if (1..5000).contains(&word(0x57)) {
                out.push(number("Pressão no circuito de água", Kind::Pressure, word(0x57) as f32, ""));
            }
        }
        _ => {}
    }
}

/// Os mais antigos da mesma marca guardam o recado, e com o byte baixo na frente.
fn legacy(product: u16, data: &[u8], memory: &mut Memory) -> Vec<Reading> {
    let mut out = Vec::new();
    let word = |at: usize| u16_at(data, at);
    let (start, names): (usize, &[&str]) = match product {
        0xF0B6 => (0x0D, &["Eletrônica da bomba", OUTSIDE, LIQUID]),
        0xF0BD => (0x03, &[OUTSIDE]),
        _ => (0x2B, &[OUTSIDE, "Sensor interno"]),
    };
    out.extend(names.iter().enumerate().filter_map(|(index, name)| heat(name, word(start + index * 2))));
    match product {
        0xF0B6 => {
            // Aqui se conta o tempo de uma volta, e não as voltas.
            let speed = |at: usize, turns: u32| turns.checked_div(word(at) as u32).and_then(|rpm| u16::try_from(rpm).ok()).unwrap_or(0);
            memory.fan(&mut out, 0, PUMP.to_string(), speed(0x13, 45_000_000));
            memory.fan(&mut out, 1, "Ventoinha".to_string(), if data.get(0x1D) == Some(&4) { 0 } else { speed(0x1B, 5_646_000) });
        }
        0xF003 => memory.flow(&mut out, 0, FLOW, word(0x23)),
        _ => {}
    }
    out
}

enum Way {
    /// Manda sozinho, uma vez por segundo.
    Aqua(Aqua),
    /// Guarda o recado de número tal, com tantos bytes.
    Kept(u8, usize),
    /// Os Kraken: os antigos falam sozinhos; os outros têm ou não ventoinhas, e parte só responde.
    Kraken,
    KrakenNew { fan: bool, asks: bool },
    Smart,
    Commander,
    Supply,
    Waterforce,
    Ryujin,
}

pub struct Model {
    vendor: u16,
    products: &'static [u16],
    pub name: &'static str,
    way: Way,
}

const AQUA: u16 = 0x0C70;
const NZXT: u16 = 0x1E71;
const CORSAIR: u16 = 0x1B1C;

const MODELS: &[Model] = &[
    Model { vendor: AQUA, products: &[0xF001], name: "Aquacomputer AQUAERO", way: Way::Aqua(AQUAERO) },
    Model { vendor: AQUA, products: &[0xF00E], name: "Aquacomputer D5 Next", way: Way::Aqua(D5) },
    Model { vendor: AQUA, products: &[0xF00A], name: "Aquacomputer FARBWERK", way: Way::Aqua(FARBWERK) },
    Model { vendor: AQUA, products: &[0xF010], name: "Aquacomputer FARBWERK 360", way: Way::Aqua(FARBWERK_360) },
    Model { vendor: AQUA, products: &[0xF011], name: "Aquacomputer OCTO", way: Way::Aqua(OCTO) },
    Model { vendor: AQUA, products: &[0xF00D], name: "Aquacomputer QUADRO", way: Way::Aqua(QUADRO) },
    Model { vendor: AQUA, products: &[0xF012], name: "Aquacomputer HIGH FLOW NEXT", way: Way::Aqua(FLOW_NEXT) },
    Model { vendor: AQUA, products: &[0xF014], name: "Aquacomputer LEAKSHIELD", way: Way::Aqua(LEAKSHIELD) },
    Model { vendor: AQUA, products: &[0xF00B], name: "Aquacomputer AQUASTREAM ULTIMATE", way: Way::Aqua(STREAM) },
    Model { vendor: AQUA, products: &[0xF0B6], name: "Aquacomputer AQUASTREAM XT", way: Way::Kept(4, 0x42) },
    Model { vendor: AQUA, products: &[0xF0BD], name: "Aquacomputer POWERADJUST 3", way: Way::Kept(3, 0x32) },
    Model { vendor: AQUA, products: &[0xF003], name: "Aquacomputer HIGH FLOW USB", way: Way::Kept(2, 0x76) },
    Model { vendor: NZXT, products: &[0x170E], name: "NZXT Kraken X", way: Way::Kraken },
    Model { vendor: NZXT, products: &[0x2007, 0x2014], name: "NZXT Kraken X", way: Way::KrakenNew { fan: false, asks: false } },
    Model { vendor: NZXT, products: &[0x3008], name: "NZXT Kraken Z", way: Way::KrakenNew { fan: true, asks: true } },
    Model { vendor: NZXT, products: &[0x300E], name: "NZXT Kraken", way: Way::KrakenNew { fan: true, asks: true } },
    Model { vendor: NZXT, products: &[0x300C], name: "NZXT Kraken Elite", way: Way::KrakenNew { fan: true, asks: true } },
    Model { vendor: NZXT, products: &[0x2006, 0x200D, 0x200F], name: "NZXT Smart Device V2", way: Way::Smart },
    Model { vendor: NZXT, products: &[0x2009, 0x200E, 0x2010, 0x2011, 0x2019, 0x2020], name: "NZXT RGB & Fan Controller", way: Way::Smart },
    Model { vendor: CORSAIR, products: &[0x0C10, 0x1D00], name: "Corsair Commander Pro", way: Way::Commander },
    Model { vendor: CORSAIR, products: &[0x1C03], name: "Corsair HX550i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C04], name: "Corsair HX650i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C05], name: "Corsair HX750i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C06], name: "Corsair HX850i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C07, 0x1C1E], name: "Corsair HX1000i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C08, 0x1C23, 0x1C27], name: "Corsair HX1200i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C1F], name: "Corsair HX1500i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C09], name: "Corsair RM550i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C0A], name: "Corsair RM650i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C0B], name: "Corsair RM750i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C0C], name: "Corsair RM850i", way: Way::Supply },
    Model { vendor: CORSAIR, products: &[0x1C0D], name: "Corsair RM1000i", way: Way::Supply },
    Model { vendor: 0x1044, products: &[0x7A4D], name: "Gigabyte AORUS WATERFORCE", way: Way::Waterforce },
    Model { vendor: 0x0B05, products: &[0x1988], name: "ASUS ROG RYUJIN II", way: Way::Ryujin },
];

pub fn find((vendor, product): (u16, u16)) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.vendor == vendor && model.products.contains(&product))
}

/// Quanto se espera por uma resposta, em milissegundos.
const PATIENCE: u32 = 300;

impl Model {
    /// Só responde se perguntado?
    pub fn asks(&self) -> bool {
        matches!(self.way, Way::KrakenNew { asks: true, .. } | Way::Commander | Way::Supply | Way::Waterforce | Way::Ryujin)
    }

    /// Fala sozinho, mas talvez só depois de um pedido?
    pub fn wakes(&self) -> bool {
        matches!(self.way, Way::KrakenNew { asks: false, .. } | Way::Smart)
    }

    pub fn guard(&self) -> Option<&'static str> {
        (self.vendor == CORSAIR).then_some("CorsairLinkReadWriteGuardMutex")
    }

    /// Um aparelho pode ter várias partes (um teclado de mentira, o rádio das luzes): a das
    /// medidas é a que manda um recado grande o bastante, ou a que guarda um.
    pub fn right_part(&self, caps: &HIDP_CAPS) -> bool {
        let (input, output, feature) = (caps.InputReportByteLength as usize, caps.OutputReportByteLength as usize, caps.FeatureReportByteLength as usize);
        match &self.way {
            Way::Aqua(map) => input >= map.end(),
            Way::Kept(_, size) => feature >= *size,
            Way::Kraken => input >= 7,
            Way::KrakenNew { .. } => input >= 20,
            Way::Smart => input >= 57,
            Way::Commander => input >= 16 && output >= 16,
            Way::Supply => input >= 26 && output >= 4,
            Way::Waterforce => input >= 14 && output >= 2,
            Way::Ryujin => input >= 11 && output >= 2,
        }
    }

    /// As medidas de agora; `None` se nada chegou desta vez.
    pub fn read(&self, talk: &mut impl Talk, memory: &mut Memory, asks: bool) -> Option<Vec<Reading>> {
        memory.since.get_or_insert_with(Instant::now);
        let found = match &self.way {
            Way::Aqua(map) => newest(talk, |data| data[0] == 1 && data.len() >= map.end()).and_then(|data| {
                let mut out = map.readings(&data, memory)?;
                special(self.products[0], &data, memory, &mut out);
                Some(out)
            }),
            Way::Kept(number, size) => talk.feature(*number, *size).filter(|data| data[1..].iter().any(|byte| *byte != 0)).map(|data| legacy(self.products[0], &data, memory)),
            Way::Kraken => newest(talk, |data| data[0] == 4 && data.len() >= 7).map(|data| {
                let mut out = vec![number(LIQUID, Kind::Temperature, data[1] as f32 + data[2].min(9) as f32 / 10.0, "")];
                memory.fan(&mut out, 0, PUMP.to_string(), u16::from_be_bytes([data[5], data[6]]));
                memory.fan(&mut out, 1, "Ventoinha".to_string(), u16::from_be_bytes([data[3], data[4]]));
                out
            }),
            Way::KrakenNew { fan, asks: must } => {
                if *must {
                    talk.ask(&[0x74, 1], PATIENCE, |data| (data[0] == 0x75 && data.len() >= 26).then(|| data.to_vec())).and_then(|data| kraken(&data, *fan, memory))
                } else {
                    let data = newest(talk, |data| data[0] == 0x75 && data.len() >= 20);
                    if data.is_none() && asks {
                        wake(talk, memory, &[&[0x70, 2, 1, 0xB8, 1], &[0x70, 1]]);
                    }
                    data.and_then(|data| kraken(&data, *fan, memory))
                }
            }
            Way::Smart => {
                let mut any = false;
                while let Some(data) = talk.next(0) {
                    let half = match data[..] {
                        [0x67, 2, ..] => 0,
                        [0x67, 4, ..] => 1,
                        _ => continue,
                    };
                    any |= data.len() >= 56;
                    memory.halves[half] = data;
                }
                if !any && asks {
                    wake(talk, memory, &[&[0x60, 3], &[0x60, 2, 1, 0xE8, 3, 1, 0xE8, 3]]);
                }
                any.then(|| smart(memory))
            }
            Way::Commander => commander(talk, memory),
            Way::Supply => supply(talk, memory),
            Way::Waterforce => talk.ask(&[0x99, 0xDA], 2000, |data| (data.starts_with(&[0x99, 0xDA]) && data.len() >= 14).then(|| data.to_vec())).map(|data| {
                let mut out = vec![number(LIQUID, Kind::Temperature, data[13] as f32, "")];
                for (index, (name, at, duty)) in [(PUMP, 5, 9), ("Ventoinha", 2, 8)].into_iter().enumerate() {
                    if memory.fan(&mut out, index, name.to_string(), u16_at(&data, at)) {
                        out.extend(force(name, data[duty]));
                    }
                }
                out
            }),
            Way::Ryujin => ryujin(talk, memory),
        };
        if let Some(found) = found.filter(|found| !found.is_empty()) {
            (memory.at, memory.last) = (Some(Instant::now()), found.clone());
            return Some(found);
        }
        None
    }
}

/// O recado mais novo entre os que chegaram; se nenhum esperava, dá um instante.
fn newest(talk: &mut impl Talk, serves: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    let mut last = None;
    for _ in 0..256 {
        let Some(data) = talk.next(if last.is_none() { 1200 } else { 0 }) else { break };
        if !data.is_empty() && serves(&data) {
            last = Some(data);
        }
    }
    last
}

/// O pedido para passar a informar, a quem está calado há tempo; de novo só depois de um minuto.
fn wake(talk: &mut impl Talk, memory: &mut Memory, messages: &[&[u8]]) {
    if memory.at.or(memory.since).is_some_and(|at| at.elapsed() > Duration::from_secs(3)) && due(memory.woken, ENUMERATE_EVERY) {
        memory.woken = Some(Instant::now());
        for message in messages {
            talk.send(message);
        }
    }
}

/// A força de uma bomba ou ventoinha, em %.
fn force(name: &str, percent: u8) -> Option<Reading> {
    let name = if name == PUMP { "Força da bomba".to_string() } else { name.replacen("Ventoinha", "Força da ventoinha", 1) };
    (percent <= 100).then(|| number(name, Kind::Percent, percent as f32, ""))
}

/// Os Kraken de 2020 em diante.
fn kraken(data: &[u8], fan: bool, memory: &mut Memory) -> Option<Vec<Reading>> {
    let mut out = Vec::new();
    // Tudo em um é o termômetro com defeito.
    if (data[15], data[16]) != (0xFF, 0xFF) {
        out.push(number(LIQUID, Kind::Temperature, data[15] as f32 + data[16].min(9) as f32 / 10.0, ""));
    }
    if memory.fan(&mut out, 0, PUMP.to_string(), u16_at(data, 17)) {
        out.extend(force(PUMP, data[19]));
    }
    if fan && data.len() >= 26 && memory.fan(&mut out, 1, "Ventoinha".to_string(), u16_at(data, 23)) {
        out.extend(force("Ventoinha", data[25]));
    }
    Some(out)
}

/// As controladoras da NZXT, dos dois recados que elas alternam.
fn smart(memory: &mut Memory) -> Vec<Reading> {
    let mut out = Vec::new();
    let [speeds, electrics] = memory.halves.clone();
    for channel in 0..8 {
        let name = format!("Ventoinha {}", channel + 1);
        // 0 = nada ligado na saída.
        let there = |data: &[u8]| data.get(16 + channel).is_some_and(|kind| matches!(kind, 1 | 2));
        if there(&speeds) && memory.fan(&mut out, channel, name.clone(), u16_at(&speeds, 24 + channel * 2)) {
            out.extend(force(&name, speeds[40 + channel]));
        }
        if there(&electrics) {
            out.push(number(name.clone(), Kind::Voltage, u16_at(&electrics, 24 + channel * 2) as f32 / 1000.0, ""));
            out.push(number(name, Kind::Current, u16_at(&electrics, 40 + channel * 2) as f32 / 1000.0, ""));
        }
    }
    if let Some(noise) = speeds.get(56).filter(|noise| (1..=120).contains(*noise)) {
        out.push(words("Ruído medido", Kind::Health, format!("{noise} dB"), ""));
    }
    out
}

/// A Commander Pro não repete a pergunta na resposta: só o estado (zero = certo) e o valor.
fn commander(talk: &mut impl Talk, memory: &mut Memory) -> Option<Vec<Reading>> {
    let mut ask = |command: u8, channel: u8| talk.ask(&[command, channel], PATIENCE, |data| (data.len() >= 7).then(|| data.to_vec())).filter(|data| data[0] == 0);
    let word = |data: Vec<u8>| u16::from_be_bytes([data[1], data[2]]);
    let mut out = Vec::new();
    let probes = ask(0x10, 0)?;
    for channel in (0..4).filter(|channel| probes[1 + *channel as usize] == 1) {
        let celsius = ask(0x11, channel).map(|data| word(data) as i16 as f32 / 100.0).filter(|celsius| plausible(*celsius));
        out.extend(celsius.map(|celsius| number(format!("Sensor {}", channel + 1), Kind::Temperature, celsius, "")));
    }
    let fans = ask(0x20, 0)?;
    for channel in (0..6).filter(|channel| matches!(fans[1 + *channel as usize], 1 | 2)) {
        let name = format!("Ventoinha {}", channel + 1);
        let Some(rpm) = ask(0x21, channel).map(word) else { continue };
        // Numa curva da própria controladora ela não diz a força.
        let duty = ask(0x22, channel).map(|data| data[1]);
        if memory.fan(&mut out, channel as usize, name.clone(), rpm) {
            out.extend(duty.and_then(|duty| force(&name, duty)));
        }
    }
    for (channel, name) in [(0, "+12 V"), (1, "+5 V"), (2, "+3,3 V")] {
        let volts = ask(0x12, channel).map(|data| word(data) as f32 / 1000.0).filter(|volts| (1.0..20.0).contains(volts));
        out.extend(volts.map(|volts| number(name, Kind::Voltage, volts, "")));
    }
    Some(out)
}

/// O formato dos números das fontes (LINEAR11): cinco bits de expoente e onze de valor.
fn linear(raw: u16) -> f32 {
    let (exponent, value) = (raw as i16 >> 11, (raw << 5) as i16 >> 5);
    value as f32 * 2f32.powi(exponent as i32)
}

/// As fontes da Corsair: cada pergunta leva o tamanho e o código, e a resposta os repete.
fn supply(talk: &mut impl Talk, memory: &mut Memory) -> Option<Vec<Reading>> {
    fn ask(talk: &mut impl Talk, message: [u8; 3]) -> Option<u32> {
        talk.ask(&message, PATIENCE, |data| (data.len() >= 6 && data[..2] == message[..2]).then(|| u32_at(data, 2)))
    }
    if !memory.ready {
        // Um cumprimento: sem ele algumas não respondem ao resto.
        talk.ask(&[0xFE, 3, 0], PATIENCE, |_| Some(()))?;
        memory.ready = true;
    }
    let mut out = Vec::new();
    let value = |talk: &mut _, command: u8| ask(talk, [3, command, 0]).map(|raw| linear(raw as u16));
    let watts = value(talk, 0xEE);
    if watts.is_none() {
        memory.ready = false;
        return None;
    }
    let mut add = |name: &str, kind: Kind, value: Option<f32>, range: std::ops::RangeInclusive<f32>, detail: &str| out.extend(value.filter(|value| range.contains(value)).map(|value| number(name, kind, value, detail)));
    add("Consumo do computador", Kind::Power, watts, 0.0..=3000.0, "o que a fonte entrega ao todo, medido por ela");
    add("VRM da fonte", Kind::Temperature, value(talk, 0x8D), 1.0..=150.0, "");
    add("Interior da fonte", Kind::Temperature, value(talk, 0x8E), 1.0..=150.0, "");
    add("Tensão da tomada", Kind::Voltage, value(talk, 0x88), 50.0..=300.0, "");
    add("Corrente da tomada", Kind::Current, value(talk, 0x89), 0.01..=30.0, "");
    for (rail, name) in [(0, "+12 V"), (1, "+5 V"), (2, "+3,3 V")] {
        // Primeiro se diz de qual saída se fala.
        if ask(talk, [2, 0, rail]).is_none() {
            continue;
        }
        add(name, Kind::Voltage, value(talk, 0x8B), 0.5..=20.0, "");
        add(name, Kind::Current, value(talk, 0x8C), 0.0..=300.0, "");
        add(name, Kind::Power, value(talk, 0x96), 0.0..=3000.0, "");
    }
    // A ventoinha para com pouca carga: zero é resposta.
    add("Ventoinha da fonte", Kind::Fan, value(talk, 0x90), 0.0..=10_000.0, "para sozinha com pouca carga");
    let mut time = |command: u8| ask(talk, [3, command, 0]).filter(|seconds| *seconds > 0);
    let (now, total) = (time(0xD2), time(0xD1));
    out.extend(now.map(|seconds| number("Tempo ligado", Kind::Span, (seconds / 60) as f32, "")));
    out.extend(total.map(|seconds| words("Tempo ligado ao todo", Kind::Health, hours(seconds as u64 / 3600), "")));
    Some(out)
}

fn ryujin(talk: &mut impl Talk, memory: &mut Memory) -> Option<Vec<Reading>> {
    let mut ask = |code: u8| talk.ask(&[0xEC, code], PATIENCE, |data| (data.starts_with(&[0xEC, code & 0x7F]) && data.len() >= 11).then(|| data.to_vec()));
    let main = ask(0x99)?;
    let duty = ask(0x9A);
    let mut out = vec![number(LIQUID, Kind::Temperature, main[3] as f32 + main[4].min(9) as f32 / 10.0, "")];
    for (index, (name, at, of)) in [(PUMP, 5, 4), ("Ventoinha", 7, 5)].into_iter().enumerate() {
        if memory.fan(&mut out, index, name.to_string(), u16_at(&main, at)) {
            out.extend(duty.as_ref().and_then(|duty| force(name, duty[of])));
        }
    }
    if let Some(fans) = ask(0xA0) {
        for (index, at) in [5, 7, 9, 3].into_iter().enumerate() {
            memory.fan(&mut out, 2 + index, format!("Ventoinha {}", index + 1), u16_at(&fans, at));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Um aparelho de mentira: o que ele manda sozinho e o que responde a cada pergunta.
    #[derive(Default)]
    struct Fake {
        queue: VecDeque<Vec<u8>>,
        answers: Vec<(Vec<u8>, Vec<u8>)>,
        sent: Vec<Vec<u8>>,
        rail: u8,
    }

    impl Talk for Fake {
        fn next(&mut self, _: u32) -> Option<Vec<u8>> {
            self.queue.pop_front()
        }
        fn send(&mut self, message: &[u8]) -> bool {
            self.sent.push(message.to_vec());
            if let [2, 0, rail] = message {
                self.rail = *rail;
            }
            let rail = self.rail;
            let own = self.answers.iter().filter(|(asked, _)| asked.starts_with(message)).map(|(_, answer)| answer.clone()).collect::<Vec<_>>();
            self.queue.extend(own.get(rail as usize).or(own.first()).cloned());
            true
        }
        fn feature(&mut self, _: u8, _: usize) -> Option<Vec<u8>> {
            self.queue.pop_front()
        }
    }

    fn shown(readings: &[Reading]) -> Vec<String> {
        readings.iter().map(|r| format!("{} {}", r.name, if let Value::Number(value) = r.value { r.kind.text(value) } else if let Value::Text(text) = &r.value { text.clone() } else { String::new() })).collect()
    }

    fn put(data: &mut [u8], at: usize, value: u16) {
        data[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }

    #[test]
    fn cada_modelo_uma_vez() {
        for (i, model) in MODELS.iter().enumerate() {
            for product in model.products {
                assert!(!MODELS[..i].iter().any(|other| other.vendor == model.vendor && other.products.contains(product)), "{}", model.name);
            }
            if let Way::Aqua(map) = &model.way {
                assert!(map.end() < 1024);
            }
        }
        assert_eq!(find((0x1E71, 0x170E)).unwrap().name, "NZXT Kraken X");
        assert!(find((0x046D, 0xC52B)).is_none());
    }

    #[test]
    fn bomba_d5() {
        let mut data = vec![0u8; 0x100];
        data[0] = 1;
        for index in 0..8 {
            put(&mut data, 0x3F + index * 2, NOTHING);
        }
        for (at, value) in [(0x57, 3125), (0x6C + 8, 2400), (0x6C + 2, 1210), (0x6C + 4, 350), (0x6C + 6, 423), (0x39, 501), (0x37, 1208)] {
            put(&mut data, at, value);
        }
        let mut memory = Memory::default();
        let mut talk = Fake { queue: [vec![1, 0], data.clone()].into(), ..Default::default() };
        let out = find((AQUA, 0xF00E)).unwrap().read(&mut talk, &mut memory, false).unwrap();
        // A saída de ventoinha sem nada ligado não aparece.
        assert_eq!(shown(&out), ["Líquido 31,2 °C", "Bomba 2.400 RPM", "Bomba 12,100 V", "Bomba 0,35 A", "Bomba 4,2 W", "+5 V 5,010 V", "+12 V 12,080 V"]);
        assert!(talk.sent.is_empty(), "só escuta");
        // Curto demais: não é dele.
        assert!(find((AQUA, 0xF00E)).unwrap().read(&mut Fake { queue: [data[..0x50].to_vec()].into(), ..Default::default() }, &mut Memory::default(), true).is_none());
    }

    #[test]
    fn agua_que_para() {
        let mut memory = Memory::default();
        let model = find((AQUA, 0xF012)).unwrap();
        let read = |flow: u16, memory: &mut Memory| {
            let mut data = vec![0u8; 0x80];
            data[0] = 1;
            for (at, value) in [(85, 3000), (87, 2500), (81, flow), (89, 97), (91, 120), (95, 5200), (97, 500), (99, 499)] {
                put(&mut data, at, value);
            }
            shown(&model.read(&mut Fake { queue: [data].into(), ..Default::default() }, memory, false).unwrap())
        };
        assert!(!read(0, &mut memory).iter().any(|text| text.starts_with(FLOW)));
        assert_eq!(read(1423, &mut memory), ["Líquido 30 °C", "Sensor externo 25 °C", "Vazão 142,3 L/h", "+5 V 5,000 V", "+5 V do USB 4,990 V", "Calor retirado pela água 120,0 W", "Qualidade da água 97 %", "Condutividade da água 5,2 µS/cm"]);
        // Parou: agora o zero é notícia.
        assert!(read(0, &mut memory).contains(&"Vazão 0,0 L/h".to_string()));
    }

    #[test]
    fn os_kraken() {
        let old = vec![4, 32, 5, 2, 0x58, 0x0A, 0xF0, 0];
        let mut talk = Fake { queue: [old].into(), ..Default::default() };
        assert_eq!(shown(&find((NZXT, 0x170E)).unwrap().read(&mut talk, &mut Memory::default(), false).unwrap()), ["Líquido 32,5 °C", "Bomba 2.800 RPM", "Ventoinha 600 RPM"]);
        let mut data = vec![0u8; 64];
        (data[0], data[15], data[16], data[17], data[18], data[19], data[23], data[24], data[25]) = (0x75, 29, 4, 0xF0, 0x0A, 80, 0xE8, 3, 45);
        let model = find((NZXT, 0x3008)).unwrap();
        assert!(model.asks());
        let mut talk = Fake { answers: vec![(vec![0x74, 1], data.clone())], ..Default::default() };
        assert_eq!(shown(&model.read(&mut talk, &mut Memory::default(), true).unwrap()), ["Líquido 29,4 °C", "Bomba 2.800 RPM", "Força da bomba 80 %", "Ventoinha 1.000 RPM", "Força da ventoinha 45 %"]);
        // O termômetro com defeito some; o resto fica.
        (data[15], data[16]) = (0xFF, 0xFF);
        assert_eq!(kraken(&data, false, &mut Memory::default()).unwrap().len(), 2);
    }

    #[test]
    fn controladora_da_nzxt() {
        let (mut speeds, mut volts) = (vec![0u8; 64], vec![0u8; 64]);
        (speeds[0], speeds[1], speeds[17], speeds[26], speeds[27], speeds[41]) = (0x67, 2, 2, 0xB0, 4, 50);
        (volts[0], volts[1], volts[17], volts[26], volts[27], volts[42]) = (0x67, 4, 2, 0xE0, 0x2E, 120);
        let model = find((NZXT, 0x2006)).unwrap();
        let mut talk = Fake { queue: [speeds, volts].into(), ..Default::default() };
        assert_eq!(shown(&model.read(&mut talk, &mut Memory::default(), true).unwrap()), ["Ventoinha 2 1.200 RPM", "Força da ventoinha 2 50 %", "Ventoinha 2 12,000 V", "Ventoinha 2 0,12 A"]);
        // Calada há tempo: pede uma vez, e só com a opção ligada.
        let old = Instant::now().checked_sub(Duration::from_secs(5));
        let mut memory = Memory { since: old, ..Default::default() };
        let mut talk = Fake::default();
        assert!(model.read(&mut talk, &mut memory, false).is_none() && talk.sent.is_empty());
        for _ in 0..2 {
            model.read(&mut talk, &mut memory, true);
        }
        assert_eq!(talk.sent, [vec![0x60, 3], vec![0x60, 2, 1, 0xE8, 3, 1, 0xE8, 3]]);
    }

    #[test]
    fn numeros_das_fontes() {
        // 12 V com expoente -9 e 1 com expoente 3.
        assert_eq!((linear(0xF800 | 24), linear(0b00011_00000000001), linear(0xF000 | 0x7FF)), (12.0, 8.0, -0.25));
        let reply = |code: u8, raw: u32| (vec![3, code, 0], [vec![3, code], raw.to_le_bytes().to_vec(), vec![0; 8]].concat());
        let mut talk = Fake {
            answers: vec![
                (vec![0xFE, 3, 0], vec![0xFE, 3, 0]),
                (vec![2, 0, 0], vec![2, 0, 0, 0, 0, 0]),
                (vec![2, 0, 1], vec![2, 0, 1, 0, 0, 0]),
                (vec![2, 0, 2], vec![2, 0, 2, 0, 0, 0]),
                reply(0xEE, 250),
                reply(0x8D, 41),
                reply(0x8E, 38),
                reply(0x90, 0),
                reply(0x88, 230),
                reply(0x8B, 0xF800 | 24),
                reply(0x8B, 5),
                reply(0x8B, 3),
                reply(0xD1, 7200),
                reply(0xD2, 600),
                // Um código que ela não conhece volta trocado por zero.
                (vec![3, 0x89, 0], vec![3, 0, 9, 9, 9, 9]),
            ],
            ..Default::default()
        };
        let out = shown(&find((CORSAIR, 0x1C05)).unwrap().read(&mut talk, &mut Memory::default(), true).unwrap());
        assert_eq!(
            out,
            ["Consumo do computador 250,0 W", "VRM da fonte 41 °C", "Interior da fonte 38 °C", "Tensão da tomada 230,000 V", "+12 V 12,000 V", "+5 V 5,000 V", "+3,3 V 3,000 V", "Ventoinha da fonte Parada", "Tempo ligado 10 min", "Tempo ligado ao todo 2 h"]
        );
    }

    #[test]
    fn commander_pro() {
        let reply = |ask: &[u8], data: &[u8]| (ask.to_vec(), [data, &vec![0; 16 - data.len()]].concat());
        let mut talk = Fake {
            answers: vec![
                reply(&[0x10, 0], &[0, 1, 0, 0, 0]),
                reply(&[0x11, 0], &[0, 0x0B, 0xB8]),
                reply(&[0x20, 0], &[0, 0, 2, 0, 0, 0, 0]),
                reply(&[0x21, 1], &[0, 0x03, 0xE8]),
                reply(&[0x22, 1], &[0x12]),
                reply(&[0x12, 0], &[0, 0x2F, 0x44]),
            ],
            ..Default::default()
        };
        assert_eq!(shown(&find((CORSAIR, 0x0C10)).unwrap().read(&mut talk, &mut Memory::default(), true).unwrap()), ["Sensor 1 30 °C", "Ventoinha 2 1.000 RPM", "+12 V 12,100 V"]);
    }

    #[test]
    fn os_que_guardam() {
        let mut data = vec![0u8; 0x50];
        for (at, value) in [(0x0Du16, 3510u16), (0x0F, NOTHING), (0x11, 2990), (0x13, 15_000), (0x1B, 0)] {
            data[at as usize..at as usize + 2].copy_from_slice(&value.to_le_bytes());
        }
        let model = find((AQUA, 0xF0B6)).unwrap();
        assert_eq!(shown(&model.read(&mut Fake { queue: [data].into(), ..Default::default() }, &mut Memory::default(), false).unwrap()), ["Eletrônica da bomba 35,1 °C", "Líquido 29,9 °C", "Bomba 3.000 RPM"]);
        assert!(model.read(&mut Fake { queue: [vec![4; 1].into_iter().chain([0; 80]).collect()].into(), ..Default::default() }, &mut Memory::default(), false).is_none());
    }

    #[test]
    fn ryujin_e_waterforce() {
        let mut talk = Fake { answers: vec![(vec![0xEC, 0x99], vec![0xEC, 0x19, 0, 28, 6, 0xC4, 9, 0xE8, 3, 0, 0]), (vec![0xEC, 0x9A], vec![0xEC, 0x1A, 0, 0, 60, 40, 0, 0, 0, 0, 0])], ..Default::default() };
        assert_eq!(shown(&find((0x0B05, 0x1988)).unwrap().read(&mut talk, &mut Memory::default(), true).unwrap()), ["Líquido 28,6 °C", "Bomba 2.500 RPM", "Força da bomba 60 %", "Ventoinha 1.000 RPM", "Força da ventoinha 40 %"]);
        let mut talk = Fake { answers: vec![(vec![0x99, 0xDA], vec![0x99, 0xDA, 0xE8, 3, 0, 0xC4, 9, 0, 45, 70, 0, 0, 0, 33])], ..Default::default() };
        assert_eq!(shown(&find((0x1044, 0x7A4D)).unwrap().read(&mut talk, &mut Memory::default(), true).unwrap()), ["Líquido 33 °C", "Bomba 2.500 RPM", "Força da bomba 70 %", "Ventoinha 1.000 RPM", "Força da ventoinha 45 %"]);
    }
}
