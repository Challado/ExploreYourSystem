//! Explore your System: monitor de sistema que vive no tray.
//!
//! Uma janela oculta recebe os eventos do ícone e um timer de 1 s; a cada
//! tique o coletor lê o sistema e o ícone é redesenhado se mudou. A leitura
//! cara (processos, rede) só acontece com o popup ou a janela abertos.

#![windows_subsystem = "windows"]

mod accounts;
mod actions;
mod affinity;
mod autoruns;
mod backdrop;
mod boot;
mod branch;
mod callstack;
mod canvas;
mod com;
mod compat;
mod counters;
mod defaults;
mod crashes;
mod connections;
mod consent;
mod details;
mod discovered;
mod diskio;
mod diskload;
mod devices;
mod disks;
mod elevate;
mod etwcpu;
mod etwdpc;
mod etwnet;
mod etwproc;
mod eventlog;
mod facts;
mod frames;
mod icon;
mod information;
mod journal;
mod json;
mod keep;
mod keeplist;
mod kept;
mod limits;
mod message;
mod memory;
mod metrics;
mod monitors;
mod netinfo;
mod network;
mod nic;
mod pack;
mod objects;
mod outside;
mod outsidebox;
mod openfiles;
mod order;
mod options;
mod origin;
mod perf;
mod person;
mod popup;
mod pe;
mod process;
mod procsheets;
mod procgraphs;
mod procinfo;
mod programs;
mod schtasks;
mod extras;
mod filewatch;
mod filters;
mod embedded;
mod firmware;
mod fit;
mod edid;
mod gpu;
mod gpuapis;
mod gpuchips;
mod gpuvendor;
mod handles;
mod hardware;
mod sections;
mod security;
mod kernel;
mod lang;
mod sensors;
mod services;
mod several;
mod sensortree;
mod sound;
mod superio;
mod settings;
mod sheet;
mod signature;
mod snapshot;
mod startup;
mod table;
mod threads;
mod tools;
mod tray;
mod trayicons;
mod ui;
mod alerts;
mod awake;
mod usage;
mod used;
mod whose;
mod window;
mod windowlist;
mod wmi;
mod wmiquery;

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
use windows::Win32::UI::Shell::{NIN_BALLOONUSERCLICK, NIN_POPUPCLOSE, NIN_POPUPOPEN, NIN_SELECT};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CheckMenuRadioItem, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, GetSystemMetrics, HICON, HMENU, KillTimer, MF_BYCOMMAND, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, MSGFLT_ALLOW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, SetTimer,
    TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE,
    WM_CONTEXTMENU, WM_COPYDATA, WM_DESTROY, WM_ENDSESSION, WM_COMMAND, WM_DISPLAYCHANGE, WM_HOTKEY, WM_MOUSEMOVE, WM_NULL, WM_SETTINGCHANGE, WM_THEMECHANGED, WM_TIMER, WM_DWMCOLORIZATIONCOLORCHANGED, WNDCLASSEXW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, Result, w};

use crate::compat::{SetCoalescableTimer, SetProcessDpiAwarenessContext};
use crate::lang::localized;
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_INSERT};

use icon::IconRenderer;
use metrics::{Metrics, RANKS, Rank};
use popup::Popup;
use settings::{LINES, Line, MAX_TOP, MIN_OPACITY, Mode, PopupSettings, Side, Store, Theme};
use tray::{Tray, WM_TRAY};
use trayicons::*;
use window::Window;

const TIMER_SAMPLE: usize = 1;
const TIMER_HOVER: usize = 2;
const HOTKEY_SHOW: i32 = 1;
const SAMPLE_MS: u32 = 1000;
const HOVER_MS: u32 = 100;
/// Tiques de `HOVER_MS` com o mouse parado no ícone até o popup abrir.
const DWELL_TICKS: u8 = 3;
/// Tiques de `HOVER_MS` com o mouse fora até o popup fechar. A folga dá tempo
/// de atravessar o vão entre o ícone e o popup.
const LEAVE_TICKS: u8 = 4;
/// O mesmo com o popup do outro lado da tela: o caminho até ele é longo.
const FAR_LEAVE_TICKS: u8 = 15;
/// NIN_SELECT | NINF_KEY: o ícone foi ativado pelo teclado.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const CMD_OPEN: usize = 1;
const CMD_EXIT: usize = 2;
const CMD_OPTIONS: usize = 3;
const CMD_TRAY_OPTIONS: usize = 6;
/// O fundo dos ícones: abaixo da faixa dos ícones (`trayicons`, 1000 em diante).
const CMD_BACK: usize = 900;
const CMD_BACK_NUMBERS: usize = 940;
const CMD_BACK_OPTIONS: usize = 950;
/// Mais a posição em `tray::HINTS`.
const CMD_HINT: usize = 955;
/// No menu de configurações do popup: abre as Opções na aba "Popup".
const CMD_POPUP_OPTIONS: usize = 7;
/// Tiques de `HOVER_MS` em que o popup fica na tela depois que o menu de
/// configurações fecha, para dar tempo de ver o efeito da escolha.
const GRACE_TICKS: u8 = 25;
// Comandos do menu de configurações do popup: cada faixa é uma família.
const CMD_LINE: usize = 100;
const CMD_TOP: usize = 200;
const CMD_THEME: usize = 300;
const CMD_RANK: usize = 400;
const CMD_MODE: usize = 500;
const CMD_SIDE: usize = 520;
/// Mais a posição em `Metrics::address_choices`.
const CMD_ADDRESS: usize = 540;
/// Mais o percentual: a opacidade dos ícones e a do popup, iguais nos dois menus.
const CMD_ICON_OPACITY: usize = 600;
const CMD_POPUP_OPACITY: usize = 710;
/// Mais a posição da fonte em `Devices::outside`: mostra ou não a parte dela no popup.
const CMD_SOURCE: usize = 820;
const MOST_SOURCES: usize = 70;
/// Mais a posição em `PopupSettings::sensors`: tira o sensor do popup.
const CMD_SENSOR: usize = 1000;

/// Mensagem que o Explorer difunde quando a barra de tarefas é recriada.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// Um ícone extra na bandeja.
struct Extra {
    slot: Slot,
    tray: Tray,
    /// O que ele mostra agora: (tamanho, primeira barra, segunda).
    shown: (i32, usize, usize),
}

pub struct App {
    hwnd: HWND,
    pub instance: HINSTANCE,
    pub metrics: Metrics,
    pub popup: Popup,
    /// A janela de processos, enquanto estiver aberta.
    pub window: Option<Window>,
    /// Preferências da janela (colunas, ordenação, aba), guardadas enquanto
    /// ela está fechada.
    pub view: window::View,
    /// Preferências do popup do tray.
    pub settings: PopupSettings,
    /// Já avisou que o arquivo de configurações não pôde ser gravado.
    save_warned: bool,
    pub store: Store,
    tray: Tray,
    /// Os ícones extras que estão na bandeja.
    extra: Vec<Extra>,
    icon: IconRenderer,
    /// A cor da barra de tarefas, e o fundo escolhido para os ícones.
    backdrop: backdrop::Watch,
    back: backdrop::Choice,
    /// O shell disse que o mouse está sobre o ícone (NIN_POPUPOPEN/CLOSE).
    shell_hover: bool,
    /// Onde o ícone está na tela. Perguntar ao Explorer é uma chamada entre
    /// processos, então a resposta é guardada e renovada só uma vez por segundo.
    icon_rect: Option<RECT>,
    /// Popup preso aberto (só pela opção `--show`).
    pinned: bool,
    menu_open: bool,
    /// O menu de configurações do popup está aberto: ele não deve sumir.
    settings_open: bool,
    /// Tiques restantes em que o popup não se esconde (ver `GRACE_TICKS`).
    grace: u8,
    hover_timer: bool,
    dwell: u8,
    away: u8,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Acesso ao estado a partir das window procedures.
///
/// Devolve `None` se o estado já estiver emprestado: isso acontece quando o
/// Windows reentra numa window procedure durante uma chamada nossa, e nesse
/// caso o certo é ignorar o evento, não derrubar o processo.
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut app| app.as_mut().map(f)))
}

/// Os argumentos que uma cópia relançada deve herdar: onde ficam as
/// configurações e os modos de teste.
pub fn config_arguments() -> Vec<String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut kept = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        match arg.as_str() {
            // O caminho vai inteiro (quem herda pode não ter a mesma pasta
            // atual), e só se não for o que esta conta já usaria sozinha.
            "--config" => {
                if let Some(path) = args.get(i + 1).and_then(|path| std::path::absolute(path).ok())
                    && settings::default_path().as_ref() != Some(&path)
                {
                    kept.extend(["--config".to_string(), path.display().to_string()]);
                }
            }
            "--offscreen" | "--window" | "--perf" | "--show" => kept.push(arg.clone()),
            _ => {}
        }
    }
    kept
}

/// Garante uma instância por sessão. `None` = já existe outra. Com `wait`,
/// espera a outra sair (ela está de saída, passando a vez para esta).
unsafe fn single_instance(wait: bool) -> Option<HANDLE> {
    unsafe {
        // Falha com "acesso negado" quando a outra instância é elevada e esta não.
        // A instância de teste (`--offscreen`) tem nome próprio, para rodar ao
        // lado da instância normal do usuário.
        let offscreen = std::env::args().any(|a| a == "--offscreen");
        let name = if offscreen { w!("Local\\ExploreYourSystemTeste") } else { w!("Local\\ExploreYourSystemTray") };
        let mut created = CreateMutexW(None, true, name);
        // A que está de saída pode ser de outra conta (a elevação de uma conta
        // comum usa a de um administrador): o marcador dela nega o acesso, e o
        // jeito é esperar que suma.
        let mut tries = if wait { 100 } else { 0 };
        while created.is_err() && tries > 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            created = CreateMutexW(None, true, name);
            tries -= 1;
        }
        let mutex = created.ok()?;
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Some(mutex);
        }
        if wait {
            let result = WaitForSingleObject(mutex, 10_000);
            if result == WAIT_OBJECT_0 || result == WAIT_ABANDONED {
                return Some(mutex);
            }
        }
        let _ = CloseHandle(mutex);
        None
    }
}

/// O nome do marcador deste executável: tamanho e data do arquivo. Duas
/// instâncias com o mesmo marcador são o mesmo programa; com outro, uma delas
/// é de outra pasta ou de outra compilação.
fn build_marker() -> Option<Vec<u16>> {
    let meta = std::fs::metadata(std::env::current_exe().ok()?).ok()?;
    let time = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    Some(wide(&format!("Local\\ExploreYourSystemBuild-{:X}-{:X}", meta.len(), time)))
}

/// Anota que este executável está aberto. O marcador vive até o processo sair.
fn mark_build() {
    if let Some(name) = build_marker() {
        // O identificador fica aberto de propósito: o sistema o fecha na saída.
        let _ = unsafe { windows::Win32::System::Threading::CreateEventW(None, true, false, PCWSTR(name.as_ptr())) };
    }
}

/// Há outra instância aberta, de outro executável? Sem o marcador deste
/// executável no sistema, a aberta é outra (as versões antigas nem o criam).
fn other_build_running() -> bool {
    if unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("ExploreYourSystemMain"), PCWSTR::null()) }.is_err() {
        return false;
    }
    !this_build_running()
}

/// Este executável já está aberto? (Não vale depois do `mark_build` desta
/// instância, que se veria a si mesma.) Sem conseguir ler o arquivo, supõe que sim.
fn this_build_running() -> bool {
    use windows::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
    let Some(name) = build_marker() else { return true };
    match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) } {
        Ok(handle) => {
            let _ = unsafe { CloseHandle(handle) };
            true
        }
        // Existe, mas é de uma instância elevada: é o mesmo executável.
        Err(error) => error.code() == windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult(),
    }
}

/// Pede à instância aberta que saia (como "Sair" no menu). `false` se o
/// Windows recusou: ela é elevada e esta não.
fn close_other() -> bool {
    unsafe {
        let Ok(other) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("ExploreYourSystemMain"), PCWSTR::null()) else {
            return false;
        };
        PostMessageW(Some(other), windows::Win32::UI::WindowsAndMessaging::WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
    }
}

/// Fecha a instância aberta da versão com o nome anterior do programa, que
/// não disputa o mesmo marcador de instância única. Se ela for elevada e esta
/// não, o Windows recusa; a cópia elevada que esta abre em seguida consegue.
fn close_old_name() {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, WM_CLOSE};
    if let Ok(old) = unsafe { FindWindowW(w!("SysExplorerMain"), PCWSTR::null()) } {
        let _ = unsafe { PostMessageW(Some(old), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

/// A versão antiga ficou no lugar desta: sair calado deixaria a pessoa olhando
/// para o programa velho sem saber.
fn warn_not_replaced(why: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MessageBoxW};
    let text = localized(&format!("A versão nova não abriu: {why}\n\nO programa que está na bandeja ainda é o anterior. Clique nele com o botão direito, escolha Sair e abra este de novo:\n{}", elevate::exe_path()));
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND) };
}

/// Já se disse que há uma versão de 64 bits para este Windows.
const BITS_KEY: &str = "bits.told";

/// A versão de 32 bits num Windows de 64: abre, mas não vê tudo. Diz uma vez.
fn tell_bits() {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MessageBoxW};
    if !compat::foreign() || with_app(|app| app.option(BITS_KEY, false)) != Some(false) {
        return;
    }
    with_app(|app| app.set_option(BITS_KEY, true));
    std::thread::spawn(|| {
        let text = localized("Este Windows é de 64 bits, e esta é a versão de 32 bits do programa. Ela funciona, mas não vê tudo dos programas de 64 bits: prefira a versão de 64 bits.");
        unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Explore your System"), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND) };
    });
}

fn main() -> Result<()> {
    let has = |flag: &str| std::env::args().any(|a| a == flag);
    // Modos auxiliares, sem interface.
    if has(gpu::PROBE_FLAG) {
        // Consulta ao Direct3D para a seção GPU: escreve e sai.
        gpu::probe_main(has(gpu::MONITORS_FLAG));
        return Ok(());
    }
    if has(elevate::REMOVE_TASK) {
        let _ = elevate::remove_task();
        return Ok(());
    }
    if has("--check-task") {
        // Teste: a definição da tarefa passa pelo esquema do Agendador?
        let valid = elevate::check_task_xml(false).is_ok() && elevate::check_task_xml(true).is_ok();
        std::process::exit(if valid { 0 } else { 1 });
    }

    // O Explorer pergunta por um arquivo: com o programa já aberto, basta passar o recado.
    let asked = openfiles::shell::asked();
    if let Some(path) = &asked
        && !has("--offscreen")
        && openfiles::shell::hand_over(path, false)
    {
        return Ok(());
    }

    unsafe {
        let offscreen = has("--offscreen");
        let mut first = single_instance(false);
        if first.is_none() && !offscreen && other_build_running() {
            // Outro executável (outra pasta ou versão anterior) está aberto:
            // este o substitui, em vez de sair calado e deixar o antigo.
            if close_other() {
                first = single_instance(true);
                if first.is_none() {
                    warn_not_replaced("a anterior não fechou a tempo.");
                    return Ok(());
                }
            } else if !elevate::is_elevated() {
                // O aberto é elevado e o Windows não deixa esta instância
                // fechá-lo: uma cópia elevada desta faz isso e assume.
                if !elevate::start_elevated(true) {
                    warn_not_replaced("a anterior roda como administrador, e a confirmação do Windows foi recusada.");
                }
                return Ok(());
            }
        }
        if first.is_none() && has(elevate::TAKEOVER) {
            first = single_instance(true);
        }
        let Some(mut mutex) = first else {
            return Ok(());
        };
        if !offscreen {
            mark_build();
            close_old_name();
        }

        // Antes de qualquer ícone, e de qualquer linha de execução que use o COM.
        com::hold();
        let mut store = Store::load();
        lang::set(store.get(lang::KEY).unwrap_or(""));
        trayicons::migrate(&mut store);
        trayicons::migrate_outside(&mut store);
        window::migrate_columns(&mut store);
        sensors::migrate(&mut store);
        let _ = perf::set_gpu(store.flag("draw.gpu", false));
        // Sem a opção gravada, quem tinha escolhido bits na página Rede continua com bits.
        network::set_measure(store.flag(network::REPLIES_KEY, false));
        connections::set_delay(store.flag(connections::DELAY_KEY, false));
        connections::owners::set(store.flag(connections::owners::KEY, false));
        perf::set_net_bits(store.flag(perf::NET_BITS_KEY, store.number("net.unit", 0) == 1));
        gpu::set_decimals(store.number(gpu::DECIMALS_KEY, 2));
        gpu::set_vendor_sensors(store.flag(gpu::VENDOR_KEY, true));
        gpu::set_ask_monitors(store.flag(gpu::MONITORS_KEY, false));
    metrics::set_linger(store.number("highlight.ms", 2000) as u64);
    keep::load(&store);
    // As imagens do sistema ficam ao lado do arquivo de configurações.
    if let Some(dir) = store.dir() {
        extras::set_images_dir(dir.join("snapshots"));
        discovered::load(dir.join("discovered.txt"));
    }
    extras::set_history_background(store.flag("history.background", false));
    extras::set_history_connections(store.flag("history.connections", false));
    windowlist::focus::start(store.flag(windowlist::focus::KEY, false));
    journal::set_enabled(store.flag(journal::KEY, true));
    journal::set_services(store.flag(journal::SERVICES_KEY, true));
    metrics::set_history_limit(store.number("history.limit", 5000) as usize);
    metrics::set_history_kinds(store.flag("history.processes", true), store.flag("history.system", true));
    if store.flag("history.log", false)
        && let Some(dir) = store.dir()
    {
        // Sem o arquivo (disco cheio, pasta protegida) o histórico segue só na lista.
        let _ = metrics::set_history_log(Some(&dir.join(HISTORY_LOG)));
    }
    usage::load(store.dir());
    usage::set_enabled(store.flag(usage::KEY, true));
    alerts::watch_startup(store.flag(alerts::STARTUP_KEY, true), store.dir());
    sensors::load_rules(&store);
    outside::apply(outside::load(&store));
    kernel::set_folder(store.dir());
    kernel::set_modules(store.flag(kernel::MODULES_KEY, false));
    kernel::set_dell(store.flag(kernel::DELL_KEY, false));
    sensors::usb::set_asks(store.flag(sensors::usb::ASK_KEY, false));
    kernel::set_enabled(store.flag(kernel::ENABLED_KEY, true));
    firmware::set_enabled(store.flag(firmware::ENABLED_KEY, true));
    firmware::set_risky(store.flag(firmware::RISKY_KEY, false));
    sensors::set_watch_settings(sensors::Watch {
        disk: store.number(sensors::DISK_LIMIT_KEY, 1),
        gpu: store.number(sensors::GPU_LIMIT_KEY, 90),
        cpu: store.number(sensors::CPU_LIMIT_KEY, 1),
        both: store.flag(sensors::BOTH_KEY, false),
        maker_rest: store.flag(sensors::MAKER_REST_KEY, true),
        failure: store.flag(sensors::FAILURE_KEY, true),
        all_disks: store.flag(sensors::GUARD_KEY, false),
    });
    if store.flag(sensors::LOG_KEY, false)
        && let Some(dir) = store.dir()
    {
        let _ = sensors::set_log(Some((&dir.join(sensors::LOG_FILE), store.number(sensors::LOG_EVERY_KEY, 60))));
    }
    if store.flag("net.perprocess", false) {
        set_net_per_process(true);
    }
    window::load_highlights(&store);
        let admin = store.flag("run.admin", false);
        let files = store.flag("history.files", false);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if admin && !elevate::is_elevated() && !has("--no-elevate") {
            // A opção pede privilégios e esta instância não os tem: passa a
            // vez para uma elevada (pela tarefa agendada ou, na falta dela,
            // pelo aviso do UAC). Se o usuário recusar, segue sem privilégios.
            let _ = ReleaseMutex(mutex);
            let _ = CloseHandle(mutex);
            if elevate::start_elevated(false) {
                if let Some(path) = &asked {
                    openfiles::shell::hand_over(path, true);
                }
                return Ok(());
            }
            let Some(again) = single_instance(false) else {
                return Ok(());
            };
            mutex = again;
        }
        let _mutex = mutex;
        if elevate::is_elevated() {
            // Permite consultar e agir sobre processos de qualquer usuário.
            elevate::enable_debug_privilege();
        }
        // Mantém a tarefa apontando para este executável (ele pode ter mudado
        // de pasta) e com o gatilho de logon escolhido. Se a conta não é de
        // administrador a tarefa não a elevaria: quem inicia é o registro.
        let by_task = admin
            && elevate::is_elevated()
            && elevate::account_is_admin()
            && (has(elevate::FROM_TASK) || elevate::install_task(store.flag("run.autostart", true)).is_ok());

        if !has("--offscreen") {
            startup::refresh(by_task);
        }

        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);

        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("ExploreYourSystemMain");
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        });
        // Janela comum, nunca mostrada. Não pode ser "message-only": essas não
        // recebem a difusão de TaskbarCreated.
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Explore your System"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;

        // Bloqueio, desbloqueio, logon e afins entram no Histórico (só desta sessão).
        let _ = windows::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(hwnd, 0);
        // Os aparelhos USB que chegam e saem, também para o Histórico.
        journal::watch_devices(hwnd);
        journal::remember_power();
        filewatch::attach(hwnd);
        filewatch::set_enabled(files);

        // Elevados, o Explorer (sem privilégios) não conseguiria nos avisar
        // que a barra de tarefas renasceu, nem dos eventos do ícone: libera
        // essas duas mensagens.
        let _ = ChangeWindowMessageFilterEx(hwnd, TASKBAR_CREATED.load(Ordering::Relaxed), MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_TRAY, MSGFLT_ALLOW, None);
        // Nem que o tema ou as cores mudaram.
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_SETTINGCHANGE, MSGFLT_ALLOW, None);
        // Nem que alguém pediu "Quem está usando" no menu dele.
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);

        let back = backdrop::Choice::load(&store);
        let mut app = App {
            hwnd,
            instance,
            metrics: Metrics::new(),
            popup: Popup::create(instance)?,
            window: None,
            view: window::View::load(&store),
            settings: PopupSettings::load(&store),
            save_warned: false,
            store,
            tray: Tray::new(hwnd, HICON::default()),
            extra: Vec::new(),
            icon: IconRenderer::new(),
            backdrop: backdrop::Watch::new(),
            back,
            shell_hover: false,
            icon_rect: None,
            pinned: false,
            menu_open: false,
            settings_open: false,
            grace: 0,
            hover_timer: false,
            dwell: 0,
            away: 0,
        };
        app.load_devices();
        app.metrics.want_address(app.store.get(popup::ADDRESS_KEY).unwrap_or(""));
        icon::set_style(app.back.style(app.backdrop.bar));
        if let Some(icon) = app.cpu_icon(GetSystemMetrics(SM_CXSMICON)) {
            app.tray = Tray::new(hwnd, icon);
        }
        if let Some(dir) = app.store.dir() {
            app.metrics.sensors.recall(dir.join(sensors::KNOWN_FILE));
            app.metrics.sensors.forget_outside();
        }
        // A instância de teste não põe ícone na área de notificação.
        if !has("--offscreen") {
            app.tray.add();
        }
        app.popup.apply(&app.settings);

        // Opções de desenvolvimento: `--show` abre o popup preso, `--window`
        // abre a janela de processos e `--perf` a abre na aba de Performance,
        // tudo já na partida.
        if has("--offscreen") {
            window::OFFSCREEN.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if has("--perf") {
            app.view = std::mem::take(&mut app.view).performance();
        }
        APP.with(|cell| *cell.borrow_mut() = Some(app));
        if !has("--offscreen") {
            openfiles::shell::refresh();
        }
        if has("--show") {
            with_app(|app| {
                app.show_popup();
                app.pinned = app.popup.visible();
            });
        }
        // Nos modos "sempre visível" o popup já nasce na tela.
        with_app(|app| {
            if app.settings.always_visible() {
                app.show_popup();
            }
        });
        if has("--window") || has("--perf") {
            window::open();
        }
        if has("--options") {
            options::open();
        }
        if has("--tools") {
            tools::open(None);
        }
        if let Some(path) = &asked {
            openfiles::who::open(None, path);
        }

        // Timer coalescível: o sistema pode alinhar nosso despertar ao de
        // outros processos (até 200 ms) em vez de acordar a CPU só para nós.
        let (speed, hotkey) = with_app(|app| (app.store.number("update.ms", SAMPLE_MS), app.option(window::HOTKEY_KEY, false))).unwrap_or((SAMPLE_MS, false));
        set_speed(speed);
        with_app(App::sync_icons);
        // A instância de teste não disputa o atalho com a de verdade.
        if hotkey && !has("--offscreen") {
            set_hotkey(true);
        }

        if !has("--offscreen") {
            kernel::offer();
            tell_bits();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            // Atalhos da janela (Ctrl+F, Esc no filtro) passam na frente.
            if window::pretranslate(&msg) || ui::dialog_message(&msg) {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // O estado é solto aqui, com o programa ainda inteiro. Deixado para o fim
    // do processo, os objetos do Direct2D (popup, gráficos) seriam liberados
    // depois de o próprio Direct2D ter sido descarregado, e o Windows acusava
    // erro na saída.
    drop(APP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut app| app.take())));
    Ok(())
}

impl App {
    /// Um tique do timer de amostragem. Devolve o que a janela de processos
    /// precisa aplicar aos seus controles, se ela estiver em uso.
    fn tick(&mut self) -> Option<window::Sync> {
        self.tick_held(false)
    }

    /// `held`: tudo é medido, mas a janela fica como está (ver `window::held`).
    fn tick_held(&mut self, held: bool) -> Option<window::Sync> {
        self.metrics.sample();
        // O que mudou e ainda não foi para o arquivo.
        self.store.save();
        if !self.save_warned && !window::OFFSCREEN.load(Ordering::Relaxed) {
            if let Some(failure) = self.store.failure() {
                self.tray.notify("As opções não estão sendo gravadas", failure);
                self.save_warned = true;
            }
        }
        for alert in self.metrics.sensors.take_alerts() {
            if !window::OFFSCREEN.load(Ordering::Relaxed) {
                self.tray.notify(&alert.title, &alert.text);
            }
            self.metrics.note("Sensor", format!("{}: {}", alert.title, alert.text.replace('\n', " — ")), 0, String::new());
        }
        sensors::log(&self.metrics);
        // O detalhe (processos, rede…) só é lido se alguém está olhando.
        let window_live = self.window.as_ref().is_some_and(|w| !w.minimized());
        if window_live && self.window.as_ref().is_some_and(Window::wants_sensors) {
            sensors::watch();
        }
        // As caixas que mostram a árvore de sensores querem todos à vista.
        let choosing = options::is_open() || limits::choosing();
        if choosing {
            sensors::watch();
        }
        if choosing || (window_live && self.window.as_ref().is_some_and(Window::wants_frames)) {
            frames::show();
        }
        // O que custa ler (os discos e a placa de vídeo de cada processo) entra uma vez por minuto
        // no uso por programa, também quando mais ninguém pediu.
        let heavy = usage::heavy_due();
        if self.popup.visible() || window_live || details::any_open() || choosing || keeplist::is_open() || outsidebox::is_open() {
            let ranked = self.popup.visible();
            self.metrics.want_gpu = details::any_open() || (window_live && self.window.as_ref().is_some_and(Window::wants_gpu)) || (ranked && self.settings.ranks(Rank::Gpu)) || heavy;
            self.metrics.want_disk = details::wants_disk() || (window_live && self.window.as_ref().is_some_and(Window::wants_disk)) || (ranked && self.settings.ranks(Rank::Disk)) || heavy;
            self.metrics.rank = self.settings.rank;
            self.metrics.sample_detail();
        } else if extras::history_background() {
            // O histórico pediu para acompanhar os processos o tempo todo.
            self.metrics.want_gpu = heavy;
            self.metrics.want_disk = heavy;
            self.metrics.sample_detail();
        } else if usage::due() {
            // Uma vez por minuto, para saber quem consumiu o quê com ninguém olhando.
            self.metrics.want_gpu = heavy;
            self.metrics.want_disk = heavy;
            self.metrics.sample_detail();
        } else if keep::any() && keep::due() {
            // Há prioridades permanentes: de vez em quando olha quem abriu.
            self.metrics.want_gpu = heavy;
            self.metrics.want_disk = heavy;
            self.metrics.sample_detail();
        } else {
            // Ninguém olhando: o que custa ler não fica pedido para a próxima leitura avulsa.
            self.metrics.want_gpu = false;
            self.metrics.want_disk = false;
        }
        usage::observe(&self.metrics);
        for alert in alerts::track(&self.metrics).into_iter().chain(alerts::startup()) {
            if !window::OFFSCREEN.load(Ordering::Relaxed) {
                self.tray.notify(&alert.title, &alert.text);
            }
            self.metrics.note("Aviso", format!("{}: {}", alert.title, alert.text), 0, alert.path);
        }
        // O ícone de rede precisa das taxas mesmo sem ninguém olhando o detalhe.
        if self.extra.iter().any(|extra| extra.slot.def().extra == Some(tray::NETWORK)) || (self.popup.visible() && !self.settings.devices.net.is_empty()) {
            self.metrics.sample_network();
        }
        if keep::any() {
            keep::enforce(&self.metrics);
        }
        // Fecha o intervalo do rastreamento de processadores (e o desliga sem uso).
        etwcpu::tick();
        etwdpc::keep();
        let watching = self.popup.visible() || window_live || details::any_open() || extras::history_background();
        // Quem abre e fecha entre duas leituras. A instância de teste não disputa a sessão.
        etwproc::tick(watching && metrics::history_kinds().0 && !window::OFFSCREEN.load(Ordering::Relaxed));
        // Serviços no histórico: sem ninguém olhando, a referência anterior não vale mais.
        journal::track_services((watching && journal::services()).then_some(&mut self.metrics));
        // Arquivos no histórico. A fila é esvaziada sempre; só entra no
        // histórico nas ocasiões em que os processos também são anotados.
        if filewatch::enabled() {
            const SHOWN: usize = 40;
            let (changes, dropped) = filewatch::drain();
            if self.popup.visible() || window_live || details::any_open() || extras::history_background() {
                let unlisted = changes.len().saturating_sub(SHOWN) + dropped;
                for change in changes.into_iter().take(SHOWN) {
                    // Numa renomeação o nome antigo vem depois de uma barra vertical.
                    let (path, old) = change.path.split_once('|').unwrap_or((&change.path, ""));
                    let text = if old.is_empty() { format!("{}: {path}", change.what) } else { format!("Renomeado: {old} → {path}") };
                    self.metrics.note("Arquivo", text, 0, path.to_string());
                }
                if unlisted > 0 {
                    self.metrics.note("Arquivo", format!("… e mais {unlisted} alterações de arquivos não listadas"), 0, String::new());
                }
            }
        }
        // As janelas: o Windows avisa de cada uma na hora, com ou sem alguém olhando.
        windowlist::focus::track(&mut self.metrics);
        // Conexões no histórico: nas mesmas ocasiões em que os processos são anotados.
        if extras::history_connections() && (self.popup.visible() || window_live || details::any_open() || extras::history_background()) {
            extras::track_connections(&mut self.metrics);
        }
        if self.hover_timer {
            self.icon_rect = self.tray.rect();
        }

        let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let (tray, extra) = (&self.tray, &self.extra);
        let rects = || std::iter::once(tray).chain(extra.iter().map(|extra| &extra.tray)).filter_map(Tray::rect).collect();
        if self.backdrop.tick(&self.back, options::is_open(), size, rects) {
            self.restyle_icons();
        }
        if let Some(icon) = self.cpu_icon(size) {
            self.tray.set_icon(icon);
        }
        // Sem o popup, o ícone principal diz o que há com um texto, como os outros.
        if !self.option(tray::HOVER_KEY, true) {
            self.tray.set_tip(format!("Processador: {:.0}% · Memória: {:.0}%", self.metrics.cpu, self.metrics.ram_percent()));
        }
        self.apply_hints();
        for at in 0..self.extra.len() {
            let slot = self.extra[at].slot.clone();
            let index = slot.def().extra.unwrap_or(0);
            let (draw, tip) = match index {
                tray::DISK => self.disk_icon(size),
                tray::NETWORK => self.network_icon(size),
                tray::GPU => self.gpu_icon(size),
                tray::HEAT => self.heat_icon(size, &slot),
                tray::OUTSIDE => self.outside_icon(size, &slot),
                _ => self.memory_icon(size),
            };
            let shown = draw.key(size);
            if shown != self.extra[at].shown {
                // As cores próprias de cada ícone ou um dos temas da rede.
                let theme = |own: [icon::Rgb; 2], key: &str| icon::theme_colors(own, trayicons::position(self, &slot, key));
                let colors = match index {
                    tray::DISK => theme(icon::DISK_COLORS, DISK_COLORS_KEY),
                    tray::MEMORY => theme(icon::MEMORY_COLORS, MEM_COLORS_KEY),
                    tray::GPU => theme(icon::GPU_COLORS, GPU_COLORS_KEY),
                    tray::HEAT => theme(icon::HEAT_COLORS, HEAT_COLORS_KEY),
                    tray::OUTSIDE => theme(icon::OUTSIDE_COLORS, OUTSIDE_COLORS_KEY),
                    _ => icon::net_colors(trayicons::position(self, &slot, NET_COLORS_KEY)),
                };
                let traffic = matches!(index, tray::DISK | tray::NETWORK);
                let icon = match &draw {
                    ExtraDraw::Bars(first, second) if index == tray::NETWORK => icon::net_bars(size, *first, *second, colors),
                    ExtraDraw::Bars(first, second) => icon::usage_bars(size, *first, *second, colors),
                    ExtraDraw::Graph(first, second, area) if traffic => icon::net_graph(size, first, second, *area, colors),
                    ExtraDraw::Graph(first, second, _) => icon::usage_graph(size, first, (!second.is_empty()).then_some(second.as_slice()), colors),
                    ExtraDraw::Text(top, bottom) => icon::net_text(size, top, bottom, colors),
                    ExtraDraw::Lights(down, up) => icon::net_lights(size, *down, *up, colors),
                    ExtraDraw::Leds(down, up) => icon::net_leds(size, *down, *up, colors),
                    ExtraDraw::Weather(sky, day, text) => icon::weather(size, *sky, *day, text, colors),
                };
                if let Some(icon) = icon {
                    self.extra[at].tray.set_icon(icon);
                    self.extra[at].shown = shown;
                }
            }
            self.extra[at].tray.set_tip(tip);
        }
        // O conteúdo pode ter mudado de altura (a bateria apareceu ou sumiu).
        if self.popup.visible() && !self.popup.fits(&self.metrics, &self.settings) {
            self.popup.show(self.icon_rect, &self.metrics, &self.settings);
        } else {
            self.popup.paint(&self.metrics, &self.settings);
        }

        if window_live && !held { self.window.as_mut().map(|w| w.refresh(&self.metrics)) } else { None }
    }

    /// O fundo dos ícones mudou (a escolha ou a cor da barra): na próxima
    /// leitura todos são refeitos.
    fn restyle_icons(&mut self) {
        icon::set_style(self.back.style(self.backdrop.bar));
        self.icon.invalidate();
        self.extra.iter_mut().for_each(|extra| extra.shown = (0, 0, 0));
    }

    /// A dica de cada ícone, conforme as opções (`tray::HINTS`).
    fn apply_hints(&mut self) {
        let (hint, hover) = (self.option(tray::HINT_KEY, true), self.option(tray::HOVER_KEY, true));
        self.tray.show_tip(hint && !hover);
        self.extra.iter_mut().for_each(|extra| extra.tray.show_tip(hint));
    }

    /// Grava uma das opções de `tray::HINTS`, e a põe em prática.
    pub fn set_hint(&mut self, index: usize, on: bool) {
        self.set_option(tray::HINTS[index].0, on);
        self.apply_hints();
        if !self.option(tray::HOVER_KEY, true) && !self.settings.always_visible() {
            self.hide_popup();
        }
    }

    fn show_popup(&mut self) {
        if self.menu_open || self.popup.visible() {
            return;
        }
        self.want_ranked();
        self.metrics.sample_detail();
        self.icon_rect = self.tray.rect();
        self.popup.show(self.icon_rect, &self.metrics, &self.settings);
        self.away = 0;
        // Sempre visível, não há o que vigiar: o popup não depende do mouse.
        self.watch_hover(!self.settings.always_visible());
    }

    /// O popup vai aparecer: a primeira leitura já traz o que a lista de processos dele pede.
    fn want_ranked(&mut self) {
        self.metrics.rank = self.settings.rank;
        self.metrics.want_gpu |= self.settings.ranks(Rank::Gpu);
        self.metrics.want_disk |= self.settings.ranks(Rank::Disk);
    }

    /// Uma opção liga/desliga das configurações.
    /// O que o ícone de rede mostra agora, conforme as escolhas do menu
    /// (estilo, escala e placa monitorada), e a dica dele.
    fn network_icon(&self, size: i32) -> (ExtraDraw, String) {
        let m = &self.metrics;
        let style = self.store.number(NET_STYLE_KEY, 0) as usize;
        let scale = self.store.number(NET_SCALE_KEY, 0) as usize;
        let wanted = self.store.get(NET_INTERFACE_KEY).unwrap_or("");
        // Uma placa escolhida, ou a soma das placas de verdade conectadas.
        let adapter = m.net.adapters.iter().find(|a| !wanted.is_empty() && a.name == wanted);
        let (name, down, up, capacity, history_down, history_up) = match adapter {
            Some(a) => (a.name.as_str(), a.down, a.up, a.speed as f64, &a.history_down, &a.history_up),
            None => {
                let capacity = m.net.adapters.iter().filter(|a| a.hardware && a.connected).map(|a| a.speed as f64).sum();
                ("todas as placas", m.net_down, m.net_up, capacity, &m.extra_hist[3], &m.extra_hist[4])
            }
        };
        // "Pico recente": o maior valor do último minuto, nos dois sentidos.
        let peak = history_down.tail(60).chain(history_up.tail(60)).fold(0.0, f32::max) as f64;
        let fraction = |rate: f64| icon::net_fraction(rate, scale, capacity, peak);
        let draw = match style {
            1 | 2 => {
                let columns = icon::net_columns(size);
                let line = |history: &metrics::History| history.tail(columns).map(|rate| fraction(rate as f64)).collect::<Vec<f32>>();
                ExtraDraw::Graph(line(history_down), line(history_up), style == 2)
            }
            3 => ExtraDraw::Text(icon::net_percent(down, capacity), icon::net_percent(up, capacity)),
            // Em bits ("850k" = 850 kbps) ou em bytes ("850k" = 850 KB/s), conforme as Opções.
            4 if perf::net_bits() => ExtraDraw::Text(icon::net_short(down), icon::net_short(up)),
            4 => ExtraDraw::Text(icon::disk_short(down), icon::disk_short(up)),
            // Luzes: cada monitor acende inteiro havendo tráfego (1 KB/s ou mais).
            5 => {
                let on = |rate: f64| if rate >= 1024.0 { icon::NET_LIGHT_ROWS } else { 0 };
                ExtraDraw::Lights(on(down), on(up))
            }
            // Luzes com nível: a tela enche conforme o uso, na escala escolhida.
            6 => ExtraDraw::Lights(icon::net_level(down, fraction(down), icon::NET_LIGHT_ROWS), icon::net_level(up, fraction(up), icon::NET_LIGHT_ROWS)),
            7 => {
                let count = icon::net_led_count(size);
                ExtraDraw::Leds(icon::net_level(down, fraction(down), count), icon::net_level(up, fraction(up), count))
            }
            _ => {
                let inner = icon::disk_inner(size);
                ExtraDraw::Bars(icon::net_level(down, fraction(down), inner), icon::net_level(up, fraction(up), inner))
            }
        };
        let side = |rate: f64| {
            let speed = perf::traffic(rate);
            if capacity > 0.0 { format!("{speed} ({})", perf::percent_text(rate * 800.0 / capacity)) } else { speed }
        };
        let link = if capacity > 0.0 { format!(", {}", perf::link_speed(capacity as u64)) } else { String::new() };
        (draw, format!("Rede ({name}{link}) — recebendo {} · enviando {}", side(down), side(up)))
    }

    /// O que o ícone de GPU mostra agora (estilo e placa escolhidos no menu
    /// do ícone) e a dica dele.
    fn gpu_icon(&self, size: i32) -> (ExtraDraw, String) {
        let gpus = &self.metrics.gpus;
        let style = self.store.number(GPU_STYLE_KEY, 0) as usize;
        let wanted = self.store.get(GPU_ADAPTER_KEY).unwrap_or("");
        let chosen = if wanted.is_empty() { None } else { gpus.find(wanted) };
        // Uma placa escolhida; senão a mais ocupada (uso) e a principal (memória).
        let main = chosen.or_else(|| gpus.main());
        let Some(main) = main else {
            return (ExtraDraw::Bars(0, 0), "GPU — nenhuma placa de vídeo medida".to_string());
        };
        let (usage, usage_hist, memory_hist) = match chosen {
            Some(a) => (a.usage, &a.usage_hist, a.memory_hist()),
            None => (gpus.usage(), &gpus.usage_hist, &gpus.memory_hist),
        };
        let memory = main.memory_percent();
        let inner = icon::disk_inner(size);
        let level = |percent: f32| icon::percent_level(percent, inner);
        let draw = match style {
            0 | 1 => {
                let columns = icon::net_columns(size);
                let line = |history: &metrics::History| history.tail(columns).map(|v| v / 100.0).collect::<Vec<f32>>();
                ExtraDraw::Graph(line(usage_hist), if style == 0 { line(memory_hist) } else { Vec::new() }, true)
            }
            2 => ExtraDraw::Bars(level(usage), level(memory)),
            3 => ExtraDraw::Bars(level(usage), usize::MAX),
            5 => {
                let leds = icon::net_led_count(size);
                ExtraDraw::Leds(icon::percent_level(usage, leds), icon::percent_level(memory, leds))
            }
            _ => ExtraDraw::Text(format!("{usage:.0}%"), format!("{memory:.0}%")),
        };
        // A dica: placa, uso (e o motor mais ocupado), memória e sensores.
        let name = match chosen {
            Some(a) => a.name.clone(),
            None if gpus.adapters.len() == 1 => main.name.clone(),
            None => "a mais ocupada".to_string(),
        };
        let busiest = chosen.or_else(|| gpus.adapters.iter().max_by(|a, b| a.usage.total_cmp(&b.usage)));
        let engine = busiest
            .and_then(|a| a.engines.iter().max_by(|x, y| x.usage.total_cmp(&y.usage)))
            .filter(|e| e.usage >= 1.0)
            .map(|e| format!(" ({} {:.0} %)", e.name, e.usage))
            .unwrap_or_default();
        let (used, limit) = main.memory();
        let kind = if main.integrated { "compartilhada" } else { "dedicada" };
        let (used, limit) = (perf::bytes(used as f64), perf::bytes(limit as f64));
        let mut tip = if main.npu { format!("NPU ({name}) — uso {usage:.0} %{engine} · memória {kind} {used} de {limit}") } else { format!("GPU ({name}) — uso {usage:.0} %{engine} · memória {kind} {used} de {limit}") };
        let temperature = chosen.map_or_else(|| gpus.temperature(), |a| a.temperature);
        if temperature > 0.0 {
            tip.push_str(&format!(" · {temperature:.0} °C"));
        }
        if let Some(sensors) = main.vendor.as_ref() {
            if let Some(clock) = sensors.core_clock {
                tip.push_str(&format!(" · {clock:.0} MHz"));
            }
            if let Some(watts) = sensors.power {
                tip.push_str(&format!(" · {watts:.0} W"));
            }
        }
        (draw, tip)
    }

    /// O que o ícone de disco mostra agora (estilo de `DISK_STYLES`) e a dica.
    /// As barras e os gráficos sobem pela carga do disco mais ocupado (o tempo
    /// ativo do Gerenciador de Tarefas) ou pela velocidade, em escala
    /// logarítmica: 1 KB/s mal aparece, 100 MB/s enche.
    fn disk_icon(&self, size: i32) -> (ExtraDraw, String) {
        let m = &self.metrics;
        // Um disco escolhido; senão o mais ocupado (carga) e todos (velocidade).
        let chosen = self.store.get(DISK_DEVICE_KEY).and_then(|path| m.disks.find(path));
        let ([read, write], rates, loads) = match chosen {
            Some((disk, own)) => (disk.rates, [&own[2], &own[3]], [&own[0], &own[1]]),
            None => ([m.io[0], m.io[1]], [&m.io_hist[0], &m.io_hist[1]], [&m.disks.hist[1], &m.disks.hist[2]]),
        };
        let inner = icon::disk_inner(size);
        let style = self.store.number(DISK_STYLE_KEY, 0) as usize;
        let shown = chosen.map(|(disk, _)| disk).or_else(|| m.disks.busiest());
        let load = shown.filter(|_| self.store.number(DISK_SCALE_KEY, 0) == 0);
        let (columns, leds) = (icon::net_columns(size), icon::net_led_count(size));
        let draw = match (style, load) {
            (1 | 2, Some(_)) => {
                let line = |history: &metrics::History| history.tail(columns).map(|v| v / 100.0).collect::<Vec<f32>>();
                ExtraDraw::Graph(line(loads[0]), line(loads[1]), style == 2)
            }
            (1 | 2, None) => {
                let line = |history: &metrics::History| history.tail(columns).map(icon::disk_fraction).collect::<Vec<f32>>();
                ExtraDraw::Graph(line(rates[0]), line(rates[1]), style == 2)
            }
            (3, Some(disk)) => ExtraDraw::Bars(icon::percent_level(disk.active, inner), usize::MAX),
            (3, None) => ExtraDraw::Bars(icon::disk_level(read + write, inner), usize::MAX),
            (4, _) => ExtraDraw::Text(icon::disk_short(read as f64), icon::disk_short(write as f64)),
            (5, _) => match shown {
                Some(disk) => ExtraDraw::Text(format!("{:.0}%", disk.read), format!("{:.0}%", disk.write)),
                None => ExtraDraw::Text("-".to_string(), "-".to_string()),
            },
            (6, Some(disk)) => ExtraDraw::Leds(icon::percent_level(disk.read, leds), icon::percent_level(disk.write, leds)),
            (6, None) => ExtraDraw::Leds(icon::disk_level(read, leds), icon::disk_level(write, leds)),
            (_, Some(disk)) => ExtraDraw::Bars(icon::percent_level(disk.read, inner), icon::percent_level(disk.write, inner)),
            (_, None) => ExtraDraw::Bars(icon::disk_level(read, inner), icon::disk_level(write, inner)),
        };
        let speeds = format!("lidos: {}/s · gravados: {}/s", perf::bytes(read as f64), perf::bytes(write as f64));
        let tip = match shown {
            Some(disk) => {
                format!("Disco {} — carga: {:.0}% (leitura {:.0}%, gravação {:.0}%) · {speeds}", disk.name.trim_start_matches("disco "), disk.active, disk.read, disk.write)
            }
            None => format!("Disco — {speeds}"),
        };
        (draw, tip)
    }

    /// O que o ícone de sensores mostra agora (estilo de `HEAT_STYLES`) e a dica:
    /// os dois sensores escolhidos e, depois, a temperatura de cada dispositivo.
    /// O primeiro também diz as outras temperaturas; um acrescentado, só o que é dele.
    fn heat_icon(&self, size: i32, slot: &Slot) -> (ExtraDraw, String) {
        let m = &self.metrics;
        let saved = trayicons::heat_sensors(&self.store, slot);
        let [first, second] = [0, 1].map(|place| m.picked_sensor(&saved[place], place));
        let draw = Self::sensors_draw(size, &first, &second, trayicons::position(self, slot, HEAT_STYLE_KEY));
        let tracks = m.sensors.temperatures.iter().filter(|_| slot.id.is_empty()).filter_map(|track| Some(format!("{}: {:.0} °C", track.name, track.now?)));
        let mut list: Vec<String> = Vec::new();
        for text in [&first, &second].into_iter().flatten().map(sensor_line).chain(tracks) {
            if !list.contains(&text) {
                list.push(text);
            }
        }
        (draw, format!("Sensores — {}", list.join(" · ")))
    }

    /// O ícone de uma fonte de sensores externos (estilo de `OUTSIDE_STYLES`) e a dica, só com o
    /// que é dela: os dois escolhidos, o céu e, depois, os outros sensores.
    fn outside_icon(&self, size: i32, slot: &Slot) -> (ExtraDraw, String) {
        let m = &self.metrics;
        let Some(source) = self.settings.devices.outside.iter().find(|source| source.id == slot.id) else { return (ExtraDraw::Text("-".to_string(), String::new()), String::new()) };
        let [first, second] = [0, 1].map(|place| m.picked_sensor(&source.places[place], place));
        let draw = match trayicons::position(self, slot, OUTSIDE_STYLE_KEY) {
            style if style < SKY_STYLES && source.protocol == outside::Protocol::Weather => {
                let number = first.as_ref().map_or(String::new(), |sensor| match sensor.now {
                    Some(now) if sensor.kind == sensors::Kind::Temperature => format!("{}°", sensor.kind.digits(now)),
                    Some(now) => sensor.kind.digits(now),
                    None => "-".to_string(),
                });
                let sky = outside::sky(&source.id);
                let (sky, day) = sky.map_or((None, true), |(sky, day)| (Some(sky), day));
                // Sem céu nenhum, sobra o número, que é melhor que um ícone vazio.
                ExtraDraw::Weather(sky, day, if style == 1 && sky.is_some() { String::new() } else { number })
            }
            style => Self::sensors_draw(size, &first, &second, style.saturating_sub(SKY_STYLES)),
        };
        let mut list: Vec<String> = [&first, &second].into_iter().flatten().map(|sensor| format!("{}: {}", sensor.name, sensor.text())).collect();
        list.extend(outside::sky_name(&source.id));
        list.extend(outside::trouble(&source.id));
        for text in outside::lines(&m.sensors, &source.id) {
            if !list.contains(&text) {
                list.push(text);
            }
        }
        (draw, format!("{} — {}", source.name, list.join(" · ")))
    }

    /// Dois sensores num ícone, em um dos `HEAT_STYLES`. Sem o segundo, o primeiro ocupa o ícone todo.
    fn sensors_draw(size: i32, first: &Option<metrics::Picked>, second: &Option<metrics::Picked>, style: usize) -> ExtraDraw {
        // Dois da mesma medida sem teto conhecido (o que se recebe e o que se envia) dividem a
        // escala: se cada um tivesse a sua, os dois pareceriam iguais.
        let shared = first.as_ref().zip(second.as_ref()).filter(|(first, second)| first.kind == second.kind).map(|(first, second)| first.full().max(second.full()));
        let full = |sensor: &metrics::Picked| shared.unwrap_or_else(|| sensor.full());
        let height = |sensor: &Option<metrics::Picked>, inner: usize| match sensor {
            Some(sensor) => sensor.now.map_or(0, |now| (((now / full(sensor)).clamp(0.0, 1.0) * inner as f32).round() as usize).clamp(1, inner)),
            None => usize::MAX,
        };
        let digits = |sensor: &Option<metrics::Picked>| match sensor {
            Some(sensor) => sensor.now.map_or("-".to_string(), |now| sensor.kind.digits(now)),
            None => String::new(),
        };
        let inner = icon::disk_inner(size);
        match style {
            1 => ExtraDraw::Bars(height(first, inner), height(second, inner)),
            2 => {
                let columns = icon::net_columns(size);
                let line = |sensor: &Option<metrics::Picked>| match sensor {
                    Some(sensor) => {
                        let full = full(sensor);
                        let hist = sensor.hist.map(|hist| hist.tail(columns).map(|v| if v.is_nan() { 0.0 } else { v / full }).collect::<Vec<f32>>());
                        hist.unwrap_or(vec![0.0; columns])
                    }
                    None => Vec::new(),
                };
                ExtraDraw::Graph(line(first), line(second), true)
            }
            3 => ExtraDraw::Bars(height(first, inner), usize::MAX),
            4 => {
                let leds = icon::net_led_count(size);
                ExtraDraw::Leds(height(first, leds), height(second, leds))
            }
            _ => ExtraDraw::Text(digits(first), digits(second)),
        }
    }

    /// Os dispositivos escolhidos nos ícones mudaram (ou o programa abriu).
    pub fn load_devices(&mut self) {
        self.settings.devices = settings::Devices::load(&self.store);
        window::load_status_fields(&self.store);
        // Um sensor só é lido à parte se o ícone dele ou o popup o mostra.
        let first = self.option(tray::EXTRA_KEYS[tray::HEAT], false) || self.settings.shows(Line::Heat);
        // Os dois primeiros são os do ícone de sempre; os outros só vêm com os ícones deles ligados.
        let icons = self.settings.devices.sensors.iter().enumerate().filter(|(at, _)| *at > 1 || first).map(|(_, (_, key))| key);
        let keys: Vec<&str> = icons.chain(&self.settings.sensors).map(String::as_str).collect();
        sensors::set_picked(&keys);
        sensors::set_in_popup(&self.settings.sensors);
    }

    /// As escolhas de um ícone mudaram: relê todas e põe na bandeja só os que têm de estar lá.
    pub fn refresh_icons(&mut self) {
        self.load_devices();
        self.sync_icons();
    }

    /// Deixa na bandeja os ícones extras que as opções pedem, e só eles.
    fn sync_icons(&mut self) {
        // A instância de teste não põe ícone na área de notificação.
        if window::OFFSCREEN.load(Ordering::Relaxed) {
            return;
        }
        let wanted = trayicons::wanted(self);
        self.extra.retain_mut(|extra| {
            let stays = wanted.contains(&extra.slot);
            if !stays {
                extra.tray.remove();
            }
            stays
        });
        for slot in wanted {
            if self.extra.iter().any(|extra| extra.slot == slot) {
                continue;
            }
            let index = slot.def().extra.unwrap_or(0);
            let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
            let name = self.settings.devices.outside.iter().find(|source| source.id == slot.id).map_or(tray::EXTRA_NAMES[index], |source| source.name.as_str());
            let tray = Tray::extra(self.hwnd, icon::extra(index, size, 0, 0).unwrap_or_default(), slot.number(&self.store), name, self.option(tray::HINT_KEY, true));
            tray.add();
            self.extra.push(Extra { slot, tray, shown: (0, 0, 0) });
        }
    }

    /// Os das fontes externas são refeitos na próxima leitura.
    pub fn redraw_outside(&mut self) {
        self.extra.iter_mut().filter(|extra| extra.slot.def().extra == Some(tray::OUTSIDE)).for_each(|extra| extra.shown = (0, 0, 0));
    }

    /// O ícone é refeito na próxima leitura.
    pub fn redraw_icon(&mut self, slot: &Slot) {
        match self.extra.iter_mut().find(|extra| extra.slot == *slot) {
            Some(extra) => extra.shown = (0, 0, 0),
            None if slot.def().extra.is_none() => self.icon.invalidate(),
            None => {}
        }
    }

    /// O que o ícone de memória mostra agora (estilo de `MEM_STYLES`) e a dica:
    /// a RAM em uso e a SWAP (memória confirmada, RAM + arquivo de paginação).
    fn memory_icon(&self, size: i32) -> (ExtraDraw, String) {
        let m = &self.metrics;
        let (ram, swap) = (m.ram_percent(), m.swap_percent());
        let inner = icon::disk_inner(size);
        let level = |percent: f32| icon::percent_level(percent, inner);
        let style = self.store.number(MEM_STYLE_KEY, 0) as usize;
        let draw = match style {
            1 | 2 => {
                let columns = icon::net_columns(size);
                let line = |history: &metrics::History| history.tail(columns).map(|v| v / 100.0).collect::<Vec<f32>>();
                ExtraDraw::Graph(line(&m.ram_hist), if style == 1 { line(&m.swap_hist) } else { Vec::new() }, true)
            }
            3 => ExtraDraw::Bars(level(ram), level(swap)),
            4 => ExtraDraw::Text(format!("{ram:.0}%"), format!("{swap:.0}%")),
            5 => {
                let leds = icon::net_led_count(size);
                ExtraDraw::Leds(icon::percent_level(ram, leds), icon::percent_level(swap, leds))
            }
            _ => ExtraDraw::Bars(level(ram), usize::MAX),
        };
        let tip = format!(
            "Memória — RAM {ram:.0} % ({} de {}) · SWAP {swap:.0} % ({} de {})",
            perf::bytes(m.mem_used as f64),
            perf::bytes(m.mem_total as f64),
            perf::bytes(m.commit_used as f64),
            perf::bytes(m.commit_total as f64)
        );
        (draw, tip)
    }

    /// O estilo do ícone principal (`CPU_STYLES`). Quem ainda tem só a opção
    /// antiga (`tray.cpu_cores`) fica com o histórico ou com as barras.
    pub fn cpu_style(&self) -> usize {
        match self.store.get(CPU_STYLE_KEY).and_then(|v| v.parse::<usize>().ok()) {
            Some(style) if style < CPU_STYLES.len() => style,
            _ => usize::from(self.store.flag(CPU_ICON_KEY, false)),
        }
    }

    /// O ícone principal, se a imagem mudou, no estilo escolhido: o histórico
    /// do uso total, uma barra por processador ou, como o ícone de GPU, uso e
    /// memória em gráfico, em barras ou em números.
    fn cpu_icon(&mut self, size: i32) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
        let m = &self.metrics;
        let style = self.cpu_style();
        let theme = self.store.number(CPU_COLORS_KEY, 0) as usize;
        match style {
            // Com um tema, o histórico fica todo na primeira cor dele.
            0 => {
                let color = (theme > 0).then(|| icon::theme_colors(icon::CPU_COLORS, theme)[0]);
                return self.icon.render(size, &m.cpu_hist, color);
            }
            1 => return self.icon.render_cores(size, &m.core_usage),
            _ => {}
        }
        let (usage, memory) = (m.cpu, m.ram_percent());
        let leds = icon::net_led_count(size);
        let inner = icon::disk_inner(size);
        let level = |percent: f32| icon::percent_level(percent, inner);
        let draw = match style {
            2 => {
                let columns = icon::net_columns(size);
                let line = |history: &metrics::History| history.tail(columns).map(|v| v / 100.0).collect::<Vec<f32>>();
                ExtraDraw::Graph(line(&m.cpu_hist), line(&m.ram_hist), true)
            }
            3 => ExtraDraw::Bars(level(usage), level(memory)),
            4 => ExtraDraw::Bars(level(usage), usize::MAX),
            6 => ExtraDraw::Leds(icon::percent_level(usage, leds), icon::percent_level(memory, leds)),
            _ => ExtraDraw::Text(format!("{usage:.0}%"), format!("{memory:.0}%")),
        };
        // O estilo entra na chave: barras e números podem dar os mesmos valores.
        let (key_size, first, second) = draw.key(size);
        let key = (key_size | (style as i32) << 16, first, second);
        if key == self.icon.last_key {
            return None;
        }
        let colors = icon::theme_colors(icon::CPU_COLORS, theme);
        let icon = match &draw {
            ExtraDraw::Graph(usage, memory, _) => icon::usage_graph(size, usage, Some(memory.as_slice()), colors),
            ExtraDraw::Bars(usage, memory) => icon::usage_bars(size, *usage, *memory, colors),
            ExtraDraw::Text(top, bottom) => icon::net_text(size, top, bottom, colors),
            ExtraDraw::Leds(usage, memory) => icon::net_leds(size, *usage, *memory, colors),
            _ => None,
        }?;
        // Os outros estilos têm cache próprio: ao voltar a eles, desenham de novo.
        self.icon.invalidate();
        self.icon.last_key = key;
        Some(icon)
    }

    pub fn option(&self, key: &str, default: bool) -> bool {
        self.store.flag(key, default)
    }

    /// Muda uma opção liga/desliga e grava na hora.
    pub fn set_option(&mut self, key: &str, value: bool) {
        self.store.set(key, value as u8);
        self.store.save();
    }

    /// Grava as preferências do popup e da janela.
    pub fn save_settings(&mut self) {
        self.settings.save(&mut self.store);
        self.view.save(&mut self.store);
        self.store.save();
    }

    /// Executa uma escolha do menu de configurações do popup.
    fn popup_command(&mut self, command: usize) {
        match command {
            c if (CMD_LINE..CMD_LINE + LINES.len()).contains(&c) => self.settings.toggle(LINES[c - CMD_LINE].line),
            c if (CMD_TOP..=CMD_TOP + MAX_TOP as usize).contains(&c) => self.settings.top = (c - CMD_TOP) as u8,
            c if (CMD_RANK..CMD_RANK + RANKS.len()).contains(&c) => self.settings.rank = RANKS[c - CMD_RANK].0,
            c if c == CMD_THEME => self.settings.theme = Theme::Dark,
            c if c == CMD_THEME + 1 => self.settings.theme = Theme::Light,
            c if c == CMD_MODE => self.settings.mode = Mode::AutoHide,
            c if c == CMD_MODE + 1 => self.settings.mode = Mode::OnTop,
            c if c == CMD_MODE + 2 => self.settings.mode = Mode::OnBottom,
            c if c == CMD_SIDE => self.settings.side = Side::Right,
            c if c == CMD_SIDE + 1 => self.settings.side = Side::Left,
            c if c >= CMD_SENSOR && c - CMD_SENSOR < self.settings.sensors.len() => drop(self.settings.sensors.remove(c - CMD_SENSOR)),
            _ => return,
        }
        self.apply_popup_settings();
    }

    /// Grava as preferências do popup e põe em prática na hora.
    fn apply_popup_settings(&mut self) {
        // Só as chaves do popup mudam aqui; as da janela ficam como estavam.
        self.settings.save(&mut self.store);
        self.store.save();
        self.load_devices();

        self.popup.apply(&self.settings);
        self.metrics.rank = self.settings.rank;
        self.metrics.rank_now();
        if self.popup.visible() {
            self.want_ranked();
            // Mostrar de novo acerta tamanho, posição e ordem entre as janelas.
            self.popup.show(self.icon_rect, &self.metrics, &self.settings);
            self.watch_hover(!self.settings.always_visible());
        } else if self.settings.always_visible() {
            self.show_popup();
        }
    }

    fn hide_popup(&mut self) {
        self.popup.hide();
        self.pinned = false;
        self.dwell = 0;
        self.watch_hover(false);
    }

    /// Liga ou desliga o timer rápido que acompanha a posição do mouse.
    /// Ele só roda enquanto há um hover em andamento ou o popup está aberto.
    fn watch_hover(&mut self, on: bool) {
        if on == self.hover_timer {
            return;
        }
        self.hover_timer = on;
        unsafe {
            if on {
                SetTimer(Some(self.hwnd), TIMER_HOVER, HOVER_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_HOVER);
            }
        }
    }

    /// O mouse passou pelo ícone: começa a contar a permanência.
    fn mouse_over_icon(&mut self) {
        if self.option(tray::HOVER_KEY, true) && !self.popup.visible() && !self.menu_open && !self.hover_timer {
            // Linha de base já agora: quando o popup abrir, instantes depois,
            // o consumo por processo já terá um intervalo para ser calculado.
            self.want_ranked();
            self.metrics.sample_detail();
            self.icon_rect = self.tray.rect();
            self.watch_hover(true);
        }
    }

    fn hover_tick(&mut self) {
        let p = cursor();
        let icon_rect = self.icon_rect;
        let on_icon = match icon_rect {
            Some(r) => contains(&r, p),
            None => self.shell_hover,
        };

        if self.popup.visible() {
            let held = self.pinned || self.settings_open || self.grace > 0 || self.settings.always_visible();
            self.grace = self.grace.saturating_sub(1);
            if held || on_icon || contains(&self.popup.rect(), p) {
                self.away = 0;
            } else {
                self.away += 1;
                if self.away >= if self.settings.side == Side::Left { FAR_LEAVE_TICKS } else { LEAVE_TICKS } {
                    self.hide_popup();
                }
            }
        } else if on_icon && icon_rect.is_some() {
            // Só abre depois de o mouse ficar um instante no ícone, para não
            // piscar quando ele apenas cruza a barra de tarefas.
            self.dwell += 1;
            if self.dwell >= DWELL_TICKS {
                self.dwell = 0;
                self.show_popup();
            }
        } else {
            self.dwell = 0;
            self.watch_hover(false);
        }
    }
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

/// Muda o intervalo de atualização (0 = pausada: o timer para).
/// A opção de desenhar pela GPU mudou: tudo o que o programa desenha solta o
/// alvo e a fábrica do Direct2D e é repintado já, pela placa ou pela CPU
/// conforme a escolha. Sem isso, a troca só valia quando cada área fosse
/// pintada de novo (a faixa de filtros, o painel e a mira quase nunca são),
/// e na prática só depois de reiniciar o programa.
pub fn drawing_changed() {
    use windows::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::EnumThreadWindows;
    with_app(|app| app.popup.release());
    window::release_drawing();
    procgraphs::release();
    extern "system" fn redraw(hwnd: HWND, _: LPARAM) -> windows::core::BOOL {
        unsafe {
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
        }
        true.into()
    }
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(redraw), LPARAM(0));
    }
}

/// A atualização está pausada.
pub static PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_speed(ms: u32) {
    PAUSED.store(ms == 0, Ordering::Relaxed);
    let Some(hwnd) = with_app(|app| app.hwnd) else { return };
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_SAMPLE);
        if ms > 0 {
            let ms = ms.clamp(250, 10_000);
            perf::set_interval(ms);
            // Timer coalescível: o sistema pode alinhar nosso despertar ao de
            // outros processos em vez de acordar a CPU só para nós.
            SetCoalescableTimer(Some(hwnd), TIMER_SAMPLE, ms, None, ms / 5);
        }
    }
}

/// Põe ou tira da bandeja o ícone de atividade de disco. A instância de teste
/// não mexe na bandeja.
/// Por que a medição de rede por processo não está rodando ("" = sem erro).
static NET_ERROR: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Liga ou desliga a medição de rede por processo (sessão ETW; precisa de
/// administrador). A instância de teste só liga com EXPLOREYOURSYSTEM_ETW, para não
/// derrubar a sessão da instância de verdade.
pub fn set_net_per_process(on: bool) {
    let result = if !on {
        etwnet::stop();
        Ok(())
    } else if window::OFFSCREEN.load(Ordering::Relaxed) && std::env::var_os("EXPLOREYOURSYSTEM_ETW").is_none() {
        Err("não é ligada na instância de teste.".to_string())
    } else {
        etwnet::start()
    };
    if let Ok(mut error) = NET_ERROR.lock() {
        *error = result.err().unwrap_or_default();
    }
}

/// O estado da medição de rede por processo, em uma frase.
pub fn net_per_process_state() -> String {
    if etwnet::running() {
        return format!("medindo ({} eventos lidos).", perf::thousands(etwnet::events()));
    }
    match NET_ERROR.lock() {
        // A frase do módulo começa repetindo o assunto: fica só o motivo.
        Ok(error) if !error.is_empty() => {
            let reason = error.strip_prefix("Não foi possível iniciar a medição de rede por processo: ").unwrap_or(&error);
            format!("não iniciou: {reason}")
        }
        _ => "desligada.".to_string(),
    }
}

/// Liga ou desliga o atalho global Ctrl+Alt+Insert, que abre a janela.
/// Devolve `false` se o atalho já pertence a outro programa.
pub fn set_hotkey(on: bool) -> bool {
    let Some(hwnd) = with_app(|app| app.hwnd) else { return false };
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_SHOW);
        !on || RegisterHotKey(Some(hwnd), HOTKEY_SHOW, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_INSERT.0 as u32).is_ok()
    }
}

fn contains(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            match wparam.0 {
                TIMER_SAMPLE => {
                    let held = window::held();
                    if let Some(Some(sync)) = with_app(|app| app.tick_held(held)) {
                        window::apply(sync);
                    }
                    if !held {
                        window::tick();
                    }
                    discovered::save(false);
                    with_app(|app| app.metrics.sensors.keep_known(false));
                    details::refresh();
                    options::tick();
                    limits::tick();
                    keeplist::refresh();
                    outsidebox::refresh();
                    firmware::offer();
                }
                TIMER_HOVER => {
                    with_app(App::hover_tick);
                }
                _ => {}
            }
            LRESULT(0)
        }
        // "Exibir" também por mensagem (o menu do ícone usa o retorno do próprio menu).
        WM_COMMAND if wparam.0 == CMD_OPEN && lparam.0 == 0 => {
            window::open();
            LRESULT(0)
        }
        WM_COPYDATA => openfiles::shell::received(lparam),
        WM_COMMAND if wparam.0 == openfiles::who::COMMAND && lparam.0 == 0 => {
            openfiles::who::open_waiting();
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_SHOW {
                window::open();
            }
            LRESULT(0)
        }
        WM_TRAY => {
            on_tray(hwnd, wparam, lparam);
            LRESULT(0)
        }
        // Resolução ou escala mudaram: o tamanho do ícone pode ter mudado junto.
        WM_DISPLAYCHANGE => {
            let (width, height) = (lparam.0 & 0xFFFF, (lparam.0 >> 16) & 0xFFFF);
            with_app(|app| {
                app.icon.invalidate();
                app.metrics.note_system(format!("Resolução da tela alterada para {width} × {height}"));
            });
            LRESULT(0)
        }
        // O tema, a cor de destaque ou o papel de parede podem ter mudado a
        // cor da barra de tarefas.
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            with_app(|app| app.backdrop.hurry());
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // Eventos do sistema para o Histórico. Não custam nada: o Windows avisa.
        0x0218 => {
            // WM_POWERBROADCAST
            if let Some(text) = journal::power(wparam.0) {
                with_app(|app| app.metrics.note_system(text));
            }
            LRESULT(1)
        }
        0x02B1 => {
            // WM_WTSSESSION_CHANGE
            let text = match wparam.0 {
                1 => "Sessão conectada ao console",
                2 => "Sessão desconectada do console",
                3 => "Sessão conectada por área de trabalho remota",
                4 => "Sessão remota desconectada",
                5 => "Logon de usuário",
                6 => "Logoff de usuário",
                7 => "Estação de trabalho bloqueada",
                8 => "Estação de trabalho desbloqueada",
                _ => "",
            };
            if !text.is_empty() {
                with_app(|app| app.metrics.note_system(format!("{text} (sessão {})", lparam.0)));
            }
            LRESULT(0)
        }
        0x0219 => {
            // WM_DEVICECHANGE: unidades que chegam e saem (pendrive, disco, imagem montada).
            let arrival = wparam.0 == 0x8000;
            if (arrival || wparam.0 == 0x8004) && lparam.0 != 0 {
                // SAFETY: nestes dois avisos, lparam aponta para um DEV_BROADCAST_HDR;
                // se o tipo for 2 (volume), a máscara de unidades vem no 4º campo.
                let fields = unsafe { std::slice::from_raw_parts(lparam.0 as *const u32, 4) };
                if fields[0] >= 16 && fields[1] == 2 {
                    let letters: String = (0..26u8).filter(|bit| fields[3] >> bit & 1 == 1).map(|bit| format!("{}: ", (b'A' + bit) as char)).collect();
                    with_app(|app| app.metrics.note_system(format!("Unidade {}{}", letters, if arrival { "conectada" } else { "removida" })));
                    filewatch::refresh();
                }
                // SAFETY: o mesmo aviso; quem lê confere o tipo e o tamanho.
                if let Some((name, detail)) = unsafe { journal::device(lparam.0 as *const u32) } {
                    with_app(|app| app.metrics.note_device(if arrival { "Dispositivo conectado" } else { "Dispositivo removido" }, name, detail));
                }
            }
            // O Windows pergunta se pode retirar um disco que acompanhamos (tipo 6).
            if matches!(wparam.0, 0x8001 | 0x8003) && lparam.0 != 0 {
                // SAFETY: nestes avisos o começo é sempre o mesmo, e o tipo diz o resto.
                let about = unsafe { &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::DEV_BROADCAST_HANDLE) };
                if about.dbch_devicetype == 6 {
                    filewatch::leave(about.dbch_handle.0 as isize);
                }
            }
            // Desistiram de retirar: volta a acompanhar.
            if wparam.0 == 0x8002 {
                filewatch::refresh();
            }
            LRESULT(1)
        }
        0x001E => {
            // WM_TIMECHANGE
            with_app(|app| app.metrics.note_system("Hora do sistema alterada".to_string()));
            LRESULT(0)
        }
        // O Windows está desligando ou a sessão vai terminar: depois desta
        // mensagem o processo é cortado. Sai como se fosse pelo menu.
        WM_ENDSESSION if wparam.0 != 0 => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // Sair com janelas abertas: elas fecham primeiro, por conta própria
            // (guardam larguras e preferências e soltam os seus recursos de
            // desenho). Fora do empréstimo: cada uma mexe no estado ao fechar.
            details::close_all();
            if let Some(Some(window)) = with_app(|app| app.window.as_ref().map(|w| w.hwnd)) {
                unsafe {
                    let _ = DestroyWindow(window);
                }
            }
            with_app(|app| {
                app.popup.hide();
                app.tray.remove();
                app.extra.drain(..).for_each(|mut extra| extra.tray.remove());
            });
            // A sessão de rede por processo não pode sobreviver ao programa.
            etwnet::stop();
            etwcpu::stop();
            etwdpc::stop();
            etwproc::stop();
            frames::stop();
            windowlist::show_hidden_windows();
            filewatch::set_enabled(false);
            discovered::save(true);
            usage::set_enabled(false);
            with_app(|app| app.metrics.sensors.keep_known(true));
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // O Explorer reiniciou e esqueceu todos os ícones: registra de novo.
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            with_app(|app| {
                app.tray.add();
                app.extra.iter().for_each(|extra| extra.tray.add());
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Eventos do ícone. Com NOTIFYICON_VERSION_4, o evento vem na palavra baixa
/// de `lparam` e as coordenadas de tela em `wparam`.
fn on_tray(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
    let event = (lparam.0 as u32) & 0xFFFF;
    // Os ícones extras só abrem a janela e o menu; o popup é do ícone principal.
    let id = ((lparam.0 as u32) >> 16) & 0xFFFF;
    if id >= tray::EXTRA_ID {
        let slot = with_app(|app| app.extra.iter().find(|extra| extra.tray.id() == id).map(|extra| extra.slot.clone())).flatten();
        match event {
            // O que os ícones de sensores mostram está na página deles.
            NIN_SELECT | NIN_KEYSELECT if slot.as_ref().is_some_and(|slot| matches!(slot.def().extra, Some(tray::HEAT | tray::OUTSIDE))) => window::open_page(sections::SENSORS),
            NIN_SELECT | NIN_KEYSELECT => window::open(),
            WM_CONTEXTMENU => show_menu(hwnd, (wparam.0 & 0xFFFF) as i16 as i32, ((wparam.0 >> 16) & 0xFFFF) as i16 as i32, slot),
            _ => {}
        }
        return;
    }
    match event {
        // O shell já esperou o tempo de hover dele: abre direto.
        NIN_POPUPOPEN => {
            with_app(|app| {
                app.shell_hover = true;
                if app.option(tray::HOVER_KEY, true) {
                    app.show_popup();
                }
            });
        }
        NIN_POPUPCLOSE => {
            with_app(|app| app.shell_hover = false);
        }
        // Caminho próprio de hover, que não depende do aviso do shell.
        WM_MOUSEMOVE => {
            with_app(App::mouse_over_icon);
        }
        // Clique num aviso dos sensores.
        NIN_BALLOONUSERCLICK => window::open_page(sections::SENSORS),
        // Clique (ou Enter, pelo teclado) abre a janela de processos.
        NIN_SELECT | NIN_KEYSELECT => window::open(),
        WM_CONTEXTMENU => {
            let x = (wparam.0 & 0xFFFF) as i16 as i32;
            let y = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            show_menu(hwnd, x, y, None);
        }
        _ => {}
    }
}

/// Um sensor escolhido num ícone, na dica dele: "Placa-mãe, Entrada 1: 3,3 V".
fn sensor_line(sensor: &metrics::Picked) -> String {
    // O que já diz o dispositivo vai sozinho.
    let device = sensor.title.split(" — ").next().unwrap_or("");
    let name = if device.is_empty() || device == sensor.name { sensor.name.clone() } else { format!("{device}, {}", sensor.name) };
    format!("{name}: {}", sensor.text())
}

/// O desenho de um ícone extra: duas barras, um gráfico do histórico
/// (recebido, enviado, área cheia?) ou duas linhas de números.
enum ExtraDraw {
    Bars(usize, usize),
    Graph(Vec<f32>, Vec<f32>, bool),
    Text(String, String),
    /// Linhas acesas em cada monitor (recebido, enviado).
    Lights(usize, usize),
    /// Luzes acesas em cada coluna (recebido, enviado).
    Leds(usize, usize),
    /// O céu (e se é dia) e o número embaixo dele.
    Weather(Option<outside::weather::Sky>, bool, String),
}

impl ExtraDraw {
    /// Uma assinatura do desenho: o ícone só é refeito quando ela muda.
    fn key(&self, size: i32) -> (i32, usize, usize) {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        match self {
            ExtraDraw::Bars(first, second) => (size, *first, *second),
            ExtraDraw::Lights(down, up) => (size, 1 << 20 | *down, *up),
            ExtraDraw::Leds(down, up) => (size, 1 << 21 | *down, *up),
            ExtraDraw::Graph(down, up, area) => {
                // Em pixels: frações que caem no mesmo ponto dão o mesmo desenho.
                let inner = icon::net_columns(size) as f32;
                for value in down.iter().chain(up) {
                    ((value * inner).round() as u32, *value > 0.0).hash(&mut hasher);
                }
                (size, hasher.finish() as usize, usize::MAX - 1 - *area as usize)
            }
            ExtraDraw::Text(top, bottom) => {
                (top, bottom).hash(&mut hasher);
                (size, hasher.finish() as usize, usize::MAX)
            }
            ExtraDraw::Weather(sky, day, text) => {
                (sky, day, text).hash(&mut hasher);
                (size, hasher.finish() as usize, usize::MAX - 3)
            }
        }
    }
}

/// O arquivo em que o histórico é gravado, ao lado das configurações (`history.log`).
pub const HISTORY_LOG: &str = "history.log";

/// Onde o histórico é gravado em disco (se há pasta de configurações).
pub fn history_log_path() -> Option<std::path::PathBuf> {
    with_app(|app| app.store.dir()).flatten().map(|dir| dir.join(HISTORY_LOG))
}

/// Onde as leituras dos sensores são gravadas (se há pasta de configurações).
pub fn sensors_log_path() -> Option<std::path::PathBuf> {
    with_app(|app| app.store.dir()).flatten().map(|dir| dir.join(sensors::LOG_FILE))
}

/// O submenu com o fundo dos ícones.
unsafe fn append_back_menu(menu: HMENU) {
    let Some(back) = with_app(|app| app.back) else { return };
    unsafe {
        let Ok(sub) = CreatePopupMenu() else { return };
        for (index, text) in backdrop::MODES.iter().enumerate() {
            let flags = if index == back.mode { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(sub, flags, CMD_BACK + index, PCWSTR(localized(text).as_ptr()));
        }
        let _ = AppendMenuW(sub, MF_SEPARATOR, 0, None);
        let flags = if back.boxed_numbers() { MF_STRING | MF_CHECKED } else { MF_STRING };
        let _ = AppendMenuW(sub, flags, CMD_BACK_NUMBERS, PCWSTR(localized("Borda também nos números").as_ptr()));
        let _ = AppendMenuW(sub, MF_STRING, CMD_BACK_OPTIONS, PCWSTR(localized("Cor, borda, contraste e prévia…").as_ptr()));
        let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Fundo e borda dos ícones").as_ptr()));
    }
}

/// O submenu com as duas opacidades, a dos ícones e a do popup: o mesmo no
/// menu do ícone e no do popup.
unsafe fn append_opacity_menu(menu: HMENU) {
    let Some((icons, popup)) = with_app(|app| (app.back.opacity, app.settings.opacity())) else { return };
    unsafe {
        let Ok(sub) = CreatePopupMenu() else { return };
        for (title, first, least, now) in [("Ícones da bandeja", CMD_ICON_OPACITY, 0, icons), ("Popup", CMD_POPUP_OPACITY, MIN_OPACITY, popup)] {
            let Ok(levels) = CreatePopupMenu() else { continue };
            // O valor de agora aparece mesmo se veio da barra das Opções.
            let mut list: Vec<u32> = backdrop::OPACITIES.into_iter().filter(|percent| *percent >= least).chain([now]).collect();
            list.sort_unstable_by(|a, b| b.cmp(a));
            list.dedup();
            for percent in list {
                let flags = if percent == now { MF_STRING | MF_CHECKED } else { MF_STRING };
                let _ = AppendMenuW(levels, flags, first + percent as usize, PCWSTR(localized(&options::percent_text(percent)).as_ptr()));
            }
            let _ = AppendMenuW(sub, MF_POPUP, levels.0 as usize, PCWSTR(localized(title).as_ptr()));
        }
        let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Opacidade").as_ptr()));
    }
}

/// Cumpre um comando de `append_opacity_menu`; `false` se não é dele.
fn opacity_command(command: usize) -> bool {
    match command {
        c if (CMD_ICON_OPACITY..=CMD_ICON_OPACITY + 100).contains(&c) => {
            if let Some(back) = with_app(|app| app.back) {
                set_back(backdrop::Choice { opacity: (c - CMD_ICON_OPACITY) as u32, ..back });
            }
        }
        c if (CMD_POPUP_OPACITY..=CMD_POPUP_OPACITY + 100).contains(&c) => {
            with_app(|app| {
                app.settings.set_opacity((c - CMD_POPUP_OPACITY) as u32);
                app.apply_popup_settings();
            });
        }
        _ => return false,
    }
    true
}

/// Grava o fundo dos ícones e o põe em uso.
pub fn set_back(back: backdrop::Choice) {
    with_app(|app| {
        if back != app.back {
            back.save(&mut app.store);
            app.back = back;
            app.backdrop.hurry();
            app.restyle_icons();
        }
    });
}

/// Menu do botão direito; `clicked`: o ícone extra em que se clicou.
///
/// `TrackPopupMenu` roda um laço de mensagens próprio, então o estado não pode
/// ficar emprestado durante a chamada: os timers continuam chegando.
fn show_menu(hwnd: HWND, x: i32, y: i32, clicked: Option<Slot>) {
    with_app(|app| {
        app.hide_popup();
        app.menu_open = true;
    });
    // As escolhas de cada ícone, lidas antes: o menu roda sem o estado emprestado.
    let states = trayicons::states();
    let mut actions = Vec::new();
    let command = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        if let Some(clicked) = &clicked {
            trayicons::append_own(menu, clicked, &states, &mut actions);
        }
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN, PCWSTR(localized("Abrir processos").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPTIONS, PCWSTR(localized("Opções…").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, CMD_TRAY_OPTIONS, PCWSTR(localized("Opções da bandeja…").as_ptr()));
        trayicons::append_menus(menu, &states, &mut actions);
        append_back_menu(menu);
        append_opacity_menu(menu);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        for (i, (key, label)) in tray::HINTS.iter().enumerate() {
            branch::check(menu, CMD_HINT + i, label, with_app(|app| app.option(key, true)).unwrap_or(true));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, PCWSTR(localized("Sair").as_ptr()));
        // Sem isto o menu não fecha ao clicar fora dele.
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, x, y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        command.0 as usize
    };
    with_app(|app| {
        app.menu_open = false;
        // O menu do ícone escondeu o popup; nos modos "sempre visível" ele volta.
        if app.settings.always_visible() {
            app.show_popup();
        }
    });
    match command {
        CMD_OPEN => window::open(),
        CMD_OPTIONS => options::open(),
        CMD_TRAY_OPTIONS => options::open_page(options::PAGE_TRAY),
        CMD_EXIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        CMD_BACK_NUMBERS => {
            if let Some(back) = with_app(|app| app.back) {
                set_back(back.toggle_numbers());
            }
        }
        CMD_BACK_OPTIONS => options::open_page(options::PAGE_LOOKS),
        c if (CMD_HINT..CMD_HINT + tray::HINTS.len()).contains(&c) => {
            with_app(|app| {
                let on = app.option(tray::HINTS[c - CMD_HINT].0, true);
                app.set_hint(c - CMD_HINT, !on);
            });
        }
        c if (CMD_BACK..CMD_BACK + backdrop::MODES.len()).contains(&c) => {
            if let Some(back) = with_app(|app| app.back) {
                set_back(backdrop::Choice { mode: c - CMD_BACK, ..back });
            }
        }
        c => {
            if !opacity_command(c) {
                trayicons::run(hwnd, c, &actions);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Menu de configurações do popup, aberto pelo link "Configurações" (ou pelo
/// botão direito) na posição do cursor.
///
/// Como todo menu, roda um laço de mensagens próprio: o estado só é emprestado
/// antes, para copiar as preferências, e depois, para aplicar a escolha.
pub fn popup_menu() {
    let Some((owner, s, chosen, addresses)) = with_app(|app| {
        app.settings_open = true;
        let name = |key: &String| match app.metrics.sensors.find(key) {
            Some(probe) if probe.device_short().is_empty() => probe.label(),
            Some(probe) => format!("{} ({})", probe.label(), probe.device_short()),
            None => format!("{} (não encontrado agora)", sensors::absent_label(key)),
        };
        let chosen: Vec<String> = app.settings.sensors.iter().map(name).collect();
        (app.hwnd, app.settings.clone(), chosen, app.metrics.address_choices())
    }) else {
        return;
    };

    let command = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let item = |menu: HMENU, id: usize, label: &str, checked: bool| {
            let flags = if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, id, PCWSTR(localized(label).as_ptr()));
        };
        let separator = |menu: HMENU| {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        };
        let line = |menu: HMENU, line: Line| {
            let def = &LINES[line as usize];
            item(menu, CMD_LINE + line as usize, def.label, s.shows(line));
        };
        // Submenu de escolha única: `labels` em ordem, a partir do comando `first`.
        let choice = |title: &str, first: usize, labels: &[String], current: usize| {
            let Ok(sub) = CreatePopupMenu() else { return };
            for (i, label) in labels.iter().enumerate() {
                item(sub, first + i, label, false);
            }
            let last = first + labels.len() - 1;
            let _ = CheckMenuRadioItem(sub, first as u32, last as u32, (first + current) as u32, MF_BYCOMMAND.0);
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized(title).as_ptr()));
        };

        line(menu, Line::Uptime);
        line(menu, Line::Idle);
        separator(menu);
        line(menu, Line::Frequency);
        line(menu, Line::Cpu);
        choice("Processos que mais usam", CMD_RANK, &RANKS.map(|(_, _, name)| name.to_string()), RANKS.iter().position(|(rank, ..)| *rank == s.rank).unwrap_or(0));
        choice("Quantos processos mostrar", CMD_TOP, &popup::counts(), s.top as usize);
        separator(menu);
        line(menu, Line::Memory);
        line(menu, Line::Swap);
        separator(menu);
        line(menu, Line::Disk);
        line(menu, Line::Gpu);
        line(menu, Line::Heat);
        // Com fontes cadastradas, também quais delas.
        if s.devices.outside.is_empty() {
            line(menu, Line::Outside);
        } else if let Ok(sub) = CreatePopupMenu() {
            item(sub, CMD_LINE + Line::Outside as usize, "Mostrar no popup", s.shows(Line::Outside));
            separator(sub);
            for (i, source) in s.devices.outside.iter().enumerate().take(MOST_SOURCES) {
                item(sub, CMD_SOURCE + i, &source.name, s.shows(Line::Outside) && source.popup);
            }
            let checked = if s.shows(Line::Outside) { MF_POPUP | MF_CHECKED } else { MF_POPUP };
            let _ = AppendMenuW(menu, checked, sub.0 as usize, PCWSTR(localized(LINES[Line::Outside as usize].label).as_ptr()));
        }
        line(menu, Line::Network);
        line(menu, Line::Address);
        line(menu, Line::Battery);
        line(menu, Line::BatteryTime);
        line(menu, Line::ChargeRate);
        separator(menu);
        // Os sensores com linha própria: um clique tira; a árvore com todos está nas Opções.
        if let Ok(sub) = CreatePopupMenu() {
            for (i, name) in chosen.iter().enumerate() {
                item(sub, CMD_SENSOR + i, name, true);
            }
            if !chosen.is_empty() {
                separator(sub);
            }
            item(sub, CMD_POPUP_OPTIONS, "Escolher sensores…", false);
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Sensores no popup").as_ptr()));
        }
        separator(menu);
        let themes = ["Escuro".to_string(), "Claro".to_string()];
        choice("Cor do tema", CMD_THEME, &themes, (s.theme == Theme::Light) as usize);
        append_opacity_menu(menu);
        let modes = ["Ocultar automaticamente".to_string(), "Sempre visível".to_string(), "Atrás das janelas".to_string()];
        let mode = match s.mode {
            Mode::AutoHide => 0,
            Mode::OnTop => 1,
            Mode::OnBottom => 2,
        };
        choice("Modo de exibição", CMD_MODE, &modes, mode);
        choice("Lado da tela", CMD_SIDE, &["Direito".to_string(), "Esquerdo".to_string()], (s.side == Side::Left) as usize);
        let names: Vec<String> = addresses.iter().map(|(name, ..)| name.clone()).collect();
        choice("Endereço mostrado", CMD_ADDRESS, &names, addresses.iter().position(|(_, _, now)| *now).unwrap_or(0));
        separator(menu);
        item(menu, CMD_POPUP_OPTIONS, "Opções do popup…", false);

        let p = cursor();
        // Sem isto o menu não fecha ao clicar fora dele.
        let _ = SetForegroundWindow(owner);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, owner, None);
        let _ = DestroyMenu(menu); // leva os submenus junto
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        command.0 as usize
    };

    with_app(|app| {
        app.settings_open = false;
        app.grace = GRACE_TICKS;
        app.popup_command(command);
    });
    if let Some((_, key, _)) = command.checked_sub(CMD_ADDRESS).and_then(|index| addresses.get(index)) {
        set_popup_address(key);
    }
    if let Some(source) = command.checked_sub(CMD_SOURCE).filter(|at| *at < MOST_SOURCES).and_then(|at| s.devices.outside.get(at)) {
        trayicons::set_popup(&source.id, !(source.popup && s.shows(Line::Outside)));
    }
    opacity_command(command);
    // Fora do empréstimo: a caixa de Opções lê o estado ao abrir.
    if command == CMD_POPUP_OPTIONS {
        options::open_page(options::PAGE_POPUP);
    }
}

/// Troca o endereço de rede mostrado no popup: grava e vale na hora.
pub fn set_popup_address(key: &str) {
    with_app(|app| {
        app.metrics.set_address(key);
        app.store.set(popup::ADDRESS_KEY, key);
        app.store.save();
        app.popup.paint(&app.metrics, &app.settings);
    });
}

/// Põe um sensor no popup, ou tira: grava e vale na hora.
pub fn toggle_popup_sensor(key: &str) {
    with_app(|app| {
        app.settings.toggle_sensor(key);
        app.apply_popup_settings();
    });
}

/// As preferências do popup como estão agora (para a caixa de Opções).
pub fn popup_settings() -> Option<PopupSettings> {
    with_app(|app| app.settings.clone())
}

/// Troca as preferências do popup (caixa de Opções): grava e vale na hora.
pub fn set_popup_settings(settings: PopupSettings) {
    with_app(|app| {
        app.settings = settings;
        app.apply_popup_settings();
    });
}
