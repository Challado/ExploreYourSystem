//! Preferências guardadas em arquivo, num formato simples de `chave=valor`.
//!
//! Onde fica o arquivo, em ordem de precedência:
//! 1. o caminho dado em `--config <arquivo>` (usado em testes);
//! 2. `exploreyoursystem.ini` ao lado do executável, se existir (modo portátil);
//! 3. `%APPDATA%\ExploreYourSystem\config.ini`.

use std::path::PathBuf;

use crate::metrics::{RANKS, Rank};

/// O conteúdo do arquivo: pares na ordem em que foram lidos ou definidos.
#[cfg_attr(test, derive(Default))]
pub struct Store {
    path: Option<PathBuf>,
    entries: Vec<(String, String)>,
    /// Algo mudou desde a última gravação.
    changed: bool,
    /// Por que a última gravação falhou, se falhou.
    failure: Option<String>,
    /// O padrão foi restaurado no arquivo: o que está aqui já não vale, e não vai para lá.
    frozen: bool,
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
        Self { path, entries, changed: false, failure: None, frozen: false }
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
            Some(entry) if entry.1 == value => return,
            Some(entry) => entry.1 = value,
            None => self.entries.push((key.to_string(), value)),
        }
        self.changed = true;
    }

    pub fn remove(&mut self, key: &str) {
        let before = self.entries.len();
        self.entries.retain(|(k, _)| k != key);
        self.changed |= self.entries.len() != before;
    }

    /// Passa cada valor por `change`; `None` = fica como está.
    pub fn rewrite(&mut self, change: impl Fn(&str) -> Option<String>) {
        for (_, value) in &mut self.entries {
            if let Some(new) = change(value).filter(|new| new != value) {
                *value = new;
                self.changed = true;
            }
        }
    }

    /// As entradas cuja chave começa por `prefix`, já sem ele.
    pub fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.entries.iter().filter_map(move |(key, value)| Some((key.strip_prefix(prefix)?, value.as_str())))
    }

    /// Grava o arquivo, se algo mudou. Numa falha (pasta somente leitura, por
    /// exemplo) o programa segue funcionando, `failure` diz o motivo, e a
    /// próxima mudança tenta de novo.
    pub fn save(&mut self) {
        if !self.changed || self.frozen {
            return;
        }
        self.changed = false;
        self.failure = self.write().err().map(|error| match &self.path {
            Some(path) => format!("{}: {error}", path.display()),
            None => error.to_string(),
        });
    }

    /// Deixa no arquivo só as entradas que passam por `stays`; o arquivo de antes fica ao
    /// lado, com o fim `.anterior`. Daqui em diante nada mais é gravado: quem reabrir o
    /// programa lê o que ficou.
    pub fn reset(&mut self, stays: impl Fn(&str) -> bool) -> std::io::Result<()> {
        let path = self.path.clone().ok_or_else(|| std::io::Error::other("o programa não tem pasta de configurações"))?;
        self.write()?;
        let mut before = path.into_os_string();
        before.push(".anterior");
        std::fs::copy(self.path.as_ref().unwrap(), PathBuf::from(before))?;
        let all = self.entries.clone();
        self.entries.retain(|(key, _)| stays(key));
        if let Err(error) = self.write() {
            self.entries = all;
            return Err(error);
        }
        self.frozen = true;
        Ok(())
    }

    /// Por que as escolhas não estão sendo gravadas, se não estão.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    fn write(&self) -> std::io::Result<()> {
        let path = self.path.as_ref().ok_or_else(|| std::io::Error::other("o programa não tem pasta de configurações"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut text = String::from("; Preferências do Explore your System\r\n");
        for (key, value) in &self.entries {
            text.push_str(key);
            text.push('=');
            text.push_str(value);
            text.push_str("\r\n");
        }
        // Primeiro ao lado, depois no lugar: um desligamento no meio da
        // gravação não deixa o arquivo pela metade.
        let mut beside = path.clone().into_os_string();
        beside.push(".novo");
        let beside = PathBuf::from(beside);
        if std::fs::write(&beside, &text).and_then(|_| std::fs::rename(&beside, path)).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&beside);
        std::fs::write(path, text)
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
        for name in ["config.ini", "discovered.txt", "sensors.txt"] {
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

/// O lado da tela em que o popup abre.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Right,
    Left,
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
    Outside,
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
pub const LINES: [LineDef; 15] = [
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
    line(Line::Heat, "popup.heat", "Temperaturas (ou os sensores do ícone)", true),
    line(Line::Disk, "popup.disk", "Carga do disco", true),
    line(Line::Gpu, "popup.gpu", "Uso de GPU", true),
    line(Line::Outside, "popup.outside", "Clima e sensores externos", true),
];

/// Máximo de processos listados.
pub const MAX_TOP: u8 = 5;

/// Menos opaco que isto o popup não se lê, e não se acha para mudar.
pub const MIN_OPACITY: u32 = 10;

#[derive(Clone)]
pub struct PopupSettings {
    lines: [bool; LINES.len()],
    /// Quantos processos listar (0 a `MAX_TOP`), e pelo que eles são escolhidos.
    pub top: u8,
    pub rank: Rank,
    pub theme: Theme,
    /// Transparência da janela, em porcento.
    transparency: u8,
    pub mode: Mode,
    pub side: Side,
    /// Os sensores com linha própria, além dos do ícone: as chaves deles
    /// (`sensors::Probe::key`), na ordem em que foram escolhidos.
    pub sensors: Vec<String>,
    pub devices: Devices,
}

/// Os dispositivos escolhidos nos ícones da bandeja, que as linhas do popup
/// acompanham: o mesmo número nos dois lugares ("" = a escolha automática).
/// Só se lê daqui; quem grava é o ícone (`trayicons::set`).
#[derive(Clone, Default)]
pub struct Devices {
    pub disk: String,
    pub gpu: String,
    pub net: String,
    /// Os sensores dos ícones deles: o lugar no ícone (0 ou 1) e a chave. Os dois do primeiro vêm
    /// sempre; os dos outros ícones, quando estão na bandeja.
    pub sensors: Vec<(usize, String)>,
    /// As fontes de sensores externos e o que se mostra de cada uma.
    pub outside: Vec<crate::outside::Shown>,
}

impl Devices {
    pub fn load(store: &Store) -> Self {
        use crate::trayicons::{DISK_DEVICE_KEY, GPU_ADAPTER_KEY, NET_INTERFACE_KEY, NO_SENSOR, Slot, heat_sensors, more_heat};
        let read = |key: &str| store.get(key).unwrap_or("").to_string();
        let mut sensors: Vec<(usize, String)> = heat_sensors(store, &Slot::heat("")).into_iter().enumerate().collect();
        for slot in more_heat(store).iter().map(|id| Slot::heat(id)).filter(|slot| store.flag(&slot.show_key(), false)) {
            // O mesmo sensor em dois ícones não aparece duas vezes.
            for (place, key) in heat_sensors(store, &slot).into_iter().enumerate() {
                if key != NO_SENSOR && !sensors.contains(&(place, key.clone())) && (key.is_empty() || sensors.iter().all(|(_, known)| *known != key)) {
                    sensors.push((place, key));
                }
            }
        }
        Self {
            disk: read(DISK_DEVICE_KEY),
            gpu: read(GPU_ADAPTER_KEY),
            net: read(NET_INTERFACE_KEY),
            sensors,
            outside: crate::outside::shown(store),
        }
    }
}

impl PopupSettings {
    /// As de quem nunca escolheu nada.
    #[cfg(test)]
    pub fn standard() -> Self {
        Self::load(&Store { path: None, entries: Vec::new(), changed: false, failure: None, frozen: false })
    }

    pub fn load(store: &Store) -> Self {
        let mut lines = [true; LINES.len()];
        for (slot, def) in lines.iter_mut().zip(&LINES) {
            *slot = store.flag(def.key, def.default);
        }
        Self {
            lines,
            top: store.number("popup.top", 3).min(MAX_TOP as u32) as u8,
            rank: RANKS.iter().find(|(_, key, _)| store.get("popup.top.by") == Some(key)).map_or(Rank::default(), |(rank, ..)| *rank),
            theme: if store.get("popup.theme") == Some("light") { Theme::Light } else { Theme::Dark },
            transparency: store.number("popup.transparency", 5).min(90) as u8,
            mode: match store.get("popup.mode") {
                Some("top") => Mode::OnTop,
                Some("bottom") => Mode::OnBottom,
                _ => Mode::AutoHide,
            },
            side: if store.get("popup.side") == Some("left") { Side::Left } else { Side::Right },
            // As chaves têm espaços e barras; tabulação, nunca.
            sensors: store.get("popup.sensors").unwrap_or("").split('\t').filter(|key| !key.is_empty()).map(str::to_string).collect(),
            devices: Devices::load(store),
        }
    }

    pub fn save(&self, store: &mut Store) {
        for (on, def) in self.lines.iter().zip(&LINES) {
            store.set(def.key, *on as u8);
        }
        store.set("popup.top", self.top);
        store.set("popup.top.by", RANKS.iter().find(|(rank, ..)| *rank == self.rank).map_or("", |(_, key, _)| key));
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
        store.set("popup.side", if self.side == Side::Left { "left" } else { "right" });
        store.set("popup.sensors", self.sensors.join("\t"));
    }

    /// A lista de processos está à mostra e os escolhe por isto?
    pub fn ranks(&self, rank: Rank) -> bool {
        self.top > 0 && self.rank == rank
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

    /// Põe um sensor no popup ou, se já está, tira.
    pub fn toggle_sensor(&mut self, key: &str) {
        match self.sensors.iter().position(|known| known == key) {
            Some(place) => drop(self.sensors.remove(place)),
            None => self.sensors.push(key.to_string()),
        }
    }

    /// A opacidade da janela, em porcento: é assim que ela se mostra em todo
    /// lugar. O arquivo guarda o contrário, como sempre guardou.
    pub fn opacity(&self) -> u32 {
        100 - self.transparency.min(90) as u32
    }

    pub fn set_opacity(&mut self, percent: u32) {
        self.transparency = 100 - percent.clamp(MIN_OPACITY, 100) as u8;
    }

    /// O popup fica sempre na tela, sem depender do mouse?
    pub fn always_visible(&self) -> bool {
        self.mode != Mode::AutoHide
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;

    fn at(path: PathBuf) -> Store {
        Store { path: Some(path), entries: Vec::new(), changed: false, failure: None, frozen: false }
    }

    /// Duas escolhas com a mesma chave gravariam uma por cima da outra.
    #[test]
    fn chaves_sem_colisao() {
        let mut keys: Vec<&str> = LINES.iter().map(|line| line.key).collect();
        keys.extend(crate::window::switch_keys());
        keys.extend(crate::tray::EXTRA_KEYS);
        keys.extend(crate::trayicons::ICONS.iter().flat_map(|icon| icon.fields).map(|field| field.key));
        keys.extend(["popup.top", "popup.top.by", crate::window::STATUS_FIELDS_KEY, "popup.theme", "popup.transparency", "popup.mode", crate::popup::ADDRESS_KEY]);
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count);
    }

    /// Só grava quando algo muda, e o que falha é dito.
    #[test]
    fn gravacao() {
        let dir = std::env::temp_dir().join(format!("eys-opcoes-{}", std::process::id()));
        let path = dir.join("config.ini");
        let mut store = at(path.clone());
        store.save();
        assert!(!path.exists(), "nada mudou: nada a gravar");
        store.set("a", 1);
        store.save();
        assert!(std::fs::read_to_string(&path).unwrap().contains("a=1"));
        std::fs::remove_file(&path).unwrap();
        store.set("a", 1);
        store.save();
        assert!(!path.exists(), "o mesmo valor não regrava");
        store.set("a", 2);
        store.save();
        assert!(path.exists() && store.failure().is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "o arquivo provisório não sobra");
        std::fs::remove_dir_all(&dir).unwrap();

        // Uma pasta no lugar do arquivo: não há como gravar.
        std::fs::create_dir_all(&path).unwrap();
        store.set("a", 3);
        store.save();
        assert!(store.failure().is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
