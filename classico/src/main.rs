//! Explore your System para os Windows clássicos, do 95 ao XP.
//!
//! É um programa à parte, pequeno e sem a biblioteca padrão do Rust, que só
//! existe para o Windows 7 em diante. As funções que não havia no Windows 95 são
//! procuradas na hora (`win.rs`), e quem não as tem fica sem aquele dado, nunca
//! sem o programa.

#![cfg_attr(not(test), no_std, no_main)]
#![cfg_attr(test, allow(dead_code))]
// `aw!` traz o `unsafe` dele, e às vezes já está dentro de outro.
#![allow(unused_unsafe)]

extern crate alloc;

mod actions;
mod alerts;
mod app;
mod autoruns;
mod cell;
mod charts;
mod com;
mod config;
mod connections;
mod details;
mod digest;
mod divider;
mod disks;
mod draw;
mod fetch;
mod gpu;
mod handles;
mod hardware;
mod image;
mod measure;
mod info;
mod journal;
mod keeplist;
mod limitbox;
mod json;
mod limits;
mod media;
mod network;
mod notice;
mod noted;
mod options;
mod outside;
mod outsidebox;
mod pages;
mod past;
mod reg;
#[cfg(not(test))]
mod rt;
mod sensors;
mod services;
mod signature;
mod sys;
mod text;
mod tray;
mod ui;
mod usage;
mod used;
mod users;
mod win;
mod window;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use app::{APP, App, Controls, WM_SHOW, WM_TRAY, save, with};
use text::*;
use tray::{ICONS, LINES};
use win::*;

const CLASS: &str = "ExploreYourSystemClassico";
const POPUP_CLASS: &str = "ExploreYourSystemClassicoPopup";

#[cfg(not(test))]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn start() -> ! {
    run();
    unsafe { ExitProcess(0) }
}

/// Os argumentos da linha de comando, sem o nome do programa.
fn arguments() -> Vec<String> {
    let line = if wide() { unsafe { from_wide(GetCommandLineW()) } } else { unsafe { from_page_pointer(GetCommandLineA()) } };
    split(&line).split_off(1)
}

/// Separa por espaços, respeitando as aspas.
fn split(line: &str) -> Vec<String> {
    let (mut parts, mut now, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            ' ' | '\t' if !quoted => {
                if any {
                    parts.push(core::mem::take(&mut now));
                }
                any = false;
            }
            _ => {
                now.push(c);
                any = true;
            }
        }
    }
    if any || parts.is_empty() {
        parts.push(now);
    }
    parts
}

fn run() {
    let given = arguments();
    let has = |name: &str| given.iter().any(|a| a == name);
    // Uma cópia que só pergunta ao driver de vídeo, e sai.
    if given.iter().any(|a| a == gpu::PROBE) {
        return gpu::run_probe();
    }
    let file = given.iter().position(|a| a == "--config").and_then(|at| given.get(at + 1)).cloned();
    unsafe {
        SetErrorMode(0x8001); // sem "insira um disco na unidade A:"
        // Um programa só por vez: a segunda cópia chama a janela da primeira.
        ALONE.set(CreateMutexA(0, 0, c"ExploreYourSystemClassico".as_ptr() as *const u8));
        if GetLastError() == 183 && file.is_none() {
            let other = FindWindowA(c"ExploreYourSystemClassico".as_ptr() as *const u8, core::ptr::null());
            if other != 0 {
                SetForegroundWindow(other);
                PostMessageA(other, WM_SHOW, 0, 0);
            }
            return;
        }
        InitCommonControls();
    }
    let config = config::Config::load(file);
    set_language(config.get("language").unwrap_or(""));

    let icon = unsafe { LoadIconA(GetModuleHandleA(core::ptr::null()), 1) };
    ui::class(CLASS, owner_call, icon, 0);
    ui::class(POPUP_CLASS, tray::popup_call, 0, 0);
    ui::class(window::CLASS, window::call, icon, 16);
    ui::class(window::CHART_CLASS, charts::call, 0, 0);
    // Com duplo clique e o ponteiro das duas setas.
    ui::class_with(divider::CLASS, divider::call, 0, 16, 8, 32644);
    ui::class(options::CLASS, options::call, icon, 16);
    ui::class(details::CLASS, details::call, icon, 16);
    ui::class(limitbox::CLASS, limitbox::call, icon, 16);
    ui::class(limitbox::LIST_CLASS, limitbox::list_call, icon, 16);
    ui::class(keeplist::CLASS, keeplist::call, icon, 16);
    ui::class(outsidebox::CLASS, outsidebox::call, icon, 16);
    ui::class(outsidebox::SOURCE_CLASS, outsidebox::source_call, icon, 16);
    ui::class(outsidebox::ITEM_CLASS, outsidebox::item_call, icon, 16);
    ui::class(notice::CLASS, notice::call, 0, 0);

    let (font, unit) = system_font();
    let bold = unsafe { CreateFontA(-unit, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0, c"MS Shell Dlg".as_ptr() as *const u8) };
    let strong = in_bold(font);
    let mut sys = sys::Sys::new();
    sys.read_processes();
    usage::load(config.path());
    APP.set(Some(App {
        owner: 0,
        popup: 0,
        main: 0,
        config,
        sys,
        sensors: sensors::Sensors::new(),
        alerts: Vec::new(),
        notice: 0,
        icons: [false; ICONS.len()],
        hover: None,
        font,
        bold,
        strong: if strong != 0 { strong } else { bold },
        unit,
        controls: Controls::default(),
        menu: 0,
        focus: 0,
        page: pages::PROCESSES,
        loaded: Vec::new(),
        rows: Vec::new(),
        columns: Vec::new(),
        listed: pages::PROCESSES,
        depths: Vec::new(),
        sort: (0, false),
        filter: String::new(),
        loaded_at: 0,
        images: Vec::new(),
        ticks: 0,
    }));
    let none = Rect::default();
    let owner = ui::window(CLASS, ui::TITLE, 0x8000_0000, 0x80, none, 0, 0);
    let popup = ui::window(POPUP_CLASS, "", 0x8000_0000, 0x88, none, owner, 0);
    let notice = ui::window(notice::CLASS, "", 0x8000_0000, 0x88, none, owner, 0);
    with(|app| {
        (app.owner, app.popup, app.notice) = (owner, popup, notice);
        // Do XP em diante: logon, bloqueio e troca de usuário, de todas as sessões.
        unsafe { WTSRegisterSessionNotification(owner, 1) };
        noted::watch_devices(owner);
        outside::apply(outside::load(&app.config));
        app.read_sensors();
    });
    start_clock();
    tray::update();
    if !has("--tray") {
        window::open();
    }

    loop {
        let mut message: Message = unsafe { core::mem::zeroed() };
        if aw!(GetMessageA / GetMessageW(&mut message, 0, 0, 0)) <= 0 {
            break;
        }
        let dialog = ui::front_dialog();
        if dialog != 0 && aw!(IsDialogMessageA / IsDialogMessageW(dialog, &message)) != 0 {
            continue;
        }
        if window::key(&message) {
            continue;
        }
        unsafe { TranslateMessage(&message) };
        aw!(DispatchMessageA / DispatchMessageW(&message));
    }
    tray::remove();
    usage::save();
    if AGAIN.with(|again| *again) {
        // A cópia nova não pode achar que esta ainda está aberta.
        unsafe { CloseHandle(ALONE.with(|alone| *alone)) };
        actions::run(0, &config::program(), &joined(&given));
    }
}

/// O sinal de que há uma cópia aberta, e se o programa abre de novo ao sair.
static ALONE: Global<H> = Global::new(0);
static AGAIN: Global<bool> = Global::new(false);

/// Os argumentos numa linha só, sem o que esconderia a janela.
fn joined(given: &[String]) -> String {
    given.iter().filter(|part| *part != "--tray").map(|part| if part.contains([' ', '\t']) || part.is_empty() { format!("\"{part}\"") } else { part.clone() }).collect::<Vec<_>>().join(" ")
}

/// Tudo volta a ser como no primeiro uso, depois de perguntar: guarda uma cópia das escolhas,
/// esvazia o arquivo delas e abre o programa de novo.
pub fn restore_all(owner: H) {
    window::remember_widths();
    let Some(copy) = with(|app| app.config.copy_path()) else { return };
    let texts = [
        tr("Restaurar tudo ao padrão? O idioma, as abas, as colunas, os tamanhos, os gráficos, os ícones, o popup, os limites dos sensores e os avisos voltam a ser como no primeiro uso, e o programa abre de novo."),
        tr("O Histórico, o Uso por programa e o início com o Windows ficam como estão."),
        fill("As escolhas de agora ficam guardadas em \"{0}\".", &[&copy]),
    ];
    if !ui::confirm(owner, &texts.join("\r\n\r\n")) {
        return;
    }
    if let Some(Err(path)) = with(|app| app.config.reset()) {
        return ui::tell(owner, &fill("Não foi possível gravar \"{0}\".", &[&path]));
    }
    options::dismiss();
    AGAIN.set(true);
    quit();
}

/// A mesma letra, em negrito; 0 se não der.
fn in_bold(font: H) -> H {
    // LOGFONT: o peso é o quinto número.
    let mut about = [0i32; 15];
    unsafe {
        if GetObjectA(font, 60, about.as_mut_ptr() as *mut u8) == 0 {
            return 0;
        }
        about[4] = 700;
        CreateFontIndirectA(about.as_ptr() as *const u8)
    }
}

/// A letra das caixas do Windows e a altura dela: 13 numa tela comum, mais com
/// "fontes grandes".
fn system_font() -> (H, i32) {
    unsafe {
        let font = GetStockObject(17);
        let dc = GetDC(0);
        let before = SelectObject(dc, font);
        let mut metrics = [0i32; 16];
        GetTextMetricsA(dc, metrics.as_mut_ptr());
        SelectObject(dc, before);
        ReleaseDC(0, dc);
        (font, metrics[0].clamp(11, 40))
    }
}

/// Com a tela pausada, os avisos de limite continuam.
const PAUSED_MS: u32 = 5000;

/// Acerta o relógio pela velocidade escolhida.
pub fn start_clock() {
    let Some((owner, speed)) = with(|app| (app.owner, app.config.number("speed", 1))) else { return };
    let (timer, ms) = match window::SPEEDS.get(speed as usize) {
        Some((_, 0)) => (2, PAUSED_MS),
        Some((_, ms)) => (1, *ms),
        None => (1, 1000),
    };
    with(|app| app.sys.every = ms);
    unsafe {
        KillTimer(owner, 1);
        KillTimer(owner, 2);
        SetTimer(owner, timer, ms, 0);
    }
}

pub fn quit() {
    let main = with(|app| app.main).unwrap_or(0);
    unsafe {
        if main != 0 {
            DestroyWindow(main);
        }
        PostQuitMessage(0);
    }
}

fn tick() {
    with(|app| {
        app.ticks = app.ticks.wrapping_add(1);
        app.sys.tick();
        // No 95 somar a memória de cada processo custa caro: com a lista fora da
        // tela, basta de vez em quando.
        let listed = app.main != 0 && matches!(app.page, pages::PROCESSES | pages::TASKS | pages::HISTORY);
        if sys::windows().nt || listed || app.ticks % 5 == 0 {
            app.read_processes();
        }
        let follow = app.config.on(connections::FOLLOW, false);
        connections::follow(&mut app.sys, follow);
        app.read_sensors();
    });
    limitbox::tick();
    outsidebox::tick();
    notice::next();
    tray::update();
    if window::held() {
        window::update_status();
    } else {
        window::tick();
    }
    let popup = with(|app| app.popup).unwrap_or(0);
    unsafe {
        if IsWindowVisible(popup) != 0 {
            InvalidateRect(popup, core::ptr::null(), 0);
        }
    }
}

unsafe extern "system" fn owner_call(window: H, message: u32, w: usize, l: isize) -> isize {
    unsafe {
        static RETURNED: Global<u32> = Global::new(0);
        let returned = RETURNED.with(|id| {
            if *id == 0 {
                *id = RegisterWindowMessageA(c"TaskbarCreated".as_ptr() as *const u8);
            }
            *id
        });
        match message {
            0x113 if w == 2 => {
                with(|app| {
                    app.sys.tick();
                    // A tela para; os avisos e o uso de cada programa, não.
                    if alerts::any(&app.config) || usage::due(app.config.on(usage::KEY, true)) {
                        app.read_processes();
                    }
                    app.read_sensors();
                });
                limitbox::tick();
                outsidebox::tick();
                notice::next();
            }
            0x113 => tick(),
            WM_SHOW => window::open(),
            fetch::WM_READY => window::refresh(false),
            WM_TRAY => match l as u32 {
                0x200 => tray::hover(),
                // Um clique abre a janela; o direito, o menu.
                0x202 | 0x203 => {
                    hide_popup();
                    window::open();
                }
                0x205 => {
                    hide_popup();
                    tray_menu(window, w.wrapping_sub(1).min(ICONS.len() - 1));
                }
                _ => {}
            },
            // O que acontece com o computador, para o Histórico: o Windows avisa sozinho.
            0x218 | 0x219 | 0x2B1 | 0x1E | 0x7E => {
                note_system(message, w, l);
                return (message == 0x218 || message == 0x219) as isize;
            }
            0x16 if w != 0 => {
                usage::save();
                tray::remove();
            }
            _ if message == returned => {
                // O Explorer reabriu com a bandeja vazia.
                with(|app| app.icons = [false; ICONS.len()]);
                tray::update();
            }
            _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
        }
        0
    }
}

use cell::Global;

/// Anota suspensão, energia, sessão, unidades, hora e tela.
fn note_system(message: u32, w: usize, l: isize) {
    // A última volta da suspensão, que o 2000 e o XP avisam duas vezes, e a tomada.
    static BEFORE: Global<(u32, u32)> = Global::new((0, 255));
    let now = unsafe { GetTickCount() }.max(1);
    let mains = || {
        let mut status = [0u8; 12];
        if unsafe { GetSystemPowerStatus(status.as_mut_ptr()) } != 0 { status[0] as u32 } else { 255 }
    };
    let text = match (message, w) {
        (0x218, 4) => {
            BEFORE.with(|before| *before = (0, mains()));
            tr("Computador entrando em suspensão")
        }
        (0x218, 6 | 7 | 0x12) if BEFORE.with(|before| { let last = core::mem::replace(&mut before.0, now); last == 0 || now.wrapping_sub(last) > 60_000 }) => tr("Computador retomado da suspensão"),
        // O mesmo aviso vem a cada ponto da carga: só interessa a tomada.
        (0x218, 0x0A) if BEFORE.with(|before| { let on = mains(); on != 255 && core::mem::replace(&mut before.1, on) != on }) => tr("Mudança na alimentação (tomada / bateria)"),
        (0x2B1, _) => {
            let what = match w {
                1 => "Sessão conectada ao console",
                2 => "Sessão desconectada do console",
                3 => "Sessão conectada por área de trabalho remota",
                4 => "Sessão remota desconectada",
                5 => "Logon de usuário",
                6 => "Logoff de usuário",
                7 => "Estação de trabalho bloqueada",
                8 => "Estação de trabalho desbloqueada",
                _ => return,
            };
            fill("{0} (sessão {1})", &[&tr(what), &l.to_string()])
        }
        // `DEV_BROADCAST_VOLUME`, com uma letra em cada bit, ou um aparelho USB.
        (0x219, 0x8000 | 0x8004) if l != 0 => {
            if let Some((name, details)) = noted::device(l as *const u32) {
                with(|app| app.sys.note(sys::Event { what: if w == 0x8000 { "Dispositivo conectado" } else { "Dispositivo removido" }, name, details, ..Default::default() }));
                return;
            }
            let fields = unsafe { core::slice::from_raw_parts(l as *const u32, 4) };
            if fields[0] < 16 || fields[1] != 2 {
                return;
            }
            let letters = (0..26u8).filter(|bit| fields[3] >> bit & 1 == 1).map(|bit| format!("{}:", (b'A' + bit) as char)).collect::<Vec<_>>().join(" ");
            fill(if w == 0x8000 { "Unidade {0} conectada" } else { "Unidade {0} removida" }, &[&letters])
        }
        (0x1E, _) => tr("Hora do sistema alterada"),
        (0x7E, _) => fill("Resolução da tela alterada para {0} × {1}", &[&(l & 0xFFFF).to_string(), &(l >> 16 & 0xFFFF).to_string()]),
        _ => return,
    };
    let details = if (message, w) == (0x218, 0x0A) { tr(if mains() == 1 { "na tomada" } else { "na bateria" }) } else { String::new() };
    with(|app| app.sys.note(sys::Event { what: "Sistema", name: text, details, ..Default::default() }));
}

fn hide_popup() {
    let popup = with(|app| app.popup).unwrap_or(0);
    unsafe { ShowWindow(popup, 0) };
}

/// O menu de um ícone: o que é dele primeiro, o que é de todos depois.
fn tray_menu(owner: H, which: usize) {
    const OPEN: usize = 1;
    const OPTIONS: usize = 2;
    const EXIT: usize = 3;
    const STYLE: usize = 10;
    const COLOR: usize = 20;
    const ICON: usize = 30;
    const LINE: usize = 40;
    const HINT: usize = 70;
    const DARK: usize = 61;
    const CHOSEN: usize = 62;
    const OUTSIDE: usize = 63;
    /// Os sensores que podem ir ao ícone: os do primeiro lugar, e outro tanto adiante os do segundo.
    const SENSOR: usize = 300;
    let icon = &ICONS[which];
    let Some((style, colors, shown, lines, hints, dark)) = with(|app| {
        let shown: Vec<bool> = ICONS.iter().map(|i| i.shown(app)).collect();
        let lines: Vec<bool> = (0..LINES.len()).map(|line| tray::shows(app, line)).collect();
        (icon.style(app), [icon.color(app, 0), icon.color(app, 1)], shown, lines, [0, 1].map(|i| tray::hint(app, i)), app.config.on("popup.dark", true))
    }) else {
        return;
    };
    let menu = ui::Menu::popup();
    menu.item(OPEN, "Abrir").item(OPTIONS, "Opções…").line();
    let styles = ui::Menu::popup();
    for (i, name) in icon.style_names().into_iter().enumerate() {
        styles.check(STYLE + i, name, style == i as i32);
    }
    styles.line();
    for (i, label) in icon.labels.iter().enumerate().filter(|(_, label)| !label.is_empty()) {
        styles.literal(COLOR + i, &format!("{} {}…", tr("Cores:"), tr(label)), false);
    }
    menu.sub(icon.name, styles);
    let choices = if which == tray::OUTSIDE { [0, 1].map(outsidebox::choices) } else { Default::default() };
    if which == tray::OUTSIDE {
        for (place, (names, _, now)) in choices.iter().enumerate() {
            let list = ui::Menu::popup();
            for (i, name) in names.iter().take(SENSOR).enumerate() {
                list.literal(SENSOR * (place + 1) + i, name, i == *now);
            }
            menu.sub(icon.labels[place], list);
        }
        menu.item(OUTSIDE, outsidebox::LABEL);
    }
    let icons = ui::Menu::popup();
    for (i, icon) in ICONS.iter().enumerate().filter(|(_, icon)| !icon.show.is_empty()) {
        icons.check(ICON + i, icon.show, shown[i]);
    }
    let balloon = ui::Menu::popup();
    balloon.check(DARK, "Escuro", dark).line();
    for (i, (_, name, _)) in LINES.iter().enumerate() {
        balloon.check(LINE + i, name, lines[i]);
    }
    balloon.line().item(CHOSEN, "Sensores no popup…");
    menu.sub("Ícones da bandeja", icons).sub("Popup", balloon).line();
    for (i, (_, text)) in tray::HINTS.iter().enumerate() {
        menu.check(HINT + i, text, hints[i]);
    }
    menu.line().item(EXIT, "Sair");

    match menu.ask(owner) {
        0 => {}
        OPEN => window::open(),
        OPTIONS => options::open(with(|app| app.main).unwrap_or(0)),
        EXIT => quit(),
        DARK => save("popup.dark", !dark as i32),
        CHOSEN => limitbox::pick(with(|app| app.main).unwrap_or(0)),
        OUTSIDE => outsidebox::open(with(|app| app.main).unwrap_or(0)),
        id if id >= SENSOR => {
            let place = id / SENSOR - 1;
            save(tray::OUTSIDE_SENSORS[place], choices[place].1.get(id % SENSOR).cloned().unwrap_or_default());
        }
        id if id >= HINT => save(tray::HINTS[id - HINT].0, !hints[id - HINT] as i32),
        id if id >= LINE => save(LINES[id - LINE].0, !lines[id - LINE] as i32),
        id if id >= ICON => {
            save(ICONS[id - ICON].key, !shown[id - ICON] as i32);
            // Sem nada cadastrado o ícone não teria o que mostrar: abre logo o cadastro.
            if id - ICON == tray::OUTSIDE && !shown[id - ICON] && outside::keys().is_empty() {
                outsidebox::open(with(|app| app.main).unwrap_or(0));
            }
        }
        id if id >= COLOR => {
            if let Some(color) = ui::pick_color(owner, colors[id - COLOR]) {
                save(&format!("{}.color{}", icon.key, id - COLOR + 1), color.to_string());
            }
        }
        id => save(&format!("{}.style", icon.key), id - STYLE),
    }
    tray::update();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linha_de_comando() {
        assert_eq!(split("\"C:\\a b\\x.exe\" --config \"D:\\y z.ini\"  -v"), ["C:\\a b\\x.exe", "--config", "D:\\y z.ini", "-v"]);
        assert_eq!(split("x.exe"), ["x.exe"]);
        assert_eq!(split(""), [""]);
        let given = ["--tray", "--config", "D:\\y z.ini"].map(String::from);
        assert_eq!(joined(&given), "--config \"D:\\y z.ini\"");
    }
}
