//! Caixa de Opções, em abas: "Geral" (navegação, janela, velocidade de
//! atualização), "Privilégios" (executar como administrador, iniciar com o
//! Windows), "Exibição" (desenho pela GPU, duração e cores dos destaques),
//! "Bandeja" (tudo o que o menu do ícone configura: ícone principal, ícones
//! extras, estilo, escala, cores e placa dos ícones de rede e de GPU), "Popup"
//! (o mesmo que o link "Configurações" do popup: linhas, processos, tema,
//! transparência e modo), "Histórico" (o que registrar, quantos eventos
//! guardar, gravar em arquivo) e "Sensores" (avisos e gravação das leituras).

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::{NMHDR, TCIF_TEXT, TCITEMW, TCM_GETCURSEL, TCM_INSERTITEMW, TCM_SETCURSEL, TCN_SELCHANGE, WC_TABCONTROLW};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING,
    CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, DefWindowProcW, DestroyWindow, GetDlgItem, IsIconic, MB_ICONWARNING, MB_OK,
    MessageBoxW, SW_HIDE, SW_RESTORE, SW_SHOWNA, SetForegroundWindow, ShowWindow, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WM_NOTIFY, WM_SETFONT, WS_CLIPSIBLINGS, WS_GROUP, WS_TABSTOP, WS_VSCROLL,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::elevate;
use crate::sensors;
use crate::trayicons::{self, ICONS};
use crate::settings::{LINES, MAX_TOP, Mode, TRANSPARENCY, Theme};
use crate::ui::{self, Dialog, send, wide};
use crate::with_app;

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_ADMIN: usize = 101;
const ID_AUTOSTART: usize = 102;
const ID_TABS: usize = 103;
const ID_TREE: usize = 104;
const ID_TOPMOST: usize = 105;
const ID_HOTKEY: usize = 106;
const ID_SPEED: usize = 107;
const ID_GPU: usize = 108;
const ID_LINGER: usize = 109;
/// Casas decimais do uso de GPU por processo.
const ID_GPU_DECIMALS: usize = 111;
const ID_HISTORY: usize = 110;
/// Mais o índice do ícone extra (`tray::EXTRA_KEYS`).
const ID_EXTRA: usize = 160;
/// As escolhas da aba "Bandeja": 400 + 10 por ícone (`trayicons::ICONS`) +
/// a escolha; o rótulo de cada uma, 50 adiante (para ficar cinza junto).
const ID_TRAY_FIELD: usize = 400;
const ID_TRAY_LABEL: usize = 450;
const ID_HISTORY_CONNECTIONS: usize = 112;
const ID_NET_PROCESS: usize = 113;
/// A janela abre maximizada quando vem da bandeja.
const ID_MAXIMIZED: usize = 115;
const ID_HISTORY_FILES: usize = 114;
const ID_HISTORY_PROCESSES: usize = 116;
const ID_HISTORY_SYSTEM: usize = 117;
const ID_HISTORY_LIMIT: usize = 118;
const ID_HISTORY_LOG: usize = 119;
/// Mais 0, 1 ou 2: escolher a cor do destaque (novo, encerrado, serviço).
const ID_COLOR: usize = 120;
const ID_COLOR_RESET: usize = 123;
const ID_GPU_VENDOR: usize = 124;
const ID_NET_UNIT: usize = 125;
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
const ID_PAGES: usize = 150;
/// Mais a posição em `settings::LINES`: as linhas do popup (180 a 191).
const ID_POPUP_LINE: usize = 180;
const ID_POPUP_TOP: usize = 141;
const ID_POPUP_THEME: usize = 142;
const ID_POPUP_TRANSPARENCY: usize = 143;
const ID_POPUP_MODE: usize = 144;
/// Mais o número da aba: troca de aba por comando (sem controle de origem).
const CMD_PAGE: usize = 200;

const PAGES: [&str; 7] = ["Geral", "Privilégios", "Exibição", "Bandeja", "Popup", "Histórico", "Sensores"];
/// A aba "Bandeja", aberta direto pelo menu do ícone.
pub const PAGE_TRAY: usize = 3;
/// A aba "Popup", aberta direto pelo menu de configurações do popup.
pub const PAGE_POPUP: usize = 4;
/// A aba "Histórico", para quem abre a caixa já nela.
pub const PAGE_HISTORY: usize = 5;
/// A aba "Sensores", aberta direto pelo menu da seção.
pub const PAGE_SENSORS: usize = 6;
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
/// Intervalos de atualização, em milissegundos (0 = pausada).
/// A unidade do tráfego de rede (`perf::NET_BITS_KEY`).
const NET_UNITS: [(&str, u32); 2] = [("Bytes por segundo (KB/s, MB/s)", 0), ("Bits por segundo (kbps, Mbps)", 1)];
const SPEEDS: [(&str, u32); 4] = [("Rápida (0,5 s)", 500), ("Normal (1 s)", 1000), ("Lenta (2 s)", 2000), ("Pausada", 0)];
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
    static TRAY: RefCell<Vec<trayicons::IconState>> = const { RefCell::new(Vec::new()) };
}

/// Abre a caixa de Opções já numa das abas.
pub fn open_page(page: usize) {
    open();
    let dialog = HWND(OPEN.get() as *mut c_void);
    if !dialog.is_invalid() && page < PAGES.len() {
        unsafe { send(dialog, WM_COMMAND, CMD_PAGE + page, 0) };
    }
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
    let Some((admin, autostart, topmost, hotkey, speed, extras)) = with_app(|app| {
        (
            app.option("run.admin", false),
            app.option("run.autostart", true),
            app.option("window.topmost", false),
            app.option("hotkey.show", false),
            app.store.number("update.ms", 1000),
            crate::tray::EXTRA_KEYS.map(|key| app.option(key, false)),
        )
    }) else {
        return;
    };
    let tray = trayicons::states();
    let Some(popup) = crate::popup_settings() else {
        return;
    };
    let Ok(d) = Dialog::create(w!("ExploreYourSystemOptions"), "Opções do Explore your System", wndproc, 468, ok_top() + 36, None, false) else {
        return;
    };
    OPEN.set(d.hwnd.0 as isize);
    CONTROLS.with_borrow_mut(Vec::clear);
    let none = WINDOW_EX_STYLE(0);
    let bold = ui::font(d.dpi, true).0 as usize;
    // Cada controle é anotado na aba em que aparece.
    let on = |page: usize, control: HWND| {
        CONTROLS.with_borrow_mut(|list| list.push((page, control.0 as isize)));
        control
    };
    let heading = |page: usize, text: &str, y: i32| {
        let control = on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y, 420, 18));
        unsafe { send(control, WM_SETFONT, bold, 1) };
    };
    let label = |page: usize, text: &str, y: i32, h: i32| on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y, 420, h));
    let check = WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32;
    let radio = WS_TABSTOP.0 | BS_AUTORADIOBUTTON as u32;
    let combo = |page: usize, id: usize, y: i32, items: &[(&str, u32)], current: u32| {
        let style = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
        let control = on(page, d.add(w!("COMBOBOX"), "", style, none, id, 24, y, 220, 220));
        let selected = items.iter().position(|(_, value)| *value == current).unwrap_or(1);
        unsafe {
            for (text, _) in items {
                send(control, CB_ADDSTRING, 0, wide(text).as_ptr() as isize);
            }
            send(control, CB_SETCURSEL, selected, 0);
        }
    };

    // --- Geral -------------------------------------------------------------------
    // Como trocar de seção na janela principal: abas ou árvore lateral.
    heading(0, "Navegação entre as seções", 44);
    let tabs_box = on(0, d.add(w!("BUTTON"), "Abas no topo da janela", radio | WS_GROUP.0, none, ID_TABS, 24, 66, 420, 20));
    let tree_box = on(0, d.add(w!("BUTTON"), "Árvore lateral (modo Explorer)", radio, none, ID_TREE, 24, 88, 420, 20));
    let tree = crate::window::navigation_tree();
    heading(0, "Janela", 124);
    let topmost_box = on(0, d.add(w!("BUTTON"), "Manter a janela por cima das outras", check | WS_GROUP.0, none, ID_TOPMOST, 24, 146, 420, 20));
    let hotkey_box = on(0, d.add(w!("BUTTON"), "Abrir a janela com o atalho global Ctrl+Alt+Insert", check, none, ID_HOTKEY, 24, 190, 420, 20));
    let maximized_box = on(0, d.add(w!("BUTTON"), "Abrir a janela maximizada ao vir da bandeja", check, none, ID_MAXIMIZED, 24, 168, 420, 20));
    heading(0, "Velocidade de atualização", 226);
    combo(0, ID_SPEED, 248, &SPEEDS, speed);
    label(0, "Vale para o ícone, o popup e a janela. Os gráficos guardam 600 leituras: 5 minutos na rápida, 10 na normal e 20 na lenta.", 276, 36);
    heading(0, "Unidade do tráfego de rede", 322);
    combo(0, ID_NET_UNIT, 344, &NET_UNITS, u32::from(crate::perf::net_bits()));
    label(0, "Vale para tudo o que mostra rede: página Rede, Performance, popup, ícone e dica da bandeja, colunas da lista de processos e Detalhes.", 372, 36);

    heading(0, "Início do Windows", 418);
    let autostart_box = on(0, d.add(w!("BUTTON"), "Iniciar com o Windows, nesta conta de usuário", check | WS_GROUP.0, none, ID_AUTOSTART, 24, 440, 420, 20));
    label(0, "Abre só o ícone da bandeja. Com \"Sempre executar como administrador\" (aba Privilégios) já inicia elevado, sem perguntar; sem ela, inicia com os privilégios comuns da conta.", 464, 52);

    // --- Privilégios ---------------------------------------------------------------
    heading(1, "Privilégios de administrador", 44);
    let status = if elevate::is_elevated() {
        "Agora: executando como administrador."
    } else {
        "Agora: executando sem privilégios de administrador. Dados de processos do sistema e de outros usuários ficam indisponíveis, e não é possível agir sobre eles."
    };
    label(1, status, 68, 50);
    let admin_box = on(1, d.add(w!("BUTTON"), "Sempre executar como administrador", check | WS_GROUP.0, none, ID_ADMIN, 24, 124, 420, 20));
    let note = "Ao ativar, o Windows pede a confirmação de administrador uma única vez. Depois disso o Explore your System passa a ser iniciado por uma tarefa agendada com privilégios elevados, sem novos avisos. Para iniciar junto com o Windows, com ou sem administrador, veja a aba Geral.";
    label(1, note, 150, 80);
    heading(1, "Rede por processo", 252);
    let net_process = with_app(|app| app.option("net.perprocess", false)).unwrap_or(false);
    let net_box = on(1, d.add(w!("BUTTON"), "Medir o uso de rede de cada processo (precisa de administrador)", check | WS_GROUP.0, none, ID_NET_PROCESS, 24, 272, 420, 20));
    label(1, &format!("Agora: {}", crate::net_per_process_state()), 294, 52);

    // --- Exibição ------------------------------------------------------------------
    heading(2, "Desenho na tela", 44);
    let gpu_box = on(2, d.add(w!("BUTTON"), "Desenhar pela placa de vídeo (GPU)", check | WS_GROUP.0, none, ID_GPU, 24, 66, 420, 20));
    let state = match (crate::perf::gpu_wanted(), crate::perf::gpu_state()) {
        (true, 1) => "Agora: desenhando pela GPU (Direct3D).",
        (true, 2) => "Agora: a GPU recusou o desenho; o programa voltou sozinho para a CPU.",
        (true, _) => "Agora: opção ligada; a troca vale ao confirmar, sem reiniciar.",
        (false, _) => "Agora: desenhando pela CPU.",
    };
    label(2, state, 90, 18);
    let note = "Vale para tudo o que o programa desenha (Performance, Rede, popup, filtros, Detalhes, painel, núcleos). Serve qualquer placa, pelo Direct3D; se ela recusar, volta à CPU sem aviso. Custa memória a mais; a coleta segue na CPU.";
    label(2, note, 112, 52);
    heading(2, "Destaque na lista de processos", 180);
    label(2, "Manter destacados os processos novos e os encerrados por:", 202, 18);
    combo(2, ID_LINGER, 224, &LINGERS, crate::metrics::linger_ms() as u32);
    // As cores dos destaques: cada botão abre a caixa de cores do Windows.
    for (i, (title, x, width)) in [("Cor dos novos…", 24, 106), ("Cor dos encerrados…", 134, 134), ("Cor dos serviços…", 272, 110)].into_iter().enumerate() {
        on(2, d.add(w!("BUTTON"), title, WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_COLOR + i, x, 252, width, 24));
    }
    on(2, d.add(w!("BUTTON"), "Padrão", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_COLOR_RESET, 386, 252, 58, 24));
    heading(2, "Uso de GPU de cada processo", 290);
    label(2, "Casas depois da vírgula; o que daria zero nessas casas não aparece:", 312, 18);
    combo(2, ID_GPU_DECIMALS, 334, &DECIMAL_CHOICES, crate::gpu::decimals() as u32);
    heading(2, "Sensores da GPU", 372);
    let vendor_box = on(2, d.add(w!("BUTTON"), "Ler os sensores pelas bibliotecas do fabricante", check | WS_GROUP.0, none, ID_GPU_VENDOR, 24, 394, 420, 20));
    let note = "Clocks, consumo em watts, tensão, temperaturas e ventoinha pela NVAPI (NVIDIA), ADL (AMD) e IGCL (Intel), que vêm com o driver. Só a do fabricante de cada placa é aberta, e só da pasta do Windows.";
    label(2, note, 418, 52);

    // --- Bandeja --------------------------------------------------------------------
    // O mesmo que o menu do ícone configura, num lugar só.
    let page = PAGE_TRAY;
    // Cada ícone é uma seção: o título (a caixa que liga o ícone, em negrito,
    // nos extras) e as escolhas dele logo abaixo, recuadas. Tudo da tabela.
    let mut extra_boxes = Vec::new();
    let mut y = 44;
    for (i, (def, state)) in ICONS.iter().zip(&tray).enumerate() {
        match def.extra {
            None => heading(page, def.title, y),
            Some(index) => {
                let control = on(page, d.add(w!("BUTTON"), def.title, check | WS_GROUP.0, none, ID_EXTRA + index, 24, y, 420, 20));
                unsafe { send(control, WM_SETFONT, bold, 1) };
                extra_boxes.push((index, control));
            }
        }
        y += TRAY_TITLE;
        for (f, (field, choice)) in def.fields.iter().zip(&state.choices).enumerate() {
            on(page, d.add(w!("STATIC"), field.label, 0, none, ID_TRAY_LABEL + i * 10 + f, 44, y + 3, 86, 18));
            let style = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32 | if def.extra.is_none() && f == 0 { WS_GROUP.0 } else { 0 };
            let control = on(page, d.add(w!("COMBOBOX"), "", style, none, ID_TRAY_FIELD + i * 10 + f, 134, y, 310, 240));
            unsafe {
                for text in &choice.labels {
                    send(control, CB_ADDSTRING, 0, wide(text).as_ptr() as isize);
                }
                send(control, CB_SETCURSEL, choice.selected, 0);
            }
            y += TRAY_ROW;
        }
        y += TRAY_GAP;
    }
    TRAY.with_borrow_mut(|saved| *saved = tray);

    // --- Popup ----------------------------------------------------------------------
    // O mesmo que o link "Configurações" do popup, na ordem do menu dele.
    let page = PAGE_POPUP;
    heading(page, "Linhas do popup", 44);
    let mut line_boxes = Vec::new();
    for (i, def) in LINES.iter().enumerate() {
        // Duas colunas: as seis primeiras à esquerda, as outras à direita.
        let (x, y) = if i < 6 { (24, 66 + 22 * i as i32) } else { (234, 66 + 22 * (i as i32 - 6)) };
        let style = check | if i == 0 { WS_GROUP.0 } else { 0 };
        line_boxes.push((def.line, on(page, d.add(w!("BUTTON"), def.label, style, none, ID_POPUP_LINE + i, x, y, 206, 20))));
    }
    heading(page, "Aparência e comportamento", 206);
    // Um rótulo à esquerda e a caixa de seleção à direita.
    let choice = |id: usize, text: &str, y: i32, items: &[String], selected: usize| {
        on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y + 3, 170, 18));
        let style = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
        let control = on(page, d.add(w!("COMBOBOX"), "", style, none, id, 198, y, 246, 240));
        unsafe {
            for text in items {
                send(control, CB_ADDSTRING, 0, wide(text).as_ptr() as isize);
            }
            send(control, CB_SETCURSEL, selected.min(items.len().saturating_sub(1)), 0);
        }
    };
    let counts = (0..=MAX_TOP).map(|n| if n == 0 { "Nenhum".to_string() } else { n.to_string() }).collect::<Vec<_>>();
    choice(ID_POPUP_TOP, "Processos que mais usam CPU:", 228, &counts, popup.top as usize);
    choice(ID_POPUP_THEME, "Cor do tema:", 256, &["Escuro".to_string(), "Claro".to_string()], (popup.theme == Theme::Light) as usize);
    let mut levels = TRANSPARENCY.iter().map(|t| format!("{t} %")).collect::<Vec<_>>();
    // Um valor gravado à mão, fora da lista, aparece no fim e é mantido.
    let level = TRANSPARENCY.iter().position(|t| *t == popup.transparency).unwrap_or_else(|| {
        levels.push(format!("{} %", popup.transparency));
        levels.len() - 1
    });
    choice(ID_POPUP_TRANSPARENCY, "Transparência:", 284, &levels, level);
    let modes = POPUP_MODES.iter().map(|(name, _)| name.to_string()).collect::<Vec<_>>();
    let mode = POPUP_MODES.iter().position(|(_, m)| *m == popup.mode).unwrap_or(0);
    choice(ID_POPUP_MODE, "Modo de exibição:", 312, &modes, mode);
    label(page, "Também pelo link \"Configurações\" do próprio popup, ou com o botão direito sobre ele.", 346, 36);

    // --- Histórico ------------------------------------------------------------------
    heading(PAGE_HISTORY, "O que registrar", 44);
    let processes_box =
        on(PAGE_HISTORY, d.add(w!("BUTTON"), "Processos iniciados e encerrados", check | WS_GROUP.0, none, ID_HISTORY_PROCESSES, 24, 66, 420, 20));
    let system_box = on(
        PAGE_HISTORY,
        d.add(w!("BUTTON"), "Eventos do sistema (suspensão, energia, sessão, unidades, hora)", check, none, ID_HISTORY_SYSTEM, 24, 88, 420, 20),
    );
    let connections_box = on(PAGE_HISTORY, d.add(w!("BUTTON"), "Conexões TCP abertas e fechadas", check, none, ID_HISTORY_CONNECTIONS, 24, 110, 420, 20));
    let files_box =
        on(PAGE_HISTORY, d.add(w!("BUTTON"), "Arquivos criados, excluídos e renomeados nos discos fixos", check, none, ID_HISTORY_FILES, 24, 132, 420, 20));
    heading(PAGE_HISTORY, "Quando registrar", 162);
    let history_box = on(
        PAGE_HISTORY,
        d.add(w!("BUTTON"), "Registrar mesmo com a janela fechada (lê os processos o tempo todo)", check | WS_GROUP.0, none, ID_HISTORY, 24, 184, 420, 20),
    );
    heading(PAGE_HISTORY, "Quanto guardar", 214);
    label(PAGE_HISTORY, "Manter na lista os últimos:", 236, 18);
    combo(PAGE_HISTORY, ID_HISTORY_LIMIT, 258, &LIMITS, crate::metrics::history_limit() as u32);
    let log_box = on(PAGE_HISTORY, d.add(w!("BUTTON"), "Gravar cada evento também em arquivo", check | WS_GROUP.0, none, ID_HISTORY_LOG, 24, 292, 420, 20));
    let log_note = match crate::history_log_path() {
        Some(path) => format!("Arquivo: {} — só cresce; apague-o quando quiser.", path.display()),
        None => "Sem pasta de configurações não há onde gravar o arquivo.".to_string(),
    };
    label(PAGE_HISTORY, &log_note, 314, 52);

    // --- Sensores --------------------------------------------------------------------
    let page = PAGE_SENSORS;
    let watch = sensors::watch_settings();
    heading(page, "Avisos do Windows, pelo ícone da bandeja", 44);
    let failure_box = on(page, d.add(w!("BUTTON"), "Avisar quando um disco prever que vai falhar", check | WS_GROUP.0, none, ID_ALERT_FAILURE, 24, 66, 420, 20));
    let choice = |id: usize, text: &str, y: i32, items: &[(&str, u32)], current: u32| {
        on(page, d.add(w!("STATIC"), text, 0, none, 0, 24, y + 3, 170, 18));
        let style = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
        let control = on(page, d.add(w!("COMBOBOX"), "", style, none, id, 198, y, 246, 240));
        // Um valor gravado à mão, fora da lista, fica sem escolha e é mantido.
        let selected = items.iter().position(|(_, value)| *value == current).unwrap_or(usize::MAX);
        unsafe {
            for (text, _) in items {
                send(control, CB_ADDSTRING, 0, wide(text).as_ptr() as isize);
            }
            send(control, CB_SETCURSEL, selected, 0);
        }
    };
    choice(ID_ALERT_CPU, "Processador quente:", 94, &CPU_LIMITS, watch.cpu);
    choice(ID_ALERT_DISK, "Disco quente:", 122, &DISK_LIMITS, watch.disk);
    choice(ID_ALERT_GPU, "Placa de vídeo quente:", 150, &GPU_LIMITS, watch.gpu);
    let both_box = on(page, d.add(w!("BUTTON"), "Com um valor escolhido, avisar também no limite do fabricante", check, none, ID_ALERT_BOTH, 24, 180, 420, 20));
    let maker_box = on(page, d.add(w!("BUTTON"), "Avisar também de outros sensores que tragam limite do fabricante", check, none, ID_ALERT_MAKER, 24, 202, 420, 20));
    label(page, "Disco que não informa limite: 60 °C nos HDs e externos, 70 °C nos SSDs. Cada sensor pode ter os seus: botão direito na lista. Só avisa se durar, no máximo a cada meia hora.", 226, 52);
    let all_box = on(page, d.add(w!("BUTTON"), "Vigiar também HDs e discos externos com a janela fechada", check, none, ID_ALERT_ALL, 24, 282, 420, 20));
    label(page, "Lê a temperatura deles a cada 5 minutos, o que pode impedir que descansem. Sem isto, com a janela fechada, só se confere a saúde deles a cada 6 horas.", 304, 36);
    heading(page, "Núcleos, ventoinhas e tensões", 352);
    let kernel_box = on(page, d.add(w!("BUTTON"), "Ler direto do processador e da placa-mãe", check | WS_GROUP.0, none, ID_KERNEL, 24, 374, 300, 20));
    on(page, d.add(w!("BUTTON"), "Configurar…", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_KERNEL_SETUP, 348, 371, 96, 26));
    label(page, "Pede o driver PawnIO, opcional; o botão o instala. Só lê; sem ele, nada muda. Os AMD não informam o limite: para eles, escolha acima um valor.", 400, 36);
    heading(page, "Gravar as leituras", 446);
    let sensors_box = on(page, d.add(w!("BUTTON"), "Gravar as leituras dos sensores em arquivo (planilha CSV)", check | WS_GROUP.0, none, ID_SENSORS_LOG, 24, 468, 420, 20));
    choice(ID_SENSORS_EVERY, "Gravar a cada:", 494, &LOG_INTERVALS, with_app(|app| app.store.number(sensors::LOG_EVERY_KEY, 60)).unwrap_or(60));
    let sensors_note = match crate::sensors_log_path() {
        Some(path) => format!("Arquivo: {} — só cresce; apague-o quando quiser.", path.display()),
        None => "Sem pasta de configurações não há onde gravar o arquivo.".to_string(),
    };
    label(page, &sensors_note, 526, 52);

    let button = WS_TABSTOP.0;
    d.add(w!("BUTTON"), "OK", button | BS_DEFPUSHBUTTON as u32 | WS_GROUP.0, none, ID_OK, 272, ok_top(), 86, 26);
    d.add(w!("BUTTON"), "Cancelar", button | BS_PUSHBUTTON as u32, none, ID_CANCEL, 366, ok_top(), 86, 26);
    // Só a faixa das abas: o conteúdo fica sobre o fundo da própria caixa, como
    // na janela principal.
    let pages = d.add(WC_TABCONTROLW, "", WS_TABSTOP.0 | WS_CLIPSIBLINGS.0, none, ID_PAGES, 8, 8, 452, 25);

    unsafe {
        for (i, title) in PAGES.iter().enumerate() {
            let mut text = wide(title);
            let item = TCITEMW { mask: TCIF_TEXT, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
            send(pages, TCM_INSERTITEMW, i, &item as *const _ as isize);
        }
        send(admin_box, BM_SETCHECK, admin as usize, 0);
        // Sem administrador vale o que está no registro da conta, que o
        // Gerenciador de Tarefas também muda.
        let autostart = if admin { autostart } else { crate::startup::enabled() };
        send(autostart_box, BM_SETCHECK, autostart as usize, 0);
        send(tabs_box, BM_SETCHECK, !tree as usize, 0);
        send(tree_box, BM_SETCHECK, tree as usize, 0);
        send(topmost_box, BM_SETCHECK, topmost as usize, 0);
        send(maximized_box, BM_SETCHECK, with_app(|app| app.option(crate::window::MAXIMIZED_KEY, false)).unwrap_or(false) as usize, 0);
        send(hotkey_box, BM_SETCHECK, hotkey as usize, 0);
        send(history_box, BM_SETCHECK, crate::extras::history_background() as usize, 0);
        let (note_processes, note_system) = crate::metrics::history_kinds();
        send(processes_box, BM_SETCHECK, note_processes as usize, 0);
        send(system_box, BM_SETCHECK, note_system as usize, 0);
        send(failure_box, BM_SETCHECK, watch.failure as usize, 0);
        send(all_box, BM_SETCHECK, watch.all_disks as usize, 0);
        send(both_box, BM_SETCHECK, watch.both as usize, 0);
        send(maker_box, BM_SETCHECK, watch.maker_rest as usize, 0);
        send(kernel_box, BM_SETCHECK, crate::kernel::enabled() as usize, 0);
        send(sensors_box, BM_SETCHECK, sensors::logging() as usize, 0);
        send(log_box, BM_SETCHECK, crate::metrics::history_logging() as usize, 0);
        send(connections_box, BM_SETCHECK, crate::extras::history_connections() as usize, 0);
        send(net_box, BM_SETCHECK, net_process as usize, 0);
        send(files_box, BM_SETCHECK, crate::filewatch::enabled() as usize, 0);
        send(gpu_box, BM_SETCHECK, crate::perf::gpu_wanted() as usize, 0);
        send(vendor_box, BM_SETCHECK, crate::gpu::vendor_sensors() as usize, 0);
        for (index, control) in &extra_boxes {
            send(*control, BM_SETCHECK, extras[*index] as usize, 0);
        }
        enable_tray_fields(d.hwnd);
        for (line, control) in &line_boxes {
            send(*control, BM_SETCHECK, popup.shows(*line) as usize, 0);
        }
        show_page(0);
        d.show();
        let _ = SetFocus(Some(tabs_box));
    }
}

/// A altura do título de uma seção da aba "Bandeja", de cada escolha e o vão
/// entre as seções.
const TRAY_TITLE: i32 = 22;
const TRAY_ROW: i32 = 28;
const TRAY_GAP: i32 = 6;

/// Onde ficam os botões OK e Cancelar: abaixo da aba mais alta. A "Bandeja"
/// cresce com a tabela dos ícones; as outras cabem até 580.
fn ok_top() -> i32 {
    let rows: usize = ICONS.iter().map(|def| def.fields.len()).sum();
    let bottom = 44 + ICONS.len() as i32 * (TRAY_TITLE + TRAY_GAP) - TRAY_GAP + rows as i32 * TRAY_ROW;
    (bottom + 10).max(588)
}

/// As escolhas de um ícone extra ficam cinzas com o ícone desligado.
fn enable_tray_fields(dialog: HWND) {
    for (i, def) in ICONS.iter().enumerate() {
        let Some(index) = def.extra else { continue };
        let on = checked(dialog, ID_EXTRA + index);
        for f in 0..def.fields.len() {
            for id in [ID_TRAY_FIELD + i * 10 + f, ID_TRAY_LABEL + i * 10 + f] {
                if let Ok(control) = unsafe { GetDlgItem(Some(dialog), id as i32) } {
                    let _ = unsafe { EnableWindow(control, on) };
                }
            }
        }
    }
}

/// Grava as escolhas dos ícones que mudaram desde que a caixa abriu.
fn apply_tray(dialog: HWND) {
    let before = TRAY.with_borrow(|saved| saved.clone());
    for (i, (def, state)) in ICONS.iter().zip(&before).enumerate() {
        for (f, (field, choice)) in def.fields.iter().zip(&state.choices).enumerate() {
            let Some(index) = selected(dialog, ID_TRAY_FIELD + i * 10 + f) else { continue };
            if index != choice.selected {
                if let Some(value) = choice.values.get(index) {
                    trayicons::set(i, field.key, value.clone());
                }
            }
        }
    }
}

/// O item escolhido numa caixa de seleção, pela posição.
fn selected(dialog: HWND, id: usize) -> Option<usize> {
    let control = unsafe { GetDlgItem(Some(dialog), id as i32) }.ok()?;
    usize::try_from(unsafe { send(control, CB_GETCURSEL, 0, 0) }).ok()
}

/// Grava as escolhas da aba "Popup", se alguma mudou, e põe em prática.
fn apply_popup(dialog: HWND) {
    let Some(before) = crate::popup_settings() else { return };
    let mut popup = before.clone();
    for (i, def) in LINES.iter().enumerate() {
        popup.set_line(def.line, checked(dialog, ID_POPUP_LINE + i));
    }
    if let Some(top) = selected(dialog, ID_POPUP_TOP) {
        popup.top = (top as u8).min(MAX_TOP);
    }
    if let Some(theme) = selected(dialog, ID_POPUP_THEME) {
        popup.theme = if theme == 1 { Theme::Light } else { Theme::Dark };
    }
    if let Some(&level) = selected(dialog, ID_POPUP_TRANSPARENCY).and_then(|i| TRANSPARENCY.get(i)) {
        popup.transparency = level;
    }
    if let Some((_, mode)) = selected(dialog, ID_POPUP_MODE).and_then(|i| POPUP_MODES.get(i)) {
        popup.mode = *mode;
    }
    let changed = popup.top != before.top
        || popup.theme != before.theme
        || popup.transparency != before.transparency
        || popup.mode != before.mode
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

/// Põe em uso e grava (como "RRGGBB") a cor de um destaque. Vale na hora.
fn save_color(which: usize, color: u32) {
    crate::window::set_highlight(which, color);
    let rgb = ((color & 0xFF) << 16) | (color & 0xFF00) | ((color >> 16) & 0xFF);
    with_app(|app| {
        app.store.set(crate::window::HIGHLIGHT_KEYS[which], format!("{rgb:06X}"));
        app.store.save();
    });
    crate::window::repaint();
}

/// Abre a caixa de cores do Windows para um dos destaques.
fn choose_color(owner: HWND, which: usize) {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::Controls::Dialogs::{CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW};
    thread_local! {
        /// As "cores personalizadas" da caixa, lembradas enquanto o programa roda.
        static CUSTOM: RefCell<[COLORREF; 16]> = const { RefCell::new([COLORREF(0x00FF_FFFF); 16]) };
    }
    let mut custom = CUSTOM.with_borrow(|colors| *colors);
    let mut choice = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: COLORREF(crate::window::highlight(which)),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN,
        ..Default::default()
    };
    if unsafe { ChooseColorW(&mut choice) }.as_bool() {
        save_color(which, choice.rgbResult.0);
    }
    CUSTOM.with_borrow_mut(|colors| *colors = custom);
}

/// Mostra os controles de uma aba e esconde os das outras.
fn show_page(page: usize) {
    let controls = CONTROLS.with_borrow(|list| list.clone());
    for (owner, control) in controls {
        unsafe {
            let _ = ShowWindow(HWND(control as *mut c_void), if owner == page { SW_SHOWNA } else { SW_HIDE });
        }
    }
}

fn checked(dialog: HWND, id: usize) -> bool {
    unsafe { GetDlgItem(Some(dialog), id as i32).is_ok_and(|control| send(control, BM_GETCHECK, 0, 0) == 1) }
}

/// O valor escolhido numa caixa de seleção.
fn chosen(dialog: HWND, id: usize, items: &[(&str, u32)]) -> Option<u32> {
    let control = unsafe { GetDlgItem(Some(dialog), id as i32) }.ok()?;
    let index = unsafe { send(control, CB_GETCURSEL, 0, 0) };
    items.get(usize::try_from(index).ok()?).map(|(_, value)| *value)
}

fn warn(owner: HWND, text: &str) {
    let text = wide(text);
    unsafe {
        MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

/// Grava e põe em prática as opções que não dependem de privilégios.
fn apply_general(dialog: HWND) {
    crate::window::set_navigation(checked(dialog, ID_TREE));

    let topmost = checked(dialog, ID_TOPMOST);
    with_app(|app| app.set_option("window.topmost", topmost));
    crate::window::set_topmost(topmost);

    let maximized = checked(dialog, ID_MAXIMIZED);
    with_app(|app| app.set_option(crate::window::MAXIMIZED_KEY, maximized));

    let hotkey = checked(dialog, ID_HOTKEY);
    with_app(|app| app.set_option("hotkey.show", hotkey));
    if !crate::set_hotkey(hotkey) {
        with_app(|app| app.set_option("hotkey.show", false));
        warn(dialog, "O atalho Ctrl+Alt+Insert já está em uso por outro programa; a opção continua desligada.");
    }

    let history = checked(dialog, ID_HISTORY);
    with_app(|app| app.set_option("history.background", history));
    crate::extras::set_history_background(history);
    let net_process = checked(dialog, ID_NET_PROCESS);
    if with_app(|app| app.option("net.perprocess", false)) != Some(net_process) {
        with_app(|app| app.set_option("net.perprocess", net_process));
        crate::set_net_per_process(net_process);
    }
    let files = checked(dialog, ID_HISTORY_FILES);
    with_app(|app| app.set_option("history.files", files));
    crate::filewatch::set_enabled(files);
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

    if let Some(speed) = chosen(dialog, ID_SPEED, &SPEEDS) {
        with_app(|app| {
            app.store.set("update.ms", speed);
            app.store.save();
        });
        crate::set_speed(speed);
    }

    for (index, key) in crate::tray::EXTRA_KEYS.into_iter().enumerate() {
        let on = checked(dialog, ID_EXTRA + index);
        with_app(|app| app.set_option(key, on));
        crate::set_extra_icon(index, on);
    }

    apply_tray(dialog);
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

/// Grava as opções e põe em prática o que mudou.
fn apply(dialog: HWND, admin: bool, autostart: bool) {
    let Some((was_admin, main)) = with_app(|app| {
        let was_admin = app.option("run.admin", false);
        app.set_option("run.admin", admin);
        app.set_option("run.autostart", autostart);
        (was_admin, app.hwnd)
    }) else {
        return;
    };
    let elevated = elevate::is_elevated();
    // Sem administrador quem inicia é o registro da conta; com ele, a tarefa.
    let by_account = |on: bool| {
        if let Err(error) = crate::startup::set(on) {
            warn(dialog, &format!("Não foi possível mudar o início com o Windows.\n\n{error}"));
        }
    };

    if admin {
        if elevated {
            // Já temos os privilégios: basta criar (ou atualizar) a tarefa.
            if let Err(error) = elevate::install_task(autostart) {
                warn(dialog, &format!("Não foi possível criar a tarefa agendada.\n\n{}", error.message()));
            } else {
                by_account(false);
            }
            return;
        }
        // Uma cópia elevada assume (é aqui que o UAC pergunta) e cria a tarefa
        // ao iniciar; esta instância sai para dar lugar a ela.
        let mut arguments = crate::config_arguments();
        arguments.push(elevate::TAKEOVER.to_string());
        if elevate::relaunch_elevated(&arguments) {
            by_account(false);
            unsafe {
                let _ = DestroyWindow(main);
            }
        } else {
            with_app(|app| app.set_option("run.admin", false));
            by_account(autostart);
            warn(dialog, "A elevação não foi concedida; a opção continua desligada.");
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
                c if code == BN_CLICKED && (ID_EXTRA..ID_EXTRA + crate::tray::EXTRAS).contains(&c) => enable_tray_fields(hwnd),
                ID_OK => {
                    let (admin, autostart) = (checked(hwnd, ID_ADMIN), checked(hwnd, ID_AUTOSTART));
                    apply_general(hwnd);
                    // Por último: pode trocar esta instância por uma elevada.
                    apply(hwnd, admin, autostart);
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                ID_CANCEL => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                c if code == BN_CLICKED && (ID_COLOR..ID_COLOR + 3).contains(&c) => choose_color(hwnd, c - ID_COLOR),
                ID_KERNEL_SETUP if code == BN_CLICKED => {
                    crate::kernel::setup(hwnd);
                    // O assistente pode ter ligado a leitura.
                    if let Ok(on) = unsafe { GetDlgItem(Some(hwnd), ID_KERNEL as i32) }
                        && crate::kernel::enabled()
                    {
                        unsafe { send(on, BM_SETCHECK, 1, 0) };
                    }
                }
                ID_COLOR_RESET if code == BN_CLICKED => {
                    for (i, color) in crate::window::HIGHLIGHT_DEFAULTS.into_iter().enumerate() {
                        save_color(i, color);
                    }
                }
                c if lparam.0 == 0 && (CMD_PAGE..CMD_PAGE + PAGES.len()).contains(&c) => unsafe {
                    if let Ok(pages) = GetDlgItem(Some(hwnd), ID_PAGES as i32) {
                        send(pages, TCM_SETCURSEL, c - CMD_PAGE, 0);
                    }
                    show_page(c - CMD_PAGE);
                },
                _ => {}
            }
            LRESULT(0)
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
            OPEN.set(0);
            CONTROLS.with_borrow_mut(Vec::clear);
            TRAY.with_borrow_mut(Vec::clear);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
