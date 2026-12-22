//! A tabela única dos ícones da bandeja: o que cada um oferece para escolher
//! (estilo, cores, escala, dispositivo) e a chave em que cada escolha é gravada.
//! O menu do ícone e a aba "Bandeja" das Opções são montados a partir dela;
//! um ícone novo, ou uma escolha nova num ícone, é uma entrada a mais aqui
//! (e o desenho dela, em `main.rs`).

use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, CreatePopupMenu, HMENU, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING};
use windows::core::PCWSTR;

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
pub const HEAT_STYLE_KEY: &str = "tray.heat.style";
pub const HEAT_COLORS_KEY: &str = "tray.heat.colors";
pub const HEAT_STYLES: [&str; 7] = [
    "Números: disco em cima, placa de vídeo embaixo (°C)",
    "Barras: disco e placa de vídeo",
    "Gráfico: disco (área) e placa de vídeo (linha)",
    "Uma barra: a maior temperatura",
    "Números: processador em cima, placa de vídeo embaixo (°C)",
    "Gráfico: processador (área) e placa de vídeo (linha)",
    "LEDs: duas colunas de luzes (disco e placa de vídeo)",
];
/// O disco e a placa de vídeo do ícone de temperaturas ("" = o mais quente).
pub const HEAT_DISK_KEY: &str = "tray.heat.disk";
pub const HEAT_ADAPTER_KEY: &str = "tray.heat.adapter";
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
pub const ICONS: [TrayIcon; 6] = [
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
        menu: "Ícone de temperaturas",
        show: "Mostrar o ícone de temperaturas",
        title: "Ícone de temperaturas (disco ou processador, e placa de vídeo)",
        fields: &[
            style(HEAT_STYLE_KEY, &HEAT_STYLES),
            Field { key: HEAT_COLORS_KEY, label: "Cores:", menu: "Cores (disco ou processador, e placa de vídeo)", items: Items::Themes("As das temperaturas (laranja e verde-água)") },
            Field { key: HEAT_DISK_KEY, label: "Disco:", menu: "Disco monitorado", items: Items::Disks("O mais quente") },
            Field { key: HEAT_ADAPTER_KEY, label: "Placa:", menu: "Placa monitorada", items: Items::GpuAdapters("A mais quente") },
        ],
    },
];

// --- O estado de cada escolha ------------------------------------------------------------

/// Uma escolha como está agora: o texto e o valor gravado de cada item, e o
/// item em uso.
#[derive(Clone)]
pub struct Choice {
    pub labels: Vec<String>,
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
    Choice { labels, values, selected }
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
    Choice { labels, values, selected }
}

fn theme_names() -> impl Iterator<Item = String> {
    icon::NET_THEMES.iter().map(|(name, _)| name.to_string())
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
            // Um disco sem contadores de carga ainda pode ter temperatura.
            for (path, name) in app.metrics.sensors.disks_with_temperature().take(8) {
                if !values.iter().any(|value| value == path) {
                    labels.push(name.to_string());
                    values.push(path.to_string());
                }
            }
            by_value(labels, values, &saved, "O disco escolhido (não conectado agora)".to_string())
        }
        Items::GpuAdapters(automatic) => {
            let mut labels = vec![automatic.to_string()];
            let mut values = vec![String::new()];
            for a in app.metrics.gpus.adapters.iter().take(16) {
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
        app.settings.devices = crate::settings::Devices::load(&app.store);
        match ICONS[icon].extra {
            None => app.icon.invalidate(),
            Some(index) => app.extra_shown[index] = (0, 0, 0),
        }
    });
}

/// Liga ou desliga um ícone extra (o principal não desliga).
pub fn set_shown(icon: usize, on: bool) {
    if let Some(index) = ICONS[icon].extra {
        with_app(|app| app.set_option(tray::EXTRA_KEYS[index], on));
        crate::set_extra_icon(index, on);
    }
}

// --- O menu do ícone ---------------------------------------------------------------------

/// Os comandos do menu: 1000 + 200 por ícone + 40 por escolha + o item; o
/// 199 de cada ícone liga e desliga. Bem longe dos outros itens do menu.
const CMD_BASE: usize = 1000;
const PER_ICON: usize = 200;
const PER_FIELD: usize = 40;
const CMD_SHOW: usize = 199;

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
        let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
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
                for (k, label) in choice.labels.iter().enumerate().take(PER_FIELD) {
                    add(items, command(i, f, k), label, k == choice.selected);
                }
                let title: Vec<u16> = field.menu.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = unsafe { AppendMenuW(sub, MF_POPUP, items.0 as usize, PCWSTR(title.as_ptr())) };
            }
        }
        let title: Vec<u16> = def.menu.encode_utf16().chain(std::iter::once(0)).collect();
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
    /// repetem; nenhum chega aos 199 de ligar e desligar.
    #[test]
    fn comandos_sem_colisao() {
        let mut seen = std::collections::HashSet::new();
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
            let (disks, adapters) = match def.extra {
                Some(tray::DISK) => (1, 0),
                Some(tray::NETWORK | tray::GPU) => (0, 1),
                Some(tray::HEAT) => (1, 1),
                _ => (0, 0),
            };
            assert_eq!(count(def, |items| matches!(items, Items::Disks(_))), disks, "{}", def.menu);
            assert_eq!(count(def, |items| matches!(items, Items::NetAdapters | Items::GpuAdapters(_))), adapters, "{}", def.menu);
            assert_eq!(count(def, |items| matches!(items, Items::Themes(_) | Items::NetThemes)), 1, "{}", def.menu);
            let Items::Fixed(styles) = def.fields[0].items else { panic!("{}: sem estilos", def.menu) };
            assert!(styles.iter().any(|style| style.starts_with("LEDs")), "{}", def.menu);
        }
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
