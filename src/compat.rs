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
    D3DKMT_ADAPTERINFO, D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS_FILTER, D3DKMT_ENUMADAPTERS2, D3DKMT_ENUMADAPTERS3, D3DKMT_OPENADAPTERFROMGDIDISPLAYNAME, D3DKMT_OPENADAPTERFROMLUID,
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromGdiDisplayName,
};
use windows::Win32::Devices::Bluetooth::{BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_RADIO_INFO};
use windows::Win32::Foundation::{E_NOTIMPL, ERROR_CALL_NOT_IMPLEMENTED, HANDLE, HMODULE, HWND, LUID, NTSTATUS, RECT};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW, GetDC, GetDeviceCaps, HMONITOR, LOGFONTW, LOGPIXELSX, MONITOR_DEFAULTTONEAREST,
    MonitorFromWindow, ReleaseDC,
};
use windows::Win32::NetworkManagement::IpHelper::{MIB_TCPSTATS2, MIB_UDPSTATS2};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_FLAGS, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process, PROCESS_INFORMATION_CLASS, ProcessMemoryPriority};
use windows::Win32::UI::Controls::POINTER_DEVICE_INFO;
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

fn version_info() -> (u32, u32, u32) {
    static VERSION: OnceLock<(u32, u32, u32)> = OnceLock::new();
    *VERSION.get_or_init(|| {
        let mut info = VersionInfo { size: size_of::<VersionInfo>() as u32, major: 0, minor: 0, build: 0, platform: 0, service_pack: [0; 128] };
        if unsafe { RtlGetVersion(&mut info) } >= 0 { (info.major, info.minor, info.build) } else { (10, 0, 0) }
    })
}

/// A versão do Windows: 6.1 é o 7, 6.2 o 8, 6.3 o 8.1 e 10.0 o 10 e o 11.
pub fn version() -> (u32, u32) {
    let (major, minor, _) = version_info();
    (major, minor)
}

/// A compilação do Windows: da 22000 em diante é o 11.
pub fn build() -> u32 {
    version_info().2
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

/// O caminho por onde este processo lê de verdade um arquivo do `System32`: num Windows de
/// 64 bits, o programa de 32 seria levado ao `SysWOW64`. Só para abrir; na tela, o original.
pub fn native(path: &str) -> std::borrow::Cow<'_, str> {
    if !foreign() {
        return path.into();
    }
    through(&std::env::var("SystemRoot").unwrap_or_default(), path)
}

fn through<'a>(windows: &str, path: &'a str) -> std::borrow::Cow<'a, str> {
    const REAL: &str = "\\system32\\";
    let same = |from: usize, text: &str| path.get(from..from + text.len()).is_some_and(|part| part.eq_ignore_ascii_case(text));
    if !windows.is_empty() && same(0, windows) && same(windows.len(), REAL) {
        return format!("{windows}\\Sysnative\\{}", &path[windows.len() + REAL.len()..]).into();
    }
    path.into()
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

/// As regras das senhas que só o banco das contas conta (`DOMAIN_PASSWORD_INFORMATION`): o
/// tamanho mínimo, quantas ele lembra e as marcas. `None` = não respondeu.
pub fn password_properties(domain: &[u8]) -> Option<(u16, u16, u32)> {
    type Connect = unsafe extern "system" fn(*const c_void, *mut *mut c_void, u32, *const c_void) -> i32;
    type Open = unsafe extern "system" fn(*mut c_void, u32, *const u8, *mut *mut c_void) -> i32;
    type Query = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type Release = unsafe extern "system" fn(*mut c_void) -> i32;
    let connect = optional!("samlib.dll", c"SamConnect", Connect)?;
    let open = optional!("samlib.dll", c"SamOpenDomain", Open)?;
    let query = optional!("samlib.dll", c"SamQueryInformationDomain", Query)?;
    let free = optional!("samlib.dll", c"SamFreeMemory", Release)?;
    let close = optional!("samlib.dll", c"SamCloseHandle", Release)?;
    if !real_windows() {
        return None;
    }
    // Só conectar, achar um domínio e ler as regras dele: nada que mude algo.
    const CONNECT: u32 = 0x1 | 0x20;
    const READ_PASSWORD_RULES: u32 = 0x1;
    const PASSWORD_INFORMATION: u32 = 1;
    if domain.len() < 8 || domain.len() != 8 + 4 * domain[1] as usize {
        return None;
    }
    // `OBJECT_ATTRIBUTES` sem nada dentro: só o tamanho dela.
    let attributes = [size_of::<[usize; 6]>(), 0, 0, 0, 0, 0];
    let (mut server, mut handle, mut found) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut::<c_void>());
    let mut out = None;
    // SAFETY: o SID foi conferido; a resposta tem 24 bytes, é lida sem alinhamento e devolvida.
    unsafe {
        if connect(std::ptr::null(), &mut server, CONNECT, attributes.as_ptr().cast()) < 0 {
            return None;
        }
        if open(server, READ_PASSWORD_RULES, domain.as_ptr(), &mut handle) >= 0 {
            if query(handle, PASSWORD_INFORMATION, &mut found) >= 0 && !found.is_null() {
                out = Some((found.cast::<u16>().read_unaligned(), found.cast::<u16>().add(1).read_unaligned(), found.cast::<u32>().add(1).read_unaligned()));
                free(found);
            }
            close(handle);
        }
        close(server);
    }
    out
}

/// O que o Centro de Segurança acha de uma proteção (`WSC_SECURITY_PROVIDER`): 0 em ordem,
/// 1 não vigiada, 2 ruim, 3 suspensa. Os servidores não têm o Centro de Segurança.
pub fn security_health(provider: u32) -> Option<i32> {
    let ask = optional!("wscapi.dll", c"WscGetSecurityProviderHealth", unsafe extern "system" fn(u32, *mut i32) -> HRESULT)?;
    let mut health = 0;
    // `S_FALSE`: o serviço está parado, e a resposta não vale.
    (unsafe { ask(provider, &mut health) } == HRESULT(0)).then_some(health)
}

/// A ligação do computador ou da conta a uma empresa ou escola na nuvem (Windows 10 1607 em
/// diante): `None` = este Windows não sabe responder; `Some(None)` = não há.
pub fn cloud_account() -> Option<Option<CloudAccount>> {
    use windows::Win32::NetworkManagement::NetManagement::DSREG_JOIN_INFO;
    let ask = optional!("netapi32.dll", c"NetGetAadJoinInformation", unsafe extern "system" fn(PCWSTR, *mut *mut DSREG_JOIN_INFO) -> HRESULT)?;
    let free = optional!("netapi32.dll", c"NetFreeAadJoinInformation", unsafe extern "system" fn(*mut DSREG_JOIN_INFO))?;
    let mut found = std::ptr::null_mut();
    // SAFETY: a ficha é do Windows: copiada aqui e devolvida em seguida.
    unsafe {
        // `S_FALSE`, ou a ficha vazia: não há ligação.
        ask(PCWSTR::null(), &mut found).ok().ok()?;
        if found.is_null() {
            return Some(None);
        }
        let text = |text: windows::core::PWSTR| if text.is_null() { String::new() } else { text.to_string().unwrap_or_default() };
        let info = &*found;
        let user = if info.pUserInfo.is_null() { String::new() } else { text((*info.pUserInfo).pszUserEmail) };
        let out = CloudAccount { kind: info.joinType.0, tenant: text(info.pszTenantDisplayName), domain: text(info.pszIdpDomain), email: text(info.pszJoinUserEmail), user, device: text(info.pszDeviceId), manager: text(info.pszMdmEnrollmentUrl) };
        free(found);
        Some(Some(out))
    }
}

/// `kind`: 1 = o computador inteiro, 2 = só a conta.
#[derive(Clone, Debug, Default)]
pub struct CloudAccount {
    pub kind: i32,
    pub tenant: String,
    pub domain: String,
    /// Quem ligou o computador à empresa, e quem o usa.
    pub email: String,
    pub user: String,
    pub device: String,
    /// Quem administra o computador de longe.
    pub manager: String,
}

/// A biblioteca do Bluetooth: no Windows 7, com outro nome; nos servidores, pode não haver.
pub struct Bluetooth {
    first_radio: unsafe extern "system" fn(*const u32, *mut HANDLE) -> *mut c_void,
    next_radio: unsafe extern "system" fn(*mut c_void, *mut HANDLE) -> BOOL,
    close_radios: unsafe extern "system" fn(*mut c_void) -> BOOL,
    radio: unsafe extern "system" fn(HANDLE, *mut BLUETOOTH_RADIO_INFO) -> u32,
    seen: unsafe extern "system" fn(HANDLE) -> BOOL,
    first_device: unsafe extern "system" fn(*const BLUETOOTH_DEVICE_SEARCH_PARAMS, *mut BLUETOOTH_DEVICE_INFO) -> *mut c_void,
    next_device: unsafe extern "system" fn(*mut c_void, *mut BLUETOOTH_DEVICE_INFO) -> BOOL,
    close_devices: unsafe extern "system" fn(*mut c_void) -> BOOL,
}

impl Bluetooth {
    pub fn open() -> Option<Self> {
        macro_rules! function {
            ($name:literal, $signature:ty) => {
                optional!("bluetoothapis.dll", $name, $signature).or(optional!("bthprops.cpl", $name, $signature))?
            };
        }
        Some(Self {
            first_radio: function!(c"BluetoothFindFirstRadio", unsafe extern "system" fn(*const u32, *mut HANDLE) -> *mut c_void),
            next_radio: function!(c"BluetoothFindNextRadio", unsafe extern "system" fn(*mut c_void, *mut HANDLE) -> BOOL),
            close_radios: function!(c"BluetoothFindRadioClose", unsafe extern "system" fn(*mut c_void) -> BOOL),
            radio: function!(c"BluetoothGetRadioInfo", unsafe extern "system" fn(HANDLE, *mut BLUETOOTH_RADIO_INFO) -> u32),
            seen: function!(c"BluetoothIsDiscoverable", unsafe extern "system" fn(HANDLE) -> BOOL),
            first_device: function!(c"BluetoothFindFirstDevice", unsafe extern "system" fn(*const BLUETOOTH_DEVICE_SEARCH_PARAMS, *mut BLUETOOTH_DEVICE_INFO) -> *mut c_void),
            next_device: function!(c"BluetoothFindNextDevice", unsafe extern "system" fn(*mut c_void, *mut BLUETOOTH_DEVICE_INFO) -> BOOL),
            close_devices: function!(c"BluetoothFindDeviceClose", unsafe extern "system" fn(*mut c_void) -> BOOL),
        })
    }

    /// Os rádios ligados, abertos (quem recebe os fecha), e se cada um aparece para os outros.
    pub fn radios(&self) -> Vec<(HANDLE, BLUETOOTH_RADIO_INFO, bool)> {
        let mut out = Vec::new();
        // A estrutura do pedido só tem o próprio tamanho.
        let (ask, mut handle) = (4u32, HANDLE::default());
        unsafe {
            let find = (self.first_radio)(&ask, &mut handle);
            if find.is_null() {
                return out;
            }
            loop {
                let mut info = BLUETOOTH_RADIO_INFO { dwSize: size_of::<BLUETOOTH_RADIO_INFO>() as u32, ..Default::default() };
                let _ = (self.radio)(handle, &mut info);
                out.push((handle, info, (self.seen)(handle).as_bool()));
                handle = HANDLE::default();
                if out.len() >= 16 || !(self.next_radio)(find, &mut handle).as_bool() {
                    break;
                }
            }
            let _ = (self.close_radios)(find);
        }
        out
    }

    /// Os aparelhos que o Windows guarda, de todos os rádios. Nenhuma procura é feita no ar.
    pub fn devices(&self) -> Vec<BLUETOOTH_DEVICE_INFO> {
        let ask = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnAuthenticated: true.into(),
            fReturnRemembered: true.into(),
            fReturnConnected: true.into(),
            fIssueInquiry: false.into(),
            ..Default::default()
        };
        let blank = || BLUETOOTH_DEVICE_INFO { dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32, ..Default::default() };
        let (mut out, mut info) = (Vec::new(), blank());
        unsafe {
            let find = (self.first_device)(&ask, &mut info);
            if find.is_null() {
                return out;
            }
            loop {
                out.push(info);
                info = blank();
                if out.len() >= 256 || !(self.next_device)(find, &mut info).as_bool() {
                    break;
                }
            }
            let _ = (self.close_devices)(find);
        }
        out
    }
}

/// As superfícies de toque e as canetas, cada uma com o monitor dela; `None` antes do Windows 8.
pub fn pointer_devices() -> Option<Vec<POINTER_DEVICE_INFO>> {
    type Signature = unsafe extern "system" fn(*mut u32, *mut POINTER_DEVICE_INFO) -> BOOL;
    let ask = optional!("user32.dll", c"GetPointerDevices", Signature)?;
    let mut count = 0;
    if !unsafe { ask(&mut count, std::ptr::null_mut()) }.as_bool() || count > 64 {
        return None;
    }
    let mut list = vec![POINTER_DEVICE_INFO::default(); count as usize];
    if count > 0 && !unsafe { ask(&mut count, list.as_mut_ptr()) }.as_bool() {
        return None;
    }
    list.truncate(count as usize);
    Some(list)
}

/// De que arquivos um disco virtual depende: a estrutura vai em `room`, do tamanho de `size`.
/// Procurada na hora só para não carregar a biblioteca em quem não tem um.
pub fn storage_dependency(disk: HANDLE, flags: u32, size: u32, room: *mut c_void, used: &mut u32) -> Option<u32> {
    type Signature = unsafe extern "system" fn(HANDLE, u32, u32, *mut c_void, *mut u32) -> u32;
    let ask = optional!("virtdisk.dll", c"GetStorageDependencyInformation", Signature)?;
    // SAFETY: quem chama entrega `size` bytes em `room`.
    Some(unsafe { ask(disk, flags, size, room, used) })
}

/// A camada que imita o Windows traz algumas funções sem nada dentro, e chamá-las derruba o
/// programa: quem usa uma dessas pergunta antes.
pub fn real_windows() -> bool {
    static REAL: OnceLock<bool> = OnceLock::new();
    *REAL.get_or_init(|| find("ntdll.dll", c"wine_get_version").is_none())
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

/// Como a janela se ajusta à escala da tela: 0 não se ajusta, 1 à do sistema, 2 e 3 à de cada
/// monitor. `None` no Windows que não diz (antes do 10, 1607).
pub fn window_dpi_awareness(hwnd: HWND) -> Option<u32> {
    let context = optional!("user32.dll", c"GetWindowDpiAwarenessContext", unsafe extern "system" fn(HWND) -> isize)?;
    let kind = optional!("user32.dll", c"GetAwarenessFromDpiAwarenessContext", unsafe extern "system" fn(isize) -> i32)?;
    let same = optional!("user32.dll", c"AreDpiAwarenessContextsEqual", unsafe extern "system" fn(isize, isize) -> BOOL)?;
    /// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    const SECOND: isize = -4;
    unsafe {
        let context = context(hwnd);
        if context == 0 {
            return None;
        }
        if same(context, SECOND).as_bool() { Some(3) } else { u32::try_from(kind(context)).ok() }
    }
}

/// A camada em que o Windows põe a janela; `None` antes do 8, que só tinha uma.
pub fn window_band(hwnd: HWND) -> Option<u32> {
    let ask = optional!("user32.dll", c"GetWindowBand", unsafe extern "system" fn(HWND, *mut u32) -> BOOL)?;
    let mut band = 0;
    unsafe { ask(hwnd, &mut band) }.as_bool().then_some(band)
}

/// A escala em que uma janela de qualquer programa se desenha; `None` no Windows que não diz.
pub fn window_dpi(hwnd: HWND) -> Option<u32> {
    let ask = optional!("user32.dll", c"GetDpiForWindow", unsafe extern "system" fn(HWND) -> u32)?;
    Some(unsafe { ask(hwnd) }).filter(|dpi| *dpi > 0)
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

/// A prioridade de um processo na fila da placa de vídeo: de 0 (ociosa) a 5 (tempo real).
pub fn gpu_priority(process: HANDLE) -> Option<u32> {
    let ask = optional!("gdi32.dll", c"D3DKMTGetProcessSchedulingPriorityClass", unsafe extern "system" fn(HANDLE, *mut i32) -> i32)?;
    let mut class = -1i32;
    (unsafe { ask(process, &mut class) } >= 0).then_some(class).and_then(|class| u32::try_from(class).ok()).filter(|class| *class <= 5)
}

pub fn set_gpu_priority(process: HANDLE, class: u32) -> Result<()> {
    let set = optional!("gdi32.dll", c"D3DKMTSetProcessSchedulingPriorityClass", unsafe extern "system" fn(HANDLE, i32) -> i32).ok_or_else(missing)?;
    NTSTATUS(unsafe { set(process, class as i32) }).ok()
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
    for extra in compute_adapters() {
        if adapters.iter().any(|known| same(known.AdapterLuid, extra.AdapterLuid)) {
            close(extra.hAdapter);
        } else {
            adapters.push(extra);
        }
    }
    adapters
}

/// As que só calculam (as NPUs), que o Windows 10 2004 em diante só põe na lista de quem as pede.
fn compute_adapters() -> Vec<D3DKMT_ADAPTERINFO> {
    type Signature = unsafe extern "system" fn(*mut D3DKMT_ENUMADAPTERS3) -> NTSTATUS;
    let Some(enumerate) = optional!("gdi32.dll", c"D3DKMTEnumAdapters3", Signature) else { return Vec::new() };
    // Bit 0: também as só de computação.
    let mut list = D3DKMT_ENUMADAPTERS3 { Filter: D3DKMT_ENUMADAPTERS_FILTER { Value: 1 }, ..Default::default() };
    if unsafe { enumerate(&mut list) }.is_err() || !(1..=256).contains(&list.NumAdapters) {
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

/// `NtQuerySystemInformationEx` sobre um grupo de processadores: a de sempre só responde pelo
/// grupo da thread que pergunta, e um computador de mais de 64 processadores tem vários.
pub fn group_information(class: u32, group: u16, buffer: *mut c_void, length: u32) -> Option<u32> {
    type Signature = unsafe extern "system" fn(u32, *const c_void, u32, *mut c_void, u32, *mut u32) -> i32;
    let function = optional!("ntdll.dll", c"NtQuerySystemInformationEx", Signature)?;
    let mut written = 0;
    (unsafe { function(class, (&raw const group).cast(), 2, buffer, length, &mut written) } >= 0).then_some(written)
}

/// O temporizador do Windows, em centenas de nanossegundos: (o mais folgado, o mais fino, o de agora).
pub fn timer_resolution() -> Option<(u32, u32, u32)> {
    let function = optional!("ntdll.dll", c"NtQueryTimerResolution", unsafe extern "system" fn(*mut u32, *mut u32, *mut u32) -> i32)?;
    let (mut coarsest, mut finest, mut now) = (0, 0, 0);
    (unsafe { function(&mut coarsest, &mut finest, &mut now) } >= 0 && now > 0 && finest <= now && now <= coarsest).then_some((coarsest, finest, now))
}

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

/// As perguntas ao cadastro do Windows Installer. Carregadas só quando se pergunta:
/// a biblioteca é grande, e quase nunca usada.
pub struct Installer {
    /// (produto, conta, contextos, índice) → produto, contexto e conta.
    pub products: unsafe extern "system" fn(PCWSTR, PCWSTR, u32, u32, *mut u16, *mut i32, *mut u16, *mut u32) -> u32,
    /// (produto, conta, contexto, dado) → texto.
    pub product: unsafe extern "system" fn(PCWSTR, PCWSTR, i32, PCWSTR, *mut u16, *mut u32) -> u32,
    /// (produto, conta, contextos, estados, índice) → atualização, produto, contexto e conta.
    pub patches: unsafe extern "system" fn(PCWSTR, PCWSTR, u32, u32, u32, *mut u16, *mut u16, *mut i32, *mut u16, *mut u32) -> u32,
    /// (atualização, produto, conta, contexto, dado) → texto.
    pub patch: unsafe extern "system" fn(PCWSTR, PCWSTR, PCWSTR, i32, PCWSTR, *mut u16, *mut u32) -> u32,
}

pub fn installer() -> Option<Installer> {
    Some(Installer {
        products: optional!("msi.dll", c"MsiEnumProductsExW", unsafe extern "system" fn(PCWSTR, PCWSTR, u32, u32, *mut u16, *mut i32, *mut u16, *mut u32) -> u32)?,
        product: optional!("msi.dll", c"MsiGetProductInfoExW", unsafe extern "system" fn(PCWSTR, PCWSTR, i32, PCWSTR, *mut u16, *mut u32) -> u32)?,
        patches: optional!("msi.dll", c"MsiEnumPatchesExW", unsafe extern "system" fn(PCWSTR, PCWSTR, u32, u32, u32, *mut u16, *mut u16, *mut i32, *mut u16, *mut u32) -> u32)?,
        patch: optional!("msi.dll", c"MsiGetPatchInfoExW", unsafe extern "system" fn(PCWSTR, PCWSTR, PCWSTR, i32, PCWSTR, *mut u16, *mut u32) -> u32)?,
    })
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

/// Os textos (TXT) de um nome, perguntados ao servidor de nomes deste computador. O erro é o do DNS.
pub fn name_texts(name: &str) -> std::result::Result<Vec<String>, i32> {
    #[repr(C)]
    struct Record {
        next: *mut Record,
        name: PWSTR,
        kind: u16,
        length: u16,
        flags: u32,
        left: u32,
        reserved: u32,
        /// Quantos pedaços, e o ponteiro para cada um.
        count: usize,
        parts: [PWSTR; 1],
    }
    type Query = unsafe extern "system" fn(PCWSTR, u16, u32, *mut c_void, *mut *mut Record, *mut c_void) -> i32;
    type Free = unsafe extern "system" fn(*const c_void, i32);
    const TXT: u16 = 16;
    let (Some(query), Some(free)) = (optional!("dnsapi.dll", c"DnsQuery_W", Query), optional!("dnsapi.dll", c"DnsFree", Free)) else { return Err(-1) };
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut answer: *mut Record = std::ptr::null_mut();
    let mut out = Vec::new();
    // SAFETY: a lista é do Windows, com os textos no mesmo bloco, e se devolve inteira no fim.
    unsafe {
        let status = query(PCWSTR(name.as_ptr()), TXT, 0, std::ptr::null_mut(), &mut answer, std::ptr::null_mut());
        if status != 0 {
            return Err(status);
        }
        let mut at = answer;
        while !at.is_null() {
            let record = &*at;
            if record.kind == TXT {
                let parts = std::slice::from_raw_parts(&raw const (*at).parts as *const PWSTR, (record.count & 0xFFFF_FFFF).min(16));
                out.push(parts.iter().filter(|part| !part.is_null()).map(|part| part.to_string().unwrap_or_default()).collect());
            }
            at = record.next;
        }
        free(answer as *const c_void, 1);
    }
    Ok(out)
}

// --- Filtros do sistema de arquivos ------------------------------------------------------------

/// Uma volta pela lista do gerenciador de filtros: `first` começa, `next` continua e cada
/// resposta entra como veio.
fn filter_walk(first: impl Fn(*mut c_void, u32, *mut u32, *mut isize) -> i32, next: impl Fn(isize, *mut c_void, u32, *mut u32) -> i32, close: impl Fn(isize)) -> Option<Vec<Vec<u8>>> {
    let mut buffer = vec![0u64; 512];
    let size = size_of_val(&buffer[..]) as u32;
    let (mut used, mut search, mut out) = (0, -1isize, Vec::new());
    let mut result = first(buffer.as_mut_ptr().cast(), size, &mut used, &mut search);
    if result < 0 && search == -1 {
        // "Não há mais" também é resposta; o resto (sem permissão…) não é.
        return (result as u32 == 0x8007_0103).then(Vec::new);
    }
    while result >= 0 && out.len() < 4096 {
        out.push(buffer.iter().flat_map(|part| part.to_le_bytes()).take(used.min(size) as usize).collect());
        buffer.fill(0);
        result = next(search, buffer.as_mut_ptr().cast(), size, &mut used);
    }
    close(search);
    Some(out)
}

/// Os filtros carregados, um `FILTER_AGGREGATE_STANDARD_INFORMATION` cada. `None` = o Windows não
/// deixou (precisa de administrador).
pub fn filters() -> Option<Vec<Vec<u8>>> {
    const STANDARD: i32 = 2;
    // A camada que imita o Windows traz a biblioteca, mas sem nada dentro: chamá-la derruba o programa.
    if !real_windows() {
        return None;
    }
    let first = optional!("fltlib.dll", c"FilterFindFirst", unsafe extern "system" fn(i32, *mut c_void, u32, *mut u32, *mut isize) -> i32)?;
    let next = optional!("fltlib.dll", c"FilterFindNext", unsafe extern "system" fn(isize, i32, *mut c_void, u32, *mut u32) -> i32)?;
    let close = optional!("fltlib.dll", c"FilterFindClose", unsafe extern "system" fn(isize) -> i32)?;
    filter_walk(|b, s, u, h| unsafe { first(STANDARD, b, s, u, h) }, |h, b, s, u| unsafe { next(h, STANDARD, b, s, u) }, |h| { unsafe { close(h) }; })
}

/// Onde um filtro está ligado, um `INSTANCE_FULL_INFORMATION` por volume.
pub fn filter_instances(name: &str) -> Option<Vec<Vec<u8>>> {
    const FULL: i32 = 2;
    if !real_windows() {
        return None;
    }
    let first = optional!("fltlib.dll", c"FilterInstanceFindFirst", unsafe extern "system" fn(PCWSTR, i32, *mut c_void, u32, *mut u32, *mut isize) -> i32)?;
    let next = optional!("fltlib.dll", c"FilterInstanceFindNext", unsafe extern "system" fn(isize, i32, *mut c_void, u32, *mut u32) -> i32)?;
    let close = optional!("fltlib.dll", c"FilterInstanceFindClose", unsafe extern "system" fn(isize) -> i32)?;
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    filter_walk(|b, s, u, h| unsafe { first(PCWSTR(name.as_ptr()), FULL, b, s, u, h) }, |h, b, s, u| unsafe { next(h, FULL, b, s, u) }, |h| { unsafe { close(h) }; })
}

/// A letra de um volume do núcleo ("\Device\HarddiskVolume3" → "C:"), se tem uma.
pub fn filter_volume(name: &str) -> Option<String> {
    let dos = optional!("fltlib.dll", c"FilterGetDosName", unsafe extern "system" fn(PCWSTR, *mut u16, u32) -> i32).filter(|_| real_windows())?;
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut found = [0u16; 260];
    (unsafe { dos(PCWSTR(name.as_ptr()), found.as_mut_ptr(), found.len() as u32) } >= 0).then(|| String::from_utf16_lossy(&found[..found.iter().position(|c| *c == 0).unwrap_or(0)])).filter(|text| !text.is_empty())
}

// --- Assinaturas ------------------------------------------------------------------------------------

/// Os catálogos de assinaturas pelo resumo SHA-256, que o Windows 7 não oferece.
pub fn catalog_sha256() -> Option<isize> {
    type Signature = unsafe extern "system" fn(*mut isize, *const windows::core::GUID, PCWSTR, *const c_void, u32) -> BOOL;
    let open = optional!("wintrust.dll", c"CryptCATAdminAcquireContext2", Signature)?;
    let mut admin = 0isize;
    unsafe { open(&mut admin, std::ptr::null(), windows::core::w!("SHA256"), std::ptr::null(), 0) }.as_bool().then_some(admin)
}

pub unsafe fn catalog_hash(admin: isize, file: HANDLE, length: *mut u32, hash: *mut u8) -> bool {
    type Signature = unsafe extern "system" fn(isize, HANDLE, *mut u32, *mut u8, u32) -> BOOL;
    optional!("wintrust.dll", c"CryptCATAdminCalcHashFromFileHandle2", Signature).is_some_and(|hashing| unsafe { hashing(admin, file, length, hash, 0) }.as_bool())
}

// --- O que se sabe de um processo ----------------------------------------------------------------------

/// O tipo de máquina (`IMAGE_FILE_MACHINE_*`) do processo e o do Windows. `None` onde este
/// Windows não sabe dizer (antes do 10 de 2015).
pub fn machines(process: HANDLE) -> Option<(u16, u16)> {
    type Signature = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> BOOL;
    let ask = optional!("kernel32.dll", c"IsWow64Process2", Signature)?;
    let (mut guest, mut native) = (0u16, 0u16);
    if !unsafe { ask(process, &mut guest, &mut native) }.as_bool() {
        return None;
    }
    // O de 64 bits emulado num processador ARM não conta como WOW64: só esta classe o distingue
    // (PROCESS_MACHINE_INFORMATION, do Windows 11).
    let mut machine = [0u8; 8];
    let known = unsafe { GetProcessInformation(process, PROCESS_INFORMATION_CLASS(9), machine.as_mut_ptr() as *mut c_void, 8) }.is_ok();
    let exact = u16::from_le_bytes([machine[0], machine[1]]);
    Some((if known && exact != 0 { exact } else if guest != 0 { guest } else { native }, native))
}

/// Uma das proteções contra ataques (`PROCESS_MITIGATION_POLICY`), em bits. Do Windows 8 em diante.
pub fn mitigation(process: HANDLE, policy: i32) -> Option<u32> {
    type Signature = unsafe extern "system" fn(HANDLE, i32, *mut c_void, usize) -> BOOL;
    let ask = optional!("kernel32.dll", c"GetProcessMitigationPolicy", Signature)?;
    // Todas têm quatro bytes de bits; a da execução de dados (0) leva mais um campo.
    let mut value = [0u32; 2];
    unsafe { ask(process, policy, value.as_mut_ptr() as *mut c_void, if policy == 0 { 8 } else { 4 }) }.as_bool().then_some(value[0])
}

fn process_name(ask: unsafe extern "system" fn(HANDLE, *mut u32, *mut u16) -> i32, process: HANDLE) -> Option<String> {
    let mut length = 0u32;
    unsafe {
        // ERROR_INSUFFICIENT_BUFFER; qualquer outra coisa quer dizer que não há nome.
        if ask(process, &mut length, std::ptr::null_mut()) != 122 || length > 4096 {
            return None;
        }
        let mut text = vec![0u16; length as usize];
        (ask(process, &mut length, text.as_mut_ptr()) == 0).then(|| String::from_utf16_lossy(&text[..(length as usize).saturating_sub(1).min(text.len())]))
    }
}

/// O pacote da loja a que o processo pertence e a identidade do aplicativo.
pub fn package(process: HANDLE) -> (Option<String>, Option<String>) {
    type Signature = unsafe extern "system" fn(HANDLE, *mut u32, *mut u16) -> i32;
    let ask = |function: Option<Signature>| function.and_then(|function| process_name(function, process));
    (ask(optional!("kernel32.dll", c"GetPackageFullName", Signature)), ask(optional!("kernel32.dll", c"GetApplicationUserModelId", Signature)))
}

/// Como o processo lida com a escala da tela: 0 não lida, 1 com a do sistema, 2 com a de
/// cada monitor; 3 é a segunda versão disso.
pub fn dpi_awareness(process: HANDLE) -> Option<u32> {
    type Context = unsafe extern "system" fn(HANDLE) -> DPI_AWARENESS_CONTEXT;
    type Equal = unsafe extern "system" fn(DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT) -> BOOL;
    if let (Some(of), Some(equal)) = (optional!("user32.dll", c"GetDpiAwarenessContextForProcess", Context), optional!("user32.dll", c"AreDpiAwarenessContextsEqual", Equal)) {
        let context = unsafe { of(process) };
        // Os contextos conhecidos são -1 a -5 (windef.h); o -5 é o sem escala com texto melhorado.
        let known = [(-1isize, 0), (-5, 0), (-2, 1), (-3, 2), (-4, 3)];
        return known.into_iter().find(|(id, _)| unsafe { equal(context, DPI_AWARENESS_CONTEXT(*id as *mut c_void)) }.as_bool()).map(|(_, kind)| kind);
    }
    type Older = unsafe extern "system" fn(HANDLE, *mut i32) -> HRESULT;
    let mut kind = -1;
    let ask = optional!("shcore.dll", c"GetProcessDpiAwareness", Older)?;
    unsafe { ask(process, &mut kind) }.is_ok().then_some(())?;
    u32::try_from(kind).ok().filter(|kind| *kind <= 2)
}

/// Os conjuntos de processadores que o processo prefere (vazio = nenhum em especial).
pub fn default_cpu_sets(process: HANDLE) -> Option<Vec<u32>> {
    type Signature = unsafe extern "system" fn(HANDLE, *mut u32, u32, *mut u32) -> BOOL;
    let ask = optional!("kernel32.dll", c"GetProcessDefaultCpuSets", Signature)?;
    let (mut ids, mut count) = (vec![0u32; 1024], 0u32);
    if !unsafe { ask(process, ids.as_mut_ptr(), ids.len() as u32, &mut count) }.as_bool() {
        return None;
    }
    ids.truncate(count as usize);
    Some(ids)
}

/// O nome que o programa deu à thread. Do Windows 10 de 2016 em diante.
pub fn thread_name(thread: HANDLE) -> Option<String> {
    let ask = optional!("kernel32.dll", c"GetThreadDescription", unsafe extern "system" fn(HANDLE, *mut PWSTR) -> HRESULT)?;
    let mut text = PWSTR::null();
    if unsafe { ask(thread, &mut text) }.is_err() || text.is_null() {
        return None;
    }
    let name = unsafe { text.to_string() }.unwrap_or_default();
    unsafe { windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(text.0 as *mut c_void))) };
    Some(name)
}

/// A thread pediu para rodar economizando energia? `None` se o Windows não diz ou se é ele quem
/// decide. Do Windows 10 de 2017 em diante.
pub fn thread_eco(thread: HANDLE) -> Option<bool> {
    // ThreadPowerThrottling (3): THREAD_POWER_THROTTLING_STATE, com a versão, o que ela controla e como.
    let ask = optional!("kernel32.dll", c"GetThreadInformation", unsafe extern "system" fn(HANDLE, i32, *mut c_void, u32) -> BOOL)?;
    let mut state = [1u32, 0, 0];
    (unsafe { ask(thread, 3, state.as_mut_ptr().cast(), 12) }.as_bool() && state[1] & 1 != 0).then_some(state[2] & 1 != 0)
}

/// O serviço a que uma marca de thread pertence (`I_QueryTagInformation`). `None` se a marca
/// não é de nenhum serviço desse processo.
pub fn service_of_tag(pid: u32, tag: u32) -> Option<String> {
    #[repr(C)]
    struct Query {
        pid: u32,
        tag: u32,
        kind: u32,
        name: PWSTR,
    }
    let ask = optional!("advapi32.dll", c"I_QueryTagInformation", unsafe extern "system" fn(*const c_void, u32, *mut Query) -> u32)?;
    let mut query = Query { pid, tag, kind: 0, name: PWSTR::null() };
    // 1 = o nome do serviço a partir da marca.
    if unsafe { ask(std::ptr::null(), 1, &mut query) } != 0 || query.name.is_null() {
        return None;
    }
    let name = unsafe { query.name.to_string() }.ok();
    unsafe { windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(query.name.0 as *mut c_void))) };
    name.filter(|name| !name.is_empty())
}

/// O identificador de segurança de um serviço, que sai do nome dele: 68 bytes chegam para qualquer um.
pub fn service_sid(name: &str) -> Option<Vec<u8>> {
    #[repr(C)]
    struct Text {
        length: u16,
        room: u16,
        start: *const u16,
    }
    let ask = optional!("ntdll.dll", c"RtlCreateServiceSid", unsafe extern "system" fn(*const Text, *mut c_void, *mut u32) -> i32)?;
    let name: Vec<u16> = name.encode_utf16().collect();
    let length = u16::try_from(name.len() * 2).ok()?;
    let text = Text { length, room: length, start: name.as_ptr() };
    let (mut sid, mut size) = ([0u32; 17], 68u32);
    if unsafe { ask(&text, sid.as_mut_ptr().cast(), &mut size) } < 0 {
        return None;
    }
    Some(sid.iter().flat_map(|word| word.to_le_bytes()).take(size as usize).collect())
}

// --- Contas da rede em 64 bits ---------------------------------------------------------------

/// Os segmentos TCP recebidos e enviados nesta família (2 = IPv4, 23 = IPv6), sem dar a volta nos 32 bits.
pub fn tcp_segments(family: u32) -> Option<(u64, u64)> {
    type Signature = unsafe extern "system" fn(*mut MIB_TCPSTATS2, u32) -> u32;
    let ask = optional!("iphlpapi.dll", c"GetTcpStatisticsEx2", Signature)?;
    let mut found = MIB_TCPSTATS2::default();
    (unsafe { ask(&mut found, family) } == 0).then_some((found.dw64InSegs, found.dw64OutSegs))
}

/// O mesmo dos datagramas UDP.
pub fn udp_datagrams(family: u32) -> Option<(u64, u64)> {
    type Signature = unsafe extern "system" fn(*mut MIB_UDPSTATS2, u32) -> u32;
    let ask = optional!("iphlpapi.dll", c"GetUdpStatisticsEx2", Signature)?;
    let mut found = MIB_UDPSTATS2::default();
    (unsafe { ask(&mut found, family) } == 0).then_some((found.dw64InDatagrams, found.dw64OutDatagrams))
}

/// A ficha (XML) de uma rede salva. Sem pedir a senha: o Windows a devolve cifrada, e quem a lê
/// descarta essa parte.
pub fn wifi_profile(session: HANDLE, interface: &windows::core::GUID, name: &str) -> Option<String> {
    type Signature = unsafe extern "system" fn(HANDLE, *const windows::core::GUID, PCWSTR, *const c_void, *mut PWSTR, *mut u32, *mut u32) -> u32;
    let ask = optional!("wlanapi.dll", c"WlanGetProfile", Signature)?;
    let free = optional!("wlanapi.dll", c"WlanFreeMemory", unsafe extern "system" fn(*mut c_void))?;
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let (mut xml, mut flags) = (PWSTR::null(), 0);
    if unsafe { ask(session, interface, PCWSTR(name.as_ptr()), std::ptr::null(), &mut xml, &mut flags, std::ptr::null_mut()) } != 0 || xml.is_null() {
        return None;
    }
    let text = unsafe { xml.to_string() }.ok();
    unsafe { free(xml.0 as *mut c_void) };
    text.map(|text| keyless(&text))
}

/// A ficha sem a parte da senha, nem cifrada.
fn keyless(xml: &str) -> String {
    const MARKS: [&str; 2] = ["<keyMaterial>", "</keyMaterial>"];
    match (xml.find(MARKS[0]), xml.find(MARKS[1])) {
        (Some(from), Some(to)) if from < to => format!("{}{}", &xml[..from], &xml[to + MARKS[1].len()..]),
        (Some(from), _) => xml[..from].to_string(),
        _ => xml.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_senha_fica_de_fora() {
        assert_eq!(keyless("<a>1</a><keyMaterial>01AB</keyMaterial><b/>"), "<a>1</a><b/>");
        assert_eq!((keyless("<a/><keyMaterial>01AB").as_str(), keyless("<a/>").as_str()), ("<a/>", "<a/>"));
    }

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

    #[test]
    fn sistema_de_verdade_para_o_programa_de_32_bits() {
        assert_eq!(through("C:\\Windows", "c:\\windows\\System32\\drivers\\a.sys"), "C:\\Windows\\Sysnative\\drivers\\a.sys");
        assert_eq!(through("C:\\Windows", "C:\\Windows\\SysWOW64\\a.dll"), "C:\\Windows\\SysWOW64\\a.dll");
        assert_eq!(through("", "C:\\x"), "C:\\x");
    }
}
