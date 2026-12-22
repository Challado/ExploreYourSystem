//! Preferências guardadas em arquivo, num formato simples de `chave=valor`.
//!
//! Onde fica o arquivo, em ordem de precedência:
//! 1. o caminho dado em `--config <arquivo>` (usado em testes);
//! 2. `exploreyoursystem.ini` ao lado do executável, se existir (modo portátil);
//! 3. `%APPDATA%\ExploreYourSystem\config.ini`.

use std::path::PathBuf;

/// O conteúdo do arquivo: pares na ordem em que foram lidos ou definidos.
pub struct Store {
    path: Option<PathBuf>,
    entries: Vec<(String, String)>,
}

impl Store {
    pub fn load() -> Self {
        let path = locate();
        let text = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let entries = text
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                if line.is_empty() || line.starts_with(';') {
                    return None;
                }
                let (key, value) = line.split_once('=')?;
                Some((key.trim().to_string(), value.trim().to_string()))
            })
            .collect();
        Self { path, entries }
    }

    /// A pasta onde o arquivo de configurações fica.
    pub fn dir(&self) -> Option<PathBuf> {
        self.path.as_ref()?.parent().map(PathBuf::from)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            Some("1") => true,
            Some("0") => false,
            _ => default,
        }
    }

    pub fn number(&self, key: &str, default: u32) -> u32 {
        self.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }

    pub fn set(&mut self, key: &str, value: impl ToString) {
        let value = value.to_string();
        match self.entries.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => self.entries.push((key.to_string(), value)),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
    }

    /// As entradas cuja chave começa por `prefix`, já sem ele.
    pub fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.entries.iter().filter_map(move |(key, value)| Some((key.strip_prefix(prefix)?, value.as_str())))
    }

    /// Grava o arquivo. Falhas (pasta somente leitura, por exemplo) são
    /// ignoradas: o programa segue funcionando, só não lembra das escolhas.
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut text = String::from("; Preferências do Explore your System\r\n");
        for (key, value) in &self.entries {
            text.push_str(key);
            text.push('=');
            text.push_str(value);
            text.push_str("\r\n");
        }
        let _ = std::fs::write(path, text);
    }
}

fn locate() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--config" {
            return args.next().map(PathBuf::from);
        }
    }
    if let Some(path) = portable() {
        return Some(path);
    }
    let appdata = PathBuf::from(std::env::var_os("APPDATA")?);
    let dir = appdata.join("ExploreYourSystem");
    migrate(&appdata.join(OLD_DIR), &dir);
    Some(dir.join("config.ini"))
}

/// O arquivo que esta conta usa sem `--config`.
pub fn default_path() -> Option<PathBuf> {
    portable().or_else(|| Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ExploreYourSystem").join("config.ini")))
}

/// O arquivo ao lado do executável, se existir.
fn portable() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let portable = exe.with_file_name("exploreyoursystem.ini");
        if portable.exists() {
            return Some(portable);
        }
        // Cópia portátil do nome anterior do programa: o arquivo troca de
        // nome; se não der (pasta somente leitura), segue sendo lido onde está.
        let old = exe.with_file_name(OLD_PORTABLE);
        if old.exists() {
            return Some(if std::fs::rename(&old, &portable).is_ok() { portable } else { old });
        }
    }
    None
}

/// Nomes da pasta e do arquivo portátil antes da troca de nome do programa.
const OLD_DIR: &str = "SysExplorer";
const OLD_PORTABLE: &str = "sysexplorer.ini";

/// Traz as preferências da pasta do nome anterior, uma vez só: renomeia a
/// pasta inteira (imagens do sistema e histórico vão junto). Se a versão
/// antiga ainda estiver aberta, segurando algum arquivo, copia só o que se
/// lê na partida e deixa o resto onde está.
fn migrate(old: &std::path::Path, new: &std::path::Path) {
    if new.exists() || !old.is_dir() {
        return;
    }
    if std::fs::rename(old, new).is_ok() {
        return;
    }
    if std::fs::create_dir_all(new).is_ok() {
        for name in ["config.ini", "discovered.txt"] {
            let _ = std::fs::copy(old.join(name), new.join(name));
        }
    }
}

// --- Popup do tray -----------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

/// Quando o popup aparece.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Só com o mouse sobre o ícone.
    AutoHide,
    /// Sempre, por cima das outras janelas.
    OnTop,
    /// Sempre, atrás das outras janelas (como um painel na área de trabalho).
    OnBottom,
}

/// As linhas do popup que podem ser ligadas e desligadas.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Uptime,
    Idle,
    Frequency,
    Cpu,
    Memory,
    Swap,
    Network,
    Address,
    Battery,
    BatteryTime,
    ChargeRate,
    Heat,
    Disk,
    Gpu,
}

pub struct LineDef {
    pub line: Line,
    key: &'static str,
    /// Texto no menu de configurações.
    pub label: &'static str,
    default: bool,
}

const fn line(line: Line, key: &'static str, label: &'static str, default: bool) -> LineDef {
    LineDef { line, key, label, default }
}

/// Na ordem de `Line` (o índice é `line as usize`).
pub const LINES: [LineDef; 14] = [
    line(Line::Uptime, "popup.uptime", "Sistema ligado há", true),
    line(Line::Idle, "popup.idle", "Sistema ocioso", true),
    line(Line::Frequency, "popup.frequency", "Frequência na CPU", true),
    line(Line::Cpu, "popup.cpu", "Utilização de CPU", true),
    line(Line::Memory, "popup.memory", "Memória RAM ocupada", true),
    line(Line::Swap, "popup.swap", "Utilização de SWAP", true),
    line(Line::Network, "popup.network", "Uso de rede", true),
    line(Line::Address, "popup.address", "Endereço da rede", false),
    line(Line::Battery, "popup.battery", "Bateria", true),
    line(Line::BatteryTime, "popup.battery_time", "Tempo estimado para a bateria", true),
    line(Line::ChargeRate, "popup.charge_rate", "Taxa de carga", true),
    line(Line::Heat, "popup.heat", "Temperaturas", true),
    line(Line::Disk, "popup.disk", "Carga do disco", true),
    line(Line::Gpu, "popup.gpu", "Uso de GPU", true),
];

/// Opções de transparência oferecidas no menu, em porcento.
pub const TRANSPARENCY: [u8; 9] = [0, 2, 5, 10, 15, 20, 40, 60, 80];
/// Máximo de processos listados sob a barra de CPU.
pub const MAX_TOP: u8 = 5;

#[derive(Clone)]
pub struct PopupSettings {
    lines: [bool; LINES.len()],
    /// Quantos processos listar sob a barra de CPU (0 a `MAX_TOP`).
    pub top: u8,
    pub theme: Theme,
    /// Transparência da janela, em porcento.
    pub transparency: u8,
    pub mode: Mode,
}

impl PopupSettings {
    pub fn load(store: &Store) -> Self {
        let mut lines = [true; LINES.len()];
        for (slot, def) in lines.iter_mut().zip(&LINES) {
            *slot = store.flag(def.key, def.default);
        }
        Self {
            lines,
            top: store.number("popup.top", 3).min(MAX_TOP as u32) as u8,
            theme: if store.get("popup.theme") == Some("light") { Theme::Light } else { Theme::Dark },
            transparency: store.number("popup.transparency", 5).min(90) as u8,
            mode: match store.get("popup.mode") {
                Some("top") => Mode::OnTop,
                Some("bottom") => Mode::OnBottom,
                _ => Mode::AutoHide,
            },
        }
    }

    pub fn save(&self, store: &mut Store) {
        for (on, def) in self.lines.iter().zip(&LINES) {
            store.set(def.key, *on as u8);
        }
        store.set("popup.top", self.top);
        store.set("popup.theme", if self.theme == Theme::Light { "light" } else { "dark" });
        store.set("popup.transparency", self.transparency);
        store.set(
            "popup.mode",
            match self.mode {
                Mode::AutoHide => "auto",
                Mode::OnTop => "top",
                Mode::OnBottom => "bottom",
            },
        );
    }

    pub fn shows(&self, line: Line) -> bool {
        self.lines[line as usize]
    }

    pub fn set_line(&mut self, line: Line, on: bool) {
        self.lines[line as usize] = on;
    }

    pub fn toggle(&mut self, line: Line) {
        self.lines[line as usize] ^= true;
    }

    /// O popup fica sempre na tela, sem depender do mouse?
    pub fn always_visible(&self) -> bool {
        self.mode != Mode::AutoHide
    }
}
