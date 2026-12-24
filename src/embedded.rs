//! O controlador dos notebooks que só se lê de dentro do kernel, pelo driver
//! PawnIO: ThinkPad e Framework. Só o formato das perguntas; quem as leva ao
//! driver é o `kernel`.

use crate::firmware::{CPU, Measures, Place, Seen, source};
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

/// A rotação da ventoinha principal e a temperatura do processador. A segunda
/// ventoinha, nos modelos que têm, pede uma escrita para ser escolhida, e aqui
/// não se escreve.
pub fn thinkpad(ports: &mut impl Ports, seen: &mut Seen) -> Option<Measures> {
    // O byte de baixo primeiro: é o que prende o de cima.
    let rpm = u16::from_le_bytes([byte(ports, 0x84)?, byte(ports, 0x85)?]);
    let mut out = Measures::default();
    if let Some(rpm) = seen.rpm(0, rpm as f32) {
        out.fan(Place::Cpu, 1, rpm, &source("Lenovo"));
    }
    if let Some(celsius) = byte(ports, 0x78) {
        out.temperature(CPU, celsius as i8 as f32, &source("Lenovo"));
    }
    Some(out)
}

// --- Framework --------------------------------------------------------------------------------

/// Onde ficam, na memória que o controlador mostra, as ventoinhas e as
/// temperaturas; e quantos bytes.
pub const FANS: (u64, u64) = (0x10, 8);
pub const TEMPERATURES: (u64, u64) = (0, 16);

pub fn framework(fans: u64, temperatures: [u64; 2]) -> Measures {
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
        assert_eq!((read.fans[0].1, read.temperatures[0].1), (2900.0, 47.0));
        // Um controlador que não sai do "ocupado" não prende ninguém.
        assert!(thinkpad(&mut Fake { delay: u32::MAX, ..Default::default() }, &mut Seen::default()).is_none());
    }

    #[test]
    fn leitura_do_framework() {
        let read = framework(0xFFFF_FFFE_0000_0BB8, [0xFFFF_FFFF_FFFD_7078, u64::MAX]);
        assert_eq!(read.fans.iter().map(|(name, rpm, _)| (name.as_str(), *rpm)).collect::<Vec<_>>(), [("Ventoinha 1", 3000.0), ("Ventoinha 2", 0.0), ("Ventoinha 3", 0.0)]);
        assert_eq!(read.temperatures.iter().map(|(name, celsius, _)| (name.as_str(), *celsius)).collect::<Vec<_>>(), [("Sensor 1", 47.0), ("Sensor 2", 39.0)]);
    }

    #[test]
    fn que_modulo_serve() {
        assert_eq!(choose("LENOVO", "ThinkPad T14 Gen 3", ""), Some(THINKPAD));
        assert_eq!(choose("LENOVO", "Legion 5", "Legion 5 15ACH6H"), None);
        assert_eq!(choose("Framework", "", ""), Some(FRAMEWORK));
    }
}
