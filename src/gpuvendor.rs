//! Sensores da placa de vídeo pelas bibliotecas que cada fabricante instala
//! junto com o driver, para o que o Windows não informa (ou informa pouco):
//! clocks, cada temperatura, ventoinha em RPM e em %, consumo em watts,
//! tensão, uso do controlador de memória e do motor de vídeo, estado de
//! desempenho e o motivo de a placa estar segurando o clock.
//!
//! - NVIDIA: NVAPI (`nvapi64.dll`, ou `nvapi.dll` em 32 bits), só as funções públicas do SDK.
//! - AMD: ADL (`atiadlxx.dll`), Overdrive 8 (PMLog) e, nas placas mais
//!   antigas, Overdrive N.
//! - Intel: IGCL (`ControlLib.dll`), dos drivers de 2022 em diante.
//!
//! As bibliotecas só são carregadas se há uma placa daquele fabricante, e só
//! da pasta do sistema (o programa roda como administrador). Sem elas, nada
//! muda: fica o que o Windows informa. Este módulo não depende do resto do
//! programa.


use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::core::PCSTR;

pub(crate) use crate::compat::load;

pub const NVIDIA: u32 = 0x10DE;
pub const AMD: u32 = 0x1002;
pub const INTEL: u32 = 0x8086;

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
}

impl Sensors {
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

    use super::{Reading, Sensors, ctext, load, symbol, zeroed};

    /// O número de cada função, como no cabeçalho `nvapi_interface.h` do SDK.
    const INITIALIZE: u32 = 0x0150_E828;
    const ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
    const GET_FULL_NAME: u32 = 0xCEEE_8E9F;
    const GET_BUS_ID: u32 = 0x1BE0_B8E5;
    const GET_THERMAL_SETTINGS: u32 = 0xE364_0A56;
    const GET_ALL_CLOCK_FREQUENCIES: u32 = 0xDCB6_16C3;
    const GET_DYNAMIC_PSTATES_INFO_EX: u32 = 0x60DE_D2ED;
    const GET_TACH_READING: u32 = 0x5F60_8315;
    const GET_CURRENT_PSTATE: u32 = 0x927D_A4F6;
    const GET_PERF_DECREASE_INFO: u32 = 0x7F7F_4600;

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

    type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;
    type Initialize = unsafe extern "C" fn() -> i32;
    type EnumPhysicalGpus = unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> i32;
    type GetFullName = unsafe extern "C" fn(*mut c_void, *mut u8) -> i32;
    type GetU32 = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
    type GetThermal = unsafe extern "C" fn(*mut c_void, u32, *mut ThermalSettings) -> i32;
    type GetClocks = unsafe extern "C" fn(*mut c_void, *mut ClockFrequencies) -> i32;
    type GetPstates = unsafe extern "C" fn(*mut c_void, *mut DynamicPstates) -> i32;

    struct Gpu {
        handle: usize,
        name: String,
        bus: Option<u32>,
    }

    pub struct Nvapi {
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
                        Gpu { handle: handle as usize, name, bus }
                    })
                    .collect();
                Some(Self {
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

        pub fn read(&self) -> Vec<Reading> {
            self.gpus.iter().map(|gpu| Reading { vendor: super::NVIDIA, bus: gpu.bus, luid: None, sensors: self.sensors(gpu) }).collect()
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

// --- AMD: ADL -----------------------------------------------------------------------

mod adl {
    use std::ffi::c_void;

    use super::{Reading, Sensors, ctext, load, symbol, zeroed};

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
        rest: [i32; 25],
    }

    // Os sensores do PMLog (`ADLSensorType`, em adl_defines.h).
    const GFX_CLOCK: usize = 1;
    const MEMORY_CLOCK: usize = 2;
    const VCN_CLOCK: usize = 7;
    const TEMPERATURES: [(usize, &str); 7] = [
        (8, "Núcleo (borda)"),
        (27, "Ponto mais quente"),
        (9, "Memória"),
        (10, "Regulador do núcleo"),
        (11, "Regulador da memória"),
        (12, "Líquido"),
        (24, "Regulador do SoC"),
    ];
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
    type OdnTemperature = unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32;
    type OdnStatus = unsafe extern "C" fn(*mut c_void, i32, *mut OdnPerformance) -> i32;

    /// A memória que o ADL pede para si: fica com ele até o fim do programa.
    unsafe extern "system" fn alloc(size: i32) -> *mut c_void {
        let Ok(layout) = std::alloc::Layout::from_size_align(size.max(1) as usize, 16) else { return std::ptr::null_mut() };
        unsafe { std::alloc::alloc_zeroed(layout) as *mut c_void }
    }

    struct Gpu {
        index: i32,
        name: String,
        bus: u32,
    }

    pub struct Adl {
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
                        gpus.push(Gpu { index: a.adapter_index, name: ctext(&a.adapter_name), bus: a.bus_number as u32 });
                    }
                }
                if gpus.is_empty() {
                    return None;
                }
                Some(Self {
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
            let mut s = Sensors { source: "AMD ADL", name: gpu.name.clone(), ..Default::default() };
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
                        return s;
                    }
                }
                // Overdrive N (as placas um pouco mais antigas).
                if let Some(f) = self.odn_temperature {
                    let mut millidegrees = 0;
                    if f(context, gpu.index, 1, &mut millidegrees) == 0 && millidegrees > 0 {
                        s.temperatures.push(("Núcleo", millidegrees as f32 / 1000.0));
                    }
                }
                if let Some(f) = self.odn_status {
                    let mut status: Box<OdnPerformance> = Box::new(zeroed());
                    if f(context, gpu.index, status.as_mut()) == 0 {
                        // Em dezenas de kHz.
                        let clock = |value: i32| (value > 0).then_some(value as f32 / 100.0);
                        (s.core_clock, s.memory_clock) = (clock(status.gfx_clock).or(clock(status.core_clock)), clock(status.memory_clock));
                        s.loads.push(("Núcleo gráfico", status.activity.clamp(0, 100) as f32));
                    }
                }
            }
            s
        }
    }
}

// --- Intel: IGCL --------------------------------------------------------------------

mod igcl {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::time::Instant;

    use super::{Reading, Sensors, ctext, load, symbol, zeroed};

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

    /// `ctl_device_adapter_properties_t` (versão 0).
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
        reserved: [u8; 112],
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
            if s.limits.is_empty() {
                let reasons = ["limite de energia", "temperatura", "limite de corrente", "limite de tensão", "falta de uso"];
                s.limits.extend(reasons.into_iter().enumerate().filter(|(i, _)| self.0[200 + i] != 0).map(|(_, reason)| reason));
            }
        }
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
    }

    pub struct Igcl {
        gpus: Vec<Gpu>,
        temperature: Option<GetTemperature>,
        frequency: Option<GetFrequencyState>,
        fan: Option<GetFanState>,
        energy: Option<GetEnergy>,
        telemetry: Option<GetTelemetry>,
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
                    let mut props = padded(|p: &mut DeviceProperties| p.size = size_of::<DeviceProperties>() as u32);
                    props.value.device_id = &mut luid as *mut u64 as *mut c_void;
                    props.value.device_id_size = size_of::<u64>() as u32;
                    let known = properties.is_some_and(|f| f(device, &mut props.value) == 0);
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
                        bus: known.then_some(props.value.bus as u32),
                        luid: (known && luid != 0).then_some(luid),
                        temperatures,
                        frequencies,
                        fans: list(enum_fans, device),
                        power: list(enum_power, device).first().copied(),
                        device: device as usize,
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
                    last: std::cell::RefCell::new(HashMap::new()),
                    previous: std::cell::RefCell::new(HashMap::new()),
                })
            }
        }

        pub fn read(&self) -> Vec<Reading> {
            self.gpus.iter().map(|gpu| Reading { vendor: super::INTEL, bus: gpu.bus, luid: gpu.luid, sensors: self.sensors(gpu) }).collect()
        }

        fn sensors(&self, gpu: &Gpu) -> Sensors {
            let mut s = Sensors { source: "Intel IGCL", name: gpu.name.clone(), ..Default::default() };
            unsafe {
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

    /// As estruturas têm o tamanho dos cabeçalhos de cada fabricante.
    #[test]
    fn tamanhos_das_estruturas() {
        assert_eq!(size_of::<nv::ThermalSettings>(), 68);
        assert_eq!(size_of::<nv::ClockFrequencies>(), 264);
        assert_eq!(size_of::<nv::DynamicPstates>(), 72);
        assert_eq!(size_of::<adl::AdapterInfo>(), 1572);
        assert_eq!(size_of::<adl::PmLog>(), 4 + 256 * 8);
        assert_eq!(size_of::<igcl::InitArgs>(), 36);
        // Leva um ponteiro: encurta em 32 bits.
        assert_eq!(size_of::<igcl::DeviceProperties>(), if cfg!(target_pointer_width = "64") { 320 } else { 312 });
        assert_eq!(size_of::<igcl::TemperatureProperties>(), 24);
        assert_eq!(size_of::<igcl::FrequencyProperties>(), 32);
        assert_eq!(size_of::<igcl::FrequencyState>(), 56);
        assert_eq!(size_of::<igcl::EnergyCounter>(), 24);
    }
}
