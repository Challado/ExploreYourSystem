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
    CheckMenuItem, CreateMenu, DestroyWindow, EnableMenuItem, GetMenu, HMENU, MB_ICONINFORMATION, MF_ENABLED, MF_UNCHECKED, PostMessageW, SW_SHOWNORMAL,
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
const M_NAV_TABS: usize = 3026;
const M_NAV_TREE: usize = 3027;
/// A árvore da lista atual (também no botão direito das seções).
pub(super) const M_TREE: usize = 3028;
pub(super) const M_EXPAND: usize = 3029;
pub(super) const M_COLLAPSE: usize = 3030;
/// Mais o índice em `UTILITIES`.
const M_UTILITY: usize = 3040;
/// O mesmo que o botão direito no cabeçalho da lista ou nos gráficos.
const M_CONTENT: usize = 3032;
const M_TRIM: usize = 3070;
const M_TOOLS: usize = 3071;
const M_KEEP_LIST: usize = 3072;
const M_OUTSIDE: usize = 3076;
const M_WHO: usize = 3077;
const M_START: usize = 3078;
const M_ABOUT: usize = 3080;
/// Mais o índice em `SWITCHES`.
const M_SWITCH: usize = 3100;
const M_STATUS_FIELDS: usize = 3073;
const M_SPLITS: usize = 3074;
const M_DEFAULTS: usize = 3075;
/// O idioma do Windows; a seguir, mais a posição em `lang::languages`.
const M_LANGUAGE: usize = 3110;

/// Os intervalos entre as leituras, em ms (0 = pausada): no menu Exibir e nas Opções.
pub const SPEEDS: [(&str, u32); 4] = [("Rápida (0,5 s)", 500), ("Normal (1 s)", 1000), ("Lenta (2 s)", 2000), ("Pausada", 0)];

/// Atalhos para as ferramentas do próprio Windows: (nome, programa).
const UTILITIES: [(&str, &str); 14] = [
    // Monitoramento
    ("Gerenciador de Tarefas", "taskmgr.exe"),
    ("Monitor de Recursos", "resmon.exe"),
    ("Monitor de Desempenho", "perfmon.msc"),
    ("Visualizador de Eventos", "eventvwr.msc"),
    // Configurações
    ("Serviços", "services.msc"),
    ("Agendador de Tarefas", "taskschd.msc"),
    ("Gerenciamento do Computador", "compmgmt.msc"),
    ("Gerenciador de Dispositivos", "devmgmt.msc"),
    ("Gerenciamento de Disco", "diskmgmt.msc"),
    ("Configuração do Sistema", "msconfig.exe"),
    ("Painel de Controle", "control.exe"),
    // Ferramentas
    ("Editor do Registro", "regedit.exe"),
    ("Informações do Sistema", "msinfo32.exe"),
    ("Prompt de Comando", "cmd.exe"),
];

/// Os submenus de `UTILITIES`, na ordem: o nome e quantos são de cada um.
const UTILITY_GROUPS: [(&str, usize); 3] = [("Monitoramento", 4), ("Configurações", 7), ("Ferramentas", 3)];

/// Os itens da árvore, iguais no menu Exibir e no botão direito.
pub(super) const TREE_ITEMS: [(usize, &str); 3] = [(M_TREE, "Exibir itens em &árvore\tCtrl+T"), (M_EXPAND, "&Expandir tudo"), (M_COLLAPSE, "&Recolher tudo")];

/// Monta a barra de menus e a põe na janela.
pub(super) fn attach(hwnd: HWND) {
    unsafe {
        let Ok(bar) = CreateMenu() else { return };
        let item = |menu: HMENU, id: usize, text: &str| {
            let _ = AppendMenuW(menu, MF_STRING, id, PCWSTR(localized(text).as_ptr()));
        };
        let separator = |menu: HMENU| {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        };
        let sub = |parent: HMENU, text: &str, fill: &dyn Fn(HMENU)| {
            if let Ok(menu) = CreatePopupMenu() {
                fill(menu);
                let _ = AppendMenuW(parent, MF_POPUP, menu.0 as usize, PCWSTR(localized(text).as_ptr()));
            }
        };

        sub(bar, "&Principal", &|menu| {
            item(menu, M_SAVE, "&Salvar lista em arquivo…");
            item(menu, M_OPTIONS, "&Opções…");
            item(menu, M_DEFAULTS, crate::defaults::LABEL);
            separator(menu);
            sub(menu, "&Desligar", &|menu| {
                item(menu, M_LOCK, "&Bloquear o computador");
                item(menu, M_SLEEP, "&Suspender o computador");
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
            for (id, text) in TREE_ITEMS {
                item(menu, id, text);
            }
            item(menu, M_CONTENT, "O &que esta página mostra…");
            separator(menu);
            item(menu, M_NAV_TABS, "Navegar por a&bas");
            item(menu, M_NAV_TREE, "Navegar pela árvore &lateral");
            sub(menu, "Abas &visíveis", &|menu| {
                tables::append_tabs(menu, &[]);
            });
            separator(menu);
            for (i, switch) in SWITCHES.iter().enumerate() {
                item(menu, M_SWITCH + i, switch.menu);
            }
            item(menu, M_STATUS_FIELDS, super::STATUS_FIELDS);
            item(menu, M_SPLITS, super::RESTORE_SPLITS);
            separator(menu);
            sub(menu, &crate::lang::title(), &|menu| {
                item(menu, M_LANGUAGE, crate::lang::AUTOMATIC);
                for (i, (_, name)) in crate::lang::languages().enumerate() {
                    // Em colunas, para caber na tela.
                    let flags = if i % 24 == 23 { MF_STRING | MF_MENUBARBREAK } else { MF_STRING };
                    let _ = AppendMenuW(menu, flags, M_LANGUAGE + 1 + i, PCWSTR(wide(name).as_ptr()));
                }
            });
        });
        sub(bar, "&Utilitários do sistema", &|menu| {
            let mut first = 0;
            for (title, count) in UTILITY_GROUPS {
                sub(menu, title, &|menu| {
                    for (i, (name, _)) in UTILITIES.iter().enumerate().skip(first).take(count) {
                        item(menu, M_UTILITY + i, name);
                    }
                });
                first += count;
            }
            separator(menu);
            item(menu, M_WHO, crate::openfiles::who::LABEL);
            item(menu, M_START, crate::autoruns::newitem::LABEL);
            item(menu, M_TRIM, "&Limpar a memória dos processos…");
            item(menu, M_TOOLS, "Configurar &ferramentas…");
            item(menu, M_KEEP_LIST, super::KEEP_LIST);
            item(menu, M_OUTSIDE, crate::outsidebox::LABEL);
        });
        sub(bar, "&Ajuda", &|menu| {
            item(menu, M_ABOUT, "&Sobre o Explore your System");
        });
        let _ = SetMenu(hwnd, Some(bar));
    }
}

/// Antes de o menu abrir: marca o que está valendo.
pub(super) fn sync(hwnd: HWND) {
    let Some((speed, tree)) = with_app(|app| (app.store.number("update.ms", 1000), app.window.as_ref().is_some_and(|w| w.view.nav_tree))) else {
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
        let _ = CheckMenuRadioItem(menu, M_LANGUAGE as u32, (M_LANGUAGE + crate::lang::languages().count()) as u32, (M_LANGUAGE + crate::lang::choice()) as u32, MF_BYCOMMAND.0);
        // Cinza onde não há árvore (gráficos, seções sem grupos).
        let state = tree_state();
        let _ = CheckMenuItem(menu, M_TREE as u32, (MF_BYCOMMAND | if state == Some(true) { MF_CHECKED } else { MF_UNCHECKED }).0);
        for (id, on) in [(M_TREE, state.is_some()), (M_EXPAND, state == Some(true)), (M_COLLAPSE, state == Some(true))] {
            let _ = EnableMenuItem(menu, id as u32, MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED });
        }
        let shown = tables::shown_tabs();
        for section in crate::sections::NAVIGATION {
            let state = if shown.contains(&section) { MF_CHECKED } else { MF_UNCHECKED };
            let _ = CheckMenuItem(menu, (tables::CMD_TAB + section) as u32, (MF_BYCOMMAND | state).0);
        }
        for i in 0..SWITCHES.len() {
            let state = if switch_on(i) { MF_CHECKED } else { MF_UNCHECKED };
            let _ = CheckMenuItem(menu, (M_SWITCH + i) as u32, (MF_BYCOMMAND | state).0);
        }
    }
}

fn confirm(hwnd: HWND, text: &str) -> bool {
    unsafe { MessageBoxW(Some(hwnd), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

fn inform(hwnd: HWND, text: &str, warning: bool) {
    let icon = if warning { MB_ICONWARNING } else { MB_ICONINFORMATION };
    unsafe {
        MessageBoxW(Some(hwnd), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_OK | icon);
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
        M_DEFAULTS => crate::defaults::open(hwnd),
        M_SPLITS => super::split::restore(hwnd),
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
            match with_app(|app| app.window.as_ref().map(|w| w.view.page)).flatten() {
                Some(crate::sections::GPU) => crate::gpu::invalidate(),
                // Nos discos também, e acorda os que estiverem parados.
                Some(crate::sections::DISKS) => crate::disks::invalidate(),
                Some(crate::sections::HARDWARE) => crate::hardware::invalidate(),
                Some(crate::sections::NETWORK) => crate::network::invalidate(),
                Some(crate::sections::INFORMATION) => crate::information::invalidate(),
                Some(crate::sections::SECURITY) => crate::security::invalidate(),
                _ => {}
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
            super::refresh_now();
        }
        c if (M_SWITCH..M_SWITCH + SWITCHES.len()).contains(&c) => {
            if !set_switch(c - M_SWITCH, !switch_on(c - M_SWITCH)) {
                inform(hwnd, SHORTCUT_TAKEN, true);
            }
        }
        c if (M_LANGUAGE..=M_LANGUAGE + crate::lang::languages().count()).contains(&c) => crate::lang::choose(c - M_LANGUAGE),
        M_STATUS_FIELDS => super::statusbar::open(hwnd),
        M_TREE => switch_tree(),
        M_EXPAND | M_COLLAPSE => expand_all(command == M_EXPAND),
        M_NAV_TABS | M_NAV_TREE => set_navigation(command == M_NAV_TREE),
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
        M_CONTENT => super::content_menu(hwnd),
        M_KEEP_LIST => crate::keeplist::open(hwnd),
        M_OUTSIDE => crate::outsidebox::open(hwnd),
        M_START => crate::autoruns::newitem::open(hwnd, ""),
        M_WHO => crate::openfiles::who::open(Some(hwnd), ""),
        M_ABOUT => {
            let build = env!("EXPLOREYOURSYSTEM_BUILD");
            let machine = match std::env::consts::ARCH {
                "x86_64" => "x64",
                "x86" => "x86",
                other => other,
            };
            let build = if build.is_empty() { format!(" ({machine})") } else { format!(" ({machine}, {build})") };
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
        let name = localized(&format!("{}.txt", SECTIONS[page].title));
        buf[..name.len()].copy_from_slice(&name);
        let filter = localized("Texto separado por tabulações (*.txt)\0*.txt\0Planilha CSV (*.csv)\0*.csv\0Todos os arquivos\0*.*\0");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todo_utilitario_tem_submenu() {
        assert_eq!(UTILITY_GROUPS.iter().map(|(_, count)| count).sum::<usize>(), UTILITIES.len());
        assert_eq!(UTILITIES[UTILITY_GROUPS[0].1].1, "services.msc");
    }
}
