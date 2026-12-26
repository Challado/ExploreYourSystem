//! A tabela única dos ícones da bandeja: o que cada um oferece para escolher
//! (estilo, cores, escala, dispositivo) e a chave em que cada escolha é gravada.
//! O menu do ícone e a aba "Bandeja" das Opções são montados a partir dela;
//! um ícone novo, ou uma escolha nova num ícone, é uma entrada a mais aqui
//! (e o desenho dela, em `main.rs`).
//!
//! Dois deles podem ser vários: o dos sensores do computador, quantos a pessoa quiser, e o
//! dos externos, um para cada fonte cadastrada. Quem diz de qual se fala é o `Slot`.

use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, CreatePopupMenu, HMENU, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING};
use windows::core::PCWSTR;

use crate::sensors::DEVICE_PREFIX;
use crate::settings::Store;
use crate::{App, icon, outside, outsidebox, perf, tray, with_app};

// --- As chaves e as listas de cada ícone -----------------------------------------------

/// Opção antiga: o ícone principal mostra uma barra por processador. Lida só
/// enquanto não há `CPU_STYLE_KEY` gravado.
pub const CPU_ICON_KEY: &str = "tray.cpu_cores";
/// O estilo do ícone principal: o índice em `CPU_STYLES`.
pub const CPU_STYLE_KEY: &str = "tray.cpu.style";
pub const CPU_STYLES: [&str; 7] = [
    "Histórico do uso total (a cor muda com a carga)",
    "Uma barra por processador, cada um com uma cor",
    "Gráfico: uso (área) e memória (linha)",
    "Barras: uso e memória",
    "Uma barra: o uso",
    "Números: uso em cima, memória embaixo",
    "LEDs: duas colunas de luzes (uso e memória)",
];
/// As cores de cada ícone: 0 as próprias dele, depois os temas de
/// `icon::NET_THEMES` (`icon::theme_colors`). A rede só tem os temas.
pub const CPU_COLORS_KEY: &str = "tray.cpu.colors";
pub const DISK_COLORS_KEY: &str = "tray.disk.colors";
pub const MEM_COLORS_KEY: &str = "tray.memory.colors";
pub const GPU_COLORS_KEY: &str = "tray.gpu.colors";
pub const NET_COLORS_KEY: &str = "tray.net.colors";

pub const DISK_STYLE_KEY: &str = "tray.disk.style";
pub const DISK_STYLES: [&str; 7] = [
    "Barras: lido e gravado agora",
    "Gráfico em linha",
    "Gráfico em área",
    "Uma barra: lido e gravado somados",
    "Números: lido em cima, gravado embaixo (bytes por segundo)",
    "Números: carga em leituras em cima, em gravações embaixo (%)",
    "LEDs: duas colunas de luzes (lido e gravado)",
];
pub const DISK_SCALE_KEY: &str = "tray.disk.scale";
/// O disco do ícone, pelo caminho do dispositivo ("" = o mais ocupado).
pub const DISK_DEVICE_KEY: &str = "tray.disk.device";
/// O que faz subir as barras e os gráficos.
pub const DISK_SCALES: [&str; 2] = ["Pela carga: o tempo ocupado do disco (%)", "Pela velocidade: bytes por segundo"];

pub const MEM_STYLE_KEY: &str = "tray.memory.style";
pub const MEM_STYLES: [&str; 6] = [
    "Uma barra: a RAM em uso",
    "Gráfico: RAM (área) e SWAP (linha)",
    "Gráfico da RAM",
    "Barras: RAM e SWAP",
    "Números: RAM em cima, SWAP embaixo",
    "LEDs: duas colunas de luzes (RAM e SWAP)",
];

pub const NET_STYLE_KEY: &str = "tray.net.style";
pub const NET_STYLES: [&str; 8] = [
    "Barras: o tráfego de agora",
    "Gráfico em linha",
    "Gráfico em área",
    "Percentual da velocidade da placa, em números",
    "Velocidade em números (unidade das Opções)",
    "Luzes: dois monitores que acendem ao enviar e ao receber",
    "Luzes com nível: os monitores enchem conforme o uso",
    "LEDs: duas colunas de luzes",
];
pub const NET_SCALE_KEY: &str = "tray.net.scale";
pub const NET_SCALES: [&str; 3] = ["Pela velocidade da placa", "Logarítmica", "Pelo pico do último minuto"];
/// A placa do ícone de rede, pelo nome ("" = as placas de verdade, somadas).
pub const NET_INTERFACE_KEY: &str = "tray.net.interface";

pub const GPU_STYLE_KEY: &str = "tray.gpu.style";
pub const GPU_STYLES: [&str; 6] = [
    "Gráfico: uso (área) e memória (linha)",
    "Gráfico do uso",
    "Barras: uso e memória",
    "Uma barra: o uso",
    "Números: uso em cima, memória embaixo",
    "LEDs: duas colunas de luzes (uso e memória)",
];
pub const HEAT_STYLE_KEY: &str = "tray.heat.view";
pub const HEAT_COLORS_KEY: &str = "tray.heat.colors";
pub const HEAT_STYLES: [&str; 5] = [
    "Números: o primeiro em cima, o segundo embaixo",
    "Barras: os dois sensores",
    "Gráfico: o primeiro (área) e o segundo (linha)",
    "Uma barra: só o primeiro",
    "LEDs: duas colunas de luzes (os dois sensores)",
];
/// Os dois sensores do ícone, cada um pela chave da linha dele na seção Sensores
/// ("" = o automático daquele lugar) ou por um destes valores.
pub const HEAT_SENSOR_KEYS: [&str; 2] = ["tray.heat.first", "tray.heat.second"];
pub const AUTO_DISK: &str = "auto:disk";
pub const AUTO_GPU: &str = "auto:gpu";
pub const AUTO_CPU: &str = "auto:cpu";
pub const AUTO_TOP: &str = "auto:top";
pub const NO_SENSOR: &str = "none";

pub const OUTSIDE_STYLE_KEY: &str = "tray.outside.view";
pub const OUTSIDE_COLORS_KEY: &str = "tray.outside.colors";
/// Os dois primeiros são só das fontes de clima (`SKY_STYLES`).
pub const OUTSIDE_STYLES: [&str; 7] = [
    "Tempo: o desenho do céu em cima, o primeiro sensor embaixo",
    "Tempo: só o desenho do céu",
    "Números: o primeiro em cima, o segundo embaixo",
    "Barras: os dois sensores",
    "Gráfico: o primeiro (área) e o segundo (linha)",
    "Uma barra: só o primeiro",
    "LEDs: duas colunas de luzes (os dois sensores)",
];
pub const SKY_STYLES: usize = 2;
/// Os dois sensores externos do ícone, gravados como os de `HEAT_SENSOR_KEYS`.
pub const OUTSIDE_SENSOR_KEYS: [&str; 2] = ["tray.outside.first", "tray.outside.second"];
/// A fonte que ficou com o ícone de quando havia um só: para o Windows, é o mesmo ícone, e ele
/// continua onde a pessoa o deixou.
const OUTSIDE_OLD_KEY: &str = "tray.outside.old";
/// Os outros ícones de sensores, além do primeiro: os números deles, com espaços.
pub const HEAT_MORE_KEY: &str = "tray.heat.more";
/// Mais do que isto não caberia na barra.
pub const MOST_HEAT: usize = 12;

/// Antes o ícone de temperaturas só conhecia um disco e uma placa de vídeo, e o
/// estilo dizia se o disco dava lugar ao processador: a mesma escolha, no
/// formato de hoje.
pub fn migrate(store: &mut Store) {
    const OLD: [&str; 3] = ["tray.heat.style", "tray.heat.disk", "tray.heat.adapter"];
    let [style, disk, adapter] = OLD.map(|key| store.get(key).map(str::to_string));
    if style.is_none() && disk.is_none() && adapter.is_none() {
        return;
    }
    let style = style.and_then(|style| style.parse::<usize>().ok()).unwrap_or(0);
    let device = |key: Option<String>| key.filter(|key| !key.is_empty());
    let first = match style {
        3 => AUTO_TOP.to_string(),
        4 | 5 => AUTO_CPU.to_string(),
        _ => device(disk).map_or(String::new(), |path| format!("{DEVICE_PREFIX}{}", crate::sensors::disk_key(&path))),
    };
    store.set(HEAT_STYLE_KEY, [0, 1, 2, 3, 0, 2, 4].get(style).copied().unwrap_or(0));
    store.set(HEAT_SENSOR_KEYS[0], first);
    store.set(HEAT_SENSOR_KEYS[1], device(adapter).map_or(String::new(), |key| format!("{DEVICE_PREFIX}{key}")));
    for key in OLD {
        store.remove(key);
    }
}

/// Antes havia um ícone só para todas as fontes externas: ele passa a ser o da fonte que
/// mostrava, com o estilo e as cores de sempre, e as outras ganham o delas.
pub fn migrate_outside(store: &mut Store) {
    let old = [tray::EXTRA_KEYS[tray::OUTSIDE], OUTSIDE_STYLE_KEY, OUTSIDE_COLORS_KEY, OUTSIDE_SENSOR_KEYS[0], OUTSIDE_SENSOR_KEYS[1]];
    let [on, style, colors, first, second] = old.map(|key| store.get(key).map(str::to_string));
    if [&on, &style, &colors, &first, &second].iter().all(|value| value.is_none()) {
        return;
    }
    old.iter().for_each(|key| store.remove(key));
    let on = on.as_deref() == Some("1");
    let sources = outside::load(store);
    let of = |source: &outside::Source, key: &Option<String>| key.clone().filter(|key| outside::belongs(source, key));
    let home = sources.iter().find(|source| of(source, &first).is_some()).or_else(|| sources.iter().find(|source| source.on)).or(sources.first());
    if let Some(home) = home {
        let slot = Slot::source(&home.id);
        let style = style.filter(|style| home.protocol == outside::Protocol::Weather || style.parse().is_ok_and(|style: usize| style >= SKY_STYLES));
        let second = of(home, &second).or(second.filter(|key| key == NO_SENSOR));
        for (key, value) in [(OUTSIDE_STYLE_KEY, style), (OUTSIDE_COLORS_KEY, colors), (OUTSIDE_SENSOR_KEYS[0], of(home, &first)), (OUTSIDE_SENSOR_KEYS[1], second)] {
            if let Some(value) = value {
                store.set(&slot.key(key), value);
            }
        }
        if on {
            store.set(OUTSIDE_OLD_KEY, &home.id);
        }
    }
    for source in &sources {
        store.set(&Slot::source(&source.id).show_key(), u8::from(on));
    }
}

/// As escolhas de fontes que não existem mais saem do arquivo.
pub fn forget_sources(store: &mut Store, ids: &[&str]) {
    let old = store.get(OUTSIDE_OLD_KEY).map(str::to_string);
    for prefix in [format!("{}.", tray::EXTRA_KEYS[tray::OUTSIDE]), format!("{OUTSIDE_POPUP}.")] {
        let gone: Vec<String> = store.with_prefix(&prefix).filter(|(rest, _)| *rest != "old" && !ids.contains(&rest.split('.').next().unwrap_or(""))).map(|(rest, _)| format!("{prefix}{rest}")).collect();
        gone.iter().for_each(|key| store.remove(key));
    }
    if old.is_some_and(|old| !ids.contains(&old.as_str())) {
        store.remove(OUTSIDE_OLD_KEY);
    }
}

/// A opção do popup que mostra os externos; com um ponto e a fonte, só a dela.
pub const OUTSIDE_POPUP: &str = "popup.outside";

/// A fonte aparece no popup?
pub fn popup_key(id: &str) -> String {
    format!("{OUTSIDE_POPUP}.{id}")
}

// --- Qual ícone -------------------------------------------------------------------------

/// Um ícone da bandeja: qual da tabela e, nos que podem ser vários, qual deles.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Slot {
    pub icon: usize,
    /// "" no único, e no primeiro dos sensores; nos outros destes, o número; nos externos, a
    /// fonte (`outside::Source::id`).
    pub id: String,
}

impl Slot {
    /// Um dos extras (`tray::EXTRA_KEYS`).
    fn extra(extra: usize, id: &str) -> Self {
        Self { icon: ICONS.iter().position(|def| def.extra == Some(extra)).unwrap_or(0), id: id.to_string() }
    }

    /// O de uma fonte externa.
    pub fn source(id: &str) -> Self {
        Self::extra(tray::OUTSIDE, id)
    }

    /// Um dos sensores do computador: "" é o primeiro.
    pub fn heat(id: &str) -> Self {
        Self::extra(tray::HEAT, id)
    }

    pub fn def(&self) -> &'static TrayIcon {
        &ICONS[self.icon]
    }

    /// A chave gravada de uma escolha dele, a partir da que está na tabela: "tray.heat.view" é
    /// a do primeiro, e "tray.heat.2.view", a do segundo.
    pub fn key(&self, base: &str) -> String {
        match self.def().extra.map(|extra| tray::EXTRA_KEYS[extra]) {
            Some(start) if !self.id.is_empty() => format!("{start}.{}{}", self.id, base.strip_prefix(start).unwrap_or(base)),
            _ => base.to_string(),
        }
    }

    /// A que o liga ("" no principal, que não desliga).
    pub fn show_key(&self) -> String {
        self.def().extra.map_or(String::new(), |extra| self.key(tray::EXTRA_KEYS[extra]))
    }

    /// O número dele para o Windows, que por ele lembra se a pessoa o tirou de trás da setinha:
    /// tem de ser sempre o mesmo.
    pub fn number(&self, store: &Store) -> u32 {
        let extra = self.def().extra.unwrap_or(0);
        if self.id.is_empty() || extra == tray::OUTSIDE && store.get(OUTSIDE_OLD_KEY) == Some(&self.id) {
            return tray::EXTRA_ID + extra as u32;
        }
        match extra {
            tray::OUTSIDE => 0x1000 + u32::from_str_radix(&self.id, 16).unwrap_or(0) % 0xE000,
            _ => 0x100 + self.id.parse::<u32>().unwrap_or(0) % 0x100,
        }
    }
}

/// Os números dos ícones de sensores além do primeiro.
pub fn more_heat(store: &Store) -> Vec<String> {
    store.get(HEAT_MORE_KEY).unwrap_or("").split(' ').filter(|id| id.parse::<u8>().is_ok_and(|id| id > 1)).take(MOST_HEAT - 1).map(str::to_string).collect()
}

/// Todos os ícones que existem agora, na ordem de `ICONS`, ligados ou não.
pub fn slots(app: &App) -> Vec<Slot> {
    let mut out = Vec::new();
    for (icon, def) in ICONS.iter().enumerate() {
        let one = |id: String| Slot { icon, id };
        match def.extra {
            Some(tray::OUTSIDE) => out.extend(app.settings.devices.outside.iter().map(|source| one(source.id.clone()))),
            Some(tray::HEAT) => out.extend(std::iter::once(String::new()).chain(more_heat(&app.store)).map(one)),
            _ => out.push(one(String::new())),
        }
    }
    out
}

/// Os extras que têm de estar na bandeja. Fonte desativada não tem o que mostrar.
pub fn wanted(app: &App) -> Vec<Slot> {
    let mut slots = slots(app);
    slots.retain(|slot| match slot.def().extra {
        None => false,
        Some(extra) => app.option(&slot.show_key(), false) && (extra != tray::OUTSIDE || app.settings.devices.outside.iter().any(|source| source.id == slot.id && source.on)),
    });
    slots
}

/// O item em uso de quem ainda não escolheu nada: num roteador, as barras e as cores do ícone
/// de rede; no clima, o desenho do céu; no resto, os números.
pub fn usual(app: &App, slot: &Slot, base: &str) -> usize {
    let Some(source) = app.settings.devices.outside.iter().find(|source| slot.def().extra == Some(tray::OUTSIDE) && source.id == slot.id) else { return 0 };
    match base {
        OUTSIDE_STYLE_KEY if source.traffic => 3,
        OUTSIDE_STYLE_KEY if source.protocol != outside::Protocol::Weather => SKY_STYLES,
        OUTSIDE_COLORS_KEY if source.traffic => 1,
        _ => 0,
    }
}

/// A posição escolhida numa lista de um ícone (estilo, cores).
pub fn position(app: &App, slot: &Slot, base: &str) -> usize {
    app.store.get(&slot.key(base)).and_then(|saved| saved.parse().ok()).unwrap_or_else(|| usual(app, slot, base))
}

/// Os dois sensores de um ícone dos do computador.
pub fn heat_sensors(store: &Store, slot: &Slot) -> [String; 2] {
    HEAT_SENSOR_KEYS.map(|key| store.get(&slot.key(key)).unwrap_or("").to_string())
}

/// A placa do ícone de GPU, por `GpuLive::key` ("" = a mais ocupada).
pub const GPU_ADAPTER_KEY: &str = "tray.gpu.adapter";

// --- A tabela --------------------------------------------------------------------------

/// De onde vêm os itens de uma escolha e o que é gravado.
pub enum Items {
    /// Uma lista fixa; grava a posição ("0", "1"…).
    Fixed(&'static [&'static str]),
    /// As cores próprias do ícone (o nome delas) e depois os temas da rede;
    /// grava a posição.
    Themes(&'static str),
    /// Só os temas da rede; grava a posição.
    NetThemes,
    /// As placas de rede conectadas; grava o nome ("" = todas, somadas).
    NetAdapters,
    /// As placas de vídeo medidas; o texto é o da escolha automática, que grava "".
    GpuAdapters(&'static str),
    /// Os discos; o texto é o da escolha automática, que grava "".
    Disks(&'static str),
    /// Todos os sensores que o programa lê, juntos por dispositivo, depois dos
    /// automáticos; o segundo lugar pode ficar vazio.
    Sensors { second: bool },
    /// O mesmo, só com os sensores da fonte do ícone.
    Outside { second: bool },
    /// Os estilos dos externos; os do céu, só nas fontes de clima. Grava a posição.
    OutsideStyles,
}

/// Uma escolha de um ícone.
pub struct Field {
    pub key: &'static str,
    /// O rótulo na caixa de Opções.
    pub label: &'static str,
    /// O título do submenu no menu do ícone. Vazio: os itens entram direto no
    /// submenu do ícone (o estilo).
    pub menu: &'static str,
    pub items: Items,
}

impl Field {
    /// As cores do ícone: nas Opções ficam na aba "Aparência", com as outras.
    pub fn is_colors(&self) -> bool {
        matches!(self.items, Items::Themes(_) | Items::NetThemes)
    }
}

pub struct TrayIcon {
    /// O índice do ícone extra (`tray::EXTRA_KEYS`); `None` no principal, que
    /// está sempre ligado.
    pub extra: Option<usize>,
    /// O submenu no menu do ícone.
    pub menu: &'static str,
    /// O item que liga e desliga o ícone (só nos extras).
    pub show: &'static str,
    /// O título da seção na aba "Bandeja" das Opções.
    pub title: &'static str,
    pub fields: &'static [Field],
}

const fn style(key: &'static str, styles: &'static [&'static str]) -> Field {
    Field { key, label: "Estilo:", menu: "", items: Items::Fixed(styles) }
}

/// Os ícones, na ordem do menu e das Opções.
pub static ICONS: [TrayIcon; 7] = [
    TrayIcon {
        extra: None,
        menu: "Ícone de CPU",
        show: "",
        title: "Ícone principal (CPU)",
        fields: &[
            style(CPU_STYLE_KEY, &CPU_STYLES),
            Field {
                key: CPU_COLORS_KEY,
                label: "Cores:",
                menu: "Cores (menos nas barras por processador)",
                items: Items::Themes("As do processador (azul e lilás; o histórico muda com a carga)"),
            },
        ],
    },
    TrayIcon {
        extra: Some(tray::DISK),
        menu: "Ícone de disco",
        show: "Mostrar o ícone de disco",
        title: "Ícone de disco (lido / gravado)",
        fields: &[
            style(DISK_STYLE_KEY, &DISK_STYLES),
            Field { key: DISK_SCALE_KEY, label: "Escala:", menu: "Escala das barras e dos gráficos", items: Items::Fixed(&DISK_SCALES) },
            Field { key: DISK_COLORS_KEY, label: "Cores:", menu: "Cores (lido e gravado)", items: Items::Themes("As do disco (verde e vermelho)") },
            Field { key: DISK_DEVICE_KEY, label: "Disco:", menu: "Disco monitorado", items: Items::Disks("O mais ocupado (na velocidade, todos somados)") },
        ],
    },
    TrayIcon {
        extra: Some(tray::MEMORY),
        menu: "Ícone de memória",
        show: "Mostrar o ícone de memória",
        title: "Ícone de memória (RAM e SWAP)",
        fields: &[
            style(MEM_STYLE_KEY, &MEM_STYLES),
            Field { key: MEM_COLORS_KEY, label: "Cores:", menu: "Cores (RAM e SWAP)", items: Items::Themes("As da memória (lilás e laranja)") },
        ],
    },
    TrayIcon {
        extra: Some(tray::NETWORK),
        menu: "Ícone de rede",
        show: "Mostrar o ícone de rede",
        title: "Ícone de rede (recebido / enviado)",
        fields: &[
            style(NET_STYLE_KEY, &NET_STYLES),
            Field { key: NET_SCALE_KEY, label: "Escala:", menu: "Escala das barras, dos gráficos e dos níveis", items: Items::Fixed(&NET_SCALES) },
            Field { key: NET_COLORS_KEY, label: "Cores:", menu: "Cores (recebido e enviado)", items: Items::NetThemes },
            Field { key: NET_INTERFACE_KEY, label: "Placa:", menu: "Placa monitorada", items: Items::NetAdapters },
        ],
    },
    TrayIcon {
        extra: Some(tray::GPU),
        menu: "Ícone de GPU",
        show: "Mostrar o ícone de GPU",
        title: "Ícone de GPU (uso e memória)",
        fields: &[
            style(GPU_STYLE_KEY, &GPU_STYLES),
            Field { key: GPU_COLORS_KEY, label: "Cores:", menu: "Cores (uso e memória)", items: Items::Themes("As da GPU (verde-água e lilás)") },
            Field { key: GPU_ADAPTER_KEY, label: "Placa:", menu: "Placa monitorada", items: Items::GpuAdapters("A mais ocupada (memória da principal)") },
        ],
    },
    TrayIcon {
        extra: Some(tray::HEAT),
        menu: "Ícone de sensores",
        show: "Mostrar o ícone de sensores (temperaturas, ventoinhas…)",
        title: "Ícones de sensores (temperaturas, ventoinhas…)",
        fields: &[
            style(HEAT_STYLE_KEY, &HEAT_STYLES),
            Field { key: HEAT_COLORS_KEY, label: "Cores:", menu: "Cores (primeiro e segundo sensor)", items: Items::Themes("As dos sensores (laranja e verde-água)") },
            Field { key: HEAT_SENSOR_KEYS[0], label: "Sensor 1:", menu: "Primeiro sensor", items: Items::Sensors { second: false } },
            Field { key: HEAT_SENSOR_KEYS[1], label: "Sensor 2:", menu: "Segundo sensor", items: Items::Sensors { second: true } },
        ],
    },
    TrayIcon {
        extra: Some(tray::OUTSIDE),
        menu: "Clima e sensores externos",
        show: "Mostrar na bandeja",
        title: "Ícones de clima e sensores externos",
        fields: &[
            Field { key: OUTSIDE_STYLE_KEY, label: "Estilo:", menu: "", items: Items::OutsideStyles },
            Field { key: OUTSIDE_COLORS_KEY, label: "Cores:", menu: "Cores (primeiro e segundo sensor)", items: Items::Themes("As do clima (amarelo e azul)") },
            Field { key: OUTSIDE_SENSOR_KEYS[0], label: "Sensor 1:", menu: "Primeiro sensor", items: Items::Outside { second: false } },
            Field { key: OUTSIDE_SENSOR_KEYS[1], label: "Sensor 2:", menu: "Segundo sensor", items: Items::Outside { second: true } },
        ],
    },
];

// --- O estado de cada escolha ------------------------------------------------------------

/// Uma escolha como está agora: o texto e o valor gravado de cada item, e o
/// item em uso.
#[derive(Clone)]
pub struct Choice {
    pub labels: Vec<String>,
    /// O submenu de cada item (vazio: direto no menu). Numa lista sem grupos, nada.
    pub groups: Vec<String>,
    pub values: Vec<String>,
    pub selected: usize,
}

/// Um ícone como está agora: ligado ou não, e as escolhas dele (na ordem de
/// `fields`).
#[derive(Clone)]
pub struct IconState {
    pub slot: Slot,
    /// O nome da fonte, nos externos.
    pub name: String,
    pub on: bool,
    /// Nos externos: a fonte é consultada, e aparece no popup.
    pub polled: bool,
    pub popup: bool,
    pub choices: Vec<Choice>,
}

impl IconState {
    /// O nome dele entre os do mesmo tipo.
    pub fn label(&self) -> String {
        match self.slot.def().extra {
            Some(tray::OUTSIDE) => self.name.clone(),
            Some(tray::HEAT) => format!("Ícone de sensores ({})", if self.slot.id.is_empty() { "1" } else { &self.slot.id }),
            _ => self.slot.def().menu.to_string(),
        }
    }
}

/// Uma lista que grava a posição; vale o item gravado ou, sem ele, o primeiro.
fn by_position(labels: Vec<String>, current: Option<usize>) -> Choice {
    let selected = current.filter(|index| *index < labels.len()).unwrap_or(0);
    let values = (0..labels.len()).map(|index| index.to_string()).collect();
    Choice { labels, groups: Vec::new(), values, selected }
}

impl Choice {
    /// O grupo de um item, se houver.
    fn group(&self, index: usize) -> &str {
        self.groups.get(index).map_or("", String::as_str)
    }

    /// O texto de um item numa lista corrida, sem submenus.
    pub fn full_label(&self, index: usize) -> String {
        let label = &self.labels[index];
        if self.group(index).is_empty() { label.clone() } else { format!("{} · {label}", self.group(index)) }
    }
}

/// Uma lista de dispositivos: a primeira opção é a automática e grava "".
/// O dispositivo gravado continua na lista mesmo ausente agora, para nada trocar a
/// escolha sem ninguém pedir.
fn by_value(mut labels: Vec<String>, mut values: Vec<String>, saved: &str, absent: String) -> Choice {
    let selected = match values.iter().position(|value| value == saved) {
        Some(index) => index,
        None => {
            labels.push(absent);
            values.push(saved.to_string());
            values.len() - 1
        }
    };
    Choice { labels, groups: Vec::new(), values, selected }
}

fn theme_names() -> impl Iterator<Item = String> {
    icon::NET_THEMES.iter().map(|(name, _)| name.to_string())
}

/// Os automáticos de um lugar e, depois deles, os sensores que servem, por dispositivo.
fn sensor_choice(app: &App, automatic: &[(&str, &str)], saved: &str, serves: impl Fn(&str) -> bool) -> Choice {
    let (mut labels, mut values): (Vec<String>, Vec<String>) = automatic.iter().map(|(label, value)| (label.to_string(), value.to_string())).unzip();
    let mut groups = vec![String::new(); labels.len()];
    let sensors = &app.metrics.sensors;
    for (title, probe) in sensors.probes().into_iter().filter(|(_, probe)| serves(&probe.key)).take(MOST_ITEMS - labels.len() - 1) {
        labels.push(format!("{} ({})", probe.label(), probe.now.map_or("sem leitura agora".to_string(), |now| probe.kind.text(now))));
        groups.push(title.to_string());
        values.push(probe.key.clone());
    }
    // A temperatura de um dispositivo é a do sensor que o representa.
    let saved = sensors.find(saved).map_or(saved.to_string(), |probe| probe.key.clone());
    let absent = format!("{} (não encontrado agora)", crate::sensors::absent_label(&saved));
    groups.push(String::new());
    Choice { groups, ..by_value(labels, values, &saved, absent) }
}

fn choice(app: &mut App, slot: &Slot, field: &Field) -> Choice {
    let saved = app.store.get(&slot.key(field.key)).unwrap_or("").to_string();
    // O estilo do ícone principal ainda lembra da opção antiga.
    let position = Some(if field.key == CPU_STYLE_KEY { app.cpu_style() } else { position(app, slot, field.key) });
    match &field.items {
        Items::Fixed(list) => by_position(list.iter().map(|text| text.to_string()).collect(), position),
        Items::Themes(own) => by_position(std::iter::once(own.to_string()).chain(theme_names()).collect(), position),
        Items::NetThemes => by_position(theme_names().collect(), position),
        Items::NetAdapters => {
            if app.metrics.net.adapters.is_empty() {
                app.metrics.sample_network();
            }
            let mut labels = vec!["Todas as placas de verdade, somadas".to_string()];
            let mut values = vec![String::new()];
            for a in app.metrics.net.adapters.iter().filter(|a| a.connected).take(30) {
                labels.push(if a.speed > 0 { format!("{} — {}", a.name, perf::link_speed(a.speed)) } else { a.name.clone() });
                values.push(a.name.clone());
            }
            by_value(labels, values, &saved, format!("{saved} (não conectada agora)"))
        }
        Items::Disks(automatic) => {
            app.metrics.disks.ensure();
            let mut labels = vec![automatic.to_string()];
            let mut values = vec![String::new()];
            for disk in app.metrics.disks.disks.iter().take(30) {
                labels.push(disk.label());
                values.push(disk.path.clone());
            }
            by_value(labels, values, &saved, "O disco escolhido (não conectado agora)".to_string())
        }
        Items::OutsideStyles => {
            let weather = app.settings.devices.outside.iter().any(|source| source.id == slot.id && source.protocol == outside::Protocol::Weather);
            let shown = if weather { 0 } else { SKY_STYLES }..OUTSIDE_STYLES.len();
            let selected = position.and_then(|position| shown.clone().position(|index| index == position)).unwrap_or(0);
            Choice { labels: shown.clone().map(|index| OUTSIDE_STYLES[index].to_string()).collect(), groups: Vec::new(), values: shown.map(|index| index.to_string()).collect(), selected }
        }
        Items::Outside { second } => {
            // O automático diz qual é: numa fonte, "o primeiro" não se adivinha.
            let found = app.settings.devices.outside.iter().find(|source| source.id == slot.id);
            let own = found.map(|source| source.automatic.clone()).unwrap_or_default();
            let usual = own[usize::from(*second)].as_ref().map_or("Automático".to_string(), |name| format!("Automático ({name})"));
            let mut automatic = vec![(usual.as_str(), "")];
            if *second {
                automatic.push(("Nenhum: só o primeiro sensor", NO_SENSOR));
            }
            let start = format!("{}{}|", outside::DEVICE, slot.id);
            let choice = sensor_choice(app, &automatic, &saved, |key| key.starts_with(&start));
            // São todos da mesma fonte: um nível que juntaria todos não ajuda.
            Choice { groups: Vec::new(), ..choice }
        }
        Items::Sensors { second } => {
            let mut automatic = vec![("O disco mais quente", AUTO_DISK), ("A placa de vídeo mais quente", AUTO_GPU), ("O processador", AUTO_CPU), ("O dispositivo mais quente de todos", AUTO_TOP)];
            // O automático de cada lugar é o primeiro da lista e grava "".
            if *second {
                automatic.swap(0, 1);
                automatic.push(("Nenhum: só o primeiro sensor", NO_SENSOR));
            }
            automatic[0].1 = "";
            sensor_choice(app, &automatic, &saved, |_| true)
        }
        Items::GpuAdapters(automatic) => {
            let mut labels = vec![automatic.to_string()];
            let mut values = vec![String::new()];
            for a in app.metrics.gpus.all().take(16) {
                labels.push(a.name.clone());
                values.push(a.key());
            }
            // Uma escolha antiga, gravada de outro jeito, é a mesma placa.
            let saved = app.metrics.gpus.find(&saved).map_or(saved, |a| a.key());
            let name = saved.split('|').nth(1).unwrap_or("A placa escolhida").to_string();
            by_value(labels, values, &saved, format!("{name} (não encontrada agora)"))
        }
    }
}

/// Todos os ícones como estão agora, na ordem de `ICONS`; dos externos, um por fonte.
pub fn states() -> Vec<IconState> {
    with_app(|app| {
        slots(app)
            .into_iter()
            .map(|slot| {
                let source = app.settings.devices.outside.iter().find(|source| slot.def().extra == Some(tray::OUTSIDE) && source.id == slot.id);
                let (name, polled, popup) = source.map_or((String::new(), true, false), |source| (source.name.clone(), source.on, source.popup));
                let on = slot.def().extra.is_none() || app.option(&slot.show_key(), false);
                let choices = slot.def().fields.iter().map(|field| choice(app, &slot, field)).collect();
                IconState { slot, name, on, polled, popup, choices }
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Grava uma escolha de um ícone; ele é refeito na próxima leitura.
pub fn set(slot: &Slot, base: &str, value: String) {
    with_app(|app| {
        app.store.set(&slot.key(base), value);
        app.store.save();
        // As linhas do popup mostram os mesmos dispositivos dos ícones.
        app.refresh_icons();
        app.redraw_icon(slot);
    });
}

/// Liga ou desliga um ícone extra (o principal não desliga).
pub fn set_shown(slot: &Slot, on: bool) {
    if slot.def().extra.is_some() {
        with_app(|app| {
            app.set_option(&slot.show_key(), on);
            app.refresh_icons();
        });
        outsidebox::refresh();
    }
}

/// Põe um sensor num dos lugares de um ícone (dos do computador ou de uma fonte) e o liga.
pub fn show_sensor(slot: &Slot, place: usize, key: String) {
    set(slot, if slot.def().extra == Some(tray::OUTSIDE) { OUTSIDE_SENSOR_KEYS } else { HEAT_SENSOR_KEYS }[place], key);
    if with_app(|app| app.option(&slot.show_key(), false)) == Some(false) {
        set_shown(slot, true);
    }
}

/// Os ícones de sensores do computador que existem: o que cada um é, para um menu.
pub fn heat_slots() -> Vec<Slot> {
    with_app(|app| std::iter::once(String::new()).chain(more_heat(&app.store)).map(|id| Slot::heat(&id)).collect()).unwrap_or_default()
}

/// O número do próximo ícone de sensores, se ainda cabe um. `taken`: os que já existem.
pub fn next_heat(taken: &[&str]) -> Option<String> {
    let number = (2..=u8::MAX).map(|number| number.to_string()).find(|number| !taken.contains(&number.as_str()));
    number.filter(|_| taken.len() < MOST_HEAT)
}

/// Mais um ícone de sensores, já ligado: nasce com o processador, e a pessoa troca.
pub fn add_heat() -> Option<Slot> {
    let slot = with_app(|app| {
        let mut ids = more_heat(&app.store);
        let taken: Vec<&str> = std::iter::once("").chain(ids.iter().map(String::as_str)).collect();
        let slot = Slot::heat(&next_heat(&taken)?);
        ids.push(slot.id.clone());
        app.store.set(HEAT_MORE_KEY, ids.join(" "));
        for (key, value) in HEAT_SENSOR_KEYS.into_iter().zip(FRESH_HEAT) {
            app.store.set(&slot.key(key), value);
        }
        Some(slot)
    })??;
    set_shown(&slot, true);
    Some(slot)
}

/// O que um ícone de sensores acrescentado mostra, até a pessoa trocar.
pub const FRESH_HEAT: [&str; 2] = [AUTO_CPU, NO_SENSOR];

/// Tira um ícone de sensores acrescentado, com as escolhas dele. O primeiro só se desliga.
pub fn remove_heat(slot: &Slot) {
    if slot.id.is_empty() {
        return;
    }
    with_app(|app| {
        let mut ids = more_heat(&app.store);
        ids.retain(|id| *id != slot.id);
        app.store.set(HEAT_MORE_KEY, ids.join(" "));
        app.store.remove(&slot.show_key());
        slot.def().fields.iter().for_each(|field| app.store.remove(&slot.key(field.key)));
        app.store.save();
        app.refresh_icons();
    });
}

/// Mostra ou não uma fonte no popup. Mostrar a primeira liga também a parte delas nele.
pub fn set_popup(id: &str, on: bool) {
    with_app(|app| {
        app.set_option(&popup_key(id), on);
        if on && !app.settings.shows(crate::settings::Line::Outside) {
            app.settings.set_line(crate::settings::Line::Outside, true);
            app.settings.save(&mut app.store);
        }
        app.store.save();
        app.refresh_icons();
    });
    if on {
        crate::options::mark_line(crate::settings::Line::Outside);
    }
    outsidebox::refresh();
}

// --- O menu do ícone ---------------------------------------------------------------------

/// O que faz um item do menu.
#[derive(Clone)]
pub enum Action {
    Show(Slot, bool),
    Set(Slot, &'static str, String),
    AddHeat,
    RemoveHeat(Slot),
    /// De uma fonte, pelo `id`: o cadastro dela, se aparece no popup e se é consultada.
    Edit(String),
    Popup(String, bool),
    Poll(String, bool),
    Sources,
}

/// O comando de um item é a posição da ação dele na lista, daqui em diante. Bem longe dos
/// outros itens do menu, que ficam todos abaixo.
pub const CMD_BASE: usize = 1000;
/// O bastante para qualquer lista, e pouco para o menu estourar os 65536 comandos.
const MOST_ITEMS: usize = 1000;

/// Um menu sendo montado, com a ação de cada item.
struct Builder<'a> {
    actions: &'a mut Vec<Action>,
}

impl Builder<'_> {
    fn add(&mut self, menu: HMENU, text: &str, on: bool, action: Action) {
        let id = CMD_BASE + self.actions.len();
        if id > u16::MAX as usize {
            return;
        }
        self.actions.push(action);
        let text = crate::lang::localized(text);
        let _ = unsafe { AppendMenuW(menu, if on { MF_STRING | MF_CHECKED } else { MF_STRING }, id, PCWSTR(text.as_ptr())) };
    }

    fn separator(&self, menu: HMENU) {
        let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, None) };
    }

    fn hang(&self, menu: HMENU, sub: HMENU, title: &str, checked: bool) {
        let title = crate::lang::localized(title);
        let _ = unsafe { AppendMenuW(menu, if checked { MF_POPUP | MF_CHECKED } else { MF_POPUP }, sub.0 as usize, PCWSTR(title.as_ptr())) };
    }

    /// O que há a escolher num ícone: ligar e desligar e, com ele ligado, o resto. Com ele
    /// desligado, o resto não teria efeito.
    fn icon(&mut self, sub: HMENU, state: &IconState) {
        let (slot, def) = (&state.slot, state.slot.def());
        if def.extra.is_some() {
            self.add(sub, def.show, state.on, Action::Show(slot.clone(), !state.on));
        }
        if def.extra == Some(tray::OUTSIDE) {
            self.add(sub, "Mostrar no popup", state.popup, Action::Popup(slot.id.clone(), !state.popup));
            self.add(sub, outsidebox::POLL_LABEL, state.polled, Action::Poll(slot.id.clone(), !state.polled));
            self.add(sub, "Cadastro da fonte…", false, Action::Edit(slot.id.clone()));
        }
        if !state.on || !state.polled {
            return;
        }
        let mut separated = def.extra.is_none();
        for (field, choice) in def.fields.iter().zip(&state.choices) {
            if !separated {
                self.separator(sub);
            }
            if field.menu.is_empty() {
                for (label, value) in choice.labels.iter().zip(&choice.values) {
                    self.add(sub, label, choice.values.get(choice.selected) == Some(value), Action::Set(slot.clone(), field.key, value.clone()));
                }
                separated = false;
                continue;
            }
            separated = true;
            let Ok(items) = (unsafe { CreatePopupMenu() }) else { continue };
            let count = choice.labels.len();
            let item = |builder: &mut Self, menu: HMENU, k: usize| builder.add(menu, &choice.labels[k], k == choice.selected, Action::Set(slot.clone(), field.key, choice.values[k].clone()));
            let mut k = 0;
            while k < count {
                let group = choice.group(k);
                if group.is_empty() {
                    item(self, items, k);
                    k += 1;
                    continue;
                }
                // Um submenu por dispositivo, marcado se o escolhido está nele.
                let end = (k..count).find(|at| choice.group(*at) != group).unwrap_or(count);
                if let Ok(inside) = unsafe { CreatePopupMenu() } {
                    (k..end).for_each(|at| item(self, inside, at));
                    self.hang(items, inside, group, (k..end).contains(&choice.selected));
                }
                k = end;
            }
            self.hang(sub, items, field.menu, false);
        }
    }
}

/// No alto do menu, o que é só do ícone em que se clicou.
///
/// # Safety
/// `menu` tem de ser um menu válido.
pub unsafe fn append_own(menu: HMENU, clicked: &Slot, states: &[IconState], actions: &mut Vec<Action>) {
    let mut builder = Builder { actions };
    if let Some(state) = states.iter().find(|state| state.slot == *clicked && !state.name.is_empty()) {
        builder.add(menu, &format!("Cadastro de {}…", state.name), false, Action::Edit(clicked.id.clone()));
    }
    builder.add(menu, "Esconder este ícone", false, Action::Show(clicked.clone(), false));
    builder.separator(menu);
}

/// Acrescenta ao menu um submenu por tipo de ícone; os que podem ser vários ficam sob um nó só.
///
/// # Safety
/// `menu` tem de ser um menu válido.
pub unsafe fn append_menus(menu: HMENU, states: &[IconState], actions: &mut Vec<Action>) {
    let mut builder = Builder { actions };
    for (index, def) in ICONS.iter().enumerate() {
        let here: Vec<&IconState> = states.iter().filter(|state| state.slot.icon == index).collect();
        let many = here.len() > 1 || def.extra == Some(tray::OUTSIDE);
        if here.is_empty() {
            builder.add(menu, outsidebox::LABEL, false, Action::Sources);
            continue;
        }
        let Ok(sub) = (unsafe { CreatePopupMenu() }) else { continue };
        for state in &here {
            if !many {
                builder.icon(sub, state);
                continue;
            }
            let Ok(own) = (unsafe { CreatePopupMenu() }) else { continue };
            builder.icon(own, state);
            if def.extra == Some(tray::HEAT) && !state.slot.id.is_empty() {
                builder.separator(own);
                builder.add(own, "Remover este ícone", false, Action::RemoveHeat(state.slot.clone()));
            }
            builder.hang(sub, own, &state.label(), state.on && state.polled);
        }
        match def.extra {
            Some(tray::OUTSIDE) => {
                builder.separator(sub);
                builder.add(sub, outsidebox::LABEL, false, Action::Sources);
            }
            Some(tray::HEAT) if here.len() < MOST_HEAT => {
                builder.separator(sub);
                builder.add(sub, ADD_LABEL, false, Action::AddHeat);
            }
            _ => {}
        }
        builder.hang(menu, sub, def.menu, false);
    }
}

pub const ADD_LABEL: &str = "Acrescentar outro ícone de sensores";

/// Executa um comando do menu montado com estas ações.
pub fn run(owner: windows::Win32::Foundation::HWND, command: usize, actions: &[Action]) {
    let Some(action) = command.checked_sub(CMD_BASE).and_then(|at| actions.get(at)) else { return };
    match action.clone() {
        Action::Show(slot, on) => set_shown(&slot, on),
        Action::Set(slot, base, value) => set(&slot, base, value),
        Action::AddHeat => drop(add_heat()),
        Action::RemoveHeat(slot) => remove_heat(&slot),
        Action::Edit(id) => outsidebox::open_source(owner, &id),
        Action::Popup(id, on) => set_popup(&id, on),
        Action::Poll(id, on) => outsidebox::set_polled(&id, on),
        Action::Sources => outsidebox::open(owner),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cada ícone grava nas suas próprias chaves, e o primeiro, nas de sempre.
    #[test]
    fn chaves_de_cada_um() {
        let (first, second, source) = (Slot::heat(""), Slot::heat("2"), Slot::source("00ab12cd"));
        assert_eq!((first.show_key(), first.key(HEAT_STYLE_KEY)), ("tray.heat".into(), "tray.heat.view".into()));
        assert_eq!((second.show_key(), second.key(HEAT_SENSOR_KEYS[1])), ("tray.heat.2".into(), "tray.heat.2.second".into()));
        assert_eq!((source.show_key(), source.key(OUTSIDE_COLORS_KEY)), ("tray.outside.00ab12cd".into(), "tray.outside.00ab12cd.colors".into()));
        // Nos que podem ser vários, toda escolha começa pela chave do ícone: é ali que entra o de cada um.
        for extra in [tray::HEAT, tray::OUTSIDE] {
            let def = ICONS.iter().find(|def| def.extra == Some(extra)).unwrap();
            assert!(def.fields.iter().all(|field| field.key.starts_with(&format!("{}.", tray::EXTRA_KEYS[extra]))), "{}", def.menu);
        }
        // O Windows os distingue pelo número, que cabe em 16 bits.
        let mut store = Store::default();
        let numbers = [&first, &second, &source].map(|slot| slot.number(&store));
        assert!(numbers[0] == tray::EXTRA_ID + tray::HEAT as u32 && numbers[0] != numbers[1] && numbers[1] != numbers[2] && Slot::source("ffffffff").number(&store) <= 0xFFFF);
        store.set(OUTSIDE_OLD_KEY, "00ab12cd");
        assert_eq!(source.number(&store), tray::EXTRA_ID + tray::OUTSIDE as u32);
    }

    #[test]
    fn mais_um_icone_de_sensores() {
        assert_eq!(next_heat(&[""]).as_deref(), Some("2"));
        assert_eq!(next_heat(&["", "2", "4"]).as_deref(), Some("3"));
        let all: Vec<String> = (1..=MOST_HEAT).map(|number| number.to_string()).collect();
        assert_eq!(next_heat(&all.iter().map(String::as_str).collect::<Vec<_>>()), None);
        let mut store = Store::default();
        store.set(HEAT_MORE_KEY, "2 x 1 3");
        assert_eq!(more_heat(&store), ["2", "3"]);
    }

    /// O ícone único de antes vira o da fonte que ele mostrava; as outras ganham o delas.
    #[test]
    fn um_icone_por_fonte() {
        let item = |name: &str, kind| outside::Item { place: name.into(), inside: String::new(), name: name.into(), kind, factor: 1.0, offset: 0.0 };
        let source = |id: &str, protocol, items| outside::Source { id: id.into(), name: id.into(), items, ..outside::Source::new(protocol) };
        let weather = source("aa", outside::Protocol::Weather, vec![item("Temperatura", crate::sensors::Kind::Temperature)]);
        let router = source("bb", outside::Protocol::Snmp, vec![item("Recebendo", crate::sensors::Kind::Traffic)]);
        let (heat, rate) = (weather.sensor_key(&weather.items[0]), router.sensor_key(&router.items[0]));
        let migrated = |old: &[(&str, &str)]| {
            let mut store = Store::default();
            outside::write(&mut store, &[weather.clone(), router.clone()]);
            old.iter().for_each(|(key, value)| store.set(key, value));
            migrate_outside(&mut store);
            migrate_outside(&mut store);
            store
        };
        let get = |store: &Store, key: &str| store.get(key).unwrap_or("?").to_string();
        let store = migrated(&[("tray.outside", "1"), ("tray.outside.view", "1"), ("tray.outside.colors", "2"), ("tray.outside.second", &rate)]);
        assert_eq!(["tray.outside", "tray.outside.aa", "tray.outside.bb", "tray.outside.aa.view", "tray.outside.aa.colors", "tray.outside.aa.second", "tray.outside.old"].map(|key| get(&store, key)), ["?", "1", "1", "1", "2", "?", "aa"]);
        // O primeiro sensor diz de quem ele era; o desenho do céu não serve a um roteador.
        let store = migrated(&[("tray.outside", "1"), ("tray.outside.view", "0"), ("tray.outside.first", &rate), ("tray.outside.second", &heat)]);
        assert_eq!(["tray.outside.old", "tray.outside.bb.first", "tray.outside.bb.view", "tray.outside.bb.second"].map(|key| get(&store, key)), ["bb", &rate, "?", "?"]);
        // Desligado, continua desligado; sem nada gravado, nada muda.
        assert_eq!(get(&migrated(&[("tray.outside", "0")]), "tray.outside.aa"), "0");
        assert_eq!(get(&migrated(&[]), "tray.outside.aa"), "?");
        // Quem sai do cadastro leva as escolhas junto.
        let mut store = migrated(&[("tray.outside", "1")]);
        store.set(&popup_key("aa"), 0);
        forget_sources(&mut store, &["bb"]);
        assert_eq!(["tray.outside.aa", "tray.outside.old", "popup.outside.aa", "tray.outside.bb"].map(|key| get(&store, key)), ["?", "?", "?", "1"]);
    }

    /// As faixas de comandos do menu principal ficam abaixo da dos ícones.
    #[test]
    fn comandos_sem_colisao() {
        for line in include_str!("main.rs").lines().filter_map(|line| line.strip_prefix("const CMD_")).filter(|line| !line.starts_with("SENSOR")) {
            let value = line.split(" = ").nth(1).and_then(|value| value.trim_end_matches(';').parse::<usize>().ok());
            assert!(value.is_none_or(|value| value + 40 < CMD_BASE), "{line}");
        }
    }

    /// Todo ícone que mede algo de que pode haver mais de um (disco, placa)
    /// deixa escolher qual, e todos têm estilo, cores e o estilo de LEDs.
    #[test]
    fn as_mesmas_escolhas_em_todos() {
        let count = |def: &TrayIcon, wanted: fn(&Items) -> bool| def.fields.iter().filter(|field| wanted(&field.items)).count();
        for def in &ICONS {
            let (disks, adapters, sensors) = match def.extra {
                Some(tray::DISK) => (1, 0, 0),
                Some(tray::NETWORK | tray::GPU) => (0, 1, 0),
                Some(tray::HEAT | tray::OUTSIDE) => (0, 0, 2),
                _ => (0, 0, 0),
            };
            assert_eq!(count(def, |items| matches!(items, Items::Sensors { .. } | Items::Outside { .. })), sensors, "{}", def.menu);
            assert_eq!(count(def, |items| matches!(items, Items::Disks(_))), disks, "{}", def.menu);
            assert_eq!(count(def, |items| matches!(items, Items::NetAdapters | Items::GpuAdapters(_))), adapters, "{}", def.menu);
            assert_eq!(count(def, |items| matches!(items, Items::Themes(_) | Items::NetThemes)), 1, "{}", def.menu);
            let styles: &[&str] = match def.fields[0].items {
                Items::Fixed(styles) => styles,
                Items::OutsideStyles => &OUTSIDE_STYLES,
                _ => panic!("{}: sem estilos", def.menu),
            };
            assert!(styles.iter().any(|style| style.starts_with("LEDs")), "{}", def.menu);
        }
    }

    #[test]
    fn escolha_antiga_de_temperaturas() {
        let migrated = |old: &[(&str, &str)]| {
            let mut store = Store::default();
            for (key, value) in old {
                store.set(key, value);
            }
            migrate(&mut store);
            // De novo não muda nada, e a chave antiga some.
            migrate(&mut store);
            assert!(store.get("tray.heat.style").is_none() && store.get("tray.heat.disk").is_none());
            [HEAT_STYLE_KEY, HEAT_SENSOR_KEYS[0], HEAT_SENSOR_KEYS[1]].map(|key| store.get(key).unwrap_or("?").to_string())
        };
        assert_eq!(migrated(&[]), ["?", "?", "?"]);
        assert_eq!(migrated(&[("tray.heat.style", "6")]), ["4", "", ""]);
        assert_eq!(migrated(&[("tray.heat.style", "5"), ("tray.heat.adapter", "a|b")]), ["2", "auto:cpu", "main:a|b"]);
        assert_eq!(migrated(&[("tray.heat.disk", "x")]), ["0", "main:disk|x", ""]);
    }

    /// Só o principal fica sem índice de ícone extra, e cada extra aparece uma vez.
    #[test]
    fn um_por_icone() {
        assert_eq!(ICONS.iter().filter(|def| def.extra.is_none()).count(), 1);
        let mut extras: Vec<usize> = ICONS.iter().filter_map(|def| def.extra).collect();
        extras.sort_unstable();
        assert_eq!(extras, (0..tray::EXTRAS).collect::<Vec<_>>());
    }
}
