//! Quais ícones a bandeja tem, o que cada um mostra e onde isso fica gravado. Dos sensores do
//! computador pode haver vários, e cada fonte externa tem o seu.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::config::Config;
use crate::draw;
use crate::limits::{Limit, Unit};
use crate::outside::{self, Protocol, Source, weather};
use crate::sensors::Reading;
use crate::text::*;

pub struct Icon {
    /// O começo das chaves gravadas: `tray.cpu`, `tray.cpu.style`, `tray.cpu.color1`…
    pub key: &'static str,
    pub name: &'static str,
    /// O nome da caixinha nas Opções; vazio no principal, que está sempre lá.
    pub show: &'static str,
    pub colors: [u32; 2],
    pub labels: [&'static str; 2],
    /// O estilo de fábrica.
    pub usual: i32,
}

/// O ícone de sensores do computador e o de uma fonte externa.
pub const HEAT: usize = 4;
pub const OUTSIDE: usize = 5;
/// Os dois sensores de um ícone, no fim da chave dele: vazio é o automático, `NONE` é nenhum.
pub const PLACES: [&str; 2] = ["first", "second"];
pub const NONE: &str = "none";
/// Os outros ícones de sensores, além do primeiro: os números deles, com espaços.
const MORE: &str = "tray.heat.more";
/// Mais do que isto não caberia na barra.
pub const MOST_HEAT: usize = 12;
/// A linha do popup que mostra os externos; com um ponto e a fonte, só a dela.
pub const POPUP: &str = "popup.outside";

const SHOW: &str = "Mostrar na bandeja";
pub const ADD: &str = "Acrescentar outro ícone de sensores";

pub static ICONS: [Icon; 6] = [
    Icon { key: "tray.cpu", name: "Ícone principal (CPU)", show: "", colors: [0x40D68A, 0xFFC83D], labels: ["CPU", ""], usual: 0 },
    Icon { key: "tray.memory", name: "Ícone de memória", show: "Mostrar o ícone de memória", colors: [0xB48CFF, 0xFF9F40], labels: ["RAM", "SWAP"], usual: 0 },
    Icon { key: "tray.disk", name: "Ícone de disco", show: "Mostrar o ícone de disco", colors: [0x40D68A, 0xFF6060], labels: ["leituras", "gravações"], usual: 0 },
    Icon { key: "tray.network", name: "Ícone de rede", show: "Mostrar o ícone de rede", colors: NETWORK, labels: ["Recebimento", "Envio"], usual: 0 },
    Icon { key: "tray.heat", name: "Ícone de sensores", show: SHOW, colors: [0xFF8A3C, 0x3CC8C8], labels: ["Primeiro sensor", "Segundo sensor"], usual: NUMBERS },
    Icon { key: "tray.outside", name: "Clima e sensores externos", show: SHOW, colors: [0xFFC83C, 0x5CB4FF], labels: ["Primeiro sensor", "Segundo sensor"], usual: NUMBERS },
];

const NETWORK: [u32; 2] = [0x50B4FF, 0xFFB050];
/// Os lugares em `draw::STYLES`.
const BARS: i32 = 1;
const NUMBERS: i32 = 2;

/// Um ícone da bandeja: qual da tabela e, nos que podem ser vários, qual deles.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Slot {
    pub icon: usize,
    /// Vazio no único, e no primeiro dos sensores; nos outros destes, o número; nos externos, a
    /// fonte (`Source::id`).
    pub id: String,
}

impl Slot {
    pub fn one(icon: usize) -> Self {
        Self { icon, id: String::new() }
    }
    pub fn heat(id: &str) -> Self {
        Self { icon: HEAT, id: id.to_string() }
    }
    pub fn source(id: &str) -> Self {
        Self { icon: OUTSIDE, id: id.to_string() }
    }
    pub fn def(&self) -> &'static Icon {
        &ICONS[self.icon]
    }

    /// A chave que o liga: "tray.heat" é a do primeiro, e "tray.heat.2", a do segundo.
    pub fn show_key(&self) -> String {
        if self.id.is_empty() { self.def().key.to_string() } else { format!("{}.{}", self.def().key, self.id) }
    }
    /// A de uma escolha dele.
    pub fn key(&self, part: &str) -> String {
        format!("{}.{part}", self.show_key())
    }
    pub fn shown(&self, config: &Config) -> bool {
        self.def().show.is_empty() || config.on(&self.show_key(), false)
    }
    /// O nome dele entre os do mesmo tipo, já traduzido.
    pub fn label(&self) -> String {
        match self.icon {
            HEAT => fill("Ícone de sensores ({0})", &[if self.id.is_empty() { "1" } else { &self.id }]),
            OUTSIDE => self.of().map_or(String::new(), |source| source.name.clone()),
            _ => tr(self.def().name),
        }
    }
    /// O número dele para o Windows.
    pub fn number(&self) -> u32 {
        match self.icon {
            HEAT if !self.id.is_empty() => 0x100 + self.id.parse::<u32>().unwrap_or(0) % 0x100,
            OUTSIDE => 0x1000 + u32::from_str_radix(&self.id, 16).unwrap_or(0) % 0x4000_0000,
            _ => self.icon as u32 + 1,
        }
    }

    fn of(&self) -> Option<Arc<Source>> {
        outside::sources().into_iter().find(|source| self.icon == OUTSIDE && source.id == self.id)
    }

    /// Os estilos que servem a ele; os do céu, só no clima.
    pub fn styles(&self) -> Vec<&'static str> {
        let sky: &[&str] = if self.of().is_some_and(|source| source.protocol == Protocol::Weather) { &draw::SKY_STYLES } else { &[] };
        draw::STYLES.iter().chain(sky).copied().collect()
    }
    /// O de fábrica: num roteador, as barras do ícone de rede; no clima, o desenho do céu.
    fn usual(&self) -> i32 {
        match self.of() {
            Some(source) if source.protocol == Protocol::Weather => draw::SKY,
            Some(source) if traffic(&source) => BARS,
            _ => self.def().usual,
        }
    }
    pub fn style(&self, config: &Config) -> i32 {
        config.number(&self.key("style"), self.usual())
    }
    pub fn color(&self, config: &Config, i: usize) -> u32 {
        let usual = if self.of().is_some_and(|source| traffic(&source)) { NETWORK } else { self.def().colors };
        config.number(&self.key(&format!("color{}", i + 1)), usual[i] as i32) as u32
    }

    /// As chaves dos dois sensores que ele mostra: os escolhidos ou, sem escolha, os automáticos.
    pub fn sensors(&self, config: &Config, readings: &[(Reading, Vec<Limit>)]) -> [Option<String>; 2] {
        let mut automatic = match self.of() {
            Some(source) => usual(&source).map(|item| item.map(|item| source.key(item))),
            None => temperatures(readings),
        };
        core::array::from_fn(|place| match config.get(&self.key(PLACES[place])).unwrap_or("") {
            "" => automatic[place].take(),
            NONE => None,
            key => Some(key.to_string()),
        })
    }
}

/// Os dois primeiros que medem temperatura.
fn temperatures(readings: &[(Reading, Vec<Limit>)]) -> [Option<String>; 2] {
    let mut found = readings.iter().map(|(reading, _)| reading).filter(|reading| matches!(reading.unit, Unit::Celsius) && !reading.key.starts_with(outside::GROUP)).map(|reading| reading.key.clone());
    [found.next(), found.next()]
}

/// Os dois sensores que uma fonte mostra sem a pessoa escolher: num aparelho da rede com tráfego, o
/// que recebe e o que envia; no clima, a temperatura primeiro; no resto, os primeiros do cadastro.
pub fn usual(source: &Source) -> [Option<&outside::Item>; 2] {
    use outside::Kind;
    let all = || source.items.iter().filter(|item| item.kind.measurable());
    let first = match source.protocol {
        Protocol::Snmp if all().filter(|item| item.kind == Kind::Traffic).count() > 1 => Some(Kind::Traffic),
        Protocol::Weather => Some(Kind::Temperature),
        _ => None,
    };
    let is = |item: &&outside::Item| Some(item.kind) == first;
    let mut order = all().filter(is).chain(all().filter(|item| !is(item)));
    [order.next(), order.next()]
}

/// O ícone de uma fonte destas nasce como o de rede.
fn traffic(source: &Source) -> bool {
    usual(source).iter().all(|item| item.is_some_and(|item| item.kind == outside::Kind::Traffic))
}

/// Os números dos ícones de sensores além do primeiro.
pub fn more_heat(config: &Config) -> Vec<String> {
    config.get(MORE).unwrap_or("").split(' ').filter(|id| id.parse::<u8>().is_ok_and(|id| id > 1)).take(MOST_HEAT - 1).map(String::from).collect()
}

/// Os ícones de sensores que existem.
pub fn heats(config: &Config) -> Vec<Slot> {
    core::iter::once(String::new()).chain(more_heat(config)).map(|id| Slot::heat(&id)).collect()
}

/// Todos os ícones que existem agora, na ordem de `ICONS`, ligados ou não.
pub fn slots(config: &Config) -> Vec<Slot> {
    let sources = outside::sources();
    (0..HEAT).map(Slot::one).chain(heats(config)).chain(sources.iter().map(|source| Slot::source(&source.id))).collect()
}

/// Os que têm de estar na bandeja. Fonte desativada não tem o que mostrar.
pub fn wanted(config: &Config) -> Vec<Slot> {
    slots(config).into_iter().filter(|slot| slot.shown(config) && slot.of().is_none_or(|source| source.on)).collect()
}

/// A fonte aparece no popup?
pub fn popup_key(id: &str) -> String {
    format!("{POPUP}.{id}")
}

pub fn in_popup(config: &Config, id: &str) -> bool {
    config.on(&popup_key(id), true)
}

/// Mostra ou não uma fonte no popup. Mostrar uma liga também a parte delas nele.
pub fn set_popup(config: &mut Config, id: &str, on: bool) {
    config.set(&popup_key(id), on as i32);
    if on {
        config.set(POPUP, 1);
    }
}

/// O próximo ícone de sensores, se ainda cabe um.
pub fn next_heat(taken: &[String]) -> Option<Slot> {
    let id = (2..=u8::MAX).map(|number| number.to_string()).find(|number| !taken.contains(number));
    id.filter(|_| taken.len() + 1 < MOST_HEAT).map(|id| Slot::heat(&id))
}

/// Guarda quais ícones de sensores existem; as escolhas dos que saíram vão embora com eles.
pub fn keep_heats(config: &mut Config, ids: &[String]) {
    for gone in more_heat(config).iter().filter(|id| !ids.contains(id)) {
        let slot = Slot::heat(gone);
        config.remove(&slot.show_key());
        config.names(&slot.key("")).iter().for_each(|key| config.remove(key));
    }
    if ids.is_empty() { config.remove(MORE) } else { config.set(MORE, ids.join(" ")) }
}

/// Mais um ícone de sensores, já ligado, com o sensor dado (ou o automático).
pub fn add_heat(config: &mut Config, sensor: &str) -> Option<Slot> {
    let mut ids = more_heat(config);
    let slot = next_heat(&ids)?;
    ids.push(slot.id.clone());
    keep_heats(config, &ids);
    config.set(&slot.show_key(), 1);
    if !sensor.is_empty() {
        config.set(&slot.key(PLACES[0]), sensor);
        config.set(&slot.key(PLACES[1]), NONE);
    }
    Some(slot)
}

/// Onde ficam gravadas chaves de sensores, uma só ou várias.
pub fn keyed(config: &Config) -> Vec<String> {
    let of = |icon: usize| config.names(&format!("{}.", ICONS[icon].key)).into_iter().filter(|name| PLACES.iter().any(|place| name.ends_with(&format!(".{place}"))));
    of(HEAT).chain(of(OUTSIDE)).chain([crate::tray::SENSORS.to_string()]).collect()
}

/// As escolhas de fontes que não existem mais saem do arquivo.
pub fn forget_sources(config: &mut Config, ids: &[&str]) {
    for start in [format!("{}.", ICONS[OUTSIDE].key), format!("{POPUP}.")] {
        for name in config.names(&start) {
            if !ids.contains(&name[start.len()..].split('.').next().unwrap_or("")) {
                config.remove(&name);
            }
        }
    }
}

/// Antes havia um ícone só para todas as fontes externas: ele passa a ser o da fonte que
/// mostrava, com o estilo e as cores de sempre, e as outras ganham o delas.
pub fn migrate(config: &mut Config) {
    let old = ["", ".style", ".color1", ".color2", ".first", ".second"].map(|part| format!("{}{part}", ICONS[OUTSIDE].key));
    let values = old.each_ref().map(|key| config.get(key).map(String::from));
    if values.iter().all(|value| value.is_none()) {
        return;
    }
    old.iter().for_each(|key| config.remove(key));
    let [on, style, color1, color2, first, second] = values;
    let on = on.as_deref() == Some("1");
    let sources = outside::load(config);
    let of = |source: &Source, key: &Option<String>| key.clone().filter(|key| key.strip_prefix(source.group().as_str()).is_some_and(|rest| rest.starts_with('|')));
    let home = sources.iter().find(|source| of(source, &first).is_some()).or_else(|| sources.iter().find(|source| source.on)).or(sources.first());
    if let Some(home) = home {
        let slot = Slot::source(&home.id);
        let style = style.filter(|style| home.protocol == Protocol::Weather || style.parse().is_ok_and(|style: i32| style < draw::SKY));
        let second = of(home, &second).or(second.filter(|key| key == NONE));
        for (part, value) in [("style", style), ("color1", color1), ("color2", color2), (PLACES[0], of(home, &first)), (PLACES[1], second)] {
            if let Some(value) = value {
                config.set(&slot.key(part), value);
            }
        }
    }
    for source in &sources {
        config.set(&Slot::source(&source.id).show_key(), on as i32);
    }
}

/// O céu de uma fonte de clima, para o ícone dela.
pub fn sky(slot: &Slot) -> Option<(weather::Sky, bool)> {
    (slot.icon == OUTSIDE).then(|| outside::sky(&slot.id)).flatten().map(|(_, sky, day)| (sky, day))
}

/// Uma escolha de sensor: os nomes, o que se grava de cada um, o ramo em que fica cada um (vazio
/// nos automáticos) e o de agora.
pub struct Choice {
    pub names: Vec<String>,
    pub keys: Vec<String>,
    pub roots: Vec<&'static str>,
    pub now: usize,
}

/// Os sensores que podem ir ao lugar `place` de um ícone, com `saved` já escolhido.
pub fn choices(slot: &Slot, place: usize, saved: &str, readings: &[(Reading, Vec<Limit>)]) -> Choice {
    let source = slot.of();
    let own = source.as_ref().and_then(|source| usual(source)[place].map(|item| outside::shown(&item.name)));
    let own = own.or_else(|| {
        let key = temperatures(readings)[place].take().filter(|_| slot.icon == HEAT)?;
        readings.iter().find(|(reading, _)| reading.key == key).map(|(reading, _)| reading.short())
    });
    let automatic = own.map_or_else(|| tr("Automático"), |name| fill("Automático ({0})", &[&name]));
    let mut list = Vec::from([(automatic, String::new(), "")]);
    if place == 1 {
        list.push((tr("Nenhum: só o primeiro sensor"), NONE.to_string(), ""));
    }
    let group = source.map_or(String::new(), |source| format!("{}|", source.group()));
    for (reading, _) in readings {
        let fits = if slot.icon == OUTSIDE { reading.key.starts_with(&group) } else { !reading.key.starts_with(outside::GROUP) };
        if fits && reading.measurable() {
            let name = if slot.icon == OUTSIDE { reading.label.clone() } else { reading.short() };
            list.push((format!("{name} ({})", reading.now()), reading.key.clone(), reading.root));
        }
    }
    let now = list.iter().position(|(_, key, _)| key == saved).unwrap_or_else(|| {
        list.push((fill("{0} (não encontrado agora)", &[saved.rsplit('|').next().unwrap_or("")]), saved.to_string(), ""));
        list.len() - 1
    });
    let mut out = Choice { names: Vec::new(), keys: Vec::new(), roots: Vec::new(), now };
    for (name, key, root) in list {
        out.names.push(name);
        out.keys.push(key);
        out.roots.push(root);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outside::{Item, Kind};

    fn source(id: &str, protocol: Protocol, items: &[(&str, Kind)]) -> Source {
        let items = items.iter().map(|(name, kind)| Item { place: name.to_string(), inside: String::new(), name: name.to_string(), kind: *kind, factor: 1_000_000, offset: 0 }).collect();
        Source { id: id.to_string(), name: id.to_string(), items, ..Source::new(protocol) }
    }

    fn empty() -> Config {
        Config::load(Some("Z:\\nao\\existe.ini".to_string()))
    }

    #[test]
    fn chaves_de_cada_um() {
        assert_eq!((Slot::heat("").key("style"), Slot::heat("2").key(PLACES[1])), ("tray.heat.style".into(), "tray.heat.2.second".into()));
        assert_eq!((Slot::source("00ab12cd").show_key(), Slot::one(1).show_key()), ("tray.outside.00ab12cd".into(), "tray.memory".into()));
        let numbers = [Slot::one(0), Slot::one(3), Slot::heat(""), Slot::heat("2"), Slot::heat("3"), Slot::source("00000001"), Slot::source("fc3ba86f")].map(|slot| slot.number());
        assert!((1..numbers.len()).all(|at| !numbers[..at].contains(&numbers[at])) && !numbers.contains(&0));
    }

    #[test]
    fn mais_um_icone_de_sensores() {
        let mut config = empty();
        assert_eq!(add_heat(&mut config, "disk:a|t").unwrap().id, "2");
        assert_eq!(add_heat(&mut config, "").unwrap().id, "3");
        assert_eq!((config.get("tray.heat.more"), config.get("tray.heat.2.first"), config.get("tray.heat.2.second"), config.get("tray.heat.3")), (Some("2 3"), Some("disk:a|t"), Some(NONE), Some("1")));
        config.set("tray.heat.20.style", 1);
        keep_heats(&mut config, &["3".to_string()]);
        assert!(config.names("tray.heat.2.").is_empty() && config.get("tray.heat.2").is_none() && config.get("tray.heat.20.style").is_some());
        // O número que ficou livre volta a servir.
        assert_eq!(add_heat(&mut config, "").unwrap().id, "2");
        while add_heat(&mut config, "").is_some() {}
        assert_eq!(heats(&config).len(), MOST_HEAT);
        assert!(heats(&config).iter().skip(1).all(|slot| slot.shown(&config)));
    }

    #[test]
    fn automaticos() {
        let names = |source: &Source| usual(source).map(|item| item.map_or("-".to_string(), |item| item.name.clone()));
        let router = [("Uso", Kind::Percent), ("eth0, ligada", Kind::Switch), ("eth0, recebendo", Kind::Traffic), ("eth0, enviando", Kind::Traffic)];
        let whole = source("a", Protocol::Snmp, &router);
        assert_eq!((names(&whole), traffic(&whole)), (["eth0, recebendo".into(), "eth0, enviando".into()], true));
        assert_eq!(names(&source("a", Protocol::Snmp, &router[..1])), ["Uso", "-"]);
        assert_eq!(names(&source("a", Protocol::Weather, &[("Céu", Kind::State), ("Umidade", Kind::Humidity), ("Temperatura", Kind::Temperature)])), ["Temperatura", "Umidade"]);
    }

    /// Quem tinha o ícone único continua com ele, e as outras fontes ganham o seu.
    #[test]
    fn do_icone_unico_a_um_por_fonte() {
        let mut config = empty();
        for (key, value) in [("outside.list", "0000000a 0000000b"), ("outside.0000000a", "weather\t1\tCampinas"), ("outside.0000000b", "snmp\t1\tRoteador"), ("tray.outside", "1"), ("tray.outside.style", "4"), ("tray.outside.color1", "255"), ("tray.outside.first", "outside:0000000a|Umidade"), ("tray.outside.second", "outside:0000000b|Uso")] {
            config.set(key, value);
        }
        migrate(&mut config);
        assert_eq!(["", ".style", ".color1", ".first", ".second"].map(|part| config.get(&format!("tray.outside.0000000a{part}"))), [Some("1"), Some("4"), Some("255"), Some("outside:0000000a|Umidade"), None]);
        assert_eq!((config.get("tray.outside.0000000b"), config.get("tray.outside"), config.names("tray.outside.").len()), (Some("1"), None, 5));
        let before = config.names("");
        migrate(&mut config);
        assert_eq!(config.names(""), before);
        set_popup(&mut config, "0000000b", false);
        forget_sources(&mut config, &["0000000a"]);
        assert!(config.names("tray.outside.0000000b").is_empty() && config.get("popup.outside.0000000b").is_none() && config.on("tray.outside.0000000a", false));
        assert_eq!(keyed(&config), ["tray.outside.0000000a.first".to_string(), crate::tray::SENSORS.to_string()]);
    }
}
