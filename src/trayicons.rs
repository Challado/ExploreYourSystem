//! A tabela única dos ícones da bandeja: o que cada um oferece para escolher
//! (estilo, cores, escala, dispositivo) e a chave em que cada escolha é gravada.
//! O menu do ícone e a aba "Bandeja" das Opções são montados a partir dela;
//! um ícone novo, ou uma escolha nova num ícone, é uma entrada a mais aqui
//! (e o desenho dela, em `main.rs`).

use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, CreatePopupMenu, HMENU, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING};
use windows::core::PCWSTR;

use crate::sensors::DEVICE_PREFIX;
use crate::settings::Store;
use crate::{App, icon, perf, tray, with_app};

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
pub const OUTSIDE_STYLES: [&str; 7] = [
    "Tempo: o desenho do céu em cima, o primeiro sensor embaixo",
    "Tempo: só o desenho do céu",
    "Números: o primeiro em cima, o segundo embaixo",
    "Barras: os dois sensores",
    "Gráfico: o primeiro (área) e o segundo (linha)",
    "Uma barra: só o primeiro",
    "LEDs: duas colunas de luzes (os dois sensores)",
];
/// Os dois sensores externos do ícone, gravados como os de `HEAT_SENSOR_KEYS`.
pub const OUTSIDE_SENSOR_KEYS: [&str; 2] = ["tray.outside.first", "tray.outside.second"];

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
    /// O mesmo, só com os sensores externos que a pessoa cadastrou.
    Outside { second: bool },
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
pub const ICONS: [TrayIcon; 7] = [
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
        title: "Ícone de sensores (temperaturas, ventoinhas…)",
        fields: &[
            style(HEAT_STYLE_KEY, &HEAT_STYLES),
            Field { key: HEAT_COLORS_KEY, label: "Cores:", menu: "Cores (primeiro e segundo sensor)", items: Items::Themes("As dos sensores (laranja e verde-água)") },
            Field { key: HEAT_SENSOR_KEYS[0], label: "Sensor 1:", menu: "Primeiro sensor", items: Items::Sensors { second: false } },
            Field { key: HEAT_SENSOR_KEYS[1], label: "Sensor 2:", menu: "Segundo sensor", items: Items::Sensors { second: true } },
        ],
    },
    TrayIcon {
        extra: Some(tray::OUTSIDE),
        menu: "Ícone de clima",
        show: "Mostrar o ícone de clima e sensores externos",
        title: "Ícone de clima e sensores externos",
        fields: &[
            style(OUTSIDE_STYLE_KEY, &OUTSIDE_STYLES),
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
    pub on: bool,
    pub choices: Vec<Choice>,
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
    for (title, probe) in sensors.probes().into_iter().filter(|(_, probe)| serves(&probe.key)).take(PER_FIELD - labels.len() - 1) {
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

fn choice(app: &mut App, field: &Field) -> Choice {
    let saved = app.store.get(field.key).unwrap_or("").to_string();
    // O estilo do ícone principal ainda lembra da opção antiga.
    let position = if field.key == CPU_STYLE_KEY { Some(app.cpu_style()) } else { saved.parse::<usize>().ok() };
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
        Items::Outside { second } => {
            let automatic: &[(&str, &str)] = if *second { &[("O segundo do cadastro", ""), ("Nenhum: só o primeiro sensor", NO_SENSOR)] } else { &[("O primeiro do cadastro", "")] };
            sensor_choice(app, automatic, &saved, |key| key.starts_with(crate::outside::DEVICE))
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

/// Todos os ícones como estão agora, na ordem de `ICONS`.
pub fn states() -> Vec<IconState> {
    with_app(|app| {
        ICONS
            .iter()
            .map(|def| IconState {
                on: def.extra.is_none_or(|index| app.option(tray::EXTRA_KEYS[index], false)),
                choices: def.fields.iter().map(|field| choice(app, field)).collect(),
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Grava uma escolha de um ícone; ele é refeito na próxima leitura.
pub fn set(icon: usize, key: &str, value: String) {
    with_app(|app| {
        app.store.set(key, value);
        app.store.save();
        // As linhas do popup mostram os mesmos dispositivos dos ícones.
        app.load_devices();
        match ICONS[icon].extra {
            None => app.icon.invalidate(),
            Some(index) => app.extra_shown[index] = (0, 0, 0),
        }
    });
}

/// Liga ou desliga um ícone extra (o principal não desliga).
pub fn set_shown(icon: usize, on: bool) {
    if let Some(index) = ICONS[icon].extra {
        with_app(|app| {
            app.set_option(tray::EXTRA_KEYS[index], on);
            app.load_devices();
        });
        crate::set_extra_icon(index, on);
        // Sem nada cadastrado o ícone não teria o que mostrar: abre logo o cadastro.
        if on && index == tray::OUTSIDE && with_app(|app| app.store.with_prefix(crate::outside::PREFIX).next().is_none()) == Some(true) && let Some(owner) = with_app(|app| app.hwnd) {
            crate::outsidebox::open(owner);
        }
    }
}

/// Põe um sensor num dos lugares do ícone de sensores (`tray::HEAT`) ou do dos externos
/// (`tray::OUTSIDE`) e liga o ícone.
pub fn show_sensor(extra: usize, place: usize, key: String) {
    let Some(icon) = ICONS.iter().position(|def| def.extra == Some(extra)) else { return };
    set(icon, if extra == tray::OUTSIDE { OUTSIDE_SENSOR_KEYS } else { HEAT_SENSOR_KEYS }[place], key);
    if with_app(|app| app.option(tray::EXTRA_KEYS[extra], false)) == Some(false) {
        set_shown(icon, true);
    }
}

// --- O menu do ícone ---------------------------------------------------------------------

/// Os comandos do menu: 1000 + 9000 por ícone + 2000 por escolha + o item; o
/// 8999 de cada ícone liga e desliga. Bem longe dos outros itens do menu, e
/// abaixo dos 65536 que um item de menu aceita.
const CMD_BASE: usize = 1000;
const PER_ICON: usize = 9000;
const PER_FIELD: usize = 2000;
const CMD_SHOW: usize = 8999;

fn command(icon: usize, field: usize, item: usize) -> usize {
    CMD_BASE + icon * PER_ICON + field * PER_FIELD + item
}

/// Acrescenta ao menu um submenu por ícone. Com o ícone desligado, o submenu
/// só tem o item que o liga: o resto não teria efeito.
///
/// # Safety
/// `menu` tem de ser um menu válido.
pub unsafe fn append_menus(menu: HMENU, states: &[IconState]) {
    let add = |menu: HMENU, id: usize, text: &str, on: bool| {
        let text = crate::lang::localized(text);
        let _ = unsafe { AppendMenuW(menu, if on { MF_STRING | MF_CHECKED } else { MF_STRING }, id, PCWSTR(text.as_ptr())) };
    };
    for (i, (def, state)) in ICONS.iter().zip(states).enumerate() {
        let Ok(sub) = (unsafe { CreatePopupMenu() }) else { continue };
        if def.extra.is_some() {
            add(sub, command(i, 0, CMD_SHOW), def.show, state.on);
        }
        if state.on {
            let mut separated = def.extra.is_none();
            for (f, (field, choice)) in def.fields.iter().zip(&state.choices).enumerate() {
                if field.menu.is_empty() {
                    if !separated {
                        let _ = unsafe { AppendMenuW(sub, MF_SEPARATOR, 0, None) };
                    }
                    for (k, label) in choice.labels.iter().enumerate().take(PER_FIELD) {
                        add(sub, command(i, f, k), label, k == choice.selected);
                    }
                    separated = false;
                    continue;
                }
                if !separated {
                    let _ = unsafe { AppendMenuW(sub, MF_SEPARATOR, 0, None) };
                    separated = true;
                }
                let Ok(items) = (unsafe { CreatePopupMenu() }) else { continue };
                let count = choice.labels.len().min(PER_FIELD);
                let mut k = 0;
                while k < count {
                    let group = choice.group(k);
                    if group.is_empty() {
                        add(items, command(i, f, k), &choice.labels[k], k == choice.selected);
                        k += 1;
                        continue;
                    }
                    // Um submenu por dispositivo, marcado se o escolhido está nele.
                    let end = (k..count).find(|at| choice.group(*at) != group).unwrap_or(count);
                    if let Ok(inside) = unsafe { CreatePopupMenu() } {
                        for at in k..end {
                            add(inside, command(i, f, at), &choice.labels[at], at == choice.selected);
                        }
                        let title = crate::lang::localized(group);
                        let checked = if (k..end).contains(&choice.selected) { MF_POPUP | MF_CHECKED } else { MF_POPUP };
                        let _ = unsafe { AppendMenuW(items, checked, inside.0 as usize, PCWSTR(title.as_ptr())) };
                    }
                    k = end;
                }
                let title = crate::lang::localized(field.menu);
                let _ = unsafe { AppendMenuW(sub, MF_POPUP, items.0 as usize, PCWSTR(title.as_ptr())) };
            }
        }
        let title = crate::lang::localized(def.menu);
        let _ = unsafe { AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(title.as_ptr())) };
    }
}

/// Executa um comando do menu montado por `append_menus` com os mesmos
/// `states`. Devolve `false` se o comando não é de nenhum ícone.
pub fn run_command(command: usize, states: &[IconState]) -> bool {
    let Some(offset) = command.checked_sub(CMD_BASE) else { return false };
    let (icon, rest) = (offset / PER_ICON, offset % PER_ICON);
    let (Some(def), Some(state)) = (ICONS.get(icon), states.get(icon)) else { return false };
    if rest == CMD_SHOW {
        set_shown(icon, !state.on);
        return true;
    }
    let (field, item) = (rest / PER_FIELD, rest % PER_FIELD);
    match (def.fields.get(field), state.choices.get(field).and_then(|choice| choice.values.get(item))) {
        (Some(field), Some(value)) => {
            set(icon, field.key, value.clone());
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Os comandos de todos os itens cabem na faixa de cada ícone e não se
    /// repetem; nenhum chega ao de ligar e desligar.
    #[test]
    fn comandos_sem_colisao() {
        let mut seen = std::collections::HashSet::new();
        assert!(command(ICONS.len(), 0, 0) < 1 << 16);
        for (i, def) in ICONS.iter().enumerate() {
            assert!(def.fields.len() * PER_FIELD <= CMD_SHOW, "{}: escolhas demais", def.menu);
            assert!(seen.insert(command(i, 0, CMD_SHOW)));
            for f in 0..def.fields.len() {
                for k in 0..PER_FIELD {
                    assert!(seen.insert(command(i, f, k)), "{} {f} {k}", def.menu);
                }
            }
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
            let Items::Fixed(styles) = def.fields[0].items else { panic!("{}: sem estilos", def.menu) };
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
