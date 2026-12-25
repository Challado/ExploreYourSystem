//! Página de Performance: os gráficos de dez minutos.
//!
//! É um painel filho da janela principal, pintado inteiro com Direct2D a cada
//! tique enquanto a página está visível. Os históricos vêm prontos do coletor
//! (são gravados o tempo todo, pelo nível leve), então a página já abre cheia.

use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED;
use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_HARDWARE, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1CreateFactory, ID2D1Factory,
    ID2D1DCRenderTarget, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT, ScreenToClient};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetClientRect, GetWindowRect, HMENU,
    IDC_ARROW, LoadCursorW, MENU_ITEM_FLAGS, MF_CHECKED, MF_MENUBARBREAK, MF_POPUP, MF_SEPARATOR, MF_STRING,
    RegisterClassExW, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WM_COMMAND, WM_CONTEXTMENU,
    WM_ERASEBKGND, WM_PAINT, WNDCLASSEXW, WS_CHILD,
};
use windows::core::{PCWSTR, Result, w};
use windows::Win32::UI::Controls::SetScrollInfo;
use windows::Win32::UI::WindowsAndMessaging::{GetScrollInfo, SB_VERT, SCROLLINFO, SIF_ALL, SIF_PAGE, SIF_POS, SIF_RANGE, WM_MOUSEWHEEL, WM_VSCROLL};
use windows_numerics::Vector2;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering as Atomic};

use crate::branch::submenu;
use crate::compat::GetDpiForWindow;
use crate::lang::localized;
use crate::metrics::{HISTORY, History, Metrics, Proc};
use crate::sensors::Kind;
use crate::settings::Store;
use crate::with_app;

// --- Layout, em DIPs --------------------------------------------------------

const MARGIN: f32 = 14.0;
/// Largura reservada à direita de cada gráfico para os rótulos da escala.
const AXIS: f32 = 64.0;
const TITLE: f32 = 26.0;
const GAP: f32 = 24.0;
const CORE_WIDTH: f32 = 88.0;
const CORE_HEIGHT: f32 = 58.0;
/// Amostras mostradas em cada miniatura de núcleo: dois minutos.
const CORE_SAMPLES: usize = 120;

// --- Cores ------------------------------------------------------------------

const fn rgb(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a,
    }
}

const BACKGROUND: D2D1_COLOR_F = rgb(0xFFFFFF, 1.0);
const TEXT: D2D1_COLOR_F = rgb(0x1F1F1F, 1.0);
const TEXT_DIM: D2D1_COLOR_F = rgb(0x5C5C5C, 1.0);
const GRID: D2D1_COLOR_F = rgb(0xDDE7F1, 1.0);
const BLUE: u32 = 0x1C6FB5;
const GREEN: u32 = 0x2E8B57;
const OLIVE: u32 = 0xA6A000;

pub struct Perf {
    pub hwnd: HWND,
    gfx: Option<Gfx>,
    target: Option<Target>,
    scratch: Vec<u16>,
    points: Vec<Vector2>,
    /// Seções ligadas e gráficos montados pelo usuário.
    pub layout: Layout,
    /// Mostra a página Rede em vez da de Performance.
    pub network: bool,
    /// Onde cada gráfico personalizado ficou na última pintura, em DIPs.
    custom_rects: Vec<Rect>,
    /// As escolhas da página Rede: interface e forma dos gráficos.
    pub net: NetView,
    /// Os botões de escolha da página Rede (onde ficaram e o comando de cada um)
    /// e o nome e o tipo das interfaces, na ordem em que foram desenhadas.
    net_names: Vec<(String, usize)>,
    /// Rolagem vertical e altura do conteúdo na última pintura, em DIPs.
    pub scroll: f32,
    content: f32,
    /// O que a barra de rolagem mostra: conteúdo, página e posição, em pixels.
    bar: (i32, i32, i32),
}

/// Abaixo desta altura a página de Performance rola em vez de espremer os gráficos.
const MIN_PAGE: f32 = 540.0;

/// As escolhas da página Rede.
#[derive(Clone, Default)]
pub struct NetView {
    /// A interface, pelo nome ("" = todas; "*" = estatísticas de protocolo;
    /// "?" = ainda não escolhida: vale a principal).
    pub interface: String,
    /// 0 área, 1 linha, 2 barras.
    pub style: usize,
    /// 0 tráfego (na unidade global das Opções: bytes ou bits por segundo,
    /// `net_bits`), 2 pacotes por segundo, 3 percentual da velocidade da
    /// placa. O 1 (bits) é só o que `measure` devolve.
    pub unit: usize,
    /// O topo do gráfico: 0 a velocidade da placa (800 Mbps numa placa de
    /// 2,5 Gbps ficam em um terço da altura), 1 o pico do período, 2 o pico
    /// em escala logarítmica.
    pub scale: usize,
    /// Filtro: só as interfaces ativas (conectadas).
    pub active: bool,
    /// Filtro por tipo: 0 todos, 1 físicas, 2 Ethernet, 3 Wi-Fi, 4 virtuais e VPN.
    pub kind: usize,
}

/// As escalas dos gráficos de rede, na ordem dos comandos.
const NET_SCALES: [&str; 3] = ["Velocidade da placa", "Pico do período", "Logarítmica"];

/// Os tipos do filtro, na ordem dos comandos.
const NET_KINDS: [&str; 5] = ["Todos", "Físicas", "Ethernet", "Wi-Fi", "Virtuais e VPN"];

/// O tipo da placa, em `NET_KINDS`.
fn net_kind(a: &crate::netinfo::Adapter) -> usize {
    match (a.hardware, a.kind_code) {
        (false, _) => 4,
        (_, 6) => 2,
        (_, 71) => 3,
        _ => 1,
    }
}

impl NetView {
    pub fn load(store: &Store) -> Self {
        Self {
            // Sem escolha gravada: "?" = a interface principal, decidida na primeira pintura.
            interface: store.get("net.interface").unwrap_or("?").to_string(),
            style: (store.number("net.graph", 0) as usize).min(2),
            // O antigo 1 (bits) virou a opção global (`net.bits`, lida no início).
            unit: match store.number("net.unit", 0) as usize {
                1 => 0,
                unit => unit.min(3),
            },
            // Sem escolha gravada vale a velocidade da placa; quem tinha
            // escolhido a logarítmica na versão anterior continua com ela.
            scale: match store.get("net.scale").and_then(|v| v.parse::<usize>().ok()) {
                Some(scale) => scale.min(2),
                None if store.flag("net.log", false) => 2,
                None => 0,
            },
            active: store.flag("net.active", true),
            kind: (store.number("net.kind", 0) as usize).min(NET_KINDS.len() - 1),
        }
    }

    /// A medida mostrada: 0 bytes, 1 bits, 2 pacotes, 3 percentual da placa.
    pub fn measure(&self) -> usize {
        match self.unit {
            0 | 1 => usize::from(net_bits()),
            unit => unit,
        }
    }

    /// A interface passa pelo filtro? As categorias se sobrepõem de propósito:
    /// uma placa Wi-Fi é física e é Wi-Fi; uma Ethernet de cabo é física e é
    /// Ethernet. Virtual é tudo o que não é placa de verdade (Hyper-V,
    /// VirtualBox, VPN, túneis, Wi-Fi Direct).
    fn shows(&self, a: &crate::netinfo::Adapter) -> bool {
        if self.active && !a.connected {
            return false;
        }
        match self.kind {
            1 => a.hardware,
            2 => a.hardware && a.kind_code == 6,
            3 => a.hardware && a.kind_code == 71,
            4 => !a.hardware,
            _ => true,
        }
    }

    /// Os seletores da página, na faixa de filtros da janela (a mesma das
    /// outras seções). `View::facet`: 0 mostrar, 1 tipo, 2 interface,
    /// 3 gráfico, 4 medida, 5 escala.
    pub fn views(&self, adapters: &[crate::netinfo::Adapter]) -> Vec<crate::filters::View> {
        use crate::filters::{Chip, View};
        let chip = |label: &str, value: String, count: usize, selected: bool| Chip { label: label.to_string(), value, count, selected };
        let view = |facet: usize, title: &str, chips: Vec<Chip>, toggle: bool, counted: bool, filter: bool| View {
            facet,
            title: title.to_string(),
            chips,
            toggle,
            counted,
            filter,
        };
        // As contagens: quantas interfaces cada escolha deixaria, com a outra mantida.
        let with = |active: bool, kind: usize| {
            let probe = NetView { active, kind, ..self.clone() };
            adapters.iter().filter(|a| probe.shows(a)).count()
        };
        let mut out = vec![
            view(0, "Mostrar:", vec![chip("Só ativas", "1".into(), with(true, self.kind), self.active)], true, true, true),
            view(
                1,
                "Tipo:",
                NET_KINDS.iter().enumerate().map(|(i, name)| chip(name, if i == 0 { String::new() } else { i.to_string() }, with(self.active, i), self.kind == i)).collect(),
                false,
                true,
                true,
            ),
        ];
        // As que passam pelo filtro, mais a escolhida.
        let mut interfaces = vec![chip("Todas", String::new(), 0, self.interface.is_empty())];
        for a in adapters.iter().filter(|a| self.shows(a) || a.name == self.interface).take(90) {
            interfaces.push(chip(&a.name, a.name.clone(), 0, self.interface == a.name));
        }
        interfaces.push(chip("Protocolos", "*".into(), 0, self.interface == "*"));
        out.push(view(2, "Interface:", interfaces, false, false, true));
        let display = |facet: usize, title: &str, names: &[&str], current: usize| {
            view(facet, title, names.iter().enumerate().map(|(i, name)| chip(name, i.to_string(), 0, current == i)).collect(), false, false, false)
        };
        out.push(display(3, "Gráfico:", &STYLES, self.style));
        // Tráfego segue a unidade das Opções (bytes ou bits por segundo).
        let measures = [("Tráfego", 0), ("Pacotes/s", 2), ("% da placa", 3)];
        let unit = if self.unit == 1 { 0 } else { self.unit };
        out.push(view(4, "Medida:", measures.iter().map(|&(name, n)| chip(name, n.to_string(), 0, unit == n)).collect(), false, false, false));
        out.push(display(5, "Escala:", &NET_SCALES, self.scale));
        out
    }

    /// Um clique na faixa: a faceta e o valor do botão (já resolvido o
    /// liga/desliga e o "Todos"). Devolve se a interface mudou.
    pub fn choose(&mut self, facet: usize, value: &str) -> bool {
        let number = value.parse::<usize>().unwrap_or(0);
        let before = self.interface.clone();
        match facet {
            0 => self.active = value == "1",
            1 => self.kind = number.min(NET_KINDS.len() - 1),
            2 => self.interface = value.to_string(),
            3 => self.style = number.min(2),
            4 => self.unit = if number == 1 { 0 } else { number.min(3) },
            5 => self.scale = number.min(2),
            _ => {}
        }
        self.interface != before
    }

    /// "Limpar": todas as interfaces, de todos os tipos, ativas ou não.
    pub fn clear_filters(&mut self) {
        self.active = false;
        self.kind = 0;
        self.interface.clear();
    }

    pub fn save(&self, store: &mut Store) {
        store.set("net.interface", self.interface.clone());
        store.set("net.graph", self.style as u32);
        store.set("net.unit", self.unit as u32);
        // A unidade global também, para o antigo "Bits/s" da página não se perder.
        store.set(NET_BITS_KEY, u32::from(net_bits()));
        store.set("net.scale", self.scale as u32);
        store.set("net.active", u32::from(self.active));
        store.set("net.kind", self.kind as u32);
        store.save();
    }
}

/// Comandos da página Rede: +0 todas as interfaces, +1… uma delas (na ordem
/// desenhada), +99 protocolos, +100… tipo de gráfico, +110… medida, +120… escala,
/// +130 só ativas (liga/desliga), +140… tipo de interface, +150… ferramentas
/// (150 limpar DNS, 151 renovar endereço, 152 desativar, 153 ativar, 154
/// Conexões de rede do Windows).
const CMD_NET: usize = 20000;

// --- Gráficos personalizados ---------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit {
    Percent,
    /// Eventos por segundo.
    Rate,
    /// Bytes por segundo.
    Bytes,
    /// Tráfego de rede: bytes ou bits por segundo, conforme as Opções.
    Traffic,
    Count,
    Mhz,
    Celsius,
    Watts,
    Rpm,
    Volts,
    Amps,
    Lux,
    /// As que só um sensor tem: escritas como na seção Sensores.
    Of(Kind),
}

struct SeriesDef {
    /// Nome no arquivo de configurações.
    key: &'static str,
    label: &'static str,
    unit: Unit,
}

const fn series_def(key: &'static str, label: &'static str, unit: Unit) -> SeriesDef {
    SeriesDef { key, label, unit }
}

/// As séries que um gráfico personalizado pode mostrar; depois delas vem uma
/// por processador lógico ("core1", "core2"…).
const SERIES: [SeriesDef; 25] = [
    series_def("cpu", "Uso de CPU", Unit::Percent),
    series_def("ram", "RAM usada", Unit::Percent),
    series_def("swap", "Swap usada", Unit::Percent),
    series_def("faults", "Páginas faltantes", Unit::Rate),
    series_def("read", "Leituras E/S", Unit::Bytes),
    series_def("write", "Gravações E/S", Unit::Bytes),
    series_def("other", "Outros E/S", Unit::Bytes),
    series_def("dpc", "Tempo em DPC", Unit::Percent),
    series_def("interrupt", "Tempo em interrupções", Unit::Percent),
    series_def("privileged", "Tempo privilegiado", Unit::Percent),
    series_def("down", "Rede recebida", Unit::Traffic),
    series_def("up", "Rede enviada", Unit::Traffic),
    series_def("processes", "Processos", Unit::Count),
    series_def("threads", "Threads", Unit::Count),
    series_def("handles", "Identificadores", Unit::Count),
    series_def("mhz", "Frequência da CPU", Unit::Mhz),
    series_def("gpu", "Uso de GPU", Unit::Percent),
    series_def("gpumem", "Memória da GPU", Unit::Percent),
    series_def("gputemp", "Temperatura da GPU", Unit::Celsius),
    series_def("disktemp", "Temperatura dos discos (a maior)", Unit::Celsius),
    series_def("cpuwatts", "Consumo do processador", Unit::Watts),
    series_def("cputemp", "Temperatura do processador", Unit::Celsius),
    series_def("diskload", "Carga do disco mais ocupado", Unit::Percent),
    series_def("diskread", "Carga do disco em leituras", Unit::Percent),
    series_def("diskwrite", "Carga do disco em gravações", Unit::Percent),
];

/// Os assuntos em que o menu de um gráfico divide as séries.
const SERIES_SUBJECTS: [&str; 7] = ["Processador", "Memória", "Discos", "Placas de vídeo", "Rede", "Sensores", "Sistema"];

/// O assunto de uma série, do conjunto ou de um dispositivo só ("disk:load:…").
fn series_subject(key: &str) -> &'static str {
    SERIES_SUBJECTS[match key.split(':').next().unwrap_or(key) {
        "cpu" | "dpc" | "interrupt" | "privileged" | "mhz" | "cputemp" | "cpuwatts" => 0,
        "ram" | "swap" | "faults" => 1,
        "read" | "write" | "other" | "disk" | "disktemp" | "diskload" | "diskread" | "diskwrite" => 2,
        "gpu" | "gpumem" | "gputemp" => 3,
        "down" | "up" | "net" => 4,
        "sensor" => 5,
        _ => 6,
    }]
}

/// As séries de um dispositivo só: família, medida, nome e unidade. A chave
/// gravada é "família:medida:identificação" (ver `device_key`), e a
/// identificação é a mesma dos ícones da bandeja: sobrevive a um reinício.
const DEVICE_SERIES: [(&str, &str, &str, Unit); 26] = [
    ("disk", "load", "carga", Unit::Percent),
    ("disk", "read", "carga em leituras", Unit::Percent),
    ("disk", "write", "carga em gravações", Unit::Percent),
    ("disk", "readrate", "lidos por segundo", Unit::Bytes),
    ("disk", "writerate", "gravados por segundo", Unit::Bytes),
    ("gpu", "use", "uso", Unit::Percent),
    ("gpu", "mem", "memória", Unit::Percent),
    ("net", "down", "recebida", Unit::Traffic),
    ("net", "up", "enviada", Unit::Traffic),
    ("sensor", "temp", "", Unit::Celsius),
    ("sensor", "watts", "", Unit::Watts),
    // Um sensor qualquer da seção Sensores, pela chave dele (`probe_measure`).
    ("sensor", "celsius", "", Unit::Celsius),
    ("sensor", "rpm", "", Unit::Rpm),
    ("sensor", "power", "", Unit::Watts),
    ("sensor", "volts", "", Unit::Volts),
    ("sensor", "amps", "", Unit::Amps),
    ("sensor", "lux", "", Unit::Lux),
    ("sensor", "clock", "", Unit::Mhz),
    ("sensor", "percent", "", Unit::Percent),
    ("sensor", "rate", "", Unit::Bytes),
    ("sensor", "traffic", "", Unit::Traffic),
    ("sensor", "ms", "", Unit::Of(Kind::Time)),
    ("sensor", "span", "", Unit::Of(Kind::Span)),
    ("sensor", "wh", "", Unit::Of(Kind::Energy)),
    ("sensor", "count", "", Unit::Count),
    ("sensor", "hpa", "", Unit::Of(Kind::Pressure)),
];

/// A família, a medida e a identificação de uma série de dispositivo.
fn device_parts(key: &str) -> Option<(&'static (&'static str, &'static str, &'static str, Unit), &str)> {
    let mut parts = key.splitn(3, ':');
    let (family, measure, id) = (parts.next()?, parts.next()?, parts.next()?);
    Some((DEVICE_SERIES.iter().find(|def| def.0 == family && def.1 == measure)?, id))
}

/// A medida, em `DEVICE_SERIES`, de um sensor da seção Sensores.
fn probe_measure(kind: Kind) -> &'static str {
    match kind {
        Kind::Temperature => "celsius",
        Kind::Fan => "rpm",
        Kind::Power => "power",
        Kind::Voltage => "volts",
        Kind::Current => "amps",
        Kind::Light => "lux",
        Kind::Clock => "clock",
        Kind::Rate => "rate",
        Kind::Traffic => "traffic",
        Kind::Time => "ms",
        Kind::Span => "span",
        Kind::Energy => "wh",
        Kind::Activity | Kind::Count => "count",
        Kind::Pressure => "hpa",
        _ => "percent",
    }
}

/// Uma série que o menu de um gráfico oferece: a chave, o submenu e o nome.
struct DeviceSeries {
    key: String,
    group: String,
    label: String,
}

/// As séries dos dispositivos presentes agora: cada disco, cada placa de vídeo
/// e de rede, e cada sensor.
fn device_series(m: &Metrics) -> Vec<DeviceSeries> {
    let mut out = Vec::new();
    let mut add = |family: &str, id: &str, group: String| {
        for (_, measure, name, _) in DEVICE_SERIES.iter().filter(|def| def.0 == family) {
            out.push(DeviceSeries { key: format!("{family}:{measure}:{id}"), group: group.clone(), label: capitalized(name) });
        }
    };
    for disk in &m.disks.disks {
        add("disk", &disk.path, format!("Disco {}", disk.label()));
    }
    for adapter in &m.gpus.adapters {
        add("gpu", &adapter.key(), format!("GPU {}", adapter.name));
    }
    for adapter in m.net.adapters.iter().filter(|a| a.connected) {
        add("net", &adapter.name, format!("Rede {}", adapter.name));
    }
    for (measure, group, tracks) in [("temp", "Temperaturas", &m.sensors.temperatures), ("watts", "Consumo", &m.sensors.powers)] {
        for track in tracks {
            out.push(DeviceSeries { key: format!("sensor:{measure}:{}", track.key()), group: group.to_string(), label: track.name.clone() });
        }
    }
    for (title, probe) in m.sensors.probes() {
        out.push(DeviceSeries { key: format!("sensor:{}:{}", probe_measure(probe.kind), probe.key), group: title.to_string(), label: probe.label() });
    }
    if out.len() > MAX_DEVICE_SERIES {
        // Com centenas de processadores lógicos, são eles que ficam de fora, e não
        // os outros aparelhos.
        let own = format!(":{}|", crate::sensors::CORES);
        out.sort_by_key(|series| series.key.contains(&own));
    }
    out.truncate(MAX_DEVICE_SERIES);
    out
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |first| first.to_uppercase().chain(chars).collect())
}

/// O histórico de uma série de dispositivo. `None`: ele não está presente.
fn device_history<'a>(m: &'a Metrics, key: &str) -> Option<&'a History> {
    let (def, id) = device_parts(key)?;
    match (def.0, def.1) {
        ("disk", measure) => {
            let own = m.disks.find(id)?.1;
            Some(&own[["read", "write", "readrate", "writerate", "load"].iter().position(|name| *name == measure)?])
        }
        ("gpu", "use") => Some(&m.gpus.find(id)?.usage_hist),
        ("gpu", _) => Some(m.gpus.find(id)?.memory_hist()),
        ("net", measure) => {
            let adapter = m.net.adapters.iter().find(|a| a.name == id)?;
            Some(if measure == "down" { &adapter.history_down } else { &adapter.history_up })
        }
        (_, measure) => {
            let tracks = match measure {
                "temp" => &m.sensors.temperatures,
                "watts" => &m.sensors.powers,
                _ => return m.sensors.find(id).map(|probe| &probe.hist),
            };
            tracks.iter().find(|track| track.key() == id).map(|track| &track.hist)
        }
    }
}

/// O nome de uma série de dispositivo; o de um ausente diz que ele está ausente.
fn device_label(m: &Metrics, key: &str) -> String {
    let Some((def, id)) = device_parts(key) else { return key.to_string() };
    let name = match def.0 {
        "disk" => m.disks.find(id).map(|(disk, _)| disk.name.trim_end_matches(':').to_string()),
        "gpu" => m.gpus.find(id).map(|adapter| adapter.name.clone()),
        "net" => m.net.adapters.iter().find(|a| a.name == id).map(|a| a.name.clone()),
        _ if !matches!(def.1, "temp" | "watts") => m.sensors.find(id).map(|probe| probe.label()),
        _ => m.sensors.temperatures.iter().chain(&m.sensors.powers).find(|track| track.key() == id).map(|track| track.name.clone()),
    };
    match (name, def.2) {
        (Some(name), "") => name,
        (Some(name), measure) => format!("{name} — {measure}"),
        (None, _) => {
            let kind = match def.0 {
                "disk" => "Disco".to_string(),
                // O nome da placa faz parte da identificação dela.
                "gpu" => id.split('|').nth(1).unwrap_or("GPU").to_string(),
                "net" => id.to_string(),
                _ if !matches!(def.1, "temp" | "watts") => crate::sensors::absent_label(id),
                _ => "Sensor".to_string(),
            };
            format!("{kind} (ausente)")
        }
    }
}

/// As chaves são gravadas numa lista separada por "+" e ";": estes sinais, se
/// fizerem parte de um nome, vão escritos pelo código.
fn escape(key: &str) -> String {
    key.chars().map(|c| if "%+;*#,".contains(c) { format!("%{:02X}", c as u32) } else { c.to_string() }).collect()
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        match rest.get(at + 1..at + 3).and_then(|code| u8::from_str_radix(code, 16).ok()) {
            Some(code) if code.is_ascii() => {
                out.push(code as char);
                rest = &rest[at + 3..];
            }
            _ => {
                out.push('%');
                rest = &rest[at + 1..];
            }
        }
    }
    out + rest
}

/// Os tipos de gráfico, os mesmos na Performance, em cada gráfico
/// personalizado e na página Rede.
const STYLES: [&str; 3] = ["Área", "Linha", "Barras"];

/// O gráfico de uso de CPU: o nome no botão e no menu.
const CPU_MODES: [(&str, &str); 3] =
    [("Total", "Uso total"), ("Por processador", "Um traço por processador, cada um com uma cor"), ("Os dois", "Total e processadores juntos")];

const SECTIONS: [(&str, &str); 8] = [
    ("cpu", "Uso de CPU"),
    ("cores", "Processadores lógicos"),
    ("memory", "RAM / swap usadas"),
    ("faults", "Páginas faltantes"),
    ("io", "E/S: leituras, gravações, outros"),
    ("gpu", "Placas de vídeo (GPU)"),
    ("sensors", "Temperaturas e consumo"),
    ("disks", "Carga dos discos"),
];

/// As seções que existiam antes de a lista conhecida ser gravada: uma seção
/// nova fora desta lista aparece ligada para quem já tinha escolhido as suas.
const SECTIONS_BEFORE_KNOWN: [&str; 5] = ["cpu", "cores", "memory", "faults", "io"];

/// Cores das séries de um gráfico personalizado, na ordem em que entram.
const PALETTE: [u32; 8] = [BLUE, 0xC0392B, 0x2E8B57, OLIVE, 0x8E44AD, 0xE67E22, 0x16A085, 0x5D6D7E];

// Comandos do menu da página (também aceitos como mensagem).
const CMD_NEW_GRAPH: usize = 1;
const CMD_RESET: usize = 2;
/// Mais o número da seção: mostra ou esconde.
const CMD_SECTION: usize = 10;
/// Mais o modo do gráfico de uso de CPU (0 a 2).
const CMD_CPU_MODE: usize = 20;
/// Gráfico g: (g + 1) × 1000 + número da série liga ou desliga a série.
const CMD_GRAPH: usize = 1000;
/// Dentro de um gráfico: a partir daqui, as séries de `device_series`.
const DEVICE_FROM: usize = 300;
const MAX_DEVICE_SERIES: usize = 600;
/// Mais o tipo de gráfico (0 a 2).
const CMD_GRAPH_STYLE: usize = 900;
const CMD_GRAPH_REMOVE: usize = 910;
/// Os processadores que cabem antes de `DEVICE_FROM`.
const MAX_CORE_SERIES: usize = 256;
/// Mais o tipo de gráfico (0 a 2) das seções da página.
const CMD_STYLE: usize = 30;
/// O disco dos gráficos de leituras e gravações: +0 o mais ocupado, +1… um deles.
const CMD_DISK: usize = 100;
const MAX_GRAPHS: usize = 12;
/// Placas de vídeo com faixa própria na página (as demais ficam de fora).
const MAX_GPU_ROWS: usize = 4;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Graph {
    /// As chaves das séries: a de `SERIES`, "core1", "core2"… ou a de um
    /// dispositivo (`DEVICE_SERIES`).
    series: Vec<String>,
    /// Índice em `STYLES`; vale para a primeira série, as outras são linhas.
    style: u8,
}

/// O que a página mostra: as seções padrão ligadas e os gráficos montados
/// pelo usuário.
#[derive(Clone, PartialEq)]
pub struct Layout {
    sections: [bool; 8],
    graphs: Vec<Graph>,
    /// O gráfico de uso de CPU: 0 o total, 1 um traço por processador (cada
    /// um com a sua cor), 2 os dois juntos.
    cpu_mode: u8,
    /// O tipo dos gráficos das seções (índice em `STYLES`).
    style: u8,
    /// O caminho do disco dos gráficos de leituras e gravações; "" = o mais ocupado.
    disk: String,
}

impl Default for Layout {
    fn default() -> Self {
        Self { sections: [true; 8], graphs: Vec::new(), cpu_mode: 0, style: 0, disk: String::new() }
    }
}

/// A cor de um processador (ver `icon::core_color`), como 0xRRGGBB.
fn core_rgb(index: usize, count: usize) -> u32 {
    let (r, g, b) = crate::icon::core_color(index, count);
    r << 16 | g << 8 | b
}

/// O processador (a partir de 0) de uma chave "core1", "core2"…
fn core_of(key: &str) -> Option<usize> {
    key.strip_prefix("core")?.parse::<usize>().ok().filter(|core| (1..=1024).contains(core)).map(|core| core - 1)
}

/// A chave gravada ainda é de uma série que existe?
fn known_series(key: &str) -> bool {
    SERIES.iter().any(|def| def.key == key) || core_of(key).is_some() || device_parts(key).is_some()
}

fn series_label(m: &Metrics, key: &str) -> String {
    match (SERIES.iter().find(|def| def.key == key), core_of(key)) {
        (Some(def), _) => def.label.to_string(),
        (_, Some(core)) => format!("Núcleo {}", core + 1),
        _ => device_label(m, key),
    }
}

fn series_unit(key: &str) -> Unit {
    let fixed = SERIES.iter().find(|def| def.key == key).map(|def| def.unit);
    fixed.or_else(|| device_parts(key).map(|(def, _)| def.3)).unwrap_or(Unit::Percent)
}

fn series_history<'a>(m: &'a Metrics, key: &str) -> Option<&'a History> {
    if let Some(core) = core_of(key) {
        return m.core_hist.get(core);
    }
    let Some(id) = SERIES.iter().position(|def| def.key == key) else { return device_history(m, key) };
    match id {
        0 => Some(&m.cpu_hist),
        1 => Some(&m.ram_hist),
        2 => Some(&m.swap_hist),
        3 => Some(&m.faults_hist),
        4..=6 => Some(&m.io_hist[id - 4]),
        7..=15 => Some(&m.extra_hist[id - 7]),
        16 => Some(&m.gpus.usage_hist),
        17 => Some(&m.gpus.memory_hist),
        18 => Some(&m.gpus.temperature_hist),
        19 => Some(&m.sensors.disk_hist),
        22..=24 => Some(&m.disks.hist[id - 22]),
        20 => Some(&m.sensors.power_hist),
        21 => Some(&m.sensors.cpu_hist),
        _ => None,
    }
}

fn unit_text(unit: Unit, value: f32) -> String {
    match unit {
        Unit::Percent => format!("{value:.0} %"),
        Unit::Rate => format!("{}/s", thousands(value as u64)),
        Unit::Bytes => format!("{}/s", bytes(value as f64)),
        Unit::Traffic => traffic(value as f64),
        Unit::Count => thousands(value as u64),
        Unit::Mhz => format!("{value:.0} MHz"),
        Unit::Celsius => format!("{value:.0} °C"),
        Unit::Watts => format!("{value:.0} W"),
        Unit::Rpm => format!("{} RPM", thousands(value as u64)),
        Unit::Volts => format!("{value:.2} V").replace('.', ","),
        Unit::Amps => format!("{value:.2} A").replace('.', ","),
        Unit::Lux => format!("{} lx", thousands(value.max(0.0) as u64)),
        Unit::Of(kind) => kind.text(value),
    }
}

/// O tipo de gráfico escolhido (posição em `STYLES`): vale para a Performance
/// e para os gráficos da janela de Detalhes.
pub fn style(store: &Store) -> u8 {
    store.number("perf.style", 0).min(STYLES.len() as u32 - 1) as u8
}

impl Layout {
    /// A seção das placas de vídeo está ligada?
    pub fn shows_gpu(&self) -> bool {
        self.sections[5]
    }

    /// Há sensores à mostra: a seção deles ou uma série num gráfico do usuário?
    pub fn shows_sensors(&self) -> bool {
        self.sections[6] || self.graphs.iter().any(|graph| {
                graph.series.iter().any(|key| matches!(key.as_str(), "disktemp" | "cpuwatts" | "cputemp") || key.starts_with("sensor:"))
            })
    }

    pub fn load(store: &Store) -> Self {
        let mut layout = Self::default();
        if let Some(list) = store.get("perf.sections") {
            // Uma seção que não existia quando a escolha foi gravada nasce ligada.
            let known: Vec<&str> = match store.get("perf.known") {
                Some(known) => known.split(',').collect(),
                None => SECTIONS_BEFORE_KNOWN.to_vec(),
            };
            layout.sections = std::array::from_fn(|i| list.split(',').any(|key| key == SECTIONS[i].0) || !known.contains(&SECTIONS[i].0));
        }
        layout.cpu_mode = store.get("perf.cpu").and_then(|mode| mode.parse().ok()).filter(|mode| *mode <= 2).unwrap_or(0);
        layout.style = style(store);
        layout.disk = store.get("perf.disk").unwrap_or("").to_string();
        if let Some(list) = store.get("perf.graphs") {
            for entry in list.split(';').filter(|e| !e.is_empty()).take(MAX_GRAPHS) {
                let (style, keys) = match (entry.strip_prefix('*'), entry.strip_prefix('#')) {
                    (Some(rest), _) => (0, rest),
                    (_, Some(rest)) => (2, rest),
                    _ => (1, entry),
                };
                let series = keys.split('+').map(unescape).filter(|key| known_series(key)).collect();
                layout.graphs.push(Graph { series, style });
            }
        }
        layout
    }

    pub fn save(&self, store: &mut Store) {
        let sections: Vec<&str> = SECTIONS.iter().zip(self.sections).filter(|(_, on)| *on).map(|(s, _)| s.0).collect();
        store.set("perf.sections", sections.join(","));
        store.set("perf.known", SECTIONS.map(|(key, _)| key).join(","));
        let graphs: Vec<String> = self
            .graphs
            .iter()
            .map(|g| {
                let keys: Vec<String> = g.series.iter().map(|key| escape(key)).collect();
                // Um gráfico ainda vazio é gravado como "-", para não sumir.
                format!("{}{}", ["*", "", "#"][g.style.min(2) as usize], if keys.is_empty() { "-".to_string() } else { keys.join("+") })
            })
            .collect();
        store.set("perf.graphs", graphs.join(";"));
        store.set("perf.cpu", self.cpu_mode);
        store.set("perf.style", self.style);
        store.set("perf.disk", &self.disk);
        store.save();
    }

    /// Os seletores da página, na faixa de filtros da janela (como na Rede).
    /// `View::facet`: 0 a 7 as seções, 10 tipo de gráfico, 11 uso de CPU, 12
    /// disco, 13 gráfico novo.
    pub fn views(&self, m: &Metrics) -> Vec<crate::filters::View> {
        use crate::filters::{Chip, View};
        let chip = |label: String, value: String, selected: bool| Chip { label, value, count: 0, selected };
        let view = |facet: usize, title: &str, chips: Vec<Chip>, toggle: bool| View { facet, title: title.to_string(), chips, toggle, counted: false, filter: false };
        let choice = |facet: usize, title: &str, names: Vec<&str>, current: u8| {
            view(facet, title, names.into_iter().enumerate().map(|(i, name)| chip(name.to_string(), i.to_string(), i == current as usize)).collect(), false)
        };
        let mut out: Vec<View> =
            SECTIONS.iter().enumerate().map(|(i, (_, label))| view(i, "Mostrar:", vec![chip(label.to_string(), "1".to_string(), self.sections[i])], true)).collect();
        out.push(choice(10, "Gráfico:", STYLES.to_vec(), self.style));
        out.push(choice(11, "Uso de CPU:", CPU_MODES.iter().map(|(name, _)| *name).collect(), self.cpu_mode));
        let disks = self.disk_choices(m);
        if disks.len() > 2 {
            out.push(view(12, "Disco:", disks.into_iter().map(|(label, path)| chip(label, path.clone(), path == self.disk)).collect(), false));
        }
        if self.graphs.len() < MAX_GRAPHS {
            out.push(view(13, "Personalizados:", vec![chip("+ Novo gráfico".to_string(), "1".to_string(), false)], false));
        }
        out
    }

    /// Os discos que se pode acompanhar: o automático, os presentes e, se
    /// ausente, o escolhido.
    fn disk_choices(&self, m: &Metrics) -> Vec<(String, String)> {
        let mut out = vec![("O mais ocupado".to_string(), String::new())];
        out.extend(m.disks.disks.iter().take(30).map(|disk| (disk.name.trim_end_matches(':').to_string(), disk.path.clone())));
        if !out.iter().any(|(_, path)| *path == self.disk) {
            out.push(("O disco escolhido (não conectado agora)".to_string(), self.disk.clone()));
        }
        out
    }

    /// Um clique na faixa: a faceta e o valor do botão.
    pub fn choose(&mut self, facet: usize, value: &str, m: &Metrics) -> bool {
        let number = value.parse::<usize>().unwrap_or(0);
        let command = match facet {
            0..=9 => CMD_SECTION + facet,
            10 => CMD_STYLE + number,
            11 => CMD_CPU_MODE + number,
            12 => {
                self.disk = value.to_string();
                return true;
            }
            _ => CMD_NEW_GRAPH,
        };
        self.apply(command, m)
    }

    /// Aplica um comando do menu. Devolve se algo mudou.
    fn apply(&mut self, command: usize, m: &Metrics) -> bool {
        match command {
            CMD_NEW_GRAPH if self.graphs.len() < MAX_GRAPHS => self.graphs.push(Graph { series: vec!["cpu".to_string()], style: 1 }),
            CMD_RESET => *self = Self::default(),
            c if (CMD_CPU_MODE..CMD_CPU_MODE + 3).contains(&c) => self.cpu_mode = (c - CMD_CPU_MODE) as u8,
            c if (CMD_STYLE..CMD_STYLE + STYLES.len()).contains(&c) => self.style = (c - CMD_STYLE) as u8,
            c if (CMD_DISK..CMD_DISK + 40).contains(&c) => match self.disk_choices(m).into_iter().nth(c - CMD_DISK) {
                Some((_, path)) => self.disk = path,
                None => return false,
            },
            c if (CMD_SECTION..CMD_SECTION + SECTIONS.len()).contains(&c) => self.sections[c - CMD_SECTION] ^= true,
            c if c >= CMD_GRAPH => {
                let (index, action) = (c / CMD_GRAPH - 1, c % CMD_GRAPH);
                let Some(graph) = self.graphs.get_mut(index) else { return false };
                match action {
                    CMD_GRAPH_REMOVE => {
                        self.graphs.remove(index);
                    }
                    style if (CMD_GRAPH_STYLE..CMD_GRAPH_STYLE + STYLES.len()).contains(&style) => graph.style = (style - CMD_GRAPH_STYLE) as u8,
                    series => {
                        let key = match series {
                            id if id < SERIES.len() => Some(SERIES[id].key.to_string()),
                            id if id < DEVICE_FROM => Some(format!("core{}", id - SERIES.len() + 1)),
                            // Fora da lista: uma série do gráfico cujo dispositivo está ausente.
                            id if id < CMD_GRAPH_STYLE => menu_series(m, graph).into_iter().nth(id - DEVICE_FROM).map(|series| series.key),
                            _ => None,
                        };
                        let Some(key) = key else { return false };
                        match graph.series.iter().position(|s| *s == key) {
                            Some(at) => {
                                graph.series.remove(at);
                            }
                            None if graph.series.len() < PALETTE.len() => graph.series.push(key),
                            None => return false,
                        }
                    }
                }
            }
            _ => return false,
        }
        true
    }
}

/// As séries de dispositivo que o menu de um gráfico mostra: as dos presentes
/// e, no fim, as do gráfico cujo dispositivo está ausente (para poder tirá-las).
fn menu_series(m: &Metrics, graph: &Graph) -> Vec<DeviceSeries> {
    let mut list = device_series(m);
    let absent: Vec<DeviceSeries> = graph
        .series
        .iter()
        .filter(|key| device_parts(key).is_some() && !list.iter().any(|series| series.key == **key))
        .map(|key| DeviceSeries { key: key.clone(), group: "Não conectados agora".to_string(), label: device_label(m, key) })
        .collect();
    list.truncate(MAX_DEVICE_SERIES - PALETTE.len());
    list.extend(absent);
    list
}

/// Executa um comando do menu da página e grava a escolha.
fn command(hwnd: HWND, id: usize) {
    if (CMD_NET + 150..CMD_NET + 160).contains(&id) {
        return net_tool(hwnd, id - CMD_NET);
    }
    let changed = with_app(|app| {
        let window = app.window.as_mut()?;
        if id >= CMD_NET {
            let perf = &mut window.perf;
            let before = perf.net.interface.clone();
            match id - CMD_NET {
                0 => perf.net.interface.clear(),
                99 => perf.net.interface = "*".to_string(),
                i @ 1..=90 => perf.net.interface = perf.net_names.get(i - 1)?.0.clone(),
                i @ 100..=102 => perf.net.style = i - 100,
                110 | 111 => perf.net.unit = 0,
                i @ 112..=113 => perf.net.unit = i - 110,
                i @ 120..=122 => perf.net.scale = i - 120,
                130 => perf.net.active ^= true,
                i @ 140..=144 => perf.net.kind = i - 140,
                _ => return None,
            }
            // Outra interface é outra página: começa do alto.
            if perf.net.interface != before {
                perf.scroll = 0.0;
            }
            perf.net.save(&mut app.store);
            return Some(());
        }
        window.perf.layout.apply(id, &app.metrics).then(|| window.perf.layout.save(&mut app.store))
    });
    if let Some(Some(())) = changed {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Botão direito na página: monta os gráficos e escolhe as seções.
pub fn on_menu(hwnd: HWND, screen: POINT) {
    // A página Rede tem o menu dela: as mesmas escolhas dos botões do alto.
    if with_app(|app| app.window.as_ref().is_some_and(|w| w.perf.network)) == Some(true) {
        net_menu(hwnd, screen);
        return;
    }
    let mut point = screen;
    let dpi = unsafe {
        let _ = ScreenToClient(hwnd, &mut point);
        GetDpiForWindow(hwnd).max(96) as f32
    };
    let (x, y) = (point.x as f32 * 96.0 / dpi, point.y as f32 * 96.0 / dpi);
    let Some(Some((layout, over, cores, devices, disks))) = with_app(|app| {
        app.window.as_ref().map(|w| {
            // Os retângulos são do conteúdo; o clique é da janela, que pode estar rolada.
            let y = y + w.perf.scroll;
            let over = w.perf.custom_rects.iter().position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
            let devices = over.and_then(|i| w.perf.layout.graphs.get(i)).map_or(Vec::new(), |graph| menu_series(&app.metrics, graph));
            let disks = w.perf.layout.disk_choices(&app.metrics);
            (w.perf.layout.clone(), over, app.metrics.core_hist.len(), devices, disks)
        })
    }) else {
        return;
    };
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |menu: HMENU, id: usize, label: &str, checked: bool| {
            let flags = if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, id, PCWSTR(localized(label).as_ptr()));
        };
        let separator = |menu: HMENU| {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        };
        // Sobre um gráfico personalizado: as séries dele.
        if let Some((index, graph)) = over.and_then(|i| layout.graphs.get(i).map(|g| (i, g))) {
            let base = (index + 1) * CMD_GRAPH;
            let has = |key: &str| graph.series.iter().any(|known| known == key);
            // Um submenu por assunto, com o que é do conjunto e, dentro dele, um
            // por dispositivo: cada disco, placa de vídeo, de rede, sensor…
            for subject in SERIES_SUBJECTS {
                let general: Vec<(usize, &SeriesDef)> = SERIES.iter().enumerate().filter(|(_, def)| series_subject(def.key) == subject).collect();
                let own: Vec<(usize, &DeviceSeries)> = devices.iter().enumerate().filter(|(_, series)| series_subject(&series.key) == subject).collect();
                let cores = if subject == SERIES_SUBJECTS[0] { cores.min(MAX_CORE_SERIES) } else { 0 };
                let core_on = |core: usize| graph.series.iter().any(|key| core_of(key) == Some(core));
                if general.is_empty() && own.is_empty() {
                    continue;
                }
                let on = general.iter().any(|(_, def)| has(def.key)) || own.iter().any(|(_, series)| has(&series.key)) || (0..cores).any(core_on);
                submenu(menu, subject, on, |menu| {
                    for (id, def) in &general {
                        add(menu, base + id, def.label, has(def.key));
                    }
                    if cores > 0 {
                        submenu(menu, "Processadores lógicos", (0..cores).any(core_on), |sub| {
                            for core in 0..cores {
                                let flags = if core_on(core) { MF_STRING | MF_CHECKED } else { MF_STRING };
                                let column = if core > 0 && core % 16 == 0 { MF_MENUBARBREAK } else { MENU_ITEM_FLAGS(0) };
                                let _ = AppendMenuW(sub, flags | column, base + SERIES.len() + core, PCWSTR(localized(&format!("Núcleo {}", core + 1)).as_ptr()));
                            }
                        });
                    }
                    for run in own.chunk_by(|a, b| a.1.group == b.1.group) {
                        submenu(menu, &run[0].1.group, run.iter().any(|(_, series)| has(&series.key)), |sub| {
                            for (at, series) in run {
                                add(sub, base + DEVICE_FROM + at, &series.label, has(&series.key));
                            }
                        });
                    }
                });
            }
            separator(menu);
            if let Ok(sub) = CreatePopupMenu() {
                for (i, name) in STYLES.into_iter().enumerate() {
                    add(sub, base + CMD_GRAPH_STYLE + i, name, graph.style as usize == i);
                }
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Tipo deste gráfico").as_ptr()));
            }
            add(menu, base + CMD_GRAPH_REMOVE, "Remover este gráfico", false);
            separator(menu);
        }
        add(menu, CMD_NEW_GRAPH, "Novo gráfico personalizado", false);
        if let Ok(sub) = CreatePopupMenu() {
            for (i, (_, label)) in SECTIONS.iter().enumerate() {
                add(sub, CMD_SECTION + i, label, layout.sections[i]);
            }
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Seções da página").as_ptr()));
        }
        if let Ok(sub) = CreatePopupMenu() {
            for (i, name) in STYLES.into_iter().enumerate() {
                add(sub, CMD_STYLE + i, name, layout.style as usize == i);
            }
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Tipo de gráfico").as_ptr()));
        }
        if let Ok(sub) = CreatePopupMenu() {
            for (i, (label, path)) in disks.iter().enumerate() {
                add(sub, CMD_DISK + i, label, *path == layout.disk);
            }
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Disco das leituras e gravações").as_ptr()));
        }
        if let Ok(sub) = CreatePopupMenu() {
            for (i, (_, label)) in CPU_MODES.into_iter().enumerate() {
                add(sub, CMD_CPU_MODE + i, label, layout.cpu_mode as usize == i);
            }
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Gráfico de uso de CPU").as_ptr()));
        }
        add(menu, CMD_RESET, "Restaurar a página padrão", false);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, screen.x, screen.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        command
    };
    if chosen != 0 {
        command(hwnd, chosen);
    }
}

/// As ferramentas de rede do botão direito. As que demoram (renovar endereço,
/// ligar e desligar a interface) rodam noutra thread e avisam a janela principal.
fn net_tool(hwnd: HWND, tool: usize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, MessageBoxW, PostMessageW,
    };
    let interface = with_app(|app| app.window.as_ref().map(|w| w.perf.net.interface.clone())).flatten().unwrap_or_default();
    let top = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let offscreen = crate::window::OFFSCREEN.load(Atomic::Relaxed);
    let tell = |text: &str, warning: bool| {
        // Em teste fora da tela não abre caixa nenhuma.
        if !offscreen {
            let icon = if warning { MB_ICONWARNING } else { MB_ICONINFORMATION };
            unsafe { MessageBoxW(Some(top), PCWSTR(localized(text).as_ptr()), windows::core::w!("Explore your System"), MB_OK | icon) };
        }
    };
    match tool {
        150 => match crate::actions::flush_dns() {
            Ok(()) => tell("O cache de nomes (DNS) foi esvaziado.", false),
            Err(error) => tell(&error, true),
        },
        154 => {
            if let Err(error) = crate::sections::launch("control.exe ncpa.cpl") {
                tell(&error, true);
            }
        }
        151..=153 if !interface.is_empty() && interface != "*" => {
            if tool == 152 {
                let question = format!(
                    "Desativar a interface \"{interface}\"?\n\nTudo o que usa essa rede cai na hora. Para ligar de novo: botão direito ▸ Ferramentas de rede ▸ Ativar."
                );
                let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
                if unsafe { MessageBoxW(Some(top), PCWSTR(localized(&question).as_ptr()), windows::core::w!("Explore your System"), style) } != IDYES {
                    return;
                }
            }
            let target = top.0 as isize;
            std::thread::spawn(move || {
                let done = match tool {
                    151 => crate::actions::renew_address(&interface),
                    _ => crate::actions::set_interface_enabled(&interface, tool == 153),
                };
                let result = Box::into_raw(Box::new(done.err().unwrap_or_default()));
                // SAFETY: a janela principal recebe a caixa de volta.
                unsafe {
                    let window = HWND(target as *mut std::ffi::c_void);
                    if PostMessageW(Some(window), crate::window::WM_ACTION_DONE, WPARAM(0), LPARAM(result as isize)).is_err() {
                        drop(Box::from_raw(result));
                    }
                }
            });
        }
        _ => {}
    }
}

/// Botão direito na página Rede: interface, tipo de gráfico, medida e escala.
fn net_menu(hwnd: HWND, screen: POINT) {
    let Some(Some((view, names))) = with_app(|app| app.window.as_ref().map(|w| (w.perf.net.clone(), w.perf.net_names.clone()))) else {
        return;
    };
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |menu: HMENU, id: usize, label: &str, checked: bool| {
            let flags = if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, id, PCWSTR(localized(label).as_ptr()));
        };
        let sub = |title: &str, fill: &dyn Fn(HMENU)| {
            if let Ok(sub) = CreatePopupMenu() {
                fill(sub);
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized(title).as_ptr()));
            }
        };
        sub("Interface", &|sub| {
            add(sub, CMD_NET, "Todas as interfaces", view.interface.is_empty());
            // As placas de cada tipo juntas, quando há mais de um tipo e o tipo
            // tem mais de uma.
            let names: Vec<(usize, String, usize)> = names.iter().enumerate().take(90).map(|(i, (name, kind))| (i, name.clone(), *kind)).collect();
            let lines = crate::branch::arrange(names, |(_, _, kind)| NET_KINDS[*kind].to_string(), &[]);
            let mut at = 0;
            while at < lines.len() {
                let count = lines[at].head().map_or(0, |(_, count, _)| count);
                let each = |menu: HMENU, line: &crate::branch::Line<(usize, String, usize)>| {
                    if let crate::branch::Line::Item { item: (i, name, _), .. } = line {
                        add(menu, CMD_NET + 1 + i, name, view.interface == *name);
                    }
                };
                if let Some((kind, ..)) = lines[at].head() {
                    let inside = &lines[at + 1..=at + count];
                    let on = inside.iter().any(|line| matches!(line, crate::branch::Line::Item { item, .. } if item.1 == view.interface));
                    submenu(sub, kind, on, |menu| inside.iter().for_each(|line| each(menu, line)));
                } else {
                    each(sub, &lines[at]);
                }
                at += 1 + count;
            }
            let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
            add(sub, CMD_NET + 99, "Estatísticas de protocolo (IP, TCP, UDP)", view.interface == "*");
        });
        sub("Mostrar interfaces", &|sub| {
            add(sub, CMD_NET + 130, "Só as ativas", view.active);
            let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
            for (i, name) in NET_KINDS.into_iter().enumerate() {
                add(sub, CMD_NET + 140 + i, name, view.kind == i);
            }
        });
        sub("Tipo de gráfico", &|sub| {
            for (i, name) in STYLES.into_iter().enumerate() {
                add(sub, CMD_NET + 100 + i, name, view.style == i);
            }
        });
        sub("Medida", &|sub| {
            // Bytes ou bits é escolha global (Opções ▸ Geral); aqui, o que medir.
            let unit = if view.unit == 1 { 0 } else { view.unit };
            for (i, name) in [(0, "Tráfego (unidade das Opções)"), (2, "Pacotes por segundo"), (3, "Percentual da velocidade da placa")] {
                add(sub, CMD_NET + 110 + i, name, unit == i);
            }
        });
        sub("Escala", &|sub| {
            for (i, name) in NET_SCALES.into_iter().enumerate() {
                add(sub, CMD_NET + 120 + i, name, view.scale == i);
            }
        });
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        sub("Ferramentas de rede", &|sub| {
            add(sub, CMD_NET + 150, "Limpar o cache de nomes (DNS)", false);
            add(sub, CMD_NET + 154, "Abrir as Conexões de rede do Windows", false);
            // As que agem numa interface: só com uma escolhida no alto da página.
            if !view.interface.is_empty() && view.interface != "*" {
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                add(sub, CMD_NET + 151, &format!("Renovar o endereço de {} (DHCP)", view.interface), false);
                add(sub, CMD_NET + 152, &format!("Desativar {}…", view.interface), false);
                add(sub, CMD_NET + 153, &format!("Ativar {}", view.interface), false);
            }
        });
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, screen.x, screen.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        command
    };
    if chosen != 0 {
        command(hwnd, chosen);
    }
}

struct Gfx {
    d2d: ID2D1Factory,
    title: IDWriteTextFormat,
    left: IDWriteTextFormat,
    center: IDWriteTextFormat,
    right: IDWriteTextFormat,
}

struct Target {
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    width: u32,
    height: u32,
    dpi: f32,
    /// O valor de `gpu_epoch` com que foi criado.
    epoch: u32,
}

#[derive(Clone, Copy)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Perf {
    pub fn create(parent: HWND, instance: HINSTANCE) -> Result<Self> {
        let class = w!("ExploreYourSystemPerf");
        unsafe {
            // Na segunda abertura a classe já existe e o registro falha: tudo bem.
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!(""),
                WS_CHILD, // começa oculto; a janela mostra quando a aba é escolhida
                0,
                0,
                0,
                0,
                Some(parent),
                Some(HMENU(3 as *mut core::ffi::c_void)),
                Some(instance),
                None,
            )?;
            Ok(Self {
                hwnd,
                gfx: None,
                target: None,
                scratch: Vec::new(),
                points: Vec::with_capacity(HISTORY + 2),
                layout: Layout::default(),
                network: false,
                custom_rects: Vec::new(),
                net: NetView::default(),
                net_names: Vec::new(),
                scroll: 0.0,
                content: 0.0,
                bar: (0, 0, 0),
            })
        }
    }

    pub fn paint(&mut self, m: &Metrics) {
        if let Err(e) = self.try_paint(m) {
            // Alvo perdido (troca de driver, sessão remota…): recria no próximo
            // quadro; a GPU que falha devolve o desenho à CPU.
            draw_failed(e.code());
            self.target = None;
        }
    }

    /// Solta o alvo e a fábrica do Direct2D (a opção da GPU mudou): o
    /// próximo quadro começa do zero, como num processo novo.
    pub fn release(&mut self) {
        self.target = None;
        self.gfx = None;
    }

    fn try_paint(&mut self, m: &Metrics) -> Result<()> {
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut client);
        }
        let (width, height) = (client.right as u32, client.bottom as u32);
        if width == 0 || height == 0 {
            return Ok(());
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;

        // A opção da GPU mudou: alvo e fábrica novos.
        if self.target.as_ref().is_some_and(|t| t.epoch != gpu_epoch()) {
            self.release();
        }
        if self.gfx.is_none() {
            self.gfx = Some(Gfx::new()?);
        }
        let gfx = self.gfx.as_ref().unwrap();
        // Tamanho ou DPI diferentes pedem um render target novo.
        if self.target.as_ref().is_some_and(|t| t.width != width || t.height != height || t.dpi != dpi) {
            self.target = None;
        }
        if self.target.is_none() {
            self.target = Some(Target::new(&gfx.d2d, self.hwnd, width, height, dpi)?);
        }
        let target = self.target.as_ref().unwrap();

        let (wide, view) = (width as f32 * 96.0 / dpi, height as f32 * 96.0 / dpi);
        // O conteúdo pode ser mais alto que a janela: desenha deslocado.
        self.scroll = self.scroll.clamp(0.0, (self.content - view).max(0.0)).round();
        unsafe {
            target.rt.BeginDraw();
            target.rt.Clear(Some(&BACKGROUND));
            target.rt.SetTransform(&windows_numerics::Matrix3x2::translation(0.0, -self.scroll));
        }
        let mut p = Painter { gfx, target, scratch: &mut self.scratch, points: &mut self.points, style: 0 };
        let drawn = if self.network {
            self.custom_rects.clear();
            // Primeira vez: abre direto na placa que sai para a rede, com as
            // estatísticas dela à vista.
            if self.net.interface == "?" && !m.net.adapters.is_empty() {
                let real = |a: &&crate::netinfo::Adapter| a.hardware && a.connected;
                let main = m.net.adapters.iter().filter(real).find(|a| !a.addresses.gateways.is_empty()).or_else(|| m.net.adapters.iter().find(real));
                self.net.interface = main.map(|a| a.name.clone()).unwrap_or_default();
            }
            let net = &self.net;
            self.net_names = m.net.adapters.iter().filter(|a| net.shows(a) || a.name == net.interface).map(|a| (a.name.clone(), net_kind(a))).collect();
            crate::netinfo::WANT_PROTOCOLS.store(self.net.interface == "*", Atomic::Relaxed);
            p.network(m, &self.net, wide, view)
        } else {
            let tall = view.max(MIN_PAGE);
            p.page(m, &self.layout, &mut self.custom_rects, wide, tall).map(|()| tall)
        };
        let ended = unsafe {
            target.rt.SetTransform(&windows_numerics::Matrix3x2::identity());
            target.rt.EndDraw(None, None)
        };
        self.content = drawn?;
        // A barra de rolagem aparece e some sozinha conforme o conteúdo cabe.
        let pixels = |dips: f32| (dips * dpi / 96.0).round() as i32;
        let bar = (pixels(self.content), pixels(view), pixels(self.scroll));
        if bar != self.bar {
            self.bar = bar;
            let info = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: bar.0 - 1,
                nPage: bar.1 as u32,
                nPos: bar.2,
                nTrackPos: 0,
            };
            unsafe {
                SetScrollInfo(self.hwnd, SB_VERT, &info, true);
            }
        }
        ended
    }

    /// Rola o conteúdo: roda do mouse ou barra de rolagem.
    fn scroll_by(&mut self, msg: u32, wparam: WPARAM) {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;
        let mut info = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..Default::default() };
        unsafe {
            let _ = GetScrollInfo(self.hwnd, SB_VERT, &mut info);
        }
        let page = info.nPage as f32 * 96.0 / dpi;
        self.scroll = if msg == WM_MOUSEWHEEL {
            let notches = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
            self.scroll - notches * 60.0
        } else {
            match wparam.0 & 0xFFFF {
                0 => self.scroll - 40.0,
                1 => self.scroll + 40.0,
                2 => self.scroll - page * 0.9,
                3 => self.scroll + page * 0.9,
                4 | 5 => info.nTrackPos as f32 * 96.0 / dpi,
                6 => 0.0,
                7 => self.content,
                _ => self.scroll,
            }
        };
        // O limite de baixo é conferido na pintura, que sabe a altura do conteúdo.
        self.scroll = self.scroll.max(0.0);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
}

impl Gfx {
    fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
                let f = dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )?;
                f.SetTextAlignment(align)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            Ok(Self {
                title: format(15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                left: format(11.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                center: format(11.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                right: format(11.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                d2d,
            })
        }
    }
}

impl Target {
    fn new(d2d: &ID2D1Factory, hwnd: HWND, width: u32, height: u32, dpi: f32) -> Result<Self> {
        let epoch = gpu_epoch();
        unsafe {
            let rt = hwnd_target(d2d, hwnd, width, height, dpi)?;
            let brush = rt.CreateSolidColorBrush(&TEXT, None)?;
            Ok(Self { rt, brush, width, height, dpi, epoch })
        }
    }
}

// --- Desenho pela GPU (opcional) -------------------------------------------------

/// A opção "desenhar pela placa de vídeo".
static GPU_WANTED: AtomicBool = AtomicBool::new(false);
/// 0 = ainda não se sabe; 1 = a GPU está em uso; 2 = foi pedida e recusada.
static GPU_STATE: AtomicU8 = AtomicU8::new(0);
/// Muda quando a opção muda, para os alvos de desenho serem refeitos.
static GPU_EPOCH: AtomicU32 = AtomicU32::new(0);

/// Intervalo entre as leituras, em milissegundos (para a grade de tempo).
static INTERVAL_MS: AtomicU32 = AtomicU32::new(1000);

pub fn set_interval(ms: u32) {
    INTERVAL_MS.store(ms.max(100), Atomic::Relaxed);
}

/// Segundos entre uma leitura e a seguinte.
fn interval() -> f32 {
    INTERVAL_MS.load(Atomic::Relaxed) as f32 / 1000.0
}

/// Liga ou desliga o desenho pela GPU. Devolve se mudou: quem chama deve
/// então soltar os alvos e repintar tudo (`crate::drawing_changed`), senão a
/// troca só aconteceria quando cada área voltasse a ser pintada.
pub fn set_gpu(on: bool) -> bool {
    let changed = GPU_WANTED.swap(on, Atomic::Relaxed) != on;
    if changed {
        GPU_STATE.store(0, Atomic::Relaxed);
        GPU_EPOCH.fetch_add(1, Atomic::Relaxed);
    }
    changed
}

/// Um quadro falhou. Pela GPU, qualquer erro que não seja o de alvo perdido
/// faz o programa todo voltar para a CPU (os alvos são refeitos).
pub fn draw_failed(code: windows::core::HRESULT) {
    if code != D2DERR_RECREATE_TARGET && GPU_STATE.load(Atomic::Relaxed) == 1 {
        GPU_STATE.store(2, Atomic::Relaxed);
        GPU_EPOCH.fetch_add(1, Atomic::Relaxed);
    }
}

pub fn gpu_wanted() -> bool {
    GPU_WANTED.load(Atomic::Relaxed)
}

pub fn gpu_state() -> u8 {
    GPU_STATE.load(Atomic::Relaxed)
}

pub fn gpu_epoch() -> u32 {
    GPU_EPOCH.load(Atomic::Relaxed)
}

/// Cria o alvo de desenho de uma janela: pela GPU (Direct3D, qualquer
/// fabricante) quando a opção está ligada e o sistema aceita; senão por
/// software, que é o padrão e gasta menos memória.
pub fn hwnd_target(d2d: &ID2D1Factory, hwnd: HWND, width: u32, height: u32, dpi: f32) -> Result<ID2D1HwndRenderTarget> {
    by_choice(dpi, |props| {
        let window = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd, pixelSize: D2D_SIZE_U { width, height }, presentOptions: D2D1_PRESENT_OPTIONS_NONE };
        unsafe { d2d.CreateHwndRenderTarget(props, &window) }
    })
}

/// O mesmo, para pintar num HDC de outro (as barrinhas dos núcleos dentro
/// da barra de status): ligar com `BindDC` a cada pintura.
pub fn dc_target(d2d: &ID2D1Factory, dpi: f32) -> Result<ID2D1DCRenderTarget> {
    by_choice(dpi, |props| unsafe { d2d.CreateDCRenderTarget(props) })
}

/// Cria o alvo pela placa de vídeo quando a opção pede (e o sistema aceita),
/// senão por software.
fn by_choice<T>(dpi: f32, make: impl Fn(&D2D1_RENDER_TARGET_PROPERTIES) -> Result<T>) -> Result<T> {
    let props = |kind| D2D1_RENDER_TARGET_PROPERTIES {
        r#type: kind,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
        dpiX: dpi,
        dpiY: dpi,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    if gpu_wanted() && gpu_state() != 2 {
        match make(&props(D2D1_RENDER_TARGET_TYPE_HARDWARE)) {
            Ok(target) => {
                GPU_STATE.store(1, Atomic::Relaxed);
                return Ok(target);
            }
            // Sem driver, sessão remota…: volta para a CPU e não insiste.
            Err(_) => GPU_STATE.store(2, Atomic::Relaxed),
        }
    }
    make(&props(D2D1_RENDER_TARGET_TYPE_SOFTWARE))
}

struct Painter<'a> {
    gfx: &'a Gfx,
    target: &'a Target,
    scratch: &'a mut Vec<u16>,
    points: &'a mut Vec<Vector2>,
    /// O tipo dos gráficos desenhados agora (índice em `STYLES`); ver `series`.
    style: u8,
}

impl Painter<'_> {
    /// A página inteira, para uma área cliente de `width` × `height` DIPs.
    /// Devolve em `rects` a área de cada gráfico personalizado.
    fn page(&mut self, m: &Metrics, layout: &Layout, rects: &mut Vec<Rect>, width: f32, height: f32) -> Result<()> {
        let gfx = self.gfx;
        self.style = layout.style;
        let (left, right) = (MARGIN, (width - MARGIN).max(MARGIN + 200.0));
        let mut y = 8.0;
        let [show_cpu, show_cores, show_memory, show_faults, show_io, show_gpu, show_sensors, show_disks] = layout.sections;
        rects.clear();

        // Grade dos núcleos: quantos cabem por linha na largura disponível.
        let cores = m.core_usage.len().max(1);
        let avail = right - AXIS - left;
        let per_row = ((avail / CORE_WIDTH).floor() as usize).clamp(1, cores);
        let cell = (avail / per_row as f32).floor();
        let core_rows = cores.div_ceil(per_row);

        // As faixas de gráficos dividem a altura que sobrar na janela (ou
        // encolhem um pouco, quando há muitos gráficos personalizados).
        let custom_rows = layout.graphs.len().div_ceil(2);
        let gpu_rows = if show_gpu { m.gpus.adapters.len().min(MAX_GPU_ROWS) } else { 0 };
        // Sem nenhum sensor informado, a faixa não ocupa lugar.
        let show_sensors = show_sensors && !(m.sensors.temperatures.is_empty() && m.sensors.powers.is_empty());
        let show_disks = show_disks && !m.disks.tracks.is_empty();
        let bands = usize::from(show_memory || show_faults) + usize::from(show_io) + usize::from(show_disks) + gpu_rows + usize::from(show_sensors) + custom_rows;
        let mut fixed = y + 6.0 + bands as f32 * (TITLE + 14.0);
        if show_cpu {
            fixed += TITLE + 22.0;
        }
        if show_cores {
            fixed += core_rows as f32 * CORE_HEIGHT + 14.0;
        }
        let flexible = bands as f32 * 84.0 + if show_cpu { 90.0 } else { 0.0 };
        let parts = bands + usize::from(show_cpu);
        let grow = if parts > 0 { ((height - fixed - flexible) / parts as f32).clamp(-40.0, 150.0).floor() } else { 0.0 };
        let (cpu_height, band_height) = (90.0 + grow, 84.0 + grow);

        // --- Uso de CPU ---------------------------------------------------
        if show_cpu {
            self.text("Uso de CPU", &gfx.title, left, y, right, y + TITLE, TEXT);
            y += TITLE;
            let g = Rect { left, top: y, right: right - AXIS, bottom: y + cpu_height };
            let cores = m.core_hist.len();
            let by_core = layout.cpu_mode != 0 && cores > 0;
            // Com os processadores no gráfico, a escala é a do mais ocupado.
            let peak = if by_core { m.core_hist.iter().map(History::max).fold(0.0, f32::max) } else { m.cpu_hist.max() };
            let scale = percent_scale(peak);
            self.time_grid(g, true);
            if by_core {
                for (index, history) in m.core_hist.iter().enumerate() {
                    self.series(history.iter(), HISTORY, scale, g, core_rgb(index, cores), false)?;
                }
            }
            match layout.cpu_mode {
                // O total por cima dos processadores, em traço escuro.
                2 if by_core => self.series(m.cpu_hist.iter(), HISTORY, scale, g, 0x202020, false)?,
                _ if by_core => {}
                _ => self.series(m.cpu_hist.iter(), HISTORY, scale, g, BLUE, true)?,
            }
            self.frame(g);
            self.axis(g, |f| format!("{:.0} %", scale * f));
            if let Some(top) = m.top.first().and_then(|pid| m.procs.get(pid)) {
                let label = format!("Maior consumo: {} ({} %)", top.name, decimal(top.cpu as f64, 2));
                self.text(&label, &gfx.left, g.left + 6.0, g.top + 2.0, g.right, g.top + 18.0, TEXT);
            }
            y = g.bottom + 22.0;
        }

        // --- Um quadro por processador lógico -------------------------------
        if show_cores {
            for row in 0..core_rows {
                let top = y + row as f32 * CORE_HEIGHT;
                for col in 0..per_row {
                    let index = row * per_row + col;
                    let c = Rect { left: left + col as f32 * cell, top, right: left + (col + 1) as f32 * cell, bottom: top + CORE_HEIGHT };
                    if index < m.core_usage.len() {
                        // Com os processadores coloridos no gráfico, o quadro de cada um serve de legenda.
                        let color = if layout.cpu_mode != 0 { core_rgb(index, m.core_usage.len()) } else { BLUE };
                        self.series(m.core_hist[index].tail(CORE_SAMPLES), CORE_SAMPLES, 100.0, c, color, true)?;
                        self.text(&format!("Núcleo {}", index + 1), &gfx.left, c.left + 5.0, c.top + 2.0, c.right, c.top + 16.0, TEXT);
                        // Uso à direita do nome; embaixo, a frequência do núcleo.
                        self.text(&format!("{:.0} %", m.core_usage[index]), &gfx.right, c.left, c.top + 2.0, c.right - 5.0, c.top + 16.0, TEXT);
                        if let Some(&mhz) = m.core_mhz.get(index).filter(|mhz| **mhz > 0) {
                            self.text(&format!("{mhz} MHz"), &gfx.left, c.left + 5.0, c.top + 15.0, c.right, c.top + 29.0, TEXT_DIM);
                        }
                        // A temperatura do núcleo, com a leitura direta ligada.
                        if let Some(celsius) = m.sensors.logical.get(index).filter(|celsius| !celsius.is_nan()) {
                            self.text(&format!("{celsius:.0} °C"), &gfx.right, c.left, c.top + 15.0, c.right - 5.0, c.top + 29.0, TEXT_DIM);
                        }
                        self.frame(c);
                    }
                }
                let whole = Rect { left, top, right: left + per_row as f32 * cell, bottom: top + CORE_HEIGHT };
                self.axis(whole, |f| format!("{:.0} %", 100.0 * f));
            }
            y += core_rows as f32 * CORE_HEIGHT + 14.0;
        }

        // --- RAM / swap e páginas faltantes ---------------------------------
        // Lado a lado; se só uma das duas está ligada, ela ocupa a largura toda.
        let half = (right - left - GAP) / 2.0;
        if show_memory {
            let end = if show_faults { left + half } else { right };
            self.text("RAM / swap usadas", &gfx.title, left, y, end, y + TITLE, TEXT);
            let g = Rect { left, top: y + TITLE, right: end - AXIS, bottom: y + TITLE + band_height };
            // Escala fixa de 0 a 100 %: em memória importa o quanto falta para encher.
            let scale = 100.0;
            self.series(m.ram_hist.iter(), HISTORY, scale, g, BLUE, true)?;
            self.series(m.swap_hist.iter(), HISTORY, scale, g, OLIVE, false)?;
            self.frame(g);
            self.axis(g, |f| format!("{:.0} %", scale * f));
            // A legenda diz também quem mais pesa em cada medida.
            let by_ram = largest(m, |p| p.working_set as f32);
            let by_commit = largest(m, |p| p.private_bytes as f32);
            self.legend(g, 0, BLUE, &format!("RAM: {:.0} %", m.ram_percent()), by_ram.map(|p| format!("{} {}", p.name, megabytes(p.working_set))));
            self.legend(g, 1, OLIVE, &format!("Swap: {:.0} %", m.swap_percent()), by_commit.map(|p| format!("{} {}", p.name, megabytes(p.private_bytes))));
        }
        if show_faults {
            let x = if show_memory { left + half + GAP } else { left };
            self.text("Páginas faltantes", &gfx.title, x, y, right, y + TITLE, TEXT);
            let g = Rect { left: x, top: y + TITLE, right: right - AXIS, bottom: y + TITLE + band_height };
            let scale = m.faults_hist.max().max(100.0);
            self.series(m.faults_hist.iter(), HISTORY, scale, g, BLUE, true)?;
            self.frame(g);
            self.axis(g, |f| thousands((scale * f) as u64));
            self.text(&format!("{} /s", thousands(m.faults as u64)), &gfx.left, g.left + 6.0, g.top + 2.0, g.right, g.top + 18.0, TEXT);
        }
        if show_memory || show_faults {
            y += TITLE + band_height + 14.0;
        }

        // --- E/S: leitura, gravação, outros ---------------------------------
        if show_io {
            let third = (right - left - 2.0 * GAP) / 3.0;
            for (i, title) in ["Leituras E/S", "Gravações E/S", "Outros E/S"].into_iter().enumerate() {
                let x = left + i as f32 * (third + GAP);
                self.text(title, &gfx.title, x, y, x + third, y + TITLE, TEXT);
                let g = Rect { left: x, top: y + TITLE, right: x + third - AXIS, bottom: y + TITLE + band_height };
                let scale = m.io_hist[i].max().max(1024.0);
                self.series(m.io_hist[i].iter(), HISTORY, scale, g, BLUE, true)?;
                self.frame(g);
                self.axis(g, |f| bytes((scale * f) as f64));
                if let Some(top) = largest(m, |p| p.io[i]).filter(|p| p.io[i] > 0.0) {
                    self.text(&top.name, &gfx.left, g.left + 6.0, g.top + 2.0, g.right, g.top + 16.0, TEXT);
                    self.text(&format!("{}/s", bytes(top.io[i] as f64)), &gfx.left, g.left + 6.0, g.top + 15.0, g.right, g.top + 29.0, TEXT);
                }
            }
            y += TITLE + band_height + 14.0;
        }

        // --- Discos: o tempo ocupado de cada um; ao lado, o mais ocupado em
        // leituras e gravações --------------------------------------------------
        if show_disks {
            self.tracks("Carga dos discos (tempo ocupado)", &m.disks.tracks, Unit::Percent, Rect { left, top: y, right: left + half, bottom: y + TITLE + band_height })?;
            let x = left + half + GAP;
            // O disco escolhido; sem escolha (ou com ele ausente), o mais ocupado.
            let chosen = m.disks.find(&layout.disk);
            let title = match chosen {
                Some((disk, _)) => format!("Disco {} — leituras e gravações", disk.name.trim_start_matches("disco ").trim_end_matches(':')),
                None => "O disco mais ocupado: leituras e gravações".to_string(),
            };
            self.text(&title, &gfx.title, x, y, right, y + TITLE, TEXT);
            let g = Rect { left: x, top: y + TITLE, right: right - AXIS, bottom: y + TITLE + band_height };
            self.time_grid(g, false);
            let (read, write) = (PALETTE[2], PALETTE[1]);
            let [read_hist, write_hist] = chosen.map_or([&m.disks.hist[1], &m.disks.hist[2]], |(_, own)| [&own[0], &own[1]]);
            self.series(read_hist.iter(), HISTORY, 100.0, g, read, true)?;
            self.series(write_hist.iter(), HISTORY, 100.0, g, write, false)?;
            self.frame(g);
            self.axis(g, |f| unit_text(Unit::Percent, 100.0 * f));
            if let Some(disk) = chosen.map(|(disk, _)| disk).or_else(|| m.disks.busiest()) {
                let part = |name: &str, percent: f32, rate: f32| format!("{name}: {} · {}/s", unit_text(Unit::Percent, percent), bytes(rate as f64));
                self.legend_rows(g, &[(read, part("leituras", disk.read, disk.rates[0])), (write, part("gravações", disk.write, disk.rates[1]))]);
                let latency = disk.latency.map_or(String::new(), |ms| format!(" · {ms:.1} ms por operação").replace('.', ","));
                self.text(&format!("{} · fila {}{latency}", disk.name, disk.queue), &gfx.left, g.left + 20.0, g.top + 31.0, g.right - 4.0, g.top + 46.0, TEXT);
            }
            y += TITLE + band_height + 14.0;
        }

        // --- Placas de vídeo: uma faixa por placa ----------------------------
        for adapter in m.gpus.adapters.iter().take(gpu_rows) {
            self.gpu_band(m, adapter, left, right, y, band_height)?;
            y += TITLE + band_height + 14.0;
        }

        // --- Temperaturas e consumo: uma linha por dispositivo ----------------
        if show_sensors {
            let (temperatures, powers) = (&m.sensors.temperatures, &m.sensors.powers);
            // Lado a lado; se só há um dos dois, ele ocupa a largura toda.
            let end = if powers.is_empty() { right } else { left + half };
            if !temperatures.is_empty() {
                self.tracks("Temperaturas", temperatures, Unit::Celsius, Rect { left, top: y, right: end, bottom: y + TITLE + band_height })?;
            }
            if !powers.is_empty() {
                let x = if temperatures.is_empty() { left } else { left + half + GAP };
                self.tracks("Consumo", powers, Unit::Watts, Rect { left: x, top: y, right, bottom: y + TITLE + band_height })?;
            }
            y += TITLE + band_height + 14.0;
        }

        // --- Gráficos personalizados: dois por linha ------------------------
        for (index, graph) in layout.graphs.iter().enumerate() {
            let alone = index % 2 == 0 && index + 1 == layout.graphs.len();
            let x = if index % 2 == 0 { left } else { left + half + GAP };
            let end = if index % 2 == 1 || alone { right } else { left + half };
            self.text(&format!("Gráfico personalizado {}", index + 1), &gfx.title, x, y, end, y + TITLE, TEXT);
            let g = Rect { left: x, top: y + TITLE, right: end - AXIS, bottom: y + TITLE + band_height };
            self.custom(m, graph, g)?;
            // O botão direito vale no gráfico e no título dele.
            rects.push(Rect { left: x, top: y, right: end, bottom: g.bottom });
            if index % 2 == 1 {
                y += TITLE + band_height + 14.0;
            }
        }
        Ok(())
    }

    /// A página Rede: bytes recebidos e enviados por segundo.
    /// A página Rede. No alto, os seletores: a interface (todas, uma delas ou
    /// as estatísticas de protocolo) e o tipo, a medida e a escala dos
    /// gráficos. Devolve a altura do conteúdo, para a rolagem.
    fn network(&mut self, m: &Metrics, view: &NetView, width: f32, height: f32) -> Result<f32> {
        let (left, right) = (MARGIN, (width - MARGIN).max(MARGIN + 200.0));
        // As que passam pelo filtro, mais a escolhida (que não some da página
        // só porque o filtro mudou).
        let adapters: Vec<&crate::netinfo::Adapter> = m.net.adapters.iter().filter(|a| view.shows(a) || a.name == view.interface).collect();
        // Os seletores ficam na faixa de filtros da janela (`net_views`).
        let y = 8.0;

        match (view.interface.as_str(), adapters.iter().find(|a| a.name == view.interface)) {
            ("*", _) => Ok(self.network_protocols(m, left, right, y)),
            (_, Some(adapter)) => self.network_interface(m, adapter, view, left, right, y),
            _ => self.network_all(m, view, &adapters, left, right, y, height),
        }
    }

    /// Um gráfico de rede no tipo, na medida e na escala escolhidos. As séries
    /// vêm em bytes (ou pacotes) por segundo; `peak` fixa o topo da escala
    /// quando dois gráficos precisam ser comparáveis.
    /// `capacity` é a velocidade da placa em bits por segundo (0 = desconhecida).
    #[allow(clippy::too_many_arguments)]
    fn net_graph(&mut self, g: Rect, series: &[(&History, u32)], view: &NetView, labels: bool, peak: Option<f32>, capacity: f64) -> Result<()> {
        // Pacotes não têm capacidade; sem a velocidade da placa, o percentual vira bits.
        let unit = match view.measure() {
            3 if capacity <= 0.0 => 1,
            unit => unit,
        };
        // De bytes por segundo (ou pacotes) para a medida mostrada.
        let factor = match unit {
            1 => 8.0,
            3 => (800.0 / capacity) as f32,
            _ => 1.0,
        };
        let floor = match unit {
            0 => 1024.0,
            1 => 8192.0,
            3 => 0.001,
            _ => 10.0,
        };
        let peak = peak.unwrap_or_else(|| series.iter().map(|(h, _)| h.max()).fold(0.0, f32::max));
        // O topo: a velocidade da placa, na medida mostrada, ou o pico com folga.
        let scale = if view.scale == 0 && capacity > 0.0 && unit != 2 {
            (capacity / 8.0) as f32 * factor
        } else {
            (peak * factor * 1.1).max(floor)
        };
        let log = view.scale == 2;
        // Na escala logarítmica o tráfego pequeno continua visível ao lado de um pico.
        let map = move |v: f32| if log { (1.0 + v * factor).ln() / (1.0 + scale).ln() } else { v * factor / scale };
        self.time_grid(g, labels);
        for (i, (history, color)) in series.iter().enumerate() {
            match view.style {
                2 => self.bars(history.iter().map(map), HISTORY, g, *color, if i == 0 { 1.0 } else { 0.8 }),
                style => self.series(history.iter().map(map), HISTORY, 1.0, g, *color, style == 0 && i == 0)?,
            }
        }
        self.frame(g);
        self.axis(g, |f| {
            let value = if log { (1.0 + scale).powf(f) - 1.0 } else { scale * f };
            if unit == 3 { percent_text(value as f64) } else { net_rate(unit, (value / factor) as f64) }
        });
        Ok(())
    }

    /// Barras verticais, uma por leitura; os valores vêm de 0 a 1.
    fn bars(&mut self, values: impl Iterator<Item = f32>, count: usize, g: Rect, color: u32, alpha: f32) {
        let (left, right, bottom) = (g.left + 1.0, g.right - 1.0, g.bottom - 1.0);
        let usable = bottom - g.top - 2.0;
        let dx = (right - left) / count.max(1) as f32;
        let (rt, brush) = (&self.target.rt, &self.target.brush);
        unsafe {
            brush.SetColor(&rgb(color, alpha));
            for (i, v) in values.enumerate() {
                let t = v.clamp(0.0, 1.0);
                if t.is_nan() || t <= 0.0 {
                    continue;
                }
                let x = left + i as f32 * dx;
                let bar = D2D_RECT_F { left: x, top: bottom - (t * usable).max(1.0), right: (x + dx.max(1.0)).min(right), bottom };
                rt.FillRectangle(&bar, brush);
            }
        }
    }

    /// Linhas "rótulo: valor", uma embaixo da outra. Devolve onde terminou.
    fn pairs(&mut self, rows: &[(&str, String)], left: f32, right: f32, top: f32, label_width: f32) -> f32 {
        const ROW: f32 = 17.0;
        let gfx = self.gfx;
        let label_width = label_width.min((right - left) * 0.55);
        let mut y = top;
        for (label, value) in rows {
            self.text(label, &gfx.left, left, y, left + label_width, y + ROW, TEXT_DIM);
            self.text(value, &gfx.left, left + label_width, y, right, y + ROW, TEXT);
            y += ROW;
        }
        y
    }

    /// Todas as interfaces: os dois gráficos do total e um bloco por adaptador.
    #[allow(clippy::too_many_arguments)]
    fn network_all(
        &mut self,
        m: &Metrics,
        view: &NetView,
        adapters: &[&crate::netinfo::Adapter],
        left: f32,
        right: f32,
        top: f32,
        height: f32,
    ) -> Result<f32> {
        let gfx = self.gfx;
        let mut y = top;
        let packets = view.unit == 2;
        let empty = History::new();
        let (down, up) = if packets {
            (m.net.history_packets_down.as_ref().unwrap_or(&empty), m.net.history_packets_up.as_ref().unwrap_or(&empty))
        } else {
            (&m.extra_hist[3], &m.extra_hist[4])
        };
        let (now_down, now_up) = if packets { (m.net.packets_down, m.net.packets_up) } else { (m.net_down, m.net_up) };
        // Os dois na mesma escala, para dar para comparar; lado a lado se couber.
        let peak = down.max().max(up.max());
        let capacity: f64 = m.net.adapters.iter().filter(|a| a.hardware && a.connected).map(|a| a.speed as f64).sum();
        let side = right - left >= 760.0;
        let gap = AXIS + 20.0;
        let graph_width = if side { ((right - left - AXIS - gap) / 2.0).floor() } else { right - left - AXIS };
        let graph_height = if adapters.is_empty() { (height - y - TITLE - 80.0).clamp(110.0, 320.0).floor() } else { 120.0 };
        for (i, (title, history, current, color)) in
            [("Recebido — todas as placas", down, now_down, BLUE), ("Enviado — todas as placas", up, now_up, GREEN)].into_iter().enumerate()
        {
            let x = if side { left + i as f32 * (graph_width + gap) } else { left };
            self.text(title, &gfx.title, x, y, x + graph_width, y + TITLE, TEXT);
            let g = Rect { left: x, top: y + TITLE, right: x + graph_width, bottom: y + TITLE + graph_height };
            self.net_graph(g, &[(history, color)], view, true, Some(peak), capacity)?;
            let label = format!("Agora: {}   ·   Pico no período: {}", net_now(view.measure(), current, capacity), net_now(view.measure(), history.max() as f64, capacity));
            self.text(&label, &gfx.left, g.left + 6.0, g.top + 2.0, g.right, g.top + 18.0, TEXT);
            if !side || i == 1 {
                y = g.bottom + 26.0;
            }
        }
        let addresses = if m.addresses.is_empty() { "nenhum".to_string() } else { m.addresses.join("   ·   ") };
        self.text(&format!("Endereços: {addresses}"), &gfx.left, left, y, right, y + 18.0, TEXT);
        y += 20.0;
        if crate::etwnet::running() {
            y = self.network_processes(m, left, right, y + 8.0);
        } else {
            if let Some(top) = largest(m, |p| p.io[2]).filter(|p| p.io[2] > 0.0) {
                // O Windows conta a rede de cada processo como "outras E/S".
                let label = format!("Maior volume de outras E/S (inclui rede): {} ({}/s)", top.name, bytes(top.io[2] as f64));
                self.text(&label, &gfx.left, left, y, right, y + 18.0, TEXT_DIM);
                y += 20.0;
            }
            let state = format!("Rede por processo: {} Liga-se em Opções ▸ Geral.", crate::net_per_process_state());
            self.text(&state, &gfx.left, left, y, right, y + 18.0, TEXT_DIM);
            y += 20.0;
        }
        y += 10.0;

        if adapters.is_empty() && !m.net.adapters.is_empty() {
            self.text("Nenhuma interface passa pelo filtro escolhido no alto da página.", &gfx.left, left, y, right, y + 18.0, TEXT_DIM);
            y += 24.0;
        }
        if !adapters.is_empty() {
            let hint = "Resumo de cada interface. Para as estatísticas completas (octetos, pacotes unicast, fila de saída, status…), clique no nome da interface no alto da página.";
            self.text(hint, &gfx.left, left, y, right, y + 18.0, TEXT_DIM);
            y += 26.0;
        }
        // Um bloco por adaptador: gráfico à esquerda, números à direita. As
        // estatísticas completas aparecem escolhendo a interface lá no alto.
        const ROW: f32 = 17.0;
        const ROWS: usize = 7;
        let block = ROWS as f32 * ROW;
        let graph_width = ((right - left) * 0.42).clamp(240.0, 560.0).min(right - left - AXIS);
        // Em janela estreita os números descem para baixo do gráfico.
        let beside = right - (left + graph_width + AXIS + 18.0) >= 420.0;
        for adapter in adapters {
            let title = format!("{} — {}", adapter.name, adapter.description);
            self.text(&title, &gfx.title, left, y, right - 230.0, y + TITLE, TEXT);
            let state = format!("{} · {}", adapter.kind, state_text(adapter));
            self.text(&state, &gfx.right, right - 230.0, y + 4.0, right, y + TITLE, if adapter.connected { TEXT } else { TEXT_DIM });
            y += TITLE;

            let g = Rect { left, top: y, right: left + graph_width, bottom: y + block };
            let series = if packets {
                [(&adapter.history_packets_down, BLUE), (&adapter.history_packets_up, GREEN)]
            } else {
                [(&adapter.history_down, BLUE), (&adapter.history_up, GREEN)]
            };
            self.net_graph(g, &series, view, false, None, adapter.speed as f64)?;
            // Legenda dentro do gráfico: azul recebe, verde envia.
            self.fill(Rect { left: g.left + 6.0, top: g.top + 6.0, right: g.left + 15.0, bottom: g.top + 15.0 }, rgb(BLUE, 1.0));
            self.text("recebido", &gfx.left, g.left + 19.0, g.top + 2.0, g.left + 90.0, g.top + 18.0, TEXT);
            self.fill(Rect { left: g.left + 84.0, top: g.top + 6.0, right: g.left + 93.0, bottom: g.top + 15.0 }, rgb(GREEN, 1.0));
            self.text("enviado", &gfx.left, g.left + 97.0, g.top + 2.0, g.left + 170.0, g.top + 18.0, TEXT);

            let pair = |a: u64, b: u64| format!("{} / {}", thousands(a), thousands(b));
            let rows: [(&str, String, &str, String); ROWS] = [
                ("Recebendo", traffic(adapter.down), "Enviando", traffic(adapter.up)),
                ("Pico recebido", traffic(adapter.peak_down), "Pico enviado", traffic(adapter.peak_up)),
                ("Recebido na sessão", bytes(adapter.session_received as f64), "Enviado na sessão", bytes(adapter.session_sent as f64)),
                ("Total recebido", bytes(adapter.received as f64), "Total enviado", bytes(adapter.sent as f64)),
                ("Pacotes (rec. / env.)", pair(adapter.packets.0, adapter.packets.1), "Erros (rec. / env.)", pair(adapter.errors.0, adapter.errors.1)),
                ("Descartados (rec. / env.)", pair(adapter.discards.0, adapter.discards.1), "Endereço físico (MAC)", adapter.mac.clone()),
                ("DHCP", if adapter.addresses.dhcp { "Sim" } else { "Não" }.to_string(), "Gateway", list(&adapter.addresses.gateways)),
            ];
            let (x0, top) = if beside { (g.right + AXIS + 18.0, g.top) } else { (left, g.bottom + 8.0) };
            let column = (right - x0) / 2.0;
            let label_width = (column * 0.48).min(165.0);
            for (i, (label_a, value_a, label_b, value_b)) in rows.iter().enumerate() {
                let line = top + i as f32 * ROW;
                for (slot, (label, value)) in [(label_a, value_a), (label_b, value_b)].into_iter().enumerate() {
                    let x = x0 + slot as f32 * column;
                    self.text(label, &gfx.left, x, line, x + label_width, line + ROW, TEXT_DIM);
                    self.text(value, &gfx.left, x + label_width, line, x + column - 8.0, line + ROW, TEXT);
                }
            }
            y = if beside { g.bottom + 8.0 } else { top + block + 6.0 };
            // Endereços na largura inteira: os IPv6 são compridos.
            for (label, values) in [("IPv4", &adapter.addresses.ipv4), ("IPv6", &adapter.addresses.ipv6), ("DNS", &adapter.addresses.dns)] {
                if values.is_empty() {
                    continue;
                }
                self.text(label, &gfx.left, left, y, left + 44.0, y + ROW, TEXT_DIM);
                self.text(&values.join("   ·   "), &gfx.left, left + 44.0, y, right, y + ROW, TEXT);
                y += ROW;
            }
            y += 16.0;
        }
        Ok(y + 4.0)
    }

    /// Uma interface só: os dados dela, e recebimento e envio lado a lado,
    /// cada um com o seu gráfico e as suas estatísticas.
    fn network_interface(&mut self, m: &Metrics, a: &crate::netinfo::Adapter, view: &NetView, left: f32, right: f32, top: f32) -> Result<f32> {
        let gfx = self.gfx;
        let mut y = top;
        self.text(&format!("{} — {}", a.name, a.description), &gfx.title, left, y, right - 230.0, y + TITLE, TEXT);
        let state = format!("{} · {}", a.kind, state_text(a));
        self.text(&state, &gfx.right, right - 230.0, y + 4.0, right, y + TITLE, if a.connected { TEXT } else { TEXT_DIM });
        y += TITLE;

        // --- Dados da interface -------------------------------------------------
        let speed = match a.link {
            (0, 0) => "—".to_string(),
            (tx, rx) if tx == rx => link_speed(tx),
            (tx, rx) => format!("{} (envio) / {} (recebimento)", link_speed(tx), link_speed(rx)),
        };
        let admin = match a.admin {
            1 => "Ativo",
            2 => "Inativo",
            3 => "Em teste",
            _ => "Desconhecido",
        };
        let oper = match a.oper {
            1 => "Ativo (operacional)",
            2 => "Inativo",
            3 => "Em teste",
            5 => "Dormente (aguardando)",
            6 => "Ausente (falta o dispositivo)",
            7 => "Inativo (camada inferior parada)",
            _ => "Desconhecido",
        };
        let media = match a.media {
            1 => "Conectada",
            2 => "Desconectada",
            _ => "Desconhecido",
        };
        // Centésimos de segundo desde a partida do sistema → data e hora.
        let watched = a.since.elapsed().as_secs();
        let watched_text = format!("{:02}:{:02}:{:02}", watched / 3600, watched / 60 % 60, watched % 60);
        let changed = if a.last_change != 0 && m.now != 0 {
            let boot = m.now - m.tick as i64 * 10_000;
            crate::process::local_time(boot + a.last_change as i64 * 100_000)
        } else if let Some(at) = a.oper_changed {
            crate::process::local_time(at)
        } else {
            // O Windows atual não guarda essa data; vale o que o programa viu.
            format!("Nenhuma desde que o programa acompanha (há {watched_text})")
        };
        let info: Vec<(&str, String)> = vec![
            ("Nome da interface", a.name.clone()),
            ("Descrição", a.description.clone()),
            ("Índice", a.index.to_string()),
            ("Tipo", format!("{} (tipo {})", a.kind, a.kind_code)),
            ("Unidade máxima de transmissão (MTU)", format!("{} bytes", thousands(a.mtu as u64))),
            ("Velocidade", speed),
            ("Endereço físico (MAC)", if a.mac.is_empty() { "—".to_string() } else { a.mac.clone() }),
            ("Status administrativo", admin.to_string()),
            ("Status operacional", oper.to_string()),
            ("Última mudança do status operacional", changed),
            ("Estado da mídia", media.to_string()),
            ("Tamanho da fila de saída", format!("{} pacotes", thousands(a.out_queue))),
            ("Placa física", if a.hardware { "Sim" } else { "Não (virtual)" }.to_string()),
            ("DHCP", if a.addresses.dhcp { "Sim" } else { "Não" }.to_string()),
            ("Gateway", list(&a.addresses.gateways)),
            ("Endereços IPv4", list(&a.addresses.ipv4)),
            ("Endereços IPv6", list(&a.addresses.ipv6)),
            ("Servidores DNS", list(&a.addresses.dns)),
            ("Identificador (GUID)", a.guid.clone()),
            ("Acompanhada pelo Explore your System há", watched_text),
        ];
        self.text("Interface", &gfx.title, left, y, right, y + TITLE, TEXT);
        y += TITLE;
        let two = right - left >= 900.0;
        if two {
            let half = info.len().div_ceil(2);
            let middle = left + (right - left) / 2.0;
            let end = self.pairs(&info[..half], left, middle - 12.0, y, 250.0);
            self.pairs(&info[half..], middle + 12.0, right, y, 250.0);
            y = end;
        } else {
            y = self.pairs(&info, left, right, y, 250.0);
        }
        y += 14.0;

        // --- Recebimento e envio --------------------------------------------------
        let packets = view.unit == 2;
        let side = right - left >= 760.0;
        let gap = 24.0;
        let column = if side { ((right - left - gap) / 2.0).floor() } else { right - left };
        let seconds = a.since.elapsed().as_secs_f64().max(1.0);
        // As duas unidades, a escolhida nas Opções primeiro.
        let both = |rate: f64| {
            let (b, bits) = (format!("{}/s", bytes(rate)), bit_rate(rate * 8.0));
            if net_bits() { format!("{bits}   ({b})") } else { format!("{b}   ({bits})") }
        };
        let count = |n: u64| thousands(n);
        let amount = |n: u64| format!("{}   ({})", thousands(n), bytes(n as f64));
        let mut bottom = y;
        for (i, incoming) in [true, false].into_iter().enumerate() {
            let x = if side { left + i as f32 * (column + gap) } else { left };
            let mut yy = if side { y } else { bottom };
            let (title, color, c, rate, peak, session, packet_rate, packet_peak, history) = if incoming {
                let history = if packets { &a.history_packets_down } else { &a.history_down };
                ("Recebimento", BLUE, a.incoming, a.down, a.peak_down, a.session_received, a.packets_down, a.peak_packets.0, history)
            } else {
                let history = if packets { &a.history_packets_up } else { &a.history_up };
                ("Envio", GREEN, a.outgoing, a.up, a.peak_up, a.session_sent, a.packets_up, a.peak_packets.1, history)
            };
            self.text(title, &gfx.title, x, yy, x + column, yy + TITLE, TEXT);
            yy += TITLE;
            let g = Rect { left: x, top: yy, right: x + column - AXIS, bottom: yy + 130.0 };
            self.net_graph(g, &[(history, color)], view, true, None, a.speed as f64)?;
            let current = if packets { packet_rate } else { rate };
            let label = format!("Agora: {}   ·   Pico no período: {}", net_now(view.measure(), current, a.speed as f64), net_now(view.measure(), history.max() as f64, a.speed as f64));
            self.text(&label, &gfx.left, g.left + 6.0, g.top + 2.0, g.right, g.top + 18.0, TEXT);
            yy = g.bottom + 24.0;
            let (verb, last) = if incoming {
                ("recebidos", ("Pacotes de protocolo desconhecido", count(c.unknown_protocols)))
            } else {
                ("enviados", ("Tamanho da fila de saída", format!("{} pacotes", count(a.out_queue))))
            };
            let octets = format!("Octetos (bytes) {verb}");
            let rows: Vec<(&str, String)> = vec![
                ("Taxa agora", both(rate)),
                ("Pico desde que o programa acompanha", both(peak)),
                ("Média desde que o programa acompanha", both(session as f64 / seconds)),
                ("Pacotes por segundo", count(packet_rate.round() as u64)),
                ("Pico de pacotes por segundo", count(packet_peak.round() as u64)),
                (&octets, amount(c.octets)),
                ("Octetos desde que o programa acompanha", amount(session)),
                ("Pacotes unicast", count(c.unicast_packets)),
                ("Pacotes não unicast (difusão e multidifusão)", count(c.other_packets)),
                ("Pacotes descartados", count(c.discards)),
                ("Pacotes com erro", count(c.errors)),
                last,
                ("Octetos unicast", amount(c.unicast_octets)),
                ("Octetos de multidifusão (multicast)", amount(c.multicast_octets)),
                ("Octetos de difusão (broadcast)", amount(c.broadcast_octets)),
            ];
            yy = self.pairs(&rows, x, x + column, yy, 280.0);
            bottom = bottom.max(yy + 12.0);
        }
        Ok(self.network_card(&a.guid, m.tick, left, right, bottom + 4.0))
    }

    /// Os dados da placa em si (driver, enlace negociado, contadores e
    /// configurações do driver), como o `ethtool` do Linux mostra.
    fn network_card(&mut self, guid: &str, tick: u64, left: f32, right: f32, top: f32) -> f32 {
        const ROW: f32 = 17.0;
        let gfx = self.gfx;
        let nic = crate::nic::cached(guid, tick);
        let two = right - left >= 900.0;
        let middle = left + (right - left) / 2.0;
        let mut y = top;
        for block in &nic.blocks {
            self.text(block.title, &gfx.title, left, y, right, y + TITLE, TEXT);
            y += TITLE;
            let rows: Vec<(&str, String)> = block.rows.iter().map(|(label, value)| (label.as_str(), value.clone())).collect();
            if two {
                let half = rows.len().div_ceil(2);
                let end = self.pairs(&rows[..half], left, middle - 12.0, y, 280.0);
                self.pairs(&rows[half..], middle + 12.0, right, y, 280.0);
                y = end;
            } else {
                y = self.pairs(&rows, left, right, y, 280.0);
            }
            // A observação não quebra sozinha: vai em linhas do tamanho da página.
            let fit = (((right - left) / 6.3) as usize).max(40);
            let mut line = String::new();
            for word in block.note.split(' ').filter(|word| !word.is_empty()) {
                if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > fit {
                    self.text(&line, &gfx.left, left, y + 2.0, right, y + 2.0 + ROW, TEXT_DIM);
                    y += ROW;
                    line.clear();
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
            if !line.is_empty() {
                self.text(&line, &gfx.left, left, y + 2.0, right, y + 2.0 + ROW, TEXT_DIM);
                y += ROW + 2.0;
            }
            y += 14.0;
        }
        y
    }

    /// As estatísticas de IP, TCP e UDP, em IPv4 e IPv6.
    fn network_protocols(&mut self, m: &Metrics, left: f32, right: f32, top: f32) -> f32 {
        const ROW: f32 = 17.0;
        let gfx = self.gfx;
        let groups = &m.net.protocols;
        if groups.is_empty() {
            self.text("Lendo as estatísticas de protocolo…", &gfx.left, left, top, right, top + ROW, TEXT_DIM);
            return top + ROW + 8.0;
        }
        self.text("Contadores do Windows desde a partida do sistema.", &gfx.left, left, top, right, top + ROW, TEXT_DIM);
        let top = top + ROW + 6.0;
        let side = right - left >= 760.0;
        let gap = 32.0;
        let column = if side { ((right - left - gap) / 2.0).floor() } else { right - left };
        let number = (column * 0.22).clamp(90.0, 150.0);
        // De dois em dois, lado a lado: `line` é o alto da linha de grupos atual.
        let mut line = top;
        let mut next = top;
        for (i, (title, rows)) in groups.iter().enumerate() {
            if !side || i % 2 == 0 {
                line = next;
            }
            let x = if side { left + (i % 2) as f32 * (column + gap) } else { left };
            let mut yy = line;
            self.text(title, &gfx.title, x, yy, x + column - 2.0 * number, yy + TITLE, TEXT);
            self.text("IPv4", &gfx.right, x + column - 2.0 * number, yy + 6.0, x + column - number, yy + TITLE, TEXT_DIM);
            self.text("IPv6", &gfx.right, x + column - number, yy + 6.0, x + column, yy + TITLE, TEXT_DIM);
            yy += TITLE;
            self.fill(Rect { left: x, top: yy, right: x + column, bottom: yy + 1.0 }, GRID);
            yy += 3.0;
            for (label, v4, v6) in rows {
                self.text(label, &gfx.left, x, yy, x + column - 2.0 * number, yy + ROW, TEXT);
                self.text(&thousands(*v4), &gfx.right, x + column - 2.0 * number, yy, x + column - number, yy + ROW, TEXT);
                self.text(&thousands(*v6), &gfx.right, x + column - number, yy, x + column, yy + ROW, TEXT);
                yy += ROW;
            }
            next = next.max(yy + 16.0);
        }
        next + 4.0
    }

    /// Os processos que mais usam a rede agora (medição por processo ligada).
    /// Devolve onde o bloco terminou.
    fn network_processes(&mut self, m: &Metrics, left: f32, right: f32, top: f32) -> f32 {
        const ROW: f32 = 17.0;
        const SHOWN: usize = 8;
        let gfx = self.gfx;
        let mut y = top;
        self.text("Rede por processo", &gfx.title, left, y, right - 260.0, y + TITLE, TEXT);
        let state = format!("{} eventos lidos", thousands(crate::etwnet::events()));
        self.text(&state, &gfx.right, right - 260.0, y + 4.0, right, y + TITLE, TEXT_DIM);
        y += TITLE;

        // Quem está trafegando agora vem primeiro; depois, quem mais trafegou.
        let mut procs: Vec<&Proc> = m.procs.values().filter(|p| p.net_total != [0, 0]).collect();
        procs.sort_by(|a, b| {
            (b.net[0] + b.net[1]).total_cmp(&(a.net[0] + a.net[1])).then_with(|| (b.net_total[0] + b.net_total[1]).cmp(&(a.net_total[0] + a.net_total[1])))
        });
        // Colunas: nome, PID e quatro números alinhados à direita.
        let number = ((right - left) * 0.13).clamp(84.0, 150.0);
        let numbers = right - 4.0 * number;
        let pid = numbers - 70.0;
        let heads = ["Recebendo", "Enviando", "Recebido", "Enviado"];
        self.text("Processo", &gfx.left, left, y, pid, y + ROW, TEXT_DIM);
        self.text("PID", &gfx.right, pid, y, numbers - 10.0, y + ROW, TEXT_DIM);
        for (i, head) in heads.iter().enumerate() {
            self.text(head, &gfx.right, numbers + i as f32 * number, y, numbers + (i + 1) as f32 * number, y + ROW, TEXT_DIM);
        }
        y += ROW;
        self.fill(Rect { left, top: y, right, bottom: y + 1.0 }, GRID);
        y += 2.0;
        if procs.is_empty() {
            self.text("Nenhum processo trafegou desde que a medição foi ligada.", &gfx.left, left, y, right, y + ROW, TEXT_DIM);
            y += ROW;
        }
        for p in procs.iter().take(SHOWN) {
            self.text(&p.name, &gfx.left, left, y, pid, y + ROW, TEXT);
            self.text(&p.pid.to_string(), &gfx.right, pid, y, numbers - 10.0, y + ROW, TEXT);
            let cells = [
                traffic(p.net[0] as f64),
                traffic(p.net[1] as f64),
                bytes(p.net_total[0] as f64),
                bytes(p.net_total[1] as f64),
            ];
            for (i, cell) in cells.iter().enumerate() {
                self.text(cell, &gfx.right, numbers + i as f32 * number, y, numbers + (i + 1) as f32 * number, y + ROW, TEXT);
            }
            y += ROW;
        }
        if procs.len() > SHOWN {
            let more = format!("… e mais {} (veja as colunas de rede na página Processos)", procs.len() - SHOWN);
            self.text(&more, &gfx.left, left, y, right, y + ROW, TEXT_DIM);
            y += ROW;
        }
        y + 4.0
    }

    /// Um gráfico montado pelo usuário: as séries de mesma unidade dividem uma
    /// escala (a do eixo é a da primeira série), e a legenda traz o valor
    /// atual de cada uma.
    /// A faixa de uma placa de vídeo: o uso de cada tipo de motor, a memória
    /// dedicada e a compartilhada e, se o driver informa, a temperatura.
    fn gpu_band(&mut self, m: &Metrics, adapter: &crate::gpu::GpuLive, left: f32, right: f32, y: f32, height: f32) -> Result<()> {
        let gfx = self.gfx;
        let sensors = adapter.temperature_hist.max() > 0.0;
        // Uso, memória e temperatura: 45, 30 e 25 % da largura; sem sensores,
        // uso e memória meio a meio.
        let shares: &[f32] = if sensors { &[0.45, 0.30, 0.25] } else { &[0.5, 0.5] };
        let usable = right - left - GAP * (shares.len() - 1) as f32;
        let usage_end = left + usable * shares[0];
        let other = usable * shares[1];

        // --- Uso: o total preenchido e um traço por tipo de motor ---
        self.text(&format!("GPU — {}", adapter.name), &gfx.title, left, y, usage_end, y + TITLE, TEXT);
        let g = Rect { left, top: y + TITLE, right: usage_end - AXIS, bottom: y + TITLE + height };
        let peak = adapter.engines.iter().map(|e| e.hist.max()).fold(adapter.usage_hist.max(), f32::max);
        let scale = percent_scale(peak);
        self.time_grid(g, false);
        self.series(adapter.usage_hist.iter(), HISTORY, scale, g, BLUE, true)?;
        let mut entries = vec![(BLUE, format!("Total: {:.0} %", adapter.usage))];
        // Um traço por tipo só quando há mais de um (senão repetiria o total).
        if adapter.engines.len() > 1 {
            for (i, engine) in adapter.engines.iter().enumerate() {
                let color = PALETTE[(i + 1) % PALETTE.len()];
                self.series(engine.hist.iter(), HISTORY, scale, g, color, false)?;
                entries.push((color, format!("{}: {:.0} %", engine.name, engine.usage)));
            }
        }
        self.frame(g);
        self.axis(g, |f| format!("{:.0} %", scale * f));
        // Quem mais usa a placa (dos contadores do Windows, lidos com a página
        // aberta), na base; a legenda não desce até ela.
        let top = m.gpu_processes.iter().filter(|p| p.luid == adapter.luid && crate::gpu::usage_text(p.percent).is_some()).max_by(|a, b| a.percent.total_cmp(&b.percent));
        let mut legend_bottom = g.bottom;
        if let Some(top) = top
            && g.bottom - g.top >= 50.0
        {
            let name = m.procs.get(&top.pid).map_or_else(|| format!("PID {}", top.pid), |p| p.name.clone());
            let label = format!("Maior consumo: {name} ({} %)", crate::gpu::usage_text(top.percent).unwrap_or_default());
            self.text(&label, &gfx.left, g.left + 6.0, g.bottom - 17.0, g.right - 4.0, g.bottom - 2.0, TEXT_DIM);
            legend_bottom = g.bottom - 18.0;
        }
        self.legend_grid(Rect { bottom: legend_bottom, ..g }, &entries);

        // --- Memória: dedicada e compartilhada, em % dos limites ---
        let x = usage_end + GAP;
        let end = x + other;
        self.text("Memória da GPU", &gfx.title, x, y, end, y + TITLE, TEXT);
        let g = Rect { left: x, top: y + TITLE, right: end - AXIS, bottom: y + TITLE + height };
        self.time_grid(g, false);
        self.series(adapter.dedicated_hist.iter(), HISTORY, 100.0, g, BLUE, !adapter.integrated)?;
        self.series(adapter.shared_hist.iter(), HISTORY, 100.0, g, OLIVE, adapter.integrated)?;
        self.frame(g);
        self.axis(g, |f| format!("{:.0} %", 100.0 * f));
        let amount = |used: u64, limit: u64| if limit > 0 { format!("{} / {}", bytes(used as f64), bytes(limit as f64)) } else { bytes(used as f64) };
        let entries = [
            (BLUE, format!("Dedicada: {}", amount(adapter.dedicated, adapter.dedicated_limit))),
            (OLIVE, format!("Compartilhada: {}", amount(adapter.shared, adapter.shared_limit))),
        ];
        self.legend_rows(g, &entries);

        // --- Temperatura, ventoinha e consumo ---
        if sensors {
            let x = end + GAP;
            self.text("Temperatura", &gfx.title, x, y, right, y + TITLE, TEXT);
            let g = Rect { left: x, top: y + TITLE, right: right - AXIS, bottom: y + TITLE + height };
            // De 0 a 100 °C; passa disso só se a placa passar.
            let scale = (adapter.temperature_hist.max() * 1.1).max(100.0);
            self.time_grid(g, false);
            self.series(adapter.temperature_hist.iter(), HISTORY, scale, g, 0xC0392B, true)?;
            self.frame(g);
            self.axis(g, |f| format!("{:.0} °C", scale * f));
            let mut entries = vec![(0xC0392B, if adapter.asleep { "em repouso".to_string() } else { format!("{:.0} °C", adapter.temperature) })];
            if adapter.fan > 0 {
                entries.push((0x5D6D7E, format!("Ventoinha: {} RPM", thousands(adapter.fan as u64))));
            }
            if adapter.power > 0.0 {
                entries.push((0x5D6D7E, format!("Consumo: {:.0} % do limite", adapter.power)));
            }
            if let Some(sensors) = adapter.vendor.as_ref().filter(|_| !adapter.asleep) {
                if let Some(watts) = sensors.power {
                    entries.push((0x5D6D7E, format!("Consumo: {watts:.0} W")));
                }
                if let Some(clock) = sensors.core_clock {
                    entries.push((0x5D6D7E, format!("Núcleo: {clock:.0} MHz")));
                }
            }
            self.legend_rows(g, &entries);
        }
        Ok(())
    }

    /// Um gráfico com uma linha por dispositivo e, na legenda, o valor de agora.
    /// `area` inclui o título e a régua.
    fn tracks(&mut self, title: &str, tracks: &[crate::sensors::Track], unit: Unit, area: Rect) -> Result<()> {
        let gfx = self.gfx;
        self.text(title, &gfx.title, area.left, area.top, area.right, area.top + TITLE, TEXT);
        let g = Rect { left: area.left, top: area.top + TITLE, right: area.right - AXIS, bottom: area.bottom };
        let peak = tracks.iter().map(|track| track.hist.max()).fold(0.0, f32::max);
        let scale = if unit == Unit::Percent { 100.0 } else if unit == Unit::Celsius { (peak * 1.1).max(100.0) } else { (peak * 1.1).max(10.0) };
        self.time_grid(g, false);
        let mut entries = Vec::with_capacity(tracks.len());
        for (i, track) in tracks.iter().enumerate() {
            let color = PALETTE[i % PALETTE.len()];
            // Dispositivos lado a lado são sempre linhas; um só segue o tipo escolhido.
            self.series(track.hist.iter(), HISTORY, scale, g, color, tracks.len() == 1)?;
            entries.push((color, format!("{}: {}", track.name, track.now.map_or_else(|| "—".to_string(), |now| unit_text(unit, now)))));
        }
        self.frame(g);
        self.axis(g, |f| unit_text(unit, scale * f));
        self.legend_rows(g, &entries);
        Ok(())
    }

    /// Legenda em colunas no alto do gráfico (quadradinho e texto), como a
    /// dos gráficos personalizados; o que não cabe na altura fica de fora.
    fn legend_grid(&mut self, g: Rect, entries: &[(u32, String)]) {
        let gfx = self.gfx;
        let columns = (((g.right - g.left) / 150.0).floor() as usize).max(1);
        let column = (g.right - g.left - 8.0) / columns as f32;
        for (slot, (color, label)) in entries.iter().enumerate() {
            let (left, top) = (g.left + 6.0 + (slot % columns) as f32 * column, g.top + 3.0 + (slot / columns) as f32 * 14.0);
            if top + 14.0 >= g.bottom {
                break;
            }
            self.fill(Rect { left, top: top + 3.0, right: left + 9.0, bottom: top + 12.0 }, rgb(*color, 1.0));
            self.text(label, &gfx.left, left + 14.0, top, left + column - 6.0, top + 15.0, TEXT);
        }
    }

    /// Legenda com uma entrada por linha (para gráficos estreitos).
    fn legend_rows(&mut self, g: Rect, entries: &[(u32, String)]) {
        let gfx = self.gfx;
        for (slot, (color, label)) in entries.iter().enumerate() {
            let (left, top) = (g.left + 6.0, g.top + 3.0 + slot as f32 * 14.0);
            if top + 14.0 >= g.bottom {
                break;
            }
            self.fill(Rect { left, top: top + 3.0, right: left + 9.0, bottom: top + 12.0 }, rgb(*color, 1.0));
            self.text(label, &gfx.left, left + 14.0, top, g.right - 4.0, top + 15.0, TEXT);
        }
    }

    fn custom(&mut self, m: &Metrics, graph: &Graph, g: Rect) -> Result<()> {
        let gfx = self.gfx;
        self.time_grid(g, false); // só as linhas dos minutos: as horas estão no gráfico de CPU
        let mut first_scale = None;
        // Uma série sem histórico (dispositivo ausente) continua na legenda.
        let empty = History::new();
        self.style = graph.style;
        for (slot, id) in graph.series.iter().enumerate() {
            let history = series_history(m, id);
            let present = history.is_some();
            let history = history.unwrap_or(&empty);
            let unit = series_unit(id);
            // O pico entre todas as séries desta unidade, para que duas
            // porcentagens (ou duas taxas) fiquem comparáveis no mesmo gráfico.
            let peak = graph
                .series
                .iter()
                .filter(|other| series_unit(other) == unit)
                .filter_map(|other| series_history(m, other))
                .map(History::max)
                .fold(0.0, f32::max);
            let scale = match unit {
                Unit::Percent => percent_scale(peak),
                Unit::Bytes => peak.max(1024.0),
                Unit::Celsius => (peak * 1.1).max(100.0),
                Unit::Volts | Unit::Amps | Unit::Of(_) => (peak * 1.1).max(1.0),
                _ => (peak * 1.1).max(10.0),
            };
            let color = PALETTE[slot % PALETTE.len()];
            self.series(history.iter(), HISTORY, scale, g, color, slot == 0)?;
            first_scale.get_or_insert((unit, scale));

            // Legenda: quadradinho, nome e valor atual, em colunas.
            let columns = (((g.right - g.left) / 170.0).floor() as usize).max(1);
            let column = (g.right - g.left - 8.0) / columns as f32;
            let (left, top) = (g.left + 6.0 + (slot % columns) as f32 * column, g.top + 3.0 + (slot / columns) as f32 * 14.0);
            if top + 14.0 < g.bottom {
                let current = history.tail(1).next().unwrap_or(0.0);
                self.fill(Rect { left, top: top + 3.0, right: left + 9.0, bottom: top + 12.0 }, rgb(color, 1.0));
                let now = if !present || current.is_nan() { "—".to_string() } else { unit_text(unit, current) };
                let label = format!("{}: {now}", series_label(m, id));
                self.text(&label, &gfx.left, left + 14.0, top, left + column - 6.0, top + 15.0, TEXT);
            }
        }
        self.frame(g);
        match first_scale {
            Some((unit, scale)) => self.axis(g, |f| unit_text(unit, scale * f)),
            None => self.text("Botão direito para escolher as séries", &gfx.left, g.left + 8.0, g.top + 4.0, g.right, g.top + 20.0, TEXT_DIM),
        }
        Ok(())
    }

    fn fill(&self, r: Rect, color: D2D1_COLOR_F) {
        unsafe {
            self.target.brush.SetColor(&color);
            self.target.rt.FillRectangle(&D2D_RECT_F { left: r.left, top: r.top, right: r.right, bottom: r.bottom }, &self.target.brush);
        }
    }

    /// Moldura de 1 px em volta do gráfico.
    fn frame(&self, r: Rect) {
        let inset = D2D_RECT_F { left: r.left + 0.5, top: r.top + 0.5, right: r.right - 0.5, bottom: r.bottom - 0.5 };
        unsafe {
            self.target.brush.SetColor(&rgb(BLUE, 1.0));
            self.target.rt.DrawRectangle(&inset, &self.target.brush, 1.0, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, s: &str, format: &IDWriteTextFormat, left: f32, top: f32, right: f32, bottom: f32, color: D2D1_COLOR_F) {
        self.scratch.clear();
        self.scratch.extend(crate::lang::tr(s).encode_utf16());
        let rect = D2D_RECT_F { left, top, right, bottom };
        unsafe {
            self.target.brush.SetColor(&color);
            crate::canvas::draw_text(&self.target.rt, self.scratch, format, &rect, &self.target.brush);
        }
    }

    /// Rótulos de escala à direita do gráfico; `label` recebe a fração (1 no
    /// topo, 0 na base). São cinco, ou três quando o gráfico é baixo demais
    /// para caberem sem encostar um no outro.
    fn axis(&mut self, g: Rect, label: impl Fn(f32) -> String) {
        let gfx = self.gfx;
        let stride = if g.bottom - g.top < 70.0 { 2 } else { 1 };
        for step in (0..5).step_by(stride) {
            let fraction = 1.0 - step as f32 / 4.0;
            let y = g.top + (g.bottom - g.top) * step as f32 / 4.0;
            // O primeiro e o último ficam por dentro da altura do gráfico.
            let top = (y - 7.0).clamp(g.top - 2.0, g.bottom - 13.0);
            self.text(&label(fraction), &gfx.left, g.right + 6.0, top, g.right + AXIS, top + 14.0, TEXT_DIM);
        }
    }

    /// Linhas verticais e rótulos HH:MM a cada minuto cheio, sob o gráfico de dez minutos.
    fn time_grid(&mut self, g: Rect, labels: bool) {
        let gfx = self.gfx;
        let now = unsafe { GetLocalTime() };
        // Largura de um segundo: o gráfico guarda `HISTORY` leituras, uma a cada `interval()`.
        let dx = (g.right - g.left) / (HISTORY - 1) as f32 / interval();
        let minute_of_day = now.wHour as i32 * 60 + now.wMinute as i32;
        // Rótulos a cada tantos minutos, para não encavalarem.
        let every = (52.0 / (60.0 * dx)).ceil().max(1.0) as i32;
        for k in 0.. {
            // A leitura mais nova tem idade 0; os minutos cheios ficam `wSecond` segundos atrás.
            let age = (now.wSecond as usize + 60 * k) as f32;
            if age >= (HISTORY - 1) as f32 * interval() {
                break;
            }
            let x = (g.right - age * dx).round();
            self.fill(Rect { left: x, top: g.top, right: x + 1.0, bottom: g.bottom }, GRID);
            let t = (minute_of_day - k as i32).rem_euclid(1440);
            if labels && t % every == 0 && x - 20.0 >= g.left && x + 20.0 <= g.right {
                self.text(&format!("{:02}:{:02}", t / 60, t % 60), &gfx.center, x - 24.0, g.bottom + 2.0, x + 24.0, g.bottom + 17.0, TEXT_DIM);
            }
        }
    }

    /// Entrada de legenda no alto do gráfico: quadradinho, rótulo e uma linha
    /// de detalhe. As duas entradas ficam lado a lado, meia largura cada.
    fn legend(&mut self, g: Rect, slot: usize, color: u32, label: &str, detail: Option<String>) {
        let gfx = self.gfx;
        let column = (g.right - g.left) / 2.0;
        let (left, top) = (g.left + 6.0 + slot as f32 * column, g.top + 3.0);
        let right = (left + column - 10.0).min(g.right);
        self.fill(Rect { left, top: top + 3.0, right: left + 9.0, bottom: top + 12.0 }, rgb(color, 1.0));
        self.text(label, &gfx.left, left + 14.0, top, right, top + 15.0, TEXT);
        if let Some(detail) = detail {
            self.text(&detail, &gfx.left, left + 14.0, top + 13.0, right, top + 28.0, TEXT_DIM);
        }
    }

    /// Uma curva com `count` amostras ocupando toda a largura de `g`.
    #[allow(clippy::too_many_arguments)]
    /// `filled` marca a série principal do gráfico: é nela que o tipo escolhido
    /// (área, linha ou barras) aparece; as outras são sempre linhas.
    fn series(&mut self, values: impl Iterator<Item = f32>, count: usize, max: f32, g: Rect, color: u32, filled: bool) -> Result<()> {
        if self.style == 2 && filled {
            self.bars(values.map(|v| if max > 0.0 { v / max } else { 0.0 }), count, g, color, 0.55);
            return Ok(());
        }
        let filled = filled && self.style == 0;
        let (left, right, bottom) = (g.left + 1.0, g.right - 1.0, g.bottom - 1.0);
        let usable = bottom - g.top - 2.0;
        let dx = (right - left) / (count.max(2) - 1) as f32;
        self.points.clear();
        // Nada do traço sai da moldura, nem a ponta das linhas.
        let clip = D2D_RECT_F { left: g.left, top: g.top, right: g.right, bottom: g.bottom };
        unsafe { self.target.rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED) };
        let mut result = Ok(());
        for (i, v) in values.enumerate() {
            // Sem leitura (NaN): o traço para aqui e recomeça na próxima.
            if v.is_nan() {
                result = result.and(self.stroke(bottom, color, filled));
                self.points.clear();
                continue;
            }
            let t = if max > 0.0 { (v / max).clamp(0.0, 1.0) } else { 0.0 };
            self.points.push(Vector2::new(left + i as f32 * dx, bottom - 0.5 - t * usable));
        }
        result = result.and(self.stroke(bottom, color, filled));
        unsafe { self.target.rt.PopAxisAlignedClip() };
        result
    }

    /// Desenha o trecho juntado em `points`, com a área até `bottom` se `filled`.
    fn stroke(&self, bottom: f32, color: u32, filled: bool) -> Result<()> {
        let [first, .., last] = self.points[..] else {
            return Ok(());
        };
        let (rt, brush) = (&self.target.rt, &self.target.brush);
        unsafe {
            if filled {
                let area = self.gfx.d2d.CreatePathGeometry()?;
                let sink = area.Open()?;
                sink.BeginFigure(Vector2::new(first.x, bottom), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLines(self.points);
                sink.AddLine(Vector2::new(last.x, bottom));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                sink.Close()?;
                brush.SetColor(&rgb(color, 0.10));
                rt.FillGeometry(&area, brush, None);
            }

            let line = self.gfx.d2d.CreatePathGeometry()?;
            let sink = line.Open()?;
            sink.BeginFigure(first, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLines(&self.points[1..]);
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            brush.SetColor(&rgb(color, 1.0));
            rt.DrawGeometry(&line, brush, 1.0, None);
        }
        Ok(())
    }
}

/// O processo com o maior valor de `key`.
fn largest(m: &Metrics, key: impl Fn(&Proc) -> f32) -> Option<&Proc> {
    m.procs.values().max_by(|a, b| key(a).total_cmp(&key(b)))
}

/// Topo da escala para um gráfico percentual: o pico arredondado para cima a
/// um múltiplo de 4, para que os quatro intervalos deem rótulos inteiros.
fn percent_scale(peak: f32) -> f32 {
    ((peak / 4.0).ceil() * 4.0).clamp(4.0, 100.0)
}

// --- Formatação (pt-BR) -----------------------------------------------------

fn decimal(v: f64, places: usize) -> String {
    format!("{v:.places$}").replace('.', ",")
}

/// Três algarismos significativos: 7,75 MB · 67,7 MB · 135 MB.
fn significant(v: f64) -> String {
    if v >= 100.0 { format!("{v:.0}") } else if v >= 10.0 { decimal(v, 1) } else { decimal(v, 2) }
}

/// A velocidade de um enlace: "1 Gbps", "866,7 Mbps".
pub fn link_speed(bits: u64) -> String {
    let (value, unit) = if bits >= 1_000_000_000 { (bits as f64 / 1e9, "Gbps") } else if bits >= 1_000_000 { (bits as f64 / 1e6, "Mbps") } else { (bits as f64 / 1e3, "kbps") };
    if (value - value.round()).abs() < 0.05 { format!("{value:.0} {unit}") } else { format!("{value:.1} {unit}").replace('.', ",") }
}

/// Uma taxa em bits por segundo: "940 Mbps", "12,4 kbps".
pub fn bit_rate(bits: f64) -> String {
    let (value, unit) = if bits >= 1e9 {
        (bits / 1e9, "Gbps")
    } else if bits >= 1e6 {
        (bits / 1e6, "Mbps")
    } else if bits >= 1e3 {
        (bits / 1e3, "kbps")
    } else {
        (bits, "bps")
    };
    if value >= 100.0 || unit == "bps" { format!("{value:.0} {unit}") } else { format!("{value:.1} {unit}").replace('.', ",") }
}

// --- Unidade do tráfego de rede (opção global) ---------------------------------

/// A chave da opção: 1 = bits por segundo, 0 = bytes por segundo.
pub const NET_BITS_KEY: &str = "net.bits";

/// Tráfego de rede em bits por segundo (kbps, Mbps) em vez de bytes (KB/s, MB/s).
static NET_BITS: AtomicBool = AtomicBool::new(false);

pub fn net_bits() -> bool {
    NET_BITS.load(Atomic::Relaxed)
}

pub fn set_net_bits(on: bool) {
    NET_BITS.store(on, Atomic::Relaxed);
}

/// Uma taxa de rede (o valor vem em bytes por segundo) na unidade das
/// Opções: "1,25 MB/s" ou "10,5 Mbps". Toda exibição de tráfego passa por aqui.
pub fn traffic(bytes_per_second: f64) -> String {
    if net_bits() { bit_rate(bytes_per_second * 8.0) } else { format!("{}/s", bytes(bytes_per_second)) }
}

/// O mesmo, curto e de largura previsível para colunas de lista:
/// "1.234 K/s" ou "9.872 kbps".
pub fn traffic_column(bytes_per_second: f64) -> String {
    if net_bits() {
        format!("{} kbps", thousands((bytes_per_second * 8.0 / 1000.0).round() as u64))
    } else {
        format!("{} K/s", thousands((bytes_per_second / 1024.0).round() as u64))
    }
}

/// Uma taxa de rede na medida escolhida (0 bytes, 1 bits, 2 pacotes); o valor
/// vem em bytes (ou pacotes) por segundo.
fn net_rate(unit: usize, value: f64) -> String {
    match unit {
        1 => bit_rate(value * 8.0),
        // Percentual sem a velocidade da placa: fica a taxa.
        3 => traffic(value),
        2 => format!("{} pac/s", thousands(value.round() as u64)),
        _ => format!("{}/s", bytes(value)),
    }
}

/// Um percentual curto: "32 %", "4,5 %", "0,03 %".
pub fn percent_text(percent: f64) -> String {
    let text = if percent >= 10.0 || percent == 0.0 {
        format!("{percent:.0}")
    } else if percent >= 1.0 {
        format!("{percent:.1}")
    } else {
        format!("{percent:.2}")
    };
    format!("{} %", text.replace('.', ","))
}

/// A taxa na medida escolhida e, sabendo a velocidade da placa (em bits por
/// segundo), quanto dela está em uso: "100 MB/s (32 % da placa)".
fn net_now(unit: usize, value: f64, capacity: f64) -> String {
    if unit == 2 || capacity <= 0.0 {
        return net_rate(unit, value);
    }
    let percent = percent_text(value * 800.0 / capacity);
    if unit == 3 { format!("{percent} ({})", traffic(value)) } else { format!("{} ({percent} da placa)", net_rate(unit, value)) }
}

/// "Conectado · 2,5 Gbps", "Desconectado".
fn state_text(adapter: &crate::netinfo::Adapter) -> String {
    match (adapter.connected, adapter.speed) {
        (false, _) => "Desconectado".to_string(),
        (true, 0) => "Conectado".to_string(),
        (true, speed) => format!("Conectado · {}", link_speed(speed)),
    }
}

/// Uma lista de endereços numa linha ("—" se vazia).
fn list(values: &[String]) -> String {
    if values.is_empty() { "—".to_string() } else { values.join(", ") }
}

pub fn bytes(b: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if b >= GB {
        format!("{} GB", significant(b / GB))
    } else if b >= MB {
        format!("{} MB", significant(b / MB))
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{b:.0} B")
    }
}

fn megabytes(b: u64) -> String {
    format!("{} MB", thousands(b / (1024 * 1024)))
}

/// Separador de milhar pt-BR: 1160108 → "1.160.108".
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
            }
            with_app(|app| {
                if let Some(window) = app.window.as_mut() {
                    window.perf.paint(&app.metrics);
                }
            });
            LRESULT(0)
        }
        // O conteúdo inteiro é pintado pelo Direct2D; apagar antes só causaria flicker.
        WM_ERASEBKGND => LRESULT(1),
        WM_VSCROLL | WM_MOUSEWHEEL => {
            with_app(|app| {
                if let Some(window) = app.window.as_mut() {
                    window.perf.scroll_by(msg, wparam);
                }
            });
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            let mut at = POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 };
            if at.x == -1 && at.y == -1 {
                let mut area = RECT::default();
                let _ = unsafe { GetWindowRect(hwnd, &mut area) };
                at = POINT { x: area.left + 60, y: area.top + 60 };
            }
            on_menu(hwnd, at);
            LRESULT(0)
        }
        // Os comandos do menu, também aceitos como mensagem.
        WM_COMMAND if lparam.0 == 0 => {
            command(hwnd, wparam.0 & 0xFFFF);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toda_serie_tem_assunto() {
        // "Sistema" é de quem não é de mais ninguém: só as contagens.
        for def in &SERIES {
            assert_eq!(series_subject(def.key) == "Sistema", matches!(def.unit, Unit::Count), "{}", def.key);
        }
        for (family, measure, ..) in DEVICE_SERIES {
            assert_ne!(series_subject(&format!("{family}:{measure}:x:y")), "Sistema", "{family}");
        }
        let catalog = include_str!("../idiomas/en.po");
        for subject in SERIES_SUBJECTS {
            assert!(catalog.lines().any(|line| line == format!("msgid \"{subject}\"")), "{subject}");
        }
    }
}
