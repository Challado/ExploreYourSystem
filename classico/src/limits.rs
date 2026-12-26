//! Os limites dos sensores e a hora de avisar.
//!
//! Tudo em décimos da unidade que a pessoa escreve: 62,5 °C é 625. Um 486 pode
//! não ter ponto flutuante, e nenhum sensor daqui pede mais que isso.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::config::Config;
use crate::outside::Kind;
use crate::sensors::Reading;
use crate::text::*;

/// O que uma leitura conta.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Unit {
    PerMille,
    Kilobytes,
    Percent,
    Seconds,
    Celsius,
    Hours,
    Count,
    /// Bytes por segundo de um disco, e de uma placa de rede (em bits, se a pessoa quer).
    Rate,
    Traffic(bool),
    /// Miliwatts, milivolts, miliampères e miliwatts-hora.
    Power,
    Voltage,
    Current,
    Energy,
    Rpm,
    Megahertz,
    /// Décimos de milésimo de segundo.
    Wait,
    /// dBm: a força de um rádio, sempre negativa.
    Signal,
    /// De um sensor externo, em milésimos; pode ser negativo.
    Outside(Kind),
}

impl Unit {
    pub fn text(self, value: i64) -> String {
        if self == Unit::Signal {
            return format!("{value} dBm");
        }
        if let Unit::Outside(kind) = self {
            return kind.text(value);
        }
        let value = value.max(0) as u64;
        match self {
            Unit::PerMille => percent(value as u32),
            Unit::Kilobytes => size(value << 10),
            Unit::Seconds => duration(value),
            Unit::Rate => rate(value, false),
            Unit::Traffic(bits) => rate(value, bits),
            Unit::Power | Unit::Energy => format!("{} {}", tenths(value / 100), self.name()),
            Unit::Voltage => format!("{}{}{:03} V", value / 1000, region(0xE, ","), value % 1000),
            Unit::Current => format!("{}{}{:02} A", value / 1000, region(0xE, ","), value % 1000 / 10),
            Unit::Rpm if value == 0 => tr("Parada"),
            Unit::Wait => format!("{} ms", tenths(value)),
            _ => format!("{} {}", thousands(value), self.name()).trim().to_string(),
        }
    }

    /// A unidade em que se escreve o limite.
    pub fn name(self) -> &'static str {
        match self {
            Unit::PerMille | Unit::Percent => "%",
            Unit::Kilobytes => "MB",
            Unit::Seconds => "min",
            Unit::Celsius => "°C",
            Unit::Hours => "h",
            Unit::Count => "",
            Unit::Rate | Unit::Traffic(false) => "KB/s",
            Unit::Traffic(true) => "kbps",
            Unit::Power => "W",
            Unit::Voltage => "mV",
            Unit::Current => "mA",
            Unit::Energy => "Wh",
            Unit::Rpm => "RPM",
            Unit::Megahertz => "MHz",
            Unit::Wait => "ms",
            Unit::Signal => "dBm",
            Unit::Outside(kind) => kind.unit(),
        }
    }

    pub fn tenths(self, value: i64) -> i64 {
        match self {
            Unit::PerMille => value,
            Unit::Kilobytes => value * 10 / 1024,
            Unit::Seconds => value / 6,
            Unit::Rate | Unit::Traffic(false) => value * 10 / 1024,
            Unit::Traffic(true) => value * 8 / 100,
            Unit::Power | Unit::Energy => value / 100,
            Unit::Wait => value,
            Unit::Outside(Kind::Voltage | Kind::Current) => value * 10,
            Unit::Outside(_) => value / 100,
            _ => value * 10,
        }
    }
}

/// Um limite em vigor num sensor.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Limit {
    pub tenths: i64,
    /// Avisa quando fica abaixo, e não acima.
    pub below: bool,
    /// É da pessoa, e não o que serve para a maioria.
    pub own: bool,
}

impl Limit {
    pub fn passed(&self, now: i64) -> bool {
        if self.below { now <= self.tenths } else { now >= self.tenths }
    }

    pub fn value(&self, unit: Unit) -> String {
        format!("{} {}", number(self.tenths), unit.name()).trim().to_string()
    }

    /// "≥ 60 °C (seu)". As letras dos Windows de antes do 2000 não têm o "≥".
    pub fn text(&self, unit: Unit) -> String {
        let sign = match (crate::sys::windows().major >= 5, self.below) {
            (true, false) => "≥",
            (true, true) => "≤",
            (false, false) => ">=",
            (false, true) => "<=",
        };
        format!("{sign} {} ({})", self.value(unit), tr(if self.own { "seu" } else { "usual" }))
    }
}

/// A escolha da pessoa para um sensor. Sem nenhum dos dois, ele não avisa.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Rule {
    pub low: Option<i64>,
    pub high: Option<i64>,
}

/// Quando avisar que um disco esquentou, e a posição do de costume.
pub const DISK_LIMITS: [(&str, i64); 7] = [
    ("Não avisar", 0),
    ("A partir de 45 °C", 45),
    ("A partir de 50 °C", 50),
    ("A partir de 55 °C", 55),
    ("A partir de 60 °C", 60),
    ("A partir de 65 °C", 65),
    ("A partir de 70 °C", 70),
];
pub const USUAL: i32 = 4;

/// Onde fica gravada a escolha para o sensor `key`.
pub fn setting(key: &str) -> String {
    format!("limit.{}", key.replace(['=', '\r', '\n'], "-"))
}

pub fn rule(config: &Config, key: &str) -> Option<Rule> {
    let (low, high) = config.get(&setting(key))?.split_once(';')?;
    Some(Rule { low: low.parse().ok(), high: high.parse().ok() })
}

/// O tráfego passou a ser visto em bits, ou deixou de ser: os limites dele, escritos
/// na outra unidade, continuam valendo o mesmo.
pub fn convert_traffic(config: &mut Config, to_bits: bool) {
    let turn = |tenths: i64| if to_bits { (tenths * 1024 * 8 + 500) / 1000 } else { (tenths * 1000 + 4096) / 8192 };
    for name in config.names("limit.net") {
        if let Some(rule) = config.get(&name).and_then(|text| text.split_once(';')).map(|(low, high)| Rule { low: low.parse().ok().map(turn), high: high.parse().ok().map(turn) })
            && ["|Recebendo", "|Enviando"].iter().any(|end| name.ends_with(end))
        {
            config.set(&name, write(rule));
        }
    }
    for (source, item) in crate::outside::load(config).iter().flat_map(|source| source.items.iter().map(move |item| (source, item))).filter(|(_, item)| item.kind == Kind::Traffic) {
        let key = source.key(item);
        if let Some(rule) = rule(config, &key) {
            config.set(&setting(&key), write(Rule { low: rule.low.map(turn), high: rule.high.map(turn) }));
        }
    }
}

pub fn write(rule: Rule) -> String {
    let part = |value: Option<i64>| value.map_or(String::new(), |v| v.to_string());
    format!("{};{}", part(rule.low), part(rule.high))
}

pub fn disk_choice(config: &Config) -> usize {
    (config.number("alert.disk", USUAL).max(0) as usize).min(DISK_LIMITS.len() - 1)
}

/// Os limites que valem para uma leitura: os da pessoa ou, sem eles, os das
/// Opções.
pub fn in_force(config: &Config, reading: &Reading) -> Vec<Limit> {
    if !reading.measurable() {
        return Vec::new();
    }
    if let Some(rule) = rule(config, &reading.key) {
        let limit = |value: Option<i64>, below| value.map(|tenths| Limit { tenths, below, own: true });
        return limit(rule.high, false).into_iter().chain(limit(rule.low, true)).collect();
    }
    let choice = disk_choice(config);
    if reading.disk_heat && choice > 0 {
        return Vec::from([Limit { tenths: DISK_LIMITS[choice].1 * 10, below: false, own: choice != USUAL as usize }]);
    }
    Vec::new()
}

// --- Números escritos pela pessoa ---------------------------------------------------------------------

/// Um valor em décimos, sem a casa decimal quando ela é zero.
pub fn number(value: i64) -> String {
    if value < 0 {
        return format!("-{}", number(-value));
    }
    let value = value as u64;
    if value % 10 == 0 { thousands(value / 10) } else { tenths(value) }
}

/// O que a pessoa escreveu, em décimos.
pub fn parse(text: &str) -> Option<i64> {
    parse_as(text, &region(0xE, ","), &region(0xF, "."))
}

/// Na unidade do sensor: só o sinal de um rádio e o que vem de fora ficam abaixo de zero.
pub fn parse_in(text: &str, unit: Unit) -> Option<i64> {
    match text.trim().strip_prefix(['-', '−']) {
        Some(rest) if matches!(unit, Unit::Signal | Unit::Outside(_)) => parse(rest).map(|value| -value),
        _ => parse(text),
    }
}

/// `decimal` e `thousand` são os sinais da região. Quem escreve com o outro
/// também é entendido, se não houver dúvida.
fn parse_as(text: &str, decimal: &str, thousand: &str) -> Option<i64> {
    // Espaço e apóstrofo só podem estar separando milhares.
    let text = &text.replace([' ', '\u{a0}', '\''], "");
    let digits = |text: &str| (!text.is_empty() && text.len() <= 9 && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse::<i64>().ok()).flatten();
    // Grupos de três depois do sinal: é separador de milhar.
    let grouped = |text: &str| {
        let mut parts = text.split(thousand);
        let first = parts.next().unwrap_or("");
        thousand.len() == 1 && (1..=3).contains(&first.len()) && text.contains(thousand) && parts.all(|part| part.len() == 3)
    };
    let (whole, part) = match text.split_once(decimal) {
        Some((whole, part)) => (whole.to_string(), part),
        None if grouped(text) => (text.to_string(), "0"),
        None => match text.split_once(['.', ',']) {
            Some((whole, part)) => (whole.to_string(), part),
            None => (text.to_string(), "0"),
        },
    };
    let whole = if grouped(&whole) { whole.replace(thousand, "") } else { whole };
    digits(part)?;
    // Só um décimo: o resto é cortado.
    Some(digits(&whole)? * 10 + digits(&part[..1])?)
}

// --- A hora de avisar --------------------------------------------------------------------------------

struct Heat {
    key: String,
    below: bool,
    /// Desde quando está no limite ou além dele.
    since: Option<u32>,
    /// Já se avisou desta vez.
    told: bool,
    told_at: Option<u32>,
}

#[derive(Default)]
pub struct Guard {
    heats: Vec<Heat>,
}

/// Quanto precisa durar, e quanto se espera para repetir, em milésimos de segundo.
const LASTS: u32 = 10_000;
const REST: u32 = 30 * 60_000;

impl Guard {
    pub const fn new() -> Self {
        Self { heats: Vec::new() }
    }

    /// Só se durar dez segundos; de novo, só depois de voltar com folga (cinco
    /// graus, ou 5 % do limite), e no máximo uma vez a cada meia hora.
    pub fn crossed(&mut self, key: &str, limit: Limit, unit: Unit, value: i64, now: u32) -> bool {
        let at = self.heats.iter().position(|h| h.key == key && h.below == limit.below).unwrap_or_else(|| {
            self.heats.push(Heat { key: key.to_string(), below: limit.below, since: None, told: false, told_at: None });
            self.heats.len() - 1
        });
        let heat = &mut self.heats[at];
        let value = unit.tenths(value);
        if !limit.passed(value) {
            heat.since = None;
            let wide = matches!(unit, Unit::Celsius | Unit::Percent | Unit::PerMille) || matches!(unit, Unit::Outside(kind) if kind.percent() || kind == Kind::Temperature);
            let slack = if wide { 50 } else { limit.tenths.abs() / 20 };
            if (value - limit.tenths).abs() >= slack {
                heat.told = false;
            }
            return false;
        }
        let since = *heat.since.get_or_insert(now);
        let rested = heat.told_at.is_none_or(|at| now.wrapping_sub(at) >= REST);
        if heat.told || !rested || now.wrapping_sub(since) < LASTS {
            return false;
        }
        (heat.told, heat.told_at) = (true, Some(now));
        true
    }

    /// Faz de conta que passaram `ms`.
    #[cfg(test)]
    pub fn hurry(&mut self, ms: u32) {
        self.heats.iter_mut().for_each(|heat| heat.since = heat.since.map(|since| since.wrapping_sub(ms)));
    }

    /// A pessoa mudou o limite deste sensor: vale de novo, desde agora.
    pub fn forget(&mut self, key: &str) {
        self.heats.retain(|heat| heat.key != key);
    }
}

/// Um aviso para a tela e para o Histórico.
#[derive(Clone, PartialEq, Debug)]
pub struct Alert {
    pub title: &'static str,
    /// Já traduzido.
    pub text: String,
    /// A página a que um clique leva, e a linha dela.
    pub page: usize,
    pub key: String,
}

impl Alert {
    pub fn new(reading: &Reading, limit: Limit) -> Self {
        let title = match (reading.disk_heat, limit.below) {
            (true, false) => "Disco quente",
            (_, false) => "Sensor acima do limite",
            (_, true) => "Sensor abaixo do limite",
        };
        let what = if reading.disk_heat { reading.device.clone() } else { format!("{}, {}", reading.device, reading.label) };
        let limit = fill("limite {0}", &[&limit.value(reading.unit)]);
        Self { title, text: format!("{what}: {} ({limit})", reading.now()), page: crate::pages::SENSORS, key: reading.key.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn um_sinal_abaixo_de_zero() {
        assert_eq!((parse_in("-75", Unit::Signal), parse_in("-75", Unit::Celsius), number(-750), Unit::Signal.text(-60), Unit::Signal.tenths(-60)), (Some(-750), None, "-75".to_string(), "-60 dBm".to_string(), -600));
        let limit = Limit { tenths: -750, below: true, own: true };
        assert!(limit.passed(Unit::Signal.tenths(-80)) && !limit.passed(Unit::Signal.tenths(-60)));
    }

    #[test]
    fn numeros_da_pessoa() {
        let br = |text| parse_as(text, ",", ".");
        assert_eq!([br("75"), br("62,5"), br("62.5"), br("1.500"), br("1.500,25"), br(" 8 ")], [Some(750), Some(625), Some(625), Some(15000), Some(15002), Some(80)]);
        assert_eq!([br(""), br("abc"), br("6a"), br("-5"), br("1,"), br("1,2,3"), br("99999999999")], [None; 7]);
        let us = |text| parse_as(text, ".", ",");
        assert_eq!([us("62.5"), us("62,5"), us("1,500"), us("1,500.5")], [Some(625), Some(625), Some(15000), Some(15005)]);
        assert_eq!([parse_as("1 500", ",", "\u{a0}"), parse_as("1'500.5", ".", "'")], [Some(15000), Some(15005)]);
    }

    #[test]
    fn regra_gravada_e_lida() {
        let mut config = Config::load(Some("Z:\\nao\\existe.ini".to_string()));
        assert_eq!(rule(&config, "d=1|x"), None);
        for wanted in [Rule { low: Some(10), high: Some(625) }, Rule { low: None, high: Some(900) }, Rule::default()] {
            config.set(&setting("d=1|x"), write(wanted));
            assert_eq!(rule(&config, "d=1|x"), Some(wanted));
        }
        config.remove(&setting("d=1|x"));
        assert_eq!(rule(&config, "d=1|x"), None);
    }

    #[test]
    fn unidades() {
        assert_eq!([Unit::PerMille.tenths(905), Unit::Kilobytes.tenths(2048), Unit::Seconds.tenths(600), Unit::Celsius.tenths(38)], [905, 20, 100, 380]);
        assert!(Limit { tenths: 625, below: false, own: true }.passed(630));
        assert!(!Limit { tenths: 625, below: false, own: true }.passed(620));
        assert!(Limit { tenths: 200, below: true, own: true }.passed(200));
    }

    #[test]
    fn avisa_uma_vez_e_so_se_durar() {
        let mut guard = Guard::new();
        let limit = Limit { tenths: 600, below: false, own: false };
        let mut at = |value, second: u32| guard.crossed("d", limit, Unit::Celsius, value, (second * 1000).wrapping_sub(5000));
        assert!(!at(65, 0) && !at(65, 9));
        assert!(at(65, 10));
        assert!(!at(66, 20));
        // Voltou, mas sem folga: é a mesma vez.
        assert!(!at(58, 30) && !at(61, 40) && !at(61, 2000));
        // Com folga, e passada a meia hora.
        assert!(!at(50, 2010) && !at(61, 2020) && at(61, 2031));
        // Com folga, mas cedo demais; quando dá a hora, avisa.
        assert!(!at(50, 2040) && !at(61, 2050) && !at(61, 2100) && at(61, 3831));
    }

    #[test]
    fn mudar_o_limite_recomeca() {
        let mut guard = Guard::new();
        let limit = Limit { tenths: 200, below: true, own: true };
        assert!(!guard.crossed("b", limit, Unit::Percent, 15, 0) && guard.crossed("b", limit, Unit::Percent, 15, 10_000));
        guard.forget("b");
        assert!(!guard.crossed("b", limit, Unit::Percent, 15, 11_000) && guard.crossed("b", limit, Unit::Percent, 15, 21_000));
    }
}
