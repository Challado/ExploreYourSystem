//! A bateria por dentro e as zonas térmicas da placa, no 2000 e no XP: o que a
//! ACPI conta ao Windows, sem driver nenhum.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::config::open;
use crate::disks::ask;
use crate::limits::Unit;
use crate::sys::{u16_at, u32_at};
use crate::text::*;
use crate::win::*;

/// Uma medida: o nome (é também a chave), o valor, a unidade e o detalhe já traduzido.
pub type Measure = (&'static str, i64, Unit, String);

// --- Bateria ------------------------------------------------------------------------------------------

/// `GUID_DEVICE_BATTERY`.
const BATTERIES: [u8; 16] = [0x54, 0x1E, 0x63, 0x72, 0xA4, 0x78, 0xD0, 0x11, 0xBC, 0xF7, 0x00, 0xAA, 0x00, 0xB7, 0xB3, 0x2A];

/// Os caminhos das baterias (e dos no-breaks ligados pelo USB).
pub fn batteries() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        // Só os presentes, pelo caminho que oferecem.
        let set = SetupDiGetClassDevsA(BATTERIES.as_ptr(), 0, 0, 0x12);
        if set == INVALID {
            return out;
        }
        for index in 0..8 {
            let mut place = [28u32, 0, 0, 0, 0, 0, 0];
            if SetupDiEnumDeviceInterfaces(set, 0, BATTERIES.as_ptr(), index, place.as_mut_ptr()) == 0 {
                break;
            }
            // O tamanho do cabeçalho, com o primeiro caractere: 5.
            let mut detail = [0u32; 130];
            detail[0] = 5;
            if SetupDiGetDeviceInterfaceDetailA(set, place.as_ptr(), detail.as_mut_ptr(), 520, 0, 0) != 0 {
                let bytes: Vec<u8> = detail[1..].iter().flat_map(|cell| cell.to_le_bytes()).take_while(|b| *b != 0).collect();
                out.push(String::from_utf8_lossy(&bytes).to_string());
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// O que uma bateria responde; `None` se não há nenhuma no compartimento.
pub fn battery(path: &str) -> Option<Vec<Measure>> {
    let device = open(path, 0xC000_0000, 3)?;
    let bytes = |list: &[u32]| list.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    // A etiqueta muda quando a bateria é trocada; zero = compartimento vazio.
    let tag = ask(device, 0x29_4040, &bytes(&[0]), 4).map_or(0, |d| u32_at(&d, 0));
    let mut out = None;
    if tag != 0 {
        let query = |level: u32, room: usize| ask(device, 0x29_4044, &bytes(&[tag, level, 0]), room);
        let text = |level: u32| query(level, 256).map(|d| d.chunks_exact(2).map(|c| u16_at(c, 0)).take_while(|c| *c != 0).collect::<Vec<u16>>()).map(|c| String::from_utf16_lossy(&c).trim().to_string()).unwrap_or_default();
        let made = query(5, 4).filter(|d| d.len() == 4).map_or(String::new(), |d| made(&d));
        let status = ask(device, 0x29_404C, &bytes(&[tag, 0, 0, 0, 0]), 16).filter(|d| d.len() == 16);
        if let Some(info) = query(0, 36).filter(|d| d.len() == 36) {
            // Quem é: vai no detalhe da capacidade.
            let who = [text(6), text(4)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
            let serial = Some(text(8)).filter(|serial| !serial.is_empty()).map_or(String::new(), |serial| fill("número de série {0}", &[&serial]));
            let who = [who, serial, made].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            out = Some(measures(&info, status.as_deref(), query(2, 4).map(|d| u32_at(&d, 0)), &who));
        }
    }
    unsafe { CloseHandle(device) };
    out
}

/// `BATTERY_MANUFACTURE_DATE`: dia, mês e ano.
fn made(d: &[u8]) -> String {
    let (day, month, year) = (d[0] as u16, d[1] as u16, u16_at(d, 2));
    if (1..=31).contains(&day) && (1..=12).contains(&month) && (1990..2100).contains(&year) { fill("fabricada em {0}", &[&date(&[year, month, 0, day, 0, 0, 0, 0])]) } else { String::new() }
}

/// `BATTERY_INFORMATION`, `BATTERY_STATUS` e a temperatura, em décimos de kelvin.
fn measures(info: &[u8], status: Option<&[u8]>, kelvin: Option<u32>, who: &str) -> Vec<Measure> {
    let known = |value: u32| Some(value).filter(|v| *v != u32::MAX && *v != 0);
    // Algumas só informam a carga em partes de um todo, sem unidade.
    let relative = u32_at(info, 0) & 0x4000_0000 != 0;
    let (designed, full, cycles) = (known(u32_at(info, 12)), known(u32_at(info, 16)), known(u32_at(info, 32)));
    let energy = |mwh: u32| Unit::Energy.text(mwh as i64);
    let mut out = Vec::new();
    if let Some(status) = status {
        let (state, now, rate) = (u32_at(status, 0), u32_at(status, 4), u32_at(status, 12) as i32);
        let flow = match state {
            s if s & 4 != 0 => "carregando",
            s if s & 2 != 0 => "descarregando",
            s if s & 1 != 0 => "na tomada, sem carregar",
            _ => "",
        };
        if rate != i32::MIN && !relative {
            out.push(("Taxa de carga ou descarga", rate.unsigned_abs() as i64, Unit::Power, tr(flow)));
        }
        if state & 4 != 0
            && rate > 0
            && let Some(left) = full.and_then(|full| full.checked_sub(now))
        {
            out.push(("Tempo até a carga cheia", left as i64 * 3600 / rate as i64, Unit::Seconds, tr("no ritmo de agora; perto do fim ela carrega mais devagar")));
        }
        if let Some(now) = known(now).filter(|_| !relative) {
            let alerts = [u32_at(info, 20), u32_at(info, 24)].into_iter().filter_map(known);
            let alerts = Some(alerts.map(energy).collect::<Vec<_>>().join(", ")).filter(|list| !list.is_empty()).map(|list| fill("a bateria avisa em {0}", &[&list]));
            // O bit 3: ela mesma se diz no fim.
            let critical = (state & 8 != 0).then(|| tr("no fim: ligue na tomada"));
            let detail = [critical, full.map(|full| fill("de {0}", &[&energy(full)])), alerts];
            out.push(("Energia guardada", now as i64, Unit::Energy, detail.into_iter().flatten().collect::<Vec<_>>().join(" · ")));
        }
        let millivolts = known(u32_at(status, 8)).map(i64::from);
        out.extend(millivolts.map(|volts| ("Tensão", volts, Unit::Voltage, String::new())));
        if let Some(volts) = millivolts.filter(|_| rate != i32::MIN && !relative) {
            out.push(("Corrente", rate.unsigned_abs() as i64 * 1000 / volts, Unit::Current, tr("calculada pela potência e pela tensão")));
        }
    }
    if let Some(celsius) = kelvin.and_then(celsius) {
        out.push(("Temperatura", celsius, Unit::Celsius, String::new()));
    }
    if let (Some(designed), Some(full)) = (designed, full) {
        let detail = if relative { tr("carga cheia de hoje em relação à de fábrica") } else { fill("carga cheia: {0} hoje, {1} de fábrica", &[&energy(full), &energy(designed)]) };
        let chemistry: String = info[8..12].iter().take_while(|b| b.is_ascii_graphic()).map(|b| *b as char).collect();
        let once = if info[4] == 0 { tr("não recarregável") } else { String::new() };
        let detail = [detail, who.to_string(), chemistry, once].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        out.push(("Capacidade restante", full as i64 * 100 / designed as i64, Unit::Percent, detail));
    }
    out.extend(cycles.map(|cycles| ("Ciclos de carga", cycles as i64, Unit::Count, String::new())));
    out
}

/// De décimos de kelvin para graus; `None` se não faz sentido.
fn celsius(kelvin: u32) -> Option<i64> {
    let tenths = kelvin as i64 - 2732;
    (10..1250).contains(&tenths).then_some((tenths + 5) / 10)
}

// --- Zonas térmicas ------------------------------------------------------------------------------------

/// `MSAcpi_ThermalZoneTemperature`.
const ZONES: [u8; 16] = [0xC0, 0x18, 0xBC, 0xA1, 0xC8, 0xA7, 0xD1, 0x11, 0xBF, 0x3C, 0x00, 0xA0, 0xC9, 0x06, 0x29, 0x10];

/// Uma zona térmica: o nome dela na ACPI, os graus de agora, os em que o processador é
/// contido, os em que cada passo da ventoinha entra e os em que o computador desliga.
#[derive(Debug, PartialEq, Default)]
pub struct Zone {
    pub name: String,
    pub celsius: i64,
    pub passive: Option<i64>,
    pub active: Vec<i64>,
    pub critical: Option<i64>,
}

impl Zone {
    pub fn detail(&self) -> String {
        let degrees = |celsius: i64| Unit::Celsius.text(celsius);
        // O passo mais baixo é o que liga a ventoinha.
        let fan = self.active.iter().min().map(|celsius| fill("a ventoinha entra aos {0}", &[&degrees(*celsius)]));
        let passive = self.passive.map(|celsius| fill("o processador é contido aos {0}", &[&degrees(celsius)]));
        let critical = self.critical.map(|celsius| fill("a placa desliga o computador aos {0}", &[&degrees(celsius)]));
        [fan, passive, critical].into_iter().flatten().collect::<Vec<_>>().join("; ")
    }
}

pub fn zones() -> Vec<Zone> {
    // Aberto uma vez só, enquanto o programa durar.
    static BLOCK: AtomicUsize = AtomicUsize::new(0);
    let mut data = vec![0u64; 1024];
    unsafe {
        let mut block = BLOCK.load(Ordering::Relaxed);
        if block == 0 && (WmiOpenBlock(ZONES.as_ptr(), 1, &mut block) != 0 || block == 0) {
            return Vec::new();
        }
        BLOCK.store(block, Ordering::Relaxed);
        let mut size = data.len() as u32 * 8;
        if WmiQueryAllDataW(block, &mut size, data.as_mut_ptr() as *mut u8) != 0 {
            return Vec::new();
        }
        data.truncate((size as usize).div_ceil(8));
    }
    parse_zones(&data.iter().flat_map(|cell| cell.to_le_bytes()).collect::<Vec<_>>())
}

/// `WNODE_ALL_DATA`: um bloco por zona, e os nomes noutra parte.
fn parse_zones(d: &[u8]) -> Vec<Zone> {
    let word = |at: usize| d.get(at..at + 4).map(|b| u32_at(b, 0) as usize);
    let read = || -> Option<Vec<Zone>> {
        // Do mesmo tamanho, os blocos vêm em fila; senão, há uma lista de onde e quanto.
        let (fixed, first, count, names) = (word(44)? & 0x10 != 0, word(48)?, word(52)?, word(56)?);
        let mut out = Vec::new();
        for i in 0..count.min(16) {
            let at = if fixed { first + i * word(60)?.next_multiple_of(8) } else { word(60 + i * 8)? };
            let name = word(names + i * 4).filter(|_| names != 0).and_then(|at| {
                let size = u16_at(d.get(at..at + 2)?, 0) as usize;
                Some(d.get(at + 2..at + 2 + size)?.chunks_exact(2).map(|c| u16_at(c, 0)).take_while(|c| *c != 0).collect::<Vec<u16>>())
            });
            let name = name.map(|name| String::from_utf16_lossy(&name)).unwrap_or_default();
            // "ACPI\ThermalZone\THM0_0": só o fim, sem o número do Windows.
            let short = name.rsplit('\\').next().unwrap_or("").trim_end_matches("_0");
            let short = if short.is_empty() { (i + 1).to_string() } else { short.to_string() };
            // `THERMAL_INFORMATION`: o carimbo, duas constantes, os processadores e o
            // intervalo; depois, a de agora, a em que ela freia, a em que desliga e as dos
            // passos da ventoinha, com quantos são.
            let degrees = |at: usize| word(at).and_then(|kelvin| celsius(kelvin as u32));
            if let Some(now) = degrees(at + 20) {
                let steps = word(at + 32).unwrap_or(0).min(10);
                out.push(Zone { name: short, celsius: now, passive: degrees(at + 24), critical: degrees(at + 28), active: (0..steps).filter_map(|i| degrees(at + 36 + i * 4)).collect() });
            }
        }
        Some(out)
    };
    read().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(d: &mut [u8], at: usize, list: &[u32]) {
        for (i, v) in list.iter().enumerate() {
            d[at + i * 4..at + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }

    #[test]
    fn bateria_por_dentro() {
        let mut info = [0u8; 36];
        put(&mut info, 0, &[0x8000_0000, 1, u32::from_le_bytes(*b"LION"), 50_000, 40_000, 2000, 1000, 0, 312]);
        let mut status = [0u8; 16];
        put(&mut status, 0, &[2, 20_000, 11_100, -22_200i32 as u32]);
        let found = measures(&info, Some(&status), Some(3032), "ACME B1");
        let value = |name: &str| found.iter().find(|m| m.0 == name).map(|m| m.1);
        assert_eq!([value("Taxa de carga ou descarga"), value("Corrente"), value("Tensão"), value("Energia guardada")], [Some(22_200), Some(2000), Some(11_100), Some(20_000)]);
        assert_eq!([value("Temperatura"), value("Capacidade restante"), value("Ciclos de carga"), value("Tempo até a carga cheia")], [Some(30), Some(80), Some(312), None]);
        assert!(found.iter().any(|m| m.3.ends_with("ACME B1 · LION")));
        assert!(found.iter().any(|m| m.0 == "Energia guardada" && m.3.contains(&fill("a bateria avisa em {0}", &[&format!("{}, {}", Unit::Energy.text(2000), Unit::Energy.text(1000))]))));
        assert!(made(&[5, 3, 0xD3, 0x07]).contains("2003") && made(&[0, 0, 0, 0]).is_empty());
        // Carregando a 10 W, faltam 20 Wh: duas horas.
        put(&mut status, 0, &[5, 20_000, 12_000, 10_000]);
        assert_eq!(measures(&info, Some(&status), None, "").iter().find(|m| m.0 == "Tempo até a carga cheia").map(|m| m.1), Some(7200));
        // Sem unidade, só o que é proporção.
        put(&mut info, 0, &[0x4000_0000]);
        assert_eq!(measures(&info, Some(&status), Some(0), "").iter().map(|m| m.0).collect::<Vec<_>>(), ["Tempo até a carga cheia", "Tensão", "Capacidade restante", "Ciclos de carga"]);
    }

    #[test]
    fn zonas_da_placa() {
        let name: Vec<u8> = "ACPI\\ThermalZone\\THM0_0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut d = vec![0u8; 256];
        put(&mut d, 44, &[0, 0, 1, 72, 88, 76]);
        put(&mut d, 72, &[176]);
        put(&mut d, 88, &[1, 2, 3, 1, 300, 3282, 3632, 3732]);
        d[176..178].copy_from_slice(&(name.len() as u16).to_le_bytes());
        d[178..178 + name.len()].copy_from_slice(&name);
        let mut zone = Zone { name: "THM0".to_string(), celsius: 55, passive: Some(90), active: Vec::new(), critical: Some(100) };
        assert_eq!(parse_zones(&d), [zone]);
        put(&mut d, 120, &[2, 3432, 3282]);
        zone = parse_zones(&d).remove(0);
        assert_eq!((&zone.active[..], zone.detail().matches(';').count()), (&[70, 55][..], 2));
        assert!(parse_zones(&d[..60]).is_empty() && parse_zones(&[]).is_empty());
    }
}
