//! Seção "GPU e DirectX": cada placa de vídeo com o que o Windows sabe dela.
//!
//! São três fontes:
//! - **Agora** (a cada segundo, nesta thread): sensores do kernel gráfico
//!   (D3DKMT: temperatura, ventoinha, consumo, clocks, tensões, banda de
//!   memória e de PCIe) e os contadores do Windows (uso de cada motor,
//!   memória em uso, processos que usam a placa), lidos em `metrics`, e as
//!   bibliotecas dos fabricantes (`gpuvendor`: NVAPI, ADL, IGCL), que dão
//!   clocks, watts, tensão e temperaturas que o kernel não informa.
//! - **Fixo, no próprio programa** (uma vez, numa thread à parte): o que o
//!   kernel gráfico e o registro dizem da placa e do driver, e o que o
//!   sistema tem de DirectX, Vulkan, OpenCL e OpenGL.
//! - **Fixo, num processo auxiliar** (`--gpu-probe`): DXGI, os monitores,
//!   Direct3D 12 e 11, os codecs de vídeo e (em `gpuapis`) Vulkan, OpenCL e
//!   OpenGL. Criar um dispositivo Direct3D carrega o driver da placa
//!   (dezenas de MB) no processo; o auxiliar faz isso, escreve o resultado e
//!   sai, e o Explore your System continua leve.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTER_PERFDATACAPS, D3DKMT_ADAPTERADDRESS, D3DKMT_ADAPTERREGISTRYINFO,
    D3DKMT_CLOSEADAPTER, D3DKMT_DRIVER_DESCRIPTION, D3DKMT_KMD_DRIVER_VERSION, D3DKMT_NODE_PERFDATA,
    D3DKMT_OPENADAPTERFROMLUID, D3DKMT_OPENGLINFO, D3DKMT_PHYSICAL_ADAPTER_COUNT, D3DKMT_QUERY_DEVICE_IDS, D3DKMT_QUERYADAPTERINFO,
    D3DKMT_PNP_KEY_HARDWARE, D3DKMT_QUERY_PHYSICAL_ADAPTER_PNP_KEY, D3DKMT_SEGMENTSIZEINFO, D3DKMT_UMDFILENAMEINFO, D3DKMTCloseAdapter,
    D3DKMTQueryAdapterInfo, KMTQAITYPE_ADAPTERADDRESS, KMTQAITYPE_ADAPTERPERFDATA, KMTQAITYPE_ADAPTERPERFDATA_CAPS,
    KMTQAITYPE_ADAPTERREGISTRYINFO, KMTQAITYPE_ADAPTERTYPE, KMTQAITYPE_DRIVER_DESCRIPTION, KMTQAITYPE_DRIVERVERSION,
    KMTQAITYPE_GETSEGMENTSIZE, KMTQAITYPE_KMD_DRIVER_VERSION, KMTQAITYPE_NODEMETADATA, KMTQAITYPE_NODEPERFDATA,
    KMTQAITYPE_PHYSICALADAPTERCOUNT, KMTQAITYPE_PHYSICALADAPTERDEVICEIDS, KMTQAITYPE_PHYSICALADAPTERPNPKEY, KMTQAITYPE_UMDRIVERNAME, KMTQAITYPE_UMOPENGLINFO,
    KMTQAITYPE_WDDM_2_7_CAPS, KMTQUERYADAPTERINFOTYPE, KMTUMDVERSION, D3DKMT_QUERYSTATISTICS, D3DKMT_QUERYSTATISTICS_ADAPTER,
    D3DKMT_QUERYSTATISTICS_NODE, D3DKMT_QUERYSTATISTICS_SEGMENT, D3DKMTQueryStatistics,
};
use windows::Win32::Foundation::LUID;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY};

use crate::extras::reg_value;
use crate::metrics::{History, Metrics};
use crate::perf::thousands;
use crate::sections::{Data, Key, Row, expand, reg_list, reg_text};

/// O argumento que faz o executável rodar só a consulta ao Direct3D.
pub const PROBE_FLAG: &str = "--gpu-probe";
/// Ao lado do anterior: perguntar também aos monitores.
pub const MONITORS_FLAG: &str = "--monitors";

// --- Utilidades ---------------------------------------------------------------------

/// Um LUID como número: a parte alta nos 32 bits de cima (o mesmo dos contadores).
fn luid_key(luid: LUID) -> u64 {
    (luid.HighPart as u32 as u64) << 32 | luid.LowPart as u64
}

fn luid_of(key: u64) -> LUID {
    LUID { LowPart: key as u32, HighPart: (key >> 32) as u32 as i32 }
}

/// Texto de um vetor UTF-16 terminado em zero.
fn wtext(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]).trim().to_string()
}

fn yes_no(on: bool) -> &'static str {
    if on { "Sim" } else { "Não" }
}

/// Um tamanho de memória: "8,0 GB" ou "512 MB".
fn size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64).replace('.', ",")
    } else {
        format!("{} MB", thousands(bytes >> 20))
    }
}

/// Uma taxa em bytes por segundo: "1,25 GB/s", "830 MB/s", "12 KB/s".
fn rate(bytes_per_second: f64) -> String {
    let (value, unit) = match bytes_per_second {
        b if b >= (1u64 << 30) as f64 => (b / (1u64 << 30) as f64, "GB/s"),
        b if b >= (1u64 << 20) as f64 => (b / (1u64 << 20) as f64, "MB/s"),
        b => (b / 1024.0, "KB/s"),
    };
    let text = if value >= 100.0 { format!("{value:.0} {unit}") } else { format!("{value:.2} {unit}") };
    text.replace('.', ",")
}

fn mhz(hertz: u64) -> String {
    format!("{} MHz", thousands(hertz / 1_000_000))
}

/// Uma versão guardada em quatro partes de 16 bits ("32.0.15.6094").
fn quad_version(value: u64) -> String {
    format!("{}.{}.{}.{}", value >> 48, (value >> 32) & 0xFFFF, (value >> 16) & 0xFFFF, value & 0xFFFF)
}

pub(crate) fn vendor_name(id: u32) -> &'static str {
    match id {
        0x10DE => "NVIDIA",
        0x1002 | 0x1022 => "AMD",
        0x8086 => "Intel",
        0x1414 => "Microsoft",
        0x5143 => "Qualcomm",
        0x13B5 => "ARM",
        0x14E4 => "Broadcom",
        0x1AB8 => "Parallels",
        0x15AD => "VMware",
        0x80EE => "VirtualBox (Oracle)",
        0x1234 => "QEMU",
        0x1AF4 => "Red Hat (VirtIO)",
        0x5333 => "S3",
        0x1A03 => "ASPEED",
        0x102B => "Matrox",
        0x1D17 => "Zhaoxin",
        0x1ED5 => "Moore Threads",
        _ => "",
    }
}

/// O fabricante com o número: "NVIDIA (0x10DE)".
fn vendor(id: u32) -> String {
    match vendor_name(id) {
        "" => format!("0x{id:04X}"),
        name => format!("{name} (0x{id:04X})"),
    }
}

/// O tipo de um motor, como o kernel gráfico o declara (`DXGK_ENGINE_TYPE`).
fn engine_type(kind: i32) -> &'static str {
    match kind {
        1 => "3D",
        2 => "Decodificação de vídeo",
        3 => "Codificação de vídeo",
        4 => "Processamento de vídeo",
        5 => "Montagem de cena",
        6 => "Cópia",
        7 => "Sobreposição",
        8 => "Criptografia",
        _ => "Outro",
    }
}

/// O tipo de um motor como os contadores o escrevem ("VideoDecode").
pub fn counter_engine_type(kind: &str) -> String {
    match kind {
        "3D" => "3D",
        "Copy" => "Cópia",
        "VideoDecode" => "Decodificação de vídeo",
        "VideoEncode" => "Codificação de vídeo",
        "VideoProcessing" => "Processamento de vídeo",
        "Compute" => "Computação",
        "Overlay" | "LegacyOverlay" => "Sobreposição",
        "Crypto" => "Criptografia",
        "Security" => "Segurança",
        "" => "Outro",
        other => return other.to_string(),
    }
    .to_string()
}

/// Uma linha das tabelas da seção.
#[derive(Clone, Debug, Default, PartialEq)]
struct Line {
    item: String,
    value: String,
    detail: String,
    /// Arquivo da linha (ícone, Explorar, Propriedades).
    icon: String,
}

fn line(item: impl Into<String>, value: impl Into<String>, detail: impl Into<String>) -> Line {
    Line { item: item.into(), value: value.into(), detail: detail.into(), icon: String::new() }
}

fn file_line(item: impl Into<String>, value: impl Into<String>, detail: impl Into<String>, file: &str) -> Line {
    Line { icon: file.to_string(), ..line(item, value, detail) }
}

fn system32(name: &str) -> String {
    format!("{}\\System32\\{name}", std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string()))
}

/// Acha uma DLL citada só pelo nome (como os drivers declaram): o caminho
/// como veio, ou na System32. "" se não existir.
fn find_dll(name: &str) -> String {
    let name = expand(name.trim().trim_matches('"'));
    if name.is_empty() {
        return name;
    }
    let mut candidates = vec![name.clone()];
    if !name.contains('\\') {
        candidates.push(system32(&name));
        candidates.push(system32(&format!("{name}.dll")));
    } else if !name.to_lowercase().ends_with(".dll") {
        candidates.push(format!("{name}.dll"));
    }
    candidates.into_iter().find(|path| std::path::Path::new(path).is_file()).unwrap_or_default()
}

/// Um campo de texto de um arquivo JSON simples ("api_version": "1.3.280").
fn json_field(text: &str, name: &str) -> String {
    let Some(at) = text.find(&format!("\"{name}\"")) else { return String::new() };
    let rest = &text[at + name.len() + 2..];
    let Some(colon) = rest.find(':') else { return String::new() };
    let rest = rest[colon + 1..].trim_start();
    let Some(rest) = rest.strip_prefix('"') else { return String::new() };
    // Barras invertidas vêm dobradas no JSON.
    rest.split('"').next().unwrap_or("").replace("\\\\", "\\")
}

/// "Chave=Valor;Chave=Valor;" como mapa (preferências do DirectX).
fn settings_map(text: &str) -> HashMap<String, String> {
    text.split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
        .collect()
}

// --- Kernel gráfico (D3DKMT) -------------------------------------------------------

/// Uma placa aberta no kernel gráfico, fechada ao sair de cena.
struct Kmt(u32);

impl Kmt {
    fn open(luid: u64) -> Option<Self> {
        let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid_of(luid), hAdapter: 0 };
        unsafe { crate::compat::D3DKMTOpenAdapterFromLuid(&mut open) }.is_ok().then_some(Self(open.hAdapter))
    }

    /// Uma consulta à placa: `value` é a estrutura de entrada e saída.
    fn query<T>(&self, kind: KMTQUERYADAPTERINFOTYPE, value: &mut T) -> bool {
        let mut info = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: kind,
            pPrivateDriverData: value as *mut T as *mut c_void,
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        unsafe { D3DKMTQueryAdapterInfo(&mut info) }.is_ok()
    }
}

impl Drop for Kmt {
    fn drop(&mut self) {
        unsafe {
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.0 });
        }
    }
}

/// Uma estrutura do kernel zerada (todas são dados simples).
fn zeroed<T>() -> T {
    // SAFETY: só usado com estruturas C sem ponteiros obrigatórios nem referências.
    unsafe { std::mem::zeroed() }
}

/// `D3DKMT_NODEMETADATA`, compactada como no cabeçalho do Windows.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct NodeMetadata {
    /// Número do motor nos 16 bits de baixo; placa física nos de cima.
    ordinal_and_adapter: u32,
    engine_type: i32,
    name: [u16; 32],
    flags: u32,
    gpu_mmu: u8,
    io_mmu: u8,
}

/// As placas que o kernel gráfico conhece: (LUID, saídas de vídeo).
fn enum_adapters() -> Vec<(u64, u32)> {
    crate::compat::open_adapters()
        .into_iter()
        .map(|adapter| {
            // A enumeração abre cada placa: fecha aqui.
            let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: adapter.hAdapter }) };
            (luid_key(adapter.AdapterLuid), adapter.NumOfSources)
        })
        .collect()
}

// --- O que é fixo: placas, drivers, APIs -----------------------------------------------

#[derive(Clone, Debug, Default)]
struct Engine {
    ordinal: u32,
    name: String,
    kind: String,
    gpu_mmu: bool,
}

#[derive(Clone, Debug, Default)]
struct Adapter {
    luid: u64,
    name: String,
    /// "Placa e driver".
    info: Vec<Line>,
    /// "Chip e memória".
    chip: Vec<Line>,
    engines: Vec<Engine>,
    /// O que o processo auxiliar leu: (grupo, linha).
    probe: Vec<(String, Line)>,
    physical: u32,
    dedicated: u64,
    shared: u64,
    /// O quanto da memória dela o processador enxerga de uma vez.
    window: u64,
    software: bool,
    /// Só faz contas de inteligência artificial: não é placa de vídeo.
    npu: bool,
}

#[derive(Default)]
struct Static {
    adapters: Vec<Adapter>,
    /// (grupo, linha).
    system: Vec<(String, Line)>,
}

struct State {
    data: Option<Arc<Static>>,
    loading: bool,
    /// Pediram de novo enquanto lia: o que chegar já nasce velho.
    again: bool,
}

static STATE: Mutex<State> = Mutex::new(State { data: None, loading: false, again: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Esquece o que foi lido: a próxima leitura da seção começa tudo de novo
/// (F5, ou depois de trocar de driver).
pub fn invalidate() {
    let mut state = state();
    if state.loading {
        state.again = true;
    } else {
        state.data = None;
    }
}

/// O registro do driver de cada placa (a chave da classe "Adaptadores de vídeo").
#[derive(Default)]
struct ClassInfo {
    values: Vec<(String, u32, Vec<u8>)>,
}

impl ClassInfo {
    fn text(&self, name: &str) -> String {
        self.values.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(name)).map_or(String::new(), |(_, kind, data)| reg_text(*kind, data))
    }

    fn list(&self, name: &str) -> Vec<String> {
        self.values.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(name)).map_or(Vec::new(), |(_, kind, data)| reg_list(*kind, data))
    }
}

/// Acha a chave do driver da placa pelo fabricante e pelo dispositivo: entre os adaptadores de
/// vídeo e, para as NPUs, entre os aceleradores de computação.
fn class_info(vendor: u32, device: u32) -> Option<ClassInfo> {
    let wanted = format!("ven_{vendor:04x}&dev_{device:04x}");
    ["{4d36e968-e325-11ce-bfc1-08002be10318}", "{f01a9d53-3ff6-48d2-9f97-c8a7004be10c}"].iter().find_map(|class| {
        let class = format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{class}");
        let list = Key::open(HKEY_LOCAL_MACHINE, &class, KEY_WOW64_64KEY)?;
        list.subkeys().into_iter().filter(|name| name.len() == 4 && name.chars().all(|c| c.is_ascii_digit())).find_map(|name| {
            let key = Key::open(HKEY_LOCAL_MACHINE, &format!("{class}\\{name}"), KEY_WOW64_64KEY)?;
            let info = ClassInfo { values: key.values() };
            info.text("MatchingDeviceId").to_lowercase().contains(&wanted).then_some(info)
        })
    })
}

/// O tipo diz "só computação" (bit 11). As da NVIDIA que se apresentam assim são placas de vídeo
/// de servidor, sem saída; de quem mais faz isso, é a NPU.
fn is_npu(kind: u32, vendor: u32) -> bool {
    kind & (1 << 11) != 0 && kind & 1 << 2 == 0 && vendor != crate::gpuvendor::NVIDIA
}

/// A versão e a biblioteca de um driver Vulkan, lidas do manifesto dele.
fn vulkan_manifest(path: &str) -> (String, String) {
    let text = std::fs::read_to_string(expand(path)).unwrap_or_default();
    (json_field(&text, "api_version"), json_field(&text, "library_path"))
}

/// O que o kernel gráfico e o registro dizem de uma placa.
fn read_adapter(luid: u64, sources: u32) -> Adapter {
    let mut a = Adapter { luid, physical: 1, ..Default::default() };
    let Some(k) = Kmt::open(luid) else {
        a.name = format!("Placa {luid:X}");
        return a;
    };
    let info = &mut a.info;
    let node = device_node(&k);

    let mut registry: D3DKMT_ADAPTERREGISTRYINFO = zeroed();
    let has_registry = k.query(KMTQAITYPE_ADAPTERREGISTRYINFO, &mut registry);
    if has_registry {
        a.name = wtext(&registry.AdapterString);
    }
    let mut description: Box<D3DKMT_DRIVER_DESCRIPTION> = Box::new(zeroed());
    if k.query(KMTQAITYPE_DRIVER_DESCRIPTION, description.as_mut()) {
        let text = wtext(&description.DriverDescription);
        if a.name.is_empty() {
            a.name = text;
        } else if !text.is_empty() && text != a.name {
            info.push(line("Descrição do driver", text, ""));
        }
    }

    // Tipo: bits de D3DKMT_ADAPTERTYPE.
    let mut kind = 0u32;
    let has_kind = k.query(KMTQAITYPE_ADAPTERTYPE, &mut kind);
    let bit = |n: u32| has_kind && kind & (1 << n) != 0;
    a.software = bit(2);
    let mut roles = Vec::new();
    if bit(0) {
        roles.push("desenho");
    }
    if bit(1) {
        roles.push("vídeo (tem saídas)");
    }
    if bit(11) {
        roles.push("só computação");
    }
    let mut notes = Vec::new();
    for (n, text) in [
        (4, "dedicada num par híbrido (notebook)"),
        (5, "integrada num par híbrido (notebook)"),
        (6, "monitor indireto (sem fio, USB, virtual)"),
        (7, "paravirtualizada (GPU de máquina virtual)"),
        (10, "removível"),
        (13, "desliga sozinha quando ociosa"),
    ] {
        if bit(n) {
            notes.push(text);
        }
    }
    if a.software {
        notes.insert(0, "desenho por software, na CPU");
    }
    if !(roles.is_empty() && notes.is_empty()) {
        info.push(line("Função", roles.join(", "), notes.join(", ")));
    }

    let mut count = D3DKMT_PHYSICAL_ADAPTER_COUNT::default();
    if k.query(KMTQAITYPE_PHYSICALADAPTERCOUNT, &mut count) && count.Count > 0 {
        a.physical = count.Count.min(8);
        if count.Count > 1 {
            info.push(line("Placas físicas ligadas", count.Count.to_string(), "um adaptador lógico sobre várias placas (SLI, CrossFire)"));
        }
    }

    // Identificação no barramento.
    let mut ids = D3DKMT_QUERY_DEVICE_IDS::default();
    let has_ids = k.query(KMTQAITYPE_PHYSICALADAPTERDEVICEIDS, &mut ids);
    let device = ids.DeviceIds;
    a.npu = has_kind && is_npu(kind, device.VendorID);
    if has_ids && device.VendorID != 0 {
        info.push(line("Fabricante", vendor(device.VendorID), ""));
        info.push(line(
            "Identificação (PCI)",
            format!("VEN_{:04X}&DEV_{:04X}&SUBSYS_{:04X}{:04X}&REV_{:02X}", device.VendorID, device.DeviceID, device.SubSystemID, device.SubVendorID, device.RevisionID),
            "",
        ));
        let maker = Some(crate::gpuchips::board_maker(device.SubVendorID)).filter(|name| !name.is_empty()).unwrap_or(vendor_name(device.SubVendorID));
        if device.SubVendorID != 0 {
            info.push(line("Fabricante da placa", if maker.is_empty() { format!("0x{:04X}", device.SubVendorID) } else { format!("{maker} (0x{:04X})", device.SubVendorID) }, "quem a montou, ou montou o computador"));
        }
        if let Some(chip) = crate::gpuchips::find(device.VendorID, device.DeviceID) {
            a.chip = chip_lines(chip);
        }
    }
    let mut address = D3DKMT_ADAPTERADDRESS::default();
    if !a.software && k.query(KMTQAITYPE_ADAPTERADDRESS, &mut address) && on_pci(&address) {
        info.push(line("Endereço PCI", format!("barramento {}, dispositivo {}, função {}", address.BusNumber, address.DeviceNumber, address.FunctionNumber), ""));
    }
    // Só leituras do que o Windows anotou: nada disto acorda a placa.
    if let Some(node) = node {
        let [now, most] = node.pci_link();
        if let Some((value, detail)) = most {
            let now = now.map_or(String::new(), |(now, _)| format!("; ao ligar, negociou {now}"));
            info.push(line("Conexão PCI Express", value, format!("{detail}{now}")));
        }
        if let Some(window) = node.largest_memory().filter(|_| a.physical == 1) {
            a.window = window;
        }
    }
    if has_registry {
        for (label, text) in [("Chip", wtext(&registry.ChipType)), ("Conversor (DAC)", wtext(&registry.DacType)), ("BIOS de vídeo", wtext(&registry.BiosString))] {
            if !text.is_empty() {
                info.push(line(label, text, ""));
            }
        }
    }

    // Memória que o kernel gráfico administra.
    let mut segments = D3DKMT_SEGMENTSIZEINFO::default();
    if k.query(KMTQAITYPE_GETSEGMENTSIZE, &mut segments) {
        a.dedicated = segments.DedicatedVideoMemorySize;
        a.shared = segments.SharedSystemMemorySize;
        if a.npu {
            // Uma NPU raramente tem memória própria, e dizer "0 MB de vídeo" não diz nada.
            if segments.DedicatedVideoMemorySize > 0 {
                info.push(line("Memória dedicada", size(segments.DedicatedVideoMemorySize), ""));
            }
        } else {
            info.push(line("Memória de vídeo dedicada", size(segments.DedicatedVideoMemorySize), "na própria placa (VRAM)"));
        }
        if segments.DedicatedSystemMemorySize > 0 {
            info.push(line("Memória do sistema reservada", size(segments.DedicatedSystemMemorySize), "RAM separada para a placa na partida"));
        }
        info.push(line("Memória compartilhada", size(segments.SharedSystemMemorySize), if a.npu { "RAM que a NPU pode usar quando precisar" } else { "RAM que a placa pode usar quando precisar" }));
        // Numa dedicada, a janela comum é de 256 MB; a inteira é o Resizable BAR.
        if a.window > 0 && a.dedicated >= 1 << 30 {
            let whole = a.window >= a.dedicated / 8 * 7;
            info.push(line("Resizable BAR", if whole { "Ligado" } else { "Desligado" }, format!("o processador enxerga {} da memória de vídeo de uma vez", size(a.window.min(a.dedicated)))));
        }
    }

    // Driver.
    let class = if has_ids && device.VendorID != 0 { class_info(device.VendorID, device.DeviceID) } else { None };
    let mut version = D3DKMT_KMD_DRIVER_VERSION::default();
    let driver_version = if k.query(KMTQAITYPE_KMD_DRIVER_VERSION, &mut version) && version.DriverVersion != 0 {
        quad_version(version.DriverVersion as u64)
    } else {
        class.as_ref().map_or(String::new(), |c| c.text("DriverVersion"))
    };
    let mut driver_notes = Vec::new();
    if let Some(class) = &class {
        for (label, name) in [("data", "DriverDate"), ("fornecedor", "ProviderName")] {
            let value = class.text(name);
            if !value.is_empty() {
                driver_notes.push(format!("{label} {value}"));
            }
        }
    }
    if !driver_version.is_empty() {
        info.push(line("Versão do driver", driver_version, driver_notes.join(", ")));
    }
    let mut wddm = 0i32;
    if k.query(KMTQAITYPE_DRIVERVERSION, &mut wddm) && wddm > 0 {
        info.push(line("Modelo de driver", format!("WDDM {}.{}", wddm / 1000, wddm % 1000 / 100), ""));
    }
    if let Some(class) = &class {
        let inf = class.text("InfPath");
        if !inf.is_empty() {
            let path = format!("{}\\INF\\{inf}", std::env::var("SystemRoot").unwrap_or_default());
            info.push(file_line("Arquivo INF", inf, class.text("InfSection"), &path));
            info.extend(signature(&path));
        }
    }
    let mut caps = 0u32;
    if k.query(KMTQAITYPE_WDDM_2_7_CAPS, &mut caps) {
        let (supported, enabled, by_default) = (caps & 1 != 0, caps & 2 != 0, caps & 4 != 0);
        let value = match (supported, enabled) {
            (false, _) => "Não suportado",
            (true, true) => "Ligado",
            (true, false) => "Desligado",
        };
        let detail = if supported { format!("o driver o suporta{}", if by_default { "; ligado por padrão" } else { "" }) } else { String::new() };
        info.push(line("Agendamento de GPU por hardware", value, detail));
    }

    // Drivers de modo usuário: o que cada versão do Direct3D carrega.
    for (version, label) in [(0, "Driver Direct3D 9"), (1, "Driver Direct3D 10"), (2, "Driver Direct3D 11"), (3, "Driver Direct3D 12")] {
        let mut file: D3DKMT_UMDFILENAMEINFO = zeroed();
        file.Version = KMTUMDVERSION(version);
        if k.query(KMTQAITYPE_UMDRIVERNAME, &mut file) {
            let name = wtext(&file.UmdFileName);
            if !name.is_empty() {
                let path = find_dll(&name);
                let detail = if path.is_empty() { String::new() } else { crate::process::file_info(&path).version };
                info.push(file_line(label, name, detail, &path));
            }
        }
    }
    let mut opengl: D3DKMT_OPENGLINFO = zeroed();
    if k.query(KMTQAITYPE_UMOPENGLINFO, &mut opengl) {
        let name = wtext(&opengl.UmdOpenGlIcdFileName);
        if !name.is_empty() {
            let path = find_dll(&name);
            info.push(file_line("Driver OpenGL (ICD)", name, format!("versão de interface {}", opengl.Version), &path));
        }
    }
    if let Some(class) = &class {
        for manifest in class.list("VulkanDriverName") {
            let (api, library) = vulkan_manifest(&manifest);
            let path = expand(&manifest);
            let value = if api.is_empty() { manifest.clone() } else { format!("Vulkan {api}") };
            let detail = if library.is_empty() { path.clone() } else { format!("{library} — {path}") };
            info.push(file_line("Driver Vulkan", value, detail, &path));
        }
        for library in class.list("OpenCLDriverName") {
            let path = find_dll(&library);
            info.push(file_line("Driver OpenCL", library, "", &path));
        }
    }
    if sources > 0 {
        info.push(line("Saídas de vídeo", sources.to_string(), "quantos monitores a placa pode acionar ao mesmo tempo"));
    }
    if let Some(node) = node.filter(|node| owns(&node.id(), &a.name)) {
        info.extend(node.notes().into_iter().map(|(item, value, detail)| line(item, value, detail)));
    }
    info.push(line("LUID", format!("0x{:08X}_0x{:08X}", luid >> 32, luid as u32), "identifica a placa até a próxima partida"));

    // Motores.
    for ordinal in 0..64u32 {
        let mut meta = NodeMetadata { ordinal_and_adapter: ordinal, engine_type: 0, name: [0; 32], flags: 0, gpu_mmu: 0, io_mmu: 0 };
        if !k.query(KMTQAITYPE_NODEMETADATA, &mut meta) {
            break;
        }
        let name = meta.name;
        a.engines.push(Engine { ordinal, name: wtext(&name), kind: engine_type(meta.engine_type).to_string(), gpu_mmu: meta.gpu_mmu != 0 });
    }
    if a.name.is_empty() {
        a.name = format!("Placa {luid:X}");
    }
    a
}

/// O barramento PCI só tem 32 dispositivos de 8 funções: fora disso, a placa não está nele
/// (as virtuais respondem com o que havia na memória).
fn on_pci(address: &D3DKMT_ADAPTERADDRESS) -> bool {
    address.BusNumber != u32::MAX && address.DeviceNumber < 32 && address.FunctionNumber < 8
}

/// O que se sabe do projeto do chip.
fn chip_lines(chip: &crate::gpuchips::Chip) -> Vec<Line> {
    let mut out = vec![line("Codinome", chip.name, ""), line("Arquitetura", chip.architecture, ""), line("Processo de fabricação", chip.process, "")];
    out.retain(|known| !known.value.is_empty());
    if chip.area > 0 {
        out.push(line("Área do chip", format!("{} mm²", chip.area), ""));
    }
    if chip.transistors > 0 {
        let density = if chip.area > 0 { format!("{:.1} milhões por mm²", chip.transistors as f64 / chip.area as f64).replace('.', ",") } else { String::new() };
        out.push(line("Transistores", format!("{} milhões", thousands(chip.transistors as u64)), density));
    }
    if chip.year > 0 {
        out.push(line("Ano de lançamento", chip.year.to_string(), "da primeira placa com este chip"));
    }
    out
}

/// Quantas vezes o Windows reiniciou um driver de vídeo que travou, pelo registro de
/// eventos, e os relatórios que ele guardou. Os relatórios sozinhos não contam: o Windows 7
/// não os faz, e a limpeza de disco os apaga.
fn resets() -> Vec<Line> {
    let mut out = Vec::new();
    let since = crate::eventlog::since("System");
    if !since.is_empty()
        && let Some(events) = crate::eventlog::query("System", "*[System[Provider[@Name='Display'] and (EventID=4101)]]", 1000)
    {
        out.push(hangs(&events, &since));
    }
    let Ok(root) = std::env::var("SystemRoot") else { return out };
    let folder = format!("{root}\\LiveKernelReports\\WATCHDOG");
    let mut times: Vec<std::time::SystemTime> = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().to_lowercase().ends_with(".dmp"))
        .filter_map(|entry| entry.metadata().ok()?.modified().ok())
        .collect();
    times.sort();
    if let Some(last) = times.last().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()) {
        let at = crate::process::local_time((last.as_secs() as i64 + 11_644_473_600) * 10_000_000);
        out.push(line("Relatórios de travamento guardados", times.len().to_string(), format!("o último em {at}; em {folder}")));
    }
    out
}

/// Os travamentos anotados, por driver: num notebook de duas placas, qual delas.
fn hangs(events: &[crate::eventlog::Event], since: &str) -> Line {
    const NAME: &str = "Travamentos da GPU registrados";
    let Some(last) = events.iter().max_by_key(|event| event.time) else { return line(NAME, "Nenhum", format!("o registro do Windows vem desde {since}")) };
    let mut drivers: Vec<(&str, usize)> = Vec::new();
    for event in events {
        let name = event.data.first().map_or("", |(_, value)| value.trim());
        match drivers.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => drivers.push((name, 1)),
        }
    }
    let list: Vec<String> = drivers.iter().filter(|(name, _)| !name.is_empty()).map(|(name, count)| if drivers.len() > 1 { format!("{name}: {count}") } else { name.to_string() }).collect();
    let about = format!("o driver parou de responder e o Windows o reiniciou; o último em {}; o registro vem desde {since}", last.when());
    line(NAME, events.len().to_string(), if list.is_empty() { about } else { format!("{} · {about}", list.join(", ")) })
}

/// Quem assinou o driver: a Microsoft, depois dos testes dela, ou só o fabricante. Pelo
/// catálogo do arquivo INF, sem percorrer os drivers do computador inteiro.
fn signature(inf: &str) -> Option<Line> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{SP_INF_SIGNER_INFO_V2_W, SetupVerifyInfFileW};
    use windows::Win32::Foundation::GetLastError;
    use windows::core::PCWSTR;
    // O fabricante assinou, e o Windows confia nele ou não: sem o certificado da Microsoft.
    const TRUSTED: u32 = 0xE000_0241;
    const NOT_ESTABLISHED: u32 = 0xE000_0242;
    let path: Vec<u16> = inf.encode_utf16().chain([0]).collect();
    let mut info = SP_INF_SIGNER_INFO_V2_W { cbSize: size_of::<SP_INF_SIGNER_INFO_V2_W>() as u32, ..Default::default() };
    let code = if unsafe { SetupVerifyInfFileW(PCWSTR(path.as_ptr()), None, &mut info) }.as_bool() { 0 } else { unsafe { GetLastError() }.0 };
    // Em 32 bits a estrutura é compactada: o nome sai dela por cópia.
    let name = info.DigitalSigner;
    let signer = wtext(&name);
    let value = match code {
        0 if signer.is_empty() => return None,
        0 if signer.starts_with("Microsoft Windows") => "Da Microsoft",
        0 | TRUSTED => "Do fabricante",
        NOT_ESTABLISHED => "Do fabricante, sem confiança do Windows",
        // Sem catálogo ou com o arquivo trocado; outro erro não diz nada do driver.
        0xE000_022F | 0xE000_023F | 0xE000_024B | 0x800B_0100 | 0x8009_6010 => "Sem assinatura válida",
        _ => return None,
    };
    Some(line("Assinatura do driver", value, signer))
}

const PREFERENCES: &str = "Preferência de GPU por programa — Configurações ▸ Sistema ▸ Tela ▸ Elementos gráficos";

/// A cor avançada de um monitor. O gerenciamento de cor do Windows 11 também a liga, sem
/// que a tela esteja em HDR.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Color {
    On,
    /// Cores certas numa tela comum.
    Managed,
    /// Pedida nas Configurações, e não valendo.
    Waiting,
    Off,
    /// O Windows não deixa.
    Blocked,
    Unsupported,
}

impl Color {
    fn text(self) -> &'static str {
        match self {
            Color::On => "Ligada",
            Color::Managed => "Gerenciamento de cor (SDR)",
            Color::Waiting | Color::Off => "Suportada, desligada",
            Color::Blocked => "Impedida pelo Windows",
            Color::Unsupported => "Não suportada",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Color::Managed => "o Windows acerta as cores, e a tela não está em HDR",
            Color::Waiting => "está ligada nas Configurações, mas sem efeito agora",
            _ => "",
        }
    }
}

/// `first`: suportada (bit 0), ligada (1), só com mais cores (2), impedida (3). `second`, do
/// Windows 11 24H2: os bits novos e o modo de agora (0 = SDR, 1 = mais cores, 2 = HDR).
fn color_state(first: u32, second: Option<(u32, u32)>) -> Color {
    let bit = |flags: u32, at: u32| flags >> at & 1 != 0;
    match second {
        Some((_, 2)) => Color::On,
        Some((_, 1)) => Color::Managed,
        Some((flags, 0)) if !bit(flags, 4) => Color::Unsupported,
        Some((flags, 0)) if bit(flags, 3) => Color::Blocked,
        Some((flags, 0)) => if bit(flags, 5) { Color::Waiting } else { Color::Off },
        _ if bit(first, 1) => if bit(first, 2) { Color::Managed } else { Color::On },
        _ if bit(first, 3) => Color::Blocked,
        _ if bit(first, 0) => Color::Off,
        _ => Color::Unsupported,
    }
}

/// O que o sistema tem de DirectX, Vulkan, OpenCL e OpenGL, e as preferências.
fn read_system(probe: Vec<(String, Line)>) -> Vec<(String, Line)> {
    const DIRECTX: &str = "DirectX no sistema";
    let mut out: Vec<(String, Line)> = Vec::new();
    let mut add = |group: &str, l: Line| out.push((group.to_string(), l));

    // As bibliotecas do DirectX instaladas.
    for name in ["dxgi.dll", "d3d12.dll", "D3D12Core.dll", "d3d11.dll", "d3d10.dll", "d3d9.dll", "dxcore.dll", "d3dcompiler_47.dll", "dxil.dll", "DirectML.dll", "dcomp.dll"] {
        let path = system32(name);
        if std::path::Path::new(&path).is_file() {
            let info = crate::process::file_info(&path);
            add(DIRECTX, file_line(name, info.version, info.description, &path));
        }
    }
    for (group, l) in probe {
        add(&group, l);
    }
    let graphics = "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers";
    let schedule = match reg_value(HKEY_LOCAL_MACHINE, graphics, "HwSchMode").as_str() {
        "2" => "Ligado",
        "1" => "Desligado",
        _ => "Padrão do driver",
    };
    add(DIRECTX, line("Agendamento de GPU por hardware (configuração)", schedule, "Configurações ▸ Sistema ▸ Tela ▸ Elementos gráficos; vale depois de reiniciar"));
    let level = reg_value(HKEY_LOCAL_MACHINE, graphics, "TdrLevel");
    let delay = reg_value(HKEY_LOCAL_MACHINE, graphics, "TdrDelay");
    let tdr = match level.as_str() {
        "0" => "Desligada (a tela congela em vez de reiniciar o driver)".to_string(),
        "1" => "Só trava o sistema (tela azul)".to_string(),
        "2" => "Reinicia o driver (sem a espera padrão)".to_string(),
        _ => "Reinicia o driver (padrão)".to_string(),
    };
    add(DIRECTX, line("Recuperação de travamento da GPU (TDR)", tdr, format!("espera de {} s antes de agir", if delay.is_empty() { "2".to_string() } else { delay })));
    for l in resets() {
        add(DIRECTX, l);
    }
    // Ajuste de quem tentou curar tela piscando, e que costuma ficar esquecido.
    if reg_value(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\Dwm", "OverlayTestMode") == "5" {
        add(DIRECTX, line("Planos de sobreposição (MPO)", "Desligados no registro", "OverlayTestMode = 5: jogos em janela e vídeos passam a gastar mais"));
    }
    let user = settings_map(&reg_value(HKEY_CURRENT_USER, "Software\\Microsoft\\DirectX\\UserGpuPreferences", "DirectXUserGlobalSettings"));
    let choice = |key: &str| match user.get(key).map(String::as_str) {
        Some("1") => "Ligado",
        Some("0") => "Desligado",
        _ => "Padrão do Windows",
    };
    add(DIRECTX, line("Otimizações para jogos em janela", choice("SwapEffectUpgradeEnable"), "troca o modo de apresentação dos jogos DirectX 10/11 em janela por um mais rápido"));
    add(DIRECTX, line("Taxa de atualização variável", choice("VRROptimizeEnable"), "G-SYNC/FreeSync também em jogos que não pedem"));
    add(DIRECTX, line("HDR automático", choice("AutoHDREnable"), "converte jogos SDR para HDR"));
    let game_mode = match reg_value(HKEY_CURRENT_USER, "Software\\Microsoft\\GameBar", "AutoGameModeEnabled").as_str() {
        "0" => "Desligado",
        _ => "Ligado",
    };
    add(DIRECTX, line("Modo de jogo", game_mode, "prioriza o jogo em primeiro plano"));
    let legacy = reg_value(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\DirectX", "Version");
    if !legacy.is_empty() {
        add(DIRECTX, line("Versão do DirectX (registro)", legacy, "número antigo, que o Windows não atualiza desde o DirectX 9"));
    }

    // Preferência de GPU por programa.
    if let Some(key) = Key::open(HKEY_CURRENT_USER, "Software\\Microsoft\\DirectX\\UserGpuPreferences", KEY_WOW64_64KEY) {
        let mut programs: Vec<(String, String)> = key
            .values()
            .into_iter()
            .filter(|(name, _, _)| !name.eq_ignore_ascii_case("DirectXUserGlobalSettings"))
            .map(|(name, kind, data)| (name, reg_text(kind, &data)))
            .collect();
        programs.sort_by_key(|(path, _)| path.to_lowercase());
        for (path, text) in programs {
            let map = settings_map(&text);
            let value = match map.get("GpuPreference").map(String::as_str) {
                Some("1") => "Economia de energia",
                Some("2") => "Alto desempenho",
                Some("0") => "Deixar o Windows decidir",
                _ => "Padrão",
            };
            let name = path.rsplit(['\\', '!']).next().unwrap_or(&path).to_string();
            let file = if std::path::Path::new(&path).is_file() { path.clone() } else { String::new() };
            add(PREFERENCES, file_line(name, value, path.clone(), &file));
        }
    }

    // Vulkan.
    const VULKAN: &str = "Vulkan";
    let loader = system32("vulkan-1.dll");
    if std::path::Path::new(&loader).is_file() {
        add(VULKAN, file_line("Carregador (vulkan-1.dll)", crate::process::file_info(&loader).version, "", &loader));
    }
    for (view, bits) in [(KEY_WOW64_64KEY, ""), (KEY_WOW64_32KEY, " (32 bits)")] {
        for (folder, label) in [("Drivers", "Driver"), ("ImplicitLayers", "Camada implícita"), ("ExplicitLayers", "Camada explícita")] {
            let Some(key) = Key::open(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\Khronos\\Vulkan\\{folder}"), view) else { continue };
            for (path, kind, data) in key.values() {
                // O valor 0 quer dizer ligado.
                let enabled = kind != 4 || data.first().copied().unwrap_or(0) == 0;
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let (name, version) = if folder == "Drivers" {
                    (std::path::Path::new(&path).file_stem().map_or(path.clone(), |s| s.to_string_lossy().into_owned()), json_field(&text, "api_version"))
                } else {
                    (json_field(&text, "name"), json_field(&text, "description"))
                };
                let state = if enabled { "" } else { " (desligada)" };
                add(VULKAN, file_line(format!("{label}{bits}: {name}{state}"), version, path.clone(), &path));
            }
        }
    }
    // As camadas que cada usuário instala (sobreposições de jogos, gravadores…).
    for (folder, label) in [("ImplicitLayers", "Camada implícita (usuário)"), ("ExplicitLayers", "Camada explícita (usuário)")] {
        let Some(key) = Key::open(HKEY_CURRENT_USER, &format!("SOFTWARE\\Khronos\\Vulkan\\{folder}"), KEY_WOW64_64KEY) else { continue };
        for (path, kind, data) in key.values() {
            let state = if kind != 4 || data.first().copied().unwrap_or(0) == 0 { "" } else { " (desligada)" };
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            add(VULKAN, file_line(format!("{label}: {}{state}", json_field(&text, "name")), json_field(&text, "description"), path.clone(), &path));
        }
    }

    // OpenCL.
    const OPENCL: &str = "OpenCL";
    let loader = system32("OpenCL.dll");
    if std::path::Path::new(&loader).is_file() {
        add(OPENCL, file_line("Carregador (OpenCL.dll)", crate::process::file_info(&loader).version, "", &loader));
    }
    for (view, bits) in [(KEY_WOW64_64KEY, ""), (KEY_WOW64_32KEY, " (32 bits)")] {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, "SOFTWARE\\Khronos\\OpenCL\\Vendors", view) else { continue };
        for (library, _, _) in key.values() {
            let path = find_dll(&library);
            let info = crate::process::file_info(&path);
            add(OPENCL, file_line(format!("Plataforma{bits}: {}", library.rsplit('\\').next().unwrap_or(&library)), info.version, info.description, &path));
        }
    }

    // Os codificadores de vídeo que os programas de gravação acham.
    const TRANSFORMS: &str = "SOFTWARE\\Classes\\MediaFoundation\\Transforms";
    if let Some(key) = Key::open(HKEY_LOCAL_MACHINE, &format!("{TRANSFORMS}\\Categories\\{{f79eac7d-e545-4387-bdee-d647d7bde42a}}"), KEY_WOW64_64KEY) {
        let mut names: Vec<String> = key.subkeys().into_iter().map(|id| reg_value(HKEY_LOCAL_MACHINE, &format!("{TRANSFORMS}\\{id}"), "")).filter(|name| !name.is_empty()).collect();
        names.sort();
        names.dedup();
        for name in names {
            let hardware = ["NVIDIA", "Intel", "AMD", "Qualcomm"].iter().any(|maker| name.contains(maker));
            add("Codificadores de vídeo", line(name, if hardware { "Hardware" } else { "Software" }, if hardware { "na placa de vídeo" } else { "no processador" }));
        }
    }

    // OpenGL.
    let opengl = system32("opengl32.dll");
    if std::path::Path::new(&opengl).is_file() {
        add("OpenGL", file_line("opengl32.dll", crate::process::file_info(&opengl).version, "os drivers OpenGL de cada placa estão no grupo dela", &opengl));
    }
    out
}

/// O resultado do processo auxiliar, já separado.
#[derive(Default)]
struct Probe {
    names: Vec<(u64, String)>,
    rows: Vec<(u64, String, Line)>,
    system: Vec<(String, Line)>,
    /// Placas que o Direct3D 12 diz terem memória unificada (integradas).
    unified: HashSet<u64>,
    errors: Vec<String>,
}

fn parse_probe(text: &str) -> Probe {
    let mut probe = Probe::default();
    for raw in text.lines() {
        let fields: Vec<&str> = raw.split('\t').collect();
        let field = |i: usize| fields.get(i).copied().unwrap_or("").to_string();
        let luid = || u64::from_str_radix(fields.get(1).copied().unwrap_or(""), 16).ok();
        match fields.first().copied() {
            Some("N") => {
                if let Some(luid) = luid() {
                    probe.names.push((luid, field(2)));
                }
            }
            Some("R") => {
                if let Some(luid) = luid() {
                    probe.rows.push((luid, field(2), line(field(3), field(4), field(5))));
                }
            }
            Some("U") => {
                if let Some(luid) = luid() {
                    probe.unified.insert(luid);
                }
            }
            Some("S") => probe.system.push((field(1), line(field(2), field(3), field(4)))),
            Some("E") => probe.errors.push(field(1)),
            _ => {}
        }
    }
    probe
}

/// Roda o processo auxiliar e devolve o que ele escreveu. Desiste em 20 s
/// (um driver travado não segura a seção).
fn run_probe() -> Result<String, String> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut child = std::process::Command::new(exe)
        .args([PROBE_FLAG].into_iter().chain(ask_monitors().then_some(MONITORS_FLAG)))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| format!("o processo auxiliar não iniciou: {error}"))?;
    let mut stdout = child.stdout.take().ok_or("sem saída do processo auxiliar")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let start = Instant::now();
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed().as_secs() < 20 => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    let text = reader.join().unwrap_or_default();
    if timed_out && text.is_empty() {
        return Err("o driver não respondeu em 20 segundos".to_string());
    }
    Ok(text)
}

/// Lê tudo o que é fixo (numa thread à parte).
fn gather() -> Static {
    let (probe, probe_error) = match run_probe() {
        Ok(text) => (parse_probe(&text), None),
        Err(error) => (Probe::default(), Some(error)),
    };
    let mut adapters: Vec<Adapter> = enum_adapters().into_iter().map(|(luid, sources)| read_adapter(luid, sources)).collect();
    // Placas que só o DXGI viu (não devia acontecer, mas não somem por isso).
    for (luid, name) in &probe.names {
        if !adapters.iter().any(|a| a.luid == *luid) {
            adapters.push(Adapter { luid: *luid, name: name.clone(), physical: 1, ..Default::default() });
        }
    }
    for adapter in &mut adapters {
        // O nome do DXGI é o que o Gerenciador de Dispositivos mostra.
        if let Some((_, name)) = probe.names.iter().find(|(luid, _)| *luid == adapter.luid)
            && !name.is_empty()
        {
            adapter.name = name.clone();
        }
        adapter.probe = probe.rows.iter().filter(|(luid, _, _)| *luid == adapter.luid).map(|(_, group, l)| (group.clone(), l.clone())).collect();
        // Integrada ou dedicada: a memória unificada do Direct3D 12 decide;
        // sem ela, a memória dedicada (integradas reservam pouca).
        if adapter.npu {
            adapter.info.insert(0, line("Tipo", "Acelerador de inteligência artificial (NPU)", ""));
        } else if !adapter.software && adapter.dedicated > 0 {
            let integrated = probe.unified.contains(&adapter.luid) || adapter.dedicated < 512 << 20;
            let kind = if integrated { "Integrada (usa a memória do sistema)" } else { "Dedicada (memória própria)" };
            adapter.info.insert(0, line("Tipo", kind, ""));
        } else if adapter.software {
            adapter.info.insert(0, line("Tipo", "Software", "o Windows desenha na CPU quando não há driver de vídeo"));
        }
    }
    // A NPU depois das placas de vídeo, e a de software do Windows no fim.
    adapters.sort_by_key(|a| (a.software, a.npu));
    let mut system = probe.system;
    if let Some(error) = probe_error {
        system.push(("DirectX no sistema".to_string(), line("Consulta ao Direct3D", "Falhou", error)));
    }
    for error in probe.errors {
        system.push(("DirectX no sistema".to_string(), line("Consulta ao Direct3D", "Aviso", error)));
    }
    Static { adapters, system: read_system(system) }
}

// --- Medidor leve: uso, memória e temperatura de cada placa -------------------------

/// Os motores de um mesmo tipo numa placa (3D, cópia, vídeo…): o uso é o do
/// mais ocupado deles, como no Gerenciador de Tarefas.
pub struct EngineGroup {
    pub name: String,
    pub usage: f32,
    pub hist: History,
}

/// Uma placa de vídeo medida a cada tique, pelo kernel gráfico (D3DKMT): não
/// depende dos contadores de desempenho e custa umas poucas chamadas ao kernel.
pub struct GpuLive {
    pub luid: u64,
    pub name: String,
    /// Uso da placa (o motor mais ocupado), em %.
    pub usage: f32,
    pub engines: Vec<EngineGroup>,
    /// Memória dedicada e compartilhada em uso e os limites, em bytes.
    pub dedicated: u64,
    pub dedicated_limit: u64,
    pub shared: u64,
    pub shared_limit: u64,
    /// Integrada: quase não tem memória própria e usa a do sistema.
    pub integrated: bool,
    /// Só faz contas de inteligência artificial (`Meter::npus`).
    pub npu: bool,
    /// O fabricante (PCI) e o barramento, para achar a placa nas bibliotecas
    /// dos fabricantes.
    pub vendor_id: u32,
    pub bus: Option<u32>,
    /// O lugar inteiro dela no PCI: barramento, dispositivo e função.
    place: Option<[u32; 3]>,
    /// O que a biblioteca do fabricante diz dela (NVAPI, ADL, IGCL).
    pub vendor: Option<crate::gpuvendor::Sensors>,
    /// Quando a placa foi vista, e quando a biblioteca respondeu pela última vez.
    born: Instant,
    asked: Option<Instant>,
    /// Desligada para economizar energia (a dedicada de um notebook): nada é
    /// perguntado a ela, e o que se sabia dos sensores já não vale.
    pub asleep: bool,
    /// O dispositivo dela no Windows, que diz se está ligada.
    node: Option<crate::disks::Node>,
    /// O clock do motor 3D, em MHz, e a tensão dele, em volts, pelo Windows.
    pub clock: Option<f32>,
    pub voltage: Option<f32>,
    /// O motor 3D, enquanto o driver informar o clock dele.
    clocked: Option<u32>,
    three: u32,
    /// Sensores (0 = não informado): °C, % do limite de energia, RPM. Do
    /// Windows; sem ele, a temperatura e a ventoinha vêm do fabricante.
    pub temperature: f32,
    pub power: f32,
    pub fan: u32,
    /// As temperaturas de alerta e máxima que o driver informa.
    pub warning: Option<f32>,
    pub maximum: Option<f32>,
    pub usage_hist: History,
    /// Memória dedicada e compartilhada, em % dos limites.
    pub dedicated_hist: History,
    pub shared_hist: History,
    pub temperature_hist: History,
    kmt: Option<Kmt>,
    /// Cada motor: (grupo em `engines`, tempo de uso acumulado na leitura anterior).
    nodes: Vec<(usize, i64)>,
    segments: u32,
}

impl GpuLive {
    /// O lugar dela no PCI, que não muda enquanto o computador está ligado.
    pub fn place(&self) -> Option<[u32; 3]> {
        self.place
    }

    /// O que identifica a placa de uma partida para outra: o nome e o barramento.
    pub fn key(&self) -> String {
        match self.bus {
            Some(bus) => format!("gpu|{}|{bus}", self.name),
            None => format!("gpu|{}", self.name),
        }
    }

    fn open(luid: u64) -> Option<Self> {
        let k = Kmt::open(luid)?;
        // A placa de software do Windows (desenho na CPU) não entra.
        let mut kind = 0u32;
        let has_kind = k.query(KMTQAITYPE_ADAPTERTYPE, &mut kind);
        if has_kind && kind & (1 << 2) != 0 {
            return None;
        }
        let mut stats: D3DKMT_QUERYSTATISTICS = zeroed();
        stats.Type = D3DKMT_QUERYSTATISTICS_ADAPTER;
        stats.AdapterLuid = luid_of(luid);
        if unsafe { D3DKMTQueryStatistics(&stats) }.is_err() {
            return None;
        }
        let info = unsafe { stats.QueryResult.AdapterInformation };
        // Placas só de saída de vídeo (monitores indiretos) não têm motores.
        if info.NodeCount == 0 {
            return None;
        }
        let mut registry: D3DKMT_ADAPTERREGISTRYINFO = zeroed();
        let mut name = if k.query(KMTQAITYPE_ADAPTERREGISTRYINFO, &mut registry) { wtext(&registry.AdapterString) } else { String::new() };
        if name.is_empty() {
            let mut description: Box<D3DKMT_DRIVER_DESCRIPTION> = Box::new(zeroed());
            if k.query(KMTQAITYPE_DRIVER_DESCRIPTION, description.as_mut()) {
                name = wtext(&description.DriverDescription);
            }
        }
        if name.is_empty() {
            name = format!("Placa {luid:X}");
        }
        let mut ids = D3DKMT_QUERY_DEVICE_IDS::default();
        let vendor_id = if k.query(KMTQAITYPE_PHYSICALADAPTERDEVICEIDS, &mut ids) { ids.DeviceIds.VendorID } else { 0 };
        let mut address = D3DKMT_ADAPTERADDRESS::default();
        let place = (k.query(KMTQAITYPE_ADAPTERADDRESS, &mut address) && address.BusNumber != u32::MAX).then_some([address.BusNumber, address.DeviceNumber, address.FunctionNumber]);
        let bus = place.map(|[bus, ..]| bus);
        let mut engines: Vec<EngineGroup> = Vec::new();
        let mut nodes = Vec::new();
        for ordinal in 0..info.NodeCount.min(64) {
            let mut meta = NodeMetadata { ordinal_and_adapter: ordinal, engine_type: 0, name: [0; 32], flags: 0, gpu_mmu: 0, io_mmu: 0 };
            let group = if k.query(KMTQAITYPE_NODEMETADATA, &mut meta) {
                let raw = meta.name;
                engine_group(&wtext(&raw), meta.engine_type)
            } else {
                "Outro".to_string()
            };
            let index = engines.iter().position(|e| e.name == group).unwrap_or_else(|| {
                engines.push(EngineGroup { name: group, usage: 0.0, hist: History::new() });
                engines.len() - 1
            });
            nodes.push((index, -1));
        }
        // O 3D primeiro, depois na ordem em que o driver declarou.
        let order: Vec<usize> = {
            let mut order: Vec<usize> = (0..engines.len()).collect();
            order.sort_by_key(|&i| engines[i].name != "3D");
            order
        };
        let mut sorted: Vec<EngineGroup> = Vec::with_capacity(engines.len());
        let mut remap = vec![0; engines.len()];
        let mut taken: Vec<Option<EngineGroup>> = engines.into_iter().map(Some).collect();
        for (new, old) in order.into_iter().enumerate() {
            remap[old] = new;
            sorted.extend(taken[old].take());
        }
        for node in &mut nodes {
            node.0 = remap[node.0];
        }
        let three = nodes.iter().position(|(group, _)| sorted.get(*group).is_some_and(|e| e.name == "3D")).unwrap_or(0) as u32;
        // Fixos: basta perguntar uma vez.
        let mut caps = D3DKMT_ADAPTER_PERFDATACAPS::default();
        let has_caps = k.query(KMTQAITYPE_ADAPTERPERFDATA_CAPS, &mut caps);
        let limit = |tenths: u32| Some(tenths as f32 / 10.0).filter(|celsius| has_caps && (50.0..=130.0).contains(celsius));
        let (warning, maximum) = (limit(caps.TemperatureWarning), limit(caps.TemperatureMax));
        let node = device_node(&k).filter(|node| owns(&node.id(), &name));
        Some(Self {
            luid,
            name,
            warning,
            maximum,
            usage: 0.0,
            engines: sorted,
            dedicated: 0,
            dedicated_limit: 0,
            shared: 0,
            shared_limit: 0,
            integrated: false,
            npu: has_kind && is_npu(kind, vendor_id),
            vendor_id,
            bus,
            place,
            vendor: None,
            born: Instant::now(),
            asked: None,
            asleep: false,
            node,
            clock: None,
            voltage: None,
            clocked: Some(three),
            three,
            temperature: 0.0,
            power: 0.0,
            fan: 0,
            usage_hist: History::new(),
            dedicated_hist: History::new(),
            shared_hist: History::new(),
            temperature_hist: History::new(),
            kmt: Some(k),
            nodes,
            segments: info.NbSegments.min(64),
        })
    }

    /// Lê tudo de novo. `elapsed`: tempo desde a leitura anterior, em 100 ns.
    fn read(&mut self, elapsed: Option<f64>) {
        let luid = luid_of(self.luid);
        // Uso: o tempo que cada motor passou ocupado desde a leitura anterior.
        for engine in &mut self.engines {
            engine.usage = 0.0;
        }
        for (ordinal, (group, previous)) in self.nodes.iter_mut().enumerate() {
            let mut stats: D3DKMT_QUERYSTATISTICS = zeroed();
            stats.Type = D3DKMT_QUERYSTATISTICS_NODE;
            stats.AdapterLuid = luid;
            stats.Anonymous.QueryNode.NodeId = ordinal as u32;
            if unsafe { D3DKMTQueryStatistics(&stats) }.is_err() {
                continue;
            }
            let running = unsafe { stats.QueryResult.NodeInformation.GlobalInformation.RunningTime };
            if let Some(elapsed) = elapsed.filter(|_| *previous >= 0) {
                let busy = (running - *previous).max(0) as f64 / elapsed * 100.0;
                let engine = &mut self.engines[*group];
                engine.usage = engine.usage.max(busy.clamp(0.0, 100.0) as f32);
            }
            *previous = running;
        }
        self.usage = self.engines.iter().map(|e| e.usage).fold(0.0, f32::max);

        // Memória: segmentos da própria placa (dedicada) e de abertura (sistema).
        let (mut dedicated, mut dedicated_limit, mut shared, mut shared_limit) = (0u64, 0u64, 0u64, 0u64);
        for segment in 0..self.segments {
            let mut stats: D3DKMT_QUERYSTATISTICS = zeroed();
            stats.Type = D3DKMT_QUERYSTATISTICS_SEGMENT;
            stats.AdapterLuid = luid;
            stats.Anonymous.QuerySegment.SegmentId = segment;
            if unsafe { D3DKMTQueryStatistics(&stats) }.is_err() {
                continue;
            }
            let (aperture, committed, limit) = if crate::compat::version() < (6, 2) {
                // No Windows 7 estes números têm 32 bits: limite, em uso,
                // residente, uma folga, 16 bytes de despejos e a abertura.
                let info: [u32; 9] = unsafe { std::mem::transmute_copy(&stats.QueryResult) };
                (info[8], info[1] as u64, info[0] as u64)
            } else {
                let info = unsafe { stats.QueryResult.SegmentInformation };
                (info.Aperture, info.BytesCommitted, info.CommitLimit)
            };
            let limit = ceiling(limit);
            if aperture != 0 {
                shared = shared.saturating_add(committed);
                shared_limit += limit;
            } else {
                dedicated = dedicated.saturating_add(committed);
                dedicated_limit += limit;
            }
        }
        (self.dedicated, self.dedicated_limit, self.shared, self.shared_limit) = (dedicated, dedicated_limit, shared, shared_limit);
        self.integrated = dedicated_limit < 512 << 20;

        // Sensores, quando o driver informa.
        self.asleep = self.usage <= 0.0 && self.node.and_then(crate::disks::Node::powered) == Some(false);
        (self.clock, self.voltage) = (None, None);
        if let (Some(k), Some(ordinal), false) = (&self.kmt, self.clocked, self.asleep) {
            let mut node = D3DKMT_NODE_PERFDATA { NodeOrdinal: ordinal, ..Default::default() };
            if k.query(KMTQAITYPE_NODEPERFDATA, &mut node) && node.Frequency > 0 {
                self.clock = Some(node.Frequency as f32 / 1e6);
                self.voltage = Some(node.Voltage as f32 / 1000.0).filter(|volts| *volts > 0.0);
            } else {
                self.clocked = None;
            }
        }
        if let (Some(k), false) = (&self.kmt, self.asleep) {
            let mut perf = D3DKMT_ADAPTER_PERFDATA::default();
            if k.query(KMTQAITYPE_ADAPTERPERFDATA, &mut perf) {
                self.temperature = perf.Temperature as f32 / 10.0;
                self.power = perf.Power as f32 / 10.0;
                self.fan = perf.FanRPM;
            } else {
                // Sem resposta, o driver não tem sensores: só se pergunta de novo
                // quando a lista de placas for refeita.
                self.kmt = None;
            }
        }
        if self.asleep {
            (self.temperature, self.power, self.fan) = (0.0, 0.0, 0);
        }
    }

    /// A memória que importa, em %: a dedicada; numa integrada, a compartilhada.
    pub fn memory_percent(&self) -> f32 {
        let (used, limit) = self.memory();
        percent(used, limit)
    }

    /// O histórico da memória que importa (dedicada; numa integrada, compartilhada).
    pub fn memory_hist(&self) -> &History {
        if self.integrated { &self.shared_hist } else { &self.dedicated_hist }
    }

    /// (em uso, limite) da memória que importa.
    pub fn memory(&self) -> (u64, u64) {
        if self.integrated { (self.shared, self.shared_limit) } else { (self.dedicated, self.dedicated_limit) }
    }

    fn record(&mut self) {
        self.usage_hist.push(self.usage);
        for engine in &mut self.engines {
            engine.hist.push(engine.usage);
        }
        self.dedicated_hist.push(percent(self.dedicated, self.dedicated_limit));
        self.shared_hist.push(percent(self.shared, self.shared_limit));
        self.temperature_hist.push(self.temperature);
    }
}

// --- Casas decimais do uso de GPU por processo ---------------------------------------

/// Quantas casas depois da vírgula o uso de GPU de cada processo mostra
/// (`gpu.decimals`, 0 a 4). O corte acompanha: o que arredondaria para zero
/// nessas casas some (com 2 casas, abaixo de 0,005 %).
static DECIMALS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
pub const DECIMALS_KEY: &str = "gpu.decimals";
pub const MAX_DECIMALS: u32 = 4;

pub fn decimals() -> usize {
    DECIMALS.load(std::sync::atomic::Ordering::Relaxed) as usize
}

pub fn set_decimals(places: u32) {
    DECIMALS.store(places.min(MAX_DECIMALS) as u8, std::sync::atomic::Ordering::Relaxed);
}

/// O menor uso que aparece com as casas escolhidas.
pub fn usage_cut() -> f32 {
    0.5 / 10f32.powi(decimals() as i32)
}

/// O uso de GPU de um processo com as casas escolhidas ("0,37"), ou `None`
/// abaixo do corte.
pub fn usage_text(percent: f32) -> Option<String> {
    (percent >= usage_cut()).then(|| format!("{percent:.*}", decimals()).replace('.', ","))
}

/// `used` em % de `limit` (0 sem limite).
fn percent(used: u64, limit: u64) -> f32 {
    if limit > 0 { (used as f64 / limit as f64 * 100.0).clamp(0.0, 100.0) as f32 } else { 0.0 }
}

/// O grupo de um motor pelo nome que o driver dá ("Compute_1" fica em
/// "Computação 1"; "Copy" em "Cópia") ou, sem nome, pelo tipo declarado.
fn engine_group(name: &str, kind: i32) -> String {
    if name.is_empty() {
        return engine_type(kind).to_string();
    }
    match name.rsplit_once('_') {
        Some((base, number)) if !base.is_empty() && number.chars().all(|c| c.is_ascii_digit()) && !number.is_empty() => {
            let base = counter_engine_type(base);
            if number == "0" { base } else { format!("{base} {number}") }
        }
        _ => counter_engine_type(name),
    }
}

/// Todas as placas, lidas pelo coletor a cada tique (nível leve).
#[derive(Default)]
pub struct Meter {
    pub adapters: Vec<GpuLive>,
    /// As NPUs, medidas do mesmo jeito. À parte, para nunca passarem por placa de vídeo no
    /// conjunto nem no "automático"; quem oferece as placas à escolha oferece estas também (`all`).
    pub npus: Vec<GpuLive>,
    /// O conjunto: uso da placa mais ocupada, memória da placa principal
    /// (a de mais memória própria) e a maior temperatura.
    pub usage_hist: History,
    pub memory_hist: History,
    pub temperature_hist: History,
    last: Option<Instant>,
    /// Tiques desde a última enumeração das placas.
    age: u32,
    enumerated: bool,
    /// As placas com um monitor ligado: essas não se desligam sozinhas.
    showing: Vec<u64>,
    /// As bibliotecas dos fabricantes, abertas na primeira leitura.
    vendors: crate::gpuvendor::Vendors,
}

// --- Sensores pelas bibliotecas dos fabricantes ------------------------------------------

static VENDOR_SENSORS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Perguntar aos próprios monitores, pelo cabo (desligado por padrão, e com aviso).
pub const MONITORS_KEY: &str = "gpu.monitors";
static ASK_MONITORS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn ask_monitors() -> bool {
    ASK_MONITORS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_ask_monitors(on: bool) {
    if ASK_MONITORS.swap(on, std::sync::atomic::Ordering::Relaxed) != on {
        invalidate();
    }
}

/// Ler os sensores pelas bibliotecas dos fabricantes (ligado por padrão).
pub const VENDOR_KEY: &str = "gpu.vendor";

pub fn vendor_sensors() -> bool {
    VENDOR_SENSORS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_vendor_sensors(on: bool) {
    VENDOR_SENSORS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Está na hora de perguntar à biblioteca do fabricante? `powered`: o Windows
/// sabe se a placa está ligada; `looked`: alguém está vendo os sensores.
fn due(busy: bool, powered: Option<bool>, looked: bool, asked: Option<Duration>) -> bool {
    // A primeira vez vale para todas: é quando se sabe que sensores ela tem.
    let Some(ago) = asked else { return true };
    match powered {
        _ if busy => true,
        // Desligada, ou não se sabe: perguntar a acordaria.
        Some(false) | None => false,
        Some(true) => looked || ago >= IDLE_EVERY,
    }
}

/// De quanto em quanto se pergunta a uma dedicada ligada, mas sem uso.
const IDLE_EVERY: Duration = Duration::from_secs(30);

/// Depois disto, quem não respondeu não responderá.
const SETTLED: Duration = Duration::from_secs(300);

/// Uma placa virtual responde pelo desenhista de reserva do Windows, que é outro dispositivo.
fn owns(id: &str, name: &str) -> bool {
    !id.to_ascii_uppercase().starts_with("ROOT\\BASICRENDER") || name.contains("Basic Render")
}

/// O dispositivo da placa no Windows (do Windows 10 em diante).
fn device_node(k: &Kmt) -> Option<crate::disks::Node> {
    let mut path = [0u16; 400];
    let mut length = path.len() as u32;
    let mut ask = D3DKMT_QUERY_PHYSICAL_ADAPTER_PNP_KEY { PhysicalAdapterIndex: 0, PnPKeyType: D3DKMT_PNP_KEY_HARDWARE, pDest: windows::core::PWSTR(path.as_mut_ptr()), pCchDest: &mut length };
    if !k.query(KMTQAITYPE_PHYSICALADAPTERPNPKEY, &mut ask) {
        return None;
    }
    crate::disks::Node::by_id(pnp_id(&wtext(&path))?)
}

/// "\\Registry\\Machine\\…\\Enum\\PCI\\VEN_10DE&…\\4&1" → "PCI\\VEN_10DE&…\\4&1".
fn pnp_id(key: &str) -> Option<&str> {
    let id = &key[key.to_ascii_uppercase().find("\\ENUM\\")? + 6..];
    // Barramento, modelo e exemplar; o que vier depois é uma subchave.
    let end = id.match_indices('\\').nth(2).map_or(id.len(), |(at, _)| at);
    Some(&id[..end]).filter(|id| id.contains('\\'))
}

/// As placas (LUID) que alimentam algum monitor agora. Não fala com elas.
fn showing() -> Vec<u64> {
    use windows::Win32::Devices::Display::{DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig};
    let (mut paths, mut modes) = (0u32, 0u32);
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) }.is_err() {
        return Vec::new();
    }
    let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
    let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
    if unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path_list.as_mut_ptr(), &mut modes, mode_list.as_mut_ptr(), None) }.is_err() {
        return Vec::new();
    }
    path_list.iter().take(paths as usize).flat_map(|path| [luid_key(path.sourceInfo.adapterId), luid_key(path.targetInfo.adapterId)]).collect()
}

/// Qual leitura de fabricante é de qual placa: o mesmo fabricante e o mesmo
/// LUID ou barramento; sem nada disso, a única placa daquele fabricante.
fn match_reading(adapter: &GpuLive, readings: &[crate::gpuvendor::Reading], same_vendor: usize) -> Option<usize> {
    let candidates = || readings.iter().enumerate().filter(|(_, r)| r.vendor == adapter.vendor_id);
    candidates()
        .find(|(_, r)| r.luid == Some(adapter.luid) || (r.bus.is_some() && r.bus == adapter.bus))
        .or_else(|| {
            let mut only = candidates();
            match (only.next(), only.next(), same_vendor) {
                (Some(found), None, 1) => Some(found),
                _ => None,
            }
        })
        .map(|(index, _)| index)
}

impl Meter {
    /// Uma leitura. Refaz a lista de placas de minuto em minuto (placa
    /// externa ligada, driver reinstalado).
    pub fn sample(&mut self) {
        if !self.enumerated || self.age >= 60 {
            self.age = 0;
            self.enumerated = true;
            let luids: Vec<u64> = enum_adapters().into_iter().map(|(luid, _)| luid).collect();
            self.adapters.retain(|a| luids.contains(&a.luid));
            self.npus.retain(|a| luids.contains(&a.luid));
            for adapter in self.adapters.iter_mut().chain(&mut self.npus) {
                // Uma falha passageira não tira os sensores de cena para sempre.
                if adapter.kmt.is_none() {
                    adapter.kmt = Kmt::open(adapter.luid);
                    adapter.node = adapter.node.or(adapter.kmt.as_ref().and_then(device_node));
                }
                adapter.clocked = adapter.clocked.or(Some(adapter.three));
            }
            self.showing = showing();
            for luid in luids {
                if !self.all().any(|a| a.luid == luid)
                    && let Some(adapter) = GpuLive::open(luid)
                {
                    if adapter.npu { self.npus.push(adapter) } else { self.adapters.push(adapter) }
                }
            }
        }
        self.age += 1;
        let now = Instant::now();
        let elapsed = self.last.map(|t| now.duration_since(t).as_secs_f64() * 1e7).filter(|e| *e > 0.0);
        self.last = Some(now);
        for adapter in self.adapters.iter_mut().chain(&mut self.npus) {
            adapter.read(elapsed);
        }
        self.read_vendors();
        for adapter in self.adapters.iter_mut().chain(&mut self.npus) {
            adapter.record();
        }
        self.usage_hist.push(self.usage());
        self.memory_hist.push(self.main().map_or(0.0, GpuLive::memory_percent));
        self.temperature_hist.push(self.temperature());
    }

    /// Os sensores pelas bibliotecas dos fabricantes, cada um na sua placa.
    /// O que o Windows não informa (temperatura, ventoinha) vem daqui.
    fn read_vendors(&mut self) {
        if !vendor_sensors() {
            for adapter in &mut self.adapters {
                (adapter.vendor, adapter.asked) = (None, None);
            }
            return;
        }
        // Num notebook híbrido, a dedicada sem uso se desliga; perguntar por ela a
        // cada segundo não a deixaria descansar.
        use crate::gpuvendor::{AMD, INTEL};
        let hybrid = self.adapters.iter().any(|a| a.integrated && (a.vendor_id == INTEL || a.vendor_id == AMD));
        let looked = crate::sensors::watched();
        let read: Vec<u32> = self
            .adapters
            .iter()
            .filter(|a| {
                let busy = !hybrid || a.integrated || a.usage >= 0.5 || self.showing.contains(&a.luid);
                due(busy, a.node.and_then(crate::disks::Node::powered), looked, a.asked.map(|at| at.elapsed()))
            })
            .map(|a| a.vendor_id)
            .collect();
        let readings = self.vendors.read(&read);
        let present: Vec<u32> = self.adapters.iter().map(|a| a.vendor_id).collect();
        // O que a biblioteca da NVIDIA não conta e o driver de leitura direta alcança: só das acordadas.
        crate::kernel::watch_cards(self.adapters.iter().filter(|a| a.vendor_id == crate::gpuvendor::NVIDIA && !a.asleep && a.asked.is_some()).filter_map(|a| a.place).collect());
        for i in 0..self.adapters.len() {
            let same_vendor = present.iter().filter(|v| **v == present[i]).count();
            let adapter = &mut self.adapters[i];
            if read.contains(&adapter.vendor_id) {
                let found = match_reading(adapter, &readings, same_vendor).map(|index| readings[index].sensors.clone());
                // Logo depois do logon a biblioteca pode ainda não responder: a
                // primeira pergunta se repete até dar certo, por alguns minutos.
                if found.is_some() || adapter.born.elapsed() >= SETTLED {
                    adapter.asked = Some(Instant::now());
                }
                // Uma falha passageira não apaga o que a placa informa.
                adapter.vendor = found.or(adapter.vendor.take());
                // Foi preciso acordá-la para saber o que ela tem.
                adapter.asleep = false;
            } else if adapter.temperature > 0.0
                && let Some(core) = adapter.vendor.as_mut().and_then(crate::gpuvendor::Sensors::core_mut)
            {
                // Entre uma pergunta e outra, a do núcleo vem do Windows: é a mesma.
                *core = adapter.temperature;
            }
            if let (false, Some(place), Some(sensors)) = (adapter.asleep, adapter.place, adapter.vendor.as_mut())
                && let Some((hottest, chips)) = crate::kernel::card_heat(place)
            {
                sensors.add_heat(hottest, &chips);
            }
            if let Some(sensors) = adapter.vendor.as_ref().filter(|_| !adapter.asleep) {
                if adapter.temperature <= 0.0 {
                    adapter.temperature = sensors.core_temperature().unwrap_or(0.0);
                }
                if adapter.fan == 0 {
                    adapter.fan = sensors.fan_rpm.unwrap_or(0.0) as u32;
                }
            }
        }
    }

    /// Uso da placa mais ocupada, em %.
    pub fn usage(&self) -> f32 {
        self.adapters.iter().map(|a| a.usage).fold(0.0, f32::max)
    }

    /// A maior temperatura informada (0 = nenhum sensor).
    pub fn temperature(&self) -> f32 {
        self.adapters.iter().map(|a| a.temperature).fold(0.0, f32::max)
    }

    /// A placa principal: a de mais memória própria.
    pub fn main(&self) -> Option<&GpuLive> {
        self.adapters.iter().max_by_key(|a| a.dedicated_limit)
    }

    /// Tudo o que se pode escolher: as placas de vídeo e, depois, as NPUs.
    pub fn all(&self) -> impl Iterator<Item = &GpuLive> {
        self.adapters.iter().chain(&self.npus)
    }

    /// A placa, ou a NPU, que uma escolha gravada indica (`GpuLive::key`). As antigas
    /// guardavam o LUID, que o Windows troca a cada partida.
    pub fn find(&self, key: &str) -> Option<&GpuLive> {
        let by_luid = || u64::from_str_radix(key, 16).ok().and_then(|luid| self.all().find(|a| a.luid == luid));
        self.all().find(|a| a.key() == key).or_else(by_luid)
    }
}

// --- O que muda: sensores -----------------------------------------------------------

thread_local! {
    /// A leitura anterior dos contadores de banda, por (placa, física):
    /// (quando, bytes de memória, bytes de PCIe).
    static PREVIOUS: std::cell::RefCell<HashMap<(u64, u32), (Instant, u64, u64)>> = std::cell::RefCell::new(HashMap::new());
}

/// Sensores de uma placa física: temperatura, ventoinha, consumo, memória, PCIe.
fn sensor_lines(k: &Kmt, luid: u64, physical: u32, suffix: &str, out: &mut Vec<Line>) -> bool {
    let mut perf = D3DKMT_ADAPTER_PERFDATA { PhysicalAdapterIndex: physical, ..Default::default() };
    if !k.query(KMTQAITYPE_ADAPTERPERFDATA, &mut perf) {
        return false;
    }
    let mut caps = D3DKMT_ADAPTER_PERFDATACAPS { PhysicalAdapterIndex: physical, ..Default::default() };
    let has_caps = k.query(KMTQAITYPE_ADAPTERPERFDATA_CAPS, &mut caps);
    let mut any = false;
    if perf.Temperature > 0 {
        let mut limits = Vec::new();
        if has_caps && caps.TemperatureWarning > 0 {
            limits.push(format!("alerta {:.0} °C", caps.TemperatureWarning as f32 / 10.0));
        }
        if has_caps && caps.TemperatureMax > 0 {
            limits.push(format!("máxima {:.0} °C", caps.TemperatureMax as f32 / 10.0));
        }
        out.push(line(format!("Temperatura{suffix}"), format!("{:.1} °C", perf.Temperature as f32 / 10.0).replace('.', ","), limits.join(", ")));
        any = true;
    }
    if perf.FanRPM > 0 || (has_caps && caps.MaxFanRPM > 0) {
        let detail = if has_caps && caps.MaxFanRPM > 0 { format!("máxima {} RPM", thousands(caps.MaxFanRPM as u64)) } else { String::new() };
        let value = if perf.FanRPM == 0 { "Parada".to_string() } else { format!("{} RPM", thousands(perf.FanRPM as u64)) };
        out.push(line(format!("Ventoinha{suffix}"), value, detail));
        any = true;
    }
    if perf.Power > 0 {
        out.push(line(format!("Consumo{suffix}"), format!("{:.1} %", perf.Power as f32 / 10.0).replace('.', ","), "do limite de energia da placa"));
        any = true;
    }
    if perf.MemoryFrequency > 0 {
        let mut limits = Vec::new();
        if perf.MaxMemoryFrequency > 0 {
            limits.push(format!("máxima {}", mhz(perf.MaxMemoryFrequency)));
        }
        if perf.MaxMemoryFrequencyOC > perf.MaxMemoryFrequency {
            limits.push(format!("com overclock {}", mhz(perf.MaxMemoryFrequencyOC)));
        }
        out.push(line(format!("Clock da memória{suffix}"), mhz(perf.MemoryFrequency), limits.join(", ")));
        any = true;
    }
    // Banda: os contadores são acumulados; a taxa vem da leitura anterior.
    let now = Instant::now();
    let before = PREVIOUS.with_borrow_mut(|previous| previous.insert((luid, physical), (now, perf.MemoryBandwidth, perf.PCIEBandwidth)));
    if let Some((when, memory, pcie)) = before {
        let seconds = now.duration_since(when).as_secs_f64();
        if seconds > 0.1 {
            if perf.MemoryBandwidth > 0 {
                let detail = if has_caps && caps.MaxMemoryBandwidth > 0 { format!("máxima {}", rate(caps.MaxMemoryBandwidth as f64)) } else { String::new() };
                out.push(line(format!("Tráfego da memória{suffix}"), rate(perf.MemoryBandwidth.saturating_sub(memory) as f64 / seconds), detail));
                any = true;
            }
            if perf.PCIEBandwidth > 0 {
                let detail = if has_caps && caps.MaxPCIEBandwidth > 0 { format!("máximo {}", rate(caps.MaxPCIEBandwidth as f64)) } else { String::new() };
                out.push(line(format!("Tráfego PCI Express{suffix}"), rate(perf.PCIEBandwidth.saturating_sub(pcie) as f64 / seconds), detail));
                any = true;
            }
        }
    }
    any
}

/// Por que uma placa desligada não mostra os sensores.
pub const RESTING: &str = "a placa está desligada para economizar energia; ler os sensores a acordaria";

/// O que muda a cada segundo numa placa: o uso e os sensores do Windows, o
/// que a biblioteca do fabricante diz e cada motor (três grupos na seção).
fn live_lines(adapter: &Adapter, m: &Metrics) -> [Vec<Line>; 3] {
    let mut out = Vec::new();
    let usage = if adapter.npu { "Uso da NPU" } else { "Uso da GPU" };
    let loads: Vec<_> = m.gpu_engines.iter().filter(|e| e.luid == adapter.luid).collect();
    match m.gpu_ready {
        None => out.push(line(usage, "medindo…", "os contadores do Windows estão abrindo")),
        Some(false) => out.push(line(usage, "indisponível", "o Windows não oferece os contadores de GPU (\"GPU Engine\")")),
        Some(true) => {
            let top = loads.iter().map(|e| e.percent).fold(0.0f32, f32::max);
            out.push(line(usage, format!("{top:.0} %"), "o motor mais ocupado, como no Gerenciador de Tarefas"));
            let (dedicated, shared) = m.gpu_adapter_memory.get(&adapter.luid).copied().unwrap_or_default();
            let of = |used: u64, total: u64| if total > 0 { format!("de {} ({:.0} %)", size(total), used as f64 * 100.0 / total as f64) } else { String::new() };
            if adapter.dedicated > 0 || dedicated > 0 {
                out.push(line("Memória dedicada em uso", size(dedicated), of(dedicated, adapter.dedicated)));
            }
            out.push(line("Memória compartilhada em uso", size(shared), of(shared, adapter.shared)));
        }
    }
    let live = m.gpus.all().find(|a| a.luid == adapter.luid);
    let asleep = live.is_some_and(|a| a.asleep);
    let vendor = live.and_then(|a| a.vendor.as_ref()).filter(|_| !asleep);
    if live.is_some_and(|a| a.node.is_some()) {
        out.push(line("Energia", if asleep { "em repouso" } else { "Ativo" }, if asleep { RESTING } else { "" }));
    }
    let kmt = Kmt::open(adapter.luid).filter(|_| !asleep);
    if let Some(k) = &kmt {
        let mut any = false;
        for physical in 0..adapter.physical.max(1) {
            let suffix = if adapter.physical > 1 { format!(" (placa física {physical})") } else { String::new() };
            any |= sensor_lines(k, adapter.luid, physical, &suffix, &mut out);
        }
        if !any && !adapter.software && !adapter.npu && vendor.is_none() {
            out.push(line("Sensores", "não informados pelo driver", "temperatura, ventoinha e clocks só chegam de drivers WDDM 2.4 em diante, e nem todos os enviam (integradas costumam não enviar)"));
        }
    }
    // O que a biblioteca do fabricante diz (NVAPI, ADL, IGCL).
    let mut from_vendor = Vec::new();
    if let Some(sensors) = vendor {
        let detail = if sensors.name.is_empty() { sensors.source.to_string() } else { format!("{} · {}", sensors.source, sensors.name) };
        for (item, value) in sensors.fields() {
            from_vendor.push(line(item, value, detail.clone()));
        }
    }
    let now = std::mem::take(&mut out);
    // Cada motor: uso agora, clock e tensão.
    let mut seen = HashSet::new();
    for engine in &adapter.engines {
        seen.insert(engine.ordinal);
        let percent = loads.iter().filter(|e| e.engine == engine.ordinal).map(|e| e.percent).fold(0.0f32, f32::max);
        let mut details = vec![engine.kind.clone()];
        if let Some(k) = &kmt {
            let mut node = D3DKMT_NODE_PERFDATA { NodeOrdinal: engine.ordinal, PhysicalAdapterIndex: 0, ..Default::default() };
            if k.query(KMTQAITYPE_NODEPERFDATA, &mut node) {
                if node.Frequency > 0 {
                    let max = if node.MaxFrequency > 0 { format!(" (máx. {})", mhz(node.MaxFrequency)) } else { String::new() };
                    details.push(format!("{}{max}", mhz(node.Frequency)));
                }
                if node.Voltage > 0 {
                    details.push(format!("{} mV", node.Voltage));
                }
            }
        }
        if engine.gpu_mmu {
            details.push("MMU própria".to_string());
        }
        let name = if engine.name.is_empty() { engine.kind.clone() } else { engine.name.clone() };
        let value = if m.gpu_ready == Some(true) { format!("{percent:.0} %") } else { String::new() };
        out.push(line(format!("Motor {}: {name}", engine.ordinal), value, details.join(" · ")));
    }
    // Motores que os contadores mostram e o kernel não descreveu.
    let missing: Vec<_> = loads.iter().filter(|e| !seen.contains(&e.engine)).collect();
    for load in missing {
        if seen.insert(load.engine) {
            out.push(line(format!("Motor {}: {}", load.engine, counter_engine_type(&load.kind)), format!("{:.0} %", load.percent), ""));
        }
    }
    [now, from_vendor, out]
}

// --- A seção ------------------------------------------------------------------------

/// O caminho na árvore do que o sistema tem de cada API, separado pelo que é.
fn system_path<'a>(subject: &'a str, item: &str) -> Vec<&'a str> {
    match subject {
        PREFERENCES => vec!["DirectX", "Preferência de GPU por programa"],
        "DirectX no sistema" => vec!["DirectX", if item.ends_with(".dll") { "Bibliotecas" } else { "Configurações" }],
        "Vulkan" if item.starts_with("Driver") => vec!["Vulkan", "Drivers"],
        "Vulkan" if item.starts_with("Camada") => vec!["Vulkan", "Camadas"],
        _ => vec![subject],
    }
}

/// A seção "GPU e DirectX". Lida a cada segundo; o que é fixo vem do cache.
pub fn section(m: &Metrics) -> Data {
    let cached = {
        let mut state = state();
        if state.data.is_none() && !state.loading {
            state.loading = true;
            std::thread::spawn(|| {
                let data = Arc::new(gather());
                let mut shared = crate::gpu::state();
                shared.data = (!std::mem::take(&mut shared.again)).then_some(data);
                shared.loading = false;
            });
        }
        state.data.clone()
    };
    let mut data = Data::default();
    let group_of = |data: &mut Data, title: String, path: &[&str]| (0..data.groups.len()).find(|&known| data.path(known) == path).unwrap_or_else(|| data.group(title, path));
    // Os assuntos de uma placa ficam sob ela, e as placas, juntas.
    let of_card = |data: &mut Data, family: &str, card: &str, subject: &str| {
        let directx = matches!(subject, "DXGI" | "Direct3D 12" | "Direct3D 11");
        let path = [family, card, if directx { "DirectX" } else { subject }, subject];
        group_of(data, format!("{card} — {subject}"), &path[..if directx { 4 } else { 3 }])
    };
    let push = |data: &mut Data, index: usize, scope: &str, l: Line| {
        data.rows.push(Row { key: format!("{scope}|{index}|{}", l.item), cells: vec![l.item, l.value, l.detail], icon: l.icon, group: index });
    };
    let Some(info) = cached else {
        data.pending = true;
        return data;
    };
    let names = crate::sections::tell_apart(info.adapters.iter().map(|adapter| adapter.name.clone()).collect());
    for (adapter, card) in info.adapters.iter().zip(&names) {
        let scope = format!("{:X}", adapter.luid);
        // Uma NPU não é placa de vídeo: tem o galho dela.
        let family = if adapter.npu { "NPU" } else { "Placas de vídeo" };
        let [now, from_vendor, engines] = live_lines(adapter, m);
        // O que a biblioteca do fabricante sabe da ficha vale mesmo em repouso.
        let live = m.gpus.all().find(|a| a.luid == adapter.luid);
        let facts = live.and_then(|a| a.vendor.as_ref()).map(|vendor| vendor.sheet.clone()).unwrap_or_default();
        let (mut chip, mut about) = (adapter.chip.clone(), adapter.info.clone());
        for fact in facts.iter() {
            let list = if fact.chip { &mut chip } else { &mut about };
            let l = line(fact.item, fact.value.clone(), fact.detail.clone());
            // O mesmo dado, dito pelos dois: fica o do fabricante.
            match list.iter_mut().find(|known| known.item == fact.item) {
                Some(known) => *known = l,
                None => list.push(l),
            }
        }
        for (group, lines) in [("Agora", now), ("Sensores do fabricante", from_vendor), ("Motores", engines), ("Chip e memória", chip)] {
            for l in lines {
                let index = of_card(&mut data, family, card, group);
                push(&mut data, index, &scope, l);
            }
        }
        for l in about {
            let index = of_card(&mut data, family, card, "Placa e driver");
            push(&mut data, index, &scope, l);
        }
        for (group, l) in &adapter.probe {
            let index = of_card(&mut data, family, card, group);
            push(&mut data, index, &scope, l.clone());
        }
        // Os processos que mais usam a placa.
        let mut processes: Vec<_> = m.gpu_processes.iter().filter(|p| p.luid == adapter.luid && (usage_text(p.percent).is_some() || p.dedicated > 0)).collect();
        processes.sort_by(|a, b| b.percent.total_cmp(&a.percent).then(b.dedicated.cmp(&a.dedicated)));
        for p in processes.into_iter().take(15) {
            let name = m.procs.get(&p.pid).map_or_else(|| format!("PID {}", p.pid), |proc| proc.name.clone());
            let index = of_card(&mut data, family, card, "Processos que mais a usam");
            data.rows.push(Row {
                key: format!("gpuproc|{}|{scope}", p.pid),
                cells: vec![name, usage_text(p.percent).map_or_else(|| "0 %".to_string(), |text| format!("{text} %")), format!("PID {} · dedicada {} · compartilhada {}", p.pid, size(p.dedicated), size(p.shared))],
                icon: crate::sections::path_of(m, p.pid),
                group: index,
            });
        }
    }
    for (group, l) in &info.system {
        let index = group_of(&mut data, group.clone(), &system_path(group, &l.item));
        push(&mut data, index, "sys", l.clone());
    }
    data
}

/// O PID de uma linha de processo da seção (0 = não é processo).
pub fn row_pid(key: &str) -> u32 {
    key.strip_prefix("gpuproc|").and_then(|rest| rest.split('|').next()).and_then(|pid| pid.parse().ok()).unwrap_or(0)
}

// --- O processo auxiliar: DXGI e Direct3D ---------------------------------------------

/// Ponto de entrada do processo auxiliar: escreve uma linha por dado, com os
/// campos separados por tabulação ("N" nome da placa, "R" linha de uma
/// placa, "S" linha do sistema, "U" placa com memória unificada, "E" erro).
/// `ask_monitors`: perguntar também aos próprios monitores.
pub fn probe_main(ask_monitors: bool) {
    use std::io::Write;
    let (mut cards, mut screens) = (Vec::new(), Vec::new());
    // Em partes, cada uma já escrita: um driver que trave ou caia no Vulkan ou no
    // OpenCL não leva o que o Direct3D contou. Os monitores por último: um que não responda
    // pelo cabo pode demorar.
    for part in 0..3 {
        let mut lines: Vec<String> = Vec::new();
        let mut emit = |fields: &[&str]| {
            let clean: Vec<String> = fields.iter().map(|f| f.replace(['\t', '\r', '\n'], " ")).collect();
            lines.push(clean.join("\t"));
        };
        match part {
            0 => {
                if let Err(error) = unsafe { probe::run(&mut emit, &mut cards, &mut screens) } {
                    emit(&["E", &error]);
                }
            }
            1 => unsafe { crate::gpuapis::run(&cards, &mut emit) },
            _ => crate::monitors::run(&screens, ask_monitors, &mut emit),
        }
        let mut out = std::io::stdout().lock();
        for text in lines {
            let _ = writeln!(out, "{text}");
        }
        let _ = out.flush();
    }
}

mod probe {
    use std::collections::HashMap;
    use std::ffi::c_void;

    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
        DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_RATIONAL, QDC_ALL_PATHS, QDC_ONLY_ACTIVE_PATHS, QDC_VIRTUAL_REFRESH_RATE_AWARE, QueryDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_TYPE,
    };
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_AYUV, DXGI_FORMAT_P016, DXGI_FORMAT_Y210, DXGI_FORMAT_Y216, DXGI_FORMAT_Y410, DXGI_FORMAT_Y416, DXGI_FORMAT_YUY2, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_MODE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ENUM_MODES, DXGI_FEATURE_PRESENT_ALLOW_TEARING, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, DXGI_GPU_PREFERENCE_MINIMUM_POWER,
        IDXGIAdapter1, IDXGIAdapter4, IDXGIDevice, IDXGIFactory1, IDXGIFactory5, IDXGIFactory6, IDXGIOutput, IDXGIOutput3, IDXGIOutput6,
    };
    use windows::Win32::Graphics::Gdi::{CreateDCW, DEVMODEW, DeleteDC, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::UI::ColorSystem::GetICMProfileW;
    use windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_DIGITIZER, SM_MAXIMUMTOUCHES};
    use windows::core::{GUID, HRESULT, Interface, PCWSTR, PWSTR, s, w};

    use super::{luid_key, size, vendor, wtext, yes_no};
    use crate::edid::Edid;

    type CreateFactory = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
    type CreateDevice12 = unsafe extern "system" fn(*mut c_void, D3D_FEATURE_LEVEL, *const GUID, *mut *mut c_void) -> HRESULT;
    type CreateDevice11 = unsafe extern "system" fn(*mut c_void, i32, HMODULE, u32, *const D3D_FEATURE_LEVEL, u32, u32, *mut *mut c_void, *mut D3D_FEATURE_LEVEL, *mut *mut c_void) -> HRESULT;

    /// Um nível de recursos como o DirectX escreve ("12_1").
    pub(super) fn feature_level(level: i32) -> String {
        match level {
            0x1000 => "1_0 Core (só computação)".to_string(),
            0x100 => "1_0 Generic".to_string(),
            level => format!("{}_{}", (level >> 12) & 0xF, (level >> 8) & 0xF),
        }
    }

    /// Um "tier" do Direct3D 12: 0 = não suportado; os outros, pelo nome dado.
    fn tier(value: i32, names: &[(i32, &str)]) -> String {
        if value == 0 {
            return "Não suportado".to_string();
        }
        names.iter().find(|(v, _)| *v == value).map_or_else(|| format!("Tier {value}"), |(_, name)| name.to_string())
    }

    /// Uma consulta ao dispositivo D3D12 (a estrutura entra zerada).
    unsafe fn feature<T: Default>(device: &ID3D12Device, kind: D3D12_FEATURE) -> Option<T> {
        let mut data = T::default();
        unsafe { device.CheckFeatureSupport(kind, &mut data as *mut T as *mut c_void, size_of::<T>() as u32) }.ok().map(|_| data)
    }

    /// O tipo de cabo, ou de tela sem cabo.
    fn connection(technology: i32) -> &'static str {
        match technology {
            0 => "VGA",
            1 => "S-Video",
            2 => "Vídeo composto",
            3 => "Vídeo componente",
            4 => "DVI",
            5 => "HDMI",
            6 => "LVDS",
            10 => "DisplayPort",
            11 => "DisplayPort interno",
            12 | 13 => "UDI",
            14 => "Adaptador de TV",
            15 => "Miracast (sem fio)",
            16 => "Indireto (cabo, USB)",
            17 => "Indireto (virtual)",
            18 => "DisplayPort por USB-C",
            -2147483648 => "Tela interna",
            _ => "Outra",
        }
    }

    /// Um monitor ativo, pelo que o Windows e o próprio monitor dizem dele.
    #[derive(Clone, Default)]
    struct Monitor {
        name: String,
        connection: &'static str,
        /// O estado da cor avançada, e bits por canal.
        hdr: Option<(super::Color, u32)>,
        /// RGB ou YCbCr no cabo.
        encoding: &'static str,
        /// Quadros por segundo exatos.
        hz: f64,
        /// O brilho do branco comum com o HDR ligado, em nits.
        white: Option<f32>,
        edid: Option<Edid>,
        /// O caminho do monitor no Windows.
        path: String,
        /// Se a taxa muda sozinha, e as duas: a que os programas veem e a da tela.
        dynamic: Option<(bool, f64, f64)>,
    }

    /// A taxa dinâmica do Windows 11 de cada monitor ativo. Os anteriores recusam a pergunta.
    unsafe fn dynamic_rates() -> Vec<((u64, u32), (bool, f64, f64))> {
        let how = QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_REFRESH_RATE_AWARE;
        let (mut paths, mut modes) = (0u32, 0u32);
        unsafe {
            if GetDisplayConfigBufferSizes(how, &mut paths, &mut modes).is_err() {
                return Vec::new();
            }
            let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
            let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
            if QueryDisplayConfig(how, &mut paths, path_list.as_mut_ptr(), &mut modes, mode_list.as_mut_ptr(), None).is_err() {
                return Vec::new();
            }
            path_list.truncate(paths as usize);
            mode_list.truncate(modes as usize);
            let hz = |rate: DISPLAYCONFIG_RATIONAL| if rate.Denominator > 0 { rate.Numerator as f64 / rate.Denominator as f64 } else { 0.0 };
            let look = |path: &DISPLAYCONFIG_PATH_INFO| {
                let target = &path.targetInfo;
                let mode = mode_list.get(target.Anonymous.modeInfoIdx as usize).filter(|mode| mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET)?;
                // O bit 0x10 do caminho: a taxa sobe sozinha da que os programas veem até a da tela.
                let rates = (path.flags & 0x10 != 0, hz(target.refreshRate), hz(mode.Anonymous.targetMode.targetVideoSignalInfo.vSyncFreq));
                Some(((luid_key(target.adapterId), target.id), rates))
            };
            path_list.iter().filter_map(look).collect()
        }
    }

    /// O toque e a caneta de um monitor, dos aparelhos que o Windows liga a ele: os tipos são 1 e 2,
    /// caneta da tela e externa, e 3, o toque.
    pub(super) fn touch_lines(devices: &[(i32, u16, String)]) -> Vec<(&'static str, String, String)> {
        let mut out: Vec<(&'static str, String, String)> = Vec::new();
        for (kind, contacts, name) in devices {
            out.extend(match kind {
                1 | 2 => Some(("Caneta na tela", yes_no(true).to_string(), name.clone())),
                3 => Some(("Toque na tela", format!("{contacts} toques ao mesmo tempo"), name.clone())),
                _ => None,
            });
        }
        if !out.iter().any(|(item, ..)| *item == "Toque na tela") {
            out.push(("Toque na tela", yes_no(false).to_string(), String::new()));
        }
        out
    }

    /// O perfil de cor que o Windows usa neste monitor: o arquivo dele.
    fn color_profile(device: &str) -> Option<String> {
        let device: Vec<u16> = device.encode_utf16().chain([0]).collect();
        unsafe {
            let screen = CreateDCW(PCWSTR(device.as_ptr()), PCWSTR(device.as_ptr()), None, None);
            if screen.is_invalid() {
                return None;
            }
            let mut path = [0u16; 520];
            let mut length = path.len() as u32;
            let found = GetICMProfileW(screen, &mut length, Some(PWSTR(path.as_mut_ptr()))).as_bool();
            let _ = DeleteDC(screen);
            found.then(|| wtext(&path)).filter(|path| !path.is_empty())
        }
    }

    /// A resposta do Windows 11 24H2, que diz em que modo a tela está; a `windows` não a traz.
    #[repr(C)]
    struct ColorInfo2 {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        flags: u32,
        encoding: u32,
        bits: u32,
        mode: u32,
    }

    /// Os monitores ligados ao cabo que o Windows não está usando: a placa e a ficha.
    unsafe fn unused() -> Vec<(u64, Monitor)> {
        let mut out: Vec<(u64, Monitor)> = Vec::new();
        unsafe {
            let (mut paths, mut modes) = (0u32, 0u32);
            if GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &mut paths, &mut modes).is_err() {
                return out;
            }
            let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
            let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
            if QueryDisplayConfig(QDC_ALL_PATHS, &mut paths, path_list.as_mut_ptr(), &mut modes, mode_list.as_mut_ptr(), None).is_err() {
                return out;
            }
            path_list.truncate(paths as usize);
            // A lista traz cada par possível de saída e monitor; vale um por monitor.
            let id = |path: &DISPLAYCONFIG_PATH_INFO| (luid_key(path.targetInfo.adapterId), path.targetInfo.id);
            let active: Vec<(u64, u32)> = path_list.iter().filter(|path| path.flags & 1 != 0).map(id).collect();
            let mut seen = active;
            for path in path_list.iter().filter(|path| path.targetInfo.targetAvailable.as_bool()) {
                if seen.contains(&id(path)) {
                    continue;
                }
                seen.push(id(path));
                let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                        size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                        adapterId: path.targetInfo.adapterId,
                        id: path.targetInfo.id,
                    },
                    ..Default::default()
                };
                let device = if DisplayConfigGetDeviceInfo(&mut target.header) == 0 { wtext(&target.monitorDevicePath) } else { String::new() };
                if !device.is_empty() {
                    out.push((id(path).0, Monitor { name: wtext(&target.monitorFriendlyDeviceName), connection: connection(path.targetInfo.outputTechnology.0), edid: edid_of(&device), path: device, ..Default::default() }));
                }
            }
        }
        out
    }

    /// Os monitores ativos, pelo nome GDI ("\\\\.\\DISPLAY1").
    unsafe fn monitors() -> HashMap<String, Monitor> {
        let mut out = HashMap::new();
        let rates = unsafe { dynamic_rates() };
        unsafe {
            let (mut paths, mut modes) = (0u32, 0u32);
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes).is_err() {
                return out;
            }
            let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
            let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
            if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path_list.as_mut_ptr(), &mut modes, mode_list.as_mut_ptr(), None).is_err() {
                return out;
            }
            path_list.truncate(paths as usize);
            for path in path_list {
                let header = |kind, size: usize, adapter, id| DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size as u32, adapterId: adapter, id };
                let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: header(DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(), path.sourceInfo.adapterId, path.sourceInfo.id),
                    ..Default::default()
                };
                if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                    continue;
                }
                let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                    header: header(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(), path.targetInfo.adapterId, path.targetInfo.id),
                    ..Default::default()
                };
                let named = DisplayConfigGetDeviceInfo(&mut target.header) == 0;
                let connection = connection(path.targetInfo.outputTechnology.0);
                let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
                    header: header(DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(), path.targetInfo.adapterId, path.targetInfo.id),
                    ..Default::default()
                };
                let hdr = (DisplayConfigGetDeviceInfo(&mut color.header) == 0).then(|| {
                    let mut newer = ColorInfo2 {
                        header: header(DISPLAYCONFIG_DEVICE_INFO_TYPE(15), size_of::<ColorInfo2>(), path.targetInfo.adapterId, path.targetInfo.id),
                        flags: 0,
                        encoding: 0,
                        bits: 0,
                        mode: 0,
                    };
                    let newer = (DisplayConfigGetDeviceInfo(&mut newer.header) == 0).then_some((newer.flags, newer.mode));
                    (super::color_state(color.Anonymous.value, newer), color.bitsPerColorChannel)
                });
                let name = if named { wtext(&target.monitorFriendlyDeviceName) } else { String::new() };
                let encoding = match (hdr.is_some(), color.colorEncoding.0) {
                    (true, 0) => "RGB",
                    (true, 1) => "YCbCr 4:4:4",
                    (true, 2) => "YCbCr 4:2:2",
                    (true, 3) => "YCbCr 4:2:0",
                    _ => "",
                };
                let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                    header: header(DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(), path.targetInfo.adapterId, path.targetInfo.id),
                    ..Default::default()
                };
                // Mil é 80 nits.
                let white = (DisplayConfigGetDeviceInfo(&mut level.header) == 0 && level.SDRWhiteLevel > 0).then(|| level.SDRWhiteLevel as f32 * 80.0 / 1000.0);
                let rate = path.targetInfo.refreshRate;
                let hz = if rate.Denominator > 0 { rate.Numerator as f64 / rate.Denominator as f64 } else { 0.0 };
                let device = if named { wtext(&target.monitorDevicePath) } else { String::new() };
                let edid = edid_of(&device);
                let dynamic = rates.iter().find(|(id, _)| *id == (luid_key(path.targetInfo.adapterId), path.targetInfo.id)).map(|(_, rates)| *rates);
                out.insert(wtext(&source.viewGdiDeviceName), Monitor { name, connection, hdr, encoding, hz, white, edid, path: device, dynamic });
            }
        }
        out
    }

    /// Os formatos que a saída mostra num plano próprio, sem passar pela composição: `None`
    /// se este Windows não sabe responder.
    unsafe fn overlays(output: &IDXGIOutput, device: &ID3D11Device) -> Option<(String, &'static str)> {
        let output3 = output.cast::<IDXGIOutput3>().ok()?;
        // Tela cheia ou janela de vídeo (NV12 e P010), área de trabalho e HDR.
        let formats = [(DXGI_FORMAT_NV12, "NV12"), (DXGI_FORMAT_P010, "P010"), (DXGI_FORMAT_B8G8R8A8_UNORM, "BGRA8"), (DXGI_FORMAT_R10G10B10A2_UNORM, "RGB10A2"), (DXGI_FORMAT_R16G16B16A16_FLOAT, "RGBA16F")];
        let (mut names, mut scales, mut answered) = (Vec::new(), true, false);
        for (format, name) in formats {
            let Ok(flags) = (unsafe { output3.CheckOverlaySupport(format, device) }) else { continue };
            answered = true;
            // Bit 0: direto; bit 1: com ampliação.
            if flags & 3 != 0 {
                scales &= flags & 2 != 0;
                names.push(name);
            }
        }
        answered.then(|| if names.is_empty() { ("Não".to_string(), "") } else { (names.join(", "), if scales { "todos com ampliação" } else { "" }) })
    }

    /// A ficha que o monitor entregou, da cópia que o Windows guarda.
    fn edid_of(path: &str) -> Option<Edid> {
        use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
        let key = format!("SYSTEM\\CurrentControlSet\\Enum\\{}\\Device Parameters", crate::sensors::instance_id(path));
        let values = crate::sections::Key::open(HKEY_LOCAL_MACHINE, &key, KEY_WOW64_64KEY)?.values();
        let (_, _, data) = values.into_iter().find(|(name, ..)| name.eq_ignore_ascii_case("EDID"))?;
        crate::edid::parse(&data)
    }

    /// O que a ficha do monitor diz: (nome, valor, explicação).
    pub(super) fn edid_lines(edid: &Edid) -> Vec<(&'static str, String, String)> {
        let mut out = Vec::new();
        let decimal = |value: f64, places: usize| format!("{value:.places$}").replace('.', ",");
        let maker = crate::edid::maker_name(&edid.maker);
        out.push(("Fabricante do monitor", if maker.is_empty() { edid.maker.clone() } else { maker.to_string() }, format!("{}{:04X}", edid.maker, edid.product)));
        if !edid.serial.is_empty() {
            out.push(("Número de série do monitor", edid.serial.clone(), String::new()));
        }
        if edid.year > 1990 {
            out.push(("Ano de fabricação", edid.year.to_string(), if (1..=54).contains(&edid.week) { format!("semana {}", edid.week) } else { String::new() }));
        }
        let (width, height) = if edid.millimeters.0 > 0 { (edid.millimeters.0 as f64, edid.millimeters.1 as f64) } else { (edid.size.0 as f64 * 10.0, edid.size.1 as f64 * 10.0) };
        let diagonal = width.hypot(height) / 25.4;
        if width > 0.0 && height > 0.0 {
            out.push(("Tamanho da tela", format!("{}\"", decimal(diagonal, 1)), format!("{} × {} cm", decimal(width / 10.0, 1), decimal(height / 10.0, 1))));
        }
        if let Some((x, y, hz)) = edid.native {
            out.push(("Resolução nativa", format!("{x} × {y}"), format!("{} Hz", decimal(hz, 2))));
            if diagonal > 0.0 {
                out.push(("Densidade", format!("{:.0} PPI", (x as f64).hypot(y as f64) / diagonal), "pixels por polegada".to_string()));
            }
        }
        let range = |(low, high): (u32, u32), unit: &str| if high > 0 { format!("{low} – {high} {unit}") } else { format!("a partir de {low} {unit}") };
        if let Some(vertical) = edid.vertical {
            let clock = edid.pixel_clock.map_or(String::new(), |mhz| format!("clock de pixel até {mhz} MHz"));
            out.push(("Frequências aceitas", range(vertical, "Hz"), [edid.horizontal.map_or(String::new(), |kilo| range(kilo, "kHz")), clock].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("; ")));
        }
        if let Some(sync) = edid.freesync {
            out.push(("Taxa variável do monitor", range(sync, "Hz"), "FreeSync".to_string()));
        }
        if let Some(sync) = edid.variable {
            let kind = if edid.adaptive { "DisplayPort Adaptive-Sync" } else { "HDMI VRR" };
            if edid.freesync.is_none() {
                out.push(("Taxa variável do monitor", range(sync, "Hz"), kind.to_string()));
            } else if edid.freesync != edid.variable {
                out.push(("Taxa variável no outro modo", range(sync, "Hz"), kind.to_string()));
            }
        }
        if !edid.modes.is_empty() {
            let list: Vec<String> = edid.modes.iter().map(|(x, y, hz)| format!("{x} × {y} {} Hz", decimal(*hz, 0))).collect();
            out.push(("Modos na ficha do monitor", edid.modes.len().to_string(), list.join(", ")));
        }
        if edid.tmds > 0 || edid.frl > 0 {
            // Do HDMI antigo, três pares de dez bits por ponto.
            let speed = if edid.frl > 0 { edid.frl as f64 } else { edid.tmds as f64 * 0.03 };
            let mut about = Vec::new();
            if edid.tmds > 0 {
                about.push(format!("clock de até {} MHz", edid.tmds));
            }
            about.extend([(edid.compression, "compressão (DSC)"), (edid.low_latency, "baixa latência automática (ALLM)")].into_iter().filter(|(on, _)| *on).map(|(_, name)| name.to_string()));
            out.push(("HDMI aceito pelo monitor", format!("até {} Gb/s", decimal(speed, if speed.fract() < 0.05 { 0 } else { 1 })), about.join("; ")));
        }
        if !edid.hdr.is_empty() {
            out.push(("HDR que o monitor aceita", edid.hdr.join(", "), String::new()));
        }
        if let [Some(most), whole, least] = edid.nits {
            let mut about = Vec::new();
            about.extend(whole.map(|nits| format!("quadro inteiro {} nits", decimal(nits, 0))));
            about.extend(least.map(|nits| format!("mínimo {} nits", decimal(nits, 3))));
            out.push(("Brilho com HDR, pelo monitor", format!("{} nits", decimal(most, 0)), about.join("; ")));
        }
        if let Some([common, cinema]) = edid.coverage() {
            out.push(("Cobertura de cores", format!("{} % do sRGB, {} % do DCI-P3", decimal(common, 0), decimal(cinema, 0)), "pelas cores que o monitor diz ter, no diagrama CIE 1931".to_string()));
        }
        if !edid.gamuts.is_empty() {
            out.push(("Espaços de cor que o monitor aceita", edid.gamuts.join(", "), String::new()));
        }
        if !edid.encodings.is_empty() {
            out.push(("Cores pelo cabo, além do RGB", edid.encodings.join(", "), String::new()));
        }
        if edid.bits > 0 {
            out.push(("Cores do monitor", format!("{} bits por cor", edid.bits), String::new()));
        }
        if let Some(gamma) = edid.gamma {
            out.push(("Gama", decimal(gamma as f64, 2), String::new()));
        }
        if edid.extensions > 0 {
            out.push(("Áudio pelo cabo de vídeo", yes_no(edid.audio).to_string(), edid.sounds.join(", ")));
        }
        if !edid.speakers.is_empty() {
            out.push(("Caixas de som do monitor", edid.speakers.clone(), String::new()));
        }
        out.push(("Ficha do monitor (EDID)", edid.version.clone(), if edid.digital { "entrada digital" } else { "entrada analógica" }.to_string()));
        out
    }

    pub(super) unsafe fn run(emit: &mut dyn FnMut(&[&str]), cards: &mut Vec<crate::gpuapis::Card>, screens: &mut Vec<crate::monitors::Screen>) -> Result<(), String> {
        unsafe {
            let dxgi = LoadLibraryW(w!("dxgi.dll")).map_err(|_| "o Windows não tem a dxgi.dll".to_string())?;
            let create: CreateFactory = std::mem::transmute(GetProcAddress(dxgi, s!("CreateDXGIFactory1")).ok_or("a dxgi.dll não tem CreateDXGIFactory1")?);
            let mut raw = std::ptr::null_mut();
            create(&IDXGIFactory1::IID, &mut raw).ok().map_err(|error| format!("o DXGI recusou a consulta: {}", error.message()))?;
            let factory = IDXGIFactory1::from_raw(raw);
            let d3d12 = LoadLibraryW(w!("d3d12.dll")).ok();
            let create12: Option<CreateDevice12> = d3d12.and_then(|module| GetProcAddress(module, s!("D3D12CreateDevice"))).map(|f| std::mem::transmute(f));
            let d3d11 = LoadLibraryW(w!("d3d11.dll")).ok();
            let create11: Option<CreateDevice11> = d3d11.and_then(|module| GetProcAddress(module, s!("D3D11CreateDevice"))).map(|f| std::mem::transmute(f));

            const SYSTEM: &str = "DirectX no sistema";
            if let Ok(factory5) = factory.cast::<IDXGIFactory5>() {
                let mut allow = windows::core::BOOL(0);
                if factory5.CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, &mut allow as *mut _ as *mut c_void, 4).is_ok() {
                    emit(&["S", SYSTEM, "Apresentação sem sincronismo (tearing)", yes_no(allow.as_bool()), "o que G-SYNC e FreeSync precisam para funcionar em janela"]);
                }
            }
            // As placas que o Windows escolhe para alto desempenho e para economia.
            let preferred = |preference| -> Option<u64> {
                let factory6 = factory.cast::<IDXGIFactory6>().ok()?;
                let adapter: IDXGIAdapter1 = factory6.EnumAdapterByGpuPreference(0, preference).ok()?;
                Some(luid_key(adapter.GetDesc1().ok()?.AdapterLuid))
            };
            let (fast, saving) = (preferred(DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE), preferred(DXGI_GPU_PREFERENCE_MINIMUM_POWER));
            let displays = monitors();
            let pointers = crate::compat::pointer_devices();
            // Os perfis são de cada conta: noutra, o daqui não é o da pessoa.
            let own_profiles = crate::elevate::owner().is_none();
            let unused = unused();

            for index in 0..32 {
                let Ok(adapter) = factory.EnumAdapters1(index) else { break };
                let Ok(desc) = adapter.GetDesc1() else { continue };
                let luid = luid_key(desc.AdapterLuid);
                let id = format!("{luid:X}");
                let name = wtext(&desc.Description);
                emit(&["N", &id, &name]);
                // A de software do Windows não tem Vulkan nem OpenCL próprios.
                if desc.VendorId != 0x1414 {
                    cards.push(crate::gpuapis::Card { luid, vendor: desc.VendorId, name: name.clone() });
                }
                macro_rules! row {
                    ($group:expr, $item:expr, $value:expr, $detail:expr $(,)?) => {
                        emit(&["R", &id, $group, $item, $value, $detail])
                    };
                }

                // DXGI.
                const DXGI: &str = "DXGI";
                row!(DXGI, "Descrição", &name, "");
                row!(DXGI, "Fabricante", &vendor(desc.VendorId), "");
                row!(DXGI, "Dispositivo", &format!("0x{:04X}", desc.DeviceId), &format!("subsistema 0x{:08X}, revisão {}", desc.SubSysId, desc.Revision));
                row!(DXGI, "Memória de vídeo dedicada", &size(desc.DedicatedVideoMemory as u64), "");
                row!(DXGI, "Memória do sistema dedicada", &size(desc.DedicatedSystemMemory as u64), "");
                row!(DXGI, "Memória do sistema compartilhada", &size(desc.SharedSystemMemory as u64), "");
                if let Ok(desc3) = adapter.cast::<IDXGIAdapter4>().and_then(|a| a.GetDesc3()) {
                    let flags = desc3.Flags.0;
                    let kind = if flags & 2 != 0 { "Software" } else if flags & 1 != 0 { "Remota" } else { "Hardware" };
                    let mut notes = Vec::new();
                    for (bit, text) in [(4, "compatível com ACG"), (8, "cercas monitoradas"), (0x10, "cercas não monitoradas"), (0x20, "mutex com chave conforme")] {
                        if flags & bit != 0 {
                            notes.push(text);
                        }
                    }
                    row!(DXGI, "Tipo de adaptador", kind, &notes.join(", "));
                    let graphics = ["buffer DMA", "primitiva", "triângulo", "pixel", "instrução"];
                    let compute = ["buffer DMA", "despacho", "grupo de threads", "thread", "instrução"];
                    let pick = |names: &[&str], value: i32| names.get(value as usize).copied().unwrap_or("?").to_string();
                    row!(DXGI, "Preempção gráfica", &pick(&graphics, desc3.GraphicsPreemptionGranularity.0), "o menor trecho de trabalho que o Windows consegue interromper");
                    row!(DXGI, "Preempção de computação", &pick(&compute, desc3.ComputePreemptionGranularity.0), "");
                }
                if let Ok(version) = adapter.CheckInterfaceSupport(&IDXGIDevice::IID) {
                    row!(DXGI, "Versão do driver de modo usuário", &super::quad_version(version as u64), "a que o Direct3D 10/11 carrega");
                }
                if fast.is_some() {
                    row!(DXGI, "Escolhida para alto desempenho", yes_no(fast == Some(luid)), "a que o Windows dá aos programas marcados como \"Alto desempenho\"");
                    row!(DXGI, "Escolhida para economia de energia", yes_no(saving == Some(luid)), "");
                }

                // Monitores ligados a esta placa.
                let mut outputs: Vec<(String, IDXGIOutput)> = Vec::new();
                for output_index in 0..16 {
                    let Ok(output) = adapter.EnumOutputs(output_index) else { break };
                    let Ok(basic) = output.GetDesc() else { continue };
                    let device = wtext(&basic.DeviceName);
                    let known = displays.get(&device).cloned().unwrap_or_default();
                    let (connection, hdr) = (known.connection, known.hdr);
                    let model = if known.name.is_empty() { known.edid.as_ref().map_or(String::new(), |edid| edid.name.clone()) } else { known.name.clone() };
                    let group = format!("Monitor {} ({device})", output_index + 1);
                    macro_rules! monitor {
                        ($item:expr, $value:expr, $detail:expr $(,)?) => {
                            emit(&["R", &id, &group, $item, $value, $detail])
                        };
                    }
                    screens.push(crate::monitors::Screen { card: id.clone(), group: group.clone(), monitor: basic.Monitor, path: known.path.clone() });
                    outputs.push((group.clone(), output.clone()));
                    if !model.is_empty() {
                        monitor!("Modelo", &model, "");
                    }
                    if !connection.is_empty() {
                        monitor!("Conexão", connection, known.encoding);
                    }
                    let r = basic.DesktopCoordinates;
                    monitor!("Resolução", &format!("{} × {}", r.right - r.left, r.bottom - r.top), &format!("posição na área de trabalho ({}, {})", r.left, r.top));
                    monitor!("Monitor principal", yes_no((r.left, r.top) == (0, 0)), "");
                    let (mut x, mut y) = (0, 0);
                    if crate::compat::GetDpiForMonitor(basic.Monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() && x > 0 {
                        monitor!("Escala", &format!("{} %", (x * 100 + 48) / 96), &format!("{x} DPI"));
                    }
                    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
                    let device_wide: Vec<u16> = device.encode_utf16().chain([0]).collect();
                    if EnumDisplaySettingsW(PCWSTR(device_wide.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool() {
                        let hz = if known.hz > 1.0 { format!("{:.2} Hz", known.hz).replace('.', ",") } else { format!("{} Hz", mode.dmDisplayFrequency) };
                        monitor!("Taxa de atualização", &hz, &format!("{} bits por pixel", mode.dmBitsPerPel));
                    }
                    if let Some((on, seen, real)) = known.dynamic {
                        monitor!("Taxa de atualização dinâmica", if on { "Ligada" } else { "Desligada" }, &if on { format!("os programas veem {seen:.0} Hz, e a tela sobe até {real:.0} Hz") } else { String::new() });
                    }
                    let rotation = match basic.Rotation.0 {
                        2 => "90°",
                        3 => "180°",
                        4 => "270°",
                        _ => "Normal",
                    };
                    monitor!("Rotação", rotation, "");
                    if let Ok(output6) = output.cast::<IDXGIOutput6>() {
                        if let Ok(desc) = output6.GetDesc1() {
                            let space = match desc.ColorSpace.0 {
                                12 => "HDR (PQ, BT.2020)",
                                0 => "SDR (sRGB)",
                                1 => "SDR (linear, scRGB)",
                                other => return_space(other),
                            };
                            monitor!("Espaço de cor", space, &format!("{} bits por cor", desc.BitsPerColor));
                            if desc.MaxLuminance > 0.0 {
                                monitor!(
                                    "Brilho",
                                    &format!("{:.0} nits no máximo", desc.MaxLuminance),
                                    &format!("mínimo {:.4} nits; quadro inteiro {:.0} nits", desc.MinLuminance, desc.MaxFullFrameLuminance).replace('.', ","),
                                );
                            }
                            let xy = |p: [f32; 2]| format!("({:.3}, {:.3})", p[0], p[1]).replace('.', ",");
                            monitor!("Cores primárias", &format!("R {} G {} B {}", xy(desc.RedPrimary), xy(desc.GreenPrimary), xy(desc.BluePrimary)), &format!("ponto branco {}", xy(desc.WhitePoint)));
                        }
                        if let Ok(flags) = output6.CheckHardwareCompositionSupport() {
                            let mut parts = Vec::new();
                            for (bit, text) in [(1, "tela cheia"), (2, "em janela"), (4, "cursor ampliado")] {
                                if flags & bit != 0 {
                                    parts.push(text);
                                }
                            }
                            monitor!("Composição por hardware", &if parts.is_empty() { "Não".to_string() } else { parts.join(", ") }, "planos de sobreposição: menos trabalho para o DWM");
                        }
                    }
                    if let Some((color, bits)) = hdr {
                        let about = color.about();
                        monitor!("Cor avançada (HDR)", color.text(), &if about.is_empty() { format!("{bits} bits por canal") } else { format!("{bits} bits por canal; {about}") });
                        if let Some(white) = known.white.filter(|_| color == super::Color::On) {
                            monitor!("Brilho do conteúdo SDR", &format!("{white:.0} nits"), "com o HDR ligado");
                        }
                    }
                    // Os modos que a placa oferece para o monitor.
                    let mut count = 0u32;
                    if output.GetDisplayModeList(DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_ENUM_MODES(0), &mut count, None).is_ok() && count > 0 {
                        let mut list = vec![DXGI_MODE_DESC::default(); count as usize];
                        if output.GetDisplayModeList(DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_ENUM_MODES(0), &mut count, Some(list.as_mut_ptr())).is_ok() {
                            list.truncate(count as usize);
                            let hz = |m: &DXGI_MODE_DESC| if m.RefreshRate.Denominator == 0 { 0.0 } else { m.RefreshRate.Numerator as f64 / m.RefreshRate.Denominator as f64 };
                            let fastest = list.iter().map(hz).fold(0.0, f64::max);
                            let largest = list.iter().max_by_key(|m| m.Width as u64 * m.Height as u64);
                            let detail = largest.map_or(String::new(), |m| format!("maior {} × {}; mais rápido {:.0} Hz", m.Width, m.Height, fastest));
                            monitor!("Modos de vídeo", &count.to_string(), &detail);
                        }
                    }
                    if let Some(path) = color_profile(&device).filter(|_| own_profiles) {
                        monitor!("Perfil de cor (ICC)", path.rsplit('\\').next().unwrap_or(&path), &path);
                    }
                    if let Some(pointers) = &pointers {
                        let own = pointers.iter().filter(|known| known.monitor == basic.Monitor).map(|known| (known.pointerDeviceType.0, known.maxActiveContacts, wtext(&known.productString)));
                        for (item, value, detail) in touch_lines(&own.collect::<Vec<_>>()) {
                            monitor!(item, &value, &detail);
                        }
                    } else if displays.len() == 1 && GetSystemMetrics(SM_DIGITIZER) & 0x80 != 0 {
                        // O Windows 7 só responde pelo computador todo: serve se há um monitor só.
                        let (kinds, contacts) = (GetSystemMetrics(SM_DIGITIZER), GetSystemMetrics(SM_MAXIMUMTOUCHES));
                        let kinds = [(3, kinds & 3 != 0), (1, kinds & 12 != 0)].into_iter().filter(|(_, there)| *there).map(|(kind, _)| (kind, contacts as u16, String::new()));
                        for (item, value, detail) in touch_lines(&kinds.collect::<Vec<_>>()) {
                            monitor!(item, &value, &detail);
                        }
                    }
                    if desc.VendorId == crate::gpuvendor::NVIDIA {
                        for (item, value, detail) in crate::gpuvendor::nvidia_screen(&device) {
                            monitor!(item, &value, &detail);
                        }
                    }
                    for (item, value, detail) in known.edid.iter().flat_map(edid_lines) {
                        monitor!(item, &value, &detail);
                    }
                }

                for (_, idle) in unused.iter().filter(|(card, _)| *card == luid) {
                    let sheet = idle.edid.as_ref();
                    let name = Some(&idle.name).filter(|name| !name.is_empty()).or(sheet.map(|edid| &edid.name)).filter(|name| !name.is_empty()).cloned();
                    let best = sheet.and_then(|edid| edid.native).map_or(String::new(), |(x, y, hz)| format!("{x} × {y}, {hz:.0} Hz"));
                    row!("Monitores ligados ao cabo, fora de uso", &name.unwrap_or_else(|| "Monitor".to_string()), idle.connection, &best);
                }

                // Direct3D 12.
                const D3D12: &str = "Direct3D 12";
                if let Some(create) = create12 {
                    let mut raw = std::ptr::null_mut();
                    let mut hr = create(adapter.as_raw(), D3D_FEATURE_LEVEL(0xb000), &ID3D12Device::IID, &mut raw);
                    if hr.is_err() {
                        // Placas só de computação (aceleradores, NPUs).
                        hr = create(adapter.as_raw(), D3D_FEATURE_LEVEL(0x1000), &ID3D12Device::IID, &mut raw);
                    }
                    if hr.is_err() || raw.is_null() {
                        row!(D3D12, "Suporte", "Não", &windows::core::Error::from(hr).message());
                    } else {
                        let device = ID3D12Device::from_raw(raw);
                        direct3d12(&device, &id, emit);
                        encoders(&device, &id, emit);
                    }
                }

                // Direct3D 11.
                const D3D11: &str = "Direct3D 11";
                if let Some(create) = create11 {
                    let levels = [0xc100, 0xc000, 0xb100, 0xb000, 0xa100, 0xa000, 0x9300, 0x9200, 0x9100].map(D3D_FEATURE_LEVEL);
                    let try_create = |list: &[D3D_FEATURE_LEVEL]| {
                        let (mut device, mut level) = (std::ptr::null_mut(), D3D_FEATURE_LEVEL(0));
                        let hr = create(adapter.as_raw(), 0, HMODULE::default(), 0, list.as_ptr(), list.len() as u32, 7, &mut device, &mut level, std::ptr::null_mut());
                        (hr, device, level)
                    };
                    let (mut hr, mut device, mut level) = try_create(&levels);
                    if hr.is_err() {
                        // Windows antigo não conhece os níveis 12_x.
                        (hr, device, level) = try_create(&levels[2..]);
                    }
                    if hr.is_err() || device.is_null() {
                        row!(D3D11, "Suporte", "Não", &windows::core::Error::from(hr).message());
                    } else {
                        let device = ID3D11Device::from_raw(device);
                        row!(D3D11, "Nível de recursos", &feature_level(level.0), "");
                        let mut threading = D3D11_FEATURE_DATA_THREADING::default();
                        if device.CheckFeatureSupport(D3D11_FEATURE_THREADING, &mut threading as *mut _ as *mut c_void, size_of::<D3D11_FEATURE_DATA_THREADING>() as u32).is_ok() {
                            row!(D3D11, "Listas de comandos do driver", yes_no(threading.DriverCommandLists.as_bool()), "o driver grava comandos em várias threads (senão o Direct3D emula)");
                            row!(D3D11, "Criação simultânea de recursos", yes_no(threading.DriverConcurrentCreates.as_bool()), "");
                        }
                        decoders(&device, &id, emit);
                        for (group, output) in &outputs {
                            if let Some((value, detail)) = overlays(output, &device) {
                                row!(group, "Planos de sobreposição", &value, detail);
                            }
                        }
                    }
                }
            }
            Ok(())
        }
    }

    /// Os tamanhos de vídeo que se experimentam, do maior para o menor.
    const FRAMES: [(u32, u32); 6] = [(16384, 16384), (8192, 8192), (8192, 4320), (4096, 4096), (4096, 2304), (1920, 1088)];

    fn frame_text((width, height): (u32, u32)) -> String {
        format!("até {width} × {height}")
    }

    /// O que a placa decodifica sozinha, sem gastar o processador.
    unsafe fn decoders(device: &ID3D11Device, id: &str, emit: &mut dyn FnMut(&[&str])) {
        // Os que o cabeçalho antigo ainda não tinha.
        const fn guid(value: u128) -> GUID {
            GUID::from_u128(value)
        }
        let profiles: [(&str, GUID, DXGI_FORMAT); 23] = [
            ("MPEG-2", D3D11_DECODER_PROFILE_MPEG2_VLD, DXGI_FORMAT_NV12),
            ("MPEG-2 / MPEG-1", GUID::from_u128(0x86695f12_340e_4f04_9fd3_9253dd327460), DXGI_FORMAT_NV12),
            ("MPEG-4 parte 2", D3D11_DECODER_PROFILE_MPEG4PT2_VLD_ADVSIMPLE_NOGMC, DXGI_FORMAT_NV12),
            ("VC-1", D3D11_DECODER_PROFILE_VC1_D2010, DXGI_FORMAT_NV12),
            ("H.264", D3D11_DECODER_PROFILE_H264_VLD_NOFGT, DXGI_FORMAT_NV12),
            ("HEVC (H.265)", D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, DXGI_FORMAT_NV12),
            ("HEVC (H.265) de 10 bits", D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10, DXGI_FORMAT_P010),
            ("HEVC (H.265) de 12 bits", guid(0x1a72925f_0c2c_4f15_96fb_b17d1473603f), DXGI_FORMAT_P016),
            ("HEVC (H.265) 4:2:2 de 10 bits", guid(0x0bac4fe5_1532_4429_a854_f84de04953db), DXGI_FORMAT_Y210),
            ("HEVC (H.265) 4:2:2 de 12 bits", guid(0x55bcac81_f311_4093_a7d0_1cbc0b849bee), DXGI_FORMAT_Y216),
            ("HEVC (H.265) 4:4:4", guid(0x4008018f_f537_4b36_98cf_61af8a2c1a33), DXGI_FORMAT_AYUV),
            ("HEVC (H.265) 4:4:4 de 10 bits", guid(0x0dabeffa_4458_4602_bc03_0795659d617c), DXGI_FORMAT_Y410),
            ("HEVC (H.265) 4:4:4 de 12 bits", guid(0x9798634d_fe9d_48e5_b4da_dbec45b3df01), DXGI_FORMAT_Y416),
            ("VP8", D3D11_DECODER_PROFILE_VP8_VLD, DXGI_FORMAT_NV12),
            ("VP9", D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0, DXGI_FORMAT_NV12),
            ("VP9 de 10 bits", D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2, DXGI_FORMAT_P010),
            ("AV1", D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0, DXGI_FORMAT_NV12),
            ("AV1 de 10 bits", D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0, DXGI_FORMAT_P010),
            ("AV1 4:4:4", D3D11_DECODER_PROFILE_AV1_VLD_PROFILE1, DXGI_FORMAT_AYUV),
            ("AV1 4:4:4 de 10 bits", D3D11_DECODER_PROFILE_AV1_VLD_PROFILE1, DXGI_FORMAT_Y410),
            ("AV1 de 12 bits", D3D11_DECODER_PROFILE_AV1_VLD_12BIT_PROFILE2_420, DXGI_FORMAT_P016),
            ("Motion JPEG", guid(0x725cb506_0c29_43c4_9440_8e9397903a04), DXGI_FORMAT_NV12),
            ("Motion JPEG 4:2:2", guid(0x5b77b9cd_1a35_4c30_9fd8_ef4b60c035dd), DXGI_FORMAT_YUY2),
        ];
        let Ok(video) = device.cast::<ID3D11VideoDevice>() else { return };
        unsafe {
            for (name, profile, format) in profiles {
                if !video.CheckVideoDecoderFormat(&profile, format).is_ok_and(|on| on.as_bool()) {
                    continue;
                }
                let fits = |&(width, height): &(u32, u32)| {
                    let desc = D3D11_VIDEO_DECODER_DESC { Guid: profile, SampleWidth: width, SampleHeight: height, OutputFormat: format };
                    video.GetVideoDecoderConfigCount(&desc).is_ok_and(|count| count > 0)
                };
                let largest = FRAMES.iter().copied().find(|frame| fits(frame)).map_or(String::new(), frame_text);
                emit(&["R", id, "Vídeo", &format!("Decodifica {name}"), "Sim", &largest]);
            }
        }
    }

    /// O que a placa codifica sozinha, pelo que diz ao Direct3D 12 (Windows 11).
    unsafe fn encoders(device: &ID3D12Device, id: &str, emit: &mut dyn FnMut(&[&str])) {
        // `ID3D12VideoDevice`: a primeira função depois das três de toda interface.
        const VIDEO_DEVICE: GUID = GUID::from_u128(0x1f052807_0b46_4acc_8a89_364f793718a4);
        type Check = unsafe extern "system" fn(*mut c_void, i32, *mut c_void, u32) -> HRESULT;
        #[repr(C)]
        struct Codec {
            node: u32,
            codec: i32,
            supported: i32,
        }
        /// O formato que entra, com o perfil pedido (um número, por ponteiro).
        #[repr(C)]
        struct Input {
            node: u32,
            codec: i32,
            profile_size: u32,
            profile: *mut i32,
            format: DXGI_FORMAT,
            supported: i32,
        }
        #[repr(C)]
        struct Ratios {
            node: u32,
            codec: i32,
            count: u32,
        }
        #[repr(C)]
        struct Resolution {
            node: u32,
            codec: i32,
            count: u32,
            supported: i32,
            min: [u32; 2],
            max: [u32; 2],
            multiple: [u32; 2],
            ratios: *mut [u32; 2],
        }
        unsafe {
            let mut raw = std::ptr::null_mut();
            if device.query(&VIDEO_DEVICE, &mut raw).is_err() || raw.is_null() {
                return;
            }
            // Solta a interface ao sair.
            let video = windows::core::IUnknown::from_raw(raw);
            let check: Check = std::mem::transmute(*(*(raw as *const *const usize)).add(3));
            let ask = |kind: i32, data: *mut c_void, size: usize| check(video.as_raw(), kind, data, size as u32).is_ok();
            for (codec, name) in [(0, "H.264"), (1, "HEVC (H.265)"), (2, "AV1")] {
                let mut support = Codec { node: 0, codec, supported: 0 };
                if !ask(33, &mut support as *mut _ as *mut c_void, size_of::<Codec>()) || support.supported == 0 {
                    continue;
                }
                let mut ratios = Ratios { node: 0, codec, count: 0 };
                let mut largest = String::new();
                if ask(35, &mut ratios as *mut _ as *mut c_void, size_of::<Ratios>()) {
                    let mut list = vec![[0u32; 2]; ratios.count.min(256) as usize + 1];
                    let mut size = Resolution { node: 0, codec, count: ratios.count.min(256), supported: 0, min: [0; 2], max: [0; 2], multiple: [0; 2], ratios: list.as_mut_ptr() };
                    if ask(36, &mut size as *mut _ as *mut c_void, size_of::<Resolution>()) && size.supported != 0 && size.max[0] > 0 {
                        largest = frame_text((size.max[0], size.max[1]));
                    }
                }
                let kinds: &[(i32, DXGI_FORMAT, &str)] = match codec {
                    0 => &[(2, DXGI_FORMAT_P010, "10 bits")],
                    1 => &[(1, DXGI_FORMAT_P010, "10 bits"), (3, DXGI_FORMAT_Y210, "4:2:2 de 10 bits"), (5, DXGI_FORMAT_AYUV, "4:4:4"), (6, DXGI_FORMAT_Y410, "4:4:4 de 10 bits")],
                    _ => &[(0, DXGI_FORMAT_P010, "10 bits"), (1, DXGI_FORMAT_AYUV, "4:4:4"), (1, DXGI_FORMAT_Y410, "4:4:4 de 10 bits")],
                };
                let accepts = |&&(mut profile, format, _): &&(i32, DXGI_FORMAT, &str)| {
                    let mut input = Input { node: 0, codec, profile_size: 4, profile: &mut profile, format, supported: 0 };
                    ask(37, &mut input as *mut _ as *mut c_void, size_of::<Input>()) && input.supported != 0
                };
                let more: Vec<&str> = kinds.iter().filter(accepts).map(|(.., name)| *name).collect();
                if !more.is_empty() {
                    largest = [largest, format!("também em {}", more.join(", "))].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                }
                emit(&["R", id, "Vídeo", &format!("Codifica {name}"), "Sim", &largest]);
            }
        }
    }

    fn return_space(value: i32) -> &'static str {
        match value {
            2 => "SDR (estúdio)",
            13 | 14 => "HDR (PQ, BT.2020, estúdio)",
            17 | 18 => "HDR (HLG)",
            _ => "Outro",
        }
    }

    /// Tudo o que o Direct3D 12 conta da placa.
    unsafe fn direct3d12(device: &ID3D12Device, id: &str, emit: &mut dyn FnMut(&[&str])) {
        macro_rules! row {
            ($item:expr, $value:expr, $detail:expr $(,)?) => {
                emit(&["R", id, "Direct3D 12", $item, $value, $detail])
            };
        }
        unsafe {
            // O nível de recursos mais alto (12_2 = DirectX 12 Ultimate).
            for list in [&[0xc200, 0xc100, 0xc000, 0xb100, 0xb000, 0x1000][..], &[0xc100, 0xc000, 0xb100, 0xb000][..]] {
                let levels: Vec<D3D_FEATURE_LEVEL> = list.iter().map(|&l| D3D_FEATURE_LEVEL(l)).collect();
                let mut data = D3D12_FEATURE_DATA_FEATURE_LEVELS { NumFeatureLevels: levels.len() as u32, pFeatureLevelsRequested: levels.as_ptr(), MaxSupportedFeatureLevel: D3D_FEATURE_LEVEL(0) };
                if device.CheckFeatureSupport(D3D12_FEATURE_FEATURE_LEVELS, &mut data as *mut _ as *mut c_void, size_of::<D3D12_FEATURE_DATA_FEATURE_LEVELS>() as u32).is_ok() {
                    let level = data.MaxSupportedFeatureLevel.0;
                    let note = if level >= 0xc200 { "DirectX 12 Ultimate" } else { "" };
                    row!("Nível de recursos máximo", &feature_level(level), note);
                    break;
                }
            }
            // Shader Model: pergunta do mais novo para o mais velho (o runtime recusa o que não conhece).
            for model in (0x51..=0x69).rev() {
                let mut data = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL(model) };
                if device.CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &mut data as *mut _ as *mut c_void, size_of::<D3D12_FEATURE_DATA_SHADER_MODEL>() as u32).is_ok() {
                    let highest = data.HighestShaderModel.0;
                    row!("Shader Model máximo", &format!("{}.{}", highest >> 4, highest & 0xF), "");
                    break;
                }
            }
            for version in (1..=3).rev() {
                let mut data = D3D12_FEATURE_DATA_ROOT_SIGNATURE { HighestVersion: D3D_ROOT_SIGNATURE_VERSION(version) };
                if device.CheckFeatureSupport(D3D12_FEATURE_ROOT_SIGNATURE, &mut data as *mut _ as *mut c_void, size_of::<D3D12_FEATURE_DATA_ROOT_SIGNATURE>() as u32).is_ok() {
                    row!("Assinatura raiz", &format!("1.{}", data.HighestVersion.0 - 1), "");
                    break;
                }
            }
            if let Some(o5) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>(device, D3D12_FEATURE_D3D12_OPTIONS5) {
                row!("Ray tracing (DXR)", &tier(o5.RaytracingTier.0, &[(10, "Tier 1.0"), (11, "Tier 1.1"), (12, "Tier 1.2")]), "");
                row!("Render passes", &tier(o5.RenderPassesTier.0, &[(1, "Tier 1"), (2, "Tier 2")]), "");
            }
            if let Some(o7) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS7>(device, D3D12_FEATURE_D3D12_OPTIONS7) {
                row!("Mesh shaders", &tier(o7.MeshShaderTier.0, &[(10, "Tier 1")]), "");
                row!("Sampler feedback", &tier(o7.SamplerFeedbackTier.0, &[(90, "Tier 0.9"), (100, "Tier 1.0")]), "");
            }
            if let Some(o6) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS6>(device, D3D12_FEATURE_D3D12_OPTIONS6) {
                let detail = if o6.ShadingRateImageTileSize > 0 { format!("blocos de {} pixels", o6.ShadingRateImageTileSize) } else { String::new() };
                row!("Variable Rate Shading", &tier(o6.VariableShadingRateTier.0, &[(1, "Tier 1"), (2, "Tier 2")]), &detail);
            }
            if let Some(o21) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS21>(device, D3D12_FEATURE_D3D12_OPTIONS21) {
                row!("Work graphs", &tier(o21.WorkGraphsTier.0, &[(10, "Tier 1.0"), (11, "Tier 1.1")]), "");
                row!("Execute indirect", &tier(o21.ExecuteIndirectTier.0, &[(10, "Tier 1.0"), (11, "Tier 1.1")]), "a placa monta sozinha a lista do que desenhar");
            }
            if let Some(o9) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS9>(device, D3D12_FEATURE_D3D12_OPTIONS9) {
                row!("Multiplicação de matrizes por wave (WaveMMA)", &tier(o9.WaveMMATier.0, &[(10, "Tier 1.0")]), "");
                row!("Atômicos de 64 bits", yes_no(o9.AtomicInt64OnTypedResourceSupported.as_bool()), "");
            }
            if let Some(o12) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>(device, D3D12_FEATURE_D3D12_OPTIONS12) {
                row!("Barreiras aprimoradas", yes_no(o12.EnhancedBarriersSupported.as_bool()), "");
            }
            if let Some(o16) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>(device, D3D12_FEATURE_D3D12_OPTIONS16) {
                row!("Heap de upload na GPU", yes_no(o16.GPUUploadHeapSupported.as_bool()), "a CPU escreve direto na VRAM (Resizable BAR ligado)");
            }
            if let Some(o) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS>(device, D3D12_FEATURE_D3D12_OPTIONS) {
                row!("Vinculação de recursos", &tier(o.ResourceBindingTier.0, &[(1, "Tier 1"), (2, "Tier 2"), (3, "Tier 3")]), "");
                row!("Recursos esparsos (tiled)", &tier(o.TiledResourcesTier.0, &[(1, "Tier 1"), (2, "Tier 2"), (3, "Tier 3"), (4, "Tier 4")]), "");
                row!("Rasterização conservadora", &tier(o.ConservativeRasterizationTier.0, &[(1, "Tier 1"), (2, "Tier 2"), (3, "Tier 3")]), "");
                row!("Heap de recursos", &tier(o.ResourceHeapTier.0, &[(1, "Tier 1"), (2, "Tier 2")]), "");
                row!("Rasterizer ordered views (ROV)", yes_no(o.ROVsSupported.as_bool()), "");
                row!("Precisão dupla (FP64)", yes_no(o.DoublePrecisionFloatShaderOps.as_bool()), "");
                let precision = o.MinPrecisionSupport.0;
                let mut parts = Vec::new();
                if precision & 2 != 0 {
                    parts.push("16 bits");
                }
                if precision & 1 != 0 {
                    parts.push("10 bits");
                }
                row!("Precisão reduzida", &if parts.is_empty() { "Não".to_string() } else { parts.join(", ") }, "contas em meia precisão, mais rápidas");
            }
            if let Some(o1) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS1>(device, D3D12_FEATURE_D3D12_OPTIONS1) {
                row!(
                    "Operações de wave",
                    yes_no(o1.WaveOps.as_bool()),
                    &format!("largura {}–{} lanes; {} lanes no total", o1.WaveLaneCountMin, o1.WaveLaneCountMax, super::thousands(o1.TotalLaneCount as u64)),
                );
                row!("Inteiros de 64 bits", yes_no(o1.Int64ShaderOps.as_bool()), "");
            }
            if let Some(o3) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS3>(device, D3D12_FEATURE_D3D12_OPTIONS3) {
                row!("Coordenadas baricêntricas", yes_no(o3.BarycentricsSupported.as_bool()), "");
                row!("Instanciação de vistas", &tier(o3.ViewInstancingTier.0, &[(1, "Tier 1"), (2, "Tier 2"), (3, "Tier 3")]), "VR e várias telas num passo só");
            }
            if let Some(o2) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS2>(device, D3D12_FEATURE_D3D12_OPTIONS2) {
                row!("Teste de limites de profundidade", yes_no(o2.DepthBoundsTestSupported.as_bool()), "");
                row!("Posições de amostra programáveis", &tier(o2.ProgrammableSamplePositionsTier.0, &[(1, "Tier 1"), (2, "Tier 2")]), "");
            }
            if let Some(o4) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS4>(device, D3D12_FEATURE_D3D12_OPTIONS4) {
                row!("Contas nativas de 16 bits", yes_no(o4.Native16BitShaderOpsSupported.as_bool()), "");
                row!("Recursos compartilhados", &tier(o4.SharedResourceCompatibilityTier.0 + 1, &[(1, "Tier 0"), (2, "Tier 1"), (3, "Tier 2")]), "o que se pode dividir com outros programas e com o Direct3D 11");
            }
            if let Some(o8) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS8>(device, D3D12_FEATURE_D3D12_OPTIONS8) {
                row!("Texturas comprimidas de tamanho livre", yes_no(o8.UnalignedBlockTexturesSupported.as_bool()), "");
            }
            if let Some(o10) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS10>(device, D3D12_FEATURE_D3D12_OPTIONS10) {
                row!("Taxa de sombreamento por mesh shader", yes_no(o10.MeshShaderPerPrimitiveShadingRateSupported.as_bool()), "");
            }
            if let Some(o11) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS11>(device, D3D12_FEATURE_D3D12_OPTIONS11) {
                row!("Atômicos de 64 bits no heap de descritores", yes_no(o11.AtomicInt64OnDescriptorHeapResourceSupported.as_bool()), "");
            }
            if let Some(o13) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS13>(device, D3D12_FEATURE_D3D12_OPTIONS13) {
                row!("Cópia entre texturas de dimensões diferentes", yes_no(o13.TextureCopyBetweenDimensionsSupported.as_bool()), "");
            }
            if let Some(o14) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS14>(device, D3D12_FEATURE_D3D12_OPTIONS14) {
                row!("Operações avançadas de textura", yes_no(o14.AdvancedTextureOpsSupported.as_bool()), "Shader Model 6.7");
                row!("Texturas MSAA graváveis", yes_no(o14.WriteableMSAATexturesSupported.as_bool()), "");
            }
            if let Some(o15) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS15>(device, D3D12_FEATURE_D3D12_OPTIONS15) {
                row!("Leques de triângulos", yes_no(o15.TriangleFanSupported.as_bool()), "");
            }
            if let Some(o19) = feature::<D3D12_FEATURE_DATA_D3D12_OPTIONS19>(device, D3D12_FEATURE_D3D12_OPTIONS19) {
                row!("Maior heap de descritores", &super::thousands(o19.MaxViewDescriptorHeapSize as u64), &format!("amostradores: {}", super::thousands(o19.MaxSamplerDescriptorHeapSize as u64)));
            }
            if let Some(arch) = feature::<D3D12_FEATURE_DATA_ARCHITECTURE1>(device, D3D12_FEATURE_ARCHITECTURE1) {
                if arch.UMA.as_bool() {
                    emit(&["U", id]);
                }
                let detail = format!("coerente com o cache: {}; desenho por blocos: {}", yes_no(arch.CacheCoherentUMA.as_bool()).to_lowercase(), yes_no(arch.TileBasedRenderer.as_bool()).to_lowercase());
                row!("Memória unificada (UMA)", yes_no(arch.UMA.as_bool()), &detail);
            }
            if let Some(va) = feature::<D3D12_FEATURE_DATA_GPU_VIRTUAL_ADDRESS_SUPPORT>(device, D3D12_FEATURE_GPU_VIRTUAL_ADDRESS_SUPPORT) {
                row!("Endereço virtual da GPU", &format!("{} bits por processo", va.MaxGPUVirtualAddressBitsPerProcess), &format!("{} bits por recurso", va.MaxGPUVirtualAddressBitsPerResource));
            }
            let nodes = device.GetNodeCount();
            if nodes > 1 {
                row!("GPUs ligadas (nós)", &nodes.to_string(), "");
            }
        }
    }
}

/// O limite de um segmento de memória. As placas desenhadas por software dizem o
/// maior número que cabe ali, que é "sem limite": 0, o mesmo que não informado.
fn ceiling(limit: u64) -> u64 {
    if limit >= 1 << 50 { 0 } else { limit }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cor_avancada_nao_e_so_hdr() {
        let old = [0u32, 1, 3, 7, 9].map(|flags| color_state(flags, None));
        assert_eq!(old, [Color::Unsupported, Color::Off, Color::On, Color::Managed, Color::Blocked]);
        // O Windows 11 24H2 diz o modo; os bits antigos deixam de valer.
        let new = [(0x11, 2), (0x43, 1), (0x11, 0), (0x31, 0), (0x19, 0), (0x40, 0)].map(|reply| color_state(3, Some(reply)));
        assert_eq!(new, [Color::On, Color::Managed, Color::Off, Color::Waiting, Color::Blocked, Color::Unsupported]);
        // Um modo que ainda não existe fica com os bits antigos.
        assert_eq!(color_state(3, Some((0, 9))), Color::On);
    }

    #[test]
    fn travamentos_por_driver() {
        let event = |driver: &str, time| crate::eventlog::Event { id: 4101, time, data: vec![(String::new(), driver.to_string())], ..Default::default() };
        assert_eq!(hangs(&[], "01/01/2026").value, "Nenhum");
        let l = hangs(&[event("nvlddmkm", 3), event("igfx", 2), event("nvlddmkm", 1)], "01/01/2026");
        assert!(l.value == "3" && l.detail.starts_with("nvlddmkm: 2, igfx: 1 · "), "{}", l.detail);
        assert!(hangs(&[event("nvlddmkm", 3)], "x").detail.starts_with("nvlddmkm · "));
        assert!(hangs(&[event("", 3)], "x").detail.starts_with("o driver"));
    }

    #[test]
    fn segmento_sem_limite() {
        assert_eq!([ceiling(8 << 30), ceiling(u64::MAX), ceiling(u64::MAX - 0xFFF), ceiling(0)], [8 << 30, 0, 0, 0]);
    }

    /// A dedicada de um notebook é perguntada ao abrir o programa, mesmo parada;
    /// depois, só se não for acordá-la nem impedi-la de descansar.
    #[test]
    fn quando_perguntar_a_placa() {
        let ago = |seconds: u64| Some(Duration::from_secs(seconds));
        assert!(due(false, Some(false), false, None) && due(false, None, false, None));
        assert!(due(true, Some(false), false, ago(1)) && due(true, None, false, ago(1)));
        assert!(!due(false, Some(false), true, ago(600)) && !due(false, None, true, ago(600)));
        assert!(due(false, Some(true), true, ago(1)) && !due(false, Some(true), false, ago(5)) && due(false, Some(true), false, ago(30)));
        assert_eq!(pnp_id("\\Registry\\Machine\\SYSTEM\\CurrentControlSet\\Enum\\PCI\\VEN_10DE&DEV_1F91\\4&1\\Device Parameters"), Some("PCI\\VEN_10DE&DEV_1F91\\4&1"));
        assert_eq!(pnp_id("PCI\\VEN_10DE"), None);
    }

    #[test]
    fn toque_e_caneta() {
        let lines = probe::touch_lines(&[(3, 10, "Painel".into()), (1, 1, "Painel".into()), (4, 5, "Touchpad".into())]);
        assert_eq!(lines.iter().map(|(item, value, _)| (*item, value.as_str())).collect::<Vec<_>>(), [("Toque na tela", "10 toques ao mesmo tempo"), ("Caneta na tela", "Sim")]);
        assert_eq!(probe::touch_lines(&[])[0].1, "Não");
    }

    /// A ficha do monitor em texto: o tamanho em polegadas e a densidade.
    #[test]
    fn ficha_do_monitor_em_texto() {
        let edid = crate::edid::Edid { maker: "DEL".into(), product: 0x40F4, size: (60, 34), millimeters: (597, 336), native: Some((2560, 1440, 59.951)), vertical: Some((48, 165)), year: 2021, week: 12, digital: true, version: "1.4".into(), ..Default::default() };
        let lines = probe::edid_lines(&edid);
        let has = |name: &str, value: &str| lines.iter().any(|(item, text, _)| *item == name && text == value);
        assert!(has("Fabricante do monitor", "Dell") && has("Tamanho da tela", "27,0\"") && has("Densidade", "109 PPI") && has("Frequências aceitas", "48 – 165 Hz"), "{lines:?}");
    }

    /// Lê as placas do computador em que o teste roda e as mostra (`--nocapture`).
    #[test]
    fn placas_desta_maquina() {
        for (luid, sources) in enum_adapters() {
            let adapter = read_adapter(luid, sources);
            for l in adapter.info.iter().chain(&adapter.chip) {
                println!("{} · {} = {} ({})", adapter.name, l.item, l.value, l.detail);
            }
        }
        let mut cards = Vec::new();
        let mut emit = |fields: &[&str]| println!("{}", fields.join(" | "));
        if let Err(error) = unsafe { probe::run(&mut emit, &mut cards, &mut Vec::new()) } {
            println!("DXGI: {error}");
        }
        unsafe { crate::gpuapis::run(&cards, &mut emit) };
    }

    #[test]
    fn luid_vai_e_volta() {
        let key = 0x0000_0001_0000_C3F2u64;
        assert_eq!(luid_key(luid_of(key)), key);
        assert_eq!(luid_key(LUID { LowPart: 0xC3F2, HighPart: -1 }), 0xFFFF_FFFF_0000_C3F2);
    }

    #[test]
    fn versoes_e_niveis() {
        assert_eq!(quad_version(32 << 48 | 15 << 16 | 6094), "32.0.15.6094");
        assert_eq!(probe::feature_level(0xc200), "12_2");
        assert_eq!(probe::feature_level(0xb100), "11_1");
        assert_eq!(probe::feature_level(0x1000), "1_0 Core (só computação)");
    }

    #[test]
    fn tamanhos_e_taxas() {
        assert_eq!(size(8 << 30), "8,0 GB");
        assert_eq!(size(512 << 20), "512 MB");
        assert_eq!(rate(1.5 * (1u64 << 30) as f64), "1,50 GB/s");
        assert_eq!(rate(300.0 * (1u64 << 20) as f64), "300 MB/s");
    }

    #[test]
    fn json_do_manifesto() {
        let text = r#"{ "file_format_version": "1.0.0", "ICD": { "library_path": ".\\nvoglv64.dll", "api_version": "1.3.280" } }"#;
        assert_eq!(json_field(text, "api_version"), "1.3.280");
        assert_eq!(json_field(text, "library_path"), ".\\nvoglv64.dll");
        assert_eq!(json_field(text, "ausente"), "");
    }

    #[test]
    fn preferencias_do_directx() {
        let map = settings_map("SwapEffectUpgradeEnable=1;VRROptimizeEnable=0;");
        assert_eq!(map.get("SwapEffectUpgradeEnable").map(String::as_str), Some("1"));
        assert_eq!(map.get("VRROptimizeEnable").map(String::as_str), Some("0"));
    }

    #[test]
    fn saida_do_auxiliar() {
        let probe = parse_probe("N\tC3F2\tPlaca X\nR\tC3F2\tDirect3D 12\tShader Model máximo\t6.8\t\nU\tC3F2\nS\tDirectX no sistema\tTearing\tSim\t\nE\tfalhou algo\nlixo\n");
        assert_eq!(probe.names, vec![(0xC3F2, "Placa X".to_string())]);
        assert_eq!(probe.rows.len(), 1);
        assert_eq!(probe.rows[0].2.value, "6.8");
        assert!(probe.unified.contains(&0xC3F2));
        assert_eq!(probe.system.len(), 1);
        assert_eq!(probe.errors, vec!["falhou algo".to_string()]);
    }

    /// O corte acompanha as casas: o que arredondaria para zero some.
    #[test]
    fn casas_decimais_do_uso() {
        set_decimals(2);
        assert_eq!(usage_text(0.004), None);
        assert_eq!(usage_text(0.006).as_deref(), Some("0,01"));
        assert_eq!(usage_text(12.5).as_deref(), Some("12,50"));
        set_decimals(0);
        assert_eq!(usage_text(0.4), None);
        assert_eq!(usage_text(0.6).as_deref(), Some("1"));
        set_decimals(4);
        assert_eq!(usage_text(0.0002).as_deref(), Some("0,0002"));
        assert_eq!(usage_text(0.00004), None);
        set_decimals(9);
        assert_eq!(decimals(), 4);
        set_decimals(2);
    }

    #[test]
    fn grupos_de_motores() {
        assert_eq!(engine_group("3D", 1), "3D");
        assert_eq!(engine_group("Copy", 6), "Cópia");
        assert_eq!(engine_group("Compute_0", 0), "Computação");
        assert_eq!(engine_group("Compute_1", 0), "Computação 1");
        assert_eq!(engine_group("VideoDecode", 2), "Decodificação de vídeo");
        assert_eq!(engine_group("", 3), "Codificação de vídeo");
        assert_eq!(engine_group("High Priority 3D", 1), "High Priority 3D");
    }

    #[test]
    fn percentual_da_memoria() {
        assert_eq!(percent(0, 0), 0.0);
        assert_eq!(percent(1 << 30, 4 << 30), 25.0);
        assert_eq!(percent(5, 4), 100.0);
    }

    #[test]
    fn pid_da_linha() {
        assert_eq!(row_pid("gpuproc|1234|C3F2"), 1234);
        assert_eq!(row_pid("C3F2|0|Temperatura"), 0);
    }

    #[test]
    fn endereco_so_do_que_esta_no_pci() {
        let at = |bus, device, function| on_pci(&D3DKMT_ADAPTERADDRESS { BusNumber: bus, DeviceNumber: device, FunctionNumber: function });
        assert!(at(0, 2, 0) && at(1, 31, 7));
        assert!(!at(0, 22048, 57543) && !at(u32::MAX, 0, 0));
    }
}
