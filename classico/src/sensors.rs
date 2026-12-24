//! Bateria e discos, os sensores que os Windows antigos deixam ler sem driver.
//!
//! A saúde dos discos IDE vem do SMART, pelo pedido que o próprio Windows
//! oferece (`\\.\PhysicalDrive0` no NT, `\\.\SMARTVSD` no 98 e no Me): só
//! leitura, uma vez por minuto.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::config::open;
use crate::pages::{Cell, Row, swapped};
use crate::sys::{Sys, percent_or_none, u16_at, windows};
use crate::text::*;
use crate::win::*;

const EVERY_MS: u32 = 60_000;

struct Disk {
    name: String,
    readings: Vec<(&'static str, u64, &'static str)>,
}

pub struct Sensors {
    disks: Vec<Disk>,
    read_at: Option<u32>,
    /// Menor e maior valor de cada leitura.
    range: Vec<(String, i64, i64)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Battery {
    pub percent: u32,
    pub plugged: bool,
    pub charging: bool,
    pub seconds: Option<u32>,
}

pub fn battery() -> Option<Battery> {
    let mut status = [0u8; 12];
    if unsafe { GetSystemPowerStatus(status.as_mut_ptr()) } == 0 {
        return None;
    }
    parse_battery(&status)
}

/// `SYSTEM_POWER_STATUS`: tomada, estado, percentual, e quanto falta.
fn parse_battery(status: &[u8; 12]) -> Option<Battery> {
    let seconds = crate::sys::u32_at(status, 4);
    (status[1] & 0x80 == 0 && status[2] <= 100).then(|| Battery {
        percent: status[2] as u32,
        plugged: status[0] == 1,
        charging: status[1] & 8 != 0,
        seconds: (seconds != u32::MAX && status[0] != 1).then_some(seconds),
    })
}

/// Atributos do SMART que dizem algo a quem lê, e a unidade de cada um.
const ATTRIBUTES: [(u8, &str, &str); 9] = [
    (194, "Temperatura", "°C"),
    (190, "Temperatura do ar", "°C"),
    (9, "Horas ligado", "h"),
    (12, "Vezes ligado", ""),
    (4, "Partidas do motor", ""),
    (5, "Setores realocados", ""),
    (197, "Setores à espera de realocação", ""),
    (198, "Setores ilegíveis", ""),
    (199, "Erros no cabo (CRC)", ""),
];

/// Um pedido ao disco `drive`: `command` e `feature` do ATA, e 512 bytes de volta.
fn ask_disk(device: H, drive: u8, command: u8, feature: u8) -> Option<Vec<u8>> {
    let mut input = [0u8; 33];
    input[..4].copy_from_slice(&512u32.to_le_bytes());
    let smart = command == 0xB0;
    input[4..11].copy_from_slice(&[feature, 1, 1, if smart { 0x4F } else { 0 }, if smart { 0xC2 } else { 0 }, 0xA0 | (drive & 1) << 4, command]);
    input[12] = drive;
    let (mut out, mut got) = ([0u8; 16 + 512], 0);
    let ok = unsafe { DeviceIoControl(device, 0x7C088, input.as_ptr(), 33, out.as_mut_ptr(), 528, &mut got, 0) };
    (ok != 0 && got as usize == 528 && out[4] == 0).then(|| out[16..].to_vec())
}

fn read_disks() -> Vec<Disk> {
    let mut disks = Vec::new();
    for drive in 0..4u8 {
        let path = if windows().nt { format!("\\\\.\\PhysicalDrive{drive}") } else { "\\\\.\\SMARTVSD".to_string() };
        let Some(device) = open_device(&path) else { continue };
        let identity = ask_disk(device, drive, 0xEC, 0);
        let data = ask_disk(device, drive, 0xB0, 0xD0);
        unsafe { CloseHandle(device) };
        if let (Some(identity), Some(data)) = (identity, data) {
            disks.push(Disk { name: swapped(&identity, 27..47), readings: attributes(&data) });
        }
    }
    disks
}

fn open_device(path: &str) -> Option<H> {
    // O driver do 98 só abre com "criar" e sem acesso nenhum pedido.
    if windows().nt { open(path, 0xC000_0000, 3) } else { open(path, 0, 1) }
}

/// A tabela de atributos: 30 de 12 bytes, a partir do terceiro.
fn attributes(data: &[u8]) -> Vec<(&'static str, u64, &'static str)> {
    let found: Vec<(u8, u64)> = data[2..].chunks_exact(12).take(30).filter(|a| a[0] != 0).map(|a| (a[0], u16_at(a, 5) as u64 | (u16_at(a, 7) as u64) << 16)).collect();
    ATTRIBUTES
        .iter()
        .filter_map(|(id, name, unit)| {
            let (_, raw) = found.iter().find(|(found, _)| found == id)?;
            // Os bytes de cima da temperatura trazem a menor e a maior já vistas.
            let value = if *unit == "°C" { raw & 0xFF } else { *raw };
            (*unit != "°C" || (1..=100).contains(&value)).then_some((*name, value, *unit))
        })
        .collect()
}

impl Sensors {
    pub const fn new() -> Self {
        Self { disks: Vec::new(), read_at: None, range: Vec::new() }
    }

    fn row(&mut self, group: &str, name: &str, value: i64, show: impl Fn(i64) -> String, detail: String) -> Row {
        let key = format!("{group}|{name}");
        let (low, high) = match self.range.iter_mut().find(|(k, ..)| *k == key) {
            Some((_, low, high)) => {
                (*low, *high) = ((*low).min(value), (*high).max(value));
                (*low, *high)
            }
            None => {
                self.range.push((key.clone(), value, value));
                (value, value)
            }
        };
        let cell = |v: i64| Cell { text: show(v), number: Some(v) };
        Row { key, parent: Some(group.to_string()), cells: vec![Cell { text: tr(name), number: None }, cell(value), cell(low), cell(high), Cell { text: detail, number: None }], ..Row::default() }
    }

    pub fn rows(&mut self, sys: &Sys) -> Vec<Row> {
        let group = |name: &str| Row {
            key: name.to_string(),
            cells: core::iter::once(Cell { text: name.to_string(), number: None }).chain((0..4).map(|_| Cell::default())).collect(),
            ..Row::default()
        };
        let now = unsafe { GetTickCount() };
        if self.read_at.is_none_or(|at| now.wrapping_sub(at) >= EVERY_MS) {
            self.disks = read_disks();
            self.read_at = Some(now);
        }
        let per_mille = |v: i64| percent(v as u32);
        let mut rows = Vec::new();
        let name = tr("Processador");
        rows.push(group(&name));
        if let Some(cpu) = percent_or_none(sys.cpu) {
            rows.push(self.row(&name, "Uso de CPU", cpu, per_mille, String::new()));
        }
        for (i, core) in sys.cores.iter().enumerate().filter(|_| sys.cores.len() > 1) {
            let label = fill("Processador lógico {0}", &[&(i + 1).to_string()]);
            rows.push(self.row(&name, &label, *core as i64, per_mille, String::new()));
        }
        let name = tr("Memória");
        rows.push(group(&name));
        let k = |v: i64| size((v as u64) << 10);
        rows.push(self.row(&name, "RAM usada", sys.ram_used_k as i64, k, fill("de {0}", &[&k(sys.ram_total_k as i64)])));
        rows.push(self.row(&name, "Swap usada", sys.swap_used_k as i64, k, fill("de {0}", &[&k(sys.swap_total_k as i64)])));

        let name = tr("Bateria");
        rows.push(group(&name));
        match battery() {
            Some(battery) => {
                let state = if battery.charging { "carregando" } else if battery.plugged { "na tomada, sem carregar" } else { "descarregando" };
                rows.push(self.row(&name, "Carga", battery.percent as i64, |v| format!("{v} %"), tr(state)));
                if let Some(seconds) = battery.seconds {
                    rows.push(self.row(&name, "Tempo restante", seconds as i64, |v| duration(v as u64), String::new()));
                }
            }
            None => rows.push(self.absent(&name, tr("indisponível"))),
        }
        let name = tr("Disco");
        if self.disks.is_empty() {
            rows.push(group(&name));
            rows.push(self.absent(&name, format!("SMART: {}", tr("indisponível"))));
        }
        for disk in core::mem::take(&mut self.disks) {
            rows.push(group(&disk.name));
            for (name, value, unit) in &disk.readings {
                rows.push(self.row(&disk.name, name, *value as i64, |v| format!("{} {unit}", thousands(v as u64)).trim().to_string(), String::new()));
            }
            self.disks.push(disk);
        }
        rows
    }

    fn absent(&self, group: &str, text: String) -> Row {
        let cells = core::iter::once(Cell { text, number: None }).chain((0..4).map(|_| Cell::default())).collect();
        Row { key: format!("{group}|"), parent: Some(group.to_string()), cells, ..Row::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bateria() {
        assert_eq!(parse_battery(&[0, 1, 80, 0, 16, 14, 0, 0, 0, 0, 0, 0]), Some(Battery { percent: 80, plugged: false, charging: false, seconds: Some(3600) }));
        assert_eq!(parse_battery(&[1, 8, 50, 0, 255, 255, 255, 255, 0, 0, 0, 0]), Some(Battery { percent: 50, plugged: true, charging: true, seconds: None }));
        assert_eq!(parse_battery(&[1, 128, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn atributos_do_disco() {
        let mut data = vec![0u8; 512];
        data[2..14].copy_from_slice(&[194, 0, 0, 100, 100, 38, 0, 12, 0, 60, 0, 0]);
        data[14..26].copy_from_slice(&[9, 0, 0, 100, 100, 0x10, 0x27, 0, 0, 0, 0, 0]);
        data[26..38].copy_from_slice(&[190, 0, 0, 100, 100, 200, 0, 0, 0, 0, 0, 0]);
        assert_eq!(attributes(&data), [("Temperatura", 38, "°C"), ("Horas ligado", 10000, "h")]);
    }

    #[test]
    fn nome_do_disco() {
        let mut data = vec![b' '; 512];
        data[54..58].copy_from_slice(b"UQNA");
        assert_eq!(swapped(&data, 27..47), "QUAN");
    }
}
