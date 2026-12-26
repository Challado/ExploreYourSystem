//! A caixa de Opções. Nada vale antes do OK, e Cancelar desfaz tudo.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::with;
use crate::cell::Global;
use crate::connections::owners;
use crate::pages::PAGES;
use crate::reg::Key;
use crate::sensors::DIRECT;
use crate::text::*;
use crate::tray::{HINTS, LINES};
use crate::handles::shell;
use crate::trayicons::{self, HEAT, ICONS, OUTSIDE, PLACES, Slot};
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
/// Mais um ícone de sensores, e um a menos.
const ADD: usize = 55;
const DROP: usize = 56;
/// Os campos do ícone escolhido entre os que podem ser vários: não são chaves gravadas, e o que
/// está neles vai para o `Draft` dele.
const WHICH: &str = "*which";
const SHOWN: &str = "*shown";
const STYLE: &str = "*style";
const COLORS: [&str; 2] = ["*color1", "*color2"];
const SENSORS: [&str; 2] = ["*first", "*second"];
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
    /// Os ícones que podem ser vários, como estão na caixa; qual deles aparece; e as chaves das
    /// duas listas de sensores, na ordem delas.
    drafts: Vec<Draft>,
    at: usize,
    sensors: [Vec<String>; 2],
    drop: H,
}

/// Um ícone de sensores ou de uma fonte, com as escolhas ainda não gravadas.
#[derive(Clone)]
struct Draft {
    slot: Slot,
    now: Looks,
    /// O que estava gravado ao abrir: só se grava o que mudou.
    before: Looks,
}

#[derive(Clone, PartialEq)]
struct Looks {
    on: bool,
    style: i32,
    colors: [u32; 2],
    sensors: [String; 2],
}

impl Draft {
    fn new(config: &crate::config::Config, slot: Slot) -> Self {
        let sensors = PLACES.map(|part| config.get(&slot.key(part)).unwrap_or("").to_string());
        let now = Looks { on: slot.shown(config), style: slot.style(config), colors: [0, 1].map(|i| slot.color(config, i)), sensors };
        Self { slot, before: now.clone(), now }
    }
    fn write(&self, config: &mut crate::config::Config) {
        let (slot, now, before) = (&self.slot, &self.now, &self.before);
        if now.on != before.on {
            config.set(&slot.show_key(), now.on as i32);
        }
        if now.style != before.style {
            config.set(&slot.key("style"), now.style);
        }
        for i in 0..2 {
            if now.colors[i] != before.colors[i] {
                config.set(&slot.key(&format!("color{}", i + 1)), now.colors[i] as i32);
            }
            if now.sensors[i] != before.sensors[i] {
                config.set(&slot.key(PLACES[i]), &now.sensors[i]);
            }
        }
    }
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
    fn button(&mut self, id: usize, text: &str, at: Rect) -> H {
        let made = control("BUTTON", &tr(text), 0x1_0000, at, self.window, id, self.font);
        self.out.labels.push((self.tab, made));
        made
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
    let out = Dialog { window: made, tabs, fields: Vec::new(), labels: Vec::new(), languages: Vec::new(), drafts: Vec::new(), at: 0, sensors: Default::default(), drop: 0 };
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
    list_drafts();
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
    b.y += b.px(48);
    b.check(owners::KEY, owners::LABEL, config.on(owners::KEY, false));
    let at = b.row(18, 385, 50);
    b.label("Mostra em Conexões a empresa e o país de cada destino. Pergunta a uma tabela pública, que fica sabendo com que redes este computador fala.", at);
    b.y += b.px(48);
    b.check(shell::KEY, shell::LABEL, shell::on());

    (b.tab, b.y) = (1, b.area.top);
    for icon in &ICONS[..HEAT] {
        if icon.show.is_empty() {
            let at = b.row(0, 400, 17);
            b.label(icon.name, at);
            b.y += b.px(20);
        } else {
            b.check(icon.key, icon.show, config.on(icon.key, false));
        }
        // O estilo e as cores numa linha só: a tela pode ser a de 640x480.
        let key = format!("{}.style", icon.key);
        b.beside("Estilo:", 16, 58);
        b.combo_in(&key, &texts(&crate::draw::STYLES), config.number(&key, icon.usual) as usize, 76, 126);
        for n in 0..2 {
            if !icon.labels[n].is_empty() {
                let key = format!("{}.color{}", icon.key, n + 1);
                b.color(&key, icon.labels[n], config.number(&key, icon.colors[n] as i32) as u32, if n == 0 { 208 } else { 342 });
            }
        }
        b.y += b.px(25);
    }
    // Os de sensores e os das fontes podem ser muitos: a primeira lista diz de qual se fala.
    b.out.drafts = trayicons::slots(&config).into_iter().filter(|slot| slot.icon >= HEAT).map(|slot| Draft::new(&config, slot)).collect();
    b.y += b.px(4);
    b.beside("Ícone:", 0, 74);
    b.combo_in(WHICH, &[], 0, 76, 196);
    let at = b.row(284, 176, 21);
    b.check_at(SHOWN, "Mostrar na bandeja", false, at);
    b.y += b.px(25);
    b.beside("Estilo:", 16, 58);
    b.combo_in(STYLE, &[], 0, 76, 126);
    for (n, key) in COLORS.into_iter().enumerate() {
        b.color(key, ICONS[HEAT].labels[n], 0, 208 + n as i32 * 134);
    }
    b.y += b.px(25);
    for (place, key) in SENSORS.into_iter().enumerate() {
        let left = 16 + place as i32 * 228;
        b.beside(&format!("{}:", fill("Sensor {0}", &[&(place + 1).to_string()])), left, 58);
        b.combo_in(key, &[], 0, left + 60, 160);
    }
    b.y += b.px(26);
    let at = b.row(0, 122, 23);
    b.button(ADD, "Acrescentar outro", at);
    let at = b.row(126, 106, 23);
    b.out.drop = b.button(DROP, "Remover este", at);
    let at = b.row(236, 228, 23);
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
    let at = b.row(0, 226, 23);
    b.button(CHOSEN, "Sensores no popup…", at);
    let at = b.row(232, 232, 23);
    b.button(EXTERNAL, crate::outsidebox::LABEL, at);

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
    b.check(crate::windowlist::focus::KEY, crate::windowlist::focus::LABEL, config.on(crate::windowlist::focus::KEY, false));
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

fn control_of(key: &str) -> H {
    dialog(|d| d.fields.iter().find(|f| f.key == key).map(|f| f.window)).flatten().unwrap_or(0)
}

/// Guarda no rascunho do ícone à vista o que está nos campos.
fn gather() {
    let picked = |key: &str| usize::try_from(send(control_of(key), 0x147, 0, 0)).ok();
    let (on, style, sensors) = (send(control_of(SHOWN), 0xF0, 0, 0) == 1, picked(STYLE), SENSORS.map(picked));
    dialog(|d| {
        let colors = COLORS.map(|key| d.fields.iter().find(|f| f.key == key).map_or(0, |f| if let Kind::Color(color) = f.kind { color } else { 0 }));
        let sensors = [0, 1].map(|place| sensors[place].and_then(|at| d.sensors[place].get(at).cloned()));
        let Some(draft) = d.drafts.get_mut(d.at) else { return };
        (draft.now.on, draft.now.colors) = (on, colors);
        draft.now.style = style.map_or(draft.now.style, |style| style as i32);
        for (own, chosen) in draft.now.sensors.iter_mut().zip(sensors) {
            *own = chosen.unwrap_or_else(|| own.clone());
        }
    });
}

/// Refaz a lista dos ícones que podem ser vários e mostra o escolhido.
fn list_drafts() {
    let Some((slots, at)) = dialog(|d| {
        d.at = d.at.min(d.drafts.len().max(1) - 1);
        (d.drafts.iter().map(|draft| draft.slot.clone()).collect::<Vec<_>>(), d.at)
    }) else {
        return;
    };
    let names: Vec<String> = slots.iter().map(Slot::label).collect();
    fill_combo(control_of(WHICH), &names, at);
    show_draft();
}

/// Põe nos campos as escolhas do ícone à vista.
fn show_draft() {
    let Some(Some((draft, drop))) = dialog(|d| Some((d.drafts.get(d.at)?.clone(), d.drop))) else { return };
    let (slot, now) = (&draft.slot, &draft.now);
    send(control_of(SHOWN), 0xF1, now.on as usize, 0);
    let styles: Vec<String> = slot.styles().iter().map(|name| tr(name)).collect();
    fill_combo(control_of(STYLE), &styles, (now.style.max(0) as usize).min(styles.len() - 1));
    for (key, color) in COLORS.into_iter().zip(now.colors) {
        dialog(|d| d.fields.iter_mut().filter(|f| f.key == key).for_each(|f| f.kind = Kind::Color(color)));
        unsafe { InvalidateRect(control_of(key), core::ptr::null(), 1) };
    }
    for (place, key) in SENSORS.into_iter().enumerate() {
        let Some(choice) = with(|app| trayicons::choices(slot, place, &now.sensors[place], app.sensors.all())) else { return };
        fill_combo(control_of(key), &choice.names, choice.now);
        dialog(|d| d.sensors[place] = choice.keys);
    }
    // O primeiro só se desliga; o das fontes sai com a fonte.
    unsafe { EnableWindow(drop, (slot.icon == HEAT && !slot.id.is_empty()) as i32) };
}

/// Mais um ícone de sensores, já ligado; como tudo aqui, só vale com o OK.
fn add_heat() {
    gather();
    let config = with(|app| app.config.clone());
    dialog(|d| {
        let heats = d.drafts.iter().filter(|draft| draft.slot.icon == HEAT).count();
        let taken: Vec<String> = d.drafts[1..heats].iter().map(|draft| draft.slot.id.clone()).collect();
        let (Some(slot), Some(config)) = (trayicons::next_heat(&taken), config) else { return };
        // Um número que já foi de outro, tirado agora há pouco: começa do zero.
        let fresh = Draft { slot, ..Draft::new(&config, Slot::heat("0")) };
        let now = Looks { on: true, ..fresh.now };
        d.drafts.insert(heats, Draft { now, ..fresh });
        d.at = heats;
    });
    list_drafts();
}

fn drop_heat() {
    dialog(|d| {
        if d.drafts.get(d.at).is_some_and(|draft| draft.slot.icon == HEAT && !draft.slot.id.is_empty()) {
            d.drafts.remove(d.at);
            d.at -= 1;
        }
    });
    list_drafts();
}

/// O cadastro dos sensores externos, aberto daqui, mudou as fontes ou quais têm ícone (o que lá se
/// marca vale na hora): o que ainda não foi gravado dos outros campos fica.
pub fn refresh_outside() {
    if window_open() == 0 {
        return;
    }
    gather();
    let Some(config) = with(|app| app.config.clone()) else { return };
    let slots: Vec<Slot> = trayicons::slots(&config).into_iter().filter(|slot| slot.icon == OUTSIDE).collect();
    dialog(|d| {
        let seen = d.drafts.get(d.at).map(|draft| draft.slot.clone());
        let mut before: Vec<Draft> = core::mem::take(&mut d.drafts);
        d.drafts.extend(before.iter().filter(|draft| draft.slot.icon == HEAT).cloned());
        for slot in slots {
            let saved = Draft::new(&config, slot);
            d.drafts.push(match before.iter().position(|draft| draft.slot == saved.slot) {
                Some(at) => Draft { slot: saved.slot, now: Looks { on: saved.now.on, ..before.swap_remove(at).now }, before: saved.before },
                None => saved,
            });
        }
        d.at = d.drafts.iter().position(|draft| Some(&draft.slot) == seen.as_ref()).unwrap_or(0);
    });
    list_drafts();
}

/// Marca uma caixinha que outra caixa acabou de ligar.
pub fn mark(key: &str) {
    send(control_of(key), 0xF1, 1, 0);
}

fn show_tab(tab: usize) {
    let Some(list) = dialog(|d| d.fields.iter().map(|f| (f.tab, f.window)).chain(d.labels.iter().copied()).collect::<Vec<_>>()) else { return };
    for (of, window) in list {
        unsafe { ShowWindow(window, if of == tab { 5 } else { 0 }) };
    }
}

/// Grava o que está na caixa e aplica.
fn accept() -> bool {
    gather();
    let Some((window, languages, drafts, fields)) = dialog(|d| {
        let fields = d.fields.iter().map(|f| (f.key.clone(), f.window, match f.kind { Kind::Check => 0, Kind::Combo => 1, Kind::Color(_) => 2 }, match f.kind { Kind::Color(c) => c, _ => 0 })).collect::<Vec<_>>();
        (d.window, d.languages.clone(), d.drafts.clone(), fields)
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
        if key.starts_with('*') {
            continue;
        }
        if key.is_empty() {
            if (value != 0) != starts_with_windows() && !start_with_windows(value != 0) {
                tell(window, &fill("Não foi possível concluir a operação em {0}.", &[&tr("Iniciar com o Windows")]));
                return false;
            }
        } else if key == "language" {
            values.push((key, languages.get(value as usize).copied().unwrap_or("").to_string()));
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
        let heats: Vec<String> = drafts.iter().map(|draft| &draft.slot).filter(|slot| slot.icon == HEAT && !slot.id.is_empty()).map(|slot| slot.id.clone()).collect();
        trayicons::keep_heats(&mut app.config, &heats);
        drafts.iter().for_each(|draft| draft.write(&mut app.config));
        app.config.get("language").unwrap_or("").to_string()
    })
    .unwrap_or_default();
    // Grava, e avisa se não der.
    crate::app::save("language", &language);
    set_language(&language);
    shell::refresh();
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
                    ADD => add_heat(),
                    DROP => drop_heat(),
                    id if id >= FIRST && w >> 16 == 1 && dialog(|d| d.fields.get(id - FIRST).is_some_and(|f| f.key == WHICH)) == Some(true) => {
                        gather();
                        let at = send(l as H, 0x147, 0, 0).max(0) as usize;
                        dialog(|d| d.at = at);
                        show_draft();
                    }
                    id if id >= FIRST && w >> 16 == 0 => {
                        // O que pode fazer mal ao computador só se liga depois do aviso.
                        let risky = dialog(|d| d.fields.get(id - FIRST).is_some_and(|f| f.key == DIRECT)) == Some(true);
                        let asks = dialog(|d| d.fields.get(id - FIRST).is_some_and(|f| f.key == owners::KEY)) == Some(true);
                        if asks && send(l as H, 0xF0, 0, 0) == 1 && !confirm(window, &tr(owners::NOTICE)) {
                            send(l as H, 0xF1, 0, 0);
                        }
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
