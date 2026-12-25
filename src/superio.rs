//! O chip de sensores da placa-mãe ("Super I/O"): ventoinhas, a força mandada a
//! elas, tensões, temperaturas e o aviso de gabinete aberto. Dos Winbond e ITE de
//! 2000 aos de hoje; o que muda de uma marca para outra está em `superio/`. Os
//! registradores são os dos manuais dos chips.
//!
//! Só lê. Escreve apenas o que a leitura exige: a sequência que abre o modo de
//! configuração, a escolha do registrador e do banco e, nos Nuvoton que o
//! travam, o bit que libera a janela de leitura. Nada de rotação de ventoinha
//! nem de limites. Fala com as portas por `Ports`, para os testes simularem o
//! chip.

mod banked;
mod controller;
mod fintek;

/// As portas do chip. `None` = o driver recusou.
pub trait Ports {
    fn read(&mut self, port: u16) -> Option<u8>;
    fn write(&mut self, port: u16, value: u8) -> Option<()>;
    /// Descobre as janelas do chip e passa a permitir as portas delas. O chip
    /// precisa estar no modo de configuração.
    fn find_windows(&mut self) -> Option<()>;
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Family {
    /// Registradores em bancos (Nuvoton e Winbond), e quantos conectores ele mede.
    Banked(&'static banked::Layout, usize),
    /// Um controlador próprio, lido por páginas.
    Controller,
    Fintek(fintek::Model),
    Ite(Ite),
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Ite {
    /// Milivolts de cada passo do conversor.
    step: f32,
    /// Até quantas ventoinhas.
    fans: usize,
    /// Quantas temperaturas (três, quatro ou seis).
    temperatures: u8,
    /// Tem a entrada interna de 3,3 V analógicos (a décima)?
    analog: bool,
    /// Entrar ou sair do modo de configuração trava alguns modelos.
    stay: bool,
    age: Age,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Age {
    /// Conta as voltas em 8 bits, com divisor.
    First,
    /// Conta em 16 bits se a placa pedir; a força em 7 bits.
    Second,
    /// Idem, já com a força em 8 bits e à parte.
    Third,
    /// Só em 16 bits.
    Now,
    /// Idem, com a sexta ventoinha noutro lugar.
    Other,
}

/// Um chip achado, pronto para ler.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub name: &'static str,
    family: Family,
    /// A porta em que se escolhe o registrador; o dado fica na seguinte.
    index: u16,
}

/// O que o chip mede agora.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measures {
    /// (conector, RPM); 0 = nada gira ali.
    pub fans: Vec<(usize, f32)>,
    /// (conector, por cento): a força que o chip manda.
    pub duty: Vec<(usize, f32)>,
    /// (nome, volts, é uma linha conhecida e não uma entrada qualquer).
    pub volts: Vec<(String, f32, bool)>,
    pub temperatures: Vec<(String, f32)>,
    /// O aviso de que abriram o gabinete, nos que o têm.
    pub open: Option<bool>,
}

/// O nome, a família e se o chip trava a janela de leitura.
fn nuvoton(id: u16) -> Option<(&'static str, Family, bool)> {
    use banked::*;
    let (name, layout, fans, locks) = match id & 0xFFF8 {
        0x8850 => ("Winbond W83627EHF", &EHF, 5, false),
        0x8860 => ("Winbond W83627EHG", &EHF, 5, false),
        0xA020 => ("Winbond W83627DHG", &EHF, 5, false),
        0xA230 => ("Winbond W83627UHG", &UHG, 2, false),
        0xA510 => ("Winbond W83667HG", &EHF, 5, false),
        0xB070 => ("Winbond W83627DHG-P", &EHF, 5, false),
        0xB350 => ("Winbond W83667HG-B", &EHF, 5, false),
        0xB470 => ("Nuvoton NCT6775F", &NCT6775, 4, false),
        0xC330 => ("Nuvoton NCT6776F", &NCT6776, 5, false),
        0xC450 => ("Nuvoton NCT6106D", &NCT6106, 3, false),
        0xD280 if id & 7 < 3 => ("Nuvoton NCT6116D", &NCT6116, 5, false),
        0xD280 => ("Nuvoton NCT6126D", &NCT6126, 5, false),
        0xD2A0 => ("Nuvoton NCT6122D", &NCT6116, 5, false),
        0xD290 | 0xD2B0 => ("Nuvoton NCT5525D", &NCT5525, 5, false),
        0xC560 => ("Nuvoton NCT6779D", &NCT6779, 5, false),
        0xC800 => ("Nuvoton NCT6791D", &NCT6779, 6, true),
        0xC910 => ("Nuvoton NCT6792D", &NCT6779, 6, true),
        0xD120 => ("Nuvoton NCT6793D", &NCT6779, 6, true),
        0xD350 => ("Nuvoton NCT6795D", &NCT6779, 6, true),
        0xD420 => ("Nuvoton NCT6796D", &NCT6779, 7, true),
        0xD450 => ("Nuvoton NCT6797D", &NCT6779, 7, true),
        0xD428 => ("Nuvoton NCT6798D", &NCT6798, 7, true),
        0xD800 if id & 7 == 6 => ("Nuvoton NCT6701D", &NCT6799, 7, true),
        0xD800 => ("Nuvoton NCT6799D", &NCT6799, 7, true),
        0xC730 => return Some(("Nuvoton NCT6683D", Family::Controller, false)),
        0xD440 => return Some(("Nuvoton NCT6686D", Family::Controller, false)),
        0xD590 => return Some(("Nuvoton NCT6687D", Family::Controller, false)),
        // Os mais velhos só dizem o modelo no primeiro byte.
        _ => match id >> 8 {
            0x52 => ("Winbond W83627HF", &HF, 3, false),
            0x60 => ("Winbond W83697HF", &THF, 2, false),
            0x70 => ("Winbond W83637HF", &THF, 3, false),
            0x82 => ("Winbond W83627THF", &THF, 3, false),
            0x85 => ("Winbond W83687THF", &THF, 3, false),
            _ => return None,
        },
    };
    Some((name, Family::Banked(layout, fans), locks))
}

fn ite(id: u16) -> Option<(&'static str, Family)> {
    use Age::*;
    let chip = |name, age, step, fans, temperatures, analog| {
        let stay = matches!(id, 0x8695 | 0x8733 | 0x8790);
        Some((name, Family::Ite(Ite { step, fans, temperatures, analog, stay, age })))
    };
    match id {
        0x8705 => chip("ITE IT8705F", First, 16.0, 3, 3, false),
        0x8712 => chip("ITE IT8712F", First, 16.0, 3, 3, false),
        0x8716 => chip("ITE IT8716F", Second, 16.0, 5, 3, false),
        0x8718 => chip("ITE IT8718F", Second, 16.0, 5, 3, false),
        0x8720 => chip("ITE IT8720F", Second, 16.0, 5, 3, false),
        0x8726 => chip("ITE IT8726F", Second, 16.0, 5, 3, false),
        0x8781 => chip("ITE IT8781F", Second, 16.0, 3, 3, false),
        0x8782 => chip("ITE IT8782F", Second, 16.0, 3, 3, false),
        0x8783 => chip("ITE IT8783E/F", Second, 16.0, 3, 3, false),
        0x8603 | 0x8623 => chip("ITE IT8603E", Now, 12.0, 3, 3, true),
        0x8606 => chip("ITE IT8606E", Now, 12.0, 3, 3, true),
        0x8607 => chip("ITE IT8607E", Now, 12.0, 3, 3, true),
        0x8613 => chip("ITE IT8613E", Now, 11.0, 5, 3, true),
        0x8620 => chip("ITE IT8620E", Now, 12.0, 6, 6, false),
        0x8622 => chip("ITE IT8622E", Now, 12.0, 5, 4, true),
        0x8625 => chip("ITE IT8625E", Other, 11.0, 6, 3, true),
        0x8628 => chip("ITE IT8628E", Now, 12.0, 6, 6, true),
        0x8655 => chip("ITE IT8655E", Other, 10.9, 3, 6, true),
        0x8665 => chip("ITE IT8665E", Other, 10.9, 6, 6, true),
        0x8686 => chip("ITE IT8686E", Now, 12.0, 6, 6, true),
        0x8688 => chip("ITE IT8688E", Now, 12.0, 6, 6, true),
        0x8689 => chip("ITE IT8689E", Now, 12.0, 6, 6, true),
        0x8695 => chip("ITE IT87952E", Now, 11.0, 3, 3, false),
        0x8696 => chip("ITE IT8696E", Now, 12.0, 6, 6, true),
        0x8698 => chip("ITE IT8698E", Now, 12.0, 6, 6, true),
        0x8721 => chip("ITE IT8721F", Third, 12.0, 5, 3, false),
        0x8728 => chip("ITE IT8728F", Now, 12.0, 5, 3, false),
        0x8732 => chip("ITE IT8732F", Now, 10.9, 4, 3, false),
        0x8733 => chip("ITE IT8792E", Now, 11.0, 3, 3, false),
        0x8736 => chip("ITE IT8736F", Now, 10.9, 4, 3, false),
        0x8738 => chip("ITE IT8738E", Now, 10.9, 3, 3, true),
        0x8771 => chip("ITE IT8771E", Now, 12.0, 3, 3, false),
        0x8772 => chip("ITE IT8772E", Now, 12.0, 3, 3, false),
        0x8785 => chip("ITE IT8785E", Now, 12.0, 3, 3, false),
        0x8786 => chip("ITE IT8786E", Now, 12.0, 3, 3, false),
        0x8790 => chip("ITE IT8790E", Now, 10.9, 3, 3, false),
        _ => None,
    }
}

fn get(ports: &mut impl Ports, index: u16, register: u8) -> Option<u8> {
    ports.write(index, register)?;
    ports.read(index + 1)
}

fn set(ports: &mut impl Ports, index: u16, register: u8, value: u8) -> Option<()> {
    ports.write(index, register)?;
    ports.write(index + 1, value)
}

fn word(ports: &mut impl Ports, index: u16, register: u8) -> Option<u16> {
    Some(u16::from_be_bytes([get(ports, index, register)?, get(ports, index, register + 1)?]))
}

fn type_all(ports: &mut impl Ports, port: u16, keys: &[u8]) -> Option<()> {
    keys.iter().try_for_each(|key| ports.write(port, *key))
}

const DEVICE: u8 = 0x07;
const CHIP_ID: u8 = 0x20;
const ACTIVE: u8 = 0x30;
const BASE: u8 = 0x60;
/// A ficha que a Fintek põe em todos os chips dela.
const VENDOR: u8 = 0x23;
const FINTEK: u16 = 0x1934;

impl Chip {
    /// Procura um chip conhecido na porta de configuração (0x2E ou 0x4E).
    pub fn find(ports: &mut impl Ports, config: u16) -> Option<Self> {
        // Alguns ITE ficam sempre no modo de configuração, e entrar nele de
        // novo os trava: primeiro só olha.
        let id = word(ports, config, CHIP_ID)?;
        if let Some(found) = ite(id) {
            return Self::open_ite(ports, config, found);
        }
        // Outro programa deixou o chip aberto: lê e o deixa como estava.
        if id != 0xFFFF {
            return Self::known(ports, config, id);
        }
        // Fechado (ou ausente) ele responde 0xFFFF.
        type_all(ports, config, &[0x87, 0x87])?;
        let id = word(ports, config, CHIP_ID)?;
        let chip = Self::known(ports, config, id);
        ports.write(config, 0xAA)?;
        if chip.is_some() {
            return chip;
        }
        type_all(ports, config, &[0x87, 0x01, 0x55, if config == 0x4E { 0xAA } else { 0x55 }])?;
        let found = word(ports, config, CHIP_ID).and_then(ite);
        match found {
            Some(found) => Self::open_ite(ports, config, found),
            None => {
                set(ports, config, 0x02, 0x02)?;
                None
            }
        }
    }

    /// Com o chip aberto: um dos Nuvoton, Winbond ou Fintek? Desconhecido, não se
    /// mexe nele.
    fn known(ports: &mut impl Ports, config: u16, id: u16) -> Option<Self> {
        if let Some((name, model)) = fintek::model(id) {
            if word(ports, config, VENDOR)? != FINTEK {
                return None;
            }
            let device = if matches!(id, 0x0507 | 0x0903) { 0x02 } else { 0x04 };
            return Self::open(ports, config, name, Family::Fintek(model), device, false);
        }
        let (name, family, locks) = nuvoton(id)?;
        Self::open(ports, config, name, family, 0x0B, locks)
    }

    fn open_ite(ports: &mut impl Ports, config: u16, (name, family): (&'static str, Family)) -> Option<Self> {
        let chip = Self::open(ports, config, name, family, 0x04, false);
        if !matches!(family, Family::Ite(Ite { stay: true, .. })) {
            set(ports, config, 0x02, 0x02)?;
        }
        chip
    }

    /// Com o chip no modo de configuração: acha a janela dos sensores.
    fn open(ports: &mut impl Ports, config: u16, name: &'static str, family: Family, device: u8, locks: bool) -> Option<Self> {
        ports.find_windows()?;
        if locks {
            let value = get(ports, config, 0x28)?;
            if value & 0x10 != 0 {
                set(ports, config, 0x28, value & !0x10)?;
            }
        }
        set(ports, config, DEVICE, device)?;
        // Desligado pela placa: não é nosso papel ligar.
        let on = get(ports, config, ACTIVE)? & 1 != 0;
        let base = word(ports, config, BASE)? & 0xFFF8;
        (on && base >= 0x100 && base != 0xFFF8).then_some(Self { name, family, index: base + 5 })
    }

    /// Lê tudo. `None` = o chip parou de responder (depois de uma suspensão,
    /// por exemplo) e precisa ser procurado de novo.
    pub fn measure(&self, ports: &mut impl Ports) -> Option<Measures> {
        match self.family {
            Family::Banked(layout, fans) => banked::measure(ports, self.index, layout, fans),
            Family::Controller => controller::measure(ports, self.index - 5),
            Family::Fintek(model) => fintek::measure(ports, self.index, model),
            Family::Ite(model) => self.measure_ite(ports, model),
        }
    }

    fn measure_ite(&self, ports: &mut impl Ports, model: Ite) -> Option<Measures> {
        const VOLTS: [u8; 10] = [0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2F];
        const FANS: [(u8, u8); 6] = [(0x0D, 0x18), (0x0E, 0x19), (0x0F, 0x1A), (0x80, 0x81), (0x82, 0x83), (0x4C, 0x4D)];
        const DUTY: [u8; 6] = [0x63, 0x6B, 0x73, 0x7B, 0xA3, 0xAB];
        let mut raw = Vec::new();
        for register in VOLTS.iter().take(if model.analog { 10 } else { 9 }) {
            raw.push(get(ports, self.index, *register)?);
        }
        if silent(&raw) {
            return None;
        }
        let mut out = Measures::default();
        // Nos primeiros, a oitava entrada é um pino como os outros.
        let old = matches!(model.age, Age::First | Age::Second);
        for (i, value) in raw.iter().enumerate() {
            let (line, scale) = match i {
                7 if !old => ("3VSB", 2.0),
                8 => ("Bateria da placa (VBAT)", if old { 1.0 } else { 2.0 }),
                9 => ("AVCC", 2.0),
                _ => ("", 1.0),
            };
            out.volts.push(voltage(i, line, *value as f32 * model.step * scale / 1000.0));
        }
        let main = get(ports, self.index, 0x13)?;
        // Nos primeiros este registrador é outro: eles só têm as três de sempre.
        let extra = if model.age == Age::First { 0 } else { get(ports, self.index, 0x0C)? };
        let dividers = if matches!(model.age, Age::First | Age::Other) { get(ports, self.index, 0x0B)? } else { 0 };
        for (i, (low, high)) in FANS.iter().take(model.fans).enumerate() {
            // A placa pode ter deixado a contagem em 8 bits, noutra escala.
            let narrow = i < 3 && matches!(model.age, Age::Second | Age::Third) && extra & (1 << i) == 0;
            let on = match i {
                0..=2 => main & (0x10 << i) != 0 && !narrow,
                3 => extra & 0x10 != 0,
                4 => extra & 0x20 != 0,
                _ if model.age == Age::Other => dividers & 0x08 != 0,
                _ => extra & 0x04 != 0,
            };
            if !on {
                continue;
            }
            let (low, high) = if i == 5 && model.age == Age::Other { (0x93, 0x94) } else { (*low, *high) };
            let low = get(ports, self.index, low)?;
            // O chip conta o tempo de uma volta, e não as voltas.
            let rpm = if model.age == Age::First {
                let divider = [dividers & 7, dividers >> 3 & 7, if dividers & 0x40 != 0 { 3 } else { 1 }][i];
                if matches!(low, 0 | 0xFF) { 0 } else { 1_350_000 / ((low as u32) << divider) }
            } else {
                match u16::from_be_bytes([get(ports, self.index, high)?, low]) {
                    0 | u16::MAX => 0,
                    count => 1_350_000 / (count as u32 * 2),
                }
            };
            out.fans.push((i + 1, rpm as f32));
            if old {
                // No automático o próprio chip decide, e não conta a ninguém.
                let control = if i < 3 { get(ports, self.index, 0x15 + i as u8)? } else { 0x80 };
                if control & 0x80 == 0 {
                    out.duty.push((i + 1, (control & 0x7F) as f32 / 1.27));
                }
            } else {
                out.duty.push((i + 1, get(ports, self.index, DUTY[i])? as f32 / 2.55));
            }
        }
        // Da quarta em diante, só vale nestes se a placa a ligou.
        let on = if model.temperatures == 6 && model.age != Age::Other { get(ports, self.index, 0x77)? } else { 0xFF };
        for i in 0..model.temperatures {
            if i < 3 || on >> (2 * (i - 3)) & 3 >= 2 {
                out.temperatures.extend(temperature(&format!("Entrada {}", i + 1), get(ports, self.index, 0x29 + i)?));
            }
        }
        out.open = Some(get(ports, self.index, 0x01)? & 0x10 != 0);
        Some(out)
    }
}

/// Todas as tensões no mesmo extremo: ninguém respondeu.
fn silent(raw: &[u8]) -> bool {
    raw.iter().all(|value| *value == 0xFF) || raw.iter().all(|value| *value == 0)
}

fn voltage(i: usize, line: &str, volts: f32) -> (String, f32, bool) {
    if line.is_empty() { (format!("Entrada {i}"), volts, false) } else { (line.to_string(), volts, true) }
}

/// Uma entrada sem sensor marca um extremo: não é temperatura.
fn temperature(place: &str, raw: u8) -> Option<(String, f32)> {
    let celsius = raw as i8;
    (celsius > 0 && celsius < 125).then(|| (place.to_string(), celsius as f32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Um chip de mentira: o modo de configuração, os dispositivos e a janela.
    #[derive(Default)]
    struct Fake {
        config: u16,
        /// O que abre o modo de configuração, e o que já foi digitado.
        key: Vec<u8>,
        typed: Vec<u8>,
        open: bool,
        chosen: u8,
        device: u8,
        /// (dispositivo, registrador); 0xFF = vale em qualquer um.
        registers: HashMap<(u8, u8), u8>,
        window: u16,
        allowed: bool,
        inner: u8,
        bank: u8,
        banked: bool,
        sensors: HashMap<(u8, u8), u8>,
        written: Vec<(u16, u8)>,
    }

    impl Ports for Fake {
        fn read(&mut self, port: u16) -> Option<u8> {
            if port == self.config + 1 {
                let found = self.registers.get(&(0xFF, self.chosen)).or(self.registers.get(&(self.device, self.chosen)));
                return Some(if self.open { found.copied().unwrap_or(0) } else { 0xFF });
            }
            (self.allowed && port == self.window + 6).then(|| self.sensors.get(&(self.bank, self.inner)).copied().unwrap_or(0xFF))
        }

        fn write(&mut self, port: u16, value: u8) -> Option<()> {
            self.written.push((port, value));
            if port == self.config {
                self.typed.push(value);
                if !self.open && self.typed.ends_with(&self.key) {
                    self.open = true;
                } else if self.open && value == 0xAA && self.banked {
                    self.open = false;
                }
                self.chosen = value;
            } else if port == self.config + 1 {
                if self.open && self.chosen == 7 {
                    self.device = value;
                } else if self.open && self.chosen == 2 && value == 2 {
                    self.open = false;
                } else if self.open {
                    self.registers.insert((0xFF, self.chosen), value);
                }
            } else if self.allowed && port == self.window + 5 {
                self.inner = value;
            } else if self.allowed && port == self.window + 6 && self.banked && self.inner == 0x4E {
                self.bank = value;
            } else {
                return None;
            }
            Some(())
        }

        fn find_windows(&mut self) -> Option<()> {
            self.allowed = self.open;
            self.open.then_some(())
        }
    }

    fn nuvoton_chip() -> Fake {
        let mut chip = Fake { config: 0x2E, key: vec![0x87, 0x87], window: 0x290, banked: true, ..Default::default() };
        chip.registers.extend([((0xFF, 0x20), 0xD4), ((0xFF, 0x21), 0x2B), ((0xFF, 0x28), 0x10), ((0x0B, 0x30), 1), ((0x0B, 0x60), 0x02), ((0x0B, 0x61), 0x90)]);
        for i in 0..15 {
            chip.sensors.insert((4, 0x80 + i), 100);
        }
        chip.sensors.extend([((4, 0x83), 206), ((4, 0xC0), 0x04), ((4, 0xC1), 0xB0), ((4, 0xC2), 0), ((4, 0xC3), 0)]);
        chip.sensors.extend([((4, 0x90), 34), ((4, 0x91), 41), ((4, 0x92), 0x80), ((4, 0x93), 127)]);
        chip.sensors.extend([((4, 0x01), 52), ((4, 0x06), 44), ((4, 0x09), 0x3D), ((4, 0x0A), 0x20), ((0, 0x01), 153), ((4, 0x5A), 0x10)]);
        chip
    }

    #[test]
    fn nuvoton_completo() {
        let mut ports = nuvoton_chip();
        let chip = Chip::find(&mut ports, 0x2E).unwrap();
        assert_eq!((chip.name, chip.index), ("Nuvoton NCT6798D", 0x295));
        // Saiu do modo de configuração e soltou a trava da janela, só ela.
        assert!(!ports.open);
        assert_eq!(ports.registers[&(0xFF, 0x28)], 0);
        ports.written.clear();
        let measures = chip.measure(&mut ports).unwrap();
        assert_eq!(measures.fans[..2], [(1, 1200.0), (2, 0.0)]);
        assert_eq!(measures.fans.len(), 7);
        assert_eq!(measures.volts[0], ("Núcleo do processador (Vcore)".into(), 0.8, true));
        assert_eq!(measures.volts[1], ("Entrada 1".into(), 0.8, false));
        // A nona, a décima e a décima primeira passam por um divisor de dentro.
        assert_eq!((measures.volts[9].1, measures.volts[10].1, measures.volts[12].1), (1.6, 1.6, 0.8));
        assert_eq!((measures.duty[0], measures.duty[6], measures.open), ((1, 60.0), (7, 100.0), Some(true)));
        assert!((measures.volts[3].1 - 3.296).abs() < 0.001);
        assert_eq!(measures.temperatures, [
            ("Placa-mãe".into(), 34.0),
            ("Processador (soquete)".into(), 41.0),
            ("Chipset (informado ao chip)".into(), 52.0),
            ("Memória, encaixe 2".into(), 44.0),
            ("Processador (medida dele mesmo)".into(), 61.125),
        ]);
        // Ao ler, o único dado gravado é a escolha do banco.
        assert_eq!(ports.written.iter().filter(|(port, _)| *port == 0x296).map(|(_, value)| *value).collect::<Vec<_>>(), [4, 0, 0xA, 0xB, 4]);
    }

    #[test]
    fn ite_completo() {
        let mut ports = Fake { config: 0x2E, key: vec![0x87, 0x01, 0x55, 0x55], window: 0xA30, ..Default::default() };
        ports.registers.extend([((0xFF, 0x20), 0x86), ((0xFF, 0x21), 0x86), ((4, 0x30), 1), ((4, 0x60), 0x0A), ((4, 0x61), 0x30)]);
        for register in (0x20..0x29).chain([0x2F]) {
            ports.sensors.insert((0, register), 100);
        }
        ports.sensors.extend([((0, 0x13), 0x30), ((0, 0x0C), 0x10), ((0, 0x0D), 0xA3), ((0, 0x18), 0x02), ((0, 0x0E), 0xFF), ((0, 0x19), 0xFF)]);
        ports.sensors.extend([((0, 0x80), 0x51), ((0, 0x81), 0x01), ((0, 0x29), 38), ((0, 0x2A), 0x80), ((0, 0x2B), 45)]);
        ports.sensors.extend([((0, 0x77), 0b10_00_11), ((0, 0x2C), 51), ((0, 0x2D), 52), ((0, 0x2E), 53), ((0, 0x63), 102), ((0, 0x01), 0)]);
        let chip = Chip::find(&mut ports, 0x2E).unwrap();
        assert_eq!(chip.name, "ITE IT8686E");
        assert!(!ports.open);
        let measures = chip.measure(&mut ports).unwrap();
        assert_eq!(measures.fans, [(1, 1000.0), (2, 0.0), (4, 2002.0)]);
        assert_eq!(measures.volts.len(), 10);
        assert_eq!((measures.volts[0].1, measures.volts[8].1), (1.2, 2.4));
        assert_eq!(measures.temperatures, [("Entrada 1".into(), 38.0), ("Entrada 3".into(), 45.0), ("Entrada 4".into(), 51.0), ("Entrada 6".into(), 53.0)]);
        assert_eq!((measures.duty.len(), measures.duty[0], measures.open), (3, (1, 40.0), Some(false)));
    }

    #[test]
    fn ite_dos_primeiros() {
        let mut ports = Fake { config: 0x2E, key: vec![0x87, 0x01, 0x55, 0x55], window: 0x290, ..Default::default() };
        ports.registers.extend([((0xFF, 0x20), 0x87), ((0xFF, 0x21), 0x12), ((4, 0x30), 1), ((4, 0x60), 0x02), ((4, 0x61), 0x90)]);
        for register in 0x20..0x29 {
            ports.sensors.insert((0, register), 100);
        }
        // Três contadores de um byte, com os divisores 8, 2 e 8; a terceira no automático.
        ports.sensors.extend([((0, 0x13), 0x70), ((0, 0x0B), 0b100_1011), ((0, 0x0D), 150), ((0, 0x0E), 255), ((0, 0x0F), 169)]);
        ports.sensors.extend([((0, 0x15), 127), ((0, 0x16), 0), ((0, 0x17), 0x80), ((0, 0x29), 30), ((0, 0x01), 0x10)]);
        let chip = Chip::find(&mut ports, 0x2E).unwrap();
        let measures = chip.measure(&mut ports).unwrap();
        assert_eq!((chip.name, measures.volts.len(), measures.volts[8].1), ("ITE IT8712F", 9, 1.6));
        assert_eq!(measures.fans, [(1, 1125.0), (2, 0.0), (3, 998.0)]);
        assert_eq!(measures.duty, [(1, 100.0), (2, 0.0)]);
        assert_eq!(measures.open, Some(true));
    }

    #[test]
    fn fintek_completo() {
        let mut ports = Fake { config: 0x4E, key: vec![0x87, 0x87], window: 0xA00, banked: true, ..Default::default() };
        ports.registers.extend([((0xFF, 0x20), 0x05), ((0xFF, 0x21), 0x41), ((0xFF, 0x23), 0x19), ((0xFF, 0x24), 0x34)]);
        ports.registers.extend([((4, 0x30), 1), ((4, 0x60), 0x0A), ((4, 0x61), 0x00)]);
        for register in 0x20..0x29 {
            ports.sensors.insert((0, register), 100);
        }
        ports.sensors.extend([((0, 0xA0), 0x05), ((0, 0xA1), 0xDC), ((0, 0xA3), 255), ((0, 0xB0), 0x0F), ((0, 0xB1), 0xFF), ((0, 0xB3), 0)]);
        ports.sensors.extend([((0, 0x70), 99), ((0, 0x72), 42), ((0, 0x74), 0x80), ((0, 0x76), 37)]);
        let chip = Chip::find(&mut ports, 0x4E).unwrap();
        assert_eq!((chip.name, chip.index, ports.open), ("Fintek F71882FG", 0xA05, false));
        ports.written.clear();
        let measures = chip.measure(&mut ports).unwrap();
        assert_eq!(measures.fans[..2], [(1, 1000.0), (2, 0.0)]);
        assert_eq!(measures.duty[..2], [(1, 100.0), (2, 0.0)]);
        assert_eq!((&measures.volts[0], &measures.volts[2]), (&("3VCC".into(), 1.6, true), &("Entrada 2".into(), 0.8, false)));
        assert_eq!(measures.temperatures, [("Entrada 1".into(), 42.0), ("Entrada 3".into(), 37.0)]);
        assert!(ports.written.iter().all(|(port, _)| *port == 0xA05));
        // Sem a ficha da Fintek, o número é de outra marca.
        ports.registers.insert((0xFF, 0x23), 0);
        assert_eq!(Chip::find(&mut ports, 0x4E), None);
    }

    #[test]
    fn winbond_antigos() {
        let mut ports = nuvoton_chip();
        ports.registers.extend([((0xFF, 0x20), 0xA0), ((0xFF, 0x21), 0x25), ((0xFF, 0x28), 0)]);
        for register in 0x20..0x27 {
            ports.sensors.insert((0, register), 100);
        }
        ports.sensors.extend([((5, 0x50), 200), ((5, 0x51), 190), ((5, 0x52), 90), ((0, 0x27), 33), ((1, 0x50), 45), ((2, 0x50), 0x80)]);
        ports.sensors.extend([((0, 0x28), 150), ((0, 0x29), 0xFF), ((0, 0x2A), 0xFF), ((0, 0x3F), 0xFF), ((5, 0x53), 0xFF)]);
        ports.sensors.extend([((0, 0x47), 0x30), ((0, 0x4B), 0), ((0, 0x4C), 0), ((0, 0x59), 0), ((0, 0x5D), 0), ((0, 0x42), 0x10)]);
        let chip = Chip::find(&mut ports, 0x2E).unwrap();
        let measures = chip.measure(&mut ports).unwrap();
        assert_eq!((chip.name, measures.volts[8].1, measures.fans[0].1), ("Winbond W83627DHG", 3.04, 1125.0));
        assert_eq!(measures.temperatures, [("Placa-mãe".into(), 33.0), ("Processador (soquete)".into(), 45.0)]);
        assert_eq!((measures.open, measures.fans.len()), (Some(true), 5));
        // Os de 2001, com o modelo num byte só e um passo de 16 mV.
        ports.registers.extend([((0xFF, 0x20), 0x52), ((0xFF, 0x21), 0x41)]);
        let chip = Chip::find(&mut ports, 0x2E).unwrap();
        let measures = chip.measure(&mut ports).unwrap();
        assert_eq!((chip.name, measures.volts[0].1, measures.fans.len()), ("Winbond W83627HF", 1.6, 3));
    }

    #[test]
    fn ite_sempre_aberto_nao_e_mexido() {
        // Estes travam ao entrar ou sair do modo de configuração.
        let mut ports = Fake { config: 0x4E, open: true, window: 0xA60, ..Default::default() };
        ports.key = vec![0; 9];
        ports.registers.extend([((0xFF, 0x20), 0x87), ((0xFF, 0x21), 0x33), ((4, 0x30), 1), ((4, 0x60), 0x0A), ((4, 0x61), 0x60)]);
        assert_eq!(Chip::find(&mut ports, 0x4E).unwrap().name, "ITE IT8792E");
        assert!(ports.open);
        assert!(!ports.written.contains(&(0x4E, 0x87)));
    }

    #[test]
    fn chip_desconhecido_nao_e_mexido() {
        let mut ports = Fake { config: 0x2E, key: vec![0; 9], open: true, ..Default::default() };
        ports.registers.extend([((0xFF, 0x20), 0x12), ((0xFF, 0x21), 0x34)]);
        assert_eq!(Chip::find(&mut ports, 0x2E), None);
        // Só escolheu os dois registradores do modelo, para ler.
        assert_eq!(ports.written, [(0x2E, 0x20), (0x2E, 0x21)]);
        // Um conhecido que outro programa deixou aberto é lido, e fica aberto.
        let mut ports = nuvoton_chip();
        ports.open = true;
        assert!(Chip::find(&mut ports, 0x2E).is_some());
        assert!(ports.open);
    }

    #[test]
    fn sem_chip_ou_calado() {
        let mut ports = Fake { config: 0x2E, key: vec![0; 9], ..Default::default() };
        assert_eq!(Chip::find(&mut ports, 0x2E), None);
        // Dispositivo desligado pela placa: fica como está.
        let mut ports = nuvoton_chip();
        ports.registers.insert((0x0B, 0x30), 0);
        assert_eq!(Chip::find(&mut ports, 0x2E), None);
        assert_eq!(ports.registers[&(0x0B, 0x30)], 0);
        // Depois de uma suspensão tudo vem 0xFF: é preciso procurar de novo.
        let mut ports = nuvoton_chip();
        let chip = Chip::find(&mut ports, 0x2E).unwrap();
        ports.sensors.clear();
        assert_eq!(chip.measure(&mut ports), None);
    }
}
