//! O estado do programa inteiro.

use alloc::string::String;
use alloc::vec::Vec;

use crate::cell::Global;
use crate::config::Config;
use crate::limits::Alert;
use crate::pages::Row;
use crate::sensors::Sensors;
use crate::sys::{Event, Sys};
use crate::win::*;

/// O que a bandeja manda para a janela dona dos ícones.
pub const WM_TRAY: u32 = 0x8001;
/// Uma segunda cópia do programa pede que a primeira se mostre.
pub const WM_SHOW: u32 = 0x8002;
/// O Explorer pediu "Quem está usando" de um arquivo.
pub const WM_ASKED: u32 = 0x8004;

#[derive(Clone, Default)]
pub struct Controls {
    pub nav: H,
    /// Entre a árvore lateral e a página.
    pub divider: H,
    pub title: H,
    pub hint: H,
    pub filter: H,
    pub list: H,
    pub chart: H,
    /// Na Performance, no lugar do filtro: o que a página mostra.
    pub choose: H,
    pub status: H,
}

pub struct App {
    /// A janela invisível que recebe a bandeja e o relógio.
    pub owner: H,
    pub popup: H,
    /// A janela principal; 0 quando fechada.
    pub main: H,
    pub config: Config,
    pub sys: Sys,
    pub sensors: Sensors,
    /// Os avisos que esperam a vez, e a janela que os mostra.
    pub alerts: Vec<Alert>,
    pub notice: H,
    /// Os ícones que estão na bandeja, pelo número (`trayicons::Slot::number`).
    pub icons: Vec<u32>,
    pub hover: Option<Point>,
    pub font: H,
    pub bold: H,
    /// A letra das listas em negrito, do mesmo tamanho dela.
    pub strong: H,
    /// A altura da letra: 13 numa tela comum. Todas as medidas saem dela.
    pub unit: i32,

    pub controls: Controls,
    pub menu: H,
    /// Quem tinha o teclado quando a janela saiu da frente.
    pub focus: H,
    pub page: usize,
    /// O que foi lido, e o que está na lista (filtrado e em ordem).
    pub loaded: Vec<Row>,
    pub rows: Vec<Row>,
    /// As colunas que aparecem, pela posição na página.
    pub columns: Vec<usize>,
    /// A página de que elas são: a Performance deixa na lista as da anterior.
    pub listed: usize,
    pub depths: Vec<u8>,
    /// A coluna que ordena e se é ao contrário.
    pub sort: (i32, bool),
    pub filter: String,
    pub loaded_at: u32,
    /// O ícone de cada arquivo, na lista de imagens do Windows.
    pub images: Vec<(String, i32)>,
    pub ticks: u32,
}

impl App {
    /// Uma medida pensada para uma tela comum, na escala desta.
    pub fn px(&self, v: i32) -> i32 {
        v * self.unit / 13
    }

    /// Lê os sensores e guarda os avisos que chegaram à hora.
    pub fn read_sensors(&mut self) {
        let watched = crate::limitbox::choosing() || self.main != 0 && self.page == crate::pages::SENSORS;
        // Vigiar a resposta do roteador também pede que se pergunte.
        if watched || self.config.names("limit.net:").iter().any(|name| name.contains("Resposta") || name.contains("Nomes")) {
            self.sys.network.keep_measuring();
        }
        // O que está no popup se lê enquanto ele está à vista, e de vez em quando fora dele.
        let watched = watched || self.popup != 0 && unsafe { IsWindowVisible(self.popup) } != 0 && self.config.get(crate::tray::SENSORS).is_some_and(|list| !list.is_empty());
        for alert in self.sensors.update(&self.sys, &self.config, watched) {
            self.warn(alert, String::new());
        }
        for (alert, path) in crate::alerts::startup(&self.config) {
            self.warn(alert, path);
        }
    }

    /// Lê os processos, e soma e vigia o que cada um faz.
    pub fn read_processes(&mut self) {
        self.sys.read_processes();
        crate::usage::observe(&self.sys, self.config.on(crate::usage::KEY, true));
        for (alert, path) in crate::alerts::track(&self.sys, &self.config) {
            self.warn(alert, path);
        }
    }

    /// Um aviso para a tela e para o Histórico.
    fn warn(&mut self, alert: Alert, path: String) {
        let name = alert.text.replace("\r\n", " — ");
        self.sys.note(Event { what: alert.title, name, path, ..Event::default() });
        self.alerts.push(alert);
    }
}

pub static APP: Global<Option<App>> = Global::new(None);

/// Usa o estado, se ele existe e ninguém mais o está usando.
pub fn with<R>(work: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.try_with(|app| app.as_mut().map(work)).flatten()
}

/// Muda uma opção e grava na hora.
pub fn save(key: &str, value: impl alloc::string::ToString) {
    change(|config| config.set(key, value));
}

/// Apaga uma opção: volta a valer o padrão.
pub fn forget(key: &str) {
    change(|config| config.remove(key));
}

/// Muda várias opções de uma vez e grava.
pub fn change(work: impl FnOnce(&mut Config)) {
    let ok = with(|app| {
        work(&mut app.config);
        app.config.save()
    });
    static TOLD: Global<bool> = Global::new(false);
    if ok == Some(false) && !TOLD.with(|told| core::mem::replace(told, true)) {
        let path = with(|app| app.config.path().into()).unwrap_or(String::new());
        crate::ui::tell(0, &crate::text::fill("Não foi possível gravar \"{0}\".", &[&path]));
    }
}

pub fn px(v: i32) -> i32 {
    with(|app| app.px(v)).unwrap_or(v)
}
