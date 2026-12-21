//! O menu clássico da janela principal: Principal, Exibir, Utilitários do
//! sistema e Ajuda.

use std::io::Write;

use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::UI::Controls::Dialogs::{GetSaveFileNameW, OFN_HIDEREADONLY, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW};
use windows::Win32::UI::Controls::{HDM_GETITEMCOUNT, LVCF_TEXT, LVCOLUMNW, LVIF_TEXT, LVITEMW, LVM_GETCOLUMNW, LVM_GETITEMCOUNT, LVM_GETITEMTEXTW};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CheckMenuItem, CreateMenu, DestroyWindow, GetMenu, HMENU, MB_ICONINFORMATION, MF_UNCHECKED, PostMessageW, SW_SHOWNORMAL,
    SetMenu, WM_CLOSE,
};
use windows::core::PWSTR;

use super::*;

pub(super) const FIRST: usize = 3000;
pub(super) const LAST: usize = 3199;

const M_SAVE: usize = 3000;
const M_OPTIONS: usize = 3001;
const M_CLOSE: usize = 3002;
const M_EXIT: usize = 3003;
const M_LOCK: usize = 3010;
const M_SLEEP: usize = 3011;
const M_HIBERNATE: usize = 3012;
const M_LOGOFF: usize = 3013;
const M_RESTART: usize = 3014;
const M_SHUTDOWN: usize = 3015;
pub(super) const REFRESH: usize = 3020;
/// Mais o índice em `SPEEDS`.
const M_SPEED: usize = 3021;
const M_TOPMOST: usize = 3025;
const M_NAV_TABS: usize = 3026;
const M_NAV_TREE: usize = 3027;
const M_FILE_INFO: usize = 3028;
const M_STATUS_BAR: usize = 3029;
const M_STATUS_CORES: usize = 3030;
const M_MAXIMIZED: usize = 3031;
/// Mais o índice em `UTILITIES`.
const M_UTILITY: usize = 3040;
const M_TRIM: usize = 3070;
const M_TOOLS: usize = 3071;
const M_ABOUT: usize = 3080;

const SPEEDS: [(&str, u32); 4] = [("Rápida (0,5 s)", 500), ("Normal (1 s)", 1000), ("Lenta (2 s)", 2000), ("Pausada", 0)];

/// Atalhos para as ferramentas do próprio Windows: (nome, programa).
const UTILITIES: [(&str, &str); 14] = [
    ("Gerenciador de Tarefas", "taskmgr.exe"),
    ("Monitor de Recursos", "resmon.exe"),
    ("Monitor de Desempenho", "perfmon.msc"),
    ("Serviços", "services.msc"),
    ("Agendador de Tarefas", "taskschd.msc"),
    ("Visualizador de Eventos", "eventvwr.msc"),
    ("Gerenciamento do Computador", "compmgmt.msc"),
    ("Gerenciador de Dispositivos", "devmgmt.msc"),
    ("Gerenciamento de Disco", "diskmgmt.msc"),
    ("Editor do Registro", "regedit.exe"),
    ("Configuração do Sistema", "msconfig.exe"),
    ("Informações do Sistema", "msinfo32.exe"),
    ("Painel de Controle", "control.exe"),
    ("Prompt de Comando", "cmd.exe"),
];

/// Monta a barra de menus e a põe na janela.
pub(super) fn attach(hwnd: HWND) {
    unsafe {
        let Ok(bar) = CreateMenu() else { return };
        let item = |menu: HMENU, id: usize, text: &str| {
            let _ = AppendMenuW(menu, MF_STRING, id, PCWSTR(wide(text).as_ptr()));
        };
        let separator = |menu: HMENU| {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        };
        let sub = |parent: HMENU, text: &str, fill: &dyn Fn(HMENU)| {
            if let Ok(menu) = CreatePopupMenu() {
                fill(menu);
                let _ = AppendMenuW(parent, MF_POPUP, menu.0 as usize, PCWSTR(wide(text).as_ptr()));
            }
        };

        sub(bar, "&Principal", &|menu| {
            item(menu, M_SAVE, "&Salvar lista em arquivo…");
            item(menu, M_OPTIONS, "&Opções…");
            separator(menu);
            sub(menu, "&Desligar", &|menu| {
                item(menu, M_LOCK, "&Bloquear o computador");
                item(menu, M_SLEEP, "&Suspender");
                item(menu, M_HIBERNATE, "&Hibernar");
                separator(menu);
                item(menu, M_LOGOFF, "Fazer &logoff…");
                item(menu, M_RESTART, "&Reiniciar…");
                item(menu, M_SHUTDOWN, "&Desligar…");
            });
            separator(menu);
            item(menu, M_CLOSE, "&Fechar janela (fica na bandeja)");
            item(menu, M_EXIT, "Sai&r do Explore your System");
        });
        sub(bar, "&Exibir", &|menu| {
            item(menu, REFRESH, "&Atualizar agora\tF5");
            sub(menu, "&Velocidade de atualização", &|menu| {
                for (i, (name, _)) in SPEEDS.iter().enumerate() {
                    item(menu, M_SPEED + i, name);
                }
            });
            separator(menu);
            item(menu, M_NAV_TABS, "Navegar por a&bas");
            item(menu, M_NAV_TREE, "Navegar pela árvore &lateral");
            sub(menu, "Abas &visíveis", &|menu| {
                for section in crate::sections::NAVIGATION {
                    item(menu, tables::CMD_TAB + section, crate::sections::SECTIONS[section].title);
                }
            });
            separator(menu);
            item(menu, M_TOPMOST, "Manter a janela por &cima das outras");
            item(menu, M_MAXIMIZED, "Abrir &maximizada ao vir da bandeja");
            item(menu, M_FILE_INFO, "&Informações do arquivo selecionado");
            item(menu, M_STATUS_BAR, "&Barra de status");
            item(menu, M_STATUS_CORES, "&Núcleos na barra de status");
        });
        sub(bar, "&Utilitários do sistema", &|menu| {
            for (i, (name, _)) in UTILITIES.iter().enumerate() {
                item(menu, M_UTILITY + i, name);
            }
            separator(menu);
            item(menu, M_TRIM, "&Limpar a memória dos processos…");
            item(menu, M_TOOLS, "Configurar &ferramentas…");
        });
        sub(bar, "&Ajuda", &|menu| {
            item(menu, M_ABOUT, "&Sobre o Explore your System");
        });
        let _ = SetMenu(hwnd, Some(bar));
    }
}

/// Antes de o menu abrir: marca o que está valendo.
pub(super) fn sync(hwnd: HWND) {
    let Some((speed, topmost, tree, file_info, status_bar)) = with_app(|app| {
        (
            app.store.number("update.ms", 1000),
            app.option("window.topmost", false),
            app.window.as_ref().is_some_and(|w| w.view.nav_tree),
            app.option("window.fileinfo", false),
            app.option("window.statusbar", true),
        )
    }) else {
        return;
    };
    unsafe {
        let menu = GetMenu(hwnd);
        if menu.is_invalid() {
            return;
        }
        let current = SPEEDS.iter().position(|(_, ms)| *ms == speed).unwrap_or(1);
        let _ = CheckMenuRadioItem(menu, M_SPEED as u32, (M_SPEED + SPEEDS.len() - 1) as u32, (M_SPEED + current) as u32, MF_BYCOMMAND.0);
        let nav = if tree { M_NAV_TREE } else { M_NAV_TABS };
        let _ = CheckMenuRadioItem(menu, M_NAV_TABS as u32, M_NAV_TREE as u32, nav as u32, MF_BYCOMMAND.0);
        let _ = CheckMenuItem(menu, M_TOPMOST as u32, (MF_BYCOMMAND | if topmost { MF_CHECKED } else { MF_UNCHECKED }).0);
        let shown = tables::shown_tabs();
        for section in crate::sections::NAVIGATION {
            let state = if shown.contains(&section) { MF_CHECKED } else { MF_UNCHECKED };
            let _ = CheckMenuItem(menu, (tables::CMD_TAB + section) as u32, (MF_BYCOMMAND | state).0);
        }
        let _ = CheckMenuItem(menu, M_FILE_INFO as u32, (MF_BYCOMMAND | if file_info { MF_CHECKED } else { MF_UNCHECKED }).0);
        let _ = CheckMenuItem(menu, M_STATUS_BAR as u32, (MF_BYCOMMAND | if status_bar { MF_CHECKED } else { MF_UNCHECKED }).0);
        let maximized = with_app(|app| app.option(MAXIMIZED_KEY, false)).unwrap_or(false);
        let _ = CheckMenuItem(menu, M_MAXIMIZED as u32, (MF_BYCOMMAND | if maximized { MF_CHECKED } else { MF_UNCHECKED }).0);
        let status_cores = with_app(|app| app.option("window.statuscores", true)).unwrap_or(true);
        let _ = CheckMenuItem(menu, M_STATUS_CORES as u32, (MF_BYCOMMAND | if status_cores { MF_CHECKED } else { MF_UNCHECKED }).0);
    }
}

fn confirm(hwnd: HWND, text: &str) -> bool {
    unsafe { MessageBoxW(Some(hwnd), PCWSTR(wide(text).as_ptr()), w!("Explore your System"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

fn inform(hwnd: HWND, text: &str, warning: bool) {
    let icon = if warning { MB_ICONWARNING } else { MB_ICONINFORMATION };
    unsafe {
        MessageBoxW(Some(hwnd), PCWSTR(wide(text).as_ptr()), w!("Explore your System"), MB_OK | icon);
    }
}

/// Abre um programa do Windows pelo shell.
fn start(file: &str, parameters: &str) -> bool {
    let (file, parameters) = (wide(file), wide(parameters));
    let instance = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(file.as_ptr()), PCWSTR(parameters.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL) };
    instance.0 as usize > 32
}

pub(super) fn run(hwnd: HWND, command: usize) {
    match command {
        M_SAVE => save(hwnd),
        M_OPTIONS => crate::options::open(),
        M_CLOSE => unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        M_EXIT => {
            if let Some(main) = with_app(|app| app.hwnd) {
                unsafe {
                    let _ = DestroyWindow(main);
                }
            }
        }
        M_LOCK => unsafe {
            let _ = LockWorkStation();
        },
        M_SLEEP => unsafe {
            let _ = SetSuspendState(0, 0, 0);
        },
        M_HIBERNATE => unsafe {
            let _ = SetSuspendState(1, 0, 0);
        },
        M_LOGOFF | M_RESTART | M_SHUTDOWN => {
            let (question, arguments) = match command {
                M_LOGOFF => ("Fazer logoff agora?", "/l"),
                M_RESTART => ("Reiniciar o computador agora?", "/r /t 0"),
                _ => ("Desligar o computador agora?", "/s /t 0"),
            };
            let text = format!("{question}\n\nOs programas abertos serão fechados; o que não foi salvo pode se perder.");
            if confirm(hwnd, &text) && !start("shutdown.exe", arguments) {
                inform(hwnd, "O Windows não aceitou o pedido.", true);
            }
        }
        REFRESH => {
            // Na GPU, F5 relê também o que é fixo (drivers, Direct3D, monitores).
            if with_app(|app| app.window.as_ref().map(|w| w.view.page)).flatten() == Some(crate::sections::GPU) {
                crate::gpu::invalidate();
            }
            // Vale também com a atualização pausada.
            if let Some(Some(sync)) = with_app(crate::App::tick) {
                apply(sync);
            }
            tables::reload();
        }
        c if (M_SPEED..M_SPEED + SPEEDS.len()).contains(&c) => {
            let speed = SPEEDS[c - M_SPEED].1;
            with_app(|app| {
                app.store.set("update.ms", speed);
                app.store.save();
            });
            crate::set_speed(speed);
        }
        M_TOPMOST => {
            let on = with_app(|app| !app.option("window.topmost", false)).unwrap_or(false);
            with_app(|app| app.set_option("window.topmost", on));
            set_topmost(on);
        }
        // Só a preferência: vale da próxima vez que a janela vier da bandeja.
        M_MAXIMIZED => {
            with_app(|app| {
                let on = !app.option(MAXIMIZED_KEY, false);
                app.set_option(MAXIMIZED_KEY, on);
            });
        }
        M_NAV_TABS | M_NAV_TREE => set_navigation(command == M_NAV_TREE),
        M_FILE_INFO | M_STATUS_BAR | M_STATUS_CORES => {
            let (key, default) = match command {
                M_FILE_INFO => ("window.fileinfo", false),
                M_STATUS_BAR => ("window.statusbar", true),
                _ => ("window.statuscores", true),
            };
            with_app(|app| {
                let on = !app.option(key, default);
                app.set_option(key, on);
            });
            layout(hwnd);
            panel::update(hwnd);
        }
        c if (M_UTILITY..M_UTILITY + UTILITIES.len()).contains(&c) => {
            let (name, file) = UTILITIES[c - M_UTILITY];
            if !start(file, "") {
                inform(hwnd, &format!("Não foi possível abrir \"{name}\" ({file})."), true);
            }
        }
        M_TRIM => {
            let question = "Limpar a memória de todos os processos?\n\nO Windows tira da RAM as páginas que cada programa não está usando neste momento. Nada é fechado, mas os programas podem ficar um pouco lentos até recarregarem o que precisarem.";
            if confirm(hwnd, question) {
                let (done, freed) = trim_all();
                let megabytes = thousands(freed / (1 << 20));
                inform(hwnd, &format!("Memória limpa em {done} processos.\nRAM disponível a mais: {megabytes} MB."), false);
            }
        }
        M_TOOLS => crate::tools::open(Some(hwnd)),
        M_ABOUT => {
            let build = env!("EXPLOREYOURSYSTEM_BUILD");
            let build = if build.is_empty() { String::new() } else { format!(" ({build})") };
            let text = format!(
                "Explore your System {}{build}\n\nMonitor de sistema leve para a bandeja, escrito do zero em Rust + Win32. O design foi inspirado nos monitores de sistema clássicos do Windows.",
                env!("CARGO_PKG_VERSION")
            );
            inform(hwnd, &text, false);
        }
        _ => {}
    }
}

/// Limpa a memória de trabalho de todos os processos que deixarem. Devolve
/// quantos foram e quantos bytes de RAM ficaram disponíveis a mais.
fn trim_all() -> (usize, u64) {
    let available = || {
        let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let _ = unsafe { GlobalMemoryStatusEx(&mut status) };
        status.ullAvailPhys
    };
    let targets: Vec<(u32, i64)> =
        with_app(|app| app.metrics.procs.values().filter(|p| p.ended.is_none() && p.pid > 4).map(|p| (p.pid, p.create)).collect()).unwrap_or_default();
    let before = available();
    let done = targets.into_iter().filter(|(pid, create)| process::trim_memory(*pid, *create).is_ok()).count();
    (done, available().saturating_sub(before))
}

// --- Salvar lista em arquivo ------------------------------------------------------

/// O texto da lista: uma linha por item, colunas separadas por `separator`.
fn list_text(list: HWND, separator: char) -> String {
    let mut out = String::new();
    let mut buf = [0u16; 2048];
    unsafe {
        let header = HWND(send(list, LVM_GETHEADER, 0, 0) as *mut c_void);
        let columns = send(header, HDM_GETITEMCOUNT, 0, 0).max(0) as usize;
        let rows = send(list, LVM_GETITEMCOUNT, 0, 0).max(0) as usize;
        let cell = |text: &str, last: bool, out: &mut String| {
            // Aspas quando o texto traz o separador (como numa planilha).
            if text.contains(separator) || text.contains('"') {
                out.push('"');
                out.push_str(&text.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(text);
            }
            if last {
                out.push_str("\r\n");
            } else {
                out.push(separator);
            }
        };
        for column in 0..columns {
            let mut info = LVCOLUMNW { mask: LVCF_TEXT, pszText: PWSTR(buf.as_mut_ptr()), cchTextMax: buf.len() as i32, ..Default::default() };
            send(list, LVM_GETCOLUMNW, column, &mut info as *mut _ as isize);
            let text = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
            cell(&text, column + 1 == columns, &mut out);
        }
        for row in 0..rows {
            for column in 0..columns {
                buf[0] = 0;
                let mut item =
                    LVITEMW { mask: LVIF_TEXT, iSubItem: column as i32, pszText: PWSTR(buf.as_mut_ptr()), cchTextMax: buf.len() as i32, ..Default::default() };
                let length = send(list, LVM_GETITEMTEXTW, row, &mut item as *mut _ as isize).max(0) as usize;
                // A lista pode ter trocado o ponteiro pelo do próprio texto.
                let text = if item.pszText.0 == buf.as_mut_ptr() { String::from_utf16_lossy(&buf[..length.min(buf.len())]) } else { item.pszText.to_string().unwrap_or_default() };
                cell(&text, column + 1 == columns, &mut out);
            }
        }
    }
    out
}

/// Grava a lista da página atual em `path` (`.csv` usa ponto e vírgula; o
/// resto, tabulações), em UTF-8 com marca, para abrir direto na planilha.
fn export(path: &str) -> std::io::Result<()> {
    let Some(Some(list)) = with_app(|app| app.window.as_ref().map(|w| w.current_list())) else { return Ok(()) };
    let separator = if path.to_lowercase().ends_with(".csv") { ';' } else { '\t' };
    let text = list_text(list, separator);
    let mut file = std::fs::File::create(path)?;
    file.write_all(b"\xEF\xBB\xBF")?;
    file.write_all(text.as_bytes())
}

fn save(hwnd: HWND) {
    let Some(Some(page)) = with_app(|app| app.window.as_ref().map(|w| w.view.page)) else { return };
    if is_graphs(page) {
        return inform(hwnd, "Esta página é de gráficos: não há lista para salvar.", false);
    }
    // Em teste fora da tela o destino vem do ambiente, sem abrir a caixa.
    let path = if OFFSCREEN.load(Atomic::Relaxed) {
        std::env::var("EXPLOREYOURSYSTEM_EXPORT").ok()
    } else {
        let mut buf = [0u16; 1024];
        let name = wide(&format!("{}.txt", SECTIONS[page].title));
        buf[..name.len()].copy_from_slice(&name);
        let filter = wide("Texto separado por tabulações (*.txt)\0*.txt\0Planilha CSV (*.csv)\0*.csv\0Todos os arquivos\0*.*\0");
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: hwnd,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(buf.as_mut_ptr()),
            nMaxFile: buf.len() as u32,
            lpstrDefExt: w!("txt"),
            Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY,
            ..Default::default()
        };
        unsafe { GetSaveFileNameW(&mut dialog).as_bool() }.then(|| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]))
    };
    let Some(path) = path else { return };
    if let Err(error) = export(&path) {
        inform(hwnd, &format!("Não foi possível gravar \"{path}\".\n\n{error}"), true);
    }
}
