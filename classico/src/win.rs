//! As chamadas do Windows.
//!
//! No primeiro bloco, só o que o Windows 95 de fábrica já tem: é o que fica na
//! tabela de importações, e um nome a mais ali impediria o programa de abrir.
//! Todo o resto é procurado na hora (`late!`) e, se não existe, a chamada devolve
//! o valor combinado. As versões "W" (Unicode) também: no 95, 98 e Me elas não
//! funcionam, e nos outros são as usadas (veja `text.rs`).

#![allow(non_snake_case, clippy::too_many_arguments, clippy::missing_safety_doc)]

use core::sync::atomic::{AtomicUsize, Ordering};

/// Janela, menu, ícone, arquivo, chave… tudo cabe num ponteiro.
pub type H = usize;
/// Um texto terminado em zero, no formato deste Windows.
pub type T = *const u16;
pub type Proc = unsafe extern "system" fn(H, u32, usize, isize) -> isize;

macro_rules! imports {
    ($($dll:literal { $(fn $name:ident($($a:ident: $t:ty),*) $(-> $r:ty)?;)* })*) => {$(
        #[link(name = $dll, kind = "raw-dylib", import_name_type = "undecorated")]
        unsafe extern "system" { $(pub fn $name($($a: $t),*) $(-> $r)?;)* }
    )*};
}

imports! {
"kernel32" {
    fn GetProcessHeap() -> H;
    fn HeapAlloc(heap: H, flags: u32, size: usize) -> *mut u8;
    fn HeapReAlloc(heap: H, flags: u32, block: *mut u8, size: usize) -> *mut u8;
    fn HeapFree(heap: H, flags: u32, block: *mut u8) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetTickCount() -> u32;
    fn CreateThread(security: usize, stack: usize, run: unsafe extern "system" fn(usize) -> u32, with: usize, flags: u32, id: *mut u32) -> H;
    fn Sleep(ms: u32);
    fn GetModuleHandleA(name: *const u8) -> H;
    fn LoadLibraryA(name: *const u8) -> H;
    fn GetProcAddress(module: H, name: *const u8) -> usize;
    fn GetVersionExA(info: *mut VersionInfo) -> i32;
    fn GetLastError() -> u32;
    fn SetErrorMode(mode: u32) -> u32;
    fn CloseHandle(handle: H) -> i32;
    fn LocalFree(memory: usize) -> usize;
    fn CreateFileA(name: T, access: u32, share: u32, security: usize, how: u32, flags: u32, model: H) -> H;
    fn SetFilePointer(file: H, to: i32, high: usize, from: u32) -> u32;
    fn ReadFile(file: H, to: *mut u8, size: u32, read: *mut u32, overlapped: usize) -> i32;
    fn WriteFile(file: H, from: *const u8, size: u32, written: *mut u32, overlapped: usize) -> i32;
    fn GetFileSize(file: H, high: *mut u32) -> u32;
    fn CreateDirectoryA(name: T, security: usize) -> i32;
    fn DeleteFileA(name: T) -> i32;
    fn MoveFileA(from: T, to: T) -> i32;
    fn FindFirstFileA(pattern: T, data: *mut u8) -> H;
    fn FindNextFileA(find: H, data: *mut u8) -> i32;
    fn FindClose(find: H) -> i32;
    fn GetShortPathNameA(from: T, to: *mut u16, size: u32) -> u32;
    fn SearchPathA(path: usize, name: T, extension: usize, size: u32, to: *mut u16, part: *mut usize) -> u32;
    fn DeviceIoControl(device: H, code: u32, input: *const u8, input_size: u32, out: *mut u8, out_size: u32, got: *mut u32, overlapped: usize) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> H;
    fn TerminateProcess(process: H, code: u32) -> i32;
    fn GetPriorityClass(process: H) -> u32;
    fn SetPriorityClass(process: H, class: u32) -> i32;
    fn ReadProcessMemory(process: H, from: usize, to: *mut u8, size: usize, read: *mut usize) -> i32;
    fn VirtualQueryEx(process: H, at: usize, info: *mut u32, size: usize) -> usize;
    fn GetCurrentProcess() -> H;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThreadId() -> u32;
    fn CreateProcessA(name: usize, line: *mut u8, process: usize, thread: usize, inherit: i32, flags: u32, environment: usize, folder: usize, about: *const u32, made: *mut usize) -> i32;
    fn CreatePipe(read: *mut H, write: *mut H, security: *const usize, size: u32) -> i32;
    fn PeekNamedPipe(pipe: H, to: *mut u8, size: u32, read: usize, ready: *mut u32, left: usize) -> i32;
    fn GetStdHandle(which: u32) -> H;
    fn WaitForSingleObject(object: H, ms: u32) -> u32;
    fn GetCurrentThread() -> H;
    fn SetThreadAffinityMask(thread: H, mask: usize) -> usize;
    fn SetThreadPriority(thread: H, priority: i32) -> i32;
    fn QueryPerformanceCounter(count: *mut u64) -> i32;
    fn QueryPerformanceFrequency(per_second: *mut u64) -> i32;
    fn GlobalMemoryStatus(status: *mut u32);
    fn GetSystemInfo(info: *mut u32);
    fn GetComputerNameA(to: *mut u16, size: *mut u32) -> i32;
    fn GetWindowsDirectoryA(to: *mut u16, size: u32) -> u32;
    fn GetModuleFileNameA(module: H, to: *mut u16, size: u32) -> u32;
    fn GetCommandLineA() -> *const u8;
    fn GetEnvironmentVariableA(name: T, to: *mut u16, size: u32) -> u32;
    fn GetLogicalDrives() -> u32;
    fn CreateEventA(security: usize, manual: i32, on: i32, name: usize) -> H;
    fn SetEvent(event: H) -> i32;
    fn DuplicateHandle(from: H, handle: H, to: H, made: *mut H, access: u32, inherit: i32, options: u32) -> i32;
    fn GetFileInformationByHandle(file: H, about: *mut u32) -> i32;
    fn GetDriveTypeA(root: *const u8) -> u32;
    fn GetDiskFreeSpaceA(root: *const u8, sectors: *mut u32, bytes: *mut u32, free: *mut u32, total: *mut u32) -> i32;
    fn GetVolumeInformationA(root: *const u8, name: *mut u16, size: u32, serial: *mut u32, longest: *mut u32, flags: *mut u32, system: *mut u16, system_size: u32) -> i32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, size: i32, to: *mut u16, to_size: i32) -> i32;
    fn WideCharToMultiByte(page: u32, flags: u32, from: *const u16, size: i32, to: *mut u8, to_size: i32, default: *const u8, used: *mut i32) -> i32;
    fn GetACP() -> u32;
    fn GetLocaleInfoA(locale: u32, kind: u32, to: *mut u8, size: i32) -> i32;
    fn GetDateFormatA(locale: u32, flags: u32, date: *const u16, format: usize, to: *mut u8, size: i32) -> i32;
    fn GetUserDefaultLangID() -> u16;
    fn GetLocalTime(time: *mut u16);
    fn GetTimeZoneInformation(to: *mut u32) -> u32;
    fn GetEnvironmentStrings() -> *const u8;
    fn FileTimeToLocalFileTime(from: *const u64, to: *mut u64) -> i32;
    fn FileTimeToSystemTime(from: *const u64, to: *mut u16) -> i32;
    fn LocalFileTimeToFileTime(from: *const u64, to: *mut u64) -> i32;
    fn SystemTimeToFileTime(from: *const u16, to: *mut u64) -> i32;
    fn CreateMutexA(security: usize, owner: i32, name: *const u8) -> H;
    fn GlobalAlloc(flags: u32, size: usize) -> H;
    fn GlobalLock(block: H) -> *mut u8;
    fn GlobalUnlock(block: H) -> i32;
    fn GetExitCodeProcess(process: H, code: *mut u32) -> i32;
    fn ExpandEnvironmentStringsA(from: T, to: *mut u16, size: u32) -> u32;
    fn FormatMessageA(flags: u32, source: usize, code: u32, language: u32, to: *mut u16, size: u32, values: usize) -> u32;
}
"user32" {
    fn RegisterClassExA(class: *const WindowClass) -> u16;
    fn CreateWindowExA(ex: u32, class: T, title: T, style: u32, x: i32, y: i32, w: i32, h: i32, parent: H, menu: H, instance: H, param: usize) -> H;
    fn DestroyWindow(window: H) -> i32;
    fn DefWindowProcA(window: H, message: u32, w: usize, l: isize) -> isize;
    fn GetMessageA(message: *mut Message, window: H, from: u32, to: u32) -> i32;
    fn DispatchMessageA(message: *const Message) -> isize;
    fn TranslateMessage(message: *const Message) -> i32;
    fn IsDialogMessageA(dialog: H, message: *const Message) -> i32;
    fn PostQuitMessage(code: i32);
    fn SendMessageA(window: H, message: u32, w: usize, l: isize) -> isize;
    fn PostMessageA(window: H, message: u32, w: usize, l: isize) -> i32;
    fn RegisterWindowMessageA(name: *const u8) -> u32;
    fn FindWindowA(class: *const u8, title: *const u8) -> H;
    fn ShowWindow(window: H, how: i32) -> i32;
    fn UpdateWindow(window: H) -> i32;
    fn EnableWindow(window: H, on: i32) -> i32;
    fn MoveWindow(window: H, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    fn SetWindowPos(window: H, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn GetClientRect(window: H, rect: *mut Rect) -> i32;
    fn GetWindowRect(window: H, rect: *mut Rect) -> i32;
    fn IsZoomed(window: H) -> i32;
    fn EnumChildWindows(window: H, call: unsafe extern "system" fn(H, isize) -> i32, with: isize) -> i32;
    fn InvalidateRect(window: H, rect: *const Rect, erase: i32) -> i32;
    fn SetScrollInfo(window: H, bar: i32, info: *const [u32; 7], redraw: i32) -> i32;
    fn GetScrollInfo(window: H, bar: i32, info: *mut [u32; 7]) -> i32;
    fn BeginPaint(window: H, paint: *mut Paint) -> H;
    fn EndPaint(window: H, paint: *const Paint) -> i32;
    fn GetDC(window: H) -> H;
    fn ReleaseDC(window: H, dc: H) -> i32;
    fn FillRect(dc: H, rect: *const Rect, brush: H) -> i32;
    fn DrawFrameControl(dc: H, rect: *mut Rect, kind: u32, state: u32) -> i32;
    fn DrawFocusRect(dc: H, rect: *const Rect) -> i32;
    fn DrawTextA(dc: H, text: T, size: i32, rect: *mut Rect, format: u32) -> i32;
    fn SetWindowLongA(window: H, which: i32, value: i32) -> i32;
    fn SetTimer(window: H, id: usize, ms: u32, call: usize) -> usize;
    fn KillTimer(window: H, id: usize) -> i32;
    fn LoadIconA(module: H, name: usize) -> H;
    fn LoadCursorA(module: H, name: usize) -> H;
    fn SetCursor(cursor: H) -> H;
    fn RedrawWindow(window: H, area: *const Rect, region: H, flags: u32) -> i32;
    fn CreateIconIndirect(info: *const [usize; 5]) -> H;
    fn DestroyIcon(icon: H) -> i32;
    fn CreateMenu() -> H;
    fn CreatePopupMenu() -> H;
    fn AppendMenuA(menu: H, flags: u32, id: usize, text: T) -> i32;
    fn TrackPopupMenu(menu: H, flags: u32, x: i32, y: i32, reserved: i32, window: H, rect: usize) -> i32;
    fn DestroyMenu(menu: H) -> i32;
    fn SetMenu(window: H, menu: H) -> i32;
    fn ScreenToClient(window: H, point: *mut Point) -> i32;
    fn GetKeyboardLayoutList(count: i32, to: *mut usize) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn SetForegroundWindow(window: H) -> i32;
    fn GetForegroundWindow() -> H;
    fn OemToCharBuffA(from: *const u8, to: *mut u8, size: u32) -> i32;
    fn GetDesktopWindow() -> H;
    fn SetFocus(window: H) -> H;
    fn SetCapture(window: H) -> H;
    fn ReleaseCapture() -> i32;
    fn GetFocus() -> H;
    fn GetParent(window: H) -> H;
    fn GetKeyState(key: i32) -> i16;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn MessageBeep(kind: u32) -> i32;
    fn MessageBoxA(window: H, text: T, title: T, flags: u32) -> i32;
    fn GetWindowTextA(window: H, to: *mut u16, size: i32) -> i32;
    fn SetWindowTextA(window: H, text: T) -> i32;
    fn GetClassNameA(window: H, to: *mut u16, size: i32) -> i32;
    fn EnumWindows(call: unsafe extern "system" fn(H, isize) -> i32, param: isize) -> i32;
    fn IsWindowVisible(window: H) -> i32;
    fn IsIconic(window: H) -> i32;
    fn GetWindowThreadProcessId(window: H, pid: *mut u32) -> u32;
    fn GetWindow(window: H, which: u32) -> H;
    fn GetWindowLongA(window: H, index: i32) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SystemParametersInfoA(action: u32, param: u32, data: *mut u8, flags: u32) -> i32;
    fn GetSysColor(index: i32) -> u32;
    fn ExitWindowsEx(flags: u32, reserved: u32) -> i32;
    fn OpenClipboard(window: H) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, data: H) -> H;
    fn CloseClipboard() -> i32;
    fn GetClipboardOwner() -> H;
    fn GetWindowPlacement(window: H, to: *mut u32) -> i32;
}
"gdi32" {
    fn CreateCompatibleDC(dc: H) -> H;
    fn CreateCompatibleBitmap(dc: H, w: i32, h: i32) -> H;
    fn CreateBitmap(w: i32, h: i32, planes: u32, bits: u32, data: *const u8) -> H;
    fn SelectObject(dc: H, object: H) -> H;
    fn DeleteObject(object: H) -> i32;
    fn DeleteDC(dc: H) -> i32;
    fn BitBlt(to: H, x: i32, y: i32, w: i32, h: i32, from: H, from_x: i32, from_y: i32, how: u32) -> i32;
    fn CreateSolidBrush(color: u32) -> H;
    fn CreatePen(style: i32, width: i32, color: u32) -> H;
    fn GetStockObject(index: i32) -> H;
    fn Polyline(dc: H, points: *const Point, count: i32) -> i32;
    fn Polygon(dc: H, points: *const Point, count: i32) -> i32;
    fn SetBkMode(dc: H, mode: i32) -> i32;
    fn SetTextColor(dc: H, color: u32) -> u32;
    fn GetTextMetricsA(dc: H, metrics: *mut i32) -> i32;
    fn CreateFontA(h: i32, w: i32, angle: i32, base: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out: u32, clip: u32, quality: u32, pitch: u32, face: *const u8) -> H;
    fn GetObjectA(object: H, size: i32, to: *mut u8) -> i32;
    fn CreateFontIndirectA(about: *const u8) -> H;
    fn GetDeviceCaps(dc: H, index: i32) -> i32;
}
"advapi32" {
    fn RegOpenKeyExA(key: H, name: T, options: u32, access: u32, to: *mut H) -> i32;
    fn RegCreateKeyExA(key: H, name: T, reserved: u32, class: usize, options: u32, access: u32, security: usize, to: *mut H, what: *mut u32) -> i32;
    fn RegCloseKey(key: H) -> i32;
    fn RegQueryValueExA(key: H, name: T, reserved: usize, kind: *mut u32, data: *mut u8, size: *mut u32) -> i32;
    fn RegSetValueExA(key: H, name: T, reserved: u32, kind: u32, data: *const u8, size: u32) -> i32;
    fn RegDeleteValueA(key: H, name: T) -> i32;
    fn RegDeleteKeyA(key: H, name: T) -> i32;
    fn RegEnumKeyExA(key: H, index: u32, name: *mut u16, size: *mut u32, reserved: usize, class: usize, class_size: usize, time: usize) -> i32;
    fn RegEnumValueA(key: H, index: u32, name: *mut u16, size: *mut u32, reserved: usize, kind: *mut u32, data: *mut u8, data_size: *mut u32) -> i32;
    fn GetUserNameA(to: *mut u16, size: *mut u32) -> i32;
    fn RegQueryInfoKeyA(key: H, class: usize, class_size: usize, reserved: usize, keys: usize, longest: usize, longest_class: usize, values: usize, longest_name: usize, longest_value: usize, security: usize, time: *mut u64) -> i32;
}
"shell32" {
    fn Shell_NotifyIconA(what: u32, data: *const u8) -> i32;
    fn ShellExecuteA(window: H, verb: T, file: T, parameters: T, folder: T, show: i32) -> usize;
    fn SHFileOperationA(request: *mut u8) -> i32;
    fn SHBrowseForFolderA(ask: *const usize) -> usize;
    fn SHGetPathFromIDListA(list: usize, to: *mut u16) -> i32;
    fn SHGetFileInfoA(path: T, attributes: u32, info: *mut u32, size: u32, flags: u32) -> usize;
}
"comctl32" { fn InitCommonControls(); }
"comdlg32" {
    fn ChooseColorA(choice: *mut [usize; 9]) -> i32;
    fn GetSaveFileNameA(name: *mut [usize; 19]) -> i32;
    fn GetOpenFileNameA(name: *mut [usize; 19]) -> i32;
}
"version" {
    fn GetFileVersionInfoSizeA(file: T, handle: *mut u32) -> u32;
    fn GetFileVersionInfoA(file: T, handle: u32, size: u32, data: *mut u8) -> i32;
    fn VerQueryValueA(block: *const u8, path: T, to: *mut *const u8, size: *mut u32) -> i32;
}
}

/// O endereço de `name` em `dll` (os dois com o zero do fim), ou 0.
pub fn find(dll: &'static str, name: &'static str) -> usize {
    // A única que não é uma ".dll".
    let dll = if dll.starts_with("winspool") { "winspool.drv\0" } else { dll };
    unsafe {
        let mut module = GetModuleHandleA(dll.as_ptr());
        if module == 0 {
            module = LoadLibraryA(dll.as_ptr());
        }
        if module == 0 { 0 } else { GetProcAddress(module, name.as_ptr()) }
    }
}

pub fn found(slot: &AtomicUsize, dll: &'static str, name: &'static str) -> usize {
    let known = slot.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    let address = find(dll, name).max(1); // 1 = procurada e ausente
    slot.store(address, Ordering::Relaxed);
    address
}

macro_rules! late {
    ($($dll:literal { $(fn $name:ident($($a:ident: $t:ty),*) -> $r:ty = $absent:expr;)* })*) => {$($(
        pub unsafe fn $name($($a: $t),*) -> $r {
            static SLOT: AtomicUsize = AtomicUsize::new(0);
            let address = found(&SLOT, concat!($dll, ".dll\0"), concat!(stringify!($name), "\0"));
            if address == 1 {
                return $absent;
            }
            unsafe { core::mem::transmute::<usize, unsafe extern "system" fn($($t),*) -> $r>(address)($($a),*) }
        }
    )*)*};
}

late! {
"kernel32" {
    fn EnumSystemGeoID(class: u32, parent: i32, each: unsafe extern "system" fn(i32) -> i32) -> i32 = 0;
    fn GetGeoInfoW(place: i32, what: u32, to: *mut u16, room: i32, language: u16) -> i32 = 0;
    fn CreateFileW(name: T, access: u32, share: u32, security: usize, how: u32, flags: u32, model: H) -> H = INVALID;
    fn CreateDirectoryW(name: T, security: usize) -> i32 = 0;
    fn DeleteFileW(name: T) -> i32 = 0;
    fn MoveFileW(from: T, to: T) -> i32 = 0;
    fn FindFirstFileW(pattern: T, data: *mut u8) -> H = INVALID;
    fn FindNextFileW(find: H, data: *mut u8) -> i32 = 0;
    fn GetShortPathNameW(from: T, to: *mut u16, size: u32) -> u32 = 0;
    fn SearchPathW(path: usize, name: T, extension: usize, size: u32, to: *mut u16, part: *mut usize) -> u32 = 0;
    fn GetComputerNameW(to: *mut u16, size: *mut u32) -> i32 = 0;
    fn GetWindowsDirectoryW(to: *mut u16, size: u32) -> u32 = 0;
    fn GetModuleFileNameW(module: H, to: *mut u16, size: u32) -> u32 = 0;
    fn GetCommandLineW() -> *const u16 = core::ptr::null();
    fn GetEnvironmentVariableW(name: T, to: *mut u16, size: u32) -> u32 = 0;
    fn GetDiskFreeSpaceExA(root: *const u8, mine: *mut u64, total: *mut u64, free: *mut u64) -> i32 = 0;
    fn GlobalMemoryStatusEx(status: *mut u64) -> i32 = 0;
    fn GetSystemPowerStatus(status: *mut u8) -> i32 = 0;
    fn GetEnvironmentStringsW() -> *const u16 = core::ptr::null();
    fn FreeEnvironmentStringsW(block: *const u16) -> i32 = 0;
    fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32 = 0;
    fn GetSystemDEPPolicy() -> u32 = 99;
    fn ExpandEnvironmentStringsW(from: T, to: *mut u16, size: u32) -> u32 = 0;
    fn FormatMessageW(flags: u32, source: usize, code: u32, language: u32, to: *mut u16, size: u32, values: usize) -> u32 = 0;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> H = 0;
    fn GetProcessTimes(process: H, born: *mut u64, died: *mut u64, kernel: *mut u64, user: *mut u64) -> i32 = 0;
    fn Thread32First(snapshot: H, entry: *mut u32) -> i32 = 0;
    fn Thread32Next(snapshot: H, entry: *mut u32) -> i32 = 0;
    fn EnumUILanguagesA(call: unsafe extern "system" fn(*const u8, isize) -> i32, flags: u32, with: isize) -> i32 = 0;
    fn QueryDosDeviceW(name: T, to: *mut u16, size: u32) -> u32 = 0;
    fn GetProcessAffinityMask(process: H, own: *mut usize, all: *mut usize) -> i32 = 0;
    fn IsProcessInJob(process: H, job: H, inside: *mut i32) -> i32 = 0;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> H = INVALID;
    fn Process32First(snapshot: H, entry: *mut u32) -> i32 = 0;
    fn Process32Next(snapshot: H, entry: *mut u32) -> i32 = 0;
    fn Module32First(snapshot: H, entry: *mut u32) -> i32 = 0;
    fn Module32Next(snapshot: H, entry: *mut u32) -> i32 = 0;
}
"user32" {
    fn EnumDisplayDevicesA(device: usize, index: u32, to: *mut u8, flags: u32) -> i32 = 0;
    fn EnumDisplaySettingsA(device: *const u8, index: u32, to: *mut u8) -> i32 = 0;
    fn RegisterClassExW(class: *const WindowClass) -> u16 = 0;
    fn CreateWindowExW(ex: u32, class: T, title: T, style: u32, x: i32, y: i32, w: i32, h: i32, parent: H, menu: H, instance: H, param: usize) -> H = 0;
    fn GetGuiResources(process: H, kind: u32) -> u32 = 0;
    fn DefWindowProcW(window: H, message: u32, w: usize, l: isize) -> isize = 0;
    fn GetMessageW(message: *mut Message, window: H, from: u32, to: u32) -> i32 = 0;
    fn DispatchMessageW(message: *const Message) -> isize = 0;
    fn IsDialogMessageW(dialog: H, message: *const Message) -> i32 = 0;
    fn SendMessageW(window: H, message: u32, w: usize, l: isize) -> isize = 0;
    fn DrawTextW(dc: H, text: T, size: i32, rect: *mut Rect, format: u32) -> i32 = 0;
    fn AppendMenuW(menu: H, flags: u32, id: usize, text: T) -> i32 = 0;
    fn MessageBoxW(window: H, text: T, title: T, flags: u32) -> i32 = 0;
    fn GetWindowTextW(window: H, to: *mut u16, size: i32) -> i32 = 0;
    fn SetWindowTextW(window: H, text: T) -> i32 = 0;
    fn GetClassNameW(window: H, to: *mut u16, size: i32) -> i32 = 0;
    fn IsHungAppWindow(window: H) -> i32 = 0;
    fn IsHungThread(thread: u32) -> i32 = 0;
    fn LockWorkStation() -> i32 = 0;
    fn FindWindowExA(above: isize, after: H, class: usize, title: usize) -> H = 0;
    fn RegisterDeviceNotificationA(window: H, filter: *const u32, flags: u32) -> H = 0;
    fn GetAncestor(window: H, which: u32) -> H = 0;
    fn GetMonitorInfoA(monitor: H, to: *mut u32) -> i32 = 0;
    fn GetLastInputInfo(info: *mut u32) -> i32 = 0;
    fn GetLayeredWindowAttributes(window: H, color: *mut u32, opacity: *mut u8, used: *mut u32) -> i32 = 0;
    fn IsWindowUnicode(window: H) -> i32 = 0;
    fn MonitorFromWindow(window: H, otherwise: u32) -> H = 0;
    fn MonitorFromRect(area: *const Rect, otherwise: u32) -> H = 0;
    fn SetWinEventHook(first: u32, last: u32, module: H, call: unsafe extern "system" fn(H, u32, H, i32, i32, u32, u32), process: u32, thread: u32, flags: u32) -> H = 0;
    fn UnhookWinEvent(hook: H) -> i32 = 0;
    fn GetGUIThreadInfo(thread: u32, to: *mut u32) -> i32 = 0;
    fn GetKeyboardLayout(thread: u32) -> usize = 0;
    fn SendMessageTimeoutA(window: H, message: u32, w: usize, l: isize, how: u32, ms: u32, answer: *mut usize) -> isize = 0;
    fn GetClassLongA(window: H, which: i32) -> u32 = 0;
    fn GetKeyNameTextA(place: i32, to: *mut u8, size: i32) -> i32 = 0;
    fn MapVirtualKeyA(key: u32, how: u32) -> u32 = 0;
    fn SetWindowRgn(window: H, region: H, repaint: i32) -> i32 = 0;
    fn GetWindowRgnBox(window: H, area: *mut Rect) -> i32 = 0;
    fn SetLayeredWindowAttributes(window: H, color: u32, opacity: u8, what: u32) -> i32 = 0;
    fn IsChild(above: H, window: H) -> i32 = 0;
    fn GetProcessWindowStation() -> H = 0;
    fn GetThreadDesktop(thread: u32) -> H = 0;
    fn GetUserObjectInformationA(object: H, which: i32, to: *mut u8, size: u32, needed: *mut u32) -> i32 = 0;
    fn EnumDesktopsA(station: H, call: unsafe extern "system" fn(*const u8, isize) -> i32, with: isize) -> i32 = 0;
    fn OpenDesktopA(name: *const u8, flags: u32, inherit: i32, access: u32) -> H = 0;
    fn EnumDesktopWindows(desktop: H, call: unsafe extern "system" fn(H, isize) -> i32, with: isize) -> i32 = 0;
    fn CloseDesktop(desktop: H) -> i32 = 0;
    fn EnumDisplayMonitors(dc: H, area: usize, call: unsafe extern "system" fn(H, H, *mut Rect, isize) -> i32, with: isize) -> i32 = 0;
}
"advapi32" {
    fn RegOpenKeyExW(key: H, name: T, options: u32, access: u32, to: *mut H) -> i32 = 120;
    fn RegCreateKeyExW(key: H, name: T, reserved: u32, class: usize, options: u32, access: u32, security: usize, to: *mut H, what: *mut u32) -> i32 = 120;
    fn RegQueryValueExW(key: H, name: T, reserved: usize, kind: *mut u32, data: *mut u8, size: *mut u32) -> i32 = 120;
    fn RegSetValueExW(key: H, name: T, reserved: u32, kind: u32, data: *const u8, size: u32) -> i32 = 120;
    fn RegDeleteValueW(key: H, name: T) -> i32 = 120;
    fn RegDeleteKeyW(key: H, name: T) -> i32 = 120;
    fn RegEnumKeyExW(key: H, index: u32, name: *mut u16, size: *mut u32, reserved: usize, class: usize, class_size: usize, time: usize) -> i32 = 120;
    fn RegEnumValueW(key: H, index: u32, name: *mut u16, size: *mut u32, reserved: usize, kind: *mut u32, data: *mut u8, data_size: *mut u32) -> i32 = 120;
    fn GetUserNameW(to: *mut u16, size: *mut u32) -> i32 = 0;
    fn OpenEventLogA(server: usize, log: *const u8) -> H = 0;
    fn ReadEventLogA(log: H, how: u32, from: u32, to: *mut u8, size: u32, read: *mut u32, needed: *mut u32) -> i32 = 0;
    fn CloseEventLog(log: H) -> i32 = 0;
    fn OpenProcessToken(process: H, access: u32, token: *mut H) -> i32 = 0;
    fn GetTokenInformation(token: H, class: u32, to: *mut u8, size: u32, got: *mut u32) -> i32 = 0;
    fn LookupAccountSidW(system: usize, sid: usize, name: *mut u16, name_size: *mut u32, domain: *mut u16, domain_size: *mut u32, kind: *mut u32) -> i32 = 0;
    fn LookupPrivilegeDisplayNameW(system: usize, name: *const u16, to: *mut u16, size: *mut u32, language: *mut u32) -> i32 = 0;
    fn LsaOpenPolicy(system: usize, attributes: *const u32, access: u32, to: *mut usize) -> i32 = -1;
    fn LsaEnumerateAccountsWithUserRight(policy: usize, right: *const usize, to: *mut usize, count: *mut u32) -> i32 = -1;
    fn LsaFreeMemory(block: usize) -> i32 = 0;
    fn LsaClose(policy: usize) -> i32 = 0;
    fn LookupPrivilegeNameA(system: usize, luid: *const u32, name: *mut u8, size: *mut u32) -> i32 = 0;
    fn LookupPrivilegeValueA(system: usize, name: *const u8, luid: *mut u32) -> i32 = 0;
    fn AdjustTokenPrivileges(token: H, disable: i32, new: *const u32, size: u32, old: usize, old_size: usize) -> i32 = 0;
    fn OpenSCManagerA(machine: usize, database: usize, access: u32) -> H = 0;
    fn OpenServiceW(manager: H, name: T, access: u32) -> H = 0;
    fn CloseServiceHandle(service: H) -> i32 = 0;
    fn QueryServiceObjectSecurity(service: H, what: u32, to: *mut u8, size: u32, needed: *mut u32) -> i32 = 0;
    fn RegGetKeySecurity(key: H, what: u32, to: *mut u8, size: *mut u32) -> u32 = 120;
    fn GetFileSecurityW(path: *const u16, what: u32, to: *mut u8, size: u32, needed: *mut u32) -> i32 = 0;
    fn EnumServicesStatusW(manager: H, kind: u32, state: u32, to: *mut u8, size: u32, needed: *mut u32, count: *mut u32, resume: *mut u32) -> i32 = 0;
    fn EnumServicesStatusExW(manager: H, level: u32, kind: u32, state: u32, to: *mut u8, size: u32, needed: *mut u32, count: *mut u32, resume: *mut u32, group: usize) -> i32 = 0;
    fn QueryServiceConfig2W(service: H, level: u32, to: *mut u8, size: u32, needed: *mut u32) -> i32 = 0;
    fn QueryServiceConfigW(service: H, to: *mut u8, size: u32, needed: *mut u32) -> i32 = 0;
    fn ChangeServiceConfigW(service: H, kind: u32, start: u32, error: u32, path: usize, group: usize, tag: usize, needs: usize, account: usize, password: usize, name: usize) -> i32 = 0;
    fn StartServiceA(service: H, count: u32, arguments: usize) -> i32 = 0;
    fn QueryServiceStatus(service: H, status: *mut u32) -> i32 = 0;
    fn ControlService(service: H, control: u32, status: *mut u32) -> i32 = 0;
    fn CryptAcquireContextA(provider: *mut usize, name: usize, maker: usize, kind: u32, flags: u32) -> i32 = 0;
    fn CryptReleaseContext(provider: usize, flags: u32) -> i32 = 0;
    fn CryptCreateHash(provider: usize, kind: u32, key: usize, flags: u32, hash: *mut usize) -> i32 = 0;
    fn CryptHashData(hash: usize, data: *const u8, size: u32, flags: u32) -> i32 = 0;
    fn CryptGetHashParam(hash: usize, which: u32, to: *mut u8, size: *mut u32, flags: u32) -> i32 = 0;
    fn CryptDestroyHash(hash: usize) -> i32 = 0;
    fn WmiOpenBlock(which: *const u8, access: u32, to: *mut H) -> u32 = 120;
    fn WmiQueryAllDataW(block: H, size: *mut u32, to: *mut u8) -> u32 = 120;
}
"setupapi" {
    fn SetupDiGetClassDevsA(class: *const u8, enumerator: usize, window: H, flags: u32) -> H = INVALID;
    fn SetupDiEnumDeviceInterfaces(set: H, device: usize, class: *const u8, index: u32, to: *mut u32) -> i32 = 0;
    fn SetupDiGetDeviceInterfaceDetailA(set: H, place: *const u32, to: *mut u32, size: u32, needed: usize, device: usize) -> i32 = 0;
    fn SetupDiDestroyDeviceInfoList(set: H) -> i32 = 0;
}
"shell32" {
    fn SHQueryRecycleBinA(root: usize, about: *mut u32) -> i32 = -1;
    fn Shell_NotifyIconW(what: u32, data: *const u8) -> i32 = 0;
    fn ShellExecuteW(window: H, verb: T, file: T, parameters: T, folder: T, show: i32) -> usize = 0;
    fn ShellExecuteExA(info: *mut [usize; 15]) -> i32 = 0;
    fn ShellExecuteExW(info: *mut [usize; 15]) -> i32 = 0;
    fn SHFileOperationW(request: *mut u8) -> i32 = 120;
    fn SHBrowseForFolderW(ask: *const usize) -> usize = 0;
    fn SHGetPathFromIDListW(list: usize, to: *mut u16) -> i32 = 0;
    fn SHGetFileInfoW(path: T, attributes: u32, info: *mut u32, size: u32, flags: u32) -> usize = 0;
}
"comdlg32" {
    fn GetSaveFileNameW(name: *mut [usize; 19]) -> i32 = 0;
    fn GetOpenFileNameW(name: *mut [usize; 19]) -> i32 = 0;
}
"version" {
    fn GetFileVersionInfoSizeW(file: T, handle: *mut u32) -> u32 = 0;
    fn GetFileVersionInfoW(file: T, handle: u32, size: u32, data: *mut u8) -> i32 = 0;
    fn VerQueryValueW(block: *const u8, path: T, to: *mut *const u8, size: *mut u32) -> i32 = 0;
}
"ntdll" {
    fn NtOpenSection(section: *mut H, access: u32, about: *const usize) -> i32 = -1;
    fn NtMapViewOfSection(section: H, process: H, base: *mut usize, zeros: usize, commit: usize, at: *mut u64, size: *mut usize, inherit: u32, kind: u32, protect: u32) -> i32 = -1;
    fn NtUnmapViewOfSection(process: H, base: usize) -> i32 = -1;
    fn NtQuerySystemInformation(class: u32, to: *mut u8, size: u32, got: *mut u32) -> i32 = -1;
    fn NtQueryObject(object: H, class: u32, to: *mut u32, size: u32, got: *mut u32) -> i32 = -1;
    fn NtQueryInformationFile(file: H, status: *mut u32, to: *mut u64, size: u32, class: u32) -> i32 = -1;
    fn NtQueryInformationThread(thread: H, class: u32, to: *mut u32, size: u32, got: *mut u32) -> i32 = -1;
    fn NtQueryInformationProcess(process: H, class: u32, to: *mut u32, size: u32, got: *mut u32) -> i32 = -1;
}
"winspool" {
    fn OpenPrinterA(name: T, printer: *mut H, defaults: usize) -> i32 = 0;
    fn OpenPrinterW(name: T, printer: *mut H, defaults: usize) -> i32 = 0;
    fn ClosePrinter(printer: H) -> i32 = 0;
    fn EnumJobsA(printer: H, first: u32, most: u32, level: u32, to: *mut u8, size: u32, needed: *mut u32, count: *mut u32) -> i32 = 0;
    fn EnumJobsW(printer: H, first: u32, most: u32, level: u32, to: *mut u8, size: u32, needed: *mut u32, count: *mut u32) -> i32 = 0;
    fn EnumPrintersA(flags: u32, name: usize, level: u32, to: *mut u8, size: u32, needed: *mut u32, count: *mut u32) -> i32 = 0;
    fn EnumPrintersW(flags: u32, name: usize, level: u32, to: *mut u8, size: u32, needed: *mut u32, count: *mut u32) -> i32 = 0;
    fn EnumPrinterDriversA(name: usize, system: usize, level: u32, to: *mut u8, size: u32, needed: *mut u32, count: *mut u32) -> i32 = 0;
    fn EnumPrinterDriversW(name: usize, system: usize, level: u32, to: *mut u8, size: u32, needed: *mut u32, count: *mut u32) -> i32 = 0;
}
"secur32" {
    fn LsaEnumerateLogonSessions(count: *mut u32, to: *mut usize) -> i32 = -1;
    fn LsaGetLogonSessionData(session: *const u32, to: *mut usize) -> i32 = -1;
    fn LsaFreeReturnBuffer(block: usize) -> i32 = 0;
}
"powrprof" {
    fn GetPwrCapabilities(to: *mut u8) -> u8 = 0;
    fn CallNtPowerInformation(which: u32, input: usize, input_size: u32, to: *mut u32, size: u32) -> i32 = -1;
}
"wlanapi" {
    fn WlanOpenHandle(version: u32, reserved: usize, given: *mut u32, to: *mut H) -> u32 = 120;
    fn WlanCloseHandle(session: H, reserved: usize) -> u32 = 0;
    fn WlanGetProfileList(session: H, card: *const u32, reserved: usize, to: *mut usize) -> u32 = 120;
    fn WlanFreeMemory(block: usize) -> () = ();
}
"gdi32" {
    fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> H = 0;
    fn CombineRgn(to: H, one: H, other: H, how: i32) -> i32 = 0;
    fn CreateDCA(driver: *const u8, device: *const u8, port: usize, settings: usize) -> H = 0;
    fn GetICMProfileA(dc: H, size: *mut u32, to: *mut u8) -> i32 = 0;
    fn ChoosePixelFormat(dc: H, about: *const u8) -> i32 = 0;
    fn SetPixelFormat(dc: H, which: i32, about: *const u8) -> i32 = 0;
    fn DescribePixelFormat(dc: H, which: i32, size: u32, to: *mut u8) -> i32 = 0;
}
"vdmdbg" {
    fn VDMEnumTaskWOWEx(pid: u32, call: unsafe extern "system" fn(u32, u32, u32, *const u8, *const u8, isize) -> i32, with: isize) -> i32 = 0;
    fn VDMTerminateTaskWOW(pid: u32, task: u32) -> i32 = 0;
}
"opengl32" {
    fn wglCreateContext(dc: H) -> H = 0;
    fn wglMakeCurrent(dc: H, context: H) -> i32 = 0;
    fn wglDeleteContext(context: H) -> i32 = 0;
    fn glGetString(name: u32) -> *const u8 = core::ptr::null();
    fn glGetIntegerv(name: u32, to: *mut i32) -> () = ();
}
"ddraw" { fn DirectDrawCreate(card: usize, to: *mut usize, outer: usize) -> i32 = -1; }
"d3d9" { fn Direct3DCreate9(version: u32) -> usize = 0; }
"d3d8" { fn Direct3DCreate8(version: u32) -> usize = 0; }
"winmm" {
    fn waveOutGetNumDevs() -> u32 = 0;
    fn waveOutGetDevCapsA(id: usize, to: *mut u8, size: u32) -> u32 = 6;
    fn waveInGetNumDevs() -> u32 = 0;
    fn waveInGetDevCapsA(id: usize, to: *mut u8, size: u32) -> u32 = 6;
    fn midiOutGetNumDevs() -> u32 = 0;
    fn midiOutGetDevCapsA(id: usize, to: *mut u8, size: u32) -> u32 = 6;
    fn midiInGetNumDevs() -> u32 = 0;
    fn midiInGetDevCapsA(id: usize, to: *mut u8, size: u32) -> u32 = 6;
    fn mixerGetNumDevs() -> u32 = 0;
    fn mixerGetDevCapsA(id: usize, to: *mut u8, size: u32) -> u32 = 6;
    fn joyGetNumDevs() -> u32 = 0;
    fn joyGetDevCapsA(id: usize, to: *mut u8, size: u32) -> u32 = 6;
    fn joyGetPosEx(id: u32, to: *mut u32) -> u32 = 6;
}
"cfgmgr32" {
    fn CM_Locate_DevNodeA(node: *mut u32, id: *const u8, flags: u32) -> u32 = 13;
    fn CM_Get_DevNode_Status(status: *mut u32, problem: *mut u32, node: u32, flags: u32) -> u32 = 13;
    fn CM_Get_Parent(parent: *mut u32, node: u32, flags: u32) -> u32 = 13;
    fn CM_Get_Device_IDA(node: u32, to: *mut u8, size: u32, flags: u32) -> u32 = 13;
    fn CM_Get_DevNode_Registry_PropertyA(node: u32, which: u32, kind: *mut u32, to: *mut u8, size: *mut u32, flags: u32) -> u32 = 13;
    fn CM_Get_First_Log_Conf(config: *mut usize, node: u32, flags: u32) -> u32 = 13;
    fn CM_Free_Log_Conf_Handle(config: usize) -> u32 = 0;
    fn CM_Get_Next_Res_Des(next: *mut usize, from: usize, which: u32, kind: *mut u32, flags: u32) -> u32 = 13;
    fn CM_Free_Res_Des_Handle(one: usize) -> u32 = 0;
    fn CM_Get_Res_Des_Data_Size(size: *mut u32, one: usize, flags: u32) -> u32 = 13;
    fn CM_Get_Res_Des_Data(one: usize, to: *mut u8, size: u32, flags: u32) -> u32 = 13;
}
"psapi" {
    fn GetModuleFileNameExW(process: H, module: H, to: *mut u16, size: u32) -> u32 = 0;
    fn EnumPageFilesW(call: unsafe extern "system" fn(usize, *const u32, *const u16) -> i32, with: usize) -> i32 = 0;
    fn GetModuleInformation(process: H, module: H, to: *mut u32, size: u32) -> i32 = 0;
    fn GetMappedFileNameW(process: H, at: usize, to: *mut u16, size: u32) -> u32 = 0;
    fn EnumProcessModules(process: H, to: *mut H, size: u32, needed: *mut u32) -> i32 = 0;
}
"iphlpapi" {
    fn GetIfTable(table: *mut u32, size: *mut u32, order: i32) -> u32 = 120;
    fn GetIpAddrTable(table: *mut u32, size: *mut u32, order: i32) -> u32 = 120;
    fn GetTcpTable(table: *mut u32, size: *mut u32, order: i32) -> u32 = 120;
    fn GetUdpTable(table: *mut u32, size: *mut u32, order: i32) -> u32 = 120;
    fn GetExtendedTcpTable(table: *mut u32, size: *mut u32, order: i32, family: u32, class: u32, reserved: u32) -> u32 = 120;
    fn GetExtendedUdpTable(table: *mut u32, size: *mut u32, order: i32, family: u32, class: u32, reserved: u32) -> u32 = 120;
    fn AllocateAndGetTcpExTableFromStack(table: *mut *mut u32, order: i32, heap: H, flags: u32, family: u32) -> u32 = 120;
    fn AllocateAndGetUdpExTableFromStack(table: *mut *mut u32, order: i32, heap: H, flags: u32, family: u32) -> u32 = 120;
    fn SetTcpEntry(row: *const u32) -> u32 = 120;
    fn GetOwnerModuleFromTcpEntry(row: *const u8, class: u32, to: *mut u32, size: *mut u32) -> u32 = 120;
    fn GetOwnerModuleFromUdpEntry(row: *const u8, class: u32, to: *mut u32, size: *mut u32) -> u32 = 120;
    fn GetAdaptersInfo(to: *mut u32, size: *mut u32) -> u32 = 120;
    fn GetPerAdapterInfo(index: u32, to: *mut u32, size: *mut u32) -> u32 = 120;
    fn GetAdaptersAddresses(family: u32, flags: u32, reserved: usize, to: *mut u32, size: *mut u32) -> u32 = 120;
    fn GetNetworkParams(to: *mut u32, size: *mut u32) -> u32 = 120;
    fn GetIpForwardTable(table: *mut u32, size: *mut u32, order: i32) -> u32 = 120;
    fn GetIpNetTable(table: *mut u32, size: *mut u32, order: i32) -> u32 = 120;
    fn GetIpStatistics(to: *mut u32) -> u32 = 120;
    fn GetTcpStatistics(to: *mut u32) -> u32 = 120;
    fn GetUdpStatistics(to: *mut u32) -> u32 = 120;
    fn GetIcmpStatistics(to: *mut u32) -> u32 = 120;
}
"rpcrt4" {
    fn RpcMgmtEpEltInqBegin(binding: usize, kind: u32, id: usize, version: u32, object: usize, walk: *mut usize) -> i32 = 1;
    fn RpcMgmtEpEltInqNextA(walk: usize, id: *mut u32, binding: *mut usize, object: usize, note: *mut usize) -> i32 = 1;
    fn RpcMgmtEpEltInqDone(walk: *mut usize) -> i32 = 1;
    fn RpcBindingToStringBindingA(binding: usize, text: *mut usize) -> i32 = 1;
    fn RpcBindingFree(binding: *mut usize) -> i32 = 1;
    fn RpcStringFreeA(text: *mut usize) -> i32 = 1;
}
"icmp" {
    fn IcmpCreateFile() -> H = INVALID;
    fn IcmpCloseHandle(handle: H) -> i32 = 0;
    fn IcmpSendEcho(handle: H, to: u32, data: *const u8, size: u16, options: usize, reply: *mut u32, room: u32, wait: u32) -> u32 = 0;
}
"ole32" {
    fn CoInitialize(reserved: usize) -> i32 = -1;
    fn CoUninitialize() -> () = ();
    fn CoCreateInstance(class: *const u32, outer: usize, place: u32, face: *const u32, to: *mut usize) -> i32 = -1;
    fn CoInitializeSecurity(who: usize, count: i32, services: usize, reserved: usize, level: u32, act_as: u32, list: usize, options: u32, last: usize) -> i32 = -1;
    fn CoTaskMemFree(block: usize) -> () = ();
}
"oleaut32" {
    fn SysAllocString(text: *const u16) -> usize = 0;
    fn SysFreeString(text: usize) -> () = ();
    fn VariantClear(value: *mut u32) -> i32 = 0;
}
"wininet" { fn InternetGetConnectedState(flags: *mut u32, reserved: u32) -> i32 = -1; }
"dnsapi" {
    fn DnsGetCacheDataTable(first: *mut usize) -> i32 = 0;
    fn DnsQuery_W(name: usize, kind: u16, options: u32, extra: usize, to: *mut usize, reserved: usize) -> i32 = 120;
    fn DnsRecordListFree(list: usize, how: i32) -> i32 = 0;
    fn DnsFree(block: usize, how: i32) -> i32 = 0;
}
"samlib" {
    fn SamConnect(server: usize, to: *mut usize, access: u32, attributes: *const u32) -> i32 = -1;
    fn SamLookupDomainInSamServer(server: usize, name: *const usize, sid: *mut usize) -> i32 = -1;
    fn SamOpenDomain(server: usize, access: u32, sid: usize, to: *mut usize) -> i32 = -1;
    fn SamQueryInformationDomain(domain: usize, class: u32, to: *mut usize) -> i32 = -1;
    fn SamFreeMemory(block: usize) -> i32 = 0;
    fn SamCloseHandle(handle: usize) -> i32 = 0;
}
"netapi32" {
    fn NetApiBufferFree(block: usize) -> u32 = 0;
    fn NetGetJoinInformation(server: usize, name: *mut usize, kind: *mut u32) -> u32 = 120;
    fn NetScheduleJobEnum(server: usize, to: *mut usize, room: u32, read: *mut u32, total: *mut u32, resume: usize) -> u32 = 120;
    fn NetUserEnum(server: usize, level: u32, filter: u32, to: *mut usize, room: u32, read: *mut u32, total: *mut u32, resume: usize) -> u32 = 120;
    fn NetLocalGroupEnum(server: usize, level: u32, to: *mut usize, room: u32, read: *mut u32, total: *mut u32, resume: usize) -> u32 = 120;
    fn NetLocalGroupGetMembers(server: usize, name: usize, level: u32, to: *mut usize, room: u32, read: *mut u32, total: *mut u32, resume: usize) -> u32 = 120;
    fn NetUserModalsGet(server: usize, level: u32, to: *mut usize) -> u32 = 120;
    fn NetWkstaGetInfo(server: usize, level: u32, to: *mut usize) -> u32 = 120;
    fn NetShareEnum(server: usize, level: u32, to: *mut usize, room: u32, read: *mut u32, total: *mut u32, resume: usize) -> u32 = 120;
    fn NetSessionEnum(server: usize, client: usize, user: usize, level: u32, to: *mut usize, room: u32, read: *mut u32, total: *mut u32, resume: usize) -> u32 = 120;
    fn NetFileEnum(server: usize, path: usize, user: usize, level: u32, to: *mut usize, room: u32, read: *mut u32, total: *mut u32, resume: usize) -> u32 = 120;
    fn NetFileClose(server: usize, file: u32) -> u32 = 120;
}
"mpr" {
    fn WNetOpenEnumA(scope: u32, kind: u32, usage: u32, from: usize, to: *mut H) -> u32 = 120;
    fn WNetEnumResourceA(list: H, count: *mut u32, to: *mut u32, size: *mut u32) -> u32 = 259;
    fn WNetCloseEnum(list: H) -> u32 = 0;
}
"rasapi32" {
    fn RasEnumConnectionsA(to: *mut u32, size: *mut u32, count: *mut u32) -> u32 = 120;
    fn RasGetConnectStatusA(connection: H, to: *mut u32) -> u32 = 120;
    fn RasGetProjectionInfoA(connection: H, which: u32, to: *mut u32, size: *mut u32) -> u32 = 120;
    fn RasGetConnectionStatistics(connection: H, to: *mut u32) -> u32 = 120;
    fn RasEnumEntriesA(reserved: usize, book: usize, to: *mut u32, size: *mut u32, count: *mut u32) -> u32 = 120;
}
"wintrust" {
    fn WinVerifyTrust(window: H, action: *const u32, data: *mut usize) -> i32 = -1;
    fn WTHelperProvDataFromStateData(state: usize) -> usize = 0;
    fn WTHelperGetProvSignerFromChain(provider: usize, signer: u32, counter: i32, which: u32) -> usize = 0;
    fn WTHelperGetProvCertFromChain(signer: usize, which: u32) -> *const usize = core::ptr::null();
    fn CryptCATAdminAcquireContext(admin: *mut usize, system: usize, flags: u32) -> i32 = 0;
    fn CryptCATAdminReleaseContext(admin: usize, flags: u32) -> i32 = 0;
    fn CryptCATAdminCalcHashFromFileHandle(file: H, size: *mut u32, to: *mut u8, flags: u32) -> i32 = 0;
    fn CryptCATAdminEnumCatalogFromHash(admin: usize, hash: *const u8, size: u32, flags: u32, before: usize) -> usize = 0;
    fn CryptCATAdminReleaseCatalogContext(admin: usize, catalog: usize, flags: u32) -> i32 = 0;
    fn CryptCATCatalogInfoFromContext(catalog: usize, to: *mut u32, flags: u32) -> i32 = 0;
}
"crypt32" {
    fn CertGetNameStringW(certificate: usize, kind: u32, flags: u32, extra: usize, to: *mut u16, size: u32) -> u32 = 0;
    fn CryptProtectData(from: *const usize, name: usize, more: usize, reserved: usize, ask: usize, flags: u32, to: *mut usize) -> i32 = 0;
    fn CryptUnprotectData(from: *const usize, name: usize, more: usize, reserved: usize, ask: usize, flags: u32, to: *mut usize) -> i32 = 0;
}
"wtsapi32" {
    fn WTSEnumerateSessionsW(server: H, reserved: u32, version: u32, to: *mut *mut u32, count: *mut u32) -> i32 = 0;
    fn WTSQuerySessionInformationW(server: H, session: u32, class: u32, to: *mut *mut u16, size: *mut u32) -> i32 = 0;
    fn WTSFreeMemory(block: *mut u32) -> i32 = 0;
    fn WTSRegisterSessionNotification(window: H, which: u32) -> i32 = 0;
    fn WTSDisconnectSession(server: H, session: u32, wait: i32) -> i32 = 0;
    fn WTSLogoffSession(server: H, session: u32, wait: i32) -> i32 = 0;
}
}

/// A biblioteca de rede: num módulo à parte, porque os nomes dela são de todos.
pub mod wsock {
    use super::*;
    late! {
        "ws2_32" {
            fn WSCEnumProtocols(which: usize, to: *mut u32, size: *mut u32, error: *mut i32) -> i32 = -1;
            fn WSCGetProviderPath(id: *const u32, to: *mut u16, length: *mut i32, error: *mut i32) -> i32 = -1;
        }
    "wsock32" {
        fn WSAStartup(version: u16, about: *mut u8) -> i32 = 1;
        fn WSACleanup() -> i32 = 0;
        fn gethostname(to: *mut u8, size: i32) -> i32 = -1;
        fn gethostbyname(name: *const u8) -> *const usize = core::ptr::null();
        fn gethostbyaddr(address: *const u8, size: i32, family: i32) -> *const usize = core::ptr::null();
        fn getservbyport(port: i32, protocol: *const u8) -> *const usize = core::ptr::null();
        fn socket(family: i32, kind: i32, protocol: i32) -> H = INVALID;
        fn closesocket(socket: H) -> i32 = 0;
        fn connect(socket: H, to: *const u8, size: i32) -> i32 = -1;
        fn send(socket: H, data: *const u8, size: i32, flags: i32) -> i32 = -1;
        fn recv(socket: H, to: *mut u8, size: i32, flags: i32) -> i32 = -1;
        fn sendto(socket: H, data: *const u8, size: i32, flags: i32, to: *const u8, room: i32) -> i32 = -1;
        fn recvfrom(socket: H, to: *mut u8, size: i32, flags: i32, from: *mut u8, room: *mut i32) -> i32 = -1;
        fn select(count: i32, read: *mut usize, write: usize, broken: usize, wait: *const i32) -> i32 = -1;
    }
    }
}

/// As mesmas listas no 95, 98 e Me, que têm outra biblioteca e outros formatos.
pub mod svrapi {
    use super::*;
    late! {
    "svrapi" {
        fn NetShareEnum(server: usize, level: i32, to: *mut u8, room: u32, read: *mut u16, total: *mut u16) -> u32 = 120;
        fn NetSessionEnum(server: usize, level: i32, to: *mut u8, room: u32, read: *mut u16, total: *mut u16) -> u32 = 120;
        fn NetFileEnum(server: usize, path: usize, level: i32, to: *mut u8, room: u32, read: *mut u16, total: *mut u16) -> u32 = 120;
        fn NetFileClose2(server: usize, file: u32) -> u32 = 120;
    }
    }
}

pub const INVALID: H = usize::MAX;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Message {
    pub window: H,
    pub message: u32,
    pub w: usize,
    pub l: isize,
    pub time: u32,
    pub point: Point,
}

#[repr(C)]
pub struct Paint {
    pub dc: H,
    pub erase: i32,
    pub rect: Rect,
    pub reserved: [u32; 10],
}

#[repr(C)]
pub struct WindowClass {
    pub size: u32,
    pub style: u32,
    pub call: Proc,
    pub class_extra: i32,
    pub window_extra: i32,
    pub instance: H,
    pub icon: H,
    pub cursor: H,
    pub background: H,
    pub menu: usize,
    pub name: T,
    pub small_icon: H,
}

#[repr(C)]
pub struct VersionInfo {
    pub size: u32,
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    pub platform: u32,
    pub service_pack: [u8; 128],
}

pub const HKCR: H = 0x8000_0000;
pub const HKCU: H = 0x8000_0001;
pub const HKLM: H = 0x8000_0002;
pub const HKU: H = 0x8000_0003;
pub const HKDYN: H = 0x8000_0006;

pub fn rgb(color: u32) -> u32 {
    (color & 0xFF) << 16 | color & 0xFF00 | color >> 16 & 0xFF
}

