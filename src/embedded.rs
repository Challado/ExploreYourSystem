//! O controlador dos notebooks que só se lê de dentro do kernel, pelo driver
//! PawnIO: ThinkPad, Framework, os Dell de antes de 2020 e os Mac com chip T2; e o de
//! algumas placas de mesa da ASUS (`asus`). Só o formato das perguntas; quem as leva ao
//! driver é o `kernel`.

use crate::firmware::{CPU, GPU, Measures, Place, Seen, source};
use crate::sensors::Kind;
use crate::superio::Ports;

pub const THINKPAD: &str = "LpcThinkpadEC";
pub const FRAMEWORK: &str = "LpcCrOSEC";
pub const DELL: &str = "DellSMM";
pub const MAC: &str = "AppleT2Smc";
pub const ASUS: &str = "LpcACPIEC";

pub mod asus;

/// O módulo do driver que serve a esta máquina.
pub fn module() -> Option<&'static str> {
    let machine = crate::firmware::machine();
    choose(&machine.maker, &machine.family, &machine.version).or_else(|| asus::known(&machine.board_maker, &machine.board).then_some(ASUS))
}

fn choose(maker: &str, family: &str, version: &str) -> Option<&'static str> {
    if maker.eq_ignore_ascii_case("LENOVO") && (family.starts_with("ThinkPad") || version.starts_with("ThinkPad")) {
        Some(THINKPAD)
    } else if maker.eq_ignore_ascii_case("Framework") {
        Some(FRAMEWORK)
    } else if maker.starts_with("Dell") {
        Some(DELL)
    } else if maker.starts_with("Apple") {
        Some(MAC)
    } else {
        None
    }
}

// --- ThinkPad ----------------------------------------------------------------------------

/// A janela que os ThinkPad têm só para isto, separada da que o Windows usa: lê-se
/// sem disputar com ele.
const DATA: u16 = 0x1600;
const COMMAND: u16 = 0x1604;
/// Os sinais do estado: há uma resposta esperando; a pergunta ainda não foi lida.
const FULL: u8 = 1;
const BUSY: u8 = 2;
const READ: u8 = 0x80;
const WRITE: u8 = 0x81;

/// O protocolo do controlador na norma ACPI: o comando, o endereço e o que vem ou vai depois.
/// `place` são as portas dos dados e dos comandos.
fn wait(ports: &mut impl Ports, (_, command): (u16, u16), mask: u8, wanted: u8) -> Option<()> {
    for turn in 0..200 {
        if ports.read(command)? & mask == wanted {
            return Some(());
        }
        if turn > 20 {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }
    None
}

fn ask(ports: &mut impl Ports, place: (u16, u16), command: u8, address: u8) -> Option<()> {
    // Uma resposta que sobrou de outra pergunta sai primeiro.
    if ports.read(place.1)? & FULL != 0 {
        ports.read(place.0)?;
    }
    wait(ports, place, FULL | BUSY, 0)?;
    ports.write(place.1, command)?;
    wait(ports, place, BUSY, 0)?;
    ports.write(place.0, address)
}

fn byte(ports: &mut impl Ports, place: (u16, u16), address: u8) -> Option<u8> {
    ask(ports, place, READ, address)?;
    wait(ports, place, FULL | BUSY, FULL)?;
    ports.read(place.0)
}

fn set_byte(ports: &mut impl Ports, place: (u16, u16), address: u8, value: u8) -> Option<()> {
    ask(ports, place, WRITE, address)?;
    wait(ports, place, BUSY, 0)?;
    ports.write(place.0, value)?;
    wait(ports, place, BUSY, 0)
}

/// A rotação da ventoinha principal e as temperaturas da placa. A segunda
/// ventoinha, nos modelos que têm, pede uma escrita para ser escolhida, e aqui
/// não se escreve.
pub fn thinkpad(ports: &mut impl Ports, seen: &mut Seen) -> Option<Measures> {
    // O byte de baixo primeiro: é o que prende o de cima.
    let rpm = u16::from_le_bytes([byte(ports, (DATA, COMMAND), 0x84)?, byte(ports, (DATA, COMMAND), 0x85)?]);
    let mut out = Measures::default();
    if let Some(rpm) = seen.rpm(0, rpm as f32) {
        out.fan(Place::Cpu, 1, rpm, &source("Lenovo"));
    }
    // Do terceiro formato em diante são oito temperaturas, e a da GPU é a segunda;
    // antes, dezesseis em dois grupos, e ela é a quarta. Das outras o firmware
    // não diz onde ficam. Sem o sensor, o valor é negativo ou zero.
    let recent = byte(ports, (DATA, COMMAND), 0xEF)? >= 3;
    let gpu = if recent { 1 } else { 3 };
    for (i, address) in (0x78..=0x7F).chain(if recent { 1..=0 } else { 0xC0..=0xC7 }).enumerate() {
        let name = match i {
            0 => CPU,
            i if i == gpu => GPU,
            i => &format!("Sensor {}", i + 1),
        };
        if let Some(celsius) = byte(ports, (DATA, COMMAND), address) {
            out.temperature(name, celsius as i8 as f32, &source("Lenovo"));
        }
    }
    Some(out)
}

// --- Framework --------------------------------------------------------------------------------

/// Onde ficam, na memória que o controlador mostra, as ventoinhas e as
/// temperaturas; e quantos bytes.
pub const FANS: (u64, u64) = (0x10, 8);
pub const TEMPERATURES: (u64, u64) = (0, 16);
/// As temperaturas que não couberam ali, a bateria e o sensor de luz.
pub const MORE: (u64, u64) = (0x18, 8);
pub const BATTERY: (u64, u64) = (0x40, 16);
pub const LIGHT: (u64, u64) = (0x80, 8);

/// A bateria: a tensão, a corrente, o que resta e, no byte 12, o estado. A luz
/// são dois sensores de 16 bits, em lux; zero pode ser só um que não existe.
pub fn framework_more(out: &mut Measures, battery: Option<[u64; 2]>, light: Option<u64>, seen: &mut Seen) {
    const PRESENT: u64 = 2;
    if let Some([electric, state]) = battery
        && state >> 32 & PRESENT != 0
    {
        out.battery_current((electric >> 32) as u32 as i32 as f32 / 1000.0, &source("Framework"));
    }
    if let Some(lux) = light.map(|light| light as u16).filter(|lux| *lux != u16::MAX) {
        const LIGHT_BIT: u32 = 1 << 31;
        seen.0 |= if lux > 0 { LIGHT_BIT } else { 0 };
        if seen.0 & LIGHT_BIT != 0 {
            out.other("Luminosidade", Kind::Light, lux as f32, &source("Framework"));
        }
    }
}

pub fn framework(fans: u64, temperatures: [u64; 3]) -> Measures {
    const ABSENT: u16 = 0xFFFF;
    const STALLED: u16 = 0xFFFE;
    let mut out = Measures::default();
    for (i, entry) in fans.to_le_bytes().chunks_exact(2).enumerate() {
        match u16::from_le_bytes([entry[0], entry[1]]) {
            ABSENT => {}
            STALLED => out.fan(Place::Other, i + 1, 0.0, &source("Framework")),
            rpm if rpm < 20_000 => out.fan(Place::Other, i + 1, rpm as f32, &source("Framework")),
            _ => {}
        }
    }
    for (i, raw) in temperatures.iter().flat_map(|cell| cell.to_le_bytes()).enumerate() {
        // Do 0xFC em diante são avisos: ausente, com erro, sem energia. A conta
        // começa em 200 K.
        if raw < 0xFC {
            out.temperature(&format!("Sensor {}", i + 1), raw as f32 + 200.0 - 273.0, &source("Framework"));
        }
    }
    out
}

// --- Dell --------------------------------------------------------------------------------------

/// As perguntas ao BIOS: a rotação de uma ventoinha, uma temperatura e de que ela é.
const DELL_SPEED: u32 = 0x02A3;
const DELL_CELSIUS: u32 = 0x10A3;
const DELL_PLACE: u32 = 0x11A3;
/// Uma resposta não pode segurar o computador mais que isto.
const DELL_PATIENCE: std::time::Duration = std::time::Duration::from_millis(60);

/// Os BIOS em que perguntar da ventoinha trava o computador por meio segundo.
const DELL_SLOW: [&str; 4] = ["Inspiron 7720", "Vostro 3360", "XPS13 9333", "Dell System XPS L502X"];

/// O que se sabe de um Dell de uma leitura para a outra.
#[derive(Default)]
pub struct Dell {
    /// O nome de cada temperatura: não muda, e se pergunta uma vez só.
    places: Option<Vec<(u32, String)>>,
    /// As ventoinhas que já responderam com uma rotação possível.
    fans: Vec<u32>,
    /// A rotação já vem inteira? Os mais velhos a mandam dividida por 30.
    whole: bool,
    /// Demorou demais: não se pergunta mais.
    slow: bool,
}

impl Dell {
    pub fn read(&mut self, ask: impl Fn(u32, u32) -> Option<u32>) -> Measures {
        self.round(ask, DELL_SLOW.contains(&crate::extras::bios_value("SystemProductName").trim()))
    }

    fn round(&mut self, ask: impl Fn(u32, u32) -> Option<u32>, quiet: bool) -> Measures {
        let mut out = Measures::default();
        if self.slow {
            return out;
        }
        let slow = std::cell::Cell::new(false);
        let ask = |function: u32, index: u32| {
            if slow.get() {
                return None;
            }
            let start = std::time::Instant::now();
            let answer = ask(function, index);
            slow.set(start.elapsed() > DELL_PATIENCE);
            answer.map(|raw| raw & 0xFFFF).filter(|raw| *raw != 0xFFFF)
        };
        let places = self.places.get_or_insert_with(|| {
            let mut places = Vec::new();
            for index in 0..10 {
                let Some(kind) = ask(DELL_PLACE, index) else { continue };
                let name = match kind & 0xFF {
                    0 => CPU,
                    1 => GPU,
                    2 => crate::firmware::MEMORY,
                    4 => "Ambiente",
                    _ => "Sensor",
                };
                let count = places.iter().filter(|(_, known): &&(u32, String)| known.starts_with(name)).count();
                places.push((index, if name == "Sensor" || count > 0 { format!("{name} {}", if name == "Sensor" { index as usize + 1 } else { count + 1 }) } else { name.to_string() }));
            }
            places
        });
        for (index, name) in places.iter() {
            // Acima de 127 é um aviso: sem sensor, ou a placa de vídeo dormindo.
            if let Some(celsius) = ask(DELL_CELSIUS, *index).map(|raw| raw & 0xFF).filter(|raw| *raw <= 127) {
                out.temperature(name, celsius as f32, &source("Dell"));
            }
        }
        for index in 0..4 {
            let Some(raw) = (!quiet).then(|| ask(DELL_SPEED, index)).flatten() else { continue };
            // Dividida por 30, nenhuma passa de 340.
            self.whole |= raw > 340;
            let rpm = raw as f32 * if self.whole { 1.0 } else { 30.0 };
            if rpm > 0.0 && rpm < 20_000.0 && !self.fans.contains(&index) {
                self.fans.push(index);
            }
            if rpm < 20_000.0 && self.fans.contains(&index) {
                out.fan(Place::Other, index as usize + 1, rpm, &source("Dell"));
            }
        }
        self.slow = slow.get();
        if self.slow { Measures::default() } else { out }
    }
}

// --- Mac com chip T2 ----------------------------------------------------------------------------

const MAC_READ: u64 = 0x10;
const MAC_TYPE: u64 = 0x13;

/// Os sensores que um Mac informa: cada um tem um nome de quatro letras.
const MAC_SENSORS: [(&[u8; 4], &str, Kind); 24] = [
    (b"TC0P", "Processador (soquete)", Kind::Temperature),
    (b"TC0E", CPU, Kind::Temperature),
    (b"TCXC", "Processador (medida dele mesmo)", Kind::Temperature),
    (b"TCGC", "Gráficos integrados", Kind::Temperature),
    (b"TG0P", GPU, Kind::Temperature),
    (b"TGDD", "GPU (medida dela mesma)", Kind::Temperature),
    (b"TPCD", "Chipset", Kind::Temperature),
    (b"TM0P", crate::firmware::MEMORY, Kind::Temperature),
    (b"TB0T", "Bateria", Kind::Temperature),
    (b"TW0P", "Rede sem fio", Kind::Temperature),
    (b"TA0P", "Ambiente", Kind::Temperature),
    (b"Th1H", "Dissipador 1", Kind::Temperature),
    (b"Th2H", "Dissipador 2", Kind::Temperature),
    (b"Ts0P", "Apoio das mãos", Kind::Temperature),
    (b"PSTR", "Computador inteiro", Kind::Power),
    (b"PCPC", CPU, Kind::Power),
    (b"PCPG", "Gráficos integrados", Kind::Power),
    (b"PG0R", GPU, Kind::Power),
    (b"PDTR", "Entrada da fonte", Kind::Power),
    (b"VD0R", "Entrada da fonte", Kind::Voltage),
    (b"VP0R", "Placa-mãe", Kind::Voltage),
    (b"VC0C", CPU, Kind::Voltage),
    (b"ID0R", "Entrada da fonte", Kind::Current),
    (b"IC0R", CPU, Kind::Current),
];

/// Quais deles este Mac tem, com o formato de cada um.
#[derive(Default)]
pub struct Mac(Option<Vec<([u8; 4], MacForm)>>);

#[derive(Clone, Copy, PartialEq, Debug)]
enum MacForm {
    /// Ponto flutuante de 32 bits.
    Float,
    /// 16 bits com o maior antes: quantos são de fração, e se tem sinal.
    Fixed(u32, bool),
    Byte,
}

/// O tamanho e o tipo que o chip declara.
fn mac_form(about: &[u8]) -> Option<MacForm> {
    let digit = |raw: u8| (raw as char).to_digit(16);
    Some(match (about[0], &about[1..5]) {
        (4, b"flt ") => MacForm::Float,
        (1, b"ui8 ") => MacForm::Byte,
        (2, [b's', b'p', _, fraction]) => MacForm::Fixed(digit(*fraction)?, true),
        (2, [b'f', b'p', _, fraction]) => MacForm::Fixed(digit(*fraction)?, false),
        _ => return None,
    })
}

impl MacForm {
    fn size(self) -> u64 {
        match self {
            MacForm::Float => 4,
            MacForm::Fixed(..) => 2,
            MacForm::Byte => 1,
        }
    }

    fn value(self, raw: &[u8]) -> f32 {
        match self {
            MacForm::Float => f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
            MacForm::Fixed(fraction, signed) => {
                let raw = u16::from_be_bytes([raw[0], raw[1]]);
                (if signed { raw as i16 as f32 } else { raw as f32 }) / (1u32 << fraction) as f32
            }
            MacForm::Byte => raw[0] as f32,
        }
    }
}

impl Mac {
    /// `ask`: o comando, o nome e quantos bytes.
    pub fn read(&mut self, ask: impl Fn(u64, [u8; 4], u64) -> Option<[u8; 32]>) -> Measures {
        let form = |key: [u8; 4]| ask(MAC_TYPE, key, 6).and_then(|about| mac_form(&about));
        let known = self.0.get_or_insert_with(|| {
            let fans = (0..4u8).flat_map(|i| [*b"F0Ac", *b"F0Mx"].map(|mut key| {
                key[1] += i;
                key
            }));
            MAC_SENSORS.iter().map(|(key, ..)| **key).chain(fans).filter_map(|key| Some((key, form(key)?))).collect()
        });
        let value = |key: [u8; 4]| {
            let (_, form) = known.iter().find(|(known, _)| *known == key)?;
            Some(form.value(&ask(MAC_READ, key, form.size())?)).filter(|value| value.is_finite())
        };
        let mut out = Measures::default();
        for i in 0..4 {
            let Some(rpm) = value([b'F', b'0' + i, b'A', b'c']).filter(|rpm| (0.0..20_000.0).contains(rpm)) else { continue };
            out.fan(Place::Other, i as usize + 1, rpm.round(), &source("Apple"));
            if let Some(top) = value([b'F', b'0' + i, b'M', b'x']) {
                out.top_speed(top);
            }
        }
        for (key, name, kind) in MAC_SENSORS {
            let Some(read) = value(*key) else { continue };
            match kind {
                Kind::Temperature => out.temperature(name, read, &source("Apple")),
                _ if read > 0.0 && read < 1000.0 => out.other(name, kind, read, &source("Apple")),
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um controlador de mentira, que segue o protocolo e demora um pouco.
    #[derive(Default)]
    struct Fake {
        asked: bool,
        delay: u32,
        answer: Option<u8>,
        wrong: bool,
        older: bool,
    }

    impl Ports for Fake {
        fn read(&mut self, port: u16) -> Option<u8> {
            if port == DATA {
                return self.answer.take();
            }
            if self.delay > 0 {
                self.delay -= 1;
                return Some(BUSY);
            }
            Some(self.answer.is_some() as u8)
        }

        fn write(&mut self, port: u16, value: u8) -> Option<()> {
            self.wrong |= self.delay > 0 || self.answer.is_some();
            self.delay = 3;
            match (port, self.asked) {
                (COMMAND, false) if value == READ => self.asked = true,
                (DATA, true) => {
                    self.asked = false;
                    self.answer = Some(match value {
                        0x84 => 0x54,
                        0x85 => 0x0B,
                        0x78 => 47,
                        0x79 => 52,
                        0x7A => 0x80,
                        0x7C => 33,
                        0xC0 => 41,
                        0xEF => if self.older { 2 } else { 3 },
                        0x7B..=0x7F | 0xC1..=0xC7 => 0,
                        _ => 0xFF,
                    });
                }
                _ => self.wrong = true,
            }
            Some(())
        }

        fn find_windows(&mut self) -> Option<()> {
            None
        }
    }

    #[test]
    fn leitura_do_thinkpad() {
        let mut fake = Fake { answer: Some(9), ..Default::default() };
        let read = thinkpad(&mut fake, &mut Seen::default()).unwrap();
        assert!(!fake.wrong, "o protocolo foi seguido");
        assert_eq!(read.fans[0].1, 2900.0);
        let names = |read: Measures| read.temperatures.into_iter().map(|(name, celsius, _)| (name, celsius)).collect::<Vec<_>>();
        assert_eq!(names(read), [(CPU.to_string(), 47.0), (GPU.to_string(), 52.0), ("Sensor 5".to_string(), 33.0)]);
        // Nos mais antigos a ordem é outra, e há um segundo grupo.
        let read = thinkpad(&mut Fake { older: true, ..Default::default() }, &mut Seen::default()).unwrap();
        assert_eq!(names(read), [(CPU, 47.0), ("Sensor 2", 52.0), ("Sensor 5", 33.0), ("Sensor 9", 41.0)].map(|(name, celsius)| (name.to_string(), celsius)));
        // Um controlador que não sai do "ocupado" não prende ninguém.
        assert!(thinkpad(&mut Fake { delay: u32::MAX, ..Default::default() }, &mut Seen::default()).is_none());
    }

    #[test]
    fn leitura_do_dell() {
        let answers = |function: u32, index: u32| match (function, index) {
            (DELL_PLACE, 0) => Some(0),
            (DELL_PLACE, 1) => Some(1),
            (DELL_PLACE, 2) => Some(5),
            (DELL_CELSIUS, 0) => Some(54),
            // Dormindo: um aviso, e não uma temperatura.
            (DELL_CELSIUS, 1) => Some(0x99),
            (DELL_CELSIUS, 2) => Some(38),
            (DELL_SPEED, 0) => Some(97),
            (DELL_SPEED, 1) => Some(0),
            (DELL_SPEED, _) => Some(0xFFFF),
            _ => None,
        };
        let mut dell = Dell::default();
        let read = dell.round(answers, false);
        let names = |read: &Measures| read.temperatures.iter().map(|(name, celsius, _)| (name.clone(), *celsius)).collect::<Vec<_>>();
        assert_eq!(names(&read), [(CPU.to_string(), 54.0), ("Sensor 3".to_string(), 38.0)]);
        assert_eq!(read.fans.iter().map(|(name, rpm, _)| (name.as_str(), *rpm)).collect::<Vec<_>>(), [("Ventoinha 1", 2910.0)]);
        // Os mais novos mandam a rotação inteira; e nos do defeito não se pergunta.
        let whole = |function: u32, index: u32| if (function, index) == (DELL_SPEED, 0) { Some(2543) } else { answers(function, index) };
        assert_eq!(Dell::default().round(whole, false).fans[0].1, 2543.0);
        assert!(Dell::default().round(whole, true).fans.is_empty());
        // Um BIOS lento: não se insiste.
        let mut dell = Dell::default();
        let asked = std::cell::Cell::new(0);
        let slow = |_: u32, _: u32| {
            asked.set(asked.get() + 1);
            std::thread::sleep(DELL_PATIENCE + std::time::Duration::from_millis(20));
            Some(40)
        };
        assert_eq!(dell.round(slow, false), Measures::default());
        assert_eq!(dell.round(slow, false), Measures::default());
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn leitura_do_mac() {
        let ask = |command: u64, key: [u8; 4], length: u64| {
            let answer: &[u8] = match (command, &key) {
                (MAC_TYPE, b"TC0P") => b"\x02sp78\0",
                (MAC_TYPE, b"PSTR" | b"F0Ac" | b"F0Mx") => b"\x04flt \0",
                // Um formato desconhecido fica de fora.
                (MAC_TYPE, b"TG0P") => b"\x02ch8*\0",
                (MAC_READ, b"TC0P") => &[52, 0x80],
                (MAC_READ, b"PSTR") => &31.5f32.to_le_bytes(),
                (MAC_READ, b"F0Ac") => &1836.0f32.to_le_bytes(),
                (MAC_READ, b"F0Mx") => &5616.0f32.to_le_bytes(),
                _ => return None,
            };
            assert_eq!(answer.len() as u64, length);
            let mut out = [0u8; 32];
            out[..answer.len()].copy_from_slice(answer);
            Some(out)
        };
        let read = Mac::default().read(ask);
        assert_eq!(read.temperatures.iter().map(|(name, celsius, _)| (name.as_str(), *celsius)).collect::<Vec<_>>(), [("Processador (soquete)", 52.5)]);
        assert_eq!((read.fans[0].1, read.limit("Ventoinha 1")), (1836.0, Some(5616.0)));
        assert_eq!((read.others.len(), read.others[0].kind), (1, Kind::Power));
        assert_eq!(MacForm::Fixed(14, false).value(&[0x40, 0]), 1.0);
    }

    #[test]
    fn leitura_do_framework() {
        let read = framework(0xFFFF_FFFE_0000_0BB8, [0xFFFF_FFFF_FFFD_7078, u64::MAX, 0xFFFF_FFFF_FFFF_FF6E]);
        assert_eq!(read.fans.iter().map(|(name, rpm, _)| (name.as_str(), *rpm)).collect::<Vec<_>>(), [("Ventoinha 1", 3000.0), ("Ventoinha 2", 0.0), ("Ventoinha 3", 0.0)]);
        assert_eq!(read.temperatures.iter().map(|(name, celsius, _)| (name.as_str(), *celsius)).collect::<Vec<_>>(), [("Sensor 1", 47.0), ("Sensor 2", 39.0), ("Sensor 17", 37.0)]);
        let (mut out, mut seen) = (Measures::default(), Seen::default());
        // 15,8 V, 1,25 A saindo, com bateria; e no escuro, sem saber se há sensor.
        let battery = [((-1250i32 as u32 as u64) << 32) | 15_800, 0x06 << 32 | 3000];
        framework_more(&mut out, Some(battery), Some(0), &mut seen);
        assert_eq!((out.battery.len(), out.others.len()), (1, 0));
        assert_eq!(out.battery[0].value, crate::sensors::Value::Number(1.25));
        framework_more(&mut out, Some([0, 0]), Some(320), &mut seen);
        assert_eq!((out.battery.len(), out.others[0].kind), (1, Kind::Light));
    }

    #[test]
    fn que_modulo_serve() {
        assert_eq!(choose("LENOVO", "ThinkPad T14 Gen 3", ""), Some(THINKPAD));
        assert_eq!(choose("LENOVO", "Legion 5", "Legion 5 15ACH6H"), None);
        assert_eq!(choose("Framework", "", ""), Some(FRAMEWORK));
        assert_eq!((choose("Dell Inc.", "Latitude", ""), choose("Apple Inc.", "", "")), (Some(DELL), Some(MAC)));
    }
}
