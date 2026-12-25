//! O que cada monitor responde de si pelo cabo de vídeo (DDC/CI): horas de uso, firmware,
//! tipo de painel e ajustes; e o brilho da tela dos notebooks, pelo Windows. Só leituras.
//!
//! Roda no processo auxiliar da GPU, por último. A pergunta vai ao monitor, e alguns a
//! tratam mal: por isso é uma opção, que nasce desligada e avisa ao ser ligada. Cada
//! resposta leva perto de 40 ms: perguntam-se poucas coisas, uma vez ao abrir ou no F5.

use windows::Win32::Devices::Display::PHYSICAL_MONITOR;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW};
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::core::{PCWSTR, s};

use crate::perf::thousands;

/// Um monitor em uso: a placa e o grupo das linhas dele, e quem ele é para o Windows.
pub struct Screen {
    pub card: String,
    pub group: String,
    pub monitor: HMONITOR,
    /// O caminho do dispositivo ("\\\\?\\DISPLAY#…").
    pub path: String,
}

type Emit<'a> = &'a mut dyn FnMut(&[&str]);

const RISK: &str = "Esta leitura pergunta ao próprio monitor, pelo cabo de vídeo, as horas de uso, a versão do firmware, o tipo de painel e os ajustes de brilho e contraste.";
const CARE: &str = "Nada é alterado, e a pergunta é feita uma vez, ao abrir a página da GPU ou no F5. Mesmo assim, alguns monitores a tratam mal: a tela pode piscar ou o monitor travar até ser desligado da tomada. Se acontecer, desmarque esta opção.";

/// Pergunta antes de ligar a leitura.
pub fn accept(owner: HWND) -> bool {
    let text = crate::lang::localized(&format!("{RISK}\n\n{CARE}\n\nLer mesmo assim?"));
    unsafe { MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), PCWSTR(crate::lang::localized("Monitores").as_ptr()), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

pub fn run(screens: &[Screen], ask: bool, emit: Emit) {
    // O painel do notebook: o Windows é quem ajusta o brilho dele, e sabe quanto é.
    let panels = crate::wmi::query("root\\wmi", "SELECT InstanceName, CurrentBrightness FROM WmiMonitorBrightness", 16).unwrap_or_default();
    for screen in screens {
        if let Some(level) = brightness(&panels, &screen.path) {
            emit(&["R", &screen.card, &screen.group, "Brilho da tela agora", &format!("{level} %"), ""]);
        }
        if ask {
            for (item, value, detail) in read(screen.monitor) {
                emit(&["R", &screen.card, &screen.group, item, &value, &detail]);
            }
        }
    }
}

/// O brilho de um painel: o WMI o identifica como o Gerenciador de Dispositivos, com um
/// número no fim.
fn brightness(rows: &[Vec<(String, String)>], path: &str) -> Option<u32> {
    let id = crate::sensors::instance_id(path).to_lowercase();
    let field = |row: &[(String, String)], name: &str| row.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.clone());
    let row = rows.iter().find(|row| !id.is_empty() && field(row, "InstanceName").is_some_and(|name| name.to_lowercase().rsplit_once('_').is_some_and(|(start, _)| start == id)))?;
    field(row, "CurrentBrightness")?.trim().parse().ok().filter(|level| *level <= 100)
}

/// Uma resposta: o valor de agora e o maior possível.
type Reply = (u32, u32);

/// As perguntas, pelo código que a norma dá a cada uma.
const VERSION: u8 = 0xDF;
const HOURS: u8 = 0xC0;
const FIRMWARE: u8 = 0xC9;
const CONTROLLER: u8 = 0xC8;
const PANEL: u8 = 0xB6;
const BRIGHTNESS: u8 = 0x10;
const CONTRAST: u8 = 0x12;
const INPUT: u8 = 0x60;
const QUESTIONS: [u8; 8] = [VERSION, HOURS, FIRMWARE, CONTROLLER, PANEL, BRIGHTNESS, CONTRAST, INPUT];

/// Quem ligou a leitura sempre vê no que ela deu, mesmo que não haja a quem perguntar.
fn read(monitor: HMONITOR) -> Vec<(&'static str, String, String)> {
    let mut out = ask_monitor(monitor);
    if out.is_empty() {
        out.push(("Resposta do monitor", "não respondeu".to_string(), "sem DDC/CI, desligado nos ajustes dele, ou o adaptador no caminho não repassa".to_string()));
    }
    out
}

/// Pergunta a um monitor. A `dxva2.dll` só é aberta aqui: ligada ao executável, ele não
/// abriria num Windows sem ela.
fn ask_monitor(monitor: HMONITOR) -> Vec<(&'static str, String, String)> {
    type Count = unsafe extern "system" fn(HMONITOR, *mut u32) -> i32;
    type Open = unsafe extern "system" fn(HMONITOR, u32, *mut PHYSICAL_MONITOR) -> i32;
    type Ask = unsafe extern "system" fn(HANDLE, u8, *mut i32, *mut u32, *mut u32) -> i32;
    type Close = unsafe extern "system" fn(u32, *const PHYSICAL_MONITOR) -> i32;
    let mut out = Vec::new();
    let Some(library) = crate::compat::load("dxva2.dll") else { return out };
    // SAFETY: as assinaturas são as da documentação do Windows.
    unsafe {
        let functions = (
            GetProcAddress(library, s!("GetNumberOfPhysicalMonitorsFromHMONITOR")),
            GetProcAddress(library, s!("GetPhysicalMonitorsFromHMONITOR")),
            GetProcAddress(library, s!("GetVCPFeatureAndVCPFeatureReply")),
            GetProcAddress(library, s!("DestroyPhysicalMonitors")),
        );
        let (Some(count), Some(open), Some(ask), Some(close)) = functions else { return out };
        let (count, open) = (std::mem::transmute::<_, Count>(count), std::mem::transmute::<_, Open>(open));
        let (ask, close) = (std::mem::transmute::<_, Ask>(ask), std::mem::transmute::<_, Close>(close));
        let mut total = 0;
        if count(monitor, &mut total) == 0 || !(1..=16).contains(&total) {
            return out;
        }
        let mut list = vec![PHYSICAL_MONITOR::default(); total as usize];
        if open(monitor, total, list.as_mut_ptr()) == 0 {
            return out;
        }
        // Telas em espelho dividem a mesma saída: vale a primeira que responder.
        for handle in list.iter().map(|known| known.hPhysicalMonitor) {
            let mut replies: Vec<(u8, Reply)> = Vec::new();
            for (order, code) in QUESTIONS.into_iter().enumerate() {
                let (mut kind, mut now, mut most) = (0, 0, 0);
                // Quem não responde às duas primeiras não vai responder a nenhuma.
                if order == 2 && replies.is_empty() {
                    break;
                }
                if ask(handle, code, &mut kind, &mut now, &mut most) != 0 {
                    replies.push((code, (now, most)));
                }
            }
            out = lines(&replies);
            if !out.is_empty() {
                break;
            }
        }
        close(total, list.as_ptr());
    }
    out
}

/// O que as respostas querem dizer. O que não está na norma não vira linha.
fn lines(replies: &[(u8, Reply)]) -> Vec<(&'static str, String, String)> {
    let reply = |code: u8| replies.iter().find(|(known, _)| *known == code).map(|(_, reply)| *reply);
    let low = |code: u8| reply(code).map(|(now, _)| now & 0xFF);
    let mut out: Vec<(&'static str, String, String)> = Vec::new();
    let version = reply(VERSION).map(|(now, _)| (now >> 8 & 0xFF, now & 0xFF)).filter(|(major, _)| (1..=4).contains(major));
    // Até a versão 2 a conta tem 16 bits; na 3, a parte alta vem no lugar do máximo.
    let hours = reply(HOURS).map(|(now, most)| {
        let low = now & 0xFFFF;
        let whole = (most & 0xFFFF) << 16 | low;
        if version.is_some_and(|(major, _)| major >= 3) && whole < 400_000 { whole } else { low }
    });
    if let Some(hours) = hours {
        out.push(match hours {
            0 | 0xFFFF => ("Horas de uso do monitor", "não informadas".to_string(), "ele respondeu sem contar".to_string()),
            _ => ("Horas de uso do monitor", format!("{} h", thousands(hours as u64)), "contadas por ele mesmo".to_string()),
        });
    }
    if let Some((now, _)) = reply(FIRMWARE).filter(|(now, _)| !matches!(now & 0xFFFF, 0 | 0xFFFF)) {
        let maker = match low(CONTROLLER) {
            Some(0x01) => "Conexant",
            Some(0x02) => "Genesis",
            Some(0x03) => "Macronix",
            Some(0x05) => "MStar",
            Some(0x07) => "Philips",
            Some(0x08) => "Pixelworks",
            Some(0x09) => "Realtek",
            Some(0x0B) => "Silicon Image",
            Some(0x0D) => "STMicroelectronics",
            Some(0x11) => "Samsung",
            Some(0x12) => "Novatek",
            _ => "",
        };
        out.push(("Firmware do monitor", format!("{}.{}", now >> 8 & 0xFF, now & 0xFF), if maker.is_empty() { String::new() } else { format!("controlador {maker}") }));
    }
    let panel = match low(PANEL) {
        Some(1 | 2) => "Tubo (CRT)",
        Some(3) => "LCD",
        Some(4) => "LCoS",
        Some(5) => "Plasma",
        Some(6) => "OLED",
        Some(7) => "Eletroluminescente",
        Some(8 | 9) => "MEMS",
        _ => "",
    };
    if !panel.is_empty() {
        out.push(("Tipo de painel", panel.to_string(), String::new()));
    }
    for (code, name) in [(BRIGHTNESS, "Brilho ajustado no monitor"), (CONTRAST, "Contraste ajustado no monitor")] {
        if let Some((now, most)) = reply(code).map(|(now, most)| (now & 0xFFFF, most & 0xFFFF)).filter(|(now, most)| *most > 0 && now <= most) {
            out.push((name, format!("{} %", (now * 100 + most / 2) / most), if most == 100 { String::new() } else { format!("{now} de {most}") }));
        }
    }
    let input = match low(INPUT) {
        Some(1) => "VGA 1",
        Some(2) => "VGA 2",
        Some(3) => "DVI 1",
        Some(4) => "DVI 2",
        Some(0x0F) => "DisplayPort 1",
        Some(0x10) => "DisplayPort 2",
        Some(0x11) => "HDMI 1",
        Some(0x12) => "HDMI 2",
        Some(0x1B) => "USB-C",
        _ => "",
    };
    if !input.is_empty() {
        out.push(("Entrada em uso no monitor", input.to_string(), String::new()));
    }
    if let Some((major, minor)) = version
        && !out.is_empty()
    {
        out.push(("Norma dos ajustes do monitor", format!("MCCS {major}.{minor}"), String::new()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respostas_de_um_monitor() {
        let all = [(VERSION, (0x0202, 0xFFFF)), (HOURS, (8412, 0xFFFF)), (FIRMWARE, (0x0105, 0xFFFF)), (CONTROLLER, (0x9, 0xFFFF)), (PANEL, (0x0F03, 0xFFFF)), (BRIGHTNESS, (45, 100)), (CONTRAST, (128, 255)), (INPUT, (0x0F, 0xFFFF))];
        let text: Vec<String> = lines(&all).into_iter().map(|(name, value, detail)| format!("{name}={value}|{detail}")).collect();
        assert_eq!(text, [
            "Horas de uso do monitor=8.412 h|contadas por ele mesmo",
            "Firmware do monitor=1.5|controlador Realtek",
            "Tipo de painel=LCD|",
            "Brilho ajustado no monitor=45 %|",
            "Contraste ajustado no monitor=50 %|128 de 255",
            "Entrada em uso no monitor=DisplayPort 1|",
            "Norma dos ajustes do monitor=MCCS 2.2|",
        ]);
        // Na versão 3 a conta tem mais bits; o absurdo volta aos 16 de baixo.
        let hours = |version, most| lines(&[(VERSION, (version, 0)), (HOURS, (100, most))])[0].1.clone();
        assert_eq!([hours(0x0300, 1), hours(0x0300, 0xFFFF), hours(0x0201, 1)], ["65.636 h", "100 h", "100 h"]);
        assert_eq!(lines(&[(HOURS, (0, 0))])[0].1, "não informadas");
        assert!(lines(&[]).is_empty() && lines(&[(BRIGHTNESS, (200, 100)), (PANEL, (99, 0)), (VERSION, (0, 0))]).is_empty());
    }

    #[test]
    fn brilho_do_notebook() {
        let row = |name: &str, level: &str| vec![("InstanceName".to_string(), name.to_string()), ("CurrentBrightness".to_string(), level.to_string())];
        let rows = [row("DISPLAY\\LGD0555\\4&1a2b&0&UID8388688_0", "70")];
        let path = r"\\?\DISPLAY#LGD0555#4&1a2b&0&UID8388688#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        assert_eq!((brightness(&rows, path), brightness(&rows, ""), brightness(&rows, &path.replace("0555", "0556"))), (Some(70), None, None));
    }
}
