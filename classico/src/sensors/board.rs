//! O chip de sensores da placa-mãe, falado direto pelas portas: temperaturas,
//! ventoinhas e tensões. Só no 95, 98 e Me, que deixam um programa comum usar as
//! portas; no NT isso exigiria um driver.
//!
//! Entram os que respondem num endereço fixo (0x290) e os embutidos no chipset, que
//! dizem o endereço pelo barramento PCI. Nada que mude o comportamento do chip é
//! gravado: escreve-se só qual registrador se quer ler, e em que página ele está.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// As portas do computador, ou as de mentira dos testes.
pub trait Bus {
    fn read(&mut self, port: u16) -> u8;
    fn write(&mut self, port: u16, value: u8);
    /// Quatro bytes da configuração do dispositivo PCI `place` (dispositivo e função).
    fn pci(&mut self, place: u32, register: u32) -> u32;
}

pub struct Ports;

impl Bus for Ports {
    fn read(&mut self, port: u16) -> u8 {
        let value;
        unsafe { core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags)) };
        value
    }
    fn write(&mut self, port: u16, value: u8) {
        unsafe { core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags)) };
    }
    fn pci(&mut self, place: u32, register: u32) -> u32 {
        let (address, before) = (0x8000_0000 | place << 8 | register & 0xFC, input(0xCF8));
        output(0xCF8, address);
        // Sem o barramento PCI (os 486 mais velhos) a porta não guarda o endereço.
        let found = if input(0xCF8) == address { input(0xCFC) } else { u32::MAX };
        output(0xCF8, before);
        found
    }
}

fn input(port: u16) -> u32 {
    let value;
    unsafe { core::arch::asm!("in eax, dx", in("dx") port, out("eax") value, options(nomem, nostack, preserves_flags)) };
    value
}

fn output(port: u16, value: u32) {
    unsafe { core::arch::asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags)) };
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Plain,
    /// Várias páginas de registradores: quantas ventoinhas e temperaturas, e se tem as
    /// duas tensões da quinta página e o terceiro bit dos divisores. Os dois mais novos não
    /// têm as entradas 4 e 5 e podem medir o núcleo noutra escala.
    Paged { fans: usize, heats: usize, late: bool, newer: bool },
    Ite,
    Via,
    /// Quantas entradas de tensão, e em que registrador está a temperatura.
    Sis { volts: u8, heat: Option<u8> },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Chip {
    pub name: &'static str,
    kind: Kind,
    base: u16,
}

/// O que se leu, em graus, voltas por minuto e milivolts.
#[derive(Default, PartialEq, Debug)]
pub struct Measures {
    pub heats: Vec<(String, i64)>,
    pub fans: Vec<(usize, i64)>,
    /// O nome da linha, ou nenhum quando só se sabe em que entrada ela chega.
    pub volts: Vec<(String, i64, bool)>,
}

const VCORE: &str = "Núcleo do processador (Vcore)";
const VBAT: &str = "Bateria da placa (VBAT)";
const USUAL: u16 = 0x290;

/// A temperatura do chip da VIA, em décimos de grau, a cada 16 passos do conversor:
/// o termistor dele não é linear. Entre um ponto e outro, uma reta.
const CURVE: [i32; 17] = [-709, -428, -246, -114, -15, 54, 121, 189, 259, 330, 404, 486, 578, 698, 870, 1121, 1500];

fn curve(raw: u8) -> i64 {
    let (at, rest) = (raw as usize / 16, raw as i32 % 16);
    ((CURVE[at] * (16 - rest) + CURVE[at + 1] * rest) / 16 + 5).div_euclid(10) as i64
}

/// O chip conta o tempo de uma volta, e não as voltas; parada, a conta estoura.
fn rpm(raw: u8, divider: u32) -> i64 {
    if matches!(raw, 0 | 0xFF) { 0 } else { (1_350_000 / ((raw as u32) << divider)) as i64 }
}

/// Uma entrada sem sensor marca um extremo.
fn heat(raw: u8) -> Option<i64> {
    Some(raw as i8 as i64).filter(|celsius| (1..125).contains(celsius))
}

impl Chip {
    fn get(&self, bus: &mut dyn Bus, register: u8) -> u8 {
        bus.write(self.base + 5, register);
        bus.read(self.base + 6)
    }

    /// Um registrador de outra página, voltando à de antes.
    fn paged(&self, bus: &mut dyn Bus, page: u8, register: u8) -> u8 {
        let before = self.get(bus, 0x4E);
        bus.write(self.base + 6, page);
        let value = self.get(bus, register);
        self.get(bus, 0x4E);
        bus.write(self.base + 6, before);
        value
    }

    pub fn read(&self, bus: &mut dyn Bus) -> Measures {
        if self.kind == Kind::Via {
            return self.via(bus);
        }
        // Quem estava no meio de uma leitura (o BIOS) encontra o que deixou.
        let before = bus.read(self.base + 5) & 0x7F;
        let out = match self.kind {
            Kind::Ite => self.ite(bus),
            _ => self.classic(bus),
        };
        bus.write(self.base + 5, before);
        out
    }

    /// O mapa que quase todos copiaram: sete tensões, uma temperatura e três ventoinhas.
    fn classic(&self, bus: &mut dyn Bus) -> Measures {
        let mut out = Measures::default();
        let (volts, place) = if let Kind::Sis { volts, heat } = self.kind { (volts, heat) } else { (7, Some(0x27)) };
        for i in 0..volts {
            // Destes dois se sabe a linha: é a que o fabricante do chip manda ligar.
            let line = match (i, self.kind) {
                (0, Kind::Plain | Kind::Paged { .. }) => VCORE,
                (2, Kind::Paged { .. }) => "3VCC",
                _ => "",
            };
            let newer = matches!(self.kind, Kind::Paged { newer: true, .. });
            // O modelo menor não tem a segunda.
            if !(i == 1 && matches!(self.kind, Kind::Paged { heats: 2, .. })) && !(newer && matches!(i, 4 | 5)) {
                let raw = self.get(bus, 0x20 + i) as i64;
                let fine = i == 0 && newer && self.get(bus, 0x18) & 1 != 0;
                out.volts.push(voltage(i, line, if fine { (raw * 488 + 70_050) / 100 } else { raw * 16 }));
            }
        }
        if let Some(register) = place {
            let raw = self.get(bus, register);
            // O da SiS conta 0,83 °C por passo a partir de 52.
            let celsius = if matches!(self.kind, Kind::Sis { .. }) { Some((raw as i8 as i64 * 83 + 5212 + 50) / 100).filter(|celsius| (1..125).contains(celsius)) } else { heat(raw) };
            out.heats.extend(celsius.map(|celsius| ("Placa-mãe".to_string(), celsius)));
        }
        let mut dividers = [0, 0, 1];
        let first = self.get(bus, 0x47);
        (dividers[0], dividers[1]) = (first as u32 >> 4 & 3, first as u32 >> 6);
        let mut fans = if matches!(self.kind, Kind::Sis { .. }) { 2 } else { 3 };
        if let Kind::Paged { fans: own, heats, late, .. } = self.kind {
            fans = own;
            dividers[2] = self.get(bus, 0x4B) as u32 >> 6;
            if late {
                let more = self.get(bus, 0x5D) as u32;
                (0..3).for_each(|i| dividers[i] |= (more >> (5 + i) & 1) << 2);
                for (i, (register, line)) in [(0x50, "3VSB"), (0x51, VBAT)].into_iter().enumerate() {
                    let raw = self.paged(bus, 5, register) as i64;
                    out.volts.push(voltage(7 + i as u8, line, raw * 16));
                }
            }
            for page in 1..heats as u8 {
                out.heats.extend(heat(self.paged(bus, page, 0x50)).map(|celsius| (format!("Entrada {}", page + 1), celsius)));
            }
        }
        for i in 0..fans {
            out.fans.push((i + 1, rpm(self.get(bus, 0x28 + i as u8), dividers[i])));
        }
        out
    }

    fn ite(&self, bus: &mut dyn Bus) -> Measures {
        let mut out = Measures::default();
        for i in 0..9 {
            out.volts.push(voltage(i, if i == 8 { VBAT } else { "" }, self.get(bus, 0x20 + i) as i64 * 16));
        }
        for i in 0..3 {
            out.heats.extend(heat(self.get(bus, 0x29 + i)).map(|celsius| (format!("Entrada {}", i + 1), celsius)));
        }
        let (on, long, first) = (self.get(bus, 0x13), self.get(bus, 0x0C), self.get(bus, 0x0B) as u32);
        let dividers = [first & 7, first >> 3 & 7, if first & 0x40 != 0 { 3 } else { 1 }];
        for i in (0..3u8).filter(|i| on & 0x10 << i != 0) {
            let low = self.get(bus, 0x0D + i);
            let speed = if long & 1 << i != 0 {
                // A contagem em 16 bits, dos mais novos.
                match (self.get(bus, 0x18 + i) as u32) << 8 | low as u32 {
                    0 | 0xFFFF => 0,
                    count => 675_000 / count as i64,
                }
            } else {
                rpm(low, dividers[i as usize])
            };
            out.fans.push((i as usize + 1, speed));
        }
        out
    }

    /// O da VIA: cada registrador é uma porta.
    fn via(&self, bus: &mut dyn Bus) -> Measures {
        let mut out = Measures::default();
        for (i, (line, scale)) in [(VCORE, 21024), ("+2.5V", 21024), ("+3.3V", 15737), ("+5V", 10108), ("+12V", 4171)].into_iter().enumerate() {
            let raw = bus.read(self.base + 0x22 + i as u16) as i64;
            out.volts.push((line.to_string(), (250_000 * raw + 1_330_000 + scale / 2) / scale, true));
        }
        for (i, port) in [0x20u16, 0x21, 0x1F].into_iter().enumerate() {
            out.heats.extend(Some(curve(bus.read(self.base + port))).filter(|celsius| (1..125).contains(celsius)).map(|celsius| (format!("Entrada {}", i + 1), celsius)));
        }
        let dividers = bus.read(self.base + 0x47) as u32;
        for i in 0..2 {
            out.fans.push((i + 1, rpm(bus.read(self.base + 0x29 + i as u16), dividers >> (4 + 2 * i) & 3)));
        }
        out
    }
}

/// Com outro nome que o da temperatura da mesma entrada: é por ele que se guarda o limite.
fn voltage(i: u8, line: &str, millivolts: i64) -> (String, i64, bool) {
    if line.is_empty() { (format!("Tensão da entrada {i}"), millivolts, false) } else { (line.to_string(), millivolts, true) }
}

/// O que diz ser cada dispositivo do primeiro barramento PCI.
fn devices(bus: &mut dyn Bus) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for device in 0..32 {
        for function in 0..8 {
            let place = device << 3 | function;
            let id = bus.pci(place, 0);
            if id != u32::MAX && id != 0 {
                out.push((place, id));
            } else if function == 0 {
                break;
            }
            // Só alguns têm mais de uma função.
            if function == 0 && bus.pci(place, 0x0C) >> 16 & 0x80 == 0 {
                break;
            }
        }
    }
    out
}

/// O sensor embutido no chipset, se o BIOS o deixou ligado.
fn in_chipset(bus: &mut dyn Bus) -> Option<Chip> {
    /// Chipsets que têm a mesma ponte sem os sensores nela.
    const WITHOUT: [u32; 9] = [0x0540, 0x0550, 0x0630, 0x0645, 0x0730, 0x0735, 0x5511, 0x5597, 0x5598];
    let found = devices(bus);
    if let Some((place, _)) = found.iter().find(|(_, id)| *id == 0x3057_1106) {
        let base = bus.pci(*place, 0x70) as u16 & 0xFF80;
        return (base != 0 && bus.pci(*place, 0x74) & 1 != 0).then_some(Chip { name: "VIA VT82C686", kind: Kind::Via, base });
    }
    let (place, _) = found.iter().find(|(_, id)| *id == 0x0008_1039)?;
    if found.iter().any(|(_, id)| id & 0xFFFF == 0x1039 && WITHOUT.contains(&(id >> 16))) {
        return None;
    }
    let (base, pins) = (bus.pci(*place, 0x68) as u16 & 0xFFF8, bus.pci(*place, 0x78));
    let new = bus.pci(*place, 0x08) & 0xFF >= 0xB0;
    // Um pino que ou mede uma quinta tensão ou a temperatura.
    let (volts, heat) = match (new, pins >> 16 & 0x80 != 0) {
        (false, _) => (4, Some(0x27)),
        (true, true) => (4, Some(0x24)),
        (true, false) => (5, None),
    };
    (base != 0 && pins >> 24 & 0x80 != 0).then_some(Chip { name: "SiS 5595", kind: Kind::Sis { volts, heat }, base })
}

/// O que responde no endereço de costume.
fn at_usual(bus: &mut dyn Bus) -> Option<Chip> {
    // Ali também pode estar outra placa (de rede, por exemplo): antes de escrever,
    // confere-se que as portas que o chip não usa respondem todas igual.
    let empty = bus.read(USUAL + 1);
    if [2, 3, 7].into_iter().any(|port| bus.read(USUAL + port) != empty) {
        return None;
    }
    let before = bus.read(USUAL + 5);
    let other = !before & 0x7F;
    if before & 0x80 != 0 {
        return None;
    }
    bus.write(USUAL + 5, other);
    let kept = bus.read(USUAL + 5) & 0x7F == other;
    let chip = kept.then(|| identify(bus)).flatten();
    bus.write(USUAL + 5, before);
    chip
}

fn identify(bus: &mut dyn Bus) -> Option<Chip> {
    let chip = |name, kind| Chip { name, kind, base: USUAL };
    let any = chip("", Kind::Plain);
    // Parado, ou recomeçando: os números não valem.
    if any.get(bus, 0x40) & 0x81 != 1 {
        return None;
    }
    if matches!(any.get(bus, 0x4F), 0xA3 | 0x5C) && any.paged(bus, 0x80, 0x4F) == 0x5C && any.paged(bus, 0, 0x4F) == 0xA3 {
        return match any.paged(bus, 0, 0x58) & 0xFE {
            0x10 => Some(chip("Winbond W83781D", Kind::Paged { fans: 3, heats: 3, late: false, newer: false })),
            0x20 => Some(chip("Winbond W83627HF", Kind::Paged { fans: 3, heats: 3, late: true, newer: false })),
            0x30 => Some(chip("Winbond W83782D", Kind::Paged { fans: 3, heats: 3, late: true, newer: false })),
            0x80 => Some(chip("Winbond W83637HF", Kind::Paged { fans: 3, heats: 3, late: true, newer: true })),
            0x90 => Some(chip("Winbond W83627THF", Kind::Paged { fans: 3, heats: 3, late: true, newer: true })),
            0x60 => Some(chip("Winbond W83697HF", Kind::Paged { fans: 2, heats: 2, late: true, newer: false })),
            _ => None,
        };
    }
    // O mesmo número de um dos de cima: por isso só depois deles.
    if any.get(bus, 0x58) == 0x90 {
        return Some(chip("ITE IT87xx", Kind::Ite));
    }
    if !(0x03..=0x77).contains(&any.get(bus, 0x48)) {
        return None;
    }
    match any.get(bus, 0x49) {
        0x00 | 0x20 | 0x40 => Some(chip("LM78", Kind::Plain)),
        0xC0 | 0xC1 => Some(chip("LM79", Kind::Plain)),
        _ => None,
    }
}

pub fn find(bus: &mut dyn Bus) -> Option<Chip> {
    in_chipset(bus).or_else(|| at_usual(bus))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    /// Um computador de mentira.
    #[derive(Default)]
    struct Fake {
        /// Os registradores do chip, por página.
        registers: BTreeMap<(u8, u8), u8>,
        chosen: u8,
        page: u8,
        /// As portas comuns e o que há no barramento PCI.
        ports: BTreeMap<u16, u8>,
        cards: BTreeMap<(u32, u32), u32>,
        chip: bool,
        /// O que se gravou fora da escolha do registrador e da página.
        written: usize,
    }

    impl Bus for Fake {
        fn read(&mut self, port: u16) -> u8 {
            match port {
                0x295 if self.chip => self.chosen,
                0x296 if self.chip && self.chosen == 0x4E => self.page,
                0x296 if self.chip && self.chosen == 0x4F && self.registers.contains_key(&(0x80, 0x4F)) => if self.page & 0x80 != 0 { 0x5C } else { 0xA3 },
                0x296 if self.chip => {
                    // Só do 50h ao 5Fh as páginas são outras.
                    let page = if (0x50..0x58).contains(&self.chosen) { self.page & 7 } else { 0 };
                    self.registers.get(&(page, self.chosen)).copied().unwrap_or(0)
                }
                _ => self.ports.get(&port).copied().unwrap_or(0xFF),
            }
        }
        fn write(&mut self, port: u16, value: u8) {
            match port {
                0x295 if self.chip => self.chosen = value,
                0x296 if self.chip && self.chosen == 0x4E => self.page = value,
                _ => self.written += 1,
            }
        }
        fn pci(&mut self, place: u32, register: u32) -> u32 {
            self.cards.get(&(place, register)).copied().unwrap_or(if register == 0 { u32::MAX } else { 0 })
        }
    }

    fn fake(registers: &[(u8, u8, u8)]) -> Fake {
        let mut fake = Fake { chip: true, ..Fake::default() };
        fake.registers.extend(registers.iter().map(|(page, register, value)| ((*page, *register), *value)));
        fake.registers.insert((0, 0x40), 1);
        fake
    }

    #[test]
    fn chip_dos_primeiros() {
        let mut bus = fake(&[(0, 0x48, 0x2D), (0, 0x49, 0x20), (0, 0x20, 125), (0, 0x27, 38), (0, 0x47, 0b0101_0000), (0, 0x28, 150), (0, 0x29, 0xFF), (0, 0x2A, 100)]);
        bus.chosen = 0x11;
        let chip = find(&mut bus).unwrap();
        let found = chip.read(&mut bus);
        assert_eq!((chip.name, found.heats, found.fans), ("LM78", vec![("Placa-mãe".to_string(), 38)], vec![(1, 4500), (2, 0), (3, 6750)]));
        assert_eq!((found.volts.len(), &found.volts[0], &found.volts[3]), (7, &(VCORE.to_string(), 2000, true), &("Tensão da entrada 3".to_string(), 0, false)));
        assert_eq!((bus.chosen, bus.written), (0x11, 0), "o registrador escolhido volta a ser o de antes");
    }

    #[test]
    fn chip_de_varias_paginas() {
        let mut bus = fake(&[(0x80, 0x4F, 0), (0, 0x58, 0x21), (0, 0x22, 206), (5, 0x51, 190), (1, 0x50, 45), (2, 0x50, 0x80), (0, 0x47, 0x40), (0, 0x5D, 0x20), (0, 0x28, 30), (0, 0x29, 100), (0, 0x4B, 0x80), (0, 0x2A, 60)]);
        bus.page = 3;
        let chip = find(&mut bus).unwrap();
        let found = chip.read(&mut bus);
        assert_eq!((chip.name, found.heats), ("Winbond W83627HF", vec![("Entrada 2".to_string(), 45)]));
        assert_eq!(found.fans, [(1, 2812), (2, 6750), (3, 5625)]);
        assert_eq!((&found.volts[2], found.volts.last().unwrap()), (&("3VCC".to_string(), 3296, true), &(VBAT.to_string(), 3040, true)));
        assert_eq!((bus.page, bus.written), (3, 0), "a página volta a ser a de antes");
    }

    #[test]
    fn chip_de_varias_paginas_dos_novos() {
        let mut bus = fake(&[(0x80, 0x4F, 0), (0, 0x58, 0x90), (0, 0x18, 1), (0, 0x20, 150), (0, 0x24, 99), (0, 0x26, 100)]);
        let chip = find(&mut bus).unwrap();
        let volts = chip.read(&mut bus).volts;
        assert_eq!((chip.name, volts.len(), volts[0].1, volts[4].1), ("Winbond W83627THF", 7, 1432, 1600));
    }

    #[test]
    fn chip_da_ite() {
        let mut bus = fake(&[(0, 0x58, 0x90), (0, 0x13, 0x70), (0, 0x0C, 0x02), (0, 0x0B, 0x01), (0, 0x0D, 150), (0, 0x0E, 0x52), (0, 0x19, 0x01), (0, 0x0F, 0xFF), (0, 0x29, 41), (0, 0x2A, 127), (0, 0x28, 195)]);
        let chip = find(&mut bus).unwrap();
        let found = chip.read(&mut bus);
        assert_eq!((found.heats, found.fans), (vec![("Entrada 1".to_string(), 41)], vec![(1, 4500), (2, 1997), (3, 0)]));
        assert_eq!(found.volts[8], (VBAT.to_string(), 3120, true));
    }

    #[test]
    fn sensores_no_chipset() {
        let mut bus = Fake::default();
        let bridge = 7 << 3;
        bus.cards.extend([((bridge, 0), 0x0686_1106), ((bridge, 0x0C), 0x80_0000), ((bridge | 4, 0), 0x3057_1106), ((bridge | 4, 0x70), 0xE201), ((bridge | 4, 0x74), 1)]);
        // A placa não gosta de buracos: a função 4 vem depois de três que não existem.
        bus.ports.extend([(0xE222, 73), (0xE225, 193), (0xE226, 194), (0xE220, 166), (0xE221, 255), (0xE247, 0x90), (0xE229, 75), (0xE22A, 0)]);
        let chip = find(&mut bus).unwrap();
        let found = chip.read(&mut bus);
        assert_eq!((chip.base, chip.name, found.fans), (0xE200, "VIA VT82C686", vec![(1, 9000), (2, 0)]));
        assert_eq!((found.volts[0].1, found.volts[3].1, found.volts[4].1), (931, 4905, 11947));
        assert_eq!(found.heats, [("Entrada 1".to_string(), 43)]);
        // Desligado pelo BIOS, fica como está.
        bus.cards.insert((bridge | 4, 0x74), 0);
        assert_eq!((find(&mut bus), bus.written), (None, 0));
    }

    #[test]
    fn quem_nao_e_chip_de_sensores_fica_em_paz() {
        // Portas vazias, outra placa no mesmo endereço e um chip parado.
        let mut empty = Fake::default();
        assert_eq!((find(&mut empty), empty.written), (None, 0));
        let mut card = Fake::default();
        card.ports.extend([(0x291, 1), (0x292, 2), (0x295, 5)]);
        assert_eq!((find(&mut card), card.written), (None, 0));
        let mut idle = fake(&[(0, 0x48, 0x2D), (0, 0x49, 0x20)]);
        idle.registers.insert((0, 0x40), 0);
        assert_eq!(find(&mut idle), None);
        assert_eq!((curve(0), curve(128), curve(255)), (-71, 26, 148));
    }
}
