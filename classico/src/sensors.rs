//! Os sensores: o uso do processador, da memória, dos discos e da rede, medidos a
//! cada tique, e o que os Windows antigos deixam ler sem driver.
//!
//! `power.rs` traz a bateria e as zonas térmicas (2000 e XP); `board.rs`, o chip da
//! placa-mãe (95, 98 e Me), só com a opção `sensors.direct`. A saúde dos discos IDE vem do SMART, pelo pedido que o próprio Windows
//! oferece (`\\.\PhysicalDrive0` no NT, `\\.\SMARTVSD` no 98 e no Me): só
//! leitura, uma vez por minuto com a página aberta e a cada cinco sem ela.

pub mod board;
mod power;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::config::{Config, open};
use crate::disks::{Load, OLDEST, Rates, about, read_load};
use crate::hardware::Clock;
use crate::limits::{self, Alert, Guard, Limit, Unit};
use crate::outside::Shown;
use crate::pages::{Cell, Node, Row, Target, drives, swapped};
use crate::past::{History, UNKNOWN};
use crate::sys::{Sys, percent_or_none, u16_at, windows};
use crate::text::*;
use crate::win::*;

const EVERY_MS: u32 = 60_000;
/// Sem ninguém olhando, só para os avisos.
const GUARD_MS: u32 = 300_000;

/// De quanto em quanto se perguntam a bateria, as zonas e o chip da placa-mãe.
const POWER_MS: u32 = 10_000;
const BOARD_MS: u32 = 3_000;
/// Ler o chip da placa-mãe pelas portas: só com o consentimento da pessoa.
pub const DIRECT: &str = "sensors.direct";

/// Os ramos da página, na ordem dela: a chave e o nome.
const ROOTS: [(&str, &str); 8] = [("cpu", "Processador"), ("memory", "Memória"), ("windows", "Windows"), ("board", BOARD), ("battery", "Bateria"), ("disk", "Discos"), ("net", "Placas de rede"), (OUTSIDE, "Sensores externos")];
const OUTSIDE: &str = "outside";
const BOARD: &str = "Placa-mãe";

struct Disk {
    /// O número dele no Windows.
    drive: u8,
    /// Respondeu ao SMART?
    smart: bool,
    name: String,
    /// O que o identifica entre reinícios: modelo e número de série.
    key: String,
    readings: Vec<(&'static str, i64, Unit)>,
    /// A nota de vida que resta, de 0 a 100, nos que têm células que se gastam.
    life: Option<(i64, String)>,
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
    /// O ramo em que ela fica, e o grupo dentro dele; iguais quando não há outro nível.
    pub root: &'static str,
    pub group: String,
    /// O nome do grupo e o da medida, já traduzidos.
    pub device: String,
    pub label: String,
    pub value: i64,
    pub unit: Unit,
    /// O que ela diz, quando não é um número; aí não tem limite nem gráfico.
    pub words: String,
    detail: String,
    /// A temperatura principal de um disco, que tem um limite nas Opções.
    pub disk_heat: bool,
}

impl Reading {
    pub fn measurable(&self) -> bool {
        self.words.is_empty()
    }

    /// O valor de agora, por extenso.
    pub fn now(&self) -> String {
        if self.measurable() { self.unit.text(self.value) } else { self.words.clone() }
    }

    /// Numa linha só, com o aparelho quando ele não é o próprio ramo.
    pub fn short(&self) -> String {
        if self.group == self.root { self.label.clone() } else { format!("{} · {}", self.label, self.device) }
    }
}

struct Seen {
    key: String,
    low: i64,
    high: i64,
    sum: i64,
    count: i64,
    /// O que já passou, das que um gráfico mostra.
    past: Option<(Unit, History)>,
    now: u32,
}

/// As medidas que sempre têm gráfico na Performance, além das temperaturas e do consumo.
pub const DRAWN: [&str; 10] = [
    "cpu|Frequência",
    "cpu|Tempo privilegiado",
    "cpu|Tempo em DPC",
    "cpu|Tempo em interrupções",
    "cpu|Trocas de contexto por segundo",
    "cpu|Chamadas ao sistema por segundo",
    "cpu|Interrupções por segundo",
    "windows|Processos",
    "windows|Threads",
    "windows|Identificadores",
];

/// Onde fica gravado que a pessoa quer um gráfico do sensor `key`.
pub fn chart_setting(key: &str) -> String {
    format!("chart.{}", key.replace(['=', '\r', '\n'], "-"))
}

/// Uma medida como os gráficos a guardam: o que pode ser negativo soma um tanto, e o que vem de
/// fora vai em centésimos.
pub fn drawn(unit: Unit, value: i64) -> u32 {
    let value = if matches!(unit, Unit::Outside(_)) { value / 10 } else { value };
    value.saturating_add(zero(unit) as i64).clamp(0, UNKNOWN as i64 - 1) as u32
}

pub fn undrawn(unit: Unit, value: u32) -> i64 {
    let value = value as i64 - zero(unit) as i64;
    if matches!(unit, Unit::Outside(_)) { value * 10 } else { value }
}

/// Onde fica o zero desta medida, como ela é guardada.
pub fn zero(unit: Unit) -> u32 {
    match unit {
        // O sinal de um rádio não desce de -120 dBm.
        Unit::Signal => 120,
        Unit::Outside(_) => 100_000_000,
        _ => 0,
    }
}

pub struct Sensors {
    disks: Vec<Disk>,
    read_at: Option<u32>,
    /// As medidas de agora e os limites de cada uma.
    readings: Vec<(Reading, Vec<Limit>)>,
    /// Menor e maior valor de cada leitura, a soma de todas e quantas foram.
    range: Vec<Seen>,
    /// A energia que saiu de cada bateria, em miliwatts vezes milésimos de segundo, e quando
    /// se contou.
    spent: Vec<(String, u64, u32)>,
    /// O sinal e a velocidade do rádio de cada placa sem fio, pelo número dela.
    radios: Vec<(u32, i32, u64)>,
    radio_at: Option<u32>,
    pub guard: Guard,
    /// Discos de que já se avisou que vão falhar.
    told: Vec<String>,
    /// A última leitura dos contadores de cada disco, e o que se tirou dela.
    loads: Vec<(u8, Load, Option<Rates>)>,
    /// Cada unidade: a letra, o espaço livre e o total.
    spaces: Vec<(char, u64, u64)>,
    clock: Clock,
    clocked: Option<(u32, String)>,
    /// Os caminhos das baterias, quando foram procuradas, e o que cada uma respondeu.
    batteries: Vec<String>,
    sought_at: Option<u32>,
    inner: Vec<Vec<power::Measure>>,
    zones: Vec<power::Zone>,
    /// Este Windows responde pelas zonas? Quem nunca respondeu só volta a ser
    /// perguntado de minuto em minuto.
    power_at: Option<u32>,
    /// O chip da placa-mãe: procurado uma vez, depois que a pessoa consente.
    chip: Option<Option<board::Chip>>,
    board: board::Measures,
    board_at: Option<u32>,
    /// Os conectores em que alguma ventoinha já girou.
    spun: Vec<usize>,
    /// Os objetos de janela e de desenho em uso, e quando se contou.
    objects: Option<[u32; 2]>,
    counted_at: Option<u32>,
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

/// Atributos do SMART que dizem algo a quem lê, e a unidade de cada um. Os que
/// juntam mais de uma conta num número só ficam na página Discos.
const ATTRIBUTES: [(u8, &str, Unit); 16] = [
    (194, "Temperatura", Unit::Celsius),
    (190, "Temperatura do ar", Unit::Celsius),
    (9, "Horas ligado", Unit::Hours),
    (12, "Vezes ligado", Unit::Count),
    (4, "Partidas do motor", Unit::Count),
    (5, "Setores realocados", Unit::Count),
    (197, "Setores à espera de realocação", Unit::Count),
    (198, "Setores ilegíveis", Unit::Count),
    (187, "Erros não corrigíveis", Unit::Count),
    (199, "Erros no cabo (CRC)", Unit::Count),
    (196, "Realocações", Unit::Count),
    (10, "Novas tentativas de girar", Unit::Count),
    (184, "Erros de ponta a ponta", Unit::Count),
    (191, "Impactos", Unit::Count),
    (192, "Recolhimentos por falta de energia", Unit::Count),
    (193, "Recolhimentos da cabeça", Unit::Count),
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
    let nt = windows().nt;
    let mut disks = Vec::new();
    for drive in 0..if nt { 16 } else { 4 } {
        // Sem direito de administrador, os contadores ainda respondem.
        let Some(device) = open_device(&device_path(drive)).or_else(|| nt.then(|| open(&device_path(drive), 0, 3)).flatten()) else { continue };
        let identity = ask_disk(device, drive, 0xEC, 0, 1);
        let data = ask_disk(device, drive, 0xB0, 0xD0, 1);
        let thresholds = ask_disk(device, drive, 0xB0, 0xD1, 1);
        let about = nt.then(|| self::about(device)).flatten();
        unsafe { CloseHandle(device) };
        if let (Some(identity), Some(data)) = (identity, data) {
            let name = swapped(&identity, 27..47);
            let readings = attributes(&data);
            let worrying = readings.iter().filter(|(name, value, _)| WORRYING.contains(name) && *value > 0).map(|(name, ..)| tr(name)).collect();
            let failing = thresholds.map(|limits| passed(&data, &limits)).unwrap_or_default();
            disks.push(Disk { drive, smart: true, key: format!("{name} {}", swapped(&identity, 10..20)).trim().to_string(), name, readings, life: if solid(&identity, &data) { life(&data) } else { None }, failing, worrying });
        } else if nt && read_load(drive).is_some() {
            // SCSI, USB e os que não respondem ao SMART: só a carga.
            let about = about.unwrap_or_default();
            let (name, serial) = (if about.name.is_empty() { tr("Disco sem nome") } else { about.name }, about.serial);
            disks.push(Disk { drive, smart: false, key: format!("{name} {serial}").trim().to_string(), name, readings: Vec::new(), life: None, failing: Vec::new(), worrying: Vec::new() });
        }
    }
    // Os que não dizem o número de série não podem ficar com a mesma chave.
    for i in (1..disks.len()).rev() {
        let twins = disks[..i].iter().filter(|other: &&Disk| other.key == disks[i].key).count();
        if twins > 0 {
            disks[i].key += &format!(" ({})", twins + 1);
        }
    }
    tell_apart(&mut disks);
    disks
}

/// Memória flash? Os primeiros não diziam a rotação: valem se também não contam nada de
/// motor nem de cabeça. Nos discos de pratos, os números do desgaste são outra coisa.
pub fn solid(identity: &[u8], data: &[u8]) -> bool {
    match u16_at(identity, 434) {
        1 => true,
        0 => !entries(data).any(|a| matches!(a[0], 3 | 7 | 10)),
        _ => false,
    }
}

/// A nota do atributo que conta o desgaste: quanto da vida ainda resta.
pub fn life(data: &[u8]) -> Option<(i64, String)> {
    let (id, note) = [231, 202, 233, 177, 169, 173].into_iter().find_map(|id| entries(data).find(|a| a[0] == id && (1..=100).contains(&a[3])).map(|a| (id, a[3])))?;
    let name = match id {
        231 | 202 | 169 => "Vida restante",
        233 => "Indicador de desgaste",
        _ => "Desgaste das células",
    };
    Some((note as i64, fill("a nota do atributo {0}, {1}", &[&id.to_string(), &tr(name)])))
}

/// No 98 e no Me, todos os discos respondem pelo mesmo driver.
pub fn device_path(drive: u8) -> String {
    if windows().nt { format!("\\\\.\\PhysicalDrive{drive}") } else { "\\\\.\\SMARTVSD".to_string() }
}

pub fn open_device(path: &str) -> Option<H> {
    // O driver do 98 só abre com "criar" e sem acesso nenhum pedido.
    if windows().nt { open(path, 0xC000_0000, 3) } else { open(path, 0, 1) }
}

pub const WORRYING: [&str; 4] = ["Setores realocados", "Setores à espera de realocação", "Setores ilegíveis", "Erros não corrigíveis"];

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
            let fits = match unit {
                Unit::Celsius => (1..=100).contains(&value),
                Unit::Hours => value as u64 <= OLDEST,
                _ => true,
            };
            fits.then_some((*name, value, *unit))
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
    pub fn new() -> Self {
        Self {
            disks: Vec::new(),
            read_at: None,
            readings: Vec::new(),
            range: Vec::new(),
            spent: Vec::new(),
            radios: Vec::new(),
            radio_at: None,
            guard: Guard::new(),
            told: Vec::new(),
            loads: Vec::new(),
            spaces: Vec::new(),
            clock: Clock::default(),
            clocked: None,
            batteries: Vec::new(),
            sought_at: None,
            inner: Vec::new(),
            zones: Vec::new(),
            power_at: None,
            chip: None,
            board: board::Measures::default(),
            board_at: None,
            spun: Vec::new(),
            objects: None,
            counted_at: None,
        }
    }

    /// O que se pergunta de tempos em tempos.
    fn ask(&mut self, config: &Config, now: u32) {
        let due = |at: Option<u32>, every: u32| at.is_none_or(|at| now.wrapping_sub(at) >= every);
        self.clocked = self.clock.read();
        let drives: Vec<u8> = self.disks.iter().map(|disk| disk.drive).collect();
        self.loads.retain(|(drive, ..)| drives.contains(drive));
        for drive in drives {
            let known = self.loads.iter().position(|(number, ..)| *number == drive);
            // Num intervalo curto demais a conta sai torta.
            if known.is_some_and(|i| self.loads[i].1.age() < 500) {
                continue;
            }
            match (read_load(drive), known) {
                (Some(load), Some(i)) => self.loads[i] = (drive, load, Some(load.since(&self.loads[i].1))),
                (Some(load), None) => self.loads.push((drive, load, None)),
                (None, Some(i)) => self.loads[i].2 = None,
                (None, None) => {}
            }
        }
        let windows = windows();
        if windows.nt && windows.major >= 5 {
            let seek = due(self.sought_at, EVERY_MS);
            if seek {
                self.sought_at = Some(now);
                self.batteries = power::batteries();
            }
            if due(self.power_at, POWER_MS) {
                self.power_at = Some(now);
                self.inner = self.batteries.iter().filter_map(|path| power::battery(path)).collect();
                if seek || !self.zones.is_empty() {
                    self.zones = power::zones();
                }
                self.count_energy(now);
            }
        }
        // Sem placa sem fio da última vez, só se procura de minuto em minuto.
        if windows.nt && due(self.radio_at, if self.radios.is_empty() { EVERY_MS } else { POWER_MS }) {
            self.radio_at = Some(now);
            self.radios = crate::network::signals(&crate::network::wired());
        }
        if !windows.nt && !config.on(DIRECT, false) {
            (self.chip, self.board) = (None, board::Measures::default());
        } else if !windows.nt && due(self.board_at, BOARD_MS) {
            self.board_at = Some(now);
            if let Some(chip) = *self.chip.get_or_insert_with(|| board::find(&mut board::Ports)) {
                self.board = chip.read(&mut board::Ports);
                for (connector, rpm) in &self.board.fans {
                    if *rpm > 0 && !self.spun.contains(connector) {
                        self.spun.push(*connector);
                    }
                }
            }
        }
    }

    /// Soma o que cada bateria entregou desde a última vez.
    fn count_energy(&mut self, now: u32) {
        for (i, measures) in self.inner.iter().enumerate() {
            let group = if self.inner.len() == 1 { "battery".to_string() } else { format!("battery{}", i + 1) };
            let Some((_, power, _, flow)) = measures.iter().find(|(name, ..)| *name == "Taxa de carga ou descarga") else { continue };
            let power = if *flow == tr("descarregando") { *power as u64 } else { 0 };
            match self.spent.iter_mut().find(|(key, ..)| *key == group) {
                Some((_, sum, at)) => {
                    // Um vão longo (suspensão) não é consumo.
                    *sum += power * now.wrapping_sub(*at).min(3 * POWER_MS) as u64;
                    *at = now;
                }
                None => self.spent.push((group, 0, now)),
            }
        }
    }

    /// Lê tudo e devolve os avisos que chegaram à hora. `watched`: há alguém
    /// olhando os sensores.
    pub fn update(&mut self, sys: &Sys, config: &Config, watched: bool) -> Vec<Alert> {
        let now = unsafe { GetTickCount() };
        // Discos só se alguém vai usar a leitura.
        let failure = config.on("alert.failure", true);
        let chosen = ["limit.", "chart."].iter().any(|start| !config.names(start).is_empty()) || config.get(crate::tray::SENSORS).is_some_and(|list| !list.is_empty()) || crate::trayicons::heats(config).iter().any(|slot| slot.shown(config));
        let wanted = watched || failure || chosen || limits::disk_choice(config) > 0;
        if wanted && self.read_at.is_none_or(|at| now.wrapping_sub(at) >= if watched { EVERY_MS } else { GUARD_MS }) {
            self.disks = read_disks();
            self.spaces = drives().into_iter().filter(|drive| drive.kind == "Disco local").filter_map(|drive| drive.space.map(|(free, total)| (drive.letter, free, total))).collect();
            self.read_at = Some(now);
        }
        self.ask(config, now);
        // Abre cada processo: só com alguém olhando ou com um limite nisso.
        if (watched || config.names("limit.windows").iter().any(|name| name.contains("Objetos"))) && self.counted_at.is_none_or(|at| now.wrapping_sub(at) >= POWER_MS) {
            self.counted_at = Some(now);
            self.objects = sys.objects().map(|objects| objects.map(|(total, ..)| total));
        }
        let mut alerts = Vec::new();
        for disk in self.disks.iter().filter(|d| failure && !d.failing.is_empty()) {
            if !self.told.contains(&disk.key) {
                self.told.push(disk.key.clone());
                let why = fill("no limite: {0}; faça uma cópia do que importa", &[&disk.failing.join(", ")]);
                alerts.push(Alert { title: "Disco prestes a falhar", text: format!("{}\r\n{why}", disk.name), page: crate::pages::SENSORS, key: format!("{}|state", disk.key) });
            }
        }
        self.readings = self.measure(sys, config.on("net.bits", false)).into_iter().map(|reading| (limits::in_force(config, &reading), reading)).map(|(limits, reading)| (reading, limits)).collect();
        let chosen = config.names("chart.");
        let on_tray: Vec<String> = crate::trayicons::wanted(config).iter().filter(|slot| slot.icon >= crate::trayicons::HEAT).flat_map(|slot| slot.sensors(config, &self.readings)).flatten().collect();
        for (reading, limits) in self.readings.iter().filter(|(reading, _)| reading.measurable()) {
            let at = match self.range.iter().position(|seen| seen.key == reading.key) {
                Some(at) => at,
                None => {
                    self.range.push(Seen { key: reading.key.clone(), low: reading.value, high: reading.value, sum: 0, count: 0, past: None, now: UNKNOWN });
                    self.range.len() - 1
                }
            };
            let seen = &mut self.range[at];
            (seen.low, seen.high, seen.sum, seen.count) = (seen.low.min(reading.value), seen.high.max(reading.value), seen.sum.saturating_add(reading.value), seen.count + 1);
            let kept = matches!(reading.unit, Unit::Celsius | Unit::Power) || DRAWN.contains(&reading.key.as_str()) || on_tray.contains(&reading.key) || !chosen.is_empty() && chosen.contains(&chart_setting(&reading.key));
            if kept {
                seen.past.get_or_insert_with(|| (reading.unit, History::default()));
                seen.now = drawn(reading.unit, reading.value);
            }
            for limit in limits {
                if self.guard.crossed(&reading.key, *limit, reading.unit, reading.value, now) {
                    alerts.push(Alert::new(reading, *limit));
                }
            }
        }
        // As que não vieram desta vez ficam em branco.
        for seen in &mut self.range {
            let now = core::mem::replace(&mut seen.now, UNKNOWN);
            if let Some((_, past)) = &mut seen.past {
                past.skip(sys.missed);
                past.push(now);
            }
        }
        alerts
    }

    /// As medidas, na ordem da página: as de um ramo juntas, e nele primeiro as que
    /// não são de um grupo só.
    fn measure(&self, sys: &Sys, bits: bool) -> Vec<Reading> {
        let mut out = Vec::new();
        let mut push = |root: &'static str, group: &str, device: &str, name: &str, label: String, value: i64, unit: Unit, detail: String| {
            out.push(Reading { key: format!("{group}|{name}"), root, group: group.to_string(), device: device.to_string(), label, value, unit, words: String::new(), detail, disk_heat: false });
        };

        let device = root_name("cpu");
        let mut add = |name: &str, label: String, value: i64, unit: Unit, detail: String| push("cpu", "cpu", &device, name, label, value, unit, detail);
        if let Some(cpu) = percent_or_none(sys.cpu) {
            add("Uso de CPU", tr("Uso de CPU"), cpu, Unit::PerMille, String::new());
        }
        for (i, core) in sys.cores.iter().enumerate().filter(|_| sys.cores.len() > 1) {
            let label = fill("Processador lógico {0}", &[&(i + 1).to_string()]);
            add(&format!("core{}", i + 1), label, *core as i64, Unit::PerMille, String::new());
        }
        if let Some((index, most)) = sys.cores.iter().enumerate().rev().max_by_key(|(_, share)| **share).filter(|_| sys.cores.len() > 1) {
            add("Processador lógico mais ocupado", tr("Processador lógico mais ocupado"), *most as i64, Unit::PerMille, fill("agora é o {0}", &[&(index + 1).to_string()]));
        }
        let parts = [("Tempo privilegiado", "quanto do tempo é do próprio Windows e dos drivers"), ("Tempo em DPC", "o que os drivers adiam das interrupções; alto, trava o som e o mouse"), ("Tempo em interrupções", "o hardware pedindo atenção")];
        for ((name, why), value) in parts.into_iter().zip(sys.parts.into_iter().flatten()) {
            add(name, tr(name), value as i64, Unit::PerMille, tr(why));
        }
        if let Some((mhz, detail)) = &self.clocked {
            add("Frequência", tr("Frequência"), *mhz as i64, Unit::Megahertz, detail.clone());
        }
        for (name, count) in [("Trocas de contexto por segundo", sys.pace.switches), ("Chamadas ao sistema por segundo", sys.pace.calls), ("Interrupções por segundo", sys.pace.interrupts)] {
            if let Some(count) = count {
                add(name, tr(name), count as i64, Unit::Count, String::new());
            }
        }

        let device = root_name("memory");
        for (name, used, total) in [("RAM usada", sys.ram_used_k, sys.ram_total_k), ("Swap usada", sys.swap_used_k, sys.swap_total_k)] {
            let share = percent(crate::sys::permille(used as u64, total as u64));
            push("memory", "memory", &device, name, tr(name), used as i64, Unit::Kilobytes, format!("{share} · {}", fill("de {0}", &[&Unit::Kilobytes.text(total as i64)])));
        }
        let free = sys.ram_total_k.saturating_sub(sys.ram_used_k);
        push("memory", "memory", &device, "RAM disponível", tr("RAM disponível"), free as i64, Unit::Kilobytes, tr("o que os programas ainda podem pedir sem ir ao disco"));
        if let Some(peak) = sys.shares.map(|shares| shares.peak).filter(|peak| *peak > 0) {
            push("memory", "memory", &device, "Maior uso da swap", tr("Maior uso da swap"), peak as i64, Unit::Kilobytes, tr("desde que o Windows ligou"));
        }
        if let Some(faults) = sys.faults {
            push("memory", "memory", &device, "Páginas buscadas por segundo", tr("Páginas buscadas por segundo"), faults as i64, Unit::Count, tr("pedaços de memória que não estavam à mão, da RAM ou do disco"));
        }
        for (name, count) in [("Páginas lidas do disco por segundo", sys.pace.page_in), ("Páginas gravadas no disco por segundo", sys.pace.page_out), ("Páginas descartadas por segundo", sys.pace.dropped)] {
            if let Some(count) = count {
                push("memory", "memory", &device, name, tr(name), count as i64, Unit::Count, String::new());
            }
        }
        if let Some(shares) = sys.shares {
            for (name, amount) in [("Memória comprometida", shares.commit), ("Pool paginado", shares.paged), ("Pool não paginado", shares.nonpaged), ("Cache de arquivos", shares.cache)] {
                push("memory", "memory", &device, name, tr(name), amount as i64, Unit::Kilobytes, String::new());
            }
        }

        let device = root_name("windows");
        let mut add = |name: &str, value: i64, unit: Unit, detail: &str| push("windows", "windows", &device, name, tr(name), value, unit, tr(detail));
        let running = || sys.processes.iter().filter(|process| process.pid != 0);
        if running().next().is_some() {
            add("Processos", running().count() as i64, Unit::Count, "abertos agora");
            add("Threads", running().map(|process| process.threads as i64).sum(), Unit::Count, "de todos os processos");
        }
        if running().any(|process| process.handles.is_some()) {
            add("Identificadores", running().filter_map(|process| process.handles).map(i64::from).sum(), Unit::Count, "arquivos, chaves e outros objetos abertos; se só cresce, um programa os esquece abertos");
        }
        if let Some([windows, drawing]) = self.objects.map(|[drawing, windows]| [windows, drawing]) {
            add("Objetos de desenho (GDI) da sessão", drawing as i64, Unit::Count, "");
            add("Objetos de janela (USER) da sessão", windows as i64, Unit::Count, "");
        }
        if let Some((open, resent)) = sys.links {
            add("Conexões TCP estabelecidas", open as i64, Unit::Count, "");
            if let Some(resent) = resent {
                add("Segmentos TCP reenviados", resent as i64, Unit::Count, "por segundo; muitos o tempo todo são uma rede que perde pacotes");
            }
        }
        add("Tempo ligado", crate::sys::uptime() as i64, Unit::Seconds, "");

        let device = root_name("board");
        for (name, value, unit, detail) in self.on_board() {
            push("board", "board", &device, &name, localized(&name), value, unit, detail);
        }

        let device = root_name("battery");
        if let Some(battery) = battery() {
            let state = if battery.charging { "carregando" } else if battery.plugged { "na tomada, sem carregar" } else { "descarregando" };
            push("battery", "battery", &device, "Carga", tr("Carga da bateria"), battery.percent as i64, Unit::Percent, tr(state));
            if let Some(seconds) = battery.seconds {
                push("battery", "battery", &device, "Tempo restante", tr("Tempo restante"), seconds as i64, Unit::Seconds, String::new());
            }
        }
        for (i, measures) in self.inner.iter().enumerate() {
            // Com uma só, o que ela diz fica junto do que o Windows diz.
            let number = (i + 1).to_string();
            let (group, name) = if self.inner.len() == 1 { ("battery".to_string(), device.clone()) } else { (format!("battery{number}"), fill("Bateria {0}", &[&number])) };
            for (label, value, unit, detail) in measures {
                push("battery", &group, &name, label, tr(label), *value, *unit, detail.clone());
            }
            if let Some((_, sum, _)) = self.spent.iter().find(|(key, ..)| *key == group) {
                push("battery", &group, &name, "Energia gasta", tr("Energia gasta"), (sum / 3_600_000) as i64, Unit::Energy, tr("o que saiu da bateria desde que o programa abriu"));
            }
        }

        let device = root_name("disk");
        if let Some((read, written)) = sys.disk {
            for (name, value) in [("Leitura", read), ("Gravação", written)] {
                push("disk", "disk", &device, name, tr(name), value as i64, Unit::Rate, tr("todos os discos juntos"));
            }
        }
        // De que disco é cada unidade, o 95 e o 98 nem sempre dizem: ficam aqui.
        for (letter, free, total) in &self.spaces {
            let used = crate::sys::permille((total - free) >> 10, total >> 10) as i64;
            let label = fill("Espaço usado em {0}", &[&format!("{letter}:")]);
            push("disk", "disk", &device, &format!("Espaço usado em {letter}:"), label, used, Unit::PerMille, fill("{0} livres de {1}", &[&size(*free), &size(*total)]));
            push("disk", "disk", &device, &format!("livre {letter}:"), fill("Espaço livre em {0}", &[&format!("{letter}:")]), (free >> 10) as i64, Unit::Kilobytes, String::new());
        }
        for disk in &self.disks {
            let mut add = |name: &str, value: i64, unit: Unit, detail: String| push("disk", &disk.key, &disk.name, name, tr(name), value, unit, detail);
            for (name, value, unit) in &disk.readings {
                add(name, *value, *unit, String::new());
            }
            if let Some((note, detail)) = &disk.life {
                add("Vida restante", *note, Unit::Percent, detail.clone());
            }
            let Some((_, load, rates)) = self.loads.iter().find(|(drive, ..)| *drive == disk.drive) else { continue };
            for (name, bytes) in [("Lido", load.read), ("Gravado", load.written)] {
                add(name, (bytes >> 10) as i64, Unit::Kilobytes, tr("desde que o Windows ligou"));
            }
            add("Pedidos divididos", load.splits as i64, Unit::Count, tr("desde que o Windows ligou; muitos são sinal de arquivos em pedaços"));
            let Some(rates) = rates.as_ref() else { continue };
            if let Some(busy) = rates.busy {
                add("Carga", busy as i64, Unit::PerMille, tr("quanto do tempo o disco passou ocupado; 100 % = saturado, mesmo com pouca velocidade"));
            }
            for (name, bytes) in ["Leitura", "Gravação"].into_iter().zip(rates.bytes) {
                add(name, bytes as i64, Unit::Rate, String::new());
            }
            for (name, wait) in ["Tempo por operação", "Tempo por leitura", "Tempo por gravação"].into_iter().zip(rates.waits) {
                // Sem nada pedido não há demora.
                add(name, wait.unwrap_or(0) as i64, Unit::Wait, if wait.is_none() { tr("sem pedidos agora") } else { String::new() });
            }
            for (name, done) in ["Leituras por segundo", "Gravações por segundo"].into_iter().zip(rates.done) {
                add(name, done as i64, Unit::Count, String::new());
            }
            add("Pedidos na fila", rates.queue as i64, Unit::Count, tr("os que esperam a vez neste instante"));
        }

        let device = root_name("net");
        if let Some((down, up)) = sys.net {
            for (name, value) in [("Recebendo", down), ("Enviando", up)] {
                push("net", "net", &device, name, tr(name), value as i64, Unit::Traffic(bits), tr(if sys.lists_adapters { "todas as placas juntas" } else { "só a conexão discada" }));
            }
        }
        let replies = sys.network.latest();
        let cards: Vec<&crate::sys::Adapter> = sys.adapters.iter().filter(|adapter| adapter.up).collect();
        for (i, card) in cards.iter().enumerate() {
            // Duas iguais se distinguem pelo endereço, que não muda.
            let twin = cards.iter().enumerate().any(|(other, own)| other != i && own.name == card.name);
            let name = if twin { format!("{} ({})", card.name, card.mac) } else { card.name.clone() };
            let group = format!("net:{name}");
            let mut add = |label: &str, value: i64, unit: Unit, detail: String| push("net", &group, &name, label, tr(label), value, unit, detail);
            add("Recebendo", card.down_rate as i64, Unit::Traffic(bits), String::new());
            add("Enviando", card.up_rate as i64, Unit::Traffic(bits), String::new());
            if card.speed > 0 {
                // Em décimos de %, no sentido mais ocupado.
                let used = (card.down_rate.max(card.up_rate) * 8000 / card.speed as u64).min(1000);
                add("Uso da placa", used as i64, Unit::PerMille, fill("do enlace de {0}", &[&link(card.speed)]));
                add("Velocidade do enlace", card.speed as i64 / 8, Unit::Traffic(true), tr("a que a placa combinou com o outro lado; uma queda costuma ser cabo, porta ou sinal"));
            }
            let since = tr("desde que o programa abriu");
            for (way, (pace, moved)) in [("Pacotes recebidos por segundo", "Recebido"), ("Pacotes enviados por segundo", "Enviado")].into_iter().enumerate() {
                add(pace, card.seen.pace[way] as i64, Unit::Count, String::new());
                add(moved, (card.seen.bytes[way] >> 10) as i64, Unit::Kilobytes, since.clone());
            }
            if let Some((_, signal, speed)) = self.radios.iter().find(|(index, ..)| *index == card.index) {
                add("Força do sinal", *signal as i64, Unit::Signal, tr("-50 é ótimo; abaixo de -75 começa a falhar"));
                if *speed > 0 {
                    add("Velocidade do rádio", *speed as i64 / 8, Unit::Traffic(true), String::new());
                }
            }
            add("Pacotes com erro", card.errors.iter().map(|count| *count as i64).sum(), Unit::Count, tr("desde que o Windows ligou a placa"));
            add("Pacotes descartados", card.discards.iter().map(|count| *count as i64).sum(), Unit::Count, tr("desde que o Windows ligou a placa"));
            for reply in replies.iter().filter(|reply| reply.card == card.index) {
                let mut add = |whole: &str, value: i64, unit: Unit, detail: String| push("net", &group, &name, &whole.replace("{0}", &reply.address), fill(whole, &[&reply.address]), value, unit, detail);
                let (whole, detail) = if reply.name { ("Nomes por {0}", "quanto o servidor DNS demora a resolver um nome") } else { ("Resposta de {0}", "ida e volta de um eco até o roteador ou o servidor DNS") };
                // Quem calou não tem um tempo: as perdas é que contam.
                if let Some(took) = reply.took {
                    add(whole, took as i64, Unit::Wait, tr(detail));
                }
                if !reply.name {
                    add("Perdidas para {0}", reply.lost as i64, Unit::PerMille, tr("das perguntas desde que se começou a medir"));
                }
            }
        }

        for device in crate::outside::devices(bits) {
            for line in device.lines {
                let (value, unit, words) = match line.value {
                    Shown::Number(value, unit) => (value, unit, String::new()),
                    Shown::Words(words) => (0, Unit::Count, words),
                };
                out.push(Reading { key: line.key, root: OUTSIDE, group: device.group.clone(), device: device.name.clone(), label: line.name, value, unit, words, detail: line.detail, disk_heat: false });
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

    /// O que se sabe da placa-mãe: o chip dela, no 95, 98 e Me; as zonas, no 2000 e no XP.
    fn on_board(&self) -> Vec<(String, i64, Unit, String)> {
        let mut out = Vec::new();
        for zone in &self.zones {
            out.push((format!("Zona {}", zone.name), zone.celsius, Unit::Celsius, zone.detail()));
        }
        let chip = self.chip.flatten().map_or("", |chip| chip.name);
        for (name, celsius) in &self.board.heats {
            // Uma entrada sem sensor também marca alguma coisa.
            let detail = if name.starts_with("Entrada") { fill("{0}; só vale se a placa tiver um sensor ligado aqui", &[chip]) } else { chip.to_string() };
            out.push((name.clone(), *celsius, Unit::Celsius, detail));
        }
        // Um conector que já girou continua na lista mesmo parado: é o que permite
        // avisar de uma ventoinha que parou.
        for (connector, rpm) in self.board.fans.iter().filter(|(connector, _)| self.spun.contains(connector)) {
            out.push((format!("Ventoinha {connector}"), *rpm, Unit::Rpm, chip.to_string()));
        }
        for (name, millivolts, known) in &self.board.volts {
            let detail = if *known { chip.to_string() } else { fill("{0}; como chega ao chip, sem o divisor que a placa usa", &[chip]) };
            out.push((name.clone(), *millivolts, Unit::Voltage, detail));
        }
        out
    }

    /// Para a ficha da placa-mãe: o nome, o valor e o detalhe de cada um.
    pub fn board_now(&self) -> Vec<(String, String, String)> {
        self.readings.iter().map(|(reading, _)| reading).filter(|reading| reading.root == "board").map(|reading| (reading.label.clone(), reading.now(), reading.detail.clone())).collect()
    }

    /// Por que não há nada da placa-mãe.
    fn no_board(&self) -> &'static str {
        match (windows().nt, self.chip) {
            (true, _) => "neste Windows, a placa-mãe só responde a um driver",
            (_, None) => "há como ler o chip da placa: Opções, aba Sensores",
            _ => "nenhum chip conhecido respondeu",
        }
    }

    /// As fontes de fora mudaram: o que se guardou delas pode já ser de outra medida.
    pub fn forget_outside(&mut self) {
        self.range.retain(|seen| !seen.key.starts_with(crate::outside::GROUP));
    }

    pub fn all(&self) -> &[(Reading, Vec<Limit>)] {
        &self.readings
    }

    /// Uma medida que a pessoa pôs num gráfico, pelo nome gravado: a leitura de agora, se há,
    /// e o que já passou.
    pub fn charted(&self, setting: &str) -> (Option<&Reading>, Option<&(Unit, History)>) {
        let past = self.range.iter().find(|seen| seen.past.is_some() && chart_setting(&seen.key) == setting).and_then(|seen| seen.past.as_ref());
        (self.readings.iter().map(|(reading, _)| reading).find(|reading| chart_setting(&reading.key) == setting), past)
    }

    /// O que já passou de uma medida.
    pub fn past(&self, key: &str) -> Option<&(Unit, History)> {
        self.range.iter().find(|seen| seen.key == key)?.past.as_ref()
    }

    pub fn find(&self, key: &str) -> Option<&(Reading, Vec<Limit>)> {
        self.readings.iter().find(|(reading, _)| reading.key == key)
    }

    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        // O que vem de fora só existe se a pessoa cadastrou alguma fonte.
        let any = |root: &str| self.readings.iter().any(|(reading, _)| reading.root == root);
        for (root, name) in ROOTS.into_iter().filter(|(root, _)| *root != OUTSIDE || any(OUTSIDE)) {
            rows.push(node(root, None, tr(name)));
            let start = rows.len();
            self.group(root, &mut rows);
            if root == "disk" {
                // Os discos ficam juntos, cada um com o que é dele.
                self.disks.iter().for_each(|disk| self.disk(disk, &mut rows));
                if self.disks.is_empty() {
                    rows.push(line("disk|", Some("disk"), format!("SMART: {}", tr("indisponível")), String::new(), String::new()));
                }
            } else {
                let mut last = root;
                for (reading, _) in self.readings.iter().filter(|(reading, _)| reading.root == root && reading.group != root) {
                    if reading.group != last {
                        last = &reading.group;
                        rows.push(Row { device: true, ..node(last, Some(root), reading.device.clone()) });
                        self.group(last, &mut rows);
                    }
                }
            }
            if rows.len() == start {
                let why = if root == "board" { tr(self.no_board()) } else { String::new() };
                rows.push(line(&format!("{root}|"), Some(root), tr("indisponível"), String::new(), why));
            }
        }
        rows
    }

    fn disk(&self, disk: &Disk, rows: &mut Vec<Row>) {
        rows.push(Row { device: true, ..node(&disk.key, Some("disk"), disk.name.clone()) });
        let (state, detail) = match (disk.failing.is_empty(), disk.worrying.is_empty()) {
            _ if !disk.smart => ("indisponível", tr("este disco não responde ao SMART")),
            (false, _) => ("Falha prevista", fill("no limite: {0}; faça uma cópia do que importa", &[&disk.failing.join(", ")])),
            (_, false) => ("Atenção", fill("acima de zero: {0}", &[&disk.worrying.join(", ")])),
            _ => ("Sem alertas", tr("o que o próprio disco declara")),
        };
        rows.push(line(&format!("{}|state", disk.key), Some(&disk.key), tr("Estado"), tr(state), detail));
        self.group(&disk.key, rows);
    }

    /// Uma linha que só tem palavras ("Nublado"): não tem limite, nem gráfico.
    pub fn worded(&self, key: &str) -> bool {
        self.find(key).is_some_and(|(reading, _)| !reading.measurable())
    }

    fn group(&self, group: &str, rows: &mut Vec<Row>) {
        for (reading, limits) in self.readings.iter().filter(|(reading, _)| reading.group == group) {
            let seen = self.range.iter().find(|seen| seen.key == reading.key);
            let [low, middle, high] = seen.map_or([reading.value; 3], |seen| [seen.low, seen.sum / seen.count, seen.high]);
            let cell = |value: i64| if reading.measurable() { Cell { text: reading.unit.text(value), number: Some(value) } } else { Cell { text: String::new(), number: None } };
            let first = Cell { text: reading.now(), ..cell(reading.value) };
            let now = reading.unit.tenths(reading.value);
            let out = if limits.iter().any(|limit| limit.passed(now)) { tr("fora do limite") } else { String::new() };
            let detail = [out.as_str(), &reading.detail].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            let own = Cell { text: limits_text(reading.unit, limits), number: limits.first().map(|limit| limit.tenths) };
            let cells = vec![Cell { text: reading.label.clone(), number: None }, first, cell(low), cell(middle), cell(high), own, Cell { text: detail, number: None }];
            rows.push(Row { key: reading.key.clone(), parent: Some(group.to_string()), cells, target: Target::Sensor(reading.key.clone()), ..Row::default() });
        }
    }
}

/// O nome de um ramo da página.
pub fn root_name(root: &str) -> String {
    ROOTS.iter().find(|(key, _)| *key == root).map(|(_, name)| tr(name)).unwrap_or_default()
}

pub fn limits_text(unit: Unit, limits: &[Limit]) -> String {
    limits.iter().map(|limit| limit.text(unit)).collect::<Vec<_>>().join("; ")
}

fn node(key: &str, parent: Option<&str>, name: String) -> Row {
    Row { node: Node::Fixed, ..line(key, parent, name, String::new(), String::new()) }
}

/// O nome de um sensor da placa-mãe: "Ventoinha 2" e "Zona THM0" se traduzem inteiros.
fn localized(name: &str) -> String {
    for whole in ["Ventoinha {0}", "Zona {0}", "Entrada {0}", "Tensão da entrada {0}"] {
        if let Some(rest) = name.strip_prefix(whole.trim_end_matches("{0}")) {
            return fill(whole, &[rest]);
        }
    }
    tr(name)
}

/// A velocidade de um enlace: "100 Mbps".
fn link(bits: u32) -> String {
    match bits {
        _ if bits >= 1_000_000_000 => format!("{} Gbps", number(bits / 100_000_000)),
        _ if bits >= 1_000_000 => format!("{} Mbps", number(bits / 100_000)),
        _ => format!("{} kbps", number(bits / 100)),
    }
}

fn number(value: u32) -> String {
    limits::number(value as i64)
}

/// Uma linha sem números: um grupo, um estado ou o que falta.
fn line(key: &str, parent: Option<&str>, name: String, now: String, detail: String) -> Row {
    let cells = [name, now, String::new(), String::new(), String::new(), String::new(), detail].into_iter().map(|text| Cell { text, number: None }).collect();
    Row { key: key.to_string(), parent: parent.map(str::to_string), cells, ..Row::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discos_iguais_se_distinguem() {
        let disk = |name: &str| Disk { drive: 0, smart: true, life: None, name: name.to_string(), key: String::new(), readings: Vec::new(), failing: Vec::new(), worrying: Vec::new() };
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
        sensors.disks = vec![Disk { drive: 200, smart: true, life: None, name: "HD".to_string(), key: "HD 1".to_string(), readings, failing: vec!["Setores realocados".to_string()], worrying: Vec::new() }];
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

    /// Lê os sensores do computador em que o teste roda e os mostra (`--nocapture`).
    #[test]
    fn sensores_desta_maquina() {
        let config = Config::load(Some("Z:\\nao\\existe.ini".to_string()));
        let (mut sys, mut sensors) = (Sys::new(), Sensors::new());
        for _ in 0..4 {
            sys.tick();
            sensors.update(&sys, &config, true);
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
        let rows = sensors.rows();
        for row in &rows {
            std::println!("{} = {}", row.key, row.cells.iter().map(|cell| cell.text.as_str()).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" | "));
        }
        assert!(rows.iter().any(|row| row.key == "memory|RAM usada"));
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
        assert!(ram.cells[5].text.contains("90 MB") && ram.cells[5].text.contains("200 MB"), "{}", ram.cells[5].text);
        assert!(ram.cells[6].text.starts_with("fora do limite"));
    }

    /// Tudo o que se mede, com valores inventados: chaves únicas, ramos em ordem e o
    /// que cada unidade mostra.
    #[test]
    fn todas_as_medidas() {
        let mut sys = Sys::new();
        let card = |mac: &str| crate::sys::Adapter { name: "Placa".to_string(), mac: mac.to_string(), up: true, speed: 100_000_000, down_rate: 1_250_000, ..Default::default() };
        (sys.adapters, sys.lists_adapters, sys.net) = (vec![card("AA"), card("BB")], true, Some((2_500_000, 0)));
        (sys.disk, sys.parts, sys.faults) = (Some((3 << 20, 0)), Some([100, 20, 5]), Some(1234));
        let mut sensors = Sensors::new();
        let mut data = vec![0u8; 512];
        data[2..14].copy_from_slice(&[177, 0, 0, 87, 87, 0, 0, 0, 0, 0, 0, 0]);
        sensors.disks = vec![Disk { drive: 200, smart: true, name: "HD".to_string(), key: "HD 1".to_string(), readings: vec![("Temperatura", 40, Unit::Celsius)], life: life(&data), failing: Vec::new(), worrying: Vec::new() }];
        let before = Load { tick: 1000, at: 10_000_000, idle: 5_000_000, ..Default::default() };
        let after = Load { tick: 2000, at: 20_000_000, idle: 12_500_000, read: 4 << 20, count: [50, 0], time: [2_500_000, 0], queue: 2, ..Default::default() };
        sensors.loads = vec![(200, after, Some(after.since(&before)))];
        sensors.inner = vec![vec![("Tensão", 12_140, Unit::Voltage, String::new())], vec![("Taxa de carga ou descarga", 22_250, Unit::Power, String::new())]];
        sensors.zones = vec![power::Zone { name: "THM0".to_string(), celsius: 55, critical: Some(100), ..Default::default() }];
        sensors.board = board::Measures { heats: vec![("Entrada 2".to_string(), 45)], fans: vec![(1, 0), (2, 0)], volts: vec![("Tensão da entrada 2".to_string(), 3296, false)] };
        sensors.spun = vec![1];
        let list = sensors.measure(&sys, true);
        let shown = |key: &str| list.iter().find(|r| r.key == key).map(|r| r.unit.text(r.value).replace(&region(0xE, ","), "_").replace(&region(0xF, "."), "'")).unwrap_or_default();
        assert_eq!([shown("HD 1|Carga"), shown("HD 1|Leitura"), shown("HD 1|Tempo por leitura"), shown("HD 1|Leituras por segundo"), shown("HD 1|Vida restante")], ["25_0 %", "4_0 MB/s", "5_0 ms", "50", "87 %"]);
        assert_eq!([shown("net:Placa (AA)|Recebendo"), shown("net:Placa (BB)|Uso da placa"), shown("net|Recebendo")], ["10_0 Mbps", "10_0 %", "20_0 Mbps"]);
        assert_eq!([shown("battery1|Tensão"), shown("battery2|Taxa de carga ou descarga")], ["12_140 V", "22_2 W"]);
        assert_eq!([shown("board|Zona THM0"), shown("board|Entrada 2"), shown("board|Ventoinha 1"), shown("board|Tensão da entrada 2"), shown("board|Ventoinha 2")], ["55 °C", "45 °C", "Parada", "3_296 V", ""]);
        assert_eq!([shown("cpu|Tempo privilegiado"), shown("memory|Páginas buscadas por segundo")], ["10_0 %", "1'234"]);
        let mut roots: Vec<&str> = list.iter().map(|r| r.root).filter(|root| *root != OUTSIDE).collect();
        roots.dedup();
        assert_eq!(roots, ["cpu", "memory", "windows", "board", "battery", "disk", "net"]);
        assert_eq!([shown("HD 1|Lido"), shown("HD 1|Pedidos divididos"), shown("net:Placa (AA)|Velocidade do enlace")], ["4_0 MB", "0", "100 Mbps"]);
        for reading in &list {
            assert_eq!(list.iter().filter(|other| other.key == reading.key).count(), 1, "{}", reading.key);
        }
        sensors.readings = list.into_iter().map(|reading| (reading, Vec::new())).collect();
        let rows = sensors.rows();
        for row in &rows {
            assert_eq!(rows.iter().filter(|other| other.key == row.key).count(), 1, "{}", row.key);
            assert!(row.parent.as_ref().is_none_or(|parent| rows.iter().any(|other| other.key == *parent)), "{}", row.key);
        }
    }

    #[test]
    fn nome_do_disco() {
        let mut data = vec![b' '; 512];
        data[54..58].copy_from_slice(b"UQNA");
        assert_eq!(swapped(&data, 27..47), "QUAN");
    }
}
