//! Bateria e discos, os sensores que os Windows antigos deixam ler sem driver.
//!
//! A saúde dos discos IDE vem do SMART, pelo pedido que o próprio Windows
//! oferece (`\\.\PhysicalDrive0` no NT, `\\.\SMARTVSD` no 98 e no Me): só
//! leitura, uma vez por minuto com a página aberta e a cada cinco sem ela.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::config::{Config, open};
use crate::limits::{self, Alert, Guard, Limit, Unit};
use crate::pages::{Cell, Node, Row, Target, swapped};
use crate::sys::{Sys, percent_or_none, u16_at, windows};
use crate::text::*;
use crate::win::*;

const EVERY_MS: u32 = 60_000;
/// Sem ninguém olhando, só para os avisos.
const GUARD_MS: u32 = 300_000;

struct Disk {
    name: String,
    /// O que o identifica entre reinícios: modelo e número de série.
    key: String,
    readings: Vec<(&'static str, i64, Unit)>,
    /// Os atributos que passaram do limite do fabricante: o disco prevê que vai falhar.
    failing: Vec<String>,
    /// Contagens que deveriam ser zero e não são.
    worrying: Vec<String>,
}

/// Uma medida de agora.
#[derive(Clone)]
pub struct Reading {
    /// Igual em qualquer idioma e a cada reinício: "grupo|sensor".
    pub key: String,
    pub group: String,
    /// O nome do grupo e o da medida, já traduzidos.
    pub device: String,
    pub label: String,
    pub value: i64,
    pub unit: Unit,
    detail: String,
    /// A temperatura principal de um disco, que tem um limite nas Opções.
    pub disk_heat: bool,
}

pub struct Sensors {
    disks: Vec<Disk>,
    read_at: Option<u32>,
    /// As medidas de agora e os limites de cada uma.
    readings: Vec<(Reading, Vec<Limit>)>,
    /// Menor e maior valor de cada leitura.
    range: Vec<(String, i64, i64)>,
    pub guard: Guard,
    /// Discos de que já se avisou que vão falhar.
    told: Vec<String>,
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
const ATTRIBUTES: [(u8, &str, Unit); 9] = [
    (194, "Temperatura", Unit::Celsius),
    (190, "Temperatura do ar", Unit::Celsius),
    (9, "Horas ligado", Unit::Hours),
    (12, "Vezes ligado", Unit::Count),
    (4, "Partidas do motor", Unit::Count),
    (5, "Setores realocados", Unit::Count),
    (197, "Setores à espera de realocação", Unit::Count),
    (198, "Setores ilegíveis", Unit::Count),
    (199, "Erros no cabo (CRC)", Unit::Count),
];

/// Um pedido ao disco `drive`: `command` e `feature` do ATA, e 512 bytes de volta.
/// `page`: qual registro, nos pedidos que leem um; nos outros, 1.
pub fn ask_disk(device: H, drive: u8, command: u8, feature: u8, page: u8) -> Option<Vec<u8>> {
    let mut input = [0u8; 33];
    input[..4].copy_from_slice(&512u32.to_le_bytes());
    let smart = command == 0xB0;
    input[4..11].copy_from_slice(&[feature, 1, page, if smart { 0x4F } else { 0 }, if smart { 0xC2 } else { 0 }, 0xA0 | (drive & 1) << 4, command]);
    input[12] = drive;
    let (mut out, mut got) = ([0u8; 16 + 512], 0);
    let ok = unsafe { DeviceIoControl(device, 0x7C088, input.as_ptr(), 33, out.as_mut_ptr(), 528, &mut got, 0) };
    (ok != 0 && got as usize == 528 && out[4] == 0).then(|| out[16..].to_vec())
}

/// Dois discos do mesmo modelo: o segundo em diante ganha o número.
fn tell_apart(disks: &mut [Disk]) {
    for i in (1..disks.len()).rev() {
        let twins = disks[..i].iter().filter(|other| other.name == disks[i].name).count();
        if twins > 0 {
            disks[i].name += &format!(" ({})", twins + 1);
        }
    }
}

fn read_disks() -> Vec<Disk> {
    let mut disks = Vec::new();
    for drive in 0..4u8 {
        let Some(device) = open_device(&device_path(drive)) else { continue };
        let identity = ask_disk(device, drive, 0xEC, 0, 1);
        let data = ask_disk(device, drive, 0xB0, 0xD0, 1);
        let thresholds = ask_disk(device, drive, 0xB0, 0xD1, 1);
        unsafe { CloseHandle(device) };
        if let (Some(identity), Some(data)) = (identity, data) {
            let name = swapped(&identity, 27..47);
            let readings = attributes(&data);
            let worrying = readings.iter().filter(|(name, value, _)| WORRYING.contains(name) && *value > 0).map(|(name, ..)| tr(name)).collect();
            let failing = thresholds.map(|limits| passed(&data, &limits)).unwrap_or_default();
            disks.push(Disk { key: format!("{name} {}", swapped(&identity, 10..20)).trim().to_string(), name, readings, failing, worrying });
        }
    }
    tell_apart(&mut disks);
    disks
}

/// No 98 e no Me, todos os discos respondem pelo mesmo driver.
pub fn device_path(drive: u8) -> String {
    if windows().nt { format!("\\\\.\\PhysicalDrive{drive}") } else { "\\\\.\\SMARTVSD".to_string() }
}

pub fn open_device(path: &str) -> Option<H> {
    // O driver do 98 só abre com "criar" e sem acesso nenhum pedido.
    if windows().nt { open(path, 0xC000_0000, 3) } else { open(path, 0, 1) }
}

pub const WORRYING: [&str; 3] = ["Setores realocados", "Setores à espera de realocação", "Setores ilegíveis"];

/// A tabela de atributos: 30 de 12 bytes, a partir do terceiro.
fn entries(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data[2..].chunks_exact(12).take(30).filter(|a| a[0] != 0)
}

fn attributes(data: &[u8]) -> Vec<(&'static str, i64, Unit)> {
    let found: Vec<(u8, i64)> = entries(data).map(|a| (a[0], u16_at(a, 5) as i64 | (u16_at(a, 7) as i64) << 16)).collect();
    ATTRIBUTES
        .iter()
        .filter_map(|(id, name, unit)| {
            let (_, raw) = found.iter().find(|(found, _)| found == id)?;
            // Os bytes de cima da temperatura trazem a menor e a maior já vistas.
            let value = if *unit == Unit::Celsius { raw & 0xFF } else { *raw };
            (*unit != Unit::Celsius || (1..=100).contains(&value)).then_some((*name, value, *unit))
        })
        .collect()
}

/// Os atributos críticos que chegaram ao limite gravado pelo fabricante: a nota
/// de agora é o quarto byte de um, e o limite, o segundo do outro.
fn passed(data: &[u8], limits: &[u8]) -> Vec<String> {
    entries(data)
        .filter(|a| a[1] & 1 != 0)
        .filter(|a| entries(limits).any(|l| l[0] == a[0] && l[1] > 0 && a[3] <= l[1]))
        .map(|a| match ATTRIBUTES.iter().find(|(id, ..)| *id == a[0]) {
            Some((_, name, _)) => tr(name),
            None => format!("{} ({})", tr("atributo crítico"), a[0]),
        })
        .collect()
}

impl Sensors {
    pub const fn new() -> Self {
        Self { disks: Vec::new(), read_at: None, readings: Vec::new(), range: Vec::new(), guard: Guard::new(), told: Vec::new() }
    }

    /// Lê tudo e devolve os avisos que chegaram à hora. `watched`: há alguém
    /// olhando os sensores.
    pub fn update(&mut self, sys: &Sys, config: &Config, watched: bool) -> Vec<Alert> {
        let now = unsafe { GetTickCount() };
        // Discos só se alguém vai usar a leitura.
        let failure = config.on("alert.failure", true);
        let wanted = watched || failure || limits::disk_choice(config) > 0 || self.disks.iter().any(|d| d.readings.iter().any(|(name, ..)| limits::rule(config, &format!("{}|{name}", d.key)).is_some()));
        if wanted && self.read_at.is_none_or(|at| now.wrapping_sub(at) >= if watched { EVERY_MS } else { GUARD_MS }) {
            self.disks = read_disks();
            self.read_at = Some(now);
        }
        let mut alerts = Vec::new();
        for disk in self.disks.iter().filter(|d| failure && !d.failing.is_empty()) {
            if !self.told.contains(&disk.key) {
                self.told.push(disk.key.clone());
                let why = fill("no limite: {0}; faça uma cópia do que importa", &[&disk.failing.join(", ")]);
                alerts.push(Alert { title: "Disco prestes a falhar", text: format!("{}\r\n{why}", disk.name), key: format!("{}|state", disk.key) });
            }
        }
        self.readings = self.measure(sys).into_iter().map(|reading| (limits::in_force(config, &reading), reading)).map(|(limits, reading)| (reading, limits)).collect();
        for (reading, limits) in &self.readings {
            match self.range.iter_mut().find(|(key, ..)| *key == reading.key) {
                Some((_, low, high)) => (*low, *high) = ((*low).min(reading.value), (*high).max(reading.value)),
                None => self.range.push((reading.key.clone(), reading.value, reading.value)),
            }
            for limit in limits {
                if self.guard.crossed(&reading.key, *limit, reading.unit, reading.value, now) {
                    alerts.push(Alert::new(reading, *limit));
                }
            }
        }
        alerts
    }

    /// As medidas, na ordem da página.
    fn measure(&self, sys: &Sys) -> Vec<Reading> {
        let mut out = Vec::new();
        let mut add = |group: &str, device: &str, name: &str, label: String, value: i64, unit: Unit, detail: String| {
            out.push(Reading { key: format!("{group}|{name}"), group: group.to_string(), device: device.to_string(), label, value, unit, detail, disk_heat: false });
        };
        let device = tr("Processador");
        if let Some(cpu) = percent_or_none(sys.cpu) {
            add("cpu", &device, "Uso de CPU", tr("Uso de CPU"), cpu, Unit::PerMille, String::new());
        }
        for (i, core) in sys.cores.iter().enumerate().filter(|_| sys.cores.len() > 1) {
            let label = fill("Processador lógico {0}", &[&(i + 1).to_string()]);
            add("cpu", &device, &format!("core{}", i + 1), label, *core as i64, Unit::PerMille, String::new());
        }
        let device = tr("Memória");
        for (name, used, total) in [("RAM usada", sys.ram_used_k, sys.ram_total_k), ("Swap usada", sys.swap_used_k, sys.swap_total_k)] {
            add("memory", &device, name, tr(name), used as i64, Unit::Kilobytes, fill("de {0}", &[&Unit::Kilobytes.text(total as i64)]));
        }
        if let Some(battery) = battery() {
            let device = tr("Bateria");
            let state = if battery.charging { "carregando" } else if battery.plugged { "na tomada, sem carregar" } else { "descarregando" };
            add("battery", &device, "Carga", tr("Carga"), battery.percent as i64, Unit::Percent, tr(state));
            if let Some(seconds) = battery.seconds {
                add("battery", &device, "Tempo restante", tr("Tempo restante"), seconds as i64, Unit::Seconds, String::new());
            }
        }
        for disk in &self.disks {
            for (name, value, unit) in &disk.readings {
                add(&disk.key, &disk.name, name, tr(name), *value, *unit, String::new());
            }
        }
        for disk in &self.disks {
            // A primeira temperatura é a do disco; a do ar só na falta dela.
            if let Some(heat) = out.iter_mut().find(|r| r.group == disk.key && r.unit == Unit::Celsius) {
                heat.disk_heat = true;
            }
        }
        out
    }

    pub fn all(&self) -> &[(Reading, Vec<Limit>)] {
        &self.readings
    }

    pub fn find(&self, key: &str) -> Option<&(Reading, Vec<Limit>)> {
        self.readings.iter().find(|(reading, _)| reading.key == key)
    }

    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (key, name) in [("cpu", "Processador"), ("memory", "Memória"), ("battery", "Bateria")] {
            rows.push(node(key, None, tr(name)));
            self.group(key, &mut rows);
        }
        if !rows.iter().any(|row| row.parent.as_deref() == Some("battery")) {
            rows.push(line("battery|", Some("battery"), tr("indisponível"), String::new(), String::new()));
        }
        // Os discos ficam juntos, cada um com o que é dele.
        rows.push(node("disk", None, tr("Discos")));
        if self.disks.is_empty() {
            rows.push(line("disk|", Some("disk"), format!("SMART: {}", tr("indisponível")), String::new(), String::new()));
        }
        for disk in &self.disks {
            rows.push(node(&disk.key, Some("disk"), disk.name.clone()));
            let (state, detail) = match (disk.failing.is_empty(), disk.worrying.is_empty()) {
                (false, _) => ("Falha prevista", fill("no limite: {0}; faça uma cópia do que importa", &[&disk.failing.join(", ")])),
                (_, false) => ("Atenção", fill("acima de zero: {0}", &[&disk.worrying.join(", ")])),
                _ => ("Sem alertas", tr("o que o próprio disco declara")),
            };
            rows.push(line(&format!("{}|state", disk.key), Some(&disk.key), tr("Estado"), tr(state), detail));
            self.group(&disk.key, &mut rows);
        }
        rows
    }

    fn group(&self, group: &str, rows: &mut Vec<Row>) {
        for (reading, limits) in self.readings.iter().filter(|(reading, _)| reading.group == group) {
            let (low, high) = self.range.iter().find(|(key, ..)| *key == reading.key).map_or((reading.value, reading.value), |(_, low, high)| (*low, *high));
            let cell = |value: i64| Cell { text: reading.unit.text(value), number: Some(value) };
            let now = reading.unit.tenths(reading.value);
            let out = if limits.iter().any(|limit| limit.passed(now)) { tr("fora do limite") } else { String::new() };
            let detail = [out.as_str(), &reading.detail].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            let own = Cell { text: limits_text(reading.unit, limits), number: limits.first().map(|limit| limit.tenths) };
            let cells = vec![Cell { text: reading.label.clone(), number: None }, cell(reading.value), cell(low), cell(high), own, Cell { text: detail, number: None }];
            rows.push(Row { key: reading.key.clone(), parent: Some(group.to_string()), cells, target: Target::Sensor(reading.key.clone()), ..Row::default() });
        }
    }
}

pub fn limits_text(unit: Unit, limits: &[Limit]) -> String {
    limits.iter().map(|limit| limit.text(unit)).collect::<Vec<_>>().join("; ")
}

fn node(key: &str, parent: Option<&str>, name: String) -> Row {
    Row { node: Node::Fixed, ..line(key, parent, name, String::new(), String::new()) }
}

impl Reading {
    /// Se é de um dos discos, que vão todos sob "Discos".
    pub fn of_disk(&self) -> bool {
        !matches!(self.group.as_str(), "cpu" | "memory" | "battery")
    }
}

/// Uma linha sem números: um grupo, um estado ou o que falta.
fn line(key: &str, parent: Option<&str>, name: String, now: String, detail: String) -> Row {
    let cells = [name, now, String::new(), String::new(), String::new(), detail].into_iter().map(|text| Cell { text, number: None }).collect();
    Row { key: key.to_string(), parent: parent.map(str::to_string), cells, ..Row::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discos_iguais_se_distinguem() {
        let disk = |name: &str| Disk { name: name.to_string(), key: String::new(), readings: Vec::new(), failing: Vec::new(), worrying: Vec::new() };
        let mut disks = [disk("A"), disk("B"), disk("A"), disk("A")];
        tell_apart(&mut disks);
        assert_eq!(disks.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["A", "B", "A (2)", "A (3)"]);
    }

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
        assert_eq!(attributes(&data), [("Temperatura", 38, Unit::Celsius), ("Horas ligado", 10000, Unit::Hours)]);
    }

    #[test]
    fn disco_que_vai_falhar() {
        let (mut data, mut limits) = (vec![0u8; 512], vec![0u8; 512]);
        // Setores realocados, crítico, com a nota 30 e o limite 36; a temperatura não é crítica.
        data[2..14].copy_from_slice(&[5, 3, 0, 30, 30, 9, 0, 0, 0, 0, 0, 0]);
        data[14..26].copy_from_slice(&[194, 2, 0, 1, 1, 60, 0, 0, 0, 0, 0, 0]);
        limits[2..4].copy_from_slice(&[194, 50]);
        limits[14..16].copy_from_slice(&[5, 36]);
        assert_eq!(passed(&data, &limits), ["Setores realocados"]);
        limits[15] = 20;
        assert!(passed(&data, &limits).is_empty());
    }

    #[test]
    fn disco_quente_e_disco_falhando_avisam_de_fabrica() {
        let mut config = Config::load(Some("Z:\\nao\\existe.ini".to_string()));
        let sys = Sys::new();
        let mut sensors = Sensors::new();
        let readings = vec![("Temperatura", 61, Unit::Celsius), ("Temperatura do ar", 70, Unit::Celsius)];
        sensors.disks = vec![Disk { name: "HD".to_string(), key: "HD 1".to_string(), readings, failing: vec!["Setores realocados".to_string()], worrying: Vec::new() }];
        // A leitura vale por minutos: o disco de mentira continua ali.
        sensors.read_at = Some(unsafe { GetTickCount() });
        let titles = |alerts: Vec<Alert>| alerts.iter().map(|alert| alert.title).collect::<Vec<_>>();
        assert_eq!(titles(sensors.update(&sys, &config, false)), ["Disco prestes a falhar"]);
        sensors.guard.hurry(10_000);
        // Só a temperatura do disco, não a do ar; e o que vai falhar, uma vez só.
        assert_eq!(titles(sensors.update(&sys, &config, false)), ["Disco quente"]);
        config.set("alert.disk", 0);
        assert!(sensors.find("HD 1|Temperatura").is_some_and(|(_, limits)| limits.len() == 1));
        sensors.update(&sys, &config, false);
        assert!(sensors.find("HD 1|Temperatura").is_some_and(|(_, limits)| limits.is_empty()));
    }

    #[test]
    fn limites_aparecem_na_linha() {
        let mut config = Config::load(Some("Z:\\nao\\existe.ini".to_string()));
        let mut sys = Sys::new();
        (sys.ram_used_k, sys.ram_total_k) = (100 << 10, 200 << 10);
        config.set(&limits::setting("memory|RAM usada"), "2000;900");
        let mut sensors = Sensors::new();
        assert!(sensors.update(&sys, &config, false).is_empty());
        let rows = sensors.rows();
        let ram = rows.iter().find(|row| row.key == "memory|RAM usada").unwrap();
        assert!(ram.cells[4].text.contains("90 MB") && ram.cells[4].text.contains("200 MB"), "{}", ram.cells[4].text);
        assert!(ram.cells[5].text.starts_with("fora do limite"));
    }

    #[test]
    fn nome_do_disco() {
        let mut data = vec![b' '; 512];
        data[54..58].copy_from_slice(b"UQNA");
        assert_eq!(swapped(&data, 27..47), "QUAN");
    }
}
