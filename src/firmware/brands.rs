//! As interfaces de cada marca. Uma função por interface: descobre o que existe
//! e devolve quem lê. Só se chamam métodos de leitura; o que não confere com o
//! formato esperado é recusado, nunca adivinhado.

use std::time::Duration;

use windows::core::GUID;

use super::{CPU, Firmware, GPU, Interface, MEMORY, Measures, NOT_CAPABLE, Place, Reader, SYSTEM, Seen, Slowly, source};
use crate::sensors::Kind;
use crate::wmi::{Input, Output};

const WMI: &str = "root\\wmi";
pub(super) const SECOND: Duration = Duration::from_secs(1);

/// Na ordem em que se tenta: a mais própria de cada marca primeiro.
pub(super) const INTERFACES: &[Interface] = &[
    Interface { brand: "Acer", namespace: WMI, class: "AcerGamingFunction", instance: "", makers: &[], every: SECOND, start: acer },
    Interface { brand: "ASUS", namespace: WMI, class: "AsusAtkWmi_WMNB", instance: "", makers: &[], every: SECOND, start: asus },
    Interface { brand: "Dell", namespace: WMI, class: "AWCCWmiMethodFunction", instance: "", makers: &[], every: SECOND, start: alienware },
    Interface { brand: "Dell", namespace: WMI, class: "DDVWmiMethodFunction", instance: "", makers: &[], every: Duration::from_secs(2), start: dell },
    Interface { brand: "Gigabyte", namespace: WMI, class: "GB_WMIACPI_Get", instance: "", makers: &[], every: SECOND, start: gigabyte },
    // Os BIOS da HP param a máquina por um instante para responder.
    Interface { brand: "HP", namespace: "root\\HP\\InstrumentedBIOS", class: "HPBIOS_BIOSNumericSensor", instance: "", makers: &[], every: Duration::from_secs(10), start: hp_office },
    Interface { brand: "HP", namespace: WMI, class: "hpqBIntM", instance: "", makers: &[], every: Duration::from_secs(3), start: hp_gaming },
    // Sem ventoinha nenhuma, o que o BIOS disser ainda serve.
    Interface { brand: "HP", namespace: "root\\HP\\InstrumentedBIOS", class: "HPBIOS_BIOSNumericSensor", instance: "", makers: &[], every: Duration::from_secs(10), start: hp_rest },
    // A Honor era da Huawei, e o firmware continua o mesmo.
    Interface { brand: "Huawei", namespace: WMI, class: "OemWMIMethod", instance: "HWMI", makers: &["huawei"], every: Duration::from_secs(2), start: |firmware| huawei(firmware, "Huawei") },
    Interface { brand: "Honor", namespace: WMI, class: "OemWMIMethod", instance: "HWMI", makers: &["honor"], every: Duration::from_secs(2), start: |firmware| huawei(firmware, "Honor") },
    Interface { brand: "Lenovo", namespace: WMI, class: "LENOVO_OTHER_METHOD", instance: "", makers: &[], every: SECOND, start: lenovo },
    Interface { brand: "Lenovo", namespace: WMI, class: "LENOVO_FAN_METHOD", instance: "", makers: &[], every: SECOND, start: lenovo_older },
    Interface { brand: "MSI", namespace: WMI, class: "MSI_ACPI", instance: "", makers: &[], every: Duration::from_secs(2), start: msi },
    Interface { brand: "Clevo", namespace: WMI, class: "CLEVO_GET", instance: "", makers: &[], every: Duration::from_secs(2), start: clevo },
    Interface { brand: "Quanta", namespace: WMI, class: "RW_GMWMI", instance: "", makers: &[], every: Duration::from_secs(2), start: quanta },
    Interface { brand: "Xiaomi", namespace: WMI, class: "MICommonInterface", instance: "", makers: &["xiaomi", "timi"], every: Duration::from_secs(2), start: |firmware| tongfang(firmware, "Xiaomi") },
    Interface { brand: "Tongfang", namespace: WMI, class: "MICommonInterface", instance: "", makers: &[], every: Duration::from_secs(2), start: |firmware| tongfang(firmware, "Tongfang") },
    // As placas de mesa. Quanto mais se pergunta, maior a chance de o defeito de
    // alguns BIOS aparecer: por isso, devagar.
    Interface { brand: "ASUS", namespace: WMI, class: RISKY, instance: "", makers: &["asus"], every: Duration::from_secs(10), start: asus_board },
    // O nome desta classe veio de um exemplo da Microsoft: noutras marcas ela
    // pode fazer qualquer coisa.
    Interface { brand: "Tongfang", namespace: WMI, class: "AcpiTest_MULong", instance: "", makers: UNIWILL_MAKERS, every: Duration::from_secs(2), start: uniwill },
];

/// A classe que só se lê com a autorização de quem usa.
pub(super) const RISKY: &str = "ASUSHW";

/// Quem vende os notebooks da Uniwill/Tongfang.
const UNIWILL_MAKERS: &[&str] = &["uniwill", "tongfang", "tuxedo", "schenker", "xmg", "mechrevo", "eluktronics", "avell", "machenike", "pcspecialist"];

pub(super) fn nothing<T>() -> Result<T, String> {
    Err(NOT_CAPABLE.to_string())
}

/// Tudo certo se alguma pergunta teve resposta; senão, o último erro.
#[derive(Default)]
pub(super) struct Round {
    pub(super) out: Measures,
    answered: bool,
    error: Option<String>,
}

impl Round {
    pub(super) fn take<T>(&mut self, answer: Result<T, String>) -> Option<T> {
        match answer {
            Ok(value) => {
                self.answered = true;
                Some(value)
            }
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    pub(super) fn done(self) -> Result<Measures, String> {
        if self.answered { Ok(self.out) } else { Err(self.error.unwrap_or_else(|| NOT_CAPABLE.to_string())) }
    }
}

fn field<'a>(row: &'a [(String, String)], name: &str) -> Option<&'a str> {
    row.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

fn field_number(row: &[(String, String)], name: &str) -> Option<i64> {
    field(row, name)?.parse().ok()
}

// --- Acer: Nitro e Predator ------------------------------------------------------------------

/// A pergunta 0 lista os sensores; a 1 traz o valor de um (o número dele vai no
/// segundo byte). Na resposta, o primeiro byte diz se deu certo (0); o valor vem
/// nos dois seguintes e a lista, um bit para cada, nos outros dois.
fn acer(firmware: &dyn Firmware) -> Result<Reader, String> {
    const FANS: [(u32, Place); 2] = [(2, Place::Cpu), (6, Place::Gpu)];
    const TEMPERATURES: [(u32, &str); 3] = [(1, CPU), (10, GPU), (3, SYSTEM)];
    fn ask(firmware: &dyn Firmware, question: u32) -> Result<u64, String> {
        let raw = firmware.number("GetGamingSysInfo", &[("gmInput", Input::Number(question as u64))], "gmOutput")?;
        if raw & 0xFF == 0 { Ok(raw >> 8) } else { Err(format!("{:02X}", raw & 0xFF)) }
    }
    /// A força, em %, por outra pergunta, em que a segunda ventoinha é a quarta.
    fn duty(firmware: &dyn Firmware, place: Place) -> Result<f32, String> {
        let fan = if place == Place::Cpu { 1 } else { 4 };
        let raw = firmware.number("GetGamingFanSpeed", &[("gmInput", Input::Number(fan))], "gmOutput")?;
        if raw & 0xFF == 0 { Ok((raw >> 8 & 0xFF) as f32) } else { nothing() }
    }
    let mut seen = Seen(ask(firmware, 0).map_or(0, |listed| (listed >> 16) as u16 as u32));
    let mut battery = Slowly::new(10);
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        let value = |round: &mut Round, sensor: u32| round.take(ask(firmware, 1 | sensor << 8)).map(|value| value as u16 as f32);
        for (sensor, place) in FANS {
            if let Some(rpm) = value(&mut round, sensor).and_then(|rpm| seen.rpm(sensor as usize - 1, rpm)) {
                round.out.fan(place, sensor as usize, rpm, &source("Acer"));
                if let Ok(percent) = duty(firmware, place) {
                    round.out.duty(percent, &source("Acer"));
                }
            }
        }
        for (sensor, name) in TEMPERATURES {
            if let Some(celsius) = value(&mut round, sensor) {
                let detail = if name == SYSTEM { "firmware da Acer; em alguns modelos este não acompanha o uso".to_string() } else { source("Acer") };
                round.out.temperature(name, celsius, &detail);
            }
        }
        battery.read(&mut round.out, |out| {
            if let Ok(celsius) = acer_battery(firmware) {
                out.battery_temperature(celsius, &source("Acer"));
            }
        });
        round.done()
    }))
}

/// A temperatura da bateria, que não é só dos Nitro e Predator. Em décimos de
/// kelvin; o pedido leva o que se quer e o número da bateria.
pub(super) fn acer_battery(firmware: &dyn Firmware) -> Result<f32, String> {
    const INTERFACE: GUID = GUID::from_u128(0x79772ec5_04b1_4bfd_843c_61e7f77b6cc9);
    const INFORMATION: u32 = 19;
    let answer = firmware.block(&INTERFACE, INFORMATION, &[8, 0, 0, 0, 1, 0, 0, 0])?;
    let celsius = if answer.len() < 4 { return nothing() } else { (crate::sensors::u32_at(&answer, 0) as f32 - 2731.0) / 10.0 };
    if (1.0..=100.0).contains(&celsius) { Ok(celsius) } else { nothing() }
}

/// Os demais modelos da Acer: só a bateria.
pub(super) fn acer_others(firmware: &dyn Firmware) -> Result<Reader, String> {
    acer_battery(firmware)?;
    Ok(Box::new(|firmware| {
        let mut out = Measures::default();
        out.battery_temperature(acer_battery(firmware)?, &source("Acer"));
        Ok(out)
    }))
}

// --- ASUS -------------------------------------------------------------------------------------

/// O valor de um dispositivo: um bit diz que ele existe, e as ventoinhas vêm em
/// centenas de RPM.
pub(super) fn asus(firmware: &dyn Firmware) -> Result<Reader, String> {
    const FANS: [(u32, Place); 3] = [(0x0011_0013, Place::Cpu), (0x0011_0014, Place::Gpu), (0x0011_0031, Place::Other)];
    const CPU_CELSIUS: u32 = 0x0012_0094;
    /// Em alguns modelos este número é outra coisa, um ligado e desligado: só
    /// vale o que pode ser uma temperatura.
    const GPU_CELSIUS: u32 = 0x0012_0097;
    /// A potência que a bateria entrega, em centésimos.
    const DISCHARGE: u32 = 0x0012_005A;
    fn status(firmware: &dyn Firmware, device: u32) -> Result<f32, String> {
        let raw = firmware.number("DSTS", &[("Device_ID", Input::Number(device as u64))], "device_status")? as u32;
        if raw >= 0xFFFF_FFFE || raw & 0x1_0000 == 0 { nothing() } else { Ok((raw & 0xFFFF) as f32) }
    }
    let fans: Vec<_> = FANS.into_iter().filter(|(device, _)| status(firmware, *device).is_ok_and(|value| value < 200.0)).collect();
    if fans.is_empty() {
        return status(firmware, FANS[0].0).and(nothing());
    }
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for (i, (device, place)) in fans.iter().enumerate() {
            if let Some(hundreds) = round.take(status(firmware, *device)).filter(|value| *value < 200.0) {
                round.out.fan(*place, i + 1, hundreds * 100.0, &source("ASUS"));
            }
        }
        if let Ok(celsius) = status(firmware, CPU_CELSIUS) {
            round.out.temperature(CPU, celsius, &source("ASUS"));
        }
        if let Some(celsius) = status(firmware, GPU_CELSIUS).ok().filter(|celsius| (20.0..=110.0).contains(celsius)) {
            round.out.temperature(GPU, celsius, &source("ASUS"));
        }
        if let Ok(raw) = status(firmware, DISCHARGE) {
            let watts = (raw as u16 as i16 as f32 / 100.0).abs();
            round.out.battery.push(crate::sensors::number("Taxa de carga ou descarga", Kind::Power, watts, source("ASUS")));
        }
        round.done()
    }))
}

/// Placas de mesa: o firmware enumera os sensores, com nome e tipo; os valores
/// saem de uma cópia que ele só refaz quando se pede.
fn asus_board(firmware: &dyn Firmware) -> Result<Reader, String> {
    const INTERFACE: GUID = GUID::from_u128(0x466747a0_70ec_11de_8a39_0800200c9a66);
    const VERSION: u32 = 0x5057_4574;
    const COUNT: u32 = 0x5057_4572;
    const DESCRIBE: u32 = 0x5057_4543;
    const REFRESH: u32 = 0x5157_4543;
    const VALUE: u32 = 0x5257_4543;
    fn ask(firmware: &dyn Firmware, method: u32, argument: u32) -> Result<Vec<u8>, String> {
        if !super::risky() {
            return Err(super::REVOKED.to_string());
        }
        firmware.block(&INTERFACE, method, &[argument.to_le_bytes(), [0; 4]].concat())
    }
    fn number(firmware: &dyn Firmware, method: u32, argument: u32) -> Result<u32, String> {
        let raw = ask(firmware, method, argument)?;
        if raw.len() < 4 { nothing() } else { Ok(crate::sensors::u32_at(&raw, 0)) }
    }
    if number(firmware, VERSION, 0)? < 2 {
        return nothing();
    }
    let count = number(firmware, COUNT, 0)?.min(64);
    let sensors: Vec<(u32, AsusSensor)> = (0..count).filter_map(|i| Some((i, asus_sensor(&ask(firmware, DESCRIBE, i).ok()?)?))).collect();
    if sensors.is_empty() {
        return nothing();
    }
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for source in [1, 2] {
            if sensors.iter().any(|(_, sensor)| sensor.source == source) {
                ask(firmware, REFRESH, source)?;
            }
        }
        for (i, sensor) in &sensors {
            let Some(raw) = round.take(number(firmware, VALUE, *i)) else { continue };
            let raw = raw as i32 as f32;
            match sensor.kind {
                Kind::Fan if (0.0..20_000.0).contains(&raw) => round.out.fans.push((sensor.name.clone(), raw, source("ASUS"))),
                Kind::Temperature => round.out.temperature(&sensor.name, raw, &source("ASUS")),
                // Em milionésimos de volt.
                Kind::Voltage if (0.0..=100e6).contains(&raw) => round.out.other(&sensor.name, Kind::Voltage, raw / 1e6, &source("ASUS")),
                Kind::Current if (0.0..=1000.0).contains(&raw) => round.out.other(&sensor.name, Kind::Current, raw, &source("ASUS")),
                _ => {}
            }
        }
        // Retirada a autorização no meio, não sobra nada pela metade.
        if super::risky() { round.done() } else { Err(super::REVOKED.to_string()) }
    }))
}

struct AsusSensor {
    name: String,
    kind: Kind,
    /// Qual das duas cópias traz o valor.
    source: u32,
}

/// A descrição: o nome, com o tamanho em bytes antes, e quatro números (o tipo,
/// o lugar, a cópia e o formato), que começam num múltiplo de quatro.
fn asus_sensor(raw: &[u8]) -> Option<AsusSensor> {
    let length = u16::from_le_bytes([*raw.first()?, *raw.get(1)?]) as usize;
    let name: Vec<u16> = raw.get(2..2 + length)?.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).take_while(|c| *c != 0).collect();
    let name = String::from_utf16(&name).ok()?.trim().to_string();
    let numbers = raw.get((2 + length).next_multiple_of(4)..)?;
    if name.is_empty() || length % 2 != 0 || numbers.len() != 16 {
        return None;
    }
    let [kind, place, source, format] = [0, 4, 8, 12].map(|at| crate::sensors::u32_at(numbers, at));
    let kind = match kind {
        0 => Kind::Voltage,
        1 => Kind::Temperature,
        2 => Kind::Fan,
        3 => Kind::Current,
        // A vazão da água vem sem unidade.
        _ => return None,
    };
    (place <= 7 && (1..=2).contains(&source) && format <= 3).then_some(AsusSensor { name, kind, source })
}

// --- Dell --------------------------------------------------------------------------------------

/// Alienware e série G: o primeiro byte da pergunta é a operação, o segundo o
/// argumento. O firmware diz quantas ventoinhas e sensores tem, e o número de cada.
fn alienware(firmware: &dyn Firmware) -> Result<Reader, String> {
    const COUNT: u32 = 2;
    const LIST: u32 = 3;
    const CELSIUS: u32 = 4;
    const RPM: u32 = 5;
    const PERCENT: u32 = 6;
    const TOP: u32 = 9;
    fn ask(firmware: &dyn Firmware, operation: u32, argument: u32) -> Result<u32, String> {
        let raw = firmware.number("Thermal_Information", &[("arg2", Input::Number((operation | argument << 8) as u64))], "argr")? as u32;
        if raw >= 0xFFFF_FFFE { Err(format!("0x{raw:08X}")) } else { Ok(raw) }
    }
    let count = ask(firmware, COUNT, 0)?;
    let (fans, sensors) = ((count & 0xFF).min(16), (count >> 8 & 0xFF).min(16));
    if fans == 0 {
        return nothing();
    }
    let list = |from: u32, to: u32| (from..to).filter_map(|i| Some(ask(firmware, LIST, i).ok()? & 0xFF)).collect::<Vec<u32>>();
    let (fans, sensors) = (list(0, fans), list(fans, fans + sensors));
    let fans: Vec<(u32, u32)> = fans.into_iter().map(|id| (id, ask(firmware, TOP, id).unwrap_or(0))).collect();
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for (i, (id, top)) in fans.iter().enumerate() {
            let place = match id {
                0x32 | 0x3B => Place::Cpu,
                0x33 | 0x3C => Place::Gpu,
                _ => Place::Other,
            };
            if let Some(rpm) = round.take(ask(firmware, RPM, *id)).filter(|rpm| *rpm < 20_000) {
                round.out.fan(place, i + 1, rpm as f32, &source("Dell"));
                round.out.top_speed(*top as f32);
                if let Ok(percent) = ask(firmware, PERCENT, *id) {
                    round.out.duty(percent as f32, &source("Dell"));
                }
            }
        }
        for id in &sensors {
            let name = match id {
                1 => CPU,
                3 => SYSTEM,
                6 => GPU,
                other => &format!("Sensor {other}"),
            };
            if let Ok(celsius) = ask(firmware, CELSIUS, *id) {
                round.out.temperature(name, celsius as f32, &source("Dell"));
            }
        }
        round.done()
    }))
}

/// Uma tabela da Dell: entradas do mesmo tamanho e um 0xFF no fim.
fn dell_table<const N: usize>(raw: &[u8]) -> Option<Vec<[u8; N]>> {
    (raw.len() % N == 1 && raw.last() == Some(&0xFF)).then(|| raw.chunks_exact(N).filter_map(|entry| entry.try_into().ok()).collect())
}

/// Os outros notebooks da Dell, de 2020 em diante.
fn dell(firmware: &dyn Firmware) -> Result<Reader, String> {
    fn table<const N: usize>(firmware: &dyn Firmware, method: &str) -> Result<Vec<[u8; N]>, String> {
        let answer = firmware.ask(method, &[("arg2", Input::Number(0))], &["RawSize", "RawData"])?;
        let [Output::Number(size), Output::Bytes(raw)] = &answer[..] else { return nothing() };
        raw.get(..*size as usize).and_then(dell_table).filter(|table| !table.is_empty()).ok_or_else(|| NOT_CAPABLE.to_string())
    }
    let version = firmware.number("ReturnVersion", &[("arg2", Input::Number(0))], "argr")?;
    if !(2..=3).contains(&version) {
        return Err(format!("v{version}"));
    }
    table::<3>(firmware, "FanSensorInformation")?;
    let mut battery = Slowly::new(5);
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for (i, [kind, low, high]) in round.take(table::<3>(firmware, "FanSensorInformation")).unwrap_or_default().into_iter().enumerate() {
            let place = match kind {
                0 => Place::Cpu,
                2 => Place::Gpu,
                _ => Place::Other,
            };
            let rpm = u16::from_le_bytes([low, high]);
            if rpm < 20_000 {
                round.out.fan(place, i + 1, rpm as f32, &source("Dell"));
            }
        }
        // Cada uma traz junto o ponto em que o firmware a considera alta demais.
        for (i, [kind, celsius, _, top, _]) in table::<5>(firmware, "ThermalSensorInformation").unwrap_or_default().into_iter().enumerate() {
            let name = match kind {
                0x00 => CPU,
                0x11 => GPU,
                0x22 => MEMORY,
                0x44 => SYSTEM,
                0x52 => "SODIMM 1",
                0x55 => "Disco",
                0x62 => "SODIMM 2",
                0x73 => "Chipset",
                0x83 => "Carregador",
                0xBB => "SODIMM 3",
                _ => &format!("Sensor {}", i + 1),
            };
            round.out.temperature(name, celsius as i8 as f32, &source("Dell"));
            round.out.hottest(name, top as i8 as f32);
        }
        battery.read(&mut round.out, |out| {
            let ask = |method: &str| firmware.number(method, &[("arg2", Input::Number(1))], "argr").map(|raw| raw as u16);
            // Zero kelvin é quem não tem a medida, e aí as outras também não valem.
            if let Some(raw) = ask("BatteryTemperature").ok().filter(|raw| (2732..=3732).contains(raw)) {
                out.battery_temperature((raw as f32 - 2732.0) / 10.0, &source("Dell"));
                if let Ok(milliamps) = ask("BatteryCurrent") {
                    out.battery_current(milliamps as i16 as f32 / 1000.0, &source("Dell"));
                }
                if let Ok(cycles) = ask("BatteryCycleCount") {
                    out.battery_cycles(cycles);
                }
            }
        });
        round.done()
    }))
}

// --- Gigabyte, Aorus e Aero -------------------------------------------------------------------------

/// Em que ordem vêm os bytes da rotação: depende do modelo, e se descobre pelo
/// que faz sentido. Enquanto as duas ordens servirem, não se mostra nada.
#[derive(Default)]
struct Swapped(Option<bool>);

impl Swapped {
    fn rpm(&mut self, raw: u16) -> Option<f32> {
        let sound = |rpm: u16| (500..=8000).contains(&rpm);
        if raw == 0 {
            return Some(0.0);
        }
        match (sound(raw), sound(raw.swap_bytes())) {
            (true, false) => self.0 = Some(false),
            (false, true) => self.0 = Some(true),
            _ => {}
        }
        Some(if self.0? { raw.swap_bytes() } else { raw }).map(f32::from)
    }
}

fn gigabyte(firmware: &dyn Firmware) -> Result<Reader, String> {
    fn get(firmware: &dyn Firmware, method: &str) -> Result<u16, String> {
        firmware.number(method, &[], "Data").map(|value| value as u16)
    }
    /// O mesmo, pelo número: o que não está na descrição de todos os modelos.
    fn by_number(firmware: &dyn Firmware, method: u32) -> Result<u16, String> {
        const INTERFACE: GUID = GUID::from_u128(0xabbc0f6f_8ea1_11d1_00a0_c90629100000);
        match firmware.block(&INTERFACE, method, &[0; 4])?[..] {
            [low, high, ..] => Ok(u16::from_le_bytes([low, high])),
            _ => nothing(),
        }
    }
    get(firmware, "getRpm1")?;
    let (mut order, mut seen, mut battery) = (Swapped::default(), Seen::default(), Slowly::new(30));
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for (i, (method, place)) in [("getRpm1", Place::Cpu), ("getRpm2", Place::Gpu)].into_iter().enumerate() {
            if let Some(rpm) = round.take(get(firmware, method)).and_then(|raw| order.rpm(raw)).and_then(|rpm| seen.rpm(i, rpm)) {
                round.out.fan(place, i + 1, rpm, &source("Gigabyte"));
            }
        }
        // A terceira e a quarta, nos maiores.
        for (i, method) in [(2, 0xE8), (3, 0xE9)] {
            if order.0.is_some()
                && let Some(rpm) = by_number(firmware, method).ok().and_then(|raw| order.rpm(raw)).filter(|rpm| *rpm <= 8000.0).and_then(|rpm| seen.rpm(i, rpm))
            {
                round.out.fan(Place::Other, i + 1, rpm, &source("Gigabyte"));
            }
        }
        for (method, name) in [("getCpuTemp", CPU), ("getGpuTemp1", GPU)] {
            if let Ok(celsius) = get(firmware, method) {
                round.out.temperature(name, celsius as f32, &source("Gigabyte"));
            }
        }
        battery.read(&mut round.out, |out| {
            // São dois contadores, e vale o maior.
            if let Some(cycles) = [0x6E, 0x6D].into_iter().filter_map(|method| by_number(firmware, method).ok()).max() {
                out.battery_cycles(cycles);
            }
        });
        round.done()
    }))
}

// --- HP -------------------------------------------------------------------------------------------------

/// Linha empresarial: o BIOS publica cada sensor pronto, com nome e unidade.
fn hp_office(firmware: &dyn Firmware) -> Result<Reader, String> {
    if hp_sensors(firmware)?.fans.is_empty() { nothing() } else { Ok(Box::new(hp_sensors)) }
}

fn hp_rest(firmware: &dyn Firmware) -> Result<Reader, String> {
    let found = hp_sensors(firmware)?;
    if found.temperatures.is_empty() && found.others.is_empty() { nothing() } else { Ok(Box::new(hp_sensors)) }
}

fn hp_sensors(firmware: &dyn Firmware) -> Result<Measures, String> {
    let mut out = Measures::default();
    for (i, row) in firmware.rows("HPBIOS_BIOSNumericSensor")?.iter().enumerate() {
        // 12 = sem contato, 13 = perdeu a comunicação.
        let (Some(raw), Some(units)) = (field_number(row, "CurrentReading"), field_number(row, "BaseUnits")) else { continue };
        if matches!(field_number(row, "OperationalStatus"), Some(12 | 13)) {
            continue;
        }
        let value = raw as f32 * 10f32.powi(field_number(row, "UnitModifier").unwrap_or(0).clamp(-9, 9) as i32);
        let name = field(row, "Name").unwrap_or_default().trim();
        let upper = name.to_uppercase();
        let place = if upper.contains("CPU") || upper.contains("PROCESSOR") {
            Place::Cpu
        } else if upper.contains("GPU") || upper.contains("GRAPHICS") {
            Place::Gpu
        } else {
            Place::Other
        };
        // A unidade, na numeração da norma CIM.
        let other = match units {
            5 => Some((Kind::Voltage, 1000.0)),
            6 => Some((Kind::Current, 1000.0)),
            7 => Some((Kind::Power, 10_000.0)),
            13 => Some((Kind::Light, 200_000.0)),
            65 => Some((Kind::Percent, 100.0)),
            _ => None,
        };
        if let Some((kind, top)) = other {
            if value.abs() <= top && !name.is_empty() {
                out.other(name, kind, value, &source("HP"));
            }
            continue;
        }
        let celsius = match units {
            19 if (0.0..20_000.0).contains(&value) => {
                out.fan(place, i + 1, value, &if place == Place::Other { format!("{}: {name}", source("HP")) } else { source("HP") });
                continue;
            }
            2 => value,
            3 => (value - 32.0) / 1.8,
            4 => value - 273.15,
            _ => continue,
        };
        let name = match place {
            Place::Cpu => CPU,
            Place::Gpu => GPU,
            Place::Other => name,
        };
        out.temperature(name, celsius, &source("HP"));
    }
    Ok(out)
}

/// Omen e Victus. A pergunta sobre quantas ventoinhas há fica de fora: ela mexe
/// no modo de ventilação de alguns modelos.
fn hp_gaming(firmware: &dyn Firmware) -> Result<Reader, String> {
    const RPM: u64 = 0x11;
    const LEVEL: u64 = 0x2D;
    const CELSIUS: u64 = 0x23;
    fn ask(firmware: &dyn Firmware, kind: u64, method: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        let request = [
            ("Sign", Input::Bytes(b"SECU")),
            ("Command", Input::Number(0x2_0008)),
            ("CommandType", Input::Number(kind)),
            ("Size", Input::Number(data.len() as u64)),
            ("hpqBData", Input::Bytes(data)),
        ];
        let answer = firmware.ask(method, &[("InData", Input::Object("hpqBDataIn", &request))], &["OutData.rwReturnCode", "OutData.Data"])?;
        match &answer[..] {
            [Output::Number(0), Output::Bytes(bytes)] if bytes.len() >= 4 => Ok(bytes.clone()),
            [Output::Number(0), _] => nothing(),
            [Output::Number(code), _] => Err(format!("{code:02X}")),
            _ => nothing(),
        }
    }
    /// A rotação exata, onde existe; senão, em centenas.
    fn read(firmware: &dyn Firmware) -> Result<[f32; 2], String> {
        let exact = |fan: u8| ask(firmware, RPM, "hpqBIOSInt4", &[fan, 0, 0, 0]).map(|data| u16::from_be_bytes([data[2], data[3]]) as f32);
        let exact = exact(0).and_then(|cpu| Ok([cpu, exact(1)?]));
        if let Ok(rpm) = &exact
            && rpm.iter().any(|rpm| *rpm > 0.0)
        {
            return exact;
        }
        ask(firmware, LEVEL, "hpqBIOSInt128", &[0; 4]).map(|data| [data[0] as f32 * 100.0, data[1] as f32 * 100.0]).or(exact)
    }
    read(firmware)?;
    let mut seen = Seen::default();
    Ok(Box::new(move |firmware| {
        let mut out = Measures::default();
        for (i, (rpm, place)) in read(firmware)?.into_iter().zip([Place::Cpu, Place::Gpu]).enumerate() {
            if let Some(rpm) = seen.rpm(i, rpm) {
                out.fan(place, i + 1, rpm, &source("HP"));
            }
        }
        // Um sensor só, que não é o do processador nem o da GPU.
        if let Ok(data) = ask(firmware, CELSIUS, "hpqBIOSInt4", &[1, 0, 0, 0]) {
            out.temperature(SYSTEM, data[0] as f32, &source("HP"));
        }
        Ok(out)
    }))
}

// --- Huawei e Honor ------------------------------------------------------------------------------------

/// O número do pedido vai nos dois primeiros bytes e o índice no terceiro; a
/// resposta começa pelo erro (0 = nenhum). O firmware não diz o que cada
/// ventoinha resfria.
fn huawei(firmware: &dyn Firmware, brand: &'static str) -> Result<Reader, String> {
    const RPM: u32 = 0x0802;
    const CELSIUS: u32 = 0x0202;
    /// Acima disto é uma leitura partida, pega no meio de uma troca.
    const TORN: u16 = 8000;
    fn ask(firmware: &dyn Firmware, question: u32, index: u32) -> Result<[u8; 2], String> {
        let question = question | index << 16;
        let mut request = [0u8; 64];
        request[..4].copy_from_slice(&question.to_le_bytes());
        let answer = firmware
            .bytes("OemWMIfun", &[("u8Input", Input::Bytes(&request))], "u8Output")
            // Os firmwares mais novos recebem o mesmo pedido como número.
            .or_else(|error| firmware.bytes("OemWMIfun", &[("u64Input", Input::Number(question as u64))], "u8Output").map_err(|_| error))?;
        match answer[..] {
            [0, low, high, ..] => Ok([low, high]),
            [error, ..] if error != 0 => Err(format!("{error:02X}")),
            _ => nothing(),
        }
    }
    fn celsius(firmware: &dyn Firmware, index: u32) -> Option<f32> {
        ask(firmware, CELSIUS, index).ok().filter(|[negative, _]| *negative == 0).map(|[_, celsius]| celsius as f32)
    }
    /// Os outros pontos da placa. O firmware não diz onde ficam: vão pelo número.
    const POINTS: [u32; 9] = [0x01, 0x05, 0x06, 0x07, 0x08, 0x0B, 0x0F, 0x15, 0x16];
    const BATTERY: u32 = 0x0E;
    ask(firmware, RPM, 0)?;
    let (mut seen, mut last, mut points) = (Seen::default(), [0.0; 2], Slowly::new(5));
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for (i, last) in last.iter_mut().enumerate() {
            let Some(rpm) = round.take(ask(firmware, RPM, i as u32)).map(u16::from_le_bytes) else { continue };
            if rpm <= TORN {
                *last = rpm as f32;
            }
            if let Some(rpm) = seen.rpm(i, *last) {
                round.out.fan(Place::Other, i + 1, rpm, &source(brand));
            }
        }
        if let Some(celsius) = celsius(firmware, 0) {
            round.out.temperature(CPU, celsius, &source(brand));
        }
        points.read(&mut round.out, |out| {
            for index in POINTS {
                if let Some(celsius) = celsius(firmware, index) {
                    out.temperature(&format!("Sensor {index}"), celsius, &source(brand));
                }
            }
            if let Some(celsius) = celsius(firmware, BATTERY) {
                out.battery_temperature(celsius, &source(brand));
            }
        });
        round.done()
    }))
}

// --- Lenovo: Legion, LOQ e IdeaPad Gaming --------------------------------------------------------------

/// Os (sensor, ventoinha) da tabela de curvas: diz a geração do firmware.
fn lenovo_table(firmware: &dyn Firmware) -> Vec<(i64, i64)> {
    firmware.rows("LENOVO_FAN_TABLE_DATA").unwrap_or_default().iter().filter_map(|row| Some((field_number(row, "Sensor_ID")?, field_number(row, "Fan_Id")?))).collect()
}

/// A geração nova: cada medida tem um número, e o firmware diz as ventoinhas
/// que existem.
fn lenovo(firmware: &dyn Firmware) -> Result<Reader, String> {
    const RPM: u64 = 0x0403_0000;
    fn value(firmware: &dyn Firmware, id: u64) -> Result<f32, String> {
        firmware.number("GetFeatureValue", &[("IDs", Input::Number(id))], "Value").map(|value| value as f32)
    }
    let mut fans: Vec<u64> = firmware
        .rows("LENOVO_CAPABILITY_DATA_00")
        .unwrap_or_default()
        .iter()
        // O primeiro bit da capacidade diz que ela existe; o segundo, que se lê.
        .filter(|row| field_number(row, "Capability").is_some_and(|bits| bits & 3 == 3))
        .filter_map(|row| field_number(row, "IDs").map(|id| id as u64))
        .filter(|id| id & !0xFF == RPM && (1..=8).contains(&(id & 0xFF)))
        .collect();
    fans.sort();
    fans.dedup();
    if fans.is_empty() && lenovo_table(firmware).contains(&(4, 1)) {
        fans = vec![RPM | 1, RPM | 2];
    }
    if fans.is_empty() {
        return nothing();
    }
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for id in &fans {
            let number = (id & 0xFF) as usize;
            let place = match number {
                1 => Place::Cpu,
                2 => Place::Gpu,
                _ => Place::Other,
            };
            if let Some(rpm) = round.take(value(firmware, *id)).filter(|rpm| *rpm < 20_000.0) {
                round.out.fan(place, number, rpm, &source("Lenovo"));
            }
        }
        for (id, name) in [(0x0504_0000, CPU), (0x0505_0000, GPU)] {
            if let Ok(celsius) = value(firmware, id) {
                round.out.temperature(name, celsius, &source("Lenovo"));
            }
        }
        round.done()
    }))
}

/// As gerações anteriores.
fn lenovo_older(firmware: &dyn Firmware) -> Result<Reader, String> {
    fn rpm(firmware: &dyn Firmware, fan: u64) -> Result<f32, String> {
        firmware.number("Fan_GetCurrentFanSpeed", &[("FanID", Input::Number(fan))], "CurrentFanSpeed").map(|value| value as f32)
    }
    rpm(firmware, 0)?;
    let mut seen = Seen::default();
    for (_, fan) in lenovo_table(firmware) {
        if (0..=1).contains(&fan) {
            seen.0 |= 1 << fan;
        }
    }
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for (i, place) in [Place::Cpu, Place::Gpu].into_iter().enumerate() {
            if let Some(rpm) = round.take(rpm(firmware, i as u64)).and_then(|rpm| seen.rpm(i, rpm)) {
                round.out.fan(place, i + 1, rpm, &source("Lenovo"));
            }
        }
        for (sensor, name) in [(3, CPU), (4, GPU)] {
            if let Ok(celsius) = firmware.number("Fan_GetCurrentSensorTemperature", &[("SensorID", Input::Number(sensor))], "CurrentSensorTemperature") {
                round.out.temperature(name, celsius as f32, &source("Lenovo"));
            }
        }
        round.done()
    }))
}

// --- MSI -------------------------------------------------------------------------------------------------

/// Quatro posições de dois bytes, com o tempo de uma volta em vez da rotação. O
/// firmware não diz o que cada uma resfria: as duas primeiras seguem a ordem das
/// curvas de ventilação, processador e GPU.
fn msi(firmware: &dyn Firmware) -> Result<Reader, String> {
    fn get(firmware: &dyn Firmware) -> Result<Vec<u8>, String> {
        let bytes = firmware.bytes("Get_Fan", &[("Data", Input::Object("Package_32", &[("Bytes", Input::Bytes(&[0; 32]))]))], "Data.Bytes")?;
        // O primeiro byte zerado é a recusa.
        if bytes.len() < 9 || bytes[0] == 0 { Err("00".to_string()) } else { Ok(bytes) }
    }
    // Só o controlador desta geração tem o formato conhecido.
    if firmware.bytes("Get_EC", &[], "Data.Bytes").is_ok_and(|bytes| bytes.len() > 1 && bytes[0] != 0 && bytes[1] & 0x80 == 0) {
        return nothing();
    }
    get(firmware)?;
    let mut seen = Seen::default();
    Ok(Box::new(move |firmware| {
        let bytes = get(firmware)?;
        let mut out = Measures::default();
        for (i, place) in [Place::Cpu, Place::Gpu, Place::Other, Place::Other].into_iter().enumerate() {
            let period = u16::from_be_bytes([bytes[i * 2 + 1], bytes[i * 2 + 2]]);
            let rpm = if period == 0 { 0.0 } else { (480_000.0 / period as f32).round() };
            if let Some(rpm) = seen.rpm(i, rpm) {
                out.fan(place, i + 1, rpm, &source("MSI"));
            }
        }
        Ok(out)
    }))
}

// --- Clevo ------------------------------------------------------------------------------------------------

pub(super) const CLEVO: GUID = GUID::from_u128(0xabbc0f6d_8ea1_11d1_00a0_c90629100000);

/// Vendidos com muitas marcas. A rotação vem como tempo de uma volta, uma
/// ventoinha em cada metade do número; um valor que não faz sentido assim é de
/// um modelo que conta de outro jeito, e aí não se mostra nada.
pub(super) fn clevo(firmware: &dyn Firmware) -> Result<Reader, String> {
    fn rpm(period: u16) -> Result<f32, String> {
        match (2_156_220.0 / period as f32).round() {
            _ if period == 0 => Ok(0.0),
            rpm if (200.0..=8000.0).contains(&rpm) => Ok(rpm),
            _ => Err(format!("0x{period:04X}")),
        }
    }
    /// Os mais novos entregam tudo num bloco só: a rotação de cada ventoinha, com
    /// o byte alto primeiro, e de três em três bytes a força e a temperatura.
    fn table(firmware: &dyn Firmware) -> Result<[(u16, u8, u8); 3], String> {
        const TABLE: u32 = 12;
        let raw = firmware.block(&CLEVO, TABLE, &[0; 4])?;
        if raw.len() < 32 {
            return nothing();
        }
        let channels = [0, 1, 2].map(|i| (u16::from_be_bytes([raw[2 + i * 2], raw[3 + i * 2]]), raw[0x10 + i * 3], raw[0x12 + i * 3]));
        for (period, ..) in channels {
            rpm(period)?;
        }
        // O processador está sempre a alguma temperatura.
        if (10..=110).contains(&channels[0].2) { Ok(channels) } else { nothing() }
    }
    let mut seen = Seen::default();
    if table(firmware).is_ok() {
        return Ok(Box::new(move |firmware| {
            /// O que o firmware diz da GPU enquanto ela dorme.
            const ASLEEP: u8 = 20;
            let mut out = Measures::default();
            for (i, ((period, duty, celsius), (place, name))) in table(firmware)?.into_iter().zip([(Place::Cpu, CPU), (Place::Gpu, GPU), (Place::Other, "Sensor 3")]).enumerate() {
                if let Some(rpm) = seen.rpm(i, rpm(period)?) {
                    out.fan(place, i + 1, rpm, &source("Clevo"));
                    out.duty(duty as f32 / 2.55, &source("Clevo"));
                }
                if i == 0 || celsius != ASLEEP {
                    out.temperature(name, celsius as f32, &source("Clevo"));
                }
            }
            Ok(out)
        }));
    }
    firmware.number("GetFan12RPM", &[], "Data")?;
    Ok(Box::new(move |firmware| {
        let raw = firmware.number("GetFan12RPM", &[], "Data")? as u32;
        let mut out = Measures::default();
        for (i, (period, place, name, method)) in [(raw as u16, Place::Cpu, CPU, "Fan1Info"), ((raw >> 16) as u16, Place::Gpu, GPU, "Fan2Info")].into_iter().enumerate() {
            // Neste, a força no primeiro byte e a temperatura no terceiro.
            let more = firmware.number(method, &[], "Data").ok();
            if let Some(rpm) = seen.rpm(i, rpm(period)?) {
                out.fan(place, i + 1, rpm, &source("Clevo"));
                if let Some(raw) = more {
                    out.duty((raw & 0xFF) as f32 / 2.55, &source("Clevo"));
                }
            }
            if let Some(raw) = more {
                out.temperature(name, (raw >> 16 & 0xFF) as f32, &source("Clevo"));
            }
        }
        // A terceira e a quarta, nos maiores.
        if let Some(raw) = firmware.block(&CLEVO, 113, &[0; 4]).ok().filter(|raw| raw.len() >= 4).map(|raw| crate::sensors::u32_at(&raw, 0)) {
            for (i, period) in [(2, raw as u16), (3, (raw >> 16) as u16)] {
                if let Some(rpm) = rpm(period).ok().and_then(|rpm| seen.rpm(i, rpm)) {
                    out.fan(Place::Other, i + 1, rpm, &source("Clevo"));
                }
            }
        }
        Ok(out)
    }))
}

// --- Quanta -----------------------------------------------------------------------------------------------

/// Vendidos pela Hasee e, com a linha Excalibur, pela Casper. Uma propriedade
/// serve de guichê: o pedido (ler, o quê) entra por ela e a resposta sai no mesmo
/// lugar, em números de 32 bits a partir do quinto byte.
fn quanta(firmware: &dyn Firmware) -> Result<Reader, String> {
    fn get(firmware: &dyn Firmware) -> Result<[u32; 4], String> {
        const READ: u16 = 0xFA00;
        const SENSORS: u16 = 0x0200;
        let mut request = [0u8; 32];
        request[..2].copy_from_slice(&READ.to_le_bytes());
        request[2..4].copy_from_slice(&SENSORS.to_le_bytes());
        let answer = firmware.exchange("BufferBytes", &request)?;
        // O pedido de volta, sem nada dentro, é de quem não o conhece.
        if answer.len() < 20 || answer[4..20].iter().all(|byte| *byte == 0) {
            return nothing();
        }
        Ok([4, 8, 12, 16].map(|at| crate::sensors::u32_at(&answer, at)))
    }
    get(firmware)?;
    // Nas gerações antigas a rotação vem com os bytes trocados.
    let (mut order, mut seen) = (Swapped::default(), Seen::default());
    Ok(Box::new(move |firmware| {
        let [cpu, gpu, fans @ ..] = get(firmware)?;
        let mut out = Measures::default();
        for (i, (raw, place)) in fans.into_iter().zip([Place::Cpu, Place::Gpu]).enumerate() {
            if let Some(rpm) = order.rpm(raw as u16).and_then(|rpm| seen.rpm(i, rpm)) {
                out.fan(place, i + 1, rpm, &source("Quanta"));
            }
        }
        // Das antigas não se sabe se estes são as temperaturas.
        if order.0 == Some(false) {
            out.temperature(CPU, cpu as f32, &source("Quanta"));
            out.temperature(GPU, gpu as f32, &source("Quanta"));
        }
        Ok(out)
    }))
}

// --- Tongfang e Uniwill --------------------------------------------------------------------------------------

/// Também vendidos com muitas marcas. O segundo byte pede uma leitura, o quarto
/// diz de quê, e a resposta começa no quinto.
fn tongfang(firmware: &dyn Firmware, brand: &'static str) -> Result<Reader, String> {
    fn get(firmware: &dyn Firmware, what: u8) -> Result<Vec<u8>, String> {
        let mut request = [0u8; 32];
        (request[1], request[3]) = (250, what);
        let bytes = firmware.bytes("MiInterface", &[("InData", Input::Bytes(&request))], "OutData")?;
        // 0xE0 é "não sei fazer isto".
        if bytes.len() < 12 || bytes[1] == 0xE0 { nothing() } else { Ok(bytes) }
    }
    get(firmware, 13)?;
    let mut seen = Seen::default();
    Ok(Box::new(move |firmware| {
        let bytes = get(firmware, 13)?;
        let mut out = Measures::default();
        for (i, (at, place)) in [(4, Place::Cpu), (6, Place::Gpu), (10, Place::Other)].into_iter().enumerate() {
            if let Some(rpm) = seen.rpm(i, u16::from_le_bytes([bytes[at], bytes[at + 1]]) as f32) {
                out.fan(place, i + 1, rpm, &source(brand));
            }
        }
        if let Ok(bytes) = get(firmware, 22) {
            out.temperature(CPU, bytes[4] as f32, &source(brand));
        }
        Ok(out)
    }))
}

/// Lê a memória do controlador, um byte por vez: o endereço embaixo e a
/// operação (ler) no terceiro par de bytes.
fn uniwill(firmware: &dyn Firmware) -> Result<Reader, String> {
    fn byte(firmware: &dyn Firmware, address: u64) -> Result<u8, String> {
        const READ: u64 = 0x0100 << 32;
        let raw = firmware.number("GetSetULong", &[("Data", Input::Number(READ | address))], "Return")? as u32;
        if raw == 0xFEFE_FEFE { Err(format!("0x{raw:08X}")) } else { Ok(raw as u8) }
    }
    fn rpm(firmware: &dyn Firmware, address: u64) -> Result<f32, String> {
        Ok(u16::from_be_bytes([byte(firmware, address)?, byte(firmware, address + 1)?]) as f32)
    }
    rpm(firmware, 0x0464)?;
    let mut seen = Seen::default();
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for (i, (address, place)) in [(0x0464, Place::Cpu), (0x046C, Place::Gpu)].into_iter().enumerate() {
            if let Some(rpm) = round.take(rpm(firmware, address)).and_then(|rpm| seen.rpm(i, rpm)) {
                round.out.fan(place, i + 1, rpm, &source("Tongfang"));
                // A força, de 0 a 200.
                if let Ok(level) = byte(firmware, 0x075B + i as u64) {
                    round.out.duty(level as f32 / 2.0, &source("Tongfang"));
                }
            }
        }
        for (address, name) in [(0x043E, CPU), (0x044F, GPU)] {
            if let Ok(celsius) = byte(firmware, address) {
                round.out.temperature(name, celsius as f32, &source("Tongfang"));
            }
        }
        round.done()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Row = Vec<(String, String)>;

    /// Um firmware de mentira: responde a cada método pelo número ou pelos
    /// bytes que recebeu.
    struct Fake<F: Fn(&str, u64, &[u8]) -> Result<Vec<Output>, String>>(F, Vec<(&'static str, Vec<Row>)>);

    fn flatten(inputs: &[(&str, Input)], number: &mut u64, bytes: &mut Vec<u8>) {
        for (name, input) in inputs {
            match input {
                // De um objeto, o número que importa é o do pedido.
                Input::Number(value) if !matches!(*name, "Command" | "Size") => *number = *value,
                Input::Number(_) => {}
                Input::Bytes(data) => *bytes = data.to_vec(),
                Input::Object(_, fields) => flatten(fields, number, bytes),
            }
        }
    }

    impl<F: Fn(&str, u64, &[u8]) -> Result<Vec<Output>, String>> Firmware for Fake<F> {
        fn ask(&self, method: &str, inputs: &[(&str, Input)], _: &[&str]) -> Result<Vec<Output>, String> {
            let (mut number, mut bytes) = (0, Vec::new());
            flatten(inputs, &mut number, &mut bytes);
            (self.0)(method, number, &bytes)
        }

        fn rows(&self, class: &str) -> Result<Vec<Row>, String> {
            self.1.iter().find(|(name, _)| *name == class).map(|(_, rows)| rows.clone()).ok_or(NOT_CAPABLE.to_string())
        }

        fn block(&self, _: &GUID, method: u32, input: &[u8]) -> Result<Vec<u8>, String> {
            self.exchange(&format!("nº {method}"), input)
        }

        fn exchange(&self, place: &str, request: &[u8]) -> Result<Vec<u8>, String> {
            match self.ask(place, &[("", Input::Bytes(request))], &[])?.pop() {
                Some(Output::Bytes(bytes)) => Ok(bytes),
                _ => nothing(),
            }
        }
    }

    fn row(fields: &[(&str, &str)]) -> Row {
        fields.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    fn one(value: u64) -> Result<Vec<Output>, String> {
        Ok(vec![Output::Number(value)])
    }

    /// Uma volta: as ventoinhas e as temperaturas, sem a explicação.
    fn round(start: fn(&dyn Firmware) -> Result<Reader, String>, firmware: &dyn Firmware) -> Result<(Vec<(String, f32)>, Vec<(String, f32)>), String> {
        let read = start(firmware)?(firmware)?;
        let short = |list: Vec<(String, f32, String)>| list.into_iter().map(|(name, value, _)| (name.replace("Ventoinha d", "d"), value)).collect();
        Ok((short(read.fans), short(read.temperatures)))
    }

    fn list(items: &[(&str, f32)]) -> Vec<(String, f32)> {
        items.iter().map(|(name, value)| (name.to_string(), *value)).collect()
    }

    const CPU_FAN: &str = "do processador";
    const GPU_FAN: &str = "da GPU";

    #[test]
    fn da_acer() {
        // Declara as duas ventoinhas; a da GPU está parada.
        let nitro = |_: &str, question: u64, _: &[u8]| {
            one(match question {
                0 => 0b10_0010 << 24,
                0x101 => 71 << 8,
                0x201 => 3120 << 8 | 0xFFFF_FF00_0000,
                0x301 => 48 << 8,
                0x601 | 0xA01 => 0,
                _ => 1,
            })
        };
        assert_eq!(round(acer, &Fake(nitro, vec![])).unwrap(), (list(&[(CPU_FAN, 3120.0), (GPU_FAN, 0.0)]), list(&[(CPU, 71.0), (SYSTEM, 48.0)])));
        // Sem a lista, a que nunca girou pode não existir.
        let silent = |_: &str, question: u64, _: &[u8]| one(if question == 0 { 1 } else { 0 });
        assert!(round(acer, &Fake(silent, vec![])).unwrap().0.is_empty());
        assert_eq!(round(acer, &Fake(|_: &str, _: u64, _: &[u8]| one(1), vec![])), Err("01".into()));
    }

    #[test]
    fn da_asus() {
        let laptop = |method: &str, device: u64, _: &[u8]| {
            assert_eq!(method, "DSTS");
            one(match device {
                0x0011_0013 => 0x1_0038,
                0x0011_0014 => 0x1_0000,
                0x0012_0094 => 0x1_003D,
                _ => 0xFFFF_FFFE,
            })
        };
        assert_eq!(round(asus, &Fake(laptop, vec![])).unwrap(), (list(&[(CPU_FAN, 5600.0), (GPU_FAN, 0.0)]), list(&[(CPU, 61.0)])));
        assert!(round(asus, &Fake(|_: &str, _: u64, _: &[u8]| one(0), vec![])).is_err(), "sem o sinal de que existe");
    }

    #[test]
    fn da_dell() {
        // Duas ventoinhas e dois sensores, com os números que o firmware dá.
        let gaming = |_: &str, question: u64, _: &[u8]| {
            one(match (question & 0xFF, question >> 8) {
                (2, 0) => 0x05_00_02_02,
                (3, i) => [0x32, 0x33, 0x01, 0x06][i as usize],
                (5, 0x32) => 2412,
                (5, 0x33) => 0,
                (4, 1) => 66,
                (4, 6) => 51,
                _ => 0xFFFF_FFFF,
            })
        };
        assert_eq!(round(alienware, &Fake(gaming, vec![])).unwrap(), (list(&[(CPU_FAN, 2412.0), (GPU_FAN, 0.0)]), list(&[(CPU, 66.0), (GPU, 51.0)])));
        assert_eq!(round(alienware, &Fake(|_: &str, _: u64, _: &[u8]| one(0xFFFF_FFFF), vec![])), Err("0xFFFFFFFF".into()));

        let office = |method: &str, _: u64, _: &[u8]| {
            let table = |raw: &[u8]| Ok(vec![Output::Number(raw.len() as u64), Output::Bytes([raw, &[0, 0]].concat())]);
            match method {
                "ReturnVersion" => one(3),
                "FanSensorInformation" => table(&[0, 0x60, 0x09, 2, 0, 0, 0xFF]),
                _ => table(&[0, 58, 0, 100, 1, 0x44, 0xFB, 0, 60, 1, 0x22, 41, 0, 80, 1, 0xFF]),
            }
        };
        assert_eq!(round(dell, &Fake(office, vec![])).unwrap(), (list(&[(CPU_FAN, 2400.0), (GPU_FAN, 0.0)]), list(&[(CPU, 58.0), (MEMORY, 41.0)])));
        assert_eq!(dell_table::<3>(&[0, 0x60, 0x09, 2, 0xFF]), None, "tamanho que não fecha");
        assert_eq!(dell_table::<3>(&[0, 0x60, 0x09, 2]), None, "sem o fim marcado");
    }

    #[test]
    fn da_gigabyte() {
        let (mut order, value) = (Swapped::default(), 2700u16);
        assert_eq!(order.rpm(0x0808), None, "nas duas ordens dá no mesmo tamanho: ainda não se sabe");
        assert_eq!(order.rpm(value.swap_bytes()), Some(2700.0));
        assert_eq!(order.rpm(0x0810), Some(4104.0), "decidida, vale para as que servem dos dois jeitos");
        assert_eq!(Swapped::default().rpm(value), Some(2700.0));
        let aorus = |method: &str, _: u64, _: &[u8]| one(match method {
            "getRpm1" => 2700u16.swap_bytes() as u64,
            "getCpuTemp" => 63,
            _ => 0,
        });
        assert_eq!(round(gigabyte, &Fake(aorus, vec![])).unwrap(), (list(&[(CPU_FAN, 2700.0)]), list(&[(CPU, 63.0)])));
    }

    #[test]
    fn da_hp() {
        let sensor = |name: &str, units: &str, modifier: &str, reading: &str, status: &str| row(&[("Name", name), ("BaseUnits", units), ("UnitModifier", modifier), ("CurrentReading", reading), ("OperationalStatus", status)]);
        let rows = vec![
            sensor("CPU Fan Speed", "19", "0", "1008", "2"),
            sensor("Rear Chassis Fan Speed", "19", "0", "0", "2"),
            sensor("Front Fan Speed", "19", "0", "0", "12"),
            sensor("CPU Temperature", "2", "0", "44", "2"),
            sensor("System Ambient Temperature", "4", "-1", "3001", "2"),
            sensor("3.3V", "5", "-3", "3300", "2"),
        ];
        let office = Fake(|_: &str, _: u64, _: &[u8]| nothing(), vec![("HPBIOS_BIOSNumericSensor", rows)]);
        let (fans, temperatures) = round(hp_office, &office).unwrap();
        assert_eq!(fans, list(&[(CPU_FAN, 1008.0), ("Ventoinha 2", 0.0)]), "a sem contato fica de fora");
        assert_eq!((temperatures[0].clone(), temperatures[1].0.as_str(), temperatures[1].1.round()), ((CPU.to_string(), 44.0), "System Ambient Temperature", 27.0));

        let answer = |code: u64, bytes: &[u8]| Ok(vec![Output::Number(code), Output::Bytes(bytes.to_vec())]);
        let exact = move |method: &str, kind: u64, data: &[u8]| match (method, kind) {
            ("hpqBIOSInt4", 0x11) => answer(0, &[0, 0, 0x0B, 0xB8 + data[0]]),
            _ => answer(3, &[0; 4]),
        };
        assert_eq!(round(hp_gaming, &Fake(exact, vec![])).unwrap().0, list(&[(CPU_FAN, 3000.0), (GPU_FAN, 3001.0)]));
        let level = move |method: &str, kind: u64, _: &[u8]| match (method, kind) {
            ("hpqBIOSInt128", 0x2D) => answer(0, &[0x15, 0x17, 0, 0]),
            _ => answer(4, &[0; 4]),
        };
        assert_eq!(round(hp_gaming, &Fake(level, vec![])).unwrap().0, list(&[(CPU_FAN, 2100.0), (GPU_FAN, 2300.0)]));
        assert_eq!(round(hp_gaming, &Fake(move |_: &str, _: u64, _: &[u8]| answer(3, &[0; 4]), vec![])), Err("03".into()));
    }

    #[test]
    fn da_lenovo() {
        let values = |_: &str, id: u64, _: &[u8]| one(match id {
            0x0403_0001 => 2300,
            0x0403_0004 => 1800,
            0x0504_0000 => 62,
            _ => 0,
        });
        let capability = |id: u64, bits: &str| row(&[("IDs", &id.to_string()), ("Capability", bits), ("DefaultValue", "0")]);
        let rows = vec![capability(0x0403_0004, "3"), capability(0x0403_0001, "7"), capability(0x0403_0002, "3"), capability(0x0403_0003, "0"), capability(0x0402_0000, "7")];
        assert_eq!(
            round(lenovo, &Fake(values, vec![("LENOVO_CAPABILITY_DATA_00", rows)])).unwrap(),
            (list(&[(CPU_FAN, 2300.0), (GPU_FAN, 0.0), ("Ventoinha 4", 1800.0)]), list(&[(CPU, 62.0)]))
        );
        assert!(round(lenovo, &Fake(values, vec![])).is_err(), "sem dizer o que tem, passa para a interface anterior");

        let older = |method: &str, id: u64, _: &[u8]| one(match (method, id) {
            ("Fan_GetCurrentFanSpeed", 0) => 2600,
            ("Fan_GetCurrentSensorTemperature", 4) => 49,
            _ => 0,
        });
        let table = vec![row(&[("Fan_Id", "0"), ("Sensor_ID", "3")]), row(&[("Fan_Id", "1"), ("Sensor_ID", "4")])];
        assert_eq!(round(lenovo_older, &Fake(older, vec![("LENOVO_FAN_TABLE_DATA", table)])).unwrap(), (list(&[(CPU_FAN, 2600.0), (GPU_FAN, 0.0)]), list(&[(GPU, 49.0)])));
    }

    #[test]
    fn da_msi() {
        let answer = |first: u8, fan: u16| {
            let mut bytes = vec![0u8; 32];
            (bytes[0], bytes[1], bytes[2]) = (first, (fan >> 8) as u8, fan as u8);
            Ok(vec![Output::Bytes(bytes)])
        };
        let laptop = move |method: &str, _: u64, sent: &[u8]| match method {
            "Get_EC" => answer(1, 0x8000),
            _ => {
                assert_eq!(sent, [0; 32]);
                answer(1, 160)
            }
        };
        assert_eq!(round(msi, &Fake(laptop, vec![])).unwrap().0, list(&[(CPU_FAN, 3000.0)]));
        assert!(round(msi, &Fake(move |_: &str, _: u64, _: &[u8]| answer(1, 160), vec![])).is_err(), "controlador de outra geração");
        assert!(round(msi, &Fake(move |method: &str, _: u64, _: &[u8]| if method == "Get_EC" { nothing() } else { answer(0, 160) }, vec![])).is_err());
    }

    #[test]
    fn das_que_vendem_com_outras_marcas() {
        let clevo_laptop = |method: &str, _: u64, _: &[u8]| one(match method {
            "GetFan12RPM" => 719,
            "Fan1Info" => 0x0039_4080,
            _ => 0,
        });
        assert_eq!(round(clevo, &Fake(clevo_laptop, vec![])).unwrap(), (list(&[(CPU_FAN, 2999.0)]), list(&[(CPU, 57.0)])));
        assert!(round(clevo, &Fake(|_: &str, _: u64, _: &[u8]| one(180), vec![])).is_err(), "um modelo que conta de outro jeito");

        let common = |_: &str, _: u64, sent: &[u8]| {
            assert_eq!((sent.len(), sent[1]), (32, 250), "só leitura");
            let mut bytes = vec![0u8; 30];
            if sent[3] == 13 {
                bytes[4..12].copy_from_slice(&[0xB8, 0x0B, 0, 0, 0, 0, 0xD0, 0x07]);
            } else {
                bytes[4] = 55;
            }
            Ok(vec![Output::Bytes(bytes)])
        };
        assert_eq!(round(|firmware| tongfang(firmware, "Xiaomi"), &Fake(common, vec![])).unwrap(), (list(&[(CPU_FAN, 3000.0), ("Ventoinha 3", 2000.0)]), list(&[(CPU, 55.0)])));

        let memory = |_: &str, question: u64, _: &[u8]| {
            assert_eq!(question >> 16, 0x0100_0000, "só leitura");
            one(match question & 0xFFFF {
                0x0464 => 0x0B,
                0x0465 => 0xB8,
                0x043E => 52,
                _ => 0,
            })
        };
        assert_eq!(round(uniwill, &Fake(memory, vec![])).unwrap(), (list(&[(CPU_FAN, 3000.0)]), list(&[(CPU, 52.0)])));
        assert!(round(uniwill, &Fake(|_: &str, _: u64, _: &[u8]| one(0xFEFE_FEFE), vec![])).is_err());
    }

    #[test]
    fn da_huawei_e_da_honor() {
        let matebook = |method: &str, _: u64, sent: &[u8]| {
            assert_eq!((method, sent.len()), ("OemWMIfun", 64));
            let answer = |bytes: &[u8]| Ok(vec![Output::Bytes([bytes, &[0; 60]].concat())]);
            match sent[..3] {
                [2, 8, 0] => answer(&[0, 0xB4, 0x0C]),
                [2, 8, 1] => answer(&[0, 0, 0]),
                [2, 2, 0] => answer(&[0, 0, 54]),
                _ => answer(&[1]),
            }
        };
        assert_eq!(round(|firmware| huawei(firmware, "Huawei"), &Fake(matebook, vec![])).unwrap(), (list(&[("Ventoinha 1", 3252.0)]), list(&[(CPU, 54.0)])));
        // O formato novo, e uma leitura partida: fica a anterior.
        let turn = std::cell::Cell::new(0);
        let newer = |_: &str, question: u64, sent: &[u8]| {
            if !sent.is_empty() {
                return Err("0x80041002".into());
            }
            let rpm: u16 = if question != 0x0802 { return nothing() } else if turn.get() > 1 { 53645 } else { 2600 };
            turn.set(turn.get() + 1);
            Ok(vec![Output::Bytes([&[0][..], &rpm.to_le_bytes(), &[0; 5]].concat())])
        };
        let newer = Fake(newer, vec![]);
        let mut read = huawei(&newer, "Honor").unwrap();
        for _ in 0..2 {
            assert_eq!(read(&newer).unwrap().fans, [("Ventoinha 1".to_string(), 2600.0, source("Honor"))]);
        }
        assert_eq!(huawei(&Fake(|_: &str, _: u64, _: &[u8]| Ok(vec![Output::Bytes(vec![7, 0, 0])]), vec![]), "Honor").err(), Some("07".to_string()));
    }

    #[test]
    fn da_quanta() {
        let answer = |numbers: [u32; 4]| Ok(vec![Output::Bytes([vec![0, 0xFA, 0, 2], numbers.iter().flat_map(|number| number.to_le_bytes()).collect(), vec![0; 12]].concat())]);
        let hasee = move |place: &str, _: u64, sent: &[u8]| {
            assert_eq!((place, sent.len(), &sent[..5]), ("BufferBytes", 32, &[0, 0xFA, 0, 2, 0][..]), "só leitura");
            answer([61, 48, 2400, 0])
        };
        assert_eq!(round(quanta, &Fake(hasee, vec![])).unwrap(), (list(&[(CPU_FAN, 2400.0)]), list(&[(CPU, 61.0), (GPU, 48.0)])));
        let older = move |_: &str, _: u64, _: &[u8]| answer([61, 48, 2400u16.swap_bytes() as u32, 2500u16.swap_bytes() as u32]);
        assert_eq!(round(quanta, &Fake(older, vec![])).unwrap(), (list(&[(CPU_FAN, 2400.0), (GPU_FAN, 2500.0)]), vec![]));
        assert!(round(quanta, &Fake(move |_: &str, _: u64, _: &[u8]| answer([0; 4]), vec![])).is_err(), "o pedido voltou sem resposta");
    }

    /// As medidas que não são rotação nem temperatura da placa: (nome, valor).
    fn extra(start: fn(&dyn Firmware) -> Result<Reader, String>, firmware: &dyn Firmware) -> (Vec<(String, f32)>, Vec<(String, f32)>) {
        let read = start(firmware).unwrap()(firmware).unwrap();
        let short = |list: Vec<crate::sensors::Reading>| {
            let value = |value: crate::sensors::Value| match value {
                crate::sensors::Value::Number(value) => value,
                crate::sensors::Value::Text(text) => text.parse().unwrap(),
            };
            list.into_iter().map(|reading| (reading.name, (value(reading.value) * 10.0).round() / 10.0)).collect()
        };
        (short(read.others), short(read.battery))
    }

    #[test]
    fn da_forca_e_da_bateria() {
        const CPU_DUTY: &str = "Força da ventoinha do processador";
        const GPU_DUTY: &str = "Força da ventoinha da GPU";
        let bytes = |raw: &[u8]| Ok(vec![Output::Bytes(raw.to_vec())]);

        let nitro = move |method: &str, question: u64, sent: &[u8]| match (method, question) {
            ("nº 19", _) => {
                assert_eq!(sent, [8, 0, 0, 0, 1, 0, 0, 0]);
                bytes(&3043u32.to_le_bytes())
            }
            ("GetGamingFanSpeed", 1) => one(45 << 8),
            // Diz zero com ela girando: não sabe.
            ("GetGamingFanSpeed", 4) => one(0),
            (_, 0x201 | 0x601) => one(3000 << 8),
            _ => one(0),
        };
        assert_eq!(extra(acer, &Fake(nitro, vec![])), (list(&[(CPU_DUTY, 45.0)]), list(&[("Bateria", 31.2)])));
        assert_eq!(extra(acer_others, &Fake(nitro, vec![])).1, list(&[("Bateria", 31.2)]));
        assert!(acer_others(&Fake(move |_: &str, _: u64, _: &[u8]| bytes(&[0; 4]), vec![])).is_err());

        // O número da GPU, que em outros modelos só liga e desliga.
        let laptop = |gpu: u64| move |_: &str, device: u64, _: &[u8]| one(match device {
            0x0011_0013 => 0x1_0038,
            0x0012_0097 => 0x1_0000 | gpu,
            0x0012_005A => 0x1_0000 | (-1530i16) as u16 as u64,
            _ => 0,
        });
        assert_eq!(round(asus, &Fake(laptop(47), vec![])).unwrap().1, list(&[(GPU, 47.0)]));
        assert_eq!(round(asus, &Fake(laptop(1), vec![])).unwrap().1, vec![]);
        assert_eq!(extra(asus, &Fake(laptop(1), vec![])).1, list(&[("Taxa de carga ou descarga", 15.3)]));

        let gaming = |_: &str, question: u64, _: &[u8]| one(match (question & 0xFF, question >> 8) {
            (2, 0) => 0x01_01,
            (3, i) => [0x32, 0x09][i as usize],
            (4, 9) => 44,
            (5, _) => 2412,
            (6, _) => 48,
            (9, _) => 5000,
            _ => 0xFFFF_FFFF,
        });
        let gaming = Fake(gaming, vec![]);
        assert_eq!((extra(alienware, &gaming).0, round(alienware, &gaming).unwrap().1), (list(&[(CPU_DUTY, 48.0)]), list(&[("Sensor 9", 44.0)])));
        assert_eq!(alienware(&gaming).unwrap()(&gaming).unwrap().limit("Ventoinha do processador"), Some(5000.0));

        let office = move |method: &str, _: u64, _: &[u8]| {
            let table = |raw: &[u8]| Ok(vec![Output::Number(raw.len() as u64), Output::Bytes(raw.to_vec())]);
            match method {
                "ReturnVersion" => one(3),
                "FanSensorInformation" => table(&[0, 0x60, 0x09, 0xFF]),
                "ThermalSensorInformation" => table(&[0, 58, 0, 100, 1, 0x83, 39, 0, 0, 1, 0x33, 40, 0, 0, 0, 0xFF]),
                "BatteryTemperature" => one(3032),
                "BatteryCurrent" => one((-1700i16) as u16 as u64),
                "BatteryCycleCount" => one(212),
                _ => nothing(),
            }
        };
        let office = Fake(office, vec![]);
        assert_eq!(round(dell, &office).unwrap().1, list(&[(CPU, 58.0), ("Carregador", 39.0), ("Sensor 3", 40.0)]));
        assert_eq!(extra(dell, &office).1, list(&[("Bateria", 30.0), ("Corrente", 1.7), ("Ciclos de carga", 212.0)]));
        assert_eq!(dell(&office).unwrap()(&office).unwrap().limit(CPU), Some(100.0));

        let aorus = move |method: &str, _: u64, _: &[u8]| match method {
            "getRpm1" => one(2700),
            "nº 232" => bytes(&3100u16.to_le_bytes()),
            "nº 110" => bytes(&[87, 0]),
            "nº 109" => bytes(&[91, 0]),
            _ => bytes(&[0, 0]),
        };
        let aorus = Fake(aorus, vec![]);
        assert_eq!((round(gigabyte, &aorus).unwrap().0, extra(gigabyte, &aorus).1), (list(&[(CPU_FAN, 2700.0), ("Ventoinha 3", 3100.0)]), list(&[("Ciclos de carga", 91.0)])));

        let sensor = |name: &str, units: &str, modifier: &str, reading: &str| row(&[("Name", name), ("BaseUnits", units), ("UnitModifier", modifier), ("CurrentReading", reading)]);
        let rows = vec![sensor("3.3V Rail", "5", "-3", "3300"), sensor("System Power", "7", "0", "95"), sensor("3.3V Rail", "5", "0", "3")];
        let tower = Fake(|_: &str, _: u64, _: &[u8]| nothing(), vec![("HPBIOS_BIOSNumericSensor", rows)]);
        assert!(hp_office(&tower).is_err(), "sem ventoinha, primeiro se tenta a outra interface");
        assert_eq!(extra(hp_rest, &tower).0, list(&[("3.3V Rail", 3.3), ("System Power", 95.0)]));

        let matebook = move |_: &str, _: u64, sent: &[u8]| match sent.get(..3) {
            Some([2, 8, 0]) => bytes(&[0, 0xB4, 0x0C]),
            Some([2, 2, 5]) => bytes(&[0, 0, 41]),
            Some([2, 2, 6]) => bytes(&[0, 1, 41]),
            Some([2, 2, 14]) => bytes(&[0, 0, 33]),
            _ => bytes(&[1]),
        };
        let start = |firmware: &dyn Firmware| huawei(firmware, "Huawei");
        assert_eq!((round(start, &Fake(matebook, vec![])).unwrap().1, extra(start, &Fake(matebook, vec![])).1), (list(&[("Sensor 5", 41.0)]), list(&[("Bateria", 33.0)])));

        let xmg = |_: &str, question: u64, _: &[u8]| one(match question & 0xFFFF {
            0x0464 => 9,
            0x0465 => 0x60,
            0x075B => 90,
            _ => 0,
        });
        assert_eq!(extra(uniwill, &Fake(xmg, vec![])).0, list(&[(CPU_DUTY, 45.0)]));

        // Clevo: os novos, num bloco só; a GPU dormindo diz sempre 20.
        let mut table = [0u8; 256];
        (table[2], table[3], table[4], table[5]) = (3, 0xD5, 4, 0);
        (table[0x10], table[0x12], table[0x13], table[0x15]) = (102, 61, 51, 20);
        let newer = Fake(move |method: &str, _: u64, _: &[u8]| if method == "nº 12" { bytes(&table) } else { panic!("{method}") }, vec![]);
        assert_eq!(round(clevo, &newer).unwrap(), (list(&[(CPU_FAN, 2198.0), (GPU_FAN, 2106.0)]), list(&[(CPU, 61.0)])));
        assert_eq!(extra(clevo, &newer).0, list(&[(CPU_DUTY, 40.0), (GPU_DUTY, 20.0)]));
        // Os de antes, com uma terceira ventoinha.
        let older = move |method: &str, _: u64, _: &[u8]| match method {
            "GetFan12RPM" => one(0x03D5),
            "Fan1Info" => one(61 << 16 | 40 << 8 | 102),
            "nº 113" => bytes(&0x0400u32.to_le_bytes()),
            _ => nothing(),
        };
        let older = Fake(older, vec![]);
        assert_eq!(round(clevo, &older).unwrap(), (list(&[(CPU_FAN, 2198.0), ("Ventoinha 3", 2106.0)]), list(&[(CPU, 61.0)])));
        assert_eq!(extra(clevo, &older).0, list(&[(CPU_DUTY, 40.0)]));
    }

    #[test]
    fn das_placas_de_mesa_da_asus() {
        let describe = |name: &str, kind: u32, source: u32| {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut raw = [&(name.len() as u16).to_le_bytes()[..], &name].concat();
            raw.resize(raw.len().next_multiple_of(4), 0);
            [raw, [kind, 3, source, 1].iter().flat_map(|number| number.to_le_bytes()).collect()].concat()
        };
        let known = asus_sensor(&describe("CPU Fan", 2, 1)).unwrap();
        assert_eq!((known.name.as_str(), known.kind, known.source), ("CPU Fan", Kind::Fan, 1));
        assert!(asus_sensor(&describe("CPU Fan", 2, 1)[..20]).is_none(), "cortada");
        assert!(asus_sensor(&describe("Water Flow", 4, 1)).is_none(), "sem unidade conhecida");
        assert!(asus_sensor(&describe("CPU Fan", 2, 7)).is_none() && asus_sensor(&[]).is_none());

        let calls = std::cell::RefCell::new(Vec::new());
        let board = |method: &str, _: u64, sent: &[u8]| {
            assert_eq!(sent.len(), 8);
            let index = sent[0] as usize;
            calls.borrow_mut().push((method.to_string(), sent[0]));
            let bytes = match method.strip_prefix("nº ").unwrap().parse::<u32>().unwrap() {
                0x5057_4574 => 2u32.to_le_bytes().to_vec(),
                0x5057_4572 => 5u32.to_le_bytes().to_vec(),
                0x5057_4543 => [describe("CPU Core Voltage", 0, 1), describe("CPU Temperature", 1, 1), describe("T_Sensor", 1, 1), describe("CPU Fan", 2, 1), describe("CPU VRM Output Current", 3, 2)][index].clone(),
                0x5157_4543 => vec![],
                // Um conector de sensor vazio diz 216.
                0x5257_4543 => [1_225_000u32, 48, 216, 1200, 14][index].to_le_bytes().to_vec(),
                other => panic!("{other:x}"),
            };
            Ok(vec![Output::Bytes(bytes)])
        };
        let board = Fake(board, vec![]);
        assert_eq!(asus_board(&board).err().as_deref(), Some(super::super::REVOKED));
        assert!(calls.borrow().is_empty(), "sem autorização não se pergunta nada");
        super::super::set_risky(true);
        let mut read = asus_board(&board).unwrap();
        let now = read(&board).unwrap();
        assert_eq!(now.fans, [("CPU Fan".to_string(), 1200.0, source("ASUS"))]);
        assert_eq!(now.temperatures, [("CPU Temperature".to_string(), 48.0, source("ASUS"))]);
        assert_eq!(extra(asus_board, &board).0, [("CPU Core Voltage".to_string(), 1.2), ("CPU VRM Output Current".to_string(), 14.0)]);
        super::super::set_risky(false);
        calls.borrow_mut().clear();
        assert_eq!(read(&board).err().as_deref(), Some(super::super::REVOKED));
        assert!(calls.borrow().is_empty());
    }
}
