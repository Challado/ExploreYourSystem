//! O que se pode fazer com a linha escolhida.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::with;
use crate::autoruns::newitem;
use crate::connections::owners;
use crate::handles::{shell, who};
use crate::pages::{self, *};
use crate::reg::Key;
use crate::sys::{PRIORITIES, windows};
use crate::text::*;
use crate::trayicons::{self, Slot};
use crate::ui::*;
use crate::win::*;
use crate::{aw, details, limitbox, window};

/// O duplo clique, ou Enter.
pub const MAIN: usize = 1;
pub const COPY: usize = 2;
/// A tecla Del: o que "tirar daqui" quer dizer nesta página.
pub const DELETE_KEY: usize = 3;
const KILL: usize = 4;
const KILL_TREE: usize = 5;
const FOLDER: usize = 6;
const PROPERTIES: usize = 7;
const GO_PROCESS: usize = 8;
const SWITCH: usize = 9;
const SHOW: usize = 10;
const HIDE: usize = 11;
const MINIMIZE: usize = 12;
const MAXIMIZE: usize = 13;
const RESTORE: usize = 14;
const CLOSE: usize = 15;
const START_SERVICE: usize = 16;
const STOP_SERVICE: usize = 17;
const RESTART_SERVICE: usize = 18;
const CLOSE_CONNECTION: usize = 19;
const REMOVE_ENTRY: usize = 20;
const UNINSTALL_IT: usize = 21;
const DISCONNECT: usize = 22;
const LOGOFF: usize = 23;
const CLEAR_HISTORY: usize = 24;
const SET_LIMIT: usize = 25;
const ALL_LIMITS: usize = 26;
const DETAILS: usize = 27;
const CLOSE_HANDLE: usize = 28;
const MEASURE: usize = 29;
/// Quem está com o arquivo da linha: ver, pedir que feche, finalizar o dela, finalizar todos.
const WHO: usize = 78;
/// Execuções automáticas: um item novo (ou o do processo), ligar ou desligar, e abrir agora.
const NEW_ENTRY: usize = 84;
const START_WITH: usize = 85;
const SWITCH_ENTRY: usize = 86;
const RUN_ENTRY: usize = 87;
const ASK_HOLDER: usize = 79;
const END_HOLDER: usize = 80;
const END_HOLDERS: usize = 81;
const IN_EXPLORER: usize = 82;
const IN_POPUP: usize = 83;
const PRIORITY: usize = 30;
const START_TYPE: usize = 40;
const CLEAR_USAGE: usize = 60;
const USAGE_OPTIONS: usize = 61;
const KEPT: usize = 62;
const OUTSIDE: usize = 63;
/// De quem são os endereços das conexões, e o nome de cada um.
const OWNERS: usize = 67;
const REPLIES: usize = 68;
/// De uma janela: mostrar onde está, trazer para a tela, passar para o outro monitor, deixar
/// sempre no topo e, no 2000 e no XP, a opacidade.
const POINT_OUT: usize = 69;
const BRING: usize = 70;
const NEXT_MONITOR: usize = 71;
const TOPMOST: usize = 72;
const OPACITY: usize = 73;
const OPACITIES: [u32; 4] = [100, 75, 50, 25];
/// Põe um sensor externo num dos dois lugares do ícone da fonte dele.
const ON_ICON: usize = 64;
/// Um ícone de sensores novo, com o da linha.
const NEW_HEAT: usize = 66;
/// Mais duas vezes a posição do ícone de sensores, mais o lugar nele.
const ON_HEAT: usize = 150;
/// Mais o que `alerts::menu` usa.
const ALERT: usize = 100;

/// O programa de que a linha fala, para os avisos dele.
fn program_of(page: usize, row: &pages::Row) -> Option<String> {
    match page {
        MODULES => None,
        USAGE if row.node == pages::Node::No && row.parent.is_some() && !row.key.ends_with('|') => row.cells.first().map(|cell| cell.text.clone()),
        _ if row.pid != 0 => with(|app| app.sys.process_name(row.pid)),
        _ => None,
    }
    .filter(|name| !name.is_empty())
}

fn worded(key: &str) -> bool {
    with(|app| app.sensors.worded(key)).unwrap_or(false)
}

/// O menu da linha escolhida.
pub fn menu(main: H, at: Point) {
    let Some(page) = with(|app| app.page) else { return };
    let menu = Menu::popup();
    if let Some(row) = window::selected() {
        match page {
            TASKS | pages::WINDOWS => {
                menu.item(SWITCH, "Alternar para").item(SHOW, "Mostrar janela").item(HIDE, "Ocultar janela").line();
                menu.item(MINIMIZE, "Minimizar").item(MAXIMIZE, "Maximizar").item(RESTORE, "Restaurar").item(CLOSE, "Fechar janela").line();
                menu.item(POINT_OUT, "Mostrar onde ela está").item(BRING, "Trazer para dentro da tela");
                if crate::windowlist::locate::many_monitors() {
                    menu.item(NEXT_MONITOR, "Passar para o outro monitor");
                }
                menu.check(TOPMOST, "Sempre no topo", unsafe { GetWindowLongA(row.window, -20) } & 8 != 0);
                if windows().nt && windows().major >= 5 {
                    let levels = Menu::popup();
                    for (at, percent) in OPACITIES.iter().enumerate() {
                        levels.item(OPACITY + at, &format!("{percent} %"));
                    }
                    menu.sub("Opacidade", levels);
                }
                menu.line();
            }
            CONNECTIONS if row.target != Target::Nothing => {
                menu.item(CLOSE_CONNECTION, "Encerrar conexão").line();
            }
            AUTORUNS if matches!(row.target, Target::Value(..) | Target::File(_)) => {
                if let Some(on) = newitem::state(&row.target) {
                    menu.item(SWITCH_ENTRY, if on { "Desativar na inicialização" } else { "Ativar na inicialização" });
                }
                menu.item(RUN_ENTRY, "Executar agora").item(REMOVE_ENTRY, "Excluir a entrada…").line();
            }
            UNINSTALL if !row.command.is_empty() => {
                menu.item(UNINSTALL_IT, "Desinstalar…");
                if row.cells.get(6).is_some_and(|cell| crate::measure::folder(&cell.text).is_some()) {
                    menu.item(MEASURE, "Medir o tamanho da pasta");
                }
                menu.line();
            }
            // Do mais educado ao mais bruto. O que só está mapeado não tem identificador a fechar.
            FILES if row.pid != 0 || row.target != Target::Nothing => {
                if row.pid != 0 {
                    menu.item(ASK_HOLDER, "Pedir ao programa que feche");
                }
                if row.target != Target::Nothing {
                    menu.item(CLOSE_HANDLE, "Fechar identificador…");
                }
                if row.pid != 0 {
                    menu.item(END_HOLDER, "Finalizar o processo que está com ele…");
                }
                if crate::handles::holders(&row).len() > 1 {
                    menu.item(END_HOLDERS, "Finalizar todos os que estão com ele…");
                }
                menu.line();
            }
            SENSORS if row.target != Target::Nothing => {
                if !worded(&row.key) {
                    menu.item(SET_LIMIT, "Limites e aviso deste sensor…");
                }
                if let Target::Sensor(key) = &row.target {
                    menu.check(IN_POPUP, "Mostrar no popup", with(|app| crate::tray::chosen(&app.config).contains(key)).unwrap_or(false));
                }
                menu.line();
            }
            _ => {}
        }
        match &row.target {
            Target::Task16(..) => {
                menu.item(KILL, "Encerrar tarefa").line();
            }
            Target::Service(service) => {
                menu.item(START_SERVICE, "Iniciar serviço").item(STOP_SERVICE, "Parar serviço").item(RESTART_SERVICE, "Reiniciar serviço");
                let kinds = Menu::popup();
                let now = if page == AUTORUNS { crate::services::start_of(service) } else { row.cells[2].text.clone() };
                // Os dois primeiros só servem aos drivers: um serviço já automático nunca está neles.
                for (i, name) in START.iter().enumerate().filter(|(i, name)| *i > 1 || page == DRIVERS || tr(name) == now) {
                    kinds.check(START_TYPE + i, name, tr(name) == now);
                }
                menu.sub("Tipo de inicialização", kinds).line();
            }
            Target::Session(_) => {
                menu.item(DISCONNECT, "Desconectar…").item(LOGOFF, "Fazer logoff…").line();
            }
            _ => {}
        }
        if row.pid != 0 {
            if page != PROCESSES {
                menu.item(GO_PROCESS, "Ir para o processo");
            }
            if page != MODULES {
                menu.item(KILL, "Finalizar processo").item(KILL_TREE, "Finalizar árvore do processo");
                let levels = Menu::popup();
                let now = crate::sys::priority(row.pid);
                // As intermediárias só existem do Windows 2000 em diante.
                for (i, (_, name)) in PRIORITIES.iter().enumerate().filter(|(_, (class, _))| *class < 0x4000 || windows().major >= 5) {
                    levels.check(PRIORITY + i, name, *name == now);
                }
                menu.sub("Prioridade do processo", levels);
            }
        }
        let program = program_of(page, &row);
        if let Some(program) = &program {
            let alerts = crate::alerts::menu(ALERT, program);
            alerts.line().item(KEPT, crate::keeplist::OPEN);
            menu.sub("Avisar quando…", alerts);
        }
        if row.pid != 0 || program.is_some() {
            menu.line();
        }
        menu.item(DETAILS, "Detalhes…");
        if pages::folder(&row.path).is_some() {
            menu.item(FOLDER, "Explorar pasta do arquivo").item(PROPERTIES, "Propriedades do arquivo").item(WHO, who::LABEL);
            if page == PROCESSES && row.path.to_ascii_lowercase().ends_with(".exe") {
                menu.item(START_WITH, newitem::PROCESS_LABEL);
            }
            menu.line();
        }
        menu.with_key(COPY, "Copiar linha", "Ctrl+C");
    }
    if page == SENSORS {
        menu.item(ALL_LIMITS, "Limite de cada sensor…");
        let external = window::selected().is_some_and(|row| row.target != Target::Nothing && row.key.starts_with(crate::outside::GROUP) && !worded(&row.key));
        let ours = window::selected().is_some_and(|row| row.target != Target::Nothing && !row.key.starts_with(crate::outside::GROUP) && !worded(&row.key));
        if external {
            menu.item(ON_ICON, "Mostrar no ícone da fonte dele (primeiro sensor)").item(ON_ICON + 1, "Mostrar no ícone da fonte dele (segundo sensor)");
        }
        if ours {
            // Um ícone de sensores ou vários, cada um no seu nó.
            let slots = with(|app| trayicons::heats(&app.config)).unwrap_or_default();
            for (at, slot) in slots.iter().enumerate() {
                let places = Menu::popup();
                for (place, name) in slot.def().labels.iter().enumerate() {
                    places.item(ON_HEAT + at * 2 + place, name);
                }
                menu.sub_literal(&slot.label(), places, false);
            }
            if slots.len() < trayicons::MOST_HEAT {
                menu.item(NEW_HEAT, "Mostrar num ícone só dele");
            }
        }
        menu.item(OUTSIDE, crate::outsidebox::LABEL);
    }
    if page == CONNECTIONS {
        menu.check(OWNERS, owners::LABEL, owners::on());
        menu.check(REPLIES, "Medir as respostas da rede e do roteador", crate::network::asks());
    }
    if page == AUTORUNS {
        menu.item(NEW_ENTRY, newitem::LABEL);
    }
    if page == FILES {
        menu.check(IN_EXPLORER, shell::LABEL, shell::on());
    }
    if page == HISTORY {
        menu.item(CLEAR_HISTORY, "Limpar o histórico");
    }
    if page == USAGE {
        menu.item(CLEAR_USAGE, "Limpar o que foi guardado…").item(USAGE_OPTIONS, "Opções do histórico…");
    }
    let chosen = menu.ask_at(main, at);
    if chosen != 0 {
        act(main, chosen);
    }
}

/// Põe um sensor num dos lugares de um ícone, e o liga.
fn on_icon(slot: &Slot, place: usize, key: &str) {
    crate::app::change(|config| {
        config.set(&slot.key(trayicons::PLACES[place]), key);
        config.set(&slot.show_key(), 1);
    });
    with(|app| app.read_sensors());
    crate::outsidebox::tick();
    crate::tray::update();
}

pub fn act(main: H, action: usize) {
    if action == CLEAR_HISTORY {
        with(|app| app.sys.events.clear());
        crate::noted::clear();
        return window::refresh(true);
    }
    if action == OWNERS || action == REPLIES {
        let (key, on) = if action == OWNERS { (owners::KEY, !owners::on()) } else { (crate::network::MEASURE, !crate::network::asks()) };
        if on && action == OWNERS && !confirm(main, &tr(owners::NOTICE)) {
            return;
        }
        crate::app::change(|config| config.set(key, u32::from(on)));
        return window::refresh(true);
    }
    if action == IN_EXPLORER {
        return shell::set(main, !shell::on());
    }
    if action == NEW_ENTRY {
        return newitem::open(main, "");
    }
    if action == ALL_LIMITS {
        return limitbox::choose(main);
    }
    if action == CLEAR_USAGE {
        let question = [tr("Limpar o que foi guardado?"), tr("O uso de cada programa nas últimas horas, nos últimos dias e nos últimos meses se perde.")];
        if confirm(main, &question.join("\r\n\r\n")) {
            crate::usage::clear();
            window::refresh(true);
        }
        return;
    }
    if action == USAGE_OPTIONS {
        return crate::options::open_at(main, crate::options::HISTORY_TAB);
    }
    if action == KEPT {
        return crate::keeplist::open(main);
    }
    if action == OUTSIDE {
        return crate::outsidebox::open(main);
    }
    let (Some(page), Some(row)) = (with(|app| app.page), window::selected()) else { return };
    if (ALERT..ALERT + crate::alerts::COMMANDS).contains(&action) {
        if let Some(program) = program_of(page, &row) {
            crate::alerts::chosen(action - ALERT, &program);
        }
        return;
    }
    if let Some(place) = action.checked_sub(ON_ICON).filter(|place| *place < 2) {
        let Some((source, _)) = row.key.strip_prefix(crate::outside::GROUP).and_then(|rest| rest.split_once('|')) else { return };
        return on_icon(&Slot::source(source), place, &row.key);
    }
    if let Some(at) = action.checked_sub(ON_HEAT).filter(|at| *at < trayicons::MOST_HEAT * 2) {
        if let Some(slot) = with(|app| trayicons::heats(&app.config)).and_then(|slots| slots.into_iter().nth(at / 2)) {
            on_icon(&slot, at % 2, &row.key);
        }
        return;
    }
    if action == NEW_HEAT {
        crate::app::change(|config| drop(trayicons::add_heat(config, &row.key)));
        with(|app| app.read_sensors());
        return crate::tray::update();
    }
    let action = match action {
        MAIN if page == TASKS || page == pages::WINDOWS => SWITCH,
        MAIN if page == UNINSTALL => UNINSTALL_IT,
        MAIN if page == SENSORS && !worded(&row.key) => SET_LIMIT,
        MAIN => DETAILS,
        DELETE_KEY => match page {
            AUTORUNS => REMOVE_ENTRY,
            UNINSTALL => UNINSTALL_IT,
            CONNECTIONS => CLOSE_CONNECTION,
            PROCESSES | TASKS => KILL,
            _ => return,
        },
        other => other,
    };
    let name = row.cells.first().map(|c| c.text.trim().to_string()).unwrap_or_default();
    let done = match action {
        MEASURE => {
            if let Some(folder) = row.cells.get(6).and_then(|cell| crate::measure::folder(&cell.text)) {
                if !crate::measure::start(&folder) {
                    tell(main, &tr("Ainda está medindo outra pasta."));
                }
            }
            return;
        }
        COPY => {
            let text = row.cells.iter().map(|c| c.text.trim()).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\t");
            copy(main, &text);
            return;
        }
        DETAILS => return details::open(main, &row),
        KILL | KILL_TREE if row.pid != 0 => {
            let victims = if action == KILL { Vec::from([row.pid]) } else { family(row.pid) };
            let names = victims.iter().map(|pid| with(|app| app.sys.process_name(*pid)).unwrap_or_default()).collect::<Vec<_>>().join(", ");
            if !confirm(main, &fill("Finalizar {0}?", &[&names])) {
                return;
            }
            victims.into_iter().fold(true, |ok, pid| kill(pid) && ok)
        }
        FOLDER => match pages::folder(&row.path) {
            // A pasta com o arquivo já marcado.
            Some(_) => return run(main, "explorer.exe", &format!("/select,{}", row.path)),
            None => return,
        },
        IN_POPUP => {
            if let Target::Sensor(key) = &row.target
                && !crate::tray::choose(key)
            {
                tell(main, &fill("O popup mostra até {0} sensores.", &[&crate::tray::MOST.to_string()]));
            }
            return;
        }
        SET_LIMIT => {
            if let Target::Sensor(key) = &row.target {
                limitbox::open(main, key);
            }
            return;
        }
        WHO => return who::open(main, &row.path),
        START_WITH => return newitem::open(main, &row.path),
        RUN_ENTRY => return run(main, &executable(&row.command), arguments(&row.command)),
        SWITCH_ENTRY => newitem::switch(&row.target),
        ASK_HOLDER | END_HOLDER | END_HOLDERS => {
            let holders = crate::handles::holders(&row);
            let holders = if action == END_HOLDERS { &holders[..] } else { &holders[..holders.len().min(1)] };
            let path = row.cells.get(crate::handles::PATH).map_or("", |cell| cell.text.as_str());
            if if action == ASK_HOLDER { who::ask_to_close(main, holders) } else { who::end(main, path, holders) } {
                window::refresh(true);
            }
            return;
        }
        PROPERTIES if row.path.contains('\\') => properties(main, &row.path),
        GO_PROCESS => {
            window::select(PROCESSES);
            return window::choose(&pages::process_key(row.pid));
        }
        POINT_OUT if row.window != 0 => {
            if !crate::windowlist::locate::point_out(row.window) {
                tell(main, &tr("Ela não está à vista: minimizada, oculta, em outra área de trabalho ou fora de todos os monitores."));
            }
            return;
        }
        BRING if row.window != 0 => {
            crate::windowlist::locate::bring(row.window);
            true
        }
        NEXT_MONITOR if row.window != 0 => {
            crate::windowlist::locate::next_monitor(row.window);
            true
        }
        TOPMOST if row.window != 0 => unsafe {
            let on = GetWindowLongA(row.window, -20) & 8 != 0;
            SetWindowPos(row.window, if on { -2 } else { -1 }, 0, 0, 0, 0, 0x13) != 0
        },
        _ if (OPACITY..OPACITY + OPACITIES.len()).contains(&action) && row.window != 0 => unsafe {
            let (style, percent) = (GetWindowLongA(row.window, -20), OPACITIES[action - OPACITY]);
            // `WS_EX_LAYERED`, sem mexer em quem já se desenha assim.
            if style & 0x8_0000 == 0 {
                SetWindowLongA(row.window, -20, style | 0x8_0000);
            }
            SetLayeredWindowAttributes(row.window, 0, (percent * 255 / 100) as u8, 2) != 0
        },
        SWITCH | SHOW | HIDE | MINIMIZE | MAXIMIZE | RESTORE | CLOSE if row.window != 0 => unsafe {
            match action {
                SWITCH => {
                    if IsIconic(row.window) != 0 {
                        ShowWindow(row.window, 9);
                    }
                    SetForegroundWindow(row.window) != 0
                }
                CLOSE => PostMessageA(row.window, 0x10, 0, 0) != 0,
                _ => {
                    let how = [(SHOW, 5), (HIDE, 0), (MINIMIZE, 6), (MAXIMIZE, 3)].iter().find(|(a, _)| *a == action).map_or(9, |(_, how)| *how);
                    ShowWindow(row.window, how);
                    true
                }
            }
        },
        _ if (PRIORITY..PRIORITY + PRIORITIES.len()).contains(&action) => unsafe {
            let process = OpenProcess(0x200, 0, row.pid);
            let ok = process != 0 && SetPriorityClass(process, PRIORITIES[action - PRIORITY].0) != 0;
            CloseHandle(process);
            ok
        },
        _ => match &row.target {
            Target::Service(service) => match change_service(main, service, &name, action) {
                Some(done) => done,
                None => return,
            },
            Target::Task16(host, task) if action == KILL => {
                // Só ele termina: o processo em que mora tem os outros programas de 16 bits.
                if !confirm(main, &fill("Finalizar {0}?", &[&name])) {
                    return;
                }
                unsafe { VDMTerminateTaskWOW(*host, *task) != 0 }
            }
            target @ (Target::Handle(..) | Target::Remote(..)) if action == CLOSE_HANDLE => {
                let path = row.cells.get(crate::handles::PATH).map_or("", |cell| cell.text.as_str());
                if who::release(main, target, &name, path, !row.path.is_empty()) {
                    window::refresh(true);
                }
                return;
            }
            Target::Connection(entry) if action == CLOSE_CONNECTION => (unsafe { SetTcpEntry(entry.as_ptr()) }) == 0,
            Target::Value(root, key, value) if action == REMOVE_ENTRY => {
                if !confirm(main, &fill("Excluir \"{0}\" da inicialização?", &[value])) {
                    return;
                }
                Key::edit(*root, key).is_some_and(|key| key.delete(value))
            }
            Target::File(path) if action == REMOVE_ENTRY => {
                if !confirm(main, &fill("Excluir \"{0}\" da inicialização?", &[&name])) {
                    return;
                }
                recycle(main, path)
            }
            Target::Session(session) if action == LOGOFF || action == DISCONNECT => {
                let question = if action == LOGOFF { "Fazer logoff de {0}?" } else { "Desconectar a sessão de {0}?" };
                if !confirm(main, &fill(question, &[&name])) {
                    return;
                }
                unsafe { (if action == LOGOFF { WTSLogoffSession(0, *session, 0) } else { WTSDisconnectSession(0, *session, 0) }) != 0 }
            }
            _ if action == UNINSTALL_IT && !row.command.is_empty() => {
                if confirm(main, &fill("Desinstalar {0}?", &[&name])) {
                    run(main, &executable(&row.command), arguments(&row.command));
                }
                return;
            }
            _ => return,
        },
    };
    if !done {
        tell(main, &fill("Não foi possível concluir a operação em {0}.", &[&name]));
    }
    window::refresh(true);
}

/// O processo e todos os que ele abriu, do mais novo para o mais velho.
fn family(pid: u32) -> Vec<u32> {
    let mut list = Vec::from([pid]);
    with(|app| {
        let mut at = 0;
        while at < list.len() {
            let above = list[at];
            let born = app.sys.process(above).map_or(0, |p| p.started);
            list.extend(app.sys.processes.iter().filter(|p| p.parent == above && p.pid != above && p.started >= born).map(|p| p.pid).filter(|p| !list.contains(p)).collect::<Vec<_>>());
            at += 1;
        }
    });
    list.reverse();
    list
}

pub fn kill(pid: u32) -> bool {
    unsafe {
        let process = OpenProcess(1, 0, pid);
        if process == 0 {
            return false;
        }
        let ok = TerminateProcess(process, 1) != 0;
        CloseHandle(process);
        ok
    }
}

/// O que vem depois do executável numa linha de comando.
fn arguments(command: &str) -> &str {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split_once('"').map_or("", |(_, rest)| rest.trim());
    }
    let lower = command.to_ascii_lowercase();
    let end = [".exe", ".com", ".bat"].iter().filter_map(|e| lower.find(e).map(|at| at + 4)).min();
    end.or(command.find(' ')).map_or("", |end| command[end..].trim())
}

/// Abre um programa ou documento, e avisa se não deu.
pub fn run(main: H, file: &str, parameters: &str) {
    let (verb, name, parameters) = (z("open"), z(file), z(parameters));
    let result = aw!(ShellExecuteA / ShellExecuteW(main, verb.ptr(), name.ptr(), parameters.ptr(), core::ptr::null(), 1));
    if result <= 32 {
        tell(main, &fill("Não foi possível abrir \"{0}\"", &[file]));
    }
}

fn properties(main: H, path: &str) -> bool {
    let (verb, name) = (z("properties"), z(path));
    // SHELLEXECUTEINFO, pedindo o verbo ao menu do próprio arquivo.
    let mut info = [60usize, 0xC, main, verb.at(), name.at(), 0, 0, 5, 0, 0, 0, 0, 0, 0, 0];
    aw!(ShellExecuteExA / ShellExecuteExW(&mut info)) != 0
}

/// Manda um arquivo para a Lixeira.
fn recycle(main: H, path: &str) -> bool {
    // A lista de arquivos termina num texto vazio.
    let from = z(&format!("{path}\0"));
    // SHFILEOPSTRUCT sem folgas: apagar, podendo desfazer, sem perguntar de novo.
    let mut request = [0u8; 32];
    for (at, value) in [(0, main as u32), (4, 3), (8, from.at() as u32), (16, 0x54)] {
        request[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    aw!(SHFileOperationA / SHFileOperationW(request.as_mut_ptr())) == 0
}

/// Uma ação sobre um serviço; `None` se a pessoa desistiu.
fn change_service(main: H, service: &str, name: &str, action: usize) -> Option<bool> {
    let kind = (START_TYPE..START_TYPE + START.len()).contains(&action).then(|| action - START_TYPE);
    if let Some(kind) = kind {
        if !confirm(main, &fill("Mudar a inicialização de \"{0}\" para {1}?", &[name, &tr(START[kind])])) {
            return None;
        }
    } else if matches!(action, STOP_SERVICE | RESTART_SERVICE) {
        let what = tr(if action == STOP_SERVICE { "Parar serviço" } else { "Reiniciar serviço" });
        if !confirm(main, &format!("{what}: {name}?")) {
            return None;
        }
    } else if action != START_SERVICE {
        return None;
    }
    Some(control_service(service, kind, action))
}

/// Para um serviço, sem perguntar.
pub fn stop_service(service: &str) -> bool {
    control_service(service, None, STOP_SERVICE)
}

fn control_service(service: &str, kind: Option<usize>, action: usize) -> bool {
    let wanted = crate::text::utf16(service);
    unsafe {
        let manager = OpenSCManagerA(0, 0, 1);
        // Consultar, mudar, iniciar e parar.
        let access = if kind.is_some() { 2 } else { 0x4 | 0x10 | 0x20 };
        let handle = OpenServiceW(manager, wanted.as_ptr(), access);
        let state = || {
            let mut status = [0u32; 7];
            QueryServiceStatus(handle, status.as_mut_ptr());
            status[1]
        };
        let stop = || {
            let mut status = [0u32; 7];
            if ControlService(handle, 1, status.as_mut_ptr()) == 0 {
                return false;
            }
            for _ in 0..50 {
                if state() == 1 {
                    return true;
                }
                Sleep(100);
            }
            false
        };
        let ok = handle != 0
            && match kind {
                Some(kind) => ChangeServiceConfigW(handle, u32::MAX, kind as u32, u32::MAX, 0, 0, 0, 0, 0, 0, 0) != 0,
                None => (action == START_SERVICE || state() == 1 || stop()) && (action == STOP_SERVICE || StartServiceA(handle, 0, 0) != 0),
            };
        CloseServiceHandle(handle);
        CloseServiceHandle(manager);
        ok
    }
}

/// Logoff, reinício ou desligamento, depois de confirmar.
pub fn end_session(main: H, question: &str, flags: u32) {
    if !confirm(main, &tr(question)) {
        return;
    }
    unsafe {
        let mut token = 0;
        if windows().nt && OpenProcessToken(GetCurrentProcess(), 0x28, &mut token) != 0 {
            crate::sys::enable(token, b"SeShutdownPrivilege\0");
            CloseHandle(token);
        }
        if ExitWindowsEx(flags, 0) == 0 {
            tell(main, &fill("Não foi possível concluir a operação em {0}.", &[&crate::pages::computer_name()]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argumentos() {
        assert_eq!(arguments("\"C:\\a b\\un.exe\" /S"), "/S");
        assert_eq!(arguments("C:\\WINDOWS\\UNINST.EXE -fC:\\x"), "-fC:\\x");
        assert_eq!(arguments("rundll32 setupapi,X"), "setupapi,X");
        assert_eq!(arguments("a.exe"), "");
    }
}
