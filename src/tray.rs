//! O ícone na área de notificação.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIIF_RESPECT_QUIET_TIME, NIIF_WARNING, NOTIFY_ICON_DATA_FLAGS,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON, WM_APP};

/// Mensagem que o shell envia à nossa janela para eventos do ícone.
pub const WM_TRAY: u32 = WM_APP + 1;

const ICON_ID: u32 = 1;
/// Os ícones extras: disco, rede, memória, GPU, sensores e externos, nesta ordem. É o número do
/// primeiro (ou único) de cada tipo; o dos outros, `trayicons::Slot::number`.
pub const EXTRA_ID: u32 = 2;
pub const EXTRAS: usize = 6;
pub const EXTRA_NAMES: [&str; EXTRAS] = ["Disco", "Rede", "Memória", "GPU", "Temperaturas", "Clima e sensores externos"];
/// A opção que liga cada um. Nos que podem ser vários, a do primeiro e o começo das outras.
pub const EXTRA_KEYS: [&str; EXTRAS] = ["tray.disk", "tray.network", "tray.memory", "tray.gpu", "tray.heat", "tray.outside"];
/// O índice do ícone de disco.
pub const DISK: usize = 0;
/// O índice do ícone de rede.
pub const NETWORK: usize = 1;
/// O índice do ícone de memória.
pub const MEMORY: usize = 2;
/// O índice do ícone de GPU.
pub const GPU: usize = 3;
/// O índice do ícone de sensores.
pub const HEAT: usize = 4;
/// O índice dos ícones de clima e sensores externos: um por fonte.
pub const OUTSIDE: usize = 5;
const TIP: &str = "Explore your System";

/// O que acontece ao parar o mouse num ícone: a chave e o nome de cada opção, no menu do
/// ícone e na aba "Bandeja" das Opções. As duas nascem ligadas.
pub const HINTS: [(&str, &str); 2] = [(HINT_KEY, "Mostrar a dica ao parar o mouse nos ícones"), (HOVER_KEY, "Abrir o popup ao parar o mouse no ícone principal")];
pub const HINT_KEY: &str = "tray.hint";
pub const HOVER_KEY: &str = "popup.hover";

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
    id: u32,
    tip: String,
    /// O shell mostra o texto do tooltip (o ícone principal abre o popup no lugar).
    show_tip: bool,
}

impl Tray {
    pub fn new(hwnd: HWND, icon: HICON) -> Self {
        Self { hwnd, icon, id: ICON_ID, tip: TIP.to_string(), show_tip: false }
    }

    /// Um ícone extra: com tooltip de texto comum.
    pub fn extra(hwnd: HWND, icon: HICON, id: u32, name: &str, show_tip: bool) -> Self {
        Self { hwnd, icon, id, tip: name.to_string(), show_tip }
    }

    /// O número com que o ícone foi registrado.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Liga ou desliga a dica de texto.
    pub fn show_tip(&mut self, on: bool) {
        if on != self.show_tip {
            self.show_tip = on;
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &self.data(NIF_TIP));
            }
        }
    }

    /// Troca o texto do tooltip, se mudou.
    pub fn set_tip(&mut self, tip: String) {
        if tip != self.tip {
            self.tip = tip;
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &self.data(NIF_TIP));
            }
        }
    }

    /// Registra o ícone. Também é chamado quando o Explorer reinicia.
    pub fn add(&self) {
        // NIF_SHOWTIP só entra com a dica ligada (ver `data`): sem ele o shell não
        // mostra o tooltip de texto e nos avisa do hover (NIN_POPUPOPEN) para
        // abrirmos o nosso popup no lugar.
        let mut data = self.data(NIF_MESSAGE | NIF_ICON | NIF_TIP);
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &data);
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
    }

    /// Troca a imagem do ícone e libera a anterior.
    pub fn set_icon(&mut self, icon: HICON) {
        let old = std::mem::replace(&mut self.icon, icon);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.data(NIF_ICON));
            if !old.is_invalid() {
                let _ = DestroyIcon(old);
            }
        }
    }

    /// Mostra um aviso do Windows a partir do ícone (respeita o "não incomodar").
    pub fn notify(&self, title: &str, text: &str) {
        let mut data = self.data(NIF_INFO);
        data.dwInfoFlags = NIIF_WARNING | NIIF_RESPECT_QUIET_TIME;
        data.szInfoTitle = fixed_text(title);
        data.szInfo = fixed_text(text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    pub fn remove(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data(NOTIFY_ICON_DATA_FLAGS(0)));
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
                self.icon = HICON::default();
            }
        }
    }

    /// Retângulo do ícone na tela, em pixels. `None` se o shell não souber dizer.
    pub fn rect(&self) -> Option<RECT> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: self.id,
            ..Default::default()
        };
        let rect = unsafe { Shell_NotifyIconGetRect(&id) }.ok()?;
        (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
    }

    fn data(&self, flags: NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
        let flags = if self.show_tip && flags.contains(NIF_TIP) { flags | NIF_SHOWTIP } else { flags };
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: self.id,
            uFlags: flags,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        data.szTip = fixed(whole_parts(&crate::lang::tr(&self.tip), { data.szTip }.len() - 1));
        data
    }
}

/// O que cabe de uma dica feita de partes ("a · b · c"), sem cortar a última no meio.
fn whole_parts(tip: &str, room: usize) -> &str {
    let mut tip = tip;
    while tip.encode_utf16().count() > room {
        let Some(at) = tip.rfind(" · ") else { break };
        tip = &tip[..at];
    }
    tip
}

/// O mesmo, traduzido.
fn fixed_text<const N: usize>(text: &str) -> [u16; N] {
    fixed(&crate::lang::tr(text))
}

/// O texto que couber. O último elemento fica zerado: é o fim do texto.
fn fixed<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0; N];
    for (dst, src) in out.iter_mut().take(N - 1).zip(text.encode_utf16()) {
        *dst = src;
    }
    out
}
