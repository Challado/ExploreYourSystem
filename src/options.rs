//! Caixa de Opções, em abas, uma por assunto: "Geral" (idioma, janela,
//! velocidade, desenho pela GPU, escolhas permanentes), "Início" (iniciar com o
//! Windows, executar como administrador), "Abas" (navegação e abas visíveis),
//! "Bandeja" (os ícones: estilo, escala e dispositivo de cada um), "Popup"
//! (linhas, sensores, processos, modo, lado e endereço), "Aparência" (tudo o que
//! é cor e opacidade: ícones, popup e destaques das listas, com o fundo, a borda
//! e o contraste dos ícones), "Histórico" (o que registrar, quantos eventos
//! guardar, gravar em arquivo), "Sensores" (avisos, de onde se lê e gravação
//! das leituras) e "Rede" (unidade, medidas e o que se pergunta à rede).

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, InvalidateRect};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, NMHDR, TCIF_TEXT, TCITEMW, TCM_GETCURSEL, TCM_INSERTITEMW, TCM_SETCURSEL, TCM_SETMINTABWIDTH, TCM_SETPADDING, TCN_SELCHANGE, WC_TABCONTROLW};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_RESETCONTENT,
    CB_GETCURSEL, CB_SETCURSEL, CB_SETDROPPEDWIDTH, CBN_SELCHANGE, CBS_DROPDOWNLIST, DI_NORMAL, DefWindowProcW, DestroyIcon, DestroyWindow, DrawIconEx, GetSystemMetrics, IsIconic, MB_ICONWARNING, MB_OK,
    MessageBoxW, SM_CXSMICON, SW_HIDE, SW_RESTORE, SW_SHOWNA, SetForegroundWindow, ShowWindow, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WM_DRAWITEM, WM_HSCROLL, WM_NOTIFY, WS_CLIPSIBLINGS, WS_GROUP, WS_TABSTOP, WS_VSCROLL,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::backdrop;
use crate::elevate;
use crate::icon;
use crate::sensors;
use crate::sensortree;
use crate::startup::Plan;
use crate::trayicons::{self, ICONS, IconState, Slot};
use crate::settings::{LINES, Line, MAX_TOP, MIN_OPACITY, Mode, Side, Theme};
use crate::lang::localized;
use crate::ui::{self, Dialog, send, wide};
use crate::with_app;

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_ADMIN: usize = 101;
const ID_AUTOSTART: usize = 102;
const ID_TABS: usize = 103;
const ID_TREE: usize = 104;
const ID_SPEED: usize = 107;
const ID_GPU: usize = 108;
const ID_LINGER: usize = 109;
/// Casas decimais do uso de GPU por processo.
const ID_GPU_DECIMALS: usize = 111;
const ID_HISTORY: usize = 110;
/// Mais o índice do ícone extra (`tray::EXTRA_KEYS`).
const ID_EXTRA: usize = 160;
/// Nos ícones que podem ser vários, qual deles está à vista (mais a posição em `ICONS`): o da aba
/// "Bandeja" e o da "Aparência" andam juntos.
const ID_WHICH: usize = 480;
const ID_WHICH_LOOKS: usize = 580;
const ID_HEAT_ADD: usize = 490;
const ID_HEAT_REMOVE: usize = 491;
const ID_OUTSIDE_POPUP: usize = 492;
/// As escolhas da aba "Bandeja": 400 + 10 por ícone (`trayicons::ICONS`) +
/// a escolha; o rótulo de cada uma, 50 adiante (para ficar cinza junto).
const ID_TRAY_FIELD: usize = 400;
const ID_TRAY_LABEL: usize = 500;
const ID_HISTORY_CONNECTIONS: usize = 112;
const ID_NET_PROCESS: usize = 113;
const ID_HISTORY_FILES: usize = 114;
const ID_HISTORY_PROCESSES: usize = 116;
const ID_HISTORY_SYSTEM: usize = 117;
const ID_HISTORY_LIMIT: usize = 118;
const ID_HISTORY_LOG: usize = 119;
const ID_HISTORY_WINDOWS: usize = 106;
const ID_HISTORY_SERVICES: usize = 115;
const ID_HISTORY_FOCUS: usize = 347;
/// Mais 0, 1 ou 2: escolher a cor do destaque (novo, encerrado, serviço).
const ID_COLOR: usize = 120;
const ID_COLOR_RESET: usize = 123;
const ID_GPU_VENDOR: usize = 124;
const ID_NET_UNIT: usize = 125;
const ID_NET_REPLIES: usize = 324;
const ID_NET_DELAY: usize = 326;
const ID_NET_OWNERS: usize = 346;
const ID_ALERT_FAILURE: usize = 126;
const ID_ALERT_DISK: usize = 127;
const ID_ALERT_GPU: usize = 128;
const ID_ALERT_ALL: usize = 129;
const ID_SENSORS_LOG: usize = 130;
const ID_SENSORS_EVERY: usize = 131;
const ID_ALERT_CPU: usize = 132;
const ID_ALERT_BOTH: usize = 133;
const ID_ALERT_MAKER: usize = 134;
const ID_KERNEL: usize = 135;
const ID_KERNEL_SETUP: usize = 136;
const ID_LANGUAGE: usize = 137;
const ID_SENSOR_LIMITS: usize = 138;
const ID_PAGES: usize = 150;
/// O fundo dos ícones, na aba "Aparência".
const ID_BACK: usize = 300;
const ID_BACK_COLOR: usize = 310;
const ID_BACK_CONTRAST: usize = 311;
const ID_BACK_PREVIEW: usize = 312;
const ID_BACK_OPACITY: usize = 313;
const ID_BACK_PERCENT: usize = 314;
const ID_BACK_FRAME: usize = 315;
const ID_BACK_FRAME_COLOR: usize = 316;
const ID_BACK_ROUNDED: usize = 317;
const ID_BACK_RESET: usize = 318;
const ID_BACK_BAR: usize = 319;
/// A frase que diz como o programa vai abrir.
const ID_START_NOTE: usize = 320;
const ID_BACK_NUMBERS: usize = 321;
/// Mais o índice em `window::SWITCHES`.
const ID_SWITCH: usize = 330;
/// Mais o número da seção: as abas à mostra.
const ID_TAB: usize = 600;
/// Mensagens da barra deslizante.
const TBM_GETPOS: u32 = 0x0400;
const TBM_SETPOS: u32 = 0x0405;
const TBM_SETRANGE: u32 = 0x0406;
const TBM_SETPAGESIZE: u32 = 0x0415;
const TBS_NOTICKS: u32 = 0x10;
/// Um rótulo que nós pintamos (`SS_OWNERDRAW`, do Windows).
const SS_OWNERDRAW: u32 = 0x0D;
/// Mais a posição em `settings::LINES`: as linhas do popup (180 a 191).
const ID_POPUP_LINE: usize = 180;
/// Mais a posição em `tray::HINTS`.
const ID_HINT: usize = 342;
const ID_USAGE: usize = 338;
const ID_STARTUP_ALERT: usize = 339;
const ID_DEFAULTS: usize = 345;
const ID_SPLITS: usize = 329;
const ID_POPUP_TOP: usize = 141;
const ID_POPUP_RANK: usize = 325;
const ID_STATUS_FIELDS: usize = 327;
const ID_TOOLS: usize = 105;
const ID_SHELL: usize = 348;
const ID_POPUP_THEME: usize = 142;
const ID_POPUP_MODE: usize = 144;
const ID_POPUP_SIDE: usize = 145;
const ID_POPUP_SENSORS: usize = 146;
/// E o texto dela, no número seguinte (como `ID_BACK_OPACITY`).
const ID_POPUP_OPACITY: usize = 147;
const ID_POPUP_PERCENT: usize = 148;
const ID_POPUP_ADDRESS: usize = 149;
const ID_KEEP_LIST: usize = 139;
const ID_FIRMWARE: usize = 143;
const ID_RISKY: usize = 140;
const ID_MODULES: usize = 322;
const ID_DELL: usize = 323;
const ID_MONITORS: usize = 328;
const ID_USB: usize = 336;
/// Abrem a lista dos sensores externos, da aba deles e da dos ícones.
const ID_OUTSIDE: usize = 340;
const ID_OUTSIDE_TRAY: usize = 341;
/// Mais o número da aba: troca de aba por comando (sem controle de origem).
const CMD_PAGE: usize = 200;

const PAGES: [&str; 9] = ["Geral", "Início", "Abas", "Bandeja", "Popup", "Aparência", "Histórico", "Sensores", "Rede"];
/// A aba "Abas": como se troca de seção, e quais aparecem na faixa de abas.
const PAGE_TABS: usize = 2;
/// O que é de rede: unidade, medidas e o que se pergunta.
const PAGE_NETWORK: usize = 8;
/// A aba "Bandeja", aberta direto pelo menu do ícone.
pub const PAGE_TRAY: usize = 3;
/// A aba "Popup", aberta direto pelo menu de configurações do popup.
pub const PAGE_POPUP: usize = 4;
/// A aba "Aparência": opacidade, cores (do popup, dos ícones e dos destaques das
/// listas), fundo e borda.
pub const PAGE_LOOKS: usize = 5;
/// A aba "Histórico", para quem abre a caixa já nela.
pub const PAGE_HISTORY: usize = 6;
/// A aba "Sensores", aberta direto pelo menu da seção.
pub const PAGE_SENSORS: usize = 7;
/// Quando avisar que um disco esquentou (`sensors::Watch::disk`).
const DISK_LIMITS: [(&str, u32); 8] = [
    ("Não avisar", 0),
    ("No limite do fabricante", 1),
    ("A partir de 45 °C", 45),
    ("A partir de 50 °C", 50),
    ("A partir de 55 °C", 55),
    ("A partir de 60 °C", 60),
    ("A partir de 65 °C", 65),
    ("A partir de 70 °C", 70),
];
/// Quando avisar que a placa de vídeo esquentou (`sensors::Watch::gpu`).
const GPU_LIMITS: [(&str, u32); 8] = [
    ("Não avisar", 0),
    ("No limite do fabricante", 1),
    ("A partir de 75 °C", 75),
    ("A partir de 80 °C", 80),
    ("A partir de 85 °C", 85),
    ("A partir de 90 °C", 90),
    ("A partir de 95 °C", 95),
    ("A partir de 100 °C", 100),
];
/// O mesmo para o processador (`sensors::Watch::cpu`).
const CPU_LIMITS: [(&str, u32); 8] = [
    ("Não avisar", 0),
    ("No limite do fabricante", 1),
    ("A partir de 70 °C", 70),
    ("A partir de 75 °C", 75),
    ("A partir de 80 °C", 80),
    ("A partir de 85 °C", 85),
    ("A partir de 90 °C", 90),
    ("A partir de 95 °C", 95),
];
/// De quanto em quanto tempo gravar as leituras, em segundos.
const LOG_INTERVALS: [(&str, u32); 5] = [("10 segundos", 10), ("30 segundos", 30), ("1 minuto", 60), ("5 minutos", 300), ("15 minutos", 900)];
/// Os modos do popup, na ordem da caixa de seleção.
const POPUP_MODES: [(&str, Mode); 3] = [("Ocultar automaticamente", Mode::AutoHide), ("Sempre visível", Mode::OnTop), ("Atrás das janelas", Mode::OnBottom)];
/// Quantos eventos o histórico guarda.
const LIMITS: [(&str, u32); 5] = [("500 eventos", 500), ("1.000 eventos", 1000), ("5.000 eventos", 5000), ("10.000 eventos", 10_000), ("50.000 eventos", 50_000)];
/// A unidade do tráfego de rede (`perf::NET_BITS_KEY`).
const NET_UNITS: [(&str, u32); 2] = [("Bytes por segundo (KB/s, MB/s)", 0), ("Bits por segundo (kbps, Mbps)", 1)];
/// Casas decimais do uso de GPU por processo, com um exemplo e o corte.
const DECIMAL_CHOICES: [(&str, u32); 5] = [("Nenhuma (12 %)", 0), ("Uma (12,3 %)", 1), ("Duas (12,34 %)", 2), ("Três (12,345 %)", 3), ("Quatro (12,3456 %)", 4)];
/// Por quanto tempo os processos novos e encerrados ficam destacados.
const LINGERS: [(&str, u32); 5] = [("1 segundo", 1000), ("2 segundos", 2000), ("3 segundos", 3000), ("5 segundos", 5000), ("10 segundos", 10000)];

thread_local! {
    /// A caixa aberta, se houver (uma só de cada vez).
    static OPEN: Cell<isize> = const { Cell::new(0) };
    /// Os controles de cada aba: (aba, controle).
    static CONTROLS: RefCell<Vec<(usize, isize)>> = const { RefCell::new(Vec::new()) };
    /// As escolhas dos ícones como estavam ao abrir (o valor de cada item e o
    /// escolhido), para o OK só gravar o que mudou.
    static TRAY: RefCell<Vec<IconState>> = const { RefCell::new(Vec::new()) };
    /// As mesmas, como estão marcadas agora.
    static MARKED: RefCell<Vec<IconState>> = const { RefCell::new(Vec::new()) };
    /// Em cada tipo de ícone (a posição em `ICONS`), qual está à vista.
    static SHOWN: RefCell<[usize; ICON_KINDS]> = const { RefCell::new([0; ICON_KINDS]) };
    /// A barra de tarefas mostrada ao lado da prévia: a cor, e se foi lida da tela.
    static BAR: Cell<(icon::Rgb, bool)> = const { Cell::new(((0, 0, 0), false)) };
    /// As cores dos destaques como estão gravadas: valem de novo se a caixa
    /// fechar sem o OK.
    static MARKS: Cell<[u32; 3]> = const { Cell::new([0; 3]) };
    /// O endereço do popup escolhido ao abrir e o que gravar em cada item da lista.
    static ADDRESSES: RefCell<(usize, Vec<String>)> = const { RefCell::new((0, Vec::new())) };
    /// As cores escolhidas para o fundo e a borda dos ícones, ainda sem gravar.
    static BACK_COLORS: Cell<[icon::Rgb; 2]> = const { Cell::new([(0, 0, 0); 2]) };
}

/// Abre a caixa de Opções já numa das abas.
pub fn open_page(page: usize) {
    open();
    let dialog = HWND(OPEN.get() as *mut c_void);
    if !dialog.is_invalid() && page < PAGES.len() {
        unsafe { send(dialog, WM_COMMAND, CMD_PAGE + page, 0) };
    }
}

pub fn is_open() -> bool {
    OPEN.get() != 0
}

/// Abre a caixa de Opções, ou traz para a frente a que já está aberta.
pub fn open() {
    let existing = HWND(OPEN.get() as *mut c_void);
    if !existing.is_invalid() {
        unsafe {
            if IsIconic(existing).as_bool() {
                let _ = ShowWindow(existing, SW_RESTORE);
            }
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    let Some((admin, autostart, speed)) = with_app(|app| (app.option("run.admin", false), app.option("run.autostart", true), app.store.number("update.ms", 1000))) else {
        return;
    };
    let tray = trayicons::states();
    let Some(popup) = crate::popup_settings() else {
        return;
    };
    let Ok(d) = Dialog::create(w!("ExploreYourSystemOptions"), "Opções do Explore your System", wndproc, WIDTH, ok_top() + 36, None, false) else {
        return;
    };
    OPEN.set(d.hwnd.0 as isize);
    // A prévia do fundo dos ícones quer a cor da barra de agora.
    with_app(|app| app.backdrop.hurry());
    CONTROLS.with_borrow_mut(Vec::clear);
    let none = WINDOW_EX_STYLE(0);
    // As medidas são as do português, que ocupa só a metade esquerda da maioria
    // das abas; nos idiomas de texto mais comprido, vai a largura toda.
    let native = crate::lang::current() == crate::lang::NATIVE;
    let body = if native { 420 } else { WIDTH - 48 };
    // A segunda coluna das listas de caixas, a largura de cada uma, e onde
    // começam as caixas de seleção que têm rótulo ao lado.
    let (second, half, beside) = if native { (234, 206, 198) } else { (24 + body / 2, body / 2 - 12, 344) };
    // Cada controle é anotado na aba em que aparece.
    let on = |page: usize, control: HWND| {
        CONTROLS.with_borrow_mut(|list| list.push((page, control.0 as isize)));
        control
    };
    let heading = |page: usize, text: &str, y: i32| {
        let control = on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y, body, 18));
        ui::fit_font(control, d.dpi, true);
    };
    let label = |page: usize, text: &str, y: i32, h: i32| on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y, body, h));
    // O mesmo numa das duas colunas (`LEFT` ou `TRAY_RIGHT`), em qualquer idioma.
    let column_heading = |page: usize, x: i32, text: &str, y: i32| {
        let control = on(page, d.add(w!("STATIC"), text, 0, none, 0, x, y, TRAY_WIDTH, 18));
        ui::fit_font(control, d.dpi, true);
    };
    let column_label = |page: usize, x: i32, text: &str, y: i32, h: i32| on(page, d.add(w!("STATIC"), text, 0, none, 0, x, y, TRAY_WIDTH, h));
    let check = WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32;
    let radio = WS_TABSTOP.0 | BS_AUTORADIOBUTTON as u32;
    let combo = |page: usize, id: usize, x: i32, y: i32, items: &[(&str, u32)], current: u32| {
        let style = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
        let control = on(page, d.add(w!("COMBOBOX"), "", style, none, id, x, y, 220, 220));
        let selected = items.iter().position(|(_, value)| *value == current).unwrap_or(1);
        unsafe {
            for (text, _) in items {
                send(control, CB_ADDSTRING, 0, localized(text).as_ptr() as isize);
            }
            send(control, CB_SETCURSEL, selected, 0);
        }
    };

    // --- Geral -------------------------------------------------------------------
    heading(0, &crate::lang::title(), 47);
    let languages = on(0, d.add(w!("COMBOBOX"), "", WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32, none, ID_LANGUAGE, beside, 43, 246, 400));
    unsafe {
        send(languages, CB_ADDSTRING, 0, localized(crate::lang::AUTOMATIC).as_ptr() as isize);
        for (_, name) in crate::lang::languages() {
            send(languages, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
        }
        send(languages, CB_SETCURSEL, crate::lang::choice(), 0);
    }
    column_heading(0, LEFT, "Janela", 84);
    // Os mesmos liga/desliga do menu Exibir, na mesma ordem.
    let mut top = 106;
    for (i, switch) in crate::window::SWITCHES.iter().enumerate() {
        // Ao lado da barra de status, o botão que diz o que ela mostra.
        let beside = i == crate::window::STATUS_SWITCH;
        let width = if beside { TRAY_WIDTH - 104 } else { TRAY_WIDTH };
        let control = on(0, d.add(w!("BUTTON"), switch.label, check | if i == 0 { WS_GROUP.0 } else { 0 }, none, ID_SWITCH + i, LEFT, top, width, 20));
        if beside {
            on(0, d.add(w!("BUTTON"), "Campos…", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_STATUS_FIELDS, LEFT + TRAY_WIDTH - 98, top - 2, 90, 23));
        }
        unsafe { send(control, BM_SETCHECK, crate::window::switch_on(i) as usize, 0) };
        top += 22;
    }
    on(0, d.add(w!("BUTTON"), crate::window::RESTORE_SPLITS, WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_SPLITS, LEFT, top + 4, 300, 24));
    top += 42;
    column_heading(0, LEFT, "Velocidade de atualização", top);
    combo(0, ID_SPEED, LEFT, top + 22, &crate::window::SPEEDS, speed);
    column_label(0, LEFT, "Vale para o ícone, o popup e a janela. Os gráficos guardam 600 leituras: 5 minutos na rápida, 10 na normal e 20 na lenta.", top + 50, 52);
    top += 116;
    column_heading(0, LEFT, "Desenho na tela", top);
    let gpu_box = on(0, d.add(w!("BUTTON"), "Desenhar pela placa de vídeo (GPU)", check | WS_GROUP.0, none, ID_GPU, LEFT, top + 22, TRAY_WIDTH, 20));
    let state = match (crate::perf::gpu_wanted(), crate::perf::gpu_state()) {
        (true, 1) => "Agora: desenhando pela GPU (Direct3D).",
        (true, 2) => "Agora: a GPU recusou o desenho; o programa voltou sozinho para a CPU.",
        (true, _) => "Agora: opção ligada; a troca vale ao confirmar, sem reiniciar.",
        (false, _) => "Agora: desenhando pela CPU.",
    };
    column_label(0, LEFT, state, top + 46, 36);
    let note = "Vale para tudo o que o programa desenha (Performance, Rede, popup, filtros, Detalhes, painel, núcleos). Serve qualquer placa, pelo Direct3D; se ela recusar, volta à CPU sem aviso. Custa memória a mais; a coleta segue na CPU.";
    column_label(0, LEFT, note, top + 84, 84);
    top += 180;
    column_heading(0, LEFT, "Uso de GPU de cada processo", top);
    column_label(0, LEFT, "Casas depois da vírgula; o que daria zero nessas casas não aparece:", top + 22, 36);
    combo(0, ID_GPU_DECIMALS, LEFT, top + 60, &DECIMAL_CHOICES, crate::gpu::decimals() as u32);
    // O que se guarda para sempre e os programas à parte.
    let x = TRAY_RIGHT;
    column_heading(0, x, "Escolhas permanentes", 84);
    column_label(0, x, "Prioridade, afinidade e modos que um programa recebe toda vez que abre.", 104, 34);
    on(0, d.add(w!("BUTTON"), crate::window::KEEP_LIST, WS_TABSTOP.0 | BS_PUSHBUTTON as u32 | WS_GROUP.0, none, ID_KEEP_LIST, x, 140, 220, 26));
    column_heading(0, x, "Ferramentas", 188);
    on(0, d.add(w!("BUTTON"), "Configurar ferramentas…", WS_TABSTOP.0 | BS_PUSHBUTTON as u32 | WS_GROUP.0, none, ID_TOOLS, x, 210, 220, 26));
    column_heading(0, x, "Menu do Explorer", 258);
    let shell_box = on(0, d.add(w!("BUTTON"), crate::openfiles::shell::LABEL, check | WS_GROUP.0, none, ID_SHELL, x, 280, TRAY_WIDTH, 20));
    column_label(0, x, crate::openfiles::shell::NOTE, 304, 52);

    // --- Rede ------------------------------------------------------------------------
    let x = LEFT;
    column_heading(PAGE_NETWORK, x, "Unidade do tráfego de rede", 44);
    combo(PAGE_NETWORK, ID_NET_UNIT, x, 66, &NET_UNITS, u32::from(crate::perf::net_bits()));
    column_label(PAGE_NETWORK, x, "Vale para tudo o que mostra rede: página Rede, Performance, popup, ícone e dica da bandeja, colunas da lista de processos e Detalhes.", 94, 52);
    column_heading(PAGE_NETWORK, x, "Rede por processo", 162);
    let net_process = with_app(|app| app.option("net.perprocess", false)).unwrap_or(false);
    let net_box = on(PAGE_NETWORK, d.add(w!("BUTTON"), "Medir o uso de rede de cada processo (precisa de administrador)", check | WS_GROUP.0, none, ID_NET_PROCESS, x, 184, TRAY_WIDTH, 20));
    column_label(PAGE_NETWORK, x, &format!("Agora: {}", crate::net_per_process_state()), 208, 68);
    column_heading(PAGE_NETWORK, x, "Respostas da rede", 292);
    let replies_box = on(PAGE_NETWORK, d.add(w!("BUTTON"), crate::network::REPLIES_LABEL, check | WS_GROUP.0, none, ID_NET_REPLIES, x, 314, TRAY_WIDTH, 20));
    column_label(PAGE_NETWORK, x, "Com a página Rede ou a Sensores aberta, manda um pacote de teste ao roteador e ao servidor de nomes a cada 5 segundos e pergunta ao roteador o que ele sabe da Internet. Em Conexões, pergunta o nome de cada destino.", 338, 68);
    let x = TRAY_RIGHT;
    column_heading(PAGE_NETWORK, x, "Conexões", 44);
    let delay_box = on(PAGE_NETWORK, d.add(w!("BUTTON"), crate::connections::DELAY_LABEL, check | WS_GROUP.0, none, ID_NET_DELAY, x, 66, TRAY_WIDTH, 20));
    column_label(PAGE_NETWORK, x, "Liga, enquanto a página Conexões está aberta, os contadores que o Windows guarda em cada uma: a demora, o que segura o envio e a banda. Não manda nada pela rede.", 90, 68);
    let owners_box = on(PAGE_NETWORK, d.add(w!("BUTTON"), crate::connections::owners::LABEL, check | WS_GROUP.0, none, ID_NET_OWNERS, x, 170, TRAY_WIDTH, 20));
    column_label(PAGE_NETWORK, x, "Mostra em Conexões a empresa e o país de cada destino. Pergunta a uma tabela pública, que fica sabendo com que redes este computador fala.", 194, 68);
    // --- Início ----------------------------------------------------------------------
    // As duas opções juntas: uma muda o que a outra faz, e a frase logo
    // abaixo diz o resultado das duas.
    heading(1, "Como o programa abre", 44);
    let autostart_box = on(1, d.add(w!("BUTTON"), "Iniciar com o Windows", check | WS_GROUP.0, none, ID_AUTOSTART, 24, 66, body, 20));
    let admin_box = on(1, d.add(w!("BUTTON"), "Sempre executar como administrador", check, none, ID_ADMIN, 24, 88, body, 20));
    on(1, d.add(w!("STATIC"), "", 0, none, ID_START_NOTE, 24, 116, body, 52));
    let own_admin = elevate::account_is_admin();
    heading(1, "Administrador", 180);
    let status = if elevate::is_elevated() {
        "Agora: executando como administrador."
    } else {
        "Agora: executando com o usuário normal. Faltam dados de processos do sistema e de outros usuários, e não é possível agir sobre eles."
    };
    label(1, status, 202, 36);
    let note = if own_admin {
        "Ao ligar, o Windows pede a confirmação uma única vez. Daí em diante uma tarefa agendada abre o programa já como administrador."
    } else {
        "Esta conta não é de administrador: com a opção ligada, o Windows pede a senha de um administrador toda vez que o programa abre."
    };
    label(1, note, 244, 36);

    // --- Abas -----------------------------------------------------------------------
    // Como trocar de seção na janela principal: abas ou árvore lateral.
    heading(PAGE_TABS, "Navegação entre as seções", 44);
    let tabs_box = on(PAGE_TABS, d.add(w!("BUTTON"), "Abas no topo da janela", radio | WS_GROUP.0, none, ID_TABS, 24, 66, body, 20));
    let tree_box = on(PAGE_TABS, d.add(w!("BUTTON"), "Árvore lateral (modo Explorer)", radio, none, ID_TREE, 24, 88, body, 20));
    let tree = crate::window::navigation_tree();
    heading(PAGE_TABS, "Abas visíveis", 122);
    let tabs = crate::window::tab_choices();
    // Os ramos da árvore lateral, dois em cada coluna.
    let mut bottom = [144; 2];
    for (branch, (title, inside)) in crate::sections::BRANCHES.iter().enumerate() {
        let side = branch / 2;
        let (x, y) = ([24, second][side], bottom[side]);
        on(PAGE_TABS, d.add(w!("STATIC"), title, 0, none, 0, x, y + 1, half, 18));
        for (i, (section, title, shown)) in tabs.iter().filter(|(section, ..)| inside.contains(section)).enumerate() {
            let group = if branch == 0 && i == 0 { WS_GROUP.0 } else { 0 };
            let control = on(PAGE_TABS, d.add(w!("BUTTON"), title, check | group, none, ID_TAB + section, x + 16, y + 20 + 22 * i as i32, half - 16, 20));
            unsafe { send(control, BM_SETCHECK, *shown as usize, 0) };
        }
        bottom[side] = y + 20 + 22 * inside.len() as i32 + 8;
    }
    label(PAGE_TABS, "Também pelo menu Exibir ou com o botão direito na faixa de abas. Ao menos uma fica sempre; a árvore lateral mostra todas.", bottom[0].max(bottom[1]) + 4, 36);

    // --- Bandeja --------------------------------------------------------------------
    // O mesmo que o menu do ícone configura, num lugar só.
    let page = PAGE_TRAY;
    // Cada ícone é uma seção: o título (a caixa que liga o ícone, em negrito,
    // nos extras) e as escolhas dele logo abaixo, recuadas. Os que podem ser vários têm, antes
    // delas, qual deles se vê, e a caixa que liga esse. Tudo da tabela, em duas colunas.
    let drop = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
    let button = WS_TABSTOP.0 | BS_PUSHBUTTON as u32;
    const INDENT: i32 = 20;
    const BESIDE: i32 = 84;
    let mut y = TRAY_TOP;
    for (i, def) in ICONS.iter().enumerate() {
        if i == TRAY_COLUMN {
            y = TRAY_TOP;
        }
        let x = if i < TRAY_COLUMN { 24 } else { TRAY_RIGHT };
        let title = match def.extra {
            Some(index) if !several(def) => on(page, d.add(w!("BUTTON"), def.title, check | WS_GROUP.0, none, ID_EXTRA + index, x, y, TRAY_WIDTH, 20)),
            _ => on(page, d.add(w!("STATIC"), def.title, 0, none, 0, x, y, TRAY_WIDTH, 18)),
        };
        ui::fit_font(title, d.dpi, true);
        y += TRAY_TITLE;
        if let Some(index) = def.extra.filter(|_| several(def)) {
            on(page, d.add(w!("STATIC"), if index == crate::tray::OUTSIDE { "Fonte:" } else { "Ícone:" }, 0, none, 0, x + INDENT, y + 3, BESIDE - INDENT - 2, 18));
            on(page, d.add(w!("COMBOBOX"), "", drop | WS_GROUP.0, none, ID_WHICH + i, x + BESIDE, y, TRAY_WIDTH - BESIDE, 240));
            y += TRAY_ROW;
            on(page, d.add(w!("BUTTON"), "Mostrar na bandeja", check, none, ID_EXTRA + index, x + BESIDE, y + 1, TRAY_WIDTH - BESIDE, 20));
            y += TRAY_ROW;
        }
        for (f, field) in def.fields.iter().enumerate() {
            // As cores de todos ficam juntas, na aba "Aparência".
            let colors = field.is_colors();
            let (page, label, indent, left, row) =
                if colors { (PAGE_LOOKS, def.menu, 0, 134, LOOKS_LOWER + 22 + i as i32 * 26) } else { (page, field.label, INDENT, BESIDE, y) };
            let x = if colors { TRAY_RIGHT } else { x };
            if colors && several(def) {
                on(page, d.add(w!("COMBOBOX"), "", drop, none, ID_WHICH_LOOKS + i, x, row, left - 6, 240));
            } else {
                on(page, d.add(w!("STATIC"), label, 0, none, ID_TRAY_LABEL + i * 10 + f, x + indent, row + 3, left - indent - 2, 18));
            }
            let style = drop | if def.extra.is_none() && f == 0 { WS_GROUP.0 } else { 0 };
            on(page, d.add(w!("COMBOBOX"), "", style, none, ID_TRAY_FIELD + i * 10 + f, x + left, row, TRAY_WIDTH - left, 240));
            if !colors {
                y += TRAY_ROW;
            }
        }
        if several(def) {
            let (x, width) = (x + BESIDE, TRAY_WIDTH - BESIDE);
            if def.extra == Some(crate::tray::OUTSIDE) {
                on(page, d.add(w!("BUTTON"), crate::outsidebox::LABEL, button, none, ID_OUTSIDE_TRAY, x, y + 2, width, 24));
            } else {
                on(page, d.add(w!("BUTTON"), "Acrescentar outro", button, none, ID_HEAT_ADD, x, y + 2, width / 2 - 3, 24));
                on(page, d.add(w!("BUTTON"), "Remover este", button, none, ID_HEAT_REMOVE, x + width / 2 + 3, y + 2, width - width / 2 - 3, 24));
            }
            y += TRAY_BUTTONS;
        }
        y += TRAY_GAP;
    }
    MARKED.with_borrow_mut(|marked| marked.clone_from(&tray));
    TRAY.with_borrow_mut(|saved| *saved = tray);
    SHOWN.set([0; ICON_KINDS]);
    (0..ICONS.len()).for_each(|i| list_icons(d.hwnd, i));
    MARKS.set([0, 1, 2].map(crate::window::highlight));

    let mut hint_boxes = Vec::new();
    for (i, (key, text)) in crate::tray::HINTS.iter().enumerate() {
        let style = check | if i == 0 { WS_GROUP.0 } else { 0 };
        let control = on(page, d.add(w!("BUTTON"), text, style, none, ID_HINT + i, 24, back_top() + 22 * i as i32, WIDTH - 48, 20));
        hint_boxes.push((control, with_app(|app| app.option(key, true)).unwrap_or(true)));
    }
    label(page, "Opacidade, cores e bordas: aba \"Aparência\".", back_top() + 50, 18);

    // --- Popup ----------------------------------------------------------------------
    // O que aparece nele: as linhas de um lado, os sensores do outro.
    let page = PAGE_POPUP;
    heading(page, "Linhas do popup", 44);
    let mut line_boxes = Vec::new();
    for (i, def) in LINES.iter().enumerate() {
        let style = check | if i == 0 { WS_GROUP.0 } else { 0 };
        line_boxes.push((def.line, on(page, d.add(w!("BUTTON"), def.label, style, none, ID_POPUP_LINE + i, 24, 66 + 22 * i as i32, TRAY_RIGHT - 40, 20))));
    }
    // Onde acabam as linhas: o que vem depois desce junto se entrar mais uma.
    let below = 66 + 22 * LINES.len() as i32 + 12;
    let title = on(page, d.add(w!("STATIC"), "Sensores no popup", 0, none, 0, TRAY_RIGHT, 44, TRAY_WIDTH, 18));
    ui::fit_font(title, d.dpi, true);
    let place = (TRAY_RIGHT, 66, TRAY_WIDTH, below - 66 - 12);
    on(page, sensortree::add(&d, ID_POPUP_SENSORS, place, Some(popup.sensors.clone())));
    heading(page, "Comportamento", below);
    // Quais fontes entram na linha de clima e sensores externos se escolhe no cadastro delas.
    on(page, d.add(w!("BUTTON"), crate::outsidebox::LABEL, WS_TABSTOP.0 | WS_GROUP.0 | BS_PUSHBUTTON as u32, none, ID_OUTSIDE_POPUP, TRAY_RIGHT + TRAY_WIDTH - 300, below - 2, 300, 26));
    // Um rótulo à esquerda e a caixa de seleção à direita.
    let choice = |page: usize, id: usize, text: &str, y: i32, items: &[String], selected: usize| {
        on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y + 3, beside - 28, 18));
        let style = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
        let control = on(page, d.add(w!("COMBOBOX"), "", style, none, id, beside, y, 246, 240));
        unsafe {
            for text in items {
                send(control, CB_ADDSTRING, 0, localized(text).as_ptr() as isize);
            }
            send(control, CB_SETCURSEL, selected.min(items.len().saturating_sub(1)), 0);
        }
    };
    // Pelo que os processos são escolhidos e, na mesma linha, quantos.
    choice(page, ID_POPUP_RANK, "Processos que mais usam:", below + 22, &crate::metrics::RANKS.map(|(_, _, name)| name.to_string()), crate::metrics::RANKS.iter().position(|(rank, ..)| *rank == popup.rank).unwrap_or(0));
    choice(page, ID_POPUP_TOP, "Quantos processos mostrar:", below + 50, &crate::popup::counts(), popup.top as usize);
    let below = below + 28;
    let modes = POPUP_MODES.iter().map(|(name, _)| name.to_string()).collect::<Vec<_>>();
    let mode = POPUP_MODES.iter().position(|(_, m)| *m == popup.mode).unwrap_or(0);
    choice(page, ID_POPUP_MODE, "Modo de exibição:", below + 50, &modes, mode);
    choice(page, ID_POPUP_SIDE, "Lado da tela:", below + 78, &["Direito".to_string(), "Esquerdo".to_string()], (popup.side == Side::Left) as usize);
    // As placas com endereço agora; a escolhida, mesmo ausente, está na lista.
    let addresses = with_app(|app| app.metrics.address_choices()).unwrap_or_default();
    let shown = addresses.iter().position(|(_, _, now)| *now).unwrap_or(0);
    let names: Vec<String> = addresses.iter().map(|(name, ..)| name.clone()).collect();
    choice(page, ID_POPUP_ADDRESS, "Endereço mostrado:", below + 106, &names, shown);
    if let Ok(control) = ui::item(d.hwnd, ID_POPUP_ADDRESS) {
        unsafe { send(control, CB_SETDROPPEDWIDTH, d.px(380) as usize, 0) };
    }
    ADDRESSES.with_borrow_mut(|saved| *saved = (shown, addresses.into_iter().map(|(_, key, _)| key).collect()));
    let wide_label = |text: &str, y: i32, h: i32| on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y, WIDTH - 48, h));
    wide_label("Opacidade, cores e bordas: aba \"Aparência\".", below + 138, 18);
    wide_label("O disco, a placa de vídeo, a placa de rede e os sensores de cada linha são os escolhidos para os ícones, na aba Bandeja. O endereço de rede troca com um clique nele, no popup.", below + 158, 36);

    // --- Aparência ------------------------------------------------------------------
    // O que muda a cara do que fica à vista, ícones e popup, num lugar só.
    let page = PAGE_LOOKS;
    heading(page, "Opacidade", 44);
    let slider = |text: &str, id: usize, least: u32, y: i32| {
        on(page, d.add(w!("STATIC"), text, 0, none, 0, 44, y + 4, beside - 52, 18));
        let bar = on(page, d.add(w!("msctls_trackbar32"), "", WS_TABSTOP.0 | WS_GROUP.0 | TBS_NOTICKS, none, id, beside - 8, y, 262, 26));
        unsafe {
            send(bar, TBM_SETRANGE, 1, (100 << 16 | least) as isize);
            send(bar, TBM_SETPAGESIZE, 0, 10);
        }
        on(page, d.add(w!("STATIC"), "", 0, none, id + 1, beside + 260, y + 4, 180, 18));
    };
    slider("Ícones da bandeja:", ID_BACK_OPACITY, 0, 66);
    slider("Popup:", ID_POPUP_OPACITY, MIN_OPACITY, 94);
    if let Ok(bar) = ui::item(d.hwnd, ID_POPUP_OPACITY) {
        unsafe { send(bar, TBM_SETPOS, 1, popup.opacity() as isize) };
    }
    heading(page, "Popup", 130);
    choice(page, ID_POPUP_THEME, "Cor do tema:", 152, &["Escuro".to_string(), "Claro".to_string()], (popup.theme == Theme::Light) as usize);
    // O que vale para todos os ícones: o fundo e a borda, com a prévia ao lado.
    let (back, bar, seen) = with_app(|app| (app.back, app.backdrop.bar, app.backdrop.seen)).unwrap_or((backdrop::DEFAULT, backdrop::DARK_BAR, false));
    let push = WS_TABSTOP.0 | BS_PUSHBUTTON as u32 | WS_GROUP.0;
    let top = 188;
    heading(page, "Fundo e borda (de todos os ícones)", top);
    let caption = |text: &str, y: i32| on(page, d.add(w!("STATIC"), text, 0, none, 0, 44, y, 62, 18));
    let list = |id: usize, y: i32, width: i32, texts: &[&str]| {
        let control = on(page, d.add(w!("COMBOBOX"), "", drop | WS_GROUP.0, none, id, 108, y, width, 220));
        for text in texts {
            unsafe { send(control, CB_ADDSTRING, 0, localized(text).as_ptr() as isize) };
        }
        unsafe { send(control, CB_SETDROPPEDWIDTH, d.px(288) as usize, 0) };
    };
    caption("Fundo:", top + 25);
    list(ID_BACK, top + 22, 208, &backdrop::MODES);
    on(page, d.add(w!("BUTTON"), "Cor…", push, none, ID_BACK_COLOR, 322, top + 21, 74, 24));
    caption("Borda:", top + 52);
    list(ID_BACK_FRAME, top + 49, 208, &backdrop::FRAMES);
    on(page, d.add(w!("BUTTON"), "Cor…", push, none, ID_BACK_FRAME_COLOR, 322, top + 48, 74, 24));
    on(page, d.add(w!("BUTTON"), "Borda também nos ícones de números", check | WS_GROUP.0, none, ID_BACK_NUMBERS, 108, top + 75, 288, 20));
    on(page, d.add(w!("BUTTON"), "Cantos arredondados", check, none, ID_BACK_ROUNDED, 108, top + 96, 150, 20));
    on(page, d.add(w!("BUTTON"), "Restaurar o padrão", push, none, ID_BACK_RESET, 266, top + 95, 130, 24));
    caption("Contraste:", top + 126);
    list(ID_BACK_CONTRAST, top + 123, 288, &backdrop::CONTRASTS);
    // Nos idiomas em que a frase não cabe numa linha fica só o começo, "Prévia".
    let preview = crate::lang::tr("Prévia: na sua barra (e ampliada), numa escura e numa clara");
    let long = ui::text_width(&preview, d.dpi) > d.px(TRAY_WIDTH) * 5 / 4;
    let preview = if long { preview.split([':', '：']).next().unwrap_or(&preview) } else { &preview };
    let title = on(page, d.add(w!("STATIC"), preview, 0, none, 0, TRAY_RIGHT, top, TRAY_WIDTH, 18));
    ui::fit_font(title, d.dpi, true);
    on(page, d.add(w!("STATIC"), "", SS_OWNERDRAW, none, ID_BACK_PREVIEW, TRAY_RIGHT, top + 22, TRAY_WIDTH, 117));
    BAR.set((bar, seen));
    on(page, d.add(w!("STATIC"), &bar_text(bar, seen), 0, none, ID_BACK_BAR, TRAY_RIGHT, top + 144, TRAY_WIDTH, 32));

    column_heading(page, TRAY_RIGHT, "Cores de cada ícone", LOOKS_LOWER);
    column_heading(page, LEFT, "Destaque nas listas", LOOKS_LOWER);
    column_label(page, LEFT, "Manter destacados os itens novos e os encerrados por:", LOOKS_LOWER + 22, 32);
    combo(page, ID_LINGER, LEFT, LOOKS_LOWER + 56, &LINGERS, crate::metrics::linger_ms() as u32);
    // As cores dos destaques: cada botão abre a caixa de cores do Windows.
    for (i, (title, id)) in [("Cor dos novos…", ID_COLOR), ("Cor dos encerrados…", ID_COLOR + 1), ("Cor dos serviços…", ID_COLOR + 2), ("Padrão", ID_COLOR_RESET)].into_iter().enumerate() {
        let (column, row) = (i as i32 % 2, i as i32 / 2);
        on(page, d.add(w!("BUTTON"), title, WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, id, LEFT + column * 190, LOOKS_LOWER + 90 + row * 30, 182, 24));
    }

    // --- Histórico ------------------------------------------------------------------
    heading(PAGE_HISTORY, "O que registrar", 44);
    let processes_box =
        on(PAGE_HISTORY, d.add(w!("BUTTON"), "Processos iniciados e encerrados", check | WS_GROUP.0, none, ID_HISTORY_PROCESSES, 24, 66, body, 20));
    let system_box = on(
        PAGE_HISTORY,
        d.add(w!("BUTTON"), "Eventos do sistema (suspensão, energia, sessão, unidades, hora)", check, none, ID_HISTORY_SYSTEM, 24, 88, body, 20),
    );
    let connections_box = on(PAGE_HISTORY, d.add(w!("BUTTON"), "Conexões TCP abertas e fechadas", check, none, ID_HISTORY_CONNECTIONS, 24, 110, body, 20));
    let files_box =
        on(PAGE_HISTORY, d.add(w!("BUTTON"), "Arquivos criados, excluídos e renomeados nos discos fixos", check, none, ID_HISTORY_FILES, 24, 132, body, 20));
    let services_box = on(PAGE_HISTORY, d.add(w!("BUTTON"), "Serviços iniciados e parados", check, none, ID_HISTORY_SERVICES, 24, 154, body, 20));
    let focus_box = on(PAGE_HISTORY, d.add(w!("BUTTON"), crate::windowlist::focus::LABEL, check, none, ID_HISTORY_FOCUS, 24, 176, body, 20));
    let windows_box = on(
        PAGE_HISTORY,
        d.add(w!("BUTTON"), "O que o Windows anotou (partidas, suspensões, telas azuis e falhas, de 30 dias)", check, none, ID_HISTORY_WINDOWS, 24, 198, body, 20),
    );
    heading(PAGE_HISTORY, "Quando registrar", 228);
    let history_box = on(
        PAGE_HISTORY,
        d.add(w!("BUTTON"), "Registrar mesmo com a janela fechada (lê os processos o tempo todo)", check | WS_GROUP.0, none, ID_HISTORY, 24, 250, body, 20),
    );
    heading(PAGE_HISTORY, "Quanto guardar", 280);
    label(PAGE_HISTORY, "Manter na lista os últimos:", 302, 18);
    combo(PAGE_HISTORY, ID_HISTORY_LIMIT, LEFT, 324, &LIMITS, crate::metrics::history_limit() as u32);
    let log_box = on(PAGE_HISTORY, d.add(w!("BUTTON"), "Gravar cada evento também em arquivo", check | WS_GROUP.0, none, ID_HISTORY_LOG, 24, 358, body, 20));
    let log_note = match crate::history_log_path() {
        Some(path) => format!("Arquivo: {} — só cresce; apague-o quando quiser.", path.display()),
        None => "Sem pasta de configurações não há onde gravar o arquivo.".to_string(),
    };
    label(PAGE_HISTORY, &log_note, 380, 52);
    heading(PAGE_HISTORY, "Uso por programa", 440);
    let usage_box = on(PAGE_HISTORY, d.add(w!("BUTTON"), crate::usage::LABEL, check | WS_GROUP.0, none, ID_USAGE, 24, 462, body, 20));
    label(PAGE_HISTORY, "É o que a página \"Uso por programa\" e o \"Maior consumo\" dos gráficos mostram: 24 horas, uma a uma, e 30 dias.", 484, 36);
    heading(PAGE_HISTORY, "Avisos", 528);
    let startup_box = on(PAGE_HISTORY, d.add(w!("BUTTON"), crate::alerts::STARTUP_LABEL, check | WS_GROUP.0, none, ID_STARTUP_ALERT, 24, 550, body, 20));
    label(PAGE_HISTORY, "Os de cada programa (abrir, fechar, usar muito processador ou muita memória) ficam no botão direito do processo, em \"Avisar quando…\".", 572, 36);

    // --- Sensores --------------------------------------------------------------------
    let page = PAGE_SENSORS;
    let watch = sensors::watch_settings();
    heading(page, "Avisos do Windows, pelo ícone da bandeja", 44);
    let failure_box = on(page, d.add(w!("BUTTON"), "Avisar quando um disco prever que vai falhar", check | WS_GROUP.0, none, ID_ALERT_FAILURE, 24, 66, body, 20));
    let choice = |id: usize, text: &str, y: i32, items: &[(&str, u32)], current: u32| {
        on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y + 3, beside - 28, 18));
        let style = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
        let control = on(page, d.add(w!("COMBOBOX"), "", style, none, id, beside, y, 246, 240));
        // Um valor gravado à mão, fora da lista, fica sem escolha e é mantido.
        let selected = items.iter().position(|(_, value)| *value == current).unwrap_or(usize::MAX);
        unsafe {
            for (text, _) in items {
                send(control, CB_ADDSTRING, 0, localized(text).as_ptr() as isize);
            }
            send(control, CB_SETCURSEL, selected, 0);
        }
    };
    choice(ID_ALERT_CPU, "Processador quente:", 94, &CPU_LIMITS, watch.cpu);
    choice(ID_ALERT_DISK, "Disco quente:", 122, &DISK_LIMITS, watch.disk);
    choice(ID_ALERT_GPU, "Placa de vídeo quente:", 150, &GPU_LIMITS, watch.gpu);
    on(page, d.add(w!("BUTTON"), "Limite de cada sensor…", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_SENSOR_LIMITS, beside + 258, 121, 190, 26));
    let both_box = on(page, d.add(w!("BUTTON"), "Com um valor escolhido, avisar também no limite do fabricante", check, none, ID_ALERT_BOTH, 24, 180, body, 20));
    let maker_box = on(page, d.add(w!("BUTTON"), "Avisar também de outros sensores que tragam limite do fabricante", check, none, ID_ALERT_MAKER, 24, 202, body, 20));
    label(page, "Disco que não informa limite: 60 °C nos HDs e externos, 70 °C nos SSDs. Cada sensor pode ter os seus: botão direito na lista. Só avisa se durar, no máximo a cada meia hora.", 226, 52);
    let all_box = on(page, d.add(w!("BUTTON"), "Vigiar também HDs e discos externos com a janela fechada", check, none, ID_ALERT_ALL, 24, 282, body, 20));
    label(page, "Lê a temperatura deles a cada 5 minutos, o que pode impedir que descansem. Sem isto, com a janela fechada, só se confere a saúde deles a cada 6 horas.", 304, 36);
    // Metade de baixo: de onde se lê, à esquerda; a gravação, à direita.
    column_heading(page, LEFT, "Núcleos, ventoinhas e tensões", 352);
    let kernel_box = on(page, d.add(w!("BUTTON"), "Ler direto do processador e da placa-mãe", check | WS_GROUP.0, none, ID_KERNEL, LEFT, 374, 268, 20));
    on(page, d.add(w!("BUTTON"), "Configurar…", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_KERNEL_SETUP, 300, 371, 96, 26));
    column_label(page, LEFT, "Pede o driver PawnIO, opcional; o botão o instala. Só lê; sem ele, nada muda. Os AMD não informam o limite: para eles, escolha acima um valor.", 400, 64);
    column_heading(page, LEFT, "Sensores da GPU", 470);
    let vendor_box = on(page, d.add(w!("BUTTON"), "Ler os sensores pelas bibliotecas do fabricante", check | WS_GROUP.0, none, ID_GPU_VENDOR, LEFT, 492, TRAY_WIDTH, 20));
    let note = "Clocks, consumo em watts, tensão, temperaturas e ventoinha pela NVAPI (NVIDIA), ADL (AMD) e IGCL (Intel), que vêm com o driver. Só a do fabricante de cada placa é aberta, e só da pasta do Windows.";
    column_label(page, LEFT, note, 514, 68);
    let monitors_box = on(page, d.add(w!("BUTTON"), "Perguntar aos próprios monitores (DDC/CI)", check, none, ID_MONITORS, LEFT, 584, TRAY_WIDTH, 20));
    let usb_box = on(page, d.add(w!("BUTTON"), "Perguntar aos aparelhos USB (água, fontes, mouses sem fio)", check, none, ID_USB, LEFT, 608, TRAY_WIDTH, 20));
    on(page, d.add(w!("BUTTON"), crate::outsidebox::LABEL, WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_OUTSIDE, LEFT, 632, 300, 26));
    let x = TRAY_RIGHT;
    column_heading(page, x, "Gravar as leituras", 352);
    let sensors_box = on(page, d.add(w!("BUTTON"), "Gravar as leituras dos sensores em arquivo (planilha CSV)", check | WS_GROUP.0, none, ID_SENSORS_LOG, x, 374, TRAY_WIDTH, 20));
    column_label(page, x, "Gravar a cada:", 403, 18);
    combo(page, ID_SENSORS_EVERY, x + 152, 400, &LOG_INTERVALS, with_app(|app| app.store.number(sensors::LOG_EVERY_KEY, 60)).unwrap_or(60));
    let sensors_note = match crate::sensors_log_path() {
        Some(path) => format!("Arquivo: {} — só cresce; apague-o quando quiser.", path.display()),
        None => "Sem pasta de configurações não há onde gravar o arquivo.".to_string(),
    };
    column_label(page, x, &sensors_note, 432, 68);
    column_heading(page, x, "Placa-mãe", 508);
    let firmware_box = on(page, d.add(w!("BUTTON"), "Ler do firmware do notebook", check | WS_GROUP.0, none, ID_FIRMWARE, x, 530, TRAY_WIDTH, 20));
    column_label(page, x, crate::firmware::BRANDS, 552, 30);
    let risky_box = on(page, d.add(w!("BUTTON"), "Ler das placas-mãe da ASUS (pode travar uma ventoinha)", check, none, ID_RISKY, x, 584, TRAY_WIDTH, 20));
    let modules_box = on(page, d.add(w!("BUTTON"), "Ler o chip dos pentes de memória (SPD)", check, none, ID_MODULES, x, 608, TRAY_WIDTH, 20));
    let dell_box = on(page, d.add(w!("BUTTON"), "Ler dos computadores Dell de antes de 2020 (pode dar engasgos)", check, none, ID_DELL, x, 632, TRAY_WIDTH, 20));

    let button = WS_TABSTOP.0;
    // À vista em todas as abas: vale para elas todas.
    d.add(w!("BUTTON"), crate::defaults::LABEL, button | BS_PUSHBUTTON as u32 | WS_GROUP.0, none, ID_DEFAULTS, 16, ok_top(), 300, 26);
    d.add(w!("BUTTON"), "OK", button | BS_DEFPUSHBUTTON as u32 | WS_GROUP.0, none, ID_OK, WIDTH - 196, ok_top(), 86, 26);
    d.add(w!("BUTTON"), "Cancelar", button | BS_PUSHBUTTON as u32, none, ID_CANCEL, WIDTH - 102, ok_top(), 86, 26);
    // Só a faixa das abas: o conteúdo fica sobre o fundo da própria caixa, como
    // na janela principal.
    let pages = d.add(WC_TABCONTROLW, "", WS_TABSTOP.0 | WS_CLIPSIBLINGS.0, none, ID_PAGES, 8, 8, WIDTH - 16, 25);

    unsafe {
        // Abas justas: todas à vista, sem as setas de rolagem.
        let gap = 4 * d.dpi as isize / 96;
        send(pages, TCM_SETPADDING, 0, gap | (3 * d.dpi as isize / 96) << 16);
        send(pages, TCM_SETMINTABWIDTH, 0, 0);
        for (i, title) in PAGES.iter().enumerate() {
            let mut text = localized(title);
            let item = TCITEMW { mask: TCIF_TEXT, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
            send(pages, TCM_INSERTITEMW, i, &item as *const _ as isize);
        }
        send(admin_box, BM_SETCHECK, admin as usize, 0);
        // Vale o que está de fato no Windows (a tarefa ou o registro da conta),
        // que também se muda por fora do programa.
        let plan = Plan { autostart, admin, own_admin };
        let autostart = plan.by_task().then(elevate::task_autostart).flatten().unwrap_or_else(crate::startup::enabled);
        send(autostart_box, BM_SETCHECK, autostart as usize, 0);
        send(tabs_box, BM_SETCHECK, !tree as usize, 0);
        send(tree_box, BM_SETCHECK, tree as usize, 0);
        send(history_box, BM_SETCHECK, crate::extras::history_background() as usize, 0);
        let (note_processes, note_system) = crate::metrics::history_kinds();
        send(processes_box, BM_SETCHECK, note_processes as usize, 0);
        send(system_box, BM_SETCHECK, note_system as usize, 0);
        send(failure_box, BM_SETCHECK, watch.failure as usize, 0);
        send(all_box, BM_SETCHECK, watch.all_disks as usize, 0);
        send(both_box, BM_SETCHECK, watch.both as usize, 0);
        send(maker_box, BM_SETCHECK, watch.maker_rest as usize, 0);
        send(kernel_box, BM_SETCHECK, crate::kernel::enabled() as usize, 0);
        send(firmware_box, BM_SETCHECK, crate::firmware::enabled() as usize, 0);
        send(risky_box, BM_SETCHECK, crate::firmware::risky() as usize, 0);
        send(modules_box, BM_SETCHECK, crate::kernel::modules_wanted() as usize, 0);
        send(dell_box, BM_SETCHECK, crate::kernel::dell_wanted() as usize, 0);
        send(usb_box, BM_SETCHECK, sensors::usb::asks() as usize, 0);
        send(sensors_box, BM_SETCHECK, sensors::logging() as usize, 0);
        send(startup_box, BM_SETCHECK, crate::alerts::watches_startup() as usize, 0);
        send(usage_box, BM_SETCHECK, crate::usage::enabled() as usize, 0);
        send(log_box, BM_SETCHECK, crate::metrics::history_logging() as usize, 0);
        send(connections_box, BM_SETCHECK, crate::extras::history_connections() as usize, 0);
        send(net_box, BM_SETCHECK, net_process as usize, 0);
        send(replies_box, BM_SETCHECK, crate::network::measures() as usize, 0);
        send(services_box, BM_SETCHECK, crate::journal::services() as usize, 0);
        send(focus_box, BM_SETCHECK, crate::windowlist::focus::noting() as usize, 0);
        send(windows_box, BM_SETCHECK, crate::journal::enabled() as usize, 0);
        send(delay_box, BM_SETCHECK, crate::connections::measures_delay() as usize, 0);
        send(owners_box, BM_SETCHECK, crate::connections::owners::on() as usize, 0);
        send(shell_box, BM_SETCHECK, crate::openfiles::shell::on() as usize, 0);
        send(files_box, BM_SETCHECK, crate::filewatch::enabled() as usize, 0);
        send(gpu_box, BM_SETCHECK, crate::perf::gpu_wanted() as usize, 0);
        send(vendor_box, BM_SETCHECK, crate::gpu::vendor_sensors() as usize, 0);
        send(monitors_box, BM_SETCHECK, crate::gpu::ask_monitors() as usize, 0);
        for (control, on) in &hint_boxes {
            send(*control, BM_SETCHECK, *on as usize, 0);
        }
        show_back(d.hwnd, &back);
        for (line, control) in &line_boxes {
            send(*control, BM_SETCHECK, popup.shows(*line) as usize, 0);
        }
        show_start(d.hwnd);
        show_page(0);
        d.show();
        let _ = SetFocus(Some(tabs_box));
    }
}

/// A altura do título de uma seção da aba "Bandeja", de cada escolha e o vão
/// entre as seções.
const TRAY_TITLE: i32 = 22;
const TRAY_ROW: i32 = 24;
const TRAY_GAP: i32 = 4;
/// Onde começa a metade de baixo da aba "Aparência".
const LOOKS_LOWER: i32 = 384;
/// As duas colunas da aba: quantos ícones vão na primeira, onde começa a
/// segunda e a largura de cada uma.
const TRAY_COLUMN: usize = 5;
/// Quantos tipos de ícone há.
const ICON_KINDS: usize = 7;
/// A fila de botões dos que podem ser vários.
const TRAY_BUTTONS: i32 = 30;
const TRAY_TOP: i32 = 44;
const LEFT: i32 = 24;
const TRAY_RIGHT: i32 = 412;
const TRAY_WIDTH: i32 = 372;
/// A largura da caixa, em DIPs.
const WIDTH: i32 = TRAY_RIGHT + TRAY_WIDTH + 24;

/// Este tipo de ícone pode ter mais de um na bandeja?
fn several(def: &trayicons::TrayIcon) -> bool {
    matches!(def.extra, Some(crate::tray::HEAT | crate::tray::OUTSIDE))
}

/// Onde acabam os ícones: abaixo da coluna mais alta.
fn back_top() -> i32 {
    let fields = |def: &trayicons::TrayIcon| def.fields.iter().filter(|field| !field.is_colors()).count() as i32 + if several(def) { 2 } else { 0 };
    let height = |icons: &[trayicons::TrayIcon]| icons.iter().map(|def| TRAY_TITLE + TRAY_GAP + fields(def) * TRAY_ROW + if several(def) { TRAY_BUTTONS } else { 0 }).sum::<i32>();
    let (left, right) = ICONS.split_at(TRAY_COLUMN);
    TRAY_TOP + height(left).max(height(right)) + 6
}

/// Onde ficam os botões OK e Cancelar: abaixo da aba mais alta. A "Bandeja"
/// cresce com a tabela dos ícones; as outras cabem até 630.
fn ok_top() -> i32 {
    (back_top() + 84).max(676)
}

/// Os ícones de um tipo, pela posição em `MARKED`.
fn of_kind(marked: &[IconState], kind: usize) -> Vec<usize> {
    marked.iter().enumerate().filter(|(_, state)| state.slot.icon == kind).map(|(at, _)| at).collect()
}

/// Mexe no ícone que está à vista de um tipo, se há algum.
fn shown_icon<T>(kind: usize, work: impl FnOnce(&mut IconState) -> T) -> Option<T> {
    MARKED.with_borrow_mut(|marked| {
        let at = of_kind(marked, kind).get(SHOWN.with_borrow(|shown| shown[kind])).copied()?;
        Some(work(&mut marked[at]))
    })
}

/// Refaz a lista de ícones de um tipo (os que podem ser vários) e mostra o escolhido.
fn list_icons(dialog: HWND, kind: usize) {
    if several(&ICONS[kind]) {
        let names: Vec<String> = MARKED.with_borrow(|marked| of_kind(marked, kind).into_iter().map(|at| marked[at].label()).collect());
        SHOWN.with_borrow_mut(|shown| shown[kind] = shown[kind].min(names.len().saturating_sub(1)));
        for id in [ID_WHICH, ID_WHICH_LOOKS] {
            let Ok(control) = crate::ui::item(dialog, id + kind) else { continue };
            unsafe {
                send(control, CB_RESETCONTENT, 0, 0);
                for name in &names {
                    send(control, CB_ADDSTRING, 0, localized(name).as_ptr() as isize);
                }
                let _ = EnableWindow(control, !names.is_empty());
            }
        }
    }
    show_icon(dialog, kind);
}

/// Põe nos controles o que está marcado no ícone à vista de um tipo. As escolhas de um
/// ícone extra ficam cinzas com ele desligado.
fn show_icon(dialog: HWND, kind: usize) {
    let def = &ICONS[kind];
    let state = shown_icon(kind, |state| state.clone());
    let on = state.as_ref().is_some_and(|state| state.on);
    let enable = |id: usize, on: bool| {
        if let Ok(control) = crate::ui::item(dialog, id) {
            let _ = unsafe { EnableWindow(control, on) };
        }
    };
    if several(def) {
        for id in [ID_WHICH, ID_WHICH_LOOKS] {
            if let Ok(control) = crate::ui::item(dialog, id + kind) {
                unsafe { send(control, CB_SETCURSEL, SHOWN.with_borrow(|shown| shown[kind]), 0) };
            }
        }
    }
    if let Some(index) = def.extra {
        if let Ok(control) = crate::ui::item(dialog, ID_EXTRA + index) {
            unsafe { send(control, BM_SETCHECK, on as usize, 0) };
        }
        enable(ID_EXTRA + index, state.is_some());
    }
    if def.extra == Some(crate::tray::HEAT) {
        let count = MARKED.with_borrow(|marked| of_kind(marked, kind).len());
        enable(ID_HEAT_ADD, count < trayicons::MOST_HEAT);
        // O primeiro não se remove: só se desliga.
        enable(ID_HEAT_REMOVE, state.as_ref().is_some_and(|state| !state.slot.id.is_empty()));
    }
    for f in 0..def.fields.len() {
        enable(ID_TRAY_FIELD + kind * 10 + f, on);
        enable(ID_TRAY_LABEL + kind * 10 + f, on);
        let Ok(control) = crate::ui::item(dialog, ID_TRAY_FIELD + kind * 10 + f) else { continue };
        unsafe {
            send(control, CB_RESETCONTENT, 0, 0);
            let Some(choice) = state.as_ref().and_then(|state| state.choices.get(f)) else { continue };
            for index in 0..choice.labels.len() {
                send(control, CB_ADDSTRING, 0, localized(&choice.full_label(index)).as_ptr() as isize);
            }
            send(control, CB_SETCURSEL, choice.selected, 0);
            // Aberta, a lista mostra os textos inteiros; o dispositivo e o
            // sensor na mesma linha pedem ainda mais largura.
            let dpi = crate::compat::GetDpiForWindow(dialog).max(96);
            send(control, CB_SETDROPPEDWIDTH, (if choice.groups.is_empty() { 380 } else { 520 } * dpi as i32 / 96) as usize, 0);
        }
    }
}

/// Mais um ícone de sensores, por enquanto só na caixa: o OK é que o cria.
fn add_heat(dialog: HWND) {
    let Some(kind) = ICONS.iter().position(|def| def.extra == Some(crate::tray::HEAT)) else { return };
    let added = MARKED.with_borrow_mut(|marked| {
        let here = of_kind(marked, kind);
        let taken: Vec<&str> = here.iter().map(|at| marked[*at].slot.id.as_str()).collect();
        let id = trayicons::next_heat(&taken)?;
        let mut state = marked[*here.first()?].clone();
        (state.slot, state.on) = (Slot::heat(&id), true);
        for (field, choice) in state.slot.def().fields.iter().zip(&mut state.choices) {
            let wanted = trayicons::HEAT_SENSOR_KEYS.iter().position(|key| *key == field.key).map_or("0", |place| trayicons::FRESH_HEAT[place]);
            choice.selected = choice.values.iter().position(|value| value == wanted).unwrap_or(0);
        }
        marked.insert(here.last()? + 1, state);
        Some(here.len())
    });
    if let Some(added) = added {
        SHOWN.with_borrow_mut(|shown| shown[kind] = added);
        list_icons(dialog, kind);
    }
}

fn remove_heat(dialog: HWND) {
    let Some(kind) = ICONS.iter().position(|def| def.extra == Some(crate::tray::HEAT)) else { return };
    let Some(slot) = shown_icon(kind, |state| state.slot.clone()).filter(|slot| !slot.id.is_empty()) else { return };
    MARKED.with_borrow_mut(|marked| marked.retain(|state| state.slot != slot));
    list_icons(dialog, kind);
    // O botão pode ter ficado cinza com o foco: sem isto o teclado ficaria sem resposta.
    if let Ok(which) = crate::ui::item(dialog, ID_WHICH + kind) {
        let _ = unsafe { SetFocus(Some(which)) };
    }
}

/// As fontes externas mudaram na caixa delas, com esta aberta: entram as novas, saem as
/// removidas, e o que já se marcou aqui nas outras fica.
fn sync_sources(dialog: HWND) {
    let Some(kind) = ICONS.iter().position(|def| def.extra == Some(crate::tray::OUTSIDE)) else { return };
    let look = |states: &[IconState]| of_kind(states, kind).into_iter().map(|at| (states[at].slot.id.clone(), states[at].name.clone(), states[at].on)).collect::<Vec<_>>();
    let now = with_app(|app| app.settings.devices.outside.iter().map(|source| (source.id.clone(), source.name.clone(), source.icon)).collect::<Vec<_>>());
    let before = TRAY.with_borrow(|saved| look(saved));
    if now.is_none_or(|now| now == before) {
        return;
    }
    let fresh = trayicons::states();
    let ours = |states: &[IconState], slot: &Slot| states.iter().find(|state| state.slot == *slot).cloned();
    let merged: Vec<IconState> = fresh
        .iter()
        .filter(|state| state.slot.icon == kind)
        .map(|state| {
            let (saved, marked) = (TRAY.with_borrow(|saved| ours(saved, &state.slot)), MARKED.with_borrow(|marked| ours(marked, &state.slot)));
            let mut merged = state.clone();
            if let (Some(saved), Some(marked)) = (saved, marked) {
                if marked.on != saved.on {
                    merged.on = marked.on;
                }
                for ((choice, saved), marked) in merged.choices.iter_mut().zip(&saved.choices).zip(&marked.choices) {
                    if marked.selected != saved.selected {
                        choice.selected = choice.values.iter().position(|value| marked.values.get(marked.selected) == Some(value)).unwrap_or(choice.selected);
                    }
                }
            }
            merged
        })
        .collect();
    // São os últimos da tabela: basta trocar o fim das duas listas.
    TRAY.with_borrow_mut(|saved| {
        saved.retain(|state| state.slot.icon != kind);
        saved.extend(fresh.into_iter().filter(|state| state.slot.icon == kind));
    });
    MARKED.with_borrow_mut(|marked| {
        marked.retain(|state| state.slot.icon != kind);
        marked.extend(merged);
    });
    list_icons(dialog, kind);
}

/// Uma parte do popup foi ligada noutro lugar, com esta caixa aberta: o OK não a desliga.
pub fn mark_line(line: Line) {
    let dialog = HWND(OPEN.get() as *mut c_void);
    if let Ok(control) = crate::ui::item(dialog, ID_POPUP_LINE + line as usize) {
        unsafe { send(control, BM_SETCHECK, 1, 0) };
    }
}

/// Grava as escolhas dos ícones que mudaram desde que a caixa abriu.
fn apply_tray(dialog: HWND) {
    for (i, (key, _)) in crate::tray::HINTS.iter().enumerate() {
        let wanted = checked(dialog, ID_HINT + i);
        with_app(|app| {
            if app.option(key, true) != wanted {
                app.set_hint(i, wanted);
            }
        });
    }
    let (before, marked) = (TRAY.with_borrow(Clone::clone), MARKED.with_borrow(Clone::clone));
    for gone in before.iter().filter(|state| state.slot.def().extra == Some(crate::tray::HEAT) && marked.iter().all(|now| now.slot != state.slot)) {
        trayicons::remove_heat(&gone.slot);
    }
    for state in &marked {
        let saved = before.iter().find(|saved| saved.slot == state.slot);
        let slot = match saved {
            Some(_) => state.slot.clone(),
            None => match trayicons::add_heat() {
                Some(slot) => slot,
                None => continue,
            },
        };
        for (f, (field, choice)) in slot.def().fields.iter().zip(&state.choices).enumerate() {
            if saved.is_none_or(|saved| saved.choices[f].selected != choice.selected)
                && let Some(value) = choice.values.get(choice.selected)
            {
                trayicons::set(&slot, field.key, value.clone());
            }
        }
        // Só o que se mudou aqui: a caixa dos sensores externos também liga o ícone deles.
        if saved.is_none_or(|saved| saved.on != state.on) {
            trayicons::set_shown(&slot, state.on);
        }
    }
}

/// O fundo dos ícones como está marcado na caixa.
fn chosen_back(dialog: HWND) -> backdrop::Choice {
    let [color, frame_color] = BACK_COLORS.get();
    let opacity = crate::ui::item(dialog, ID_BACK_OPACITY).map_or(100, |control| unsafe { send(control, TBM_GETPOS, 0, 0) });
    backdrop::Choice {
        mode: selected(dialog, ID_BACK).unwrap_or(0),
        color,
        opacity: opacity.clamp(0, 100) as u32,
        frame: selected(dialog, ID_BACK_FRAME).unwrap_or(0),
        frame_color,
        frame_text: checked(dialog, ID_BACK_NUMBERS),
        rounded: checked(dialog, ID_BACK_ROUNDED),
        contrast: selected(dialog, ID_BACK_CONTRAST).unwrap_or(0),
    }
}

/// Põe um fundo nos controles da aba (e na prévia).
fn show_back(dialog: HWND, back: &backdrop::Choice) {
    BACK_COLORS.set([back.color, back.frame_color]);
    let set = |id: usize, message: u32, wparam: usize, lparam: isize| {
        if let Ok(control) = crate::ui::item(dialog, id) {
            unsafe { send(control, message, wparam, lparam) };
        }
    };
    set(ID_BACK, CB_SETCURSEL, back.mode, 0);
    set(ID_BACK_OPACITY, TBM_SETPOS, 1, back.opacity as isize);
    set(ID_BACK_FRAME, CB_SETCURSEL, back.frame, 0);
    set(ID_BACK_NUMBERS, BM_SETCHECK, usize::from(back.boxed_numbers()), 0);
    set(ID_BACK_ROUNDED, BM_SETCHECK, usize::from(back.rounded), 0);
    set(ID_BACK_CONTRAST, CB_SETCURSEL, back.contrast, 0);
    repaint_preview(dialog);
}

/// Escolhe a cor do fundo (0) ou da borda (1), o que já a põe em uso.
fn choose_back_color(dialog: HWND, which: usize) {
    let (r, g, b) = BACK_COLORS.get()[which];
    let Some(color) = pick_color(dialog, r | g << 8 | b << 16) else { return };
    let color = (color & 0xFF, color >> 8 & 0xFF, color >> 16 & 0xFF);
    let back = chosen_back(dialog);
    show_back(dialog, &if which == 0 { backdrop::Choice { mode: backdrop::CUSTOM, color, ..back } } else { backdrop::Choice { frame: backdrop::FRAME_CUSTOM, frame_color: color, ..back } });
}

fn bar_text(bar: icon::Rgb, seen: bool) -> String {
    let (r, g, b) = bar;
    let tone = if backdrop::is_dark(bar) { "escura" } else { "clara" };
    let origin = if seen { "lida da tela" } else { "pelo tema do Windows" };
    format!("Barra de tarefas agora: {tone}, cor #{r:02X}{g:02X}{b:02X}, {origin}. Se ela mudar, os ícones acompanham.")
}

/// Um tique com a caixa aberta: os sensores andam e, se a barra de tarefas mudou de cor, a
/// prévia acompanha.
pub fn tick() {
    let dialog = HWND(OPEN.get() as *mut c_void);
    if dialog.is_invalid() {
        return;
    }
    if let Ok(tree) = crate::ui::item(dialog, ID_POPUP_SENSORS) {
        sensortree::sync(tree);
    }
    sync_sources(dialog);
    let Some(now) = with_app(|app| (app.backdrop.bar, app.backdrop.seen)) else { return };
    if BAR.replace(now) != now {
        crate::ui::set_text(dialog, ID_BACK_BAR, &bar_text(now.0, now.1));
        repaint_preview(dialog);
    }
}

/// Uma opacidade por escrito, igual nos menus e nas Opções.
pub fn percent_text(percent: u32) -> String {
    if percent == 0 { "0% (transparente)".to_string() } else { format!("{percent}%") }
}

/// A opacidade do popup marcada na barra.
fn popup_opacity(dialog: HWND) -> Option<u32> {
    let bar = crate::ui::item(dialog, ID_POPUP_OPACITY).ok()?;
    u32::try_from(unsafe { send(bar, TBM_GETPOS, 0, 0) }).ok()
}

/// Refaz a prévia e os números ao lado das opacidades.
fn repaint_preview(dialog: HWND) {
    let back = chosen_back(dialog);
    crate::ui::set_text(dialog, ID_BACK_PERCENT, &percent_text(back.opacity));
    if let Some(percent) = popup_opacity(dialog) {
        crate::ui::set_text(dialog, ID_POPUP_PERCENT, &percent_text(percent));
    }
    if let Ok(control) = crate::ui::item(dialog, ID_BACK_PREVIEW) {
        let _ = unsafe { InvalidateRect(Some(control), None, false) };
    }
}

/// O tema de cores marcado agora para um ícone, pela chave da escolha.
fn marked_theme(dialog: HWND, key: &str) -> usize {
    let place = ICONS.iter().enumerate().find_map(|(i, def)| Some((i, def.fields.iter().position(|field| field.key == key)?)));
    place.and_then(|(i, f)| selected(dialog, ID_TRAY_FIELD + i * 10 + f)).unwrap_or(0)
}

/// A prévia: ícones de exemplo, nas cores marcadas para cada um, com o fundo
/// marcado agora, sobre a barra de tarefas de verdade e sobre outras duas.
fn draw_preview(dialog: HWND, item: &DRAWITEMSTRUCT) {
    use crate::trayicons::{CPU_COLORS_KEY, DISK_COLORS_KEY, GPU_COLORS_KEY, HEAT_COLORS_KEY, NET_COLORS_KEY, OUTSIDE_COLORS_KEY};
    let Some(bar) = with_app(|app| app.backdrop.bar) else {
        return;
    };
    let theme = |own, key| icon::theme_colors(own, marked_theme(dialog, key));
    let (cpu, disk) = (theme(icon::CPU_COLORS, CPU_COLORS_KEY), theme(icon::DISK_COLORS, DISK_COLORS_KEY));
    let (gpu, heat) = (theme(icon::GPU_COLORS, GPU_COLORS_KEY), theme(icon::HEAT_COLORS, HEAT_COLORS_KEY));
    let outside = theme(icon::OUTSIDE_COLORS, OUTSIDE_COLORS_KEY);
    let net = icon::net_colors(marked_theme(dialog, NET_COLORS_KEY));
    let back = chosen_back(dialog);
    let real = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let area = item.rcItem;
    let height = area.bottom - area.top;
    let mut top = area.top;
    // Ampliado (o dobro), e três faixas no tamanho real: 3 partes para 2 cada.
    for (bar, size, parts) in [(bar, real * 2, 3), (bar, real, 2), (backdrop::DARK_BAR, real, 2), (backdrop::LIGHT_BAR, real, 2)] {
        let row = RECT { top, bottom: top + height * parts / 9, ..area };
        top = row.bottom;
        unsafe {
            let brush = CreateSolidBrush(COLORREF(bar.0 | bar.1 << 8 | bar.2 << 16));
            FillRect(item.hDC, &row, brush);
            let _ = DeleteObject(brush.into());
        }
        let before = icon::set_style(back.style(bar));
        let inner = icon::disk_inner(size);
        let wave: Vec<f32> = (0..icon::net_columns(size)).map(|i| 0.2 + 0.6 * ((i * 16 / size as usize * 29 + 7) % 100) as f32 / 100.0).collect();
        let level = vec![0.55; wave.len()];
        let usage: Vec<f32> = (0..8).map(|i| 25.0 + ((i * 37 + 11) % 70) as f32).collect();
        let icons = [
            icon::usage_graph(size, &wave, Some(&level), cpu),
            icon::IconRenderer::new().render_cores(size, &usage),
            icon::usage_bars(size, inner * 2 / 3, inner / 2, disk),
            icon::net_text(size, "1.2M", "21k", net),
            icon::usage_bars(size, inner / 3, inner / 2, gpu),
            icon::net_text(size, "54", "58", heat),
            icon::weather(size, Some(crate::outside::weather::Sky::Partly), true, "21°", outside),
            icon::net_leds(size, 3, 1, net),
            icon::net_lights(size, icon::NET_LIGHT_ROWS, 0, net),
        ];
        icon::set_style(before);
        let step = (row.right - row.left) / icons.len() as i32;
        for (i, icon) in icons.into_iter().enumerate() {
            let Some(icon) = icon else { continue };
            let (x, y) = (row.left + step * i as i32 + (step - size) / 2, (row.top + row.bottom - size) / 2);
            unsafe {
                let _ = DrawIconEx(item.hDC, x, y, icon, size, size, 0, None, DI_NORMAL);
                let _ = DestroyIcon(icon);
            }
        }
    }
}

/// O item escolhido numa caixa de seleção, pela posição.
fn selected(dialog: HWND, id: usize) -> Option<usize> {
    let control = crate::ui::item(dialog, id).ok()?;
    usize::try_from(unsafe { send(control, CB_GETCURSEL, 0, 0) }).ok()
}

/// Grava as escolhas da aba "Popup", se alguma mudou, e põe em prática.
fn apply_popup(dialog: HWND) {
    let address = selected(dialog, ID_POPUP_ADDRESS)
        .and_then(|index| ADDRESSES.with_borrow(|(before, keys)| keys.get(index).filter(|_| index != *before).cloned()));
    if let Some(key) = address {
        crate::set_popup_address(&key);
    }
    let Some(before) = crate::popup_settings() else { return };
    let mut popup = before.clone();
    for (i, def) in LINES.iter().enumerate() {
        popup.set_line(def.line, checked(dialog, ID_POPUP_LINE + i));
    }
    if let Some(top) = selected(dialog, ID_POPUP_TOP) {
        popup.top = (top as u8).min(MAX_TOP);
    }
    if let Some((rank, ..)) = selected(dialog, ID_POPUP_RANK).and_then(|index| crate::metrics::RANKS.get(index)) {
        popup.rank = *rank;
    }
    if let Some(theme) = selected(dialog, ID_POPUP_THEME) {
        popup.theme = if theme == 1 { Theme::Light } else { Theme::Dark };
    }
    popup.set_opacity(popup_opacity(dialog).unwrap_or(before.opacity()));
    if let Some(sensors) = crate::ui::item(dialog, ID_POPUP_SENSORS).ok().and_then(sensortree::chosen) {
        popup.sensors = sensors;
    }
    if let Some((_, mode)) = selected(dialog, ID_POPUP_MODE).and_then(|i| POPUP_MODES.get(i)) {
        popup.mode = *mode;
    }
    if let Some(side) = selected(dialog, ID_POPUP_SIDE) {
        popup.side = if side == 1 { Side::Left } else { Side::Right };
    }
    let changed = popup.top != before.top
        || popup.rank != before.rank
        || popup.theme != before.theme
        || popup.opacity() != before.opacity()
        || popup.sensors != before.sensors
        || popup.mode != before.mode
        || popup.side != before.side
        || LINES.iter().any(|def| popup.shows(def.line) != before.shows(def.line));
    if changed {
        crate::set_popup_settings(popup);
    }
}

/// Grava as escolhas da aba "Sensores" e põe em prática.
fn apply_sensors(dialog: HWND) {
    let before = sensors::watch_settings();
    let watch = sensors::Watch {
        disk: chosen(dialog, ID_ALERT_DISK, &DISK_LIMITS).unwrap_or(before.disk),
        gpu: chosen(dialog, ID_ALERT_GPU, &GPU_LIMITS).unwrap_or(before.gpu),
        cpu: chosen(dialog, ID_ALERT_CPU, &CPU_LIMITS).unwrap_or(before.cpu),
        both: checked(dialog, ID_ALERT_BOTH),
        maker_rest: checked(dialog, ID_ALERT_MAKER),
        failure: checked(dialog, ID_ALERT_FAILURE),
        all_disks: checked(dialog, ID_ALERT_ALL),
    };
    let log = checked(dialog, ID_SENSORS_LOG);
    let was_every = with_app(|app| app.store.number(sensors::LOG_EVERY_KEY, 60)).unwrap_or(60);
    let every = chosen(dialog, ID_SENSORS_EVERY, &LOG_INTERVALS).unwrap_or(was_every);
    sensors::set_watch_settings(watch);
    let kernel = checked(dialog, ID_KERNEL);
    if kernel != crate::kernel::enabled() {
        crate::kernel::choose(kernel);
    }
    let firmware = checked(dialog, ID_FIRMWARE);
    with_app(|app| app.set_option(crate::firmware::ENABLED_KEY, firmware));
    crate::firmware::set_enabled(firmware);
    let risky = checked(dialog, ID_RISKY);
    with_app(|app| app.set_option(crate::firmware::RISKY_KEY, risky));
    crate::firmware::set_risky(risky);
    let modules = checked(dialog, ID_MODULES);
    with_app(|app| app.set_option(crate::kernel::MODULES_KEY, modules));
    crate::kernel::set_modules(modules);
    let dell = checked(dialog, ID_DELL);
    with_app(|app| app.set_option(crate::kernel::DELL_KEY, dell));
    crate::kernel::set_dell(dell);
    let usb = checked(dialog, ID_USB);
    with_app(|app| app.set_option(sensors::usb::ASK_KEY, usb));
    sensors::usb::set_asks(usb);
    let mut logging = log;
    if log != sensors::logging() || (log && every != was_every) {
        let result = match (log, crate::sensors_log_path()) {
            (false, _) => sensors::set_log(None).map_err(|error| error.to_string()),
            (true, Some(path)) => sensors::set_log(Some((&path, every))).map_err(|error| format!("{}\n\n{error}", path.display())),
            (true, None) => Err("O programa não tem pasta de configurações.".to_string()),
        };
        if let Err(error) = result {
            logging = false;
            warn(dialog, &format!("Não foi possível gravar as leituras em arquivo.\n\n{error}"));
        }
    }
    with_app(|app| {
        app.store.set(sensors::DISK_LIMIT_KEY, watch.disk);
        app.store.set(sensors::GPU_LIMIT_KEY, watch.gpu);
        app.store.set(sensors::CPU_LIMIT_KEY, watch.cpu);
        app.store.set(sensors::BOTH_KEY, watch.both as u8);
        app.store.set(sensors::MAKER_REST_KEY, watch.maker_rest as u8);
        app.store.set(sensors::FAILURE_KEY, watch.failure as u8);
        app.store.set(sensors::GUARD_KEY, watch.all_disks as u8);
        app.store.set(sensors::LOG_KEY, logging as u8);
        app.store.set(sensors::LOG_EVERY_KEY, every);
        app.store.save();
    });
}

/// Mostra a cor de um destaque nas listas, ainda sem gravar.
fn show_color(which: usize, color: u32) {
    crate::window::set_highlight(which, color);
    crate::window::repaint();
}

/// Grava (como "RRGGBB") as cores dos destaques que mudaram.
fn apply_colors() {
    let now = [0, 1, 2].map(crate::window::highlight);
    for (which, (color, before)) in now.into_iter().zip(MARKS.get()).enumerate() {
        if color != before {
            let rgb = ((color & 0xFF) << 16) | (color & 0xFF00) | ((color >> 16) & 0xFF);
            with_app(|app| {
                app.store.set(crate::window::HIGHLIGHT_KEYS[which], format!("{rgb:06X}"));
                app.store.save();
            });
        }
    }
    MARKS.set(now);
}

/// Abre a caixa de cores do Windows para um dos destaques.
fn choose_color(owner: HWND, which: usize) {
    if let Some(color) = pick_color(owner, crate::window::highlight(which)) {
        show_color(which, color);
    }
}

const CUSTOM_COLORS_KEY: &str = "colors.custom";

/// A caixa de cores do Windows, já na cor atual (0x00BBGGRR).
fn pick_color(owner: HWND, current: u32) -> Option<u32> {
    use windows::Win32::UI::Controls::Dialogs::{CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW};
    // As "cores personalizadas" da caixa também são lembradas.
    let saved = with_app(|app| app.store.get(CUSTOM_COLORS_KEY).unwrap_or("").to_string()).unwrap_or_default();
    let mut custom = [COLORREF(0x00FF_FFFF); 16];
    for (slot, text) in custom.iter_mut().zip(saved.split(',')) {
        if let Ok(color) = u32::from_str_radix(text, 16) {
            *slot = COLORREF(color & 0x00FF_FFFF);
        }
    }
    let mut choice = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: COLORREF(current),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN,
        ..Default::default()
    };
    let picked = unsafe { ChooseColorW(&mut choice) }.as_bool();
    let colors: Vec<String> = custom.iter().map(|color| format!("{:06X}", color.0)).collect();
    with_app(|app| {
        app.store.set(CUSTOM_COLORS_KEY, colors.join(","));
        app.store.save();
    });
    picked.then_some(choice.rgbResult.0)
}

/// Mostra os controles de uma aba e esconde os das outras.
fn show_page(page: usize) {
    let controls = CONTROLS.with_borrow(|list| list.clone());
    for (owner, control) in controls {
        unsafe {
            let _ = ShowWindow(HWND(control as *mut c_void), if owner == page { SW_SHOWNA } else { SW_HIDE });
        }
    }
    crate::fit::page(HWND(OPEN.get() as *mut c_void));
}

fn checked(dialog: HWND, id: usize) -> bool {
    unsafe { crate::ui::item(dialog, id).is_ok_and(|control| send(control, BM_GETCHECK, 0, 0) == 1) }
}

/// O valor escolhido numa caixa de seleção.
fn chosen(dialog: HWND, id: usize, items: &[(&str, u32)]) -> Option<u32> {
    let control = crate::ui::item(dialog, id).ok()?;
    let index = unsafe { send(control, CB_GETCURSEL, 0, 0) };
    items.get(usize::try_from(index).ok()?).map(|(_, value)| *value)
}

fn warn(owner: HWND, text: &str) {
    let text = localized(text);
    unsafe {
        MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

/// Grava e põe em prática as opções que não dependem de privilégios.
fn apply_general(dialog: HWND) {
    crate::window::set_navigation(checked(dialog, ID_TREE));

    for i in 0..crate::window::SWITCHES.len() {
        let on = checked(dialog, ID_SWITCH + i);
        if on != crate::window::switch_on(i) && !crate::window::set_switch(i, on) {
            warn(dialog, crate::window::SHORTCUT_TAKEN);
        }
    }
    let tabs: Vec<usize> = crate::window::tab_choices().into_iter().map(|(section, ..)| section).filter(|section| checked(dialog, ID_TAB + section)).collect();
    crate::window::set_tabs(&tabs);
    apply_colors();

    let history = checked(dialog, ID_HISTORY);
    with_app(|app| app.set_option("history.background", history));
    crate::extras::set_history_background(history);
    let startup = checked(dialog, ID_STARTUP_ALERT);
    if startup != crate::alerts::watches_startup() {
        let folder = with_app(|app| {
            app.set_option(crate::alerts::STARTUP_KEY, startup);
            app.store.dir()
        });
        crate::alerts::watch_startup(startup, folder.flatten());
    }
    let usage = checked(dialog, ID_USAGE);
    if usage != crate::usage::enabled() {
        with_app(|app| app.set_option(crate::usage::KEY, usage));
        crate::usage::set_enabled(usage);
    }
    let net_process = checked(dialog, ID_NET_PROCESS);
    if with_app(|app| app.option("net.perprocess", false)) != Some(net_process) {
        with_app(|app| app.set_option("net.perprocess", net_process));
        crate::set_net_per_process(net_process);
    }
    let replies = checked(dialog, ID_NET_REPLIES);
    if replies != crate::network::measures() {
        with_app(|app| app.set_option(crate::network::REPLIES_KEY, replies));
        crate::network::set_measure(replies);
    }
    let delay = checked(dialog, ID_NET_DELAY);
    if delay != crate::connections::measures_delay() {
        with_app(|app| app.set_option(crate::connections::DELAY_KEY, delay));
        crate::connections::set_delay(delay);
    }
    let owners = checked(dialog, ID_NET_OWNERS);
    if owners != crate::connections::owners::on() {
        with_app(|app| app.set_option(crate::connections::owners::KEY, owners));
        crate::connections::owners::set(owners);
    }
    let shell = checked(dialog, ID_SHELL);
    if shell != crate::openfiles::shell::on() {
        crate::openfiles::shell::choose(dialog, shell);
    }
    let files = checked(dialog, ID_HISTORY_FILES);
    with_app(|app| app.set_option("history.files", files));
    crate::filewatch::set_enabled(files);
    let (services, windows) = (checked(dialog, ID_HISTORY_SERVICES), checked(dialog, ID_HISTORY_WINDOWS));
    with_app(|app| {
        app.set_option(crate::journal::SERVICES_KEY, services);
        app.set_option(crate::journal::KEY, windows);
    });
    crate::journal::set_services(services);
    let focus = checked(dialog, ID_HISTORY_FOCUS);
    with_app(|app| app.set_option(crate::windowlist::focus::KEY, focus));
    crate::windowlist::focus::start(focus);
    crate::journal::set_enabled(windows);
    let connections = checked(dialog, ID_HISTORY_CONNECTIONS);
    with_app(|app| app.set_option("history.connections", connections));
    crate::extras::set_history_connections(connections);
    let (note_processes, note_system) = (checked(dialog, ID_HISTORY_PROCESSES), checked(dialog, ID_HISTORY_SYSTEM));
    with_app(|app| {
        app.set_option("history.processes", note_processes);
        app.set_option("history.system", note_system);
    });
    crate::metrics::set_history_kinds(note_processes, note_system);
    if let Some(limit) = chosen(dialog, ID_HISTORY_LIMIT, &LIMITS) {
        with_app(|app| {
            app.store.set("history.limit", limit);
            app.store.save();
        });
        crate::metrics::set_history_limit(limit as usize);
    }
    let log = checked(dialog, ID_HISTORY_LOG);
    if log != crate::metrics::history_logging() {
        let result = match (log, crate::history_log_path()) {
            (false, _) => crate::metrics::set_history_log(None).map_err(|error| error.to_string()),
            (true, Some(path)) => crate::metrics::set_history_log(Some(&path)).map_err(|error| format!("{}\n\n{error}", path.display())),
            (true, None) => Err("O programa não tem pasta de configurações.".to_string()),
        };
        match result {
            Ok(()) => {
                with_app(|app| app.set_option("history.log", log));
            }
            Err(error) => {
                with_app(|app| app.set_option("history.log", false));
                warn(dialog, &format!("Não foi possível gravar o histórico em arquivo.\n\n{error}"));
            }
        }
    }

    if let Some(unit) = chosen(dialog, ID_NET_UNIT, &NET_UNITS) {
        with_app(|app| app.set_option(crate::perf::NET_BITS_KEY, unit == 1));
        crate::perf::set_net_bits(unit == 1);
    }

    if let Some(speed) = chosen(dialog, ID_SPEED, &crate::window::SPEEDS) {
        with_app(|app| {
            app.store.set("update.ms", speed);
            app.store.save();
        });
        crate::set_speed(speed);
    }

    apply_tray(dialog);
    crate::set_back(chosen_back(dialog));
    apply_popup(dialog);
    apply_sensors(dialog);

    let gpu = checked(dialog, ID_GPU);
    with_app(|app| app.set_option("draw.gpu", gpu));
    if crate::perf::set_gpu(gpu) {
        crate::drawing_changed();
    }

    let vendor = checked(dialog, ID_GPU_VENDOR);
    with_app(|app| app.set_option(crate::gpu::VENDOR_KEY, vendor));
    crate::gpu::set_vendor_sensors(vendor);
    let monitors = checked(dialog, ID_MONITORS);
    with_app(|app| app.set_option(crate::gpu::MONITORS_KEY, monitors));
    crate::gpu::set_ask_monitors(monitors);

    if let Some(places) = chosen(dialog, ID_GPU_DECIMALS, &DECIMAL_CHOICES) {
        with_app(|app| {
            app.store.set(crate::gpu::DECIMALS_KEY, places);
            app.store.save();
        });
        crate::gpu::set_decimals(places);
        crate::window::repaint();
    }
    if let Some(linger) = chosen(dialog, ID_LINGER, &LINGERS) {
        with_app(|app| {
            app.store.set("highlight.ms", linger);
            app.store.save();
        });
        crate::metrics::set_linger(linger as u64);
    }
}

/// A frase da aba "Início", conforme as duas caixas como estão agora.
fn show_start(dialog: HWND) {
    let plan = Plan { autostart: checked(dialog, ID_AUTOSTART), admin: checked(dialog, ID_ADMIN), own_admin: elevate::account_is_admin() };
    let text = plan.text(&elevate::owner_name());
    crate::ui::set_text(dialog, ID_START_NOTE, &text);
}

/// Grava as opções e põe em prática o que mudou.
fn apply(dialog: HWND, admin: bool, autostart: bool) {
    let Some((was_admin, was_autostart, main)) = with_app(|app| {
        let was = (app.option("run.admin", false), app.option("run.autostart", true), app.hwnd);
        app.set_option("run.admin", admin);
        app.set_option("run.autostart", autostart);
        was
    }) else {
        return;
    };
    let elevated = elevate::is_elevated();
    let plan = Plan { autostart, admin, own_admin: elevate::account_is_admin() };
    // Quem inicia é a tarefa ou, sem ela, o registro da conta: nunca os dois.
    let by_account = |on: bool| {
        if let Err(error) = crate::startup::set(on) {
            warn(dialog, &format!("Não foi possível mudar o início com o Windows.\n\n{error}"));
        }
    };

    if admin && elevated {
        // Já temos os privilégios: basta criar (ou atualizar) a tarefa.
        let task = if plan.by_task() { elevate::install_task(autostart) } else { Ok(()) };
        if let Err(error) = &task {
            warn(dialog, &format!("Não foi possível criar a tarefa agendada: o início com o Windows vai passar pelo aviso de administrador.\n\n{}", error.message()));
        }
        by_account(autostart && !(plan.by_task() && task.is_ok()));
        return;
    }
    if admin {
        // Nada mudou, ou só o que esta conta muda sozinha: não há por que
        // pedir a elevação de novo.
        if was_admin && plan.by_task() && autostart == was_autostart && elevate::task_autostart() == Some(autostart) {
            return;
        }
        // O registro garante o início até a cópia elevada criar a tarefa, que
        // então o apaga (`startup::refresh`).
        by_account(autostart);
        if was_admin && !plan.by_task() {
            return;
        }
        // Uma cópia elevada assume (é aqui que o UAC pergunta) e cria a tarefa
        // ao iniciar; esta instância sai para dar lugar a ela.
        if elevate::take_over() {
            unsafe {
                let _ = DestroyWindow(main);
            }
        } else {
            with_app(|app| app.set_option("run.admin", false));
            warn(dialog, "A elevação não foi concedida: o programa continua com o usuário normal, e a opção de administrador fica desligada.");
        }
        return;
    }
    by_account(autostart);
    if was_admin && elevate::task_installed() {
        // Apagar a tarefa também exige privilégios.
        let removed = if elevated {
            elevate::remove_task().is_ok()
        } else {
            elevate::relaunch_elevated(&[elevate::REMOVE_TASK.to_string()])
        };
        if !removed {
            warn(dialog, "Não foi possível apagar a tarefa agendada \"Explore your System\". Ela pode ser removida pelo Agendador de Tarefas do Windows.");
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let (id, code) = (wparam.0 & 0xFFFF, (wparam.0 >> 16) as u32);
            match id {
                c if code == BN_CLICKED && (ID_EXTRA..ID_EXTRA + crate::tray::EXTRAS).contains(&c) => {
                    if let Some(kind) = ICONS.iter().position(|def| def.extra == Some(c - ID_EXTRA)) {
                        shown_icon(kind, |state| state.on = checked(hwnd, c));
                        show_icon(hwnd, kind);
                    }
                }
                c if code == CBN_SELCHANGE && (ID_WHICH..ID_WHICH + ICON_KINDS).contains(&c) || (ID_WHICH_LOOKS..ID_WHICH_LOOKS + ICON_KINDS).contains(&c) && code == CBN_SELCHANGE => {
                    let kind = if c < ID_WHICH_LOOKS { c - ID_WHICH } else { c - ID_WHICH_LOOKS };
                    if let Some(at) = selected(hwnd, c) {
                        SHOWN.with_borrow_mut(|shown| shown[kind] = at);
                        show_icon(hwnd, kind);
                        repaint_preview(hwnd);
                    }
                }
                ID_HEAT_ADD if code == BN_CLICKED => add_heat(hwnd),
                ID_HEAT_REMOVE if code == BN_CLICKED => remove_heat(hwnd),
                ID_ADMIN | ID_AUTOSTART if code == BN_CLICKED => show_start(hwnd),
                ID_OK => {
                    let (admin, autostart) = (checked(hwnd, ID_ADMIN), checked(hwnd, ID_AUTOSTART));
                    apply_general(hwnd);
                    // Por último: pode trocar esta instância por uma elevada.
                    apply(hwnd, admin, autostart);
                    if let Some(Some(failure)) = with_app(|app| app.store.failure().map(str::to_string)) {
                        warn(hwnd, &format!("As opções valem agora, mas não puderam ser gravadas: na próxima vez o programa volta ao que era.\n\n{failure}"));
                    }
                    let language = crate::ui::item(hwnd, ID_LANGUAGE).map_or(-1, |list| unsafe { send(list, CB_GETCURSEL, 0, 0) });
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    if let Ok(position) = usize::try_from(language) {
                        crate::lang::choose(position);
                    }
                }
                ID_KEEP_LIST if code == BN_CLICKED => crate::keeplist::open(hwnd),
                ID_OUTSIDE | ID_OUTSIDE_TRAY | ID_OUTSIDE_POPUP if code == BN_CLICKED => crate::outsidebox::open(hwnd),
                ID_STATUS_FIELDS if code == BN_CLICKED => crate::window::choose_status_fields(hwnd),
                ID_DEFAULTS if code == BN_CLICKED => crate::defaults::open(hwnd),
                ID_SPLITS if code == BN_CLICKED => crate::window::restore_splits(),
                ID_TOOLS if code == BN_CLICKED => crate::tools::open(Some(hwnd)),
                ID_SENSOR_LIMITS if code == BN_CLICKED => crate::limits::choose(hwnd),
                ID_CANCEL => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                c if code == BN_CLICKED && (ID_COLOR..ID_COLOR + 3).contains(&c) => choose_color(hwnd, c - ID_COLOR),
                // Marcar pede o aviso; sem o "sim", volta a ficar desmarcada.
                ID_RISKY if code == BN_CLICKED => {
                    if checked(hwnd, ID_RISKY)
                        && !crate::firmware::accept_risk(Some(hwnd))
                        && let Ok(risky) = crate::ui::item(hwnd, ID_RISKY)
                    {
                        unsafe { send(risky, BM_SETCHECK, 0, 0) };
                    }
                }
                ID_NET_OWNERS if code == BN_CLICKED => {
                    if checked(hwnd, ID_NET_OWNERS)
                        && !crate::connections::owners::accept(hwnd)
                        && let Ok(owners) = crate::ui::item(hwnd, ID_NET_OWNERS)
                    {
                        unsafe { send(owners, BM_SETCHECK, 0, 0) };
                    }
                }
                ID_DELL if code == BN_CLICKED => {
                    if checked(hwnd, ID_DELL)
                        && !crate::kernel::accept_dell(hwnd)
                        && let Ok(dell) = crate::ui::item(hwnd, ID_DELL)
                    {
                        unsafe { send(dell, BM_SETCHECK, 0, 0) };
                    }
                }
                ID_USB if code == BN_CLICKED => {
                    if checked(hwnd, ID_USB)
                        && !sensors::usb::accept(hwnd)
                        && let Ok(usb) = crate::ui::item(hwnd, ID_USB)
                    {
                        unsafe { send(usb, BM_SETCHECK, 0, 0) };
                    }
                }
                ID_MONITORS if code == BN_CLICKED => {
                    if checked(hwnd, ID_MONITORS)
                        && !crate::monitors::accept(hwnd)
                        && let Ok(monitors) = crate::ui::item(hwnd, ID_MONITORS)
                    {
                        unsafe { send(monitors, BM_SETCHECK, 0, 0) };
                    }
                }
                ID_MODULES if code == BN_CLICKED => {
                    if checked(hwnd, ID_MODULES)
                        && !crate::kernel::accept_modules(hwnd)
                        && let Ok(modules) = crate::ui::item(hwnd, ID_MODULES)
                    {
                        unsafe { send(modules, BM_SETCHECK, 0, 0) };
                    }
                }
                ID_KERNEL_SETUP if code == BN_CLICKED => {
                    crate::kernel::setup(hwnd);
                    // O assistente pode ter ligado a leitura.
                    if let Ok(on) = crate::ui::item(hwnd, ID_KERNEL)
                        && crate::kernel::enabled()
                    {
                        unsafe { send(on, BM_SETCHECK, 1, 0) };
                    }
                }
                ID_BACK_ROUNDED if code == BN_CLICKED => repaint_preview(hwnd),
                // Pedir a borda dos números traz de volta a de todos, se não havia…
                ID_BACK_NUMBERS if code == BN_CLICKED => {
                    let back = chosen_back(hwnd);
                    let frame = if back.frame_text && back.frame == backdrop::NO_FRAME { 0 } else { back.frame };
                    show_back(hwnd, &backdrop::Choice { frame, ..back });
                }
                // …e sem borda nenhuma a dos números também se desmarca.
                ID_BACK_FRAME if code == CBN_SELCHANGE => show_back(hwnd, &chosen_back(hwnd)),
                ID_BACK | ID_BACK_CONTRAST if code == CBN_SELCHANGE => repaint_preview(hwnd),
                // As cores de um ícone também aparecem na prévia.
                c if code == CBN_SELCHANGE && (ID_TRAY_FIELD..ID_TRAY_LABEL).contains(&c) => repaint_preview(hwnd),
                ID_BACK_COLOR if code == BN_CLICKED => choose_back_color(hwnd, 0),
                ID_BACK_FRAME_COLOR if code == BN_CLICKED => choose_back_color(hwnd, 1),
                ID_BACK_RESET if code == BN_CLICKED => show_back(hwnd, &backdrop::DEFAULT),
                ID_COLOR_RESET if code == BN_CLICKED => {
                    for (i, color) in crate::window::HIGHLIGHT_DEFAULTS.into_iter().enumerate() {
                        show_color(i, color);
                    }
                }
                c if lparam.0 == 0 && (CMD_PAGE..CMD_PAGE + PAGES.len()).contains(&c) => unsafe {
                    if let Ok(pages) = crate::ui::item(hwnd, ID_PAGES) {
                        send(pages, TCM_SETCURSEL, c - CMD_PAGE, 0);
                    }
                    show_page(c - CMD_PAGE);
                },
                _ => {}
            }
            LRESULT(0)
        }
        // As barras deslizantes da opacidade.
        WM_HSCROLL => {
            repaint_preview(hwnd);
            LRESULT(0)
        }
        WM_DRAWITEM if wparam.0 == ID_BACK_PREVIEW => {
            // SAFETY: em WM_DRAWITEM, lparam aponta para um DRAWITEMSTRUCT.
            draw_preview(hwnd, unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) });
            LRESULT(1)
        }
        WM_NOTIFY => {
            // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa com NMHDR.
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            if header.idFrom == ID_PAGES && header.code == TCN_SELCHANGE {
                show_page(unsafe { send(header.hwndFrom, TCM_GETCURSEL, 0, 0) }.max(0) as usize);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            // Sem o OK, as cores dos destaques voltam ao que eram.
            for (which, color) in MARKS.get().into_iter().enumerate() {
                show_color(which, color);
            }
            OPEN.set(0);
            CONTROLS.with_borrow_mut(Vec::clear);
            TRAY.with_borrow_mut(Vec::clear);
            MARKED.with_borrow_mut(Vec::clear);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Quem abre a caixa numa aba tem de cair nela, mesmo que a ordem mude.
    /// Dois controles com o mesmo número compilam em silêncio.
    #[test]
    fn numeros_dos_controles_sem_repetir() {
        let mut seen = std::collections::HashMap::new();
        for line in include_str!("options.rs").lines().filter_map(|line| line.strip_prefix("const ID_")) {
            let Some((name, value)) = line.trim_end_matches(';').split_once(": usize = ") else { continue };
            assert!(seen.insert(value.to_string(), name).is_none(), "{name} repete o {value}");
        }
        assert!(seen.len() > 50);
        // As que vêm de tabela: o primeiro número mais o índice.
        let tables = [(ID_EXTRA, crate::tray::EXTRA_KEYS.len()), (ID_SWITCH, crate::window::SWITCHES.len()), (ID_HINT, crate::tray::HINTS.len()), (ID_BACK, 1), (ID_WHICH, ICON_KINDS), (ID_WHICH_LOOKS, ICON_KINDS), (ID_POPUP_LINE, LINES.len()), (ID_COLOR, 3), (ID_TAB, crate::sections::SECTIONS.len())];
        for (first, count) in tables {
            for id in first + 1..first + count {
                assert!(!seen.contains_key(&id.to_string()), "o {id} é da tabela que começa em {first} e de {}", seen[&id.to_string()]);
            }
        }
    }

    #[test]
    fn abas_no_lugar() {
        let named = [(PAGE_TABS, "Abas"), (PAGE_TRAY, "Bandeja"), (PAGE_POPUP, "Popup"), (PAGE_LOOKS, "Aparência"), (PAGE_HISTORY, "Histórico"), (PAGE_SENSORS, "Sensores")];
        assert!(named.iter().all(|(page, title)| PAGES[*page] == *title));
    }

    /// Um controle da aba "Bandeja" com o número de outro lê e grava no errado.
    #[test]
    fn numeros_da_bandeja_sem_colisao() {
        let mut seen = std::collections::HashSet::new();
        for (i, def) in ICONS.iter().enumerate() {
            for f in 0..def.fields.len() {
                assert!(f < 10 && seen.insert(ID_TRAY_FIELD + i * 10 + f) && seen.insert(ID_TRAY_LABEL + i * 10 + f), "{} {f}", def.menu);
            }
        }
    }
}
