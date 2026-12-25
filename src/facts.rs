//! As páginas em ficha lidas por partes: cada parte é perguntada numa thread própria,
//! aparece quando chega e só é repetida de vez em quando (ou no F5). Uma resposta que
//! demora (WMI, impressora de rede) não segura as outras.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY};

use crate::sections::{Data, Key, Row};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub item: String,
    pub value: String,
    pub detail: String,
    /// Um nível a mais na árvore: a impressora, a entrada de partida, o grupo da regra.
    pub inside: String,
    /// O arquivo da linha, para Explorar e Propriedades.
    pub file: String,
    /// Pede atenção: uma proteção desligada, uma porta aberta.
    pub alert: bool,
}

pub fn line(item: impl Into<String>, value: impl ToString, detail: impl Into<String>) -> Line {
    Line { item: item.into(), value: value.to_string(), detail: detail.into(), ..Default::default() }
}

impl Line {
    pub fn at(self, file: impl Into<String>) -> Line {
        Line { file: file.into(), ..self }
    }

    pub fn inside(self, name: impl Into<String>) -> Line {
        Line { inside: name.into(), ..self }
    }

    pub fn alert(self, on: bool) -> Line {
        Line { alert: on, ..self }
    }
}

/// O assunto e a parte dele ("" = o próprio assunto).
pub type Place = (&'static str, &'static str);
pub type Entry = (Place, Line);

/// Junta linhas sob um lugar, sem as que não têm valor.
pub fn under(place: Place, lines: impl IntoIterator<Item = Line>) -> Vec<Entry> {
    lines.into_iter().filter(|l| !l.value.is_empty()).map(|l| (place, l)).collect()
}

pub fn yes_no(on: bool) -> &'static str {
    if on { "Sim" } else { "Não" }
}

/// Uma chave da máquina, na visão de 64 bits.
pub fn local(path: &str) -> Option<Key> {
    Key::open(HKEY_LOCAL_MACHINE, path, KEY_WOW64_64KEY)
}

/// A mesma, na visão que os programas de 32 bits têm (`None` num Windows de 32).
pub fn local_32(path: &str) -> Option<Key> {
    Key::open(HKEY_LOCAL_MACHINE, path, KEY_WOW64_32KEY)
}

pub fn number(path: &str, name: &str) -> Option<u32> {
    local(path)?.dword(name)
}

pub fn text(path: &str, name: &str) -> String {
    local(path).map_or(String::new(), |key| key.text(name))
}

/// Os pedaços que existem, separados por ponto.
pub fn joined(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// Uma propriedade de um objeto do WMI ("" se não veio).
pub fn field<'a>(object: &'a [(String, String)], name: &str) -> &'a str {
    object.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map_or("", |(_, value)| value.as_str())
}

/// Um texto que mora num arquivo do Windows ("@%SystemRoot%\\system32\\x.dll,-101"); os
/// outros voltam como vieram.
pub fn indirect(text: &str) -> String {
    if !text.starts_with('@') {
        return text.to_string();
    }
    // Há driver registrado com uma vírgula a mais no fim.
    let (source, mut out) = (crate::ui::wide(text.trim_end_matches(',')), [0u16; 1024]);
    // SAFETY: a origem termina em zero e o destino vai com o tamanho dele.
    if unsafe { windows::Win32::UI::Shell::SHLoadIndirectString(windows::core::PCWSTR(source.as_ptr()), &mut out, None) }.is_err() {
        return String::new();
    }
    String::from_utf16_lossy(&out[..out.iter().position(|&c| c == 0).unwrap_or(0)]).trim().to_string()
}

// --- Datas ----------------------------------------------------------------------------

/// Um instante em UTC como FILETIME; 0 se a data não existe.
pub fn filetime(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> i64 {
    if !(1601..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..=60).contains(&second) {
        return 0;
    }
    // Março é o primeiro mês do ano: o dia que sobra nos bissextos fica no fim.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1;
    const SINCE_1601: i64 = 365 * 1600 + 1600 / 4 - 1600 / 100 + 1600 / 400 + (153 * 10 + 2) / 5;
    ((((days - SINCE_1601) * 24 + hour) * 60 + minute) * 60 + second) * 10_000_000
}

/// Os números de um texto, na ordem.
fn numbers(text: &str) -> Vec<i64> {
    text.split(|c: char| !c.is_ascii_digit()).filter(|part| !part.is_empty()).filter_map(|part| part.parse().ok()).collect()
}

/// "2026-12-24T10:20:30.123Z", sempre em UTC.
pub fn iso_time(text: &str) -> i64 {
    match numbers(text)[..] {
        [year, month, day, hour, minute, second, ..] => filetime(year, month, day, hour, minute, second),
        _ => 0,
    }
}

/// A data do WMI, "20261224101500.000000-180": o fim são os minutos de diferença do UTC.
pub fn cim_time(text: &str) -> i64 {
    let (Some(stamp), Some(offset)) = (text.get(..14), text.get(21..)) else { return 0 };
    let part = |from: usize, to: usize| stamp.get(from..to).and_then(|part| part.parse::<i64>().ok()).unwrap_or(-1);
    let at = filetime(part(0, 4), part(4, 6), part(6, 8), part(8, 10), part(10, 12), part(12, 14));
    // Asteriscos: uma duração, ou uma data que o Windows não sabe.
    let minutes = offset.parse::<i64>().unwrap_or(0);
    if at > 0 { at - minutes * 600_000_000 } else { 0 }
}

/// A data na hora daqui ("" se não há).
pub fn when(time: i64) -> String {
    if time > 0 { crate::process::local_time(time) } else { String::new() }
}

/// Uma duração: "0,08 s", "38,4 s", "4 min 20 s", "7 h 52 min", "3 dias e 4 h".
pub fn lasted(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    match seconds {
        0 => format!("0,{:02} s", milliseconds / 10),
        1..60 => format!("{seconds},{} s", milliseconds % 1000 / 100),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        3600..86400 => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
        86400..172_800 => format!("1 dia e {} h", seconds % 86400 / 3600),
        _ => format!("{} dias e {} h", seconds / 86400, seconds % 86400 / 3600),
    }
}

// --- A página ------------------------------------------------------------------------

/// Uma parte: os lugares que ela preenche, de quanto em quanto tempo e quem a lê.
pub struct Part {
    pub places: &'static [Place],
    pub every: Duration,
    pub read: fn() -> Vec<Entry>,
}

struct Phase {
    found: Option<Arc<Vec<Entry>>>,
    at: Option<Instant>,
    loading: bool,
}

pub struct Page {
    /// Começa a chave de cada linha.
    name: &'static str,
    /// Os lugares, na ordem em que aparecem.
    order: &'static [Place],
    parts: &'static [Part],
    state: Mutex<Vec<Phase>>,
    /// Quando a página foi pedida pela última vez.
    seen: Mutex<Option<Instant>>,
}

/// Só ao abrir a página pela primeira vez e no F5: o que custa caro.
pub const ONCE: Duration = Duration::MAX;
pub const HOUR: Duration = Duration::from_secs(3600);
/// Ao voltar a uma página fechada, o que é mais velho que isto se lê de novo.
const STALE: Duration = Duration::from_secs(60);
/// Sem ser pedida por este tempo, a página estava fechada.
const CLOSED: Duration = Duration::from_secs(15);

impl Page {
    pub const fn new(name: &'static str, order: &'static [Place], parts: &'static [Part]) -> Self {
        Self { name, order, parts, state: Mutex::new(Vec::new()), seen: Mutex::new(None) }
    }

    fn phases(&self) -> MutexGuard<'_, Vec<Phase>> {
        let mut state = self.state.lock().unwrap_or_else(|poison| poison.into_inner());
        state.resize_with(self.parts.len(), || Phase { found: None, at: None, loading: false });
        state
    }

    /// F5: pergunta tudo de novo.
    pub fn invalidate(&self) {
        self.phases().iter_mut().for_each(|phase| phase.at = None);
    }

    /// O que já chegou; o que passou da hora é perguntado de novo.
    pub fn show(&'static self) -> Data {
        let before = self.seen.lock().unwrap_or_else(|poison| poison.into_inner()).replace(Instant::now());
        let back = before.is_some_and(|at| at.elapsed() > CLOSED);
        let found: Vec<Option<Arc<Vec<Entry>>>> = {
            let mut phases = self.phases();
            for (index, phase) in phases.iter_mut().enumerate() {
                let every = self.parts[index].every;
                let every = if back && every != ONCE { every.min(STALE) } else { every };
                if phase.loading || phase.at.is_some_and(|at| at.elapsed() < every) {
                    continue;
                }
                phase.loading = true;
                let spawned = std::thread::Builder::new().name(self.name.into()).spawn(move || {
                    // SAFETY: a thread é nossa; sai do COM como entrou.
                    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
                    let entries = Arc::new((self.parts[index].read)());
                    if com {
                        unsafe { CoUninitialize() };
                    }
                    let phase = &mut self.phases()[index];
                    *phase = Phase { found: Some(entries), at: Some(Instant::now()), loading: false };
                });
                phase.loading = spawned.is_ok();
            }
            phases.iter().map(|phase| phase.found.clone()).collect()
        };
        self.arrange(&found)
    }

    fn arrange(&self, found: &[Option<Arc<Vec<Entry>>>]) -> Data {
        let mut data = Data { pending: found.iter().all(Option::is_none), ..Default::default() };
        if data.pending {
            return data;
        }
        for &place in self.order {
            let (subject, part) = place;
            let lines: Vec<&Line> = found.iter().flatten().flat_map(|entries| entries.iter()).filter(|(of, _)| *of == place).map(|(_, l)| l).collect();
            let waiting = self.parts.iter().zip(found).any(|(part, found)| found.is_none() && part.places.contains(&place));
            if lines.is_empty() && !waiting {
                continue;
            }
            let path = |inside: &str| {
                let steps: Vec<&str> = [subject, part, inside].into_iter().filter(|step| !step.is_empty()).collect();
                (steps.join(" — "), steps.iter().map(|step| step.to_string()).collect::<Vec<_>>())
            };
            let mut homes: HashMap<&str, usize> = HashMap::new();
            let mut home = |data: &mut Data, inside| {
                *homes.entry(inside).or_insert_with(|| {
                    let (title, steps) = path(inside);
                    data.group(title, &steps.iter().map(String::as_str).collect::<Vec<_>>())
                })
            };
            let mut seen: HashMap<(&str, &str), usize> = HashMap::new();
            for l in lines {
                let group = home(&mut data, l.inside.as_str());
                let count = seen.entry((&l.inside, &l.item)).or_default();
                *count += 1;
                let mark = if l.alert { ALERT } else { "" };
                let key = format!("{}|{subject}|{part}|{}|{}|{count}{mark}", self.name, l.inside, l.item);
                data.rows.push(Row { key, cells: vec![l.item.clone(), l.value.clone(), l.detail.clone()], icon: l.file.clone(), group });
            }
            if waiting {
                let group = home(&mut data, "");
                data.rows.push(Row { key: format!("{}|{subject}|{part}|…", self.name), cells: vec!["Lendo…".to_string(), String::new(), String::new()], icon: String::new(), group });
            }
        }
        data
    }

    /// Para os testes: lê todas as partes aqui mesmo.
    #[cfg(test)]
    pub fn print(&self) {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        for part in self.parts {
            let started = Instant::now();
            let entries = (part.read)();
            println!("== {:?}: {} ms", part.places, started.elapsed().as_millis());
            for ((subject, part), l) in &entries {
                println!("{subject} | {part} | {} = {} ({}){}", l.item, l.value, l.detail, if l.alert { " !" } else { "" });
            }
            for (place, _) in &entries {
                assert!(part.places.contains(place) && self.order.contains(place), "{place:?}");
            }
        }
    }
}

const ALERT: &str = "|!";

/// Uma linha que pede atenção.
pub fn alerts(row: &Row) -> bool {
    row.key.ends_with(ALERT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datas_e_duracoes() {
        assert_eq!(filetime(1601, 1, 1, 0, 0, 0), 0);
        assert_eq!(filetime(1970, 1, 1, 0, 0, 0), 116_444_736_000_000_000);
        assert_eq!(filetime(2000, 2, 29, 12, 0, 0), 125_962_992_000_000_000);
        assert_eq!((filetime(2026, 13, 1, 0, 0, 0), filetime(0, 1, 1, 0, 0, 0)), (0, 0));
        assert_eq!(iso_time("2026-12-24T10:20:30.123Z"), filetime(2026, 12, 24, 10, 20, 30));
        assert_eq!(cim_time("20261224102030.000000-180"), filetime(2026, 12, 24, 13, 20, 30));
        assert_eq!(cim_time("20261224102030.000000+000"), filetime(2026, 12, 24, 10, 20, 30));
        assert_eq!((cim_time("00000001102030.000000:000"), cim_time("********"), iso_time("nunca")), (0, 0, 0));
        assert_eq!([lasted(80), lasted(38_440), lasted(260_000), lasted(7_200_000), lasted(28_320_000), lasted(86_400_000), lasted(273_600_000)], ["0,08 s", "38,4 s", "4 min 20 s", "2 h 0 min", "7 h 52 min", "1 dia e 0 h", "3 dias e 4 h"]);
    }

    #[test]
    fn a_ficha_na_ordem_e_o_que_falta() {
        const ORDER: [Place; 3] = [("A", "um"), ("A", "dois"), ("B", "")];
        static PAGE: Page = Page::new("t", &ORDER, &[Part { places: &[("B", ""), ("A", "um")], every: Duration::MAX, read: Vec::new }, Part { places: &[("A", "dois")], every: Duration::MAX, read: Vec::new }]);
        let first = Arc::new([under(ORDER[2], [line("x", "1", ""), line("x", "2", "").alert(true), line("vazia", "", "")]), under(ORDER[0], [line("y", "3", "").at("C:\\a")])].concat());
        let data = PAGE.arrange(&[Some(first.clone()), None]);
        let shown: Vec<(&str, usize)> = data.rows.iter().map(|row| (row.cells[0].as_str(), row.group)).collect();
        assert_eq!(shown, [("y", 0), ("Lendo…", 1), ("x", 2), ("x", 2)]);
        assert_eq!((data.groups[0].as_str(), data.path(2)), ("A — um", vec!["B"]));
        assert_eq!(data.rows.iter().map(alerts).collect::<Vec<_>>(), [false, false, false, true]);
        assert!(data.rows[2].key != data.rows[3].key && data.rows[0].icon == "C:\\a");
        // O que chegou vazio não deixa um nó sem nada.
        assert_eq!(PAGE.arrange(&[Some(first), Some(Arc::default())]).groups.len(), 2);
        assert!(PAGE.arrange(&[None, None]).pending);
    }
}
