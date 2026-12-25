//! Os sensores que o próprio Windows entrega aos programas: luz, temperatura e
//! umidade do ambiente, pressão, presença, posição e movimento do aparelho.

use windows::Win32::Devices::Sensors::*;
use windows::Win32::Foundation::PROPERTYKEY;

use super::*;

/// Quem os lê, na thread dos sensores.
#[derive(Default)]
pub struct Ambient {
    looked: Option<Instant>,
    sensors: Vec<ISensor>,
}

impl Ambient {
    pub fn read(&mut self) -> Vec<Reading> {
        // Um sensor pode aparecer depois do logon, ou com um acessório.
        if due(self.looked, ENUMERATE_EVERY) {
            self.looked = Some(Instant::now());
            self.sensors = find().unwrap_or_default();
        }
        let mut out: Vec<Reading> = Vec::new();
        for sensor in &self.sensors {
            if unsafe { sensor.GetState() } == Ok(SENSOR_STATE_ACCESS_DENIED) {
                let name = unsafe { sensor.GetFriendlyName() }.map_or(String::new(), |name| String::from_utf16_lossy(&name));
                add(&mut out, words(name, Kind::Motion, NOT_REPORTED, "o Windows não deu permissão para ler este sensor"));
                continue;
            }
            let Ok(report) = (unsafe { sensor.GetData() }) else { continue };
            let value = |key: &PROPERTYKEY| unsafe { report.GetSensorValue(key) }.ok().and_then(|value| f64::try_from(&value).ok()).map(|value| value as f32);
            readings(&value).into_iter().for_each(|reading| add(&mut out, reading));
        }
        out
    }
}

/// Dois sensores iguais ganham número.
fn add(out: &mut Vec<Reading>, mut reading: Reading) {
    let twins = out.iter().filter(|known| known.kind == reading.kind && (known.name == reading.name || known.name.starts_with(&format!("{} (", reading.name)))).count();
    if twins > 0 {
        reading.name = format!("{} ({})", reading.name, twins + 1);
    }
    out.push(reading);
}

fn find() -> Option<Vec<ISensor>> {
    unsafe {
        // Nesta thread o COM pode já estar de pé, pelo WMI.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let manager: ISensorManager = CoCreateInstance(&SensorManager, None, CLSCTX_INPROC_SERVER).ok()?;
        let list = manager.GetSensorsByCategory(&SENSOR_CATEGORY_ALL).ok()?;
        Some((0..list.GetCount().ok()?.min(64)).filter_map(|index| list.GetAt(index).ok()).collect())
    }
}

/// O que se mostra do relatório de um sensor: o que ele não traz fica de fora.
fn readings(value: &dyn Fn(&PROPERTYKEY) -> Option<f32>) -> Vec<Reading> {
    let mut out = Vec::new();
    let mut plain = |key: &PROPERTYKEY, name: &str, kind: Kind, scale: f32, range: std::ops::RangeInclusive<f32>, detail: String| {
        out.extend(value(key).map(|v| v * scale).filter(|v| range.contains(v)).map(|v| number(name, kind, v, detail)));
    };
    let tint = value(&SENSOR_DATA_TYPE_LIGHT_TEMPERATURE_KELVIN).filter(|kelvin| (500.0..=30_000.0).contains(kelvin));
    plain(&SENSOR_DATA_TYPE_LIGHT_LEVEL_LUX, "Luminosidade", Kind::Light, 1.0, 0.0..=200_000.0, tint.map_or(String::new(), |kelvin| format!("cor da luz: {} K", thousands(kelvin as u64))));
    plain(&SENSOR_DATA_TYPE_TEMPERATURE_CELSIUS, "Ambiente", Kind::Temperature, 1.0, -60.0..=120.0, "de um sensor do Windows".to_string());
    plain(&SENSOR_DATA_TYPE_RELATIVE_HUMIDITY_PERCENT, "Umidade do ar", Kind::Humidity, 1.0, 0.0..=100.0, String::new());
    // Em bar.
    plain(&SENSOR_DATA_TYPE_ATMOSPHERIC_PRESSURE_BAR, "Pressão do ar", Kind::Pressure, 1000.0, 300.0..=1200.0, String::new());
    plain(&SENSOR_DATA_TYPE_VOLTAGE_VOLTS, "Tensão medida", Kind::Voltage, 1.0, 0.0..=1000.0, "de um sensor do Windows".to_string());
    plain(&SENSOR_DATA_TYPE_CURRENT_AMPS, "Corrente medida", Kind::Current, 1.0, 0.0..=1000.0, "de um sensor do Windows".to_string());
    plain(&SENSOR_DATA_TYPE_ELECTRICAL_POWER_WATTS, "Consumo medido", Kind::Power, 1.0, 0.0..=100_000.0, "de um sensor do Windows".to_string());
    if let Some(there) = value(&SENSOR_DATA_TYPE_HUMAN_PRESENCE) {
        out.push(words("Pessoa diante do aparelho", Kind::Motion, if there != 0.0 { "sim" } else { "não" }, ""));
    }
    let decimal = |v: f32, places: usize| format!("{v:.places$}").replace('.', ",");
    if let Some(meters) = value(&SENSOR_DATA_TYPE_HUMAN_PROXIMITY_METERS) {
        out.push(words("Distância da pessoa", Kind::Motion, format!("{} m", decimal(meters, 2)), ""));
    }
    let mut axes = |keys: [&PROPERTYKEY; 3], name: &str, unit: &str, places: usize, detail: &str| {
        if let [Some(x), Some(y), Some(z)] = keys.map(value) {
            out.push(words(name, Kind::Motion, format!("x {} · y {} · z {} {unit}", decimal(x, places), decimal(y, places), decimal(z, places)), detail));
        }
    };
    axes([&SENSOR_DATA_TYPE_ACCELERATION_X_G, &SENSOR_DATA_TYPE_ACCELERATION_Y_G, &SENSOR_DATA_TYPE_ACCELERATION_Z_G], "Aceleração", "g", 2, "parado, sobra só a gravidade: 1 g para baixo");
    axes(
        [&SENSOR_DATA_TYPE_ANGULAR_VELOCITY_X_DEGREES_PER_SECOND, &SENSOR_DATA_TYPE_ANGULAR_VELOCITY_Y_DEGREES_PER_SECOND, &SENSOR_DATA_TYPE_ANGULAR_VELOCITY_Z_DEGREES_PER_SECOND],
        "Giro",
        "°/s",
        1,
        "",
    );
    axes([&SENSOR_DATA_TYPE_TILT_X_DEGREES, &SENSOR_DATA_TYPE_TILT_Y_DEGREES, &SENSOR_DATA_TYPE_TILT_Z_DEGREES], "Inclinação", "°", 1, "");
    axes(
        [&SENSOR_DATA_TYPE_MAGNETIC_FIELD_STRENGTH_X_MILLIGAUSS, &SENSOR_DATA_TYPE_MAGNETIC_FIELD_STRENGTH_Y_MILLIGAUSS, &SENSOR_DATA_TYPE_MAGNETIC_FIELD_STRENGTH_Z_MILLIGAUSS],
        "Campo magnético",
        "mG",
        0,
        "",
    );
    let heading = [&SENSOR_DATA_TYPE_MAGNETIC_HEADING_COMPENSATED_TRUE_NORTH_DEGREES, &SENSOR_DATA_TYPE_MAGNETIC_HEADING_COMPENSATED_MAGNETIC_NORTH_DEGREES, &SENSOR_DATA_TYPE_MAGNETIC_HEADING_MAGNETIC_NORTH_DEGREES];
    if let Some(degrees) = heading.into_iter().find_map(value) {
        out.push(words("Bússola", Kind::Motion, format!("{}°", decimal(degrees.rem_euclid(360.0), 0)), "0° = norte, 90° = leste"));
    }
    if let Some(position) = value(&SENSOR_DATA_TYPE_SIMPLE_DEVICE_ORIENTATION).and_then(|v| ["em pé", "girado 90°", "girado 180°", "girado 270°", "com a tela para cima", "com a tela para baixo"].get(v as usize)) {
        out.push(words("Posição do aparelho", Kind::Motion, *position, ""));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relatorio_do_windows() {
        let light = |key: &PROPERTYKEY| match *key {
            SENSOR_DATA_TYPE_LIGHT_LEVEL_LUX => Some(320.0),
            SENSOR_DATA_TYPE_LIGHT_TEMPERATURE_KELVIN => Some(5600.0),
            _ => None,
        };
        assert_eq!(readings(&light), [number("Luminosidade", Kind::Light, 320.0, "cor da luz: 5.600 K")]);
        let weather = |key: &PROPERTYKEY| match *key {
            SENSOR_DATA_TYPE_ATMOSPHERIC_PRESSURE_BAR => Some(1.013),
            // Impossível: fica de fora.
            SENSOR_DATA_TYPE_RELATIVE_HUMIDITY_PERCENT => Some(140.0),
            _ => None,
        };
        let out = readings(&weather);
        assert_eq!((out.len(), out[0].kind.text(1013.0)), (1, "1013 hPa".to_string()));
        let motion = |key: &PROPERTYKEY| match *key {
            SENSOR_DATA_TYPE_ACCELERATION_X_G | SENSOR_DATA_TYPE_ACCELERATION_Y_G => Some(0.0),
            SENSOR_DATA_TYPE_ACCELERATION_Z_G => Some(-1.0),
            SENSOR_DATA_TYPE_SIMPLE_DEVICE_ORIENTATION => Some(4.0),
            _ => None,
        };
        assert_eq!(readings(&motion).iter().map(|r| r.value.clone()).collect::<Vec<_>>(), [Value::Text("x 0,00 · y 0,00 · z -1,00 g".into()), Value::Text("com a tela para cima".into())]);
        assert!(readings(&|_| None).is_empty());
    }

    #[test]
    fn iguais_ganham_numero() {
        let mut out = Vec::new();
        (0..3).for_each(|_| add(&mut out, number("Luminosidade", Kind::Light, 1.0, "")));
        assert_eq!(out.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Luminosidade", "Luminosidade (2)", "Luminosidade (3)"]);
    }
}
