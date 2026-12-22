//! O chip de sensores da placa-mãe ("Super I/O"): ventoinhas, tensões e
//! temperaturas, nos Nuvoton (NCT6779 em diante) e ITE (IT8721 em diante) das
//! placas de desktop. Os registradores são os dos manuais dos chips.
//!
//! Só lê. Escreve apenas o que a leitura exige: a sequência que abre o modo de
//! configuração, a escolha do registrador e do banco e, nos Nuvoton que o
//! travam, o bit que libera a janela de leitura. Nada de rotação de ventoinha
//! nem de limites. Fala com as portas por `Ports`, para os testes simularem o
//! chip.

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
    /// Quantas ventoinhas o modelo mede.
    Nuvoton { fans: usize },
    Ite {
        /// Milivolts de cada passo do conversor.
        step: f32,
        /// Até quantas ventoinhas.
        fans: usize,
        /// Tem a entrada interna de 3,3 V analógicos (a décima)?
        analog: bool,
        /// Entrar ou sair do modo de configuração trava alguns modelos.
        stay: bool,
    },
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
    /// (nome, volts, é uma linha conhecida e não uma entrada qualquer).
    pub volts: Vec<(String, f32, bool)>,
    pub temperatures: Vec<(String, f32)>,
}

fn nuvoton(id: u16) -> Option<(&'static str, Family, bool)> {
    let (name, fans, locks) = match id & 0xFFF8 {
        0xC560 => ("Nuvoton NCT6779D", 5, false),
        0xC800 => ("Nuvoton NCT6791D", 6, true),
        0xC910 => ("Nuvoton NCT6792D", 6, true),
        0xD120 => ("Nuvoton NCT6793D", 6, true),
        0xD350 => ("Nuvoton NCT6795D", 6, true),
        0xD420 => ("Nuvoton NCT6796D", 7, true),
        0xD450 => ("Nuvoton NCT6797D", 7, true),
        0xD428 => ("Nuvoton NCT6798D", 7, true),
        0xD800 => ("Nuvoton NCT6799D", 7, true),
        _ => return None,
    };
    Some((name, Family::Nuvoton { fans }, locks))
}

fn ite(id: u16) -> Option<(&'static str, Family)> {
    let chip = |name, step, fans, analog, stay| Some((name, Family::Ite { step, fans, analog, stay }));
    match id {
        0x8603 | 0x8623 => chip("ITE IT8603E", 12.0, 3, true, false),
        0x8607 => chip("ITE IT8607E", 12.0, 3, true, false),
        0x8613 => chip("ITE IT8613E", 11.0, 5, true, false),
        0x8620 => chip("ITE IT8620E", 12.0, 6, false, false),
        0x8622 => chip("ITE IT8622E", 12.0, 5, true, false),
        0x8628 => chip("ITE IT8628E", 12.0, 6, false, false),
        0x8686 => chip("ITE IT8686E", 12.0, 6, true, false),
        0x8689 => chip("ITE IT8689E", 12.0, 6, true, false),
        0x8695 => chip("ITE IT87952E", 10.9, 3, false, true),
        0x8721 => chip("ITE IT8721F", 12.0, 5, false, false),
        0x8728 => chip("ITE IT8728F", 12.0, 5, false, false),
        0x8732 => chip("ITE IT8732F", 10.9, 4, false, false),
        0x8733 => chip("ITE IT8792E", 10.9, 3, false, true),
        0x8771 => chip("ITE IT8771E", 12.0, 3, false, false),
        0x8772 => chip("ITE IT8772E", 12.0, 3, false, false),
        0x8786 => chip("ITE IT8786E", 12.0, 3, false, false),
        0x8790 => chip("ITE IT8790E", 12.0, 3, false, true),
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
        if let Some((name, family, locks)) = nuvoton(id) {
            return Self::open(ports, config, name, family, 0x0B, locks);
        }
        // Fechado (ou ausente) ele responde 0xFFFF. Qualquer outra coisa é um
        // chip desconhecido, já aberto: não se mexe nele.
        if id != 0xFFFF {
            return None;
        }
        type_all(ports, config, &[0x87, 0x87])?;
        if let Some((name, family, locks)) = word(ports, config, CHIP_ID).and_then(nuvoton) {
            let chip = Self::open(ports, config, name, family, 0x0B, locks);
            ports.write(config, 0xAA)?;
            return chip;
        }
        ports.write(config, 0xAA)?;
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

    fn open_ite(ports: &mut impl Ports, config: u16, (name, family): (&'static str, Family)) -> Option<Self> {
        let chip = Self::open(ports, config, name, family, 0x04, false);
        if !matches!(family, Family::Ite { stay: true, .. }) {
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
            Family::Nuvoton { fans } => self.measure_nuvoton(ports, fans),
            Family::Ite { step, fans, analog, .. } => self.measure_ite(ports, step, fans, analog),
        }
    }

    fn measure_nuvoton(&self, ports: &mut impl Ports, fans: usize) -> Option<Measures> {
        const FANS: [u8; 7] = [0xC0, 0xC2, 0xC4, 0xC6, 0xC8, 0xCA, 0xCE];
        const LINES: [&str; 15] = ["Núcleo do processador (Vcore)", "", "AVCC", "3VCC", "", "", "", "3VSB", "Bateria da placa (VBAT)", "VTT", "", "", "", "", ""];
        const PLACES: [&str; 6] = ["Placa-mãe", "Processador (soquete)", "Entrada auxiliar 1", "Entrada auxiliar 2", "Entrada auxiliar 3", "Entrada auxiliar 4"];
        // Tudo o que se lê fica no banco 4.
        set(ports, self.index, 0x4E, 0x04)?;
        let mut raw = [0u8; 15];
        for (i, value) in raw.iter_mut().enumerate() {
            *value = get(ports, self.index, 0x80 + i as u8)?;
        }
        if silent(&raw) {
            return None;
        }
        let mut out = Measures::default();
        for (i, (value, line)) in raw.iter().zip(LINES).enumerate() {
            // As linhas de 3,3 V passam por um divisor dentro do chip.
            let step = if matches!(i, 2 | 3 | 7 | 8) { 16.0 } else { 8.0 };
            out.volts.push(voltage(i, line, *value as f32 * step / 1000.0));
        }
        for (i, register) in FANS.iter().take(fans).enumerate() {
            let rpm = word(ports, self.index, *register)?;
            out.fans.push((i + 1, if rpm == u16::MAX { 0.0 } else { rpm as f32 }));
        }
        for (i, place) in PLACES.iter().enumerate() {
            out.temperatures.extend(temperature(place, get(ports, self.index, 0x90 + i as u8)?));
        }
        Some(out)
    }

    fn measure_ite(&self, ports: &mut impl Ports, step: f32, fans: usize, analog: bool) -> Option<Measures> {
        const VOLTS: [u8; 10] = [0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2F];
        const FANS: [(u8, u8); 6] = [(0x0D, 0x18), (0x0E, 0x19), (0x0F, 0x1A), (0x80, 0x81), (0x82, 0x83), (0x4C, 0x4D)];
        const PLACES: [&str; 3] = ["Entrada 1", "Entrada 2", "Entrada 3"];
        let mut raw = Vec::new();
        for register in VOLTS.iter().take(if analog { 10 } else { 9 }) {
            raw.push(get(ports, self.index, *register)?);
        }
        if silent(&raw) {
            return None;
        }
        let mut out = Measures::default();
        for (i, value) in raw.iter().enumerate() {
            let line = match i {
                7 => "3VSB",
                8 => "Bateria da placa (VBAT)",
                9 => "AVCC",
                _ => "",
            };
            let scale = if line.is_empty() { 1.0 } else { 2.0 };
            out.volts.push(voltage(i, line, *value as f32 * step * scale / 1000.0));
        }
        let (main, extra) = (get(ports, self.index, 0x13)?, get(ports, self.index, 0x0C)?);
        // O primeiro da família ainda podia contar em 8 bits, noutra escala.
        let narrow = self.name.ends_with("IT8721F");
        for (i, (low, high)) in FANS.iter().take(fans).enumerate() {
            let on = match i {
                0..=2 => main & (0x10 << i) != 0 && !(narrow && extra & (1 << i) == 0),
                3 => extra & 0x10 != 0,
                4 => extra & 0x20 != 0,
                _ => extra & 0x04 != 0,
            };
            if on {
                let count = u16::from_be_bytes([get(ports, self.index, *high)?, get(ports, self.index, *low)?]);
                // O chip conta o tempo de uma volta, e não as voltas.
                out.fans.push((i + 1, if count == 0 || count == u16::MAX { 0.0 } else { (1_350_000 / (count as u32 * 2)) as f32 }));
            }
        }
        for (i, place) in PLACES.iter().enumerate() {
            out.temperatures.extend(temperature(place, get(ports, self.index, 0x29 + i as u8)?));
        }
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
        assert!((measures.volts[3].1 - 3.296).abs() < 0.001);
        assert_eq!(measures.temperatures, [("Placa-mãe".into(), 34.0), ("Processador (soquete)".into(), 41.0)]);
        // Ao ler, o único dado gravado é a escolha do banco.
        assert_eq!(ports.written.iter().filter(|(port, _)| *port == 0x296).collect::<Vec<_>>(), [&(0x296, 4)]);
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
        let chip = Chip::find(&mut ports, 0x2E).unwrap();
        assert_eq!(chip.name, "ITE IT8686E");
        assert!(!ports.open);
        let measures = chip.measure(&mut ports).unwrap();
        assert_eq!(measures.fans, [(1, 1000.0), (2, 0.0), (4, 2002.0)]);
        assert_eq!(measures.volts.len(), 10);
        assert_eq!((measures.volts[0].1, measures.volts[8].1), (1.2, 2.4));
        assert_eq!(measures.temperatures, [("Entrada 1".into(), 38.0), ("Entrada 3".into(), 45.0)]);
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
