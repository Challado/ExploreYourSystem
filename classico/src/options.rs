//! A caixa de Opções. Nada vale antes do OK, e Cancelar desfaz tudo.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::with;
use crate::cell::Global;
use crate::pages::PAGES;
use crate::reg::Key;
use crate::sensors::DIRECT;
use crate::text::*;
use crate::tray::{HINTS, ICONS, LINES, OUTSIDE, OUTSIDE_SENSORS};
use crate::ui::*;
use crate::win::*;
use crate::{alerts, aw, divider, limits, usage, window};

pub const CLASS: &str = "ExploreYourSystemClassicoOpcoes";
const TABS: [&str; 7] = ["Geral", "Bandeja", "Popup", "Abas", "Sensores", "Histórico", "Barra de status"];
pub const HISTORY_TAB: usize = 5;
/// O botão que abre a lista dos limites.
const LIMITS: usize = 50;
/// O que abre a lista dos sensores do popup.
const CHOSEN: usize = 51;
/// O que põe tudo como no primeiro uso.
const RESTORE: usize = 52;
/// O que abre a lista dos avisos de cada programa.
const KEPT: usize = 53;
/// O que abre o cadastro dos sensores externos.
const EXTERNAL: usize = 54;
const FIRST: usize = 100;
const RISK: &str = "O programa vai conversar direto com o chip de sensores da placa-mãe, só para ler temperaturas, ventoinhas e tensões. Se outra placa usar as mesmas portas, ou se outro programa estiver lendo o chip ao mesmo tempo, o computador pode travar: salve o que estiver aberto antes. Quer ligar mesmo assim?";
const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

enum Kind {
    Check,
    Combo,
    Color(u32),
}

struct Field {
    tab: usize,
    key: String,
    kind: Kind,
    window: H,
}

struct Dialog {
    window: H,
    tabs: H,
    fields: Vec<Field>,
    /// Os textos, que só aparecem e somem com a aba.
    labels: Vec<(usize, H)>,
    /// Os idiomas da lista, na ordem dela.
    languages: Vec<&'static str>,
    /// As chaves dos sensores das duas listas do ícone de clima, na ordem delas.
    sensors: [Vec<String>; 2],
}

static DIALOG: Global<Option<Dialog>> = Global::new(None);

fn dialog<R>(work: impl FnOnce(&mut Dialog) -> R) -> Option<R> {
    DIALOG.try_with(|d| d.as_mut().map(work)).flatten()
}

pub fn window_open() -> H {
    dialog(|d| d.window).unwrap_or(0)
}

// --- Iniciar com o Windows -------------------------------------------------------------------

pub fn starts_with_windows() -> bool {
    Key::open(HKCU, RUN).and_then(|key| key.text(TITLE)).is_some()
}

fn start_with_windows(on: bool) -> bool {
    let command = format!("\"{}\" --tray", crate::config::program());
    match Key::create(HKCU, RUN) {
        Some(key) if on => key.set_text(TITLE, &command),
        Some(key) => key.delete(TITLE) || !starts_with_windows(),
        None => false,
    }
}

// --- Montagem -----------------------------------------------------------------------------------

/// Põe os controles de uma aba, de cima para baixo.
struct Builder {
    tab: usize,
    window: H,
    font: H,
    unit: i32,
    area: Rect,
    y: i32,
    out: Dialog,
}

impl Builder {
    fn px(&self, v: i32) -> i32 {
        v * self.unit / 13
    }
    fn row(&self, left: i32, width: i32, height: i32) -> Rect {
        let (x, y) = (self.area.left + self.px(left), self.y);
        Rect::new(x, y, (x + self.px(width)).min(self.area.right), y + self.px(height))
    }
    fn add(&mut self, key: &str, kind: Kind, class: &str, text: &str, style: u32, at: Rect) -> H {
        let id = FIRST + self.out.fields.len();
        let made = control(class, text, style, at, self.window, id, self.font);
        self.out.fields.push(Field { tab: self.tab, key: key.to_string(), kind, window: made });
        made
    }
    fn label(&mut self, text: &str, at: Rect) {
        let made = control("STATIC", &tr(text), 0, at, self.window, 0, self.font);
        self.out.labels.push((self.tab, made));
    }
    /// O nome de um assunto, um pouco abaixo do anterior.
    fn title(&mut self, text: &str) {
        self.y += self.px(10);
        let at = self.row(0, 400, 17);
        self.label(text, at);
        self.y += self.px(20);
    }
    /// Uma explicação, em quantas linhas precisar.
    fn note(&mut self, text: &str) {
        let mut at = self.row(18, 440, 17);
        at.bottom = at.top + crate::notice::height(self.window, self.font, at.width(), &tr(text)) + self.px(2);
        self.label(text, at);
        self.y += at.height() + self.px(5);
    }
    fn button(&mut self, id: usize, text: &str, at: Rect) {
        let made = control("BUTTON", &tr(text), 0x1_0000, at, self.window, id, self.font);
        self.out.labels.push((self.tab, made));
    }
    fn check(&mut self, key: &str, text: &str, on: bool) {
        self.check_in(0, 460, key, text, on);
    }
    fn check_in(&mut self, left: i32, width: i32, key: &str, text: &str, on: bool) {
        // Num idioma de palavras longas, em duas linhas.
        let mut at = self.row(left, width, 17);
        let tall = crate::notice::height(self.window, self.font, at.width() - self.px(20), &tr(text));
        at.bottom = at.bottom.max(at.top + tall + self.px(2));
        self.check_at(key, text, on, at);
        self.y += at.height() + self.px(3);
    }
    fn check_at(&mut self, key: &str, text: &str, on: bool, at: Rect) {
        let made = self.add(key, Kind::Check, "BUTTON", &tr(text), 0x1_2003, at);
        send(made, 0xF1, on as usize, 0);
    }
    fn combo(&mut self, key: &str, text: &str, items: &[String], chosen: usize, left: i32) {
        let mut at = self.row(left, 180 - left, 17);
        at.top += self.px(3);
        self.label(text, at);
        self.combo_in(key, items, chosen, 180, 220);
        self.y += self.px(25);
    }
    fn combo_in(&mut self, key: &str, items: &[String], chosen: usize, left: i32, width: i32) {
        // A altura é a da lista aberta.
        let at = self.row(left, width, 200);
        let made = self.add(key, Kind::Combo, "COMBOBOX", "", 0x21_0003, at);
        fill_combo(made, items, chosen);
        // Aberta, a lista é mais larga que o campo: os nomes são longos.
        send(made, 0x160, self.px(300) as usize, 0);
    }
    /// O nome de um campo curto, na mesma linha dele.
    fn beside(&mut self, text: &str, left: i32, width: i32) {
        let mut at = self.row(left, width, 17);
        at.top += self.px(3);
        self.label(text, at);
    }
    fn color(&mut self, key: &str, text: &str, value: u32, left: i32) {
        let at = self.row(left, 130, 21);
        // Desenhado por nós, para mostrar a cor escolhida.
        self.add(key, Kind::Color(value), "BUTTON", &tr(text), 0x1_000B, at);
    }
}

pub fn open(owner: H) {
    open_at(owner, 0);
}

/// Abre a caixa numa das abas.
pub fn open_at(owner: H, tab: usize) {
    let already = window_open();
    if already != 0 {
        unsafe { SetForegroundWindow(already) };
        return;
    }
    let Some((font, unit)) = with(|app| (app.font, app.unit)) else { return };
    let s = |v: i32| v * unit / 13;
    // A borda e o título variam de um Windows para outro.
    let (edge, caption) = unsafe { (GetSystemMetrics(7) * 2, GetSystemMetrics(8) * 2 + GetSystemMetrics(4)) };
    let (width, height) = (s(500) + edge, s(400) + caption);
    let title = format!("{TITLE} — {}", tr("Opções…").trim_end_matches('…'));
    let made = window(CLASS, &title, 0x80C8_0000, 0x1, centered(width, height), owner, 0);
    let mut inside = client(made);
    let (margin, button) = (s(8), s(23));
    let around = Rect::new(margin, margin, inside.right - margin, inside.bottom - margin * 2 - button);
    let tabs = control("SysTabControl32", "", 0x1_0240, around, made, 0, font);
    for (i, name) in TABS.iter().enumerate() {
        let name = tz(name);
        let item = [1usize, 0, 0, name.at(), 0, 0, 0];
        send_text(tabs, 0x1307, 0x133E, i, item.as_ptr() as isize);
    }
    let mut page = around;
    send(tabs, 0x1328, 0, &mut page as *mut Rect as isize);
    // Num idioma de palavras longas as abas vão em duas fileiras, e a caixa cresce com elas.
    let more = page.top - around.top - s(28);
    if more > 0 {
        let area = centered(width, height + more);
        unsafe { SetWindowPos(made, 0, area.left, area.top, area.width(), area.height(), 0x14) };
        inside = client(made);
        page.bottom += more;
    }
    // Só a fileira das abas: o corpo delas muda de cor com o tema do XP, e os
    // textos por cima ficariam com um fundo diferente.
    place(tabs, Rect { bottom: page.top, ..around });
    page = Rect::new(page.left + s(8), page.top + s(8), page.right - s(6), page.bottom);
    let out = Dialog { window: made, tabs, fields: Vec::new(), labels: Vec::new(), languages: Vec::new(), sensors: Default::default() };
    let mut b = Builder { tab: 0, window: made, font, unit, area: page, y: page.top, out };
    fields(&mut b);
    // Na linha dos botões, só com a aba "Geral": no corpo dela falta altura em alguns idiomas.
    b.tab = 0;
    let bottom = inside.bottom - margin;
    b.button(RESTORE, "Restaurar tudo ao padrão…", Rect::new(margin, bottom - button, margin + s(200), bottom));

    let y = inside.bottom - margin - button;
    for (i, (id, text)) in [(1, "OK".to_string()), (2, tr("Cancelar"))].into_iter().enumerate() {
        let x = inside.right - (margin + s(82)) * (2 - i as i32);
        control("BUTTON", &text, if id == 1 { 0x1_0001 } else { 0x1_0000 }, Rect::new(x, y, x + s(82), y + button), made, id, font);
    }
    DIALOG.set(Some(b.out));
    send(tabs, 0x130C, tab, 0);
    show_tab(tab);
    begin_dialog(made, owner, tabs);
}

fn fields(b: &mut Builder) {
    let Some(config) = with(|app| app.config.clone()) else { return };
    let texts = |list: &[&str]| list.iter().map(|text| tr(text)).collect::<Vec<_>>();

    let languages = crate::text::languages();
    let mut names = Vec::from([tr("Automático (idioma do Windows)")]);
    names.extend(languages.iter().map(|(_, name)| name.to_string()));
    b.out.languages = core::iter::once("").chain(languages.iter().map(|(at, _)| code(*at))).collect();
    let language = config.get("language").unwrap_or("");
    let at = b.out.languages.iter().position(|code| *code == language).unwrap_or(0);
    b.combo("language", "Idioma", &names, at, 0);
    let speeds: Vec<&str> = window::SPEEDS.iter().map(|s| s.0).collect();
    b.combo("speed", "Velocidade de atualização", &texts(&speeds), config.number("speed", 1) as usize, 0);
    b.combo("net.bits", "Unidade do tráfego de rede", &texts(&["Bytes por segundo (KB/s, MB/s)", "Bits por segundo (kbps, Mbps)"]), config.on("net.bits", false) as usize, 0);
    b.combo("nav.tree", "Navegação", &texts(&["Navegar por abas", "Navegar pela árvore lateral"]), config.on("nav.tree", false) as usize, 0);
    b.y += b.px(4);
    b.check("lists.tree", "Exibir itens em árvore", config.on("lists.tree", true));
    b.check("window.topmost", "Manter a janela por cima das outras", config.on("window.topmost", false));
    b.check("", "Iniciar com o Windows", starts_with_windows());
    b.check(crate::network::MEASURE, "Medir as respostas da rede e do roteador", config.on(crate::network::MEASURE, false));
    let at = b.row(18, 385, 50);
    b.label("Com a página Rede ou a Sensores aberta, manda um pacote de teste ao roteador e ao servidor de nomes a cada 5 segundos e pergunta ao roteador o que ele sabe da Internet.", at);

    (b.tab, b.y) = (1, b.area.top);
    for icon in &ICONS {
        if icon.show.is_empty() {
            let at = b.row(0, 400, 17);
            b.label(icon.name, at);
            b.y += b.px(20);
        } else {
            b.check(icon.key, icon.show, config.on(icon.key, false));
        }
        // O estilo e as cores numa linha só: são cinco ícones, e a tela pode ser a de 640x480.
        let key = format!("{}.style", icon.key);
        b.beside("Estilo:", 16, 58);
        b.combo_in(&key, &texts(&icon.style_names()), config.number(&key, icon.usual) as usize, 76, 126);
        for n in 0..2 {
            if !icon.labels[n].is_empty() {
                let key = format!("{}.color{}", icon.key, n + 1);
                b.color(&key, icon.labels[n], config.number(&key, icon.colors[n] as i32) as u32, if n == 0 { 208 } else { 342 });
            }
        }
        b.y += b.px(25);
    }
    for place in 0..2 {
        let (names, keys, at) = crate::outsidebox::choices(place);
        let left = 16 + place as i32 * 228;
        b.beside(&format!("{}:", fill("Sensor {0}", &[&(place + 1).to_string()])), left, 68);
        b.combo_in(OUTSIDE_SENSORS[place], &names, at, left + 70, 150);
        b.out.sensors[place] = keys;
    }
    b.y += b.px(26);
    let at = b.row(16, 300, 23);
    b.button(EXTERNAL, crate::outsidebox::LABEL, at);
    b.y += b.px(27);
    for (key, text) in HINTS {
        b.check(key, text, config.on(key, true));
    }

    (b.tab, b.y) = (2, b.area.top);
    b.combo("popup.dark", "Aparência", &texts(&["Claro", "Escuro"]), config.on("popup.dark", true) as usize, 0);
    let at = b.row(0, 400, 17);
    b.label("Linhas do popup", at);
    b.y += b.px(20);
    // Em duas colunas: numa só não caberiam em 640x480.
    let mut ends = [b.y; 2];
    for (i, (key, name, usual)) in LINES.into_iter().enumerate() {
        let half = i / LINES.len().div_ceil(2);
        b.y = ends[half];
        b.check_in(half as i32 * 205, 190, key, name, config.on(key, usual));
        ends[half] = b.y;
    }
    b.y = ends[0].max(ends[1]) + b.px(6);
    let at = b.row(0, 300, 23);
    b.button(CHOSEN, "Sensores no popup…", at);

    (b.tab, b.y) = (3, b.area.top);
    let at = b.row(0, 400, 17);
    b.label("Abas visíveis", at);
    b.y += b.px(20);
    // Nos mesmos ramos da árvore lateral, em duas colunas.
    let top = b.y;
    for (branch, group) in crate::pages::BRANCHES.into_iter().enumerate() {
        if branch == 2 {
            b.y = top;
        }
        let left = if branch == 2 { 205 } else { 0 };
        let at = b.row(left, 190, 17);
        b.label(group, at);
        b.y += b.px(19);
        for page in PAGES.iter().filter(|page| page.branch == branch) {
            let key = format!("page.{}", page.key);
            let at = b.row(left + 14, 176, 17);
            b.check_at(&key, page.name, config.on(&key, true), at);
            b.y += b.px(20);
        }
        b.y += b.px(6);
    }
    let at = b.row(205, 190, 17);
    b.label("Partes da página", at);
    b.y += b.px(19);
    for (key, name) in divider::PARTS {
        b.check_in(219, 176, key, name, config.on(key, true));
    }

    (b.tab, b.y) = (4, b.area.top);
    b.check("alert.failure", "Avisar quando um disco prever que vai falhar", config.on("alert.failure", true));
    b.y += b.px(2);
    let choices: Vec<&str> = limits::DISK_LIMITS.iter().map(|(name, _)| *name).collect();
    b.combo("alert.disk", &format!("{}:", tr("Disco quente")), &texts(&choices), limits::disk_choice(&config), 0);
    let at = b.row(180, 220, 23);
    b.button(LIMITS, "Limite de cada sensor…", at);
    b.y += b.px(28);
    let at = b.row(180, 280, 23);
    b.button(EXTERNAL, crate::outsidebox::LABEL, at);
    b.y += b.px(32);
    let at = b.row(0, 400, 48);
    b.label(fill("{0} O aviso vem se durar dez segundos, e no máximo a cada meia hora.", &[""]).trim(), at);
    // No NT, um programa não alcança as portas sem um driver.
    if !crate::sys::windows().nt {
        b.y += b.px(54);
        b.check(DIRECT, "Ler o chip de sensores da placa-mãe (pode travar o computador)", config.on(DIRECT, false));
    }

    (b.tab, b.y) = (HISTORY_TAB, b.area.top);
    b.check(crate::connections::FOLLOW, "Anotar no Histórico as conexões que abrem e fecham", config.on(crate::connections::FOLLOW, false));
    if crate::sys::windows().nt {
        b.check(crate::noted::KEY, crate::noted::NAME, config.on(crate::noted::KEY, true));
    }
    b.title("Uso por programa");
    b.check(usage::KEY, usage::LABEL, config.on(usage::KEY, true));
    b.note("É o que a página \"Uso por programa\" e o \"Maior consumo\" dos gráficos mostram: 24 horas, uma a uma, e 30 dias.");
    b.title("Avisos");
    b.check(alerts::STARTUP_KEY, alerts::STARTUP_LABEL, config.on(alerts::STARTUP_KEY, true));
    b.note("Os de cada programa (abrir, fechar, usar muito processador ou muita memória) ficam no botão direito do processo, em \"Avisar quando…\".");
    let at = b.row(18, 260, 23);
    b.button(KEPT, crate::keeplist::OPEN, at);

    (b.tab, b.y) = (HISTORY_TAB + 1, b.area.top);
    b.check("window.status", "Mostrar a barra de status", config.on("window.status", true));
    b.y += b.px(6);
    let at = b.row(0, 400, 17);
    b.label("O que a barra mostra", at);
    b.y += b.px(20);
    for (key, name, usual) in window::STATUS_PARTS {
        b.check(key, name, config.on(key, usual));
    }
}

/// Enche uma lista de escolha, no lugar do que havia nela.
fn fill_combo(combo: H, items: &[String], chosen: usize) {
    send(combo, 0x14B, 0, 0);
    for item in items {
        let item = z(item);
        send_text(combo, 0x143, 0x143, 0, item.ptr() as isize);
    }
    send(combo, 0x14E, chosen, 0);
}

/// O cadastro dos sensores externos, aberto daqui, mudou as listas do ícone deles: a escolha
/// ainda não gravada fica, se o sensor ainda existe.
pub fn refresh_outside() {
    for (place, name) in OUTSIDE_SENSORS.iter().enumerate() {
        let Some(Some((combo, before))) = dialog(|d| Some((d.fields.iter().find(|f| f.key == *name)?.window, d.sensors[place].clone()))) else { return };
        let picked = usize::try_from(send(combo, 0x147, 0, 0)).ok().and_then(|at| before.get(at));
        let (names, keys, at) = crate::outsidebox::choices(place);
        let at = picked.and_then(|key| keys.iter().position(|known| known == key)).unwrap_or(at);
        fill_combo(combo, &names, at);
        dialog(|d| d.sensors[place] = keys);
    }
    let icon = &ICONS[OUTSIDE];
    if let Some(check) = dialog(|d| d.fields.iter().find(|f| f.key == icon.key).map(|f| f.window)).flatten() {
        send(check, 0xF1, with(|app| icon.shown(app)).unwrap_or(false) as usize, 0);
    }
}

fn show_tab(tab: usize) {
    let Some(list) = dialog(|d| d.fields.iter().map(|f| (f.tab, f.window)).chain(d.labels.iter().copied()).collect::<Vec<_>>()) else { return };
    for (of, window) in list {
        unsafe { ShowWindow(window, if of == tab { 5 } else { 0 }) };
    }
}

/// Grava o que está na caixa e aplica.
fn accept() -> bool {
    let Some((window, languages, sensors, fields)) = dialog(|d| {
        let fields = d.fields.iter().map(|f| (f.key.clone(), f.window, match f.kind { Kind::Check => 0, Kind::Combo => 1, Kind::Color(_) => 2 }, match f.kind { Kind::Color(c) => c, _ => 0 })).collect::<Vec<_>>();
        (d.window, d.languages.clone(), d.sensors.clone(), fields)
    }) else {
        return true;
    };
    let mut values = Vec::new();
    for (key, control, kind, color) in fields {
        let value = match kind {
            0 => send(control, 0xF0, 0, 0) as i32,
            1 => send(control, 0x147, 0, 0) as i32,
            _ => color as i32,
        };
        if key.is_empty() {
            if (value != 0) != starts_with_windows() && !start_with_windows(value != 0) {
                tell(window, &fill("Não foi possível concluir a operação em {0}.", &[&tr("Iniciar com o Windows")]));
                return false;
            }
        } else if key == "language" {
            values.push((key, languages.get(value as usize).copied().unwrap_or("").to_string()));
        } else if let Some(place) = OUTSIDE_SENSORS.iter().position(|name| *name == key) {
            values.push((key, sensors[place].get(value as usize).cloned().unwrap_or_default()));
        } else {
            values.push((key, value.to_string()));
        }
    }
    if !values.iter().any(|(key, value)| key.starts_with("page.") && value == "1") {
        tell(window, &tr("Deixe ao menos uma aba visível."));
        return false;
    }
    let language = with(|app| {
        let bits = app.config.on("net.bits", false);
        if let Some((_, value)) = values.iter().find(|(key, value)| key == "net.bits" && (value == "1") != bits) {
            limits::convert_traffic(&mut app.config, value == "1");
        }
        for (key, value) in &values {
            app.config.set(key, value);
        }
        app.config.get("language").unwrap_or("").to_string()
    })
    .unwrap_or_default();
    // Grava, e avisa se não der.
    crate::app::save("language", &language);
    set_language(&language);
    true
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    unsafe {
        match message {
            0x4E if *(l as *const i32).add(2) == -551 => {
                if let Some(tabs) = dialog(|d| d.tabs) {
                    show_tab(send(tabs, 0x130B, 0, 0) as usize);
                }
                return 0;
            }
            0x111 => {
                match w & 0xFFFF {
                    1 => {
                        if accept() {
                            close(window);
                            window::apply();
                        }
                    }
                    2 => close(window),
                    LIMITS => crate::limitbox::choose(window),
                    CHOSEN => crate::limitbox::pick(window),
                    RESTORE => crate::restore_all(window),
                    KEPT => crate::keeplist::open(window),
                    EXTERNAL => crate::outsidebox::open(window),
                    id if id >= FIRST && w >> 16 == 0 => {
                        // O que pode fazer mal ao computador só se liga depois do aviso.
                        let risky = dialog(|d| d.fields.get(id - FIRST).is_some_and(|f| f.key == DIRECT)) == Some(true);
                        if risky && send(l as H, 0xF0, 0, 0) == 1 && !confirm(window, &[tr(RISK).as_str(), tr("Também lê a velocidade do AGP.").as_str()].join(" ")) {
                            send(l as H, 0xF1, 0, 0);
                        }
                        let color = dialog(|d| d.fields.get(id - FIRST).and_then(|f| if let Kind::Color(c) = f.kind { Some(c) } else { None })).flatten();
                        if let Some(chosen) = color.and_then(|color| pick_color(window, color)) {
                            dialog(|d| d.fields[id - FIRST].kind = Kind::Color(chosen));
                            InvalidateRect(l as H, core::ptr::null(), 1);
                        }
                    }
                    _ => {}
                }
                return 0;
            }
            0x2B => {
                draw_color(l as *const usize);
                return 1;
            }
            0x10 => {
                close(window);
                return 0;
            }
            _ => {}
        }
        aw!(DefWindowProcA / DefWindowProcW(window, message, w, l))
    }
}

/// Um botão de cor: o quadradinho com ela e o nome ao lado.
unsafe fn draw_color(request: *const usize) {
    unsafe {
        // DRAWITEMSTRUCT: tipo, controle, item, ação, estado, janela, tela e área.
        let (id, state, window, dc) = (*request.add(1), *request.add(4), *request.add(5), *request.add(6));
        let area = *(request.add(7) as *const Rect);
        let Some(color) = dialog(|d| d.fields.get(id.wrapping_sub(FIRST)).and_then(|f| if let Kind::Color(c) = f.kind { Some(c) } else { None })).flatten() else { return };
        let Some((font, unit)) = with(|app| (app.font, app.unit)) else { return };
        let mut face = area;
        DrawFrameControl(dc, &mut face, 4, 0x10 | if state & 1 != 0 { 0x200 } else { 0 });
        let edge = unit / 3;
        let square = Rect::new(area.left + edge + 1, area.top + edge, area.left + edge + unit * 2, area.bottom - edge);
        for (rect, color) in [(square, 0), (Rect::new(square.left + 1, square.top + 1, square.right - 1, square.bottom - 1), color)] {
            let brush = CreateSolidBrush(rgb(color));
            FillRect(dc, &rect, brush);
            DeleteObject(brush);
        }
        let text = z(&crate::pages::title(window));
        let before = SelectObject(dc, font);
        SetBkMode(dc, 1);
        SetTextColor(dc, GetSysColor(18));
        let mut rest = Rect { left: square.right + unit / 2, ..area };
        aw!(DrawTextA / DrawTextW(dc, text.ptr(), -1, &mut rest, 0x20 | 4 | 0x800 | 0x8000));
        SelectObject(dc, before);
        if state & 0x10 != 0 {
            let inside = Rect::new(area.left + 3, area.top + 3, area.right - 3, area.bottom - 3);
            DrawFocusRect(dc, &inside);
        }
    }
}

/// Fecha a caixa, se está aberta, sem gravar nada.
pub fn dismiss() {
    let window = window_open();
    if window != 0 {
        close(window);
    }
}

fn close(window: H) {
    DIALOG.set(None);
    end_dialog(window);
}
