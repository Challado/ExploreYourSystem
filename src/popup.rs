//! O popup que aparece ao passar o mouse no ícone do tray: um painel compacto
//! de barras, num canto da tela (o de baixo à direita, se nada foi escolhido).
//! Quais linhas e sensores aparecem, o lado, o tema, a transparência e o modo de exibição vêm das configurações, que o
//! usuário muda pelo link "Configurações" do próprio popup.
//!
//! Desenhado com Direct2D, pelo alvo de `perf::hwnd_target`: por software
//! (o padrão, que não acorda a placa dedicada de um notebook só para meia
//! dúzia de barras) ou pela placa de vídeo quando a opção de desenhar pela
//! GPU está ligada. O render target existe apenas enquanto o popup está visível.

use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory, ID2D1Factory,
    ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint, PAINTSTRUCT,
};
use windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, GetCursorPos, HWND_BOTTOM, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
    LWA_ALPHA, LoadCursorW, MA_NOACTIVATE, RegisterClassExW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetCursor, SetLayeredWindowAttributes, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Result, w};
use windows_numerics::Vector2;

use crate::compat::GetDpiForMonitor;
use crate::metrics::{History, Metrics, RECENT, Rank};
use crate::settings::{Line, Mode, PopupSettings, Side, Theme};

// --- Layout, em DIPs (1/96 de polegada) -----------------------------------

const WIDTH: f32 = 332.0;
const PAD: f32 = 12.0;
const TITLE: f32 = 25.0;
const ROW: f32 = 19.0;
const TOP_ROW: f32 = 16.0;
/// Colunas: rótulo | barra | valor.
const BAR_LEFT: f32 = 146.0;
const BAR_RIGHT: f32 = 256.0;
const BAR_HEIGHT: f32 = 11.0;
/// Distância entre o popup e as bordas da área de trabalho.
const MARGIN: f32 = 6.0;
/// Largura reservada, à direita do título, para o link de configurações.
const LINK_WIDTH: f32 = 96.0;

// --- Cores ----------------------------------------------------------------

const fn rgb(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a,
    }
}

struct Palette {
    background: D2D1_COLOR_F,
    text: D2D1_COLOR_F,
    text_dim: D2D1_COLOR_F,
    link: D2D1_COLOR_F,
    bar_frame: D2D1_COLOR_F,
    bar_fill: D2D1_COLOR_F,
    bar_tick: D2D1_COLOR_F,
    /// Cor da curva de histórico dentro da barra de CPU.
    curve: u32,
    /// Borda da janela, como COLORREF (0x00BBGGRR).
    border: u32,
}

const DARK: Palette = Palette {
    background: rgb(0x1A1A1A, 1.0),
    text: rgb(0xFFFFFF, 0.94),
    text_dim: rgb(0xFFFFFF, 0.62),
    link: rgb(0x8AB4F8, 1.0),
    bar_frame: rgb(0xFFFFFF, 0.40),
    bar_fill: rgb(0xFFFFFF, 0.62),
    bar_tick: rgb(0xFFFFFF, 0.20),
    curve: 0xFFC83D,
    border: 0x00404040,
};

const LIGHT: Palette = Palette {
    background: rgb(0xF6F6F6, 1.0),
    text: rgb(0x000000, 0.90),
    text_dim: rgb(0x000000, 0.62),
    link: rgb(0x0B57D0, 1.0),
    bar_frame: rgb(0x000000, 0.45),
    bar_fill: rgb(0x000000, 0.50),
    bar_tick: rgb(0x000000, 0.15),
    curve: 0xB86E00,
    border: 0x00BDBDBD,
};

fn palette(theme: Theme) -> &'static Palette {
    match theme {
        Theme::Dark => &DARK,
        Theme::Light => &LIGHT,
    }
}

/// O endereço de rede escolhido com um clique na linha dele.
pub const ADDRESS_KEY: &str = "popup.address.chosen";

/// O disco da linha de carga: o do ícone de disco ou, sem escolha, o mais ocupado.
fn chosen_disk<'a>(m: &'a Metrics, s: &PopupSettings) -> Option<&'a crate::diskload::Load> {
    m.disks.find(&s.devices.disk).map(|(disk, _)| disk).or_else(|| m.disks.busiest())
}

/// O rótulo de uma linha: o comum ou, com um dispositivo escolhido, com o
/// começo do nome dele, o quanto cabe antes da barra.
fn of_device(common: &str, kind: &str, name: Option<&str>) -> String {
    const ROOM: usize = 20;
    let Some(name) = name else { return common.to_string() };
    format!("{kind} ({}):", shortened(name, ROOM - kind.len() - 4))
}

/// O nome de um sensor na linha dele: com o dispositivo, se é preciso e cabe.
fn sensor_label(sensor: &crate::metrics::Picked) -> String {
    const ROOM: usize = 20;
    let name = shortened(&sensor.name, ROOM);
    match ROOM.saturating_sub(name.chars().count() + 3) {
        room if room >= 4 && !sensor.device.is_empty() => format!("{name} ({}):", shortened(&sensor.device, room)),
        _ => format!("{name}:"),
    }
}

fn shortened(name: &str, room: usize) -> String {
    let name = &*crate::lang::tr(name);
    if name.chars().count() > room { format!("{}…", name.chars().take(room - 1).collect::<String>().trim_end()) } else { name.to_string() }
}

/// Quantos processos a lista mostra: as escolhas do menu e das Opções.
pub fn counts() -> Vec<String> {
    (0..=crate::settings::MAX_TOP).map(|n| if n == 0 { "Nenhum".to_string() } else { n.to_string() }).collect()
}

/// Uma faixa do popup, de cima para baixo.
#[derive(Clone, Copy)]
enum Item {
    Title,
    Frequency,
    Cpu,
    /// Lista dos maiores consumidores, com este número de linhas, sob a linha do que os escolhe.
    Top(u8),
    Memory,
    Swap,
    /// O disco do ícone de disco: o escolhido ou o mais ocupado.
    Disk,
    /// A placa do ícone de GPU: a escolhida ou a mais ocupada.
    Gpu,
    Network,
    Battery,
    BatteryTime,
    ChargeRate,
    /// Sem sensor escolhido no ícone deles: o disco e a placa mais quentes e o
    /// processador.
    Heat,
    /// Um dos sensores dos ícones deles (posição em `Devices::sensors`), se algum foi escolhido.
    Sensor(usize),
    /// Uma fonte de sensores externos (posição em `Devices::outside`): o nome e, no clima, o céu.
    Source(usize),
    /// Um dos dois sensores do ícone dela, logo abaixo.
    Outside(usize, usize),
    /// Um dos sensores escolhidos só para o popup (posição em `PopupSettings::sensors`).
    Chosen(usize),
    Address,
    Gap,
    Uptime,
    Idle,
}

impl Item {
    fn height(self) -> f32 {
        match self {
            Item::Title => TITLE,
            Item::Top(n) => n as f32 * TOP_ROW + 4.0,
            Item::Gap => 6.0,
            _ => ROW,
        }
    }
}

/// O que o popup mostra agora, conforme as configurações e a máquina (as
/// linhas de bateria só existem onde há bateria).
fn plan(s: &PopupSettings, m: &Metrics) -> Vec<Item> {
    let mut items = vec![Item::Title];
    let mut add = |line: Line, item: Item| {
        if s.shows(line) {
            items.push(item);
        }
    };
    add(Line::Frequency, Item::Frequency);
    add(Line::Cpu, Item::Cpu);
    // A lista vale mesmo com a linha do assunto dela escondida.
    let ranked = |items: &mut Vec<Item>, rank: Rank| {
        if s.top > 0 && s.rank == rank {
            items.push(Item::Top(s.top));
        }
    };
    ranked(&mut items, Rank::Cpu);
    let mut add = |line: Line, item: Item| {
        if s.shows(line) {
            items.push(item);
        }
    };
    add(Line::Memory, Item::Memory);
    ranked(&mut items, Rank::Memory);
    if s.shows(Line::Swap) {
        items.push(Item::Swap);
    }
    if chosen_disk(m, s).is_some() && s.shows(Line::Disk) {
        items.push(Item::Disk);
    }
    ranked(&mut items, Rank::Disk);
    if !m.gpus.adapters.is_empty() && s.shows(Line::Gpu) {
        items.push(Item::Gpu);
    }
    ranked(&mut items, Rank::Gpu);
    let mut add = |line: Line, item: Item| {
        if s.shows(line) {
            items.push(item);
        }
    };
    if s.devices.sensors.iter().any(|(_, saved)| !saved.is_empty()) {
        for (at, (place, saved)) in s.devices.sensors.iter().enumerate() {
            // O que já tem a sua própria linha não aparece duas vezes.
            if m.sensors.find(saved).is_some_and(|probe| s.sensors.contains(&probe.key)) {
                continue;
            }
            // Um automático sem leitura não tem o que mostrar; um escolhido, sim: "—".
            if m.picked_sensor(saved, *place).is_some_and(|sensor| sensor.now.is_some() || !sensor.title.is_empty() || sensor.hist.is_none()) {
                add(Line::Heat, Item::Sensor(at));
            }
        }
    } else if m.sensors.disk_now.is_some() || m.sensors.cpu_now.is_some() || m.gpus.temperature() > 0.0 {
        add(Line::Heat, Item::Heat);
    }
    if s.shows(Line::Outside) {
        for (at, source) in s.devices.outside.iter().enumerate().filter(|(_, source)| source.on && source.popup) {
            items.push(Item::Source(at));
            // Os que já têm a sua própria linha não aparecem duas vezes.
            items.extend((0..source.places.len()).filter(|place| !s.sensors.contains(&source.places[*place]) && m.picked_sensor(&source.places[*place], *place).is_some()).map(|place| Item::Outside(at, place)));
        }
    }
    items.extend((0..s.sensors.len()).map(Item::Chosen));
    let mut add = |line: Line, item: Item| {
        if s.shows(line) {
            items.push(item);
        }
    };
    add(Line::Network, Item::Network);
    ranked(&mut items, Rank::Network);
    let mut add = |line: Line, item: Item| {
        if s.shows(line) {
            items.push(item);
        }
    };
    if m.battery.is_some() {
        add(Line::Battery, Item::Battery);
        add(Line::BatteryTime, Item::BatteryTime);
        add(Line::ChargeRate, Item::ChargeRate);
    }
    add(Line::Address, Item::Address);
    if s.shows(Line::Uptime) || s.shows(Line::Idle) {
        if items.len() > 1 {
            items.push(Item::Gap);
        }
        if s.shows(Line::Uptime) {
            items.push(Item::Uptime);
        }
        if s.shows(Line::Idle) {
            items.push(Item::Idle);
        }
    }
    items
}

/// Altura total do popup, em DIPs.
fn height(items: &[Item]) -> f32 {
    (PAD - 2.0) + items.iter().map(|i| i.height()).sum::<f32>() + PAD - 2.0
}

/// A escala em que `tall` DIPs, mais as margens, cabem em `room` pixels: a do
/// monitor, ou menos.
fn fits(tall: f32, room: f32, dpi: f32) -> f32 {
    dpi.min(room * 96.0 / (tall + 2.0 * MARGIN))
}

/// Onde o mouse está, para efeito de clique.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Nothing,
    /// O link "Configurações".
    Settings,
    /// A linha do endereço de rede (o clique passa para a próxima interface).
    Address,
}

pub struct Popup {
    hwnd: HWND,
    visible: bool,
    dpi: f32,
    rect: RECT,
    gfx: Option<Gfx>,
    target: Option<Target>,
    scratch: Vec<u16>,
    /// Faixa vertical (em DIPs) da linha de endereço na última pintura.
    address_row: Option<(f32, f32)>,
}

/// Fábricas e formatos de texto: criados no primeiro uso e mantidos.
struct Gfx {
    d2d: ID2D1Factory,
    left: IDWriteTextFormat,
    left_bold: IDWriteTextFormat,
    right: IDWriteTextFormat,
}

/// Recursos presos à janela: só existem com o popup visível.
struct Target {
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    /// O valor de `perf::gpu_epoch` com que foi criado.
    epoch: u32,
}

impl Popup {
    pub fn create(instance: HINSTANCE) -> Result<Self> {
        let class = w!("ExploreYourSystemPopup");
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            // NOACTIVATE: o popup nunca rouba o foco de quem o usuário está usando.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )?;
            // Cantos levemente arredondados no Windows 11; ignorado no 10.
            let corner = DWMWCP_ROUNDSMALL;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const _,
                size_of_val(&corner) as u32,
            );

            Ok(Self {
                hwnd,
                visible: false,
                dpi: 96.0,
                rect: RECT::default(),
                gfx: None,
                target: None,
                scratch: Vec::with_capacity(64),
                address_row: None,
            })
        }
    }

    /// Aplica à janela o que depende das configurações: transparência e borda.
    pub fn apply(&self, s: &PopupSettings) {
        let opacity = (s.opacity() * 255 / 100) as u8;
        let border = palette(s.theme).border;
        unsafe {
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), opacity, LWA_ALPHA);
            let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_BORDER_COLOR, &border as *const _ as *const _, 4);
        }
    }

    /// O tamanho atual da janela ainda serve para o que há a mostrar?
    pub fn fits(&self, metrics: &Metrics, s: &PopupSettings) -> bool {
        let wanted = (height(&plan(s, metrics)) * self.dpi / 96.0).round() as i32;
        self.rect.bottom - self.rect.top == wanted
    }

    /// O que há sob o ponto (em pixels, relativo à janela).
    pub fn hit(&self, x: i32, y: i32) -> Hit {
        let (x, y) = (x as f32 * 96.0 / self.dpi, y as f32 * 96.0 / self.dpi);
        let top = PAD - 2.0;
        if x >= WIDTH - PAD - LINK_WIDTH && x <= WIDTH - PAD && y >= top && y <= top + ROW {
            return Hit::Settings;
        }
        match self.address_row {
            Some((a, b)) if y >= a && y < b && x >= PAD && x <= WIDTH - PAD => Hit::Address,
            _ => Hit::Nothing,
        }
    }

    /// `hit` para onde o cursor está agora.
    fn hit_cursor(&self) -> Hit {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        self.hit(p.x - self.rect.left, p.y - self.rect.top)
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Retângulo do popup na tela, em pixels.
    pub fn rect(&self) -> RECT {
        self.rect
    }

    /// Mostra o popup no canto escolhido (sem escolha, o da direita) do monitor onde está o ícone
    /// (`icon`, em pixels de tela), ou do monitor principal se ele for desconhecido.
    pub fn show(&mut self, icon: Option<RECT>, metrics: &Metrics, s: &PopupSettings) {
        let (work, dpi) = unsafe {
            let monitor = match icon {
                Some(r) => MonitorFromPoint(
                    POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 },
                    MONITOR_DEFAULTTONEAREST,
                ),
                None => MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
            };
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(monitor, &mut info);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            (info.rcWork, dx as f32)
        };
        // Numa tela baixa demais para as linhas pedidas, tudo encolhe junto.
        let dpi = self::fits(height(&plan(s, metrics)), (work.bottom - work.top) as f32, dpi);
        let scale = dpi / 96.0;
        let px = |dip: f32| (dip * scale).round() as i32;

        let (w, h) = (px(WIDTH), px(height(&plan(s, metrics))));
        let margin = px(MARGIN);
        let x = if s.side == Side::Left { work.left + margin } else { work.right - w - margin };
        // Barra de tarefas no topo: o canto que acompanha o ícone é o de cima.
        let taskbar_on_top = icon.is_some_and(|r| r.bottom <= work.top);
        let y = if taskbar_on_top { work.top + margin } else { work.bottom - h - margin };

        // Tamanho ou DPI diferentes pedem um render target novo.
        let resized = self.rect.right - self.rect.left != w || self.rect.bottom - self.rect.top != h;
        if self.target.as_ref().is_some_and(|t| t.epoch != crate::perf::gpu_epoch()) {
            self.release();
        }
        if resized || self.dpi != dpi {
            self.target = None;
        }
        self.dpi = dpi;
        self.rect = RECT { left: x, top: y, right: x + w, bottom: y + h };
        self.visible = true;
        // "Atrás das janelas" tira a janela do grupo das sempre-visíveis e a põe no fundo da pilha.
        let after = if s.mode == Mode::OnBottom { HWND_BOTTOM } else { HWND_TOPMOST };
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(after), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        // Pinta já, para a janela não aparecer vazia até o próximo WM_PAINT.
        self.paint(metrics, s);
    }

    /// Solta o alvo e a fábrica do Direct2D (a opção da GPU mudou).
    pub fn release(&mut self) {
        self.target = None;
        self.gfx = None;
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.target = None; // devolve a memória do render target
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn paint(&mut self, metrics: &Metrics, s: &PopupSettings) {
        if !self.visible {
            return;
        }
        if self.target.as_ref().is_some_and(|t| t.epoch != crate::perf::gpu_epoch()) {
            self.release();
        }
        if let Err(e) = self.try_paint(metrics, s) {
            // Alvo perdido (troca de driver, sessão remota…): recria no próximo
            // quadro; a GPU que falha devolve o desenho à CPU.
            crate::perf::draw_failed(e.code());
            self.target = None;
        }
    }

    fn try_paint(&mut self, m: &Metrics, s: &PopupSettings) -> Result<()> {
        if self.gfx.is_none() {
            self.gfx = Some(Gfx::new()?);
        }
        let gfx = self.gfx.as_ref().unwrap();
        if self.target.is_none() {
            let (w, h) = (self.rect.right - self.rect.left, self.rect.bottom - self.rect.top);
            self.target = Some(Target::new(&gfx.d2d, self.hwnd, w as u32, h as u32, self.dpi)?);
        }
        let target = self.target.as_ref().unwrap();
        let p = palette(s.theme);
        let mut c = Canvas { gfx, target, palette: p, scratch: &mut self.scratch };

        unsafe {
            target.rt.BeginDraw();
            target.rt.Clear(Some(&p.background));
        }

        let (left, right) = (PAD, WIDTH - PAD);
        let detail = m.has_detail();
        let mut y = PAD - 2.0;
        self.address_row = None;

        for item in plan(s, m) {
            match item {
                Item::Title => {
                    let title = concat!("Explore your System ", env!("CARGO_PKG_VERSION"));
                    c.text(title, &gfx.left_bold, left, right - LINK_WIDTH, y, ROW, p.text);
                    c.text("Configurações", &gfx.right, right - LINK_WIDTH, right, y, ROW, p.link);
                }
                Item::Frequency => {
                    c.text("Frequência na CPU:", &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                    let ratio = if m.mhz_max > 0 { m.mhz as f32 / m.mhz_max as f32 } else { 0.0 };
                    c.bar(y, if detail { ratio } else { 0.0 });
                    let value = if detail && m.mhz > 0 { format!("{} MHz", m.mhz) } else { "—".into() };
                    c.text(&value, &gfx.right, BAR_RIGHT, right, y, ROW, p.text);
                }
                // A barra de CPU traz o histórico do último minuto.
                Item::Cpu => {
                    c.text("Utilização de CPU:", &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                    c.history_bar(y, &m.cpu_hist)?;
                    c.text(&format!("{:.0} %", m.cpu), &gfx.right, BAR_RIGHT, right, y, ROW, p.text);
                }
                // Quem está consumindo agora o que a pessoa escolheu.
                Item::Top(count) => {
                    if let Some(why) = unranked(m, s.rank) {
                        c.text(why, &gfx.left, left, right, y, TOP_ROW, p.text_dim);
                    }
                    for slot in 0..count as usize {
                        if let Some(proc) = m.top.get(slot).and_then(|pid| m.procs.get(pid)) {
                            let line = format!("{}  {}", consumed(proc, s.rank), proc.name);
                            c.text(&line, &gfx.left, BAR_LEFT, right, y + slot as f32 * TOP_ROW, TOP_ROW, p.text_dim);
                        }
                    }
                }
                Item::Memory => {
                    c.text("Memória RAM ocupada:", &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                    let ram = m.ram_percent() / 100.0;
                    c.bar(y, ram);
                    c.text(&format!("{:.0} %", ram * 100.0), &gfx.right, BAR_RIGHT, right, y, ROW, p.text);
                }
                Item::Swap => {
                    c.text("Utilização de SWAP:", &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                    let swap = m.swap_percent() / 100.0;
                    c.bar(y, swap);
                    c.text(&format!("{:.0} %", swap * 100.0), &gfx.right, BAR_RIGHT, right, y, ROW, p.text);
                }
                Item::Disk => {
                    if let Some(disk) = chosen_disk(m, s) {
                        // Com várias letras, só a primeira cabe.
                        let name = if disk.name.contains(':') { disk.name.split(' ').next().unwrap_or("").to_string() } else { format!("{}:", disk.number) };
                        c.text(&format!("Carga do disco {name}"), &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                        c.bar(y, disk.active / 100.0);
                        c.text(&format!("{:.0} %", disk.active), &gfx.right, BAR_RIGHT, right, y, ROW, p.text);
                    }
                }
                Item::Gpu => {
                    let chosen = m.gpus.find(&s.devices.gpu);
                    let usage = chosen.map_or_else(|| m.gpus.usage(), |a| a.usage);
                    let name = chosen.filter(|_| m.gpus.all().count() > 1).map(|a| a.name.as_str());
                    c.text(&of_device("Uso de GPU:", if chosen.is_some_and(|a| a.npu) { "NPU" } else { "GPU" }, name), &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                    c.bar(y, usage / 100.0);
                    c.text(&format!("{usage:.0} %"), &gfx.right, BAR_RIGHT, right, y, ROW, p.text);
                }
                Item::Heat => {
                    let cpu = m.sensors.cpu_now.map(|celsius| format!("CPU {celsius:.0} °C"));
                    let disk = m.sensors.disk_now.map(|celsius| format!("disco {celsius:.0} °C"));
                    let gpu = Some(m.gpus.temperature()).filter(|celsius| *celsius > 0.0).map(|celsius| format!("GPU {celsius:.0} °C"));
                    c.text("Temperaturas:", &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                    let all: Vec<String> = cpu.into_iter().chain(disk).chain(gpu).collect();
                    // As três só cabem na linha sem a unidade por extenso.
                    let line = if all.len() > 2 { all.join("   ").replace(" °C", "°") } else { all.join("     ") };
                    c.text(&line, &gfx.left, BAR_LEFT, right, y, ROW, p.text);
                }
                Item::Source(at) => {
                    let source = &s.devices.outside[at];
                    // Quem não responde diz isso ali mesmo, no lugar do céu.
                    let now = crate::outside::sky_name(&source.id).or_else(|| crate::outside::trouble(&source.id)).unwrap_or_default();
                    c.pair(&format!("{}:", shortened(&source.name, 34)), &now, left, right, y);
                }
                Item::Sensor(_) | Item::Outside(..) | Item::Chosen(_) => {
                    let sensor = match item {
                        Item::Sensor(at) => m.picked_sensor(&s.devices.sensors[at].1, s.devices.sensors[at].0),
                        // O nome da fonte está na linha de cima.
                        Item::Outside(at, place) => m.picked_sensor(&s.devices.outside[at].places[place], place).map(|sensor| crate::metrics::Picked { device: String::new(), ..sensor }),
                        Item::Chosen(index) => m.picked_sensor(&s.sensors[index], 0),
                        _ => continue,
                    };
                    if let Some(sensor) = sensor {
                        let inside = if matches!(item, Item::Outside(..)) { 10.0 } else { 0.0 };
                        c.text(&sensor_label(&sensor), &gfx.left, left + inside, BAR_LEFT, y, ROW, p.text);
                        c.bar(y, sensor.fraction().unwrap_or(0.0));
                        c.text(&sensor.text(), &gfx.right, BAR_RIGHT, right, y, ROW, p.text);
                    }
                }
                Item::Network => {
                    let name = m.net.adapters.iter().find(|a| !s.devices.net.is_empty() && a.name == s.devices.net).map(|a| a.name.as_str());
                    c.text(&of_device("Uso de rede:", "Rede", name), &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                    let (down, up) = m.net_rates(&s.devices.net);
                    let value = if detail { format!("↓ {}     ↑ {}", crate::perf::traffic(down), crate::perf::traffic(up)) } else { "—".into() };
                    c.text(&value, &gfx.left, BAR_LEFT, right, y, ROW, p.text);
                }
                Item::Battery => {
                    if let Some(b) = m.battery {
                        c.text("Bateria:", &gfx.left, left, BAR_LEFT, y, ROW, p.text);
                        c.bar(y, b.percent as f32 / 100.0);
                        c.text(&format!("{} %", b.percent), &gfx.right, BAR_RIGHT, right, y, ROW, p.text);
                    }
                }
                Item::BatteryTime => {
                    if let Some(b) = m.battery {
                        let value = match b.seconds_left {
                            _ if b.plugged => "AC disponível".to_string(),
                            Some(seconds) => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
                            None => "—".to_string(),
                        };
                        c.pair("Tempo estimado para a bateria:", &value, left, right, y);
                    }
                }
                Item::ChargeRate => {
                    if let Some(b) = m.battery {
                        let value = b.rate_mw.map_or("—".to_string(), |mw| format!("{mw} mW"));
                        c.pair("Taxa de carga:", &value, left, right, y);
                    }
                }
                Item::Address => {
                    self.address_row = Some((y, y + ROW));
                    c.pair("Endereço da rede:", m.address().unwrap_or("—"), left, right, y);
                }
                Item::Gap => {}
                Item::Uptime => {
                    c.pair("Sistema ligado há:", &elapsed(m.uptime), left, right, y);
                }
                Item::Idle => {
                    c.pair("Sistema ocioso:", &elapsed(m.idle), left, right, y);
                }
            }
            y += item.height();
        }

        unsafe { target.rt.EndDraw(None, None) }
    }
}

impl Gfx {
    fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
                let f = dwrite.CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
                    w!(""),
                )?;
                f.SetTextAlignment(align)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            Ok(Self {
                left: format(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                left_bold: format(DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
                right: format(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                d2d,
            })
        }
    }
}

impl Target {
    fn new(d2d: &ID2D1Factory, hwnd: HWND, width: u32, height: u32, dpi: f32) -> Result<Self> {
        let epoch = crate::perf::gpu_epoch();
        unsafe {
            // Por software, a não ser que a opção de desenhar pela GPU esteja ligada.
            let rt = crate::perf::hwnd_target(d2d, hwnd, width, height, dpi)?;
            let brush = rt.CreateSolidColorBrush(&DARK.text, None)?;
            Ok(Self { rt, brush, epoch })
        }
    }
}

/// Atalhos de desenho sobre o render target, em coordenadas DIP.
struct Canvas<'a> {
    gfx: &'a Gfx,
    target: &'a Target,
    palette: &'static Palette,
    scratch: &'a mut Vec<u16>,
}

impl Canvas<'_> {
    /// Retângulo da barra na linha que começa em `row_top`.
    fn bar_rect(row_top: f32) -> D2D_RECT_F {
        let top = row_top + ((ROW - BAR_HEIGHT) / 2.0).round();
        D2D_RECT_F { left: BAR_LEFT, top, right: BAR_RIGHT, bottom: top + BAR_HEIGHT }
    }

    fn frame(&self, r: &D2D_RECT_F) {
        // Meio pixel para dentro: o traço de 1 px cai inteiro numa linha de pixels.
        let inset = D2D_RECT_F { left: r.left + 0.5, top: r.top + 0.5, right: r.right - 0.5, bottom: r.bottom - 0.5 };
        unsafe {
            self.target.brush.SetColor(&self.palette.bar_frame);
            self.target.rt.DrawRectangle(&inset, &self.target.brush, 1.0, None);
        }
    }

    fn fill(&self, left: f32, top: f32, right: f32, bottom: f32, color: D2D1_COLOR_F) {
        unsafe {
            self.target.brush.SetColor(&color);
            self.target.rt.FillRectangle(&D2D_RECT_F { left, top, right, bottom }, &self.target.brush);
        }
    }

    /// Barra de proporção simples (0–1).
    fn bar(&self, row_top: f32, ratio: f32) {
        let r = Self::bar_rect(row_top);
        let inner = r.right - r.left - 2.0;
        let filled = (inner * ratio.clamp(0.0, 1.0)).round();
        if filled > 0.0 {
            self.fill(r.left + 1.0, r.top + 1.0, r.left + 1.0 + filled, r.bottom - 1.0, self.palette.bar_fill);
        }
        self.frame(&r);
    }

    /// Barra graduada de 10 em 10% com a curva do histórico dentro.
    fn history_bar(&self, row_top: f32, hist: &History) -> Result<()> {
        let r = Self::bar_rect(row_top);
        let step = (r.right - r.left) / 10.0;
        for i in 1..10 {
            let x = (r.left + step * i as f32).round();
            self.fill(x, r.top + 1.0, x + 1.0, r.bottom - 1.0, self.palette.bar_tick);
        }

        let (left, right, bottom) = (r.left + 1.0, r.right - 1.0, r.bottom - 1.0);
        let usable = bottom - r.top - 2.0;
        let dx = (right - left) / (RECENT - 1) as f32;
        let mut points = [Vector2::default(); RECENT];
        for (i, v) in hist.tail(RECENT).enumerate() {
            points[i] = Vector2::new(left + i as f32 * dx, bottom - 0.5 - (v / 100.0).clamp(0.0, 1.0) * usable);
        }

        let (rt, brush) = (&self.target.rt, &self.target.brush);
        unsafe {
            let area = self.gfx.d2d.CreatePathGeometry()?;
            let sink = area.Open()?;
            sink.BeginFigure(Vector2::new(left, bottom), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&points);
            sink.AddLine(Vector2::new(right, bottom));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            brush.SetColor(&rgb(self.palette.curve, 0.30));
            rt.FillGeometry(&area, brush, None);

            let line = self.gfx.d2d.CreatePathGeometry()?;
            let sink = line.Open()?;
            sink.BeginFigure(points[0], D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLines(&points[1..]);
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            brush.SetColor(&rgb(self.palette.curve, 1.0));
            rt.DrawGeometry(&line, brush, 1.0, None);
        }
        self.frame(&r);
        Ok(())
    }

    /// Um rótulo à esquerda e o valor dele à direita; o rótulo fica com o que o valor deixa.
    fn pair(&mut self, label: &str, value: &str, left: f32, right: f32, y: f32) {
        let (gfx, color) = (self.gfx, self.palette.text);
        let shown: Vec<u16> = crate::lang::tr(value).encode_utf16().collect();
        let taken = crate::canvas::natural_width(&shown, &gfx.right).min((right - left) / 2.0);
        self.text(label, &gfx.left, left, right - taken - 8.0, y, ROW, color);
        self.text(value, &gfx.right, left, right, y, ROW, color);
    }

    /// Uma linha de texto na faixa horizontal `[left, right]`; o alinhamento vem do formato.
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, s: &str, format: &IDWriteTextFormat, left: f32, right: f32, top: f32, h: f32, color: D2D1_COLOR_F) {
        self.scratch.clear();
        self.scratch.extend(crate::lang::tr(s).encode_utf16());
        let rect = D2D_RECT_F { left, top, right, bottom: top + h };
        unsafe {
            self.target.brush.SetColor(&color);
            crate::canvas::draw_text(&self.target.rt, self.scratch, format, &rect, &self.target.brush);
        }
    }
}

// --- Formatação (pt-BR: vírgula decimal) -----------------------------------

/// Quanto um processo consome do que os escolhe, com a unidade.
fn consumed(proc: &crate::metrics::Proc, rank: Rank) -> String {
    let amount = rank.of(proc) as f64;
    match rank {
        Rank::Cpu | Rank::Gpu => format!("{} %", decimal(amount)),
        Rank::Memory => crate::perf::bytes(amount),
        Rank::Disk => format!("{}/s", crate::perf::bytes(amount)),
        Rank::Network => crate::perf::traffic(amount),
    }
}

/// Por que a lista está vazia, quando não é por ninguém estar consumindo.
fn unranked(m: &Metrics, rank: Rank) -> Option<&'static str> {
    if !m.top.is_empty() {
        return None;
    }
    let answer = |ready: Option<bool>| match ready {
        None => Some("Lendo…"),
        Some(false) => Some("Este Windows não informa o de cada processo."),
        Some(true) => None,
    };
    match rank {
        Rank::Cpu | Rank::Memory => None,
        Rank::Disk => answer(m.disk_ready),
        Rank::Gpu => answer(m.gpu_ready),
        Rank::Network if crate::etwnet::running() => None,
        Rank::Network => Some("Falta ligar a medição de rede por processo, nas Opções."),
    }
}

fn decimal(v: f64) -> String {
    format!("{v:.1}").replace('.', ",")
}


fn elapsed(d: Duration) -> String {
    let s = d.as_secs();
    let (days, hours, minutes, seconds) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    if days > 0 {
        format!("{days} d {hours} h {minutes} min {seconds} s")
    } else {
        format!("{hours} h {minutes} min {seconds} s")
    }
}

// --- Janela ----------------------------------------------------------------

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
            }
            crate::with_app(|app| app.popup.paint(&app.metrics, &app.settings));
            LRESULT(0)
        }
        // Clique: o link abre o menu de configurações; a linha de endereço
        // passa para a próxima interface de rede.
        WM_LBUTTONUP => {
            let (x, y) = ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
            match crate::with_app(|app| app.popup.hit(x, y)) {
                Some(Hit::Settings) => crate::popup_menu(),
                Some(Hit::Address) => {
                    crate::with_app(|app| {
                        let wanted = app.metrics.next_address();
                        app.store.set(ADDRESS_KEY, wanted);
                        app.store.save();
                        app.popup.paint(&app.metrics, &app.settings);
                    });
                }
                _ => {}
            }
            LRESULT(0)
        }
        // Botão direito em qualquer ponto também abre as configurações.
        WM_RBUTTONUP => {
            crate::popup_menu();
            LRESULT(0)
        }
        // Mãozinha sobre o que é clicável.
        WM_SETCURSOR => {
            let hit = crate::with_app(|app| app.popup.hit_cursor()).unwrap_or(Hit::Nothing);
            if hit == Hit::Nothing {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            unsafe {
                SetCursor(LoadCursorW(None, IDC_HAND).ok());
            }
            LRESULT(1)
        }
        // O conteúdo inteiro é pintado pelo Direct2D; apagar antes só causaria flicker.
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lista de processos vem sob a linha do que os escolhe, e uma só vez.
    #[test]
    fn a_lista_sob_o_seu_assunto() {
        let m = Metrics::new();
        let mut s = PopupSettings::standard();
        assert_eq!((s.top, s.rank), (3, Rank::Cpu));
        let place = |s: &PopupSettings, wanted: fn(&Item) -> bool| plan(s, &m).iter().position(wanted);
        for (rank, ..) in crate::metrics::RANKS {
            s.rank = rank;
            assert_eq!(plan(&s, &m).iter().filter(|item| matches!(item, Item::Top(3))).count(), 1);
        }
        s.rank = Rank::Cpu;
        assert_eq!(place(&s, |item| matches!(item, Item::Top(_))), place(&s, |item| matches!(item, Item::Cpu)).map(|at| at + 1));
        s.rank = Rank::Memory;
        assert_eq!(place(&s, |item| matches!(item, Item::Top(_))), place(&s, |item| matches!(item, Item::Memory)).map(|at| at + 1));
        s.rank = Rank::Network;
        assert_eq!(place(&s, |item| matches!(item, Item::Top(_))), place(&s, |item| matches!(item, Item::Network)).map(|at| at + 1));
        s.top = 0;
        assert_eq!(place(&s, |item| matches!(item, Item::Top(_))), None);
    }

    #[test]
    fn o_popup_cabe_na_tela() {
        assert_eq!(fits(400.0, 1040.0, 96.0), 96.0);
        let dpi = fits(500.0, 560.0, 144.0);
        assert!(dpi < 144.0 && (500.0 + 2.0 * MARGIN) * dpi / 96.0 <= 560.5);
    }
}
