//! Seção "Discos": a ficha completa de cada disco físico, como a das placas de
//! vídeo.
//!
//! - **Agora** e **Saúde**: o que as threads de `diskload` e de `sensors` já leem
//!   (carga, velocidade, temperatura, estado, SMART).
//! - **O que muda pouco**: identificação, tamanho e setores, conexão, recursos,
//!   energia, estatísticas e autotestes, que o disco responde (`pages` interpreta),
//!   e o que o Windows sabe da controladora, das partições e dos volumes.
//!
//! Tudo o que fala com um disco corre numa thread à parte: um com defeito pode
//! demorar a responder. Um disco parado não é acordado: a ficha dele se completa
//! quando ele voltar, ou com F5. Só há leituras; nada é gravado nem mudado.

mod card;
mod journal;
mod optical;
mod pages;
mod spaces;
mod volumes;

pub use journal::noted as recorded;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    ALLOC_LOG_CONF, CM_Free_Log_Conf_Handle, CM_Free_Res_Des_Handle, CM_Get_First_Log_Conf, CM_Get_Next_Res_Des, CM_Get_Res_Des_Data, CM_Get_Res_Des_Data_Size, CM_RESTYPE, ResType_DMA, ResType_IO, ResType_IRQ, ResType_Mem, ResType_MemLarge,
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_DevNode_PropertyW, CM_Get_DevNode_Status, CM_Get_Device_IDW, CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL, CM_LOCATE_DEVNODE_PHANTOM,
    CM_Locate_DevNodeW, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows::Win32::Foundation::{DEVPROPKEY, GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetLogicalDrives, GetVolumeInformationW, GetVolumePathNamesForVolumeNameW, QueryDosDeviceW};
use windows::Win32::Storage::IscsiDisc::IOCTL_SCSI_GET_ADDRESS;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows::Win32::System::Ioctl::{
    FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_IS_VOLUME_DIRTY, IOCTL_DISK_GET_CACHE_INFORMATION, IOCTL_DISK_GET_DISK_ATTRIBUTES, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_STORAGE_QUERY_PROPERTY,
};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::UI::Shell::{IShellItem2, SHCreateItemFromParsingName, PropertiesSystem::PSGetPropertyKeyFromName};
use windows::core::{GUID, PCWSTR, w};

use crate::metrics::Metrics;
use crate::perf::{bytes, percent_text, thousands};
use crate::sections::{Data, Row};
use crate::sensors::{self, BUS_ATA, BUS_NVME, BUS_RAID, BUS_SATA, BUS_USB, Disk, Handle, Kind, NOT_REPORTED, Reading, Value, amount, bus_name, property, u16_at, u32_at, u64_at};
use crate::ui::wide;
use pages::{Ata, Layout, Nvme, Partition, exact};

#[derive(Clone, Debug, Default, PartialEq)]
struct Line {
    item: String,
    value: String,
    detail: String,
    /// Arquivo ou unidade da linha (ícone, Explorar, Propriedades).
    icon: String,
}

fn line(item: impl Into<String>, value: impl ToString, detail: impl Into<String>) -> Line {
    Line { item: item.into(), value: value.to_string(), detail: detail.into(), icon: String::new() }
}

fn yes_no(on: bool) -> &'static str {
    if on { "Sim" } else { "Não" }
}

// Os assuntos de um disco, na ordem em que aparecem.
const NOW: &str = "Agora";
const HEALTH: &str = "Saúde";
const IDENTITY: &str = "Identificação";
const SIZE: &str = "Tamanho e setores";
const PARTITIONS: &str = "Partições e volumes";
const CONNECTION: &str = "Conexão e controladora";
const FEATURES: &str = "Recursos";
const POWER: &str = "Energia";
const STATISTICS: &str = "Estatísticas do disco";
const SELFTESTS: &str = "Autotestes";
const SMART: &str = "SMART";
const ERRORS: &str = "Registro de erros";
// Os ramos da página.
const DISKS: &str = "Discos";
const DRIVES: &str = "Unidades ópticas";
const POOLS: &str = "Espaços de Armazenamento";
const RULES: &str = "Regras do Windows para os discos";
const PAST: &str = "Discos que já estiveram aqui";
const SUBJECTS: [&str; 12] = [NOW, HEALTH, IDENTITY, SIZE, PARTITIONS, CONNECTION, FEATURES, POWER, STATISTICS, ERRORS, SELFTESTS, SMART];

/// A ficha de um disco: o que não muda a cada segundo.
#[derive(Clone, Default)]
struct Sheet {
    path: String,
    number: u32,
    title: String,
    /// Estava parado e não foi perguntado.
    asleep: bool,
    /// O disco já respondeu ao que não muda.
    known: bool,
    bytes: u64,
    lines: Vec<(&'static str, Line)>,
    /// O que é relido de tempos em tempos: a tabela de partições em `SIZE`…
    table: Vec<Line>,
    /// …e cada partição, com o nome dela.
    partitions: Vec<(String, Vec<Line>)>,
    /// O que o Windows anotou e o serviço de armazenamento sabe dele.
    notes: Vec<(&'static str, Line)>,
    /// A porta da controladora ("\\Device\\RaidPort0"), que os eventos citam.
    port: String,
    serial: String,
}

/// O que custa caro saber: o registro de eventos e o WMI. Uma vez ao abrir a página, no F5
/// e, com ela aberta, a cada `DEEP_EVERY`.
#[derive(Default)]
struct Deep {
    journal: journal::Journal,
    ciphers: Vec<volumes::Cipher>,
    shadows: Vec<(String, Line)>,
    storage: spaces::Storage,
    rules: Vec<Line>,
}

/// O que não é de um disco só.
#[derive(Default)]
struct Shared {
    drives: Vec<optical::Drive>,
    pools: Vec<spaces::Pool>,
    rules: Vec<Line>,
    past: Vec<Line>,
}

struct State {
    sheets: Option<Arc<Vec<Sheet>>>,
    at: Option<Instant>,
    loading: bool,
    /// Reler tudo, acordando quem estiver parado.
    wake: bool,
    shared: Option<Arc<Shared>>,
    deep: Option<Arc<Deep>>,
    deep_at: Option<Instant>,
    deep_loading: bool,
}

static STATE: Mutex<State> = Mutex::new(State { sheets: None, at: None, loading: false, wake: false, shared: None, deep: None, deep_at: None, deep_loading: false });
const DEEP_EVERY: Duration = Duration::from_secs(600);
/// De quanto em quanto se veem discos novos, letras e espaço livre.
const REFRESH_EVERY: Duration = Duration::from_secs(10);

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// F5: relê tudo, inclusive os discos parados, que acordam.
pub fn invalidate() {
    let mut state = state();
    (state.at, state.wake, state.deep_at) = (None, true, None);
}

// --- O gerenciador de dispositivos -------------------------------------------------------

pub(crate) const fn key(fmtid: u128, pid: u32) -> DEVPROPKEY {
    DEVPROPKEY { fmtid: GUID::from_u128(fmtid), pid }
}

const DEVICE: u128 = 0xa45c254e_df1c_4efd_8020_67d146a850e0;
const DRIVER: u128 = 0xa8b865dd_2e3d_4094_ad97_e593a70c75d6;
const TIMES: u128 = 0x83da6326_97a6_4088_9453_a1923f573b29;
const PCI: u128 = 0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62;

const DESCRIPTION: DEVPROPKEY = key(DEVICE, 2);
const SERVICE: DEVPROPKEY = key(DEVICE, 6);
const FRIENDLY_NAME: DEVPROPKEY = key(DEVICE, 14);
const LOCATION: DEVPROPKEY = key(DEVICE, 15);
const BUS_NUMBER: DEVPROPKEY = key(DEVICE, 23);
pub(crate) const ADDRESS: DEVPROPKEY = key(DEVICE, 30);
const POWER_DATA: DEVPROPKEY = key(DEVICE, 32);
const REMOVAL: DEVPROPKEY = key(DEVICE, 33);
const DRIVER_DATE: DEVPROPKEY = key(DRIVER, 2);
const DRIVER_VERSION: DEVPROPKEY = key(DRIVER, 3);
const DRIVER_PROVIDER: DEVPROPKEY = key(DRIVER, 9);
const FIRST_SEEN: DEVPROPKEY = key(TIMES, 101);
const LAST_ARRIVAL: DEVPROPKEY = key(TIMES, 102);
const LAST_REMOVAL: DEVPROPKEY = key(TIMES, 103);
const PROBLEM: DEVPROPKEY = key(0x4340a6c5_93fa_4706_972c_7b648008a5a7, 3);
const DRIVER_INF: DEVPROPKEY = key(DRIVER, 5);
const LINK_SPEED: DEVPROPKEY = key(PCI, 9);
const LINK_WIDTH: DEVPROPKEY = key(PCI, 10);
const LINK_SPEED_MAX: DEVPROPKEY = key(PCI, 11);
const LINK_WIDTH_MAX: DEVPROPKEY = key(PCI, 12);

/// Um dispositivo do Windows (o disco, a controladora, o conector USB).
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Node(u32);

impl Node {
    pub(crate) fn of(path: &str) -> Option<Self> {
        Self::by_id(&sensors::instance_id(path))
    }

    /// Pelo identificador do Windows ("PCI\\VEN_…\\4&1").
    pub(crate) fn by_id(id: &str) -> Option<Self> {
        let id = wide(id);
        let mut node = 0;
        (unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS).then_some(Self(node))
    }

    /// Mesmo que não esteja no computador agora: o Windows guarda o que já esteve.
    pub(crate) fn remembered(id: &str) -> Option<Self> {
        let id = wide(id);
        let mut node = 0;
        (unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_PHANTOM) } == CR_SUCCESS).then_some(Self(node))
    }

    /// Como o Windows vê o dispositivo e o número do problema; `None` se não está no computador.
    pub(crate) fn status(self) -> Option<(u32, u32)> {
        let (mut status, mut problem) = Default::default();
        (unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, self.0, 0) } == CR_SUCCESS).then_some((status.0, problem.0))
    }

    /// Está ligado? O Windows sabe sem falar com ele; `None` se não informa.
    pub(crate) fn powered(self) -> Option<bool> {
        // O tamanho e o estado mais recente: 1 = D0 (ligado) … 4 = D3 (desligado).
        match u32_at(&self.property(&POWER_DATA), 4) {
            state @ 1..=4 => Some(state != 4),
            _ => None,
        }
    }

    /// O número do problema que o Gerenciador de Dispositivos mostra; `None` se não há.
    pub(crate) fn problem(self) -> Option<u32> {
        self.number(&PROBLEM).filter(|code| *code != 0)
    }

    /// O nome que o Gerenciador de Dispositivos mostra.
    pub(crate) fn name(self) -> String {
        Some(self.text(&FRIENDLY_NAME)).filter(|name| !name.is_empty()).unwrap_or_else(|| self.text(&DESCRIPTION))
    }

    /// A conexão PCI Express, "PCIe 4.0 x4": a negociada e a maior que ele aceita.
    pub(crate) fn pci_link(self) -> [Option<(String, String)>; 2] {
        [(&LINK_SPEED, &LINK_WIDTH), (&LINK_SPEED_MAX, &LINK_WIDTH_MAX)].map(|(speed, width)| pcie(self.number(speed), self.number(width)).map(|l| (l.value, l.detail)))
    }

    /// O que o Windows anotou: (nome, valor, explicação).
    pub(crate) fn notes(self) -> Vec<(&'static str, String, &'static str)> {
        let mut out = Vec::new();
        for (name, key) in [("Visto pela primeira vez", &FIRST_SEEN), ("Conectado desde", &LAST_ARRIVAL), ("Retirado pela última vez", &LAST_REMOVAL)] {
            let time = self.time(key);
            if !time.is_empty() {
                out.push((name, time, ""));
            }
        }
        out.push(("Identificador no Windows", self.id(), ""));
        if let Some(code) = self.problem() {
            out.push(("Problema no Windows", format!("código {code}"), "o mesmo número do Gerenciador de Dispositivos"));
        }
        out
    }

    /// A maior faixa de memória que o Windows deu ao dispositivo, em bytes. Um
    /// programa de 32 bits num Windows de 64 não pode perguntar.
    pub(crate) fn largest_memory(self) -> Option<u64> {
        self.resources()?.memory.into_iter().map(|(start, end)| end.saturating_sub(start) + 1).max().filter(|size| *size > 1)
    }

    /// O que o Windows reservou para o dispositivo; `None` se ele não responde.
    pub(crate) fn resources(self) -> Option<Resources> {
        let mut out = Resources::default();
        unsafe {
            let mut config = 0;
            if CM_Get_First_Log_Conf(Some(&mut config), self.0, ALLOC_LOG_CONF) != CR_SUCCESS {
                return None;
            }
            let mut last = config;
            for _ in 0..64 {
                let (mut next, mut kind, mut size) = (0, CM_RESTYPE(0), 0);
                // 0: todos os tipos de recurso.
                let more = CM_Get_Next_Res_Des(&mut next, last, CM_RESTYPE(0), Some(&mut kind), 0) == CR_SUCCESS;
                if last != config {
                    CM_Free_Res_Des_Handle(last);
                }
                if !more {
                    break;
                }
                last = next;
                if CM_Get_Res_Des_Data_Size(&mut size, next, 0) == CR_SUCCESS && (16..4096).contains(&size) {
                    let mut data = vec![0u64; (size as usize).div_ceil(8).max(3)];
                    if CM_Get_Res_Des_Data(next, data.as_mut_ptr() as *mut _, size, 0) == CR_SUCCESS {
                        out.take(kind, &data);
                    }
                }
            }
            CM_Free_Log_Conf_Handle(config);
        }
        Some(out)
    }

    /// Onde está no barramento PCI: barramento, dispositivo e função.
    pub(crate) fn place(self) -> Option<(u32, u32, u32)> {
        let (bus, address) = (self.number(&BUS_NUMBER)?, self.number(&ADDRESS)?);
        (bus < 256 && address >> 16 < 32 && address & 0xFFFF < 8).then_some((bus, address >> 16, address & 0xFFFF))
    }

    /// A velocidade da conexão USB, se for por USB: o valor e a explicação.
    pub(crate) fn usb(self) -> Option<(String, String)> {
        let node = if self.id().to_uppercase().starts_with("USB") { self } else { self.parent().filter(|parent| parent.id().to_uppercase().starts_with("USB\\VID"))? };
        usb_speed(node).map(|l| (l.value, l.detail))
    }

    pub(crate) fn parent(self) -> Option<Self> {
        let mut node = 0;
        (unsafe { CM_Get_Parent(&mut node, self.0, 0) } == CR_SUCCESS).then_some(Self(node))
    }

    pub(crate) fn id(self) -> String {
        let mut buffer = [0u16; 260];
        if unsafe { CM_Get_Device_IDW(self.0, &mut buffer, 0) } != CR_SUCCESS {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..buffer.iter().position(|c| *c == 0).unwrap_or(0)])
    }

    pub(crate) fn property(self, key: &DEVPROPKEY) -> Vec<u8> {
        let mut buffer = vec![0u64; 128];
        // A segunda vez é para as listas compridas: a primeira resposta diz de quanto precisa.
        for _ in 0..2 {
            let (mut kind, mut size) = (Default::default(), buffer.len() as u32 * 8);
            let found = unsafe { CM_Get_DevNode_PropertyW(self.0, key, &mut kind, Some(buffer.as_mut_ptr() as *mut u8), &mut size, 0) };
            if found == CR_SUCCESS {
                let mut bytes: Vec<u8> = buffer.iter().flat_map(|v| v.to_le_bytes()).collect();
                bytes.truncate(size as usize);
                return bytes;
            }
            if found != CR_BUFFER_SMALL || size > 1 << 20 {
                break;
            }
            buffer = vec![0; (size as usize).div_ceil(8)];
        }
        Vec::new()
    }

    pub(crate) fn text(self, key: &DEVPROPKEY) -> String {
        sensors::utf16(&self.property(key))
    }

    pub(crate) fn number(self, key: &DEVPROPKEY) -> Option<u32> {
        Some(self.property(key)).filter(|d| d.len() == 4).map(|d| u32_at(&d, 0))
    }

    pub(crate) fn time(self, key: &DEVPROPKEY) -> String {
        crate::process::local_time(u64_at(&self.property(key), 0) as i64)
    }
}

/// O que o Windows reserva para um dispositivo: linhas de interrupção, canais de DMA e
/// as faixas de portas e de memória, do começo ao fim.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Resources {
    pub lines: Vec<u32>,
    pub channels: Vec<u32>,
    pub ports: Vec<(u64, u64)>,
    pub memory: Vec<(u64, u64)>,
}

impl Resources {
    // Os nomes do Windows não seguem a regra das constantes.
    #[allow(non_upper_case_globals)]
    fn take(&mut self, kind: CM_RESTYPE, data: &[u64]) {
        // Depois da contagem e do tipo, o começo e o fim da faixa; nas interrupções e no DMA,
        // a contagem, o tipo, as marcas e o número.
        let (range, number) = ((data[1], data[2]), (data[1] >> 32) as u32);
        match kind {
            ResType_Mem | ResType_MemLarge => self.memory.push(range),
            ResType_IO => self.ports.push(range),
            ResType_IRQ => self.lines.push(number),
            ResType_DMA => self.channels.push(number),
            _ => {}
        }
    }
}

/// A versão e a largura de uma conexão PCI Express: "PCIe 4.0 x4".
fn pcie(speed: Option<u32>, width: Option<u32>) -> Option<Line> {
    let (speed, width) = (speed.filter(|s| (1..=7).contains(s))?, width.filter(|w| (1..=32).contains(w))?);
    // MB por segundo de cada pista, já sem o que a codificação gasta.
    let lane = [250.0, 500.0, 984.6, 1969.2, 3938.5, 7563.0, 15126.0][speed as usize - 1];
    Some(line("", format!("PCIe {speed}.0 x{width}"), format!("até {}/s", amount(lane * width as f64 * 1e6))))
}

/// A velocidade em que um dispositivo USB está ligado, perguntada ao hub dele.
fn usb_speed(device: Node) -> Option<Line> {
    // Num aparelho de várias funções, o conector é o do aparelho, não o da função.
    let device = if device.id().to_uppercase().contains("&MI_") { device.parent()? } else { device };
    const HUB: GUID = GUID::from_u128(0xf18a0e88_c30c_11d0_8815_00a0c906bed8);
    const CONNECTION: u32 = 0x220448;
    const CONNECTION_V2: u32 = 0x22045C;
    let vendor = device.id().to_uppercase().split("VID_").nth(1).and_then(|rest| u16::from_str_radix(rest.get(..4)?, 16).ok())?;
    let port = device.number(&ADDRESS)?;
    let id = wide(&device.parent()?.id());
    let mut length = 0;
    let mut path = unsafe {
        (CM_Get_Device_Interface_List_SizeW(&mut length, &HUB, PCWSTR(id.as_ptr()), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) == CR_SUCCESS && length > 1).then_some(())?;
        let mut buffer = vec![0u16; length as usize];
        (CM_Get_Device_Interface_ListW(&HUB, PCWSTR(id.as_ptr()), &mut buffer, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) == CR_SUCCESS).then_some(buffer)?
    };
    path.truncate(path.iter().position(|c| *c == 0)?);
    let hub = Handle::open(&String::from_utf16_lossy(&path), GENERIC_WRITE.0)?;
    // O número do conector na frente; a resposta traz o descritor do aparelho.
    let mut ask = port.to_le_bytes().to_vec();
    ask.resize(35, 0);
    let reply = hub.ask(CONNECTION, &ask, 35).filter(|d| d.len() >= 24 && u16_at(d, 12) == vendor)?;
    let lanes = usb_link(&hub, port);
    let fast = hub.ask(CONNECTION_V2, &[port.to_le_bytes(), 16u32.to_le_bytes(), 4u32.to_le_bytes(), [0; 4]].concat(), 16).map_or(0, |d| u32_at(&d, 12));
    let text = usb_text(reply[23], fast);
    Some(match lanes.filter(|_| fast & 4 != 0) {
        Some(value) => Line { value, ..text },
        None => text,
    })
}

/// As pistas e a velocidade de cada uma, do Windows 10 em diante; nos outros o hub não responde.
pub(crate) fn usb_link(hub: &Handle, port: u32) -> Option<String> {
    const LANES: u32 = 0x220484;
    hub.ask(LANES, &[port, 24, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), 24).and_then(|d| usb_lanes(&d))
}

/// "USB 3 (20 Gb/s, 2 pistas)": a velocidade de cada pista e quantas há, no sentido de ida.
fn usb_lanes(d: &[u8]) -> Option<String> {
    let (speed, lanes) = (u32_at(d, 8), u32_at(d, 12) + 1);
    // O expoente 3 é gigabits; a conta de pistas começa em zero.
    let each = speed >> 16;
    if d.len() < 24 || speed >> 4 & 3 != 3 || !(5..=40).contains(&each) || lanes > 4 {
        return None;
    }
    let total = each * lanes;
    Some(if lanes == 1 { format!("USB 3 ({total} Gb/s)") } else { format!("USB 3 ({total} Gb/s, {lanes} pistas)") })
}

/// `speed`: 0 a 3, da resposta antiga; `flags`: da nova, que distingue o USB 3 e o 3.1.
fn usb_text(speed: u8, flags: u32) -> Line {
    let (now, slow) = match (flags, speed) {
        (f, _) if f & 4 != 0 => ("USB 3 (10 Gb/s ou mais)", false),
        (f, s) if f & 1 != 0 || s == 3 => ("USB 3 (5 Gb/s)", f & 8 != 0),
        (f, 2) => ("USB 2 (480 Mb/s)", f & 0xA != 0),
        (_, 1) => ("USB 1 (12 Mb/s)", true),
        _ => ("USB 1 (1,5 Mb/s)", true),
    };
    line("Velocidade negociada", now, if slow { "abaixo do que o disco alcança: veja a porta e o cabo" } else { "" })
}

/// Um tamanho de disco ou de volume; dos grandes, em TB, como no Explorer.
fn space(size: f64) -> String {
    const TB: f64 = (1u64 << 40) as f64;
    if size < TB { bytes(size) } else { format!("{:.2} TB", size / TB).replace('.', ",") }
}

// --- A ficha de um disco --------------------------------------------------------------------

/// O que o Windows sabe do disco sem falar com ele.
fn from_windows(sheet: &mut Sheet, disk: &Disk, node: Option<Node>) {
    let letters = &disk.letters;
    let windows = std::env::var("SystemDrive").unwrap_or_default();
    let mut add = |subject, l: Line| sheet.lines.push((subject, l));
    add(IDENTITY, line("Modelo", if disk.model.is_empty() { NOT_REPORTED } else { &disk.model }, ""));
    add(IDENTITY, line("Número do disco", disk.number, format!("\\\\.\\PhysicalDrive{}", disk.number)));
    if letters.iter().any(|letter| letter.eq_ignore_ascii_case(&windows)) {
        add(IDENTITY, line("Disco do Windows", "Sim", windows));
    }
    let Some(node) = node else { return };
    let removal = match node.number(&REMOVAL) {
        Some(1) => "Não",
        Some(2) => "Sim",
        Some(3) => "Sim, sem aviso",
        _ => "",
    };
    if !removal.is_empty() {
        add(IDENTITY, line("Pode ser retirado ligado", removal, if removal.len() > 4 { "pode sumir a qualquer momento: remova com segurança" } else { "" }));
    }
    for (name, value, detail) in node.notes() {
        add(IDENTITY, line(name, value, detail));
    }
    let place = node.text(&LOCATION);
    if !place.is_empty() {
        add(CONNECTION, line("Local no barramento", place, ""));
    }
    // Quem fala com o disco: a controladora ou, nos USB, o próprio aparelho.
    let Some(above) = node.parent() else { return };
    let id = above.id();
    let name = above.name();
    if id.to_uppercase().starts_with("USB\\") {
        if let Some(l) = usb_speed(above) {
            add(CONNECTION, l);
        }
        add(CONNECTION, line("Adaptador USB", name, id));
        // O protocolo novo manda vários pedidos de uma vez; o antigo, um por um.
        let way = match above.text(&SERVICE).to_lowercase().as_str() {
            "uaspstor" => ("UASP", "vários pedidos ao mesmo tempo"),
            "usbstor" => ("Só um pedido por vez (BOT)", "mais lento com muitos arquivos pequenos: o adaptador ou a porta não usam o UASP"),
            _ => ("", ""),
        };
        if !way.0.is_empty() {
            add(CONNECTION, line("Protocolo USB", way.0, way.1));
        }
    } else {
        // Só no NVMe o PCI Express liga o próprio disco.
        if disk.bus == BUS_NVME || id.to_uppercase().starts_with("PCI\\") && above.text(&SERVICE).to_lowercase().contains("nvme") {
            let ways = [("Velocidade negociada", pcie(above.number(&LINK_SPEED), above.number(&LINK_WIDTH))), ("Velocidade máxima", pcie(above.number(&LINK_SPEED_MAX), above.number(&LINK_WIDTH_MAX)))];
            for (item, found) in ways {
                if let Some(l) = found {
                    add(CONNECTION, Line { item: item.to_string(), ..l });
                }
            }
        }
        add(CONNECTION, line("Controladora", name, id));
        let place = above.text(&LOCATION);
        if !place.is_empty() {
            add(CONNECTION, line("Local da controladora", place, ""));
        }
    }
    let service = above.text(&SERVICE);
    if !service.is_empty() {
        let raw = crate::extras::reg_value(HKEY_LOCAL_MACHINE, &format!("SYSTEM\\CurrentControlSet\\Services\\{service}"), "ImagePath");
        let file = crate::services::driver_path(&raw, &service);
        add(CONNECTION, Line { icon: file.clone(), ..line("Driver", service, file) });
        let date = above.time(&DRIVER_DATE);
        let about = [above.text(&DRIVER_PROVIDER), date.split(' ').next().unwrap_or("").to_string(), above.text(&DRIVER_INF)];
        add(CONNECTION, line("Versão do driver", above.text(&DRIVER_VERSION), about.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")));
    }
}

/// O identificador que o fabricante grava em cada disco (WWN, EUI-64).
fn unique_id(d: &[u8]) -> Option<Line> {
    let mut at = 12;
    for _ in 0..u32_at(d, 8).min(16) {
        let (set, kind, size, next) = (u32_at(d, at), u32_at(d, at + 4), u16_at(d, at + 8) as usize, u16_at(d, at + 10) as usize);
        // Binário, e do disco (não da porta).
        if set == 1 && matches!(kind, 2 | 3) && u32_at(d, at + 12) == 0 && size > 0 {
            let id: String = d.get(at + 16..at + 16 + size)?.iter().map(|b| format!("{b:02X}")).collect();
            return Some(line(if kind == 2 { "Identificador único (EUI-64)" } else { "Identificador único (WWN)" }, id, ""));
        }
        if next == 0 {
            break;
        }
        at += next;
    }
    None
}

/// O que o próprio disco responde; ele já está acordado.
fn from_disk(sheet: &mut Sheet, disk: &mut Disk, handle: &Handle) {
    // De um disco de um RAID a alça é a do controlador: as respostas do Windows seriam dele.
    let member = disk.member();
    let ask = |id: u32, room: usize, least: usize| (!member).then_some(handle)?.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(id), room).filter(|d| d.len() >= least);
    let mut out: Vec<(&'static str, Line)> = Vec::new();
    // Quem é.
    let ata = matches!(disk.bus, BUS_ATA | BUS_SATA | BUS_USB | 8 | 10).then(|| disk.ata_pages([0, 1, 0, 0, 0, 0xA0, 0xEC], 512)).flatten().and_then(Ata::new);
    let nvme = disk.maybe_nvme().then(|| disk.nvme_page(handle, 1, 1, 0, 4096)).flatten().and_then(Nvme::new);
    let spins = disk.rotational || ata.as_ref().is_some_and(|ata| ata.rpm().is_some());
    let kind = match () {
        () if disk.removable => "Pendrive ou cartão",
        () if matches!(disk.bus, 14..=16) => "Disco virtual",
        () if spins => "HD (pratos)",
        () if nvme.is_some() || disk.bus == BUS_NVME => "SSD NVMe",
        () if ata.as_ref().is_some_and(Ata::solid) || matches!(disk.bus, BUS_ATA | BUS_SATA) => "SSD",
        () => "",
    };
    if !kind.is_empty() {
        out.push((IDENTITY, line("Tipo", kind, "")));
    }
    // Dos NVMe, o Windows costuma dar o identificador no lugar da série.
    let serial = nvme.as_ref().map(Nvme::serial).filter(|serial| !serial.is_empty()).unwrap_or_else(|| disk.serial.clone());
    for (item, value) in [("Número de série", &serial), ("Firmware", &disk.firmware)] {
        if !value.is_empty() {
            out.push((IDENTITY, line(item, value, "")));
        }
    }
    let own = (disk.serial != serial && disk.serial.contains('_')).then(|| line("Identificador único (EUI-64)", disk.serial.trim_end_matches('.').replace('_', ""), ""));
    out.extend(ask(2, 1024, 32).and_then(|d| unique_id(&d)).or(own).or_else(|| ata.as_ref().and_then(Ata::wwn)).map(|l| (IDENTITY, l)));
    if let Some(d) = (!member).then(|| handle.ask(IOCTL_DISK_GET_DISK_ATTRIBUTES, &[], 16)).flatten().filter(|d| d.len() >= 16) {
        let flags = u64_at(&d, 8);
        out.push((IDENTITY, line("Situação", if flags & 1 != 0 { "Offline" } else { "Online" }, if flags & 1 != 0 { "o Windows não monta as partições dele" } else { "" })));
        out.push((IDENTITY, line("Somente leitura", yes_no(flags & 2 != 0), "")));
    }
    if matches!(disk.bus, 14 | 15) {
        out.extend(volumes::backing(handle).into_iter().map(|l| (IDENTITY, l)));
    }
    if matches!(disk.bus, 12 | 13) {
        // O pedido vai ao volume do cartão, ou ao disco se não há letra.
        let place = disk.letters.first().map_or_else(|| disk.path.clone(), |letter| format!("\\\\.\\{letter}"));
        let card = Handle::open(&place, GENERIC_READ.0 | GENERIC_WRITE.0);
        out.extend(card.map(|card| card::lines(&card)).unwrap_or_default().into_iter().map(|l| (IDENTITY, l)));
    }
    // Tamanho e setores.
    let geometry = if member { Vec::new() } else { handle.ask(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256).unwrap_or_default() };
    if disk.bytes > 0 {
        out.push((SIZE, line("Capacidade", amount(disk.bytes as f64), format!("{} · no Windows, {}", exact(disk.bytes), space(disk.bytes as f64)))));
    } else {
        out.push((SIZE, line("Capacidade", NOT_REPORTED, if disk.removable { "sem cartão no leitor" } else { "" })));
    }
    let align = ask(6, 28, 28);
    let logical = align.as_ref().map(|d| u32_at(d, 16)).filter(|v| *v > 0).unwrap_or(u32_at(&geometry, 20)) as u64;
    let physical = align.as_ref().map_or(0, |d| u32_at(d, 20)) as u64;
    if logical > 0 {
        out.push((SIZE, line("Setor lógico", exact(logical), "o menor pedaço que se lê ou grava")));
        if physical > 0 {
            out.push((SIZE, line("Setor físico", exact(physical), "o pedaço que o disco usa por dentro")));
            let format = pages::sector_format(logical, physical);
            if !format.is_empty() {
                out.push((SIZE, line("Formato dos setores", format, if format == "512e" { "4096 por dentro, 512 para os programas" } else { "" })));
            }
        }
        out.push((SIZE, line("Total de setores", thousands(disk.bytes / logical), "")));
    }
    if let Some(offset) = align.as_ref().map(|d| u32_at(d, 24)).filter(|offset| *offset > 0) {
        out.push((SIZE, line("Desvio do primeiro setor", exact(offset as u64), "")));
    }
    if geometry.len() >= 32 && u64_at(&geometry, 0) > 0 {
        let text = format!("{} × {} × {}", thousands(u64_at(&geometry, 0)), u32_at(&geometry, 12), u32_at(&geometry, 16));
        out.push((SIZE, line("Cilindros, cabeças e setores", text, "números de fachada, para programas antigos")));
    }
    // A conexão.
    if !bus_name(disk.bus).is_empty() {
        out.push((CONNECTION, line("Barramento", bus_name(disk.bus), "")));
    }
    if let Some(d) = ask(1, 64, 28) {
        let most = u32_at(&d, 8);
        if most > 0 && most < u32::MAX {
            out.push((CONNECTION, line("Maior pedido da controladora", space(most as f64), "")));
        }
    }
    if let Some(d) = ask(48, 16, 16).filter(|d| u32_at(d, 8) > 0) {
        out.push((CONNECTION, line("Fila que o Windows usa", thousands(u32_at(&d, 8) as u64), format!("a controladora toda aceita {}", thousands(u32_at(&d, 12) as u64)))));
    }
    if let Some((port, at)) = (!member).then(|| scsi_place(handle)).flatten() {
        out.push((CONNECTION, line("Endereço na controladora", at, port.clone())));
        sheet.port = port;
    }
    // Dos SAS e SCSI: a rotação e o tamanho físico.
    if ata.is_none()
        && let Some(d) = disk.vital(0xB1)
    {
        out.extend(pages::scsi_body(&d).into_iter().map(|l| (SIZE, l)));
    }
    // Os recursos que o Windows usa.
    if let Some(d) = ask(8, 12, 9) {
        out.push((FEATURES, line("TRIM no Windows", yes_no(d[8] != 0), "avisa o disco do que foi apagado")));
    }
    if let Some(d) = ask(4, 32, 27) {
        let kind = match u32_at(&d, 8) {
            2 => "de escrita adiada",
            3 => "de escrita imediata",
            _ => "",
        };
        let value = match u32_at(&d, 12) {
            1 => "Desligado",
            2 => "Ligado",
            _ => "",
        };
        if !value.is_empty() {
            out.push((FEATURES, line("Cache de gravação no Windows", value, kind)));
        }
        out.push((FEATURES, line("Protegido contra queda de energia", yes_no(d[25] != 0), "a opção de não esvaziar o cache, em Propriedades")));
    }
    // Do Windows 11 em diante: a versão, o tamanho, se há e, na versão nova, de que tipo.
    if let Some(d) = ask(64, 16, 9).filter(|d| u32_at(d, 4) >= 9) {
        let kind = if d[8] == 0 || d.len() < 16 { 0 } else { u32_at(&d, 12) };
        let (value, detail) = match kind {
            1 => ("eDrive", "o BitLocker pode deixar a criptografia com ele"),
            2 => ("TCG Opal", "o BitLocker não a usa: outro programa, ou o BIOS, é que a liga"),
            _ => (yes_no(d[8] != 0), ""),
        };
        out.push((FEATURES, line("Criptografia do próprio disco", value, detail)));
    }
    if ata.is_none()
        && let Some(d) = Handle::open(&disk.path, GENERIC_READ.0).and_then(|h| h.ask(IOCTL_DISK_GET_CACHE_INFORMATION, &[], 24)).filter(|d| d.len() >= 3)
    {
        out.push((FEATURES, line("Cache de leitura no Windows", if d[1] != 0 { "Ligado" } else { "Desligado" }, "")));
    }
    if let Some(d) = ask(12, 24, 20) {
        out.push((POWER, line("O Windows o desliga quando ocioso", yes_no(d[10] != 0), Some(u32_at(&d, 16)).filter(|ms| *ms > 0).map_or(String::new(), |ms| format!("depois de {} s", thousands(ms as u64 / 1000))))));
        out.push((POWER, line("Corte total de energia (D3cold)", if d[12] == 0 { "Não" } else if d[11] != 0 { "Ligado" } else { "Desligado" }, "")));
    }
    if let Some(ata) = &ata {
        out.extend(ata.body().into_iter().map(|l| (SIZE, l)));
        out.extend(ata.connection().into_iter().map(|l| (CONNECTION, l)));
        out.extend(ata.features().into_iter().map(|l| (FEATURES, l)));
        out.extend(ata.asks_native().and_then(|command| disk.last_sector(command)).and_then(|last| ata.hidden(last)).map(|l| (SIZE, l)));
        // Registros do SMART: 6 = autotestes; 4 = estatísticas, em oito páginas.
        let log = |number: u8, count: u8| [0xD5, count, number, 0x4F, 0xC2, 0xA0, 0xB0];
        out.extend(disk.ata_pages(log(6, 1), 512).map(|page| pages::ata_selftests(&page)).unwrap_or_default().into_iter().map(|l| (SELFTESTS, l)));
        out.extend(disk.ata_pages(sensors::SMART_VALUES, 512).map(|page| pages::ata_test_times(&page)).unwrap_or_default().into_iter().map(|l| (SELFTESTS, l)));
        out.extend(disk.ata_pages(log(1, 1), 512).map(|page| pages::ata_errors(&page)).unwrap_or_default().into_iter().map(|l| (ERRORS, l)));
        let mut statistics = disk.ata_pages(log(4, 8), 4096).unwrap_or_default();
        let mut known = pages::ata_statistics(&statistics, ata.sector());
        if known.is_empty() && ata.keeps_logs() {
            // Os mais novos só entregam o registro pelo comando novo, página por página.
            statistics = (0..8).flat_map(|page| disk.ata_pages([0, 1, 4, page, 0, 0x40, 0x2F], 512).unwrap_or_else(|| vec![0; 512])).collect();
            known = pages::ata_statistics(&statistics, ata.sector());
        }
        if ata.tracks_heat() {
            let heat = disk.ata_pages(log(0xE0, 1), 512).map(|page| pages::ata_heat(&page)).unwrap_or_default();
            let new: Vec<Line> = heat.into_iter().filter(|l| !known.iter().any(|old| old.item == l.item)).collect();
            known.extend(new);
        }
        out.extend(known.into_iter().map(|l| (STATISTICS, l)));
    }
    if let Some(nvme) = &nvme {
        out.extend(nvme.body().into_iter().map(|l| (SIZE, l)));
        out.extend(disk.nvme_page(handle, 1, 0, 1, 4096).map(|page| pages::namespace(&page, disk.bytes)).unwrap_or_default().into_iter().map(|l| (SIZE, l)));
        out.extend(nvme.connection().into_iter().map(|l| (CONNECTION, l)));
        out.extend(nvme.features().into_iter().map(|l| (FEATURES, l)));
        out.extend(nvme.power().into_iter().map(|l| (POWER, l)));
        out.extend(disk.nvme_page(handle, 2, 3, 0, 512).and_then(|page| pages::firmware_slots(&page)).map(|l| (IDENTITY, l)));
        let (features, power) = pages::nvme_settings(disk.nvme_feature(handle, 6), disk.nvme_feature(handle, 12), disk.nvme_feature(handle, 16));
        out.extend(features.into_iter().map(|l| (FEATURES, l)));
        out.extend(power.into_iter().map(|l| (POWER, l)));
        if nvme.wants_memory()
            && let Some(now) = disk.nvme_feature(handle, 13)
        {
            out.push((FEATURES, pages::borrowed_memory(now, disk.nvme_page(handle, 3, 13, 0, 4096).as_deref())));
        }
        if nvme.wipes() {
            out.extend(disk.nvme_page(handle, 2, 0x81, 0, 512).and_then(|page| pages::nvme_wipe(&page)).map(|l| (FEATURES, l)));
        }
        out.extend(disk.nvme_page(handle, 2, 1, 0, nvme.error_slots().min(16) * 64).map(|page| pages::nvme_errors(&page)).unwrap_or_default().into_iter().map(|l| (ERRORS, l)));
        if nvme.tests_itself() {
            out.extend(disk.nvme_page(handle, 2, 6, 0, 564).map(|page| pages::nvme_selftests(&page)).unwrap_or_default().into_iter().map(|l| (SELFTESTS, l)));
        }
    }
    sheet.lines.extend(out);
    (sheet.bytes, sheet.serial) = (disk.bytes, serial);
}

/// A porta da controladora em que o disco está e o lugar dele nela.
fn scsi_place(handle: &Handle) -> Option<(String, String)> {
    let d = handle.ask(IOCTL_SCSI_GET_ADDRESS, &[], 8).filter(|d| d.len() >= 8 && u32_at(d, 0) == 8)?;
    Some((dos_device(&format!("Scsi{}:", d[4]))?, format!("porta {}, canal {}, alvo {}, unidade {}", d[4], d[5], d[6], d[7])))
}

/// O dispositivo por trás de um nome ("Scsi0:", "Volume{…}").
fn dos_device(name: &str) -> Option<String> {
    let mut buffer = [0u16; 512];
    let length = unsafe { QueryDosDeviceW(PCWSTR(wide(name).as_ptr()), Some(&mut buffer)) };
    (length > 0).then(|| String::from_utf16_lossy(&buffer[..buffer.iter().position(|c| *c == 0).unwrap_or(0)])).filter(|text| !text.is_empty())
}

// --- Partições e volumes --------------------------------------------------------------------

/// Um volume do Windows e onde ele está.
struct Volume {
    /// "\\\\?\\Volume{…}\\".
    name: String,
    /// "C:\\", ou a pasta em que foi montado.
    mounts: Vec<String>,
    /// (disco, começo) de cada pedaço.
    extents: Vec<(u32, u64)>,
}

fn volumes() -> Vec<Volume> {
    let mut names = Vec::new();
    let mut buffer = [0u16; 128];
    let text = |buffer: &[u16]| String::from_utf16_lossy(&buffer[..buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len())]);
    unsafe {
        let Ok(search) = FindFirstVolumeW(&mut buffer) else { return Vec::new() };
        loop {
            names.push(text(&buffer));
            if FindNextVolumeW(search, &mut buffer).is_err() {
                break;
            }
        }
        let _ = FindVolumeClose(search);
    }
    const EXTENTS: u32 = 0x560000;
    names
        .into_iter()
        .filter_map(|name| {
            let reply = Handle::open(name.trim_end_matches('\\'), 0)?.ask(EXTENTS, &[], 8 + 24 * 32)?;
            let extents = (0..(u32_at(&reply, 0) as usize).min(32)).map(|i| (u32_at(&reply, 8 + i * 24), u64_at(&reply, 16 + i * 24))).collect();
            Some(Volume { mounts: mounts(&name), name, extents })
        })
        .collect()
}

/// Onde um volume está montado: as letras e as pastas.
fn mounts(volume: &str) -> Vec<String> {
    let mut buffer = vec![0u16; 2048];
    let mut length = 0;
    let found = unsafe { GetVolumePathNamesForVolumeNameW(PCWSTR(wide(volume).as_ptr()), Some(&mut buffer), &mut length) }.is_ok();
    if found { buffer.split(|c| *c == 0).take_while(|part| !part.is_empty()).map(String::from_utf16_lossy).collect() } else { Vec::new() }
}

/// O BitLocker de uma unidade, pela propriedade que o Explorer mostra.
fn bitlocker(root: &str) -> Option<&'static str> {
    let root = wide(root);
    let state = unsafe {
        let mut key = Default::default();
        PSGetPropertyKeyFromName(w!("System.Volume.BitLockerProtection"), &mut key).ok()?;
        SHCreateItemFromParsingName::<_, _, IShellItem2>(PCWSTR(root.as_ptr()), None).ok()?.GetInt32(&key).ok()?
    };
    Some(match state {
        1 => "Ligado",
        2 => "Desligado",
        3 => "Criptografando",
        4 => "Descriptografando",
        5 => "Suspenso",
        6 => "Bloqueado",
        8 => volumes::WAITING,
        _ => return None,
    })
}

fn volume_lines(volume: &Volume, deep: Option<&Deep>) -> Vec<Line> {
    let mut out = Vec::new();
    let name = wide(&volume.name);
    let path = PCWSTR(name.as_ptr());
    let root = volume.mounts.first().cloned().unwrap_or_default();
    let on_root = |l: Line| Line { icon: root.clone(), ..l };
    if !volume.mounts.is_empty() {
        out.push(on_root(line("Montado em", volume.mounts.join(", "), "")));
    }
    let (mut label, mut system, mut serial, mut flags) = ([0u16; 64], [0u16; 32], 0u32, 0u32);
    let read = unsafe { GetVolumeInformationW(path, Some(&mut label), Some(&mut serial), None, Some(&mut flags), Some(&mut system)) }.is_ok();
    let text = |buffer: &[u16]| String::from_utf16_lossy(&buffer[..buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len())]);
    // Para a tabela de arquivos é preciso ler o volume; nada é gravado.
    let device = volume.name.trim_end_matches('\\');
    let handle = Handle::open(device, GENERIC_READ.0).or_else(|| Handle::open(device, 0));
    let ntfs = handle.as_ref().and_then(|h| h.ask(FSCTL_GET_NTFS_VOLUME_DATA, &[], 128)).filter(|d| d.len() >= 96);
    if read {
        if label[0] != 0 {
            out.push(line("Nome do volume", text(&label), ""));
        }
        let version = ntfs.as_ref().filter(|d| d.len() >= 104).map_or(String::new(), |d| format!(" {}.{}", u16_at(d, 100), u16_at(d, 102)));
        out.push(line("Sistema de arquivos", format!("{}{version}", text(&system)), if flags & 0x80000 != 0 { "somente leitura" } else { "" }));
    } else {
        out.push(line("Sistema de arquivos", "não reconhecido", "vazio, criptografado ou de outro sistema"));
    }
    let (mut free, mut total) = (0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(path, None, Some(&mut total), Some(&mut free)) }.is_ok() && total > 0 {
        let share = |part: u64| percent_text(part as f64 * 100.0 / total as f64);
        out.push(on_root(line("Espaço livre", space(free as f64), format!("{} de {}", share(free), space(total as f64)))));
        out.push(on_root(line("Espaço usado", space((total - free.min(total)) as f64), share(total - free.min(total)))));
    }
    let (mut sectors, mut sector, mut empty, mut units) = (0u32, 0u32, 0u32, 0u32);
    if unsafe { GetDiskFreeSpaceW(path, Some(&mut sectors), Some(&mut sector), Some(&mut empty), Some(&mut units)) }.is_ok() && sectors > 0 {
        out.push(line("Unidade de alocação", exact(sectors as u64 * sector as u64), "o menor espaço que um arquivo ocupa"));
        out.push(line("Total de unidades de alocação", thousands(units as u64), format!("livres: {}", thousands(empty as u64))));
    }
    // O que o Windows guarda ali, com o tamanho.
    let paging = volumes::page_files();
    for (name, file) in [("Arquivo de paginação", "pagefile.sys"), ("Paginação dos aplicativos", "swapfile.sys"), ("Arquivo de hibernação", "hiberfil.sys")] {
        if let Some(about) = Some(&root).filter(|root| !root.is_empty()).and_then(|root| std::fs::metadata(format!("{root}{file}")).ok()) {
            let path = format!("{root}{file}");
            let detail = volumes::page_file_text(&paging, &path).map_or(path.clone(), |used| format!("{path} · {used}"));
            out.push(on_root(line(name, space(about.len() as f64), detail)));
        }
    }
    if read {
        let able: Vec<&str> = [(0x10, "compressão"), (0x20000, "criptografia de arquivos (EFS)"), (0x20, "cotas"), (0x40, "arquivos esparsos"), (0x400000, "vínculos físicos"), (0x2000000, "diário de alterações")].into_iter().filter(|(bit, _)| flags & bit != 0).map(|(_, name)| name).collect();
        if !able.is_empty() {
            out.push(line("Recursos do sistema de arquivos", able.join(", "), if flags & 0x8000 != 0 { "o volume inteiro está compactado" } else { "" }));
        }
    }
    if read {
        out.push(line("Número de série do volume", format!("{:04X}-{:04X}", serial >> 16, serial & 0xFFFF), ""));
    }
    // Só as unidades com letra têm a propriedade do Explorer; as outras, pelo WMI.
    let unique = volumes::unique(&volume.name);
    let shown = Some(&root).filter(|root| root.len() == 3).and_then(|root| bitlocker(root));
    let cipher = deep.and_then(|deep| deep.ciphers.iter().find(|cipher| cipher.volume == unique));
    out.extend(cipher.map_or_else(|| shown.map(|state| line("BitLocker", state, "")), |cipher| cipher.line(shown)));
    if let Some(d) = &ntfs {
        out.push(line("Tabela de arquivos (MFT)", space(u64_at(d, 56) as f64), format!("registros de {} bytes", u32_at(d, 48))));
    }
    if let Some(d) = handle.as_ref().and_then(|h| h.ask(FSCTL_IS_VOLUME_DIRTY, &[], 4)).filter(|d| d.len() >= 4) {
        let dirty = u32_at(&d, 0) & 1 != 0;
        out.push(line("Verificação pendente", yes_no(dirty), if dirty { "o Windows verifica o volume na próxima partida" } else { "" }));
    }
    out.extend(handle.as_ref().map(volumes::inside).unwrap_or_default());
    // Quem responde é a pasta de cima do volume, e não ele.
    out.extend(volumes::direct_path(&volume.name));
    if let Some(deep) = deep {
        out.extend(deep.shadows.iter().filter(|(of, _)| *of == unique).map(|(_, l)| l.clone()));
        let letter = if root.len() == 3 { &root[..2] } else { "" };
        let node = dos_device(device.trim_start_matches("\\\\?\\")).unwrap_or_default();
        out.extend(deep.journal.of_volume(letter, &node, &volume.name));
    }
    if volume.extents.len() > 1 {
        out.push(line("Pedaços do volume", volume.extents.len(), "em mais de uma partição ou disco"));
    }
    out.push(line("Identificador do volume", device, ""));
    out
}

fn partition_lines(partition: &Partition, volume: Option<&Volume>, deep: Option<&Deep>) -> (String, Vec<Line>) {
    let mut name = format!("Partição {}", partition.number);
    if let Some(root) = volume.and_then(|v| v.mounts.first()) {
        name = format!("{name} ({})", root.trim_end_matches('\\'));
    }
    let straight = match partition.start % 4096 {
        0 => "alinhada",
        // Na reservada nada se grava: tanto faz onde ela começa.
        _ if partition.kind == "Reservada da Microsoft" => "",
        _ => "desalinhada: cada gravação custa mais ao disco",
    };
    let mut out = vec![
        line("Tipo", &partition.kind, partition.notes.join(" · ")),
        line("Tamanho", space(partition.length as f64), exact(partition.length)),
        line("Começo", space(partition.start as f64), straight),
    ];
    if !partition.id.is_empty() {
        out.push(line("Identificador da partição", &partition.id, ""));
    }
    out.extend(volume.map(|volume| volume_lines(volume, deep)).unwrap_or_default());
    (name, out)
}

fn table_lines(layout: &Layout, disk_bytes: u64) -> Vec<Line> {
    if layout.style.is_empty() {
        return vec![line("Tabela de partições", "nenhuma", "")];
    }
    let free = pages::unallocated(layout, disk_bytes);
    vec![
        line("Tabela de partições", layout.style, layout.id.clone()),
        line("Partições", layout.partitions.len(), ""),
        // Sempre sobra um pouco, no começo e no fim.
        line("Espaço sem partição", if free < 8 << 20 { "nada".to_string() } else { space(free as f64) }, ""),
    ]
}

fn read_partitions(sheet: &mut Sheet, handle: &Handle, volumes: &[Volume], deep: Option<&Deep>) {
    let Some(reply) = handle.ask(IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[], 48 + 144 * 256) else { return };
    let layout = pages::layout(&reply);
    sheet.table = table_lines(&layout, sheet.bytes);
    sheet.partitions = layout
        .partitions
        .iter()
        // A estendida é só a embalagem das lógicas.
        .filter(|partition| partition.number > 0 || partition.kind != "Estendida")
        .map(|partition| {
            let inside = |v: &&Volume| v.extents.iter().any(|(disk, start)| *disk == sheet.number && (partition.start..partition.start + partition.length).contains(start));
            partition_lines(partition, volumes.iter().find(inside), deep)
        })
        .collect();
}

/// Todos os discos presentes. Dos já conhecidos só se relê o que muda.
fn gather(before: &[Sheet], wake: bool, deep: Option<&Deep>) -> Vec<Sheet> {
    unsafe {
        // Um leitor de cartões vazio não deve abrir uma caixa de erro.
        let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, None);
    }
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let volumes = volumes();
    let mut raid = false;
    let mut shown: Vec<Disk> = Vec::new();
    let mut sheets: Vec<Sheet> = sensors::disks_present()
        .into_iter()
        .filter_map(|(number, path, letters)| {
            let mut disk = Disk::open(path.clone())?;
            disk.letters = letters;
            let handle = disk.awake(wake);
            let old = before.iter().find(|sheet| sheet.path == path && sheet.known && sheet.number == number && !wake && (handle.is_none() || sheet.bytes == disk.bytes));
            let mut sheet = old.cloned().unwrap_or_else(|| Sheet { path, number, ..Default::default() });
            (sheet.title, sheet.asleep) = (disk.title(), handle.is_none());
            if !sheet.known {
                from_windows(&mut sheet, &disk, Node::of(&disk.path));
            }
            if let Some(handle) = handle {
                if !sheet.known {
                    from_disk(&mut sheet, &mut disk, &handle);
                    sheet.known = true;
                }
                read_partitions(&mut sheet, &handle, &volumes, deep);
            }
            sheet.notes = deep.map(|deep| noted(deep, sheet.number, &sheet.port)).unwrap_or_default();
            raid |= disk.bus == BUS_RAID;
            shown.push(disk);
            Some(sheet)
        })
        .collect();
    // Os que formam um RAID: o Windows só mostra o conjunto.
    for mut disk in if raid { sensors::raid_members(&shown) } else { Vec::new() } {
        let old = before.iter().find(|sheet| sheet.path == disk.path && sheet.known);
        let mut sheet = old.cloned().unwrap_or_else(|| Sheet { path: disk.path.clone(), number: disk.number, ..Default::default() });
        let handle = disk.awake(wake);
        (sheet.title, sheet.asleep) = (disk.title(), handle.is_none());
        if let Some(handle) = handle.filter(|_| !sheet.known) {
            from_disk(&mut sheet, &mut disk, &handle);
            sheet.known = true;
        }
        sheets.push(sheet);
    }
    if com {
        unsafe { CoUninitialize() };
    }
    sheets
}

/// O que o Windows anotou de um disco, em cada assunto.
fn noted(deep: &Deep, number: u32, port: &str) -> Vec<(&'static str, Line)> {
    let errors = deep.journal.of_disk(number, port).into_iter().map(|l| (ERRORS, l));
    let known = |health: bool, subject| deep.storage.of_disk(number, health).cloned().map(move |l| (subject, l));
    errors.chain(known(true, HEALTH)).chain(known(false, CONNECTION)).collect()
}

/// O caro, numa thread própria. `sheets`: com algum disco parado não se leem as contagens
/// do serviço de armazenamento, que o acordariam.
fn dig(counters: bool) -> Deep {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let deep = Deep { journal: journal::Journal::read(), ciphers: volumes::ciphers(), shadows: volumes::shadows(), storage: spaces::read(counters), rules: volumes::rules() };
    if com {
        unsafe { CoUninitialize() };
    }
    deep
}

/// O que não é de um disco só: as unidades ópticas, os conjuntos, as regras e os que já
/// estiveram aqui.
fn share(before: Option<&Shared>, sheets: &[Sheet], deep: Option<&Deep>, all: bool) -> Shared {
    let present: Vec<(String, String)> = sheets.iter().map(|sheet| (sheet.title.clone(), sheet.serial.clone())).collect();
    Shared {
        drives: optical::drives(before.map_or(&[], |before| &before.drives), all),
        pools: deep.map(|deep| deep.storage.pools.clone()).unwrap_or_default(),
        rules: deep.map(|deep| deep.rules.clone()).unwrap_or_default(),
        past: deep.map(|deep| deep.journal.past(&present)).unwrap_or_default(),
    }
}

// --- A seção ------------------------------------------------------------------------------------

/// O que muda a cada segundo.
fn live(sheet: &Sheet, load: Option<&crate::diskload::Load>, readings: &[Reading]) -> Vec<(&'static str, Line)> {
    let mut out = vec![(NOW, line("Energia", if sheet.asleep { "em repouso" } else { "Ativo" }, if sheet.asleep { "nada é perguntado a um disco parado; F5 o acorda e lê o que falta" } else { "" }))];
    if let Some(load) = load {
        let rate = |i: usize| format!("{}/s", space(load.rates[i] as f64));
        out.push((NOW, line("Carga", percent_text(load.active as f64), "tempo ocupado")));
        out.push((NOW, line("Leitura", rate(0), percent_text(load.read as f64))));
        out.push((NOW, line("Gravação", rate(1), percent_text(load.write as f64))));
        out.push((NOW, line("Pedidos na fila", load.queue, "")));
        let wait = |ms: Option<f32>| ms.map_or("—".to_string(), |ms| format!("{ms:.1} ms").replace('.', ","));
        out.push((NOW, line("Tempo por operação", wait(load.latency), "")));
        out.push((NOW, line("Tempo por leitura", wait(load.latencies[0]), "")));
        out.push((NOW, line("Tempo por gravação", wait(load.latencies[1]), "")));
        for (name, i) in [("Leituras por segundo", 0), ("Gravações por segundo", 1)] {
            let count = load.operations[i];
            out.push((NOW, line(name, thousands(count.round() as u64), if count >= 0.5 { format!("de {} cada uma, em média", bytes(load.rates[i] as f64 / count as f64)) } else { String::new() })));
        }
        out.push((NOW, line("Lido desde que o Windows ligou", space(load.totals[0] as f64), exact(load.totals[0]))));
        out.push((NOW, line("Gravado desde que o Windows ligou", space(load.totals[1] as f64), exact(load.totals[1]))));
        out.push((NOW, line("Pedidos divididos", thousands(load.splits as u64), "um arquivo em pedaços ou um pedido grande demais; desde que o Windows ligou")));
    }
    for reading in readings {
        let subject = match reading.kind {
            Kind::Temperature => NOW,
            Kind::Health | Kind::Life | Kind::Count => HEALTH,
            Kind::Smart => SMART,
            _ => continue,
        };
        let value = match &reading.value {
            Value::Number(value) => reading.kind.text(*value),
            Value::Text(text) => text.clone(),
        };
        // Em Sensores a temperatura principal se chama "Disco", como o dispositivo.
        let item = if subject == NOW && reading.name == "Disco" { "Temperatura" } else { &reading.name };
        out.push((subject, line(item, value, reading.detail.clone())));
    }
    out
}

/// As linhas de um disco, na ordem dos assuntos.
fn add_disk(data: &mut Data, sheet: &Sheet, live: Vec<(&'static str, Line)>) {
    let all = live.iter().chain(&sheet.notes).chain(&sheet.lines).map(|(subject, l)| (*subject, l)).chain(sheet.table.iter().map(|l| (SIZE, l)));
    let mut lines: Vec<(&str, &Line)> = all.collect();
    lines.sort_by_key(|(subject, _)| SUBJECTS.iter().position(|known| known == subject));
    let push = |data: &mut Data, group: usize, scope: &str, l: &Line| {
        data.rows.push(Row { key: format!("{}|{scope}|{}", sheet.path, l.item), cells: vec![l.item.clone(), l.value.clone(), l.detail.clone()], icon: l.icon.clone(), group });
    };
    for subject in SUBJECTS {
        if subject == PARTITIONS {
            for (name, lines) in &sheet.partitions {
                let group = data.group(format!("{} — {subject} — {name}", sheet.title), &[DISKS, &sheet.title, subject, name]);
                lines.iter().for_each(|l| push(data, group, name, l));
            }
            continue;
        }
        let mut group = None;
        for (_, l) in lines.iter().filter(|(of, _)| *of == subject) {
            let group = *group.get_or_insert_with(|| data.group(format!("{} — {subject}", sheet.title), &[DISKS, &sheet.title, subject]));
            push(data, group, subject, l);
        }
    }
}

/// O que não é de um disco: cada um no seu ramo, ao lado do dos discos.
fn add_shared(data: &mut Data, shared: &Shared) {
    let push = |data: &mut Data, group: usize, key: String, l: &Line| data.rows.push(Row { key, cells: vec![l.item.clone(), l.value.clone(), l.detail.clone()], icon: l.icon.clone(), group });
    for drive in &shared.drives {
        let group = data.group(format!("{} — {DRIVES}", drive.name), &[DRIVES, &drive.name]);
        drive.lines.iter().for_each(|l| push(data, group, format!("{}|{}", drive.path, l.item), l));
    }
    for pool in &shared.pools {
        for (part, lines) in &pool.parts {
            let group = data.group(format!("{} — {part} — {POOLS}", pool.name), &[POOLS, &pool.name, part]);
            lines.iter().for_each(|l| push(data, group, format!("pool|{}|{part}|{}", pool.name, l.item), l));
        }
    }
    // Dois iguais que já estiveram aqui continuam sendo dois.
    let names = crate::sections::tell_apart(shared.past.iter().map(|l| l.item.clone()).collect());
    let past: Vec<Line> = shared.past.iter().zip(names).map(|(l, item)| Line { item, ..l.clone() }).collect();
    for (title, lines) in [(RULES, &shared.rules), (PAST, &past)] {
        if !lines.is_empty() {
            let group = data.group(title, &[title]);
            lines.iter().for_each(|l| push(data, group, format!("{title}|{}", l.item), l));
        }
    }
}

/// "Modelo — disco 0, C: — assunto": o disco.
pub fn disk_of(title: &str) -> String {
    title.split(" — ").take(2).collect::<Vec<_>>().join(" — ")
}

/// "Modelo — disco 0, C: — assunto": o assunto.
pub fn subject_of(title: &str) -> String {
    title.split(" — ").nth(2).unwrap_or(title).to_string()
}

pub fn section(m: &Metrics) -> Data {
    sensors::watch();
    // Discos e unidades que chegam ou saem aparecem sem esperar.
    static LETTERS: Mutex<u32> = Mutex::new(0);
    let mask = unsafe { GetLogicalDrives() };
    let changed = LETTERS.lock().is_ok_and(|mut known| std::mem::replace(&mut *known, mask) != mask);
    let (sheets, shared, digging) = {
        let mut state = state();
        // O caro espera pelos discos: é preciso saber se algum está parado.
        if !state.deep_loading && state.sheets.is_some() && state.deep_at.is_none_or(|at| at.elapsed() >= DEEP_EVERY) {
            state.deep_loading = true;
            // Um F5 acorda os parados; os outros motivos, não.
            let counters = state.sheets.as_ref().is_some_and(|sheets| sheets.iter().all(|sheet| !sheet.asleep));
            state.deep_at = Some(Instant::now());
            std::thread::spawn(move || {
                let deep = Arc::new(dig(counters));
                let mut state = crate::disks::state();
                // O que chegou entra logo na ficha de cada disco.
                (state.deep, state.at, state.deep_loading) = (Some(deep), None, false);
            });
        }
        if !state.loading && (changed || state.at.is_none_or(|at| at.elapsed() >= REFRESH_EVERY)) {
            state.loading = true;
            let wake = std::mem::take(&mut state.wake);
            let (before, known, deep) = (state.sheets.clone(), state.shared.clone(), state.deep.clone());
            state.at = Some(Instant::now());
            std::thread::spawn(move || {
                let sheets = Arc::new(gather(before.as_deref().map_or(&[], |sheets| sheets), wake, deep.as_deref()));
                let shared = Arc::new(share(known.as_deref(), &sheets, deep.as_deref(), wake));
                let mut state = crate::disks::state();
                // Quem pediu outra leitura no meio desta (F5) ainda a terá.
                state.at = state.at.map(|_| Instant::now());
                (state.sheets, state.shared, state.loading) = (Some(sheets), Some(shared), false);
            });
        }
        (state.sheets.clone(), state.shared.clone(), state.deep.is_none())
    };
    let mut data = Data { pending: sheets.is_none(), ..Default::default() };
    for sheet in sheets.iter().flat_map(|sheets| sheets.iter()) {
        let load = m.disks.disks.iter().find(|load| load.path == sheet.path);
        let mut now = live(sheet, load, &sensors::disk_readings(&sheet.path).unwrap_or_default());
        if digging {
            now.push((ERRORS, line("Erros registrados pelo Windows", "Lendo…", "")));
        }
        add_disk(&mut data, sheet, now);
    }
    if let Some(shared) = shared {
        add_shared(&mut data, &shared);
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assuntos_em_ordem_e_cada_particao_no_seu_no() {
        let sheet = Sheet {
            path: "d0".into(),
            title: "X — disco 0, C:".into(),
            asleep: true,
            lines: vec![(SIZE, line("Capacidade", "1 TB", "")), (IDENTITY, line("Modelo", "X", ""))],
            table: vec![line("Partições", 2, "")],
            partitions: vec![("Partição 1".into(), vec![line("Tipo", "Dados", "")]), ("Partição 2 (C:)".into(), vec![line("Tipo", "Dados", "")])],
            ..Default::default()
        };
        let readings = [sensors::number("Disco", Kind::Temperature, 40.0, ""), sensors::words("Estado", Kind::Health, "Sem alertas", "")];
        let mut data = Data::default();
        add_disk(&mut data, &sheet, live(&sheet, None, &readings));
        let paths: Vec<String> = (0..data.groups.len()).map(|group| data.path(group)[2..].join(">")).collect();
        assert_eq!(paths, ["Agora", "Saúde", "Identificação", "Tamanho e setores", "Partições e volumes>Partição 1", "Partições e volumes>Partição 2 (C:)"]);
        assert_eq!(data.rows[0].cells[1], "em repouso");
        assert_eq!(data.rows[1].cells[0], "Temperatura");
        // Cada linha se distingue das outras.
        let keys: std::collections::HashSet<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys.len(), data.rows.len());
        assert_eq!([disk_of(&data.groups[5]), subject_of(&data.groups[5])], ["X — disco 0, C:", PARTITIONS]);
        // Ao lado dos discos, um ramo para cada coisa que não é de um disco só.
        let drive = optical::Drive { path: "cd".into(), name: "Y — E:".into(), lines: vec![line("Modelo", "Y", "")], ..Default::default() };
        let pool = spaces::Pool { name: "Arquivos".into(), parts: vec![("Conjunto".into(), vec![line("Estado", "Saudável", "")])] };
        let old = || line("Pendrive", "8 GB", "");
        add_shared(&mut data, &Shared { drives: vec![drive], pools: vec![pool], rules: vec![line("TRIM", "Ligado", "")], past: vec![old(), old()] });
        let added = data.groups[6..].iter().map(|title| [disk_of(title), subject_of(title)].join(">")).collect::<Vec<_>>();
        assert_eq!(added, [format!("Y — E:>{DRIVES}"), format!("Arquivos — Conjunto>{POOLS}"), format!("{RULES}>{RULES}"), format!("{PAST}>{PAST}")]);
        let keys: std::collections::HashSet<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys.len(), data.rows.len());
    }

    #[test]
    fn alinhamento_das_particoes() {
        let begins = |start: u64, kind: &str| partition_lines(&Partition { number: 1, start, length: 1 << 24, kind: kind.into(), ..Default::default() }, None, None).1[2].detail.clone();
        assert_eq!([begins(1 << 20, "Dados"), begins(17 << 10, "Reservada da Microsoft")], ["alinhada", ""]);
        assert!(begins(32256, "Dados").starts_with("desalinhada"));
    }

    #[test]
    fn velocidades() {
        let l = pcie(Some(4), Some(4)).unwrap();
        assert_eq!((l.value.as_str(), l.detail.as_str()), ("PCIe 4.0 x4", "até 7,88 GB/s"));
        assert!(pcie(Some(0), Some(4)).is_none() && pcie(Some(3), None).is_none());
        // Um disco USB 3 numa porta ou cabo de USB 2.
        assert!(!usb_text(2, 2).detail.is_empty() && usb_text(3, 1).detail.is_empty() && usb_text(2, 0).detail.is_empty());
        assert_eq!(usb_text(3, 5).value, "USB 3 (10 Gb/s ou mais)");
        let lanes = |speed: u32, extra: u32| usb_lanes(&[1u32, 24, speed, extra, speed, extra].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        assert_eq!([lanes(10 << 16 | 3 << 4, 1), lanes(10 << 16 | 3 << 4, 0), lanes(0, 0), usb_lanes(&[])], [Some("USB 3 (20 Gb/s, 2 pistas)".into()), Some("USB 3 (10 Gb/s)".into()), None, None]);
    }

    #[test]
    fn identificador_do_fabricante() {
        let mut d = vec![0u8; 12 + 24];
        d[8] = 1;
        d[12] = 1;
        d[16] = 3;
        d[20] = 8;
        d[28..36].copy_from_slice(&[0x50, 0x01, 0x4E, 0xE2, 0, 0, 0, 1]);
        assert_eq!(unique_id(&d).unwrap().value, "50014EE200000001");
        assert!(unique_id(&[]).is_none());
    }

    /// Lê os discos desta máquina. Só lê; no Windows de verdade sempre há um.
    #[test]
    fn discos_desta_maquina() {
        let deep = dig(false);
        let sheets = gather(&[], false, Some(&deep));
        for sheet in &sheets {
            println!("== {} ({} bytes)", sheet.title, sheet.bytes);
            for (subject, l) in sheet.lines.iter().chain(&sheet.notes) {
                println!("{subject}: {} = {} [{}]", l.item, l.value, l.detail);
            }
            for l in &sheet.table {
                println!("{SIZE}: {} = {} [{}]", l.item, l.value, l.detail);
            }
            for (name, lines) in &sheet.partitions {
                println!("-- {name}");
                lines.iter().for_each(|l| println!("   {} = {} [{}]", l.item, l.value, l.detail));
            }
        }
        let shared = share(None, &sheets, Some(&deep), true);
        for l in shared.rules.iter().chain(&shared.past) {
            println!("{} = {} [{}]", l.item, l.value, l.detail);
        }
        println!("{} unidades ópticas, {} conjuntos", shared.drives.len(), shared.pools.len());
        for sheet in sheets.iter().filter(|sheet| sheet.known) {
            assert!(!sheet.lines.is_empty() && !sheet.title.is_empty());
            // Da segunda vez, o que não muda fica como estava.
            let again = gather(&sheets, false, Some(&deep));
            assert!(again.iter().any(|other| other.path == sheet.path && other.lines == sheet.lines));
        }
    }
}
