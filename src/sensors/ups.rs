//! O que um no-break ligado pelo USB conta de si além da carga da bateria: quanto da capacidade
//! dele está em uso, a tensão da tomada e a que ele entrega. Vem da página de energia da norma dos
//! dispositivos USB (0x84), por relatórios que só se leem.

use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidD_FreePreparsedData, HidD_GetFeature, HidD_GetPreparsedData, HidP_Feature, HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps, PHIDP_PREPARSED_DATA,
};

use super::*;

const HID_INTERFACE: GUID = GUID::from_u128(0x4D1E55B2_F16F_11CF_88CB_001111000030);
const POWER_PAGE: u16 = 0x84;
/// O aparelho inteiro (na página dele) e os que ele junta.
const UPS: u16 = 0x04;
const INPUT: u16 = 0x1A;
const OUTPUT: u16 = 0x1C;
const BATTERIES: [u16; 2] = [0x10, 0x12];
const OVERLOAD: u16 = 0x65;

const EVERY: Duration = Duration::from_secs(10);

/// Um valor que ele sabe dizer: onde está e em que unidade.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Field {
    usage: u16,
    /// De que parte é: a entrada, a saída, a bateria (0 = não diz).
    part: u16,
    collection: u16,
    report: u8,
    units: u32,
    exponent: u32,
}

impl Field {
    /// O número na unidade de sempre. A norma dá a potência de dez em quatro bits, e as unidades em
    /// centímetros e gramas: volts e watts saem de lá sete casas adiante. Quem não diz a unidade
    /// manda o número pronto.
    fn value(&self, raw: u32) -> Option<f32> {
        let exponent = match self.exponent & 0xF {
            positive @ 0..=7 => positive as i32,
            negative => negative as i32 - 16,
        };
        let shift = match (self.usage, self.units) {
            (_, 0) => 0,
            (0x30 | 0x40, 0x00F0_D121) | (0x33 | 0x34, 0xD121) => exponent - 7,
            (0x32, 0xF001) | (0x36, 0x1_0001) | (0x35, _) => exponent,
            // Uma unidade que não é a que se espera: o número não seria este.
            _ => return None,
        };
        let value = raw as f64 * 10f64.powi(shift);
        let value = if self.usage == 0x36 { value - 273.15 } else { value } as f32;
        let sane = match self.usage {
            0x30 | 0x40 => 0.0..600.0,
            0x32 => 1.0..500.0,
            0x35 => 0.0..256.0,
            0x36 => 1.0..120.0,
            _ => 0.0..100_000.0,
        };
        sane.contains(&value).then_some(value)
    }

    fn reading(&self, raw: u32) -> Option<Reading> {
        let value = self.value(raw)?;
        let battery = BATTERIES.contains(&self.part);
        Some(match (self.usage, self.part) {
            (0x35, _) => number("Uso do no-break", Kind::Percent, value, "quanto da capacidade dele os aparelhos ligados pedem").limited(Some(100.0), Alarm::Maker),
            (0x30, INPUT) => number("Tensão da tomada", Kind::Voltage, value, "a que chega ao no-break"),
            (0x30, OUTPUT) => number("Tensão de saída", Kind::Voltage, value, "a que o no-break entrega"),
            (0x30, _) if battery => number("Tensão das baterias", Kind::Voltage, value, ""),
            (0x40, INPUT) => number("Tensão da tomada, prevista", Kind::Voltage, value, "para a qual ele foi feito ou ajustado"),
            (0x40, OUTPUT) => number("Tensão de saída, prevista", Kind::Voltage, value, "para a qual ele foi feito ou ajustado"),
            (0x40, _) if battery => number("Tensão das baterias, prevista", Kind::Voltage, value, "para a qual ele foi feito ou ajustado"),
            (0x32, INPUT) => words("Frequência da tomada", Kind::Health, format!("{value:.1} Hz").replace('.', ","), ""),
            (0x32, OUTPUT) => words("Frequência de saída", Kind::Health, format!("{value:.1} Hz").replace('.', ","), ""),
            (0x34, _) => number("Consumo dos aparelhos ligados", Kind::Power, value, "medido pelo no-break"),
            (0x36, _) => number("No-break", Kind::Temperature, value, ""),
            _ => return None,
        })
    }
}

/// Um no-break que já se sabe ler.
struct Ups {
    path: String,
    handle: Handle,
    shape: Shape,
    fields: Vec<Field>,
    room: usize,
}

/// A descrição dos relatórios, que o Windows aloca e quer de volta.
struct Shape(PHIDP_PREPARSED_DATA);

impl Drop for Shape {
    fn drop(&mut self) {
        // SAFETY: veio de `HidD_GetPreparsedData` e só é devolvida aqui.
        let _ = unsafe { HidD_FreePreparsedData(self.0) };
    }
}

impl Ups {
    fn open(path: &str) -> Option<Self> {
        // Sem pedir leitura nem gravação: basta para os relatórios, e não atrapalha quem o usa.
        let handle = Handle::open(path, 0)?;
        unsafe {
            let mut shape = PHIDP_PREPARSED_DATA::default();
            if HidD_GetPreparsedData(handle.raw(), &mut shape) == 0 {
                return None;
            }
            let shape = Shape(shape);
            let mut caps = HIDP_CAPS::default();
            if HidP_GetCaps(shape.0, &mut caps) != HIDP_STATUS_SUCCESS || (caps.UsagePage, caps.Usage) != (POWER_PAGE, UPS) {
                return None;
            }
            let mut count = caps.NumberFeatureValueCaps;
            let mut values = vec![HIDP_VALUE_CAPS::default(); count as usize];
            if count == 0 || HidP_GetValueCaps(HidP_Feature, values.as_mut_ptr(), &mut count, shape.0) != HIDP_STATUS_SUCCESS {
                return None;
            }
            let fields = values
                .iter()
                .take(count as usize)
                .filter(|value| value.UsagePage == POWER_PAGE && value.IsRange == 0)
                .map(|value| Field { usage: value.Anonymous.NotRange.Usage, part: if value.LinkUsagePage == POWER_PAGE { value.LinkUsage } else { 0 }, collection: value.LinkCollection, report: value.ReportID, units: value.Units, exponent: value.UnitsExp })
                .filter(|field| matches!(field.usage, 0x30 | 0x32 | 0x34..=0x36 | 0x40))
                .collect();
            Some(Self { path: path.to_string(), handle, shape, fields, room: caps.FeatureReportByteLength as usize })
        }
    }

    fn read(&self) -> Vec<Reading> {
        let mut out: Vec<Reading> = Vec::new();
        let mut reports: HashMap<u8, Option<Vec<u8>>> = HashMap::new();
        for field in &self.fields {
            let report = reports.entry(field.report).or_insert_with(|| {
                let mut data = vec![0u8; self.room.max(1)];
                data[0] = field.report;
                (unsafe { HidD_GetFeature(self.handle.raw(), data.as_mut_ptr().cast(), data.len() as u32) } != 0).then_some(data)
            });
            let Some(report) = report else { continue };
            let mut raw = 0;
            if unsafe { HidP_GetUsageValue(HidP_Feature, POWER_PAGE, Some(field.collection), field.usage, &mut raw, self.shape.0, report) } != HIDP_STATUS_SUCCESS {
                continue;
            }
            if let Some(reading) = field.reading(raw).filter(|new| !out.iter().any(|known| known.kind == new.kind && known.name == new.name)) {
                out.push(reading);
            }
        }
        // O aviso de sobrecarga é um bit, em algum dos relatórios já lidos.
        for report in reports.values_mut().flatten() {
            let (mut usages, mut count) = ([0u16; 64], 64);
            if unsafe { HidP_GetUsages(HidP_Feature, POWER_PAGE, None, usages.as_mut_ptr(), &mut count, self.shape.0, report) } == HIDP_STATUS_SUCCESS && usages[..(count as usize).min(64)].contains(&OVERLOAD) {
                out.push(words("Sobrecarga", Kind::Health, "Sim", "os aparelhos ligados pedem mais do que o no-break aguenta"));
                break;
            }
        }
        out
    }
}

#[derive(Default)]
pub struct Supplies {
    /// Os caminhos vistos da última vez: só um aparelho novo é aberto.
    paths: Vec<String>,
    known: Vec<Ups>,
    looked: Option<Instant>,
    read: Option<Instant>,
    found: Vec<(String, Vec<Reading>)>,
}

impl Supplies {
    /// Junta à bateria do no-break o que ele conta pelo USB; sem ela, ou havendo vários, cada um
    /// fica com o próprio lugar.
    pub fn join(&mut self, batteries: &mut Vec<Device>) {
        if due(self.looked, ENUMERATE_EVERY) {
            self.looked = Some(Instant::now());
            let paths = interfaces(&HID_INTERFACE);
            self.known.retain(|ups| paths.contains(&ups.path));
            for path in paths.iter().filter(|path| !self.paths.contains(path)) {
                self.known.extend(Ups::open(path));
            }
            self.paths = paths;
        }
        if due(self.read, EVERY) {
            self.read = Some(Instant::now());
            self.found = self.known.iter().map(|ups| (instance_id(&ups.path), ups.read())).filter(|(_, readings)| !readings.is_empty()).collect();
        }
        place(&self.found, batteries);
    }
}

fn place(found: &[(String, Vec<Reading>)], batteries: &mut Vec<Device>) {
    let mut own = batteries.iter_mut().filter(|battery| battery.title.starts_with("No-break"));
    if let ([(_, readings)], Some(battery), None) = (found, own.next(), own.next()) {
        return complete(battery, readings.clone());
    }
    for (index, (id, readings)) in found.iter().enumerate() {
        let title = if found.len() > 1 { format!("No-break {} (USB)", index + 1) } else { "No-break (USB)".to_string() };
        batteries.push(Device::plain(format!("ups|{}", id.to_lowercase()), title.clone(), title, Class::Battery, readings.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(usage: u16, part: u16, units: u32, exponent: u32) -> Field {
        Field { usage, part, collection: 0, report: 1, units, exponent }
    }

    #[test]
    fn unidades_da_norma() {
        // 1275 com uma casa: a potência 6 é um décimo de volt.
        assert_eq!(field(0x30, INPUT, 0x00F0_D121, 6).value(1275), Some(127.5));
        assert_eq!(field(0x30, INPUT, 0x00F0_D121, 7).value(127), Some(127.0));
        assert_eq!(field(0x30, INPUT, 0, 0).value(230), Some(230.0));
        assert_eq!(field(0x32, INPUT, 0xF001, 0xF).value(599), Some(59.9));
        assert!((field(0x36, 0, 0x1_0001, 0).value(300).unwrap() - 26.85).abs() < 0.01);
        // Uma unidade estranha, e um valor que não pode ser.
        assert_eq!((field(0x30, INPUT, 0x1234, 7).value(127), field(0x30, INPUT, 0, 0).value(12_750)), (None, None));
    }

    #[test]
    fn o_lugar_de_cada_um() {
        let readings = || vec![field(0x35, 0, 0, 0).reading(23).unwrap()];
        let mut batteries = vec![Device::plain("battery:x", "No-break", "No-break", Class::Battery, vec![number("Carga", Kind::Percent, 100.0, "")])];
        place(&[("hid\\a".into(), readings())], &mut batteries);
        assert_eq!((batteries.len(), batteries[0].readings.len()), (1, 2));
        // Sem a bateria dele, ou com dois, cada um à parte.
        let mut batteries = Vec::new();
        place(&[("HID\\A".into(), readings()), ("HID\\B".into(), readings())], &mut batteries);
        assert_eq!(batteries.iter().map(|b| (b.key.as_str(), b.title.as_str())).collect::<Vec<_>>(), [("ups|hid\\a", "No-break 1 (USB)"), ("ups|hid\\b", "No-break 2 (USB)")]);
    }

    #[test]
    fn nobreaks_desta_maquina() {
        let mut found = Vec::new();
        Supplies::default().join(&mut found);
        for device in found {
            println!("{} ({}): {:?}", device.title, device.key, device.readings);
        }
    }
}
