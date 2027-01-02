//! Seção "Sensores": temperaturas, consumo, ventoinhas, tensões e a saúde dos
//! discos e da bateria, com o que o Windows entrega e, se o usuário instalar o
//! driver PawnIO, também o que só se lê de dentro do kernel (`kernel`).
//!
//! - **O que muda a cada tique** (uso, memória, carga dos discos, rede): vem do
//!   coletor, em `live`.
//! - **Discos**: temperatura e saúde pelo driver de armazenamento (a página de
//!   saúde do NVMe; os atributos SMART nos SATA; as páginas de registro dos SAS, em
//!   `scsi`).
//! - **Processador**: o medidor de energia que o Windows expõe em algumas
//!   máquinas (EMI). A temperatura de cada núcleo vem de `kernel`.
//! - **Placa-mãe**: as zonas térmicas da ACPI, pelos contadores do Windows; as
//!   ventoinhas e tensões vêm de `kernel`.
//! - **Bateria**: o driver de cada bateria.
//! - **Sinal** do Wi-Fi e da rede celular (`radio`), **sensores do Windows** (luz, clima
//!   e movimento, `ambient`), **bateria do que está sem fio** (`accessories`) e o que um
//!   **no-break** conta pelo USB (`ups`).
//! - **Nota de saúde** dos discos (`grade`), que é conta nossa, e os **erros de hardware** que o
//!   Windows anotou desde que ligou (`errors`).
//! - **GPU**: o que `gpu` e `gpuvendor` já leem.
//!
//! Discos e baterias podem demorar a responder: tudo o que não é GPU é lido
//! numa thread à parte, que publica um retrato. Com alguém olhando
//! (`watch`), ela lê a cada poucos segundos; sem ninguém, bem mais devagar, e
//! só o que não acorda um disco parado.
//!
//! Cada leitura pode trazer o limite do fabricante, e o usuário pode dar o
//! dele a qualquer sensor (`Rule`): `Guard` avisa quando um dos dois é passado.

use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CR_SUCCESS,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_NO_BUFFERING, FILE_FLAGS_AND_ATTRIBUTES, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, GetLogicalDrives, OPEN_EXISTING};
use windows::Win32::Storage::IscsiDisc::{ATA_PASS_THROUGH_EX, IOCTL_ATA_PASS_THROUGH, IOCTL_SCSI_PASS_THROUGH, SCSI_PASS_THROUGH};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    GUID_DEVINTERFACE_DISK, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_PREDICT_FAILURE, IOCTL_STORAGE_QUERY_PROPERTY,
    SMART_RCV_DRIVE_DATA,
};
use windows::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::Win32::System::Power::{
    GUID_DEVICE_BATTERY, GUID_DEVICE_ENERGY_METER, GetDevicePowerState, IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_STATUS,
    IOCTL_BATTERY_QUERY_TAG, IOCTL_EMI_GET_MEASUREMENT, IOCTL_EMI_GET_METADATA, IOCTL_EMI_GET_METADATA_SIZE, IOCTL_EMI_GET_VERSION,
};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::core::{BOOL, GUID, PCWSTR, w};

use crate::gpu::GpuLive;
use crate::metrics::{History, Metrics};
use crate::perf::thousands;
use crate::sections::{Data, Row};
use crate::ui::wide;

mod accessories;
pub use accessories::low_energy;
mod ambient;
pub mod live;
mod radio;
pub use radio::{generation, mobiles, wifi_cards};
mod scsi;
mod errors;
mod enclosure;
mod grade;
mod members;
mod notebook;
mod ups;
pub mod usb;

// --- O que é um sensor ----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Temperature,
    Fan,
    Power,
    Voltage,
    Current,
    Clock,
    Light,
    Percent,
    /// Bytes por segundo, num disco.
    Rate,
    /// Bytes por segundo, na rede: exibido em bytes ou em bits, conforme as Opções.
    Traffic,
    /// Quanto demora a responder, em milissegundos.
    Time,
    /// Quanto falta para algo terminar, em minutos.
    Span,
    /// Energia, em watts-hora.
    Energy,
    /// Bytes: o que passou, ou o que ainda cabe.
    Data,
    /// Água, em litros por hora.
    Flow,
    /// Quantos por segundo, ou quantos agora.
    Activity,
    /// A força de um sinal de rádio, em %.
    Signal,
    /// Do ar.
    Humidity,
    Pressure,
    /// Quanto resta (ou já se foi) do que se gasta, em %.
    Life,
    /// Erros, ciclos: só cresce, e devagar.
    Count,
    /// Imagens por segundo.
    Frames,
    // Os que só vêm de fora do computador (`outside`).
    /// Ligado (1) ou desligado (0).
    Switch,
    Wind,
    Rain,
    /// Uma direção, em graus.
    Angle,
    /// Partículas e gases no ar.
    Dust,
    Gas,
    Noise,
    Distance,
    Weight,
    Volume,
    /// Uma parte de cem que não é uso de nada: as nuvens, a chance de chuva.
    Share,
    /// Um número sem unidade conhecida.
    Plain,
    /// O que não é uma grandeza só: a posição, o movimento.
    Motion,
    /// Um estado em palavras: o céu, de onde vem a energia.
    State,
    /// Horas de uso, estados: não oscila, não tem mínimo nem máximo.
    Health,
    /// Um atributo SMART como o disco o informa.
    Smart,
    /// O que identifica o dispositivo.
    Device,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Temperature => "Temperatura",
            Kind::Fan => "Ventoinha",
            Kind::Power => "Consumo",
            Kind::Voltage => "Tensão",
            Kind::Current => "Corrente",
            Kind::Light => "Luminosidade",
            Kind::Clock => "Frequência",
            Kind::Percent => "Uso",
            Kind::Share => "Porcentagem",
            Kind::Rate => "Velocidade",
            Kind::Traffic => "Tráfego",
            Kind::Time => "Tempo",
            Kind::Span => "Duração",
            Kind::Energy => "Energia",
            Kind::Data => "Dados",
            Kind::Flow => "Vazão",
            Kind::Activity => "Atividade",
            Kind::Signal => "Sinal",
            Kind::Humidity => "Umidade",
            Kind::Pressure => "Pressão",
            Kind::Life => "Vida útil",
            Kind::Count => "Contagem",
            Kind::Frames => "Quadros",
            Kind::Motion => "Movimento",
            Kind::Switch => "Liga e desliga",
            Kind::Wind => "Vento",
            Kind::Rain => "Chuva",
            Kind::Angle => "Direção",
            Kind::Dust => "Partículas",
            Kind::Gas => "Gás",
            Kind::Noise => "Ruído",
            Kind::Distance => "Distância",
            Kind::Weight => "Peso",
            Kind::Volume => "Volume",
            Kind::Plain => "Número",
            Kind::State => "Estado",
            Kind::Health => "Saúde",
            Kind::Smart => "SMART",
            Kind::Device => "Dispositivo",
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Kind::Temperature => "°C",
            Kind::Fan => "RPM",
            Kind::Power => "W",
            Kind::Voltage => "V",
            Kind::Current => "A",
            Kind::Light => "lx",
            Kind::Clock => "MHz",
            Kind::Rate => "MB/s",
            Kind::Traffic if crate::perf::net_bits() => "Mbps",
            Kind::Traffic => "MB/s",
            Kind::Time => "ms",
            Kind::Span => "min",
            Kind::Energy => "Wh",
            Kind::Data => "GB",
            Kind::Flow => "L/h",
            Kind::Activity | Kind::Count | Kind::Plain | Kind::Switch | Kind::State => "",
            Kind::Wind => "km/h",
            Kind::Rain => "mm",
            Kind::Angle => "°",
            Kind::Dust => "µg/m³",
            Kind::Gas => "ppm",
            Kind::Noise => "dB",
            Kind::Distance => "m",
            Kind::Weight => "kg",
            Kind::Volume => "L",
            Kind::Frames => "fps",
            Kind::Pressure => "hPa",
            _ => "%",
        }
    }

    /// Quanto vale, no número guardado, uma unidade de `unit`.
    fn scale(self) -> f32 {
        match self {
            Kind::Traffic if crate::perf::net_bits() => 125_000.0,
            Kind::Rate | Kind::Traffic => 1_048_576.0,
            Kind::Data => 1_073_741_824.0,
            _ => 1.0,
        }
    }

    pub fn text(self, value: f32) -> String {
        let number = |places: usize| format!("{value:.places$}").replace('.', ",");
        // Só as casas que dizem algo: 21, 21,5 ou 0,125.
        let short = || {
            let places = if value.abs() >= 100.0 { 1 } else if value.abs() >= 1.0 { 2 } else { 3 };
            let text = number(places);
            text.trim_end_matches('0').trim_end_matches(',').to_string()
        };
        match self {
            Kind::Switch => if value != 0.0 { "Ligado" } else { "Desligado" }.to_string(),
            Kind::Plain => short(),
            Kind::Distance if value.abs() >= 1000.0 => format!("{:.1} km", value / 1000.0).replace('.', ","),
            Kind::Distance | Kind::Weight | Kind::Volume => format!("{} {}", short(), self.unit()),
            Kind::Rain | Kind::Noise => format!("{} {}", number(1), self.unit()),
            Kind::Angle => format!("{}°", number(0)),
            Kind::Wind | Kind::Dust | Kind::Gas => format!("{} {}", number(0), self.unit()),
            // Quase todo sensor informa graus inteiros: a casa só aparece quando há.
            Kind::Temperature if (value - value.round()).abs() < 0.05 => format!("{} °C", number(0)),
            Kind::Temperature => format!("{} °C", number(1)),
            Kind::Fan if value < 1.0 => "Parada".to_string(),
            Kind::Fan => format!("{} RPM", thousands(value as u64)),
            Kind::Power => format!("{} W", number(1)),
            Kind::Voltage => format!("{} V", number(3)),
            Kind::Current => format!("{} A", number(2)),
            Kind::Light => format!("{} lx", thousands(value.max(0.0) as u64)),
            Kind::Clock => format!("{} MHz", thousands(value.max(0.0) as u64)),
            Kind::Rate => format!("{}/s", crate::perf::bytes(value as f64)),
            Kind::Data => crate::perf::bytes(value as f64),
            Kind::Traffic => crate::perf::traffic(value as f64),
            Kind::Time => format!("{} ms", number(if value >= 0.095 || value == 0.0 { 1 } else { 2 })),
            Kind::Span if value < 59.5 => format!("{} min", number(0)),
            Kind::Span if value < 2880.0 => format!("{} h {:02} min", value.round() as u64 / 60, value.round() as u64 % 60),
            Kind::Span => hours((value / 60.0) as u64),
            Kind::Energy if value >= 999.95 => format!("{:.2} kWh", value / 1000.0).replace('.', ","),
            Kind::Energy => format!("{} Wh", number(1)),
            Kind::Activity | Kind::Count => thousands(value.max(0.0).round() as u64),
            Kind::Pressure => format!("{} hPa", number(0)),
            Kind::Frames => format!("{} fps", number(0)),
            Kind::Flow => format!("{} L/h", number(1)),
            Kind::Percent => crate::perf::percent_text(value as f64),
            _ => format!("{} %", number(0)),
        }
    }

    /// O valor em até quatro letras, para o ícone da bandeja.
    pub fn digits(self, value: f32) -> String {
        match self {
            Kind::Temperature => format!("{value:.0}"),
            Kind::Power if value < 9.95 => format!("{value:.1}W"),
            Kind::Power => format!("{value:.0}W"),
            Kind::Voltage if value < 9.995 => format!("{value:.2}"),
            Kind::Voltage => format!("{value:.1}"),
            Kind::Current if value < 9.95 => format!("{value:.1}A"),
            Kind::Current => format!("{value:.0}A"),
            Kind::Pressure | Kind::Frames | Kind::Flow | Kind::Wind | Kind::Angle | Kind::Noise => format!("{value:.0}"),
            Kind::Switch => if value != 0.0 { "ON" } else { "OFF" }.to_string(),
            Kind::Plain | Kind::Rain | Kind::Dust | Kind::Gas | Kind::Distance | Kind::Weight | Kind::Volume if value.abs() < 9.95 => {
                let text = format!("{value:.1}");
                text.strip_suffix(".0").unwrap_or(&text).to_string()
            }
            Kind::Plain if value < 0.0 && value > -999.5 => format!("{value:.0}"),
            Kind::Plain | Kind::Rain | Kind::Dust | Kind::Gas | Kind::Distance | Kind::Weight | Kind::Volume => compact(value, 1000.0, ["", "k", "M", "G"]),
            Kind::Fan | Kind::Clock | Kind::Light | Kind::Activity | Kind::Count => compact(value, 1000.0, ["", "k", "M", "G"]),
            Kind::Traffic if crate::perf::net_bits() => compact(value * 8.0, 1000.0, ["b", "k", "M", "G"]),
            Kind::Rate | Kind::Traffic | Kind::Data => compact(value, 1024.0, ["B", "K", "M", "G"]),
            Kind::Time | Kind::Energy if value < 9.95 => format!("{value:.1}"),
            Kind::Time | Kind::Energy => compact(value, 1000.0, ["", "k", "M", "G"]),
            Kind::Span if value < 59.5 => format!("{value:.0}m"),
            Kind::Span if value >= 6000.0 => format!("{:.0}d", (value / 1440.0).floor()),
            Kind::Span => format!("{:.0}h{:02}", (value.round() / 60.0).floor(), value.round() as u64 % 60),
            _ => format!("{value:.0}%"),
        }
    }

    /// É um número, e por isso vai para o ícone, o popup, os gráficos e os limites?
    pub fn measurable(self) -> bool {
        !matches!(self, Kind::Health | Kind::Smart | Kind::Device | Kind::Motion | Kind::State)
    }

    /// O que muda tão devagar que não se diz que oscila.
    fn slow(self) -> bool {
        matches!(self, Kind::Life | Kind::Count)
    }

    /// Vai de 0 a 100?
    pub fn percent(self) -> bool {
        matches!(self, Kind::Percent | Kind::Share | Kind::Signal | Kind::Humidity | Kind::Life)
    }
}

/// Um número em até quatro letras: "850", "9.9k", "12M".
fn compact(value: f32, step: f32, names: [&str; 4]) -> String {
    let (mut value, mut place) = (value.max(0.0), 0);
    while value >= 999.5 && place < 3 {
        (value, place) = (value / step, place + 1);
    }
    if place > 0 && value < 9.95 { format!("{value:.1}{}", names[place]) } else { format!("{value:.0}{}", names[place]) }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Number(f32),
    Text(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Reading {
    pub name: String,
    pub kind: Kind,
    pub value: Value,
    pub detail: String,
    /// O limite de cima que o fabricante informa.
    pub limit: Option<f32>,
    pub alarm: Alarm,
}

/// Quem decide se um sensor avisa, enquanto o usuário não disser.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Alarm {
    /// Só avisa se o usuário pedir.
    #[default]
    Quiet,
    /// A temperatura que representa o dispositivo: a escolha das Opções.
    Main,
    /// Avisa no limite do fabricante.
    Maker,
}

impl Reading {
    pub(crate) fn limited(mut self, limit: Option<f32>, alarm: Alarm) -> Self {
        (self.limit, self.alarm) = (limit, alarm);
        self
    }
}

/// O que segurou cada chip na leitura anterior, e quantas vezes cada motivo começou.
#[derive(Default)]
struct Restraint {
    now: Vec<&'static str>,
    seen: Vec<(&'static str, u32)>,
}

static RESTRAINTS: Mutex<std::collections::BTreeMap<String, Restraint>> = Mutex::new(std::collections::BTreeMap::new());
const COUNTED: &str = "o número é de quantas vezes o programa viu começar";

impl Restraint {
    /// Um motivo conta quando aparece; enquanto continua, é a mesma vez.
    fn note(&mut self, now: &[&'static str]) {
        for reason in now.iter().filter(|reason| !self.now.contains(reason)) {
            match self.seen.iter_mut().find(|(known, _)| known == reason) {
                Some((_, count)) => *count += 1,
                None => self.seen.push((reason, 1)),
            }
        }
        self.now = now.to_vec();
    }
}

/// Anota o que segura `chip` agora e devolve quantas vezes cada motivo já começou.
fn restrained(chip: &str, now: &[&'static str]) -> Vec<(&'static str, u32)> {
    let mut all = lock(&RESTRAINTS);
    let one = all.entry(chip.to_string()).or_default();
    one.note(now);
    one.seen.clone()
}

/// Os motivos já acontecidos, com a conta dos que o programa viu. `before`: os que o próprio
/// processador guarda desde que ligou.
fn with_counts(before: &[&'static str], seen: &[(&'static str, u32)]) -> String {
    let count = |reason: &str| seen.iter().find(|(known, _)| *known == reason).map(|(_, count)| *count);
    let later = seen.iter().map(|(reason, _)| *reason).filter(|reason| !before.contains(reason));
    let all: Vec<String> = before.iter().copied().chain(later).map(|reason| count(reason).map_or(reason.to_string(), |count| format!("{reason} (×{count})"))).collect();
    if all.is_empty() { "nada".to_string() } else { all.join(", ") }
}

pub(crate) fn number(name: impl Into<String>, kind: Kind, value: f32, detail: impl Into<String>) -> Reading {
    Reading { name: name.into(), kind, value: Value::Number(value), detail: detail.into(), limit: None, alarm: Alarm::Quiet }
}

pub(crate) fn words(name: impl Into<String>, kind: Kind, value: impl Into<String>, detail: impl Into<String>) -> Reading {
    Reading { name: name.into(), kind, value: Value::Text(value.into()), detail: detail.into(), limit: None, alarm: Alarm::Quiet }
}

pub const NOT_REPORTED: &str = "não informado";
/// Os estados de um disco que merecem um aviso.
const FAILING: &str = "Falha prevista";
const WARNING: &str = "Alerta";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Class {
    // Na ordem em que aparecem na árvore.
    Processor,
    Memory,
    System,
    Gpu,
    Npu,
    Screen,
    Disk,
    Network,
    Board,
    /// Bombas, ventoinhas e fontes ligadas pelo USB.
    Cooling,
    Battery,
    /// O que não é do computador (`outside`).
    Outside,
}

#[derive(Clone, Debug)]
pub struct Device {
    /// Identifica o dispositivo entre uma leitura e outra.
    pub key: String,
    pub title: String,
    /// O nome curto, para a legenda dos gráficos.
    pub short: String,
    pub class: Class,
    pub readings: Vec<Reading>,
    /// A temperatura e o consumo que vão para os gráficos.
    pub temperature: Option<f32>,
    pub power: Option<f32>,
    /// A temperatura a partir da qual convém avisar quando o fabricante não
    /// informa a dele (só dos discos).
    pub limit: Option<f32>,
    /// O disco avisa que vai falhar: o estado e o porquê.
    pub failure: Option<(String, String)>,
}

impl Device {
    /// Um que só tem leituras: sem temperatura, consumo nem falha que o representem.
    pub fn plain(key: impl Into<String>, title: impl Into<String>, short: impl Into<String>, class: Class, readings: Vec<Reading>) -> Self {
        Self { key: key.into(), title: title.into(), short: short.into(), class, readings, temperature: None, power: None, limit: None, failure: None }
    }
}

/// Uma leitura completa da thread dos sensores.
#[derive(Default)]
struct Snapshot {
    devices: Vec<Device>,
    /// O sinal de cada placa sem fio, pelo identificador que o Windows dá a ela.
    radios: Vec<(String, Vec<Reading>)>,
    /// A temperatura de cada processador lógico, na ordem do Windows.
    logical: Vec<f32>,
    /// Muda a cada leitura: os mínimos e máximos só olham leitura nova.
    generation: u64,
}

static SNAPSHOT: Mutex<Option<Arc<Snapshot>>> = Mutex::new(None);

fn snapshot() -> Option<Arc<Snapshot>> {
    SNAPSHOT.lock().unwrap_or_else(|poison| poison.into_inner()).clone()
}

// --- Quem olha -------------------------------------------------------------------------

/// Até quando há alguém olhando os sensores, em ms desde o início do programa.
static WATCHED_UNTIL: AtomicU64 = AtomicU64::new(0);
static READER: OnceLock<std::thread::Thread> = OnceLock::new();

fn clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub fn watched() -> bool {
    WATCHED_UNTIL.load(Ordering::Relaxed) > clock_ms()
}

/// Alguém está vendo os sensores agora: a leitura anda depressa por uns
/// segundos (quem olha chama a cada atualização).
pub fn watch() {
    let before = watched();
    WATCHED_UNTIL.store(clock_ms() + 8000, Ordering::Relaxed);
    if !before && let Some(reader) = READER.get() {
        reader.unpark();
    }
}

fn start_reader() {
    READER.get_or_init(|| {
        let handle = std::thread::spawn(|| {
            let mut reader = Reader::default();
            loop {
                reader.read();
                // Quem acabou de abrir a seção acorda a thread antes do prazo.
                std::thread::park_timeout(if watched() { WATCHED_EVERY } else { IDLE_EVERY });
            }
        });
        handle.thread().clone()
    });
}

/// De quanto em quanto tempo a thread lê, com e sem alguém olhando.
const WATCHED_EVERY: Duration = Duration::from_secs(2);
const IDLE_EVERY: Duration = Duration::from_secs(10);
/// Os discos são consultados com mais folga do que o resto.
const DISK_WATCHED: Duration = Duration::from_secs(4);
const DISK_IDLE: Duration = Duration::from_secs(30);
/// HDs e externos vigiados sem ninguém olhando (opção).
const GUARD_EVERY: Duration = Duration::from_secs(300);
/// O mesmo, sem a opção.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// A página de saúde e os atributos SMART mudam devagar.
const HEALTH_EVERY: Duration = Duration::from_secs(12);
/// Discos, medidores e baterias podem ser ligados e desligados.
const ENUMERATE_EVERY: Duration = Duration::from_secs(60);

// --- A thread de leitura ------------------------------------------------------------------

#[derive(Default)]
struct Reader {
    processor: String,
    disks: Vec<Disk>,
    /// Os que estão dentro de um RAID, e quando se procurou por eles.
    members: (Option<Instant>, Vec<Disk>),
    meters: Vec<EnergyMeter>,
    zones: Option<Zones>,
    surroundings: Surroundings,
    zones_tried: Option<Instant>,
    /// Os contadores já deram alguma zona?
    surroundings_seen: Option<bool>,
    kernel: crate::kernel::Reader,
    ambient: ambient::Ambient,
    radios: radio::Radios,
    accessories: accessories::Accessories,
    supplies: ups::Supplies,
    usb_tried: Option<Instant>,
    panels: notebook::Panels,
    errors: errors::Errors,
    critical_tried: Option<Instant>,
    enumerated: Option<Instant>,
    disks_read: Option<Instant>,
    /// As letras de unidade vistas da última vez.
    letters_mask: u32,
    generation: u64,
}

/// Já passou `every` desde `last` (ou nunca aconteceu)?
fn due(last: Option<Instant>, every: Duration) -> bool {
    last.is_none_or(|at| at.elapsed() >= every)
}

impl Reader {
    fn read(&mut self) {
        let watched = watched();
        if due(self.enumerated, ENUMERATE_EVERY) {
            self.enumerated = Some(Instant::now());
            self.enumerate();
        }
        // Logo depois do logon os contadores podem ainda não estar prontos.
        if self.zones.is_none() && due(self.zones_tried, ENUMERATE_EVERY) {
            self.zones_tried = Some(Instant::now());
            self.zones = Zones::open();
        }
        // Pelo WMI, o ponto crítico de cada zona e, onde não há os contadores (o
        // Windows 7), a temperatura dela. Demora: outra thread pergunta.
        let blind = self.surroundings_seen == Some(false);
        if due(self.critical_tried, if blind { if watched { IDLE_EVERY } else { ENUMERATE_EVERY } } else if lock(&ACPI).is_empty() { ENUMERATE_EVERY * 10 } else { CHECK_EVERY }) {
            self.critical_tried = Some(Instant::now());
            ask_zones();
        }
        if due(self.disks_read, if watched { DISK_WATCHED } else { DISK_IDLE }) {
            self.disks_read = Some(Instant::now());
            // O conjunto pronto é que diz que há um RAID.
            if due(self.members.0, ENUMERATE_EVERY) && self.disks.iter().any(|disk| disk.bus == BUS_RAID) {
                self.members.0 = Some(Instant::now());
                let mut before = std::mem::take(&mut self.members.1);
                for disk in raid_members(&self.disks) {
                    let known = before.iter().position(|old| old.path == disk.path && old.port == disk.port);
                    self.members.1.push(known.map_or(disk, |index| before.swap_remove(index)));
                }
            }
            for disk in self.disks.iter_mut().chain(&mut self.members.1) {
                // Sem ninguém olhando, um disco de pratos ou externo fica em
                // paz: perguntar a toda hora não o deixaria descansar.
                if watched || !(disk.rotational || disk.bus == BUS_USB || disk.port.is_some()) {
                    disk.read();
                } else if due(disk.guarded, if disk.asleep || GUARD_ALL.load(Ordering::Relaxed) || picked(&disk_key(&disk.path)) { GUARD_EVERY } else { CHECK_EVERY }) {
                    // Ao abrir o programa e de vez em quando, para saber se
                    // algum prevê falha; com a opção de vigiar, mais vezes.
                    disk.guarded = Some(Instant::now());
                    disk.read();
                } else if !GUARD_ALL.load(Ordering::Relaxed) && !picked(&disk_key(&disk.path)) {
                    disk.forget_temperature();
                }
            }
        }
        let direct = self.kernel.read(&self.processor);
        let chipset = direct.processor.as_ref().and_then(|processor| processor.chipset);
        let logical = direct.processor.as_ref().map(logical_temperatures).unwrap_or_default();
        let mut devices = vec![self.processor_device(direct.processor)];
        devices.extend(self.disks.iter().chain(&self.members.1).map(Disk::device));
        let mut batteries = batteries();
        let (state, mut own) = crate::firmware::read();
        own.join(direct.controller);
        for reading in self.ambient.read() {
            if !own.others.iter().any(|known| known.kind == reading.kind && known.name == reading.name) {
                own.others.push(reading);
            }
        }
        if let Some(battery) = batteries.first_mut() {
            complete(battery, std::mem::take(&mut own.battery));
        }
        batteries.iter_mut().for_each(add_current);
        // Depois da conta da corrente: a tensão da tomada não é a da bateria.
        self.supplies.join(&mut batteries);
        // O termômetro dos pentes, se a pessoa deixou ler: 85 °C é o que a norma aceita.
        let modules: Vec<Reading> = direct.modules.iter().map(|(index, celsius)| number(crate::kernel::module_name(*index), Kind::Temperature, *celsius, "do termômetro do próprio pente").limited(Some(85.0), Alarm::Maker)).collect();
        let mut modules = modules;
        if let Some(speed) = crate::kernel::facts().timings.iter().map(|timings| timings.speed).find(|speed| *speed > 0) {
            modules.push(number("Pentes", Kind::Clock, speed as f32 / 2.0, format!("{speed} MT/s: cada ciclo vale por duas transferências")));
        }
        if let Some([read, written]) = direct.memory {
            let detail = "contado pelo controlador de memória do processador";
            modules.push(number("Leitura da memória", Kind::Rate, read, detail));
            modules.push(number("Gravação na memória", Kind::Rate, written, detail));
        }
        if !modules.is_empty() {
            devices.push(Device::plain(MEMORY, "Memória", "Memória", Class::Memory, modules));
        }
        // Um no-break não faz de um computador de mesa um notebook.
        let notebook = batteries.iter().any(|battery| !battery.title.starts_with("No-break"));
        if let Some(battery) = batteries.iter_mut().find(|battery| !battery.title.starts_with("No-break")) {
            battery.readings.extend(notebook::supply());
        }
        let mut board = self.board_device(&direct.boards, chipset, (state, own), notebook);
        board.readings.extend(self.errors.read());
        devices.push(board);
        batteries.extend(self.accessories.read());
        batteries.extend(usb::devices(&mut self.usb_tried));
        devices.extend(batteries);
        devices.extend(self.panels.read());
        let radios = self.radios.read();
        self.generation += 1;
        let fresh = Arc::new(Snapshot { devices, radios, logical, generation: self.generation });
        *SNAPSHOT.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(fresh);
    }

    fn enumerate(&mut self) {
        if self.processor.is_empty() {
            let name = crate::extras::reg_value(HKEY_LOCAL_MACHINE, "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString");
            self.processor = name.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        // A lista vem do gerenciador de dispositivos: nenhum disco é tocado. Os
        // que continuam mantêm o que já foi lido; só os novos são abertos.
        let paths = disk_paths();
        let before = self.disks.len();
        self.disks.retain(|disk| paths.contains(&disk.path));
        let mut changed = self.disks.len() != before;
        for path in paths {
            if !self.disks.iter().any(|disk| disk.path == path) {
                self.disks.extend(Disk::open(path));
                changed = true;
            }
        }
        self.disks.sort_by_key(|disk| disk.number);
        // As letras só são procuradas de novo quando algo mudou.
        let mask = unsafe { GetLogicalDrives() };
        if changed || mask != self.letters_mask {
            self.letters_mask = mask;
            let letters = drive_letters(mask);
            for disk in &mut self.disks {
                disk.letters = letters.iter().filter(|(number, _)| *number == disk.number).map(|(_, letter)| format!("{letter}:")).collect();
            }
        }
        let paths = interfaces(&GUID_DEVICE_ENERGY_METER);
        self.meters.retain(|meter| paths.contains(&meter.path));
        for path in paths {
            if !self.meters.iter().any(|meter| meter.path == path) {
                self.meters.extend(EnergyMeter::open(path));
            }
        }
    }

    fn processor_device(&mut self, direct: Option<crate::kernel::Processor>) -> Device {
        let mut readings = Vec::new();
        let (mut whole, mut any) = (0.0, false);
        for (index, meter) in self.meters.iter_mut().enumerate() {
            for (channel, watts) in meter.read() {
                let (mut name, detail, is_whole) = channel_name(&channel);
                // Dois medidores com o mesmo canal (dois processadores).
                if readings.iter().any(|r: &Reading| r.name == name) {
                    name = format!("{name} ({})", index + 1);
                }
                if is_whole {
                    whole += watts;
                    any = true;
                }
                readings.push(number(name, Kind::Power, watts, detail));
            }
        }
        let direct = direct.unwrap_or_default();
        // O mesmo medidor pelos contadores, onde o Windows não deixa abrir o dispositivo.
        self.surroundings = self.zones.as_mut().map(Zones::read).unwrap_or_default();
        if self.meters.is_empty() {
            for (channel, watts) in &self.surroundings.channels {
                let (name, detail, is_whole) = channel_name(channel);
                if !readings.iter().any(|known: &Reading| known.name == name) {
                    whole += if is_whole { *watts } else { 0.0 };
                    any |= is_whole;
                    readings.push(number(name, Kind::Power, *watts, detail));
                }
            }
        }
        // O medidor do Windows vale mais: já vem com a energia acumulada.
        for (name, watts, limit, detail) in &direct.powers {
            if let Some(known) = readings.iter_mut().find(|r: &&mut Reading| r.name == *name) {
                known.limit = *limit;
                continue;
            }
            if *name == "Processador inteiro" {
                whole += watts;
                any = true;
            }
            readings.push(number(*name, Kind::Power, *watts, detail.clone()).limited(*limit, Alarm::Quiet));
        }
        if readings.is_empty() {
            readings.push(words("Consumo", Kind::Power, NOT_REPORTED, "esta máquina não expõe ao Windows o medidor de energia do processador"));
        }
        // O mesmo número que o Windows usa: 100 % = nada contém o processador.
        if let Some(limit) = self.surroundings.allowed {
            let detail = if limit >= 99.5 { "100 % = nada o contém" } else { "contido por temperatura, consumo ou plano de energia" };
            readings.push(number("Desempenho permitido", Kind::Percent, limit, detail));
        }
        let state = crate::kernel::state();
        if let Some(held) = &direct.held {
            let text = if held.is_empty() { "nada".to_string() } else { held.join(", ") };
            let why = if direct.at_top && held.is_empty() { "já está no turbo máximo" } else { "o que segura a frequência dos núcleos neste instante" };
            readings.push(words("Contido agora por", Kind::Health, text, why));
        }
        let listed = |held: &Vec<&'static str>| if held.is_empty() { "nada".to_string() } else { held.join(", ") };
        if let Some(held) = &direct.held_before {
            let seen = restrained("cpu", direct.held.as_deref().unwrap_or_default());
            readings.push(words("Já foi contido por", Kind::Health, with_counts(held, &seen), ["desde que o computador ligou", COUNTED].join("; ")));
        }
        if let Some(held) = &direct.ring_held {
            readings.push(words("Anel dos núcleos contido por", Kind::Health, listed(held), "o que segura a ligação entre os núcleos e o cache L3"));
        }
        if let Some(share) = direct.contained {
            readings.push(number("Tempo contido pelo consumo", Kind::Percent, share, "quanto do tempo o limite de consumo segurou os núcleos"));
        }
        if let Some(mhz) = direct.ring {
            let detail = direct.ring_range.map_or("a ligação entre os núcleos e o cache L3".to_string(), |(least, most)| format!("a ligação entre os núcleos e o cache L3; pode ir de {} a {} MHz", thousands(least as u64), thousands(most as u64)));
            readings.push(number("Anel dos núcleos", Kind::Clock, mhz, detail));
        }
        readings.extend(cap_readings(&direct.caps));
        for (name, volts) in &direct.volts {
            readings.push(number(*name, Kind::Voltage, *volts, ""));
        }
        let mut temperatures = Vec::new();
        let near = direct.limit.map_or(String::new(), |limit| format!("ele se contém ao chegar a {limit:.0} °C"));
        if let Some(celsius) = direct.package {
            let near = if direct.note.is_empty() { near } else { direct.note.to_string() };
            temperatures.push(number("Processador", Kind::Temperature, celsius, near).limited(direct.limit, Alarm::Main));
        }
        let cores: Vec<(&str, f32)> = direct.cores.iter().filter_map(|core| Some((core.name.as_str(), core.celsius?))).collect();
        if let Some((name, celsius)) = cores.iter().copied().reduce(|a, b| if b.1 > a.1 { b } else { a }).filter(|_| cores.len() > 1) {
            let detail = match direct.limit {
                Some(limit) => format!("agora é o {name}; faltam {:.0} °C para o limite", (limit - celsius).max(0.0)),
                None => format!("agora é o {name}"),
            };
            temperatures.push(number("Núcleo mais quente", Kind::Temperature, celsius, detail).limited(direct.limit, Alarm::Quiet));
            temperatures.push(number("Média dos núcleos", Kind::Temperature, cores.iter().map(|(_, celsius)| celsius).sum::<f32>() / cores.len() as f32, ""));
        }
        for (name, celsius) in &direct.blocks {
            temperatures.push(number(name.clone(), Kind::Temperature, *celsius, ""));
        }
        for core in &direct.cores {
            if let Some(celsius) = core.celsius {
                temperatures.push(number(core.name.clone(), Kind::Temperature, celsius, "").limited(direct.limit, Alarm::Quiet));
            }
        }
        if temperatures.is_empty() {
            temperatures.push(words("Temperatura dos núcleos", Kind::Temperature, NOT_REPORTED, state.why_missing()));
        }
        // A temperatura primeiro, como nos discos.
        readings.splice(0..0, temperatures);
        for core in &direct.cores {
            readings.extend(core.watts.map(|watts| number(core.name.clone(), Kind::Power, watts, "")));
        }
        for core in &direct.cores {
            readings.extend(core.volts.map(|volts| number(core.name.clone(), Kind::Voltage, volts, "a tensão que o núcleo pede")));
        }
        for (index, (name, revision)) in self.meters.iter().map(|meter| &meter.maker).enumerate().filter(|(_, (name, _))| !name.is_empty()) {
            let title = if self.meters.len() > 1 { format!("Medidor de energia {}", index + 1) } else { "Medidor de energia".to_string() };
            readings.push(words(title, Kind::Device, name.clone(), if *revision > 0 { format!("revisão {revision}") } else { String::new() }));
        }
        let (now, why) = state.text();
        readings.push(words("Leitura direta", Kind::Device, now, why));
        let hottest = direct.cores.iter().filter_map(|core| core.celsius).reduce(f32::max);
        Device {
            key: "cpu".to_string(),
            title: if self.processor.is_empty() { "Processador".to_string() } else { format!("Processador — {}", self.processor) },
            short: "Processador".to_string(),
            class: Class::Processor,
            readings,
            temperature: direct.package.or(hottest),
            power: any.then_some(whole),
            limit: None,
            failure: None,
        }
    }

    fn board_device(&mut self, chips: &[(&'static str, crate::superio::Measures)], chipset: Option<f32>, (firmware, own): (crate::firmware::State, crate::firmware::Measures), notebook: bool) -> Device {
        let mut readings = Vec::new();
        let mut zones = std::mem::take(&mut self.surroundings.zones);
        let mut hottest = None;
        let acpi = lock(&ACPI).clone();
        self.surroundings_seen = Some(!zones.is_empty());
        if zones.is_empty() {
            zones = acpi.iter().filter_map(|zone| Some(Zone { name: format!("Zona {}", zone.id), instance: zone.id.clone(), celsius: zone.celsius?, passive_limit: None })).collect();
        }
        for zone in zones {
            hottest = Some(zone.celsius.max(hottest.unwrap_or(f32::MIN)));
            let mut detail = "zona térmica da ACPI; em muitas placas o valor não muda".to_string();
            if let Some(limit) = zone.passive_limit.filter(|limit| *limit < 99.5) {
                detail = format!("a placa está limitando o desempenho a {limit:.0} % para esfriar");
            }
            let known = acpi.iter().find(|known| known.id == zone_id(&zone.instance));
            let limit = known.and_then(|known| known.critical);
            let detail = std::iter::once(detail).chain(known.map(AcpiZone::trips).unwrap_or_default()).collect::<Vec<_>>().join(" · ");
            readings.push(number(zone.name, Kind::Temperature, zone.celsius, detail).limited(limit, Alarm::Maker));
        }
        if readings.is_empty() {
            readings.push(words("Zonas térmicas", Kind::Temperature, NOT_REPORTED, "o firmware desta placa não as informa ao Windows"));
        }
        readings.extend(chipset.map(|celsius| number("Chipset", Kind::Temperature, celsius, "")));
        let several = self.surroundings.machine.len() > 1;
        for (index, (watts, budget)) in self.surroundings.machine.iter().enumerate() {
            let name = if several { format!("Medidor do computador {}", index + 1) } else { "Medidor do computador".to_string() };
            readings.push(number(name, Kind::Power, *watts, "o que o firmware mede na fonte ou na placa e conta ao Windows").limited(*budget, Alarm::Quiet));
        }
        let taken: Vec<String> = readings.iter().map(|known| known.name.clone()).collect();
        for (name, celsius, detail) in own.temperatures.iter().filter(|(name, ..)| !taken.contains(name)) {
            readings.push(number(name.clone(), Kind::Temperature, *celsius, detail.clone()).limited(own.limit(name), Alarm::Quiet));
        }
        // O chip da placa numera as ventoinhas do mesmo jeito: fica a dele.
        let numbered = |name: &str| chips.iter().flat_map(|(_, measures)| &measures.fans).any(|(connector, _)| format!("Ventoinha {connector}") == name);
        for (name, rpm, detail) in own.fans.iter().filter(|(name, ..)| !numbered(name)) {
            readings.push(number(name.clone(), Kind::Fan, *rpm, detail.clone()).limited(own.limit(name), Alarm::Quiet));
        }
        readings.extend(own.others.iter().cloned());
        if crate::embedded::module() == Some(crate::embedded::ASUS) && !crate::firmware::risky() {
            readings.push(words("Leitura", Kind::Health, NOT_REPORTED, "a placa-mãe da ASUS informa, mas ler pode travar uma ventoinha: autorize nas Opções, aba Sensores"));
        }
        if chips.is_empty() {
            let mut direct = crate::kernel::state().why_missing();
            if crate::embedded::module() == Some(crate::embedded::DELL) && !crate::kernel::dell_wanted() && matches!(crate::kernel::state(), crate::kernel::State::Ready(_)) {
                direct = "este Dell só informa por um caminho que pode dar engasgos: autorize nas Opções, aba Sensores";
            }
            readings.push(if !own.fans.is_empty() {
                words("Tensões", Kind::Voltage, NOT_REPORTED, direct)
            } else {
                words("Ventoinhas e tensões", Kind::Fan, NOT_REPORTED, firmware.why_missing(notebook).unwrap_or_else(|| direct.to_string()))
            });
        }
        for (name, measures) in chips {
            readings.extend(chip_readings(name, measures));
        }
        Device {
            key: "board".to_string(),
            title: "Placa-mãe".to_string(),
            short: "Placa-mãe".to_string(),
            class: Class::Board,
            readings,
            temperature: hottest,
            power: None,
            limit: None,
            failure: None,
        }
    }
}

/// Junta à bateria o que só o firmware sabe dela; o que o Windows já informa
/// fica como está.
fn complete(battery: &mut Device, extra: Vec<Reading>) {
    for reading in extra {
        if battery.readings.iter().any(|known| known.kind == reading.kind && known.name == reading.name) {
            continue;
        }
        if reading.kind == Kind::Temperature
            && let Value::Number(celsius) = reading.value
        {
            battery.temperature.get_or_insert(celsius);
        }
        // Junto das outras do mesmo tipo, e antes do que não muda.
        let at = battery.readings.iter().rposition(|known| known.kind == reading.kind).map(|at| at + 1);
        let at = at.or_else(|| battery.readings.iter().position(|known| !known.kind.measurable())).unwrap_or(battery.readings.len());
        battery.readings.insert(at, reading);
    }
}

/// O Windows dá a potência e a tensão da bateria, e a corrente sai das duas; a
/// medida pelo firmware, se veio, é melhor.
fn add_current(battery: &mut Device) {
    let value = |kind: Kind| battery.readings.iter().find(|known| known.kind == kind).and_then(|known| if let Value::Number(value) = known.value { Some(value) } else { None });
    if value(Kind::Current).is_none()
        && let (Some(watts), Some(volts)) = (value(Kind::Power), value(Kind::Voltage).filter(|volts| *volts > 1.0))
    {
        complete(battery, vec![number("Corrente", Kind::Current, watts / volts, "calculada pela potência e pela tensão")]);
    }
}

/// O que se mostra de um chip da placa-mãe.
fn chip_readings(chip: &str, measures: &crate::superio::Measures) -> Vec<Reading> {
    let mut out: Vec<Reading> = Vec::new();
    for (name, celsius) in &measures.temperatures {
        // Uma entrada sem sensor também marca alguma coisa.
        let detail = if name.starts_with("Entrada") { format!("{chip}; só vale se a placa tiver um sensor ligado aqui") } else { chip.to_string() };
        out.push(number(name.clone(), Kind::Temperature, *celsius, detail));
    }
    let mut idle: Vec<String> = Vec::new();
    for (connector, rpm) in &measures.fans {
        // Um conector que já girou continua na lista mesmo parado: é o que
        // permite avisar de uma ventoinha que parou.
        if *rpm >= 1.0 || spun(chip, *connector) {
            note_spun(chip, *connector);
            out.push(number(format!("Ventoinha {connector}"), Kind::Fan, *rpm, chip));
        } else {
            idle.push(connector.to_string());
        }
    }
    if !idle.is_empty() {
        out.push(words("Conectores sem rotação", Kind::Fan, idle.join(", "), format!("{chip}; vazios ou com a ventoinha parada")));
    }
    for (connector, percent) in &measures.duty {
        // Sem ventoinha, a força mandada a um conector não diz nada.
        if spun(chip, *connector) {
            out.push(number(format!("Força da ventoinha {connector}"), Kind::Percent, *percent, format!("{chip}; quanto a placa manda para ela")));
        }
    }
    for (name, volts, known) in &measures.volts {
        let detail = if *known { chip.to_string() } else { format!("{chip}; como chega ao chip, sem o divisor que a placa usa") };
        out.push(number(name.clone(), Kind::Voltage, *volts, detail));
    }
    if let Some(open) = measures.open {
        out.push(words("Tampa do gabinete", Kind::Health, if open { "foi aberta" } else { "fechada" }, format!("{chip}; só vale se a placa tiver o sensor de intrusão ligado, e o aviso fica até o BIOS o apagar")));
    }
    out
}

/// Os conectores em que alguma ventoinha já girou desde que o programa abriu.
static SPUN: Mutex<Vec<(String, usize)>> = Mutex::new(Vec::new());

fn spun(chip: &str, connector: usize) -> bool {
    lock(&SPUN).iter().any(|(name, number)| name == chip && *number == connector)
}

fn note_spun(chip: &str, connector: usize) {
    if !spun(chip, connector) {
        lock(&SPUN).push((chip.to_string(), connector));
    }
}

/// A temperatura do núcleo de cada processador lógico, pelo número dele. Com
/// mais de um grupo (acima de 64) a ordem não é garantida: fica sem.
fn logical_temperatures(processor: &crate::kernel::Processor) -> Vec<f32> {
    let mut out = Vec::new();
    if processor.cores.iter().any(|core| core.group != 0) {
        return out;
    }
    for core in &processor.cores {
        let Some(celsius) = core.celsius else { continue };
        for index in (0..usize::BITS as usize).filter(|index| core.mask >> index & 1 == 1) {
            if out.len() <= index {
                out.resize(index + 1, f32::NAN);
            }
            out[index] = celsius;
        }
    }
    out
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// O que o WMI diz de uma zona térmica: a temperatura e a em que a placa desliga a máquina.
#[derive(Clone, Debug, PartialEq)]
struct AcpiZone {
    id: String,
    celsius: Option<f32>,
    critical: Option<f32>,
    /// Onde a placa passa a conter o processador, e onde liga (ou acelera) as ventoinhas.
    passive: Option<f32>,
    active: Vec<f32>,
}

impl AcpiZone {
    /// O que se diz dos pontos dela, ao lado da temperatura.
    fn trips(&self) -> Vec<String> {
        let text = |celsius: &f32| Kind::Temperature.text(celsius.round());
        let passive = self.passive.as_ref().map(|celsius| format!("contém o desempenho aos {}", text(celsius)));
        let active = (!self.active.is_empty()).then(|| format!("mexe nas ventoinhas aos {}", self.active.iter().map(text).collect::<Vec<_>>().join(", ")));
        passive.into_iter().chain(active).collect()
    }
}

static ACPI: Mutex<Vec<AcpiZone>> = Mutex::new(Vec::new());

/// Pergunta ao WMI, que pode demorar: uma pergunta por vez.
fn ask_zones() {
    static ASKING: AtomicBool = AtomicBool::new(false);
    if ASKING.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let rows = crate::wmi::query("root\\wmi", "SELECT InstanceName, CurrentTemperature, CriticalTripPoint, PassiveTripPoint, ActiveTripPoint, ActiveTripPointCount FROM MSAcpi_ThermalZoneTemperature", 32);
        // Uma falha passageira não apaga o que já se sabia.
        if let Ok(rows) = rows {
            *lock(&ACPI) = rows.iter().map(|row| acpi_zone(row)).collect();
        }
        ASKING.store(false, Ordering::Relaxed);
    });
}

fn acpi_zone(row: &[(String, String)]) -> AcpiZone {
    let field = |name: &str| row.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str());
    let kelvin = |text: &str| Some(text.trim().parse::<f32>().ok()? / 10.0 - 273.15);
    let celsius = |name: &str| kelvin(field(name)?);
    let trip = |celsius: &f32| (20.0..=150.0).contains(celsius);
    let count = field("ActiveTripPointCount").and_then(|count| count.parse().ok()).unwrap_or(0);
    AcpiZone {
        passive: celsius("PassiveTripPoint").filter(trip),
        active: field("ActiveTripPoint").unwrap_or_default().split(',').take(count).filter_map(kelvin).filter(trip).collect(),
        id: zone_id(field("InstanceName").unwrap_or_default()),
        celsius: celsius("CurrentTemperature").filter(|celsius| plausible(*celsius)),
        // Placas sem ponto crítico põem um número qualquer.
        critical: celsius("CriticalTripPoint").filter(|celsius| (40.0..=150.0).contains(celsius)),
    }
}

/// O nome curto de uma zona: "TZ00" de "\\_TZ.TZ00" (contadores) e de
/// "ACPI\\ThermalZone\\TZ00_0" (WMI).
fn zone_id(instance: &str) -> String {
    let last = instance.rsplit(['\\', '.']).next().unwrap_or_default();
    let last = if instance.contains("ThermalZone") { last.strip_suffix("_0").unwrap_or(last) } else { last };
    last.trim_end_matches('_').to_uppercase()
}

// --- Falar com os dispositivos ---------------------------------------------------------------

/// Um dispositivo aberto, fechado ao sair de cena.
pub struct Handle(HANDLE);

// SAFETY: um HANDLE de dispositivo pode ser usado de qualquer thread.
unsafe impl Send for Handle {}

impl Handle {
    /// Fica com um identificador já aberto, e o fecha no fim.
    pub(crate) fn own(handle: HANDLE) -> Self {
        Self(handle)
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    /// O Windows parou este disco para poupar energia? Não toca nele.
    pub fn resting(&self) -> bool {
        let mut on = BOOL(1);
        unsafe { GetDevicePowerState(self.0, &mut on) }.as_bool() && !on.as_bool()
    }

    /// `access`: 0 basta para as consultas que não leem o conteúdo.
    pub fn open(path: &str, access: u32) -> Option<Self> {
        let path = wide(path);
        unsafe { CreateFileW(PCWSTR(path.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
            .ok()
            .map(Self)
    }

    /// Uma pasta aberta para se perguntar ao sistema de arquivos dela, sem cache, que é o que
    /// as perguntas sobre as leituras exigem; nada dentro é lido.
    pub fn folder(path: &str) -> Option<Self> {
        let path = wide(path);
        unsafe { CreateFileW(PCWSTR(path.as_ptr()), FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_NO_BUFFERING, None) }.ok().map(Self)
    }

    /// Um pedido ao driver: devolve o que ele escreveu, até `room` bytes.
    pub fn ask(&self, code: u32, input: &[u8], room: usize) -> Option<Vec<u8>> {
        // Em u64, para o alinhamento que os drivers esperam.
        let mut source = vec![0u64; input.len().div_ceil(8)];
        let mut output = vec![0u64; room.div_ceil(8)];
        let mut written = 0u32;
        unsafe {
            std::ptr::copy_nonoverlapping(input.as_ptr(), source.as_mut_ptr() as *mut u8, input.len());
            DeviceIoControl(
                self.0,
                code,
                (!input.is_empty()).then_some(source.as_ptr() as *const c_void),
                input.len() as u32,
                (room > 0).then_some(output.as_mut_ptr() as *mut c_void),
                room as u32,
                Some(&mut written),
                None,
            )
            .ok()?;
            let bytes = std::slice::from_raw_parts(output.as_ptr() as *const u8, room.min(written as usize));
            Some(bytes.to_vec())
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Os caminhos dos discos presentes.
fn disk_paths() -> Vec<String> {
    let paths = interfaces(&GUID_DEVINTERFACE_DISK);
    if !paths.is_empty() {
        return paths;
    }
    (0..16).map(|number| format!("\\\\.\\PhysicalDrive{number}")).filter(|path| Handle::open(path, 0).is_some()).collect()
}

/// O nome que o Windows guardou no registro: vale até o disco ser identificado.
pub fn disk_model(path: &str) -> String {
    crate::extras::reg_value(HKEY_LOCAL_MACHINE, &format!("SYSTEM\\CurrentControlSet\\Enum\\{}", instance_id(path)), "FriendlyName").trim().to_string()
}

fn disk_number(handle: &Handle) -> Option<u32> {
    handle.ask(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], 12).filter(|d| d.len() >= 12).map(|d| u32_at(&d, 4))
}

/// Os discos presentes, na ordem do número: número, caminho e as letras das
/// unidades ("C:"). Nenhum é acordado.
pub fn disks_present() -> Vec<(u32, String, Vec<String>)> {
    let letters = drive_letters(unsafe { GetLogicalDrives() });
    let mut disks: Vec<_> = disk_paths()
        .into_iter()
        .filter_map(|path| {
            let number = disk_number(&Handle::open(&path, 0)?)?;
            Some((number, path, letters.iter().filter(|(of, _)| *of == number).map(|(_, letter)| format!("{letter}:")).collect()))
        })
        .collect();
    disks.sort_by_key(|(number, ..)| *number);
    disks
}

/// Os discos que estão dentro de um RAID e que o Windows não mostra: os que ele já mostra, com a
/// saúde, ficam de fora.
pub fn raid_members(shown: &[Disk]) -> Vec<Disk> {
    members::find().into_iter().filter(|member| !shown.iter().any(|disk| !disk.serial.is_empty() && disk.serial.trim() == member.serial)).collect()
}

/// Os caminhos dos dispositivos presentes de uma classe de interface.
pub fn interfaces(class: &GUID) -> Vec<String> {
    unsafe {
        let mut length = 0u32;
        if CM_Get_Device_Interface_List_SizeW(&mut length, class, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS || length < 2 {
            return Vec::new();
        }
        let mut buf = vec![0u16; length as usize];
        if CM_Get_Device_Interface_ListW(class, PCWSTR::null(), &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return Vec::new();
        }
        buf.split(|c| *c == 0).filter(|part| !part.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

// Leitura de números em vetores de bytes: fora do vetor vale zero.
pub fn u16_at(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

pub fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn u64_at(data: &[u8], at: usize) -> u64 {
    u32_at(data, at) as u64 | (u32_at(data, at + 4) as u64) << 32
}

/// Texto ASCII a partir de `at`, até o zero.
pub fn ascii_at(data: &[u8], at: usize) -> String {
    let bytes = data.get(at..).unwrap_or_default();
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    bytes[..end].iter().filter(|b| (32..127).contains(*b)).map(|b| *b as char).collect::<String>().trim().to_string()
}

pub fn utf16(data: &[u8]) -> String {
    let units: Vec<u16> = data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&units).trim().to_string()
}

// --- Discos ---------------------------------------------------------------------------------------

pub const BUS_ATA: u32 = 3;
pub const BUS_USB: u32 = 7;
pub const BUS_RAID: u32 = 8;
const BUS_SAS: u32 = 10;
pub const BUS_SATA: u32 = 11;
pub const BUS_NVME: u32 = 17;

pub fn bus_name(bus: u32) -> &'static str {
    match bus {
        1 => "SCSI",
        2 => "ATAPI",
        BUS_ATA => "ATA",
        4 => "FireWire",
        6 => "Fibre Channel",
        BUS_USB => "USB",
        BUS_RAID => "RAID",
        9 => "iSCSI",
        BUS_SAS => "SAS",
        BUS_SATA => "SATA",
        12 => "SD",
        13 => "MMC",
        14 | 15 => "disco virtual",
        16 => "Espaços de Armazenamento",
        BUS_NVME => "NVMe",
        19 => "UFS",
        _ => "",
    }
}

#[derive(Default)]
pub struct Disk {
    pub path: String,
    pub number: u32,
    /// O descritor já foi lido? Um disco que estava parado espera acordar.
    identified: bool,
    /// O disco responde se está parado (comando que não o acorda)?
    tells_power: Option<bool>,
    /// Pendrive ou cartão: não se manda comando direto a ele.
    pub removable: bool,
    /// Como o adaptador repassa os comandos ATA (USB, RAID e SAS).
    bridge: Bridge,
    /// Atrás de um chip de caixinha USB que sabe falar com um NVMe.
    chip: Option<enclosure::Chip>,
    /// Um dos discos de um RAID, que o Windows não vê: a porta dele.
    port: Option<members::Port>,
    /// O RAID ou a caixinha entrega a página de saúde do NVMe que está atrás?
    nvme_behind: Option<bool>,
    /// Quantas vezes cada caminho falhou antes de responder uma vez: o adaptador,
    /// o RAID, o driver e as páginas de registro. Só na terceira se desiste dele: um disco que ainda está
    /// acordando não pode ficar sem sensores até o programa reabrir.
    refusals: [u8; 4],
    guarded: Option<Instant>,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub bus: u32,
    pub bytes: u64,
    pub rotational: bool,
    pub letters: Vec<String>,
    /// Parado para economizar energia: não se pergunta nada a ele.
    asleep: bool,
    temperature: Option<f32>,
    temperatures: Vec<Reading>,
    /// Os sensores extras do NVMe, da página de saúde.
    spots: Vec<Reading>,
    /// Um SAS ou SCSI responde às páginas de registro da norma?
    logs: Option<bool>,
    /// O driver respondeu ao pedido de temperatura alguma vez? Depois de um
    /// "não", vale a do SMART.
    by_driver: Option<bool>,
    health: Vec<Reading>,
    health_read: Option<Instant>,
    /// Quantos bytes tem um setor (o disco conta neles o que gravou).
    sector: u32,
    /// As estatísticas de um SATA: quando foram pedidas, quantas vezes não vieram e o que disseram.
    statistics: (Option<Instant>, u8, Statistics),
}

/// O que se aproveita do registro de estatísticas de um SATA.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Statistics {
    used: Option<f32>,
    hours: Option<u64>,
    sectors: Option<u64>,
}

/// O registro 4 do SMART, em oito páginas; cada campo diz se existe e se vale.
fn parse_statistics(log: &[u8]) -> Statistics {
    let value = |page: usize, at: usize, bits: u32| {
        let start = page * 512;
        let raw = u64_at(log, start + at);
        (log.get(start + 2) == Some(&(page as u8)) && u16_at(log, start) == 1 && raw >> 62 == 3).then_some(raw & (u64::MAX >> (64 - bits)))
    };
    Statistics { used: value(7, 8, 8).map(|used| used as f32), hours: value(1, 16, 32), sectors: value(1, 24, 48) }
}

/// As unidades com letra e o disco em que cada uma está.
fn drive_letters(mask: u32) -> Vec<(u32, char)> {
    (0..26)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let letter = (b'A' + i as u8) as char;
            let root = wide(&format!("{letter}:\\"));
            // 2 = removível, 3 = fixo: rede, CD e RAM não têm disco físico.
            if !matches!(unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) }, 2 | 3) {
                return None;
            }
            let reply = Handle::open(&format!("\\\\.\\{letter}:"), 0)?.ask(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], 12)?;
            // Tipo 7 = disco (FILE_DEVICE_DISK).
            (reply.len() >= 12 && u32_at(&reply, 0) == 7).then(|| (u32_at(&reply, 4), letter))
        })
        .collect()
}

/// O caminho de uma interface ("\\\\?\\scsi#disk&ven_x#4&1a#{classe}") como o
/// identificador que o registro usa ("scsi\\disk&ven_x\\4&1a").
pub fn instance_id(path: &str) -> String {
    let path = path.trim_start_matches("\\\\?\\");
    path.rsplit_once('#').map_or(path, |(id, _)| id).replace('#', "\\")
}

/// Os registradores que um disco ATA devolve ao fim de um comando.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Registers {
    count: u8,
    mid: u8,
    high: u8,
    status: u8,
}

impl Registers {
    /// A resposta de `CHECK_POWER_MODE`: 0 e 1 = parado (pratos sem girar).
    /// Só vale se o disco terminou o comando sem erro.
    fn standby(self) -> bool {
        self.status & 0x41 == 0x40 && self.count <= 1
    }

    /// A resposta de `SMART_VERDICT`: a assinatura volta trocada quando o
    /// disco prevê falha.
    fn failing(self) -> Option<bool> {
        match (self.mid, self.high) {
            (0xF4, 0x2C) => Some(true),
            (0x4F, 0xC2) => Some(false),
            _ => None,
        }
    }
}

/// Um comando ATA: recurso, contagem, endereço (baixo, meio, alto), unidade e
/// comando.
pub type Command = [u8; 7];
const CHECK_POWER_MODE: Command = [0, 0, 0, 0, 0, 0xA0, 0xE5];

pub const SMART_VALUES: Command = [0xD0, 1, 0, 0x4F, 0xC2, 0xA0, 0xB0];
const SMART_LIMITS: Command = [0xD1, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0];
const SMART_VERDICT: Command = [0xDA, 0, 0, 0x4F, 0xC2, 0xA0, 0xB0];

/// Como um adaptador repassa os comandos ATA embrulhados em SCSI.
#[derive(Clone, Copy, PartialEq, Default)]
enum Bridge {
    /// Ainda não perguntado.
    #[default]
    Unknown,
    /// Não repassa.
    None,
    /// Pelo comando de 16 bytes ou, nos mais antigos, pelo de 12.
    Long,
    Short,
}

/// O comando ATA embrulhado num SCSI ("ATA PASS-THROUGH", da norma SAT).
fn wrapped([feature, count, low, mid, high, device, command]: Command, reads: bool, long: bool) -> Vec<u8> {
    // Protocolo 4 = leitura de dados, 3 = sem dados. Nas opções: o sentido e o
    // tamanho em setores ou, sem dados, o pedido dos registradores de volta.
    let (protocol, options) = if reads { (4 << 1, 0x0E) } else { (3 << 1, 0x20) };
    if long {
        vec![0x85, protocol, options, 0, feature, 0, count, 0, low, 0, mid, 0, high, device, command, 0]
    } else {
        vec![0xA1, protocol, options, feature, count, low, mid, high, device, command, 0, 0]
    }
}

/// Os registradores que voltam nos dados de diagnóstico do SCSI, nos dois
/// formatos em que os adaptadores os entregam.
fn sense_registers(sense: &[u8]) -> Option<Registers> {
    let at = |i: usize| sense.get(i).copied().unwrap_or(0);
    match at(0) & 0x7F {
        // Com descritores: o de código 9 traz os registradores.
        0x72 if at(8) == 0x09 => Some(Registers { count: at(13), mid: at(17), high: at(19), status: at(21) }),
        0x70 => Some(Registers { count: at(6), mid: at(10), high: at(11), status: at(4) }),
        _ => None,
    }
}

/// Manda um comando ATA a um disco atrás de um adaptador. `long`: a forma de
/// 16 bytes. Sem dados a receber, voltam os registradores.
fn through(handle: &Handle, command: Command, room: usize, long: bool) -> Option<(Option<Registers>, Vec<u8>)> {
    let (status, sense, data) = scsi_command(handle, &wrapped(command, room > 0, long), room)?;
    if room > 0 {
        // 0 = o comando terminou bem.
        return (status == 0).then(|| (None, data));
    }
    Some((sense_registers(&sense), Vec::new()))
}

/// Manda um comando SCSI que só recebe: o estado, o diagnóstico e os dados.
pub(crate) fn scsi_command(handle: &Handle, cdb: &[u8], room: usize) -> Option<(u8, Vec<u8>, Vec<u8>)> {
    scsi_exchange(handle, cdb, &[], room)
}

/// O mesmo, com `sent` indo junto do comando (e então nada volta além do estado).
fn scsi_exchange(handle: &Handle, cdb: &[u8], sent: &[u8], room: usize) -> Option<(u8, Vec<u8>, Vec<u8>)> {
    let room = room.max(sent.len());
    const SENSE: usize = 32;
    let header = size_of::<SCSI_PASS_THROUGH>();
    // Os dados começam num múltiplo de 16.
    let data = (header + SENSE).next_multiple_of(16);
    let mut request = SCSI_PASS_THROUGH {
        Length: header as u16,
        CdbLength: cdb.len() as u8,
        SenseInfoLength: SENSE as u8,
        // 0 = manda dados, 1 = recebe, 2 = não há dados.
        DataIn: if !sent.is_empty() { 0 } else if room > 0 { 1 } else { 2 },
        DataTransferLength: room as u32,
        TimeOutValue: COMMAND_SECONDS,
        DataBufferOffset: data,
        SenseInfoOffset: header as u32,
        ..Default::default()
    };
    request.Cdb[..cdb.len()].copy_from_slice(cdb);
    // SAFETY: a estrutura é só números; lida como bytes até o tamanho dela.
    let bytes = unsafe { std::slice::from_raw_parts(&request as *const _ as *const u8, header) };
    let mut input = bytes.to_vec();
    input.resize(data + room, 0);
    input[data..data + sent.len()].copy_from_slice(sent);
    let mut reply = handle.ask(IOCTL_SCSI_PASS_THROUGH, &input, data + room)?;
    // Uma resposta curta (sem dados) não traz o resto do espaço.
    let status = *reply.get(2)?;
    reply.resize(data + room, 0);
    Some((status, reply[header..header + SENSE].to_vec(), reply[data..].to_vec()))
}

/// Uma página SMART de verdade: não vazia e com a soma de verificação certa
/// (alguns adaptadores respondem lixo sem acusar erro).
pub fn smart_page_valid(page: &[u8]) -> bool {
    page.len() == 512 && page.iter().any(|b| *b != 0) && page.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) == 0
}

/// Manda um comando a um disco ATA; `room` é quanto ele devolve em dados.
fn ata(handle: &Handle, command: Command, room: usize) -> Option<(Registers, Vec<u8>)> {
    let header = size_of::<ATA_PASS_THROUGH_EX>();
    let mut request = ATA_PASS_THROUGH_EX {
        Length: header as u16,
        // 1 = espera o disco ficar pronto; 2 = há dados a receber.
        AtaFlags: if room > 0 { 3 } else { 1 },
        DataTransferLength: room as u32,
        TimeOutValue: COMMAND_SECONDS,
        DataBufferOffset: header,
        ..Default::default()
    };
    request.CurrentTaskFile[..7].copy_from_slice(&command);
    // SAFETY: a estrutura é só números; lida como bytes até o tamanho dela.
    let bytes = unsafe { std::slice::from_raw_parts(&request as *const _ as *const u8, header) };
    let mut input = bytes.to_vec();
    input.resize(header + room, 0);
    let reply = handle.ask(IOCTL_ATA_PASS_THROUGH, &input, header + room)?;
    // Os registradores são os últimos 8 bytes da estrutura.
    let r = reply.get(header - 8..header)?;
    Some((Registers { count: r[1], mid: r[3], high: r[4], status: r[6] }, reply[header..].to_vec()))
}

/// O endereço nos registradores que voltam: os oito de antes e os oito de agora.
fn native_sector(registers: &[u8], long: bool) -> Option<u64> {
    let (high, low) = (registers.get(..8)?, registers.get(8..16)?);
    // Os bits 0 e 5 do estado são erro e defeito; o 6, pronto.
    if low[6] & 0x61 != 0x40 {
        return None;
    }
    let part = |r: &[u8]| r[2] as u64 | (r[3] as u64) << 8 | (r[4] as u64) << 16;
    Some(if long { part(low) | part(high) << 24 } else { part(low) | ((low[5] & 0xF) as u64) << 24 }).filter(|last| *last > 0)
}

/// Quanto esperar por um disco, em segundos.
const COMMAND_SECONDS: u32 = 3;

/// Uma consulta de propriedade: o número dela e o tipo "consulta padrão".
pub fn property(id: u32) -> Vec<u8> {
    [id.to_le_bytes(), 0u32.to_le_bytes(), [0; 4]].concat()
}

impl Disk {
    /// Um disco recém-encontrado. Só o número dele é perguntado, e disso o
    /// Windows sabe sem falar com o disco; o resto espera por `read`.
    pub fn open(path: String) -> Option<Self> {
        let handle = Handle::open(&path, 0)?;
        let number = disk_number(&handle)?;
        let model = disk_model(&path);
        Some(Self { path, number, model, ..Default::default() })
    }

    /// Lê o que identifica o disco. Uma vez só, com ele acordado.
    fn identify(&mut self, handle: &Handle) {
        self.identified = true;
        // Propriedade 0: o descritor do dispositivo, com os textos no fim.
        if let Some(d) = handle.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(0), 1024) {
            let part = |at: usize| match u32_at(&d, at) as usize {
                0 => String::new(),
                offset => ascii_at(&d, offset),
            };
            let (maker, product) = (part(12), part(16));
            // Nos SATA o "fabricante" vem repetido no nome ou é só "ATA".
            let model = if maker.is_empty() || maker == "ATA" || maker == "NVMe" || product.starts_with(&maker) { product } else { format!("{maker} {product}") };
            if !model.is_empty() {
                self.model = model;
            }
            self.firmware = part(20);
            self.serial = part(24);
            self.bus = u32_at(&d, 28);
            self.removable = d.get(10).is_some_and(|yes| *yes != 0);
            self.chip = (self.bus == BUS_USB && !self.removable).then(|| enclosure::chip_of(&self.path)).flatten();
        }
        // Propriedade 7: perde tempo buscando a trilha? Então tem pratos.
        self.rotational = handle.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(7), 16).is_some_and(|d| d.get(8).is_some_and(|yes| *yes != 0));
        let geometry = handle.ask(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256).unwrap_or_default();
        (self.sector, self.bytes) = (u32_at(&geometry, 20), u64_at(&geometry, 24));
    }

    fn forget_temperature(&mut self) {
        self.temperature = None;
        self.temperatures.clear();
        self.spots.clear();
        // A que vem com a saúde é lida de novo assim que o disco voltar.
        self.health_read = None;
    }

    /// O disco está parado? Primeiro pelo Windows, que sabe dos que ele mesmo
    /// desligou; depois pelo próprio disco, que pode ter parado sozinho.
    fn sleeping(&mut self, handle: &Handle) -> bool {
        // De um disco de um RAID só ele mesmo sabe.
        if let Some(port) = &self.port {
            return port.registers(CHECK_POWER_MODE).is_some_and(Registers::standby);
        }
        if handle.resting() {
            return true;
        }
        // Os USB nem sempre dizem se têm pratos: pergunta-se a todos.
        if self.tells_power == Some(false) || !(self.rotational || self.bus == BUS_USB) {
            return false;
        }
        let state = match self.bus {
            BUS_ATA | BUS_SATA => self.writable().and_then(|h| ata(&h, CHECK_POWER_MODE, 0)).map(|(registers, _)| registers),
            _ if self.bridged() => self.writable().and_then(|h| through(&h, CHECK_POWER_MODE, 0, self.bridge != Bridge::Short)?.0),
            _ => return false,
        };
        self.tells_power = Some(state.is_some());
        state.is_some_and(|registers| registers.standby())
    }

    /// Está atrás de um adaptador que talvez repasse comandos ATA?
    fn bridged(&self) -> bool {
        self.port.is_none() && matches!(self.bus, BUS_USB | BUS_RAID | BUS_SAS) && !self.removable && self.bridge != Bridge::None
    }

    /// O disco pronto para responder e já identificado; `None` se está parado (a
    /// não ser que `wake` mande acordá-lo) ou não abre.
    pub fn awake(&mut self, wake: bool) -> Option<Handle> {
        let handle = self.handle()?;
        if !wake && self.sleeping(&handle) {
            return None;
        }
        if self.port.is_none() {
            self.identify(&handle);
        }
        (wake || !self.sleeping(&handle)).then_some(handle)
    }

    /// O disco aberto para as consultas; de um que está num RAID, o controlador dele.
    fn handle(&self) -> Option<Handle> {
        self.port.as_ref().map_or_else(|| Handle::open(&self.path, 0), members::Port::open)
    }

    /// É um dos discos de um RAID, que o Windows não vê?
    pub fn member(&self) -> bool {
        self.port.is_some()
    }

    /// Fala a língua do NVMe, direto ou por trás de um RAID ou de uma caixinha USB?
    pub fn maybe_nvme(&self) -> bool {
        self.port.is_none() && (matches!(self.bus, BUS_NVME | BUS_RAID) || self.chip.is_some())
    }

    /// As formas do comando ATA que este adaptador pode entender. A curta é, nas caixinhas da
    /// JMicron, o começo de uma pergunta ao NVMe: a elas só se manda a longa.
    fn forms(&self) -> &'static [bool] {
        match self.bridge {
            Bridge::Long => &[true],
            Bridge::Short => &[false],
            _ if self.chip.is_some() => &[true],
            _ => &[true, false],
        }
    }

    /// Uma ou mais páginas de 512 bytes pedidas por um comando ATA, direto do
    /// disco ou por trás do adaptador.
    pub fn ata_pages(&mut self, command: Command, room: usize) -> Option<Vec<u8>> {
        if let Some(port) = &self.port {
            return port.page(command, room);
        }
        if matches!(self.bus, BUS_ATA | BUS_SATA) {
            let (registers, data) = ata(&self.writable()?, command, room)?;
            // O bit 0 do estado diz que o disco recusou o comando.
            return (registers.status & 1 == 0 && data.len() == room).then_some(data);
        }
        if !self.bridged() {
            return None;
        }
        let handle = self.writable()?;
        self.forms().iter().find_map(|long| through(&handle, command, room, *long)).map(|(_, data)| data)
    }

    /// O último setor do disco, pelo comando sem dados `command`; os endereços de 48 bits
    /// voltam em duas metades. Só nos SATA ligados direto.
    pub fn last_sector(&self, command: Command) -> Option<u64> {
        if !matches!(self.bus, BUS_ATA | BUS_SATA) {
            return None;
        }
        let long = command[6] != 0xF8;
        let header = size_of::<ATA_PASS_THROUGH_EX>();
        let mut request = ATA_PASS_THROUGH_EX {
            Length: header as u16,
            // 1 = espera o disco ficar pronto; 8 = comando de 48 bits.
            AtaFlags: if long { 9 } else { 1 },
            TimeOutValue: COMMAND_SECONDS,
            DataBufferOffset: header,
            ..Default::default()
        };
        request.CurrentTaskFile[..7].copy_from_slice(&command);
        // SAFETY: a estrutura é só números; lida como bytes até o tamanho dela.
        let bytes = unsafe { std::slice::from_raw_parts(&request as *const _ as *const u8, header) };
        let reply = self.writable()?.ask(IOCTL_ATA_PASS_THROUGH, bytes, header)?;
        native_sector(reply.get(header - 16..header)?, long)
    }

    /// Uma página de identificação da norma SCSI (VPD), de um SAS ou SCSI.
    pub fn vital(&self, page: u8) -> Option<Vec<u8>> {
        if !matches!(self.bus, 1 | 6 | BUS_SAS) {
            return None;
        }
        scsi_command(&self.writable()?, &[0x12, 1, page, 0, 64, 0], 64).filter(|(status, _, d)| *status == 0 && d[1] == page).map(|(.., d)| d)
    }

    /// Uma página do protocolo NVMe: `kind` 1 = identificação, 2 = registro.
    pub fn nvme_page(&self, handle: &Handle, kind: u32, value: u32, sub: u32, room: usize) -> Option<Vec<u8>> {
        if let Some(chip) = self.chip {
            return enclosure::page(&self.writable()?, chip, kind, value, sub, room);
        }
        // Propriedade 50, protocolo NVMe (3); os dados vêm logo depois do pedido.
        let mut query = [50u32, 0, 3, kind, value, sub, 40, room as u32, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        query.resize(48 + room, 0);
        let ask = |h: &Handle| h.ask(IOCTL_STORAGE_QUERY_PROPERTY, &query, query.len());
        let reply = ask(handle).or_else(|| self.writable().and_then(|h| ask(&h)))?;
        let start = 8 + u32_at(&reply, 24) as usize;
        reply.get(start..start + room).map(<[u8]>::to_vec)
    }

    /// Um ajuste do NVMe ("Get Features"), como o disco está agora.
    pub fn nvme_feature(&self, handle: &Handle, id: u32) -> Option<u32> {
        let query = [50u32, 0, 3, 3, id, 0, 0, 0, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        // A resposta vem num campo próprio, depois do tamanho dos dados.
        let ask = |h: &Handle| h.ask(IOCTL_STORAGE_QUERY_PROPERTY, &query, 48).filter(|d| d.len() >= 36);
        ask(handle).or_else(|| self.writable().and_then(|h| ask(&h))).map(|d| u32_at(&d, 32))
    }

    /// Os valores, os limites e o veredito do SMART por trás de um adaptador.
    /// Quem não repassa em três tentativas não é mais perguntado.
    fn smart_through_bridge(&mut self) -> Option<(Vec<u8>, Option<Vec<u8>>, Option<bool>)> {
        if !self.bridged() {
            return None;
        }
        let handle = self.writable()?;
        let page = |command: Command, long: bool| through(&handle, command, 512, long).map(|(_, data)| data).filter(|page| smart_page_valid(page));
        let found = self.forms().iter().find_map(|long| Some((*long, page(SMART_VALUES, *long)?)));
        let Some((long, values)) = found else {
            // Uma falha passageira não desliga quem já respondeu.
            if self.bridge == Bridge::Unknown && self.refused(0) {
                self.bridge = Bridge::None;
            }
            return None;
        };
        self.bridge = if long { Bridge::Long } else { Bridge::Short };
        let verdict = through(&handle, SMART_VERDICT, 0, long).and_then(|(registers, _)| registers?.failing());
        Some((values, page(SMART_LIMITS, long), verdict))
    }

    /// As páginas de registro de um SAS ou SCSI. Um SATA atrás de um controlador
    /// SAS já respondeu ao SMART, que diz mais.
    fn scsi_logs(&mut self) -> Option<scsi::Answer> {
        if !matches!(self.bus, 1 | 6 | BUS_SAS) || self.removable || self.logs == Some(false) {
            return None;
        }
        let handle = self.writable()?;
        let ask = |cdb: &[u8], room: usize| scsi_command(&handle, cdb, room).filter(|(status, ..)| *status == 0).map(|(.., data)| data);
        let found = scsi::health(|page| ask(&scsi::log_sense(page), 512), ask(&scsi::GROWN_DEFECTS, 4));
        if found.is_some() || self.refused(3) {
            self.logs = self.logs.or(Some(found.is_some()));
        }
        found
    }

    /// O disco aberto com leitura e gravação, que os comandos diretos exigem
    /// (só com o programa como administrador). Nada é gravado.
    fn writable(&self) -> Option<Handle> {
        Handle::open(&self.path, GENERIC_READ.0 | GENERIC_WRITE.0)
    }

    /// Lê a temperatura e, de tempos em tempos, a saúde. O disco só fica
    /// aberto durante a leitura, para não impedir a remoção segura.
    fn read(&mut self) {
        let Some(handle) = self.handle() else {
            return self.forget_temperature();
        };
        self.asleep = self.sleeping(&handle);
        if self.asleep {
            return self.forget_temperature();
        }
        if !self.identified {
            self.identify(&handle);
            // Agora se sabe se é de pratos: pode ter parado sozinho.
            self.asleep = self.sleeping(&handle);
            if self.asleep {
                return self.forget_temperature();
            }
        }
        if self.by_driver != Some(false) {
            // Propriedade 52: as temperaturas do dispositivo.
            let reply = handle.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(52), 24 + 16 * 16).unwrap_or_default();
            let list = parse_temperatures(&reply);
            if self.by_driver.is_none() && (!list.is_empty() || self.refused(2)) {
                self.by_driver = Some(!list.is_empty());
            }
            // Enquanto não se sabe se ele responde, vale a que vier com a saúde.
            if self.by_driver == Some(true) {
                self.temperature = main_temperature(&list);
                self.temperatures = list;
            }
        }
        // Quem ainda não respondeu é tentado de novo logo, e não daqui a minutos.
        let undecided = self.refusals.iter().any(|times| (1..3).contains(times)) && (self.health.is_empty() || self.temperatures.is_empty());
        if undecided || due(self.health_read, HEALTH_EVERY) {
            self.health_read = Some(Instant::now());
            self.read_health(&handle);
        }
    }

    /// Mais uma falha de um caminho; `true` se já é hora de desistir dele.
    fn refused(&mut self, way: usize) -> bool {
        self.refusals[way] += 1;
        self.refusals[way] >= 3
    }

    /// A saúde e, por cima dela, a nota.
    fn read_health(&mut self, handle: &Handle) {
        let record = self.ask_health(handle);
        grade::judge(&mut self.health, record);
    }

    /// As estatísticas que um SATA guarda à parte do SMART. Mudam devagar, e quem as recusa três
    /// vezes só volta a ser perguntado com o disco ligado de novo.
    fn read_statistics(&mut self) -> Statistics {
        if matches!(self.bus, BUS_ATA | BUS_SATA) && !self.removable && self.statistics.1 < 3 && due(self.statistics.0, CHECK_EVERY) {
            match self.ata_pages([0xD5, 8, 4, 0x4F, 0xC2, 0xA0, 0xB0], 4096) {
                Some(log) => self.statistics = (Some(Instant::now()), 0, parse_statistics(&log)),
                None => self.statistics.1 += 1,
            }
        }
        self.statistics.2
    }

    /// A saúde de um NVMe, direto ou por trás do que o esconde.
    fn nvme_health(&mut self, handle: &Handle) -> Option<grade::Record> {
        if !self.maybe_nvme() || (self.bus != BUS_NVME && self.nvme_behind == Some(false)) {
            return None;
        }
        // O registro 2 é o de saúde. Um RAID ou uma caixinha pode responder qualquer coisa: só
        // vale com temperatura.
        let page = self.nvme_page(handle, 2, 2, 0, 512).filter(|page| self.bus == BUS_NVME || parse_nvme_health(page).0.is_some());
        if self.bus != BUS_NVME && self.nvme_behind.is_none() && (page.is_some() || self.refused(1)) {
            self.nvme_behind = Some(page.is_some());
        }
        let page = page?;
        let (celsius, health) = parse_nvme_health(&page);
        self.health = health;
        self.spots = nvme_spots(&page);
        self.temperature_from_health(celsius);
        // As unidades são de mil setores de 512 bytes.
        Some(grade::Record { hours: Some(u64_at(&page, 128)), written: Some(u64_at(&page, 48) as f64 * 512_000.0) })
    }

    /// O SMART de um dos discos de um RAID.
    fn smart_of_member(&self) -> Option<(Vec<u8>, Option<Vec<u8>>, Option<bool>)> {
        let port = self.port.as_ref()?;
        let page = |command: Command| port.page(command, 512).filter(|page| smart_page_valid(page));
        Some((page(SMART_VALUES)?, page(SMART_LIMITS), port.registers(SMART_VERDICT).and_then(Registers::failing)))
    }

    fn ask_health(&mut self, handle: &Handle) -> grade::Record {
        // Há caixinhas da JMicron com um disco SATA dentro: a elas se pergunta primeiro por ele.
        let later = self.chip == Some(enclosure::Chip::Jmicron) && self.nvme_behind != Some(true);
        if !later && let Some(record) = self.nvme_health(handle) {
            return record;
        }
        // SMART: direto do disco nos SATA; por trás do adaptador nos USB, RAID
        // e SAS; nos outros, o que o driver guardar para o aviso de falha.
        let smart = if self.port.is_some() { self.smart_of_member() } else { self.smart_through_bridge() };
        if smart.is_none() && later && let Some(record) = self.nvme_health(handle) {
            return record;
        }
        if self.port.is_some() && smart.is_none() {
            self.health.clear();
            self.temperature_from_health(None);
            return Default::default();
        }
        if let Some((values, limits, verdict)) = smart {
            let attributes = parse_smart(&values, limits.as_deref().unwrap_or_default());
            self.health = smart_health(&attributes, verdict);
            self.temperature_from_health(smart_temperature(&attributes));
            return smart_record(&attributes);
        }
        if let Some((celsius, limit, record, health)) = self.scsi_logs() {
            self.health = health;
            self.temperature_from_health(celsius);
            if let Some(main) = self.temperatures.first_mut() {
                main.limit = main.limit.or(limit);
            }
            return record;
        }
        let predicted = handle.ask(IOCTL_STORAGE_PREDICT_FAILURE, &[], 516);
        let (values, limits) = if matches!(self.bus, BUS_ATA | BUS_SATA) {
            let direct = self.writable();
            let page = |feature: u8| direct.as_ref().and_then(|h| h.ask(SMART_RCV_DRIVE_DATA, &smart_request(feature), 16 + 512)).and_then(|d| d.get(16..528).map(<[u8]>::to_vec));
            (page(0xD0), page(0xD1))
        } else {
            (None, None)
        };
        let values = values.or_else(|| predicted.as_ref().and_then(|d| d.get(4..516)).filter(|page| page.iter().any(|b| *b != 0)).map(<[u8]>::to_vec));
        let attributes = values.map(|page| parse_smart(&page, limits.as_deref().unwrap_or_default())).unwrap_or_default();
        let failing = predicted.as_ref().map(|d| u32_at(d, 0) != 0);
        self.health = smart_health(&attributes, failing);
        let mut record = smart_record(&attributes);
        if !attributes.is_empty() {
            let statistics = self.read_statistics();
            if let Some(used) = statistics.used.filter(|_| !self.health.iter().any(|known| known.kind == Kind::Life)) {
                self.health.push(number("Vida útil usada", Kind::Life, used, LIFE_USED));
            }
            // Alguns contam o tempo em minutos; as estatísticas da norma são sempre em horas.
            if let Some(hours_on) = statistics.hours.filter(|hours| *hours > 0 && record.hours.is_none_or(|own| own / 40 >= *hours)) {
                if record.hours.is_some() && let Some(known) = self.health.iter_mut().find(|known| known.name == "Tempo ligado") {
                    *known = words("Tempo ligado", Kind::Health, hours(hours_on), "das estatísticas do disco: o atributo 009 dele conta em minutos");
                }
                record.hours = Some(hours_on);
            }
            if record.written.is_none() && let Some(sectors) = statistics.sectors.filter(|sectors| *sectors > 0 && self.sector >= 512) {
                let written = sectors as f64 * self.sector as f64;
                record.written = Some(written);
                self.health.push(words("Total gravado", Kind::Health, amount(written), "das estatísticas do disco"));
            }
        }
        // O que o Windows sabe do desgaste de um que não tem SMART (UFS, cartões).
        if !self.health.iter().any(|known| known.kind == Kind::Life)
            && let Some(d) = handle.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(62), 56)
        {
            let (list, written) = endurance(&d);
            self.health.extend(list);
            record.written = record.written.or(written);
        }
        self.temperature_from_health(smart_temperature(&attributes));
        record
    }

    /// A temperatura que veio junto com a saúde, quando o driver não a informa.
    fn temperature_from_health(&mut self, celsius: Option<f32>) {
        if self.by_driver == Some(true) {
            return;
        }
        self.temperature = celsius;
        self.temperatures = celsius.map(|value| number("Disco", Kind::Temperature, value, "").limited(None, Alarm::Main)).into_iter().collect();
    }

    /// Por que este disco não informa a temperatura nem a saúde.
    fn why_missing(&self) -> &'static str {
        match self.bus {
            BUS_USB if self.removable => "pendrives e cartões não têm esses sensores",
            BUS_USB | BUS_RAID | BUS_SAS | BUS_ATA | BUS_SATA if !crate::elevate::is_elevated() => "só com o programa como administrador",
            _ if self.port.is_some() => "o driver do RAID mostra o disco, mas não repassa os sensores dele",
            BUS_USB => "o adaptador USB deste disco não repassa os sensores",
            BUS_RAID => "o driver do RAID não repassa os sensores dos discos",
            _ => "",
        }
    }

    /// O nome do modelo, ou o que o substitui.
    fn short(&self) -> String {
        if self.model.is_empty() { "Disco sem nome".to_string() } else { self.model.clone() }
    }

    /// O nome do disco nas listas: o modelo, o número e as letras.
    pub fn title(&self) -> String {
        if let Some(port) = &self.port {
            return format!("{} — no RAID, porta {}", self.short(), port.number);
        }
        let place = if self.letters.is_empty() { format!("disco {}", self.number) } else { format!("disco {}, {}", self.number, self.letters.join(" ")) };
        format!("{} — {place}", self.short())
    }

    fn device(&self) -> Device {
        let mut readings = Vec::new();
        if self.asleep {
            readings.push(words("Temperatura", Kind::Temperature, "em repouso", "o disco está parado para economizar energia; ler o sensor o acordaria"));
        } else if self.temperatures.is_empty() {
            readings.push(words("Temperatura", Kind::Temperature, NOT_REPORTED, self.why_missing()));
        } else {
            readings.extend(self.temperatures.iter().cloned());
            // Os outros pontos do disco, que o driver às vezes deixa de fora.
            if self.temperatures.len() == 1 {
                readings.extend(self.spots.iter().cloned());
            }
        }
        if self.health.is_empty() {
            readings.push(words("Estado", Kind::Health, NOT_REPORTED, self.why_missing()));
        } else {
            readings.extend(self.health.iter().cloned());
        }
        if !self.asleep {
            readings.extend(self.letters.iter().filter_map(|letter| space(letter)).flatten());
        }
        let mut detail: Vec<String> = vec![bus_name(self.bus).to_string(), if self.rotational { "pratos (HD)".to_string() } else { String::new() }];
        if !self.firmware.is_empty() {
            detail.push(format!("firmware {}", self.firmware));
        }
        detail.retain(|part| !part.is_empty());
        readings.push(words("Capacidade", Kind::Device, if self.bytes > 0 { amount(self.bytes as f64) } else { NOT_REPORTED.to_string() }, detail.join(" · ")));
        if !self.serial.is_empty() {
            readings.push(words("Número de série", Kind::Device, self.serial.clone(), ""));
        }
        Device {
            key: disk_key(&self.path),
            title: self.title(),
            short: self.short(),
            class: Class::Disk,
            readings,
            temperature: self.temperature,
            power: None,
            // Sem o limite do fabricante, um que serve para a maioria.
            limit: Some(if self.rotational || self.bus == BUS_USB { 60.0 } else { 70.0 }),
            failure: self.health.first().and_then(|state| match &state.value {
                Value::Text(text) if text == FAILING || text == WARNING => Some((text.clone(), state.detail.clone())),
                _ => None,
            }),
        }
    }
}

/// O que a última leitura disse de um disco, para a seção Discos.
pub fn disk_readings(path: &str) -> Option<Vec<Reading>> {
    let key = disk_key(path);
    snapshot()?.devices.iter().find(|device| device.key == key).map(|device| device.readings.clone())
}

/// O que a última leitura disse do processador ou da placa-mãe, para a seção deles.
pub fn readings_of(class: Class) -> Vec<Reading> {
    let Some(snapshot) = snapshot() else { return Vec::new() };
    snapshot.devices.iter().filter(|device| device.class == class).flat_map(|device| device.readings.clone()).collect()
}

/// Uma quantidade de dados como os fabricantes de discos contam (base 1000).
pub fn amount(bytes: f64) -> String {
    let (value, unit) = match bytes {
        b if b >= 1e15 => (b / 1e15, "PB"),
        b if b >= 1e12 => (b / 1e12, "TB"),
        b if b >= 1e9 => (b / 1e9, "GB"),
        b => (b / 1e6, "MB"),
    };
    let places = if value >= 100.0 { 0 } else if value >= 10.0 { 1 } else { 2 };
    format!("{value:.places$} {unit}").replace('.', ",")
}

/// Uma temperatura que um disco de verdade poderia ter.
fn plausible(celsius: f32) -> bool {
    celsius > -40.0 && celsius < 150.0 && celsius != 0.0
}

/// O limite em `at` do descritor de temperaturas: 8 = crítico, 10 = alerta.
fn temperature_limit(d: &[u8], at: usize) -> Option<i16> {
    Some(u16_at(d, at) as i16).filter(|v| *v > 0)
}

/// `STORAGE_TEMPERATURE_DATA_DESCRIPTOR`: os limites e cada sensor.
fn parse_temperatures(d: &[u8]) -> Vec<Reading> {
    const UNKNOWN: i16 = i16::MIN;
    let (critical, warning) = (temperature_limit(d, 8), temperature_limit(d, 10));
    let mut limits = Vec::new();
    if let Some(warning) = warning {
        limits.push(format!("alerta {warning} °C"));
    }
    if let Some(critical) = critical {
        limits.push(format!("crítica {critical} °C"));
    }
    let count = (u16_at(d, 12) as usize).min(d.len().saturating_sub(24) / 16);
    (0..count)
        .filter_map(|i| {
            let at = 24 + i * 16;
            let (index, raw) = (u16_at(d, at), u16_at(d, at + 2) as i16);
            if raw == UNKNOWN || !plausible(raw as f32) {
                return None;
            }
            // O primeiro é o do disco como um todo; é dele que falam os limites.
            let (name, mut detail) = if index == 0 { ("Disco".to_string(), limits.join(", ")) } else { (format!("Sensor {index}"), String::new()) };
            if index == 0 && warning.is_some_and(|w| raw >= w) {
                detail = format!("acima do limite: {detail}");
            }
            // A faixa em que este ponto deve ficar: acima ou abaixo dela o disco avisa o Windows.
            let (over, under) = (u16_at(d, at + 4) as i16, u16_at(d, at + 6) as i16);
            let range = Some((under, over)).filter(|(under, over)| *over > 0 && *over < 150 && *under > -100 && over > under);
            if let Some((under, over)) = range {
                let text = format!("o fabricante quer entre {under} e {over} °C");
                detail = if detail.is_empty() { text } else { format!("{detail} · {text}") };
            }
            // O alerta; sem ele, o ponto crítico e, por último, o alto da faixa.
            let limit = warning.or(critical).filter(|_| index == 0).or(range.map(|(_, over)| over)).map(f32::from);
            Some(number(name, Kind::Temperature, raw as f32, detail).limited(limit, if index == 0 { Alarm::Main } else { Alarm::Quiet }))
        })
        .collect()
}

fn main_temperature(list: &[Reading]) -> Option<f32> {
    list.first().and_then(|r| if let Value::Number(value) = r.value { Some(value) } else { None })
}

/// A página de saúde do NVMe: a temperatura e o que se mostra dela.
fn parse_nvme_health(page: &[u8]) -> (Option<f32>, Vec<Reading>) {
    let kelvin = u16_at(page, 1) as f32;
    let celsius = Some(kelvin - 273.0).filter(|c| kelvin > 0.0 && plausible(*c));
    // Os contadores têm 128 bits; os 64 de baixo bastam.
    let count = |at: usize| u64_at(page, at);
    let units = |at: usize| amount(count(at) as f64 * 512_000.0);
    let warnings: Vec<&str> = [
        "reserva de blocos no fim",
        "temperatura fora dos limites",
        "confiabilidade reduzida por erros",
        "só aceita leitura",
        "a proteção contra queda de energia falhou",
        "memória persistente com problema",
    ]
    .into_iter()
    .enumerate()
    .filter(|(bit, _)| page.first().is_some_and(|b| b & (1 << bit) != 0))
    .map(|(_, text)| text)
    .collect();
    let byte = |at: usize| page.get(at).copied().unwrap_or(0);
    let mut out = vec![
        if warnings.is_empty() { words("Estado", Kind::Health, "Sem alertas", "o que o próprio disco declara") } else { words("Estado", Kind::Health, WARNING, warnings.join("; ")) },
        number("Vida útil usada", Kind::Life, byte(5) as f32, LIFE_USED),
        number("Reserva de blocos", Kind::Life, byte(3) as f32, format!("o alerta vem abaixo de {} %", byte(4))),
        words("Total gravado", Kind::Health, units(48), ""),
        words("Total lido", Kind::Health, units(32), ""),
        words("Comandos de gravação", Kind::Health, thousands(count(80)), ""),
        words("Comandos de leitura", Kind::Health, thousands(count(64)), ""),
        words("Tempo ocupado", Kind::Health, minutes(count(96)), "enquanto atendia a pedidos"),
        words("Tempo ligado", Kind::Health, hours(count(128)), ""),
        counted("Vezes ligado", count(112), ""),
        counted("Desligamentos inesperados", count(144), "sem o aviso que o Windows dá antes de desligar"),
        counted("Erros de dados", count(160), "leituras que o disco não conseguiu corrigir"),
        counted("Registros de erro", count(176), "inclui comandos que o disco apenas não aceita"),
    ];
    for (name, at) in [("Tempo acima do alerta", 192), ("Tempo acima do crítico", 196)] {
        out.push(words(name, Kind::Health, minutes(u32_at(page, at) as u64), "de temperatura, desde novo"));
    }
    for (name, times, seconds) in [("Reduções leves por calor", 216, 224), ("Reduções fortes por calor", 220, 228)] {
        out.push(counted(name, u32_at(page, times) as u64, format!("vezes em que o disco andou mais devagar para esfriar; {} no total", minutes(u32_at(page, seconds) as u64 / 60))));
    }
    (celsius, out)
}

const LIFE_USED: &str = "estimativa do fabricante; pode passar de 100 %";

/// Uma contagem; acima do que um número destes guarda com exatidão, só em texto.
fn counted(name: impl Into<String>, count: u64, detail: impl Into<String>) -> Reading {
    if count < 1 << 24 { number(name, Kind::Count, count as f32, detail) } else { words(name, Kind::Count, thousands(count), detail) }
}

/// Os até oito sensores extras da página de saúde do NVMe, em kelvin.
fn nvme_spots(page: &[u8]) -> Vec<Reading> {
    (0..8)
        .map(|index| (index, u16_at(page, 200 + index * 2) as f32 - 273.0))
        .filter(|(_, celsius)| plausible(*celsius))
        .map(|(index, celsius)| number(format!("Sensor {}", index + 1), Kind::Temperature, celsius, ""))
        .collect()
}

/// `STORAGE_HW_ENDURANCE_DATA_DESCRIPTOR`: cada bit do campo em 8 diz se um dos outros vale: o 2 é
/// o do percentual, o 3 o dos bytes lidos e o 4 o dos gravados. Volta também o total gravado.
fn endurance(d: &[u8]) -> (Vec<Reading>, Option<f64>) {
    let valid = |bit: u32, end: usize| u32_at(d, 8) & (1 << bit) != 0 && d.len() >= end;
    let mut out: Vec<Reading> = valid(2, 24).then(|| number("Vida útil usada", Kind::Life, u32_at(d, 20) as f32, LIFE_USED)).into_iter().collect();
    let total = |bit: u32, at: usize| valid(bit, at + 16).then(|| u64_at(d, at) as f64).filter(|total| *total > 0.0);
    let (read, written) = (total(3, 24), total(4, 40));
    for (name, total) in [("Total gravado", written), ("Total lido", read)] {
        out.extend(total.map(|total| words(name, Kind::Health, amount(total), "")));
    }
    (out, written)
}

/// Horas como "1.234 h (51 dias)".
pub fn hours(total: u64) -> String {
    match total / 24 {
        0 => format!("{} h", thousands(total)),
        1 => format!("{} h (1 dia)", thousands(total)),
        days => format!("{} h ({} dias)", thousands(total), thousands(days)),
    }
}

pub fn minutes(total: u64) -> String {
    if total < 60 { format!("{total} min") } else { hours(total / 60) }
}

/// O pedido de uma página SMART (`SENDCMDINPARAMS`): `feature` 0xD0 = valores,
/// 0xD1 = limites.
fn smart_request(feature: u8) -> Vec<u8> {
    let mut request = vec![0u8; 33];
    request[..4].copy_from_slice(&512u32.to_le_bytes());
    // Registradores: recurso, 1 setor, setor 1, assinatura do SMART, unidade, comando.
    request[4..11].copy_from_slice(&[feature, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0]);
    request
}

#[derive(Clone, Debug, PartialEq)]
struct Attribute {
    id: u8,
    /// Chegar ao limite prevê falha (e não só velhice).
    critical: bool,
    current: u8,
    worst: u8,
    limit: u8,
    raw: u64,
}

fn parse_smart(values: &[u8], limits: &[u8]) -> Vec<Attribute> {
    let entry = |page: &[u8], i: usize| page.get(2 + i * 12..14 + i * 12).map(<[u8]>::to_vec);
    let limit_of = |id: u8| (0..30).filter_map(|i| entry(limits, i)).find(|e| e[0] == id).map_or(0, |e| e[1]);
    (0..30)
        .filter_map(|i| entry(values, i))
        .filter(|e| e[0] != 0)
        .map(|e| Attribute {
            id: e[0],
            critical: e[1] & 1 != 0,
            current: e[3],
            worst: e[4],
            limit: limit_of(e[0]),
            raw: (0..6).fold(0, |raw, byte| raw | (e[5 + byte] as u64) << (8 * byte)),
        })
        .collect()
}

fn smart_name(id: u8) -> &'static str {
    match id {
        1 => "Taxa de erros de leitura",
        2 => "Desempenho geral",
        3 => "Tempo até girar",
        4 => "Partidas do motor",
        5 => "Setores realocados",
        7 => "Taxa de erros de posicionamento",
        8 => "Desempenho do posicionamento",
        9 => "Horas ligado",
        10 => "Novas tentativas de girar",
        11 => "Novas tentativas de calibrar",
        12 => "Vezes ligado",
        13 => "Erros de leitura corrigidos por software",
        22 => "Nível de hélio",
        168 => "Erros na conexão SATA",
        169 => "Blocos defeituosos",
        201 => "Erros de leitura por software",
        202 => "Erros de endereço",
        206 => "Altura da cabeça",
        210 => "Vibração ao gravar",
        220 => "Desvio dos pratos",
        222 => "Horas de cabeça em uso",
        223 => "Novas tentativas de carga da cabeça",
        224 => "Atrito da cabeça",
        225 => "Recolhimentos da cabeça",
        226 => "Tempo de carga da cabeça",
        230 => "Amplitude da cabeça",
        250 => "Novas tentativas de leitura",
        254 => "Quedas",
        170 | 180 | 232 => "Reserva de blocos",
        171 | 181 => "Falhas de gravação",
        172 | 176 | 182 => "Falhas de apagamento",
        173 | 177 => "Desgaste das células",
        174 => "Quedas de energia inesperadas",
        178 | 179 => "Blocos de reserva usados",
        183 => "Reduções de velocidade do SATA",
        184 => "Erros de ponta a ponta",
        187 => "Erros não corrigíveis",
        188 => "Comandos sem resposta a tempo",
        189 => "Gravações com a cabeça alta demais",
        190 => "Temperatura do ar",
        191 => "Impactos",
        192 => "Recolhimentos por falta de energia",
        193 => "Recolhimentos da cabeça",
        194 => "Temperatura",
        195 => "Erros corrigidos",
        196 => "Realocações",
        197 => "Setores à espera de realocação",
        198 => "Setores ilegíveis",
        199 => "Erros no cabo (CRC)",
        200 => "Taxa de erros de gravação",
        231 => "Vida restante",
        233 => "Indicador de desgaste",
        240 => "Horas de cabeça em uso",
        241 => "Total gravado",
        242 => "Total lido",
        _ => "",
    }
}

/// Os SSD da Micron e da Crucial usam números próprios: estes, juntos, só eles têm.
fn micron(attributes: &[Attribute]) -> bool {
    [173, 202, 246, 247, 248].iter().all(|id| attributes.iter().any(|a| a.id == *id))
}

/// O nome de um atributo, levando em conta os outros: o mesmo número muda de sentido de uma
/// família para outra.
fn named(id: u8, attributes: &[Attribute]) -> String {
    let own = match id {
        _ if !micron(attributes) => "",
        180 => "Blocos de reserva sem uso",
        210 => "Erros corrigidos pela redundância interna",
        _ => "",
    };
    if own.is_empty() { attribute_name(id, mechanical(attributes)) } else { own.to_string() }
}

/// O que serve à nota: as horas e, onde a unidade é conhecida, os bytes gravados.
fn smart_record(attributes: &[Attribute]) -> grade::Record {
    let raw = |id: u8| attributes.iter().find(|a| a.id == id).map(|a| a.raw);
    grade::Record { hours: raw(9).map(|raw| raw & 0xFFFF_FFFF), written: raw(246).filter(|_| micron(attributes)).map(|sectors| sectors as f64 * 512.0) }
}

/// Quanto de uma unidade já está ocupado; é o que permite avisar que ela vai encher.
fn space(letter: &str) -> Option<[Reading; 2]> {
    let (free, total) = crate::extras::free_space(&format!("{letter}\\"))?;
    let used = total.saturating_sub(free) as f64 * 100.0 / total as f64;
    Some([number(format!("Espaço usado em {letter}"), Kind::Percent, used as f32, format!("{} livres de {}", crate::perf::bytes(free as f64), crate::perf::bytes(total as f64))), number(format!("Espaço livre em {letter}"), Kind::Data, free as f32, "")])
}

/// A temperatura entre os atributos: o byte de baixo é a de agora (os outros
/// guardam mínima e máxima).
fn smart_temperature(attributes: &[Attribute]) -> Option<f32> {
    [194, 190].into_iter().find_map(|id| attributes.iter().find(|a| a.id == id)).map(|a| (a.raw & 0xFF) as f32).filter(|c| plausible(*c))
}

fn smart_health(attributes: &[Attribute], failing: Option<bool>) -> Vec<Reading> {
    if attributes.is_empty() && failing.is_none() {
        return Vec::new();
    }
    let raw = |id: u8| attributes.iter().find(|a| a.id == id).map(|a| a.raw & 0xFFFF_FFFF);
    // O hélio que vaza não volta: vale o limite mesmo sem a marca de crítico.
    let below: Vec<String> = attributes.iter().filter(|a| (a.critical || a.id == 22) && a.limit > 0 && a.current <= a.limit).map(|a| named(a.id, attributes)).collect();
    let bad: Vec<String> = [5, 197, 198, 187].into_iter().filter(|id| raw(*id).is_some_and(|count| count > 0)).map(|id| named(id, attributes)).collect();
    let state = if failing == Some(true) || !below.is_empty() {
        let why = if below.is_empty() { "o próprio disco avisa: faça uma cópia do que importa".to_string() } else { format!("no limite: {}; faça uma cópia do que importa", below.join(", ")) };
        words("Estado", Kind::Health, FAILING, why)
    } else if !bad.is_empty() {
        words("Estado", Kind::Health, "Atenção", format!("acima de zero: {}", bad.join(", ")))
    } else {
        words("Estado", Kind::Health, "Sem alertas", "o que o próprio disco declara")
    };
    let mut out = vec![state];
    if let Some(total) = raw(9) {
        out.push(words("Tempo ligado", Kind::Health, hours(total), ""));
    }
    if let Some(total) = raw(12) {
        out.push(counted("Vezes ligado", total, ""));
    }
    // A nota destes, de 0 a 100, é quanto da vida ainda resta; num disco de pratos eles são outra coisa.
    let wear: &[u8] = if mechanical(attributes) { &[] } else { &[231, 202, 233, 177, 173] };
    if let Some(left) = wear.iter().find_map(|id| attributes.iter().find(|a| a.id == *id && (1..=100).contains(&a.current))) {
        out.push(number("Vida restante", Kind::Life, left.current as f32, format!("a nota do atributo {}, {}", left.id, named(left.id, attributes))));
    }
    if let Some(written) = smart_record(attributes).written.filter(|bytes| *bytes > 0.0) {
        out.push(words("Total gravado", Kind::Health, amount(written), "o atributo SMART 246"));
    }
    // Os que dizem que algo vai mal, como números: aceitam limite e vão para o gráfico.
    for id in [5, 197, 198, 187, 199] {
        out.extend(raw(id).map(|count| counted(smart_name(id), count, format!("o atributo SMART {id:03}"))));
    }
    out.extend(attributes.iter().map(|a| {
        let limit = if a.limit > 0 { a.limit.to_string() } else { "nenhum".to_string() };
        let note = if a.critical { " · atributo crítico" } else { "" };
        words(format!("{:03} {}", a.id, named(a.id, attributes)), Kind::Smart, thousands(a.raw), format!("nota {} (pior {}, limite {limit}){note}", a.current, a.worst))
    }));
    out
}

/// Os números que querem dizer outra coisa num SSD: os HDs os usavam antes para a parte
/// mecânica, e ali o 231 era uma temperatura.
fn solid_name(id: u8) -> &'static str {
    match id {
        202 | 231 => "Vida restante",
        206 => "Taxa de erros de gravação",
        201 => "Erros não corrigíveis por software",
        230 => "Situação da vida útil",
        233 => "Indicador de desgaste",
        235 => "Quedas de energia recuperadas",
        246 => "Setores gravados",
        247 => "Páginas gravadas pelo computador",
        248 => "Páginas gravadas pelo próprio SSD",
        249 => "Gravado nas células, em GiB",
        _ => "",
    }
}

/// O disco é de pratos? Alguns SSDs trazem os atributos da mecânica, mas sempre em zero.
fn mechanical(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|a| a.raw != 0 && matches!(a.id, 3 | 7 | 8 | 22 | 193 | 220 | 222..=226 | 240))
}

fn attribute_name(id: u8, mechanical: bool) -> String {
    let own = if mechanical { "" } else { solid_name(id) };
    match if own.is_empty() && !(mechanical && matches!(id, 231 | 233)) { smart_name(id) } else { own } {
        "" => "Do fabricante".to_string(),
        name => name.to_string(),
    }
}

// --- Medidor de energia (EMI) ------------------------------------------------------------------------

struct EnergyMeter {
    path: String,
    handle: Handle,
    channels: Vec<String>,
    /// Quem fez o medidor, o modelo e a revisão, como o driver os diz.
    maker: (String, u16),
    /// Energia (picowatt-hora) e instante (100 ns) da leitura anterior de cada canal.
    previous: Vec<(u64, u64)>,
}

impl EnergyMeter {
    fn open(path: String) -> Option<Self> {
        let handle = Handle::open(&path, GENERIC_READ.0)?;
        let version = u16_at(&handle.ask(IOCTL_EMI_GET_VERSION, &[], 2)?, 0);
        let size = u32_at(&handle.ask(IOCTL_EMI_GET_METADATA_SIZE, &[], 4)?, 0) as usize;
        let sheet = handle.ask(IOCTL_EMI_GET_METADATA, &[], size.clamp(8, 1 << 16))?;
        let channels = parse_meter(version, &sheet);
        if channels.is_empty() {
            return None;
        }
        let mut meter = Self { path, handle, channels, maker: meter_maker(version, &sheet), previous: Vec::new() };
        meter.previous = meter.measure().unwrap_or_default();
        Some(meter)
    }

    fn measure(&self) -> Option<Vec<(u64, u64)>> {
        let reply = self.handle.ask(IOCTL_EMI_GET_MEASUREMENT, &[], self.channels.len() * 16)?;
        Some((0..self.channels.len()).map(|i| (u64_at(&reply, i * 16), u64_at(&reply, i * 16 + 8))).collect())
    }

    /// O consumo médio de cada canal desde a leitura anterior, em watts.
    fn read(&mut self) -> Vec<(String, f32)> {
        let Some(now) = self.measure() else { return Vec::new() };
        let before = std::mem::replace(&mut self.previous, now.clone());
        self.channels.iter().zip(before.iter().zip(&now)).filter_map(|(name, (before, now))| Some((name.clone(), watts(*before, *now)?))).collect()
    }
}

/// O fabricante, o modelo (16 letras cada um) e a revisão. A versão 1 tem a unidade antes deles.
fn meter_maker(version: u16, d: &[u8]) -> (String, u16) {
    let at = if version == 1 { 4 } else { 0 };
    let part = |at: usize| d.get(at..at + 32).map(utf16).unwrap_or_default().trim().to_string();
    let name: Vec<String> = [part(at), part(at + 32)].into_iter().filter(|part| !part.is_empty()).collect();
    (name.join(" "), u16_at(d, at + 64))
}

/// O consumo entre duas leituras (energia em picowatt-hora, instante em 100 ns).
fn watts(before: (u64, u64), now: (u64, u64)) -> Option<f32> {
    let (energy, time) = (now.0.checked_sub(before.0)?, now.1.checked_sub(before.1)?);
    // 1 pWh = 3,6 nJ.
    (time > 0).then(|| (energy as f64 * 3.6e-9 / (time as f64 * 1e-7)) as f32).filter(|w| *w < 100_000.0)
}

/// Os nomes dos canais de um medidor. Na versão 1 há um só; na 2, uma lista
/// em que cada canal tem unidade, tamanho do nome e o nome.
fn parse_meter(version: u16, d: &[u8]) -> Vec<String> {
    // Só a unidade 0 (picowatt-hora) existe até hoje.
    match version {
        1 => {
            let size = u16_at(d, 70) as usize;
            if d.len() < 72 || u32_at(d, 0) != 0 { Vec::new() } else { vec![utf16(&d[72..(72 + size).min(d.len())])] }
        }
        2 => {
            let count = u16_at(d, 66) as usize;
            let mut out = Vec::new();
            let mut at = 68;
            while out.len() < count && at + 6 <= d.len() {
                let size = u16_at(d, at + 4) as usize;
                out.push(utf16(&d[at + 6..(at + 6 + size).min(d.len())]));
                at += 6 + size;
            }
            if out.len() == count { out } else { Vec::new() }
        }
        _ => Vec::new(),
    }
}

/// O nome de um canal, uma explicação e se é o do processador inteiro.
fn channel_name(channel: &str) -> (String, String, bool) {
    let upper = channel.to_uppercase();
    let (name, whole) = if upper.ends_with("_PKG") || upper == "CPU" {
        ("Processador inteiro", true)
    } else if upper.ends_with("_PP0") {
        ("Núcleos", false)
    } else if upper.ends_with("_PP1") {
        ("Gráficos integrados", false)
    } else if upper.ends_with("_DRAM") {
        ("Memória", false)
    } else {
        (channel, false)
    };
    (name.to_string(), format!("medidor de energia do Windows, canal {channel}"), whole)
}

// --- Zonas térmicas da placa-mãe -------------------------------------------------------------------------

struct Zone {
    name: String,
    /// Como o Windows a chama.
    instance: String,
    celsius: f32,
    /// % do desempenho que a placa permite para não esquentar.
    passive_limit: Option<f32>,
}

/// O que os contadores do Windows dizem de cada vez.
#[derive(Default)]
struct Surroundings {
    zones: Vec<Zone>,
    /// O desempenho permitido ao processador, em %.
    allowed: Option<f32>,
    /// Os medidores do computador inteiro que o firmware mostra: watts e o teto dado a cada um.
    machine: Vec<(f32, Option<f32>)>,
    /// Os canais do medidor do processador, em watts.
    channels: Vec<(String, f32)>,
}

/// Os contadores "Thermal Zone Information" do Windows.
struct Zones {
    query: PDH_HQUERY,
    /// Temperatura em décimos de kelvin, em kelvin, o limite passivo, o
    /// desempenho permitido ao processador, o consumo e o teto dos medidores do
    /// computador e o consumo dos canais do processador (os três em miliwatts).
    counters: [Option<PDH_HCOUNTER>; 7],
}

/// Os medidores de verdade, na ordem do nome: "_Total" soma os outros, e um parado em zero não mede.
fn meter_values(power: &HashMap<String, f64>) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = power.iter().filter(|(name, milliwatts)| !name.eq_ignore_ascii_case("_Total") && **milliwatts > 0.0 && **milliwatts < 1e8).map(|(name, milliwatts)| (name.clone(), (*milliwatts / 1000.0) as f32)).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

impl Zones {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let zones = Self {
                query,
                counters: [
                    w!("\\Thermal Zone Information(*)\\High Precision Temperature"),
                    w!("\\Thermal Zone Information(*)\\Temperature"),
                    w!("\\Thermal Zone Information(*)\\% Passive Limit"),
                    w!("\\Processor Information(*)\\% Performance Limit"),
                    w!("\\Power Meter(*)\\Power"),
                    w!("\\Power Meter(*)\\Power Budget"),
                    w!("\\Energy Meter(*)\\Power"),
                ]
                .map(|path| {
                    let mut counter = PDH_HCOUNTER::default();
                    (PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0).then_some(counter)
                }),
            };
            // Sem nenhum deles não há o que ler (o `drop` fecha a consulta).
            zones.counters.iter().any(Option::is_some).then_some(zones)
        }
    }

    fn read(&mut self) -> Surroundings {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return Default::default();
        }
        let [precise, whole, limit, allowed, power, budget, channels] = self.counters.map(|counter| counter.map(instances).unwrap_or_default());
        // De cada processador lógico, o mais contido.
        let allowed = allowed.values().map(|v| *v as f32).filter(|v| *v > 0.0).reduce(f32::min);
        let zones = whole
            .keys()
            .chain(precise.keys())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|name| {
                let kelvin = precise.get(name).filter(|v| **v > 0.0).map(|v| v / 10.0).or_else(|| whole.get(name).copied())?;
                let celsius = (kelvin - 273.15) as f32;
                (kelvin > 0.0 && plausible(celsius)).then(|| Zone { name: zone_name(name), instance: name.clone(), celsius, passive_limit: limit.get(name).map(|v| *v as f32) })
            })
            .collect();
        let machine = meter_values(&power).into_iter().map(|(name, watts)| (watts, budget.get(&name).filter(|budget| **budget > 0.0 && **budget < 1e8).map(|budget| (*budget / 1000.0) as f32))).collect();
        Surroundings { zones, allowed, machine, channels: meter_values(&channels) }
    }
}

impl Drop for Zones {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// "\_TZ.THM0" como "Zona THM0".
fn zone_name(instance: &str) -> String {
    let name = instance.rsplit(['.', '\\']).find(|part| !part.is_empty()).unwrap_or(instance);
    format!("Zona {name}")
}

/// O valor de cada instância de um contador.
fn instances(counter: PDH_HCOUNTER) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    unsafe {
        let (mut bytes, mut count) = (0u32, 0u32);
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None) != PDH_MORE_DATA {
            return out;
        }
        let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
        bytes = (buf.len() * 8) as u32;
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, Some(items)) != 0 {
            return out;
        }
        for item in std::slice::from_raw_parts(items, count as usize) {
            let status = item.FmtValue.CStatus;
            if (status == PDH_CSTATUS_VALID_DATA || status == PDH_CSTATUS_NEW_DATA) && !item.szName.is_null() {
                out.insert(item.szName.to_string().unwrap_or_default(), item.FmtValue.Anonymous.doubleValue);
            }
        }
    }
    out
}

// --- Bateria -----------------------------------------------------------------------------------------------

fn batteries() -> Vec<Device> {
    let paths = interfaces(&GUID_DEVICE_BATTERY);
    let several = paths.len() > 1;
    let mut out: Vec<Device> = Vec::new();
    for mut device in paths.iter().enumerate().filter_map(|(index, path)| battery(path, index, several)) {
        // Duas iguais que não dizem o número de série.
        let same = out.iter().filter(|known| known.key.strip_prefix(device.key.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('#'))).count();
        if same > 0 {
            device.key = format!("{}#{}", device.key, same + 1);
        }
        out.push(device);
    }
    out
}

/// A chave de uma bateria: o que a identifica, e não a ordem em que o Windows a deu. A
/// ordem só vale para a que não diz nada de si.
fn battery_key(unique: &str, serial: &str, model: &str, index: usize) -> String {
    let clean = |text: &str| text.split(|c: char| c == '|' || c.is_whitespace() || c.is_control()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    let own = match (clean(unique), clean(serial)) {
        (unique, _) if !unique.is_empty() => unique,
        (_, serial) if !serial.is_empty() => [clean(model), serial].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-"),
        _ => return format!("battery{index}"),
    };
    format!("battery:{own}")
}

fn battery(path: &str, index: usize, several: bool) -> Option<Device> {
    let handle = Handle::open(path, GENERIC_READ.0 | GENERIC_WRITE.0)?;
    // A etiqueta muda quando a bateria é trocada; zero = compartimento vazio.
    let tag = u32_at(&handle.ask(IOCTL_BATTERY_QUERY_TAG, &0u32.to_le_bytes(), 4)?, 0);
    if tag == 0 {
        return None;
    }
    let query = |level: u32, room: usize| handle.ask(IOCTL_BATTERY_QUERY_INFORMATION, &[tag, level, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), room);
    let text = |level: u32| query(level, 256).map(|d| utf16(&d)).unwrap_or_default();
    let info = query(0, 36)?;
    let status = handle.ask(IOCTL_BATTERY_QUERY_STATUS, &[tag, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), 16);
    // A temperatura vem em décimos de kelvin; poucas baterias a informam.
    let (serial, model, maker) = (text(8), text(4), text(6));
    let key = battery_key(&text(7), &serial, &model, index);
    let celsius = query(2, 4).map(|d| u32_at(&d, 0) as f32 / 10.0 - 273.15).filter(|c| plausible(*c));
    let mut readings = battery_readings(&info, status.as_deref(), celsius);
    if let Some(time) = battery_time(query(3, 4).map(|d| u32_at(&d, 0)), status.as_deref()) {
        readings.insert(readings.len().min(2), time);
    }
    if let Some(made) = query(5, 4).and_then(|d| made_in(&d)) {
        readings.push(words("Fabricada em", Kind::Device, made, ""));
    }
    for (name, value) in [("Fabricante", maker), ("Modelo", model), ("Número de série", serial)] {
        if !value.is_empty() {
            readings.push(words(name, Kind::Device, value, ""));
        }
    }
    // Um no-break ligado pelo USB aparece ao Windows como uma bateria de curta duração.
    let title = match (u32_at(&info, 0) & 0x2000_0000 != 0, several) {
        (true, false) => "No-break".to_string(),
        (true, true) => format!("No-break {}", index + 1),
        (false, true) => format!("Bateria {}", index + 1),
        (false, false) => "Bateria".to_string(),
    };
    Some(Device {
        key,
        title: title.clone(),
        short: title,
        class: Class::Battery,
        readings,
        temperature: celsius,
        power: None,
        limit: None,
        failure: None,
    })
}

/// O tempo que resta, quando a bateria está em uso.
fn battery_time(seconds: Option<u32>, status: Option<&[u8]>) -> Option<Reading> {
    let state = status.map_or(0, |d| u32_at(d, 0));
    if state & 2 == 0 {
        return None;
    }
    Some(match seconds.filter(|s| *s != u32::MAX) {
        Some(seconds) => number("Tempo restante", Kind::Span, seconds as f32 / 60.0, "no ritmo de agora"),
        None => words("Tempo restante", Kind::Span, NOT_REPORTED, "a bateria ainda está calculando"),
    })
}

/// Os limites de consumo (e de corrente) que valem agora: o BIOS e o fabricante do computador os
/// mudam com ele ligado, e por isso são medidas como as outras.
fn cap_readings(caps: &crate::kernel::Caps) -> Vec<Reading> {
    let window = |seconds: f32| if seconds >= 1.0 { format!("{} s", format!("{seconds:.1}").trim_end_matches(".0").replace('.', ",")) } else { Kind::Time.text(seconds * 1000.0) };
    let mut out = Vec::new();
    if let Some((watts, seconds)) = caps.long {
        let detail = if seconds > 0.0 { format!("o que ele pode gastar sem parar, na média de {}", window(seconds)) } else { "o que ele pode gastar sem parar".to_string() };
        out.push(number("Limite de consumo longo", Kind::Power, watts, detail));
    }
    if let Some((watts, seconds)) = caps.short {
        let detail = if seconds > 0.0 { format!("o que ele pode gastar por instantes, na média de {}", window(seconds)) } else { "o que ele pode gastar por instantes".to_string() };
        out.push(number("Limite de consumo curto", Kind::Power, watts, detail));
    }
    out.extend(caps.peak.map(|watts| number("Limite de consumo de pico", Kind::Power, watts, "o que nem por um instante ele pode passar")));
    out.extend(caps.current.map(|amperes| number("Limite de corrente", Kind::Current, amperes, "a corrente máxima dos núcleos")));
    if let Some(locked) = caps.locked.filter(|_| caps.long.is_some() || caps.short.is_some()) {
        out.push(words("Limites de consumo", Kind::Health, if locked { "Travados" } else { "Abertos" }, if locked { "o BIOS não deixa mudar até reiniciar" } else { "um programa pode mudá-los" }));
    }
    out
}

/// `BATTERY_MANUFACTURE_DATE`: dia, mês e ano.
fn made_in(d: &[u8]) -> Option<String> {
    let (day, month, year) = (*d.first()?, *d.get(1)?, u16_at(d, 2));
    ((1..=31).contains(&day) && (1..=12).contains(&month) && year > 1990).then(|| format!("{day:02}/{month:02}/{year}"))
}

/// O que se mostra de `BATTERY_INFORMATION` e `BATTERY_STATUS`.
fn battery_readings(info: &[u8], status: Option<&[u8]>, celsius: Option<f32>) -> Vec<Reading> {
    const UNKNOWN: u32 = u32::MAX;
    let known = |value: u32| Some(value).filter(|v| *v != UNKNOWN && *v != 0);
    // Algumas só informam a carga em partes de um todo, sem unidade.
    let relative = u32_at(info, 0) & 0x4000_0000 != 0;
    let (designed, full, cycles) = (known(u32_at(info, 12)), known(u32_at(info, 16)), known(u32_at(info, 32)));
    let energy = |mwh: u32| format!("{:.1} Wh", mwh as f32 / 1000.0).replace('.', ",");
    let mut out = Vec::new();
    if let Some(status) = status {
        let state = u32_at(status, 0);
        let flow = match state {
            s if s & 4 != 0 => "carregando",
            // O bit 3 é da própria bateria: não dá mais para sustentar o computador.
            s if s & 10 == 10 => "descarregando, em nível crítico",
            s if s & 2 != 0 => "descarregando",
            s if s & 1 != 0 => "na tomada, sem carregar",
            _ => "",
        };
        if let (Some(capacity), Some(full)) = (Some(u32_at(status, 4)).filter(|c| *c != UNKNOWN), full) {
            let detail = if relative { String::new() } else { format!("{} de {}", energy(capacity), energy(full)) };
            out.push(number("Carga", Kind::Percent, (capacity as f32 / full as f32 * 100.0).clamp(0.0, 100.0), detail));
        }
        let rate = u32_at(status, 12) as i32;
        if rate != i32::MIN && !relative {
            out.push(number("Taxa de carga ou descarga", Kind::Power, rate.unsigned_abs() as f32 / 1000.0, flow));
        } else if !flow.is_empty() {
            out.push(words("Situação", Kind::Health, flow, ""));
        }
        // Enchendo a bateria no ritmo de agora, quanto falta.
        if state & 4 != 0
            && rate > 0
            && let Some(left) = full.and_then(|full| full.checked_sub(u32_at(status, 4)))
        {
            out.push(number("Tempo até a carga cheia", Kind::Span, left as f32 * 60.0 / rate as f32, "no ritmo de agora; perto do fim ela carrega mais devagar"));
        }
        if let Some(capacity) = known(u32_at(status, 4)).filter(|_| !relative) {
            out.push(number("Energia guardada", Kind::Energy, capacity as f32 / 1000.0, ""));
        }
        if let Some(millivolts) = known(u32_at(status, 8)) {
            out.push(number("Tensão", Kind::Voltage, millivolts as f32 / 1000.0, ""));
        }
    }
    if let Some(celsius) = celsius {
        out.push(number("Bateria", Kind::Temperature, celsius, ""));
    }
    if let (Some(designed), Some(full)) = (designed, full) {
        let detail = if relative { "carga cheia de hoje em relação à de fábrica".to_string() } else { format!("carga cheia: {} hoje, {} de fábrica", energy(full), energy(designed)) };
        out.push(number("Capacidade restante", Kind::Life, full as f32 / designed as f32 * 100.0, detail));
    }
    if let Some(cycles) = cycles {
        out.push(number("Ciclos de carga", Kind::Count, cycles as f32, ""));
    }
    if !relative {
        let share = |mwh: u32| full.map_or(String::new(), |full| format!("{:.0} % da carga cheia", mwh as f32 * 100.0 / full as f32));
        for (name, at) in [("Carga em que convém avisar", 24), ("Carga em que ela mesma se diz no fim", 20)] {
            out.extend(known(u32_at(info, at)).filter(|mwh| full.is_none_or(|full| *mwh < full)).map(|mwh| words(name, Kind::Device, energy(mwh), share(mwh))));
        }
        out.extend(known(u32_at(info, 28)).map(|mwh| words("Reserva escondida", Kind::Device, energy(mwh), "o que ela ainda guarda quando já mostra 0 %")));
    }
    if info.len() >= 8 {
        out.push(words("Recarregável", Kind::Device, if info[4] == 1 { "Sim" } else { "Não" }, ""));
    }
    let chemistry = ascii_at(info.get(8..12).unwrap_or_default(), 0);
    if !chemistry.is_empty() {
        out.push(words("Química", Kind::Device, chemistry, ""));
    }
    out
}

// --- Mínimos, máximos e gráficos -------------------------------------------------------------------------------

/// A chave de um disco entre os dispositivos com sensores.
pub fn disk_key(path: &str) -> String {
    format!("disk|{path}")
}

/// Um sensor qualquer, com o histórico: o que o ícone da bandeja, o popup e os
/// gráficos personalizados deixam escolher.
pub struct Probe {
    id: u64,
    /// A mesma chave da linha dele na seção Sensores: não muda entre partidas.
    pub key: String,
    /// A chave do dispositivo, o nome completo e o curto.
    pub device: String,
    pub title: String,
    pub class: Class,
    short: String,
    pub name: String,
    pub kind: Kind,
    /// A temperatura que representa o dispositivo.
    main: bool,
    /// O dia em que respondeu pela última vez.
    seen: u32,
    pub now: Option<f32>,
    pub hist: History,
}

/// Um sensor que não responde há mais do que isto é esquecido.
const FORGET_DAYS: u32 = 30;

/// O dia de um FILETIME, contado desde 1601.
fn day(at: i64) -> u32 {
    (at / 864_000_000_000) as u32
}

/// A posição de cada uma vai para o arquivo dos sensores conhecidos: as novas, no fim.
const CLASSES: [Class; 12] = [Class::Processor, Class::Gpu, Class::Disk, Class::Board, Class::Battery, Class::Memory, Class::Network, Class::Screen, Class::System, Class::Cooling, Class::Npu, Class::Outside];

impl Probe {
    /// A linha dele no arquivo dos sensores conhecidos.
    fn line(&self) -> String {
        let class = CLASSES.iter().position(|class| *class == self.class).unwrap_or(0);
        let main = if self.main { "1" } else { "0" };
        let parts: [&str; 8] = [&self.seen.to_string(), &class.to_string(), self.kind.label(), main, &self.device, &self.name, &self.title, &self.short];
        parts.map(|part| part.replace(['\t', '\r', '\n'], " ")).join("\t")
    }

    fn parse(line: &str) -> Option<Self> {
        let parts: Vec<&str> = line.split('\t').collect();
        let [seen, class, kind, main, device, name, title, short] = parts[..] else { return None };
        let kind = BRANCHES.iter().map(|(known, _)| *known).find(|known| known.measurable() && known.label() == kind)?;
        Some(Self {
            id: rule_id(device, kind, name),
            key: format!("{device}|{}|{name}", kind.label()),
            device: device.to_string(),
            title: title.to_string(),
            class: *CLASSES.get(class.parse::<usize>().ok()?)?,
            short: short.to_string(),
            name: name.to_string(),
            kind,
            main: main == "1",
            seen: seen.parse().ok()?,
            now: None,
            hist: History::filled(f32::NAN),
        })
    }

    /// O nome numa lista em que o dispositivo já está dito.
    pub fn label(&self) -> String {
        probe_label(self.kind.label(), shown_name(&self.device, &self.name))
    }

    /// O dispositivo, em poucas letras, quando `short` não diz qual é (o
    /// processador é um só e dispensa).
    pub fn device_short(&self) -> &str {
        if self.main || self.device == "cpu" || self.device == CORES || self.device == MEMORY { "" } else { &self.short }
    }

    /// O nome mais curto que ainda diz qual é.
    pub fn short(&self) -> &str {
        if self.main { &self.short } else { shown_name(&self.device, &self.name) }
    }
}

/// O nome para mostrar: "Carga" de uma bateria não é a de um disco, e em quase todo idioma são
/// palavras diferentes. A chave gravada segue com o nome curto.
pub fn shown_name<'a>(device: &str, name: &'a str) -> &'a str {
    if name == "Carga" && (device.starts_with("battery") || device.starts_with("ups|")) { "Carga da bateria" } else { name }
}

fn probe_label(kind: &str, name: &str) -> String {
    if name.starts_with(kind) { name.to_string() } else { format!("{kind}: {name}") }
}

/// O nome de um sensor que não está presente, tirado da chave dele.
pub fn absent_label(key: &str) -> String {
    let mut parts = key.rsplitn(3, '|');
    match (parts.next(), parts.next()) {
        (Some(name), Some(kind)) => probe_label(kind, shown_name(parts.next().unwrap_or_default(), name)),
        _ => "Sensor".to_string(),
    }
}

/// A frequência e o repouso dos processadores só são lidos com algo aberto; um
/// sensor destes no ícone, no popup, com limite ou no arquivo pede a leitura sempre.
fn is_clock(key: &str) -> bool {
    let name = key.rsplit('|').next().unwrap_or_default();
    (key.starts_with("cpu|") || key.starts_with(CORES)) && (key.rsplitn(3, '|').nth(1) == Some(Kind::Clock.label()) || name.starts_with(live::REST) || name == live::UTILITY)
}

/// O que sai da lista de processos, que só se lê com algo aberto.
fn is_listed(key: &str) -> bool {
    matches!(key.rsplit('|').next(), Some(live::QUEUE | live::COMPRESSED))
}

/// O mesmo, para o que vem das placas de rede.
fn is_network(key: &str) -> bool {
    key.starts_with(NETWORK)
}

/// E o que vem de contar os quadros dos programas, que só se liga quando alguém os quer.
fn is_frames(key: &str) -> bool {
    key.starts_with(live::SCREEN)
}

/// Os dispositivos com um sensor no ícone da bandeja: um disco destes é lido
/// mesmo que ninguém esteja olhando, como os vigiados.
static PICKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `keys`: as escolhas gravadas (a chave do sensor ou `DEVICE_PREFIX` + dispositivo).
pub fn set_picked(keys: &[&str]) {
    *lock(&PICKED) = keys.iter().map(|key| key.strip_prefix(DEVICE_PREFIX).unwrap_or(key).to_string()).collect();
}

fn picked(device: &str) -> bool {
    lock(&PICKED).iter().any(|key| key.strip_prefix(device).is_some_and(|rest| rest.is_empty() || rest.starts_with('|')))
}

/// Os sensores com linha própria no popup, para a coluna "No popup".
static IN_POPUP: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn set_in_popup(keys: &[String]) {
    *lock(&IN_POPUP) = keys.to_vec();
}

/// Antes da chave de um dispositivo: a temperatura que o representa.
pub const DEVICE_PREFIX: &str = "main:";

/// Uma linha dos gráficos de temperatura ou de consumo.
pub struct Track {
    key: String,
    pub name: String,
    pub now: Option<f32>,
    pub hist: History,
}

impl Track {
    /// O que identifica o dispositivo de uma partida para outra.
    pub fn key(&self) -> &str {
        &self.key
    }
}

/// O que o coletor guarda dos sensores a cada tique.
pub struct Board {
    /// Mínimo, média e máximo de cada sensor desde que o programa abriu (ou
    /// desde que o usuário os zerou).
    ranges: HashMap<u64, Range>,
    generation: u64,
    /// Uma linha por dispositivo com temperatura e por dispositivo com consumo.
    pub temperatures: Vec<Track>,
    pub powers: Vec<Track>,
    /// O que o coletor mede a cada tique (uso, rede, energia), por dispositivo.
    live: Vec<Device>,
    /// A energia gasta por cada dispositivo com consumo, em Wh, e a hora da última conta.
    energy: HashMap<String, (f64, i64)>,
    /// Todos os sensores com número, um a um.
    probes: Vec<Probe>,
    /// O arquivo dos sensores conhecidos, se mudou desde a gravação e quando foi.
    file: Option<PathBuf>,
    remember: bool,
    kept: Option<Instant>,
    today: u32,
    /// A maior temperatura entre todos os dispositivos.
    pub top_hist: History,
    pub top_now: Option<f32>,
    /// A maior temperatura entre os discos, a do processador e o consumo dele,
    /// para os gráficos personalizados e o ícone.
    pub disk_hist: History,
    pub cpu_hist: History,
    pub power_hist: History,
    /// A maior temperatura de agora entre os discos, e a do processador.
    pub disk_now: Option<f32>,
    pub cpu_now: Option<f32>,
    /// A de cada processador lógico (NaN = não informada).
    pub logical: Vec<f32>,
    guard: Guard,
}

impl Default for Board {
    fn default() -> Self {
        // Os gráficos começam vazios, e não em zero grau.
        let empty = || History::filled(f32::NAN);
        Self {
            ranges: HashMap::new(),
            generation: 0,
            temperatures: Vec::new(),
            powers: Vec::new(),
            live: Vec::new(),
            energy: HashMap::new(),
            probes: Vec::new(),
            file: None,
            remember: false,
            kept: None,
            today: 0,
            top_hist: empty(),
            top_now: None,
            disk_hist: empty(),
            cpu_hist: empty(),
            power_hist: empty(),
            disk_now: None,
            cpu_now: None,
            logical: Vec::new(),
            guard: Guard::default(),
        }
    }
}

/// O que se guarda de um sensor. A média é ponderada pelo tempo: a leitura
/// anda mais depressa com a seção aberta, e isso não pode pesar nela.
struct Range {
    low: f32,
    high: f32,
    /// Quando o máximo foi visto (FILETIME).
    high_at: i64,
    last: f32,
    last_at: i64,
    sum: f64,
    seconds: f64,
}

impl Range {
    fn new(value: f32, at: i64) -> Self {
        Self { low: value, high: value, high_at: at, last: value, last_at: at, sum: 0.0, seconds: 0.0 }
    }

    fn add(&mut self, value: f32, at: i64) {
        // Um vão longo (suspensão, disco parado) conta só um minuto.
        let seconds = ((at - self.last_at) as f64 / 1e7).clamp(0.0, 60.0);
        self.sum += self.last as f64 * seconds;
        self.seconds += seconds;
        (self.last, self.last_at) = (value, at);
        self.low = self.low.min(value);
        if value > self.high {
            (self.high, self.high_at) = (value, at);
        }
    }

    fn average(&self) -> f32 {
        if self.seconds > 0.0 { (self.sum / self.seconds) as f32 } else { self.last }
    }
}

fn range_key(device: &str, kind: Kind, name: &str) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    (device, kind, name).hash(&mut hasher);
    hasher.finish()
}

/// A temperatura de uma placa quando só o Windows a informa, sem dizer de onde é.
const CARD: &str = "Placa";

/// Cada número que uma placa de vídeo informa.
fn gpu_readings(adapter: &GpuLive) -> Vec<Reading> {
    let vendor = adapter.vendor.as_ref().filter(|_| !adapter.asleep);
    let source = vendor.map_or("", |v| v.source);
    // O alerta; sem ele, a máxima.
    let limit = adapter.warning.or(adapter.maximum);
    let limits: Vec<String> = [("alerta", adapter.warning), ("máxima", adapter.maximum)].into_iter().filter_map(|(name, value)| Some(format!("{name} {:.0} °C", value?))).collect();
    let main = |name: &str, celsius: f32, source: &str| number(name, Kind::Temperature, celsius, std::iter::once(source.to_string()).chain(limits.clone()).collect::<Vec<_>>().join(" · ")).limited(limit, Alarm::Main);
    let mut out = Vec::new();
    match vendor {
        _ if adapter.asleep => out.push(words("Temperatura", Kind::Temperature, "em repouso", crate::gpu::RESTING)),
        Some(vendor) if !vendor.temperatures.is_empty() => {
            let core = vendor.temperatures.iter().position(|(name, _)| name.starts_with("Núcleo")).unwrap_or(0);
            for (i, (name, celsius)) in vendor.temperatures.iter().enumerate() {
                out.push(if i == core { main(name, *celsius, source) } else { number(*name, Kind::Temperature, *celsius, source) });
            }
        }
        _ if adapter.temperature > 0.0 => out.push(main(CARD, adapter.temperature, "Windows")),
        _ => {}
    }
    if let Some(rpm) = vendor.and_then(|v| v.fan_rpm) {
        out.push(number("Ventoinha", Kind::Fan, rpm, source));
    } else if adapter.fan > 0 {
        out.push(number("Ventoinha", Kind::Fan, adapter.fan as f32, "Windows"));
    }
    if let Some(vendor) = vendor {
        let rest = [
            (Kind::Percent, "Força da ventoinha", vendor.fan_percent),
            (Kind::Power, "Consumo", vendor.power),
            (Kind::Voltage, "Tensão do núcleo", vendor.voltage),
            (Kind::Clock, "Clock do núcleo", vendor.core_clock),
            (Kind::Clock, "Clock da memória", vendor.memory_clock),
            (Kind::Clock, "Clock do vídeo", vendor.video_clock),
        ];
        out.extend(rest.into_iter().filter_map(|(kind, name, value)| Some(number(name, kind, value?, source))));
    }
    // O que a biblioteca não diz (ou não há biblioteca) e o Windows sabe.
    if let Some(volts) = adapter.voltage.filter(|_| vendor.is_none_or(|v| v.voltage.is_none())) {
        out.push(number("Tensão do núcleo", Kind::Voltage, volts, "Windows"));
    }
    if let Some(mhz) = adapter.clock.filter(|_| vendor.is_none_or(|v| v.core_clock.is_none())) {
        out.push(number("Clock do núcleo", Kind::Clock, mhz, "Windows"));
    }
    // O uso, que toda placa tem: o total, a memória e cada motor.
    let share = |name: &str, used: u64, limit: u64| (limit > 0).then(|| number(name, Kind::Percent, (used as f64 * 100.0 / limit as f64).min(100.0) as f32, format!("{} de {}", crate::perf::bytes(used as f64), crate::perf::bytes(limit as f64))));
    out.push(number(if adapter.npu { "Uso da NPU" } else { "Uso da GPU" }, Kind::Percent, adapter.usage, "o motor mais ocupado"));
    if !adapter.integrated {
        out.extend(share("Memória dedicada em uso", adapter.dedicated, adapter.dedicated_limit));
    }
    out.extend(share("Memória compartilhada em uso", adapter.shared, adapter.shared_limit));
    for engine in &adapter.engines {
        out.push(number(format!("Motor {}", engine.name), Kind::Percent, engine.usage, ""));
    }
    if let Some(vendor) = vendor {
        for (name, load) in &vendor.loads {
            out.push(number(*name, Kind::Percent, *load, source));
        }
        for (unit, name, value) in &vendor.more {
            use crate::gpuvendor::Unit;
            let kind = match unit {
                Unit::Mhz => Kind::Clock,
                Unit::Watt => Kind::Power,
                Unit::Volt => Kind::Voltage,
                Unit::Ampere => Kind::Current,
                Unit::Percent => Kind::Percent,
                Unit::Rpm => Kind::Fan,
                Unit::Celsius => Kind::Temperature,
                Unit::Bytes => Kind::Rate,
                Unit::WattHour => Kind::Energy,
                Unit::Total => Kind::Count,
            };
            out.push(number(name.clone(), kind, *value, source));
        }
        out.extend(vendor.words.iter().map(|(name, value)| words(*name, Kind::Health, value.clone(), source)));
        if let Some(state) = vendor.pstate {
            out.push(words("Estado de desempenho", Kind::Health, format!("P{state}"), "P0 é o mais rápido"));
        }
        let held = if vendor.limits.is_empty() { "nada".to_string() } else { vendor.limits.join(", ") };
        out.push(words("Contido agora por", Kind::Health, held, "o que segura o clock da placa neste instante"));
        let seen = restrained(&format!("{:?}|{:?}|{}", adapter.bus, adapter.place(), adapter.name), &vendor.limits);
        out.push(words("Já foi contido por", Kind::Health, with_counts(&[], &seen), ["desde que o programa abriu", COUNTED].join("; ")));
    }
    if adapter.power > 0.0 {
        // 100 % é o limite de energia da placa.
        out.push(number("Consumo em relação ao limite", Kind::Percent, adapter.power, "Windows").limited(Some(100.0), Alarm::Quiet));
    }
    out
}

const CPU_CLOCK: &str = "Frequência média";
const CPU_USE: &str = "Uso do processador";
const CPU_KERNEL: &str = "Tempo privilegiado";
/// O dispositivo de mentira dos processadores lógicos, um por linha.
pub const CORES: &str = "cores";
const CORES_TITLE: &str = "Processadores lógicos";
const MEMORY: &str = "memory";
/// Antes do nome de cada placa de rede.
const NETWORK: &str = "net|";
const SPENT: &str = "Energia gasta";

fn core_name(index: usize) -> String {
    format!("Processador lógico {}", index + 1)
}

pub fn record(tracks: &mut Vec<Track>, now: Vec<(String, String, f32)>) {
    for track in tracks.iter_mut() {
        track.now = None;
    }
    for (key, name, value) in now {
        let index = tracks.iter().position(|t| t.key == key).unwrap_or_else(|| {
            tracks.push(Track { key, name: String::new(), now: None, hist: History::filled(f32::NAN) });
            tracks.len() - 1
        });
        (tracks[index].name, tracks[index].now) = (name, Some(value));
    }
    for track in tracks.iter_mut() {
        // Sem leitura o gráfico mostra um vão, e não um tombo até o zero.
        track.hist.push(track.now.unwrap_or(f32::NAN));
    }
    // O que sumiu fica até o gráfico dele esvaziar.
    tracks.retain(|t| t.now.is_some() || t.hist.max() > 0.0);
}

impl Board {
    /// O que alguém quer a toda hora, mesmo sem nada aberto: a frequência dos
    /// processadores, as taxas das placas de rede, os quadros por segundo e o que sai da
    /// lista de processos.
    pub fn wants(&self) -> (bool, bool, bool, bool) {
        let logging = logging();
        let ruled: Vec<u64> = lock(&RULES).iter().map(|(id, _)| *id).collect();
        let wanted = |of: fn(&str) -> bool| logging || lock(&PICKED).iter().any(|key| of(key)) || (!ruled.is_empty() && self.probes.iter().any(|probe| of(&probe.key) && ruled.contains(&probe.id)));
        (wanted(is_clock), wanted(is_network), wanted(is_frames), wanted(is_listed))
    }

    /// Esquece os sensores externos que a pessoa tirou do cadastro: não estão ausentes, não existem mais.
    pub fn forget_outside(&mut self) {
        let known = crate::outside::keys();
        self.probes.retain(|probe| !probe.key.starts_with(crate::outside::DEVICE) || known.contains(&probe.key));
    }

    /// Uma passada do coletor: `live` e as placas de vídeo a cada tique; o resto,
    /// quando a thread dos sensores publicou leitura nova.
    pub fn sample(&mut self, gpus: &crate::gpu::Meter, live: Vec<Device>) {
        start_reader();
        let now = crate::metrics::filetime_now();
        self.today = day(now);
        for probe in &mut self.probes {
            probe.now = None;
        }
        for device in &live {
            self.take(device, now);
        }
        self.live = live;
        let (mut temperatures, mut powers) = (Vec::new(), Vec::new());
        for (adapter, card) in gpus.all().zip(card_names(gpus)) {
            let (key, class) = (adapter.key(), class_of(adapter));
            for reading in gpu_readings(adapter) {
                if let Value::Number(value) = reading.value {
                    self.note(range_key(&key, reading.kind, &reading.name), value, now);
                    self.probe(&key, class, &card, &adapter.name, &reading);
                    self.guard.judge(&key, &adapter.name, class, None, &reading, now);
                }
            }
            if adapter.temperature > 0.0 {
                temperatures.push((key.clone(), adapter.name.clone(), adapter.temperature));
            }
            if let Some(watts) = adapter.vendor.as_ref().and_then(|v| v.power) {
                powers.push((key, adapter.name.clone(), watts));
            }
        }
        let (mut hottest_disk, mut processor) = (None::<f32>, None);
        self.cpu_now = None;
        if let Some(snapshot) = snapshot() {
            if snapshot.generation != self.generation {
                self.generation = snapshot.generation;
                for device in &snapshot.devices {
                    for reading in &device.readings {
                        if let Value::Number(value) = reading.value {
                            self.note(range_key(&device.key, reading.kind, &reading.name), value, now);
                            // Só leitura nova conta: um pico já passado não
                            // pode render dez segundos de espera.
                            self.guard.judge(&device.key, &device.short, device.class, device.limit, reading, now);
                        }
                    }
                }
            }
            self.logical.clone_from(&snapshot.logical);
            for device in &snapshot.devices {
                for reading in &device.readings {
                    self.probe(&device.key, device.class, &device.title, &device.short, reading);
                }
                if let Some(celsius) = device.temperature {
                    if device.class == Class::Processor {
                        self.cpu_now = Some(celsius);
                    }
                    temperatures.push((device.key.clone(), device.short.clone(), celsius));
                    if device.class == Class::Disk {
                        hottest_disk = Some(hottest_disk.map_or(celsius, |hottest| hottest.max(celsius)));
                    }
                }
                if let Some((state, why)) = device.failure.as_ref().filter(|_| WARN_FAILURE.load(Ordering::Relaxed)) {
                    self.guard.failure(&device.key, state, &device.title, why);
                }
                if let Some(watts) = device.power {
                    // O processador na frente, como na lista.
                    powers.insert(0, (device.key.clone(), device.short.clone(), watts));
                    processor = Some(watts);
                }
            }
        }
        let spenders: Vec<(String, f32)> = powers.iter().map(|(key, _, watts): &(String, String, f32)| (key.clone(), *watts)).collect();
        self.top_now = temperatures.iter().map(|(_, _, celsius)| *celsius).reduce(f32::max);
        self.top_hist.push(self.top_now.unwrap_or(f32::NAN));
        record(&mut self.temperatures, temperatures);
        record(&mut self.powers, powers);
        self.spend(&spenders, now);
        for probe in &mut self.probes {
            probe.hist.push(probe.now.unwrap_or(f32::NAN));
        }
        self.disk_now = hottest_disk;
        self.disk_hist.push(hottest_disk.unwrap_or(f32::NAN));
        self.cpu_hist.push(self.cpu_now.unwrap_or(f32::NAN));
        self.power_hist.push(processor.unwrap_or(f32::NAN));
    }

    /// As leituras de agora de um dispositivo medido a cada tique.
    fn take(&mut self, device: &Device, now: i64) {
        for reading in &device.readings {
            if let Value::Number(value) = reading.value {
                self.note(range_key(&device.key, reading.kind, &reading.name), value, now);
                self.probe(&device.key, device.class, &device.title, &device.short, reading);
                self.guard.judge(&device.key, &device.short, device.class, device.limit, reading, now);
            }
        }
    }

    /// Soma a energia que cada dispositivo gastou desde o tique anterior.
    fn spend(&mut self, powers: &[(String, f32)], now: i64) {
        for (key, watts) in powers {
            let (hours, last) = self.energy.entry(key.clone()).or_insert((0.0, now));
            // Um vão longo (suspensão) não é consumo.
            *hours += *watts as f64 * ((now - *last) as f64 / (3600 * SECOND) as f64).clamp(0.0, 10.0 / 3600.0);
            *last = now;
            let spent = number(SPENT, Kind::Energy, *hours as f32, "desde que o programa abriu, ou desde que os mínimos e máximos foram zerados");
            let Some(known) = self.probes.iter().find(|probe| probe.device == *key) else { continue };
            let device = Device::plain(key.clone(), known.title.clone(), known.short.clone(), known.class, vec![spent]);
            self.take(&device, now);
            match self.live.iter_mut().find(|device| device.key == *key) {
                Some(known) => known.readings.extend(device.readings),
                None => self.live.push(device),
            }
        }
    }

    /// O que o coletor mede de um dispositivo que tem a sua própria lista (as placas de vídeo).
    fn live_of(&self, key: &str) -> &[Reading] {
        self.live.iter().find(|device| device.key == key).map_or(&[], |device| &device.readings)
    }

    /// Anota o valor de agora de um sensor (os que não são números ficam de fora).
    fn probe(&mut self, device: &str, class: Class, title: &str, short: &str, reading: &Reading) {
        let Value::Number(value) = reading.value else { return };
        if !reading.kind.measurable() {
            return;
        }
        let id = rule_id(device, reading.kind, &reading.name);
        let main = reading.kind == Kind::Temperature && reading.alarm == Alarm::Main;
        // A de uma placa de vídeo tem dois nomes: o do fabricante e, sem ele, "Placa".
        let same = |probe: &Probe| main && matches!(class, Class::Gpu | Class::Npu) && probe.main && probe.now.is_none() && probe.device == device && (probe.name == CARD || reading.name == CARD);
        if let Some(at) = self.probes.iter().position(|probe| probe.id == id).or_else(|| self.probes.iter().position(same)) {
            let probe = &mut self.probes[at];
            probe.now = Some(value);
            if probe.name == CARD && probe.id != id {
                (probe.id, probe.key, probe.name) = (id, format!("{device}|{}|{}", reading.kind.label(), reading.name), reading.name.clone());
                self.remember = true;
            }
            // O número do disco e as letras mudam de uma partida para outra.
            if probe.title != title || probe.short != short || probe.main != main || probe.seen != self.today {
                (probe.title, probe.short) = (title.to_string(), short.to_string());
                (probe.main, probe.seen) = (main, self.today);
                self.remember = true;
            }
            return;
        }
        self.remember = true;
        self.probes.push(Probe {
            seen: self.today,
            id,
            key: format!("{device}|{}|{}", reading.kind.label(), reading.name),
            device: device.to_string(),
            title: title.to_string(),
            class,
            short: short.to_string(),
            name: reading.name.clone(),
            kind: reading.kind,
            main,
            now: Some(value),
            hist: History::filled(f32::NAN),
        });
    }

    /// Todos os sensores, com os de cada dispositivo juntos: o título do
    /// dispositivo e o sensor.
    pub fn probes(&self) -> Vec<(&str, &Probe)> {
        let mut devices: Vec<(&str, &str)> = Vec::new();
        // De um disco (o número e as letras mudam), só os que respondem agora têm o
        // título em dia.
        let (here, away): (Vec<&Probe>, Vec<&Probe>) = self.probes.iter().partition(|probe| probe.now.is_some());
        let present: Vec<&str> = here.iter().filter(|probe| probe.class == Class::Disk).map(|probe| probe.device.as_str()).collect();
        for probe in here.iter().chain(away.iter().filter(|probe| !present.contains(&probe.device.as_str()))) {
            match devices.iter_mut().find(|(device, _)| *device == probe.device) {
                // O título completo é o mais longo (a frequência chega sem o modelo).
                Some((_, title)) if title.len() < probe.title.len() => *title = &probe.title,
                Some(_) => {}
                None => devices.push((&probe.device, &probe.title)),
            }
        }
        devices.iter().flat_map(|(device, title)| self.probes.iter().filter(move |probe| probe.device == *device).map(move |probe| (*title, probe))).collect()
    }

    /// Um sensor pela chave dele, ou o que representa um dispositivo
    /// (`DEVICE_PREFIX` + a chave do dispositivo).
    pub fn find(&self, key: &str) -> Option<&Probe> {
        match key.strip_prefix(DEVICE_PREFIX) {
            Some(device) => {
                let own = || self.probes.iter().filter(|probe| probe.device == device && probe.kind == Kind::Temperature);
                own().find(|probe| probe.main).or_else(|| own().next())
            }
            None => self.probes.iter().find(|probe| probe.key == key).or_else(|| {
                // Os pentes já ficaram com a placa-mãe.
                if let Some(rest) = key.strip_prefix("board|").filter(|rest| rest.contains("Pente de memória")) {
                    return self.probes.iter().find(|probe| probe.key.strip_prefix(MEMORY).and_then(|own| own.strip_prefix('|')) == Some(rest));
                }
                let card = key.strip_suffix(CARD)?.strip_suffix("|Temperatura|").filter(|device| device.starts_with("gpu|"))?;
                self.probes.iter().find(|probe| probe.main && probe.device == card)
            }),
        }
    }

    /// Os sensores que já responderam alguma vez neste computador, para que um
    /// que ainda não respondeu (um disco parado, um driver que demora) continue
    /// nas listas, no lugar dele, em vez de sumir.
    pub fn recall(&mut self, file: PathBuf) {
        let today = day(crate::metrics::filetime_now());
        for line in std::fs::read_to_string(&file).unwrap_or_default().lines() {
            if let Some(probe) = Probe::parse(line).filter(|probe| today.saturating_sub(probe.seen) <= FORGET_DAYS)
                && !self.probes.iter().any(|known| known.id == probe.id)
            {
                self.probes.push(probe);
            }
        }
        self.file = Some(file);
    }

    /// Grava os sensores conhecidos, se mudaram: no máximo uma vez por minuto,
    /// ou já com `force`.
    pub fn keep_known(&mut self, force: bool) {
        if !self.remember || (!force && self.kept.is_some_and(|at| at.elapsed().as_secs() < 60)) {
            return;
        }
        let Some(file) = &self.file else { return };
        let text: String = self.probes.iter().map(|probe| probe.line() + "\n").collect();
        // Grava ao lado e troca: uma queda no meio não estraga o arquivo.
        let temporary = file.with_extension("tmp");
        self.remember = !(std::fs::write(&temporary, text).is_ok() && std::fs::rename(&temporary, file).is_ok());
        self.kept = Some(Instant::now());
    }

    fn note(&mut self, key: u64, value: f32, at: i64) {
        self.ranges.entry(key).and_modify(|range| range.add(value, at)).or_insert_with(|| Range::new(value, at));
    }

    /// Os avisos que ainda não foram mostrados.
    pub fn take_alerts(&mut self) -> Vec<Alert> {
        std::mem::take(&mut self.guard.pending)
    }

    /// Recomeça os mínimos e máximos a partir de agora.
    pub fn reset_ranges(&mut self) {
        self.ranges.clear();
        self.energy.clear();
        lock(&RESTRAINTS).values_mut().for_each(|one| *one = Restraint::default());
        // O retrato atual conta de novo, para as colunas não ficarem vazias.
        self.generation = 0;
    }

    /// `today`: a data de hoje como `local_time` a escreve.
    fn row(&self, device: &str, class: Class, fallback: Option<f32>, group: usize, reading: &Reading, today: &str) -> Row {
        let kind = reading.kind;
        let id = rule_id(device, kind, &reading.name);
        let (maker, own, alarm, detail) = match reading.value {
            Value::Number(value) => {
                let limits = limits_for(id, class, fallback, reading);
                let passed = limits.iter().any(|limit| limit.passed(value));
                let detail = if passed { [PASSED, &reading.detail].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ") } else { reading.detail.clone() };
                // O valor escolhido para este sensor ou, nas Opções, para os do tipo dele.
                let own: Vec<String> = limits.iter().filter(|limit| limit.origin == Origin::User).map(|limit| limit.value_text(kind)).collect();
                (reading.limit.map_or(String::new(), |limit| kind.text(limit)), own.join("; "), limits.iter().map(|limit| limit.text(kind)).collect::<Vec<_>>().join("; "), detail)
            }
            Value::Text(_) => (String::new(), String::new(), String::new(), reading.detail.clone()),
        };
        let [now, low, average, high, at] = match &reading.value {
            Value::Number(value) => match self.ranges.get(&range_key(device, kind, &reading.name)) {
                Some(range) => [kind.text(*value), kind.text(range.low), kind.text(range.average()), kind.text(range.high), moment(range.high_at, today)],
                None => [kind.text(*value), kind.text(*value), kind.text(*value), kind.text(*value), String::new()],
            },
            // Sem número só por agora (nada pedido ao disco): o já visto fica.
            Value::Text(text) if let Some(range) = self.ranges.get(&range_key(device, kind, &reading.name)) => {
                [text.clone(), kind.text(range.low), kind.text(range.average()), kind.text(range.high), moment(range.high_at, today)]
            }
            Value::Text(text) => [text.clone(), String::new(), String::new(), String::new(), String::new()],
        };
        let key = format!("{device}|{}|{}", kind.label(), reading.name);
        let shown = if lock(&IN_POPUP).contains(&key) { "Sim" } else { "" }.to_string();
        Row {
            key,
            cells: vec![shown_name(device, &reading.name).to_string(), now, low, average, high, at, shown, maker, own, alarm, kind.label().to_string(), detail],
            icon: String::new(),
            group,
        }
    }
}

/// A hora de um instante; com a data na frente se não foi hoje.
fn moment(at: i64, today: &str) -> String {
    let text = crate::process::local_time(at);
    match text.split_once(' ') {
        Some((date, time)) if today.starts_with(date) => time.to_string(),
        Some((date, time)) => format!("{} {}", date.get(..5).unwrap_or(date), time.get(..5).unwrap_or(time)),
        None => text,
    }
}

// --- Avisos -----------------------------------------------------------------------------------------------------------

/// Avisar quando um disco esquenta: 0 = não, 1 = no limite dele, ou um valor em °C.
static DISK_LIMIT: AtomicU32 = AtomicU32::new(1);
/// Avisar quando a placa de vídeo ou o processador esquenta: como no disco.
static GPU_LIMIT: AtomicU32 = AtomicU32::new(90);
static CPU_LIMIT: AtomicU32 = AtomicU32::new(1);
/// Com um valor escolhido, avisar também no limite do fabricante.
static BOTH: AtomicBool = AtomicBool::new(false);
/// Os outros sensores que trazem limite do fabricante avisam nele.
static MAKER_REST: AtomicBool = AtomicBool::new(true);
/// Avisar quando um disco prevê falha.
static WARN_FAILURE: AtomicBool = AtomicBool::new(true);
/// Ler também HDs de pratos e discos externos sem ninguém olhando.
static GUARD_ALL: AtomicBool = AtomicBool::new(false);

pub const DISK_LIMIT_KEY: &str = "alert.disk";
pub const GPU_LIMIT_KEY: &str = "alert.gpu";
pub const CPU_LIMIT_KEY: &str = "alert.cpu";
pub const BOTH_KEY: &str = "alert.both";
pub const MAKER_REST_KEY: &str = "alert.maker";
pub const FAILURE_KEY: &str = "alert.failure";
pub const GUARD_KEY: &str = "alert.all_disks";
pub const LOG_KEY: &str = "sensors.log";
pub const LOG_EVERY_KEY: &str = "sensors.log_every";

/// As escolhas da aba "Sensores" das Opções.
#[derive(Clone, Copy, PartialEq)]
pub struct Watch {
    pub disk: u32,
    pub gpu: u32,
    pub cpu: u32,
    pub both: bool,
    pub maker_rest: bool,
    pub failure: bool,
    pub all_disks: bool,
}

pub fn watch_settings() -> Watch {
    Watch {
        disk: DISK_LIMIT.load(Ordering::Relaxed),
        gpu: GPU_LIMIT.load(Ordering::Relaxed),
        cpu: CPU_LIMIT.load(Ordering::Relaxed),
        both: BOTH.load(Ordering::Relaxed),
        maker_rest: MAKER_REST.load(Ordering::Relaxed),
        failure: WARN_FAILURE.load(Ordering::Relaxed),
        all_disks: GUARD_ALL.load(Ordering::Relaxed),
    }
}

pub fn set_watch_settings(watch: Watch) {
    DISK_LIMIT.store(watch.disk, Ordering::Relaxed);
    GPU_LIMIT.store(watch.gpu, Ordering::Relaxed);
    CPU_LIMIT.store(watch.cpu, Ordering::Relaxed);
    BOTH.store(watch.both, Ordering::Relaxed);
    MAKER_REST.store(watch.maker_rest, Ordering::Relaxed);
    WARN_FAILURE.store(watch.failure, Ordering::Relaxed);
    GUARD_ALL.store(watch.all_disks, Ordering::Relaxed);
}

// --- O limite de cada sensor ---

/// Aparece nos detalhes de um sensor que passou de um limite que avisa.
const PASSED: &str = "fora do limite";

/// O que o usuário escolheu para um sensor, no lugar do que vale para todos.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rule {
    /// Avisar no limite do fabricante.
    pub maker: bool,
    /// Avisar deste valor para baixo e deste para cima.
    pub low: Option<f32>,
    pub high: Option<f32>,
}

/// Mais o número do sensor, em hexadecimal: "fabricante;mínimo;máximo".
const RULE_PREFIX: &str = "limit.";

impl Rule {
    fn write(&self) -> String {
        let number = |value: Option<f32>| value.map_or(String::new(), |v| v.to_string());
        format!("{};{};{}", self.maker as u8, number(self.low), number(self.high))
    }

    fn read(text: &str) -> Option<Self> {
        let mut parts = text.split(';');
        let maker = parts.next()? == "1";
        let mut number = || Some(parts.next()?.trim().parse::<f32>().ok().filter(|v| v.is_finite()));
        Some(Self { maker, low: number()?, high: number()? })
    }
}

static RULES: Mutex<Vec<(u64, Rule)>> = Mutex::new(Vec::new());

/// O número de um sensor: igual em toda execução (FNV-1a do dispositivo, do
/// tipo e do nome, como na chave da linha).
fn rule_id(device: &str, kind: Kind, name: &str) -> u64 {
    row_id([device, "|", kind.label(), "|", name])
}

fn row_id<'a>(parts: impl IntoIterator<Item = &'a str>) -> u64 {
    parts.into_iter().flat_map(str::bytes).fold(0xCBF2_9CE4_8422_2325, |hash, byte| (hash ^ byte as u64).wrapping_mul(0x0000_0100_0000_01B3))
}

/// Onde fica gravado o limite de um sensor.
pub fn rule_key(key: &str) -> String {
    format!("{RULE_PREFIX}{:016x}", row_id([key]))
}

/// O arquivo dos sensores conhecidos, ao lado das configurações.
pub const KNOWN_FILE: &str = "sensors.txt";

/// As placas de rede já foram gravadas pelo nome, que a pessoa troca, e as baterias pelo número
/// de ordem: passa o que foi escolhido (ícone, popup, gráficos, limites) para o que não muda.
pub fn migrate(store: &mut crate::settings::Store) {
    let file = store.dir().map(|dir| dir.join(KNOWN_FILE));
    let known = file.as_ref().and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
    let old = |text: &str, prefix: &str, other: fn(char) -> bool| text.match_indices(prefix).any(|(at, _)| text[at + prefix.len()..].starts_with(other));
    let any = |prefix: &str, other: fn(char) -> bool| old(&known, prefix, other) || store.with_prefix("").any(|(_, value)| old(value, prefix, other));
    let mut renames = Vec::new();
    if any(NETWORK, |c| c != '{') {
        renames.extend(crate::netinfo::names().into_iter().map(|(name, guid)| (format!("{NETWORK}{name}"), format!("{NETWORK}{guid}"))));
    }
    if any("battery", |c| c.is_ascii_digit()) {
        renames.extend(batteries().into_iter().enumerate().map(|(index, device)| (format!("battery{index}"), device.key)));
    }
    renames.retain(|(old, new)| old != new);
    if renames.is_empty() {
        return;
    }
    store.rewrite(|value| renamed(value, &renames));
    let (known, moved) = renamed_known(&known, &renames);
    for (old, new) in moved {
        let (old, new) = (format!("{RULE_PREFIX}{old:016x}"), format!("{RULE_PREFIX}{new:016x}"));
        if let Some(rule) = store.get(&old).map(str::to_string) {
            store.remove(&old);
            store.set(&new, rule);
        }
    }
    if let Some(file) = file.filter(|_| !known.is_empty()) {
        let _ = std::fs::write(file, known);
    }
    store.save();
}

/// Troca as chaves dos dispositivos num valor gravado: a de um sensor segue com "|", e a do
/// próprio dispositivo vem depois de `DEVICE_PREFIX`.
fn renamed(value: &str, renames: &[(String, String)]) -> Option<String> {
    let mut out = value.to_string();
    for (old, new) in renames {
        out = out.replace(&format!("{old}|"), &format!("{new}|"));
        let whole = format!("{DEVICE_PREFIX}{old}");
        if out == whole {
            out = format!("{DEVICE_PREFIX}{new}");
        }
    }
    (out != value).then_some(out)
}

/// O arquivo dos sensores conhecidos com os dispositivos novos, e o número que cada sensor
/// tinha e passa a ter: é por ele que o limite de cada um foi gravado.
fn renamed_known(text: &str, renames: &[(String, String)]) -> (String, Vec<(u64, u64)>) {
    let mut moved = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let found = Probe::parse(line).and_then(|probe| Some((renames.iter().find(|(old, _)| *old == probe.device)?.1.clone(), probe)));
        let Some((new, mut probe)) = found else {
            lines.push(line.to_string());
            continue;
        };
        let id = rule_id(&new, probe.kind, &probe.name);
        moved.push((probe.id, id));
        probe.device = new;
        lines.push(probe.line());
    }
    (lines.iter().map(|line| format!("{line}\n")).collect(), moved)
}

/// Lê as regras gravadas.
pub fn load_rules(store: &crate::settings::Store) {
    let mut rules: Vec<(u64, Rule)> = store.with_prefix(RULE_PREFIX).filter_map(|(id, text)| Some((u64::from_str_radix(id, 16).ok()?, Rule::read(text)?))).collect();
    // Os pentes de memória já ficaram com a placa-mãe: o limite deles vem junto.
    for name in (0..16).map(crate::kernel::module_name) {
        let id = |device: &str| rule_id(device, Kind::Temperature, &name);
        if let Some(rule) = rules.iter().find(|(known, _)| *known == id("board")).map(|(_, rule)| *rule).filter(|_| !rules.iter().any(|(known, _)| *known == id(MEMORY))) {
            rules.push((id(MEMORY), rule));
        }
    }
    *lock(&RULES) = rules;
}

/// Troca a regra do sensor da linha `key`; `None` = volta ao padrão.
pub fn set_rule(store: &mut crate::settings::Store, key: &str, rule: Option<Rule>) {
    let id = row_id([key]);
    let mut rules = lock(&RULES);
    rules.retain(|(known, _)| *known != id);
    let name = format!("{RULE_PREFIX}{id:016x}");
    match rule {
        Some(rule) => {
            rules.push((id, rule));
            store.set(&name, rule.write());
        }
        None => store.remove(&name),
    }
}

/// Um limite em vigor num sensor.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Limit {
    value: f32,
    /// Avisa quando fica abaixo, e não acima.
    below: bool,
    origin: Origin,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Origin {
    Maker,
    /// Um que serve para a maioria: o fabricante não informou.
    Usual,
    User,
}

impl Limit {
    fn passed(&self, value: f32) -> bool {
        if self.below { value <= self.value } else { value >= self.value }
    }

    fn origin(&self) -> &'static str {
        match self.origin {
            Origin::Maker => "do fabricante",
            Origin::Usual => "usual",
            Origin::User => "seu",
        }
    }

    fn text(&self, kind: Kind) -> String {
        format!("{} ({})", self.value_text(kind), self.origin().trim_start_matches("do "))
    }

    fn value_text(&self, kind: Kind) -> String {
        format!("{} {}", if self.below { "≤" } else { "≥" }, kind.text(self.value))
    }
}

/// Os limites que avisam num sensor: os da regra dele ou os das Opções.
fn limits_for(id: u64, class: Class, fallback: Option<f32>, reading: &Reading) -> Vec<Limit> {
    let above = |value: Option<f32>, origin: Origin| value.map(|value| Limit { value, below: false, origin });
    let maker = above(reading.limit, Origin::Maker);
    if let Some((_, rule)) = lock(&RULES).iter().find(|(known, _)| *known == id) {
        let low = rule.low.map(|value| Limit { value, below: true, origin: Origin::User });
        return maker.filter(|_| rule.maker).into_iter().chain(above(rule.high, Origin::User)).chain(low).collect();
    }
    let chosen = match (reading.alarm, class) {
        (Alarm::Quiet, _) => return Vec::new(),
        (Alarm::Maker, _) => return maker.filter(|_| MAKER_REST.load(Ordering::Relaxed)).into_iter().collect(),
        (Alarm::Main, Class::Disk) => &DISK_LIMIT,
        (Alarm::Main, Class::Gpu) => &GPU_LIMIT,
        (Alarm::Main, _) => &CPU_LIMIT,
    };
    match chosen.load(Ordering::Relaxed) {
        0 => Vec::new(),
        1 => maker.or(above(fallback, Origin::Usual)).into_iter().collect(),
        value => above(Some(value as f32), Origin::User).into_iter().chain(maker.filter(|_| BOTH.load(Ordering::Relaxed))).collect(),
    }
}

/// Um sensor escolhido na lista, para a caixa dos limites.
pub struct Target {
    pub key: String,
    pub title: String,
    pub unit: &'static str,
    /// O valor de agora e o limite do fabricante, já em texto.
    pub now: String,
    pub maker: Option<String>,
    /// O que vale hoje, venha da regra do sensor ou das Opções.
    pub rule: Rule,
    pub custom: bool,
    /// Números sem casas e com ponto de milhar (rotação e frequência).
    pub whole: bool,
    /// Quanto vale, no limite guardado, uma unidade de `unit`.
    pub scale: f32,
}

/// O sensor da linha `key`, se ele mede alguma coisa.
pub fn target(m: &Metrics, key: &str) -> Option<Target> {
    let mut found = None;
    each_reading(m, |device, name, class, fallback, reading| {
        let Value::Number(value) = reading.value else { return };
        if found.is_some() || format!("{device}|{}|{}", reading.kind.label(), reading.name) != key {
            return;
        }
        let kind = reading.kind;
        let id = row_id([key]);
        let limits = limits_for(id, class, fallback, reading);
        // A regra própria como foi gravada, mesmo com o fabricante calado.
        let own = lock(&RULES).iter().find(|(known, _)| *known == id).map(|(_, rule)| *rule);
        let pick = |below: bool| limits.iter().find(|limit| limit.below == below && limit.origin != Origin::Maker).map(|limit| limit.value);
        found = Some(Target {
            key: key.to_string(),
            title: format!("{} — {name}", shown_name(device, &reading.name)),
            unit: kind.unit(),
            now: kind.text(value),
            maker: reading.limit.map(|limit| kind.text(limit)),
            rule: own.unwrap_or(Rule { maker: limits.iter().any(|limit| limit.origin == Origin::Maker), low: pick(true), high: pick(false) }),
            custom: own.is_some(),
            whole: matches!(kind, Kind::Fan | Kind::Clock | Kind::Light | Kind::Activity | Kind::Count),
            scale: kind.scale(),
        });
    });
    found
}

/// O que faz cada sensor avisar hoje, pela chave dele ("≥ 90 °C (seu)").
pub fn limit_texts(m: &Metrics) -> HashMap<String, String> {
    let mut found = HashMap::new();
    each_reading(m, |device, _, class, fallback, reading| {
        let limits = limits_for(rule_id(device, reading.kind, &reading.name), class, fallback, reading);
        if !limits.is_empty() {
            let texts: Vec<String> = limits.iter().map(|limit| limit.text(reading.kind)).collect();
            found.insert(format!("{device}|{}|{}", reading.kind.label(), reading.name), texts.join("; "));
        }
    });
    found
}

/// Passa por todas as leituras de agora: a chave e o nome do dispositivo, a
/// classe, o limite usual e a leitura.
fn each_reading(m: &Metrics, mut each: impl FnMut(&str, &str, Class, Option<f32>, &Reading)) {
    for adapter in m.gpus.all() {
        let key = adapter.key();
        gpu_readings(adapter).iter().chain(m.sensors.live_of(&key)).for_each(|reading| each(&key, &adapter.name, class_of(adapter), None, reading));
    }
    for device in devices(m) {
        device.readings.iter().for_each(|reading| each(&device.key, &device.short, device.class, device.limit, reading));
    }
}

/// Os dispositivos de agora, na ordem da árvore, com o que a thread leu e o que o
/// coletor mede. As placas de vídeo ficam de fora: quem as lê é `gpu`.
fn devices(m: &Metrics) -> Vec<Device> {
    let mut list = snapshot().map_or(Vec::new(), |snapshot| snapshot.devices.clone());
    for live in m.sensors.live.iter().filter(|live| !matches!(live.class, Class::Gpu | Class::Npu)) {
        match list.iter_mut().find(|device| device.key == live.key) {
            // O uso na frente; a energia gasta, junto do consumo.
            Some(device) => {
                let (spent, rest): (Vec<_>, Vec<_>) = live.readings.iter().cloned().partition(|reading| reading.kind == Kind::Energy);
                device.readings.splice(0..0, rest);
                device.readings.extend(spent);
            }
            None => list.push(live.clone()),
        }
    }
    // Os processadores lógicos ficam com o processador.
    let title = list.iter().find(|device| device.key == "cpu").map(|device| device.title.clone());
    if let (Some(title), Some(cores)) = (title, list.iter_mut().find(|device| device.key == CORES)) {
        cores.title = title;
    }
    list.sort_by_key(|device| device.class as usize);
    list
}

/// Um número como o usuário o escreve: vírgula decimal e, nos inteiros
/// grandes, ponto de milhar.
pub fn parse_number(text: &str, whole: bool) -> Option<f32> {
    let text = text.trim();
    let text = if whole || text.contains(',') { text.replace('.', "").replace(',', ".") } else { text.to_string() };
    text.parse::<f32>().ok().filter(|value| value.is_finite() && value.abs() < 1e7)
}

pub fn write_number(value: f32) -> String {
    value.to_string().replace('.', ",")
}

/// Um aviso para a bandeja e para o Histórico.
#[derive(Debug, PartialEq)]
pub struct Alert {
    pub title: String,
    pub text: String,
}

#[derive(Default)]
struct Heat {
    /// Desde quando está no limite ou além dele (FILETIME).
    since: Option<i64>,
    /// Já se avisou desta vez.
    told: bool,
    told_at: Option<i64>,
}

/// Quem decide a hora de avisar.
#[derive(Default)]
struct Guard {
    /// Por sensor e por limite.
    heats: HashMap<(u64, bool, bool), Heat>,
    failures: std::collections::HashSet<String>,
    pending: Vec<Alert>,
}

const SECOND: i64 = 10_000_000;

impl Guard {
    /// Confronta uma leitura com os limites em vigor nela.
    fn judge(&mut self, device: &str, name: &str, class: Class, fallback: Option<f32>, reading: &Reading, now: i64) {
        let Value::Number(value) = reading.value else { return };
        let id = rule_id(device, reading.kind, &reading.name);
        for limit in limits_for(id, class, fallback, reading) {
            if self.crossed(id, limit, reading.kind, value, now) {
                let title = match (reading.alarm, class, limit.below) {
                    (Alarm::Main, Class::Disk, false) => "Disco quente",
                    (Alarm::Main, Class::Gpu, false) => "Placa de vídeo quente",
                    (Alarm::Main, Class::Npu, false) => "NPU quente",
                    (Alarm::Main, _, false) => "Processador quente",
                    (_, _, false) => "Sensor acima do limite",
                    (_, _, true) if reading.kind == Kind::Fan && value < 1.0 => "Ventoinha parada",
                    (_, _, true) => "Sensor abaixo do limite",
                };
                let what = if reading.alarm == Alarm::Main { name.to_string() } else { format!("{name}, {}", shown_name(device, &reading.name)) };
                self.pending.push(Alert { title: title.to_string(), text: format!("{what}: {} (limite {}: {})", reading.kind.text(value), limit.origin(), reading.kind.text(limit.value)) });
            }
        }
    }

    /// Hora de avisar? Só se durar dez segundos; de novo, só depois de voltar
    /// com folga (cinco graus, ou 5 % do limite), e no máximo uma vez a cada
    /// meia hora por limite.
    fn crossed(&mut self, id: u64, limit: Limit, kind: Kind, value: f32, now: i64) -> bool {
        let heat = self.heats.entry((id, limit.below, limit.origin == Origin::Maker)).or_default();
        if !limit.passed(value) {
            heat.since = None;
            let slack = if kind == Kind::Temperature || kind.percent() { 5.0 } else { limit.value.abs() * 0.05 };
            if (value - limit.value).abs() >= slack {
                heat.told = false;
            }
            return false;
        }
        let since = *heat.since.get_or_insert(now);
        let rested = heat.told_at.is_none_or(|at| now - at >= 1800 * SECOND);
        if heat.told || !rested || now - since < 10 * SECOND {
            return false;
        }
        (heat.told, heat.told_at) = (true, Some(now));
        true
    }

    /// Uma vez por disco e por estado, a cada vez que o programa abre.
    fn failure(&mut self, key: &str, state: &str, name: &str, why: &str) {
        if self.failures.insert(format!("{key}|{state}")) {
            let title = if state == FAILING { "Disco prestes a falhar" } else { "Disco em alerta" };
            self.pending.push(Alert { title: title.to_string(), text: format!("{name}\n{why}") });
        }
    }
}

// --- Gravação em arquivo --------------------------------------------------------------------------------------------------

/// As leituras gravadas, ao lado das configurações.
pub const LOG_FILE: &str = "sensors.csv";

struct Log {
    file: std::fs::File,
    every: i64,
    last: i64,
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

/// Liga (com o arquivo e o intervalo em segundos) ou desliga a gravação.
pub fn set_log(target: Option<(&std::path::Path, u32)>) -> std::io::Result<()> {
    use std::io::Write;
    let opened = match target {
        Some((path, seconds)) => {
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
            if file.metadata()?.len() == 0 {
                // A marca do início diz às planilhas que o texto é UTF-8.
                file.write_all("\u{FEFF}Data e hora;Dispositivo;Sensor;Tipo;Valor;Unidade\r\n".as_bytes())?;
            }
            Some(Log { file, every: seconds.max(1) as i64 * SECOND, last: 0 })
        }
        None => None,
    };
    *LOG.lock().unwrap_or_else(|poison| poison.into_inner()) = opened;
    Ok(())
}

pub fn logging() -> bool {
    LOG.lock().is_ok_and(|log| log.is_some())
}

/// Uma linha do arquivo. Ponto e vírgula e vírgula decimal, como as planilhas
/// em português esperam.
fn log_line(at: &str, device: &str, name: &str, kind: Kind, value: f32) -> String {
    let clean = |text: &str| text.replace([';', '"', '\r', '\n'], " ");
    let value = format!("{:.3}", value / kind.scale());
    let value = value.trim_end_matches('0').trim_end_matches('.').replace('.', ",");
    format!("{at};{};{};{};{value};{}\r\n", clean(device), clean(name), kind.label(), kind.unit())
}

/// Grava as leituras de agora, se está na hora.
pub fn log(m: &Metrics) {
    use std::io::Write;
    let mut guard = LOG.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(log) = guard.as_mut() else { return };
    let now = crate::metrics::filetime_now();
    if (now - log.last).abs() < log.every {
        return;
    }
    let at = crate::process::local_time(now);
    let mut text = String::new();
    let mut add = |key: &str, title: &str, reading: &Reading| {
        if let Value::Number(value) = reading.value {
            text.push_str(&log_line(&at, title, shown_name(key, &reading.name), reading.kind, value));
        }
    };
    for device in devices(m) {
        device.readings.iter().for_each(|reading| add(&device.key, &device.title, reading));
    }
    for (adapter, name) in m.gpus.all().zip(card_names(&m.gpus)) {
        gpu_readings(adapter).iter().chain(m.sensors.live_of(&adapter.key())).for_each(|reading| add(&adapter.key(), &name, reading));
    }
    if text.is_empty() {
        return;
    }
    log.last = now;
    // Falha de disco não derruba o programa: a gravação é desligada.
    if log.file.write_all(text.as_bytes()).is_err() {
        *guard = None;
    }
}

// --- A seção -------------------------------------------------------------------------------------------------------

/// Um sensor que oscila (e não um dado que muda devagar, um fixo ou uma ausência).
pub fn measuring(row: &Row) -> bool {
    measures(&row.cells) && !row.cells.get(CELL_KIND).is_some_and(|kind| BRANCHES.iter().any(|(known, _)| known.slow() && known.label() == kind))
}

/// As colunas do popup, do limite do usuário, do aviso em vigor e do tipo.
pub const CELL_POPUP: usize = 6;
pub const CELL_LIMIT: usize = 8;
const CELL_ALARM: usize = 9;
pub const CELL_KIND: usize = 10;

/// Tem linha própria no popup?
pub fn in_popup(row: &Row) -> bool {
    row.cells.get(CELL_POPUP).is_some_and(|shown| !shown.is_empty())
}

/// O mesmo, com as células de uma linha copiada: só estes têm limites.
pub fn measures(cells: &[String]) -> bool {
    cells.get(2).is_some_and(|low| !low.is_empty())
}

/// Os tipos de medida, na ordem em que aparecem na árvore, e o nome de cada ramo.
const BRANCHES: [(Kind, &str); 39] = [
    (Kind::Frames, "Quadros"),
    (Kind::Temperature, "Temperaturas"),
    (Kind::Fan, "Ventoinhas"),
    (Kind::Power, "Consumo"),
    (Kind::Energy, "Energia"),
    (Kind::Voltage, "Tensões"),
    (Kind::Current, "Corrente"),
    (Kind::Clock, "Frequências"),
    (Kind::Percent, "Uso"),
    (Kind::Share, "Porcentagens"),
    (Kind::Rate, "Velocidade"),
    (Kind::Traffic, "Tráfego"),
    (Kind::Data, "Dados"),
    (Kind::Flow, "Vazão"),
    (Kind::Time, "Tempo de resposta"),
    (Kind::Activity, "Atividade"),
    (Kind::Signal, "Sinal"),
    (Kind::Span, "Duração"),
    (Kind::Light, "Luminosidade"),
    (Kind::Humidity, "Umidade"),
    (Kind::Pressure, "Pressão"),
    (Kind::Rain, "Chuva"),
    (Kind::Wind, "Vento"),
    (Kind::Angle, "Direção"),
    (Kind::Dust, "Partículas"),
    (Kind::Gas, "Gás"),
    (Kind::Noise, "Ruído"),
    (Kind::Distance, "Distância"),
    (Kind::Weight, "Peso"),
    (Kind::Volume, "Volume"),
    (Kind::Plain, "Números"),
    (Kind::Switch, "Liga e desliga"),
    (Kind::State, "Estado"),
    (Kind::Motion, "Movimento"),
    // O que se conta e o que se diz da saúde ficam no mesmo ramo.
    (Kind::Health, HEALTH_BRANCH),
    (Kind::Life, HEALTH_BRANCH),
    (Kind::Count, HEALTH_BRANCH),
    (Kind::Smart, "SMART"),
    (Kind::Device, "Dispositivo"),
];

const HEALTH_BRANCH: &str = "Saúde";

/// O ramo de um tipo de medida: a posição entre os ramos e o nome.
pub fn kind_branch(kind: Kind) -> (usize, &'static str) {
    let name = BRANCHES.iter().find(|(known, _)| *known == kind).map_or("", |(_, name)| *name);
    (BRANCHES.iter().position(|(_, known)| *known == name).unwrap_or(BRANCHES.len()), name)
}

/// As categorias que juntam os dispositivos de que pode haver vários.
pub const GATHERED: [&str; 8] = ["Placas de vídeo", "Discos", "Baterias", "Placas de rede", "Refrigeração e fontes", "Telas", "NPU", "Sensores externos"];

/// O caminho de um dispositivo na árvore: os que podem ser vários ficam juntos,
/// sob o nome do que são. `title` é o nome dele.
pub fn device_path(class: Class, title: &str) -> Vec<&str> {
    match class {
        Class::Gpu => vec![GATHERED[0], title],
        Class::Disk => vec![GATHERED[1], title],
        Class::Network => vec![GATHERED[3], title],
        Class::Cooling => vec![GATHERED[4], title],
        Class::Screen => vec![GATHERED[5], title],
        Class::Npu => vec![GATHERED[6], title],
        Class::Outside => vec![GATHERED[7], title],
        // Com uma só, o título não leva número, e ela não precisa de um nó a mais.
        Class::Battery if title != "Bateria" => vec![GATHERED[2], title],
        _ => vec![title],
    }
}

/// O ramo da árvore em que o sensor fica, dentro do dispositivo.
pub fn branch(row: &Row) -> Option<(usize, String)> {
    let kind = row.cells.get(CELL_KIND)?;
    let (position, name) = kind_branch(BRANCHES.iter().find(|(known, _)| known.label() == kind)?.0);
    Some((position, name.to_string()))
}

/// As medidas de que esta é uma parte, pela chave (veja `sections::whole`). O
/// consumo da memória não está no do processador, e a tensão não tem um todo.
pub fn whole(row: &Row) -> Vec<String> {
    let mut parts = row.key.rsplitn(3, '|');
    let (Some(name), Some(label), Some(device)) = (parts.next(), parts.next(), parts.next()) else { return Vec::new() };
    let Some((kind, _)) = BRANCHES.iter().find(|(kind, _)| kind.label() == label) else { return Vec::new() };
    if device == CORES {
        let above = if *kind != Kind::Clock { CPU_USE } else if name.ends_with(live::EACH_EFFECTIVE) { live::EFFECTIVE } else { CPU_CLOCK };
        return vec![format!("cpu|{label}|{above}")];
    }
    // "Núcleos (2)" é do segundo processador.
    let (base, which) = name.find(" (").map_or((name, ""), |at| name.split_at(at));
    let core = base.starts_with("Núcleo ");
    let above: &[&str] = match kind {
        Kind::Temperature if core || base.starts_with("Bloco ") => &["Processador"],
        Kind::Temperature if base.starts_with("Sensor ") => &["Disco"],
        Kind::Power if core => &["Núcleos", "Processador inteiro"],
        Kind::Power if matches!(base, "Núcleos" | "Gráficos integrados") => &["Processador inteiro"],
        Kind::Percent if matches!(base, "Carga em leituras" | "Carga em gravações") => &["Carga"],
        Kind::Percent if base == CPU_KERNEL => &[CPU_USE],
        Kind::Percent if matches!(base, "Tempo em DPC" | "Tempo em interrupções") => &[CPU_KERNEL, CPU_USE],
        Kind::Time if matches!(base, "Tempo por leitura" | "Tempo por gravação") => &["Tempo por operação"],
        _ => &[],
    };
    above.iter().map(|name| format!("{device}|{label}|{name}{which}")).collect()
}

/// Um sensor que passou de um limite que avisa.
pub fn past_limit(row: &Row) -> bool {
    row.cells.last().is_some_and(|detail| detail.starts_with(PASSED))
}

/// Um sensor com algum aviso ligado.
pub fn guarded(row: &Row) -> bool {
    row.cells.get(CELL_ALARM).is_some_and(|alarm| !alarm.is_empty())
}

/// O nome de cada placa de vídeo e de cada NPU; o de placas iguais leva um número.
fn card_names(gpus: &crate::gpu::Meter) -> Vec<String> {
    crate::sections::tell_apart(gpus.all().map(|adapter| adapter.name.clone()).collect())
}

fn class_of(adapter: &GpuLive) -> Class {
    if adapter.npu { Class::Npu } else { Class::Gpu }
}

pub fn section(m: &Metrics) -> Data {
    watch();
    crate::frames::show();
    let mut data = Data::default();
    let today = crate::process::local_time(crate::metrics::filetime_now());
    if snapshot().is_none() {
        data.pending = true;
        return data;
    }
    let all = devices(m);
    let push = |data: &mut Data, device: &Device| {
        let group = data.group(device.title.as_str(), &device_path(device.class, &device.title));
        data.rows.extend(device.readings.iter().map(|reading| m.sensors.row(&device.key, device.class, device.limit, group, reading, &today)));
    };
    let before = |device: &&Device| (device.class as usize) < Class::Gpu as usize;
    all.iter().filter(before).for_each(|device| push(&mut data, device));
    for (adapter, name) in m.gpus.all().zip(card_names(&m.gpus)) {
        let class = class_of(adapter);
        let group = data.group(if adapter.npu { format!("NPU — {name}") } else { format!("Placa de vídeo — {name}") }, &device_path(class, &name));
        let key = adapter.key();
        let count = data.rows.len();
        data.rows.extend(gpu_readings(adapter).iter().chain(m.sensors.live_of(&key)).map(|reading| m.sensors.row(&key, class, None, group, reading, &today)));
        if data.rows.len() == count {
            data.rows.push(m.sensors.row(&key, class, None, group, &words("Sensores", Kind::Temperature, NOT_REPORTED, "o driver desta placa não os informa"), &today));
        }
    }
    all.iter().filter(|device| !before(device)).for_each(|device| push(&mut data, device));
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_varios_ficam_juntos() {
        assert_eq!(device_path(Class::Disk, "SSD — disco 0, C:"), ["Discos", "SSD — disco 0, C:"]);
        assert_eq!(device_path(Class::Gpu, "GTX"), ["Placas de vídeo", "GTX"]);
        assert_eq!(device_path(Class::Npu, "AI Boost"), ["NPU", "AI Boost"]);
        assert_eq!((device_path(Class::Board, "Placa-mãe").len(), device_path(Class::Battery, "Bateria").len(), device_path(Class::Battery, "Bateria 2").len()), (1, 1, 2));
    }

    /// Lê os sensores do computador em que o teste roda e os mostra (`--nocapture`).
    #[test]
    fn sensores_desta_maquina() {
        let mut m = Metrics::new();
        // A espera cobre as duas leituras que uma taxa pede e a resposta dos discos.
        // A primeira leitura vem de outra thread, e a máquina pode estar ocupada com os outros testes.
        for turn in 0..60 {
            if turn >= 6 && !section(&m).pending {
                break;
            }
            section(&m);
            m.sample_detail();
            m.sample_network();
            m.sample();
            std::thread::sleep(Duration::from_millis(1000));
        }
        let data = section(&m);
        assert!(!data.pending);
        for row in &data.rows {
            println!("{} = {}", row.key, row.cells.iter().skip(1).filter(|cell| !cell.is_empty()).cloned().collect::<Vec<_>>().join(" | "));
        }
        for (at, row) in data.rows.iter().enumerate() {
            assert!(!data.rows[..at].iter().any(|other| other.key == row.key), "{} se repete", row.key);
        }
        assert!(data.rows.iter().any(|row| row.key.starts_with("cpu|") && measures(&row.cells)));
    }

    fn put(page: &mut [u8], at: usize, bytes: &[u8]) {
        page[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn text_of<'a>(list: &'a [Reading], name: &str) -> &'a str {
        match &list.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("sem {name}")).value {
            Value::Text(text) => text,
            Value::Number(_) => panic!("{name} é número"),
        }
    }

    fn shown(list: &[Reading], name: &str) -> String {
        list.iter().find(|reading| reading.name == name).map_or(String::new(), |reading| match &reading.value {
            Value::Number(value) => reading.kind.text(*value),
            Value::Text(text) => text.clone(),
        })
    }

    #[test]
    fn saude_do_nvme() {
        let mut page = vec![0u8; 512];
        put(&mut page, 1, &(273u16 + 45).to_le_bytes());
        put(&mut page, 3, &[100, 10, 3]);
        // 2.000.000 unidades de 512.000 bytes = 1,024 TB.
        put(&mut page, 48, &2_000_000u64.to_le_bytes());
        put(&mut page, 128, &1234u64.to_le_bytes());
        let (celsius, health) = parse_nvme_health(&page);
        assert_eq!(celsius, Some(45.0));
        assert_eq!(text_of(&health, "Estado"), "Sem alertas");
        assert_eq!(shown(&health, "Vida útil usada"), "3 %");
        assert_eq!(shown(&health, "Reserva de blocos"), "100 %");
        assert_eq!(text_of(&health, "Total gravado"), "1,02 TB");
        assert_eq!(text_of(&health, "Tempo ligado"), "1.234 h (51 dias)");
        page[0] = 0b1000;
        assert_eq!(text_of(&parse_nvme_health(&page).1, "Estado"), "Alerta");
        // Sem temperatura (zero kelvin) não se inventa −273 °C.
        assert_eq!(parse_nvme_health(&[0; 512]).0, None);
    }

    #[test]
    fn temperaturas_do_driver() {
        let mut d = vec![0u8; 24 + 16 * 3];
        put(&mut d, 8, &85i16.to_le_bytes());
        put(&mut d, 10, &82i16.to_le_bytes());
        put(&mut d, 12, &3u16.to_le_bytes());
        for (i, value) in [44i16, i16::MIN, 51].into_iter().enumerate() {
            put(&mut d, 24 + i * 16, &(i as u16).to_le_bytes());
            put(&mut d, 26 + i * 16, &value.to_le_bytes());
        }
        let list = parse_temperatures(&d);
        assert_eq!(list.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Disco", "Sensor 2"]);
        assert_eq!(list[0].detail, "alerta 82 °C, crítica 85 °C");
        assert_eq!(main_temperature(&list), Some(44.0));
        // Um driver que promete mais sensores do que mandou.
        put(&mut d, 12, &500u16.to_le_bytes());
        assert_eq!(parse_temperatures(&d).len(), 2);
        assert!(parse_temperatures(&[]).is_empty());
    }

    #[test]
    fn a_faixa_de_cada_ponto() {
        let mut d = vec![0u8; 24 + 16 * 2];
        put(&mut d, 12, &2u16.to_le_bytes());
        put(&mut d, 24, &[0, 0, 40, 0, 70, 0, 0, 0]);
        put(&mut d, 40, &[1, 0, 45, 0, 0, 0, 0, 0]);
        let list = parse_temperatures(&d);
        assert_eq!((list[0].detail.as_str(), list[0].limit), ("o fabricante quer entre 0 e 70 °C", Some(70.0)));
        assert_eq!((list[1].detail.as_str(), list[1].limit), ("", None));
    }

    #[test]
    fn desgaste_pelo_windows() {
        let mut d = vec![0u8; 56];
        put(&mut d, 8, &0b11100u32.to_le_bytes());
        put(&mut d, 20, &7u32.to_le_bytes());
        put(&mut d, 24, &2_000_000_000u64.to_le_bytes());
        put(&mut d, 40, &3_000_000_000u64.to_le_bytes());
        let (list, written) = endurance(&d);
        assert_eq!((shown(&list, "Vida útil usada"), text_of(&list, "Total gravado"), text_of(&list, "Total lido"), written), ("7 %".to_string(), "3,00 GB", "2,00 GB", Some(3e9)));
        // Só o percentual vale; e uma resposta cortada não vale nada.
        put(&mut d, 8, &4u32.to_le_bytes());
        assert_eq!(endurance(&d).0.len(), 1);
        assert_eq!(endurance(&d[..20]), (Vec::new(), None));
    }

    #[test]
    fn estatisticas_do_sata() {
        let mut log = vec![0u8; 4096];
        let mut set = |page: usize, at: usize, value: u64| {
            put(&mut log, page * 512, &[1, 0, page as u8]);
            put(&mut log, page * 512 + at, &(value | 3 << 62).to_le_bytes());
        };
        set(1, 16, 5000);
        set(1, 24, 1 << 33);
        set(7, 8, 12);
        assert_eq!(parse_statistics(&log), Statistics { used: Some(12.0), hours: Some(5000), sectors: Some(1 << 33) });
        // Um campo que o disco não preenche.
        put(&mut log, 7 * 512 + 8, &12u64.to_le_bytes());
        assert_eq!(parse_statistics(&log).used, None);
        assert_eq!(parse_statistics(&[]), Statistics::default());
    }

    #[test]
    fn familias_do_smart() {
        // O 202 de um SSD desta família é a vida que resta, e o 246 conta setores.
        let list = parse_smart(&smart_page(&[(9, 0, 100, 2000), (171, 0, 100, 0), (172, 0, 100, 0), (173, 0, 91, 140), (202, 0, 91, 9), (246, 0, 100, 2_000_000_000), (247, 0, 100, 5), (248, 0, 100, 6)]), &[]);
        let health = smart_health(&list, Some(false));
        assert_eq!(shown(&health, "Vida restante"), "91 %");
        assert_eq!(text_of(&health, "Total gravado"), "1,02 TB");
        assert_eq!(text_of(&health, "248 Páginas gravadas pelo próprio SSD"), "6");
        assert_eq!(smart_record(&list), grade::Record { hours: Some(2000), written: Some(1.024e12) });
        // Num disco de pratos o 202 não é vida nenhuma.
        let list = parse_smart(&smart_page(&[(3, 0, 95, 4000), (9, 0, 100, 10), (202, 0, 91, 9), (246, 0, 100, 7)]), &[]);
        let health = smart_health(&list, None);
        assert!(!health.iter().any(|r| r.name == "Vida restante" || r.name == "Total gravado"));
        assert_eq!(text_of(&health, "202 Erros de endereço"), "9");
    }

    fn smart_page(entries: &[(u8, u8, u8, u64)]) -> Vec<u8> {
        let mut page = vec![0u8; 512];
        for (i, (id, flags, current, raw)) in entries.iter().enumerate() {
            put(&mut page, 2 + i * 12, &[*id, *flags, 0, *current, *current]);
            put(&mut page, 7 + i * 12, &raw.to_le_bytes()[..6]);
        }
        page
    }

    #[test]
    fn numeros_do_smart_mudam_de_sentido_num_ssd() {
        let health = |entries: &[(u8, u8, u8, u64)]| smart_health(&parse_smart(&smart_page(entries), &[]), None);
        let ssd = health(&[(5, 1, 100, 0), (9, 0, 90, 1000), (202, 0, 88, 12)]);
        assert_eq!((text_of(&ssd, "202 Vida restante"), ssd.iter().find(|r| r.name == "Vida restante").map(|r| r.value.clone())), ("12".into(), Some(Value::Number(88.0))));
        // Num HD o 231 já foi temperatura: não vira vida.
        let hd = health(&[(3, 1, 90, 4000), (22, 1, 100, 100), (231, 0, 60, 40)]);
        assert!(!hd.iter().any(|r| r.kind == Kind::Life));
        assert_eq!(text_of(&hd, "231 Do fabricante"), "40");
        // O hélio no limite é falha, mesmo sem a marca de crítico.
        let mut limits = vec![0u8; 512];
        put(&mut limits, 2, &[22, 25]);
        assert_eq!(text_of(&smart_health(&parse_smart(&smart_page(&[(3, 0, 90, 4000), (22, 0, 20, 20)]), &limits), None), "Estado"), FAILING);
    }

    #[test]
    fn ultimo_setor_do_disco() {
        let mut r = [0u8; 16];
        (r[2], r[10], r[11], r[12], r[14]) = (1, 0xAF, 0x6D, 0x70, 0x50);
        assert_eq!([native_sector(&r, true), native_sector(&r, false)], [Some(0x0170_6DAF), Some(0x0070_6DAF)]);
        r[14] = 0x51;
        assert!(native_sector(&r, true).is_none() && native_sector(&r[..8], true).is_none());
    }

    #[test]
    fn atributos_smart() {
        // A temperatura traz a mínima e a máxima nos bytes de cima.
        let values = smart_page(&[(5, 1, 100, 0), (9, 0, 90, 1000), (194, 0, 65, 0x002D_0014_0023)]);
        let mut limits = vec![0u8; 512];
        put(&mut limits, 2, &[5, 10]);
        let list = parse_smart(&values, &limits);
        assert_eq!(list.len(), 3);
        assert_eq!((list[0].limit, list[0].critical), (10, true));
        assert_eq!(smart_temperature(&list), Some(35.0));
        let health = smart_health(&list, Some(false));
        assert_eq!(text_of(&health, "Estado"), "Sem alertas");
        assert_eq!(text_of(&health, "Tempo ligado"), "1.000 h (41 dias)");
        assert_eq!(text_of(&health, "005 Setores realocados"), "0");
        // Setores realocados pedem atenção; no limite, é falha prevista.
        assert_eq!(text_of(&smart_health(&parse_smart(&smart_page(&[(5, 1, 100, 8)]), &limits), None), "Estado"), "Atenção");
        assert_eq!(text_of(&smart_health(&parse_smart(&smart_page(&[(5, 1, 9, 8)]), &limits), None), "Estado"), "Falha prevista");
        assert_eq!(text_of(&smart_health(&list, Some(true)), "Estado"), "Falha prevista");
        assert!(smart_health(&[], None).is_empty());
    }

    #[test]
    fn medidor_de_energia() {
        let mut d = vec![0u8; 68];
        put(&mut d, 66, &2u16.to_le_bytes());
        for name in ["RAPL_Package0_PKG", "RAPL_Package0_PP0"] {
            let text: Vec<u8> = wide(name).iter().flat_map(|c| c.to_le_bytes()).collect();
            d.extend(0u32.to_le_bytes());
            d.extend((text.len() as u16).to_le_bytes());
            d.extend(text);
        }
        assert_eq!(parse_meter(2, &d), ["RAPL_Package0_PKG", "RAPL_Package0_PP0"]);
        assert_eq!(meter_maker(2, &d), (String::new(), 0));
        for (at, text) in [(0, "ACME"), (32, "M1")] {
            put(&mut d, at, &text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>());
        }
        put(&mut d, 64, &3u16.to_le_bytes());
        assert_eq!(meter_maker(2, &d), ("ACME M1".into(), 3));
        d.splice(0..0, [0; 4]);
        assert_eq!(meter_maker(1, &d), ("ACME M1".into(), 3));
        d.drain(..4);
        // Cortado no meio: melhor nenhum canal do que os errados.
        assert!(parse_meter(2, &d[..90]).is_empty());
        assert_eq!(channel_name("RAPL_Package0_PKG").0, "Processador inteiro");
        assert!(channel_name("RAPL_Package0_PKG").2 && !channel_name("RAPL_Package0_PP0").2);
        // 10 W por 1 s = 10 J = 10 / 3,6e-9 pWh.
        let energy = (10.0 / 3.6e-9) as u64;
        assert!((watts((5, 5), (5 + energy, 5 + 10_000_000)).unwrap() - 10.0).abs() < 0.01);
        assert_eq!(watts((5, 5), (5, 5)), None);
        assert_eq!(watts((9, 5), (5, 6)), None);
    }

    #[test]
    fn bateria() {
        let mut info = vec![0u8; 36];
        put(&mut info, 8, b"LiP");
        put(&mut info, 4, &[1]);
        put(&mut info, 20, &2_250u32.to_le_bytes());
        put(&mut info, 24, &4_500u32.to_le_bytes());
        put(&mut info, 12, &50_000u32.to_le_bytes());
        put(&mut info, 16, &45_000u32.to_le_bytes());
        put(&mut info, 32, &321u32.to_le_bytes());
        let status: Vec<u8> = [2u32, 22_500, 11_400, -12_500i32 as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
        let list = battery_readings(&info, Some(&status), None);
        let value = |name: &str| list.iter().find(|r| r.name == name).map(|r| r.value.clone());
        assert_eq!(value("Carga"), Some(Value::Number(50.0)));
        assert_eq!([shown_name("battery:x", "Carga"), shown_name("ups|a", "Carga"), shown_name("disk|0", "Carga"), shown_name("battery:x", "Corrente")], ["Carga da bateria", "Carga da bateria", "Carga", "Corrente"]);
        assert_eq!(absent_label("battery|a|Uso|Carga"), "Uso: Carga da bateria");
        assert_eq!(value("Taxa de carga ou descarga"), Some(Value::Number(12.5)));
        assert_eq!(value("Tensão"), Some(Value::Number(11.4)));
        assert_eq!(shown(&list, "Capacidade restante"), "90 %");
        assert_eq!(shown(&list, "Ciclos de carga"), "321");
        assert_eq!(text_of(&list, "Química"), "LiP");
        assert_eq!([text_of(&list, "Carga em que convém avisar"), text_of(&list, "Carga em que ela mesma se diz no fim"), text_of(&list, "Recarregável")], ["4,5 Wh", "2,2 Wh", "Sim"]);
        assert!(!list.iter().any(|r| r.name == "Reserva escondida"));
        let status: Vec<u8> = [10u32, 500, 9_900, -9_000i32 as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
        let list = battery_readings(&info, Some(&status), None);
        assert_eq!(list.iter().find(|r| r.kind == Kind::Power).unwrap().detail, "descarregando, em nível crítico");
    }

    #[test]
    fn minimos_medias_e_maximos() {
        let mut board = Board::default();
        let key = range_key("disk0", Kind::Temperature, "Disco");
        let start = 133_000_000_000_000_000;
        // 40° por 10 s e 50° por 30 s: a média pesa o tempo, não as leituras.
        for (value, seconds) in [(40.0, 0), (50.0, 10), (38.0, 40)] {
            board.note(key, value, start + seconds * SECOND);
        }
        let reading = number("Disco", Kind::Temperature, 41.0, "");
        let row = board.row("disk0", Class::Board, None, 0, &reading, "");
        assert_eq!(row.cells[1..5], ["41 °C", "38 °C", "47,5 °C", "50 °C"]);
        assert!(!row.cells[5].is_empty());
        assert!(measuring(&row));
        assert!(!measuring(&board.row("disk0", Class::Board, None, 0, &words("Estado", Kind::Health, "Sem alertas", ""), "")));
        board.reset_ranges();
        assert_eq!(board.row("disk0", Class::Board, None, 0, &reading, "").cells[2], "41 °C");
    }

    #[test]
    fn sensores_para_escolher() {
        let mut board = Board::default();
        board.probe("cpu", Class::Processor, "Processador", "Processador", &number(CPU_CLOCK, Kind::Clock, 4200.0, ""));
        board.probe("board", Class::Board, "Placa-mãe", "Placa-mãe", &number("Entrada 1", Kind::Temperature, 38.0, ""));
        board.probe("cpu", Class::Processor, "Processador — modelo", "Processador", &number("Processador", Kind::Temperature, 60.0, "").limited(None, Alarm::Main));
        board.probe("cpu", Class::Processor, "Processador — modelo", "Processador", &words("Estado", Kind::Health, "bom", ""));
        // O mesmo sensor de novo só atualiza o valor.
        board.probe("board", Class::Board, "Placa-mãe", "Placa-mãe", &number("Entrada 1", Kind::Temperature, 39.0, ""));
        let list: Vec<(&str, String)> = board.probes().iter().map(|(title, probe)| (*title, probe.label())).collect();
        let expected = [("Processador — modelo", "Frequência média"), ("Processador — modelo", "Temperatura: Processador"), ("Placa-mãe", "Temperatura: Entrada 1")];
        assert_eq!(list, expected.map(|(title, label)| (title, label.to_string())));
        // A chave é a da linha da seção Sensores.
        let row = board.row("board", Class::Board, None, 0, &number("Entrada 1", Kind::Temperature, 39.0, ""), "");
        assert_eq!(board.find(&row.key).and_then(|probe| probe.now), Some(39.0));
        assert_eq!(board.find("main:cpu").and_then(|probe| probe.now), Some(60.0));
        assert!(board.find("main:nada").is_none());
        assert_eq!(absent_label(&row.key), "Temperatura: Entrada 1");
        assert!(is_clock("cpu|Frequência|Frequência média") && !is_clock(&row.key));
        let digits = [(Kind::Temperature, 38.4), (Kind::Fan, 850.0), (Kind::Fan, 1240.0), (Kind::Voltage, 1.25), (Kind::Power, 65.0), (Kind::Percent, 100.0)];
        assert_eq!(digits.map(|(kind, value)| kind.digits(value)), ["38", "850", "1.2k", "1.25", "65W", "100%"]);
    }

    /// Fechar e abrir não tira das listas o sensor que ainda não respondeu, e a
    /// temperatura de uma placa é a mesma com o nome do fabricante ou sem ele.
    #[test]
    fn sensores_conhecidos_voltam() {
        let file = std::env::temp_dir().join(format!("eys-sensores-{}.txt", std::process::id()));
        let heat = |name: &str, celsius: f32| number(name, Kind::Temperature, celsius, "").limited(None, Alarm::Main);
        let today = day(crate::metrics::filetime_now());
        let mut board = Board { today, file: Some(file.clone()), ..Board::default() };
        board.probe("gpu|GTX|1", Class::Gpu, "GTX", "GTX", &heat("Núcleo", 48.0));
        board.probe("disk|x", Class::Disk, "HD — disco 1, D:", "HD", &heat("Disco", 35.0));
        board.probe("disk|velho", Class::Disk, "HD antigo", "HD", &heat("Disco", 35.0));
        board.probes[2].seen = today - FORGET_DAYS - 1;
        board.keep_known(true);

        let mut again = Board { today, ..Board::default() };
        again.recall(file.clone());
        let _ = std::fs::remove_file(&file);
        let list: Vec<(&str, String, Option<f32>)> = again.probes().iter().map(|(title, probe)| (*title, probe.label(), probe.now)).collect();
        assert_eq!(list, [("GTX", "Temperatura: Núcleo".to_string(), None), ("HD — disco 1, D:", "Temperatura: Disco".to_string(), None)]);
        // Só o Windows respondeu até agora: é a mesma temperatura, no mesmo lugar.
        again.probe("gpu|GTX|1", Class::Gpu, "GTX", "GTX", &heat(CARD, 49.0));
        assert_eq!((again.probes.len(), again.find("gpu|GTX|1|Temperatura|Núcleo").and_then(|probe| probe.now)), (2, Some(49.0)));
        // Quem escolheu a "Placa" continua com ela quando o fabricante responde.
        let mut first = Board { today, ..Board::default() };
        first.probe("gpu|GTX|1", Class::Gpu, "GTX", "GTX", &heat(CARD, 49.0));
        first.probes[0].now = None;
        first.probe("gpu|GTX|1", Class::Gpu, "GTX", "GTX", &heat("Núcleo", 50.0));
        assert_eq!((first.probes.len(), first.find("gpu|GTX|1|Temperatura|Placa").map(|probe| probe.name.as_str())), (1, Some("Núcleo")));
        assert!(Probe::parse("x").is_none() && Probe::parse("1\t99\tTemperatura\t0\ta\tb\tc\td").is_none());
    }

    /// O que foi escolhido quando a placa era conhecida pelo nome, e a bateria pela ordem.
    #[test]
    fn dispositivos_que_mudaram_de_chave() {
        let renames = [("net|Ethernet".to_string(), "net|{A}".to_string()), ("battery0".to_string(), battery_key(" 12 Dell|X ", "", "", 0))];
        assert_eq!(renames[1].1, "battery:12-Dell-X");
        assert_eq!(renamed("a|b|c\tnet|Ethernet|Tráfego|Enviando\tnet|Ethernet 2|Tráfego|Enviando", &renames).as_deref(), Some("a|b|c\tnet|{A}|Tráfego|Enviando\tnet|Ethernet 2|Tráfego|Enviando"));
        assert_eq!(renamed("main:battery0", &renames).as_deref(), Some("main:battery:12-Dell-X"));
        assert_eq!(renamed("main:battery01", &renames), None);
        let label = Kind::Traffic.label();
        let line = format!("150000\t6\t{label}\t0\tnet|Ethernet\tEnviando\tEthernet\tEthernet");
        let (text, moved) = renamed_known(&format!("{line}\noutra\n"), &renames);
        assert_eq!(text, format!("{}\noutra\n", line.replace("net|Ethernet", "net|{A}")));
        assert_eq!(moved, [(rule_id("net|Ethernet", Kind::Traffic, "Enviando"), rule_id("net|{A}", Kind::Traffic, "Enviando"))]);
        assert_eq!([battery_key("", " 77 ", "DELL X", 1), battery_key(" ", "", "DELL X", 1)], ["battery:DELL-X-77", "battery1"]);
    }

    #[test]
    fn avisos_de_calor() {
        let mut guard = Guard::default();
        let mut at = |celsius: f32, seconds: i64| {
            let limit = Limit { value: 70.0, below: false, origin: Origin::User };
            guard.crossed(1, limit, Kind::Temperature, celsius, seconds * SECOND) as usize
        };
        // Um pico curto não avisa; dez segundos, sim, e uma vez só.
        assert_eq!((at(75.0, 100), at(60.0, 105), at(72.0, 110), at(72.0, 119)), (0, 0, 0, 0));
        assert_eq!((at(72.0, 120), at(80.0, 200)), (1, 0));
        // Oscilar em volta do limite não repete, nem esfriar e voltar logo.
        assert_eq!((at(69.0, 210), at(71.0, 220), at(71.0, 240)), (0, 0, 0));
        assert_eq!((at(50.0, 300), at(75.0, 310), at(75.0, 330)), (0, 0, 0));
        // Passada meia hora do aviso, avisa de novo.
        assert_eq!(at(75.0, 120 + 1800), 1);
    }

    #[test]
    fn limites_do_fabricante_e_do_usuario() {
        let texts = |limits: Vec<Limit>, kind: Kind| limits.iter().map(|limit| limit.text(kind)).collect::<Vec<_>>();
        let disk = number("Disco", Kind::Temperature, 60.0, "").limited(Some(58.0), Alarm::Main);
        // Sem regra, os discos seguem o fabricante; sem ele, o usual.
        assert_eq!(texts(limits_for(1, Class::Disk, Some(70.0), &disk), Kind::Temperature), ["≥ 58 °C (fabricante)"]);
        let plain = number("Disco", Kind::Temperature, 60.0, "").limited(None, Alarm::Main);
        assert_eq!(texts(limits_for(1, Class::Disk, Some(70.0), &plain), Kind::Temperature), ["≥ 70 °C (usual)"]);
        assert!(limits_for(1, Class::Processor, None, &plain).is_empty());
        // Um sensor comum fica quieto até o usuário pedir.
        let fan = number("Ventoinha 1", Kind::Fan, 0.0, "");
        let id = rule_id("placa de teste", Kind::Fan, "Ventoinha 1");
        assert!(limits_for(id, Class::Board, None, &fan).is_empty());
        // Os dois juntos, e o do usuário para baixo.
        lock(&RULES).push((id, Rule { maker: true, low: Some(300.0), high: Some(2500.0) }));
        let limited = fan.clone().limited(Some(3000.0), Alarm::Quiet);
        assert_eq!(texts(limits_for(id, Class::Board, None, &limited), Kind::Fan), ["≥ 3.000 RPM (fabricante)", "≥ 2.500 RPM (seu)", "≤ 300 RPM (seu)"]);
        let mut guard = Guard::default();
        for second in [0, 10, 20] {
            guard.judge("placa de teste", "Placa-mãe", Class::Board, None, &limited, second * SECOND);
        }
        assert_eq!(guard.pending, [Alert { title: "Ventoinha parada".into(), text: "Placa-mãe, Ventoinha 1: Parada (limite seu: 300 RPM)".into() }]);
        let row = Board::default().row("placa de teste", Class::Board, None, 0, &limited, "");
        assert!(past_limit(&row) && guarded(&row));
        assert_eq!(row_id([row.key.as_str()]), id);
    }

    #[test]
    fn regras_gravadas() {
        for rule in [Rule { maker: true, low: None, high: Some(62.5) }, Rule { maker: false, low: Some(-1.0), high: None }, Rule::default()] {
            assert_eq!(Rule::read(&rule.write()), Some(rule));
        }
        assert_eq!(Rule::read("1"), None);
        // O número de um sensor não pode mudar entre versões do programa.
        assert_eq!(row_id(["a"]), 0xAF63_DC4C_8601_EC8C);
        assert_eq!((parse_number("62,5", false), parse_number("62.5", false), parse_number("1.200", true)), (Some(62.5), Some(62.5), Some(1200.0)));
        assert_eq!((parse_number("", false), parse_number("x", false), parse_number("inf", false)), (None, None, None));
        assert_eq!(write_number(62.5), "62,5");
    }

    #[test]
    fn pontos_criticos() {
        let row = |point: &str| acpi_zone(&[("CriticalTripPoint", point), ("CurrentTemperature", "3102"), ("InstanceName", "ACPI\\ThermalZone\\TZ00_0")].map(|(name, value)| (name.to_string(), value.to_string())));
        let zone = row("3782");
        assert_eq!((zone.id.as_str(), zone.celsius.map(f32::round), zone.critical.map(f32::round)), ("TZ00", Some(37.0), Some(105.0)));
        assert_eq!(zone_id("\\_TZ.TZ00"), "TZ00");
        assert_eq!(zone_id("\\_TZ.THM_"), "THM");
        assert_eq!(row("2732").critical, None);
        let trips = [("InstanceName", "ACPI\\ThermalZone\\TZ00_0"), ("PassiveTripPoint", "3682"), ("ActiveTripPointCount", "2"), ("ActiveTripPoint", "3432, 3282, 0, 0")];
        let zone = acpi_zone(&trips.map(|(name, value)| (name.to_string(), value.to_string())));
        assert_eq!(zone.trips(), ["contém o desempenho aos 95 °C", "mexe nas ventoinhas aos 70 °C, 55 °C"]);
        assert!(row("3782").trips().is_empty());
    }

    #[test]
    fn chip_da_placa() {
        let measures = crate::superio::Measures { fans: vec![(1, 900.0), (2, 0.0)], volts: vec![("Entrada 1".into(), 1.0, false)], temperatures: vec![("Placa-mãe".into(), 34.0)], duty: vec![(1, 40.0), (2, 100.0)], open: Some(true) };
        let names = |list: Vec<Reading>| list.into_iter().map(|r| r.name).collect::<Vec<_>>();
        assert_eq!(names(chip_readings("chip de teste", &measures)), ["Placa-mãe", "Ventoinha 1", "Conectores sem rotação", "Força da ventoinha 1", "Entrada 1", "Tampa do gabinete"]);
        // A que já girou continua na lista depois de parar.
        let stopped = crate::superio::Measures { fans: vec![(1, 0.0), (2, 0.0)], ..Default::default() };
        assert_eq!(names(chip_readings("chip de teste", &stopped)), ["Ventoinha 1", "Conectores sem rotação"]);
    }

    #[test]
    fn temperatura_por_processador_logico() {
        let core = |mask: usize, celsius: f32| crate::kernel::CoreReading { mask, celsius: Some(celsius), ..Default::default() };
        let mut processor = crate::kernel::Processor { cores: vec![core(0b11, 50.0), core(0b1100, 60.0)], ..Default::default() };
        assert_eq!(logical_temperatures(&processor), [50.0, 50.0, 60.0, 60.0]);
        processor.cores[1].group = 1;
        assert!(logical_temperatures(&processor).is_empty());
    }

    #[test]
    fn aviso_de_falha_uma_vez() {
        let mut guard = Guard::default();
        guard.failure("d", FAILING, "HD", "setores");
        guard.failure("d", FAILING, "HD", "setores");
        assert_eq!(guard.pending, [Alert { title: "Disco prestes a falhar".into(), text: "HD\nsetores".into() }]);
    }

    #[test]
    fn linha_do_arquivo() {
        assert_eq!(log_line("22/12/2026 10:00:00", "Disco; X", "Disco", Kind::Temperature, 41.5), "22/12/2026 10:00:00;Disco  X;Disco;Temperatura;41,5;°C\r\n");
        assert_eq!(log_line("t", "d", "Ventoinha", Kind::Fan, 1200.0), "t;d;Ventoinha;Ventoinha;1200;RPM\r\n");
    }

    #[test]
    fn comandos_embrulhados() {
        assert_eq!(wrapped(SMART_VALUES, true, true), [0x85, 8, 0x0E, 0, 0xD0, 0, 1, 0, 0, 0, 0x4F, 0, 0xC2, 0xA0, 0xB0, 0]);
        assert_eq!(wrapped(SMART_VALUES, true, false), [0xA1, 8, 0x0E, 0xD0, 1, 0, 0x4F, 0xC2, 0xA0, 0xB0, 0, 0]);
        assert_eq!(wrapped(CHECK_POWER_MODE, false, true)[..3], [0x85, 6, 0x20]);
        // Os registradores nos dois formatos de diagnóstico.
        let mut sense = [0u8; 32];
        sense[0] = 0x72;
        put(&mut sense, 8, &[0x09, 0x0C, 0, 0, 0, 0xFF, 0, 0, 0, 0xF4, 0, 0x2C, 0, 0x50]);
        let registers = sense_registers(&sense).unwrap();
        assert_eq!(registers, Registers { count: 0xFF, mid: 0xF4, high: 0x2C, status: 0x50 });
        assert_eq!(registers.failing(), Some(true));
        let mut sense = [0u8; 32];
        put(&mut sense, 0, &[0x70, 0, 1, 0, 0x50, 0, 0, 10, 0, 0, 0x4F, 0xC2]);
        let registers = sense_registers(&sense).unwrap();
        assert!(registers.standby());
        assert_eq!(registers.failing(), Some(false));
        assert_eq!(sense_registers(&[0; 32]), None);
    }

    #[test]
    fn pagina_smart_com_soma() {
        let mut page = smart_page(&[(194, 0, 65, 35)]);
        assert!(!smart_page_valid(&page));
        page[511] = page.iter().fold(0u8, |sum, b| sum.wrapping_sub(*b));
        assert!(smart_page_valid(&page));
        assert!(!smart_page_valid(&[0; 512]) && !smart_page_valid(&page[..511]));
    }

    #[test]
    fn tempo_da_bateria() {
        let discharging = 2u32.to_le_bytes();
        let text = |seconds| battery_time(seconds, Some(&discharging)).map(|r| r.value);
        assert_eq!(text(Some(7500)), Some(Value::Number(125.0)));
        assert_eq!(text(Some(u32::MAX)), Some(Value::Text(NOT_REPORTED.into())));
        assert_eq!(battery_time(Some(7500), Some(&1u32.to_le_bytes())), None);
        assert_eq!(made_in(&[9, 3, 0xE7, 0x07]).as_deref(), Some("09/03/2023"));
        assert_eq!(made_in(&[0, 0, 0, 0]), None);
    }

    #[test]
    fn identificador_no_registro() {
        let path = "\\\\?\\scsi#disk&ven_nvme&prod_x#5&2f&0&000000#{53f56307-b6bf-11d0-94f2-00a0c91efb8b}";
        assert_eq!(instance_id(path), "scsi\\disk&ven_nvme&prod_x\\5&2f&0&000000");
    }

    #[test]
    fn disco_parado() {
        let state = |count, status| Registers { count, mid: 0, high: 0, status }.standby();
        assert!(state(0x00, 0x50));
        // Ocioso (0x80) e ativo (0xFF) estão girando.
        assert!(!state(0x80, 0x50) && !state(0xFF, 0x50));
        // Com erro, ou sem resposta de verdade, não se conclui nada.
        assert!(!state(0x00, 0x51) && !state(0x00, 0x00));
    }

    #[test]
    fn medidores_do_computador() {
        let power = HashMap::from([("_Total".to_string(), 90_000.0), ("Power Meter (1)".to_string(), 0.0), ("Power Meter (0)".to_string(), 90_500.0)]);
        assert_eq!(meter_values(&power), [("Power Meter (0)".to_string(), 90.5)]);
    }

    #[test]
    fn nomes_das_zonas() {
        assert_eq!(zone_name("\\_TZ.THM0"), "Zona THM0");
        assert_eq!(zone_name("\\_SB.PCI0.TZ00"), "Zona TZ00");
        assert_eq!(zone_name("CPUZ"), "Zona CPUZ");
    }

    #[test]
    fn quantas_vezes_foi_contido() {
        let mut one = Restraint::default();
        for now in [&["temperatura"][..], &["temperatura", "limite elétrico"], &[], &["temperatura"]] {
            one.note(now);
        }
        assert_eq!(one.seen, [("temperatura", 2), ("limite elétrico", 1)]);
        assert_eq!(with_counts(&["limite de consumo", "temperatura"], &one.seen), "limite de consumo, temperatura (×2), limite elétrico (×1)");
        assert_eq!(with_counts(&[], &[]), "nada");
    }
}
