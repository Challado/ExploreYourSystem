//! Página de Performance: os gráficos do período escolhido, os números de agora e quem
//! mais consome.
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
    WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT, WNDCLASSEXW, WS_CHILD,
};
use windows::core::{PCWSTR, Result, w};
use windows::Win32::UI::Controls::{SetScrollInfo, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{GetScrollInfo, SB_VERT, SCROLLINFO, SIF_ALL, SIF_PAGE, SIF_POS, SIF_RANGE, WM_MOUSEWHEEL, WM_VSCROLL};
use windows_numerics::Vector2;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering as Atomic};

use crate::branch::submenu;
use crate::compat::GetDpiForWindow;
use crate::counters;
use crate::lang::localized;
use crate::metrics::{HISTORY, History, Metrics, PERIODS, Proc};
use crate::sensors::Kind;
use crate::settings::Store;
use crate::usage::Measure;
use crate::with_app;

mod numbers;
mod plot;

use plot::{Look, Probe};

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
    /// Onde cada gráfico ficou na última pintura, em DIPs, e o comando que o tira.
    places: Vec<Place>,
    /// O que a caixa de filtro diz (em minúsculas): só ficam os gráficos que falam disso.
    pub filter: String,
    /// As escolhas da página Rede: interface e forma dos gráficos.
    pub net: NetView,
    /// Os botões de escolha da página Rede (onde ficaram e o comando de cada um)
    /// e o nome e o tipo das interfaces, na ordem em que foram desenhadas.
    pub net_names: Vec<(String, usize)>,
    /// Rolagem vertical e altura do conteúdo na última pintura, em DIPs.
    pub scroll: f32,
    content: f32,
    /// O que a barra de rolagem mostra: conteúdo, página e posição, em pixels.
    bar: (i32, i32, i32),
    /// Onde está o mouse, em DIPs da janela, e se ele está sobre um gráfico.
    mouse: Option<(f32, f32)>,
    probing: bool,
    /// O que a ficha do computador diz do processador e da memória; chega depois de aberta.
    brief: Option<crate::hardware::Brief>,
}

/// Abaixo desta altura a página de Performance rola em vez de espremer os gráficos.
const MIN_PAGE: f32 = 540.0;

// Os gráficos da página Rede, em DIPs: a margem de cima, a altura dos dois
// grandes, o rodapé com as horas, a altura dos de cada interface e a largura a
// partir da qual ficam dois por linha.
const NET_TOP: f32 = 6.0;
const NET_GRAPH: f32 = 116.0;
const NET_FOOT: f32 = 26.0;
const NET_BLOCK: f32 = 78.0;
const NET_SIDE: f32 = 760.0;

/// Até quanto os gráficos encolhem numa área baixa, antes de a página rolar, e
/// até quanto crescem numa alta.
const NET_SHRINK: f32 = 0.45;
const NET_GROW: f32 = 4.0;
/// Sem gráfico nenhum para mostrar, a linha que diz por quê.
const NET_NOTICE: f32 = 40.0;

/// Os gráficos da Rede numa largura útil: a altura dos dois grandes, a dos de cada
/// placa e a do conteúdo. `view` é a altura que há para eles (`None`: a de sempre).
fn net_sizes(width: f32, total: bool, blocks: usize, view: Option<f32>) -> (f32, f32, f32) {
    let side = width >= NET_SIDE;
    let pairs = if !total { 0.0 } else if side { 1.0 } else { 2.0 };
    let rows = if side { blocks.div_ceil(2) } else { blocks } as f32;
    let fixed = NET_TOP + pairs * (TITLE + NET_FOOT) + rows * (TITLE + 14.0);
    let flexible = pairs * NET_GRAPH + rows * NET_BLOCK;
    if flexible == 0.0 {
        return (0.0, 0.0, NET_NOTICE);
    }
    let ratio = view.map_or(1.0, |view| ((view - fixed) / flexible).clamp(NET_SHRINK, NET_GROW));
    let (graph, block) = ((NET_GRAPH * ratio).floor(), (NET_BLOCK * ratio).floor());
    (graph, block, fixed + pairs * graph + rows * block)
}

/// As escolhas da página Rede.
#[derive(Clone, Default, PartialEq)]
pub struct NetView {
    /// A interface, pelo nome ("" = todas e o computador; "*" = só o computador).
    pub interface: String,
    /// 0 área, 1 linha, 2 barras.
    pub style: usize,
    /// As partes da página que aparecem (posições em `NET_PARTS`).
    pub parts: [bool; NET_PARTS.len()],
    /// Com um texto na caixa de filtro, as placas com alguma linha na lista: as outras
    /// saem também dos gráficos. Não é gravado.
    pub matching: Option<Vec<String>>,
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

/// O período, entre os seletores da Rede: a escolha é a mesma da Performance.
pub const NET_FACET_PERIOD: usize = 6;

/// As partes da página, cada uma com a sua chave: a pessoa escolhe quais quer.
pub const NET_PARTS: [(&str, &str); 3] = [("total", "Gráficos do total"), ("cards", "Um gráfico por placa"), ("list", "Lista de dados")];
const NET_TOTAL: usize = 0;
const NET_CARDS: usize = 1;
const NET_LIST: usize = 2;
/// Mais a posição em `NET_PARTS`: os seletores das partes.
const NET_FACET_PART: usize = 7;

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
        // O antigo tipo "Nenhum" deixava a página só com a lista.
        let only_list = store.number("net.graph", 0) == 3;
        let parts = match store.get("net.parts") {
            Some(list) => NET_PARTS.map(|(key, _)| list.split(',').any(|part| part == key)),
            None => [!only_list, !only_list, true],
        };
        Self {
            parts,
            matching: None,
            interface: store.get("net.interface").unwrap_or("").trim_start_matches('?').to_string(),
            style: Some(store.number("net.graph", 0) as usize).filter(|style| *style < STYLES.len()).unwrap_or(0),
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
        self.of_kind(a)
    }

    /// Ela é do tipo escolhido?
    fn of_kind(&self, a: &crate::netinfo::Adapter) -> bool {
        match self.kind {
            1 => a.hardware,
            2 => a.hardware && a.kind_code == 6,
            3 => a.hardware && a.kind_code == 71,
            4 => !a.hardware,
            _ => true,
        }
    }

    /// A interface aparece na lista: a escolhida ou, em "Todas", as do filtro.
    pub fn lists(&self, a: &crate::netinfo::Adapter) -> bool {
        match self.interface.as_str() {
            "" => self.shows(a),
            chosen => a.name == chosen,
        }
    }

    /// O que é do computador inteiro aparece na lista? Com um tipo de placa escolhido,
    /// só ficam as placas dele.
    pub fn lists_computer(&self) -> bool {
        match self.interface.as_str() {
            "" => self.kind == 0,
            chosen => chosen == "*",
        }
    }

    /// A placa entra nos gráficos: passa pelos seletores e pela caixa de filtro.
    fn draws(&self, a: &crate::netinfo::Adapter) -> bool {
        self.shows(a) && self.matching.as_ref().is_none_or(|names| names.contains(&a.name))
    }

    /// Há gráficos na página? E a lista?
    pub fn shows_graphs(&self) -> bool {
        self.parts[NET_TOTAL] || self.parts[NET_CARDS]
    }

    pub fn shows_list(&self) -> bool {
        self.parts[NET_LIST]
    }

    /// Só entram algumas das placas? Então o total é o delas, e não o do computador.
    fn narrows(&self) -> bool {
        self.interface.is_empty() && (self.kind != 0 || self.matching.is_some())
    }

    /// Os seletores da página, na faixa de filtros da janela (a mesma das
    /// outras seções). `View::facet`: 0 mostrar, 1 tipo, 2 interface,
    /// 3 gráfico, 4 medida, 5 escala, 7 a 9 as partes da página.
    pub fn views(&self, adapters: &[crate::netinfo::Adapter], layout: &Layout) -> Vec<crate::filters::View> {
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
        interfaces.push(chip(crate::network::COMPUTER, "*".into(), 0, self.interface == "*"));
        out.push(view(2, "Interface:", interfaces, false, false, true));
        let display = |facet: usize, title: &str, names: &[&str], current: usize| {
            view(facet, title, names.iter().enumerate().map(|(i, name)| chip(name, i.to_string(), 0, current == i)).collect(), false, false, false)
        };
        out.extend(NET_PARTS.iter().enumerate().map(|(i, (_, label))| view(NET_FACET_PART + i, "Exibir:", vec![chip(label, "1".into(), 0, self.parts[i])], true, false, false)));
        out.push(layout.period_view(NET_FACET_PERIOD));
        out.push(display(3, "Gráfico:", &STYLES, self.style));
        // Tráfego segue a unidade das Opções (bytes ou bits por segundo).
        let measures = [("Tráfego", 0), ("Pacotes/s", 2), ("% da placa", 3)];
        let unit = if self.unit == 1 { 0 } else { self.unit };
        out.push(view(4, "Medida:", measures.iter().map(|&(name, n)| chip(name, n.to_string(), 0, unit == n)).collect(), false, false, false));
        out.push(display(5, "Escala:", &NET_SCALES, self.scale));
        out
    }

    /// A altura dos gráficos numa janela desta largura (em DIPs); 0 sem eles.
    pub fn height(&self, width: f32, adapters: &[crate::netinfo::Adapter]) -> f32 {
        if !self.shows_graphs() {
            return 0.0;
        }
        net_sizes(width - 2.0 * MARGIN, self.draws_total(adapters), self.blocks(adapters).len(), None).2
    }

    /// Os dois gráficos grandes têm o que mostrar?
    fn draws_total(&self, adapters: &[crate::netinfo::Adapter]) -> bool {
        self.parts[NET_TOTAL] && (!self.narrows() || adapters.iter().any(|a| self.draws(a)))
    }

    /// As interfaces com gráfico próprio embaixo dos do total: em "Todas", se há
    /// mais de uma (com uma só, seria o mesmo gráfico de novo). Sem os do total,
    /// também a escolhida.
    fn blocks<'a>(&self, adapters: &'a [crate::netinfo::Adapter]) -> Vec<&'a crate::netinfo::Adapter> {
        let least = if self.parts[NET_TOTAL] { 1 } else { 0 };
        let wanted = |a: &&crate::netinfo::Adapter| if self.interface.is_empty() { self.draws(a) } else { least == 0 && a.name == self.interface };
        let all: Vec<_> = adapters.iter().filter(|_| self.parts[NET_CARDS]).filter(wanted).collect();
        if all.len() > least { all } else { Vec::new() }
    }

    /// Os nomes e os tipos das interfaces que os menus oferecem: as do filtro e
    /// a escolhida.
    pub fn names(&self, adapters: &[crate::netinfo::Adapter]) -> Vec<(String, usize)> {
        adapters.iter().filter(|a| self.shows(a) || a.name == self.interface).map(|a| (a.name.clone(), net_kind(a))).collect()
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
            3 => self.style = number.min(STYLES.len() - 1),
            part @ NET_FACET_PART..=9 => self.parts[part - NET_FACET_PART] ^= true,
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
        let parts: Vec<&str> = NET_PARTS.iter().zip(self.parts).filter(|(_, on)| *on).map(|(part, _)| part.0).collect();
        store.set("net.parts", parts.join(","));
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
/// Conexões de rede do Windows, 155 medir as respostas).
const CMD_NET: usize = 20000;
/// +160… o período dos gráficos.
const NET_PERIOD: usize = 160;
/// +170… as partes da página (`NET_PARTS`).
const NET_PART: usize = 170;

// --- Gráficos personalizados ---------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit {
    Percent,
    /// Eventos por segundo.
    Rate,
    /// Bytes por segundo.
    Bytes,
    /// Bytes ocupados agora.
    Size,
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
const SERIES: [SeriesDef; 25 + counters::SERIES] = [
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
    // Na ordem de `Counters::hist`.
    series_def("effective", "Frequência efetiva da CPU", Unit::Mhz),
    series_def("standby", "Memória em espera", Unit::Size),
    series_def("modified", "Memória modificada", Unit::Size),
    series_def("free", "Memória livre", Unit::Size),
    series_def("compressed", "Memória comprimida", Unit::Size),
    series_def("paged", "Pool paginado", Unit::Size),
    series_def("nonpaged", "Pool não paginado", Unit::Size),
    series_def("pagefile", "Arquivo de paginação em uso", Unit::Percent),
    series_def("pagein", "Páginas lidas do disco", Unit::Rate),
    series_def("pageout", "Páginas gravadas no disco", Unit::Rate),
    series_def("switches", "Trocas de contexto", Unit::Rate),
    series_def("syscalls", "Chamadas ao sistema", Unit::Rate),
    series_def("interrupts", "Interrupções", Unit::Rate),
    series_def("queue", "Fila do processador", Unit::Count),
];
// Os números dos comandos do menu: as séries e os processadores cabem antes dos dispositivos.
const _: () = assert!(SERIES.len() + MAX_CORE_SERIES <= DEVICE_FROM);

/// Os assuntos em que o menu de um gráfico divide as séries.
const SERIES_SUBJECTS: [&str; 7] = ["Processador", "Memória", "Discos", "Placas de vídeo", "Rede", "Sensores", "Sistema"];

/// O assunto de uma série, do conjunto ou de um dispositivo só ("disk:load:…").
fn series_subject(key: &str) -> &'static str {
    SERIES_SUBJECTS[match key.split(':').next().unwrap_or(key) {
        "cpu" | "dpc" | "interrupt" | "privileged" | "mhz" | "cputemp" | "cpuwatts" | "effective" | "switches" | "syscalls" | "interrupts" | "queue" => 0,
        "ram" | "swap" | "faults" | "standby" | "modified" | "free" | "compressed" | "paged" | "nonpaged" | "pagefile" | "pagein" | "pageout" => 1,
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
const DEVICE_SERIES: [(&str, &str, &str, Unit); 43] = [
    ("disk", "load", "carga", Unit::Percent),
    ("disk", "read", "carga em leituras", Unit::Percent),
    ("disk", "write", "carga em gravações", Unit::Percent),
    ("disk", "readrate", "lidos por segundo", Unit::Bytes),
    ("disk", "writerate", "gravados por segundo", Unit::Bytes),
    ("disk", "latency", "tempo por operação", Unit::Of(Kind::Time)),
    ("disk", "queue", "pedidos na fila", Unit::Count),
    ("disk", "operations", "operações por segundo", Unit::Rate),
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
    ("sensor", "bytes", "", Unit::Of(Kind::Data)),
    ("sensor", "flow", "", Unit::Of(Kind::Flow)),
    ("sensor", "count", "", Unit::Count),
    ("sensor", "hpa", "", Unit::Of(Kind::Pressure)),
    ("sensor", "fps", "", Unit::Of(Kind::Frames)),
    ("sensor", "switch", "", Unit::Of(Kind::Switch)),
    ("sensor", "kmh", "", Unit::Of(Kind::Wind)),
    ("sensor", "mm", "", Unit::Of(Kind::Rain)),
    ("sensor", "angle", "", Unit::Of(Kind::Angle)),
    ("sensor", "dust", "", Unit::Of(Kind::Dust)),
    ("sensor", "ppm", "", Unit::Of(Kind::Gas)),
    ("sensor", "db", "", Unit::Of(Kind::Noise)),
    ("sensor", "meters", "", Unit::Of(Kind::Distance)),
    ("sensor", "kg", "", Unit::Of(Kind::Weight)),
    ("sensor", "liters", "", Unit::Of(Kind::Volume)),
    ("sensor", "plain", "", Unit::Of(Kind::Plain)),
];

/// A família, a medida e a identificação de uma série de dispositivo.
fn device_parts(key: &str) -> Option<(&'static (&'static str, &'static str, &'static str, Unit), &str)> {
    let mut parts = key.splitn(3, ':');
    let (family, measure, id) = (parts.next()?, parts.next()?, parts.next()?);
    Some((DEVICE_SERIES.iter().find(|def| def.0 == family && def.1 == measure)?, id))
}

/// A medida, em `DEVICE_SERIES`, de um sensor da seção Sensores.
pub fn probe_measure(kind: Kind) -> &'static str {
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
        Kind::Data => "bytes",
        Kind::Flow => "flow",
        Kind::Activity | Kind::Count => "count",
        Kind::Pressure => "hpa",
        Kind::Frames => "fps",
        Kind::Switch => "switch",
        Kind::Wind => "kmh",
        Kind::Rain => "mm",
        Kind::Angle => "angle",
        Kind::Dust => "dust",
        Kind::Gas => "ppm",
        Kind::Noise => "db",
        Kind::Distance => "meters",
        Kind::Weight => "kg",
        Kind::Volume => "liters",
        Kind::Plain => "plain",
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
    for adapter in m.gpus.all() {
        add("gpu", &adapter.key(), format!("{} {}", if adapter.npu { "NPU" } else { "GPU" }, adapter.name));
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
            Some(&own[["read", "write", "readrate", "writerate", "load", "latency", "queue", "operations"].iter().position(|name| *name == measure)?])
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
pub fn escape(key: &str) -> String {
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

const SECTIONS: [(&str, &str); 17] = [
    ("cpu", "Uso de CPU"),
    ("cores", "Processadores lógicos"),
    ("memory", "RAM / swap usadas"),
    ("faults", "Páginas faltantes"),
    ("io", "E/S: leituras, gravações, outros"),
    ("gpu", "Placas de vídeo (GPU)"),
    ("sensors", "Temperaturas e consumo"),
    ("disks", "Carga dos discos"),
    ("numbers", "Números de agora"),
    ("top", "Quem mais consome agora"),
    ("clock", "Frequência do processador"),
    ("kernel", "Tempo do Windows e dos drivers"),
    ("activity", "Ritmo do Windows"),
    ("counts", "Processos, threads e identificadores"),
    ("composition", "Composição da memória"),
    ("response", "Resposta e velocidade dos discos"),
    ("network", "Rede"),
];
// Os lugares delas em `SECTIONS`; a ordem na página é a de `Painter::page`.
const S_CPU: usize = 0;
const S_CORES: usize = 1;
const S_MEMORY: usize = 2;
const S_FAULTS: usize = 3;
const S_IO: usize = 4;
const S_GPU: usize = 5;
const S_SENSORS: usize = 6;
const S_DISKS: usize = 7;
const S_NUMBERS: usize = 8;
const S_TOP: usize = 9;
const S_CLOCK: usize = 10;
const S_KERNEL: usize = 11;
const S_ACTIVITY: usize = 12;
const S_COUNTS: usize = 13;
const S_COMPOSITION: usize = 14;
const S_RESPONSE: usize = 15;
const S_NETWORK: usize = 16;

/// O que mais há escrito em cada seção, para a caixa de filtro.
const SECTION_TEXTS: [&[&str]; SECTIONS.len()] = [
    &["Processador"],
    &["Processador", "Núcleo"],
    &["Memória"],
    &["Memória"],
    &["Leituras E/S", "Gravações E/S", "Outros E/S"],
    &["Uso de GPU", "Memória da GPU", "NPU"],
    &["Temperaturas", "Consumo"],
    &["Carga dos discos (tempo ocupado)", "Carga em leituras", "Carga em gravações"],
    &["Processador", "Memória", "Discos", "Rede"],
    &["Processos"],
    &["Processador"],
    &["Processador", "Tempo privilegiado", "Tempo em DPC", "Tempo em interrupções"],
    &["Trocas de contexto", "Chamadas ao sistema", "Interrupções"],
    &["Processos", "Threads", "Identificadores"],
    &["Memória"],
    &["Tempo por operação dos discos", "Todos os discos: velocidade"],
    &["Rede recebida", "Rede enviada"],
];

/// Os dispositivos que uma seção desenha.
fn section_devices(m: &Metrics, section: usize) -> Vec<String> {
    match section {
        S_GPU => m.gpus.all().map(|card| card.name.clone()).collect(),
        S_SENSORS => m.sensors.temperatures.iter().chain(&m.sensors.powers).map(|track| track.name.clone()).collect(),
        S_DISKS | S_RESPONSE => m.disks.disks.iter().map(|disk| disk.name.clone()).collect(),
        _ => Vec::new(),
    }
}

fn graph_title(index: usize) -> String {
    format!("Gráfico personalizado {}", index + 1)
}

/// As seções que existiam antes de a lista conhecida ser gravada: uma seção
/// nova fora desta lista aparece ligada para quem já tinha escolhido as suas.
const SECTIONS_BEFORE_KNOWN: [&str; 5] = ["cpu", "cores", "memory", "faults", "io"];

/// Cores das séries de um gráfico personalizado, na ordem em que entram.
const PALETTE: [u32; 8] = [BLUE, 0xC0392B, 0x2E8B57, OLIVE, 0x8E44AD, 0xE67E22, 0x16A085, 0x5D6D7E];

// Comandos do menu da página (também aceitos como mensagem).
const CMD_NEW_GRAPH: usize = 1;
const CMD_RESET: usize = 2;
const CMD_COPY: usize = 3;
/// Tira todos os gráficos: a página pode ficar vazia.
const CMD_CLEAR: usize = 4;
/// Mais a posição da placa em `gpus.all()`: mostra ou esconde só ela.
const CMD_GPU: usize = 300;
/// Mais o número da seção: mostra ou esconde.
const CMD_SECTION: usize = 200;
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
// Os números dos comandos não podem se cruzar quando entrar série nova.
const _: () = assert!(SERIES.len() + MAX_CORE_SERIES <= DEVICE_FROM);
/// Mais o tipo de gráfico (0 a 2) das seções da página.
const CMD_STYLE: usize = 30;
/// Mais o período dos gráficos (posição em `PERIODS`).
const CMD_PERIOD: usize = 40;
/// O disco dos gráficos de leituras e gravações: +0 o mais ocupado, +1… um deles.
const CMD_DISK: usize = 100;
const MAX_GRAPHS: usize = 12;
/// Placas de vídeo com faixa própria na página (as demais ficam de fora).
const MAX_GPU_ROWS: usize = 4;
const MAX_GPU_CHOICES: usize = 16;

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
    sections: [bool; SECTIONS.len()],
    graphs: Vec<Graph>,
    /// O gráfico de uso de CPU: 0 o total, 1 um traço por processador (cada
    /// um com a sua cor), 2 os dois juntos.
    cpu_mode: u8,
    /// O tipo dos gráficos das seções (índice em `STYLES`).
    style: u8,
    /// O caminho do disco dos gráficos de leituras e gravações; "" = o mais ocupado.
    disk: String,
    /// O período dos gráficos, da Performance e da Rede (posição em `PERIODS`).
    pub period: u8,
    /// As placas de vídeo tiradas da página (`GpuLive::key`).
    gpus_off: Vec<String>,
}

impl Default for Layout {
    fn default() -> Self {
        Self { sections: [true; SECTIONS.len()], graphs: Vec::new(), cpu_mode: 0, style: 0, disk: String::new(), period: 2, gpus_off: Vec::new() }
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
        _ => m.counters.series(id - 25),
    }
}

fn unit_text(unit: Unit, value: f32) -> String {
    match unit {
        Unit::Percent => format!("{value:.0} %"),
        Unit::Rate => format!("{}/s", thousands(value as u64)),
        Unit::Bytes => format!("{}/s", bytes(value as f64)),
        Unit::Size => bytes(value as f64),
        Unit::Traffic => traffic(value as f64),
        Unit::Count => thousands(value as u64),
        Unit::Mhz => format!("{} MHz", thousands(value.max(0.0) as u64)),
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
        self.sections[S_GPU] || self.sections[S_TOP]
    }

    /// O que cada processo lê e grava nos discos: só para dizer quem mais consome.
    pub fn shows_consumers(&self) -> bool {
        self.sections[S_TOP]
    }

    /// Alguma seção mostra o que vem da ficha do computador?
    fn wants_brief(&self) -> bool {
        self.sections[S_NUMBERS] || self.sections[S_CORES] || self.sections[S_COMPOSITION]
    }

    /// Algum gráfico mostra os quadros por segundo? Contá-los só vale a pena assim.
    pub fn shows_frames(&self) -> bool {
        self.graphs.iter().any(|graph| graph.series.iter().any(|key| key.starts_with("sensor:fps:") || key.contains(":frames|")))
    }

    /// Há sensores à mostra: a seção deles ou uma série num gráfico do usuário?
    pub fn shows_sensors(&self) -> bool {
        self.sections[S_SENSORS] || self.graphs.iter().any(|graph| {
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
        layout.gpus_off = store.get("perf.gpus.off").map_or(Vec::new(), |list| list.split(';').filter(|key| !key.is_empty()).map(unescape).collect());
        layout.period = store.number("perf.period", 2).min(PERIODS.len() as u32 - 1) as u8;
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
        store.set("perf.period", self.period);
        store.set("perf.gpus.off", self.gpus_off.iter().map(|key| escape(key)).collect::<Vec<_>>().join(";"));
        store.save();
    }

    /// Os seletores da página, na faixa de filtros da janela (como na Rede).
    /// `View::facet`: 10 tipo de gráfico, 11 uso de CPU, 12 disco, 13 gráfico novo,
    /// 14 período, `CMD_SECTION` em diante as seções.
    pub fn views(&self, m: &Metrics) -> Vec<crate::filters::View> {
        use crate::filters::{Chip, View};
        let chip = |label: String, value: String, selected: bool| Chip { label, value, count: 0, selected };
        let view = |facet: usize, title: &str, chips: Vec<Chip>, toggle: bool| View { facet, title: title.to_string(), chips, toggle, counted: false, filter: false };
        let choice = |facet: usize, title: &str, names: Vec<&str>, current: u8| {
            view(facet, title, names.into_iter().enumerate().map(|(i, name)| chip(name.to_string(), i.to_string(), i == current as usize)).collect(), false)
        };
        let mut out: Vec<View> =
            SECTIONS.iter().enumerate().map(|(i, (_, label))| view(CMD_SECTION + i, "Mostrar:", vec![chip(label.to_string(), "1".to_string(), self.sections[i])], true)).collect();
        // Com mais de uma placa de vídeo, cada uma tem o seu botão.
        if self.sections[S_GPU] && m.gpus.all().count() > 1 {
            out.extend(m.gpus.all().take(MAX_GPU_CHOICES).enumerate().map(|(i, card)| view(CMD_GPU + i, "Placas:", vec![chip(card.name.clone(), "1".to_string(), !self.gpus_off.contains(&card.key()))], true)));
        }
        out.push(self.period_view(14));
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

    /// A escolha do período, igual na Performance e na Rede.
    pub fn period_view(&self, facet: usize) -> crate::filters::View {
        let chips = PERIODS.iter().enumerate().map(|(i, period)| crate::filters::Chip { label: plot::period_label(*period), value: i.to_string(), count: 0, selected: i == self.period as usize }).collect();
        crate::filters::View { facet, title: "Período:".to_string(), chips, toggle: false, counted: false, filter: false }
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
            section if section >= CMD_SECTION => section,
            10 => CMD_STYLE + number,
            14 => CMD_PERIOD + number,
            11 => CMD_CPU_MODE + number,
            12 => {
                self.disk = value.to_string();
                return true;
            }
            _ => CMD_NEW_GRAPH,
        };
        self.apply(command, m)
    }

    /// Nada escolhido: a página fica em branco, com um recado.
    fn empty(&self) -> bool {
        self.graphs.is_empty() && !self.sections.contains(&true)
    }

    /// Só o que fala do que a caixa de filtro diz: as seções e os gráficos da pessoa que
    /// continuam (pela posição).
    fn filtered(&self, m: &Metrics, filter: &str) -> (Self, Vec<usize>) {
        let has = |text: &str| crate::lang::tr(text).to_lowercase().contains(filter);
        let mut shown = self.clone();
        let mut graphs: Vec<usize> = (0..self.graphs.len()).collect();
        if filter.is_empty() {
            return (shown, graphs);
        }
        for (i, (_, label)) in SECTIONS.iter().enumerate() {
            shown.sections[i] &= has(label) || SECTION_TEXTS[i].iter().any(|text| has(text)) || section_devices(m, i).iter().any(|name| has(name));
        }
        // Das placas de vídeo ficam as que têm o nome, se foi pelo nome que passaram.
        if shown.sections[S_GPU] && !has(SECTIONS[S_GPU].1) && !SECTION_TEXTS[S_GPU].iter().any(|text| has(text)) {
            shown.gpus_off.extend(m.gpus.all().filter(|card| !has(&card.name)).map(|card| card.key()));
        }
        graphs.retain(|&i| has(&graph_title(i)) || self.graphs[i].series.iter().any(|key| has(&series_label(m, key))));
        (shown, graphs)
    }

    /// Aplica um comando do menu. Devolve se algo mudou.
    fn apply(&mut self, command: usize, m: &Metrics) -> bool {
        match command {
            CMD_NEW_GRAPH if self.graphs.len() < MAX_GRAPHS => self.graphs.push(Graph { series: vec!["cpu".to_string()], style: 1 }),
            CMD_RESET => *self = Self::default(),
            CMD_CLEAR => (self.sections, self.graphs) = ([false; SECTIONS.len()], Vec::new()),
            c if (CMD_GPU..CMD_GPU + MAX_GPU_CHOICES).contains(&c) => {
                let Some(key) = m.gpus.all().nth(c - CMD_GPU).map(|card| card.key()) else { return false };
                match self.gpus_off.iter().position(|off| *off == key) {
                    Some(at) => {
                        self.gpus_off.remove(at);
                    }
                    None => self.gpus_off.push(key),
                }
                // Sem nenhuma placa presente à mostra, a seção sai inteira, e volta com todas.
                if m.gpus.all().all(|card| self.gpus_off.contains(&card.key())) {
                    self.sections[S_GPU] = false;
                    self.gpus_off.retain(|key| m.gpus.find(key).is_none());
                }
            }
            c if (CMD_CPU_MODE..CMD_CPU_MODE + 3).contains(&c) => self.cpu_mode = (c - CMD_CPU_MODE) as u8,
            c if (CMD_STYLE..CMD_STYLE + STYLES.len()).contains(&c) => self.style = (c - CMD_STYLE) as u8,
            c if (CMD_PERIOD..CMD_PERIOD + PERIODS.len()).contains(&c) => self.period = (c - CMD_PERIOD) as u8,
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

/// O submenu "Período dos gráficos", igual na Performance e na Rede.
fn period_menu(menu: HMENU, current: u8, base: usize) {
    submenu(menu, "Período dos gráficos", false, |sub| {
        for (i, period) in PERIODS.into_iter().enumerate() {
            let flags = if i == current as usize { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = unsafe { AppendMenuW(sub, flags, base + i, PCWSTR(localized(&plot::period_label(period)).as_ptr())) };
        }
    });
}

/// Executa um comando do menu da página e grava a escolha.
pub fn command(hwnd: HWND, id: usize) {
    if id == CMD_COPY {
        let text = with_app(|app| app.window.as_ref().map(|w| numbers::text(&app.metrics, w.perf.brief.as_ref(), &w.perf.layout.disk))).flatten();
        if let Some(text) = text {
            let _ = crate::process::copy_text(hwnd, &text);
        }
        return;
    }
    if id == CMD_CLEAR && !confirm_clear(hwnd) {
        return;
    }
    if is_net_tool(id) {
        let interface = with_app(|app| app.window.as_ref().map(|w| w.perf.net.interface.clone())).flatten().unwrap_or_default();
        return net_tool(hwnd, id, interface);
    }
    let changed = with_app(|app| {
        let window = app.window.as_mut()?;
        if id >= CMD_NET {
            let perf = &mut window.perf;
            if let Some(period) = (id - CMD_NET).checked_sub(NET_PERIOD).filter(|period| *period < PERIODS.len()) {
                perf.layout.period = period as u8;
                perf.layout.save(&mut app.store);
                return Some(());
            }
            let before = perf.net.interface.clone();
            match id - CMD_NET {
                0 => perf.net.interface.clear(),
                99 => perf.net.interface = "*".to_string(),
                i @ 1..=90 => perf.net.interface = perf.net_names.get(i - 1)?.0.clone(),
                i @ 100..=102 => perf.net.style = i - 100,
                part if (NET_PART..NET_PART + NET_PARTS.len()).contains(&part) => perf.net.parts[part - NET_PART] ^= true,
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
        // Na Rede, a lista e a altura dos gráficos acompanham a escolha.
        if id >= CMD_NET {
            crate::window::refresh_now();
        }
    }
}

/// As seções voltam pelo menu; os gráficos que a pessoa montou, não: só por eles se pergunta.
fn confirm_clear(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW};
    let own = with_app(|app| app.window.as_ref().map_or(0, |w| w.perf.layout.graphs.len())).unwrap_or(0);
    if own == 0 || crate::window::OFFSCREEN.load(Atomic::Relaxed) {
        return true;
    }
    let question = "Remover todos os gráficos, inclusive os que você montou?\n\nOs do programa voltam por \"Restaurar a página padrão\"; os montados por você, não.";
    unsafe { MessageBoxW(Some(hwnd), PCWSTR(localized(question).as_ptr()), w!("Explore your System"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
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
    let Some(Some((layout, over, cores, devices, disks, removal, cards))) = with_app(|app| {
        app.window.as_ref().map(|w| {
            // Os retângulos são do conteúdo; o clique é da janela, que pode estar rolada.
            let y = y + w.perf.scroll;
            let removal = w.perf.places.iter().find(|(_, area)| inside(*area, x, y)).map(|place| place.0);
            let over = removal.filter(|id| *id >= CMD_GRAPH).map(|id| id / CMD_GRAPH - 1);
            let devices = over.and_then(|i| w.perf.layout.graphs.get(i)).map_or(Vec::new(), |graph| menu_series(&app.metrics, graph));
            let disks = w.perf.layout.disk_choices(&app.metrics);
            let cards: Vec<(String, bool)> = app.metrics.gpus.all().take(MAX_GPU_CHOICES).map(|card| (card.name.clone(), !w.perf.layout.gpus_off.contains(&card.key()))).collect();
            (w.perf.layout.clone(), over, app.metrics.core_hist.len(), devices, disks, removal, cards)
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
        }
        if let Some(removal) = removal {
            add(menu, removal, "Remover este gráfico", false);
        }
        if !layout.empty() {
            add(menu, CMD_CLEAR, "Remover todos os gráficos", false);
            separator(menu);
        }
        add(menu, CMD_NEW_GRAPH, "Novo gráfico personalizado", false);
        if let Ok(sub) = CreatePopupMenu() {
            for (i, (_, label)) in SECTIONS.iter().enumerate() {
                add(sub, CMD_SECTION + i, label, layout.sections[i]);
            }
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Seções da página").as_ptr()));
        }
        if cards.len() > 1 && layout.sections[S_GPU] {
            submenu(menu, "Placas de vídeo", false, |sub| {
                for (i, (name, on)) in cards.iter().enumerate() {
                    add(sub, CMD_GPU + i, name, *on);
                }
            });
        }
        period_menu(menu, layout.period, CMD_PERIOD);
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
        separator(menu);
        add(menu, CMD_COPY, "Copiar os números de agora", false);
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
pub fn net_tool(hwnd: HWND, command: usize, interface: String) {
    let tool = command - CMD_NET;
    use windows::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, MessageBoxW, PostMessageW,
    };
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
        155 => {
            let on = !crate::network::measures();
            crate::network::set_measure(on);
            with_app(|app| app.set_option(crate::network::REPLIES_KEY, on));
            crate::window::refresh_now();
        }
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

/// O submenu "Ferramentas de rede", nos gráficos e na lista. As que agem numa
/// interface só entram com uma ("" ou "*" = nenhuma).
pub fn net_tools(menu: HMENU, interface: &str) {
    submenu(menu, "Ferramentas de rede", false, |sub| {
        let add = |id: usize, label: &str, checked: bool| {
            let flags = if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = unsafe { AppendMenuW(sub, flags, CMD_NET + id, PCWSTR(localized(label).as_ptr())) };
        };
        add(150, "Limpar o cache de nomes (DNS)", false);
        add(154, "Abrir as Conexões de rede do Windows", false);
        add(155, crate::network::REPLIES_LABEL, crate::network::measures());
        if !interface.is_empty() && interface != "*" {
            let _ = unsafe { AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null()) };
            add(151, &format!("Renovar o endereço de {interface} (DHCP)"), false);
            add(152, &format!("Desativar {interface}…"), false);
            add(153, &format!("Ativar {interface}"), false);
        }
    });
}

/// O comando é de uma das ferramentas de rede?
pub fn is_net_tool(command: usize) -> bool {
    (CMD_NET + 150..CMD_NET + 160).contains(&command)
}

/// O submenu "Partes da página", nos gráficos, na lista e na divisória.
pub fn parts_menu(menu: HMENU, view: &NetView) {
    submenu(menu, "Partes da página", false, |sub| {
        for (i, (_, label)) in NET_PARTS.iter().enumerate() {
            let flags = if view.parts[i] { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = unsafe { AppendMenuW(sub, flags, CMD_NET + NET_PART + i, PCWSTR(localized(label).as_ptr())) };
        }
    });
}

/// O comando é de uma das partes da página Rede?
pub fn is_net_part(command: usize) -> bool {
    (CMD_NET + NET_PART..CMD_NET + NET_PART + NET_PARTS.len()).contains(&command)
}

/// Botão direito na página Rede: interface, tipo de gráfico, medida e escala.
fn net_menu(hwnd: HWND, screen: POINT) {
    let Some(Some((view, names, period))) = with_app(|app| app.window.as_ref().map(|w| (w.perf.net.clone(), w.perf.net_names.clone(), w.perf.layout.period))) else {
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
            add(sub, CMD_NET + 99, crate::network::COMPUTER, view.interface == "*");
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
        period_menu(menu, period, CMD_NET + NET_PERIOD);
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
        parts_menu(menu, &view);
        net_tools(menu, &view.interface);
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

/// Um gráfico (ou bloco) da página: o comando que o tira e a área dele.
type Place = (usize, Rect);

/// O lado do "×" que tira o gráfico sob o mouse.
const CROSS: f32 = 16.0;

/// Onde fica o "×" de um gráfico: no canto, na linha do título.
fn cross(place: Rect) -> Rect {
    Rect { left: place.right - CROSS - 2.0, top: place.top + 2.0, right: place.right - 2.0, bottom: place.top + 2.0 + CROSS }
}

fn inside(r: Rect, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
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
                places: Vec::new(),
                filter: String::new(),
                net: NetView::default(),
                net_names: Vec::new(),
                scroll: 0.0,
                content: 0.0,
                bar: (0, 0, 0),
                mouse: None,
                probing: false,
                brief: None,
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
        if self.brief.is_none() && !self.network && self.layout.wants_brief() {
            self.brief = crate::hardware::summary();
        }
        let mouse = self.mouse.map(|(x, y)| (x, y + self.scroll));
        let mut p = Painter { gfx, target, scratch: &mut self.scratch, points: &mut self.points, style: 0, period: PERIODS[self.layout.period as usize], faint: false, mouse, probe: None };
        self.places.clear();
        let drawn = if self.network {
            p.network(m, &self.net, wide, view)
        } else {
            let (layout, graphs) = self.layout.filtered(m, &self.filter);
            let shown = Shown { layout: &layout, graphs: &graphs, brief: self.brief.as_ref(), empty: self.layout.empty() };
            p.page(m, &shown, &mut self.places, wide, view.max(MIN_PAGE), view)
        };
        // O "×" do gráfico sob o mouse.
        if let Some((x, y)) = mouse
            && let Some((_, area)) = self.places.iter().find(|(_, area)| inside(*area, x, y))
        {
            p.cross(cross(*area), inside(cross(*area), x, y));
        }
        // Por cima de tudo, o que há sob o mouse.
        p.tooltip(m, Rect { left: 0.0, top: self.scroll, right: wide, bottom: self.scroll + view });
        self.probing = p.probe.is_some();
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
pub fn interval() -> f32 {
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

/// O que a página mostra agora: o que foi escolhido e passou pela caixa de filtro.
struct Shown<'a> {
    layout: &'a Layout,
    /// Os gráficos montados pela pessoa, pela posição em `Layout::graphs`.
    graphs: &'a [usize],
    brief: Option<&'a crate::hardware::Brief>,
    /// A pessoa tirou tudo.
    empty: bool,
}

struct Painter<'a> {
    gfx: &'a Gfx,
    target: &'a Target,
    scratch: &'a mut Vec<u16>,
    points: &'a mut Vec<Vector2>,
    /// O tipo dos gráficos desenhados agora (índice em `STYLES`); ver `series`.
    style: u8,
    /// Quantas leituras vai de um lado ao outro dos gráficos.
    period: usize,
    /// O traço de agora é o dos picos: claro, atrás do das médias.
    faint: bool,
    /// O mouse, em DIPs do conteúdo, e o que há no gráfico em que ele está.
    mouse: Option<(f32, f32)>,
    probe: Option<Probe>,
}

impl Painter<'_> {
    /// Um recado no meio de uma área sem gráficos.
    fn notice(&mut self, lines: &[&str], width: f32, view: f32) {
        let gfx = self.gfx;
        let mut y = ((view - 20.0 * lines.len() as f32) / 2.0).max(4.0);
        for line in lines {
            self.text(line, &gfx.center, MARGIN, y, (width - MARGIN).max(MARGIN + 100.0), y + 20.0, TEXT_DIM);
            y += 20.0;
        }
    }

    /// O "×" que tira um gráfico; com o mouse em cima, vermelho.
    fn cross(&mut self, r: Rect, hot: bool) {
        self.fill(r, if hot { rgb(0xC0392B, 1.0) } else { rgb(0xE8E8E8, 0.95) });
        let color = rgb(if hot { 0xFFFFFF } else { 0x5C5C5C }, 1.0);
        let (rt, brush) = (&self.target.rt, &self.target.brush);
        let point = |x: f32, y: f32| Vector2 { x, y };
        unsafe {
            brush.SetColor(&color);
            rt.DrawLine(point(r.left + 4.5, r.top + 4.5), point(r.right - 4.5, r.bottom - 4.5), brush, 1.5, None);
            rt.DrawLine(point(r.right - 4.5, r.top + 4.5), point(r.left + 4.5, r.bottom - 4.5), brush, 1.5, None);
        }
    }

    /// A página inteira, para uma área cliente de `width` × `height` DIPs (`view` à vista).
    /// Devolve a altura do que desenhou e, em `places`, a área de cada gráfico.
    fn page(&mut self, m: &Metrics, shown: &Shown, places: &mut Vec<Place>, width: f32, height: f32, view: f32) -> Result<f32> {
        let Shown { layout, graphs, brief, empty } = *shown;
        if empty || (graphs.is_empty() && !layout.sections.contains(&true)) {
            let filter = ["Nenhum gráfico fala do que a caixa de filtro diz."];
            self.notice(if empty { &["Nenhum gráfico à mostra.", "Clique com o botão direito para escolher o que mostrar."] } else { &filter }, width, view);
            return Ok(view.min(48.0));
        }
        let gfx = self.gfx;
        self.style = layout.style;
        let (left, right) = (MARGIN, (width - MARGIN).max(MARGIN + 200.0));
        let mut y = 8.0;
        let on = |section: usize| layout.sections[section];

        // Grade dos núcleos: quantos cabem por linha na largura disponível.
        let cores = m.core_usage.len().max(1);
        let avail = right - AXIS - left;
        let per_row = ((avail / CORE_WIDTH).floor() as usize).clamp(1, cores);
        let cell = (avail / per_row as f32).floor();
        let core_rows = cores.div_ceil(per_row);

        // As faixas de gráficos dividem a altura que sobrar na janela; quando não cabem,
        // ficam no tamanho de sempre e a página rola.
        let custom_rows = graphs.len().div_ceil(2);
        let cards: Vec<_> = m.gpus.all().enumerate().filter(|(_, card)| on(S_GPU) && !layout.gpus_off.contains(&card.key())).take(MAX_GPU_ROWS).collect();
        let gpu_rows = cards.len();
        // Sem nenhum sensor informado, a faixa não ocupa lugar.
        let show_sensors = on(S_SENSORS) && !(m.sensors.temperatures.is_empty() && m.sensors.powers.is_empty());
        let show_disks = on(S_DISKS) && !m.disks.tracks.is_empty();
        let show_response = on(S_RESPONSE) && !m.disks.tracks.is_empty();
        // O que não estica: os números, a barra da memória e quem mais consome.
        let facts = if on(S_NUMBERS) { numbers::groups(m, brief, &layout.disk) } else { Vec::new() };
        let facts_height = numbers::height(&facts, right - left);
        let composition = if on(S_COMPOSITION) { numbers::BAR_HEIGHT } else { 0.0 };
        let top_height = if on(S_TOP) { numbers::TOP_HEIGHT } else { 0.0 };
        let pairs = [on(S_MEMORY) || on(S_FAULTS), on(S_CLOCK) || on(S_KERNEL), on(S_IO), show_disks, show_response, on(S_NETWORK), on(S_ACTIVITY), on(S_COUNTS), show_sensors];
        let bands = pairs.into_iter().filter(|shown| *shown).count() + gpu_rows + custom_rows;
        let mut fixed = y + 6.0 + bands as f32 * (TITLE + 14.0) + facts_height + composition + top_height;
        if on(S_CPU) {
            fixed += TITLE + 22.0;
        }
        if on(S_CORES) {
            fixed += core_rows as f32 * CORE_HEIGHT + 14.0;
        }
        let flexible = bands as f32 * 84.0 + if on(S_CPU) { 90.0 } else { 0.0 };
        let parts = bands + usize::from(on(S_CPU));
        let spare = if parts > 0 { (height - fixed - flexible) / parts as f32 } else { 0.0 };
        let grow = if spare < -24.0 { 0.0 } else { spare.min(150.0).floor() };
        let (cpu_height, band_height) = (90.0 + grow, 84.0 + grow);

        // --- Uso de CPU ---------------------------------------------------
        if on(S_CPU) {
            places.push((CMD_SECTION + S_CPU, Rect { left, top: y, right, bottom: y + TITLE + cpu_height }));
            self.text("Uso de CPU", &gfx.title, left, y, right, y + TITLE, TEXT);
            y += TITLE;
            let g = Rect { left, top: y, right: right - AXIS, bottom: y + cpu_height };
            let cores = m.core_hist.len();
            let by_core = layout.cpu_mode != 0 && cores > 0;
            // Com os processadores no gráfico, a escala é a do mais ocupado.
            let peak = if by_core { m.core_hist.iter().map(|history| self.peak(history)).fold(0.0, f32::max) } else { self.peak(&m.cpu_hist) };
            let scale = percent_scale(peak);
            self.time_grid(g, true);
            if by_core {
                for (index, history) in m.core_hist.iter().enumerate() {
                    self.curve(history, scale, g, core_rgb(index, cores), false, &format!("Núcleo {}", index + 1), Unit::Percent)?;
                }
            }
            match layout.cpu_mode {
                // O total por cima dos processadores, em traço escuro.
                2 if by_core => self.curve(&m.cpu_hist, scale, g, 0x202020, false, "Uso de CPU", Unit::Percent)?,
                _ if by_core => {}
                _ => self.curve(&m.cpu_hist, scale, g, BLUE, true, "Uso de CPU", Unit::Percent)?,
            }
            self.mark_leader(g, Measure::Cpu);
            self.frame(g);
            self.axis(g, |f| format!("{:.0} %", scale * f));
            if let Some(top) = m.top.first().and_then(|pid| m.procs.get(pid)) {
                let label = format!("Maior consumo: {} ({} %)", top.name, decimal(top.cpu as f64, 2));
                self.text(&label, &gfx.left, g.left + 6.0, g.top + 2.0, g.right, g.top + 18.0, TEXT);
            }
            y = g.bottom + 22.0;
        }

        // --- Um quadro por processador lógico -------------------------------
        if on(S_CORES) {
            places.push((CMD_SECTION + S_CORES, Rect { left, top: y, right, bottom: y + core_rows as f32 * CORE_HEIGHT }));
            let sets = crate::compat::cpu_sets();
            // Dois minutos bastam num quadro pequeno; nos períodos longos, o período.
            let whole = self.period;
            if whole <= HISTORY {
                self.period = whole.min(CORE_SAMPLES);
            }
            for row in 0..core_rows {
                let top = y + row as f32 * CORE_HEIGHT;
                for col in 0..per_row {
                    let index = row * per_row + col;
                    let c = Rect { left: left + col as f32 * cell, top, right: left + (col + 1) as f32 * cell, bottom: top + CORE_HEIGHT };
                    if index < m.core_usage.len() {
                        // Com os processadores coloridos no gráfico, o quadro de cada um serve de legenda.
                        let color = if layout.cpu_mode != 0 { core_rgb(index, m.core_usage.len()) } else { BLUE };
                        let kind = brief.and_then(|brief| brief.kinds.get(index).copied().flatten());
                        let name = match kind {
                            Some(true) => format!("Núcleo {} — de desempenho (P)", index + 1),
                            Some(false) => format!("Núcleo {} — de eficiência (E)", index + 1),
                            None => format!("Núcleo {}", index + 1),
                        };
                        self.curve(&m.core_hist[index], 100.0, c, color, true, &name, Unit::Percent)?;
                        self.mark_leader(c, Measure::Cpu);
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
                        // O tipo do núcleo e se o Windows o deixou de lado para poupar energia.
                        if let Some(kind) = kind {
                            self.text(if kind { "P" } else { "E" }, &gfx.left, c.left + 5.0, c.top + 28.0, c.left + 20.0, c.top + 42.0, TEXT_DIM);
                        }
                        if sets.get(index).is_some_and(|set| set.parked) {
                            self.text("estacionado", &gfx.right, c.left + 20.0, c.top + 28.0, c.right - 5.0, c.top + 42.0, TEXT_DIM);
                        }
                        self.frame(c);
                    }
                }
                let whole = Rect { left, top, right: left + per_row as f32 * cell, bottom: top + CORE_HEIGHT };
                self.axis(whole, |f| format!("{:.0} %", 100.0 * f));
            }
            self.period = whole;
            y += core_rows as f32 * CORE_HEIGHT + 14.0;
        }

        // --- Os números, e quem mais consome agora ----------------------------
        self.numbers(&facts, left, right, y);
        if on(S_NUMBERS) {
            places.push((CMD_SECTION + S_NUMBERS, Rect { left, top: y, right, bottom: y + facts_height }));
        }
        y += facts_height;
        if on(S_TOP) {
            places.push((CMD_SECTION + S_TOP, Rect { left, top: y, right, bottom: y + top_height }));
            self.consumers(m, left, right, y);
            y += top_height;
        }

        let half = (right - left - GAP) / 2.0;
        // A área de um gráfico (título, desenho e régua) numa faixa de vários iguais.
        let place = |y: f32, index: usize, of: usize| {
            let wide = (right - left - (of - 1) as f32 * GAP) / of as f32;
            let x = left + index as f32 * (wide + GAP);
            Rect { left: x, top: y, right: x + wide, bottom: y + TITLE + band_height }
        };

        // --- Frequência e tempo do Windows -------------------------------------
        if on(S_CLOCK) || on(S_KERNEL) {
            let of = usize::from(on(S_CLOCK)) + usize::from(on(S_KERNEL));
            if on(S_CLOCK) {
                places.push((CMD_SECTION + S_CLOCK, place(y, 0, of)));
                let effective = m.counters.series(0).filter(|_| m.counters.effective > 0);
                let lines: Vec<_> = [("Frequência média", Some(&m.extra_hist[8]), BLUE), ("Frequência efetiva", effective, 0xE67E22)].into_iter().filter_map(|(name, history, color)| Some((name, history?, color))).collect();
                self.group("Frequência do processador", &lines, Unit::Mhz, place(y, 0, of))?;
            }
            if on(S_KERNEL) {
                places.push((CMD_SECTION + S_KERNEL, place(y, of - 1, of)));
                let lines = [("Tempo privilegiado", &m.extra_hist[2], 0xC0392B), ("Tempo em DPC", &m.extra_hist[0], 0x8E44AD), ("Tempo em interrupções", &m.extra_hist[1], OLIVE)];
                self.group("Tempo do Windows e dos drivers", &lines, Unit::Percent, place(y, of - 1, of))?;
            }
            y += TITLE + band_height + 14.0;
        }

        // --- O ritmo do Windows, e o que está aberto ---------------------------
        if on(S_ACTIVITY) {
            places.push((CMD_SECTION + S_ACTIVITY, Rect { left, top: y, right, bottom: y + TITLE + band_height }));
            for (i, (name, series)) in [("Trocas de contexto", 10), ("Chamadas ao sistema", 11), ("Interrupções", 12)].into_iter().enumerate() {
                self.group(name, &[(name, &m.counters.hist[series], BLUE)], Unit::Rate, place(y, i, 3))?;
            }
            y += TITLE + band_height + 14.0;
        }
        if on(S_COUNTS) {
            places.push((CMD_SECTION + S_COUNTS, Rect { left, top: y, right, bottom: y + TITLE + band_height }));
            for (i, name) in ["Processos", "Threads", "Identificadores"].into_iter().enumerate() {
                self.group(name, &[(name, &m.extra_hist[5 + i], BLUE)], Unit::Count, place(y, i, 3))?;
            }
            y += TITLE + band_height + 14.0;
        }

        // --- RAM / swap e páginas faltantes ---------------------------------
        // Lado a lado; se só uma das duas está ligada, ela ocupa a largura toda.
        if on(S_MEMORY) {
            let end = if on(S_FAULTS) { left + half } else { right };
            places.push((CMD_SECTION + S_MEMORY, Rect { left, top: y, right: end, bottom: y + TITLE + band_height }));
            self.text("RAM / swap usadas", &gfx.title, left, y, end, y + TITLE, TEXT);
            let g = Rect { left, top: y + TITLE, right: end - AXIS, bottom: y + TITLE + band_height };
            // Escala fixa de 0 a 100 %: em memória importa o quanto falta para encher.
            let scale = 100.0;
            self.time_grid(g, false);
            self.curve(&m.ram_hist, scale, g, BLUE, true, "RAM usada", Unit::Percent)?;
            self.curve(&m.swap_hist, scale, g, OLIVE, false, "Swap usada", Unit::Percent)?;
            self.mark_leader(g, Measure::Memory);
            self.frame(g);
            self.axis(g, |f| format!("{:.0} %", scale * f));
            // A legenda diz também quem mais pesa em cada medida.
            let by_ram = largest(m, |p| p.working_set as f32);
            let by_commit = largest(m, |p| p.private_bytes as f32);
            self.legend(g, 0, BLUE, &format!("RAM: {:.0} %", m.ram_percent()), by_ram.map(|p| format!("{} {}", p.name, megabytes(p.working_set))));
            self.legend(g, 1, OLIVE, &format!("Swap: {:.0} %", m.swap_percent()), by_commit.map(|p| format!("{} {}", p.name, megabytes(p.private_bytes))));
        }
        if on(S_FAULTS) {
            let x = if on(S_MEMORY) { left + half + GAP } else { left };
            places.push((CMD_SECTION + S_FAULTS, Rect { left: x, top: y, right, bottom: y + TITLE + band_height }));
            self.text("Páginas faltantes", &gfx.title, x, y, right, y + TITLE, TEXT);
            let g = Rect { left: x, top: y + TITLE, right: right - AXIS, bottom: y + TITLE + band_height };
            let scale = self.peak(&m.faults_hist).max(100.0);
            self.time_grid(g, false);
            self.curve(&m.faults_hist, scale, g, BLUE, true, "Páginas faltantes", Unit::Rate)?;
            // As que foram ao disco: são estas que custam caro.
            self.curve(&m.counters.hist[8], scale, g, 0xC0392B, false, "Páginas lidas do disco", Unit::Rate)?;
            self.frame(g);
            self.axis(g, |f| thousands((scale * f) as u64));
            self.text(&format!("{} /s", thousands(m.faults as u64)), &gfx.left, g.left + 6.0, g.top + 2.0, g.right, g.top + 18.0, TEXT);
        }
        if on(S_MEMORY) || on(S_FAULTS) {
            y += TITLE + band_height + 14.0;
        }

        // --- A memória por estado ----------------------------------------------
        if on(S_COMPOSITION) {
            places.push((CMD_SECTION + S_COMPOSITION, Rect { left, top: y, right, bottom: y + composition }));
            self.composition(m, brief, left, right, y);
            y += composition;
        }

        // --- E/S do sistema -----------------------------------------------------
        if on(S_IO) {
            places.push((CMD_SECTION + S_IO, Rect { left, top: y, right, bottom: y + TITLE + band_height }));
            let third = (right - left - 2.0 * GAP) / 3.0;
            for (i, title) in ["Leituras E/S", "Gravações E/S", "Outros E/S"].into_iter().enumerate() {
                let x = left + i as f32 * (third + GAP);
                self.text(title, &gfx.title, x, y, x + third, y + TITLE, TEXT);
                let g = Rect { left: x, top: y + TITLE, right: x + third - AXIS, bottom: y + TITLE + band_height };
                let scale = self.peak(&m.io_hist[i]).max(1024.0);
                self.time_grid(g, false);
                self.curve(&m.io_hist[i], scale, g, BLUE, true, title, Unit::Bytes)?;
                if i < 2 {
                    self.mark_leader(g, Measure::Disk);
                }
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
            places.push((CMD_SECTION + S_DISKS, Rect { left, top: y, right, bottom: y + TITLE + band_height }));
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
            self.curve(read_hist, 100.0, g, read, true, "Carga em leituras", Unit::Percent)?;
            self.curve(write_hist, 100.0, g, write, false, "Carga em gravações", Unit::Percent)?;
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

        // --- Discos: quanto demoram a responder, e a velocidade ----------------
        if show_response {
            places.push((CMD_SECTION + S_RESPONSE, Rect { left, top: y, right, bottom: y + TITLE + band_height }));
            let area = place(y, 0, 2);
            let lines: Vec<_> = m.disks.disks.iter().filter_map(|disk| Some((disk, &m.disks.find(&disk.path)?.1[5]))).collect();
            let named: Vec<_> = lines.iter().enumerate().map(|(i, (disk, history))| (disk.name.trim_end_matches(':'), *history, PALETTE[i % PALETTE.len()])).collect();
            self.group("Tempo por operação dos discos", &named, Unit::Of(Kind::Time), area)?;
            let area = place(y, 1, 2);
            let chosen = m.disks.find(&layout.disk);
            let title = match chosen {
                Some((disk, _)) => format!("Disco {} — velocidade", disk.name.trim_start_matches("disco ").trim_end_matches(':')),
                None => "Todos os discos: velocidade".to_string(),
            };
            let [read, write] = chosen.map_or([&m.disks.total[0], &m.disks.total[1]], |(_, own)| [&own[2], &own[3]]);
            self.group(&title, &[("Lido", read, PALETTE[2]), ("Gravado", write, PALETTE[1])], Unit::Bytes, area)?;
            y += TITLE + band_height + 14.0;
        }

        // --- Rede: o que todas as placas recebem e enviam -----------------------
        if on(S_NETWORK) {
            places.push((CMD_SECTION + S_NETWORK, Rect { left, top: y, right, bottom: y + TITLE + band_height }));
            for (i, (title, history, color, side)) in [("Rede recebida", &m.extra_hist[3], BLUE, 0), ("Rede enviada", &m.extra_hist[4], GREEN, 1)].into_iter().enumerate() {
                let area = place(y, i, 2);
                self.group(title, &[(title, history, color)], Unit::Traffic, area)?;
                self.mark_leader(Rect { top: area.top + TITLE, ..area }, Measure::Network);
                if let Some(top) = largest(m, |p| p.net[side]).filter(|p| p.net[side] > 0.0) {
                    let label = format!("{}: {}", top.name, traffic(top.net[side] as f64));
                    self.text(&label, &gfx.left, area.left + 20.0, area.top + TITLE + 17.0, area.right - AXIS - 4.0, area.top + TITLE + 32.0, TEXT_DIM);
                }
            }
            y += TITLE + band_height + 14.0;
        }

        // --- Placas de vídeo: uma faixa por placa ----------------------------
        for (index, adapter) in cards {
            // Com uma placa só, tirar o gráfico dela é tirar a seção.
            places.push((if gpu_rows > 1 { CMD_GPU + index } else { CMD_SECTION + S_GPU }, Rect { left, top: y, right, bottom: y + TITLE + band_height }));
            self.gpu_band(m, adapter, left, right, y, band_height)?;
            y += TITLE + band_height + 14.0;
        }

        // --- Temperaturas e consumo: uma linha por dispositivo ----------------
        if show_sensors {
            places.push((CMD_SECTION + S_SENSORS, Rect { left, top: y, right, bottom: y + TITLE + band_height }));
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
        for (index, &which) in graphs.iter().enumerate() {
            let graph = &layout.graphs[which];
            let alone = index % 2 == 0 && index + 1 == graphs.len();
            let x = if index % 2 == 0 { left } else { left + half + GAP };
            let end = if index % 2 == 1 || alone { right } else { left + half };
            self.text(&graph_title(which), &gfx.title, x, y, end, y + TITLE, TEXT);
            let g = Rect { left: x, top: y + TITLE, right: end - AXIS, bottom: y + TITLE + band_height };
            self.custom(m, graph, g)?;
            // O botão direito vale no gráfico e no título dele.
            places.push(((which + 1) * CMD_GRAPH + CMD_GRAPH_REMOVE, Rect { left: x, top: y, right: end, bottom: g.bottom }));
            if index % 2 == 1 || alone {
                y += TITLE + band_height + 14.0;
            }
        }
        Ok(y)
    }

    /// Um gráfico com uma ou mais curvas da mesma medida e, na legenda, o valor de agora.
    /// `area` inclui o título e a régua.
    fn group(&mut self, title: &str, lines: &[(&str, &History, u32)], unit: Unit, area: Rect) -> Result<()> {
        let gfx = self.gfx;
        self.text(title, &gfx.title, area.left, area.top, area.right, area.top + TITLE, TEXT);
        let g = Rect { left: area.left, top: area.top + TITLE, right: area.right - AXIS, bottom: area.bottom };
        let peak = lines.iter().map(|(_, history, _)| self.peak(history)).fold(0.0, f32::max);
        let scale = match unit {
            Unit::Percent => percent_scale(peak),
            Unit::Bytes | Unit::Traffic => peak.max(1024.0),
            Unit::Of(_) => (peak * 1.1).max(1.0),
            _ => (peak * 1.1).max(10.0),
        };
        self.time_grid(g, false);
        for (i, (name, history, color)) in lines.iter().enumerate() {
            self.curve(history, scale, g, *color, i == 0 && (lines.len() == 1 || unit != Unit::Of(Kind::Time)), name, unit)?;
        }
        self.frame(g);
        self.axis(g, |f| unit_text(unit, scale * f));
        let entries: Vec<(u32, String)> = lines.iter().map(|(name, history, color)| (*color, format!("{name}: {}", history.last().map_or("—".to_string(), |now| unit_text(unit, now))))).collect();
        self.legend_rows(g, &entries);
        Ok(())
    }

    /// Os gráficos da página Rede (o resto está na lista, embaixo deles): o que
    /// se recebe e o que se envia, da interface escolhida ou da soma das
    /// placas, e em "Todas", um por interface. Devolve a altura do conteúdo.
    fn network(&mut self, m: &Metrics, view: &NetView, width: f32, height: f32) -> Result<f32> {
        if !view.shows_graphs() && !view.shows_list() {
            self.notice(&["Nenhuma parte da página à mostra.", "Clique com o botão direito para escolher o que mostrar."], width, height);
            return Ok(height.min(48.0));
        }
        let (left, right) = (MARGIN, (width - MARGIN).max(MARGIN + 200.0));
        let (blocks, total) = (view.blocks(&m.net.adapters), view.draws_total(&m.net.adapters));
        // A altura da janela é a da divisória: os gráficos se ajustam a ela.
        let (graph, block, content) = net_sizes(right - left, total, blocks.len(), Some(height));
        if !total && blocks.is_empty() {
            self.notice(&["Nenhuma placa de rede passa pelos filtros."], width, height);
            return Ok(content.min(height));
        }
        let packets = view.unit == 2;
        // As placas do filtro; as virtuais repetem o que passa pelas de verdade, e só
        // contam se não há nenhuma destas.
        let mut picked: Vec<&crate::netinfo::Adapter> = m.net.adapters.iter().filter(|a| view.narrows() && view.draws(a)).collect();
        if picked.iter().any(|a| a.hardware) {
            picked.retain(|a| a.hardware);
        }
        let one = m.net.adapters.iter().find(|a| a.name == view.interface).or_else(|| picked.first().copied().filter(|_| picked.len() == 1));
        let empty = History::new();
        let summed = (picked.len() > 1 && total).then(|| {
            let of = |series: fn(&crate::netinfo::Adapter) -> &History| History::sum(&picked.iter().map(|a| series(a)).collect::<Vec<_>>());
            let now = |rate: fn(&crate::netinfo::Adapter) -> f64| picked.iter().map(|a| rate(a)).sum::<f64>();
            if packets {
                (of(|a| &a.history_packets_down), of(|a| &a.history_packets_up), (now(|a| a.packets_down), now(|a| a.packets_up)), 0.0)
            } else {
                (of(|a| &a.history_down), of(|a| &a.history_up), (now(|a| a.down), now(|a| a.up)), now(|a| if a.connected { a.speed as f64 } else { 0.0 }))
            }
        });
        let several = crate::lang::tr(&format!("as {} placas do filtro", picked.len())).into_owned();
        let (name, down, up, now, capacity) = match (one, packets) {
            _ if summed.is_some() => {
                let (down, up, now, capacity) = summed.as_ref().unwrap();
                (several.as_str(), down, up, *now, *capacity)
            }
            (Some(a), false) => (a.name.as_str(), &a.history_down, &a.history_up, (a.down, a.up), a.speed as f64),
            (Some(a), true) => (a.name.as_str(), &a.history_packets_down, &a.history_packets_up, (a.packets_down, a.packets_up), 0.0),
            (None, _) => {
                let (down, up, now) = if packets {
                    let history = |of: &'static str| match of {
                        "down" => m.net.history_packets_down.as_ref(),
                        _ => m.net.history_packets_up.as_ref(),
                    };
                    (history("down").unwrap_or(&empty), history("up").unwrap_or(&empty), (m.net.packets_down, m.net.packets_up))
                } else {
                    (&m.extra_hist[3], &m.extra_hist[4], (m.net_down, m.net_up))
                };
                let capacity = m.net.adapters.iter().filter(|a| a.hardware && a.connected).map(|a| a.speed as f64).sum();
                ("todas as placas", down, up, now, capacity)
            }
        };
        let mut y = if total { self.net_pair(name, [(down, now.0, BLUE), (up, now.1, GREEN)], view, left, right, capacity, graph)? } else { NET_TOP };
        let gfx = self.gfx;
        let side = right - left >= NET_SIDE;
        let half = if side { ((right - left - 24.0) / 2.0).floor() } else { right - left };
        for (i, a) in blocks.iter().enumerate() {
            let x = if side && i % 2 == 1 { left + half + 24.0 } else { left };
            // A última, sem par, fica com a linha toda.
            let end = if i % 2 == 0 && i + 1 == blocks.len() { right } else { x + half };
            self.text(&format!("{} — {}", a.name, a.description), &gfx.title, x, y, end - 190.0, y + TITLE, TEXT);
            let state = format!("{} · {}", a.kind, state_text(a));
            self.text(&state, &gfx.right, end - 186.0, y + 4.0, end, y + TITLE, if a.connected { TEXT } else { TEXT_DIM });
            let g = Rect { left: x, top: y + TITLE, right: end - AXIS, bottom: y + TITLE + block };
            let series = if packets { [(&a.history_packets_down, BLUE, "Recebido"), (&a.history_packets_up, GREEN, "Enviado")] } else { [(&a.history_down, BLUE, "Recebido"), (&a.history_up, GREEN, "Enviado")] };
            self.net_graph(g, &series, view, false, None, a.speed as f64)?;
            // Azul recebe, verde envia.
            let speed = a.speed as f64;
            let (down, up) = if packets { (a.packets_down, a.packets_up) } else { (a.down, a.up) };
            self.legend(g, 0, BLUE, &format!("Recebendo: {}", net_now(view.measure(), down, speed)), None);
            self.legend(g, 1, GREEN, &format!("Enviando: {}", net_now(view.measure(), up, speed)), None);
            if !side || i % 2 == 1 {
                y += TITLE + block + 14.0;
            }
        }
        Ok(content)
    }

    /// Recebido e enviado, na mesma escala, para dar para comparar; lado a lado
    /// se couber. Devolve onde terminou.
    #[allow(clippy::too_many_arguments)]
    fn net_pair(&mut self, name: &str, both: [(&History, f64, u32); 2], view: &NetView, left: f32, right: f32, capacity: f64, height: f32) -> Result<f32> {
        let gfx = self.gfx;
        let mut y = NET_TOP;
        let peak = self.peak(both[0].0).max(self.peak(both[1].0));
        let side = right - left >= NET_SIDE;
        let gap = AXIS + 20.0;
        let width = if side { ((right - left - AXIS - gap) / 2.0).floor() } else { right - left - AXIS };
        for (i, (history, current, color)) in both.into_iter().enumerate() {
            let x = if side { left + i as f32 * (width + gap) } else { left };
            let title = if i == 0 { "Recebido" } else { "Enviado" };
            self.text(&format!("{title} — {name}"), &gfx.title, x, y, x + width, y + TITLE, TEXT);
            let g = Rect { left: x, top: y + TITLE, right: x + width, bottom: y + TITLE + height };
            self.net_graph(g, &[(history, color, title)], view, true, Some(peak), capacity)?;
            let label = format!("Agora: {}   ·   Pico no período: {}", net_now(view.measure(), current, capacity), net_now(view.measure(), self.peak(history) as f64, capacity));
            self.text(&label, &gfx.left, g.left + 6.0, g.top + 2.0, g.right, g.top + 18.0, TEXT);
            if !side || i == 1 {
                y = g.bottom + NET_FOOT;
            }
        }
        Ok(y)
    }

    /// Um gráfico de rede no tipo, na medida e na escala escolhidos. As séries
    /// vêm em bytes (ou pacotes) por segundo; `peak` fixa o topo da escala
    /// quando dois gráficos precisam ser comparáveis.
    /// `capacity` é a velocidade da placa em bits por segundo (0 = desconhecida).
    #[allow(clippy::too_many_arguments)]
    fn net_graph(&mut self, g: Rect, series: &[(&History, u32, &str)], view: &NetView, labels: bool, peak: Option<f32>, capacity: f64) -> Result<()> {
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
        let peak = peak.unwrap_or_else(|| series.iter().map(|(h, ..)| self.peak(h)).fold(0.0, f32::max));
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
        self.style = view.style.min(STYLES.len() - 1) as u8;
        for (i, (history, color, name)) in series.iter().enumerate() {
            let say = |v: f32| net_now(view.measure(), v as f64, 0.0);
            self.plot(history, g, &Look { name: name.to_string(), color: *color, main: i == 0 || self.style == 2, map: &map, say: &say })?;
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
        let (kind, usage, memory) = if adapter.npu { ("NPU", "Uso da NPU", "Memória da NPU") } else { ("GPU", "Uso de GPU", "Memória da GPU") };
        self.text(&format!("{kind} — {}", adapter.name), &gfx.title, left, y, usage_end, y + TITLE, TEXT);
        let g = Rect { left, top: y + TITLE, right: usage_end - AXIS, bottom: y + TITLE + height };
        let peak = adapter.engines.iter().map(|e| self.peak(&e.hist)).fold(self.peak(&adapter.usage_hist), f32::max);
        let scale = percent_scale(peak);
        self.time_grid(g, false);
        self.curve(&adapter.usage_hist, scale, g, BLUE, true, usage, Unit::Percent)?;
        // Com mais de uma placa o registro não diz em qual foi.
        if m.gpus.adapters.len() == 1 && !adapter.npu {
            self.mark_leader(g, Measure::Gpu);
        }
        let mut entries = vec![(BLUE, format!("Total: {:.0} %", adapter.usage))];
        // Um traço por tipo só quando há mais de um (senão repetiria o total).
        if adapter.engines.len() > 1 {
            for (i, engine) in adapter.engines.iter().enumerate() {
                let color = PALETTE[(i + 1) % PALETTE.len()];
                self.curve(&engine.hist, scale, g, color, false, &engine.name, Unit::Percent)?;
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
        self.text(memory, &gfx.title, x, y, end, y + TITLE, TEXT);
        let g = Rect { left: x, top: y + TITLE, right: end - AXIS, bottom: y + TITLE + height };
        self.time_grid(g, false);
        self.curve(&adapter.dedicated_hist, 100.0, g, BLUE, !adapter.integrated, "Memória dedicada", Unit::Percent)?;
        self.curve(&adapter.shared_hist, 100.0, g, OLIVE, adapter.integrated, "Memória compartilhada", Unit::Percent)?;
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
            let scale = (self.peak(&adapter.temperature_hist) * 1.1).max(100.0);
            self.time_grid(g, false);
            self.curve(&adapter.temperature_hist, scale, g, 0xC0392B, true, "Temperatura", Unit::Celsius)?;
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
        let peak = tracks.iter().map(|track| self.peak(&track.hist)).fold(0.0, f32::max);
        let scale = if unit == Unit::Percent { 100.0 } else if unit == Unit::Celsius { (peak * 1.1).max(100.0) } else { (peak * 1.1).max(10.0) };
        self.time_grid(g, false);
        let mut entries = Vec::with_capacity(tracks.len());
        for (i, track) in tracks.iter().enumerate() {
            let color = PALETTE[i % PALETTE.len()];
            // Dispositivos lado a lado são sempre linhas; um só segue o tipo escolhido.
            self.curve(&track.hist, scale, g, color, tracks.len() == 1, &track.name, unit)?;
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
                .map(|history| self.peak(history))
                .fold(0.0, f32::max);
            let scale = match unit {
                Unit::Percent => percent_scale(peak),
                Unit::Bytes => peak.max(1024.0),
                Unit::Celsius => (peak * 1.1).max(100.0),
                Unit::Volts | Unit::Amps | Unit::Of(_) => (peak * 1.1).max(1.0),
                _ => (peak * 1.1).max(10.0),
            };
            let color = PALETTE[slot % PALETTE.len()];
            self.curve(history, scale, g, color, slot == 0, &series_label(m, id), unit)?;
            let consumed = match id.as_str() {
                "cpu" => Some(Measure::Cpu),
                "ram" | "swap" => Some(Measure::Memory),
                "read" | "write" => Some(Measure::Disk),
                "down" | "up" => Some(Measure::Network),
                "gpu" => Some(Measure::Gpu),
                _ => core_of(id).map(|_| Measure::Cpu),
            };
            if let Some(consumed) = consumed {
                self.mark_leader(g, consumed);
            }
            first_scale.get_or_insert((unit, scale));

            // Legenda: quadradinho, nome e valor atual, em colunas.
            let columns = (((g.right - g.left) / 170.0).floor() as usize).max(1);
            let column = (g.right - g.left - 8.0) / columns as f32;
            let (left, top) = (g.left + 6.0 + (slot % columns) as f32 * column, g.top + 3.0 + (slot / columns) as f32 * 14.0);
            if top + 14.0 < g.bottom {
                self.fill(Rect { left, top: top + 3.0, right: left + 9.0, bottom: top + 12.0 }, rgb(color, 1.0));
                let now = history.last().filter(|_| present).map_or("—".to_string(), |now| unit_text(unit, now));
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

    /// Linhas verticais nas horas cheias do período e, embaixo delas, os rótulos.
    fn time_grid(&mut self, g: Rect, labels: bool) {
        let gfx = self.gfx;
        let now = unsafe { GetLocalTime() };
        let span = plot::seconds(self.period);
        if span <= 0.0 {
            return;
        }
        // Largura de um segundo.
        let dx = (g.right - g.left) / span;
        // Uma linha a cada tantos segundos: no máximo doze.
        let step = plot::STEPS.into_iter().find(|step| span / *step as f32 <= 12.0).unwrap_or(86_400);
        let second_of_day = now.wHour as i32 * 3600 + now.wMinute as i32 * 60 + now.wSecond as i32;
        // Rótulos a cada tantas linhas, para não encavalarem.
        let every = (52.0 / (step as f32 * dx)).ceil().max(1.0) as i32;
        for k in 0.. {
            // A leitura mais nova tem idade 0; a hora cheia mais próxima ficou um pouco atrás.
            let age = second_of_day % step + step * k;
            if age as f32 >= span {
                break;
            }
            let x = (g.right - age as f32 * dx).round();
            self.fill(Rect { left: x, top: g.top, right: x + 1.0, bottom: g.bottom }, GRID);
            let at = (second_of_day - age).rem_euclid(86_400);
            if labels && at / step % every == 0 && x - 20.0 >= g.left && x + 20.0 <= g.right {
                let text = if step < 60 { format!("{:02}:{:02}:{:02}", at / 3600, at / 60 % 60, at % 60) } else { format!("{:02}:{:02}", at / 3600, at / 60 % 60) };
                self.text(&text, &gfx.center, x - 26.0, g.bottom + 2.0, x + 26.0, g.bottom + 17.0, TEXT_DIM);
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
            brush.SetColor(&rgb(color, if self.faint { 0.35 } else { 1.0 }));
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

pub fn decimal(v: f64, places: usize) -> String {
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
        // O "×" no canto do gráfico sob o mouse o tira da página.
        WM_LBUTTONDOWN => {
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;
            let at = |shift: usize| ((lparam.0 >> shift) & 0xFFFF) as i16 as f32 * 96.0 / dpi;
            let (x, y) = (at(0), at(16));
            let removal = with_app(|app| {
                let perf = &app.window.as_ref()?.perf;
                let y = y + perf.scroll;
                perf.places.iter().find(|(_, area)| inside(*area, x, y) && inside(cross(*area), x, y)).map(|place| place.0)
            });
            if let Some(Some(removal)) = removal {
                command(hwnd, removal);
                crate::window::refresh_now();
            }
            LRESULT(0)
        }
        // O valor de cada curva onde o mouse está.
        WM_MOUSEMOVE | WM_MOUSELEAVE => {
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;
            let at = |shift: usize| ((lparam.0 >> shift) & 0xFFFF) as i16 as f32 * 96.0 / dpi;
            let mouse = (msg == WM_MOUSEMOVE).then(|| (at(0), at(16)));
            let changed = with_app(|app| {
                let perf = &mut app.window.as_mut()?.perf;
                if perf.mouse == mouse {
                    return None;
                }
                let entered = perf.mouse.is_none();
                perf.mouse = mouse;
                Some(entered)
            });
            if let Some(Some(entered)) = changed {
                if entered {
                    let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = unsafe { TrackMouseEvent(&mut track) };
                }
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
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
        // "Sistema" é de quem não é de mais ninguém: só as contagens do Windows inteiro.
        for def in &SERIES {
            assert_eq!(series_subject(def.key) == "Sistema", matches!(def.key, "processes" | "threads" | "handles"), "{}", def.key);
        }
        assert_eq!(SERIES[25 + counters::EFFECTIVE].key, "effective");
        assert_eq!((SERIES[25 + counters::COMPRESSED].key, SERIES[25 + counters::QUEUE].key), ("compressed", "queue"));
        for (family, measure, ..) in DEVICE_SERIES {
            assert_ne!(series_subject(&format!("{family}:{measure}:x:y")), "Sistema", "{family}");
        }
        let catalog = include_str!("../idiomas/en.po");
        for subject in SERIES_SUBJECTS {
            assert!(catalog.lines().any(|line| line == format!("msgid \"{subject}\"")), "{subject}");
        }
    }
}
