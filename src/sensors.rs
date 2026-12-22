//! Seção "Sensores": temperaturas, consumo, ventoinhas, tensões e a saúde dos
//! discos e da bateria, só com o que o Windows entrega sem um driver próprio
//! no kernel.
//!
//! - **Discos**: temperatura e saúde pelo driver de armazenamento (a página de
//!   saúde do NVMe; os atributos SMART nos SATA).
//! - **Processador**: o medidor de energia que o Windows expõe em algumas
//!   máquinas (EMI). A temperatura de cada núcleo exige um driver no kernel.
//! - **Placa-mãe**: as zonas térmicas da ACPI, pelos contadores do Windows.
//! - **Bateria**: o driver de cada bateria.
//! - **GPU**: o que `gpu` e `gpuvendor` já leem.
//!
//! Discos e baterias podem demorar a responder: tudo o que não é GPU é lido
//! numa thread à parte, que publica um retrato. Com alguém olhando
//! (`watch`), ela lê a cada poucos segundos; sem ninguém, bem mais devagar, e
//! só o que não acorda um disco parado.

use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CR_SUCCESS,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, GetLogicalDrives, OPEN_EXISTING};
use windows::Win32::Storage::IscsiDisc::{ATA_PASS_THROUGH_EX, IOCTL_ATA_PASS_THROUGH};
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
    Clock,
    Percent,
    /// Desgaste, horas de uso, erros: não oscila, não tem mínimo nem máximo.
    Health,
    /// Um atributo SMART como o disco o informa.
    Smart,
    /// O que identifica o dispositivo.
    Device,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Temperature => "Temperatura",
            Kind::Fan => "Ventoinha",
            Kind::Power => "Consumo",
            Kind::Voltage => "Tensão",
            Kind::Clock => "Frequência",
            Kind::Percent => "Uso",
            Kind::Health => "Saúde",
            Kind::Smart => "SMART",
            Kind::Device => "Dispositivo",
        }
    }

    fn text(self, value: f32) -> String {
        let number = |places: usize| format!("{value:.places$}").replace('.', ",");
        match self {
            // Quase todo sensor informa graus inteiros: a casa só aparece quando há.
            Kind::Temperature if (value - value.round()).abs() < 0.05 => format!("{} °C", number(0)),
            Kind::Temperature => format!("{} °C", number(1)),
            Kind::Fan if value < 1.0 => "Parada".to_string(),
            Kind::Fan => format!("{} RPM", thousands(value as u64)),
            Kind::Power => format!("{} W", number(1)),
            Kind::Voltage => format!("{} V", number(3)),
            Kind::Clock => format!("{} MHz", thousands(value.max(0.0) as u64)),
            _ => format!("{} %", number(0)),
        }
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
}

fn number(name: impl Into<String>, kind: Kind, value: f32, detail: impl Into<String>) -> Reading {
    Reading { name: name.into(), kind, value: Value::Number(value), detail: detail.into() }
}

fn words(name: impl Into<String>, kind: Kind, value: impl Into<String>, detail: impl Into<String>) -> Reading {
    Reading { name: name.into(), kind, value: Value::Text(value.into()), detail: detail.into() }
}

const NOT_REPORTED: &str = "não informado";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Class {
    Processor,
    Board,
    Disk,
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
}

/// Uma leitura completa da thread dos sensores.
#[derive(Default)]
struct Snapshot {
    devices: Vec<Device>,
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

fn watched() -> bool {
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
    zones_tried: bool,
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
        if !self.zones_tried {
            self.zones_tried = true;
            self.zones = Zones::open();
        }
        if due(self.disks_read, if watched { DISK_WATCHED } else { DISK_IDLE }) {
            self.disks_read = Some(Instant::now());
            for disk in &mut self.disks {
                // Sem ninguém olhando, um disco de pratos ou externo fica em
                // paz: perguntar a toda hora não o deixaria descansar.
                if watched || !(disk.rotational || disk.bus == BUS_USB) {
                    disk.read();
                } else {
                    disk.forget_temperature();
                }
            }
        }
        let mut devices = vec![self.processor_device()];
        devices.extend(self.disks.iter().map(Disk::device));
        devices.push(self.board_device());
        devices.extend(batteries());
        self.generation += 1;
        let fresh = Arc::new(Snapshot { devices, generation: self.generation });
        *SNAPSHOT.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(fresh);
    }

    fn enumerate(&mut self) {
        if self.processor.is_empty() {
            let name = crate::extras::reg_value(HKEY_LOCAL_MACHINE, "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString");
            self.processor = name.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        // A lista vem do gerenciador de dispositivos: nenhum disco é tocado. Os
        // que continuam mantêm o que já foi lido; só os novos são abertos.
        let mut paths = interfaces(&GUID_DEVINTERFACE_DISK);
        if paths.is_empty() {
            paths = (0..16).map(|number| format!("\\\\.\\PhysicalDrive{number}")).filter(|path| Handle::open(path, 0).is_some()).collect();
        }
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

    fn processor_device(&mut self) -> Device {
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
        if self.meters.is_empty() {
            readings.push(words("Consumo", Kind::Power, NOT_REPORTED, "esta máquina não expõe ao Windows o medidor de energia do processador"));
        }
        readings.push(words("Temperatura dos núcleos", Kind::Temperature, NOT_REPORTED, "o Windows não a entrega: só um driver próprio no kernel consegue lê-la"));
        Device {
            key: "cpu".to_string(),
            title: if self.processor.is_empty() { "Processador".to_string() } else { format!("Processador — {}", self.processor) },
            short: "Processador".to_string(),
            class: Class::Processor,
            readings,
            temperature: None,
            power: any.then_some(whole),
        }
    }

    fn board_device(&mut self) -> Device {
        let mut readings = Vec::new();
        let zones = self.zones.as_mut().map(Zones::read).unwrap_or_default();
        let mut hottest = None;
        for zone in zones {
            hottest = Some(zone.celsius.max(hottest.unwrap_or(f32::MIN)));
            let mut detail = "zona térmica da ACPI; em muitas placas o valor não muda".to_string();
            if let Some(limit) = zone.passive_limit.filter(|limit| *limit < 99.5) {
                detail = format!("a placa está limitando o desempenho a {limit:.0} % para esfriar");
            }
            readings.push(number(zone.name, Kind::Temperature, zone.celsius, detail));
        }
        if readings.is_empty() {
            readings.push(words("Zonas térmicas", Kind::Temperature, NOT_REPORTED, "o firmware desta placa não as informa ao Windows"));
        }
        readings.push(words("Ventoinhas e tensões", Kind::Fan, NOT_REPORTED, "o Windows não as entrega: só um driver próprio no kernel consegue lê-las"));
        Device {
            key: "board".to_string(),
            title: "Placa-mãe".to_string(),
            short: "Placa-mãe".to_string(),
            class: Class::Board,
            readings,
            temperature: hottest,
            power: None,
        }
    }
}

// --- Falar com os dispositivos ---------------------------------------------------------------

/// Um dispositivo aberto, fechado ao sair de cena.
struct Handle(HANDLE);

// SAFETY: um HANDLE de dispositivo pode ser usado de qualquer thread.
unsafe impl Send for Handle {}

impl Handle {
    /// `access`: 0 basta para as consultas que não leem o conteúdo.
    fn open(path: &str, access: u32) -> Option<Self> {
        let path = wide(path);
        unsafe { CreateFileW(PCWSTR(path.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
            .ok()
            .map(Self)
    }

    /// Um pedido ao driver: devolve o que ele escreveu, até `room` bytes.
    fn ask(&self, code: u32, input: &[u8], room: usize) -> Option<Vec<u8>> {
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

/// Os caminhos dos dispositivos presentes de uma classe de interface.
fn interfaces(class: &GUID) -> Vec<String> {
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
fn u16_at(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    u32_at(data, at) as u64 | (u32_at(data, at + 4) as u64) << 32
}

/// Texto ASCII a partir de `at`, até o zero.
fn ascii_at(data: &[u8], at: usize) -> String {
    let bytes = data.get(at..).unwrap_or_default();
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    bytes[..end].iter().filter(|b| (32..127).contains(*b)).map(|b| *b as char).collect::<String>().trim().to_string()
}

fn utf16(data: &[u8]) -> String {
    let units: Vec<u16> = data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&units).trim().to_string()
}

// --- Discos ---------------------------------------------------------------------------------------

const BUS_ATA: u32 = 3;
const BUS_USB: u32 = 7;
const BUS_SATA: u32 = 11;
const BUS_NVME: u32 = 17;

fn bus_name(bus: u32) -> &'static str {
    match bus {
        1 => "SCSI",
        2 => "ATAPI",
        BUS_ATA => "ATA",
        4 => "FireWire",
        6 => "Fibre Channel",
        BUS_USB => "USB",
        8 => "RAID",
        9 => "iSCSI",
        10 => "SAS",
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
struct Disk {
    path: String,
    number: u32,
    /// O descritor já foi lido? Um disco que estava parado espera acordar.
    identified: bool,
    /// O disco responde se está parado (comando que não o acorda)?
    tells_power: Option<bool>,
    model: String,
    serial: String,
    firmware: String,
    bus: u32,
    bytes: u64,
    rotational: bool,
    letters: Vec<String>,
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
fn instance_id(path: &str) -> String {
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
}

/// Um comando ATA: recurso, contagem, endereço (baixo, meio, alto), unidade e
/// comando.
type Command = [u8; 7];
const CHECK_POWER_MODE: Command = [0, 0, 0, 0, 0, 0xA0, 0xE5];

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
fn property(id: u32) -> Vec<u8> {
    [id.to_le_bytes(), 0u32.to_le_bytes(), [0; 4]].concat()
}

impl Disk {
    /// Um disco recém-encontrado. Só o número dele é perguntado, e disso o
    /// Windows sabe sem falar com o disco; o resto espera por `read`.
    fn open(path: String) -> Option<Self> {
        let handle = Handle::open(&path, 0)?;
        let number = handle.ask(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], 12).filter(|d| d.len() >= 12).map(|d| u32_at(&d, 4))?;
        // O nome que o Windows guardou no registro, até o disco ser identificado.
        let model = crate::extras::reg_value(HKEY_LOCAL_MACHINE, &format!("SYSTEM\\CurrentControlSet\\Enum\\{}", instance_id(&path)), "FriendlyName");
        Some(Self { path, number, model: model.trim().to_string(), ..Default::default() })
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
        }
        // Propriedade 7: perde tempo buscando a trilha? Então tem pratos.
        self.rotational = handle.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(7), 16).is_some_and(|d| d.get(8).is_some_and(|yes| *yes != 0));
        self.bytes = handle.ask(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256).map_or(0, |d| u64_at(&d, 24));
    }

    fn forget_temperature(&mut self) {
        self.temperature = None;
        self.temperatures.clear();
    }

    /// O disco está parado? Primeiro pelo Windows, que sabe dos que ele mesmo
    /// desligou; depois pelo próprio disco, que pode ter parado sozinho.
    fn sleeping(&mut self, handle: &Handle) -> bool {
        let mut on = BOOL(1);
        if unsafe { GetDevicePowerState(handle.0, &mut on) }.as_bool() && !on.as_bool() {
            return true;
        }
        if !self.rotational || !matches!(self.bus, BUS_ATA | BUS_SATA) || self.tells_power == Some(false) {
            return false;
        }
        let state = self.writable().and_then(|h| ata(&h, CHECK_POWER_MODE, 0)).map(|(registers, _)| registers);
        self.tells_power = Some(state.is_some());
        state.is_some_and(|registers| registers.standby())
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
            let list = handle.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(52), 24 + 16 * 16).map(|d| parse_temperatures(&d)).unwrap_or_default();
            if self.by_driver.is_none() {
                self.by_driver = Some(!list.is_empty());
            }
            self.temperature = main_temperature(&list);
            self.temperatures = list;
        }
        if due(self.health_read, HEALTH_EVERY) {
            self.health_read = Some(Instant::now());
            self.read_health(&handle);
        }
    }

    fn read_health(&mut self, handle: &Handle) {
        if self.bus == BUS_NVME {
            // Propriedade 50, protocolo NVMe (3), página de registro (2),
            // número 2 = saúde, 512 bytes logo depois do pedido.
            let mut query = [50u32, 0, 3, 2, 2, 0, 40, 512, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
            query.resize(48 + 512, 0);
            let ask = |h: &Handle| h.ask(IOCTL_STORAGE_QUERY_PROPERTY, &query, query.len());
            let reply = ask(handle).or_else(|| self.writable().and_then(|h| ask(&h)));
            let page = reply.and_then(|d| {
                let start = 8 + u32_at(&d, 24) as usize;
                d.get(start..start + 512).map(<[u8]>::to_vec)
            });
            if let Some(page) = page {
                let (celsius, health) = parse_nvme_health(&page);
                self.health = health;
                self.temperature_from_health(celsius);
                return;
            }
        }
        // SMART: direto do disco nos SATA; nos outros, o que o driver guardar
        // para o aviso de falha.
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
        self.temperatures = celsius.map(|value| number("Disco", Kind::Temperature, value, "")).into_iter().collect();
    }

    fn device(&self) -> Device {
        let model = if self.model.is_empty() { "Disco sem nome".to_string() } else { self.model.clone() };
        let place = if self.letters.is_empty() { format!("disco {}", self.number) } else { format!("disco {}, {}", self.number, self.letters.join(" ")) };
        let mut readings = Vec::new();
        if self.asleep {
            readings.push(words("Temperatura", Kind::Temperature, "em repouso", "o disco está parado para economizar energia; ler o sensor o acordaria"));
        } else if self.temperatures.is_empty() {
            readings.push(words("Temperatura", Kind::Temperature, NOT_REPORTED, if self.bus == BUS_USB { "a maioria dos adaptadores USB não repassa o sensor" } else { "" }));
        } else {
            readings.extend(self.temperatures.iter().cloned());
        }
        if self.health.is_empty() {
            readings.push(words("Estado", Kind::Health, NOT_REPORTED, ""));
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
            key: format!("disk|{}", self.path),
            title: format!("{model} — {place}"),
            short: model,
            class: Class::Disk,
            readings,
            temperature: self.temperature,
            power: None,
        }
    }
}

/// Uma quantidade de dados como os fabricantes de discos contam (base 1000).
fn amount(bytes: f64) -> String {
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

/// `STORAGE_TEMPERATURE_DATA_DESCRIPTOR`: os limites e cada sensor.
fn parse_temperatures(d: &[u8]) -> Vec<Reading> {
    const UNKNOWN: i16 = i16::MIN;
    let limit = |at: usize| Some(u16_at(d, at) as i16).filter(|v| *v != UNKNOWN && *v > 0);
    let (critical, warning) = (limit(8), limit(10));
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
            Some(number(name, Kind::Temperature, raw as f32, detail))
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
        if warnings.is_empty() { words("Estado", Kind::Health, "Sem alertas", "o que o próprio disco declara") } else { words("Estado", Kind::Health, "Alerta", warnings.join("; ")) },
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
fn hours(total: u64) -> String {
    match total / 24 {
        0 => format!("{} h", thousands(total)),
        1 => format!("{} h (1 dia)", thousands(total)),
        days => format!("{} h ({} dias)", thousands(total), thousands(days)),
    }
}

fn minutes(total: u64) -> String {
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
        words("Estado", Kind::Health, "Falha prevista", why)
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
    celsius: f32,
    /// % do desempenho que a placa permite para não esquentar.
    passive_limit: Option<f32>,
}

/// Os contadores "Thermal Zone Information" do Windows.
struct Zones {
    query: PDH_HQUERY,
    /// Temperatura em décimos de kelvin, em kelvin, e o limite passivo.
    counters: [Option<PDH_HCOUNTER>; 3],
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
                ]
                .map(|path| {
                    let mut counter = PDH_HCOUNTER::default();
                    (PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0).then_some(counter)
                }),
            };
            // Sem temperatura nenhuma não há o que ler (o `drop` fecha a consulta).
            (zones.counters[0].is_some() || zones.counters[1].is_some()).then_some(zones)
        }
    }

    fn read(&mut self) -> Vec<Zone> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return Vec::new();
        }
        let [precise, whole, limit] = self.counters.map(|counter| counter.map(instances).unwrap_or_default());
        whole
            .keys()
            .chain(precise.keys())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|name| {
                let kelvin = precise.get(name).filter(|v| **v > 0.0).map(|v| v / 10.0).or_else(|| whole.get(name).copied())?;
                let celsius = (kelvin - 273.15) as f32;
                (kelvin > 0.0 && plausible(celsius)).then(|| Zone { name: zone_name(name), celsius, passive_limit: limit.get(name).map(|v| *v as f32) })
            })
            .collect()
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
    })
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

/// Uma linha dos gráficos de temperatura ou de consumo.
pub struct Track {
    key: String,
    pub name: String,
    pub now: Option<f32>,
    pub hist: History,
}

/// O que o coletor guarda dos sensores a cada tique.
#[derive(Default)]
pub struct Board {
    /// Mínimo e máximo de cada sensor desde que o programa abriu (ou desde
    /// que o usuário os zerou).
    ranges: HashMap<u64, (f32, f32)>,
    generation: u64,
    /// Uma linha por dispositivo com temperatura e por dispositivo com consumo.
    pub temperatures: Vec<Track>,
    pub powers: Vec<Track>,
    /// A maior temperatura entre os discos e o consumo do processador, para
    /// os gráficos personalizados.
    pub disk_hist: History,
    pub power_hist: History,
}

fn range_key(device: &str, kind: Kind, name: &str) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    (device, kind, name).hash(&mut hasher);
    hasher.finish()
}

/// Cada número que uma placa de vídeo informa: tipo, nome, valor e detalhe.
fn gpu_values(adapter: &GpuLive, mut each: impl FnMut(Kind, &str, f32, &str)) {
    match &adapter.vendor {
        Some(vendor) if !vendor.temperatures.is_empty() => vendor.temperatures.iter().for_each(|(name, value)| each(Kind::Temperature, name, *value, vendor.source)),
        _ if adapter.temperature > 0.0 => each(Kind::Temperature, "Placa", adapter.temperature, "Windows"),
        _ => {}
    }
    let vendor = adapter.vendor.as_ref();
    let source = vendor.map_or("", |v| v.source);
    if let Some(rpm) = vendor.and_then(|v| v.fan_rpm) {
        each(Kind::Fan, "Ventoinha", rpm, source);
    } else if adapter.fan > 0 {
        each(Kind::Fan, "Ventoinha", adapter.fan as f32, "Windows");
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
        for (kind, name, value) in rest {
            if let Some(value) = value {
                each(kind, name, value, source);
            }
        }
    }
    if adapter.power > 0.0 {
        each(Kind::Percent, "Consumo em relação ao limite", adapter.power, "Windows");
    }
}

fn gpu_key(adapter: &GpuLive) -> String {
    format!("gpu{:X}", adapter.luid)
}

const CPU_CLOCK: &str = "Frequência média";

fn record(tracks: &mut Vec<Track>, now: Vec<(String, String, f32)>) {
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
    /// thread dos sensores publicou leitura nova. `mhz`: 0 sem leitura.
    pub fn sample(&mut self, gpus: &crate::gpu::Meter, mhz: u32) {
        start_reader();
        if mhz > 0 {
            self.note(range_key("cpu", Kind::Clock, CPU_CLOCK), mhz as f32);
        }
        let (mut temperatures, mut powers) = (Vec::new(), Vec::new());
        for adapter in &gpus.adapters {
            let key = gpu_key(adapter);
            gpu_values(adapter, |kind, name, value, _| {
                self.note(range_key(&key, kind, name), value);
            });
            if adapter.temperature > 0.0 {
                temperatures.push((key.clone(), adapter.name.clone(), adapter.temperature));
            }
            if let Some(watts) = adapter.vendor.as_ref().and_then(|v| v.power) {
                powers.push((key, adapter.name.clone(), watts));
            }
        }
        let (mut hottest_disk, mut processor) = (0.0f32, 0.0);
        if let Some(snapshot) = snapshot() {
            if snapshot.generation != self.generation {
                self.generation = snapshot.generation;
                for device in &snapshot.devices {
                    for reading in &device.readings {
                        if let Value::Number(value) = reading.value {
                            self.note(range_key(&device.key, reading.kind, &reading.name), value);
                        }
                    }
                }
            }
            for device in &snapshot.devices {
                if let Some(celsius) = device.temperature {
                    temperatures.push((device.key.clone(), device.short.clone(), celsius));
                    if device.class == Class::Disk {
                        hottest_disk = hottest_disk.max(celsius);
                    }
                }
                if let Some(watts) = device.power {
                    // O processador na frente, como na lista.
                    powers.insert(0, (device.key.clone(), device.short.clone(), watts));
                    processor = watts;
                }
            }
        }
        record(&mut self.temperatures, temperatures);
        record(&mut self.powers, powers);
        self.disk_hist.push(hottest_disk);
        self.power_hist.push(processor);
    }

    fn note(&mut self, key: u64, value: f32) {
        let range = self.ranges.entry(key).or_insert((value, value));
        *range = (range.0.min(value), range.1.max(value));
    }

    /// Recomeça os mínimos e máximos a partir de agora.
    pub fn reset_ranges(&mut self) {
        self.ranges.clear();
        // O retrato atual conta de novo, para as colunas não ficarem vazias.
        self.generation = 0;
    }

    fn row(&self, device: &str, group: usize, reading: &Reading) -> Row {
        let (now, low, high) = match &reading.value {
            Value::Number(value) => {
                let (low, high) = self.ranges.get(&range_key(device, reading.kind, &reading.name)).copied().unwrap_or((*value, *value));
                (reading.kind.text(*value), reading.kind.text(low), reading.kind.text(high))
            }
            Value::Text(text) => (text.clone(), String::new(), String::new()),
        };
        Row {
            key: format!("{device}|{}|{}", reading.kind.label(), reading.name),
            cells: vec![reading.name.clone(), now, low, high, reading.kind.label().to_string(), reading.detail.clone()],
            icon: String::new(),
            group,
        }
    }
}

// --- A seção -------------------------------------------------------------------------------------------------------

/// Um sensor que está medindo agora (e não um dado fixo nem uma ausência).
pub fn measuring(row: &Row) -> bool {
    row.cells.get(2).is_some_and(|low| !low.is_empty())
}

pub fn section(m: &Metrics) -> Data {
    watch();
    let mut data = Data::default();
    let snapshot = snapshot();
    let devices = snapshot.as_ref().map_or(&[][..], |s| &s.devices[..]);
    let push = |data: &mut Data, device: &Device| {
        data.groups.push(device.title.clone());
        let group = data.groups.len() - 1;
        if device.class == Class::Processor && m.mhz > 0 {
            data.rows.push(m.sensors.row(&device.key, group, &number(CPU_CLOCK, Kind::Clock, m.mhz as f32, format!("média dos núcleos; a maior já vista é {} MHz", thousands(m.mhz_max as u64)))));
        }
        data.rows.extend(device.readings.iter().map(|reading| m.sensors.row(&device.key, group, reading)));
    };
    for device in devices.iter().filter(|d| d.class == Class::Processor) {
        push(&mut data, device);
    }
    if snapshot.is_none() {
        data.groups.push("Sensores".to_string());
        data.rows.push(Row { key: "loading".into(), cells: vec!["Lendo os sensores…".into(), String::new(), String::new(), String::new(), String::new(), String::new()], ..Default::default() });
    }
    for adapter in &m.gpus.adapters {
        data.groups.push(format!("Placa de vídeo — {}", adapter.name));
        let (key, group) = (gpu_key(adapter), data.groups.len() - 1);
        let before = data.rows.len();
        gpu_values(adapter, |kind, name, value, source| data.rows.push(m.sensors.row(&key, group, &number(name, kind, value, source))));
        if data.rows.len() == before {
            data.rows.push(m.sensors.row(&key, group, &words("Sensores", Kind::Temperature, NOT_REPORTED, "o driver desta placa não os informa")));
        }
    }
    for device in devices.iter().filter(|d| d.class != Class::Processor) {
        push(&mut data, device);
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn minimos_e_maximos() {
        let mut board = Board::default();
        let key = range_key("disk0", Kind::Temperature, "Disco");
        for value in [40.0, 38.0, 47.5] {
            board.note(key, value);
        }
        let row = board.row("disk0", 0, &number("Disco", Kind::Temperature, 41.0, ""));
        assert_eq!(row.cells[1..4], ["41 °C", "38 °C", "47,5 °C"]);
        assert!(measuring(&row));
        assert!(!measuring(&board.row("disk0", 0, &words("Estado", Kind::Health, "Sem alertas", ""))));
        board.reset_ranges();
        assert_eq!(board.row("disk0", 0, &number("Disco", Kind::Temperature, 41.0, "")).cells[2], "41 °C");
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
