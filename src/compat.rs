//! O que muda de um Windows para outro, do 7 ao 11, em 32 e em 64 bits.
//!
//! Uma função que falte no Windows impede o programa inteiro de abrir. As que
//! só existem nos mais novos passam por aqui, com o mesmo nome e os mesmos
//! parâmetros: são procuradas na hora, e onde faltam entra a substituta. Ao
//! usar uma função que o Windows 7 não tem, acrescente-a aqui em vez de
//! importá-la.
//!
//! Este módulo não depende do resto do programa.

#![allow(non_snake_case)]

use std::ffi::{CStr, c_void};
use std::sync::OnceLock;

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTERINFO, D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS2, D3DKMT_OPENADAPTERFROMGDIDISPLAYNAME, D3DKMT_OPENADAPTERFROMLUID,
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromGdiDisplayName,
};
use windows::Win32::Foundation::{E_NOTIMPL, ERROR_CALL_NOT_IMPLEMENTED, HANDLE, HMODULE, HWND, LUID, NTSTATUS, RECT};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW, GetDC, GetDeviceCaps, HMONITOR, LOGFONTW, LOGPIXELSX, MONITOR_DEFAULTTONEAREST,
    MonitorFromWindow, ReleaseDC,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_FLAGS, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process, PROCESS_INFORMATION_CLASS, ProcessMemoryPriority};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT, MDT_EFFECTIVE_DPI, MONITOR_DPI_TYPE};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, GetSystemMetrics, NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SYSTEM_METRICS_INDEX, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SYSTEM_PARAMETERS_INFO_ACTION, SetProcessDPIAware, SetTimer, SystemParametersInfoW, TIMERPROC, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{BOOL, Error, HRESULT, PCSTR, PCWSTR, PWSTR, Result};

/// O tipo que `SetWindowLongPtrW` recebe e devolve: do tamanho de um ponteiro
/// nos dois casos, mas com nome diferente em 32 bits.
#[cfg(target_pointer_width = "64")]
pub type WindowLong = isize;
#[cfg(target_pointer_width = "32")]
pub type WindowLong = i32;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(process: HANDLE, class: u32, buffer: *mut c_void, length: u32, returned: *mut u32) -> i32;
    fn NtSetInformationProcess(process: HANDLE, class: u32, buffer: *const c_void, length: u32) -> i32;
    fn RtlGetVersion(version: *mut VersionInfo) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    /// A do crate `windows` vem da combase.dll, que só existe do Windows 8 em diante.
    pub fn CoTaskMemFree(memory: *const c_void);
}

// --- Que Windows é este --------------------------------------------------------------

/// `RTL_OSVERSIONINFOW`.
#[repr(C)]
struct VersionInfo {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    service_pack: [u16; 128],
}

/// A versão do Windows: 6.1 é o 7, 6.2 o 8, 6.3 o 8.1 e 10.0 o 10 e o 11.
pub fn version() -> (u32, u32) {
    static VERSION: OnceLock<(u32, u32)> = OnceLock::new();
    *VERSION.get_or_init(|| {
        let mut info = VersionInfo { size: size_of::<VersionInfo>() as u32, major: 0, minor: 0, build: 0, platform: 0, service_pack: [0; 128] };
        if unsafe { RtlGetVersion(&mut info) } >= 0 { (info.major, info.minor) } else { (10, 0) }
    })
}

/// O Windows é de 64 bits, seja qual for a versão deste programa.
pub fn windows_64() -> bool {
    cfg!(target_pointer_width = "64") || foreign()
}

/// Este programa, de 32 bits, está num Windows de 64.
pub fn foreign() -> bool {
    static FOREIGN: OnceLock<bool> = OnceLock::new();
    cfg!(target_pointer_width = "32")
        && *FOREIGN.get_or_init(|| {
            let mut wow = BOOL::default();
            unsafe { IsWow64Process(GetCurrentProcess(), &mut wow) }.is_ok() && wow.as_bool()
        })
}

/// Os bits de um processo, pelo que o `IsWow64Process` diz dele.
pub fn process_bits(wow: bool) -> u32 {
    if wow || !windows_64() { 32 } else { 64 }
}

// --- Procurar uma função ----------------------------------------------------------------

/// Carrega uma DLL só da pasta do sistema.
pub fn load(name: &str) -> Option<HMODULE> {
    let wide = |text: &str| text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    if let Ok(module) = unsafe { LoadLibraryExW(PCWSTR(wide(name).as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) } {
        return Some(module);
    }
    // Um Windows 7 sem atualizações não conhece esse pedido: vai o caminho inteiro.
    if version() >= (6, 2) {
        return None;
    }
    let mut folder = [0u16; 260];
    let length = unsafe { GetSystemDirectoryW(Some(&mut folder)) } as usize;
    let path = format!("{}\\{name}", String::from_utf16_lossy(folder.get(..length).filter(|text| !text.is_empty())?));
    unsafe { LoadLibraryExW(PCWSTR(wide(&path).as_ptr()), None, LOAD_LIBRARY_FLAGS(LOAD_WITH_ALTERED_SEARCH_PATH.0)) }.ok()
}

fn find(library: &str, name: &CStr) -> Option<usize> {
    let module = load(library)?;
    unsafe { GetProcAddress(module, PCSTR(name.as_ptr() as *const u8)) }.map(|function| function as usize)
}

/// A função `$name` de `$library`, do tipo dado, ou `None` se este Windows não
/// a tem. Procurada uma vez só.
macro_rules! optional {
    ($library:literal, $name:literal, $signature:ty) => {{
        static FOUND: OnceLock<Option<usize>> = OnceLock::new();
        // SAFETY: a assinatura é a da documentação do Windows.
        FOUND.get_or_init(|| find($library, $name)).map(|address| unsafe { std::mem::transmute::<usize, $signature>(address) })
    }};
}

// --- Escala da tela -----------------------------------------------------------------------

/// A escala do monitor principal, a única que há antes do Windows 8.1.
fn system_dpi() -> u32 {
    static DPI: OnceLock<u32> = OnceLock::new();
    *DPI.get_or_init(|| unsafe {
        let screen = GetDC(None);
        let dpi = GetDeviceCaps(Some(screen), LOGPIXELSX);
        ReleaseDC(None, screen);
        u32::try_from(dpi).ok().filter(|dpi| *dpi > 0).unwrap_or(96)
    })
}

/// Uma medida do sistema, levada da escala dele para a pedida.
fn rescaled(value: i32, dpi: u32) -> i32 {
    let system = system_dpi() as i64;
    ((value as i64 * dpi as i64 * 2 + system * (value as i64).signum()) / (2 * system)) as i32
}

pub unsafe fn GetDpiForSystem() -> u32 {
    match optional!("user32.dll", c"GetDpiForSystem", unsafe extern "system" fn() -> u32) {
        Some(function) => unsafe { function() },
        None => system_dpi(),
    }
}

pub unsafe fn GetDpiForWindow(hwnd: HWND) -> u32 {
    if let Some(function) = optional!("user32.dll", c"GetDpiForWindow", unsafe extern "system" fn(HWND) -> u32) {
        return unsafe { function(hwnd) };
    }
    let (mut x, mut y) = (0, 0);
    match unsafe { GetDpiForMonitor(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
        Ok(()) if x > 0 => x,
        _ => system_dpi(),
    }
}

pub unsafe fn GetDpiForMonitor(monitor: HMONITOR, kind: MONITOR_DPI_TYPE, x: *mut u32, y: *mut u32) -> Result<()> {
    type Signature = unsafe extern "system" fn(HMONITOR, MONITOR_DPI_TYPE, *mut u32, *mut u32) -> HRESULT;
    match optional!("shcore.dll", c"GetDpiForMonitor", Signature) {
        Some(function) => unsafe { function(monitor, kind, x, y) }.ok(),
        None => {
            unsafe { (*x, *y) = (system_dpi(), system_dpi()) };
            Ok(())
        }
    }
}

pub unsafe fn GetSystemMetricsForDpi(index: SYSTEM_METRICS_INDEX, dpi: u32) -> i32 {
    match optional!("user32.dll", c"GetSystemMetricsForDpi", unsafe extern "system" fn(SYSTEM_METRICS_INDEX, u32) -> i32) {
        Some(function) => unsafe { function(index, dpi) },
        None => rescaled(unsafe { GetSystemMetrics(index) }, dpi),
    }
}

pub unsafe fn AdjustWindowRectExForDpi(rect: *mut RECT, style: WINDOW_STYLE, menu: bool, ex: WINDOW_EX_STYLE, dpi: u32) -> Result<()> {
    type Signature = unsafe extern "system" fn(*mut RECT, WINDOW_STYLE, BOOL, WINDOW_EX_STYLE, u32) -> BOOL;
    match optional!("user32.dll", c"AdjustWindowRectExForDpi", Signature) {
        Some(function) => unsafe { function(rect, style, menu.into(), ex, dpi) }.ok(),
        // Aqui a moldura tem sempre a escala do sistema.
        None => unsafe { AdjustWindowRectEx(rect, style, menu, ex) },
    }
}

pub unsafe fn SystemParametersInfoForDpi(action: u32, size: u32, value: Option<*mut c_void>, flags: u32, dpi: u32) -> Result<()> {
    type Signature = unsafe extern "system" fn(u32, u32, *mut c_void, u32, u32) -> BOOL;
    if let Some(function) = optional!("user32.dll", c"SystemParametersInfoForDpi", Signature) {
        return unsafe { function(action, size, value.unwrap_or(std::ptr::null_mut()), flags, dpi) }.ok();
    }
    unsafe { SystemParametersInfoW(SYSTEM_PARAMETERS_INFO_ACTION(action), size, value, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(flags))? };
    if action == SPI_GETNONCLIENTMETRICS.0
        && let Some(value) = value
    {
        // SAFETY: esta consulta preenche uma NONCLIENTMETRICSW.
        let metrics = unsafe { &mut *(value as *mut NONCLIENTMETRICSW) };
        let scale = |font: &mut LOGFONTW| font.lfHeight = rescaled(font.lfHeight, dpi);
        scale(&mut metrics.lfCaptionFont);
        scale(&mut metrics.lfSmCaptionFont);
        scale(&mut metrics.lfMenuFont);
        scale(&mut metrics.lfStatusFont);
        scale(&mut metrics.lfMessageFont);
    }
    Ok(())
}

pub unsafe fn SetProcessDpiAwarenessContext(value: DPI_AWARENESS_CONTEXT) -> Result<()> {
    match optional!("user32.dll", c"SetProcessDpiAwarenessContext", unsafe extern "system" fn(DPI_AWARENESS_CONTEXT) -> BOOL) {
        Some(function) => unsafe { function(value) }.ok(),
        // Com o manifesto isto já vale; sem ele, é o que há.
        None => unsafe { SetProcessDPIAware() }.ok(),
    }
}

// --- Cronômetro, processos e texto ------------------------------------------------------------

pub unsafe fn SetCoalescableTimer(hwnd: Option<HWND>, id: usize, period: u32, function: TIMERPROC, tolerance: u32) -> usize {
    type Signature = unsafe extern "system" fn(HWND, usize, u32, TIMERPROC, u32) -> usize;
    match optional!("user32.dll", c"SetCoalescableTimer", Signature) {
        Some(set) => unsafe { set(hwnd.unwrap_or_default(), id, period, function, tolerance) },
        None => unsafe { SetTimer(hwnd, id, period, function) },
    }
}

/// `ProcessPagePriority`: a mesma prioridade de memória, no Windows 7.
const PAGE_PRIORITY: u32 = 39;

fn missing() -> Error {
    Error::from_hresult(ERROR_CALL_NOT_IMPLEMENTED.to_hresult())
}

pub unsafe fn GetProcessInformation(process: HANDLE, class: PROCESS_INFORMATION_CLASS, value: *mut c_void, size: u32) -> Result<()> {
    type Signature = unsafe extern "system" fn(HANDLE, PROCESS_INFORMATION_CLASS, *mut c_void, u32) -> BOOL;
    match optional!("kernel32.dll", c"GetProcessInformation", Signature) {
        Some(function) => unsafe { function(process, class, value, size) }.ok(),
        None if class == ProcessMemoryPriority => {
            NTSTATUS(unsafe { NtQueryInformationProcess(process, PAGE_PRIORITY, value, size, std::ptr::null_mut()) }).ok()
        }
        None => Err(missing()),
    }
}

pub unsafe fn SetProcessInformation(process: HANDLE, class: PROCESS_INFORMATION_CLASS, value: *const c_void, size: u32) -> Result<()> {
    type Signature = unsafe extern "system" fn(HANDLE, PROCESS_INFORMATION_CLASS, *const c_void, u32) -> BOOL;
    match optional!("kernel32.dll", c"SetProcessInformation", Signature) {
        Some(function) => unsafe { function(process, class, value, size) }.ok(),
        None if class == ProcessMemoryPriority => NTSTATUS(unsafe { NtSetInformationProcess(process, PAGE_PRIORITY, value, size) }).ok(),
        None => Err(missing()),
    }
}

// --- Placas de vídeo ------------------------------------------------------------------------------

/// As placas que têm alguma tela ligada, abertas: é o que o Windows 7 oferece.
fn adapters_with_display() -> Vec<D3DKMT_ADAPTERINFO> {
    let mut found: Vec<D3DKMT_ADAPTERINFO> = Vec::new();
    for index in 0..64 {
        let mut device = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut device, 0) }.as_bool() {
            break;
        }
        if device.StateFlags.0 & DISPLAY_DEVICE_ACTIVE.0 == 0 {
            continue;
        }
        let mut open = D3DKMT_OPENADAPTERFROMGDIDISPLAYNAME { DeviceName: device.DeviceName, ..Default::default() };
        if unsafe { D3DKMTOpenAdapterFromGdiDisplayName(&mut open) }.is_err() {
            continue;
        }
        match found.iter_mut().find(|known| same(known.AdapterLuid, open.AdapterLuid)) {
            // Outra saída da mesma placa: conta, e fecha a segunda abertura.
            Some(known) => {
                known.NumOfSources += 1;
                close(open.hAdapter);
            }
            None => found.push(D3DKMT_ADAPTERINFO { hAdapter: open.hAdapter, AdapterLuid: open.AdapterLuid, NumOfSources: 1, ..Default::default() }),
        }
    }
    found
}

fn same(a: LUID, b: LUID) -> bool {
    (a.LowPart, a.HighPart) == (b.LowPart, b.HighPart)
}

fn close(adapter: u32) {
    let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: adapter }) };
}

/// Todas as placas, abertas: quem chama fecha cada uma.
pub fn open_adapters() -> Vec<D3DKMT_ADAPTERINFO> {
    type Signature = unsafe extern "system" fn(*mut D3DKMT_ENUMADAPTERS2) -> NTSTATUS;
    let Some(enumerate) = optional!("gdi32.dll", c"D3DKMTEnumAdapters2", Signature) else { return adapters_with_display() };
    let mut list = D3DKMT_ENUMADAPTERS2::default();
    if unsafe { enumerate(&mut list) }.is_err() || list.NumAdapters == 0 {
        return Vec::new();
    }
    let mut adapters = vec![D3DKMT_ADAPTERINFO::default(); list.NumAdapters as usize];
    list.pAdapters = adapters.as_mut_ptr();
    if unsafe { enumerate(&mut list) }.is_err() {
        return Vec::new();
    }
    adapters.truncate(list.NumAdapters as usize);
    adapters
}

pub unsafe fn D3DKMTOpenAdapterFromLuid(open: *mut D3DKMT_OPENADAPTERFROMLUID) -> NTSTATUS {
    type Signature = unsafe extern "system" fn(*mut D3DKMT_OPENADAPTERFROMLUID) -> NTSTATUS;
    if let Some(function) = optional!("gdi32.dll", c"D3DKMTOpenAdapterFromLuid", Signature) {
        return unsafe { function(open) };
    }
    // SAFETY: quem chama entrega a estrutura preenchida, como à original.
    let open = unsafe { &mut *open };
    let mut status = NTSTATUS(E_NOTIMPL.0);
    for adapter in adapters_with_display() {
        if same(adapter.AdapterLuid, open.AdapterLuid) {
            open.hAdapter = adapter.hAdapter;
            status = NTSTATUS(0);
        } else {
            close(adapter.hAdapter);
        }
    }
    status
}

// --- Processador e energia ----------------------------------------------------------------------

/// Um processador lógico, como o escalonador do Windows 10 o vê.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuSet {
    pub parked: bool,
    /// Quanto maior, mais o Windows o prefere entre os do mesmo tipo.
    pub rank: u8,
}

/// Todos, na ordem do Windows; vazio antes do 10.
pub fn cpu_sets() -> Vec<CpuSet> {
    type Signature = unsafe extern "system" fn(*mut c_void, u32, *mut u32, HANDLE, u32) -> BOOL;
    let Some(function) = optional!("kernel32.dll", c"GetSystemCpuSetInformation", Signature) else { return Vec::new() };
    let mut length = 0;
    unsafe {
        let _ = function(std::ptr::null_mut(), 0, &mut length, GetCurrentProcess(), 0);
        let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
        if length == 0 || !function(buffer.as_mut_ptr().cast(), length, &mut length, GetCurrentProcess(), 0).as_bool() {
            return Vec::new();
        }
        let bytes: Vec<u8> = buffer.iter().flat_map(|cell| cell.to_le_bytes()).take(length as usize).collect();
        parse_cpu_sets(&bytes)
    }
}

/// `SYSTEM_CPU_SET_INFORMATION`: grupo, número, …, sinais (bit 0 = estacionado) e preferência.
fn parse_cpu_sets(mut bytes: &[u8]) -> Vec<CpuSet> {
    let mut found = Vec::new();
    while bytes.len() >= 24 {
        let size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        if size < 24 || size > bytes.len() {
            break;
        }
        if bytes[4..8] == [0; 4] {
            found.push((u16::from_le_bytes([bytes[12], bytes[13]]), bytes[14], CpuSet { parked: bytes[19] & 1 != 0, rank: bytes[20] }));
        }
        bytes = &bytes[size..];
    }
    found.sort_by_key(|(group, number, _)| (*group, *number));
    found.into_iter().map(|(.., set)| set).collect()
}

/// Os conjuntos de registradores que o Windows guarda ao trocar de programa, um por bit.
pub fn enabled_states() -> u64 {
    optional!("kernel32.dll", c"GetEnabledXStateFeatures", unsafe extern "system" fn() -> u64).map_or(0, |function| unsafe { function() })
}

/// O modo de energia das Configurações, por cima do plano (Windows 10 em diante).
pub fn power_mode() -> Option<windows::core::GUID> {
    let function = optional!("powrprof.dll", c"PowerGetActualOverlayScheme", unsafe extern "system" fn(*mut windows::core::GUID) -> u32)?;
    let mut found = windows::core::GUID::zeroed();
    (unsafe { function(&mut found) } == 0).then_some(found)
}

// --- O que nem todo Windows tem instalado --------------------------------------------------

/// A sessão com o serviço de Wi-Fi, que um Windows de servidor pode não ter; `None`
/// se falta ou não atende.
pub fn wifi_open() -> Option<HANDLE> {
    type Signature = unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut HANDLE) -> u32;
    let open = optional!("wlanapi.dll", c"WlanOpenHandle", Signature)?;
    let (mut version, mut session) = (0, HANDLE::default());
    // 2 = a interface do Windows Vista em diante.
    (unsafe { open(2, std::ptr::null(), &mut version, &mut session) } == 0).then_some(session)
}

pub fn wifi_close(session: HANDLE) {
    if let Some(close) = optional!("wlanapi.dll", c"WlanCloseHandle", unsafe extern "system" fn(HANDLE, *const c_void) -> u32) {
        unsafe { close(session, std::ptr::null()) };
    }
}

/// Os primeiros `size` bytes (ou tantos quantos `size` disser, com o endereço na mão)
/// de uma resposta do serviço, que é liberada aqui.
unsafe fn wifi_take(data: *mut c_void, size: impl FnOnce(*const u8) -> usize) -> Vec<u8> {
    if data.is_null() {
        return Vec::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(data as *const u8, size(data as *const u8)) }.to_vec();
    if let Some(free) = optional!("wlanapi.dll", c"WlanFreeMemory", unsafe extern "system" fn(*mut c_void)) {
        unsafe { free(data) };
    }
    bytes
}

/// `WLAN_INTERFACE_INFO_LIST`: a contagem e, a partir do byte 8, 532 bytes por placa.
pub fn wifi_interfaces(session: HANDLE) -> Vec<u8> {
    type Signature = unsafe extern "system" fn(HANDLE, *const c_void, *mut *mut c_void) -> u32;
    let Some(list) = optional!("wlanapi.dll", c"WlanEnumInterfaces", Signature) else { return Vec::new() };
    let mut data = std::ptr::null_mut();
    if unsafe { list(session, std::ptr::null(), &mut data) } != 0 {
        return Vec::new();
    }
    // SAFETY: a lista traz `dwNumberOfItems` placas depois do cabeçalho.
    unsafe { wifi_take(data, |start| 8 + (*(start as *const u32)).min(64) as usize * 532) }
}

/// O que o serviço sabe de uma placa; `Err` traz o código do Windows.
pub fn wifi_query(session: HANDLE, interface: &windows::core::GUID, what: i32) -> std::result::Result<Vec<u8>, u32> {
    type Signature = unsafe extern "system" fn(HANDLE, *const windows::core::GUID, i32, *const c_void, *mut u32, *mut *mut c_void, *mut i32) -> u32;
    let Some(query) = optional!("wlanapi.dll", c"WlanQueryInterface", Signature) else { return Err(ERROR_CALL_NOT_IMPLEMENTED.0) };
    let (mut size, mut data) = (0, std::ptr::null_mut());
    match unsafe { query(session, interface, what, std::ptr::null(), &mut size, &mut data, std::ptr::null_mut()) } {
        // SAFETY: a resposta tem o tamanho que a própria chamada informou.
        0 => Ok(unsafe { wifi_take(data, |_| size as usize) }),
        code => Err(code),
    }
}

/// Uma lista do serviço de Wi-Fi: `size` diz os bytes dela, com o endereço na mão.
unsafe fn wifi_list(call: impl FnOnce(*mut *mut c_void) -> u32, size: impl FnOnce(*const u8) -> usize) -> std::result::Result<Vec<u8>, u32> {
    let mut data = std::ptr::null_mut();
    match call(&mut data) {
        // SAFETY: quem chama sabe o tamanho que o Windows deu à lista.
        0 => Ok(unsafe { wifi_take(data, size) }),
        code => Err(code),
    }
}

/// `WLAN_BSS_LIST`: os pontos de acesso que a placa ouve.
pub fn wifi_networks(session: HANDLE, interface: &windows::core::GUID) -> std::result::Result<Vec<u8>, u32> {
    type Signature = unsafe extern "system" fn(HANDLE, *const windows::core::GUID, *const c_void, i32, BOOL, *const c_void, *mut *mut c_void) -> u32;
    let list = optional!("wlanapi.dll", c"WlanGetNetworkBssList", Signature).ok_or(ERROR_CALL_NOT_IMPLEMENTED.0)?;
    // 3 = redes de qualquer tipo. O primeiro número da lista é o tamanho dela.
    unsafe { wifi_list(|data| list(session, interface, std::ptr::null(), 3, BOOL(0), std::ptr::null(), data), |start| (*(start as *const u32)).min(4 << 20) as usize) }
}

/// `WLAN_PROFILE_INFO_LIST`: as redes salvas, 516 bytes cada, a partir do byte 8.
pub fn wifi_profiles(session: HANDLE, interface: &windows::core::GUID) -> Vec<u8> {
    type Signature = unsafe extern "system" fn(HANDLE, *const windows::core::GUID, *const c_void, *mut *mut c_void) -> u32;
    let Some(list) = optional!("wlanapi.dll", c"WlanGetProfileList", Signature) else { return Vec::new() };
    unsafe { wifi_list(|data| list(session, interface, std::ptr::null(), data), |start| 8 + (*(start as *const u32)).min(4096) as usize * 516) }.unwrap_or_default()
}

/// `WLAN_INTERFACE_CAPABILITY`: o que a placa sabe fazer.
pub fn wifi_capability(session: HANDLE, interface: &windows::core::GUID) -> Vec<u8> {
    type Signature = unsafe extern "system" fn(HANDLE, *const windows::core::GUID, *const c_void, *mut *mut c_void) -> u32;
    let Some(ask) = optional!("wlanapi.dll", c"WlanGetInterfaceCapability", Signature) else { return Vec::new() };
    unsafe { wifi_list(|data| ask(session, interface, std::ptr::null(), data), |_| 276) }.unwrap_or_default()
}

/// `WLAN_HOSTED_NETWORK_STATUS`: o ponto de acesso que o próprio Windows oferece.
pub fn wifi_hosted(session: HANDLE) -> Vec<u8> {
    type Signature = unsafe extern "system" fn(HANDLE, *mut *mut c_void, *const c_void) -> u32;
    let Some(ask) = optional!("wlanapi.dll", c"WlanHostedNetworkQueryStatus", Signature) else { return Vec::new() };
    unsafe { wifi_list(|data| ask(session, data, std::ptr::null()), |_| 40) }.unwrap_or_default()
}

/// Pede à placa que procure as redes por perto; a lista fica pronta em uns segundos.
pub fn wifi_scan(session: HANDLE, interface: &windows::core::GUID) {
    type Signature = unsafe extern "system" fn(HANDLE, *const windows::core::GUID, *const c_void, *const c_void, *const c_void) -> u32;
    if let Some(scan) = optional!("wlanapi.dll", c"WlanScan", Signature) {
        unsafe { scan(session, interface, std::ptr::null(), std::ptr::null(), std::ptr::null()) };
    }
}

/// A fábrica de um objeto do Windows Runtime (do Windows 8 em diante), na interface
/// pedida; quem recebe a solta.
pub fn winrt_factory(class: &str, interface: &windows::core::GUID) -> Option<*mut c_void> {
    type Signature = unsafe extern "system" fn(*mut c_void, *const windows::core::GUID, *mut *mut c_void) -> windows::core::HRESULT;
    let activate = optional!("combase.dll", c"RoGetActivationFactory", Signature)?;
    let class = windows::core::HSTRING::from(class);
    let mut factory = std::ptr::null_mut();
    // SAFETY: um HSTRING é um ponteiro só, e continua nosso depois da chamada.
    let made = unsafe { activate(std::mem::transmute_copy::<_, *mut c_void>(&class), interface, &mut factory) };
    (made.is_ok() && !factory.is_null()).then_some(factory)
}

/// A bateria do controle de jogo `index` (0 a 3): o tipo e o nível.
pub fn gamepad_battery(index: u32) -> Option<(u8, u8)> {
    type Signature = unsafe extern "system" fn(u32, u8, *mut [u8; 2]) -> u32;
    // A da 1.4, do Windows 8 em diante. A do Windows 7 é instalada pelos jogos.
    let query = optional!("xinput1_4.dll", c"XInputGetBatteryInformation", Signature).or(optional!("xinput1_3.dll", c"XInputGetBatteryInformation", Signature))?;
    let mut answer = [0; 2];
    (unsafe { query(index, 0, &mut answer) } == 0).then_some((answer[0], answer[1]))
}

/// Um nome que o Windows guardou: o tipo de registro, o estado (0 = há resposta), por
/// quantos segundos ainda vale e o que ele responde.
pub struct CachedName {
    pub name: String,
    pub kind: u16,
    pub status: i32,
    pub left: u32,
    pub data: String,
}

/// Os nomes guardados, no Windows 7, em que o WMI não os mostra.
pub fn cached_names() -> Option<Vec<CachedName>> {
    #[repr(C)]
    struct Entry {
        next: *mut Entry,
        name: PWSTR,
        kind: u16,
        length: u16,
        flags: u32,
    }
    #[repr(C)]
    struct Record {
        next: *mut Record,
        name: PWSTR,
        kind: u16,
        length: u16,
        flags: u32,
        left: u32,
        reserved: u32,
        // Um endereço, ou o ponteiro para um nome.
        data: [usize; 2],
    }
    type Query = unsafe extern "system" fn(PWSTR, u16, u32, *mut c_void, *mut *mut Record, *mut c_void) -> i32;
    type Free = unsafe extern "system" fn(*const c_void, i32);
    let table = optional!("dnsapi.dll", c"DnsGetCacheDataTable", unsafe extern "system" fn(*mut *mut Entry) -> i32)?;
    let query = optional!("dnsapi.dll", c"DnsQuery_W", Query)?;
    let free = optional!("dnsapi.dll", c"DnsFree", Free)?;
    let text = |p: PWSTR| if p.is_null() { String::new() } else { unsafe { p.to_string() }.unwrap_or_default() };
    let mut out = Vec::new();
    unsafe {
        let mut at = std::ptr::null_mut();
        if table(&mut at) == 0 {
            return None;
        }
        while !at.is_null() {
            let entry = &*at;
            let mut found = CachedName { name: text(entry.name), kind: entry.kind, status: 0, left: 0, data: String::new() };
            if out.len() < 1000 {
                let mut answer: *mut Record = std::ptr::null_mut();
                // 0x10: só o que está guardado; nada vai à rede.
                found.status = query(entry.name, entry.kind, 0x10, std::ptr::null_mut(), &mut answer, std::ptr::null_mut());
                if found.status == 0 && !answer.is_null() {
                    let record = &*answer;
                    let bytes = &record.data as *const [usize; 2] as *const u8;
                    found.left = record.left;
                    found.data = match record.kind {
                        1 if record.length >= 4 => std::net::Ipv4Addr::from(*(bytes as *const [u8; 4])).to_string(),
                        // Em 32 bits, `data` tem só 8 bytes, mas o registro inteiro está na memória.
                        28 if record.length >= 16 => std::net::Ipv6Addr::from(*(bytes as *const [u8; 16])).to_string(),
                        2 | 5 | 12 | 15 => text(PWSTR(record.data[0] as *mut u16)),
                        _ => String::new(),
                    };
                }
                if !answer.is_null() {
                    free(answer as *const c_void, 1);
                }
                out.push(found);
            }
            let next = entry.next;
            free(entry.name.0 as *const c_void, 0);
            free(at as *const c_void, 0);
            at = next;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processadores_logicos() {
        let one = |number: u8, flags: u8, rank: u8| {
            let mut b = vec![0u8; 32];
            (b[0], b[14], b[19], b[20]) = (32, number, flags, rank);
            b
        };
        let found = parse_cpu_sets(&[one(1, 1, 3), one(0, 0, 9)].concat());
        assert_eq!(found, [CpuSet { parked: false, rank: 9 }, CpuSet { parked: true, rank: 3 }]);
        assert!(parse_cpu_sets(&[1; 40]).is_empty());
        println!("{:?} {:X} {:?}", cpu_sets(), enabled_states(), power_mode());
    }

    #[test]
    fn as_substitutas_respondem() {
        assert!(system_dpi() >= 96);
        let system = system_dpi();
        assert_eq!(rescaled(-12, system), -12);
        assert_eq!(rescaled(-12, system * 2), -24);
        assert_eq!(rescaled(17, system * 3 / 2), 26);
        assert!(version() >= (6, 1), "{:?}", version());
        assert_eq!(size_of::<WindowLong>(), size_of::<usize>());
        assert!(windows_64() || cfg!(target_pointer_width = "32"));
        assert_eq!(process_bits(true), 32);
        assert!(find("kernel32.dll", c"NaoExisteMesmo").is_none());
        assert!(find("kernel32.dll", c"GetTickCount").is_some());
        assert!(load("nao-existe-mesmo.dll").is_none());
    }
}
