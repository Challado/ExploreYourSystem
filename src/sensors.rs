//! Seção "Sensores": temperaturas, consumo, ventoinhas, tensões e a saúde dos
//! discos e da bateria, com o que o Windows entrega e, se o usuário instalar o
//! driver PawnIO, também o que só se lê de dentro do kernel (`kernel`).
//!
//! - **Discos**: temperatura e saúde pelo driver de armazenamento (a página de
//!   saúde do NVMe; os atributos SMART nos SATA).
//! - **Processador**: o medidor de energia que o Windows expõe em algumas
//!   máquinas (EMI). A temperatura de cada núcleo vem de `kernel`.
//! - **Placa-mãe**: as zonas térmicas da ACPI, pelos contadores do Windows; as
//!   ventoinhas e tensões vêm de `kernel`.
//! - **Bateria**: o driver de cada bateria.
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
use windows::Win32::Devices::Sensors::{ISensor, ISensorManager, SENSOR_DATA_TYPE_LIGHT_LEVEL_LUX, SENSOR_TYPE_AMBIENT_LIGHT, SensorManager};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, GetLogicalDrives, OPEN_EXISTING};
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
    /// Desgaste, horas de uso, erros: não oscila, não tem mínimo nem máximo.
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
            _ => "%",
        }
    }

    pub fn text(self, value: f32) -> String {
        let number = |places: usize| format!("{value:.places$}").replace('.', ",");
        match self {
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
            Kind::Fan | Kind::Clock | Kind::Light if value < 999.5 => format!("{value:.0}"),
            Kind::Fan | Kind::Clock | Kind::Light if value < 9950.0 => format!("{:.1}k", value / 1000.0),
            Kind::Fan | Kind::Clock | Kind::Light => format!("{:.0}k", value / 1000.0),
            _ => format!("{value:.0}%"),
        }
    }

    /// Oscila, e por isso vai para o ícone e para os gráficos?
    fn measurable(self) -> bool {
        !matches!(self, Kind::Health | Kind::Smart | Kind::Device)
    }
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
    Gpu,
    Disk,
    Board,
    Battery,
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

/// Uma leitura completa da thread dos sensores.
#[derive(Default)]
struct Snapshot {
    devices: Vec<Device>,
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
    meters: Vec<EnergyMeter>,
    zones: Option<Zones>,
    /// As zonas térmicas e o desempenho permitido ao processador, em %.
    surroundings: (Vec<Zone>, Option<f32>),
    zones_tried: Option<Instant>,
    kernel: crate::kernel::Reader,
    light: Light,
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
            if self.zones_tried.is_none() {
                ask_critical_points();
            }
            self.zones_tried = Some(Instant::now());
            self.zones = Zones::open();
        }
        if due(self.disks_read, if watched { DISK_WATCHED } else { DISK_IDLE }) {
            self.disks_read = Some(Instant::now());
            for disk in &mut self.disks {
                // Sem ninguém olhando, um disco de pratos ou externo fica em
                // paz: perguntar a toda hora não o deixaria descansar.
                if watched || !(disk.rotational || disk.bus == BUS_USB) {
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
        devices.extend(self.disks.iter().map(Disk::device));
        let mut batteries = batteries();
        let (state, mut own) = crate::firmware::read();
        own.join(direct.controller);
        if let Some(lux) = self.light.read() {
            own.other("Luminosidade", Kind::Light, lux, "");
        }
        if let Some(battery) = batteries.first_mut() {
            complete(battery, std::mem::take(&mut own.battery));
        }
        batteries.iter_mut().for_each(add_current);
        let mut board = self.board_device(&direct.boards, chipset, (state, own), !batteries.is_empty());
        // O termômetro dos pentes, se a pessoa deixou ler: 85 °C é o que a norma aceita.
        board.readings.extend(direct.modules.iter().map(|(index, celsius)| number(crate::kernel::module_name(*index), Kind::Temperature, *celsius, "do termômetro do próprio pente").limited(Some(85.0), Alarm::Maker)));
        devices.push(board);
        devices.extend(batteries);
        self.generation += 1;
        let fresh = Arc::new(Snapshot { devices, logical, generation: self.generation });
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
        self.surroundings = self.zones.as_mut().map(Zones::read).unwrap_or_default();
        if let Some(limit) = self.surroundings.1 {
            let detail = if limit >= 99.5 { "100 % = nada o contém" } else { "contido por temperatura, consumo ou plano de energia" };
            readings.push(number("Desempenho permitido", Kind::Percent, limit, detail));
        }
        let state = crate::kernel::state();
        if let Some(held) = &direct.held {
            let text = if held.is_empty() { "nada".to_string() } else { held.join(", ") };
            readings.push(words("Contido agora por", Kind::Health, text, "o que segura a frequência dos núcleos neste instante"));
        }
        let mut temperatures = Vec::new();
        let near = direct.limit.map_or(String::new(), |limit| format!("ele se contém ao chegar a {limit:.0} °C"));
        if let Some(celsius) = direct.package {
            temperatures.push(number("Processador", Kind::Temperature, celsius, near).limited(direct.limit, Alarm::Main));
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
        let zones = std::mem::take(&mut self.surroundings.0);
        let mut hottest = None;
        let critical = lock(&CRITICAL).clone();
        for zone in zones {
            hottest = Some(zone.celsius.max(hottest.unwrap_or(f32::MIN)));
            let mut detail = "zona térmica da ACPI; em muitas placas o valor não muda".to_string();
            if let Some(limit) = zone.passive_limit.filter(|limit| *limit < 99.5) {
                detail = format!("a placa está limitando o desempenho a {limit:.0} % para esfriar");
            }
            let limit = critical.iter().find(|(id, _)| *id == zone_id(&zone.instance)).map(|(_, celsius)| *celsius);
            readings.push(number(zone.name, Kind::Temperature, zone.celsius, detail).limited(limit, Alarm::Maker));
        }
        if readings.is_empty() {
            readings.push(words("Zonas térmicas", Kind::Temperature, NOT_REPORTED, "o firmware desta placa não as informa ao Windows"));
        }
        readings.extend(chipset.map(|celsius| number("Chipset", Kind::Temperature, celsius, "")));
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
        if chips.is_empty() {
            let direct = crate::kernel::state().why_missing();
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

/// O sensor de luz do próprio Windows, o do brilho automático da tela.
#[derive(Default)]
struct Light {
    looked: bool,
    sensor: Option<ISensor>,
}

impl Light {
    fn read(&mut self) -> Option<f32> {
        if !self.looked {
            self.looked = true;
            self.sensor = Self::find();
        }
        let value = unsafe { self.sensor.as_ref()?.GetData().ok()?.GetSensorValue(&SENSOR_DATA_TYPE_LIGHT_LEVEL_LUX) }.ok()?;
        f64::try_from(&value).ok().map(|lux| lux as f32).filter(|lux| (0.0..=200_000.0).contains(lux))
    }

    fn find() -> Option<ISensor> {
        unsafe {
            // Nesta thread o COM pode já estar de pé, pelo WMI.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let manager: ISensorManager = CoCreateInstance(&SensorManager, None, CLSCTX_INPROC_SERVER).ok()?;
            manager.GetSensorsByType(&SENSOR_TYPE_AMBIENT_LIGHT).ok()?.GetAt(0).ok()
        }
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
    for (name, volts, known) in &measures.volts {
        let detail = if *known { chip.to_string() } else { format!("{chip}; como chega ao chip, sem o divisor que a placa usa") };
        out.push(number(name.clone(), Kind::Voltage, *volts, detail));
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

/// A temperatura em que a placa desliga a máquina, por zona térmica.
static CRITICAL: Mutex<Vec<(String, f32)>> = Mutex::new(Vec::new());

/// Pergunta uma vez ao WMI (que pode demorar) o ponto crítico de cada zona.
fn ask_critical_points() {
    std::thread::spawn(|| {
        let rows = crate::wmi::query("root\\wmi", "SELECT InstanceName, CriticalTripPoint FROM MSAcpi_ThermalZoneTemperature", 32).unwrap_or_default();
        *lock(&CRITICAL) = rows.iter().filter_map(|row| critical_point(row)).collect();
    });
}

fn critical_point(row: &[(String, String)]) -> Option<(String, f32)> {
    let field = |name: &str| row.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str());
    let celsius = field("CriticalTripPoint")?.parse::<f32>().ok()? / 10.0 - 273.15;
    // Placas sem ponto crítico põem um número qualquer.
    (40.0..=150.0).contains(&celsius).then(|| (zone_id(field("InstanceName").unwrap_or_default()), celsius))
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
    /// `access`: 0 basta para as consultas que não leem o conteúdo.
    pub fn open(path: &str, access: u32) -> Option<Self> {
        let path = wide(path);
        unsafe { CreateFileW(PCWSTR(path.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
            .ok()
            .map(Self)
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
const BUS_RAID: u32 = 8;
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
    /// O RAID entrega a página de saúde do NVMe que está atrás dele?
    nvme_behind: Option<bool>,
    /// Quantas vezes cada caminho falhou antes de responder uma vez: o adaptador,
    /// o RAID e o driver. Só na terceira se desiste dele: um disco que ainda está
    /// acordando não pode ficar sem sensores até o programa reabrir.
    refusals: [u8; 3],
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
    /// O driver respondeu ao pedido de temperatura alguma vez? Depois de um
    /// "não", vale a do SMART.
    by_driver: Option<bool>,
    health: Vec<Reading>,
    health_read: Option<Instant>,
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
    const SENSE: usize = 32;
    let header = size_of::<SCSI_PASS_THROUGH>();
    // Os dados começam num múltiplo de 16.
    let data = (header + SENSE).next_multiple_of(16);
    let cdb = wrapped(command, room > 0, long);
    let mut request = SCSI_PASS_THROUGH {
        Length: header as u16,
        CdbLength: cdb.len() as u8,
        SenseInfoLength: SENSE as u8,
        // 1 = recebe dados, 2 = não há dados.
        DataIn: if room > 0 { 1 } else { 2 },
        DataTransferLength: room as u32,
        TimeOutValue: COMMAND_SECONDS,
        DataBufferOffset: data,
        SenseInfoOffset: header as u32,
        ..Default::default()
    };
    request.Cdb[..cdb.len()].copy_from_slice(&cdb);
    // SAFETY: a estrutura é só números; lida como bytes até o tamanho dela.
    let bytes = unsafe { std::slice::from_raw_parts(&request as *const _ as *const u8, header) };
    let mut input = bytes.to_vec();
    input.resize(data + room, 0);
    let mut reply = handle.ask(IOCTL_SCSI_PASS_THROUGH, &input, data + room)?;
    // Uma resposta curta (sem dados) não traz o resto do espaço.
    let status = *reply.get(2)?;
    reply.resize(data + room, 0);
    if room > 0 {
        // 0 = o comando terminou bem.
        return (status == 0).then(|| (None, reply[data..].to_vec()));
    }
    Some((sense_registers(&reply[header..header + SENSE]), Vec::new()))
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
        }
        // Propriedade 7: perde tempo buscando a trilha? Então tem pratos.
        self.rotational = handle.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(7), 16).is_some_and(|d| d.get(8).is_some_and(|yes| *yes != 0));
        self.bytes = handle.ask(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256).map_or(0, |d| u64_at(&d, 24));
    }

    fn forget_temperature(&mut self) {
        self.temperature = None;
        self.temperatures.clear();
        // A que vem com a saúde é lida de novo assim que o disco voltar.
        self.health_read = None;
    }

    /// O disco está parado? Primeiro pelo Windows, que sabe dos que ele mesmo
    /// desligou; depois pelo próprio disco, que pode ter parado sozinho.
    fn sleeping(&mut self, handle: &Handle) -> bool {
        let mut on = BOOL(1);
        if unsafe { GetDevicePowerState(handle.0, &mut on) }.as_bool() && !on.as_bool() {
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
        matches!(self.bus, BUS_USB | BUS_RAID | BUS_SAS) && !self.removable && self.bridge != Bridge::None
    }

    /// O disco pronto para responder e já identificado; `None` se está parado (a
    /// não ser que `wake` mande acordá-lo) ou não abre.
    pub fn awake(&mut self, wake: bool) -> Option<Handle> {
        let handle = Handle::open(&self.path, 0)?;
        if !wake && self.sleeping(&handle) {
            return None;
        }
        self.identify(&handle);
        (wake || !self.sleeping(&handle)).then_some(handle)
    }

    /// Uma ou mais páginas de 512 bytes pedidas por um comando ATA, direto do
    /// disco ou por trás do adaptador.
    pub fn ata_pages(&mut self, command: Command, room: usize) -> Option<Vec<u8>> {
        if matches!(self.bus, BUS_ATA | BUS_SATA) {
            let (registers, data) = ata(&self.writable()?, command, room)?;
            // O bit 0 do estado diz que o disco recusou o comando.
            return (registers.status & 1 == 0 && data.len() == room).then_some(data);
        }
        if !self.bridged() {
            return None;
        }
        let handle = self.writable()?;
        let forms: &[bool] = match self.bridge {
            Bridge::Long => &[true],
            Bridge::Short => &[false],
            _ => &[true, false],
        };
        forms.iter().find_map(|long| through(&handle, command, room, *long)).map(|(_, data)| data)
    }

    /// Uma página do protocolo NVMe: `kind` 1 = identificação, 2 = registro.
    pub fn nvme_page(&self, handle: &Handle, kind: u32, value: u32, sub: u32, room: usize) -> Option<Vec<u8>> {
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
        let forms: &[bool] = match self.bridge {
            Bridge::Long => &[true],
            Bridge::Short => &[false],
            _ => &[true, false],
        };
        let found = forms.iter().find_map(|long| Some((*long, page(SMART_VALUES, *long)?)));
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

    /// O disco aberto com leitura e gravação, que os comandos diretos exigem
    /// (só com o programa como administrador). Nada é gravado.
    fn writable(&self) -> Option<Handle> {
        Handle::open(&self.path, GENERIC_READ.0 | GENERIC_WRITE.0)
    }

    /// Lê a temperatura e, de tempos em tempos, a saúde. O disco só fica
    /// aberto durante a leitura, para não impedir a remoção segura.
    fn read(&mut self) {
        let Some(handle) = Handle::open(&self.path, 0) else {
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

    fn read_health(&mut self, handle: &Handle) {
        if self.bus == BUS_NVME || (self.bus == BUS_RAID && self.nvme_behind != Some(false)) {
            // O registro 2 é o de saúde.
            let page = self.nvme_page(handle, 2, 2, 0, 512);
            // Um RAID pode responder qualquer coisa: só vale com temperatura.
            let page = page.filter(|page| self.bus == BUS_NVME || parse_nvme_health(page).0.is_some());
            if self.bus == BUS_RAID && self.nvme_behind.is_none() && (page.is_some() || self.refused(1)) {
                self.nvme_behind = Some(page.is_some());
            }
            if let Some(page) = page {
                let (celsius, health) = parse_nvme_health(&page);
                self.health = health;
                self.temperature_from_health(celsius);
                return;
            }
        }
        // SMART: direto do disco nos SATA; por trás do adaptador nos USB, RAID
        // e SAS; nos outros, o que o driver guardar para o aviso de falha.
        if let Some((values, limits, verdict)) = self.smart_through_bridge() {
            let attributes = parse_smart(&values, limits.as_deref().unwrap_or_default());
            self.health = smart_health(&attributes, verdict);
            self.temperature_from_health(smart_temperature(&attributes));
            return;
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
        self.temperature_from_health(smart_temperature(&attributes));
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
        let place = if self.letters.is_empty() { format!("disco {}", self.number) } else { format!("disco {}, {}", self.number, self.letters.join(" ")) };
        format!("{} — {place}", self.short())
    }

    fn device(&self) -> Device {
        let mut readings = Vec::new();
        if let Some(load) = crate::diskload::latest(self.number) {
            let rate = |i: usize| crate::perf::bytes(load.rates[i] as f64);
            let latency = load.latency.map_or(String::new(), |ms| format!(" · {ms:.1} ms por operação").replace('.', ","));
            readings.push(number("Carga", Kind::Percent, load.active, format!("tempo ocupado · fila {}{latency}", load.queue)));
            readings.push(number("Carga em leituras", Kind::Percent, load.read, format!("{}/s", rate(0))));
            readings.push(number("Carga em gravações", Kind::Percent, load.write, format!("{}/s", rate(1))));
        }
        if self.asleep {
            readings.push(words("Temperatura", Kind::Temperature, "em repouso", "o disco está parado para economizar energia; ler o sensor o acordaria"));
        } else if self.temperatures.is_empty() {
            readings.push(words("Temperatura", Kind::Temperature, NOT_REPORTED, self.why_missing()));
        } else {
            readings.extend(self.temperatures.iter().cloned());
        }
        if self.health.is_empty() {
            readings.push(words("Estado", Kind::Health, NOT_REPORTED, self.why_missing()));
        } else {
            readings.extend(self.health.iter().cloned());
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
            // O alerta; sem ele, o ponto crítico.
            let limit = warning.or(critical).filter(|_| index == 0).map(f32::from);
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
        words("Vida útil usada", Kind::Health, format!("{} %", byte(5)), "estimativa do fabricante; pode passar de 100 %"),
        words("Reserva de blocos", Kind::Health, format!("{} %", byte(3)), format!("o alerta vem abaixo de {} %", byte(4))),
        words("Total gravado", Kind::Health, units(48), ""),
        words("Total lido", Kind::Health, units(32), ""),
        words("Comandos de gravação", Kind::Health, thousands(count(80)), ""),
        words("Comandos de leitura", Kind::Health, thousands(count(64)), ""),
        words("Tempo ocupado", Kind::Health, minutes(count(96)), "enquanto atendia a pedidos"),
        words("Tempo ligado", Kind::Health, hours(count(128)), ""),
        words("Vezes ligado", Kind::Health, thousands(count(112)), ""),
        words("Desligamentos inesperados", Kind::Health, thousands(count(144)), "sem o aviso que o Windows dá antes de desligar"),
        words("Erros de dados", Kind::Health, thousands(count(160)), "leituras que o disco não conseguiu corrigir"),
        words("Registros de erro", Kind::Health, thousands(count(176)), "inclui comandos que o disco apenas não aceita"),
    ];
    for (name, at) in [("Tempo acima do alerta", 192), ("Tempo acima do crítico", 196)] {
        out.push(words(name, Kind::Health, minutes(u32_at(page, at) as u64), "de temperatura, desde novo"));
    }
    (celsius, out)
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
        3 => "Tempo até girar",
        4 => "Partidas do motor",
        5 => "Setores realocados",
        7 => "Taxa de erros de posicionamento",
        9 => "Horas ligado",
        10 => "Novas tentativas de girar",
        11 => "Novas tentativas de calibrar",
        12 => "Vezes ligado",
        170 | 180 | 232 => "Reserva de blocos",
        171 | 181 => "Falhas de gravação",
        172 | 182 => "Falhas de apagamento",
        173 | 177 => "Desgaste das células",
        174 => "Quedas de energia inesperadas",
        179 => "Blocos de reserva usados",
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
    let below: Vec<String> = attributes.iter().filter(|a| a.critical && a.limit > 0 && a.current <= a.limit).map(|a| attribute_name(a.id)).collect();
    let bad: Vec<String> = [5, 197, 198, 187].into_iter().filter(|id| raw(*id).is_some_and(|count| count > 0)).map(attribute_name).collect();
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
        out.push(words("Vezes ligado", Kind::Health, thousands(total), ""));
    }
    out.extend(attributes.iter().map(|a| {
        let limit = if a.limit > 0 { a.limit.to_string() } else { "nenhum".to_string() };
        let note = if a.critical { " · atributo crítico" } else { "" };
        words(format!("{:03} {}", a.id, attribute_name(a.id)), Kind::Smart, thousands(a.raw), format!("nota {} (pior {}, limite {limit}){note}", a.current, a.worst))
    }));
    out
}

fn attribute_name(id: u8) -> String {
    match smart_name(id) {
        "" => "Do fabricante".to_string(),
        name => name.to_string(),
    }
}

// --- Medidor de energia (EMI) ------------------------------------------------------------------------

struct EnergyMeter {
    path: String,
    handle: Handle,
    channels: Vec<String>,
    /// Energia (picowatt-hora) e instante (100 ns) da leitura anterior de cada canal.
    previous: Vec<(u64, u64)>,
}

impl EnergyMeter {
    fn open(path: String) -> Option<Self> {
        let handle = Handle::open(&path, GENERIC_READ.0)?;
        let version = u16_at(&handle.ask(IOCTL_EMI_GET_VERSION, &[], 2)?, 0);
        let size = u32_at(&handle.ask(IOCTL_EMI_GET_METADATA_SIZE, &[], 4)?, 0) as usize;
        let channels = parse_meter(version, &handle.ask(IOCTL_EMI_GET_METADATA, &[], size.clamp(8, 1 << 16))?);
        if channels.is_empty() {
            return None;
        }
        let mut meter = Self { path, handle, channels, previous: Vec::new() };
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

/// Os contadores "Thermal Zone Information" do Windows.
struct Zones {
    query: PDH_HQUERY,
    /// Temperatura em décimos de kelvin, em kelvin, o limite passivo e o
    /// desempenho permitido ao processador.
    counters: [Option<PDH_HCOUNTER>; 4],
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

    fn read(&mut self) -> (Vec<Zone>, Option<f32>) {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return Default::default();
        }
        let [precise, whole, limit, allowed] = self.counters.map(|counter| counter.map(instances).unwrap_or_default());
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
        (zones, allowed)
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
    paths.iter().enumerate().filter_map(|(index, path)| battery(path, index, several)).collect()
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
    let celsius = query(2, 4).map(|d| u32_at(&d, 0) as f32 / 10.0 - 273.15).filter(|c| plausible(*c));
    let mut readings = battery_readings(&info, status.as_deref(), celsius);
    if let Some(time) = battery_time(query(3, 4).map(|d| u32_at(&d, 0)), status.as_deref()) {
        readings.insert(readings.len().min(2), time);
    }
    if let Some(made) = query(5, 4).and_then(|d| made_in(&d)) {
        readings.push(words("Fabricada em", Kind::Device, made, ""));
    }
    for (name, value) in [("Fabricante", text(6)), ("Modelo", text(4)), ("Número de série", text(8))] {
        if !value.is_empty() {
            readings.push(words(name, Kind::Device, value, ""));
        }
    }
    Some(Device {
        key: format!("battery{index}"),
        title: if several { format!("Bateria {}", index + 1) } else { "Bateria".to_string() },
        short: if several { format!("Bateria {}", index + 1) } else { "Bateria".to_string() },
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
        Some(seconds) => words("Tempo restante", Kind::Health, format!("{} h {:02} min", seconds / 3600, seconds / 60 % 60), "no ritmo de agora"),
        None => words("Tempo restante", Kind::Health, NOT_REPORTED, "a bateria ainda está calculando"),
    })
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
        if let Some(millivolts) = known(u32_at(status, 8)) {
            out.push(number("Tensão", Kind::Voltage, millivolts as f32 / 1000.0, ""));
        }
    }
    if let Some(celsius) = celsius {
        out.push(number("Bateria", Kind::Temperature, celsius, ""));
    }
    if let (Some(designed), Some(full)) = (designed, full) {
        let detail = if relative { "carga cheia de hoje em relação à de fábrica".to_string() } else { format!("carga cheia: {} hoje, {} de fábrica", energy(full), energy(designed)) };
        out.push(words("Capacidade restante", Kind::Health, format!("{:.0} %", full as f32 / designed as f32 * 100.0), detail));
    }
    if let Some(cycles) = cycles {
        out.push(words("Ciclos de carga", Kind::Health, thousands(cycles as u64), ""));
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

const KINDS: [Kind; 8] = [Kind::Temperature, Kind::Fan, Kind::Power, Kind::Voltage, Kind::Current, Kind::Clock, Kind::Light, Kind::Percent];
const CLASSES: [Class; 5] = [Class::Processor, Class::Gpu, Class::Disk, Class::Board, Class::Battery];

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
        let kind = *KINDS.iter().find(|known| known.label() == kind)?;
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
        probe_label(self.kind.label(), &self.name)
    }

    /// O dispositivo, em poucas letras, quando `short` não diz qual é (o
    /// processador é um só e dispensa).
    pub fn device_short(&self) -> &str {
        if self.main || self.device == "cpu" || self.device == CORES { "" } else { &self.short }
    }

    /// O nome mais curto que ainda diz qual é.
    pub fn short(&self) -> &str {
        if self.main { &self.short } else { &self.name }
    }
}

fn probe_label(kind: &str, name: &str) -> String {
    if name.starts_with(kind) { name.to_string() } else { format!("{kind}: {name}") }
}

/// O nome de um sensor que não está presente, tirado da chave dele.
pub fn absent_label(key: &str) -> String {
    let mut parts = key.rsplitn(3, '|');
    match (parts.next(), parts.next()) {
        (Some(name), Some(kind)) => probe_label(kind, name),
        _ => "Sensor".to_string(),
    }
}

/// A frequência dos processadores só é lida com algo aberto; um sensor destes
/// no ícone pede a leitura sempre.
pub fn is_clock(key: &str) -> bool {
    key.rsplitn(3, '|').nth(1) == Some(Kind::Clock.label()) && (key.starts_with("cpu|") || key.starts_with(CORES))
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
    /// Todos os sensores que oscilam, um a um.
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
    out.push(number("Uso da GPU", Kind::Percent, adapter.usage, "o motor mais ocupado"));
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
            };
            out.push(number(name.clone(), kind, *value, source));
        }
        out.extend(vendor.words.iter().map(|(name, value)| words(*name, Kind::Health, value.clone(), source)));
        if let Some(state) = vendor.pstate {
            out.push(words("Estado de desempenho", Kind::Health, format!("P{state}"), "P0 é o mais rápido"));
        }
        let held = if vendor.limits.is_empty() { "nada".to_string() } else { vendor.limits.join(", ") };
        out.push(words("Contido agora por", Kind::Health, held, "o que segura o clock da placa neste instante"));
    }
    if adapter.power > 0.0 {
        // 100 % é o limite de energia da placa.
        out.push(number("Consumo em relação ao limite", Kind::Percent, adapter.power, "Windows").limited(Some(100.0), Alarm::Quiet));
    }
    out
}

const CPU_CLOCK: &str = "Frequência média";
/// O dispositivo de mentira dos processadores lógicos, um por linha.
pub const CORES: &str = "cores";
const CORES_TITLE: &str = "Frequência de cada processador lógico";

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
    /// Uma passada do coletor: placas de vídeo a cada tique; o resto, quando a
    /// thread dos sensores publicou leitura nova. `clocks`: a frequência média
    /// e a de cada processador lógico, se foram lidas agora.
    pub fn sample(&mut self, gpus: &crate::gpu::Meter, clocks: Option<(u32, &[u32])>) {
        start_reader();
        let now = crate::metrics::filetime_now();
        self.today = day(now);
        for probe in &mut self.probes {
            probe.now = None;
        }
        if let Some((mhz, cores)) = clocks.filter(|(mhz, _)| *mhz > 0) {
            self.note(range_key("cpu", Kind::Clock, CPU_CLOCK), mhz as f32, now);
            let average = number(CPU_CLOCK, Kind::Clock, mhz as f32, "");
            self.probe("cpu", Class::Processor, "Processador", "Processador", &average);
            self.guard.judge("cpu", "Processador", Class::Processor, None, &average, now);
            for (index, mhz) in cores.iter().enumerate() {
                let reading = number(core_name(index), Kind::Clock, *mhz as f32, "");
                self.note(range_key(CORES, Kind::Clock, &reading.name), *mhz as f32, now);
                self.probe(CORES, Class::Processor, CORES_TITLE, "Processador", &reading);
                self.guard.judge(CORES, "Processador", Class::Processor, None, &reading, now);
            }
        }
        let (mut temperatures, mut powers) = (Vec::new(), Vec::new());
        for (adapter, card) in gpus.adapters.iter().zip(card_names(gpus)) {
            let key = adapter.key();
            for reading in gpu_readings(adapter) {
                if let Value::Number(value) = reading.value {
                    self.note(range_key(&key, reading.kind, &reading.name), value, now);
                    self.probe(&key, Class::Gpu, &card, &adapter.name, &reading);
                    self.guard.judge(&key, &adapter.name, Class::Gpu, None, &reading, now);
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
        for probe in &mut self.probes {
            probe.hist.push(probe.now.unwrap_or(f32::NAN));
        }
        self.top_now = temperatures.iter().map(|(_, _, celsius)| *celsius).reduce(f32::max);
        self.top_hist.push(self.top_now.unwrap_or(f32::NAN));
        record(&mut self.temperatures, temperatures);
        record(&mut self.powers, powers);
        self.disk_now = hottest_disk;
        self.disk_hist.push(hottest_disk.unwrap_or(f32::NAN));
        self.cpu_hist.push(self.cpu_now.unwrap_or(f32::NAN));
        self.power_hist.push(processor.unwrap_or(f32::NAN));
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
        let same = |probe: &Probe| main && class == Class::Gpu && probe.main && probe.now.is_none() && probe.device == device && (probe.name == CARD || reading.name == CARD);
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
            Value::Text(text) => [text.clone(), String::new(), String::new(), String::new(), String::new()],
        };
        let key = format!("{device}|{}|{}", kind.label(), reading.name);
        let shown = if lock(&IN_POPUP).contains(&key) { "Sim" } else { "" }.to_string();
        Row {
            key,
            cells: vec![reading.name.clone(), now, low, average, high, at, shown, maker, own, alarm, kind.label().to_string(), detail],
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

/// Lê as regras gravadas.
pub fn load_rules(store: &crate::settings::Store) {
    *lock(&RULES) = store.with_prefix(RULE_PREFIX).filter_map(|(id, text)| Some((u64::from_str_radix(id, 16).ok()?, Rule::read(text)?))).collect();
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
            title: format!("{} — {name}", reading.name),
            unit: kind.unit(),
            now: kind.text(value),
            maker: reading.limit.map(|limit| kind.text(limit)),
            rule: own.unwrap_or(Rule { maker: limits.iter().any(|limit| limit.origin == Origin::Maker), low: pick(true), high: pick(false) }),
            custom: own.is_some(),
            whole: matches!(kind, Kind::Fan | Kind::Clock | Kind::Light),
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
    if m.mhz > 0 {
        each("cpu", "Processador", Class::Processor, None, &cpu_clock(m));
        for (index, mhz) in m.core_mhz.iter().enumerate() {
            each(CORES, "Processador", Class::Processor, None, &number(core_name(index), Kind::Clock, *mhz as f32, ""));
        }
    }
    for adapter in &m.gpus.adapters {
        let key = adapter.key();
        gpu_readings(adapter).iter().for_each(|reading| each(&key, &adapter.name, Class::Gpu, None, reading));
    }
    if let Some(snapshot) = snapshot() {
        for device in &snapshot.devices {
            device.readings.iter().for_each(|reading| each(&device.key, &device.short, device.class, device.limit, reading));
        }
    }
}

fn cpu_clock(m: &Metrics) -> Reading {
    number(CPU_CLOCK, Kind::Clock, m.mhz as f32, format!("média dos núcleos; a maior já vista é {} MHz", thousands(m.mhz_max as u64)))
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
                    (Alarm::Main, _, false) => "Processador quente",
                    (_, _, false) => "Sensor acima do limite",
                    (_, _, true) if reading.kind == Kind::Fan && value < 1.0 => "Ventoinha parada",
                    (_, _, true) => "Sensor abaixo do limite",
                };
                let what = if reading.alarm == Alarm::Main { name.to_string() } else { format!("{name}, {}", reading.name) };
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
            let slack = if matches!(kind, Kind::Temperature | Kind::Percent) { 5.0 } else { limit.value.abs() * 0.05 };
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
    let value = format!("{value:.3}");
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
    if let Some(snapshot) = snapshot() {
        for device in &snapshot.devices {
            for reading in &device.readings {
                if let Value::Number(value) = reading.value {
                    text.push_str(&log_line(&at, &device.title, &reading.name, reading.kind, value));
                }
            }
        }
    }
    for adapter in &m.gpus.adapters {
        for reading in gpu_readings(adapter) {
            if let Value::Number(value) = reading.value {
                text.push_str(&log_line(&at, &adapter.name, &reading.name, reading.kind, value));
            }
        }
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

/// Um sensor que está medindo agora (e não um dado fixo nem uma ausência).
pub fn measuring(row: &Row) -> bool {
    measures(&row.cells)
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
const BRANCHES: [(Kind, &str); 11] = [
    (Kind::Temperature, "Temperaturas"),
    (Kind::Fan, "Ventoinhas"),
    (Kind::Power, "Consumo"),
    (Kind::Voltage, "Tensões"),
    (Kind::Current, "Corrente"),
    (Kind::Clock, "Frequências"),
    (Kind::Percent, "Uso"),
    (Kind::Light, "Luminosidade"),
    (Kind::Health, "Saúde"),
    (Kind::Smart, "SMART"),
    (Kind::Device, "Dispositivo"),
];

/// O ramo de um tipo de medida: a posição entre os ramos e o nome.
pub fn kind_branch(kind: Kind) -> (usize, &'static str) {
    BRANCHES.iter().enumerate().find(|(_, (known, _))| *known == kind).map_or((BRANCHES.len(), ""), |(position, (_, name))| (position, *name))
}

/// As categorias que juntam os dispositivos de que pode haver vários.
pub const GATHERED: [&str; 3] = ["Placas de vídeo", "Discos", "Baterias"];

/// O caminho de um dispositivo na árvore: os que podem ser vários ficam juntos,
/// sob o nome do que são. `title` é o nome dele.
pub fn device_path(class: Class, title: &str) -> Vec<&str> {
    match class {
        Class::Gpu => vec![GATHERED[0], title],
        Class::Disk => vec![GATHERED[1], title],
        // Com uma só, o título não leva número, e ela não precisa de um nó a mais.
        Class::Battery if title != "Bateria" => vec![GATHERED[2], title],
        _ => vec![title],
    }
}

/// O ramo da árvore em que o sensor fica, dentro do dispositivo.
pub fn branch(row: &Row) -> Option<(usize, String)> {
    let kind = row.cells.get(CELL_KIND)?;
    let position = BRANCHES.iter().position(|(k, _)| k.label() == kind)?;
    Some((position, BRANCHES[position].1.to_string()))
}

/// As medidas de que esta é uma parte, pela chave (veja `sections::whole`). O
/// consumo da memória não está no do processador, e a tensão não tem um todo.
pub fn whole(row: &Row) -> Vec<String> {
    let mut parts = row.key.rsplitn(3, '|');
    let (Some(name), Some(label), Some(device)) = (parts.next(), parts.next(), parts.next()) else { return Vec::new() };
    let Some((kind, _)) = BRANCHES.iter().find(|(kind, _)| kind.label() == label) else { return Vec::new() };
    if device == CORES {
        return vec![format!("cpu|{label}|{CPU_CLOCK}")];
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

/// O nome de cada placa de vídeo; o de placas iguais leva um número.
fn card_names(gpus: &crate::gpu::Meter) -> Vec<String> {
    crate::sections::tell_apart(gpus.adapters.iter().map(|adapter| adapter.name.clone()).collect())
}

pub fn section(m: &Metrics) -> Data {
    watch();
    let mut data = Data::default();
    let today = crate::process::local_time(crate::metrics::filetime_now());
    let snapshot = snapshot();
    if snapshot.is_none() {
        data.pending = true;
        return data;
    }
    let devices = snapshot.as_ref().map_or(&[][..], |s| &s.devices[..]);
    let push = |data: &mut Data, device: &Device| {
        let group = data.group(device.title.as_str(), &device_path(device.class, &device.title));
        if device.class == Class::Processor && m.mhz > 0 {
            data.rows.push(m.sensors.row(&device.key, device.class, None, group, &cpu_clock(m), &today));
        }
        data.rows.extend(device.readings.iter().map(|reading| m.sensors.row(&device.key, device.class, device.limit, group, reading, &today)));
    };
    for device in devices.iter().filter(|d| d.class == Class::Processor) {
        push(&mut data, device);
    }
    for (adapter, name) in m.gpus.adapters.iter().zip(card_names(&m.gpus)) {
        let group = data.group(format!("Placa de vídeo — {name}"), &device_path(Class::Gpu, &name));
        let key = adapter.key();
        let before = data.rows.len();
        data.rows.extend(gpu_readings(adapter).iter().map(|reading| m.sensors.row(&key, Class::Gpu, None, group, reading, &today)));
        if data.rows.len() == before {
            data.rows.push(m.sensors.row(&key, Class::Gpu, None, group, &words("Sensores", Kind::Temperature, NOT_REPORTED, "o driver desta placa não os informa"), &today));
        }
    }
    for device in devices.iter().filter(|d| d.class != Class::Processor) {
        push(&mut data, device);
    }
    // Ficam sob a frequência média; sem o processador na lista, num grupo só deles.
    if m.mhz > 0 && m.core_mhz.len() > 1 {
        let group = if devices.iter().any(|d| d.class == Class::Processor) {
            0
        } else {
            data.group(CORES_TITLE, &[])
        };
        data.rows.extend(m.core_mhz.iter().enumerate().map(|(index, mhz)| m.sensors.row(CORES, Class::Processor, None, group, &number(core_name(index), Kind::Clock, *mhz as f32, ""), &today)));
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_varios_ficam_juntos() {
        assert_eq!(device_path(Class::Disk, "SSD — disco 0, C:"), ["Discos", "SSD — disco 0, C:"]);
        assert_eq!(device_path(Class::Gpu, "GTX"), ["Placas de vídeo", "GTX"]);
        assert_eq!((device_path(Class::Board, "Placa-mãe").len(), device_path(Class::Battery, "Bateria").len(), device_path(Class::Battery, "Bateria 2").len()), (1, 1, 2));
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
        assert_eq!(text_of(&health, "Vida útil usada"), "3 %");
        assert_eq!(text_of(&health, "Reserva de blocos"), "100 %");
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

    fn smart_page(entries: &[(u8, u8, u8, u64)]) -> Vec<u8> {
        let mut page = vec![0u8; 512];
        for (i, (id, flags, current, raw)) in entries.iter().enumerate() {
            put(&mut page, 2 + i * 12, &[*id, *flags, 0, *current, *current]);
            put(&mut page, 7 + i * 12, &raw.to_le_bytes()[..6]);
        }
        page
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
        put(&mut info, 12, &50_000u32.to_le_bytes());
        put(&mut info, 16, &45_000u32.to_le_bytes());
        put(&mut info, 32, &321u32.to_le_bytes());
        let status: Vec<u8> = [2u32, 22_500, 11_400, -12_500i32 as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
        let list = battery_readings(&info, Some(&status), None);
        let value = |name: &str| list.iter().find(|r| r.name == name).map(|r| r.value.clone());
        assert_eq!(value("Carga"), Some(Value::Number(50.0)));
        assert_eq!(value("Taxa de carga ou descarga"), Some(Value::Number(12.5)));
        assert_eq!(value("Tensão"), Some(Value::Number(11.4)));
        assert_eq!(text_of(&list, "Capacidade restante"), "90 %");
        assert_eq!(text_of(&list, "Ciclos de carga"), "321");
        assert_eq!(text_of(&list, "Química"), "LiP");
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
        assert!(Probe::parse("x").is_none() && Probe::parse("1\t9\tTemperatura\t0\ta\tb\tc\td").is_none());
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
        let row = |name: &str, point: &str| critical_point(&[("CriticalTripPoint".to_string(), point.to_string()), ("InstanceName".to_string(), name.to_string())]);
        let (id, celsius) = row("ACPI\\ThermalZone\\TZ00_0", "3782").unwrap();
        assert_eq!((id.as_str(), celsius.round()), ("TZ00", 105.0));
        assert_eq!(zone_id("\\_TZ.TZ00"), "TZ00");
        assert_eq!(zone_id("\\_TZ.THM_"), "THM");
        assert_eq!(row("ACPI\\ThermalZone\\TZ00_0", "2732"), None);
    }

    #[test]
    fn chip_da_placa() {
        let measures = crate::superio::Measures { fans: vec![(1, 900.0), (2, 0.0)], volts: vec![("Entrada 1".into(), 1.0, false)], temperatures: vec![("Placa-mãe".into(), 34.0)] };
        let names = |list: Vec<Reading>| list.into_iter().map(|r| r.name).collect::<Vec<_>>();
        assert_eq!(names(chip_readings("chip de teste", &measures)), ["Placa-mãe", "Ventoinha 1", "Conectores sem rotação", "Entrada 1"]);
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
        assert_eq!(text(Some(7500)), Some(Value::Text("2 h 05 min".into())));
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
    fn nomes_das_zonas() {
        assert_eq!(zone_name("\\_TZ.THM0"), "Zona THM0");
        assert_eq!(zone_name("\\_SB.PCI0.TZ00"), "Zona TZ00");
        assert_eq!(zone_name("CPUZ"), "Zona CPUZ");
    }
}
