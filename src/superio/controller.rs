//! Os chips da Nuvoton com um controlador próprio (NCT6683, 6686 e 6687): quem
//! mede é o programa dele, e aqui só se lê o resultado, escolhendo a página.

use super::{Measures, Ports};

/// A janela: a página, o registrador e o dado, a partir do endereço dela.
const PAGE: u16 = 4;

fn byte(ports: &mut impl Ports, base: u16, register: u16) -> Option<u8> {
    let [page, register] = register.to_be_bytes();
    // O 0xFF solta a página que ficou escolhida.
    ports.write(base + PAGE, 0xFF)?;
    ports.write(base + PAGE, page)?;
    ports.write(base + PAGE + 1, register)?;
    ports.read(base + PAGE + 2)
}

fn word(ports: &mut impl Ports, base: u16, register: u16) -> Option<u16> {
    Some(u16::from_be_bytes([byte(ports, base, register)?, byte(ports, base, register + 1)?]))
}

/// O nome de cada fonte de temperatura que o controlador conhece.
fn place(source: u8) -> Option<String> {
    Some(match source {
        0x01 => "Placa-mãe".to_string(),
        0x02..=0x04 => format!("Diodo {}", source - 1),
        0x05..=0x07 => format!("Diodo {}", source - 4),
        0x08..=0x0A => format!("Termistor {}", source + 7),
        0x0B..=0x18 => format!("Termistor {}", source - 0x0A),
        0x20 => "Processador (medida dele mesmo)".to_string(),
        0x21..=0x23 => format!("Processador {} (medida dele mesmo)", source - 0x1F),
        0x24..=0x27 => format!("Processador {}, segundo chip (medida dele mesmo)", source - 0x23),
        0x28..=0x2B => format!("Memória, encaixe {}", source - 0x27),
        0x30 => "Processador (informado ao chip)".to_string(),
        0x31 | 0x32 => "Chipset (informado ao chip)".to_string(),
        0x33 => "Controlador de memória (informado ao chip)".to_string(),
        0x34..=0x37 => format!("Memória, encaixe {}", source - 0x33),
        0x3E..=0x41 => format!("Memória, encaixe {}", source - 0x3D),
        0x42 => "Processador (medida dele mesmo)".to_string(),
        0x43..=0x49 => format!("Processador {} (medida dele mesmo)", source - 0x41),
        0x38..=0x3D => format!("Entrada digital {}", source - 0x37),
        // As virtuais (0x50 em diante) são contas da placa, não sensores.
        _ => return None,
    })
}

fn line(source: u8) -> Option<(String, bool)> {
    const KNOWN: [&str; 6] = ["VCC", "VSB", "AVSB", "VTT", "Bateria da placa (VBAT)", "VREF"];
    match source {
        0x60..=0x65 => Some((KNOWN[source as usize - 0x60].to_string(), true)),
        0x66..=0x76 => Some((format!("Entrada {}", source - 0x66), false)),
        _ => None,
    }
}

/// `None` = o controlador parou de responder.
pub fn measure(ports: &mut impl Ports, base: u16) -> Option<Measures> {
    let mut sources = [0u8; 32];
    for (i, source) in sources.iter_mut().enumerate() {
        *source = byte(ports, base, 0x1A0 + i as u16)?;
    }
    if sources.iter().all(|source| *source == 0xFF) {
        return None;
    }
    let mut out = Measures::default();
    for (i, source) in sources.iter().enumerate() {
        let (source, at) = (source & 0x7F, 0x100 + 2 * i as u16);
        if let Some((name, known)) = line(source) {
            out.volts.push((name, byte(ports, base, at)? as f32 * 0.016, known));
        } else if let Some(name) = place(source) {
            // Graus inteiros no byte de cima e o meio grau no bit seguinte.
            let celsius = (word(ports, base, at)? as i16 >> 7) as f32 * 0.5;
            // A mesma temperatura chega por mais de um caminho: fica a primeira.
            if celsius > 0.0 && celsius < 125.0 && !out.temperatures.iter().any(|(other, _)| *other == name) {
                out.temperatures.push((name, celsius));
            }
        }
    }
    for i in 0..16 {
        if byte(ports, base, 0x1C0 + i)? & 0x80 != 0 {
            let rpm = word(ports, base, 0x140 + 2 * i)?;
            out.fans.push((i as usize + 1, if rpm == u16::MAX { 0.0 } else { rpm as f32 }));
        }
    }
    for i in 0..8 {
        if byte(ports, base, 0x1D0 + i)? & 0x80 != 0 {
            out.duty.push((i as usize + 1, byte(ports, base, 0x160 + i)? as f32 / 2.55));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake {
        page: Option<u8>,
        register: u8,
        memory: HashMap<u16, u8>,
    }

    impl Ports for Fake {
        fn read(&mut self, port: u16) -> Option<u8> {
            assert_eq!(port, 0xA26);
            Some(self.memory.get(&u16::from_be_bytes([self.page?, self.register])).copied().unwrap_or(0))
        }

        fn write(&mut self, port: u16, value: u8) -> Option<()> {
            // Nenhum dado é gravado: só a página e o registrador.
            match port {
                0xA24 => self.page = (value != 0xFF).then_some(value),
                0xA25 => self.register = value,
                _ => panic!("gravou em {port:X}"),
            }
            Some(())
        }

        fn find_windows(&mut self) -> Option<()> {
            Some(())
        }
    }

    #[test]
    fn controlador_por_paginas() {
        let mut ports = Fake::default();
        ports.memory.extend([(0x1A0, 0x01), (0x100, 36), (0x101, 0x80), (0x1A1, 0x60), (0x102, 210), (0x1A2, 0x34), (0x104, 41)]);
        ports.memory.extend([(0x1A3, 0x42), (0x106, 0x80), (0x1A4, 0x50), (0x108, 30), (0x1A5, 0x67), (0x10A, 75)]);
        ports.memory.extend([(0x1C0, 0x80), (0x140, 0x04), (0x141, 0xB0), (0x1C2, 0x80), (0x1D0, 0x80), (0x160, 102)]);
        let read = measure(&mut ports, 0xA20).unwrap();
        assert_eq!(read.temperatures, [("Placa-mãe".to_string(), 36.5), ("Memória, encaixe 1".to_string(), 41.0)]);
        assert_eq!(read.volts.iter().map(|(name, volts, known)| (name.as_str(), (volts * 100.0).round(), *known)).collect::<Vec<_>>(), [("VCC", 336.0, true), ("Entrada 1", 120.0, false)]);
        assert_eq!(read.fans, [(1, 1200.0), (3, 0.0)]);
        assert_eq!(read.duty, [(1, 40.0)]);
        ports.memory = (0x100..0x200).map(|register| (register, 0xFF)).collect();
        assert_eq!(measure(&mut ports, 0xA20), None);
    }
}
