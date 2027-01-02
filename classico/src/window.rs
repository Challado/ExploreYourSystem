//! A janela principal: navegação, lista, filtro, menu e barra de status.
//!
//! A lista pede cada texto na hora de pintar (`LVN_GETDISPINFO`), que é o que
//! todo Windows desde o 95 aceita. Assim uma leitura nova só troca `rows` e manda
//! repintar as linhas que mudaram: sem piscar e sem perder a seleção.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::{Controls, px, save, with};
use crate::pages::{self, CHARTS, Node, PAGES, PROCESSES, Row};
use crate::sys::permille;
use crate::text::*;
use crate::ui::*;
use crate::win::*;
use crate::{actions, aw, charts, divider, options};

pub const CLASS: &str = "ExploreYourSystemClassicoJanela";
pub const CHART_CLASS: &str = "ExploreYourSystemClassicoGraficos";

pub const SPEEDS: [(&str, u32); 4] = [("Rápida (0,5 s)", 500), ("Normal (1 s)", 1000), ("Lenta (2 s)", 2000), ("Pausada", 0)];

const EXIT: usize = 1;
const OPTIONS: usize = 2;
const ABOUT: usize = 3;
const REFRESH: usize = 4;
const CONTENT: usize = 5;
const NAV_TABS: usize = 6;
const NAV_TREE: usize = 7;
const TOPMOST: usize = 8;
const STATUS: usize = 9;
const STATUS_PART: usize = 100;
const TREE: usize = 10;
const SAVE_LIST: usize = 11;
const LOCK: usize = 12;
const LOGOFF: usize = 13;
const REBOOT: usize = 14;
const SHUTDOWN: usize = 15;
const CLOSE: usize = 16;
const SET_LIMIT: usize = 17;
const RESTORE: usize = 18;
const SPEED: usize = 20;
const VISIBLE: usize = 140;
const KEPT: usize = 19;
const WHO: usize = 22 + SPEEDS.len();
const START: usize = 23 + SPEEDS.len();
const OUTSIDE: usize = 21 + SPEEDS.len();
const TOOLS: usize = 60;
const LANGUAGE: usize = 200;
/// Daqui em diante, os comandos do menu "Partes da página".
pub const PARTS: usize = 0x7000;
const PART_SIZES: usize = PARTS + divider::PARTS.len();

/// Os utilitários do Windows: só entram no menu os que este tem.
const UTILITIES: [(&str, &str); 14] = [
    // Monitoramento
    ("Gerenciador de Tarefas", "taskmgr.exe"),
    ("Monitor de Recursos", "rsrcmtr.exe"),
    ("Monitor de Desempenho", "perfmon.exe"),
    ("Monitor do Sistema", "sysmon.exe"),
    ("Visualizador de Eventos", "eventvwr.exe"),
    // Configurações
    ("Gerenciamento do Computador", "compmgmt.msc"),
    ("Gerenciador de Dispositivos", "devmgmt.msc"),
    ("Gerenciamento de Disco", "diskmgmt.msc"),
    ("Configuração do Sistema", "msconfig.exe"),
    ("Painel de Controle", "control.exe"),
    // Ferramentas
    ("Editor do Registro", "regedit.exe"),
    ("Informações do Sistema", "winmsd.exe"),
    ("Prompt de Comando", "cmd.exe"),
    ("MS-DOS", "command.com"),
];

/// Os submenus de `UTILITIES`, na ordem: o nome e quantos são de cada um.
const UTILITY_GROUPS: [(&str, usize); 3] = [("Monitoramento", 5), ("Configurações", 5), ("Ferramentas", 4)];

/// Abre a janela, ou traz para a frente a que já está aberta.
pub fn open() {
    let main = with(|app| app.main).unwrap_or(0);
    if main != 0 {
        unsafe {
            ShowWindow(main, if IsIconic(main) != 0 { 9 } else { 5 });
            SetForegroundWindow(main);
        }
        return;
    }
    let Some((area, topmost, maximized)) = with(|app| {
        let c = &app.config;
        let place = centered(c.number("window.width", app.px(780)), c.number("window.height", app.px(540)));
        let work = work_area();
        let (x, y) = (c.number("window.left", place.left), c.number("window.top", place.top));
        let inside = x >= work.left && y >= work.top && x + place.width() <= work.right && y + place.height() <= work.bottom;
        let area = if inside { Rect::new(x, y, x + place.width(), y + place.height()) } else { place };
        (area, c.on("window.topmost", false), c.on("window.maximized", false))
    }) else {
        return;
    };
    let main = window(CLASS, TITLE, 0x02CF_0000, if topmost { 8 } else { 0 }, area, 0, 0);
    if main == 0 {
        return;
    }
    with(|app| app.main = main);
    build();
    unsafe {
        ShowWindow(main, if maximized { 3 } else { 5 });
        SetForegroundWindow(main);
        UpdateWindow(main);
    }
}

/// Refaz a janela aberta (o idioma ou a navegação mudou).
pub fn reopen() {
    let main = with(|app| app.main).unwrap_or(0);
    if main != 0 {
        unsafe { DestroyWindow(main) };
        open();
    }
}

fn visible_pages() -> Vec<usize> {
    let list = with(|app| (0..PAGES.len()).filter(|&i| page_visible(app, i)).collect::<Vec<_>>()).unwrap_or_default();
    if list.is_empty() { Vec::from([PROCESSES]) } else { list }
}

pub fn page_visible(app: &crate::app::App, page: usize) -> bool {
    app.config.on(&format!("page.{}", PAGES[page].key), true)
}

fn build() {
    let Some((main, font, bold, tree, status)) = with(|app| (app.main, app.font, app.bold, app.config.on("nav.tree", false), app.config.on("window.status", true))) else { return };
    let none = Rect::default();
    let nav = if tree { control("SysTreeView32", "", 0x1_0027, none, main, 0, font) } else { control("SysTabControl32", "", 0x1_0240, none, main, 0, font) };
    let divider = if tree { control(divider::CLASS, "", 0, none, main, 0, font) } else { 0 };
    let title = control("STATIC", "", 0x80, none, main, 0, bold);
    let hint = control("STATIC", &tr("Filtrar (Ctrl+F)"), 0x82, none, main, 0, font);
    let filter = control("EDIT", "", 0x1_0080, none, main, 1, font);
    // Relatório, seleção sempre visível, uma linha por vez, imagens emprestadas.
    let list = control("SysListView32", "", 0x1_004D, none, main, 2, font);
    send(list, 0x1036, 0, 0x420); // linha inteira, e o texto cortado numa dica
    let chart = control(CHART_CLASS, "", 0, none, main, 0, font);
    let choose = control("BUTTON", &tr("O que esta página mostra…"), 0x1_0000, none, main, CONTENT, font);
    let status = if status { control("msctls_statusbar32", "", 0x100, none, main, 0, font) } else { 0 };
    with(|app| {
        app.controls = Controls { nav, divider, title, hint, filter, list, chart, choose, status };
        app.filter.clear();
        app.columns.clear();
        app.rows.clear();
        app.loaded.clear();
    });
    fill_navigation(nav, tree);
    rebuild_menu();
    let saved = with(|app| app.config.get("page").and_then(|key| PAGES.iter().position(|p| p.key == key))).flatten();
    let pages = visible_pages();
    select(saved.filter(|p| pages.contains(p)).unwrap_or(if pages.contains(&PROCESSES) { PROCESSES } else { pages[0] }));
    layout();
}

fn fill_navigation(nav: H, tree: bool) {
    if !tree {
        for (i, page) in visible_pages().into_iter().enumerate() {
            let name = tz(PAGES[page].name);
            let item = [9usize, 0, 0, name.at(), 0, 0, page];
            send_text(nav, 0x1307, 0x133E, i, item.as_ptr() as isize);
        }
        return;
    }
    for (branch, group) in pages::BRANCHES.into_iter().enumerate() {
        let pages: Vec<usize> = visible_pages().into_iter().filter(|p| PAGES[*p].branch == branch).collect();
        if pages.is_empty() {
            continue;
        }
        let insert = |parent: isize, name: &str, page: usize| {
            let name = tz(name);
            // Pai, "no fim", e o item: texto e número.
            let item = [parent as usize, 0xFFFF_0002, 5, 0, 0, 0, name.at(), 0, 0, 0, 0, page];
            send_text(nav, 0x1100, 0x1132, 0, item.as_ptr() as isize)
        };
        let root = insert(0, group, usize::MAX);
        for page in pages {
            insert(root, PAGES[page].name, page);
        }
        send(nav, 0x1102, 2, root);
    }
}

/// Marca na navegação a página escolhida por outro caminho.
fn mark_navigation(nav: H, tree: bool, page: usize) {
    if !tree {
        if let Some(at) = visible_pages().iter().position(|p| *p == page) {
            send(nav, 0x130C, at, 0);
        }
        return;
    }
    let mut root = send(nav, 0x110A, 0, 0);
    while root != 0 {
        let mut item = send(nav, 0x110A, 4, root);
        while item != 0 {
            let mut ask = [4usize, item as usize, 0, 0, 0, 0, 0, 0, 0, 0];
            send_text(nav, 0x110C, 0x113E, 0, ask.as_mut_ptr() as isize);
            if ask[9] == page {
                send(nav, 0x110B, 9, item);
                return;
            }
            item = send(nav, 0x110A, 1, item);
        }
        root = send(nav, 0x110A, 1, root);
    }
}

pub fn layout() {
    let Some((main, unit, tree, page, wanted, navigation, top)) = with(|app| {
        let c = &app.config;
        (app.main, app.unit, c.on("nav.tree", false), app.page, c.get(divider::WIDTH).and_then(|v| v.parse().ok()), c.on(divider::NAVIGATION, true), c.on(divider::TOP, true))
    }) else {
        return;
    };
    let Some(c) = with(|app| Controls { ..app.controls }) else { return };
    if c.list == 0 {
        return;
    }
    let mut area = client(main);
    if c.status != 0 {
        send(c.status, 5, 0, 0);
        let mut bar = Rect::default();
        unsafe { GetWindowRect(c.status, &mut bar) };
        area.bottom -= bar.height();
    }
    let s = |v: i32| v * unit / 13;
    let charts = page == CHARTS;
    let shown = [(c.nav, navigation), (c.divider, navigation), (c.title, top), (c.hint, top && !charts), (c.filter, top && !charts), (c.choose, top && charts), (c.list, !charts), (c.chart, charts)];
    for (window, on) in shown.into_iter().filter(|(window, _)| *window != 0) {
        unsafe { ShowWindow(window, if on { 5 } else { 0 }) };
    }
    if !navigation {
        // A página fica com a janela inteira.
    } else if tree {
        let (width, thick) = (divider::split(wanted, area.width(), unit), s(divider::THICK));
        place(c.nav, Rect { right: width, ..area });
        place(c.divider, Rect { left: width, right: width + thick, ..area });
        area.left = width + thick;
    } else {
        // As abas ocupam quantas linhas precisarem: nenhuma some.
        place(c.nav, Rect { bottom: area.bottom, ..area });
        let mut inside = area;
        send(c.nav, 0x1328, 0, &mut inside as *mut Rect as isize);
        let height = inside.top - area.top;
        place(c.nav, Rect { bottom: area.top + height, ..area });
        area.top += height;
    }
    if !top {
        return place(if charts { c.chart } else { c.list }, area);
    }
    let (gap, row) = (s(6), s(21));
    let filter = s(190).min(area.width() / 2);
    let title = Rect::new(area.left + gap, area.top + gap + s(3), area.right - filter - gap * 2, area.top + gap + row);
    // O nome da página cede o lugar: numa janela estreita, o do filtro some antes.
    let hint = Rect { left: title.right - s(120), ..title };
    let both = hint.left > title.left + s(150);
    place(c.hint, if both { hint } else { Rect::default() });
    place(c.title, if both { Rect { right: hint.left, ..title } } else { title });
    for right in [c.filter, c.choose] {
        place(right, Rect::new(area.right - filter - gap, area.top + gap, area.right - gap, area.top + gap + row));
    }
    area.top += row + gap * 2;
    place(if charts { c.chart } else { c.list }, area);
}

/// Uma parte mudou de tamanho, apareceu ou sumiu: o que se mexeu se pinta inteiro, que um
/// controle passa por cima do outro no caminho.
pub fn rearrange() {
    layout();
    unsafe { RedrawWindow(with(|app| app.main).unwrap_or(0), core::ptr::null(), 0, 0x1 | 0x4 | 0x80 | 0x100) };
}

/// Passa para uma página.
pub fn select(page: usize) {
    let Some((c, tree, before)) = with(|app| (Controls { ..app.controls }, app.config.on("nav.tree", false), app.page)) else { return };
    remember_widths();
    with(|app| {
        app.page = page;
        let key = PAGES[page].key;
        let (column, down) = (app.config.number(&format!("{key}.sort"), PAGES[page].sort), app.config.on(&format!("{key}.down"), false));
        app.sort = (column, down);
        app.filter.clear();
        app.loaded.clear();
    });
    if before != page || with(|app| app.config.get("page").is_none()) == Some(true) {
        save("page", PAGES[page].key);
    }
    set_text(c.filter, "");
    set_text(c.title, &tr(PAGES[page].name));
    mark_navigation(c.nav, tree, page);
    let charts = page == CHARTS;
    layout();
    if charts {
        update_status();
    } else {
        build_columns(c.list);
        // Numa máquina lenta a leitura demora: mostra logo a página e a ampulheta.
        unsafe {
            RedrawWindow(with(|app| app.main).unwrap_or(0), core::ptr::null(), 0, 0x180);
            let before = SetCursor(LoadCursorA(0, 32514));
            refresh(true);
            SetCursor(before);
        }
    }
}

/// As colunas que aparecem nesta página: as escolhidas, ou as de costume.
fn chosen_columns(app: &crate::app::App) -> Vec<usize> {
    let page = &PAGES[app.page];
    let saved = app.config.get(&format!("{}.columns", layout_key(app.page))).map(|text| text.split(',').filter_map(|v| v.parse().ok()).filter(|i| *i < page.columns.len()).collect::<Vec<usize>>());
    saved.filter(|list| !list.is_empty()).unwrap_or_else(|| {
        let mut usual: Vec<usize> = (0..page.columns.len()).filter(|&i| page.columns[i].shown).collect();
        usual.sort_by_key(|&column| pages::place_of(app.page, column));
        usual
    })
}

/// Onde ficam as colunas de uma página. As da Rede mudaram: as medidas da lista
/// antiga não servem para elas.
fn layout_key(page: usize) -> &'static str {
    if page == pages::NETWORK { "network.tree" } else { PAGES[page].key }
}

fn width_key(page: usize, column: usize) -> String {
    format!("{}.width{column}", layout_key(page))
}

fn build_columns(list: H) {
    send(list, 0x000B, 0, 0);
    let old = with(|app| {
        app.rows.clear();
        core::mem::take(&mut app.columns).len()
    })
    .unwrap_or(0);
    send(list, 0x1009, 0, 0);
    for _ in 0..old {
        send(list, 0x101C, 0, 0);
    }
    let Some((page, columns, widths)) = with(|app| {
        let columns = chosen_columns(app);
        let widths: Vec<i32> = columns.iter().map(|&i| app.config.number(&width_key(app.page, i), app.px(PAGES[app.page].columns[i].width))).collect();
        app.columns = columns.clone();
        app.listed = app.page;
        (app.page, columns, widths)
    }) else {
        return;
    };
    for (at, (&column, width)) in columns.iter().zip(widths).enumerate() {
        let spec = &PAGES[page].columns[column];
        let name = tz(spec.name);
        // Alinhamento, largura e texto. A primeira é sempre à esquerda.
        let item = [7usize, (spec.right && at > 0) as usize, width as usize, name.at(), 0, 0];
        send_text(list, 0x101B, 0x1061, at, item.as_ptr() as isize);
    }
    // Ícones só onde as linhas são arquivos.
    let with_icons = !matches!(page, pages::NETWORK | pages::SENSORS | pages::HARDWARE | pages::DISKS | pages::GPU | pages::INFO | pages::USERS);
    let images = if with_icons { file_icon("").0 } else { 0 };
    send(list, 0x1003, 1, images as isize);
    send(list, 0x000B, 1, 0);
    unsafe { InvalidateRect(list, core::ptr::null(), 1) };
}

/// Guarda as larguras que a pessoa mudou.
pub fn remember_widths() {
    let Some((list, page, columns)) = with(|app| (app.controls.list, app.listed, app.columns.clone())) else { return };
    if list == 0 {
        return;
    }
    let widths: Vec<i32> = (0..columns.len()).map(|at| send(list, 0x101D, at, 0) as i32).collect();
    let changed = with(|app| {
        let mut changed = false;
        for (&column, width) in columns.iter().zip(widths) {
            let key = width_key(page, column);
            if width != app.config.number(&key, app.px(PAGES[page].columns[column].width)) {
                app.config.set(&key, width);
                changed = true;
            }
        }
        changed && !app.config.save()
    });
    let _ = changed;
}

/// A pessoa segura a lista, com Ctrl, para ler ou clicar no que não para quieto?
pub fn held() -> bool {
    let main = with(|app| if app.page == CHARTS { 0 } else { app.main }).unwrap_or(0);
    main != 0 && unsafe { GetAsyncKeyState(0x11) < 0 && GetForegroundWindow() == main }
}

fn paused(app: &crate::app::App) -> bool {
    SPEEDS.get(app.config.number("speed", 1) as usize).is_some_and(|(_, ms)| *ms == 0)
}

/// Relê a página se já passou o tempo dela (ou se `now`), e mostra.
pub fn refresh(now: bool) {
    if let Some(chart) = with(|app| (now && app.page == CHARTS).then_some(app.controls.chart)).flatten() {
        unsafe { InvalidateRect(chart, core::ptr::null(), 0) };
        return update_status();
    }
    let due = with(|app| {
        let page = app.page;
        let passed = unsafe { GetTickCount() }.wrapping_sub(app.loaded_at);
        let every = PAGES[page].every * 1000;
        if pages::apart(page) {
            if now {
                crate::signature::recheck();
            }
            let Some(rows) = crate::fetch::poll(app.owner, page, now, || app.sys.processes.iter().map(|p| p.pid).collect()) else {
                // Na primeira vez, até chegar a resposta.
                let waiting = now && app.loaded.is_empty();
                if waiting {
                    app.loaded = pages::message("Lendo…", PAGES[page].columns.len());
                }
                return waiting;
            };
            (app.loaded, app.loaded_at) = (rows, unsafe { GetTickCount() });
            crate::signature::complete(page, &app.columns, &mut app.loaded);
            return true;
        }
        if page == CHARTS || !(now || every > 0 && passed + 100 >= every) {
            return false;
        }
        let bits = app.config.on("net.bits", false);
        if page == pages::SENSORS && now {
            app.read_sensors();
        }
        if page == pages::DISKS && now {
            app.sys.disks.forget();
        }
        crate::network::set_measure(app.config.on(crate::network::MEASURE, false));
        crate::connections::owners::set(app.config.on(crate::connections::owners::KEY, false));
        if page == pages::NETWORK && now {
            app.sys.network.forget();
        }
        app.sys.gpu.direct = app.config.on(crate::sensors::DIRECT, false);
        if page == pages::GPU && now {
            app.sys.gpu.forget();
        }
        if page == pages::HARDWARE && now {
            app.sys.hardware.forget();
        }
        // Em pausa ninguém os lê; no 95, 98 e Me, só de vez em quando.
        if now && (!crate::sys::windows().nt || paused(app)) {
            app.read_processes();
        }
        app.sys.wanted = app.columns.clone();
        app.sys.noted = app.config.on(crate::noted::KEY, true);
        if now {
            crate::signature::recheck();
        }
        app.loaded = pages::load(page, &mut app.sys, &app.sensors, bits);
        app.loaded_at = unsafe { GetTickCount() };
        crate::signature::complete(page, &app.columns, &mut app.loaded);
        true
    });
    if due == Some(true) {
        show_rows();
    }
}

fn matches_filter(row: &Row, filter: &str) -> bool {
    filter.is_empty() || row.cells.iter().any(|cell| cell.text.to_lowercase().contains(filter))
}

/// Com o nome de um nó no filtro, passa o que está nele; o nó sozinho, não.
fn passes(loaded: &[Row], at: usize, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    if loaded[at].node != Node::No {
        return false;
    }
    let mut line = Some(at);
    // O limite é para pais em círculo.
    for _ in 0..8 {
        let Some(i) = line else { break };
        if (i == at || loaded[i].node != Node::No) && matches_filter(&loaded[i], filter) {
            return true;
        }
        line = loaded[i].parent.as_ref().and_then(|key| loaded.iter().position(|row| row.key == *key));
    }
    false
}

/// Filtra, ordena e põe em árvore: as linhas na ordem da tela e o nível de cada uma.
fn arrange(loaded: &[Row], filter: &str, sort: (i32, bool), tree: bool) -> (Vec<Row>, Vec<u8>) {
    let filter = filter.to_lowercase();
    let mut order: Vec<usize> = (0..loaded.len()).filter(|&i| passes(loaded, i, &filter)).collect();
    // Um pai que o filtro escondeu não some: vem com o filho.
    let find = |key: &str| loaded.iter().position(|row| row.key == key);
    if !filter.is_empty() {
        for i in order.clone() {
            let mut at = i;
            while let Some(above) = loaded[at].parent.as_deref().and_then(find) {
                if order.contains(&above) {
                    break;
                }
                order.push(above);
                at = above;
            }
        }
        order.sort_unstable();
    }
    if sort.0 >= 0 {
        let column = sort.0 as usize;
        // Os nós de lugar certo ficam nele; depois, os outros nós, e as linhas.
        // O que tem o nome das próprias linhas (um programa) vai entre elas.
        let ranks: Vec<u8> = loaded
            .iter()
            .map(|row| match row.node {
                Node::Fixed => 0,
                Node::Loose if !loaded.iter().any(|child| child.parent.as_ref() == Some(&row.key) && child.cells[0].text == row.cells[0].text) => 1,
                _ => 2,
            })
            .collect();
        let values: Vec<crate::order::Key> = loaded.iter().map(|row| crate::order::Key::of(&row.cells[column])).collect();
        order.sort_by(|&a, &b| {
            if ranks[a] != ranks[b] {
                return ranks[a].cmp(&ranks[b]);
            }
            if ranks[a] == 0 {
                return a.cmp(&b);
            }
            let by = values[a].compare(&values[b]);
            if sort.1 { by.reverse() } else { by }
        });
    }
    // Fora da coluna do nome os outros nós não têm o que comparar: cada um fica
    // onde está a primeira linha dele.
    if sort.0 != 0 {
        let first = |node: usize| order.iter().position(|&i| loaded[i].parent.as_ref() == Some(&loaded[node].key)).unwrap_or(usize::MAX);
        let mut places: Vec<(usize, bool, usize)> = order.iter().enumerate().map(|(at, &i)| if loaded[i].node == Node::Loose { (first(i), false, i) } else { (at, true, i) }).collect();
        places.sort();
        order = places.into_iter().map(|(_, _, i)| i).collect();
    }
    if !tree {
        return (order.iter().map(|&i| loaded[i].clone()).filter(|row| row.node == Node::No).collect::<Vec<_>>(), Vec::new());
    }
    let mut out = (Vec::new(), Vec::new());
    let mut placed = alloc::vec![false; loaded.len()];
    let roots: Vec<usize> = order.iter().copied().filter(|&i| loaded[i].parent.as_deref().and_then(find).is_none_or(|p| !order.contains(&p))).collect();
    fn descend(at: usize, depth: u8, loaded: &[Row], order: &[usize], placed: &mut [bool], out: &mut (Vec<Row>, Vec<u8>)) {
        if core::mem::replace(&mut placed[at], true) {
            return;
        }
        out.0.push(loaded[at].clone());
        out.1.push(depth);
        for &child in order {
            if loaded[child].parent.as_deref() == Some(loaded[at].key.as_str()) {
                descend(child, depth.saturating_add(1).min(20), loaded, order, placed, out);
            }
        }
    }
    for root in roots {
        descend(root, 0, loaded, &order, &mut placed, &mut out);
    }
    // Pais em círculo não têm raiz: entram no fim, em vez de sumir.
    for &i in &order {
        descend(i, 0, loaded, &order, &mut placed, &mut out);
    }
    out
}

/// Leva `loaded` à lista, mexendo só no que mudou.
pub fn show_rows() {
    let Some((list, chosen)) = with(|app| (app.controls.list, app.columns.len())) else { return };
    if list == 0 {
        return;
    }
    let selected = send(list, 0x100C, usize::MAX, 2);
    let Some((changed, before, after, select)) = with(|app| {
        // Sem os períodos, as linhas do uso não diriam de quando são.
        let tree = app.config.on("lists.tree", true) || app.page == pages::USAGE;
        let (rows, depths) = arrange(&app.loaded, &app.filter, app.sort, tree);
        let (rows, depths) = crate::several::unfold(app.page, &app.columns, rows, depths);
        let key = app.rows.get(selected as usize).map(|row| row.key.clone());
        let changed: Vec<usize> = (0..rows.len()).filter(|&i| app.rows.get(i) != Some(&rows[i]) || app.depths.get(i) != depths.get(i)).collect();
        let (before, after) = (app.rows.len(), rows.len());
        let select = key.and_then(|key| rows.iter().position(|row| row.key == key));
        app.rows = rows;
        app.depths = depths;
        (changed, before, after, select)
    }) else {
        return;
    };
    if before != after {
        send(list, 0x000B, 0, 0);
        for at in (after..before).rev() {
            send(list, 0x1008, at, 0);
        }
        // Tudo "pergunte na hora": texto e ícone, e o recuo onde ele existe.
        let indent = has_indent();
        for at in before..after {
            let mask = 1 | 2 | if indent { 0x10 } else { 0 };
            let item = [mask, at, 0, 0, 0, usize::MAX, 0, usize::MAX, 0, usize::MAX];
            send_text(list, 0x1007, 0x104D, 0, item.as_ptr() as isize);
            for sub in 1..chosen {
                let item = [1usize, at, sub, 0, 0, usize::MAX, 0, 0, 0, 0];
                send_text(list, 0x1006, 0x104C, 0, item.as_ptr() as isize);
            }
        }
        send(list, 0x000B, 1, 0);
        unsafe { InvalidateRect(list, core::ptr::null(), 1) };
    } else {
        // Linhas vizinhas de uma vez só.
        let mut at = 0;
        while at < changed.len() {
            let mut end = at;
            while end + 1 < changed.len() && changed[end + 1] == changed[end] + 1 {
                end += 1;
            }
            send(list, 0x1015, changed[at], changed[end] as isize);
            at = end + 1;
        }
    }
    if selected >= 0 && select != Some(selected as usize) {
        let state = |at: usize, on: bool| {
            let item = [8usize, at, 0, if on { 3 } else { 0 }, 3, 0, 0, 0, 0, 0];
            send(list, 0x102B, at, item.as_ptr() as isize);
        };
        state(selected as usize, false);
        if let Some(at) = select {
            state(at, true);
        }
    }
    update_status();
}

/// A lista sabe recuar as linhas? (A do Windows 95 de fábrica não.)
fn has_indent() -> bool {
    static SLOT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    found(&SLOT, "comctl32.dll\0", "DllGetVersion\0") != 1
}

/// A lista de imagens do Windows e a posição do ícone de um arquivo.
fn file_icon(path: &str) -> (H, i32) {
    let name = z(if path.is_empty() { "a.exe" } else { path });
    let mut info = [0u32; 180];
    let size = if wide() { 692 } else { 352 };
    // Sem arquivo, vale o ícone de um programa qualquer.
    let flags = 0x4001 | if path.is_empty() { 0x10 } else { 0 };
    crate::com::hold();
    let list = aw!(SHGetFileInfoA / SHGetFileInfoW(name.ptr(), 0x80, info.as_mut_ptr(), size, flags));
    (list, info[1] as i32)
}

fn icon_of(path: &str) -> i32 {
    if let Some(known) = with(|app| app.images.iter().find(|(p, _)| p == path).map(|(_, i)| *i)).flatten() {
        return known;
    }
    let (list, mut icon) = file_icon(path);
    if list == 0 {
        icon = file_icon("").1;
    }
    with(|app| app.images.push((path.to_string(), icon)));
    icon
}

/// A lista quer pintar uma linha: `item` é o `LVITEM` do pedido.
unsafe fn answer(item: *mut usize) {
    unsafe {
        let item = core::slice::from_raw_parts_mut(item, 10);
        let (mask, at, sub) = (item[0], item[1], item[2]);
        let indent = has_indent();
        if mask & 1 != 0 && item[5] != 0 && item[6] > 0 {
            let text = with(|app| {
                let (row, column) = (app.rows.get(at), app.columns.get(sub).copied());
                let cell = column.and_then(|column| row?.cells.get(column)).map_or("", |c| c.text.as_str());
                if cell.is_empty() && app.page == pages::SENSORS && column == Some(pages::LIMIT) && row.is_some_and(|row| row.target != pages::Target::Nothing && !app.sensors.worded(&row.key)) {
                    // O que um clique ali faz.
                    return tr("definir…");
                }
                let depth = if sub == 0 && !indent { app.depths.get(at).copied().unwrap_or(0) } else { 0 };
                format!("{}{cell}", "    ".repeat(depth as usize))
            })
            .unwrap_or_default();
            let field = core::slice::from_raw_parts_mut(item[5] as *mut u8, item[6] * if wide() { 2 } else { 1 });
            // Corta no caractere, não no meio dele: 95, 98 e Me usam bytes.
            z(&text).copy_to(field);
        }
        if mask & 2 != 0 {
            let path = with(|app| app.rows.get(at).filter(|row| row.node == Node::No && !crate::several::is_part(row) && !(app.page == pages::DRIVERS && crate::drivers::fileless(row))).map(|row| row.path.clone())).flatten();
            // Um nó não é um arquivo, nem o que não é driver: fica sem ícone (o -2 da lista).
            item[7] = path.map_or(-2, |path| icon_of(&path)) as usize;
        }
        if mask & 0x10 != 0 && indent {
            item[9] = with(|app| app.depths.get(at).copied()).flatten().unwrap_or(0) as usize;
        }
    }
}

/// Como se escreve uma linha: os nós de cima em negrito, os aparelhos também e em azul.
#[derive(PartialEq, Debug)]
pub enum Look {
    Plain,
    Strong,
    Device,
}

fn look(row: &Row, depth: u8) -> Look {
    match row.node {
        Node::No => Look::Plain,
        _ if depth == 0 => Look::Strong,
        _ if row.device => Look::Device,
        _ => Look::Plain,
    }
}

/// O azul dos aparelhos, se o fundo das listas é claro o bastante para ele.
pub fn device_color() -> Option<u32> {
    let back = unsafe { GetSysColor(5) };
    let light: u32 = [0, 8, 16].iter().map(|bit| back >> bit & 0xFF).sum();
    (light > 3 * 150).then(|| rgb(0x1F4E79))
}

/// Uma lista vai pintar (`NMLVCUSTOMDRAW`): diz que linhas têm letra ou cor próprias.
pub unsafe fn dress(request: *mut u32, look: impl FnOnce(usize) -> Look) -> isize {
    unsafe {
        let (list, stage, dc, at) = (*request as H, *request.add(3), *request.add(4) as H, *request.add(9) as usize);
        match stage {
            // Antes da lista: perguntar por cada linha.
            1 => 0x20,
            // Antes de uma linha.
            0x1_0001 => {
                let (look, font) = (look(at), with(|app| app.strong).unwrap_or(0));
                if look == Look::Plain || font == 0 {
                    return 0;
                }
                SelectObject(dc, font);
                // A escolhida fica com as cores da escolha.
                if look == Look::Device && send(list, 0x102C, at, 2) == 0 {
                    if let Some(color) = device_color() {
                        *request.add(12) = color;
                    }
                }
                2
            }
            _ => 0,
        }
    }
}

/// Um clique na coluna "Seu limite" abre a caixa dele. A lista do Windows 95 não
/// diz em que coluna foi: as medidas dela dizem.
fn limit_clicked(main: H, list: H) {
    let mut at = Point::default();
    unsafe {
        GetCursorPos(&mut at);
        ScreenToClient(list, &mut at);
    }
    let (top, count) = (send(list, 0x1027, 0, 0) as usize, send(list, 0x1028, 0, 0) as usize);
    let columns = with(|app| app.columns.clone()).unwrap_or_default();
    let found = (top..=top + count).find_map(|row| {
        let mut line = Rect::default();
        let there = send(list, 0x100E, row, &mut line as *mut Rect as isize) != 0;
        (there && at.y >= line.top && at.y < line.bottom).then_some((row, line.left))
    });
    let Some((row, mut left)) = found else { return };
    for (i, column) in columns.iter().enumerate() {
        let width = send(list, 0x101D, i, 0) as i32;
        if *column == pages::LIMIT && (left..left + width).contains(&at.x) {
            let key = with(|app| app.rows.get(row).filter(|row| row.target != pages::Target::Nothing && !app.sensors.worded(&row.key)).map(|row| row.key.clone())).flatten();
            if let Some(key) = key {
                choose(&key);
                unsafe { PostMessageA(main, 0x111, SET_LIMIT, 0) };
            }
            return;
        }
        left += width;
    }
}

/// A linha escolhida.
pub fn selected() -> Option<Row> {
    let list = with(|app| app.controls.list)?;
    let at = send(list, 0x100C, usize::MAX, 2);
    with(|app| {
        let row = app.rows.get(usize::try_from(at).ok()?)?;
        // A de um item é a linha a que ele pertence, e com o texto inteiro, não com a conta.
        let key = crate::several::owner(&row.key);
        let part = crate::several::is_part(row);
        app.loaded.iter().find(|whole| whole.key == key && !key.is_empty() && (part || whole.node == row.node && whole.cells.first() == row.cells.first())).or(Some(row)).cloned()
    })
    .flatten()
}

/// Escolhe a linha de `key` e a traz para a parte visível.
pub fn choose(key: &str) {
    let Some((list, Some(at))) = with(|app| (app.controls.list, app.rows.iter().position(|row| row.key == key))) else { return };
    for (which, state) in [(usize::MAX, 0usize), (at, 3)] {
        let item = [8usize, 0, 0, state, 3, 0, 0, 0, 0, 0];
        send(list, 0x102B, which, item.as_ptr() as isize);
    }
    send(list, 0x1013, at, 0);
    unsafe { SetFocus(list) };
}

/// O que a barra de status pode mostrar, além da contagem da página: a chave, o nome e se já
/// vem ligado.
pub const STATUS_PARTS: [(&str, &str, bool); 13] = [
    ("status.processes", "Processos", true),
    ("status.threads", "Threads", true),
    ("status.cpu", "Utilização de CPU", true),
    ("status.ram", "Memória RAM ocupada", true),
    ("status.total", "Memória total", true),
    ("status.swap", "Utilização de SWAP", false),
    ("status.disk", "Disco", false),
    ("status.net", "Uso de rede", false),
    ("status.battery", "Bateria", false),
    ("status.uptime", "Sistema ligado há", false),
    ("status.idle", "Sistema ocioso", false),
    ("status.sky", "Clima: o céu", false),
    ("status.outside", "Sensores externos (os do ícone deles)", false),
];

fn status_part(app: &crate::App, which: usize) -> Option<String> {
    let sys = &app.sys;
    let named = |value: String| Some(format!("{}: {value}", tr(STATUS_PARTS[which].1)));
    let bits = app.config.on("net.bits", false);
    match which {
        // Na página deles, a contagem dela já diz.
        0 => (app.page != PROCESSES).then(|| named(sys.processes.len().to_string())).flatten(),
        1 => named(sys.processes.iter().map(|p| p.threads).sum::<u32>().to_string()),
        2 => Some(format!("CPU: {}", sys.cpu.map_or(tr("indisponível"), percent))),
        3 => Some(format!("RAM: {}", percent(permille(sys.ram_used_k as u64, sys.ram_total_k as u64)))),
        4 => named(size((sys.ram_total_k as u64) << 10)),
        5 => Some(format!("SWAP: {}", percent(permille(sys.swap_used_k as u64, sys.swap_total_k as u64)))),
        6 => sys.disk.and_then(|(read, written)| named(format!("{} / {}", rate(read, false), rate(written, false)))),
        7 => sys.net.and_then(|(down, up)| Some(format!("{}: {} / {}", tr("Rede"), rate(down, bits), rate(up, bits)))),
        8 => crate::sensors::battery().and_then(|battery| named(format!("{} %", battery.percent))),
        9 => named(duration(crate::sys::uptime())),
        10 => crate::users::idle().and_then(|seconds| named(duration(seconds))),
        11 => crate::tray::sky_text(),
        _ => {
            // Os das fontes que estão na bandeja; sem nenhuma lá, os de todas.
            let mut sources = crate::outside::sources();
            sources.retain(|source| source.on);
            let slot = |source: &crate::outside::Source| crate::trayicons::Slot::source(&source.id);
            if sources.iter().any(|source| slot(source).shown(&app.config)) {
                sources.retain(|source| slot(source).shown(&app.config));
            }
            let several = sources.len() > 1;
            let mut shown = Vec::new();
            for source in &sources {
                for key in slot(source).sensors(&app.config, app.sensors.all()).iter().flatten() {
                    let Some((reading, _)) = app.sensors.find(key) else { continue };
                    // Com mais de uma fonte, o nome delas desfaz a dúvida.
                    let name = if several { format!("{}, {}", source.name, reading.label) } else { reading.label.clone() };
                    shown.push(format!("{name}: {}", reading.now()));
                }
            }
            (!shown.is_empty()).then(|| shown.join(" · "))
        }
    }
}

const HELD: &str = "Lista parada enquanto a tecla Ctrl estiver apertada";
const PAUSED: &str = "Atualização pausada (F5 lê de novo)";

pub fn update_status() {
    let held = held();
    let Some((bar, text)) = with(|app| {
        let list = if app.page == CHARTS { String::new() } else { format!("{}: {}   ", tr(PAGES[app.page].name), app.rows.iter().filter(|row| row.node == Node::No && !crate::several::is_part(row)).count()) };
        let parts: Vec<String> = (0..STATUS_PARTS.len()).filter(|which| app.config.on(STATUS_PARTS[*which].0, STATUS_PARTS[*which].2)).filter_map(|which| status_part(app, which)).collect();
        // Números parados se passam por números de agora: a barra avisa.
        let still = if paused(app) { tr(PAUSED) + "   " } else if held { tr(HELD) + "   " } else { String::new() };
        (app.controls.status, format!("{still}{list}{}", parts.join("   ")))
    }) else {
        return;
    };
    if bar != 0 {
        let text = z(&text);
        send_text(bar, 0x401, 0x40B, 0, text.ptr() as isize);
    }
}

/// O relógio bateu e a janela está aberta.
pub fn tick() {
    let Some((main, page, chart)) = with(|app| (app.main, app.page, app.controls.chart)) else { return };
    if main == 0 || unsafe { IsWindowVisible(main) == 0 || IsIconic(main) != 0 } {
        return;
    }
    if page == CHARTS {
        unsafe { InvalidateRect(chart, core::ptr::null(), 0) };
        update_status();
    } else {
        // Um tamanho que se mandou medir ficou pronto.
        refresh(crate::measure::fresh());
        if crate::signature::fresh() {
            with(|app| crate::signature::complete(app.page, &app.columns, &mut app.loaded));
            show_rows();
        }
        remember_widths();
        update_status();
    }
}

// --- Menu -----------------------------------------------------------------------------------------

pub fn rebuild_menu() {
    let Some((main, tree, topmost, status, lists, speed, shown, language)) = with(|app| {
        let c = &app.config;
        let pages: Vec<bool> = (0..PAGES.len()).map(|i| page_visible(app, i)).collect();
        (app.main, c.on("nav.tree", false), c.on("window.topmost", false), c.on("window.status", true), c.on("lists.tree", true), c.number("speed", 1), pages, c.get("language").unwrap_or("").to_string())
    }) else {
        return;
    };
    if main == 0 {
        return;
    }
    let file = Menu::popup();
    file.item(SAVE_LIST, "&Salvar lista em arquivo…").item(OPTIONS, "&Opções…").item(RESTORE, "Restaurar tudo ao padrão…").line();
    if crate::sys::windows().nt && crate::sys::windows().major >= 5 {
        file.item(LOCK, "&Bloquear o computador");
    }
    file.item(LOGOFF, "&Fazer logoff…").item(REBOOT, "&Reiniciar…").item(SHUTDOWN, "&Desligar…").line();
    file.item(CLOSE, "Fechar janela (fica na bandeja)").item(EXIT, "Sair do Explore your System");

    let speeds = Menu::popup();
    for (i, (name, _)) in SPEEDS.iter().enumerate() {
        speeds.check(SPEED + i, name, speed == i as i32);
    }
    // Nos mesmos ramos da árvore lateral.
    let visible = Menu::popup();
    for (branch, group) in pages::BRANCHES.into_iter().enumerate() {
        let inside = Menu::popup();
        for (i, page) in PAGES.iter().enumerate().filter(|(_, page)| page.branch == branch) {
            inside.check(VISIBLE + i, page.name, shown[i]);
        }
        visible.sub(group, inside);
    }
    let languages = Menu::popup();
    languages.check(LANGUAGE, "Automático (idioma do Windows)", language.is_empty()).line();
    for (n, (position, name)) in crate::text::languages().into_iter().enumerate() {
        let flags = if n > 0 && n % 25 == 0 { 0x20 } else { 0 } | if code(position) == language { 8 } else { 0 };
        let name = z(name);
        aw!(AppendMenuA / AppendMenuW(languages.0, flags, LANGUAGE + 1 + position, name.ptr()));
    }
    let view = Menu::popup();
    view.with_key(REFRESH, "&Atualizar agora", "F5").sub("&Velocidade de atualização", speeds).line();
    view.check(TREE, "Exibir itens em árvore", lists).item(CONTENT, "O &que esta página mostra…").line();
    view.check(NAV_TABS, "Navegar por abas", !tree).check(NAV_TREE, "Navegar pela árvore lateral", tree).sub("Abas visíveis", visible).sub("Partes da página", parts_menu()).line();
    let parts = Menu::popup();
    parts.check(STATUS, "Mostrar a barra de status", status).line();
    for (i, (key, name, usual)) in STATUS_PARTS.into_iter().enumerate() {
        parts.check(STATUS_PART + i, name, with(|app| app.config.on(key, usual)).unwrap_or(usual));
    }
    view.check(TOPMOST, "Manter a janela por cima das outras", topmost).sub("Barra de status", parts).line().sub("Idioma", languages);

    let tools = Menu::popup();
    let mut first = 0;
    for (title, count) in UTILITY_GROUPS {
        // Cada Windows tem as suas: grupo de uma só, ou nenhuma, não existe.
        let there: Vec<usize> = (first..first + count).filter(|i| pages::search(UTILITIES[*i].1).contains('\\')).collect();
        let inside = if there.len() > 1 { Menu::popup() } else { Menu(tools.0) };
        for i in &there {
            inside.item(TOOLS + i, UTILITIES[*i].0);
        }
        if there.len() > 1 {
            tools.sub(title, inside);
        }
        first += count;
    }
    if first > 0 {
        tools.line();
    }
    tools.item(WHO, crate::handles::who::LABEL).item(START, crate::autoruns::newitem::LABEL).item(KEPT, crate::keeplist::OPEN).item(OUTSIDE, crate::outsidebox::LABEL);
    let help = Menu::popup();
    help.item(ABOUT, "&Sobre o Explore your System");

    let bar = Menu::bar();
    bar.sub("&Principal", file).sub("&Exibir", view).sub("&Utilitários do sistema", tools).sub("A&juda", help);
    let old = with(|app| core::mem::replace(&mut app.menu, bar.0)).unwrap_or(0);
    unsafe {
        SetMenu(main, bar.0);
        if old != 0 {
            DestroyMenu(old);
        }
    }
}

/// As partes que a pessoa pode esconder, e a volta da divisória ao lugar de fábrica.
pub fn parts_menu() -> Menu {
    let (shown, tree) = with(|app| (divider::PARTS.map(|(key, _)| app.config.on(key, true)), app.config.on("nav.tree", false))).unwrap_or_default();
    let menu = Menu::popup();
    for (i, (_, name)) in divider::PARTS.into_iter().enumerate() {
        menu.check(PARTS + i, name, shown[i]);
    }
    if tree {
        menu.line().item(PART_SIZES, "Restaurar o tamanho das divisórias");
    }
    menu
}

/// Mostra ou esconde uma parte. O teclado não fica no que sumiu.
fn turn_part(key: &str) {
    let on = toggle(key, true);
    let Some((filter, list, chart)) = with(|app| (app.controls.filter, app.controls.list, app.controls.chart)) else { return };
    if !on && key == divider::TOP {
        // Um filtro que não se vê não esconde nada.
        set_text(filter, "");
    }
    rearrange();
    rebuild_menu();
    unsafe {
        if IsWindowVisible(GetFocus()) == 0 {
            SetFocus(if IsWindowVisible(list) != 0 { list } else { chart });
        }
    }
}

/// Em que coluna do cabeçalho foi o clique (a posição dela na lista), se foi numa.
fn column_at(header: H, screen: Point) -> Option<usize> {
    let mut at = screen;
    unsafe { ScreenToClient(header, &mut at) };
    let mut hit = [at.x, at.y, 0, -1];
    send(header, 0x1206, 0, hit.as_mut_ptr() as isize);
    usize::try_from(hit[3]).ok()
}

/// O que a página mostra: as colunas da lista, ou as seções da Performance. `at`: onde foi o
/// clique, se foi num gráfico. `clicked`: a posição da coluna clicada, se foi no cabeçalho.
fn content_menu(at: Option<Point>, clicked: Option<usize>) {
    let Some((main, page)) = with(|app| (app.main, app.page)) else { return };
    let menu = Menu::popup();
    if page == CHARTS {
        charts::menu(main, menu, at);
        return tick();
    }
    let shown = with(|app| app.columns.clone()).unwrap_or_default();
    let columns = PAGES[page].columns;
    // Tirar a que foi clicada, sem a procurar na lista. A primeira fica: é ela que diz o que a linha é.
    let clicked = clicked.and_then(|position| shown.get(position)).copied();
    if let Some(column) = clicked {
        let text = tr("Remover a coluna \"{0}\"").replace("{0}", &tr(columns[column].name));
        menu.plain(502, &text, column != 0).line();
    }
    if page == PROCESSES {
        // São muitas: um submenu por assunto, marcado se algo dele aparece.
        for (title, inside) in pages::SUBJECTS {
            let sub = Menu::popup();
            for i in inside {
                sub.check(i + 1, columns[*i].name, shown.contains(i));
            }
            menu.sub_marked(title, sub, inside.iter().any(|i| shown.contains(i)));
        }
    } else {
        for (i, column) in columns.iter().enumerate() {
            menu.check(i + 1, column.name, shown.contains(&i));
        }
    }
    menu.line().item(500, "Restaurar o padrão");
    if page == pages::HISTORY && crate::sys::windows().nt {
        menu.line().check(501, crate::noted::NAME, with(|app| app.config.on(crate::noted::KEY, true)).unwrap_or(true));
    }
    menu.line().sub("Partes da página", parts_menu());
    let chosen = menu.ask(main);
    if chosen == 0 {
        return;
    }
    if chosen >= PARTS {
        return command(main, chosen);
    }
    if chosen == 501 {
        toggle(crate::noted::KEY, true);
        return refresh(true);
    }
    remember_widths();
    let mut columns: Vec<usize> = shown;
    let key = format!("{}.columns", layout_key(page));
    if chosen == 500 {
        save(&key, "");
    } else {
        let column = if chosen == 502 { clicked.unwrap_or(0) } else { chosen - 1 };
        match columns.iter().position(|c| *c == column) {
            // A primeira fica: é ela que diz o que a linha é.
            Some(at) if column != 0 => {
                columns.remove(at);
            }
            Some(_) => return,
            None => {
                columns.push(column);
                columns.sort_by_key(|&column| pages::place_of(page, column));
            }
        }
        save(&key, columns.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(","));
    }
    with(|app| {
        // Ordenar pelo que não se vê não se entende: volta à ordem de costume da página.
        let usual = PAGES[page].sort;
        if app.sort.0 >= 0 && app.sort.0 != usual && !chosen_columns(app).contains(&(app.sort.0 as usize)) {
            app.sort = (usual, false);
            app.config.set(&format!("{}.sort", PAGES[page].key), usual);
            app.config.set(&format!("{}.down", PAGES[page].key), 0);
            app.config.save();
        }
    });
    if let Some(list) = with(|app| {
        app.loaded_at = 0;
        app.controls.list
    }) {
        // As larguras são por coluna: a lista nova as encontra de novo.
        forget_columns(list);
        build_columns(list);
        // Uma coluna nova pode ser das que só se leem quando pedidas.
        with(|app| {
            app.loaded_at = app.loaded_at.wrapping_sub(60_000);
            crate::signature::complete(app.page, &app.columns, &mut app.loaded);
        });
        show_rows();
        refresh(false);
    }
}

fn forget_columns(list: H) {
    let count = with(|app| {
        app.rows.clear();
        core::mem::take(&mut app.columns).len()
    });
    send(list, 0x1009, 0, 0);
    for _ in 0..count.unwrap_or(0) {
        send(list, 0x101C, 0, 0);
    }
}

fn toggle(key: &str, absent: bool) -> bool {
    let on = !with(|app| app.config.on(key, absent)).unwrap_or(absent);
    save(key, on as i32);
    on
}

/// Aplica à janela aberta o que as Opções podem ter mudado.
pub fn apply() {
    let Some((main, topmost)) = with(|app| (app.main, app.config.on("window.topmost", false))) else { return };
    crate::start_clock();
    crate::tray::update();
    if main != 0 {
        unsafe { SetWindowPos(main, if topmost { -1 } else { -2 }, 0, 0, 0, 0, 0x13) };
        reopen();
    }
}

pub fn command(main: H, id: usize) {
    match id {
        PART_SIZES => {
            crate::app::forget(divider::WIDTH);
            rearrange();
        }
        RESTORE => crate::restore_all(main),
        EXIT => crate::quit(),
        CLOSE => unsafe {
            PostMessageA(main, 0x10, 0, 0);
        },
        OPTIONS => options::open(main),
        SET_LIMIT => actions::act(main, actions::MAIN),
        ABOUT => {
            let build = env!("CLASSICO_BUILD").replace(" de ", " · ");
            let text = [
                fill("Explore your System {0}", &[env!("CARGO_PKG_VERSION")]),
                tr("Versão para os Windows clássicos, do 95 ao XP."),
                String::new(),
                build,
                format!("{} {} ({})", crate::sys::windows_name(), crate::sys::service_pack(), crate::sys::windows().build),
            ];
            inform(main, &text.join("\r\n"));
        }
        REFRESH => refresh(true),
        START => crate::autoruns::newitem::open(main, ""),
        WHO => crate::handles::who::open(main, ""),
        KEPT => crate::keeplist::open(main),
        OUTSIDE => crate::outsidebox::open(main),
        CONTENT => content_menu(None, None),
        NAV_TABS | NAV_TREE => {
            if with(|app| app.config.on("nav.tree", false)) != Some(id == NAV_TREE) {
                save("nav.tree", (id == NAV_TREE) as i32);
                reopen();
            }
        }
        TOPMOST => {
            let on = toggle("window.topmost", false);
            unsafe { SetWindowPos(main, if on { -1 } else { -2 }, 0, 0, 0, 0, 0x13) };
            rebuild_menu();
        }
        _ if (PARTS..PART_SIZES).contains(&id) => turn_part(divider::PARTS[id - PARTS].0),
        STATUS => {
            toggle("window.status", true);
            reopen();
        }
        _ if (STATUS_PART..STATUS_PART + STATUS_PARTS.len()).contains(&id) => {
            let (key, _, usual) = STATUS_PARTS[id - STATUS_PART];
            toggle(key, usual);
            update_status();
            rebuild_menu();
        }
        TREE => {
            toggle("lists.tree", true);
            show_rows();
            rebuild_menu();
        }
        SAVE_LIST => save_list(main),
        LOCK => unsafe {
            LockWorkStation();
        },
        LOGOFF => actions::end_session(main, "Fazer logoff agora?", 0),
        REBOOT => actions::end_session(main, "Reiniciar o computador agora?", 2),
        SHUTDOWN => actions::end_session(main, "Desligar o computador agora?", 9),
        _ if (SPEED..SPEED + SPEEDS.len()).contains(&id) => {
            save("speed", id - SPEED);
            crate::start_clock();
            rebuild_menu();
            update_status();
        }
        _ if (VISIBLE..VISIBLE + PAGES.len()).contains(&id) => {
            toggle(&format!("page.{}", PAGES[id - VISIBLE].key), true);
            reopen();
        }
        _ if (TOOLS..TOOLS + UTILITIES.len()).contains(&id) => actions::run(main, UTILITIES[id - TOOLS].1, ""),
        _ if id >= LANGUAGE => {
            let choice = if id == LANGUAGE { "" } else { code(id - LANGUAGE - 1) };
            save("language", choice);
            set_language(choice);
            reopen();
        }
        _ => {}
    }
}

fn save_list(main: H) {
    let Some((page, text)) = with(|app| {
        let columns = PAGES[app.page].columns;
        let line = |cells: Vec<String>| cells.join("\t") + "\r\n";
        let mut text = line(app.columns.iter().map(|&i| tr(columns[i].name)).collect());
        for row in &app.rows {
            text += &line(app.columns.iter().map(|&i| row.cells[i].text.clone()).collect());
        }
        (app.page, text)
    }) else {
        return;
    };
    if page == CHARTS {
        return tell(main, &tr("Esta página é de gráficos: não há lista para salvar."));
    }
    if let Some(path) = pick_file(main, &tr(PAGES[page].name)) {
        if !crate::config::write_file(&path, &file_bytes(&text)) {
            tell(main, &fill("Não foi possível gravar \"{0}\".", &[&path]));
        }
    }
}

// --- Mensagens ---------------------------------------------------------------------------------------

/// Teclas da janela, antes de irem para o controle que está em uso.
pub fn key(message: &Message) -> bool {
    let Some((main, filter, list)) = with(|app| (app.main, app.controls.filter, app.controls.list)) else { return false };
    // Botão direito no título de uma coluna. Direto do cabeçalho: nem todo Windows avisa a janela.
    if main != 0 && message.message == 0x205 && list != 0 && message.window == unsafe { GetWindow(list, 5) } {
        content_menu(None, column_at(message.window, message.point));
        return true;
    }
    // Ctrl desce ou sobe: a barra diz na hora que a lista parou, e ela volta a andar.
    if main != 0 && message.w == 0x11 && (message.message == 0x100 && message.l & 1 << 30 == 0 || message.message == 0x101) {
        if message.message == 0x101 { tick() } else { update_status() }
        return false;
    }
    if main == 0 || message.message != 0x100 || unsafe { GetForegroundWindow() } != main {
        return false;
    }
    let ctrl = unsafe { GetKeyState(0x11) } < 0;
    let focus = unsafe { GetFocus() };
    match message.w {
        0x09 if ctrl => turn_page(unsafe { GetKeyState(0x10) } < 0),
        0x09 => next_control(focus, unsafe { GetKeyState(0x10) } < 0),
        0x74 => refresh(true),
        0x46 if ctrl => {
            // Quem pede o filtro o quer à vista.
            if with(|app| app.config.on(divider::TOP, true)) == Some(false) {
                turn_part(divider::TOP);
            }
            if unsafe { IsWindowVisible(filter) } != 0 {
                unsafe { SetFocus(filter) };
            }
        }
        0x54 if ctrl => command(main, TREE),
        0x43 if ctrl && focus == list => actions::act(main, actions::COPY),
        0x2E if focus == list => actions::act(main, actions::DELETE_KEY),
        0x1B if focus == filter => set_text(filter, ""),
        _ => return false,
    }
    true
}

/// Tab e Shift+Tab: navegação, filtro, lista e de volta.
fn next_control(focus: H, back: bool) {
    let Some(c) = with(|app| app.controls.clone()) else { return };
    let stops: Vec<H> = [c.nav, c.filter, c.choose, c.list, c.chart].into_iter().filter(|h| unsafe { IsWindowVisible(*h) } != 0).collect();
    let at = stops.iter().position(|h| *h == focus);
    let next = match at {
        Some(at) => (at + if back { stops.len() - 1 } else { 1 }) % stops.len(),
        None => stops.len().saturating_sub(1),
    };
    if let Some(&to) = stops.get(next) {
        unsafe { SetFocus(to) };
    }
}

/// Ctrl+Tab e Ctrl+Shift+Tab: a página seguinte e a anterior.
fn turn_page(back: bool) {
    let Some(page) = with(|app| app.page) else { return };
    let pages = visible_pages();
    let at = pages.iter().position(|p| *p == page).unwrap_or(0);
    if let Some(&to) = pages.get((at + if back { pages.len() - 1 } else { 1 }) % pages.len().max(1)) {
        select(to);
    }
}

/// Onde abre o menu pedido pelo teclado: na linha escolhida.
fn beside_selection(list: H) -> Point {
    let (mut area, mut line) = (Rect::default(), Rect::default());
    unsafe { GetWindowRect(list, &mut area) };
    let at = send(list, 0x100C, usize::MAX, 2);
    if at >= 0 {
        send(list, 0x100E, at as usize, &mut line as *mut Rect as isize);
    }
    Point { x: area.left + px(40), y: area.top + line.bottom.clamp(px(20), area.height().max(px(20))) }
}

pub unsafe extern "system" fn call(main: H, message: u32, w: usize, l: isize) -> isize {
    unsafe {
        match message {
            0x05 => layout(),
            // Ao sair da frente guarda quem tinha o teclado, e ao voltar devolve.
            0x06 if w & 0xFFFF == 0 => {
                let focus = GetFocus();
                with(|app| app.focus = focus);
            }
            0x07 => {
                let Some((before, list, nav)) = with(|app| (app.focus, app.controls.list, app.controls.nav)) else { return 0 };
                let alive = |h: H| h != 0 && h != main && IsWindowVisible(h) != 0;
                SetFocus([before, list, nav].into_iter().find(|h| alive(*h)).unwrap_or(0));
                return 0;
            }
            0x111 => {
                let (id, what) = (w & 0xFFFF, w >> 16);
                if l != 0 && Some(l as H) != with(|app| app.controls.choose) {
                    // O filtro mudou.
                    if what == 0x300 && Some(l as H) == with(|app| app.controls.filter) {
                        let text = pages::title(l as H);
                        if with(|app| core::mem::replace(&mut app.filter, text.clone()) != text) == Some(true) {
                            show_rows();
                        }
                    }
                } else {
                    command(main, id);
                }
                return 0;
            }
            0x4E => return notified(main, l),
            0x7B => {
                // Menu de contexto dos gráficos; o do cabeçalho das colunas é em `key`.
                let Some((list, chart, nav, divider)) = with(|app| (app.controls.list, app.controls.chart, app.controls.nav, app.controls.divider)) else { return 0 };
                let mut at = Point { x: l as i16 as i32, y: (l >> 16) as i16 as i32 };
                if w == chart {
                    content_menu((l != -1).then_some(at), None);
                    return 0;
                }
                // Na navegação, na barra ou no alto da página: as partes. O título da janela
                // tem o menu dele.
                ScreenToClient(main, &mut at);
                if w == nav || w == divider && w != 0 || w == main && l != -1 && (0..client(main).bottom).contains(&at.y) {
                    let chosen = parts_menu().ask(main);
                    if chosen != 0 {
                        command(main, chosen);
                    }
                    return 0;
                }
                if w == list && l == -1 {
                    actions::menu(main, beside_selection(list));
                    return 0;
                }
            }
            0x24 => {
                // Menor que isto não cabe nada.
                let info = l as *mut Point;
                *info.add(3) = Point { x: px(360), y: px(260) };
                return 0;
            }
            0x02 => {
                remember_widths();
                let mut area = Rect::default();
                GetWindowRect(main, &mut area);
                with(|app| {
                    let maximized = GetWindowLongA(main, -16) & 0x0100_0000 != 0;
                    app.config.set("window.maximized", maximized as i32);
                    if !maximized && IsIconic(main) == 0 {
                        for (key, value) in [("left", area.left), ("top", area.top), ("width", area.width()), ("height", area.height())] {
                            app.config.set(&format!("window.{key}"), value);
                        }
                    }
                    app.config.save();
                    app.main = 0;
                    app.menu = 0;
                    app.controls = Controls::default();
                    (app.rows, app.loaded, app.images) = Default::default();
                });
            }
            _ => {}
        }
        aw!(DefWindowProcA / DefWindowProcW(main, message, w, l))
    }
}

unsafe fn notified(main: H, l: isize) -> isize {
    let header = l as *const i32;
    let (from, code) = unsafe { (*header as H, *header.add(2)) };
    let Some((nav, list)) = with(|app| (app.controls.nav, app.controls.list)) else {
        // A lista perguntou enquanto o estado estava em uso: fica em branco.
        return 0;
    };
    let after = unsafe { header.add(3) };
    match code {
        -150 | -177 if from == list => unsafe { answer(after as *mut usize) },
        -108 if from == list => {
            // Coluna clicada: ordena por ela, ou inverte. Números e consumo
            // começam pelo maior.
            let at = unsafe { *after.add(1) } as usize;
            with(|app| {
                let Some(&column) = app.columns.get(at) else { return };
                let number = PAGES[app.page].columns[column].right;
                app.sort = if app.sort.0 == column as i32 { (app.sort.0, !app.sort.1) } else { (column as i32, number) };
                let key = PAGES[app.page].key;
                app.config.set(&format!("{key}.sort"), app.sort.0);
                app.config.set(&format!("{key}.down"), app.sort.1 as i32);
                app.config.save();
            });
            show_rows();
        }
        // O Windows 95 de fábrica não pergunta: ali os nós ficam com a letra comum.
        -12 if from == list => return unsafe { dress(l as *mut u32, |at| with(|app| app.rows.get(at).map(|row| look(row, app.depths.get(at).copied().unwrap_or(0)))).flatten().unwrap_or(Look::Plain)) },
        -2 if from == list && with(|app| app.page) == Some(pages::SENSORS) => limit_clicked(main, list),
        -3 if from == list => actions::act(main, actions::MAIN),
        -4 if from == list => actions::act(main, actions::MAIN),
        -5 if from == list => {
            let mut at = Point::default();
            unsafe { GetCursorPos(&mut at) };
            actions::menu(main, at);
        }
        -551 if from == nav => {
            let at = send(nav, 0x130B, 0, 0) as usize;
            if let Some(&page) = visible_pages().get(at) {
                select(page);
            }
        }
        -402 | -451 if from == nav => {
            // Ação, item de antes (40 bytes) e item novo, que termina no número.
            let page = unsafe { *(after as *const usize).add(1 + 10 + 9) };
            if page < PAGES.len() && Some(page) != with(|app| app.page) {
                select(page);
            }
        }
        _ => {}
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::Cell;

    fn row(key: &str, parent: Option<&str>, value: i64) -> Row {
        let cell = |text: &str, number| Cell { text: text.to_string(), number };
        Row { key: key.to_string(), parent: parent.map(|p| p.to_string()), cells: Vec::from([cell(key, None), cell("", Some(value))]), pid: 1, ..Row::default() }
    }

    fn keys(list: &(Vec<Row>, Vec<u8>)) -> String {
        list.0.iter().enumerate().map(|(i, r)| format!("{}{}", r.key, list.1.get(i).copied().unwrap_or(0))).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn todo_utilitario_tem_submenu() {
        assert_eq!(UTILITY_GROUPS.iter().map(|(_, count)| count).sum::<usize>(), UTILITIES.len());
    }

    #[test]
    fn arvore_ordem_e_filtro() {
        let rows = [row("b", None, 1), row("a", None, 2), row("y", Some("b"), 5), row("x", Some("b"), 9), row("z", Some("y"), 0)];
        assert_eq!(keys(&arrange(&rows, "", (0, false), true)), "a0 b0 x1 y1 z2");
        assert_eq!(keys(&arrange(&rows, "", (1, true), true)), "a0 b0 x1 y1 z2");
        assert_eq!(keys(&arrange(&rows, "", (0, false), false)), "a0 b0 x0 y0 z0");
        assert_eq!(keys(&arrange(&rows, "Z", (0, false), true)), "b0 y1 z2");
        assert_eq!(keys(&arrange(&rows, "nada", (0, false), true)), "");
    }

    #[test]
    fn nos_na_ordem() {
        let node = |key: &str, node: Node| Row { node, pid: 0, cells: Vec::from([pages::Cell { text: key.to_string(), number: None }, pages::Cell { text: String::new(), number: None }]), ..row(key, None, 0) };
        let rows = [row("1", Some("m"), 5), row("2", Some("m"), 1), row("3", None, 9), row("z", None, 0), node("m", Node::Loose)];
        assert_eq!(keys(&arrange(&rows, "", (0, false), true)), "m0 11 21 30 z0", "pelo nome, antes das linhas");
        let twins = [row("3", None, 9), row("z", None, 0), node("m", Node::Loose), Row { cells: node("m", Node::Loose).cells, ..row("1", Some("m"), 5) }];
        assert_eq!(keys(&arrange(&twins, "", (0, false), true)), "30 m0 11 z0", "o de um programa, entre os outros programas");
        assert_eq!(keys(&arrange(&rows, "", (1, true), true)), "30 m0 11 21 z0", "por outra coluna, onde está a primeira linha dele");
        assert_eq!(keys(&arrange(&rows, "", (1, false), true)), "z0 m0 21 11 30");
        assert_eq!(keys(&arrange(&rows, "", (0, false), false)), "10 20 30 z0", "na lista corrida, só as linhas");
        assert_eq!(keys(&arrange(&rows, "M", (0, false), true)), "m0 11 21", "o nome de um nó traz o que está nele");
        assert_eq!(keys(&arrange(&rows, "2", (0, false), true)), "m0 21");
        let rows = [node("b", Node::Fixed), node("a", Node::Fixed), row("1", Some("a"), 5), row("2", Some("b"), 1)];
        assert_eq!(keys(&arrange(&rows, "", (0, true), true)), "b0 21 a0 11", "os de lugar certo não saem dele");
    }

    #[test]
    fn destaque_dos_nos() {
        let node = Row { node: Node::Fixed, ..Row::default() };
        let device = Row { device: true, ..node.clone() };
        assert_eq!([look(&node, 0), look(&device, 1), look(&node, 1), look(&row("a", None, 0), 0)], [Look::Strong, Look::Device, Look::Plain, Look::Plain]);
    }

    #[test]
    fn pais_em_circulo_nao_somem() {
        let rows = [row("a", Some("b"), 0), row("b", Some("a"), 0)];
        assert_eq!(arrange(&rows, "", (0, false), true).0.len(), 2);
    }
}
