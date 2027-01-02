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
mod drivers;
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
mod order;
mod outside;
mod outsidebox;
mod pages;
mod past;
mod reg;
#[cfg(not(test))]
mod rt;
mod sensors;
mod services;
mod several;
mod signature;
mod sys;
mod text;
mod tray;
mod trayicons;
mod ui;
mod usage;
mod used;
mod users;
mod win;
mod window;
mod windowlist;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use app::{APP, App, Controls, WM_ASKED, WM_SHOW, WM_TRAY, save, with};
use text::*;
use tray::LINES;
use trayicons::{HEAT, ICONS, OUTSIDE, PLACES, Slot};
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
    // O Explorer pergunta por um arquivo: com o programa já aberto, basta passar o recado.
    let asked = given.iter().position(|a| a == handles::shell::FLAG).and_then(|at| given.get(at + 1)).cloned();
    unsafe {
        SetErrorMode(0x8001); // sem "insira um disco na unidade A:"
        // Um programa só por vez: a segunda cópia chama a janela da primeira.
        ALONE.set(CreateMutexA(0, 0, c"ExploreYourSystemClassico".as_ptr() as *const u8));
        if GetLastError() == 183 && file.is_none() {
            let other = FindWindowA(c"ExploreYourSystemClassico".as_ptr() as *const u8, core::ptr::null());
            if let Some(path) = asked.as_ref().filter(|_| other != 0) {
                return handles::shell::hand_over(other, path);
            }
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
    ui::class(handles::who::CLASS, handles::who::call, icon, 16);
    ui::class(autoruns::newitem::CLASS, autoruns::newitem::call, icon, 16);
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
        icons: Vec::new(),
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
        trayicons::migrate(&mut app.config);
        outside::apply(outside::load(&app.config));
        app.read_sensors();
    });
    start_clock();
    tray::update();
    handles::shell::refresh();
    if !has("--tray") {
        window::open();
    }
    if let Some(path) = asked {
        handles::who::later(path);
        handles::who::open_waiting();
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
        usage::pulse(&app.sys, app.config.on(usage::KEY, true));
        // No 95 somar a memória de cada processo custa caro: com a lista fora da
        // tela, basta de vez em quando.
        let listed = app.main != 0 && matches!(app.page, pages::PROCESSES | pages::TASKS | pages::HISTORY | pages::USAGE);
        if sys::windows().nt || listed || app.ticks % 5 == 0 {
            app.read_processes();
        }
        let follow = app.config.on(connections::FOLLOW, false);
        connections::follow(&mut app.sys, follow);
        let note = app.config.on(windowlist::focus::KEY, false);
        windowlist::focus::track(&mut app.sys, note);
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
                    usage::pulse(&app.sys, app.config.on(usage::KEY, true));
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
            // Um caminho vindo do menu do Explorer: responde-se logo, e a caixa abre depois.
            0x4A => {
                let ours = handles::shell::received(l);
                if ours {
                    PostMessageA(window, WM_ASKED, 0, 0);
                }
                return ours as isize;
            }
            WM_ASKED => handles::who::open_waiting(),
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
                    tray_menu(window, &tray::slot_of(w));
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
                with(|app| app.icons.clear());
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

/// O que faz um item do menu de um ícone.
#[derive(Clone)]
enum Act {
    Open,
    Options,
    Exit,
    Chosen,
    Sources,
    AddHeat,
    RemoveHeat(Slot),
    /// Liga ou desliga um ícone.
    Show(Slot, bool),
    /// A cor do lugar dado, como está agora.
    Color(Slot, usize, u32),
    Save(String, String),
    /// De uma fonte: o cadastro, se aparece no popup, e se é consultada.
    Edit(String),
    Popup(String, bool),
    Poll(String, bool),
}

/// O comando de um item é a posição dele em `acts`, a partir de 1.
fn number(acts: &mut Vec<Act>, act: Act) -> usize {
    acts.push(act);
    acts.len()
}

/// O que se escolhe num ícone: o estilo, as cores e os sensores.
fn looks(app: &App, slot: &Slot, acts: &mut Vec<Act>) -> ui::Menu {
    let menu = ui::Menu::popup();
    let style = slot.style(&app.config);
    for (i, name) in slot.styles().into_iter().enumerate() {
        menu.check(number(acts, Act::Save(slot.key("style"), i.to_string())), name, style == i as i32);
    }
    menu.line();
    for (i, label) in slot.def().labels.iter().enumerate().filter(|(_, label)| !label.is_empty()) {
        menu.literal(number(acts, Act::Color(slot.clone(), i, slot.color(&app.config, i))), &format!("{} {}…", tr("Cores:"), tr(label)), false);
    }
    if slot.icon < HEAT {
        return menu;
    }
    menu.line();
    for (place, part) in PLACES.iter().enumerate() {
        let key = slot.key(part);
        let choice = trayicons::choices(slot, place, app.config.get(&key).unwrap_or(""), app.sensors.all());
        let list = ui::Menu::popup();
        let mut at = 0;
        while at < choice.names.len() {
            let root = choice.roots[at];
            let end = (at..choice.names.len()).find(|i| choice.roots[*i] != root).unwrap_or(choice.names.len());
            // Os do computador ficam por assunto; os de uma fonte são todos dela.
            let inside = (!root.is_empty() && slot.icon == HEAT).then(ui::Menu::popup);
            for i in at..end {
                inside.as_ref().unwrap_or(&list).literal(number(acts, Act::Save(key.clone(), choice.keys[i].clone())), &choice.names[i], i == choice.now);
            }
            if let Some(inside) = inside {
                list.sub_literal(&sensors::root_name(root), inside, (at..end).contains(&choice.now));
            }
            at = end;
        }
        menu.sub(slot.def().labels[place], list);
    }
    menu
}

/// Os ícones que podem ser vários, num nó só: um clique mostra ou esconde cada um.
fn several(app: &App, slots: &[Slot], acts: &mut Vec<Act>) -> ui::Menu {
    let menu = ui::Menu::popup();
    for slot in slots {
        let on = slot.shown(&app.config);
        menu.literal(number(acts, Act::Show(slot.clone(), !on)), &slot.label(), on);
    }
    if !slots.is_empty() {
        menu.line();
    }
    menu
}

/// O menu de um ícone: o que é dele primeiro, o que é de todos depois.
fn tray_menu(owner: H, slot: &Slot) {
    let mut acts = Vec::new();
    let Some(menu) = with(|app| {
        let (config, acts) = (&app.config, &mut acts);
        let menu = ui::Menu::popup();
        if slot.icon != 0 {
            if slot.icon == OUTSIDE {
                menu.literal(number(acts, Act::Edit(slot.id.clone())), &fill("Cadastro de {0}…", &[&slot.label()]), false);
            }
            menu.item(number(acts, Act::Show(slot.clone(), false)), "Esconder este ícone");
            if slot.icon == HEAT && !slot.id.is_empty() {
                menu.item(number(acts, Act::RemoveHeat(slot.clone())), "Remover este ícone");
            }
            menu.line();
        }
        menu.item(number(acts, Act::Open), "Abrir").item(number(acts, Act::Options), "Opções…").line();
        menu.sub_literal(&slot.label(), looks(app, slot, acts), false);
        let slots = trayicons::slots(config);
        let icons = ui::Menu::popup();
        for (i, icon) in ICONS.iter().enumerate().take(HEAT).skip(1) {
            let on = Slot::one(i).shown(config);
            icons.check(number(acts, Act::Show(Slot::one(i), !on)), icon.show, on);
        }
        for which in [HEAT, OUTSIDE] {
            let own: Vec<Slot> = slots.iter().filter(|slot| slot.icon == which).cloned().collect();
            let sub = several(app, &own, acts);
            if which == OUTSIDE {
                sub.item(number(acts, Act::Sources), outsidebox::LABEL);
            } else if own.len() < trayicons::MOST_HEAT {
                sub.item(number(acts, Act::AddHeat), trayicons::ADD);
            }
            icons.sub_marked(ICONS[which].name, sub, own.iter().any(|slot| slot.shown(config)));
        }
        let balloon = ui::Menu::popup();
        let dark = config.on("popup.dark", true);
        balloon.check(number(acts, Act::Save("popup.dark".to_string(), (!dark as i32).to_string())), "Escuro", dark).line();
        let sources = outside::sources();
        for (i, (key, name, _)) in LINES.iter().enumerate() {
            let on = tray::shows(app, i);
            let own = number(acts, Act::Save(key.to_string(), (!on as i32).to_string()));
            if *key != trayicons::POPUP || sources.is_empty() {
                balloon.check(own, name, on);
                continue;
            }
            // Quais fontes, no mesmo nó.
            let sub = ui::Menu::popup();
            sub.check(own, "Mostrar no popup", on).line();
            for source in &sources {
                let now = on && trayicons::in_popup(config, &source.id);
                sub.literal(number(acts, Act::Popup(source.id.clone(), !now)), &source.name, now);
            }
            balloon.sub_marked(name, sub, on);
        }
        balloon.line().item(number(acts, Act::Chosen), "Sensores no popup…");
        menu.sub("Ícones da bandeja", icons).sub("Popup", balloon);
        if let Some(source) = sources.iter().find(|source| slot.icon == OUTSIDE && source.id == slot.id) {
            menu.check(number(acts, Act::Poll(source.id.clone(), !source.on)), outsidebox::POLL_LABEL, source.on);
        }
        menu.line();
        for (i, (key, text)) in tray::HINTS.iter().enumerate() {
            let on = tray::hint(app, i);
            menu.check(number(acts, Act::Save(key.to_string(), (!on as i32).to_string())), text, on);
        }
        menu.line().item(number(acts, Act::Exit), "Sair");
        menu
    }) else {
        return;
    };
    let chosen = menu.ask(owner);
    let Some(act) = chosen.checked_sub(1).and_then(|at| acts.get(at)) else { return };
    let main = with(|app| app.main).unwrap_or(0);
    match act.clone() {
        Act::Open => window::open(),
        Act::Options => options::open(main),
        Act::Exit => quit(),
        Act::Chosen => limitbox::pick(main),
        Act::Sources => outsidebox::open(main),
        Act::Edit(id) => outsidebox::open_source(main, &id),
        Act::AddHeat => app::change(|config| drop(trayicons::add_heat(config, ""))),
        Act::RemoveHeat(slot) => app::change(|config| {
            let mut ids = trayicons::more_heat(config);
            ids.retain(|id| *id != slot.id);
            trayicons::keep_heats(config, &ids);
        }),
        Act::Show(slot, on) => save(&slot.show_key(), on as i32),
        Act::Color(slot, i, color) => {
            if let Some(color) = ui::pick_color(owner, color) {
                save(&slot.key(&format!("color{}", i + 1)), color.to_string());
            }
        }
        Act::Save(key, value) => save(&key, value),
        Act::Popup(id, on) => app::change(|config| trayicons::set_popup(config, &id, on)),
        Act::Poll(id, on) => outsidebox::set_polled(&id, on),
    }
    with(|app| app.read_sensors());
    outsidebox::tick();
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
