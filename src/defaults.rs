//! "Restaurar o padrão": devolve as visualizações e as opções ao que eram na primeira vez
//! que o programa abriu. A pessoa marca o que volta; o arquivo de antes fica guardado ao
//! lado, e o programa reabre sozinho, já com o padrão.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DefWindowProcW, DestroyWindow, MB_ICONWARNING, MB_OK, MessageBoxW, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WS_GROUP, WS_TABSTOP,
};
use windows::core::{PCWSTR, w};

use crate::lang::localized;
use crate::ui::{self, Dialog, send};
use crate::{elevate, with_app};

/// O nome do comando, no menu e nas Opções.
pub const LABEL: &str = "Restaurar tudo ao padrão…";

/// Uma parte do que é gravado: o nome, o que há nela, se já vem marcada, e como começam as
/// chaves dela.
struct Part {
    label: &'static str,
    note: &'static str,
    marked: bool,
    keys: &'static [&'static str],
}

/// O que não é de nenhuma das outras é das visualizações, a primeira.
const PARTS: [Part; 5] = [
    Part {
        label: "Visualizações",
        note: "Janela, abas, divisórias, colunas, ordenação, filtros, árvores e os gráficos de Performance, Rede e Detalhes, inclusive os que você montou.",
        marked: true,
        keys: &[],
    },
    Part {
        label: "Bandeja e popup",
        note: "Quais ícones aparecem, o estilo, as cores, o fundo e a opacidade deles, e o que o popup mostra.",
        marked: true,
        keys: &["tray.", "popup."],
    },
    Part {
        label: "Opções do programa",
        note: "Idioma, velocidade, unidades, histórico, avisos, leitura dos sensores e tudo o mais que está nas Opções.",
        marked: true,
        keys: &[
            "ui.", "update.", "draw.", "highlight.", "history.", "alert.", "startup.", "sensors.", "gpu.", "hotkey.", "colors.", "bits.", "net.bits", "net.unit", "net.perprocess", "net.log", "net.replies", "net.delay", "net.owners", "wmi.", "shell.",
        ],
    },
    Part {
        label: "O que você cadastrou",
        note: "Os limites dos sensores, os sensores externos, as escolhas permanentes de cada programa e as ferramentas.",
        marked: true,
        keys: &["limit.", "tools.", "outside."],
    },
    Part {
        label: "Como o programa abre",
        note: "Volta a iniciar com o Windows, com o usuário normal: sem administrador, faltam sensores e dados de outros usuários.",
        marked: false,
        keys: &["run."],
    },
];
const OWN: usize = 3;
const STARTUP: usize = 4;

/// A parte de uma chave gravada.
fn part_of(key: &str) -> usize {
    // As escolhas permanentes (`keep.rs`): uma chave para cada ajuste.
    if key.ends_with(".keep") {
        return OWN;
    }
    PARTS.iter().position(|part| part.keys.iter().any(|start| key.starts_with(start))).unwrap_or(0)
}

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_PART: usize = 100;
const WIDTH: i32 = 520;
const ROW: i32 = 60;

pub fn open(owner: HWND) {
    let height = 74 + PARTS.len() as i32 * ROW + 52;
    let Ok(d) = Dialog::create(w!("ExploreYourSystemDefaults"), "Restaurar o padrão", wndproc, WIDTH, height, Some(owner), false) else { return };
    let none = WINDOW_EX_STYLE(0);
    d.add(w!("STATIC"), "O que estiver marcado volta a ser como na primeira vez que o programa abriu, e ele reabre sozinho. O histórico, as imagens do sistema e os sensores conhecidos ficam.", 0, none, 0, 16, 12, WIDTH - 32, 52);
    for (i, part) in PARTS.iter().enumerate() {
        let y = 72 + i as i32 * ROW;
        let style = WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32 | if i == 0 { WS_GROUP.0 } else { 0 };
        let control = d.add(w!("BUTTON"), part.label, style, none, ID_PART + i, 16, y, WIDTH - 32, 20);
        ui::fit_font(control, d.dpi, true);
        unsafe { send(control, BM_SETCHECK, part.marked as usize, 0) };
        d.add(w!("STATIC"), part.note, 0, none, 0, 34, y + 20, WIDTH - 50, 36);
    }
    let y = height - 40;
    d.add(w!("BUTTON"), "Restaurar", WS_TABSTOP.0 | WS_GROUP.0 | BS_PUSHBUTTON as u32, none, ID_OK, WIDTH - 16 - 100 - 8 - 100, y, 100, 26);
    // O que Enter faz é não mexer em nada.
    d.add(w!("BUTTON"), "Cancelar", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_CANCEL, WIDTH - 16 - 100, y, 100, 26);
    d.show();
}

fn chosen(dialog: HWND) -> [bool; PARTS.len()] {
    std::array::from_fn(|i| ui::item(dialog, ID_PART + i).is_ok_and(|control| unsafe { send(control, BM_GETCHECK, 0, 0) } == 1))
}

fn warn(owner: HWND, text: &str) {
    unsafe { MessageBoxW(Some(owner), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING) };
}

fn restore(dialog: HWND, parts: [bool; PARTS.len()]) {
    let Some((main, was_admin, open)) = with_app(|app| (app.hwnd, app.option("run.admin", false), app.window.is_some())) else { return };
    // Daqui em diante esta instância não grava mais nada: o que ela tem na memória é o de antes.
    if let Some(Err(error)) = with_app(|app| app.store.reset(|key| !parts[part_of(key)])) {
        warn(dialog, &format!("Não foi possível restaurar o padrão: nada mudou.\n\n{error}"));
        return;
    }
    if parts[STARTUP] && !crate::window::OFFSCREEN.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = crate::startup::set(true);
        if was_admin && elevate::task_installed() {
            let removed = if elevate::is_elevated() { elevate::remove_task().is_ok() } else { elevate::relaunch_elevated(&[elevate::REMOVE_TASK.to_string()]) };
            if !removed {
                warn(dialog, "Não foi possível apagar a tarefa agendada \"Explore your System\". Ela pode ser removida pelo Agendador de Tarefas do Windows.");
            }
        }
    }
    let mut arguments = crate::config_arguments();
    if open && !arguments.iter().any(|argument| argument == "--window") {
        arguments.push("--window".to_string());
    }
    arguments.push(elevate::TAKEOVER.to_string());
    match std::process::Command::new(elevate::exe_path()).args(arguments).spawn() {
        Ok(_) => {
            let _ = unsafe { DestroyWindow(main) };
        }
        Err(error) => warn(dialog, &format!("O padrão foi restaurado, mas o programa não conseguiu reabrir sozinho: feche-o e abra de novo.\n\n{error}")),
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // DM_GETDEFID: o Enter não restaura sem querer. Quem quer vai até o botão.
        0x0400 => LRESULT((0x534B << 16) | ID_CANCEL as isize),
        WM_COMMAND => {
            match (wparam.0 >> 16 & 0xFFFF, wparam.0 & 0xFFFF) {
                (0, ID_OK) => {
                    restore(hwnd, chosen(hwnd));
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                (0, ID_CANCEL) => {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                // Sem nada marcado não há o que restaurar.
                (0, id) if (ID_PART..ID_PART + PARTS.len()).contains(&id) => {
                    if let Ok(button) = ui::item(hwnd, ID_OK) {
                        let _ = unsafe { EnableWindow(button, chosen(hwnd).contains(&true)) };
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cada_chave_na_sua_parte() {
        let of = |key: &str| PARTS[part_of(key)].label;
        for (key, part) in [
            ("window.columns", "Visualizações"),
            ("split.net", "Visualizações"),
            ("perf.graphs", "Visualizações"),
            ("net.parts", "Visualizações"),
            ("net.graph", "Visualizações"),
            ("table.4.order", "Visualizações"),
            ("tray.hint", "Bandeja e popup"),
            ("popup.hover", "Bandeja e popup"),
            ("net.bits", "Opções do programa"),
            (crate::lang::KEY, "Opções do programa"),
            (crate::network::REPLIES_KEY, "Opções do programa"),
            (crate::connections::owners::KEY, "Opções do programa"),
            ("limit.0a", "O que você cadastrou"),
            ("priority.keep", "O que você cadastrou"),
            ("tools.count", "O que você cadastrou"),
            ("run.admin", "Como o programa abre"),
        ] {
            assert_eq!(of(key), part, "{key}");
        }
        assert!(PARTS[STARTUP].keys == ["run."]);
    }
}
