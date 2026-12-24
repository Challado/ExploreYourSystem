//! O que cada placa de vídeo oferece ao Vulkan, ao OpenCL e ao OpenGL. Roda só no
//! processo auxiliar de `gpu`: cada pergunta carrega um driver inteiro, e um
//! driver com defeito leva só o auxiliar.
//!
//! As três bibliotecas são chamadas direto, e só da pasta do sistema.

use std::ffi::{c_char, c_void};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{GetDC, HDC};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP};
use windows::core::w;

use crate::compat::load;
use crate::gpuvendor::symbol;

/// Uma placa que o DXGI já mostrou: o LUID, o fabricante e o nome.
pub struct Card {
    pub luid: u64,
    pub vendor: u32,
    pub name: String,
}

type Emit<'a> = &'a mut dyn FnMut(&[&str]);

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&bytes[..bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len())]).trim().to_string()
}

fn u32_at(d: &[u8], at: usize) -> u32 {
    d.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_at(d: &[u8], at: usize) -> u64 {
    u32_at(d, at) as u64 | (u32_at(d, at + 4) as u64) << 32
}

fn yes_no(on: bool) -> &'static str {
    if on { "Sim" } else { "Não" }
}

/// Pergunta a cada biblioteca. `emit` escreve uma linha do auxiliar.
///
/// # Safety
/// Carrega e chama os drivers instalados.
pub unsafe fn run(cards: &[Card], emit: Emit) {
    unsafe {
        vulkan(cards, emit);
        opengl(emit);
        opencl(cards, emit);
    }
}

// --- Vulkan -------------------------------------------------------------------------------

/// Um cabeçalho das estruturas do Vulkan: o tipo e a próxima.
#[repr(C)]
struct Head {
    kind: i32,
    next: *mut c_void,
}

#[repr(C)]
struct ApplicationInfo {
    head: Head,
    name: *const c_char,
    version: u32,
    engine: *const c_char,
    engine_version: u32,
    api: u32,
}

#[repr(C)]
struct InstanceInfo {
    head: Head,
    flags: u32,
    application: *const ApplicationInfo,
    layers: u32,
    layer_names: *const c_void,
    extensions: u32,
    extension_names: *const c_void,
}

/// `VkPhysicalDeviceProperties`: 824 bytes, alinhados como os limites de 64 bits.
#[repr(C, align(8))]
struct Properties([u8; 824]);

#[repr(C)]
struct Properties2 {
    head: Head,
    properties: Properties,
}

/// `VkPhysicalDeviceIDProperties`.
#[repr(C)]
struct IdProperties {
    head: Head,
    device: [u8; 16],
    driver: [u8; 16],
    luid: [u8; 8],
    node: u32,
    luid_valid: u32,
}

/// `VkPhysicalDeviceDriverProperties`.
#[repr(C)]
struct DriverProperties {
    head: Head,
    id: i32,
    name: [u8; 256],
    info: [u8; 256],
    conformance: [u8; 4],
}

/// Uma versão do Vulkan como ele a guarda: 7, 10 e 12 bits.
fn api_version(raw: u32) -> String {
    format!("{}.{}.{}", raw >> 22 & 0x7F, raw >> 12 & 0x3FF, raw & 0xFFF)
}

/// Os codecs que as extensões de vídeo citam.
fn video_codecs(extensions: &[String], way: &str) -> String {
    let codecs = [("h264", "H.264"), ("h265", "HEVC"), ("vp9", "VP9"), ("av1", "AV1")];
    codecs.iter().filter(|(code, _)| extensions.contains(&format!("VK_KHR_video_{way}_{code}"))).map(|(_, name)| *name).collect::<Vec<_>>().join(", ")
}

unsafe fn vulkan(cards: &[Card], emit: Emit) {
    type Create = unsafe extern "system" fn(*const InstanceInfo, *const c_void, *mut *mut c_void) -> i32;
    type Destroy = unsafe extern "system" fn(*mut c_void, *const c_void);
    type Enumerate = unsafe extern "system" fn(*mut c_void, *mut u32, *mut *mut c_void) -> i32;
    type Get = unsafe extern "system" fn(*mut c_void, *mut Properties);
    type Get2 = unsafe extern "system" fn(*mut c_void, *mut Properties2);
    type Extensions = unsafe extern "system" fn(*mut c_void, *const c_char, *mut u32, *mut [u8; 260]) -> i32;
    let Some(module) = load("vulkan-1.dll") else { return };
    unsafe {
        let (Some(create), Some(destroy), Some(enumerate), Some(get)) = (
            symbol::<Create>(module, "vkCreateInstance"),
            symbol::<Destroy>(module, "vkDestroyInstance"),
            symbol::<Enumerate>(module, "vkEnumeratePhysicalDevices"),
            symbol::<Get>(module, "vkGetPhysicalDeviceProperties"),
        ) else {
            return;
        };
        let get2: Option<Get2> = symbol(module, "vkGetPhysicalDeviceProperties2");
        let list_extensions: Option<Extensions> = symbol(module, "vkEnumerateDeviceExtensionProperties");
        let mut instance = std::ptr::null_mut();
        // Um carregador antigo só conhece a 1.0.
        let modern = [1u32, 0].into_iter().find(|minor| {
            let application = ApplicationInfo { head: Head { kind: 0, next: std::ptr::null_mut() }, name: std::ptr::null(), version: 0, engine: std::ptr::null(), engine_version: 0, api: 1 << 22 | minor << 12 };
            let info = InstanceInfo { head: Head { kind: 1, next: std::ptr::null_mut() }, flags: 0, application: &application, layers: 0, layer_names: std::ptr::null(), extensions: 0, extension_names: std::ptr::null() };
            create(&info, std::ptr::null(), &mut instance) == 0 && !instance.is_null()
        });
        let Some(modern) = modern else { return };
        let mut devices = [std::ptr::null_mut(); 16];
        let mut count = devices.len() as u32;
        // 5 = havia mais do que coube.
        if !matches!(enumerate(instance, &mut count, devices.as_mut_ptr()), 0 | 5) {
            count = 0;
        }
        for &device in &devices[..count.min(16) as usize] {
            let mut base = Box::new(Properties([0; 824]));
            get(device, &mut *base);
            let api = u32_at(&base.0, 0);
            let mut extensions: Vec<String> = Vec::new();
            let mut total = 0;
            if let Some(f) = list_extensions
                && f(device, std::ptr::null(), &mut total, std::ptr::null_mut()) == 0
            {
                let mut list = vec![[0u8; 260]; total as usize];
                if f(device, std::ptr::null(), &mut total, list.as_mut_ptr()) == 0 {
                    extensions = list.iter().take(total as usize).map(|entry| text(&entry[..256])).collect();
                }
            }
            let has = |name: &str| extensions.iter().any(|known| known == name);
            // Quem é ela para o Windows, e o driver nas palavras dele.
            let mut driver = DriverProperties { head: Head { kind: 1_000_196_000, next: std::ptr::null_mut() }, id: 0, name: [0; 256], info: [0; 256], conformance: [0; 4] };
            let named = api >> 12 >= 1 << 10 | 2 || has("VK_KHR_driver_properties");
            let next = if named { &mut driver as *mut _ as *mut c_void } else { std::ptr::null_mut() };
            let mut id = IdProperties { head: Head { kind: 1_000_071_004, next }, device: [0; 16], driver: [0; 16], luid: [0; 8], node: 0, luid_valid: 0 };
            if let Some(f) = get2.filter(|_| modern == 1 && api >> 12 >= 1 << 10 | 1) {
                let mut all = Box::new(Properties2 { head: Head { kind: 1_000_059_001, next: &mut id as *mut _ as *mut c_void }, properties: Properties([0; 824]) });
                f(device, &mut *all);
            }
            let name = text(&base.0[20..276]);
            let luid = (id.luid_valid != 0).then(|| u64_at(&id.luid, 0));
            let Some(card) = owner(cards, luid, u32_at(&base.0, 8), &name) else { continue };
            let card = format!("{:X}", card.luid);
            let mut row = |item: &str, value: &str, detail: &str| emit(&["R", &card, "Vulkan", item, value, detail]);
            row("Versão do Vulkan", &api_version(api), &name);
            let (maker, version) = (text(&driver.name), text(&driver.info));
            if !maker.is_empty() {
                row("Driver", &maker, &version);
            }
            row("Extensões", &extensions.len().to_string(), "");
            row("Maior textura", &format!("{0} × {0}", u32_at(&base.0, 296 + 4)), "");
            if !extensions.is_empty() {
                row("Ray tracing", yes_no(has("VK_KHR_ray_tracing_pipeline") || has("VK_KHR_ray_query")), "");
                row("Mesh shaders", yes_no(has("VK_EXT_mesh_shader")), "");
                row("Taxa de sombreamento variável", yes_no(has("VK_KHR_fragment_shading_rate")), "");
                row("Matrizes cooperativas (IA)", yes_no(has("VK_KHR_cooperative_matrix")), "");
            }
            for (item, way) in [("Decodificação de vídeo", "decode"), ("Codificação de vídeo", "encode")] {
                let codecs = video_codecs(&extensions, way);
                if !codecs.is_empty() {
                    row(item, &codecs, "");
                }
            }
        }
        destroy(instance, std::ptr::null());
    }
}

/// De qual placa é um dispositivo: o LUID; sem ele, o nome, ou o fabricante quando
/// só há uma placa dele.
fn owner<'a>(cards: &'a [Card], luid: Option<u64>, vendor: u32, name: &str) -> Option<&'a Card> {
    if let Some(luid) = luid {
        return cards.iter().find(|card| card.luid == luid);
    }
    let plain = |text: &str| text.replace("(R)", "").replace("(TM)", "").to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    let same = |card: &&Card| card.vendor == vendor && !name.is_empty() && plain(&card.name) == plain(name);
    cards.iter().find(same).or_else(|| {
        let mut all = cards.iter().filter(|card| card.vendor == vendor);
        all.next().filter(|_| all.next().is_none())
    })
}

// --- OpenCL ---------------------------------------------------------------------------------

unsafe fn opencl(cards: &[Card], emit: Emit) {
    type Platforms = unsafe extern "system" fn(u32, *mut *mut c_void, *mut u32) -> i32;
    type Devices = unsafe extern "system" fn(*mut c_void, u64, u32, *mut *mut c_void, *mut u32) -> i32;
    type Info = unsafe extern "system" fn(*mut c_void, u32, usize, *mut c_void, *mut usize) -> i32;
    let Some(module) = load("OpenCL.dll") else { return };
    unsafe {
        let (Some(platforms), Some(devices), Some(info)) = (symbol::<Platforms>(module, "clGetPlatformIDs"), symbol::<Devices>(module, "clGetDeviceIDs"), symbol::<Info>(module, "clGetDeviceInfo")) else { return };
        let mut list = [std::ptr::null_mut(); 16];
        let mut count = 0;
        if platforms(16, list.as_mut_ptr(), &mut count) != 0 {
            return;
        }
        for &platform in &list[..count.min(16) as usize] {
            let mut found = [std::ptr::null_mut(); 32];
            let mut total = 0;
            // CL_DEVICE_TYPE_ALL.
            if devices(platform, 0xFFFF_FFFF, 32, found.as_mut_ptr(), &mut total) != 0 {
                continue;
            }
            for &device in &found[..total.min(32) as usize] {
                let ask = |what: u32| -> Vec<u8> {
                    let (mut buffer, mut used) = (vec![0u8; 512], 0usize);
                    if info(device, what, buffer.len(), buffer.as_mut_ptr() as *mut c_void, &mut used) != 0 {
                        return Vec::new();
                    }
                    buffer.truncate(used);
                    buffer
                };
                let name = text(&ask(0x102B));
                // CL_DEVICE_LUID_VALID_KHR e CL_DEVICE_LUID_KHR.
                let luid = (u32_at(&ask(0x106C), 0) == 1).then(|| u64_at(&ask(0x106D), 0));
                let card = (u32_at(&ask(0x1000), 0) & 4 != 0).then(|| owner(cards, luid, u32_at(&ask(0x1001), 0), &name)).flatten();
                let version = text(&ask(0x102F));
                let Some(card) = card.map(|card| format!("{:X}", card.luid)) else {
                    // Um processador, ou algo que o DXGI não mostra.
                    emit(&["S", "OpenCL", &format!("Dispositivo: {name}"), &version, ""]);
                    continue;
                };
                let mut row = |item: &str, value: &str, detail: &str| emit(&["R", &card, "OpenCL", item, value, detail]);
                row("Versão do OpenCL", version.trim_start_matches("OpenCL "), &name);
                row("Driver", &text(&ask(0x102D)), "");
                row("Unidades de computação", &u32_at(&ask(0x1002), 0).to_string(), "");
                row("Clock máximo", &format!("{} MHz", u32_at(&ask(0x100C), 0)), "");
                row("Memória global", &format!("{} MB", u64_at(&ask(0x101F), 0) >> 20), &format!("local: {} KB por grupo", u64_at(&ask(0x1023), 0) >> 10));
                row("Maior bloco de memória", &format!("{} MB", u64_at(&ask(0x1010), 0) >> 20), "");
            }
        }
    }
}

// --- OpenGL ---------------------------------------------------------------------------------

/// O OpenGL só se conhece com uma janela: uma de um ponto, nunca mostrada.
unsafe fn opengl(emit: Emit) {
    // `PIXELFORMATDESCRIPTOR`.
    #[repr(C)]
    struct PixelFormat {
        size: u16,
        version: u16,
        flags: u32,
        kind: u8,
        color: u8,
        rest: [u8; 13],
        depth: u8,
        stencil: u8,
        end: [u8; 3],
        masks: [u32; 3],
    }
    type Choose = unsafe extern "system" fn(HDC, *const PixelFormat) -> i32;
    type Set = unsafe extern "system" fn(HDC, i32, *const PixelFormat) -> i32;
    type Create = unsafe extern "system" fn(HDC) -> *mut c_void;
    type Current = unsafe extern "system" fn(HDC, *mut c_void) -> i32;
    type Delete = unsafe extern "system" fn(*mut c_void) -> i32;
    type GetString = unsafe extern "system" fn(u32) -> *const c_char;
    type GetInteger = unsafe extern "system" fn(u32, *mut i32);
    let (Some(gdi), Some(module)) = (load("gdi32.dll"), load("opengl32.dll")) else { return };
    unsafe {
        let (Some(choose), Some(set)) = (symbol::<Choose>(gdi, "ChoosePixelFormat"), symbol::<Set>(gdi, "SetPixelFormat")) else { return };
        let (Some(create), Some(current), Some(delete), Some(string), Some(integer)) = (
            symbol::<Create>(module, "wglCreateContext"),
            symbol::<Current>(module, "wglMakeCurrent"),
            symbol::<Delete>(module, "wglDeleteContext"),
            symbol::<GetString>(module, "glGetString"),
            symbol::<GetInteger>(module, "glGetIntegerv"),
        ) else {
            return;
        };
        let Ok(window): Result<HWND, _> = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None) else { return };
        let dc = GetDC(Some(window));
        // Para janela, com OpenGL e dois quadros.
        let format = PixelFormat { size: size_of::<PixelFormat>() as u16, version: 1, flags: 4 | 0x20 | 1, kind: 0, color: 32, rest: [0; 13], depth: 24, stencil: 8, end: [0; 3], masks: [0; 3] };
        let context = if set(dc, choose(dc, &format), &format) != 0 { create(dc) } else { std::ptr::null_mut() };
        if !context.is_null() && current(dc, context) != 0 {
            let read = |what: u32| {
                let pointer = string(what);
                if pointer.is_null() { String::new() } else { std::ffi::CStr::from_ptr(pointer).to_string_lossy().trim().to_string() }
            };
            let mut row = |item: &str, value: &str, detail: &str| {
                if !value.is_empty() {
                    emit(&["S", "OpenGL", item, value, detail]);
                }
            };
            row("Versão do OpenGL", &read(0x1F02), "a que o driver entrega a um programa comum");
            row("Placa que o atende", &read(0x1F01), &read(0x1F00));
            row("Linguagem de shaders (GLSL)", &read(0x8B8C), "");
            let mut side = 0;
            integer(0x0D33, &mut side);
            if side > 0 {
                row("Maior textura", &format!("{side} × {side}"), "");
            }
            let extensions = read(0x1F03).split_whitespace().count();
            if extensions > 0 {
                row("Extensões", &extensions.to_string(), "");
            }
            current(dc, std::ptr::null_mut());
        }
        if !context.is_null() {
            delete(context);
        }
        let _ = DestroyWindow(window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estruturas_do_vulkan() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<Head>(), 2 * pointer);
        assert_eq!(size_of::<Properties2>(), 2 * pointer + 824);
        assert_eq!(size_of::<IdProperties>(), 2 * pointer + 48);
        assert_eq!(api_version(1 << 22 | 3 << 12 | 280), "1.3.280");
        let extensions: Vec<String> = ["VK_KHR_video_decode_av1", "VK_KHR_video_decode_h264", "VK_KHR_swapchain"].map(String::from).to_vec();
        assert_eq!((video_codecs(&extensions, "decode").as_str(), video_codecs(&extensions, "encode").as_str()), ("H.264, AV1", ""));
    }

    #[test]
    fn dono_de_cada_dispositivo() {
        let card = |luid, vendor, name: &str| Card { luid, vendor, name: name.into() };
        let cards = [card(1, 0x10DE, "NVIDIA GeForce GTX 1650"), card(2, 0x8086, "Intel(R) UHD Graphics"), card(3, 0x8086, "Intel(R) Arc(TM) A380 Graphics")];
        let found = |luid, vendor, name| owner(&cards, luid, vendor, name).map(|card| card.luid);
        assert_eq!((found(Some(2), 0, ""), found(None, 0x10DE, "outro nome"), found(None, 0x8086, "Intel(R) UHD Graphics")), (Some(2), Some(1), Some(2)));
        // Duas do mesmo fabricante e nenhum nome que diga qual: não se adivinha.
        assert_eq!((found(None, 0x8086, "?"), found(Some(9), 0x10DE, "NVIDIA GeForce GTX 1650")), (None, None));
    }
}
