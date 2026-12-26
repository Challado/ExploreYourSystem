//! Os campos da barra de status: a pessoa escolhe quais, com o botão direito na barra ou na caixa
//! que as Opções abrem. Sem escolha, os de sempre.

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreatePopupMenu, DefWindowProcW, DestroyMenu, DestroyWindow, GetWindowRect, MF_CHECKED, MF_MENUBARBREAK, MF_SEPARATOR, MF_STRING, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WS_GROUP, WS_TABSTOP,
};
use windows::core::{PCWSTR, w};

use crate::lang::localized;
use crate::metrics::Metrics;
use crate::perf::{thousands, traffic};
use crate::settings::Devices;
use crate::ui::{self, Dialog};
use crate::with_app;

/// Os nomes dos campos escolhidos, separados por vírgula; sem a chave, os de `Field::first`.
pub const KEY: &str = "window.statusfields";
/// O que abre a caixa, igual em todo lugar.
pub const CHOOSE: &str = "Escolher os campos da barra de status…";

struct Field {
    /// O que se grava.
    key: &'static str,
    label: &'static str,
    /// Aparece para quem nunca escolheu.
    first: bool,
    /// O texto na barra; `None` = o computador não tem isto, ou ainda não se leu.
    text: fn(&Metrics, &Devices) -> Option<String>,
}

const fn field(key: &'static str, label: &'static str, first: bool, text: fn(&Metrics, &Devices) -> Option<String>) -> Field {
    Field { key, label, first, text }
}

const MB: u64 = 1024 * 1024;

/// Na ordem em que aparecem na barra. Os que a pessoa acrescenta vêm logo depois da CPU: numa janela
/// estreita saem os do fim, e ela não pode deixar de ver o que acabou de escolher. Os dispositivos são os escolhidos para os ícones, como no
/// popup; sem escolha, o disco e a placa de vídeo mais ocupados e todas as placas de rede.
const FIELDS: [Field; 28] = [
    field("processes", "Processos", true, |m, _| Some(format!("Processos: {}", m.live))),
    field("threads", "Threads", true, |m, _| Some(format!("Threads: {}", thousands(m.threads as u64)))),
    field("handles", "Identificadores", true, |m, _| Some(format!("Identificadores: {}", thousands(m.handles as u64)))),
    field("cpu", "CPU", true, |m, _| Some(format!("CPU: {:.0} %", m.cpu))),
    field("frequency", "Frequência do processador", false, |m, _| (m.mhz > 0).then(|| format!("Frequência: {} MHz", thousands(m.mhz as u64)))),
    field("memory", "Memória em uso", false, |m, _| Some(format!("Memória: {:.0} %", m.ram_percent()))),
    field("disk", "Carga do disco", false, |m, devices| m.disks.find(&devices.disk).map(|(disk, _)| disk).or_else(|| m.disks.busiest()).map(|disk| format!("Disco: {:.0} %", disk.active))),
    field("network", "Uso de rede", false, |m, devices| {
        let (down, up) = m.net_rates(&devices.net);
        Some(format!("Rede: ↓ {} ↑ {}", traffic(down), traffic(up)))
    }),
    field("gpu", "Uso de GPU", false, |m, devices| (!m.gpus.adapters.is_empty()).then(|| format!("GPU: {:.0} %", m.gpus.find(&devices.gpu).map_or_else(|| m.gpus.usage(), |one| one.usage)))),
    field("heat.cpu", "Temperatura do processador", false, |m, _| m.sensors.cpu_now.map(|celsius| format!("Processador: {celsius:.0} °C"))),
    field("heat.disk", "Temperatura do disco mais quente", false, |m, _| m.sensors.disk_now.map(|celsius| format!("Disco: {celsius:.0} °C"))),
    field("heat.gpu", "Temperatura da placa de vídeo mais quente", false, |m, _| Some(m.gpus.temperature()).filter(|celsius| *celsius > 0.0).map(|celsius| format!("GPU: {celsius:.0} °C"))),
    field("sky", "Clima: o céu", false, |_, devices| {
        let shown: Vec<String> = devices.outside.iter().filter_map(|source| Some(format!("{}: {}", source.name, crate::outside::sky_name(&source.id)?))).collect();
        (!shown.is_empty()).then(|| shown.join(" · "))
    }),
    field("outside", "Sensores externos (os do ícone deles)", false, |m, devices| {
        // Os das fontes que estão na bandeja; sem nenhuma lá, os de todas.
        let on = || devices.outside.iter().filter(|source| source.on);
        let icons = on().any(|source| source.icon);
        let sources: Vec<_> = on().filter(|source| source.icon || !icons).collect();
        let line = |source: &&crate::outside::Shown, place: usize| {
            let sensor = m.picked_sensor(&source.places[place], place)?;
            // Com mais de uma fonte, o nome delas desfaz a dúvida.
            Some(if sources.len() > 1 { format!("{}, {}: {}", source.name, sensor.name, sensor.text()) } else { format!("{}: {}", sensor.name, sensor.text()) })
        };
        let shown: Vec<String> = sources.iter().flat_map(|source| (0..2).filter_map(move |place| line(source, place)).collect::<Vec<_>>()).collect();
        (!shown.is_empty()).then(|| shown.join(" · "))
    }),
    field("battery", "Bateria", false, |m, _| m.battery.map(|battery| format!("Bateria: {} %", battery.percent))),
    field("uptime", "Sistema ligado há", false, |m, _| {
        let minutes = m.uptime.as_secs() / 60;
        Some(format!("Ligado há: {} d {} h {} min", minutes / 1440, minutes / 60 % 24, minutes % 60))
    }),
    field("c1", "Tempo em C1", true, |m, _| Some(format!("C1: {:.0} %", m.cstates[0]))),
    field("c2", "Tempo em C2", true, |m, _| Some(format!("C2: {:.0} %", m.cstates[1]))),
    field("c3", "Tempo em C3", true, |m, _| Some(format!("C3: {:.0} %", m.cstates[2]))),
    field("dpc", "DPC", true, |m, _| Some(format!("DPC: {:.1} %", m.dpc))),
    field("interrupt", "Interrupção", true, |m, _| Some(format!("Interrupção: {:.1} %", m.interrupt))),
    field("privileged", "Privilegiado", true, |m, _| Some(format!("Privilegiado: {:.0} %", m.privileged))),
    field("memory.total", "Memória total", true, |m, _| Some(format!("Memória total: {} MB", thousands(m.mem_total / MB)))),
    field("cache", "Cache", true, |m, _| Some(format!("Cache: {} MB", thousands(m.cache / MB)))),
    field("available", "Disponível", true, |m, _| Some(format!("Disponível: {} MB", thousands(m.mem_total.saturating_sub(m.mem_used) / MB)))),
    field("swap", "Swap", true, |m, _| Some(format!("Swap: {:.0} %", m.swap_percent()))),
    field("faults", "Faltas", true, |m, _| Some(format!("Faltas: {}/s", thousands(m.faults as u64)))),
    field("io", "E/S", true, |m, _| Some(format!("E/S: {} KB/s", thousands((m.io.iter().sum::<f32>() / 1024.0) as u64)))),
];

/// Quais aparecem, pelo que está gravado.
fn chosen(saved: Option<&str>) -> [bool; FIELDS.len()] {
    let mut shown = [false; FIELDS.len()];
    for (slot, field) in shown.iter_mut().zip(&FIELDS) {
        *slot = saved.map_or(field.first, |saved| saved.split(',').any(|key| key == field.key));
    }
    shown
}

fn saved(shown: &[bool]) -> String {
    FIELDS.iter().zip(shown).filter(|(_, shown)| **shown).map(|(field, _)| field.key).collect::<Vec<_>>().join(",")
}

thread_local! {
    /// O que a barra mostra, e de que dispositivos: o texto se monta com o estado emprestado.
    static SHOWN: RefCell<([bool; FIELDS.len()], Devices)> = RefCell::new((chosen(None), Devices::default()));
}

/// Lê a escolha gravada; ao criar a janela e quando os dispositivos dos ícones mudam.
pub fn load(store: &crate::settings::Store) {
    SHOWN.with_borrow_mut(|shown| *shown = (chosen(store.get(KEY)), Devices::load(store)));
}

/// Grava a escolha e a mostra na hora.
fn choose(shown: [bool; FIELDS.len()]) {
    with_app(|app| {
        app.store.set(KEY, saved(&shown));
        app.store.save();
        load(&app.store);
    });
    super::refresh_now();
}

/// O resumo do sistema que fica na barra de status.
pub(super) fn line(m: &Metrics) -> String {
    SHOWN.with_borrow(|(shown, devices)| {
        // Números parados se passam por números de agora: a barra avisa.
        let paused = crate::PAUSED.load(std::sync::atomic::Ordering::Relaxed).then(|| "Atualização pausada (F5 lê de novo)".to_string());
        let texts: Vec<String> = paused.into_iter().chain(FIELDS.iter().zip(shown).filter(|(_, shown)| **shown).filter_map(|(field, _)| (field.text)(m, devices))).collect();
        // Quatro espaços: é por eles que a tradução separa um campo do outro.
        format!("  {}", texts.join("    "))
    })
}

/// O botão direito na barra: cada campo liga e desliga com um clique.
pub(super) fn menu(hwnd: HWND, status: HWND, at: POINT) {
    let shown = SHOWN.with_borrow(|(shown, _)| *shown);
    let mut at = at;
    if at.x == -1 && at.y == -1 {
        let mut area = RECT::default();
        let _ = unsafe { GetWindowRect(status, &mut area) };
        at = POINT { x: area.left + 24, y: area.top };
    }
    const DIALOG: usize = 1000;
    const RESET: usize = 1001;
    let command = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (index, (field, shown)) in FIELDS.iter().zip(&shown).enumerate() {
            let mut flags = if *shown { MF_STRING | MF_CHECKED } else { MF_STRING };
            // Em duas colunas, para caber numa tela baixa.
            if index == FIELDS.len().div_ceil(2) {
                flags |= MF_MENUBARBREAK;
            }
            let _ = AppendMenuW(menu, flags, 1 + index, PCWSTR(localized(field.label).as_ptr()));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, DIALOG, PCWSTR(localized(CHOOSE).as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, RESET, PCWSTR(localized("Restaurar o padrão").as_ptr()));
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        command.0 as usize
    };
    match command {
        DIALOG => open(hwnd),
        RESET => reset(),
        1..DIALOG => {
            let mut shown = shown;
            if let Some(slot) = shown.get_mut(command - 1) {
                *slot = !*slot;
                choose(shown);
            }
        }
        _ => {}
    }
}

fn reset() {
    choose(chosen(None));
}

// --- A caixa -------------------------------------------------------------------------------

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_RESET: usize = 3;
const ID_FIELD: usize = 100;

/// Os mesmos campos numa caixa: com OK, grava; Cancelar deixa como estava.
pub fn open(owner: HWND) {
    const COLUMN: i32 = 300;
    let rows = FIELDS.len().div_ceil(2) as i32;
    let (width, height) = (2 * COLUMN + 32, 44 + rows * 22 + 54);
    let Ok(d) = Dialog::create(w!("ExploreYourSystemStatusFields"), "Campos da barra de status", wndproc, width, height, Some(owner), false) else { return };
    let none = WINDOW_EX_STYLE(0);
    d.add(w!("STATIC"), "O que não couber na largura da janela fica de fora, a partir do fim.", 0, none, 0, 16, 12, width - 32, 20);
    for (index, field) in FIELDS.iter().enumerate() {
        let (column, row) = (index as i32 / rows, index as i32 % rows);
        let style = WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32 | if index == 0 { WS_GROUP.0 } else { 0 };
        d.add(w!("BUTTON"), field.label, style, none, ID_FIELD + index, 16 + column * COLUMN, 40 + row * 22, COLUMN - 8, 20);
    }
    let y = height - 40;
    d.add(w!("BUTTON"), "Restaurar o padrão", WS_TABSTOP.0 | WS_GROUP.0 | BS_PUSHBUTTON as u32, none, ID_RESET, 16, y, 150, 26);
    d.add(w!("BUTTON"), "OK", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_OK, width - 16 - 86 - 8 - 86, y, 86, 26);
    d.add(w!("BUTTON"), "Cancelar", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_CANCEL, width - 16 - 86, y, 86, 26);
    mark(d.hwnd, SHOWN.with_borrow(|(shown, _)| *shown));
    d.show();
}

fn mark(dialog: HWND, shown: [bool; FIELDS.len()]) {
    for (index, shown) in shown.into_iter().enumerate() {
        if let Ok(control) = ui::item(dialog, ID_FIELD + index) {
            unsafe { super::send(control, BM_SETCHECK, shown as usize, 0) };
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let close = || {
        let _ = unsafe { DestroyWindow(hwnd) };
    };
    match msg {
        WM_COMMAND => {
            match (wparam.0 >> 16 & 0xFFFF, wparam.0 & 0xFFFF) {
                (0, ID_OK) => {
                    let mut shown = [false; FIELDS.len()];
                    for (index, slot) in shown.iter_mut().enumerate() {
                        *slot = ui::item(hwnd, ID_FIELD + index).is_ok_and(|control| unsafe { super::send(control, BM_GETCHECK, 0, 0) } == 1);
                    }
                    close();
                    choose(shown);
                }
                (0, ID_CANCEL) => close(),
                (0, ID_RESET) => mark(hwnd, chosen(None)),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close();
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Tira os campos do fim até o texto caber em `room`; `width` mede um texto.
pub(super) fn trimmed(text: String, room: i32, width: impl Fn(&str) -> i32) -> String {
    let mut kept = text;
    while width(&kept) > room {
        let Some(cut) = kept.trim_end_matches(" …").trim_end().rfind("  ").filter(|cut| !kept[..*cut].trim().is_empty()) else { break };
        kept.truncate(cut);
        kept = format!("{} …", kept.trim_end());
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escolha_gravada() {
        assert_eq!(chosen(None).iter().filter(|shown| **shown).count(), 16);
        let some = chosen(Some("cpu,gpu,um que não existe"));
        assert_eq!(saved(&some), "cpu,gpu");
        assert_eq!(chosen(Some("")).iter().filter(|shown| **shown).count(), 0);
        assert_eq!(chosen(Some(&saved(&chosen(None)))), chosen(None));
        let mut keys: Vec<&str> = FIELDS.iter().map(|field| field.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), FIELDS.len());
    }

    /// Quem nunca escolheu vê a barra de sempre.
    #[test]
    fn a_barra_de_sempre() {
        let names: Vec<&str> = FIELDS.iter().filter(|field| field.first).map(|field| field.key).collect();
        assert_eq!(names, ["processes", "threads", "handles", "cpu", "c1", "c2", "c3", "dpc", "interrupt", "privileged", "memory.total", "cache", "available", "swap", "faults", "io"]);
    }

    #[test]
    fn o_que_nao_cabe_sai_do_fim() {
        let width = |text: &str| text.chars().count() as i32;
        let line = "  CPU: 5 %  Swap: 1 %  E/S: 3 KB/s".to_string();
        assert_eq!(trimmed(line.clone(), 40, width), line);
        assert_eq!(trimmed(line.clone(), 30, width), "  CPU: 5 %  Swap: 1 % …");
        assert_eq!(trimmed(line.clone(), 14, width), "  CPU: 5 % …");
        assert_eq!(trimmed(line, 3, width), "  CPU: 5 % …");
    }
}
