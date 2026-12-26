//! O tempo lá fora: agora e a previsão de três dias, no lugar que a pessoa escolher, por serviços
//! gratuitos e sem cadastro. Vai para eles só a posição do lugar (arredondada, a do bairro), e só
//! se a pessoa criar um sensor de clima.
//!
//! Cada serviço responde do seu jeito; aqui todos viram os mesmos dados (`FIELDS`), para que um
//! possa cobrir o outro. O que um serviço não informa não aparece como se informasse.

use super::{Found, Raw, Source, found, web};
use crate::json;
use crate::sensors::Kind;

/// Um serviço: o nome, o que se diz dele, e como se pergunta.
pub struct Service {
    pub name: &'static str,
    pub note: &'static str,
    read: fn(&str, &str, bool) -> Result<Vec<Found>, String>,
}

/// Na ordem em que o automático os tenta. A posição é o que se grava, mais 1: os novos, no fim.
pub const SERVICES: [Service; 4] = [
    Service { name: "Open-Meteo", note: "dados de Open-Meteo.com, de licença CC BY 4.0, gratuitos para uso não comercial", read: open_meteo },
    Service { name: "wttr.in", note: "dados de wttr.in", read: wttr },
    Service { name: "7Timer!", note: "dados de 7timer.info, do modelo americano GFS: só previsão, sem medição", read: seven_timer },
    Service { name: "Bright Sky", note: "dados de brightsky.dev, das estações do serviço meteorológico alemão (DWD): só na Alemanha e em volta", read: bright_sky },
];
pub const AUTOMATIC: &str = "Automático: o primeiro que responder";
/// Os que servem ao mundo todo: só estes entram no automático.
const WORLD: usize = 3;

/// O que se grava no lugar da posição, para seguir a do Windows.
pub const FOLLOW: &str = "windows";

const DAYS: [&str; 3] = ["hoje", "amanhã", "depois de amanhã"];

/// O dado, o nome dele, o tipo e se vem marcado num sensor de clima novo.
const NOW: [(&str, &str, Kind, bool); 14] = [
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
        return Some(found(place, *name, *kind, raw, ""));
    }
    let (day, what) = place.strip_prefix("day")?.split_once(':')?;
    let (_, name, kind, _) = DAILY.iter().find(|(known, ..)| *known == what)?;
    Some(found(place, name.replace("{0}", DAYS.get(day.parse::<usize>().ok()?)?), *kind, raw, ""))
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

pub fn sky_of(name: &str) -> Option<Sky> {
    SKIES.iter().find(|(_, known, _)| *known == name).map(|(.., sky)| *sky)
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

/// Um número, venha ele entre aspas ou não.
fn numeric(json: &str, path: &[&str]) -> Option<Raw> {
    match web_leaf(json::at(json, path)?)? {
        Raw::Number(value) => Some(Raw::Number(value)),
        _ => None,
    }
}

fn web_leaf(text: &str) -> Option<Raw> {
    web::inside(text, "")
}

fn value(raw: Option<Raw>) -> Option<f64> {
    if let Some(Raw::Number(value)) = raw { Some(value) } else { None }
}

/// "2026-12-26T08:17" fica "08:17".
fn hour(text: &str) -> Option<Raw> {
    let time = text.split('T').nth(1)?.get(..5)?;
    (time.as_bytes()[2] == b':').then(|| Raw::Text(time.to_string()))
}

const STRANGE: &str = "o serviço respondeu de um jeito inesperado";

fn open_meteo(latitude: &str, longitude: &str, air: bool) -> Result<Vec<Found>, String> {
    const CURRENT: [(&str, &str, f64); 12] = [
        ("now:temp", "temperature_2m", 1.0),
        ("now:feels", "apparent_temperature", 1.0),
        ("now:humidity", "relative_humidity_2m", 1.0),
        ("now:dew", "dew_point_2m", 1.0),
        ("now:rain", "precipitation", 1.0),
        ("now:clouds", "cloud_cover", 1.0),
        ("now:pressure", "pressure_msl", 1.0),
        ("now:wind", "wind_speed_10m", 1.0),
        ("now:gust", "wind_gusts_10m", 1.0),
        ("now:from", "wind_direction_10m", 1.0),
        ("now:sight", "visibility", 1.0),
        ("now:uv", "uv_index", 1.0),
    ];
    const DAY: [(&str, &str); 6] = [("max", "temperature_2m_max"), ("min", "temperature_2m_min"), ("chance", "precipitation_probability_max"), ("rain", "precipitation_sum"), ("wind", "wind_speed_10m_max"), ("uv", "uv_index_max")];
    const POLLUTION: [(&str, &str); 6] = [("air:index", "us_aqi"), ("air:fine", "pm2_5"), ("air:coarse", "pm10"), ("air:ozone", "ozone"), ("air:nitrogen", "nitrogen_dioxide"), ("air:sulfur", "sulphur_dioxide")];
    let names = |list: Vec<&str>| list.join(",");
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={latitude}&longitude={longitude}&timezone=auto&forecast_days=3&current={},weather_code,is_day&daily={},weather_code,sunrise,sunset",
        names(CURRENT.iter().map(|(_, name, _)| *name).collect()),
        names(DAY.iter().map(|(_, name)| *name).collect())
    );
    let mut out = parse_open_meteo(&web::fetch(&url, "", "", false)?, &CURRENT, &DAY)?;
    if air {
        let url = format!("https://air-quality-api.open-meteo.com/v1/air-quality?latitude={latitude}&longitude={longitude}&timezone=auto&current={}", names(POLLUTION.iter().map(|(_, name)| *name).collect()));
        // O ar vem de outro lugar: sem ele, o tempo segue valendo.
        if let Ok(text) = web::fetch(&url, "", "", false) {
            out.extend(POLLUTION.iter().filter_map(|(place, name)| one(place, numeric(&text, &["current", name])?)));
        }
    }
    Ok(out)
}

fn parse_open_meteo(text: &str, current: &[(&str, &str, f64)], day: &[(&str, &str)]) -> Result<Vec<Found>, String> {
    let mut out: Vec<Found> = current.iter().filter_map(|(place, name, scale)| one(place, Raw::Number(value(numeric(text, &["current", name]))? * scale))).collect();
    if out.is_empty() {
        return Err(STRANGE.to_string());
    }
    let code = |raw: Option<Raw>| value(raw).filter(|code| (0.0..100.0).contains(code)).and_then(|code| sky_name(code as u8));
    out.extend(code(numeric(text, &["current", "weather_code"])).and_then(|sky| one("now:sky", sky)));
    out.extend(value(numeric(text, &["current", "is_day"])).and_then(|day| one("now:day", Raw::Switch(day == 1.0))));
    for index in 0..DAYS.len() {
        let of = |name: &str| json::items(json::at(text, &["daily", name])?).get(index).copied();
        for (what, name) in day {
            out.extend(value(of(name).and_then(web_leaf)).and_then(|value| one(&format!("day{index}:{what}"), Raw::Number(value))));
        }
        out.extend(code(of("weather_code").and_then(web_leaf)).and_then(|sky| one(&format!("day{index}:sky"), sky)));
        for what in ["sunrise", "sunset"] {
            out.extend(of(what).and_then(json::string).and_then(|text| hour(&text)).and_then(|raw| one(&format!("day{index}:{what}"), raw)));
        }
    }
    Ok(out)
}

fn wttr(latitude: &str, longitude: &str, _air: bool) -> Result<Vec<Found>, String> {
    parse_wttr(&web::fetch(&format!("https://wttr.in/{latitude},{longitude}?format=j1"), "", "", false)?)
}

/// "08:17 AM" em 24 horas.
fn twelve(text: &str) -> Option<Raw> {
    let (time, half) = text.trim().split_once(' ')?;
    let (hour, minute) = time.split_once(':')?;
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    let hour = hour % 12 + if half.eq_ignore_ascii_case("PM") { 12 } else { 0 };
    (hour < 24 && minute < 60).then(|| Raw::Text(format!("{hour:02}:{minute:02}")))
}

fn parse_wttr(text: &str) -> Result<Vec<Found>, String> {
    let now = json::at(text, &["current_condition"]).and_then(|list| json::items(list).first().copied()).ok_or(STRANGE)?;
    const CURRENT: [(&str, &str, f64); 10] = [
        ("now:temp", "temp_C", 1.0),
        ("now:feels", "FeelsLikeC", 1.0),
        ("now:humidity", "humidity", 1.0),
        ("now:rain", "precipMM", 1.0),
        ("now:clouds", "cloudcover", 1.0),
        ("now:pressure", "pressure", 1.0),
        ("now:wind", "windspeedKmph", 1.0),
        ("now:from", "winddirDegree", 1.0),
        ("now:sight", "visibility", 1000.0),
        ("now:uv", "uvIndex", 1.0),
    ];
    let mut out: Vec<Found> = CURRENT.iter().filter_map(|(place, name, scale)| one(place, Raw::Number(value(numeric(now, &[name]))? * scale))).collect();
    if out.is_empty() {
        return Err(STRANGE.to_string());
    }
    let sky = |json: &str| value(numeric(json, &["weatherCode"])).and_then(|code| from_wwo(code as u32)).and_then(sky_name);
    out.extend(sky(now).and_then(|sky| one("now:sky", sky)));
    for (index, day) in json::at(text, &["weather"]).map(json::items).unwrap_or_default().into_iter().take(DAYS.len()).enumerate() {
        let hourly = json::at(day, &["hourly"]).map(json::items).unwrap_or_default();
        let most = |name: &str| hourly.iter().filter_map(|hour| value(numeric(hour, &[name]))).reduce(f64::max);
        let sum = |name: &str| hourly.iter().filter_map(|hour| value(numeric(hour, &[name]))).reduce(|a, b| a + b);
        let own = |name: &str| value(numeric(day, &[name]));
        for (what, value) in [("max", own("maxtempC")), ("min", own("mintempC")), ("chance", most("chanceofrain")), ("rain", sum("precipMM")), ("wind", most("windspeedKmph")), ("uv", own("uvIndex"))] {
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

fn seven_timer(latitude: &str, longitude: &str, _air: bool) -> Result<Vec<Found>, String> {
    let url = |product: &str| format!("https://www.7timer.info/bin/api.pl?lon={longitude}&lat={latitude}&product={product}&output=json");
    let now = web::fetch(&url("civil"), "", "", false)?;
    let days = web::fetch(&url("civillight"), "", "", false).unwrap_or_default();
    parse_seven_timer(&now, &days, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_secs()))
}

/// O instante de "2026122606" (hora de Greenwich), em segundos desde 1970.
fn instant(text: &str) -> Option<u64> {
    let part = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (year, month, day, hour) = (part(0, 4)?, part(4, 6)?, part(6, 8)?, part(8, 10)?);
    // Dias desde 1970 pelo calendário, com o ano começando em março.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1 - 719_468;
    u64::try_from(days * 86400 + hour * 3600).ok()
}

fn parse_seven_timer(now: &str, days: &str, clock: u64) -> Result<Vec<Found>, String> {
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
    let start = instant(&json::text(now, &["init"])).ok_or(STRANGE)?;
    // Uma previsão a cada três horas: vale a mais perto de agora.
    let list = json::at(now, &["dataseries"]).map(json::items).unwrap_or_default();
    let near = list.into_iter().filter_map(|row| Some((row, (start + value(numeric(row, &["timepoint"]))? as u64 * 3600).abs_diff(clock)))).min_by_key(|(_, away)| *away);
    let row = near.filter(|(_, away)| *away <= 6 * 3600).map(|(row, _)| row).ok_or(STRANGE)?;
    // −9999 é o "não sei" deles.
    let known = |json: &str, path: &[&str]| value(numeric(json, path)).filter(|value| *value > -999.0);
    let mut out: Vec<Found> = [("now:temp", known(row, &["temp2m"])), ("now:humidity", known(row, &["rh2m"]))].into_iter().filter_map(|(place, value)| one(place, Raw::Number(value?))).collect();
    out.extend(sky(row).and_then(|sky| one("now:sky", sky)));
    const POINTS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let from = json::text(row, &["wind10m", "direction"]);
    out.extend(POINTS.iter().position(|point| *point == from).and_then(|at| one("now:from", Raw::Number(at as f64 * 45.0))));
    for (index, day) in json::at(days, &["dataseries"]).map(json::items).unwrap_or_default().into_iter().take(DAYS.len()).enumerate() {
        for what in ["max", "min"] {
            out.extend(known(day, &["temp2m", what]).and_then(|value| one(&format!("day{index}:{what}"), Raw::Number(value))));
        }
        out.extend(sky(day).and_then(|sky| one(&format!("day{index}:sky"), sky)));
    }
    if out.is_empty() { Err(STRANGE.to_string()) } else { Ok(out) }
}

fn bright_sky(latitude: &str, longitude: &str, _air: bool) -> Result<Vec<Found>, String> {
    parse_bright_sky(&web::fetch(&format!("https://api.brightsky.dev/current_weather?lat={latitude}&lon={longitude}"), "", "", false)?)
}

fn parse_bright_sky(text: &str) -> Result<Vec<Found>, String> {
    const CURRENT: [(&str, &str); 9] = [
        ("now:temp", "temperature"),
        ("now:humidity", "relative_humidity"),
        ("now:dew", "dew_point"),
        ("now:rain", "precipitation_60"),
        ("now:clouds", "cloud_cover"),
        ("now:pressure", "pressure_msl"),
        ("now:wind", "wind_speed_30"),
        ("now:gust", "wind_gust_speed_30"),
        ("now:from", "wind_direction_30"),
    ];
    let mut out: Vec<Found> = CURRENT.iter().filter_map(|(place, name)| one(place, numeric(text, &["weather", name])?)).collect();
    out.extend(numeric(text, &["weather", "visibility"]).and_then(|raw| one("now:sight", raw)));
    let code = match json::text(text, &["weather", "icon"]).trim_end_matches("-day").trim_end_matches("-night") {
        "clear" => 0,
        "partly-cloudy" => 2,
        "cloudy" | "wind" => 3,
        "fog" => 45,
        "rain" => 63,
        "sleet" => 66,
        "snow" => 73,
        "hail" => 96,
        "thunderstorm" => 95,
        _ => 200,
    };
    out.extend(sky_name(code).and_then(|sky| one("now:sky", sky)));
    if out.is_empty() { Err(STRANGE.to_string()) } else { Ok(out) }
}

// --- O lugar -----------------------------------------------------------------------------------------

/// As cidades com este nome: como mostrar cada uma e a posição dela ("-23.55;-46.64").
pub fn cities(name: &str) -> Result<Vec<(String, String)>, String> {
    // Os idiomas em que o serviço sabe os nomes; nos outros, o nome local.
    const KNOWN: [&str; 9] = ["en", "de", "fr", "es", "it", "pt", "ru", "tr", "hi"];
    let language = KNOWN.into_iter().find(|known| crate::lang::current().starts_with(known)).unwrap_or("en");
    let text = web::fetch(&format!("https://geocoding-api.open-meteo.com/v1/search?name={}&count=20&language={language}&format=json", web::escape(name.trim())), "", "", false)?;
    Ok(parse_cities(&text))
}

fn parse_cities(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for city in json::at(text, &["results"]).map(json::items).unwrap_or_default() {
        let (Some(latitude), Some(longitude)) = (value(numeric(city, &["latitude"])), value(numeric(city, &["longitude"]))) else { continue };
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
            name = format!("{name} ({latitude:.2}; {longitude:.2})");
        }
        out.push((name, position(latitude, longitude)));
    }
    out
}

/// Uma posição como é gravada e enviada: duas casas, perto de um quilômetro.
pub fn position(latitude: f64, longitude: f64) -> String {
    format!("{latitude:.2};{longitude:.2}")
}

fn parse_position(text: &str) -> Option<(f64, f64)> {
    let (latitude, longitude) = text.split_once(';')?;
    let (latitude, longitude): (f64, f64) = (latitude.trim().parse().ok()?, longitude.trim().parse().ok()?);
    ((-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude)).then_some((latitude, longitude))
}

/// Onde o computador está, pelo Windows (do 7 em diante): pela rede sem fio, pela antena ou pelo
/// endereço, conforme o que ele tem, e só se a pessoa deixou a localização ligada nele. `ask`: a
/// janela sobre a qual o Windows 7 pergunta se pode.
pub fn here(ask: Option<windows::Win32::Foundation::HWND>) -> Result<String, String> {
    use windows::Win32::Devices::Geolocation::*;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows::core::Interface;
    const DENIED: &str = "o Windows não informa onde o computador está: ligue a localização nas Configurações dele, inclusive para aplicativos da área de trabalho";
    let ready = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let find = || -> Result<String, String> {
        unsafe {
            let location: ILocation = CoCreateInstance(&Location, None, CLSCTX_INPROC_SERVER).map_err(|_| "este Windows não tem o serviço de localização: escolha a cidade".to_string())?;
            let kind = ILatLongReport::IID;
            // No Windows 10 em diante a resposta fica nas Configurações, e o pedido não abre nada.
            let _ = location.RequestPermissions(ask, &[kind], ask.is_some());
            for turn in 0..40 {
                if let Ok(report) = location.GetReport(&kind).and_then(|report| report.cast::<ILatLongReport>()) {
                    if let (Ok(latitude), Ok(longitude)) = (report.GetLatitude(), report.GetLongitude()) {
                        return Ok(position(latitude, longitude));
                    }
                }
                let status = location.GetReportStatus(&kind);
                if turn > 0 && matches!(status, Ok(REPORT_ACCESS_DENIED | REPORT_NOT_SUPPORTED) | Err(_)) {
                    break;
                }
                // Logo depois de perguntar ele ainda está procurando.
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Err(DENIED.to_string())
        }
    };
    let result = find();
    if ready {
        unsafe { CoUninitialize() };
    }
    result
}

/// O tempo no lugar do sensor. Devolve também qual serviço respondeu.
pub fn read(source: &Source, wanted: &[&str]) -> Result<(Vec<Found>, usize), String> {
    let place = if source.place == FOLLOW { here(None)? } else { source.place.clone() };
    let (latitude, longitude) = parse_position(&place).ok_or("falta escolher o lugar")?;
    let (latitude, longitude) = (format!("{latitude:.2}"), format!("{longitude:.2}"));
    let air = wanted.is_empty() || wanted.iter().any(|place| place.starts_with("air:"));
    let ask = |index: usize| (SERVICES[index].read)(&latitude, &longitude, air).map(|list| (list, index));
    match (source.mode as usize).checked_sub(1).filter(|index| *index < SERVICES.len()) {
        Some(index) => ask(index),
        None => {
            let mut trouble = String::new();
            for index in 0..WORLD {
                match ask(index) {
                    Ok(answer) => return Ok(answer),
                    // O motivo que se mostra é o do primeiro.
                    Err(error) if trouble.is_empty() => trouble = error,
                    Err(_) => {}
                }
            }
            Err(trouble)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(list: &[Found], place: &str) -> Option<(String, Raw)> {
        list.iter().find(|found| found.place == place).map(|found| (found.name.clone(), found.raw.clone()))
    }

    #[test]
    fn o_primeiro_servico() {
        let text = r#"{"utc_offset_seconds":3600,"current_units":{"temperature_2m":"°C"},"current":{"time":"2026-12-26T14:30","temperature_2m":10.3,"visibility":24140.0,"weather_code":61,"is_day":0,"uv_index":null},
            "daily":{"time":["2026-12-26","2026-12-27"],"temperature_2m_max":[11.2,7.5],"weather_code":[3,999],"sunrise":["2026-12-26T08:17","x"],"precipitation_probability_max":[54,null]}}"#;
        let list = parse_open_meteo(text, &[("now:temp", "temperature_2m", 1.0), ("now:sight", "visibility", 1.0), ("now:uv", "uv_index", 1.0)], &[("max", "temperature_2m_max"), ("chance", "precipitation_probability_max")]).unwrap();
        assert_eq!(of(&list, "now:temp"), Some(("Temperatura".into(), Raw::Number(10.3))));
        assert_eq!(of(&list, "now:sky"), Some(("Céu".into(), Raw::Text("Chuva fraca".into()))));
        assert_eq!(of(&list, "now:day"), Some(("Dia lá fora".into(), Raw::Switch(false))));
        assert_eq!(of(&list, "day1:max"), Some(("Máxima de amanhã".into(), Raw::Number(7.5))));
        assert_eq!(of(&list, "day0:sunrise"), Some(("Nascer do sol de hoje".into(), Raw::Text("08:17".into()))));
        assert_eq!((of(&list, "now:uv"), of(&list, "day1:sky"), of(&list, "day1:sunrise"), of(&list, "day1:chance")), (None, None, None, None), "o que não veio não aparece");
        assert!(parse_open_meteo(r#"{"error":true}"#, &[], &[]).is_err());
    }

    #[test]
    fn os_outros_servicos() {
        let text = r#"{"current_condition":[{"FeelsLikeC":"8","temp_C":"9","visibility":"2","weatherCode":"143"}],
            "weather":[{"astronomy":[{"sunrise":"08:17 AM","sunset":"12:05 PM"}],"maxtempC":"11","hourly":[{"chanceofrain":"54","precipMM":"0.2","weatherCode":"113"},{"chanceofrain":"80","precipMM":"0.3","weatherCode":"296"}]}]}"#;
        let list = parse_wttr(text).unwrap();
        assert_eq!(of(&list, "now:sight").unwrap().1, Raw::Number(2000.0));
        assert_eq!(of(&list, "now:sky").unwrap().1, Raw::Text("Nevoeiro".into()));
        assert_eq!((of(&list, "day0:chance").unwrap().1, of(&list, "day0:rain").unwrap().1), (Raw::Number(80.0), Raw::Number(0.5)));
        assert_eq!((of(&list, "day0:sunrise").unwrap().1, of(&list, "day0:sunset").unwrap().1), (Raw::Text("08:17".into()), Raw::Text("12:05".into())));
        assert_eq!(of(&list, "day0:sky").unwrap().1, Raw::Text("Chuva fraca".into()));

        assert_eq!((instant("1970010100"), instant("2026122606"), instant("x")), (Some(0), Some(1_798_264_800), None));
        let now = r#"{"init":"2026122606","dataseries":[{"timepoint":3,"temp2m":7,"rh2m":"98%","wind10m":{"direction":"SW","speed":2},"weather":"cloudyday"},{"timepoint":9,"temp2m":-9999,"rh2m":"95%","weather":"tsrainnight"}]}"#;
        let days = r#"{"dataseries":[{"date":20261226,"weather":"lightrain","temp2m":{"max":9,"min":4}}]}"#;
        let list = parse_seven_timer(now, days, 1_798_264_800 + 4 * 3600).unwrap();
        assert_eq!((of(&list, "now:temp").unwrap().1, of(&list, "now:humidity").unwrap().1, of(&list, "now:from").unwrap().1), (Raw::Number(7.0), Raw::Number(98.0), Raw::Number(225.0)));
        assert_eq!((of(&list, "now:sky").unwrap().1, of(&list, "day0:sky").unwrap().1, of(&list, "day0:min").unwrap().1), (Raw::Text("Nublado".into()), Raw::Text("Chuva fraca".into()), Raw::Number(4.0)));
        let list = parse_seven_timer(now, "", 1_798_264_800 + 9 * 3600).unwrap();
        assert_eq!((of(&list, "now:temp"), of(&list, "now:sky").unwrap().1), (None, Raw::Text("Trovoada".into())));
        assert!(parse_seven_timer(now, days, 0).is_err(), "uma previsão velha não é o tempo de agora");

        let list = parse_bright_sky(r#"{"weather":{"temperature":10.1,"wind_speed_30":10.1,"visibility":15393,"icon":"partly-cloudy-night","dew_point":null}}"#).unwrap();
        assert_eq!((of(&list, "now:temp").unwrap().1, of(&list, "now:sky").unwrap().1, of(&list, "now:dew")), (Raw::Number(10.1), Raw::Text("Parcialmente nublado".into()), None));
        for read in [parse_wttr, parse_bright_sky] {
            assert!(read("<html>").is_err() && read("{}").is_err() && read("").is_err());
        }
    }

    #[test]
    fn lugares() {
        let text = r#"{"results":[{"name":"Berlim","latitude":52.52437,"longitude":13.41053,"country":"Alemanha","admin1":"Berlim"},{"name":"Berlin","latitude":44.468,"longitude":-71.185,"country":"EUA"},{"name":"Berlin","latitude":40.0,"longitude":-75.0,"country":"EUA"},{"name":"x"}]}"#;
        assert_eq!(parse_cities(text), [("Berlim, Alemanha".to_string(), "52.52;13.41".to_string()), ("Berlin, EUA".into(), "44.47;-71.19".into()), ("Berlin, EUA (40.00; -75.00)".into(), "40.00;-75.00".into())]);
        assert_eq!((parse_cities("{}").len(), parse_position("91;0"), parse_position("-23.55;-46.64")), (0, None, Some((-23.55, -46.64))));
    }

    /// Todo dado tem nome, e o céu de cada código sabe o seu desenho.
    #[test]
    fn dados_do_clima() {
        for (place, ..) in NOW.iter().chain(&AIR) {
            assert!(one(place, Raw::Number(0.0)).is_some());
        }
        assert!(usual("now:temp") && usual("day1:max") && !usual("day2:max") && !usual("air:ozone") && !usual("x"));
        for (code, name, sky) in SKIES {
            assert_eq!((sky_name(code), sky_of(name)), (Some(Raw::Text(name.to_string())), Some(sky)));
        }
        for code in 100..400 {
            assert!(from_wwo(code).is_none_or(|code| sky_name(code).is_some()), "{code}");
        }
    }
}
