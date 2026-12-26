//! O tempo lá fora: agora e a previsão de três dias, na cidade que a pessoa escolher, por serviços
//! gratuitos e sem cadastro que ainda respondem sem cifra. Vai para eles só a posição do lugar
//! (arredondada, a do bairro), e só se a pessoa criar um sensor de clima.
//!
//! Cada serviço responde do seu jeito; aqui todos viram os mesmos dados, para que um possa cobrir
//! o outro. O que um serviço não informa não aparece como se informasse.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{Found, Kind, Raw, Source, Trouble, found, say, web, wire};
use crate::json;

/// Um serviço: o nome, o que se diz dele, e como se pergunta.
pub struct Service {
    pub name: &'static str,
    pub note: &'static str,
    read: fn(&str, &str, bool) -> Result<Vec<Found>, Trouble>,
}

/// Na ordem em que o automático os tenta. A posição é o que se grava, mais 1: os novos, no fim.
pub const SERVICES: [Service; 3] = [
    Service { name: "Open-Meteo", note: "dados de Open-Meteo.com, de licença CC BY 4.0, gratuitos para uso não comercial", read: open_meteo },
    Service { name: "wttr.in", note: "dados de wttr.in", read: wttr },
    Service { name: "7Timer!", note: "dados de 7timer.info, do modelo americano GFS: só previsão, sem medição", read: seven_timer },
];
pub const AUTOMATIC: &str = "Automático: o primeiro que responder";

const DAYS: [&str; 3] = ["hoje", "amanhã", "depois de amanhã"];

/// O dado, o nome dele, o tipo e se vem marcado num sensor de clima novo.
const NOW: [(&str, &'static str, Kind, bool); 14] = [
    ("now:temp", "Temperatura", Kind::Temperature, true),
    ("now:feels", "Sensação térmica", Kind::Temperature, true),
    ("now:sky", "Céu", Kind::State, true),
    ("now:humidity", "Umidade do ar", Kind::Humidity, true),
    ("now:dew", "Ponto de orvalho", Kind::Temperature, false),
    ("now:rain", "Chuva agora", Kind::Rain, true),
    ("now:clouds", "Nuvens", Kind::Share, false),
    ("now:pressure", "Pressão do ar", Kind::Pressure, true),
    ("now:wind", "Vento", Kind::Wind, true),
    ("now:gust", "Rajadas", Kind::Wind, false),
    ("now:from", "Direção do vento", Kind::Angle, false),
    ("now:sight", "Visibilidade", Kind::Distance, false),
    ("now:uv", "Índice ultravioleta", Kind::Plain, true),
    ("now:day", "Dia lá fora", Kind::Switch, false),
];
const AIR: [(&str, &str, Kind, bool); 6] = [
    ("air:index", "Qualidade do ar (índice americano)", Kind::Plain, true),
    ("air:fine", "Partículas finas (PM2,5)", Kind::Dust, false),
    ("air:coarse", "Partículas (PM10)", Kind::Dust, false),
    ("air:ozone", "Ozônio", Kind::Dust, false),
    ("air:nitrogen", "Dióxido de nitrogênio", Kind::Dust, false),
    ("air:sulfur", "Dióxido de enxofre", Kind::Dust, false),
];
/// De cada dia: o lugar é "day0:max" (hoje), "day1:max"… e o nome recebe o dia.
const DAILY: [(&str, &str, Kind, [bool; 3]); 9] = [
    ("max", "Máxima de {0}", Kind::Temperature, [true, true, false]),
    ("min", "Mínima de {0}", Kind::Temperature, [true, true, false]),
    ("sky", "Céu de {0}", Kind::State, [false, true, false]),
    ("chance", "Chance de chuva de {0}", Kind::Share, [true, true, false]),
    ("rain", "Chuva de {0}", Kind::Rain, [false, false, false]),
    ("wind", "Vento máximo de {0}", Kind::Wind, [false, false, false]),
    ("uv", "Índice ultravioleta máximo de {0}", Kind::Plain, [false, false, false]),
    ("sunrise", "Nascer do sol de {0}", Kind::State, [true, false, false]),
    ("sunset", "Pôr do sol de {0}", Kind::State, [true, false, false]),
];

/// Um dado pelo lugar dele, com o nome que tem em todos os serviços.
fn one(place: &str, raw: Raw) -> Option<Found> {
    if let Some((_, name, kind, _)) = NOW.iter().chain(&AIR).find(|(known, ..)| *known == place) {
        return Some(found(place, *name, *kind, raw));
    }
    let (day, what) = place.strip_prefix("day")?.split_once(':')?;
    let (_, name, kind, _) = DAILY.iter().find(|(known, ..)| *known == what)?;
    Some(found(place, format!("{name}|{}", DAYS.get(day.parse::<usize>().ok()?)?), *kind, raw))
}

/// Vem marcado num sensor novo?
pub fn usual(place: &str) -> bool {
    if let Some((.., usual)) = NOW.iter().chain(&AIR).find(|(known, ..)| *known == place) {
        return *usual;
    }
    let parts = place.strip_prefix("day").and_then(|rest| rest.split_once(':'));
    parts.is_some_and(|(day, what)| DAILY.iter().any(|(known, .., usual)| *known == what && day.parse::<usize>().ok().and_then(|day| usual.get(day)).copied() == Some(true)))
}

// --- O céu ----------------------------------------------------------------------------------------

/// Os estados do céu pelos números da Organização Meteorológica Mundial, que é como quase todos os
/// serviços o dizem.
const SKIES: [(u8, &str, Sky); 28] = [
    (0, "Céu limpo", Sky::Clear),
    (1, "Quase limpo", Sky::Partly),
    (2, "Parcialmente nublado", Sky::Partly),
    (3, "Nublado", Sky::Cloudy),
    (45, "Nevoeiro", Sky::Fog),
    (48, "Nevoeiro com geada", Sky::Fog),
    (51, "Garoa fraca", Sky::Rain),
    (53, "Garoa", Sky::Rain),
    (55, "Garoa forte", Sky::Rain),
    (56, "Garoa congelante fraca", Sky::Rain),
    (57, "Garoa congelante", Sky::Rain),
    (61, "Chuva fraca", Sky::Rain),
    (63, "Chuva", Sky::Rain),
    (65, "Chuva forte", Sky::Rain),
    (66, "Chuva congelante fraca", Sky::Rain),
    (67, "Chuva congelante", Sky::Rain),
    (71, "Neve fraca", Sky::Snow),
    (73, "Neve", Sky::Snow),
    (75, "Neve forte", Sky::Snow),
    (77, "Neve em grãos", Sky::Snow),
    (80, "Pancadas de chuva fracas", Sky::Rain),
    (81, "Pancadas de chuva", Sky::Rain),
    (82, "Pancadas de chuva fortes", Sky::Rain),
    (85, "Pancadas de neve", Sky::Snow),
    (86, "Pancadas de neve fortes", Sky::Snow),
    (95, "Trovoada", Sky::Storm),
    (96, "Trovoada com granizo", Sky::Storm),
    (99, "Trovoada com granizo forte", Sky::Storm),
];

/// O que se desenha no ícone da bandeja.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Sky {
    Clear,
    Partly,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
}

fn sky_name(code: u8) -> Option<Raw> {
    SKIES.iter().find(|(known, ..)| *known == code).map(|(_, name, _)| Raw::Text(name.to_string()))
}

pub fn sky_of(name: &str) -> Option<(&'static str, Sky)> {
    SKIES.iter().find(|(_, known, _)| *known == name).map(|(_, name, sky)| (*name, *sky))
}

/// Os números do World Weather Online, que o wttr.in usa, nos da OMM.
fn from_wwo(code: u32) -> Option<u8> {
    Some(match code {
        113 => 0,
        116 => 2,
        119 | 122 => 3,
        143 | 248 => 45,
        260 => 48,
        263 | 266 => 51,
        185 | 281 => 56,
        284 => 57,
        293 | 296 => 61,
        299 | 302 => 63,
        305 | 308 => 65,
        182 | 311 | 317 => 66,
        314 | 320 => 67,
        227 | 323 | 326 => 71,
        329 | 332 => 73,
        230 | 335 | 338 => 75,
        350 | 374 | 377 => 77,
        176 | 353 => 80,
        356 => 81,
        359 => 82,
        179 | 362 | 368 => 85,
        365 | 371 => 86,
        200 | 386 | 389 | 392 | 395 => 95,
        _ => return None,
    })
}


// --- Cada serviço ----------------------------------------------------------------------------------

/// Um número em milésimos, venha ele entre aspas ou não.
fn numeric(json: &str, path: &[&str]) -> Option<i64> {
    value(json::at(json, path)?)
}

fn value(text: &str) -> Option<i64> {
    if let Some(Raw::Number(value)) = web::leaf(text) { Some(value) } else { None }
}

/// "2026-12-26T08:17" fica "08:17".
fn hour(text: &str) -> Option<Raw> {
    let time = text.split('T').nth(1)?.get(..5)?;
    (time.as_bytes()[2] == b':').then(|| Raw::Text(time.to_string()))
}

const STRANGE: &str = "o serviço respondeu de um jeito inesperado";

const CURRENT: [(&str, &str); 12] = [
    ("now:temp", "temperature_2m"),
    ("now:feels", "apparent_temperature"),
    ("now:humidity", "relative_humidity_2m"),
    ("now:dew", "dew_point_2m"),
    ("now:rain", "precipitation"),
    ("now:clouds", "cloud_cover"),
    ("now:pressure", "pressure_msl"),
    ("now:wind", "wind_speed_10m"),
    ("now:gust", "wind_gusts_10m"),
    ("now:from", "wind_direction_10m"),
    ("now:sight", "visibility"),
    ("now:uv", "uv_index"),
];
const DAY: [(&str, &str); 6] = [("max", "temperature_2m_max"), ("min", "temperature_2m_min"), ("chance", "precipitation_probability_max"), ("rain", "precipitation_sum"), ("wind", "wind_speed_10m_max"), ("uv", "uv_index_max")];

fn open_meteo(latitude: &str, longitude: &str, air: bool) -> Result<Vec<Found>, Trouble> {
    const POLLUTION: [(&str, &str); 6] = [("air:index", "us_aqi"), ("air:fine", "pm2_5"), ("air:coarse", "pm10"), ("air:ozone", "ozone"), ("air:nitrogen", "nitrogen_dioxide"), ("air:sulfur", "sulphur_dioxide")];
    let names = |list: &[(&str, &str)]| list.iter().map(|(_, name)| *name).collect::<Vec<_>>().join(",");
    let url = format!(
        "http://api.open-meteo.com/v1/forecast?latitude={latitude}&longitude={longitude}&timezone=auto&forecast_days=3&current={},weather_code,is_day&daily={},weather_code,sunrise,sunset",
        names(&CURRENT),
        names(&DAY)
    );
    let mut out = parse_open_meteo(&wire::fetch(&url, None)?)?;
    if air {
        let url = format!("http://air-quality-api.open-meteo.com/v1/air-quality?latitude={latitude}&longitude={longitude}&timezone=auto&current={}", names(&POLLUTION));
        // O ar vem de outro lugar: sem ele, o tempo segue valendo.
        if let Ok(text) = wire::fetch(&url, None) {
            out.extend(POLLUTION.iter().filter_map(|(place, name)| one(place, Raw::Number(numeric(&text, &["current", name])?))));
        }
    }
    Ok(out)
}

fn parse_open_meteo(text: &str) -> Result<Vec<Found>, Trouble> {
    let mut out: Vec<Found> = CURRENT.iter().filter_map(|(place, name)| one(place, Raw::Number(numeric(text, &["current", name])?))).collect();
    if out.is_empty() {
        return Err(say(STRANGE));
    }
    let code = |code: Option<i64>| code.filter(|code| (0..100_000).contains(code)).and_then(|code| sky_name((code / 1000) as u8));
    out.extend(code(numeric(text, &["current", "weather_code"])).and_then(|sky| one("now:sky", sky)));
    out.extend(numeric(text, &["current", "is_day"]).and_then(|day| one("now:day", Raw::Switch(day == 1000))));
    for index in 0..DAYS.len() {
        let of = |name: &str| json::items(json::at(text, &["daily", name])?).get(index).copied();
        for (what, name) in DAY {
            out.extend(of(name).and_then(value).and_then(|value| one(&format!("day{index}:{what}"), Raw::Number(value))));
        }
        out.extend(code(of("weather_code").and_then(value)).and_then(|sky| one(&format!("day{index}:sky"), sky)));
        for what in ["sunrise", "sunset"] {
            out.extend(of(what).and_then(json::string).and_then(|text| hour(&text)).and_then(|raw| one(&format!("day{index}:{what}"), raw)));
        }
    }
    Ok(out)
}

fn wttr(latitude: &str, longitude: &str, _air: bool) -> Result<Vec<Found>, Trouble> {
    parse_wttr(&wire::fetch(&format!("http://wttr.in/{latitude},{longitude}?format=j1"), None)?)
}

/// "08:17 AM" em 24 horas.
fn twelve(text: &str) -> Option<Raw> {
    let (time, half) = text.trim().split_once(' ')?;
    let (hour, minute) = time.split_once(':')?;
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    let hour = hour % 12 + if half.eq_ignore_ascii_case("PM") { 12 } else { 0 };
    (hour < 24 && minute < 60).then(|| Raw::Text(format!("{hour:02}:{minute:02}")))
}

fn parse_wttr(text: &str) -> Result<Vec<Found>, Trouble> {
    let now = json::at(text, &["current_condition"]).and_then(|list| json::items(list).first().copied()).ok_or(say(STRANGE))?;
    const CURRENT: [(&str, &str, i64); 10] = [
        ("now:temp", "temp_C", 1),
        ("now:feels", "FeelsLikeC", 1),
        ("now:humidity", "humidity", 1),
        ("now:rain", "precipMM", 1),
        ("now:clouds", "cloudcover", 1),
        ("now:pressure", "pressure", 1),
        ("now:wind", "windspeedKmph", 1),
        ("now:from", "winddirDegree", 1),
        ("now:sight", "visibility", 1000),
        ("now:uv", "uvIndex", 1),
    ];
    let mut out: Vec<Found> = CURRENT.iter().filter_map(|(place, name, scale)| one(place, Raw::Number(numeric(now, &[name])?.saturating_mul(*scale)))).collect();
    if out.is_empty() {
        return Err(say(STRANGE));
    }
    let sky = |json: &str| numeric(json, &["weatherCode"]).and_then(|code| from_wwo((code / 1000) as u32)).and_then(sky_name);
    out.extend(sky(now).and_then(|sky| one("now:sky", sky)));
    for (index, day) in json::at(text, &["weather"]).map(json::items).unwrap_or_default().into_iter().take(DAYS.len()).enumerate() {
        let hourly = json::at(day, &["hourly"]).map(json::items).unwrap_or_default();
        let every = |name: &str| hourly.iter().filter_map(|hour| numeric(hour, &[name])).collect::<Vec<_>>();
        let most = |name: &str| every(name).into_iter().max();
        let rain = every("precipMM");
        let own = |name: &str| numeric(day, &[name]);
        for (what, value) in [("max", own("maxtempC")), ("min", own("mintempC")), ("chance", most("chanceofrain")), ("rain", (!rain.is_empty()).then(|| rain.iter().sum())), ("wind", most("windspeedKmph")), ("uv", own("uvIndex"))] {
            out.extend(value.and_then(|value| one(&format!("day{index}:{what}"), Raw::Number(value))));
        }
        // O céu do dia é o do meio-dia.
        out.extend(hourly.get(hourly.len() / 2).and_then(|hour| sky(hour)).and_then(|sky| one(&format!("day{index}:sky"), sky)));
        let sun = json::at(day, &["astronomy"]).and_then(|list| json::items(list).first().copied()).unwrap_or("");
        for what in ["sunrise", "sunset"] {
            out.extend(twelve(&json::text(sun, &[what])).and_then(|raw| one(&format!("day{index}:{what}"), raw)));
        }
    }
    Ok(out)
}

fn seven_timer(latitude: &str, longitude: &str, _air: bool) -> Result<Vec<Found>, Trouble> {
    let url = |product: &str| format!("http://www.7timer.info/bin/api.pl?lon={longitude}&lat={latitude}&product={product}&output=json");
    let now = wire::fetch(&url("civil"), None)?;
    let days = wire::fetch(&url("civillight"), None).unwrap_or_default();
    parse_seven_timer(&now, &days, crate::text::present() / 10_000_000)
}

/// O instante de "2026122606" (hora de Greenwich), em segundos, como o Windows conta: desde 1601.
fn instant(text: &str) -> Option<u64> {
    let part = |from: usize, to: usize| text.get(from..to)?.parse::<i32>().ok();
    let (year, month, day, hour) = (part(0, 4)?, part(4, 6)?, part(6, 8)?, part(8, 10)?);
    // Dias desde 1970 pelo calendário, com o ano começando em março.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1 - 719_468;
    let seconds = u32::try_from(days).ok()?.checked_mul(86400)?.checked_add(hour as u32 * 3600)?;
    Some(crate::text::since_1970(seconds) / 10_000_000)
}

fn parse_seven_timer(now: &str, days: &str, clock: u64) -> Result<Vec<Found>, Trouble> {
    let sky = |json: &str| {
        let name = json::text(json, &["weather"]);
        let name = name.trim_end_matches("night").trim_end_matches("day");
        let code = match name {
            "clear" => 0,
            "pcloudy" => 2,
            "mcloudy" | "cloudy" => 3,
            "humid" => 45,
            "lightrain" => 61,
            "oshower" | "ishower" => 80,
            "rain" => 63,
            "lightsnow" => 71,
            "snow" => 73,
            "rainsnow" => 66,
            "ts" | "tsrain" => 95,
            _ => return None,
        };
        sky_name(code)
    };
    let start = instant(&json::text(now, &["init"])).ok_or(say(STRANGE))?;
    // Uma previsão a cada três horas: vale a mais perto de agora.
    let list = json::at(now, &["dataseries"]).map(json::items).unwrap_or_default();
    let near = list.into_iter().filter_map(|row| Some((row, (start + numeric(row, &["timepoint"])?.max(0) as u64 / 1000 * 3600).abs_diff(clock)))).min_by_key(|(_, away)| *away);
    let row = near.filter(|(_, away)| *away <= 6 * 3600).map(|(row, _)| row).ok_or(say(STRANGE))?;
    // −9999 é o "não sei" deles.
    let known = |json: &str, path: &[&str]| numeric(json, path).filter(|value| *value > -999_000);
    let mut out: Vec<Found> = [("now:temp", known(row, &["temp2m"])), ("now:humidity", known(row, &["rh2m"]))].into_iter().filter_map(|(place, value)| one(place, Raw::Number(value?))).collect();
    out.extend(sky(row).and_then(|sky| one("now:sky", sky)));
    const POINTS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let from = json::text(row, &["wind10m", "direction"]);
    out.extend(POINTS.iter().position(|point| *point == from).and_then(|at| one("now:from", Raw::Number(at as i64 * 45_000))));
    for (index, day) in json::at(days, &["dataseries"]).map(json::items).unwrap_or_default().into_iter().take(DAYS.len()).enumerate() {
        for what in ["max", "min"] {
            out.extend(known(day, &["temp2m", what]).and_then(|value| one(&format!("day{index}:{what}"), Raw::Number(value))));
        }
        out.extend(sky(day).and_then(|sky| one(&format!("day{index}:sky"), sky)));
    }
    if out.is_empty() { Err(say(STRANGE)) } else { Ok(out) }
}

// --- O lugar -----------------------------------------------------------------------------------------

/// As cidades com este nome: como mostrar cada uma e a posição dela ("-23.55;-46.64"). `language`:
/// o do programa, que não se pergunta fora da linha de execução da janela.
pub fn cities(name: &str, language: &str) -> Result<Vec<(String, String)>, Trouble> {
    // Os idiomas em que o serviço sabe os nomes; nos outros, o nome local.
    const KNOWN: [&str; 9] = ["en", "de", "fr", "es", "it", "pt", "ru", "tr", "hi"];
    let language = KNOWN.into_iter().find(|known| language.starts_with(known)).unwrap_or("en");
    Ok(parse_cities(&wire::fetch(&format!("http://geocoding-api.open-meteo.com/v1/search?name={}&count=20&language={language}&format=json", wire::escape(name.trim())), None)?))
}

fn parse_cities(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for city in json::at(text, &["results"]).map(json::items).unwrap_or_default() {
        let (Some(latitude), Some(longitude)) = (numeric(city, &["latitude"]), numeric(city, &["longitude"])) else { continue };
        let mut names: Vec<String> = Vec::new();
        for part in ["name", "admin1", "country"].map(|part| super::clean(&json::text(city, &[part]))) {
            if !part.is_empty() && !names.contains(&part) {
                names.push(part);
            }
        }
        if names.is_empty() {
            continue;
        }
        let mut name = names.join(", ");
        if out.iter().any(|(known, _)| *known == name) {
            name = format!("{name} ({}; {})", hundredths(latitude), hundredths(longitude));
        }
        out.push((name, format!("{};{}", hundredths(latitude), hundredths(longitude))));
    }
    out
}

/// Uma coordenada como é gravada e enviada: duas casas, perto de um quilômetro.
fn hundredths(milli: i64) -> String {
    let value = (milli.unsigned_abs() + 5) / 10;
    format!("{}{}.{:02}", if milli < 0 && value > 0 { "-" } else { "" }, value / 100, value % 100)
}

fn parse_position(text: &str) -> Option<(i64, i64)> {
    let (latitude, longitude) = text.split_once(';')?;
    let (latitude, longitude) = (super::milli(latitude.trim())?, super::milli(longitude.trim())?);
    (latitude.abs() <= 90_000 && longitude.abs() <= 180_000).then_some((latitude, longitude))
}

/// O tempo no lugar do sensor. Devolve também qual serviço respondeu.
pub fn read(source: &Source, wanted: &[&str]) -> Result<(Vec<Found>, usize), Trouble> {
    let (latitude, longitude) = parse_position(&source.place).ok_or(say("falta escolher o lugar"))?;
    let (latitude, longitude) = (hundredths(latitude), hundredths(longitude));
    let air = wanted.is_empty() || wanted.iter().any(|place| place.starts_with("air:"));
    let ask = |index: usize| (SERVICES[index].read)(&latitude, &longitude, air).map(|list| (list, index));
    match (source.mode as usize).checked_sub(1).filter(|index| *index < SERVICES.len()) {
        Some(index) => ask(index),
        None => {
            let mut trouble = None;
            for index in 0..SERVICES.len() {
                match ask(index) {
                    Ok(answer) => return Ok(answer),
                    // O motivo que se mostra é o do primeiro.
                    Err(error) => trouble = trouble.or(Some(error)),
                }
            }
            Err(trouble.unwrap_or(say(STRANGE)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of<'a>(list: &'a [Found], place: &str) -> Option<(&'a str, Raw)> {
        list.iter().find(|found| found.place == place).map(|found| (found.name.as_str(), found.raw.clone()))
    }

    fn number(list: &[Found], place: &str) -> Option<i64> {
        of(list, place).and_then(|(.., raw)| if let Raw::Number(value) = raw { Some(value) } else { None })
    }

    #[test]
    fn o_primeiro_servico() {
        let text = r#"{"utc_offset_seconds":3600,"current_units":{"temperature_2m":"°C"},"current":{"time":"2026-12-26T14:30","temperature_2m":10.3,"visibility":24140.0,"weather_code":61,"is_day":0,"uv_index":null},
            "daily":{"time":["2026-12-26","2026-12-27"],"temperature_2m_max":[11.2,-7.5],"weather_code":[3,999],"sunrise":["2026-12-26T08:17","x"],"precipitation_probability_max":[54,null]}}"#;
        let list = parse_open_meteo(text).unwrap();
        assert_eq!((number(&list, "now:temp"), number(&list, "now:sight"), number(&list, "day0:chance")), (Some(10_300), Some(24_140_000), Some(54_000)));
        assert_eq!(of(&list, "now:sky").unwrap().1, Raw::Text("Chuva fraca".into()));
        assert_eq!(of(&list, "now:day").unwrap().1, Raw::Switch(false));
        assert_eq!(of(&list, "day1:max"), Some(("Máxima de {0}|amanhã", Raw::Number(-7500))));
        assert_eq!(of(&list, "day0:sunrise"), Some(("Nascer do sol de {0}|hoje", Raw::Text("08:17".into()))));
        assert_eq!((of(&list, "now:uv"), of(&list, "day1:sky"), of(&list, "day1:sunrise"), of(&list, "day1:chance")), (None, None, None, None), "o que não veio não aparece");
        assert!(parse_open_meteo(r#"{"error":true}"#).is_err());
        assert!(usual("now:temp") && usual("day1:max") && !usual("day2:max") && !usual("air:fine") && !usual("day9:max"));
    }

    #[test]
    fn os_outros_servicos() {
        let text = r#"{"current_condition":[{"FeelsLikeC":"8","temp_C":"9","visibility":"2","weatherCode":"143"}],
            "weather":[{"astronomy":[{"sunrise":"08:17 AM","sunset":"12:05 PM"}],"maxtempC":"11","hourly":[{"chanceofrain":"54","precipMM":"0.2","weatherCode":"113"},{"chanceofrain":"80","precipMM":"0.3","weatherCode":"296"}]}]}"#;
        let list = parse_wttr(text).unwrap();
        assert_eq!((number(&list, "now:sight"), number(&list, "day0:chance"), number(&list, "day0:rain")), (Some(2_000_000), Some(80_000), Some(500)));
        let word = |list: &[Found], place: &str| of(list, place).and_then(|(.., raw)| if let Raw::Text(text) = raw { Some(text) } else { None }).unwrap_or_default();
        assert_eq!([word(&list, "now:sky"), word(&list, "day0:sky"), word(&list, "day0:sunrise"), word(&list, "day0:sunset")], ["Nevoeiro", "Chuva fraca", "08:17", "12:05"]);

        let clock = instant("2026122606").unwrap();
        assert_eq!((clock, instant("x")), (1_798_264_800 + 11_644_473_600, None));
        let now = r#"{"init":"2026122606","dataseries":[{"timepoint":3,"temp2m":7,"rh2m":"98%","wind10m":{"direction":"SW","speed":2},"weather":"cloudyday"},{"timepoint":9,"temp2m":-9999,"rh2m":"95%","weather":"tsrainnight"}]}"#;
        let days = r#"{"dataseries":[{"date":20261226,"weather":"lightrain","temp2m":{"max":9,"min":4}}]}"#;
        let list = parse_seven_timer(now, days, clock + 4 * 3600).unwrap();
        assert_eq!((number(&list, "now:temp"), number(&list, "now:humidity"), number(&list, "now:from"), number(&list, "day0:min")), (Some(7000), Some(98_000), Some(225_000), Some(4000)));
        assert_eq!([word(&list, "now:sky"), word(&list, "day0:sky")], ["Nublado", "Chuva fraca"]);
        let list = parse_seven_timer(now, "", clock + 9 * 3600).unwrap();
        assert_eq!((of(&list, "now:temp"), word(&list, "now:sky").as_str()), (None, "Trovoada"));
        assert!(parse_seven_timer(now, days, 0).is_err(), "uma previsão velha não é o tempo de agora");
        assert!(parse_wttr("<html>").is_err() && parse_wttr("{}").is_err() && parse_seven_timer("", "", 0).is_err());
    }

    #[test]
    fn lugares() {
        let text = r#"{"results":[{"name":"Campinas","latitude":-22.90556,"longitude":-47.06083,"admin1":"São Paulo","country":"Brasil"},{"name":"Campinas","latitude":-1.5,"longitude":0.004,"admin1":"São Paulo","country":"Brasil"},{"name":"X"}]}"#;
        let list = parse_cities(text);
        assert_eq!(list[0], ("Campinas, São Paulo, Brasil".to_string(), "-22.91;-47.06".to_string()));
        assert_eq!((list.len(), list[1].1.as_str()), (2, "-1.50;0.00"));
        assert_eq!((parse_position("-22.91;-47.06"), parse_position("91;0"), parse_position("windows")), (Some((-22_910, -47_060)), None, None));
    }
}
