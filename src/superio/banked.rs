//! Os chips de sensores da Nuvoton e da Winbond, que guardam os registradores em
//! bancos. O que muda de um modelo para outro está nas tabelas (`Layout`).

use super::{Measures, Ports, get, set, silent, temperature, voltage};

/// Onde cada modelo guarda o que mede: o banco no byte de cima, o registrador no de baixo.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Layout {
    /// (registrador, milivolts por passo, a linha que ele mede; vazia = uma entrada qualquer).
    volts: &'static [(u16, f32, &'static str)],
    fans: Fans,
    /// Quanto se manda a cada ventoinha, de 0 a 255; 0 = este conector não tem.
    duty: &'static [u16],
    /// (registrador, onde fica o sensor).
    temperatures: &'static [(u16, &'static str)],
    /// As que o processador manda ao chip, em oitavos de grau.
    digital: &'static [u16],
    /// O registrador e o bit que se acende quando abrem o gabinete.
    open: Option<(u16, u8)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fans {
    /// Já em rotações por minuto.
    Rpm(&'static [u16]),
    /// O tempo de uma volta, em 13 bits.
    Short(&'static [u16]),
    /// O tempo de uma volta em 16 bits, com divisor.
    Long(&'static [u16]),
    /// O tempo de uma volta num byte, com divisor.
    Byte(&'static [u16]),
}

const VCORE: &str = "Núcleo do processador (Vcore)";
const VBAT: &str = "Bateria da placa (VBAT)";
const BOARD: &str = "Placa-mãe";
const SOCKET: &str = "Processador (soquete)";
const PCH: &str = "Chipset (informado ao chip)";
const PCH_CPU: &str = "Processador (informado ao chip)";
const PCH_MEMORY: &str = "Controlador de memória (informado ao chip)";

pub static NCT6779: Layout = Layout {
    volts: &[
        (0x480, 8.0, VCORE), (0x481, 8.0, ""), (0x482, 16.0, "AVCC"), (0x483, 16.0, "3VCC"), (0x484, 8.0, ""), (0x485, 8.0, ""), (0x486, 8.0, ""), (0x487, 16.0, "3VSB"),
        (0x488, 16.0, VBAT), (0x489, 8.0, "VTT"), (0x48A, 8.0, ""), (0x48B, 8.0, ""), (0x48C, 8.0, ""), (0x48D, 8.0, ""), (0x48E, 8.0, ""),
    ],
    fans: Fans::Rpm(&[0x4C0, 0x4C2, 0x4C4, 0x4C6, 0x4C8, 0x4CA, 0x4CE]),
    duty: &[0x001, 0x003, 0x011, 0x013, 0x015, 0xA09, 0xB09],
    temperatures: &[
        (0x490, BOARD), (0x491, SOCKET), (0x492, "Entrada auxiliar 1"), (0x493, "Entrada auxiliar 2"), (0x494, "Entrada auxiliar 3"), (0x495, "Entrada auxiliar 4"),
        (0x401, PCH), (0x402, PCH_CPU), (0x404, PCH_MEMORY), (0x405, "Memória, encaixe 1"), (0x406, "Memória, encaixe 2"), (0x407, "Memória, encaixe 3"), (0x408, "Memória, encaixe 4"),
    ],
    digital: &[0x409, 0x40B],
    open: Some((0x45A, 4)),
};

/// O mesmo mapa, com três entradas a mais divididas por dentro e uma temperatura a mais.
pub static NCT6798: Layout = Layout {
    volts: &[
        (0x480, 8.0, VCORE), (0x481, 8.0, ""), (0x482, 16.0, "AVCC"), (0x483, 16.0, "3VCC"), (0x484, 8.0, ""), (0x485, 8.0, ""), (0x486, 8.0, ""), (0x487, 16.0, "3VSB"),
        (0x488, 16.0, VBAT), (0x489, 16.0, "VTT"), (0x48A, 16.0, ""), (0x48B, 16.0, ""), (0x48C, 8.0, ""), (0x48D, 8.0, ""), (0x48E, 8.0, ""),
    ],
    temperatures: &[
        (0x490, BOARD), (0x491, SOCKET), (0x492, "Entrada auxiliar 1"), (0x493, "Entrada auxiliar 2"), (0x494, "Entrada auxiliar 3"), (0x495, "Entrada auxiliar 4"), (0x496, "Entrada auxiliar 5"),
        (0x401, PCH), (0x402, PCH_CPU), (0x404, PCH_MEMORY), (0x405, "Memória, encaixe 1"), (0x406, "Memória, encaixe 2"), (0x407, "Memória, encaixe 3"), (0x408, "Memória, encaixe 4"),
    ],
    ..NCT6779
};

pub static NCT6799: Layout = Layout {
    volts: &[
        (0x480, 8.0, VCORE), (0x481, 8.0, ""), (0x482, 16.0, "AVCC"), (0x483, 16.0, "3VCC"), (0x484, 8.0, ""), (0x485, 8.0, ""), (0x486, 8.0, ""), (0x487, 16.0, "3VSB"),
        (0x488, 16.0, VBAT), (0x489, 16.0, "VTT"), (0x48A, 16.0, ""), (0x48B, 16.0, ""), (0x48C, 8.0, ""), (0x48D, 8.0, ""), (0x48E, 8.0, ""), (0x48F, 8.0, ""), (0x470, 16.0, "VHIF"), (0x471, 8.0, ""),
    ],
    ..NCT6798
};

const OLD_VOLTS: &[(u16, f32, &str)] = &[
    (0x020, 8.0, VCORE), (0x021, 8.0, ""), (0x022, 16.0, "AVCC"), (0x023, 16.0, "3VCC"), (0x024, 8.0, ""), (0x025, 8.0, ""), (0x026, 8.0, ""), (0x550, 16.0, "3VSB"), (0x551, 16.0, VBAT), (0x552, 8.0, ""),
];

pub static NCT6775: Layout = Layout {
    volts: OLD_VOLTS,
    fans: Fans::Long(&[0x630, 0x632, 0x634, 0x636]),
    duty: &[0x001, 0x003, 0x011],
    temperatures: &[(0x027, BOARD), (0x150, SOCKET), (0x250, "Entrada auxiliar 1"), (0x662, PCH_CPU), (0x661, PCH), (0x664, PCH_MEMORY)],
    digital: &[0x669],
    open: Some((0x45A, 4)),
};

pub static NCT6776: Layout = Layout {
    fans: Fans::Short(&[0x630, 0x632, 0x634, 0x636, 0x638]),
    temperatures: &[(0x027, BOARD), (0x150, SOCKET), (0x250, "Entrada auxiliar 1"), (0x401, PCH), (0x402, PCH_CPU), (0x404, PCH_MEMORY)],
    digital: &[0x409, 0x40B],
    ..NCT6775
};

/// Os das placas pequenas, dos computadores de marca e dos industriais.
pub static NCT6106: Layout = Layout {
    volts: &[(0x00, 8.0, VCORE), (0x01, 8.0, ""), (0x02, 16.0, "AVCC"), (0x03, 16.0, "3VCC"), (0x04, 8.0, ""), (0x05, 8.0, ""), (0x07, 16.0, "3VSB"), (0x08, 16.0, VBAT), (0x09, 8.0, "")],
    fans: Fans::Short(&[0x20, 0x22, 0x24]),
    duty: &[0x4A, 0x4B, 0x4C, 0xD8, 0xD9],
    temperatures: &[(0x10, BOARD), (0x11, SOCKET), (0x12, "Entrada auxiliar 1"), (0x13, "Entrada auxiliar 2"), (0x14, "Entrada auxiliar 3"), (0x15, "Entrada auxiliar 4")],
    digital: &[0x59, 0x5B],
    open: Some((0x7D, 0)),
};

pub static NCT6116: Layout = Layout { fans: Fans::Short(&[0x20, 0x22, 0x24, 0x26, 0x28]), ..NCT6106 };

pub static NCT6126: Layout = Layout {
    volts: &[(0x00, 8.0, VCORE), (0x01, 8.0, ""), (0x02, 16.0, "AVSB"), (0x03, 16.0, "3VCC"), (0x04, 8.0, ""), (0x05, 8.0, ""), (0x06, 16.0, "VHIF"), (0x07, 16.0, "3VSB"), (0x08, 16.0, VBAT), (0x09, 8.0, "VTT")],
    ..NCT6116
};

pub static NCT5525: Layout = Layout {
    volts: &[(0x01, 8.0, ""), (0x02, 16.0, "AVSB"), (0x03, 16.0, "3VCC"), (0x05, 8.0, ""), (0x06, 16.0, "VHIF"), (0x07, 16.0, "3VSB"), (0x08, 16.0, VBAT), (0x09, 8.0, "VTT")],
    duty: &[0x4A, 0x4B, 0, 0, 0x1A9],
    ..NCT6116
};

pub static EHF: Layout = Layout {
    volts: OLD_VOLTS,
    fans: Fans::Byte(&[0x28, 0x29, 0x2A, 0x3F, 0x553]),
    duty: &[0x01, 0x03, 0x11, 0x61],
    temperatures: &[(0x027, BOARD), (0x150, SOCKET), (0x250, "Entrada auxiliar 1")],
    digital: &[],
    open: Some((0x42, 4)),
};

/// Tem uma entrada a menos, duas ventoinhas e outra escala.
pub static UHG: Layout = Layout {
    volts: &[(0x020, 8.0, VCORE), (0x021, 8.0, ""), (0x022, 33.28, "5VCC"), (0x023, 34.24, "5VSB"), (0x024, 8.0, ""), (0x025, 8.0, ""), (0x550, 33.28, "5VSB 2"), (0x551, 34.0, VBAT)],
    fans: Fans::Byte(&[0x28, 0x29]),
    duty: &[0x01, 0x03],
    ..EHF
};

/// Os primeiros, do fim dos anos 90 a 2005: um passo só, de 16 mV.
pub static HF: Layout = Layout {
    volts: &[(0x20, 16.0, ""), (0x21, 16.0, ""), (0x22, 16.0, "3VCC"), (0x23, 16.0, ""), (0x24, 16.0, ""), (0x25, 16.0, ""), (0x26, 16.0, ""), (0x550, 16.0, ""), (0x551, 16.0, VBAT)],
    fans: Fans::Byte(&[0x28, 0x29, 0x2A]),
    duty: &[0x5A, 0x5B],
    ..EHF
};

pub static THF: Layout = Layout { duty: &[0x01, 0x03, 0x11], ..HF };

/// Lê escolhendo o banco só quando ele muda.
struct Banks<'a, P: Ports> {
    ports: &'a mut P,
    index: u16,
    now: Option<u8>,
}

impl<P: Ports> Banks<'_, P> {
    fn byte(&mut self, register: u16) -> Option<u8> {
        let [bank, register] = register.to_be_bytes();
        if self.now != Some(bank) {
            set(self.ports, self.index, 0x4E, bank)?;
            self.now = Some(bank);
        }
        get(self.ports, self.index, register)
    }

    fn word(&mut self, register: u16) -> Option<u16> {
        Some(u16::from_be_bytes([self.byte(register)?, self.byte(register + 1)?]))
    }
}

/// O tempo de uma volta vira rotação: o chip conta a 1,35 milhão por minuto.
fn rpm(count: u32) -> f32 {
    if count == 0 { 0.0 } else { (1_350_000 / count) as f32 }
}

fn short(raw: u16) -> f32 {
    if raw & 0xFF1F == 0xFF1F { 0.0 } else { rpm((raw as u32 & 0x1F) | (raw as u32 & 0xFF00) >> 3) }
}

fn byte(raw: u8, divider: u32) -> f32 {
    if raw == 0xFF { 0.0 } else { rpm((raw as u32) << divider) }
}

/// Os divisores de cinco contadores, espalhados por cinco registradores (0x47,
/// 0x4B, 0x4C, 0x59 e 0x5D).
fn dividers([r47, r4b, r4c, r59, r5d]: [u8; 5]) -> [u32; 5] {
    [r47 >> 4 & 3 | r5d >> 3 & 4, r47 >> 6 & 3 | r5d >> 4 & 4, r4b >> 6 & 3 | r5d >> 5 & 4, r59 & 3 | r4c >> 5 & 4, r59 >> 2 & 3 | r59 >> 5 & 4].map(u32::from)
}

/// `fans`: quantos conectores o modelo mede. `None` = o chip parou de responder.
pub fn measure(ports: &mut impl Ports, index: u16, layout: &Layout, fans: usize) -> Option<Measures> {
    let mut banks = Banks { ports, index, now: None };
    let mut raw = Vec::new();
    for (register, ..) in layout.volts {
        raw.push(banks.byte(*register)?);
    }
    if silent(&raw) {
        return None;
    }
    let mut out = Measures::default();
    for (i, (value, (_, step, line))) in raw.iter().zip(layout.volts).enumerate() {
        out.volts.push(voltage(i, line, *value as f32 * step / 1000.0));
    }
    let mut speeds = Vec::new();
    match &layout.fans {
        Fans::Rpm(registers) => {
            for register in registers.iter().take(fans) {
                let raw = banks.word(*register)?;
                speeds.push(if raw == u16::MAX { 0.0 } else { raw as f32 });
            }
        }
        Fans::Short(registers) => {
            for register in registers.iter().take(fans) {
                speeds.push(short(banks.word(*register)?));
            }
        }
        Fans::Long(registers) => {
            let (first, second) = (banks.byte(0x506)?, banks.byte(0x507)?);
            let dividers = [first & 7, first >> 4 & 7, second & 7, second >> 4 & 7];
            for (register, divider) in registers.iter().zip(dividers).take(fans) {
                let raw = banks.word(*register)?;
                speeds.push(if raw == u16::MAX { 0.0 } else { rpm((raw as u32) << divider) });
            }
        }
        Fans::Byte(registers) => {
            let mut from = [0; 5];
            // Os dois últimos só existem nos de cinco ventoinhas.
            for (slot, register) in from.iter_mut().zip([0x47, 0x4B, 0x4C, 0x59, 0x5D]) {
                if registers.len() == 5 || matches!(register, 0x47 | 0x4B | 0x5D) {
                    *slot = banks.byte(register)?;
                }
            }
            for (register, divider) in registers.iter().zip(dividers(from)).take(fans) {
                speeds.push(byte(banks.byte(*register)?, divider));
            }
        }
    }
    out.fans = speeds.into_iter().enumerate().map(|(i, rpm)| (i + 1, rpm)).collect();
    for (i, register) in layout.duty.iter().enumerate().take(fans).filter(|(_, register)| **register != 0) {
        out.duty.push((i + 1, banks.byte(*register)? as f32 / 2.55));
    }
    for (register, place) in layout.temperatures {
        out.temperatures.extend(temperature(place, banks.byte(*register)?));
    }
    for (i, register) in layout.digital.iter().enumerate() {
        let celsius = (banks.word(*register)? >> 5) as f32 * 0.125;
        if (1.0..125.0).contains(&celsius) {
            let name = if i == 0 { "Processador (medida dele mesmo)".to_string() } else { format!("Processador {} (medida dele mesmo)", i + 1) };
            out.temperatures.push((name, celsius));
        }
    }
    if let Some((register, bit)) = layout.open {
        out.open = Some(banks.byte(register)? >> bit & 1 == 1);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contas_das_ventoinhas() {
        assert_eq!((rpm(1350), rpm(0)), (1000.0, 0.0));
        // 13 bits: os oito de cima e os cinco de baixo.
        assert_eq!((short(0x2A06), short(0xFF1F), short(0)), (1000.0, 0.0, 0.0));
        assert_eq!((byte(150, 3), byte(255, 3), byte(0, 1)), (1125.0, 0.0, 0.0));
        assert_eq!(dividers([0b1001_0000, 0b1100_0000, 0b1000_0000, 0b1000_0110, 0b0010_0000]), [5, 2, 3, 6, 5]);
    }
}
