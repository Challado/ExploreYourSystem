//! As caixas dos sensores externos (`outside`): "Sensores externos", com as fontes cadastradas; a
//! de uma fonte, em que se diz de onde vem e se marcam os sensores dela; e a de um sensor, com o
//! nome, a medida e a conta. Procurar cidades e sensores demora: acontece em outra linha de
//! execução, e a resposta volta por `WM_DONE`.
//!
//! As caixinhas das listas são escritas ("[x]"): as de verdade só existem do IE 3 em diante.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::{change, save, with};
use crate::aw;
use crate::cell::{Global, Shared};
use crate::limitbox::frame;
use crate::outside::{self, Found, Item, KINDS, Kind, LEAST_WEATHER, PACES, PROTOCOLS, Protocol, Raw, SAME, Source, Trouble, weather};
use crate::text::*;
use crate::tray;
use crate::trayicons::{self, Slot};
use crate::ui::*;
use crate::win::*;

pub const CLASS: &str = "ExploreYourSystemClassicoExternos";
pub const SOURCE_CLASS: &str = "ExploreYourSystemClassicoFonte";
pub const ITEM_CLASS: &str = "ExploreYourSystemClassicoExterno";
/// O item dos menus e o botão das Opções que abrem a lista.
pub const LABEL: &str = "Sensores externos (clima, SNMP, MQTT)…";

const OK: usize = 1;
const CANCEL: usize = 2;

// --- O que as três usam -------------------------------------------------------------------------

pub const EDIT: u32 = 0x1_0080;
const SECRET: u32 = EDIT | 0x20;
const DROP: u32 = 0x21_0003;
/// Em linhas e colunas, uma escolha só, sempre à vista, e o cabeçalho que não ordena.
pub const LIST: u32 = 0x1_800D;

pub fn text_of(window: H) -> String {
    read(1024, |to, size| {
        aw!(GetWindowTextA / GetWindowTextW(window, to, size as i32));
    })
    .trim()
    .to_string()
}

fn checked(window: H) -> bool {
    window != 0 && send(window, 0xF0, 0, 0) == 1
}

fn picked(window: H) -> Option<usize> {
    if window == 0 { None } else { usize::try_from(send(window, 0x147, 0, 0)).ok() }
}

fn add_text(combo: H, text: &str) {
    let text = z(text);
    send_text(combo, 0x143, 0x143, 0, text.ptr() as isize);
}

pub fn columns(list: H, titles: &[(&str, i32)], unit: i32) {
    for (i, (title, width)) in titles.iter().enumerate() {
        let title = tz(title);
        // LVCOLUMN: largura e texto.
        let column = [2 | 4, 0, (width * unit / 13) as usize, title.at(), 0, 0];
        send_text(list, 0x101B, 0x1061, i, column.as_ptr() as isize);
    }
    // A linha inteira escolhida, onde a lista já sabe fazer isso.
    send(list, 0x1036, 0x20, 0x20);
}

pub fn select(list: H, at: usize) {
    send(list, 0x102B, at, [8, 0, 0, 3, 3, 0, 0, 0, 0usize].as_ptr() as isize);
    send(list, 0x1013, at, 0);
}

pub fn selected(list: H) -> Option<usize> {
    usize::try_from(send(list, 0x100C, usize::MAX, 2)).ok()
}

/// Refaz a lista, mantendo a linha escolhida.
pub fn fill_rows(list: H, rows: &[Vec<String>], at: Option<usize>) {
    send(list, 0x000B, 0, 0);
    send(list, 0x1009, 0, 0);
    for (i, cells) in rows.iter().enumerate() {
        for (column, cell) in cells.iter().enumerate() {
            let cell = z(cell);
            let item = [1, i, column, 0, 0, cell.at(), 0, 0, 0];
            if column == 0 { send_text(list, 0x1007, 0x104D, 0, item.as_ptr() as isize) } else { send_text(list, 0x102E, 0x1074, i, item.as_ptr() as isize) };
        }
    }
    if let Some(at) = at.filter(|at| *at < rows.len()) {
        select(list, at);
    }
    send(list, 0x000B, 1, 0);
    unsafe { InvalidateRect(list, core::ptr::null(), 1) };
}

/// Monta uma caixa: as medidas são as de uma letra de 13 pontos.
pub struct Maker {
    pub window: H,
    font: H,
    pub unit: i32,
    right: i32,
}

impl Maker {
    pub fn new(class: &str, title: &str, width: i32, height: i32, owner: H) -> Option<Self> {
        let (font, unit) = with(|app| (app.font, app.unit))?;
        let window = frame(class, title, width * unit / 13, height * unit / 13, owner);
        Some(Self { window, font, unit, right: client(window).right })
    }
    pub fn add(&self, class: &str, text: &str, style: u32, id: usize, x: i32, y: i32, w: i32, h: i32) -> H {
        let s = |v: i32| v * self.unit / 13;
        control(class, text, style, Rect::new(s(x), s(y), s(x + w).min(self.right - s(8)), s(y + h)), self.window, id, self.font)
    }
    pub fn label(&self, text: &str, x: i32, y: i32, w: i32, h: i32) -> H {
        self.add("STATIC", &tr(text), 0x80, 0, x, y, w, h)
    }
    /// O nome de um campo.
    pub fn name(&self, text: &str, x: i32, y: i32, w: i32) -> H {
        // O que não cabe numa linha usa duas, no mesmo lugar.
        let text = format!("{}:", tr(text));
        let twice = self.span(&text) > w;
        self.add("STATIC", &text, 0x80, 0, x, if twice { y - 6 } else { y }, w, if twice { 27 } else { 16 })
    }
    /// A largura de um texto já traduzido, na medida da caixa.
    fn span(&self, text: &str) -> i32 {
        crate::notice::span(self.window, self.font, text) * 13 / self.unit + 1
    }
    /// A largura de um botão: a de sempre, ou o que o idioma pedir.
    fn room(&self, text: &str, least: i32) -> i32 {
        least.max(self.span(&tr(text)) + 22)
    }
    /// Botões lado a lado: cada um com o lugar de que precisa, e o que sobra dividido entre todos.
    pub fn buttons<const N: usize>(&self, which: [(usize, &str); N], x: i32, y: i32, w: i32) -> [H; N] {
        let wants = which.map(|(_, text)| self.room(text, 60));
        let (free, asked) = (w - 6 * (N as i32 - 1), wants.iter().sum::<i32>());
        let mut left = x;
        core::array::from_fn(|i| {
            let wide = if asked <= free { wants[i] + (free - asked) / N as i32 } else { wants[i] * free / asked };
            let made = self.button(which[i].0, which[i].1, left, y, wide);
            left += wide + 6;
            made
        })
    }
    fn button(&self, id: usize, text: &str, x: i32, y: i32, w: i32) -> H {
        self.add("BUTTON", &tr(text), if id == OK { 0x1_0001 } else { 0x1_0000 }, id, x, y, w, 23)
    }
    fn check(&self, id: usize, text: &str, on: bool, x: i32, y: i32, w: i32) -> H {
        let made = self.add("BUTTON", &tr(text), 0x1_0003, id, x, y, w, 17);
        send(made, 0xF1, on as usize, 0);
        made
    }
    pub fn combo(&self, id: usize, items: &[String], chosen: usize, x: i32, y: i32, w: i32) -> H {
        let made = self.add("COMBOBOX", "", DROP, id, x, y, w, 200);
        items.iter().for_each(|item| add_text(made, item));
        send(made, 0x14E, chosen.min(items.len().max(1) - 1), 0);
        made
    }
}

// --- A lista das fontes --------------------------------------------------------------------------

const SOURCES: usize = 10;
const ADD: usize = 11;
const CHANGE: usize = 12;
const REMOVE: usize = 13;
const NOW: usize = 14;
/// As caixinhas da fonte escolhida.
const POLL: usize = 15;
const IN_TRAY: usize = 16;
const IN_POPUP: usize = 17;

const COLUMNS: [(&str, i32); 6] = [("Nome", 100), ("Tipo", 96), ("Endereço ou lugar", 118), ("Sensores", 62), ("Aparece em", 104), ("Situação", 84)];
pub const POLL_LABEL: &str = "Consultar esta fonte";
const TRAY_LABEL: &str = "Mostrar na bandeja, num ícone só dela";
const POPUP_LABEL: &str = "Mostrar no popup";
const NOTE: &str = "O tempo lá fora, aparelhos da rede, a casa inteligente ou qualquer endereço que responda com números. O programa só lê: nada é mudado neles.";

struct Listing {
    window: H,
    list: H,
    note: H,
    buttons: [H; 2],
    /// Consultar, bandeja e popup.
    checks: [H; 3],
    sources: Vec<Source>,
    /// As linhas e a explicação como estão na tela, para só mexer nelas quando mudam.
    shown: Vec<Vec<String>>,
    said: String,
}

static LISTING: Global<Option<Listing>> = Global::new(None);

fn listing<R>(work: impl FnOnce(&mut Listing) -> R) -> Option<R> {
    LISTING.try_with(|l| l.as_mut().map(work)).flatten()
}

/// Abre a lista, ou traz para a frente a que já está aberta.
pub fn open(owner: H) {
    if let Some(window) = listing(|l| l.window) {
        unsafe { SetForegroundWindow(window) };
        return;
    }
    let Some(sources) = with(|app| outside::load(&app.config)) else { return };
    let Some(m) = Maker::new(CLASS, "Sensores externos", 600, 336, owner) else { return };
    let list = m.add("SysListView32", "", LIST, SOURCES, 8, 8, 584, 192);
    columns(list, &COLUMNS, m.unit);
    let checks = [(POLL, POLL_LABEL, 206, 8), (IN_POPUP, POPUP_LABEL, 206, 302), (IN_TRAY, TRAY_LABEL, 224, 8)].map(|(id, text, y, x)| m.check(id, text, false, x, y, if id == IN_TRAY { 584 } else { 290 }));
    let checks = [checks[0], checks[2], checks[1]];
    let note = m.label(NOTE, 8, 246, 584, 56);
    let [_, change, remove, ..] = m.buttons([(ADD, "Acrescentar"), (CHANGE, "Editar…"), (REMOVE, "Remover"), (NOW, "Ler agora"), (CANCEL, "Fechar")], 8, 305, 584);
    let buttons = [change, remove];
    LISTING.set(Some(Listing { window: m.window, list, note, buttons, checks, sources, shown: Vec::new(), said: tr(NOTE) }));
    tick();
    if listing(|l| !l.sources.is_empty()) == Some(true) {
        select(list, 0);
    }
    enable();
    begin_dialog(m.window, owner, list);
}

/// A situação de cada fonte muda sozinha: chamada a cada tique com a caixa aberta.
pub fn tick() {
    let Some((list, note, sources)) = listing(|l| (l.list, l.note, l.sources.clone())) else { return };
    let rows: Vec<Vec<String>> = sources.iter().map(|source| Vec::from([source.name.clone(), tr(source.protocol.title()), source.address.clone(), source.items.len().to_string(), appears(source), outside::status(source).0])).collect();
    let at = selected(list);
    if listing(|l| l.shown != rows) == Some(true) {
        fill_rows(list, &rows, at);
        listing(|l| l.shown = rows);
    }
    // O porquê da situação da fonte escolhida; sem nenhuma, o que é tudo isto.
    let detail = at.and_then(|at| sources.get(at)).map(|source| outside::status(source).1).filter(|detail| !detail.is_empty()).unwrap_or_else(|| tr(NOTE));
    let mut rest = detail.chars();
    let detail: String = rest.next().into_iter().flat_map(char::to_uppercase).chain(rest).collect();
    if listing(|l| core::mem::replace(&mut l.said, detail.clone()) != detail) == Some(true) {
        set_text(note, &detail);
    }
    checks();
}

/// Se uma fonte tem ícone na bandeja, e se aparece no popup.
fn places(source: &Source) -> [bool; 2] {
    with(|app| [Slot::source(&source.id).shown(&app.config), app.config.on(trayicons::POPUP, true) && trayicons::in_popup(&app.config, &source.id)]).unwrap_or_default()
}

fn appears(source: &Source) -> String {
    tr(match places(source) {
        [true, true] => "Bandeja e popup",
        [true, false] => "Bandeja",
        [false, true] => "Popup",
        _ => "Só na página Sensores",
    })
}

/// As caixinhas de baixo são da fonte escolhida.
fn checks() {
    let Some(boxes) = listing(|l| l.checks) else { return };
    let now = chosen().map_or([false; 3], |(_, source)| {
        let [icon, popup] = places(&source);
        [source.on, icon, popup]
    });
    for (control, on) in boxes.into_iter().zip(now) {
        if checked(control) != on {
            send(control, 0xF1, on as usize, 0);
        }
    }
}

/// Um clique numa das caixinhas: vale na hora.
fn toggle(which: usize) {
    let Some((at, source)) = chosen() else { return };
    let [icon, popup] = places(&source);
    match which {
        POLL => {
            listing(|l| l.sources[at].on = !source.on);
            store();
        }
        IN_TRAY => save(&Slot::source(&source.id).show_key(), !icon as i32),
        _ => {
            change(|config| trayicons::set_popup(config, &source.id, !popup));
            if !popup {
                crate::options::mark(trayicons::POPUP);
            }
        }
    }
    tick();
    tray::update();
    crate::options::refresh_outside();
}

/// Passa a consultar uma fonte ou deixa de consultá-la; o cadastro e as escolhas ficam.
pub fn set_polled(id: &str, on: bool) {
    // Com a lista aberta, é ela que se muda; fechada, a que está gravada.
    let set = |sources: &mut Vec<Source>| sources.iter_mut().filter(|source| source.id == id).for_each(|source| source.on = on);
    if listing(|l| set(&mut l.sources)).is_some() {
        return store();
    }
    let Some(mut sources) = with(|app| outside::load(&app.config)) else { return };
    set(&mut sources);
    commit(sources);
}

/// Abre a lista com uma fonte escolhida, e o cadastro dela por cima.
pub fn open_source(owner: H, id: &str) {
    open(owner);
    let Some((window, list, Some(at))) = listing(|l| (l.window, l.list, l.sources.iter().position(|source| source.id == id))) else { return };
    select(list, at);
    if editing(|_| ()).is_none() && let Some((_, source)) = chosen() {
        edit(window, source, false);
    }
}

fn enable() {
    let Some((list, [change, remove], [poll, icon, popup])) = listing(|l| (l.list, l.buttons, l.checks)) else { return };
    let buttons = [change, remove, poll, icon, popup];
    let some = selected(list).is_some();
    unsafe {
        // O teclado não fica num botão apagado.
        if !some && buttons.contains(&GetFocus()) {
            SetFocus(list);
        }
        for button in buttons {
            EnableWindow(button, some as i32);
        }
    }
}

/// Grava as fontes e põe tudo em dia com elas.
fn store() {
    if let Some(sources) = listing(|l| l.sources.clone()) {
        commit(sources);
    }
}

fn commit(sources: Vec<Source>) {
    change(|config| outside::save(config, sources));
    with(|app| {
        app.sensors.forget_outside();
        app.read_sensors();
    });
    tray::update();
    tick();
    if with(|app| app.page) == Some(crate::pages::SENSORS) {
        crate::window::refresh(true);
    }
}

fn chosen() -> Option<(usize, Source)> {
    let at = selected(listing(|l| l.list)?)?;
    listing(|l| l.sources.get(at).cloned()).flatten().map(|source| (at, source))
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    match message {
        0x111 => match w & 0xFFFF {
            ADD => {
                let menu = Menu::popup();
                for (i, (.., title)) in PROTOCOLS.iter().enumerate() {
                    menu.item(i + 1, title);
                }
                if let Some((protocol, ..)) = menu.ask(window).checked_sub(1).and_then(|at| PROTOCOLS.get(at)) {
                    edit(window, Source::new(*protocol), true);
                }
            }
            CHANGE => {
                if let Some((_, source)) = chosen() {
                    edit(window, source, false);
                }
            }
            REMOVE => {
                if let Some((at, source)) = chosen()
                    && confirm(window, &fill("Remover {0}? Os sensores dela saem das listas e do popup, e o ícone, da bandeja.", &[&source.name]))
                {
                    listing(|l| l.sources.remove(at));
                    store();
                    enable();
                }
            }
            NOW => outside::hurry(),
            which @ (POLL | IN_TRAY | IN_POPUP) => toggle(which),
            // Enter, com a lista na frente.
            OK => drop(unsafe { PostMessageA(window, 0x111, CHANGE, 0) }),
            CANCEL => close(window),
            _ => {}
        },
        0x4E if w == SOURCES => unsafe {
            match *(l as *const i32).add(2) {
                -3 => drop(PostMessageA(window, 0x111, CHANGE, 0)),
                // A tecla Del (`NMLVKEYDOWN`).
                -155 if *(l as *const u16).add(6) == 0x2E => drop(PostMessageA(window, 0x111, REMOVE, 0)),
                -101 => {
                    enable();
                    tick();
                }
                _ => {}
            }
        },
        0x10 => close(window),
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

fn close(window: H) {
    LISTING.set(None);
    end_dialog(window);
    crate::options::refresh_outside();
}

// --- Uma fonte -------------------------------------------------------------------------------------

const PLACE: usize = 21;
const CITIES: usize = 22;
const MODE: usize = 26;
const ITEMS: usize = 28;
const SEARCH: usize = 29;
const HAND: usize = 30;
const CALC: usize = 31;
const MARK: usize = 32;

const HEIGHT: i32 = 420;
const FIELD: i32 = 122;
const ITEM_COLUMNS: [(&str, i32); 4] = [("Sensor", 180), ("Medida", 82), ("Valor agora", 84), ("Onde está", 98)];

/// A resposta de uma procura, para a caixa que a pediu.
enum Answer {
    Cities(Result<Vec<(String, String)>, Trouble>),
    Items(Result<Vec<Found>, Trouble>),
}

const WM_DONE: u32 = 0x8000 + 30;
static ANSWERS: Shared<Vec<(usize, Answer)>> = Shared::new(Vec::new());

/// Uma linha da lista de sensores da fonte.
#[derive(Clone)]
struct Line {
    on: bool,
    item: Item,
    raw: Option<Raw>,
}

/// Os controles da caixa; 0 nos que este tipo de fonte não tem.
#[derive(Clone, Copy, Default)]
struct Fields {
    window: H,
    name: H,
    address: H,
    user: H,
    secret: H,
    mode: H,
    every: H,
    on: H,
    credit: H,
    list: H,
    buttons: [H; 2],
    status: H,
    icon: H,
    popup: H,
}

struct Editing {
    fields: Fields,
    source: Source,
    fresh: bool,
    lines: Vec<Line>,
    /// As cidades da lista, na ordem dela.
    cities: Vec<(String, String)>,
    /// O número da procura em curso (0 = nenhuma): uma resposta de outra não interessa mais.
    ticket: usize,
}

static EDITING: Global<Option<Editing>> = Global::new(None);
static TICKETS: Global<usize> = Global::new(0);

fn editing<R>(work: impl FnOnce(&mut Editing) -> R) -> Option<R> {
    EDITING.try_with(|e| e.as_mut().map(work)).flatten()
}

fn edit(owner: H, source: Source, fresh: bool) {
    let protocol = source.protocol;
    let title = match protocol {
        Protocol::Weather => "Clima",
        Protocol::Snmp => "Aparelho da rede (SNMP)",
        Protocol::Mqtt => "Servidor MQTT",
        Protocol::Web => "Endereço web (JSON)",
    };
    let Some(m) = Maker::new(SOURCE_CLASS, title, 484, HEIGHT, owner) else { return };
    let mut fields = Fields { window: m.window, ..Default::default() };
    let wide = 476 - FIELD;
    let row = |text: &str, y: i32| m.name(text, 8, y + 3, FIELD - 12);
    let mut y = 8;
    row("Nome", y);
    fields.name = m.add("EDIT", &source.name, EDIT, 0, FIELD, y, wide, 21);
    y += 25;
    let login = |y: i32| {
        row("Usuário e senha", y);
        (m.add("EDIT", &source.user, EDIT, 0, FIELD, y, 140, 21), m.add("EDIT", &source.secret, SECRET, 0, FIELD + 146, y, 140, 21))
    };
    let mut note = match protocol {
        Protocol::Weather => {
            row("Lugar", y);
            // A lista em que também se escreve.
            let find = m.room("Procurar a cidade", 110);
            fields.address = m.add("COMBOBOX", "", 0x21_0042, PLACE, FIELD, y, wide - find - 6, 200);
            set_text(fields.address, &source.address);
            m.button(CITIES, "Procurar a cidade", FIELD + wide - find, y - 1, find);
            y += 26;
            row("Serviço", y);
            let services: Vec<String> = core::iter::once(tr(weather::AUTOMATIC)).chain(weather::SERVICES.iter().map(|service| service.name.to_string())).collect();
            fields.mode = m.combo(MODE, &services, source.mode as usize, FIELD, y, wide);
            y += 25;
            // A altura do mais comprido: o texto muda com o serviço.
            let tall = core::iter::once(ORDER).chain(weather::SERVICES.iter().map(|service| service.note)).map(|note| crate::notice::height(m.window, m.font, wide * m.unit / 13, &tr(note)) * 13 / m.unit).max().unwrap_or(0) + 2;
            fields.credit = m.label("", FIELD, y, wide, tall);
            y += tall + 2;
            tr("Vai para o serviço só a posição do lugar, arredondada para perto de um quilômetro, e sem cifra: a dele não existe neste Windows.")
        }
        Protocol::Snmp => {
            row("Endereço", y);
            fields.address = m.add("EDIT", &source.address, EDIT, PLACE, FIELD, y, wide, 21);
            y += 25;
            row("Comunidade", y);
            fields.secret = m.add("EDIT", &source.secret, EDIT, 0, FIELD, y, 140, 21);
            y += 25;
            row("Versão", y);
            fields.mode = m.combo(MODE, &["2c".to_string(), tr("1 (aparelhos antigos)")], source.mode as usize, FIELD, y, 180);
            y += 25;
            tr("Roteadores, nobreaks de rede, impressoras, NAS: o SNMP costuma vir desligado neles. A comunidade é a senha de leitura (\"public\", se vazia) e viaja sem cifra.")
        }
        Protocol::Mqtt => {
            row("Servidor", y);
            fields.address = m.add("EDIT", &source.address, EDIT, PLACE, FIELD, y, wide, 21);
            y += 25;
            (fields.user, fields.secret) = login(y);
            y += 25;
            tr("O programa só escuta os tópicos marcados, nunca publica. Procurar escuta todos por seis segundos: aparece o que passar, e o que o servidor guarda.")
        }
        Protocol::Web => {
            row("Endereço", y);
            fields.address = m.add("EDIT", if source.address.is_empty() { "http://" } else { &source.address }, EDIT, PLACE, FIELD, y, wide, 21);
            y += 25;
            (fields.user, fields.secret) = login(y);
            y += 25;
            tr("Uma página que responda em JSON ou só com um número. Sem usuário, a senha vai como chave de acesso (Bearer), e sem cifra: neste Windows, só http://.")
        }
    };
    if fields.user != 0 && !outside::seals() {
        note = format!("{note} {}", tr("Este Windows não sabe cifrar a senha: ela fica legível no arquivo de configurações."));
    }
    if protocol != Protocol::Mqtt {
        row("Ler a cada", y);
        let paces = paces(protocol);
        let names: Vec<String> = paces.iter().map(|(name, _)| tr(name)).collect();
        fields.every = m.combo(0, &names, paces.iter().position(|(_, seconds)| *seconds >= source.every).unwrap_or(names.len() - 1), FIELD, y, 130);
        fields.on = m.check(0, POLL_LABEL, source.on, FIELD + 140, y + 2, wide - 140);
    } else {
        fields.on = m.check(0, POLL_LABEL, source.on, FIELD, y + 2, wide);
    }
    y += 26;
    let tall = crate::notice::height(m.window, m.font, 468 * m.unit / 13, &note) * 13 / m.unit + 2;
    m.add("STATIC", &note, 0x80, 0, 8, y, 468, tall);
    y += tall + 4;
    let look_for = m.room("Procurar o que há", 110);
    let by_hand = if protocol == Protocol::Weather { 0 } else { m.room("Acrescentar à mão…", 110) + 6 };
    let left = 462 - look_for - by_hand;
    let twice = m.span(&tr("Sensores: marque os que quer ver")) > left;
    m.label("Sensores: marque os que quer ver", 8, if twice { y - 2 } else { y + 5 }, left, if twice { 27 } else { 16 });
    if by_hand > 0 {
        m.button(HAND, "Acrescentar à mão…", 476 - look_for - by_hand, y, by_hand - 6);
    }
    m.button(SEARCH, "Procurar o que há", 476 - look_for, y, look_for);
    y += 27;
    // O que sobra é da lista.
    let below = HEIGHT - 31 - 21 - 32 - 29;
    fields.list = m.add("SysListView32", "", LIST, ITEMS, 8, y, 468, below - y - 4);
    columns(fields.list, &ITEM_COLUMNS, m.unit);
    fields.buttons = m.buttons([(MARK, "Pôr ou tirar"), (CALC, "Nome, medida e conta…")], 8, below, 468);
    fields.status = m.label(if fresh { first_step(protocol) } else { "" }, 8, below + 28, 468, 31);
    // Quem cadastra quer ver: a fonte nasce com o ícone dela, e no popup.
    let [icon, popup] = if fresh { [true; 2] } else { places(&source) };
    let wide = m.room(TRAY_LABEL, 200).min(330);
    fields.icon = m.check(0, TRAY_LABEL, icon, 8, below + 61, wide);
    fields.popup = m.check(0, POPUP_LABEL, popup, 16 + wide, below + 61, 460 - wide);
    m.button(OK, "OK", 304, HEIGHT - 31, 82);
    m.button(CANCEL, "Cancelar", 394, HEIGHT - 31, 82);

    let lines: Vec<Line> = source.items.iter().map(|item| Line { on: true, item: item.clone(), raw: None }).collect();
    let look_now = !lines.is_empty() && protocol != Protocol::Mqtt;
    EDITING.set(Some(Editing { fields, source, fresh, lines, cities: Vec::new(), ticket: 0 }));
    credit(&fields);
    show_lines(None);
    begin_dialog(m.window, owner, if fresh { fields.address } else { fields.name });
    // Uma fonte já cadastrada mostra logo o valor de cada um; o MQTT, só quando se pede.
    if look_now {
        look();
    }
}

fn first_step(protocol: Protocol) -> &'static str {
    if protocol == Protocol::Weather { "Escreva a cidade e use \"Procurar a cidade\"." } else { "Escreva o endereço e use \"Procurar o que há\"." }
}

/// Os intervalos que servem: os serviços de clima não se consultam a cada minuto.
fn paces(protocol: Protocol) -> &'static [(&'static str, u32)] {
    let from = if protocol == Protocol::Weather { PACES.iter().position(|(_, seconds)| *seconds >= LEAST_WEATHER).unwrap_or(0) } else { 0 };
    &PACES[from..]
}

const ORDER: &str = "Open-Meteo.com (CC BY 4.0), wttr.in e 7timer.info, nesta ordem: se um não responde, vai o seguinte.";

/// De quem são os dados do serviço de clima escolhido.
fn credit(fields: &Fields) {
    if fields.credit == 0 {
        return;
    }
    let text = match picked(fields.mode).and_then(|at| at.checked_sub(1)).and_then(|at| weather::SERVICES.get(at)) {
        Some(service) => service.note,
        None => ORDER,
    };
    set_text(fields.credit, &tr(text));
}

/// O que está nos campos, por cima do que a fonte já era.
fn gathered() -> Option<(Fields, Source)> {
    let (fields, mut source) = editing(|e| (e.fields, e.source.clone()))?;
    let own = |field: H| if field == 0 { String::new() } else { text_of(field) };
    source.name = outside::clean(&own(fields.name));
    source.address = own(fields.address);
    if source.address == "http://" {
        source.address.clear();
    }
    (source.user, source.secret, source.on) = (own(fields.user), own(fields.secret), checked(fields.on));
    source.mode = picked(fields.mode).unwrap_or(0) as u8;
    if let Some((_, seconds)) = picked(fields.every).and_then(|at| paces(source.protocol).get(at)) {
        source.every = *seconds;
    }
    Some((fields, source))
}

/// O que falta para se poder perguntar à fonte.
fn missing(source: &Source) -> Option<&'static str> {
    match source.protocol {
        Protocol::Weather if source.place.is_empty() => Some("Escolha antes o lugar: escreva a cidade e use \"Procurar a cidade\"."),
        Protocol::Weather => None,
        _ if source.address.is_empty() => Some("Escreva antes o endereço."),
        _ => None,
    }
}

/// Faz algo demorado fora da linha de execução da janela; a resposta chega por `WM_DONE`.
fn ask(fields: &Fields, status: &str, work: impl FnOnce() -> Answer + 'static) {
    let ticket = TICKETS.with(|last| {
        *last += 1;
        *last
    });
    editing(|e| e.ticket = ticket);
    set_text(fields.status, &tr(status));
    let window = fields.window;
    outside::run(move || {
        let answer = work();
        ANSWERS.with(|list| list.push((ticket, answer)));
        unsafe { PostMessageA(window, WM_DONE, ticket, 0) };
    });
}

/// Procura os sensores que a fonte oferece.
fn look() {
    let Some((fields, source)) = gathered() else { return };
    if let Some(missing) = missing(&source) {
        return tell(fields.window, &tr(missing));
    }
    let status = if source.protocol == Protocol::Mqtt { "Escutando por seis segundos…" } else { "Procurando…" };
    ask(&fields, status, move || Answer::Items(outside::discover(&source)));
}

fn search_city() {
    let Some(fields) = editing(|e| e.fields) else { return };
    // "Campinas, São Paulo, Brasil" foi escrito pela lista: procura-se pelo nome.
    let name = text_of(fields.address).split(',').next().unwrap_or("").trim().to_string();
    if name.chars().count() < 2 {
        return tell(fields.window, &tr("Escreva o nome da cidade."));
    }
    let language = language();
    ask(&fields, "Procurando a cidade…", move || Answer::Cities(outside::cities(&name, language)));
}

fn answered(ticket: usize) {
    let answer = ANSWERS.with(|list| list.iter().position(|(known, _)| *known == ticket).map(|at| list.swap_remove(at).1));
    let Some(fields) = editing(|e| (core::mem::take(&mut e.ticket) == ticket).then_some(e.fields)).flatten() else { return };
    let say = |text: &str| set_text(fields.status, &tr(text));
    match answer {
        None => {}
        Some(Answer::Cities(Err(trouble)) | Answer::Items(Err(trouble))) => set_text(fields.status, &fill("Não deu certo: {0}.", &[&fill(trouble.0, &[&trouble.1])])),
        Some(Answer::Cities(Ok(list))) if list.is_empty() => say("Nenhum lugar com este nome. Escreva só o nome da cidade."),
        Some(Answer::Cities(Ok(list))) => {
            send(fields.address, 0x14B, 0, 0);
            list.iter().for_each(|(name, _)| add_text(fields.address, name));
            let several = list.len() > 1;
            editing(|e| e.cities = list);
            send(fields.address, 0x14E, 0, 0);
            choose_city();
            if several {
                // Há várias cidades com o mesmo nome: a lista aberta mostra que se pode trocar.
                unsafe { SetFocus(fields.address) };
                send(fields.address, 0x14F, 1, 0);
            }
        }
        Some(Answer::Items(Ok(list))) => {
            let none = list.is_empty();
            merge(list);
            say(if none { "Respondeu, mas sem nada que sirva de sensor." } else { "Marque os sensores que quer ver e confirme com OK." });
        }
    }
}

/// A cidade escolhida na lista passa a ser o lugar da fonte, e já se procura o tempo dela.
fn choose_city() {
    let Some(fields) = editing(|e| e.fields) else { return };
    let Some(at) = picked(fields.address) else { return };
    let chosen = editing(|e| {
        let city = e.cities.get(at).cloned()?;
        // O nome sugerido acompanha a cidade, a menos que a pessoa tenha dado o dela.
        let before = e.source.address.split(',').next().unwrap_or("").to_string();
        (e.source.address, e.source.place) = city.clone();
        Some((city.0.split(',').next().unwrap_or("").to_string(), before))
    });
    let Some(Some((name, before))) = chosen else { return };
    let now = text_of(fields.name);
    if now.is_empty() || now == before {
        set_text(fields.name, &name);
    }
    look();
}

/// Junta o que foi achado ao que já está na lista: os escolhidos ficam, com o valor de agora.
fn merge(found: Vec<Found>) {
    let Some(list) = editing(|e| e.fields.list) else { return };
    let at = selected(list);
    editing(|e| {
        e.lines.iter_mut().for_each(|line| line.raw = None);
        // Os que se acharam antes e não se marcaram dão lugar aos de agora.
        e.lines.retain(|line| line.on);
        let untouched = e.fresh && e.lines.is_empty();
        for found in found {
            match e.lines.iter_mut().find(|line| line.item.place == found.place && line.item.inside == found.inside) {
                Some(line) => line.raw = Some(found.raw),
                None => {
                    let usual = e.source.protocol == Protocol::Weather && untouched && weather::usual(&found.place);
                    e.lines.push(Line { on: usual, item: Item::from(&found), raw: Some(found.raw) });
                }
            }
        }
    });
    show_lines(at);
}

fn cells(protocol: Protocol, line: &Line) -> Vec<String> {
    let value = line.raw.as_ref().map_or(String::new(), |raw| line.item.show(raw, false).text());
    let place = match protocol {
        // O lugar interno dos que o programa conhece não diz nada a ninguém.
        Protocol::Weather => String::new(),
        Protocol::Snmp if outside::parse_oid(&line.item.place).is_none() => String::new(),
        _ if line.item.inside.is_empty() => line.item.place.clone(),
        _ if line.item.place.is_empty() => line.item.inside.clone(),
        _ => format!("{} · {}", line.item.place, line.item.inside),
    };
    Vec::from([format!("{}{}", if line.on { "[x] " } else { "[  ] " }, outside::shown(&line.item.name)), tr(line.item.kind.label()), value, place])
}

fn show_lines(at: Option<usize>) {
    let Some((list, rows)) = editing(|e| (e.fields.list, e.lines.iter().map(|line| cells(e.source.protocol, line)).collect::<Vec<_>>())) else { return };
    fill_rows(list, &rows, at.or(Some(0)));
    enable_items();
}

fn enable_items() {
    let Some(fields) = editing(|e| e.fields) else { return };
    let some = selected(fields.list).is_some();
    for button in fields.buttons {
        unsafe { EnableWindow(button, some as i32) };
    }
}

/// Marca ou desmarca a linha escolhida.
fn mark() {
    let Some(list) = editing(|e| e.fields.list) else { return };
    let Some(at) = selected(list) else { return };
    let cell = editing(|e| {
        let line = e.lines.get_mut(at)?;
        line.on = !line.on;
        Some(cells(e.source.protocol, &e.lines[at]).swap_remove(0))
    });
    if let Some(Some(cell)) = cell {
        let cell = z(&cell);
        send_text(list, 0x102E, 0x1074, at, [1, at, 0, 0, 0, cell.at(), 0, 0, 0].as_ptr() as isize);
    }
}

/// Dois sensores com o mesmo nome seriam um só: o segundo leva um número.
fn tell_apart(items: &mut [Item]) {
    for at in 1..items.len() {
        let (before, rest) = items.split_at_mut(at);
        let item = &mut rest[0];
        let base = item.name.clone();
        let mut number = 1;
        while before.iter().any(|known| known.name == item.name) {
            number += 1;
            // Um nome com lugares vira um texto só: o número não é de nenhum deles.
            item.name = format!("{} ({number})", if base.contains('|') { outside::shown(&base) } else { base.clone() });
        }
    }
}

fn accept() {
    let Some((fields, mut source)) = gathered() else { return };
    if let Some(missing) = missing(&source) {
        return tell(fields.window, &tr(missing));
    }
    source.items = editing(|e| e.lines.iter().filter(|line| line.on).map(|line| line.item.clone()).collect()).unwrap_or_default();
    if source.items.is_empty() {
        return tell(fields.window, &tr("Marque ao menos um sensor. Se a lista está vazia, use \"Procurar o que há\"."));
    }
    tell_apart(&mut source.items);
    if source.name.is_empty() {
        source.name = outside::clean(match source.protocol {
            Protocol::Weather => source.address.split(',').next().unwrap_or(""),
            _ => source.address.split("://").last().unwrap_or("").split('/').next().unwrap_or(""),
        });
    }
    let (icon, popup) = (checked(fields.icon), checked(fields.popup));
    let (slot, before) = (Slot::source(&source.id), places(&source)[1]);
    close_source(fields.window);
    let at = listing(|l| match l.sources.iter().position(|known| known.id == source.id) {
        Some(at) => {
            l.sources[at] = source;
            at
        }
        None => {
            l.sources.push(source);
            l.sources.len() - 1
        }
    });
    change(|config| {
        config.set(&slot.show_key(), icon as i32);
        if popup != before {
            trayicons::set_popup(config, &slot.id, popup);
        }
    });
    store();
    if let (Some(list), Some(at)) = (listing(|l| l.list), at) {
        select(list, at);
    }
}

fn close_source(window: H) {
    EDITING.set(None);
    end_dialog(window);
}

pub unsafe extern "system" fn source_call(window: H, message: u32, w: usize, l: isize) -> isize {
    match message {
        0x111 => {
            let code = w >> 16;
            match w & 0xFFFF {
                OK => {
                    // Enter no campo do lugar procura a cidade: é o que se espera dele.
                    let (combo, empty) = editing(|e| (e.fields.address, e.source.protocol == Protocol::Weather && e.source.place.is_empty())).unwrap_or((0, false));
                    if empty && unsafe { GetParent(GetFocus()) } == combo { search_city() } else { accept() }
                }
                CANCEL => close_source(window),
                CITIES => search_city(),
                PLACE if code == 1 && editing(|e| !e.cities.is_empty()) == Some(true) => choose_city(),
                // Outro nome escrito: a posição guardada já não é a deste lugar.
                PLACE if code == 5 => drop(editing(|e| {
                    if e.source.protocol == Protocol::Weather {
                        e.source.place.clear();
                    }
                })),
                MODE if code == 1 => {
                    if let Some(fields) = editing(|e| e.fields) {
                        credit(&fields);
                    }
                }
                SEARCH => look(),
                MARK => mark(),
                HAND => item_box(window, None, Item { place: String::new(), inside: String::new(), name: String::new(), kind: Kind::Plain, factor: SAME, offset: 0 }, None),
                CALC => {
                    let at = editing(|e| e.fields.list).and_then(selected);
                    if let Some(Some(line)) = at.and_then(|at| editing(|e| e.lines.get(at).cloned())) {
                        item_box(window, at, line.item, line.raw);
                    }
                }
                _ => {}
            }
        }
        WM_DONE => answered(w),
        0x4E if w == ITEMS => unsafe {
            match *(l as *const i32).add(2) {
                -3 => drop(PostMessageA(window, 0x111, MARK, 0)),
                // A barra de espaço, como numa caixinha.
                -155 if *(l as *const u16).add(6) == 0x20 => drop(PostMessageA(window, 0x111, MARK, 0)),
                // Um clique em cima da caixinha escrita.
                -2 => {
                    let mut at = Point::default();
                    GetCursorPos(&mut at);
                    let list = editing(|e| e.fields.list).unwrap_or(0);
                    ScreenToClient(list, &mut at);
                    if at.x < with(|app| app.px(22)).unwrap_or(22) {
                        PostMessageA(window, 0x111, MARK, 0);
                    }
                }
                -101 => enable_items(),
                _ => {}
            }
        },
        0x10 => close_source(window),
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

// --- Um sensor --------------------------------------------------------------------------------------

struct Changing {
    window: H,
    /// Nome, lugar, caminho no JSON, medida, fator e soma; 0 nos que não há.
    fields: [H; 6],
    at: Option<usize>,
    item: Item,
    raw: Option<Raw>,
    protocol: Protocol,
}

static CHANGING: Global<Option<Changing>> = Global::new(None);

/// Um número como a pessoa escreve, com o sinal da região.
fn write_number(value: i64, places: usize) -> String {
    outside::write_decimal(value, places).replace('.', &region(0xE, ","))
}

/// "0,1", "-17.78" ou "−17,78".
fn read_number(text: &str, places: i32) -> Option<i64> {
    outside::decimal(&text.trim().replace(',', ".").replace('−', "-"), places)
}

fn item_box(owner: H, at: Option<usize>, item: Item, raw: Option<Raw>) {
    let Some(protocol) = editing(|e| e.source.protocol) else { return };
    // Onde está: só no que a pessoa escreveu (ou vai escrever), não no que o programa já conhece.
    let place = match protocol {
        Protocol::Weather | Protocol::Web => None,
        Protocol::Snmp if at.is_some() && outside::parse_oid(&item.place).is_none() => None,
        Protocol::Snmp => Some("Número (OID)"),
        Protocol::Mqtt => Some("Tópico"),
    };
    let inside = matches!(protocol, Protocol::Mqtt | Protocol::Web);
    let height = 8 + 25 * (4 + place.is_some() as i32) + if inside { 57 } else { 0 } + 62 + 37;
    let Some(m) = Maker::new(ITEM_CLASS, "Sensor externo", 420, height, owner) else { return };
    let (x, full) = (128, 284);
    let row = |text: &str, y: i32| m.name(text, 8, y + 3, x - 14);
    let mut fields = [0; 6];
    let mut y = 8;
    row("Nome", y);
    fields[0] = m.add("EDIT", &outside::shown(&item.name), EDIT, 0, x, y, full, 21);
    y += 25;
    if let Some(text) = place {
        row(text, y);
        fields[1] = m.add("EDIT", &item.place, EDIT, 0, x, y, full, 21);
        y += 25;
    }
    if inside {
        row("Caminho no JSON", y);
        fields[2] = m.add("EDIT", &item.inside, EDIT, 0, x, y, full, 21);
        m.label("Vazio, se a resposta é só o valor. Senão, os nomes com pontos: sala.temperatura, ou lista[0].valor", x, y + 24, full, 31);
        y += 57;
    }
    row("Medida", y);
    let kinds: Vec<String> = KINDS.iter().map(|(kind, .., unit)| if unit.is_empty() { tr(kind.label()) } else { format!("{} ({unit})", tr(kind.label())) }).collect();
    fields[3] = m.combo(0, &kinds, KINDS.iter().position(|(kind, ..)| *kind == item.kind).unwrap_or(0), x, y, full);
    y += 25;
    row("Multiplicar por", y);
    fields[4] = m.add("EDIT", &write_number(item.factor, 6), EDIT, 0, x, y, 100, 21);
    y += 25;
    row("E somar", y);
    fields[5] = m.add("EDIT", &write_number(item.offset, 3), EDIT, 0, x, y, 100, 21);
    y += 27;
    m.label("A conta leva o número lido para a unidade da medida: de décimos para graus, multiplique por 0,1; de Fahrenheit, por 0,5556 e some −17,78. Trocar a medida começa os gráficos de novo.", 8, y, 404, 58);
    m.button(OK, "OK", 240, height - 31, 82);
    m.button(CANCEL, "Cancelar", 330, height - 31, 82);
    CHANGING.set(Some(Changing { window: m.window, fields, at, item, raw, protocol }));
    begin_dialog(m.window, owner, fields[0]);
}

fn accept_item() {
    let Some(Some((window, fields, at, mut item, raw, protocol))) = CHANGING.try_with(|c| c.as_ref().map(|c| (c.window, c.fields, c.at, c.item.clone(), c.raw.clone(), c.protocol))) else { return };
    let [name, place, inside, kind, factor, offset] = fields;
    let before = (item.place.clone(), item.inside.clone());
    if place != 0 {
        item.place = text_of(place);
        match protocol {
            Protocol::Snmp => match outside::parse_oid(&item.place) {
                Some(oid) => item.place = oid.iter().map(u32::to_string).collect::<Vec<_>>().join("."),
                None => return tell(window, &tr("O número (OID) é como 1.3.6.1.2.1.1.3.0: só algarismos e pontos.")),
            },
            _ if !outside::plain_topic(&item.place) => return tell(window, &tr("Escreva o tópico inteiro, sem os curingas + e #.")),
            _ => {}
        }
    }
    if inside != 0 {
        item.inside = text_of(inside);
    }
    let written = outside::clean(&text_of(name));
    // Na língua da pessoa, o nome mostrado é a tradução: sem mexer nele, fica o original.
    if written != outside::shown(&item.name) || item.name.is_empty() {
        item.name = written;
    }
    if item.name.is_empty() {
        return tell(window, &tr("Dê um nome ao sensor."));
    }
    if let Some((kind, ..)) = picked(kind).and_then(|at| KINDS.get(at)) {
        item.kind = *kind;
    }
    let (Some(factor), Some(offset)) = (read_number(&text_of(factor), 6), read_number(&text_of(offset), 3)) else {
        return tell(window, &tr("Escreva a conta só com números, como 0,1 ou −5."));
    };
    (item.factor, item.offset) = (factor, offset);
    let raw = raw.filter(|_| before == (item.place.clone(), item.inside.clone()));
    close_item(window);
    let place = editing(|e| {
        let line = Line { on: true, item, raw };
        match at.filter(|at| *at < e.lines.len()) {
            Some(at) => {
                e.lines[at] = line;
                at
            }
            None => {
                // O que se escreve à mão vem primeiro: no fim de uma lista longa não se veria.
                e.lines.insert(0, line);
                0
            }
        }
    });
    show_lines(place);
}

fn close_item(window: H) {
    CHANGING.set(None);
    end_dialog(window);
}

pub unsafe extern "system" fn item_call(window: H, message: u32, w: usize, l: isize) -> isize {
    match message {
        0x111 => match w & 0xFFFF {
            OK => accept_item(),
            CANCEL => close_item(window),
            _ => {}
        },
        0x10 => close_item(window),
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nomes_repetidos_e_numeros() {
        let item = |name: &str| Item { place: String::new(), inside: String::new(), name: name.into(), kind: Kind::Plain, factor: SAME, offset: 0 };
        let mut items = [item("A"), item("A"), item("B"), item("A")];
        tell_apart(&mut items);
        assert_eq!(items.map(|item| item.name), ["A", "A (2)", "B", "A (3)"]);
        assert_eq!([read_number("0,1", 6), read_number("−17,78", 3), read_number("x", 3), read_number("0,5556", 6)], [Some(100_000), Some(-17_780), None, Some(555_600)]);
        assert_eq!(read_number(&write_number(-500, 3), 3), Some(-500));
        assert_eq!(paces(Protocol::Weather)[0].1, LEAST_WEATHER);
    }
}
