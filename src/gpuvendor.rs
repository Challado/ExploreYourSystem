//! Sensores da placa de vídeo pelas bibliotecas que cada fabricante instala
//! junto com o driver, para o que o Windows não informa (ou informa pouco):
//! clocks, cada temperatura, ventoinha em RPM e em %, consumo em watts,
//! tensão, uso do controlador de memória e do motor de vídeo, estado de
//! desempenho e o motivo de a placa estar segurando o clock. E, uma vez só, a
//! ficha da placa: unidades, larguras, limites e versões.
//!
//! - NVIDIA: NVAPI (`nvapi64.dll`, ou `nvapi.dll` em 32 bits), só as funções
//!   públicas do SDK, e a NVML (`nvml.dll`), que o driver também instala.
//! - AMD: ADL (`atiadlxx.dll`), Overdrive 8 (PMLog) e, nas placas mais
//!   antigas, Overdrive N.
//! - Intel: IGCL (`ControlLib.dll`), dos drivers de 2022 em diante.
//!
//! As bibliotecas só são carregadas se há uma placa daquele fabricante, e só
//! da pasta do sistema (o programa roda como administrador). Sem elas, nada
//! muda: fica o que o Windows informa. Este módulo não depende do resto do
//! programa, fora a tabela de chips.

use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::core::PCSTR;

pub(crate) use crate::compat::load;

pub const NVIDIA: u32 = 0x10DE;
pub const AMD: u32 = 0x1002;
pub const INTEL: u32 = 0x8086;

/// A medida de um valor avulso.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unit {
    Mhz,
    Watt,
    Volt,
    Ampere,
    Percent,
    Rpm,
    Celsius,
    /// Por segundo.
    Bytes,
    WattHour,
    /// Uma contagem que só cresce.
    Total,
}

/// Um dado fixo da placa: se é do chip (ou da placa e do driver), o nome, o
/// valor e a explicação.
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub chip: bool,
    pub item: &'static str,
    pub value: String,
    pub detail: String,
}

fn fact(chip: bool, item: &'static str, value: impl ToString, detail: impl Into<String>) -> Fact {
    Fact { chip, item, value: value.to_string(), detail: detail.into() }
}

/// O que a biblioteca do fabricante diz de uma placa agora. Tudo opcional:
/// cada placa e cada driver informa uma parte.
#[derive(Clone, Debug, Default)]
pub struct Sensors {
    /// De onde veio: "NVAPI", "AMD ADL", "Intel IGCL".
    pub source: &'static str,
    pub name: String,
    /// Clocks agora, em MHz.
    pub core_clock: Option<f32>,
    pub memory_clock: Option<f32>,
    pub video_clock: Option<f32>,
    /// Cada sensor de temperatura, em °C: ("Núcleo", 54.0)…
    pub temperatures: Vec<(&'static str, f32)>,
    pub fan_rpm: Option<f32>,
    pub fan_percent: Option<f32>,
    /// Consumo em watts.
    pub power: Option<f32>,
    /// Tensão do núcleo, em volts.
    pub voltage: Option<f32>,
    /// Uso de partes da placa, em %: ("Controlador de memória", 12.0)…
    pub loads: Vec<(&'static str, f32)>,
    /// Estado de desempenho (P0 é o mais alto).
    pub pstate: Option<u32>,
    /// Por que a placa está segurando o clock agora.
    pub limits: Vec<&'static str>,
    /// O que só algumas placas têm: outros clocks, consumos, tensões…
    pub more: Vec<(Unit, String, f32)>,
    /// O que não é uma medida: ("Conexão PCI Express agora", "PCIe 4.0 x8")…
    pub words: Vec<(&'static str, String)>,
    /// O que não muda; vale mesmo com a placa em repouso.
    pub sheet: Arc<Vec<Fact>>,
}

/// O ponto mais quente do chip, que cada fabricante mede de um jeito.
const HOTTEST: &str = "Ponto mais quente";

impl Sensors {
    /// Junta o que foi lido direto da placa, no lugar do que se tinha lido antes.
    pub fn add_heat(&mut self, hottest: Option<f32>, chips: &[(usize, f32)]) {
        if let Some(celsius) = hottest {
            match self.temperatures.iter_mut().find(|(name, _)| *name == HOTTEST) {
                Some(known) => known.1 = celsius,
                None => self.temperatures.push((HOTTEST, celsius)),
            }
        }
        if !chips.is_empty() {
            self.more.retain(|(_, name, _)| !name.starts_with("Chip de memória "));
            self.more.extend(chips.iter().map(|(index, celsius)| (Unit::Celsius, format!("Chip de memória {}", index + 1), *celsius)));
        }
    }

    /// A temperatura principal: a do núcleo, ou a primeira informada.
    pub fn core_temperature(&self) -> Option<f32> {
        self.temperatures.iter().find(|(name, _)| name.starts_with("Núcleo")).or(self.temperatures.first()).map(|(_, value)| *value)
    }

    /// A temperatura principal, para pô-la em dia.
    pub fn core_mut(&mut self) -> Option<&mut f32> {
        let index = self.temperatures.iter().position(|(name, _)| name.starts_with("Núcleo")).unwrap_or(0);
        self.temperatures.get_mut(index).map(|(_, value)| value)
    }

    /// Nada foi informado?
    pub fn blank(&self) -> bool {
        self.fields().is_empty()
    }

    /// Cada dado como (nome, valor), já em texto, na ordem em que aparece.
    pub fn fields(&self) -> Vec<(String, String)> {
        let number = |value: f32, places: usize| format!("{value:.places$}").replace('.', ",");
        let mut out = Vec::new();
        for (label, value) in [("Clock do núcleo", self.core_clock), ("Clock da memória", self.memory_clock), ("Clock do vídeo", self.video_clock)] {
            if let Some(value) = value {
                out.push((label.to_string(), format!("{} MHz", number(value, 0))));
            }
        }
        for (name, value) in &self.temperatures {
            out.push((format!("Temperatura: {name}"), format!("{} °C", number(*value, 1))));
        }
        if let Some(rpm) = self.fan_rpm {
            out.push(("Ventoinha".to_string(), if rpm < 1.0 { "Parada".to_string() } else { format!("{} RPM", number(rpm, 0)) }));
        }
        if let Some(percent) = self.fan_percent {
            out.push(("Ventoinha (força)".to_string(), format!("{} %", number(percent, 0))));
        }
        if let Some(watts) = self.power {
            out.push(("Consumo".to_string(), format!("{} W", number(watts, 1))));
        }
        if let Some(volts) = self.voltage {
            out.push(("Tensão do núcleo".to_string(), format!("{} V", number(volts, 3))));
        }
        for (name, value) in &self.loads {
            out.push((format!("Uso: {name}"), format!("{} %", number(*value, 0))));
        }
        if let Some(state) = self.pstate {
            out.push(("Estado de desempenho".to_string(), format!("P{state}")));
        }
        if !self.limits.is_empty() {
            out.push(("Segurando o clock por".to_string(), self.limits.join(", ")));
        }
        for (unit, name, value) in &self.more {
            let (places, symbol) = match unit {
                Unit::Bytes => {
                    out.push((name.clone(), format!("{}/s", crate::perf::bytes(*value as f64))));
                    continue;
                }
                Unit::WattHour => {
                    out.push((name.clone(), format!("{} kWh", number(*value / 1000.0, 2))));
                    continue;
                }
                Unit::Total => {
                    out.push((name.clone(), crate::perf::thousands(*value as u64)));
                    continue;
                }
                Unit::Mhz => (0, "MHz"),
                Unit::Watt => (1, "W"),
                Unit::Volt => (3, "V"),
                Unit::Ampere => (1, "A"),
                Unit::Percent => (0, "%"),
                Unit::Rpm => (0, "RPM"),
                Unit::Celsius => (0, "°C"),
            };
            out.push((name.clone(), format!("{} {symbol}", number(*value, places))));
        }
        out.extend(self.words.iter().map(|(name, value)| (name.to_string(), value.clone())));
        out
    }
}

/// Uma placa vista pela biblioteca do fabricante, com o que serve para achar
/// a mesma placa na lista do Windows.
#[derive(Clone, Debug)]
pub struct Reading {
    pub vendor: u32,
    /// O barramento PCI, quando a biblioteca informa.
    pub bus: Option<u32>,
    /// O LUID do Windows, quando a biblioteca informa.
    pub luid: Option<u64>,
    pub sensors: Sensors,
}

/// Uma biblioteca: ainda não tentada, carregada, ou que não abriu.
#[derive(Default)]
enum Slot<T> {
    #[default]
    Untried,
    Ready(T),
    /// Tenta-se de novo daqui a pouco: logo depois do logon o driver pode não
    /// estar pronto, e a placa de um notebook pode estar desligada.
    Absent(Instant),
}

/// Quanto esperar para abrir de novo a biblioteca que falhou.
const RETRY: Duration = Duration::from_secs(60);

impl<T> Slot<T> {
    fn get(&mut self, wanted: bool, open: impl FnOnce() -> Option<T>) -> Option<&mut T> {
        if !wanted {
            return None;
        }
        if matches!(self, Slot::Untried) || matches!(self, Slot::Absent(at) if at.elapsed() >= RETRY) {
            *self = open().map_or_else(|| Slot::Absent(Instant::now()), Slot::Ready);
        }
        match self {
            Slot::Ready(library) => Some(library),
            _ => None,
        }
    }

    /// O que a biblioteca leu. Se nenhuma placa disse coisa alguma (o driver foi
    /// trocado, a placa saiu), ela se abre de novo mais tarde.
    fn checked(&mut self, readings: Vec<Reading>) -> Vec<Reading> {
        if readings.iter().all(|reading| reading.sensors.blank()) {
            *self = Slot::Absent(Instant::now());
            return Vec::new();
        }
        readings
    }
}

/// As bibliotecas dos três fabricantes, abertas na primeira leitura em que
/// há uma placa de cada um.
#[derive(Default)]
pub struct Vendors {
    nvidia: Slot<nv::Nvapi>,
    amd: Slot<adl::Adl>,
    intel: Slot<igcl::Igcl>,
}

impl Vendors {
    /// Uma leitura de todas as placas. `present`: os fabricantes (PCI) das
    /// placas a ler agora; só as bibliotecas deles são carregadas e chamadas.
    pub fn read(&mut self, present: &[u32]) -> Vec<Reading> {
        let mut out = Vec::new();
        if let (Slot::Ready(library), false) = (&mut self.nvidia, present.contains(&NVIDIA)) {
            library.rest();
        }
        if let Some(readings) = self.nvidia.get(present.contains(&NVIDIA), nv::Nvapi::open).map(|library| library.read()) {
            out.extend(self.nvidia.checked(readings));
        }
        if let Some(readings) = self.amd.get(present.contains(&AMD), adl::Adl::open).map(|library| library.read()) {
            out.extend(self.amd.checked(readings));
        }
        if let Some(readings) = self.intel.get(present.contains(&INTEL), igcl::Igcl::open).map(|library| library.read()) {
            out.extend(self.intel.checked(readings));
        }
        out
    }
}

pub use nv::screen as nvidia_screen;

// --- Carregar as bibliotecas ---------------------------------------------------------

/// Uma função exportada, como ponteiro do tipo `T` (um `extern fn`).
///
/// # Safety
/// `T` tem de ser um ponteiro de função com a assinatura certa.
pub(crate) unsafe fn symbol<T: Copy>(module: HMODULE, name: &str) -> Option<T> {
    let name = format!("{name}\0");
    let function = unsafe { GetProcAddress(module, PCSTR(name.as_ptr())) }?;
    debug_assert_eq!(size_of::<T>(), size_of_val(&function));
    Some(unsafe { std::mem::transmute_copy(&function) })
}

/// A geração e a largura de uma conexão PCI Express, em texto.
fn link(generation: u32, width: u32) -> Option<String> {
    ((1..=8).contains(&generation) && (1..=32).contains(&width)).then(|| format!("PCIe {generation}.0 x{width}"))
}

/// Uma velocidade de memória ou de preenchimento, com uma casa: "128,1".
fn decimal(value: f64) -> String {
    format!("{value:.1}").replace('.', ",")
}

fn megabytes(bytes: u64) -> String {
    if bytes >= 1 << 30 && bytes.is_multiple_of(1 << 30) { format!("{} GB", bytes >> 30) } else { format!("{} MB", bytes >> 20) }
}

const BUS_WIDTH: &str = "Barramento da memória";
const BANDWIDTH: &str = "Largura de banda da memória";
const TEXTURES: &str = "Unidades de textura (TMU)";
const RASTER: &str = "Unidades de saída (ROP)";
const VIDEO_BIOS: &str = "BIOS de vídeo";
const POWER_LIMIT: &str = "Limite de consumo";
const LINK_NOW: &str = "Conexão PCI Express agora";

/// Texto de um vetor de bytes terminado em zero.
fn ctext(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

/// Uma estrutura C zerada.
fn zeroed<T>() -> T {
    // SAFETY: só usado com estruturas C de números e ponteiros que podem ser nulos.
    unsafe { std::mem::zeroed() }
}

// --- NVIDIA: NVAPI ---------------------------------------------------------------------

mod nv {
    use std::ffi::c_void;

    use std::cell::{Cell, RefCell};
    use std::sync::Arc;

    use super::nvml::Nvml;
    use super::{BANDWIDTH, BUS_WIDTH, Fact, Reading, Sensors, TEXTURES, VIDEO_BIOS, ctext, decimal, fact, load, symbol, zeroed};

    /// O número de cada função, como no cabeçalho `nvapi_interface.h` do SDK.
    const INITIALIZE: u32 = 0x0150_E828;
    const DISPLAY_BY_NAME: u32 = 0xAE45_7190;
    const DISPLAY_PORT: u32 = 0xC64F_F367;
    const VARIABLE_RATE: u32 = 0xDF8F_DA57;
    const ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
    const GET_FULL_NAME: u32 = 0xCEEE_8E9F;
    const GET_BUS_ID: u32 = 0x1BE0_B8E5;
    const GET_THERMAL_SETTINGS: u32 = 0xE364_0A56;
    const GET_ALL_CLOCK_FREQUENCIES: u32 = 0xDCB6_16C3;
    const GET_DYNAMIC_PSTATES_INFO_EX: u32 = 0x60DE_D2ED;
    const GET_TACH_READING: u32 = 0x5F60_8315;
    const GET_CURRENT_PSTATE: u32 = 0x927D_A4F6;
    const GET_PERF_DECREASE_INFO: u32 = 0x7F7F_4600;
    const GET_PCI_IDENTIFIERS: u32 = 0x2DDF_B66E;
    const GET_VBIOS_VERSION: u32 = 0xA561_FD7D;
    const GET_CORE_COUNT: u32 = 0xC702_6A87;
    const GET_RAM_BUS_WIDTH: u32 = 0x7975_C581;
    const GET_HDCP_SUPPORT: u32 = 0xF089_EEF5;

    /// Todos os sensores de temperatura de uma vez (`NVAPI_THERMAL_TARGET_ALL`).
    const THERMAL_ALL: u32 = 15;

    /// A versão de uma estrutura: o tamanho nos 16 bits de baixo.
    const fn version<T>(number: u32) -> u32 {
        size_of::<T>() as u32 | number << 16
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ThermalSensor {
        controller: i32,
        default_min: i32,
        default_max: i32,
        current: i32,
        target: i32,
    }

    /// `NV_GPU_THERMAL_SETTINGS_V2`.
    #[repr(C)]
    pub(super) struct ThermalSettings {
        version: u32,
        count: u32,
        sensor: [ThermalSensor; 3],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ClockDomain {
        present: u32,
        /// Em kHz.
        frequency: u32,
    }

    /// `NV_GPU_CLOCK_FREQUENCIES_V2`: o tipo (0 = agora) e um domínio por clock.
    #[repr(C)]
    pub(super) struct ClockFrequencies {
        version: u32,
        clock_type: u32,
        domain: [ClockDomain; 32],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Utilization {
        present: u32,
        percentage: u32,
    }

    /// `NV_GPU_DYNAMIC_PSTATES_INFO_EX`: 0 GPU, 1 memória, 2 vídeo, 3 barramento.
    #[repr(C)]
    pub(super) struct DynamicPstates {
        version: u32,
        flags: u32,
        utilization: [Utilization; 8],
    }

    /// `NV_GPU_GET_HDCP_SUPPORT_STATUS`: se o chip aceita, onde estão as chaves e se há.
    #[repr(C)]
    pub(super) struct HdcpSupport {
        version: u32,
        fuse: u32,
        source: u32,
        keys: u32,
    }

    /// Só o que as três respostas juntas afirmam. Não liga a proteção para descobrir.
    pub(super) fn hdcp(fuse: u32, source: u32, keys: u32) -> Option<Fact> {
        let (value, detail) = match (fuse, source, keys) {
            (2, 2..=5, 2) => ("Sim", "a placa tem as chaves; a tela também precisa aceitar"),
            (2, _, 1) | (2, 1, _) => ("Não", "o chip aceita, mas a placa não tem as chaves"),
            (1, ..) => ("Não", "desligada no chip"),
            _ => return None,
        };
        Some(fact(false, "Proteção de conteúdo na saída (HDCP)", value, detail))
    }

    /// `NV_DISPLAY_PORT_INFO`: a versão do monitor, o máximo dele, o que está em uso, as cores e os
    /// sinais (o bit 0 diz se é DisplayPort).
    #[repr(C)]
    pub(super) struct DisplayPort {
        version: u32,
        revision: u32,
        most_rate: u32,
        most_lanes: u32,
        rate: u32,
        lanes: u32,
        colors: [u32; 4],
        flags: u32,
    }

    /// `NV_GET_VRR_INFO`: um sinal por bit, e o espaço reservado.
    #[repr(C)]
    pub(super) struct Variable {
        version: u32,
        flags: u32,
        reserved: [u32; 4],
    }

    /// A conexão DisplayPort em uso. As velocidades são as da norma, em 270 Mb/s por unidade; um
    /// número fora delas não é mostrado.
    pub(super) fn port_line(most: (u32, u32), now: (u32, u32), flags: u32) -> Option<(&'static str, String, String)> {
        let speed = |rate: u32| match rate {
            0x06 => Some("1,62"),
            0x0A => Some("2,7"),
            0x14 => Some("5,4"),
            0x1E => Some("8,1"),
            _ => None,
        };
        let lanes = |count: u32| matches!(count, 1 | 2 | 4).then_some(count);
        let text = |(rate, count): (u32, u32)| Some(format!("{} × {} Gb/s", lanes(count)?, speed(rate)?));
        let value = text(now).filter(|_| flags & 1 != 0)?;
        Some(("Enlace DisplayPort em uso", value, text(most).map_or(String::new(), |most| format!("pistas × velocidade de cada uma; o máximo entre a placa e o monitor é {most}"))))
    }

    /// A taxa variável: 1 ligada, 2 possível, 0x10 a tela está nela agora.
    pub(super) fn variable_line(flags: u32) -> (&'static str, String, String) {
        let (on, about) = match flags {
            f if f & 0x10 != 0 => ("Sim", "a tela acompanha os quadros"),
            f if f & 1 != 0 => ("Não", "ligada para este monitor, à espera de um jogo ou programa que a use"),
            f if f & 2 != 0 => ("Não", "o monitor a aceita, mas ela não está ligada"),
            _ => ("Não", ""),
        };
        ("Taxa variável em uso agora", on.to_string(), about.to_string())
    }

    /// O que a biblioteca da NVIDIA diz de um monitor, pelo nome dele no GDI.
    pub fn screen(device: &str) -> Vec<(&'static str, String, String)> {
        type ByName = unsafe extern "C" fn(*const u8, *mut u32) -> i32;
        type GetPort = unsafe extern "C" fn(*mut c_void, u32, *mut DisplayPort) -> i32;
        type GetVariable = unsafe extern "C" fn(u32, *mut Variable) -> i32;
        let mut out = Vec::new();
        let Some(module) = load(if cfg!(target_pointer_width = "64") { "nvapi64.dll" } else { "nvapi.dll" }) else { return out };
        // SAFETY: cada número dá a função da assinatura declarada no SDK.
        unsafe {
            let Some(query) = symbol::<QueryInterface>(module, "nvapi_QueryInterface") else { return out };
            let function = |id: u32| Some(query(id)).filter(|f| !f.is_null());
            let ready = function(INITIALIZE).is_some_and(|f| std::mem::transmute::<*mut c_void, Initialize>(f)() == 0);
            let Some(by_name) = function(DISPLAY_BY_NAME).filter(|_| ready).map(|f| std::mem::transmute::<*mut c_void, ByName>(f)) else { return out };
            let mut id = 0;
            if by_name(format!("{device}\0").as_ptr(), &mut id) != 0 {
                return out;
            }
            // A versão 2 tem o mesmo desenho da 1; os drivers antigos só conhecem esta.
            for number in [2, 1] {
                let mut port = DisplayPort { version: version::<DisplayPort>(number), ..zeroed() };
                if function(DISPLAY_PORT).is_some_and(|f| std::mem::transmute::<*mut c_void, GetPort>(f)(std::ptr::null_mut(), id, &mut port) == 0) {
                    out.extend(port_line((port.most_rate, port.most_lanes), (port.rate, port.lanes), port.flags));
                    break;
                }
            }
            let mut variable = Variable { version: version::<Variable>(1), ..zeroed() };
            if function(VARIABLE_RATE).is_some_and(|f| std::mem::transmute::<*mut c_void, GetVariable>(f)(id, &mut variable) == 0) {
                out.push(variable_line(variable.flags));
            }
        }
        out
    }

    type GetHdcp = unsafe extern "C" fn(*mut c_void, *mut HdcpSupport) -> i32;
    type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;
    type Initialize = unsafe extern "C" fn() -> i32;
    type EnumPhysicalGpus = unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> i32;
    type GetFullName = unsafe extern "C" fn(*mut c_void, *mut u8) -> i32;
    type GetU32 = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
    type GetThermal = unsafe extern "C" fn(*mut c_void, u32, *mut ThermalSettings) -> i32;
    type GetClocks = unsafe extern "C" fn(*mut c_void, *mut ClockFrequencies) -> i32;
    type GetPstates = unsafe extern "C" fn(*mut c_void, *mut DynamicPstates) -> i32;

    type GetPciIdentifiers = unsafe extern "C" fn(*mut c_void, *mut u32, *mut u32, *mut u32, *mut u32) -> i32;

    struct Gpu {
        handle: usize,
        name: String,
        bus: Option<u32>,
        /// O que só a NVAPI diz da ficha: núcleos, bits da memória, BIOS, chip.
        cores: u32,
        bus_width: u32,
        bios: String,
        chip: Option<&'static crate::gpuchips::Chip>,
        hdcp: Option<Fact>,
        sheet: RefCell<Arc<Vec<Fact>>>,
        /// O que a NVML disse por último.
        extra: RefCell<Sensors>,
    }

    pub struct Nvapi {
        /// A segunda biblioteca, fechada enquanto a placa descansa.
        nvml: RefCell<Option<Nvml>>,
        /// Quantas leituras seguidas; a NVML só se abre para uma série delas.
        streak: Cell<u32>,
        gpus: Vec<Gpu>,
        thermal: Option<GetThermal>,
        clocks: Option<GetClocks>,
        pstates: Option<GetPstates>,
        tach: Option<GetU32>,
        pstate: Option<GetU32>,
        decrease: Option<GetU32>,
    }

    impl Nvapi {
        pub fn open() -> Option<Self> {
            let module = load(if cfg!(target_pointer_width = "64") { "nvapi64.dll" } else { "nvapi.dll" })?;
            let query: QueryInterface = unsafe { symbol(module, "nvapi_QueryInterface") }?;
            // SAFETY: cada número dá a função da assinatura declarada no SDK.
            let function = |id: u32| {
                let pointer = unsafe { query(id) };
                (!pointer.is_null()).then_some(pointer)
            };
            unsafe {
                let initialize: Initialize = std::mem::transmute(function(INITIALIZE)?);
                if initialize() != 0 {
                    return None;
                }
                let enumerate: EnumPhysicalGpus = std::mem::transmute(function(ENUM_PHYSICAL_GPUS)?);
                let full_name: Option<GetFullName> = function(GET_FULL_NAME).map(|f| std::mem::transmute(f));
                let bus_id: Option<GetU32> = function(GET_BUS_ID).map(|f| std::mem::transmute(f));
                let mut handles = [std::ptr::null_mut::<c_void>(); 64];
                let mut count = 0u32;
                if enumerate(handles.as_mut_ptr(), &mut count) != 0 || count == 0 {
                    return None;
                }
                let gpus = handles[..count.min(64) as usize]
                    .iter()
                    .map(|&handle| {
                        let mut name = [0u8; 64];
                        let name = match full_name {
                            Some(f) if f(handle, name.as_mut_ptr()) == 0 => ctext(&name),
                            _ => String::new(),
                        };
                        let mut bus = 0u32;
                        let bus = bus_id.filter(|f| f(handle, &mut bus) == 0).map(|_| bus);
                        let number = |id: u32| {
                            let mut value = 0u32;
                            let f: GetU32 = std::mem::transmute(function(id)?);
                            (f(handle, &mut value) == 0).then_some(value)
                        };
                        let mut bios = [0u8; 256];
                        let bios = match function(GET_VBIOS_VERSION).map(|f| std::mem::transmute::<*mut c_void, GetFullName>(f)) {
                            Some(f) if f(handle, bios.as_mut_ptr()) == 0 => ctext(&bios),
                            _ => String::new(),
                        };
                        let mut support = HdcpSupport { version: version::<HdcpSupport>(1), ..zeroed() };
                        let hdcp = function(GET_HDCP_SUPPORT).map(|f| std::mem::transmute::<*mut c_void, GetHdcp>(f)).filter(|f| f(handle, &mut support) == 0).and_then(|_| hdcp(support.fuse, support.source, support.keys));
                        let mut ids = [0u32; 4];
                        let [device, subsystem, revision, external] = &mut ids;
                        let chip = function(GET_PCI_IDENTIFIERS)
                            .map(|f| std::mem::transmute::<*mut c_void, GetPciIdentifiers>(f))
                            .filter(|f| f(handle, device, subsystem, revision, external) == 0)
                            .and_then(|_| crate::gpuchips::find(super::NVIDIA, ids[0] >> 16));
                        Gpu {
                            handle: handle as usize,
                            name,
                            bus,
                            cores: number(GET_CORE_COUNT).unwrap_or(0),
                            bus_width: number(GET_RAM_BUS_WIDTH).unwrap_or(0),
                            bios,
                            chip,
                            hdcp,
                            sheet: Default::default(),
                            extra: Default::default(),
                        }
                    })
                    .collect();
                Some(Self {
                    nvml: RefCell::new(None),
                    streak: Cell::new(0),
                    gpus,
                    thermal: function(GET_THERMAL_SETTINGS).map(|f| std::mem::transmute(f)),
                    clocks: function(GET_ALL_CLOCK_FREQUENCIES).map(|f| std::mem::transmute(f)),
                    pstates: function(GET_DYNAMIC_PSTATES_INFO_EX).map(|f| std::mem::transmute(f)),
                    tach: function(GET_TACH_READING).map(|f| std::mem::transmute(f)),
                    pstate: function(GET_CURRENT_PSTATE).map(|f| std::mem::transmute(f)),
                    decrease: function(GET_PERF_DECREASE_INFO).map(|f| std::mem::transmute(f)),
                })
            }
        }

        /// Ninguém pergunta por ela agora: a NVML se fecha, para não atrapalhar o
        /// descanso da placa de um notebook.
        pub fn rest(&mut self) {
            self.streak.set(0);
            self.nvml.replace(None);
        }

        pub fn read(&self) -> Vec<Reading> {
            let first = self.gpus.iter().any(|gpu| gpu.sheet.borrow().is_empty());
            self.streak.set(self.streak.get().saturating_add(1));
            let mut nvml = self.nvml.borrow_mut();
            if nvml.is_none() && (first || matches!(self.streak.get(), 2 | 60)) {
                *nvml = Nvml::open();
            }
            self.gpus
                .iter()
                .map(|gpu| {
                    let mut sensors = self.sensors(gpu);
                    let device = nvml.as_ref().and_then(|library| Some((library, library.device(gpu.bus?)?)));
                    if let Some((library, device)) = device {
                        *gpu.extra.borrow_mut() = library.read(device);
                    }
                    if gpu.sheet.borrow().is_empty() {
                        gpu.sheet.replace(Arc::new(self.sheet(gpu, device)));
                    }
                    super::nvml::merge(&mut sensors, &gpu.extra.borrow());
                    sensors.sheet = gpu.sheet.borrow().clone();
                    Reading { vendor: super::NVIDIA, bus: gpu.bus, luid: None, sensors }
                })
                .collect()
        }

        /// Um clock garantido: 1 = base, 2 = turbo. Em MHz.
        fn rated(&self, gpu: &Gpu, kind: u32) -> Option<f64> {
            let mut c: ClockFrequencies = zeroed();
            (c.version, c.clock_type) = (version::<ClockFrequencies>(2), kind);
            let known = unsafe { self.clocks?(gpu.handle as *mut c_void, &mut c) } == 0;
            (known && c.domain[0].present & 1 != 0 && c.domain[0].frequency > 0).then(|| c.domain[0].frequency as f64 / 1000.0)
        }

        /// O que não muda na placa.
        fn sheet(&self, gpu: &Gpu, nvml: Option<(&Nvml, usize)>) -> Vec<Fact> {
            let mut out = Vec::new();
            let ask = |name: &str| nvml.and_then(|(library, device)| library.number(device, name));
            let cores = if gpu.cores > 0 { gpu.cores } else { ask("nvmlDeviceGetNumGpuCores").unwrap_or(0) };
            let (base, boost) = (self.rated(gpu, 1), self.rated(gpu, 2));
            if cores > 0 {
                out.push(fact(true, "Núcleos (CUDA)", cores, "os que calculam os efeitos e a geometria"));
            }
            if let Some(chip) = gpu.chip.filter(|chip| cores > 0 && chip.cores_per_texture > 0) {
                let units = cores / chip.cores_per_texture;
                out.push(fact(true, TEXTURES, units, "uma para cada grupo de núcleos deste projeto"));
                if let Some(boost) = boost {
                    out.push(fact(true, "Preenchimento de texturas", format!("{} GTexel/s", decimal(units as f64 * boost / 1000.0)), "unidades de textura × clock turbo"));
                }
            }
            for (item, clock) in [("Clock base", base), ("Clock turbo", boost)] {
                if let Some(clock) = clock {
                    out.push(fact(true, item, format!("{clock:.0} MHz"), "o garantido pelo fabricante da placa"));
                }
            }
            let width = if gpu.bus_width > 0 { gpu.bus_width } else { ask("nvmlDeviceGetMemoryBusWidth").unwrap_or(0) };
            if width > 0 {
                out.push(fact(true, BUS_WIDTH, format!("{width} bits"), ""));
            }
            if let Some(clock) = nvml.and_then(|(library, device)| library.clock_limit(device, 2)).filter(|_| width > 0) {
                let rate = clock as f64 * 2.0 / 1000.0;
                out.push(fact(true, BANDWIDTH, format!("{} GB/s", decimal(rate * width as f64 / 8.0)), format!("{} Gb/s em cada pino, com a memória no clock máximo", decimal(rate))));
            }
            if let Some((library, device)) = nvml {
                out.extend(library.sheet(device));
            }
            if !gpu.bios.is_empty() && !out.iter().any(|known| known.item == VIDEO_BIOS) {
                out.push(fact(false, VIDEO_BIOS, &gpu.bios, ""));
            }
            out.extend(gpu.hdcp.clone());
            // Vazia, seria lida de novo a cada vez.
            if out.is_empty() {
                out.push(fact(false, "Biblioteca do fabricante", "NVAPI", ""));
            }
            out
        }

        fn sensors(&self, gpu: &Gpu) -> Sensors {
            let handle = gpu.handle as *mut c_void;
            let mut s = Sensors { source: "NVAPI", name: gpu.name.clone(), ..Default::default() };
            unsafe {
                if let Some(f) = self.thermal {
                    let mut t: ThermalSettings = zeroed();
                    t.version = version::<ThermalSettings>(2);
                    if f(handle, THERMAL_ALL, &mut t) == 0 {
                        for sensor in t.sensor.iter().take(t.count.min(3) as usize) {
                            let name = match sensor.target {
                                1 => "Núcleo",
                                2 => "Memória",
                                4 => "Fonte",
                                8 => "Placa",
                                _ => "Outro sensor",
                            };
                            s.temperatures.push((name, sensor.current as f32));
                        }
                    }
                }
                if let Some(f) = self.clocks {
                    let mut c: ClockFrequencies = zeroed();
                    c.version = version::<ClockFrequencies>(2);
                    if f(handle, &mut c) == 0 {
                        let clock = |index: usize| (c.domain[index].present & 1 != 0).then(|| c.domain[index].frequency as f32 / 1000.0);
                        // 0 gráfico, 4 memória, 8 vídeo (NVAPI_GPU_PUBLIC_CLOCK_*).
                        (s.core_clock, s.memory_clock, s.video_clock) = (clock(0), clock(4), clock(8));
                    }
                }
                if let Some(f) = self.pstates {
                    let mut p: DynamicPstates = zeroed();
                    p.version = version::<DynamicPstates>(1);
                    if f(handle, &mut p) == 0 {
                        for (index, name) in [(1, "Controlador de memória"), (2, "Motor de vídeo"), (3, "Barramento")] {
                            let u = p.utilization[index];
                            if u.present & 1 != 0 {
                                s.loads.push((name, u.percentage.min(100) as f32));
                            }
                        }
                    }
                }
                let mut value = 0u32;
                if let Some(f) = self.tach
                    && f(handle, &mut value) == 0
                {
                    s.fan_rpm = Some(value as f32);
                }
                if let Some(f) = self.pstate
                    && f(handle, &mut value) == 0
                    && value < 16
                {
                    s.pstate = Some(value);
                }
                if let Some(f) = self.decrease
                    && f(handle, &mut value) == 0
                {
                    for (bit, reason) in [(0x1, "temperatura"), (0x2, "limite de energia"), (0x4, "bateria"), (0x8, "pedido de programa"), (0x10, "energia insuficiente")] {
                        if value & bit != 0 {
                            s.limits.push(reason);
                        }
                    }
                }
            }
            s
        }
    }
}

// --- NVIDIA: NVML ----------------------------------------------------------------------

mod nvml {
    use std::ffi::c_void;

    use windows::Win32::Foundation::HMODULE;

    use super::{Fact, HOTTEST, LINK_NOW, POWER_LIMIT, Sensors, Unit, VIDEO_BIOS, ctext, fact, link, load, megabytes, symbol, zeroed};

    /// `nvmlPciInfo_t`.
    #[repr(C)]
    pub(super) struct PciInfo {
        legacy_id: [u8; 16],
        domain: u32,
        bus: u32,
        device: u32,
        device_id: u32,
        subsystem_id: u32,
        id: [u8; 32],
    }

    /// `nvmlFieldValue_t`.
    #[repr(C)]
    pub(super) struct FieldValue {
        field: u32,
        scope: u32,
        timestamp: i64,
        latency: i64,
        kind: u32,
        status: u32,
        value: u64,
    }

    /// `nvmlTemperature_t`, `nvmlMarginTemperature_t`, `nvmlFanSpeedInfo_t` e `nvmlClockOffset_t`: a
    /// versão, que leva o tamanho, e números de 32 bits. O que não se usa fica em zero.
    pub(super) const fn numbered(count: usize) -> u32 {
        (count * 4) as u32 | 1 << 24
    }

    /// Os motivos cujo tempo a biblioteca soma (`nvmlPerfPolicyType_t`): o número, o nome da parte do
    /// tempo de agora e o do total.
    const HELD: [(u32, &str, &str); 5] = [
        (0, "Tempo contida pelo consumo", "Contida pelo consumo desde que o driver carregou"),
        (1, "Tempo contida pela temperatura", "Contida pela temperatura desde que o driver carregou"),
        (3, "Tempo contida pelo limite da placa", "Contida pelo limite da placa desde que o driver carregou"),
        (5, "Tempo contida pela tensão", "Contida pela tensão desde que o driver carregou"),
        (2, "Tempo contida pela outra placa", "Contida pela outra placa desde que o driver carregou"),
    ];

    /// O tempo segurado, em nanossegundos, e o relógio dele, em microssegundos.
    type Held = [u64; 2];

    /// Quanto do tempo entre duas leituras a placa passou contida, em %.
    pub(super) fn held_share([clock, held]: Held, [clock_before, held_before]: Held) -> Option<f32> {
        let (span, held) = (clock.checked_sub(clock_before)?, held.checked_sub(held_before)?);
        (span > 0).then(|| (held as f64 / 10.0 / span as f64).min(100.0) as f32)
    }

    /// Um tempo curto por extenso: "12 min 40 s".
    pub(super) fn span(seconds: u64) -> String {
        match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
            (0, 0, seconds) => format!("{seconds} s"),
            (0, minutes, seconds) => format!("{minutes} min {seconds:02} s"),
            (hours, minutes, _) => format!("{hours} h {minutes:02} min"),
        }
    }

    /// `NVML_FI_DEV_MEMORY_TEMP`.
    const MEMORY_TEMPERATURE: u32 = 82;

    /// Os erros do PCI Express, por gravidade: os que a conexão corrigiu sozinha, os que
    /// ela não corrigiu e os que a derrubaram.
    const LINK_ERRORS: [(u32, &str); 3] = [(173, "corrigidos"), (179, "não corrigidos"), (180, "fatais")];
    /// `NVML_FI_DEV_POWER_AVERAGE` e `NVML_FI_DEV_POWER_INSTANT`, em miliwatts.
    const POWERS: [(u32, &str); 2] = [(185, "Consumo médio, no último segundo"), (186, "Consumo instantâneo")];

    type Device = *mut c_void;
    type Ecc = unsafe extern "C" fn(Device, u32, u32, *mut u64) -> i32;
    type Pages = unsafe extern "C" fn(Device, u32, *mut u32, *mut u64) -> i32;
    type Rows = unsafe extern "C" fn(Device, *mut u32, *mut u32, *mut u32, *mut u32) -> i32;
    type Firmware = unsafe extern "C" fn(Device, *mut u8) -> i32;
    type Plain = unsafe extern "C" fn() -> i32;
    type Count = unsafe extern "C" fn(*mut u32) -> i32;
    type ByIndex = unsafe extern "C" fn(u32, *mut Device) -> i32;
    type Pci = unsafe extern "C" fn(Device, *mut PciInfo) -> i32;
    type One = unsafe extern "C" fn(Device, *mut u32) -> i32;
    type Two = unsafe extern "C" fn(Device, *mut u32, *mut u32) -> i32;
    type Three = unsafe extern "C" fn(Device, *mut u32, *mut u32, *mut u32) -> i32;
    type Which = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
    type Long = unsafe extern "C" fn(Device, *mut u64) -> i32;
    type Text = unsafe extern "C" fn(Device, *mut u8, u32) -> i32;
    type SystemText = unsafe extern "C" fn(*mut u8, u32) -> i32;
    type Fields = unsafe extern "C" fn(Device, i32, *mut FieldValue) -> i32;

    pub struct Nvml {
        module: HMODULE,
        /// (barramento, placa).
        devices: Vec<(u32, usize)>,
        /// O tempo contido que cada placa tinha somado na leitura anterior, por motivo.
        held: std::cell::RefCell<std::collections::HashMap<(usize, u32), Held>>,
    }

    impl Nvml {
        pub fn open() -> Option<Self> {
            let module = load("nvml.dll")?;
            unsafe {
                if symbol::<Plain>(module, "nvmlInit_v2")?() != 0 {
                    return None;
                }
                // Daqui em diante, sair de cena fecha a biblioteca.
                let mut library = Self { module, devices: Vec::new(), held: Default::default() };
                let mut count = 0;
                if symbol::<Count>(module, "nvmlDeviceGetCount_v2")?(&mut count) != 0 {
                    return None;
                }
                let by_index: ByIndex = symbol(module, "nvmlDeviceGetHandleByIndex_v2")?;
                let pci: Pci = symbol(module, "nvmlDeviceGetPciInfo_v3").or_else(|| symbol(module, "nvmlDeviceGetPciInfo_v2"))?;
                for index in 0..count.min(64) {
                    let mut device = std::ptr::null_mut();
                    let mut info = (zeroed::<PciInfo>(), [0u8; 256]);
                    if by_index(index, &mut device) == 0 && pci(device, &mut info.0) == 0 {
                        library.devices.push((info.0.bus, device as usize));
                    }
                }
                Some(library)
            }
        }

        pub fn device(&self, bus: u32) -> Option<usize> {
            self.devices.iter().find(|(known, _)| *known == bus).map(|(_, device)| *device)
        }

        /// Uma função que devolve um número só.
        pub fn number(&self, device: usize, name: &str) -> Option<u32> {
            let mut value = 0;
            let f: One = unsafe { symbol(self.module, name) }?;
            (unsafe { f(device as Device, &mut value) } == 0).then_some(value)
        }

        fn pair(&self, device: usize, name: &str) -> Option<(u32, u32)> {
            let (mut a, mut b) = (0, 0);
            let f: Two = unsafe { symbol(self.module, name) }?;
            (unsafe { f(device as Device, &mut a, &mut b) } == 0).then_some((a, b))
        }

        fn which(&self, device: usize, name: &str, kind: u32) -> Option<u32> {
            let mut value = 0;
            let f: Which = unsafe { symbol(self.module, name) }?;
            (unsafe { f(device as Device, kind, &mut value) } == 0).then_some(value)
        }

        fn long(&self, device: usize, name: &str) -> Option<u64> {
            let mut value = 0;
            let f: Long = unsafe { symbol(self.module, name) }?;
            (unsafe { f(device as Device, &mut value) } == 0).then_some(value)
        }

        fn text(&self, device: usize, name: &str) -> Option<String> {
            let mut buffer = [0u8; 128];
            let f: Text = unsafe { symbol(self.module, name) }?;
            (unsafe { f(device as Device, buffer.as_mut_ptr(), 96) } == 0).then(|| ctext(&buffer)).filter(|text| !text.is_empty())
        }

        /// Um dos campos numerados, se a placa o tem.
        fn field(&self, device: usize, number: u32) -> Option<u64> {
            let f: Fields = unsafe { symbol(self.module, "nvmlDeviceGetFieldValues") }?;
            let mut field = FieldValue { field: number, ..zeroed() };
            let known = unsafe { f(device as Device, 1, &mut field) } == 0 && field.status == 0;
            // 1 = de 32 bits; 2 e 3 = de 64 (no Windows, o "long" tem 32).
            match field.kind {
                1 | 2 if known => Some(field.value & 0xFFFF_FFFF),
                3 if known => Some(field.value),
                _ => None,
            }
        }

        /// O que muda e só interessa como linha: o tráfego, os erros da conexão, as capturas.
        fn notes(&self, device: usize) -> Vec<(&'static str, String)> {
            let mut out = Vec::new();
            let errors: Vec<String> = LINK_ERRORS.iter().filter_map(|(field, name)| Some(format!("{name}: {}", self.field(device, *field)?))).collect();
            if !errors.is_empty() {
                out.push(("Erros no PCI Express", errors.join(", ")));
            }
            let mut capture = [0u32; 3];
            if let Some(f) = unsafe { symbol::<One>(self.module, "nvmlDeviceGetFBCStats") }
                && unsafe { f(device as Device, capture.as_mut_ptr()) } == 0
            {
                out.push(("Capturas diretas da tela agora", if capture[0] == 0 { "0".to_string() } else { format!("{}, a {} quadros por segundo", capture[0], capture[1]) }));
            }
            out
        }

        /// A memória que falha: erros corrigidos ou não, e o que a placa já aposentou. Só as
        /// profissionais respondem.
        fn wear(&self, device: usize) -> Vec<(&'static str, String)> {
            let mut out = Vec::new();
            if let Some(f) = unsafe { symbol::<Ecc>(self.module, "nvmlDeviceGetTotalEccErrors") } {
                let count = |kind: u32| {
                    let mut value = 0;
                    // 1 = desde nova, e não só desta vez.
                    (unsafe { f(device as Device, kind, 1, &mut value) } == 0).then_some(value)
                };
                if let (Some(corrected), Some(lost)) = (count(0), count(1)) {
                    out.push(("Erros da memória de vídeo, desde nova", format!("corrigidos: {corrected}, não corrigidos: {lost}")));
                }
            }
            if let Some(f) = unsafe { symbol::<Pages>(self.module, "nvmlDeviceGetRetiredPages") } {
                // Sem lugar para os endereços, a resposta 7 (não coube) traz a contagem.
                let count = |cause: u32| {
                    let mut value = 0;
                    matches!(unsafe { f(device as Device, cause, &mut value, std::ptr::null_mut()) }, 0 | 7).then_some(value)
                };
                if let (Some(repeated), Some(double)) = (count(0), count(1)) {
                    out.push(("Páginas de memória aposentadas", format!("{}", repeated + double)));
                }
            }
            if let Some(f) = unsafe { symbol::<Rows>(self.module, "nvmlDeviceGetRemappedRows") } {
                let mut rows = [0u32; 4];
                let [corrected, lost, pending, failed] = &mut rows;
                if unsafe { f(device as Device, corrected, lost, pending, failed) } == 0 {
                    let note = if rows[3] != 0 { " (a troca falhou)" } else if rows[2] != 0 { " (falta reiniciar)" } else { "" };
                    out.push(("Linhas de memória trocadas pela reserva", format!("{}{note}", rows[0] + rows[1])));
                }
            }
            out
        }

        /// Uma estrutura de números com a versão na frente: vai com o que se pergunta e volta inteira.
        fn sheet_of<const N: usize>(&self, device: usize, name: &str, ask: [u32; N]) -> Option<[u32; N]> {
            let mut data = ask;
            data[0] = numbered(N);
            let f: One = unsafe { symbol(self.module, name) }?;
            // SAFETY: `N` é o número de campos da estrutura, e a biblioteca recusa outra versão ou tamanho.
            (unsafe { f(device as Device, data.as_mut_ptr()) } == 0).then_some(data)
        }

        /// Quanto a placa ficou contida, e por quê: a parte do tempo desde a leitura anterior e o total.
        fn held(&self, device: usize, s: &mut Sensors) {
            let Some(f) = (unsafe { symbol::<unsafe extern "C" fn(Device, u32, *mut Held) -> i32>(self.module, "nvmlDeviceGetViolationStatus") }) else { return };
            for (policy, now_name, total_name) in HELD {
                let mut now: Held = [0; 2];
                if unsafe { f(device as Device, policy, &mut now) } != 0 || now[0] == 0 {
                    continue;
                }
                let before = self.held.borrow_mut().insert((device, policy), now);
                // A outra placa só segura quem trabalha em par com ela.
                if policy == 2 && now[1] == 0 {
                    continue;
                }
                s.loads.extend(before.and_then(|before| held_share(now, before)).map(|share| (now_name, share)));
                s.words.push((total_name, span(now[1] / 1_000_000_000)));
            }
        }

        /// O clock máximo de um domínio (0 gráfico, 2 memória, 3 vídeo), em MHz.
        pub fn clock_limit(&self, device: usize, domain: u32) -> Option<u32> {
            self.which(device, "nvmlDeviceGetMaxClockInfo", domain).filter(|mhz| *mhz > 0)
        }

        /// O que muda, e a NVAPI não diz.
        pub fn read(&self, device: usize) -> Sensors {
            let mut s = Sensors::default();
            s.power = self.number(device, "nvmlDeviceGetPowerUsage").filter(|mw| *mw > 0).map(|mw| mw as f32 / 1000.0);
            s.video_clock = self.which(device, "nvmlDeviceGetClockInfo", 3).map(|mhz| mhz as f32);
            for (function, name) in [
                ("nvmlDeviceGetEncoderUtilization", "Codificador de vídeo"),
                ("nvmlDeviceGetDecoderUtilization", "Decodificador de vídeo"),
                ("nvmlDeviceGetJpgUtilization", "Decodificador de JPEG"),
                ("nvmlDeviceGetOfaUtilization", "Fluxo óptico"),
            ] {
                if let Some((percent, _)) = self.pair(device, function) {
                    s.loads.push((name, percent.min(100) as f32));
                }
            }
            if let Some(f) = unsafe { symbol::<Fields>(self.module, "nvmlDeviceGetFieldValues") } {
                let mut field = FieldValue { field: MEMORY_TEMPERATURE, ..zeroed() };
                // O tipo 1 é um inteiro de 32 bits.
                if unsafe { f(device as Device, 1, &mut field) } == 0 && field.status == 0 && field.kind == 1 && (1..150).contains(&(field.value as u32)) {
                    s.temperatures.push(("Memória", field.value as u32 as f32));
                }
            }
            let plausible = |raw: u32| Some(raw as i32 as f32).filter(|celsius| (1.0..150.0).contains(celsius));
            // O sensor 1 é o ponto mais quente do chip; só os drivers novos o contam.
            s.temperatures.extend(self.sheet_of(device, "nvmlDeviceGetTemperatureV", [0, 1, 0]).and_then(|[.., celsius]| plausible(celsius)).map(|celsius| (HOTTEST, celsius)));
            if let Some([_, margin]) = self.sheet_of(device, "nvmlDeviceGetMarginTemperature", [0; 2]).filter(|[_, margin]| (-50..150).contains(&(*margin as i32))) {
                s.more.push((Unit::Celsius, "Folga até conter o clock".to_string(), margin as i32 as f32));
            }
            if let Some(source) = self.number(device, "nvmlDeviceGetPowerSource") {
                s.words.push(("Alimentação da placa", match source { 0 => "Tomada", 1 => "Bateria", 2 => "Fonte fraca para ela", _ => "Desconhecida" }.to_string()));
            }
            // O que a pessoa (ou um programa) somou ao clock de fábrica, no estado mais rápido.
            for (domain, name) in [(0, "Ajuste do clock do núcleo"), (2, "Ajuste do clock da memória")] {
                if let Some([_, _, _, offset, least, most]) = self.sheet_of(device, "nvmlDeviceGetClockOffsets", [0, domain, 0, 0, 0, 0]) {
                    s.words.push((name, format!("{:+} MHz ({:+} a {:+} MHz)", offset as i32, least as i32, most as i32)));
                }
            }
            self.held(device, &mut s);
            for (field, name) in POWERS {
                if let Some(milliwatts) = self.field(device, field).filter(|mw| (1..5_000_000).contains(mw)) {
                    s.more.push((Unit::Watt, name.to_string(), milliwatts as f32 / 1000.0));
                }
            }
            let fans = self.number(device, "nvmlDeviceGetNumFans").unwrap_or(0).min(8);
            for fan in 0..fans {
                if let Some(target) = self.which(device, "nvmlDeviceGetTargetFanSpeed", fan) {
                    s.more.push((Unit::Percent, if fan == 0 { "Ventoinha (força pedida)".to_string() } else { format!("Ventoinha {} (força pedida)", fan + 1) }, target as f32));
                }
                if let Some([.., rpm]) = self.sheet_of(device, "nvmlDeviceGetFanSpeedRPM", [0, fan, 0]).filter(|[.., rpm]| *rpm < 20_000) {
                    if fan == 0 {
                        s.fan_rpm = Some(rpm as f32);
                    } else {
                        s.more.push((Unit::Rpm, format!("Ventoinha {}", fan + 1), rpm as f32));
                    }
                }
                let Some(percent) = self.which(device, "nvmlDeviceGetFanSpeed_v2", fan) else { continue };
                if fan == 0 {
                    s.fan_percent = Some(percent as f32);
                } else {
                    s.more.push((Unit::Percent, format!("Ventoinha {} (força)", fan + 1), percent as f32));
                }
            }
            let held = self.long(device, "nvmlDeviceGetCurrentClocksEventReasons").or_else(|| self.long(device, "nvmlDeviceGetCurrentClocksThrottleReasons"));
            s.limits = reasons(held.unwrap_or(0));
            let now = self.number(device, "nvmlDeviceGetCurrPcieLinkGeneration").zip(self.number(device, "nvmlDeviceGetCurrPcieLinkWidth"));
            if let Some(text) = now.and_then(|(generation, width)| link(generation, width)) {
                s.words.push((LINK_NOW, text));
            }
            let mut stats = [0u32; 3];
            let [sessions, fps, latency] = &mut stats;
            if let Some(f) = unsafe { symbol::<Three>(self.module, "nvmlDeviceGetEncoderStats") }
                && unsafe { f(device as Device, sessions, fps, latency) } == 0
            {
                s.words.push(("Gravações e transmissões agora", if stats[0] == 0 { "0".to_string() } else { format!("{}, a {} quadros por segundo", stats[0], stats[1]) }));
            }
            if let Some(millijoules) = self.long(device, "nvmlDeviceGetTotalEnergyConsumption").filter(|mj| *mj > 0) {
                s.more.push((Unit::WattHour, "Energia gasta desde que o driver carregou".to_string(), (millijoules as f64 / 3.6e6) as f32));
            }
            if let Some(replays) = self.number(device, "nvmlDeviceGetPcieReplayCounter") {
                s.more.push((Unit::Total, "Repetições no PCI Express".to_string(), replays as f32));
            }
            for (way, name) in [(0, "PCI Express: enviando"), (1, "PCI Express: recebendo")] {
                if let Some(kilobytes) = self.which(device, "nvmlDeviceGetPcieThroughput", way) {
                    s.more.push((Unit::Bytes, name.to_string(), kilobytes as f32 * 1024.0));
                }
            }
            s.words.extend(self.notes(device));
            s.words.extend(self.wear(device));
            s
        }

        /// O que não muda.
        pub fn sheet(&self, device: usize) -> Vec<Fact> {
            let mut out = Vec::new();
            let watts = |mw: u32| format!("{:.0} W", mw as f32 / 1000.0);
            if let Some(limit) = self.number(device, "nvmlDeviceGetEnforcedPowerLimit").filter(|mw| *mw > 0) {
                let mut notes = Vec::new();
                notes.extend(self.number(device, "nvmlDeviceGetPowerManagementDefaultLimit").map(|mw| format!("padrão {}", watts(mw))));
                notes.extend(self.pair(device, "nvmlDeviceGetPowerManagementLimitConstraints").map(|(min, max)| format!("{} – {}", watts(min), watts(max))));
                out.push(fact(false, POWER_LIMIT, watts(limit), notes.join(", ")));
            }
            if let Some(name) = self.number(device, "nvmlDeviceGetArchitecture").map(architecture).filter(|name| !name.is_empty()) {
                out.push(fact(true, "Arquitetura, pelo driver", name, ""));
            }
            if let Some((now, next)) = self.pair(device, "nvmlDeviceGetDriverModel_v2").or_else(|| self.pair(device, "nvmlDeviceGetDriverModel")) {
                let name = |model: u32| ["WDDM", "TCC", "MCDM"].get(model as usize).copied().unwrap_or("");
                if !name(now).is_empty() {
                    out.push(fact(false, "Modo do driver", name(now), if now != next && !name(next).is_empty() { format!("na próxima partida, {}", name(next)) } else if now == 0 { "o das placas que ligam uma tela".to_string() } else { "só cálculo, sem tela".to_string() }));
                }
            }
            if let Some((on, _)) = self.pair(device, "nvmlDeviceGetGspFirmwareMode") {
                let mut version = [0u8; 128];
                let known = unsafe { symbol::<Firmware>(self.module, "nvmlDeviceGetGspFirmwareVersion").is_some_and(|f| f(device as Device, version.as_mut_ptr()) == 0) };
                out.push(fact(false, "Processador auxiliar da placa (GSP)", if on != 0 { "Ligado" } else { "Desligado" }, if on != 0 && known { format!("firmware {}", ctext(&version)) } else { "cuida de tarefas que eram do driver, no processador".to_string() }));
            }
            for (kind, item, detail) in [
                (3, "Temperatura em que segura o clock", "o alvo do controle da placa"),
                (1, "Temperatura de redução forçada", "o clock cai de uma vez"),
                (0, "Temperatura de desligamento", "a placa se desliga para não queimar"),
                (2, "Temperatura máxima da memória", ""),
            ] {
                if let Some(celsius) = self.which(device, "nvmlDeviceGetTemperatureThreshold", kind).filter(|celsius| (30..=150).contains(celsius)) {
                    out.push(fact(false, item, format!("{celsius} °C"), detail));
                }
            }
            for (domain, item) in [(0, "Clock máximo do núcleo"), (2, "Clock máximo da memória"), (3, "Clock máximo do vídeo")] {
                if let Some(mhz) = self.clock_limit(device, domain) {
                    out.push(fact(true, item, format!("{mhz} MHz"), ""));
                }
            }
            let mut memory = [0u64; 3];
            if let Some(f) = unsafe { symbol::<Long>(self.module, "nvmlDeviceGetBAR1MemoryInfo") }
                && unsafe { f(device as Device, memory.as_mut_ptr()) } == 0
                && memory[0] > 0
            {
                out.push(fact(false, "Janela da memória de vídeo (BAR1)", megabytes(memory[0]), "o quanto da VRAM o processador enxerga de uma vez"));
            }
            let mut system = [0u8; 128];
            if let Some(f) = unsafe { symbol::<SystemText>(self.module, "nvmlSystemGetDriverVersion") }
                && unsafe { f(system.as_mut_ptr(), 96) } == 0
            {
                out.push(fact(false, "Versão do driver, pelo fabricante", ctext(&system), "a do site da NVIDIA"));
            }
            for (function, item) in [("nvmlDeviceGetVbiosVersion", VIDEO_BIOS), ("nvmlDeviceGetBoardPartNumber", "Código da placa"), ("nvmlDeviceGetSerial", "Número de série"), ("nvmlDeviceGetUUID", "Identificador único (UUID)")] {
                if let Some(text) = self.text(device, function) {
                    out.push(fact(false, item, text, ""));
                }
            }
            let mut version = 0;
            if let Some(f) = unsafe { symbol::<Count>(self.module, "nvmlSystemGetCudaDriverVersion_v2") }
                && unsafe { f(&mut version) } == 0
            {
                let level = self.pair(device, "nvmlDeviceGetCudaComputeCapability").map_or(String::new(), |(major, minor)| format!("capacidade de computação {major}.{minor}"));
                out.push(fact(false, "CUDA", format!("{}.{}", version / 1000, version % 1000 / 10), level));
            }
            if let Some((now, _)) = self.pair(device, "nvmlDeviceGetEccMode") {
                out.push(fact(false, "Correção de erros da memória (ECC)", if now != 0 { "Ligada" } else { "Desligada" }, ""));
            }
            out
        }
    }

    impl Drop for Nvml {
        fn drop(&mut self) {
            unsafe {
                if let Some(f) = symbol::<Plain>(self.module, "nvmlShutdown") {
                    f();
                }
            }
        }
    }

    /// Os motivos de o clock estar contido, dos bits da NVML. Ociosa ou com o
    /// clock escolhido por um programa não é contenção.
    pub(super) fn reasons(bits: u64) -> Vec<&'static str> {
        let mut out = Vec::new();
        for (bit, reason) in [(0x4 | 0x80, "limite de energia"), (0x20 | 0x40, "temperatura"), (0x8, "proteção da placa"), (0x200, "limite da placa"), (0x400, "limite de tensão")] {
            if bits & bit != 0 {
                out.push(reason);
            }
        }
        out
    }

    pub(super) fn architecture(number: u32) -> &'static str {
        match number {
            2 => "Kepler",
            3 => "Maxwell",
            4 => "Pascal",
            5 => "Volta",
            6 => "Turing",
            7 => "Ampere",
            8 => "Ada Lovelace",
            9 => "Hopper",
            10 => "Blackwell",
            _ => "",
        }
    }

    /// Junta ao que a NVAPI disse o que só a NVML diz.
    pub(super) fn merge(s: &mut Sensors, extra: &Sensors) {
        s.power = s.power.or(extra.power);
        s.video_clock = s.video_clock.or(extra.video_clock);
        s.fan_percent = s.fan_percent.or(extra.fan_percent);
        s.fan_rpm = s.fan_rpm.or(extra.fan_rpm);
        for temperature in &extra.temperatures {
            if !s.temperatures.iter().any(|(name, _)| *name == temperature.0) {
                s.temperatures.push(*temperature);
            }
        }
        for reason in &extra.limits {
            if !s.limits.contains(reason) {
                s.limits.push(reason);
            }
        }
        s.loads.extend(&extra.loads);
        s.more.extend(extra.more.iter().cloned());
        s.words.extend(extra.words.iter().cloned());
    }
}

// --- AMD: ADL -----------------------------------------------------------------------

mod adl {
    use std::ffi::c_void;

    use std::sync::Arc;

    use windows::Win32::Foundation::HMODULE;

    use super::{BANDWIDTH, BUS_WIDTH, Fact, LINK_NOW, RASTER, Reading, Sensors, TEXTURES, Unit, VIDEO_BIOS, ctext, decimal, fact, link, load, megabytes, symbol, zeroed};

    /// `AdapterInfo` do ADL (Windows).
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct AdapterInfo {
        size: i32,
        adapter_index: i32,
        udid: [u8; 256],
        bus_number: i32,
        device_number: i32,
        function_number: i32,
        vendor_id: i32,
        adapter_name: [u8; 256],
        display_name: [u8; 256],
        present: i32,
        exist: i32,
        driver_path: [u8; 256],
        driver_path_ext: [u8; 256],
        pnp_string: [u8; 256],
        os_display_index: i32,
    }

    /// `ADLPMLogDataOutput`: um valor por sensor (`ADLSensorType`).
    #[repr(C)]
    pub(super) struct PmLog {
        size: i32,
        sensors: [[i32; 2]; 256],
    }

    /// `ADLODNPerformanceStatus` (Overdrive N), com folga no fim.
    #[repr(C)]
    struct OdnPerformance {
        core_clock: i32,
        memory_clock: i32,
        dcef_clock: i32,
        gfx_clock: i32,
        uvd_clock: i32,
        vce_clock: i32,
        activity: i32,
        levels: [i32; 6],
        bus_speed: i32,
        lanes: i32,
        lanes_most: i32,
        /// Em milivolts.
        voltage: i32,
        rest: [i32; 15],
    }

    /// `ADLMemoryInfo2`; a X4 é ela com três números a mais.
    #[repr(C)]
    pub(super) struct MemoryInfo {
        size: i64,
        kind: [u8; 256],
        /// Em MB por segundo.
        bandwidth: i64,
        hyper: i64,
        invisible: i64,
        visible: i64,
        vendor: i64,
        bandwidth_x2: i64,
        bit_rate_x2: i64,
    }

    /// `ADLBiosInfo`.
    #[repr(C)]
    pub(super) struct BiosInfo {
        part: [u8; 256],
        version: [u8; 256],
        date: [u8; 256],
    }

    /// `ADLVersionsInfoX2`.
    #[repr(C)]
    pub(super) struct Versions {
        driver: [u8; 256],
        catalyst: [u8; 256],
        crimson: [u8; 256],
        site: [u8; 256],
    }

    /// `ADLGcnInfo`, com folga no fim.
    #[repr(C)]
    struct GcnInfo {
        compute_units: i32,
        textures: i32,
        rasters: i32,
        family: i32,
        revision: i32,
        rest: [i32; 27],
    }

    // Os sensores do PMLog (`ADLSensorType`, em adl_defines.h).
    const GFX_CLOCK: usize = 1;
    const MEMORY_CLOCK: usize = 2;
    const VCN_CLOCK: usize = 7;
    const TEMPERATURES: [(usize, &str); 18] = [
        (8, "Núcleo (borda)"),
        (27, super::HOTTEST),
        (9, "Memória"),
        (10, "Regulador do núcleo"),
        (11, "Regulador da memória"),
        (12, "Líquido"),
        (24, "Regulador do SoC"),
        (25, "Regulador da memória 1"),
        (26, "Regulador da memória 2"),
        (28, "Parte gráfica"),
        (29, "SoC"),
        (42, "Líquido 1"),
        (43, "Líquido 2"),
        (50, "Ponto mais quente do chip principal"),
        (51, "Ponto mais quente dos chips de memória"),
        (74, "Entrada de ar"),
        (13, "Ponte PCI Express"),
        (32, "Processador"),
    ];
    /// O resto: o sensor, a medida, o divisor e o nome.
    const MORE: [(usize, Unit, f32, &str); 15] = [
        (33, Unit::Watt, 1.0, "Consumo do processador"),
        (47, Unit::Watt, 1.0, "Limite de consumo do conjunto"),
        (48, Unit::Watt, 1.0, "Limite de consumo do processador"),
        (49, Unit::Watt, 1.0, "Limite de consumo da placa"),
        (3, Unit::Mhz, 1.0, "Clock do SoC"),
        (6, Unit::Mhz, 1.0, "Clock do codificador de vídeo"),
        (44, Unit::Mhz, 1.0, "Clock da Infinity Fabric"),
        (34, Unit::Mhz, 1.0, "Clock do processador"),
        (73, Unit::Watt, 1.0, "Consumo da placa inteira"),
        (30, Unit::Watt, 1.0, "Consumo da parte gráfica"),
        (17, Unit::Watt, 1.0, "Consumo do SoC"),
        (22, Unit::Volt, 1000.0, "Tensão da memória"),
        (16, Unit::Volt, 1000.0, "Tensão do SoC"),
        (31, Unit::Ampere, 1.0, "Corrente da parte gráfica"),
        (18, Unit::Ampere, 1.0, "Corrente do SoC"),
    ];
    const THROTTLER: usize = 35;
    const BUS_SPEED: usize = 40;
    const BUS_LANES: usize = 41;
    const FAN_RPM: usize = 14;
    const FAN_PERCENT: usize = 15;
    const ACTIVITY_GFX: usize = 19;
    const ACTIVITY_MEMORY: usize = 20;
    const GFX_VOLTAGE: usize = 21;
    const ASIC_POWER: usize = 23;

    type Alloc = unsafe extern "system" fn(i32) -> *mut c_void;
    type Create = unsafe extern "C" fn(Alloc, i32, *mut *mut c_void) -> i32;
    type Count = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
    type Info = unsafe extern "C" fn(*mut c_void, *mut AdapterInfo, i32) -> i32;
    type QueryPmLog = unsafe extern "C" fn(*mut c_void, i32, *mut PmLog) -> i32;
    /// `ADLPMActivity` (Overdrive 5) e `ADLOD6CurrentStatus` (Overdrive 6), que só diferem no
    /// tamanho na frente e na tensão.
    #[repr(C)]
    pub(super) struct Activity5 {
        size: i32,
        /// Em dezenas de kHz.
        core_clock: i32,
        memory_clock: i32,
        /// Em milivolts.
        voltage: i32,
        activity: i32,
        level: i32,
        bus_speed: i32,
        lanes: i32,
        lanes_most: i32,
        reserved: i32,
    }

    #[repr(C)]
    pub(super) struct Activity6 {
        core_clock: i32,
        memory_clock: i32,
        activity: i32,
        level: i32,
        bus_speed: i32,
        lanes: i32,
        lanes_most: i32,
        extension: [i32; 2],
    }

    type Temperature5 = unsafe extern "C" fn(*mut c_void, i32, i32, *mut [i32; 2]) -> i32;
    type Fan5 = unsafe extern "C" fn(*mut c_void, i32, i32, *mut [i32; 4]) -> i32;
    type Power6 = unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32;

    /// Os sensores do Overdrive N, pelo número de cada um.
    const ODN_TEMPERATURES: [(i32, &str); 7] = [(1, "Núcleo"), (7, "Ponto mais quente"), (2, "Memória"), (3, "Regulador do núcleo"), (4, "Regulador da memória"), (5, "Líquido"), (6, "Ponte PCI Express")];

    /// Uns vêm em graus e outros em milésimos; nenhum chip trabalha acima de 150 °C.
    pub(super) fn degrees(raw: i32) -> Option<f32> {
        let celsius = if raw >= 1000 { raw as f32 / 1000.0 } else { raw as f32 };
        (1.0..=150.0).contains(&celsius).then_some(celsius)
    }

    /// A geração do PCI Express pela velocidade, que cada geração do driver conta numa
    /// unidade; outra coisa não é uma velocidade.
    pub(super) fn generation(speed: i32) -> Option<u32> {
        [(1, [25, 250, 2500]), (2, [50, 500, 5000]), (3, [80, 800, 8000]), (4, [160, 1600, 16000]), (5, [320, 3200, 32000])].into_iter().find(|(_, speeds)| speeds.contains(&speed)).map(|(generation, _)| generation)
    }

    fn bus(speed: i32, lanes: i32) -> Option<(&'static str, String)> {
        let lanes = u32::try_from(lanes).ok().filter(|lanes| matches!(lanes, 1 | 2 | 4 | 8 | 12 | 16 | 32))?;
        Some((LINK_NOW, link(generation(speed)?, lanes)?))
    }

    type OdnTemperature = unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32;
    type OdnStatus = unsafe extern "C" fn(*mut c_void, i32, *mut OdnPerformance) -> i32;

    /// A memória que o ADL pede para si: fica com ele até o fim do programa.
    unsafe extern "system" fn alloc(size: i32) -> *mut c_void {
        let Ok(layout) = std::alloc::Layout::from_size_align(size.max(1) as usize, 16) else { return std::ptr::null_mut() };
        unsafe { std::alloc::alloc_zeroed(layout) as *mut c_void }
    }

    type GetInfo<T> = unsafe extern "C" fn(*mut c_void, i32, *mut T) -> i32;
    type GetVersions = unsafe extern "C" fn(*mut c_void, *mut Versions) -> i32;

    struct Gpu {
        index: i32,
        name: String,
        bus: u32,
        sheet: Arc<Vec<Fact>>,
    }

    /// A ficha de uma placa: chip, memória, BIOS e versões.
    unsafe fn sheet(module: HMODULE, context: *mut c_void, index: i32) -> Vec<Fact> {
        let mut out = Vec::new();
        unsafe {
            if let Some(f) = symbol::<GetInfo<GcnInfo>>(module, "ADL2_GcnAsicInfo_Get") {
                let mut info: GcnInfo = zeroed();
                if f(context, index, &mut info) == 0 && info.compute_units > 0 {
                    out.push(fact(true, "Processadores de fluxo", info.compute_units * 64, "os que calculam os efeitos e a geometria"));
                    out.push(fact(true, "Unidades de computação (CU)", info.compute_units, ""));
                    if info.textures > 0 {
                        out.push(fact(true, TEXTURES, info.textures, ""));
                    }
                    if info.rasters > 0 {
                        out.push(fact(true, RASTER, info.rasters, "as que escrevem os pixels prontos"));
                    }
                }
            }
            for name in ["ADL2_Adapter_MemoryInfoX4_Get", "ADL2_Adapter_MemoryInfo2_Get"] {
                let Some(f) = symbol::<GetInfo<(MemoryInfo, [u8; 512])>>(module, name) else { continue };
                let mut memory: Box<(MemoryInfo, [u8; 512])> = Box::new(zeroed());
                if f(context, index, memory.as_mut()) != 0 {
                    continue;
                }
                let memory = &memory.0;
                let kind = ctext(&memory.kind);
                if !kind.is_empty() {
                    out.push(fact(true, "Tipo de memória", kind, ""));
                }
                if memory.bandwidth > 0 {
                    out.push(fact(true, BANDWIDTH, format!("{} GB/s", decimal(memory.bandwidth as f64 / 1000.0)), ""));
                }
                // As duas em dobro: a divisão dá os bits.
                if memory.bit_rate_x2 > 0 && memory.bandwidth_x2 > 0 {
                    let bits = (memory.bandwidth_x2 as f64 * 8.0 / memory.bit_rate_x2 as f64).round() as u32;
                    if bits.is_multiple_of(32) && (32..=8192).contains(&bits) {
                        out.push(fact(true, BUS_WIDTH, format!("{bits} bits"), ""));
                    }
                }
                if memory.visible > 0 && memory.size > memory.visible {
                    out.push(fact(false, "Memória de vídeo ao alcance do processador", megabytes(memory.visible as u64), "o resto só a placa acessa direto"));
                }
                break;
            }
            if let Some(f) = symbol::<GetInfo<BiosInfo>>(module, "ADL2_Adapter_VideoBiosInfo_Get") {
                let mut bios: Box<BiosInfo> = Box::new(zeroed());
                if f(context, index, bios.as_mut()) == 0 {
                    for (item, text) in [(VIDEO_BIOS, &bios.version), ("Código do BIOS de vídeo", &bios.part), ("Data do BIOS de vídeo", &bios.date)] {
                        let text = ctext(text);
                        if !text.is_empty() {
                            out.push(fact(false, item, text, ""));
                        }
                    }
                }
            }
            if let Some(f) = symbol::<GetVersions>(module, "ADL2_Graphics_VersionsX2_Get") {
                let mut versions: Box<Versions> = Box::new(zeroed());
                // Um resultado positivo é aviso, não erro.
                if f(context, versions.as_mut()) >= 0 {
                    let edition = [ctext(&versions.crimson), ctext(&versions.catalyst)].into_iter().find(|text| !text.is_empty());
                    if let Some(edition) = edition {
                        out.push(fact(false, "Versão do driver, pelo fabricante", edition, ctext(&versions.driver)));
                    }
                }
            }
        }
        out
    }

    /// As funções das placas de antes das RX 5000.
    struct Older {
        power: Option<Power6>,
        temperature6: Option<GetInfo<i32>>,
        fan6: Option<GetInfo<[i32; 5]>>,
        status6: Option<GetInfo<Activity6>>,
        temperature5: Option<Temperature5>,
        fan5: Option<Fan5>,
        status5: Option<GetInfo<Activity5>>,
    }

    pub struct Adl {
        old: Older,
        context: usize,
        gpus: Vec<Gpu>,
        pmlog: Option<QueryPmLog>,
        odn_temperature: Option<OdnTemperature>,
        odn_status: Option<OdnStatus>,
    }

    impl Adl {
        pub fn open() -> Option<Self> {
            let module = load("atiadlxx.dll").or_else(|| load("atiadlxy.dll"))?;
            unsafe {
                let create: Create = symbol(module, "ADL2_Main_Control_Create")?;
                let count: Count = symbol(module, "ADL2_Adapter_NumberOfAdapters_Get")?;
                let info: Info = symbol(module, "ADL2_Adapter_AdapterInfo_Get")?;
                let mut context = std::ptr::null_mut();
                if create(alloc, 1, &mut context) != 0 || context.is_null() {
                    return None;
                }
                let mut total = 0;
                if count(context, &mut total) != 0 || total <= 0 {
                    return None;
                }
                let mut list = vec![zeroed::<AdapterInfo>(); total.min(256) as usize];
                if info(context, list.as_mut_ptr(), (list.len() * size_of::<AdapterInfo>()) as i32) != 0 {
                    return None;
                }
                // Uma placa aparece uma vez por saída de vídeo: fica a primeira de cada barramento.
                let mut gpus: Vec<Gpu> = Vec::new();
                for a in &list {
                    let amd = a.vendor_id == super::AMD as i32 || a.vendor_id == 1002;
                    if amd && a.bus_number >= 0 && !gpus.iter().any(|g| g.bus == a.bus_number as u32) {
                        gpus.push(Gpu { index: a.adapter_index, name: ctext(&a.adapter_name), bus: a.bus_number as u32, sheet: Arc::new(sheet(module, context, a.adapter_index)) });
                    }
                }
                if gpus.is_empty() {
                    return None;
                }
                Some(Self {
                    old: Older {
                        power: symbol(module, "ADL2_Overdrive6_CurrentPower_Get"),
                        temperature6: symbol(module, "ADL2_Overdrive6_Temperature_Get"),
                        fan6: symbol(module, "ADL2_Overdrive6_FanSpeed_Get"),
                        status6: symbol(module, "ADL2_Overdrive6_CurrentStatus_Get"),
                        temperature5: symbol(module, "ADL2_Overdrive5_Temperature_Get"),
                        fan5: symbol(module, "ADL2_Overdrive5_FanSpeed_Get"),
                        status5: symbol(module, "ADL2_Overdrive5_CurrentActivity_Get"),
                    },
                    context: context as usize,
                    gpus,
                    pmlog: symbol(module, "ADL2_New_QueryPMLogData_Get"),
                    odn_temperature: symbol(module, "ADL2_OverdriveN_Temperature_Get"),
                    odn_status: symbol(module, "ADL2_OverdriveN_PerformanceStatus_Get"),
                })
            }
        }

        pub fn read(&self) -> Vec<Reading> {
            self.gpus.iter().map(|gpu| Reading { vendor: super::AMD, bus: Some(gpu.bus), luid: None, sensors: self.sensors(gpu) }).collect()
        }

        fn sensors(&self, gpu: &Gpu) -> Sensors {
            let context = self.context as *mut c_void;
            let mut s = Sensors { source: "AMD ADL", name: gpu.name.clone(), sheet: gpu.sheet.clone(), ..Default::default() };
            unsafe {
                // Overdrive 8 (RX 5000 em diante, Vega 20): tudo numa consulta.
                if let Some(f) = self.pmlog {
                    let mut log: Box<PmLog> = Box::new(zeroed());
                    if f(context, gpu.index, log.as_mut()) == 0 {
                        let value = |sensor: usize| {
                            let [supported, value] = log.sensors[sensor];
                            (supported != 0).then_some(value as f32)
                        };
                        (s.core_clock, s.memory_clock, s.video_clock) = (value(GFX_CLOCK), value(MEMORY_CLOCK), value(VCN_CLOCK));
                        for (sensor, name) in TEMPERATURES {
                            if let Some(temperature) = value(sensor).filter(|t| *t > 0.0) {
                                s.temperatures.push((name, temperature));
                            }
                        }
                        s.fan_rpm = value(FAN_RPM);
                        s.fan_percent = value(FAN_PERCENT);
                        s.power = value(ASIC_POWER).filter(|w| *w > 0.0);
                        s.voltage = value(GFX_VOLTAGE).filter(|mv| *mv > 0.0).map(|mv| mv / 1000.0);
                        if let Some(activity) = value(ACTIVITY_GFX) {
                            s.loads.push(("Núcleo gráfico", activity.clamp(0.0, 100.0)));
                        }
                        if let Some(activity) = value(ACTIVITY_MEMORY) {
                            s.loads.push(("Controlador de memória", activity.clamp(0.0, 100.0)));
                        }
                        for (sensor, unit, divisor, name) in MORE {
                            if let Some(value) = value(sensor).filter(|value| *value > 0.0) {
                                s.more.push((unit, name.to_string(), value / divisor));
                            }
                        }
                        s.words.extend(value(BUS_SPEED).zip(value(BUS_LANES)).and_then(|(speed, lanes)| bus(speed as i32, lanes as i32)));
                        let held = value(THROTTLER).unwrap_or(0.0) as u32;
                        for (bit, reason) in [(1, "limite de energia"), (2, "temperatura"), (4, "limite de corrente")] {
                            if held & bit != 0 {
                                s.limits.push(reason);
                            }
                        }
                        return s;
                    }
                }
                // Overdrive N (as placas um pouco mais antigas).
                if let Some(f) = self.odn_temperature {
                    for (sensor, name) in ODN_TEMPERATURES {
                        let mut raw = 0;
                        if f(context, gpu.index, sensor, &mut raw) == 0 {
                            s.temperatures.extend(degrees(raw).map(|celsius| (name, celsius)));
                        }
                    }
                }
                if let Some(f) = self.odn_status {
                    let mut status: Box<OdnPerformance> = Box::new(zeroed());
                    if f(context, gpu.index, status.as_mut()) == 0 {
                        // Em dezenas de kHz.
                        let clock = |value: i32| (value > 0).then_some(value as f32 / 100.0);
                        (s.core_clock, s.memory_clock) = (clock(status.gfx_clock).or(clock(status.core_clock)), clock(status.memory_clock));
                        s.loads.push(("Núcleo gráfico", status.activity.clamp(0, 100) as f32));
                        s.voltage = Some(status.voltage).filter(|mv| (300..=2000).contains(mv)).map(|mv| mv as f32 / 1000.0);
                        s.words.extend(bus(status.bus_speed, status.lanes));
                    }
                }
                self.older(gpu, &mut s);
            }
            s
        }

        /// Os drivers e as placas de antes: o que ainda falta, pelas funções do Overdrive 6 e,
        /// por último, do 5. As que a placa não tem respondem com erro.
        unsafe fn older(&self, gpu: &Gpu, s: &mut Sensors) {
            let context = self.context as *mut c_void;
            let clock = |value: i32| (value > 0).then_some(value as f32 / 100.0);
            unsafe {
                let old = &self.old;
                // O tipo 0 é o consumo do chip, com oito bits de fração.
                let mut raw = 0;
                if old.power.is_some_and(|f| f(context, gpu.index, 0, &mut raw) == 0) {
                    s.power = Some(raw as f32 / 256.0).filter(|watts| (0.5..1000.0).contains(watts));
                }
                if s.temperatures.is_empty() && old.temperature6.is_some_and(|f| f(context, gpu.index, &mut raw) == 0) {
                    s.temperatures.extend(degrees(raw).map(|celsius| ("Núcleo", celsius)));
                }
                // O que vale (1 = força, 2 = rotação), a força e a rotação.
                let mut fan = [0i32; 5];
                if old.fan6.is_some_and(|f| f(context, gpu.index, &mut fan) == 0) {
                    s.fan_percent = Some(fan[1] as f32).filter(|percent| fan[0] & 1 != 0 && (0.0..=100.0).contains(percent));
                    s.fan_rpm = Some(fan[2] as f32).filter(|rpm| fan[0] & 2 != 0 && (0.0..20_000.0).contains(rpm));
                }
                let mut now: Activity6 = zeroed();
                if s.core_clock.is_none() && old.status6.is_some_and(|f| f(context, gpu.index, &mut now) == 0) {
                    (s.core_clock, s.memory_clock) = (clock(now.core_clock), clock(now.memory_clock));
                    s.loads.push(("Núcleo gráfico", now.activity.clamp(0, 100) as f32));
                    s.words.extend(bus(now.bus_speed, now.lanes));
                }
                // O tamanho na frente; o controlador 0 é o do chip.
                let mut heat = [size_of::<[i32; 2]>() as i32, 0];
                if s.temperatures.is_empty() && old.temperature5.is_some_and(|f| f(context, gpu.index, 0, &mut heat) == 0) {
                    s.temperatures.extend(degrees(heat[1]).map(|celsius| ("Núcleo", celsius)));
                }
                for (kind, slot, most) in [(1, &mut s.fan_percent, 100), (2, &mut s.fan_rpm, 20_000)] {
                    let mut speed = [size_of::<[i32; 4]>() as i32, kind, 0, 0];
                    if slot.is_none() && old.fan5.is_some_and(|f| f(context, gpu.index, 0, &mut speed) == 0) {
                        *slot = Some(speed[2]).filter(|value| speed[1] == kind && (0..=most).contains(value)).map(|value| value as f32);
                    }
                }
                let mut now = Activity5 { size: size_of::<Activity5>() as i32, ..zeroed() };
                if s.core_clock.is_none() && old.status5.is_some_and(|f| f(context, gpu.index, &mut now) == 0) {
                    (s.core_clock, s.memory_clock) = (clock(now.core_clock), clock(now.memory_clock));
                    s.voltage = s.voltage.or(Some(now.voltage).filter(|mv| (300..=2000).contains(mv)).map(|mv| mv as f32 / 1000.0));
                    s.loads.push(("Núcleo gráfico", now.activity.clamp(0, 100) as f32));
                    s.words.extend(bus(now.bus_speed, now.lanes));
                }
            }
        }
    }
}

// --- Intel: IGCL --------------------------------------------------------------------

mod igcl {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::time::Instant;

    use windows::Win32::Foundation::HMODULE;

    use super::{BANDWIDTH, BUS_WIDTH, Fact, POWER_LIMIT, Reading, Sensors, Unit, ctext, decimal, fact, link, load, megabytes, symbol, zeroed};

    /// `ctl_init_args_t`.
    #[repr(C)]
    pub(super) struct InitArgs {
        size: u32,
        version: u8,
        app_version: u32,
        flags: u32,
        supported_version: u32,
        application_uid: [u8; 16],
    }

    /// `ctl_device_adapter_properties_t` (versão 3; as mais velhas são o começo dela).
    #[repr(C)]
    pub(super) struct DeviceProperties {
        size: u32,
        version: u8,
        device_id: *mut c_void,
        device_id_size: u32,
        device_type: u32,
        supported_subfunctions: u32,
        driver_version: u64,
        firmware_version: [u64; 3],
        pci_vendor_id: u32,
        pci_device_id: u32,
        rev_id: u32,
        eus_per_sub_slice: u32,
        sub_slices_per_slice: u32,
        slices: u32,
        name: [u8; 100],
        adapter_properties: u32,
        frequency: u32,
        pci_subsys_id: u16,
        pci_subsys_vendor_id: u16,
        bus: u8,
        device: u8,
        function: u8,
        xe_cores: u32,
        reserved: [u8; 108],
    }

    /// `ctl_pci_speed_t`.
    #[repr(C)]
    pub(super) struct PciSpeed {
        size: u32,
        version: u8,
        generation: i32,
        width: i32,
        bandwidth: i64,
    }

    /// `ctl_pci_properties_t`, com o endereço no meio.
    #[repr(C)]
    pub(super) struct PciProperties {
        size: u32,
        version: u8,
        address: [u32; 6],
        speed: PciSpeed,
        rebar_supported: bool,
        rebar_enabled: bool,
    }

    /// `ctl_pci_state_t`.
    #[repr(C)]
    pub(super) struct PciState {
        size: u32,
        version: u8,
        speed: PciSpeed,
    }

    /// `ctl_mem_properties_t`.
    #[repr(C)]
    pub(super) struct MemoryProperties {
        size: u32,
        version: u8,
        kind: u32,
        location: u32,
        capacity: u64,
        bus_width: i32,
        channels: i32,
    }

    /// `ctl_mem_bandwidth_t`: bytes por segundo.
    #[repr(C)]
    pub(super) struct MemoryBandwidth {
        size: u32,
        version: u8,
        max: u64,
        timestamp: u64,
        read: u64,
        write: u64,
    }

    /// `ctl_power_properties_t`, em miliwatts.
    #[repr(C)]
    pub(super) struct PowerProperties {
        size: u32,
        version: u8,
        can_control: bool,
        default: i32,
        min: i32,
        max: i32,
    }

    /// `ctl_temp_properties_t`.
    #[repr(C)]
    pub(super) struct TemperatureProperties {
        size: u32,
        version: u8,
        kind: u32,
        max_temperature: f64,
    }

    /// `ctl_freq_properties_t`.
    #[repr(C)]
    pub(super) struct FrequencyProperties {
        size: u32,
        version: u8,
        domain: u32,
        can_control: bool,
        min: f64,
        max: f64,
    }

    /// `ctl_freq_state_t`: valores negativos são "não informado".
    #[repr(C)]
    pub(super) struct FrequencyState {
        size: u32,
        version: u8,
        current_voltage: f64,
        request: f64,
        tdp: f64,
        efficient: f64,
        actual: f64,
        throttle_reasons: u32,
    }

    /// `ctl_power_energy_counter_t`: energia em microjoules, hora em microssegundos.
    #[repr(C)]
    pub(super) struct EnergyCounter {
        size: u32,
        version: u8,
        energy: u64,
        timestamp: u64,
    }

    /// Uma estrutura de saída com folga atrás, para um driver de versão mais
    /// nova que escreva além do que este programa conhece.
    #[repr(C)]
    struct Padded<T> {
        value: T,
        spare: [u8; 1024],
    }

    fn padded<T>(size_field: impl FnOnce(&mut T)) -> Box<Padded<T>> {
        let mut boxed: Box<Padded<T>> = Box::new(zeroed());
        size_field(&mut boxed.value);
        boxed
    }

    type Handle = *mut c_void;
    type Init = unsafe extern "C" fn(*mut InitArgs, *mut Handle) -> u32;
    type Enumerate = unsafe extern "C" fn(Handle, *mut u32, *mut Handle) -> u32;
    type GetDeviceProperties = unsafe extern "C" fn(Handle, *mut DeviceProperties) -> u32;
    type GetTemperatureProperties = unsafe extern "C" fn(Handle, *mut TemperatureProperties) -> u32;
    type GetTemperature = unsafe extern "C" fn(Handle, *mut f64) -> u32;
    type GetFrequencyProperties = unsafe extern "C" fn(Handle, *mut FrequencyProperties) -> u32;
    type GetFrequencyState = unsafe extern "C" fn(Handle, *mut FrequencyState) -> u32;
    type GetFanState = unsafe extern "C" fn(Handle, u32, *mut i32) -> u32;
    type GetEnergy = unsafe extern "C" fn(Handle, *mut EnergyCounter) -> u32;
    type GetTelemetry = unsafe extern "C" fn(Handle, *mut Telemetry) -> u32;

    /// `CTL_INIT_FLAG_USE_LEVEL_ZERO`.
    const USE_LEVEL_ZERO: u32 = 1;

    /// `ctl_power_telemetry_t`, versão 1: tudo de uma vez. Cada item ocupa 24
    /// bytes: se vale, a unidade, o tipo e o valor.
    pub(super) const TELEMETRY: usize = 1024;
    /// Alinhada como a estrutura, com folga atrás.
    #[repr(C, align(8))]
    pub(super) struct Telemetry(pub [u8; TELEMETRY * 2]);

    impl Telemetry {
        /// Um item, pelo lugar dele; `None` se a placa não o informa.
        pub fn item(&self, at: usize) -> Option<f64> {
            let bytes = &self.0[at..at + 24];
            let raw: [u8; 8] = bytes[16..24].try_into().ok()?;
            let word = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
            let integer = u64::from_le_bytes(raw);
            let value = match word(8) {
                0 => integer as i8 as f64,
                1 => integer as u8 as f64,
                2 => integer as i16 as f64,
                3 => integer as u16 as f64,
                4 => integer as i32 as f64,
                5 => integer as u32 as f64,
                6 => integer as i64 as f64,
                7 => integer as f64,
                8 => f32::from_bits(integer as u32) as f64,
                9 => f64::from_bits(integer),
                _ => return None,
            };
            // As unidades em milésimos viram a inteira.
            let value = if matches!(word(4), 10 | 13) { value / 1000.0 } else { value };
            (bytes[0] != 0 && value.is_finite()).then_some(value)
        }

        /// Completa o que os sensores avulsos não disseram. `before`: a leitura
        /// anterior, para o que é contador.
        pub fn complete(&self, s: &mut Sensors, before: Option<&Telemetry>) {
            let some = |at: usize| self.item(at).map(|value| value as f32);
            let positive = |at: usize| some(at).filter(|value| *value > 0.0);
            for (at, name) in [(104, "Núcleo"), (352, "Memória"), (808, "Regulador do núcleo"), (832, "Regulador da memória"), (856, "Regulador do SoC")] {
                if let Some(celsius) = positive(at)
                    && !s.temperatures.iter().any(|(known, _)| *known == name)
                {
                    s.temperatures.push((name, celsius));
                }
            }
            s.core_clock = s.core_clock.or(positive(80));
            s.memory_clock = s.memory_clock.or(positive(256));
            s.voltage = s.voltage.or(positive(56));
            s.fan_rpm = s.fan_rpm.or(some(688).filter(|rpm| *rpm >= 0.0));
            // Por segundo, desde a leitura anterior.
            let rate = |at: usize| {
                let (now, then) = (self.item(at)?, before?.item(at)?);
                let seconds = self.item(8)? - before?.item(8)?;
                (seconds > 0.0 && now >= then).then(|| ((now - then) / seconds) as f32)
            };
            // Em joules: a placa inteira, ou só o chip.
            s.power = s.power.or(rate(384)).or(rate(32));
            if s.loads.is_empty() {
                let share = |at: usize| rate(at).map(|part| (part * 100.0).clamp(0.0, 100.0));
                s.loads.extend([(152, "Desenho e computação"), (176, "Motor de vídeo")].into_iter().filter_map(|(at, name)| Some((name, share(at)?))));
            }
            // As outras ventoinhas, e cada entrada de energia: 8 bytes com o tipo, a
            // energia e a tensão.
            for fan in 1..5 {
                if let Some(rpm) = positive(688 + fan * 24) {
                    s.more.push((Unit::Rpm, format!("Ventoinha {}", fan + 1), rpm));
                }
            }
            for supply in 0..5 {
                let at = 408 + supply * 56;
                let name = match self.0[at + 4] {
                    1 => "Slot PCI Express",
                    2 => "Conector de 6 pinos",
                    3 => "Conector de 8 pinos",
                    _ => continue,
                };
                if self.0[at] == 0 {
                    continue;
                }
                if let Some(watts) = rate(at + 8) {
                    s.more.push((Unit::Watt, format!("{name}: consumo"), watts));
                }
                if let Some(volts) = positive(at + 32) {
                    s.more.push((Unit::Volt, format!("{name}: tensão"), volts));
                }
            }
            for (at, name) in [(304, "Leitura da memória de vídeo"), (328, "Escrita na memória de vídeo")] {
                // A unidade 8 é o byte.
                if self.0[at + 4] == 8
                    && let Some(speed) = rate(at)
                {
                    s.words.push((name, format!("{} GB/s", format!("{:.2}", speed / 1e9).replace('.', ","))));
                }
            }
            if s.limits.is_empty() {
                // O quinto é a falta de uso: placa ociosa não está sendo segurada por nada.
                let reasons = ["limite de energia", "temperatura", "limite de corrente", "limite de tensão"];
                s.limits.extend(reasons.into_iter().enumerate().filter(|(i, _)| self.0[200 + i] != 0).map(|(_, reason)| reason));
            }
        }
    }

    type Get<T> = unsafe extern "C" fn(Handle, *mut T) -> u32;

    /// Uma pergunta de resposta fixa, com a função procurada na hora.
    unsafe fn ask<T>(module: HMODULE, name: &str, handle: usize, size_field: impl FnOnce(&mut T)) -> Option<Box<Padded<T>>> {
        let f: Get<T> = unsafe { symbol(module, name) }?;
        let mut reply = padded(size_field);
        (unsafe { f(handle as Handle, &mut reply.value) } == 0).then_some(reply)
    }

    /// A ficha de uma placa: unidades, conexão, memória e limites.
    unsafe fn sheet(module: HMODULE, device: Handle, props: Option<&DeviceProperties>) -> Vec<Fact> {
        let mut out = Vec::new();
        if let Some(p) = props {
            let units = p.eus_per_sub_slice * p.sub_slices_per_slice * p.slices;
            if units > 0 && units < 10_000 {
                out.push(fact(true, "Unidades de execução (EU)", units, format!("{} em cada um dos {} blocos", p.eus_per_sub_slice, p.sub_slices_per_slice * p.slices)));
            }
            if (1..1000).contains(&p.xe_cores) {
                out.push(fact(true, "Núcleos Xe", p.xe_cores, ""));
            }
            if (100..10_000).contains(&p.frequency) {
                out.push(fact(true, "Clock do chip, pelo fabricante", format!("{} MHz", p.frequency), ""));
            }
        }
        let device = device as usize;
        unsafe {
            if let Some(pci) = ask(module, "ctlPciGetProperties", device, |p: &mut PciProperties| p.size = size_of::<PciProperties>() as u32) {
                let pci = &pci.value;
                if pci.rebar_supported {
                    out.push(fact(false, "Resizable BAR", if pci.rebar_enabled { "Ligado" } else { "Desligado" }, "o processador enxerga toda a memória de vídeo de uma vez"));
                }
            }
            for memory in list(symbol(module, "ctlEnumMemoryModules"), device as Handle) {
                let Some(p) = ask(module, "ctlMemoryGetProperties", memory, |p: &mut MemoryProperties| p.size = size_of::<MemoryProperties>() as u32) else { continue };
                let p = &p.value;
                const KINDS: [&str; 15] = ["HBM", "DDR", "DDR2 / DDR3", "DDR4", "DDR5", "LPDDR", "LPDDR3", "LPDDR4", "LPDDR5", "GDDR4", "GDDR5", "GDDR5X", "GDDR6", "GDDR6X", "GDDR7"];
                if let Some(kind) = KINDS.get(p.kind as usize) {
                    let size = if p.capacity > 0 { megabytes(p.capacity) } else { String::new() };
                    out.push(fact(true, "Tipo de memória", kind, size));
                }
                if p.bus_width > 0 {
                    out.push(fact(true, BUS_WIDTH, format!("{} bits", p.bus_width), if p.channels > 0 { format!("{} canais", p.channels) } else { String::new() }));
                }
                if let Some(speed) = ask(module, "ctlMemoryGetBandwidth", memory, |p: &mut MemoryBandwidth| (p.size, p.version) = (size_of::<MemoryBandwidth>() as u32, 1)).filter(|speed| speed.value.max > 1_000_000_000) {
                    out.push(fact(true, BANDWIDTH, format!("{} GB/s", decimal(speed.value.max as f64 / 1e9)), ""));
                }
                break;
            }
            if let Some(&power) = list(symbol(module, "ctlEnumPowerDomains"), device as Handle).first()
                && let Some(p) = ask(module, "ctlPowerGetProperties", power, |p: &mut PowerProperties| p.size = size_of::<PowerProperties>() as u32).filter(|p| p.value.default > 0)
            {
                let range = if p.value.max > p.value.min && p.value.min > 0 { format!("{} – {} W", p.value.min / 1000, p.value.max / 1000) } else { String::new() };
                out.push(fact(false, POWER_LIMIT, format!("{} W", p.value.default / 1000), range));
            }
        }
        out
    }

    /// Os itens que um dispositivo tem de um tipo (sensores, domínios, ventoinhas).
    unsafe fn list(enumerate: Option<Enumerate>, device: Handle) -> Vec<usize> {
        let Some(enumerate) = enumerate else { return Vec::new() };
        let mut count = 0u32;
        if unsafe { enumerate(device, &mut count, std::ptr::null_mut()) } != 0 || count == 0 {
            return Vec::new();
        }
        let mut handles = vec![std::ptr::null_mut(); count.min(32) as usize];
        let mut count = handles.len() as u32;
        if unsafe { enumerate(device, &mut count, handles.as_mut_ptr()) } != 0 {
            return Vec::new();
        }
        handles.truncate(count as usize);
        handles.into_iter().map(|h| h as usize).collect()
    }

    struct Gpu {
        name: String,
        bus: Option<u32>,
        luid: Option<u64>,
        /// (sensor, nome).
        temperatures: Vec<(usize, &'static str)>,
        /// (domínio, é a memória?).
        frequencies: Vec<(usize, bool)>,
        fans: Vec<usize>,
        power: Option<usize>,
        device: usize,
        sheet: Arc<Vec<Fact>>,
    }

    pub struct Igcl {
        gpus: Vec<Gpu>,
        temperature: Option<GetTemperature>,
        frequency: Option<GetFrequencyState>,
        fan: Option<GetFanState>,
        energy: Option<GetEnergy>,
        telemetry: Option<GetTelemetry>,
        link: Option<Get<PciState>>,
        /// A telemetria anterior de cada placa.
        last: std::cell::RefCell<HashMap<usize, Box<Telemetry>>>,
        /// A leitura anterior do contador de energia de cada placa.
        previous: std::cell::RefCell<HashMap<usize, (u64, u64, Instant)>>,
    }

    impl Igcl {
        pub fn open() -> Option<Self> {
            let module = load(if cfg!(target_pointer_width = "64") { "ControlLib.dll" } else { "ControlLib32.dll" })?;
            unsafe {
                let init: Init = symbol(module, "ctlInit")?;
                let enumerate: Enumerate = symbol(module, "ctlEnumerateDevices")?;
                let properties: Option<GetDeviceProperties> = symbol(module, "ctlGetDeviceProperties");
                let enum_temperatures: Option<Enumerate> = symbol(module, "ctlEnumTemperatureSensors");
                let temperature_properties: Option<GetTemperatureProperties> = symbol(module, "ctlTemperatureGetProperties");
                let enum_frequencies: Option<Enumerate> = symbol(module, "ctlEnumFrequencyDomains");
                let frequency_properties: Option<GetFrequencyProperties> = symbol(module, "ctlFrequencyGetProperties");
                let enum_fans: Option<Enumerate> = symbol(module, "ctlEnumFans");
                let enum_power: Option<Enumerate> = symbol(module, "ctlEnumPowerDomains");

                let mut args = InitArgs {
                    size: size_of::<InitArgs>() as u32,
                    version: 0,
                    // CTL_MAKE_VERSION(1, 1).
                    app_version: 1 << 16 | 1,
                    // Sem este pedido a biblioteca abre, mas não entrega sensores nem clocks.
                    flags: USE_LEVEL_ZERO,
                    supported_version: 0,
                    application_uid: [0; 16],
                };
                let mut api = std::ptr::null_mut();
                if init(&mut args, &mut api) != 0 || api.is_null() {
                    // Um driver que não tenha essa camada ainda pode dizer o resto.
                    args.flags = 0;
                    api = std::ptr::null_mut();
                    if init(&mut args, &mut api) != 0 || api.is_null() {
                        return None;
                    }
                }
                let devices = list(Some(enumerate), api);
                let mut gpus = Vec::new();
                for device in devices {
                    let device = device as Handle;
                    let mut luid = 0u64;
                    let mut props = padded(|_: &mut DeviceProperties| {});
                    // Cada versão completa um pedaço a mais; o driver recusa a que não conhece.
                    let known = [3u8, 2, 0].into_iter().any(|version| {
                        props = padded(|p: &mut DeviceProperties| (p.size, p.version) = (size_of::<DeviceProperties>() as u32, version));
                        props.value.device_id = &mut luid as *mut u64 as *mut c_void;
                        props.value.device_id_size = size_of::<u64>() as u32;
                        properties.is_some_and(|f| f(device, &mut props.value) == 0)
                    });
                    // O endereço só veio com a versão 2; sem ele, tudo está em zero.
                    let located = known && (props.value.bus, props.value.device, props.value.function) != (0, 0, 0);
                    if known && props.value.pci_vendor_id != 0 && props.value.pci_vendor_id != super::INTEL {
                        continue;
                    }
                    let mut temperatures = Vec::new();
                    for sensor in list(enum_temperatures, device) {
                        let mut p = padded(|p: &mut TemperatureProperties| p.size = size_of::<TemperatureProperties>() as u32);
                        let kind = match temperature_properties {
                            Some(f) if f(sensor as Handle, &mut p.value) == 0 => p.value.kind,
                            _ => 0,
                        };
                        // 0 geral, 1 núcleo, 2 memória; os "mínimos" (3 a 5) ficam de fora.
                        let name = match kind {
                            0 => "Geral",
                            1 => "Núcleo",
                            2 => "Memória",
                            _ => continue,
                        };
                        temperatures.push((sensor, name));
                    }
                    let mut frequencies = Vec::new();
                    for domain in list(enum_frequencies, device) {
                        let mut p = padded(|p: &mut FrequencyProperties| p.size = size_of::<FrequencyProperties>() as u32);
                        let kind = match frequency_properties {
                            Some(f) if f(domain as Handle, &mut p.value) == 0 => p.value.domain,
                            _ => 0,
                        };
                        if kind <= 1 {
                            frequencies.push((domain, kind == 1));
                        }
                    }
                    gpus.push(Gpu {
                        name: if known { ctext(&props.value.name) } else { String::new() },
                        bus: located.then_some(props.value.bus as u32),
                        luid: (known && luid != 0).then_some(luid),
                        temperatures,
                        frequencies,
                        fans: list(enum_fans, device),
                        power: list(enum_power, device).first().copied(),
                        device: device as usize,
                        sheet: Arc::new(sheet(module, device, known.then_some(&props.value))),
                    });
                }
                if gpus.is_empty() {
                    return None;
                }
                Some(Self {
                    gpus,
                    temperature: symbol(module, "ctlTemperatureGetState"),
                    frequency: symbol(module, "ctlFrequencyGetState"),
                    fan: symbol(module, "ctlFanGetState"),
                    energy: symbol(module, "ctlPowerGetEnergyCounter"),
                    telemetry: symbol(module, "ctlPowerTelemetryGet"),
                    link: symbol(module, "ctlPciGetState"),
                    last: std::cell::RefCell::new(HashMap::new()),
                    previous: std::cell::RefCell::new(HashMap::new()),
                })
            }
        }

        pub fn read(&self) -> Vec<Reading> {
            self.gpus.iter().map(|gpu| Reading { vendor: super::INTEL, bus: gpu.bus, luid: gpu.luid, sensors: self.sensors(gpu) }).collect()
        }

        fn sensors(&self, gpu: &Gpu) -> Sensors {
            let mut s = Sensors { source: "Intel IGCL", name: gpu.name.clone(), sheet: gpu.sheet.clone(), ..Default::default() };
            unsafe {
                if let Some(f) = self.link {
                    let mut state = padded(|p: &mut PciState| p.size = size_of::<PciState>() as u32);
                    if f(gpu.device as Handle, &mut state.value) == 0
                        && let Some(text) = link(state.value.speed.generation.max(0) as u32, state.value.speed.width.max(0) as u32)
                    {
                        s.words.push((super::LINK_NOW, text));
                    }
                }
                if let Some(f) = self.temperature {
                    for &(sensor, name) in &gpu.temperatures {
                        let mut value = 0.0f64;
                        if f(sensor as Handle, &mut value) == 0 && value > 0.0 {
                            s.temperatures.push((name, value as f32));
                        }
                    }
                }
                if let Some(f) = self.frequency {
                    for &(domain, memory) in &gpu.frequencies {
                        let mut state = padded(|p: &mut FrequencyState| p.size = size_of::<FrequencyState>() as u32);
                        if f(domain as Handle, &mut state.value) != 0 {
                            continue;
                        }
                        let state = &state.value;
                        let actual = (state.actual > 0.0).then_some(state.actual as f32);
                        if memory {
                            s.memory_clock = actual;
                            continue;
                        }
                        s.core_clock = actual;
                        s.voltage = (state.current_voltage > 0.0).then_some(state.current_voltage as f32);
                        for (bit, reason) in [(1, "limite de energia médio"), (2, "limite de energia de pico"), (4, "limite de corrente"), (8, "temperatura"), (16, "alerta da fonte")] {
                            if state.throttle_reasons & bit != 0 {
                                s.limits.push(reason);
                            }
                        }
                    }
                }
                if let (Some(f), Some(&fan)) = (self.fan, gpu.fans.first()) {
                    let mut value = 0i32;
                    // Unidades: 0 RPM, 1 %.
                    if f(fan as Handle, 0, &mut value) == 0 && value >= 0 {
                        s.fan_rpm = Some(value as f32);
                    }
                    if f(fan as Handle, 1, &mut value) == 0 && value >= 0 {
                        s.fan_percent = Some(value as f32);
                    }
                }
                // Consumo: a energia gasta desde a leitura anterior.
                if let (Some(f), Some(domain)) = (self.energy, gpu.power) {
                    let mut counter = padded(|p: &mut EnergyCounter| p.size = size_of::<EnergyCounter>() as u32);
                    if f(domain as Handle, &mut counter.value) == 0 {
                        let (energy, stamp) = (counter.value.energy, counter.value.timestamp);
                        let before = self.previous.borrow_mut().insert(domain, (energy, stamp, Instant::now()));
                        if let Some((last_energy, last_stamp, _)) = before
                            && stamp > last_stamp
                            && energy >= last_energy
                        {
                            s.power = Some((energy - last_energy) as f32 / (stamp - last_stamp) as f32);
                        }
                    }
                }
                if let Some(f) = self.telemetry {
                    // A versão 1 traz mais itens; um driver mais antigo só conhece a 0.
                    let now = [(TELEMETRY as u32, 1u8), (808, 0)].into_iter().find_map(|(size, version)| {
                        let mut t: Box<Telemetry> = Box::new(Telemetry([0; TELEMETRY * 2]));
                        t.0[..4].copy_from_slice(&size.to_le_bytes());
                        t.0[4] = version;
                        (f(gpu.device as Handle, &mut *t) == 0).then_some(t)
                    });
                    if let Some(now) = now {
                        let mut last = self.last.borrow_mut();
                        now.complete(&mut s, last.get(&gpu.device).map(|before| &**before));
                        last.insert(gpu.device, now);
                    }
                }
            }
            s
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enlace_e_taxa_variavel() {
        let (item, value, detail) = nv::port_line((0x1E, 4), (0x14, 4), 1).unwrap();
        assert_eq!((item, value.as_str()), ("Enlace DisplayPort em uso", "4 × 5,4 Gb/s"));
        assert!(detail.ends_with("4 × 8,1 Gb/s"));
        // Não é DisplayPort, ou um número fora da norma.
        assert!(nv::port_line((0x1E, 4), (0x14, 4), 0).is_none() && nv::port_line((0x1E, 4), (0x99, 4), 1).is_none() && nv::port_line((0, 0), (0x14, 3), 1).is_none());
        assert_eq!([nv::variable_line(0x13).1, nv::variable_line(3).1, nv::variable_line(0).2], ["Sim", "Não", ""]);
    }

    /// Os campos saem na ordem e no formato da tela.
    #[test]
    fn campos_em_texto() {
        let s = Sensors {
            core_clock: Some(1905.0),
            temperatures: vec![("Núcleo", 54.5), ("Memória", 60.0)],
            fan_rpm: Some(0.0),
            power: Some(123.25),
            pstate: Some(0),
            limits: vec!["temperatura", "limite de energia"],
            ..Default::default()
        };
        let fields = s.fields();
        let has = |name: &str, value: &str| fields.iter().any(|(n, v)| n == name && v == value);
        assert_eq!(fields[0], ("Clock do núcleo".to_string(), "1905 MHz".to_string()));
        assert!(has("Temperatura: Núcleo", "54,5 °C"));
        assert!(has("Ventoinha", "Parada"));
        assert!(has("Consumo", "123,2 W"));
        assert!(has("Estado de desempenho", "P0"));
        assert!(has("Segurando o clock por", "temperatura, limite de energia"));
        assert_eq!(s.core_temperature(), Some(54.5));
    }

    /// A telemetria da Intel completa o que falta, sem trocar o que já se sabe.
    #[test]
    fn telemetria_da_intel() {
        let page = |set: &[(usize, u32, u32, u64)]| {
            let mut t = igcl::Telemetry([0; igcl::TELEMETRY * 2]);
            for (at, unit, kind, raw) in set {
                t.0[*at] = 1;
                t.0[at + 4..at + 8].copy_from_slice(&unit.to_le_bytes());
                t.0[at + 8..at + 12].copy_from_slice(&kind.to_le_bytes());
                t.0[at + 16..at + 24].copy_from_slice(&raw.to_le_bytes());
            }
            t
        };
        let double = |value: f64| value.to_bits();
        // Hora, energia, tensão em mV, clock, temperatura e o tempo do vídeo.
        let before = page(&[(8, 7, 9, double(100.0)), (32, 6, 9, double(50.0)), (176, 7, 9, double(10.0))]);
        let mut now = page(&[(8, 7, 9, double(102.0)), (32, 6, 9, double(80.0)), (56, 13, 5, 850), (80, 0, 8, 1450f32.to_bits() as u64), (104, 5, 9, double(47.0)), (176, 7, 9, double(10.5))]);
        now.0[201] = 1;
        let mut s = Sensors { core_clock: Some(1300.0), ..Default::default() };
        now.complete(&mut s, Some(&before));
        assert_eq!((s.core_clock, s.voltage, s.power, s.temperatures.as_slice()), (Some(1300.0), Some(0.85), Some(15.0), &[("Núcleo", 47.0)][..]));
        assert_eq!((s.loads.as_slice(), s.limits.as_slice(), s.fan_rpm), (&[("Motor de vídeo", 25.0)][..], &["temperatura"][..], None));
        // Sem leitura anterior não há taxa; e uma página vazia não informa nada.
        let mut first = Sensors::default();
        page(&[]).complete(&mut first, None);
        assert!(first.blank() && now.item(304).is_none());
    }

    /// O que uma biblioteca completa da outra não repete nem troca o que já se sabe.
    #[test]
    fn duas_bibliotecas_da_nvidia() {
        assert_eq!(nvml::reasons(0x1 | 0x4 | 0x40 | 0x100), ["limite de energia", "temperatura"]);
        assert!(nvml::reasons(0x1 | 0x2).is_empty());
        let mut s = Sensors { temperatures: vec![("Núcleo", 50.0)], limits: vec!["temperatura"], fan_percent: Some(30.0), ..Default::default() };
        let extra = Sensors {
            temperatures: vec![("Núcleo", 1.0), ("Memória", 60.0)],
            limits: vec!["temperatura", "limite de energia"],
            power: Some(80.0),
            fan_percent: Some(1.0),
            words: vec![(LINK_NOW, link(3, 16).unwrap())],
            more: vec![(Unit::Percent, "Ventoinha 2 (força)".to_string(), 41.0)],
            ..Default::default()
        };
        nvml::merge(&mut s, &extra);
        assert_eq!((s.temperatures.len(), s.limits.len(), s.power, s.fan_percent), (2, 2, Some(80.0), Some(30.0)));
        let fields = s.fields();
        assert!(fields.contains(&(LINK_NOW.to_string(), "PCIe 3.0 x16".to_string())) && fields.contains(&("Ventoinha 2 (força)".to_string(), "41 %".to_string())));
        assert!(link(0, 16).is_none() && link(3, 0).is_none());
    }

    /// Uma biblioteca que falha ou se cala é tentada de novo, e não esquecida.
    #[test]
    fn biblioteca_que_falhou_volta() {
        let mut slot: Slot<u8> = Slot::Untried;
        assert!(slot.get(true, || None).is_none());
        assert!(slot.get(true, || Some(1)).is_none(), "ainda é cedo");
        slot = Slot::Absent(Instant::now().checked_sub(RETRY).unwrap_or_else(Instant::now));
        if matches!(slot, Slot::Absent(at) if at.elapsed() >= RETRY) {
            assert_eq!(slot.get(true, || Some(2)), Some(&mut 2));
            let silent = Reading { vendor: NVIDIA, bus: None, luid: None, sensors: Sensors::default() };
            assert!(slot.checked(vec![silent]).is_empty() && matches!(slot, Slot::Absent(_)));
        }
    }

    /// As Radeon de antes contam em unidades diferentes; o que não é temperatura nem
    /// velocidade fica de fora.
    #[test]
    fn unidades_das_radeon_antigas() {
        assert_eq!([adl::degrees(54_000), adl::degrees(71), adl::degrees(0), adl::degrees(-256), adl::degrees(900)], [Some(54.0), Some(71.0), None, None, None]);
        assert_eq!([adl::generation(8000), adl::generation(160), adl::generation(250), adl::generation(7)], [Some(3), Some(4), Some(1), None]);
    }

    #[test]
    fn textos_da_segunda_biblioteca() {
        assert_eq!([nvml::architecture(10), nvml::architecture(99)], ["Blackwell", ""]);
        let hdcp = |fuse, source, keys| nv::hdcp(fuse, source, keys).map(|fact| fact.value);
        assert_eq!([hdcp(2, 5, 2), hdcp(2, 1, 1), hdcp(1, 0, 0), hdcp(0, 0, 0), hdcp(2, 0, 0)], [Some("Sim".into()), Some("Não".into()), Some("Não".into()), None, None]);
    }

    #[test]
    fn tempo_contida_e_calor_lido_direto() {
        // Um segundo entre as leituras (em microssegundos), 250 ms contida (em nanossegundos).
        assert_eq!(nvml::held_share([2_000_000, 500_000_000], [1_000_000, 250_000_000]), Some(25.0));
        assert_eq!((nvml::held_share([1, 5], [1, 0]), nvml::held_share([2, 0], [1, 5])), (None, None));
        assert_eq!([nvml::span(12), nvml::span(760), nvml::span(7260)], ["12 s", "12 min 40 s", "2 h 01 min"]);
        assert_eq!(nvml::numbered(3), 0x0100_000C);
        let mut s = Sensors { temperatures: vec![("Núcleo", 60.0)], ..Default::default() };
        s.add_heat(Some(71.5), &[(0, 80.0), (3, 82.0)]);
        s.add_heat(Some(72.0), &[(0, 81.0)]);
        assert_eq!(s.temperatures, [("Núcleo", 60.0), (HOTTEST, 72.0)]);
        assert_eq!(s.more, [(Unit::Celsius, "Chip de memória 1".to_string(), 81.0)]);
        // Uma leitura que não veio não apaga a que se tinha.
        s.add_heat(None, &[]);
        assert_eq!((s.temperatures.len(), s.more.len()), (2, 1));
    }

    /// As estruturas têm o tamanho dos cabeçalhos de cada fabricante.
    #[test]
    fn tamanhos_das_estruturas() {
        assert_eq!(size_of::<nv::ThermalSettings>(), 68);
        assert_eq!(size_of::<nv::ClockFrequencies>(), 264);
        assert_eq!(size_of::<nv::DynamicPstates>(), 72);
        assert_eq!((size_of::<nvml::PciInfo>(), size_of::<nvml::FieldValue>()), (68, 40));
        assert_eq!(size_of::<nv::HdcpSupport>(), 16);
        assert_eq!((size_of::<adl::MemoryInfo>(), size_of::<adl::BiosInfo>(), size_of::<adl::Versions>()), (8 + 256 + 7 * 8, 768, 1024));
        assert_eq!((size_of::<igcl::PciSpeed>(), size_of::<igcl::PciProperties>(), size_of::<igcl::PciState>()), (24, 64, 32));
        assert_eq!((size_of::<igcl::MemoryProperties>(), size_of::<igcl::MemoryBandwidth>(), size_of::<igcl::PowerProperties>()), (32, 40, 20));
        assert_eq!(size_of::<adl::AdapterInfo>(), 1572);
        assert_eq!((size_of::<adl::Activity5>(), size_of::<adl::Activity6>()), (40, 36));
        assert_eq!(size_of::<adl::PmLog>(), 4 + 256 * 8);
        assert_eq!((size_of::<nv::DisplayPort>(), size_of::<nv::Variable>()), (44, 24));
        assert_eq!(size_of::<igcl::InitArgs>(), 36);
        // Leva um ponteiro: encurta em 32 bits.
        assert_eq!(size_of::<igcl::DeviceProperties>(), if cfg!(target_pointer_width = "64") { 320 } else { 312 });
        assert_eq!(size_of::<igcl::TemperatureProperties>(), 24);
        assert_eq!(size_of::<igcl::FrequencyProperties>(), 32);
        assert_eq!(size_of::<igcl::FrequencyState>(), 56);
        assert_eq!(size_of::<igcl::EnergyCounter>(), 24);
    }
}
