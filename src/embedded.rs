//! O controlador dos notebooks que só se lê de dentro do kernel, pelo driver
//! PawnIO: ThinkPad e Framework. Só o formato das perguntas; quem as leva ao
//! driver é o `kernel`.

use crate::firmware::{CPU, GPU, Measures, Place, Seen, source};
use crate::sensors::Kind;
use crate::superio::Ports;

pub const THINKPAD: &str = "LpcThinkpadEC";
pub const FRAMEWORK: &str = "LpcCrOSEC";

/// O módulo do driver que serve a esta máquina.
pub fn module() -> Option<&'static str> {
    let machine = crate::firmware::machine();
    choose(&machine.maker, &machine.family, &machine.version)
}

fn choose(maker: &str, family: &str, version: &str) -> Option<&'static str> {
    if maker.eq_ignore_ascii_case("LENOVO") && (family.starts_with("ThinkPad") || version.starts_with("ThinkPad")) {
        Some(THINKPAD)
    } else if maker.eq_ignore_ascii_case("Framework") {
        Some(FRAMEWORK)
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

/// O protocolo do controlador na norma ACPI: o comando, o endereço, a resposta.
fn byte(ports: &mut impl Ports, address: u8) -> Option<u8> {
    fn wait(ports: &mut impl Ports, mask: u8, wanted: u8) -> Option<()> {
        for turn in 0..200 {
            if ports.read(COMMAND)? & mask == wanted {
                return Some(());
            }
            if turn > 20 {
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
        }
        None
    }
    // Uma resposta que sobrou de outra pergunta sai primeiro.
    if ports.read(COMMAND)? & FULL != 0 {
        ports.read(DATA)?;
    }
    wait(ports, FULL | BUSY, 0)?;
    ports.write(COMMAND, READ)?;
    wait(ports, BUSY, 0)?;
    ports.write(DATA, address)?;
    wait(ports, FULL | BUSY, FULL)?;
    ports.read(DATA)
}

/// A rotação da ventoinha principal e as temperaturas da placa. A segunda
/// ventoinha, nos modelos que têm, pede uma escrita para ser escolhida, e aqui
/// não se escreve.
pub fn thinkpad(ports: &mut impl Ports, seen: &mut Seen) -> Option<Measures> {
    // O byte de baixo primeiro: é o que prende o de cima.
    let rpm = u16::from_le_bytes([byte(ports, 0x84)?, byte(ports, 0x85)?]);
    let mut out = Measures::default();
    if let Some(rpm) = seen.rpm(0, rpm as f32) {
        out.fan(Place::Cpu, 1, rpm, &source("Lenovo"));
    }
    // Do terceiro formato em diante são oito temperaturas, e a da GPU é a segunda;
    // antes, dezesseis em dois grupos, e ela é a quarta. Das outras o firmware
    // não diz onde ficam. Sem o sensor, o valor é negativo ou zero.
    let recent = byte(ports, 0xEF)? >= 3;
    let gpu = if recent { 1 } else { 3 };
    for (i, address) in (0x78..=0x7F).chain(if recent { 1..=0 } else { 0xC0..=0xC7 }).enumerate() {
        let name = match i {
            0 => CPU,
            i if i == gpu => GPU,
            i => &format!("Sensor {}", i + 1),
        };
        if let Some(celsius) = byte(ports, address) {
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
    }
}
