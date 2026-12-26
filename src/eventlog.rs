//! O registro de eventos do Windows, evento a evento: quem anotou, quando e o que disse.
//! Quem só conta defeitos usa o `hardware::faults`; aqui cada um é aberto e lido.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::Win32::System::EventLog::{EVT_HANDLE, EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtFormatMessage, EvtFormatMessageEvent, EvtOpenPublisherMetadata, EvtRender, EvtRenderEventXml};
use windows::core::HSTRING;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Event {
    pub provider: String,
    pub id: u32,
    pub record: u64,
    /// Quando, em FILETIME.
    pub time: i64,
    pub process: u32,
    /// O identificador da conta de quem fez aquilo; vazio se o Windows não o anotou.
    pub user: String,
    /// O que o evento carrega, na ordem: o nome ("" nos antigos) e o valor.
    pub data: Vec<(String, String)>,
    /// A frase do próprio Windows, no idioma dele; só em `query_told`.
    pub told: String,
}

impl Event {
    /// O que o Windows diz na última linha, depois dos dois-pontos ("Motivo: Botão ou
    /// tampa"): os números que ele usa ali não são documentados, a frase é.
    pub fn reason(&self) -> &str {
        let last = self.told.lines().map(str::trim).rfind(|text| !text.is_empty()).unwrap_or("");
        last.split_once([':', '：']).map_or("", |(_, text)| text.trim())
    }

    /// Um dado pelo nome; "-" é como o Windows escreve que não há.
    pub fn get(&self, name: &str) -> &str {
        self.data.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim()).filter(|value| *value != "-").unwrap_or("")
    }

    /// No horário daqui.
    pub fn when(&self) -> String {
        crate::process::local_time(self.time)
    }

    /// Pelo lugar: os eventos antigos não dão nome aos dados.
    pub fn at(&self, index: usize) -> &str {
        self.data.get(index).map_or("", |(_, value)| value.as_str())
    }

    pub fn number(&self, name: &str) -> Option<u64> {
        number(self.get(name))
    }
}

/// "15", "0x9f" ou "0x0000009F".
pub fn number(text: &str) -> Option<u64> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

struct Handle(EVT_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { EvtClose(self.0) };
    }
}

fn xml(event: &Handle) -> Option<String> {
    let (mut used, mut properties) = (0, 0);
    unsafe {
        // A primeira chamada só diz o tamanho.
        let _ = EvtRender(None, event.0, EvtRenderEventXml.0, 0, None, &mut used, &mut properties);
        let mut text = vec![0u16; used as usize / 2 + 1];
        if used == 0 || EvtRender(None, event.0, EvtRenderEventXml.0, used, Some(text.as_mut_ptr().cast()), &mut used, &mut properties).is_err() {
            return None;
        }
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        Some(String::from_utf16_lossy(&text[..end]))
    }
}

/// Os eventos mais novos de um registro que passam no filtro, até `limit`. Lento o
/// bastante para nunca ficar na thread da janela. `None`: o registro não respondeu
/// (não existe neste Windows, ou pede administrador), o que é diferente de vazio.
pub fn query(channel: &str, filter: &str, limit: usize) -> Option<Vec<Event>> {
    read(channel, filter, limit, false, Duration::MAX).map(|(events, _)| events)
}

/// O mesmo com hora para acabar: há registros enormes. Diz também se foi até o fim.
pub fn query_within(channel: &str, filter: &str, limit: usize, budget: Duration) -> Option<(Vec<Event>, bool)> {
    read(channel, filter, limit, false, budget)
}

/// Desde quando há eventos no registro ("" se não se sabe): sem isso, "nenhum" não
/// quer dizer nada.
pub fn since(channel: &str) -> String {
    let first = || unsafe {
        let all = Handle(EvtQuery(None, &HSTRING::from(channel), &HSTRING::from("*"), EvtQueryChannelPath.0).ok()?);
        let (mut some, mut count) = ([0isize; 1], 0);
        EvtNext(all.0, &mut some, 5000, 0, &mut count).ok()?;
        parse(&xml(&(count == 1).then(|| Handle(EVT_HANDLE(some[0])))?)?)
    };
    first().map_or(String::new(), |event| event.when())
}

/// O mesmo, com a frase do Windows em cada um: mais lento.
pub fn query_told(channel: &str, filter: &str, limit: usize) -> Option<Vec<Event>> {
    read(channel, filter, limit, true, Duration::MAX).map(|(events, _)| events)
}

/// A frase do Windows para um evento, no idioma dele.
fn message(publisher: &Handle, event: &Handle) -> String {
    let mut used = 0;
    unsafe {
        let _ = EvtFormatMessage(Some(publisher.0), Some(event.0), 0, None, EvtFormatMessageEvent.0 as u32, None, &mut used);
        let mut text = vec![0u16; used as usize + 1];
        if used == 0 || EvtFormatMessage(Some(publisher.0), Some(event.0), 0, None, EvtFormatMessageEvent.0 as u32, Some(&mut text), &mut used).is_err() {
            return String::new();
        }
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        String::from_utf16_lossy(&text[..end])
    }
}

fn read(channel: &str, filter: &str, limit: usize, told: bool, budget: Duration) -> Option<(Vec<Event>, bool)> {
    let start = Instant::now();
    let mut publishers: HashMap<String, Option<Handle>> = HashMap::new();
    let flags = EvtQueryChannelPath.0 | EvtQueryReverseDirection.0;
    let found = Handle(unsafe { EvtQuery(None, &HSTRING::from(channel), &HSTRING::from(filter), flags) }.ok()?);
    let mut out = Vec::new();
    let mut whole = false;
    while out.len() < limit && start.elapsed() < budget {
        let (mut some, mut count) = ([0isize; 32], 0);
        if unsafe { EvtNext(found.0, &mut some, 5000, 0, &mut count) }.is_err() {
            whole = true;
            break;
        }
        let some: Vec<Handle> = some[..(count as usize).min(32)].iter().map(|raw| Handle(EVT_HANDLE(*raw))).collect();
        for handle in &some {
            let Some(mut event) = xml(handle).and_then(|text| parse(&text)) else { continue };
            if told {
                let publisher = publishers
                    .entry(event.provider.clone())
                    .or_insert_with(|| unsafe { EvtOpenPublisherMetadata(None, &HSTRING::from(&event.provider), None, 0, 0) }.ok().map(Handle));
                event.told = publisher.as_ref().map_or(String::new(), |publisher| message(publisher, handle));
            }
            out.push(event);
        }
    }
    out.truncate(limit);
    Some((out, whole))
}

/// O filtro dos eventos de quem anota, pelos números, nos últimos dias (0 = todos).
pub fn filter(sources: &[(&str, &[u32])], days: u64) -> String {
    let sources: Vec<String> = sources
        .iter()
        .map(|(provider, ids)| {
            let ids: Vec<String> = ids.iter().map(|id| format!("EventID={id}")).collect();
            format!("(Provider[@Name='{provider}'] and ({}))", ids.join(" or "))
        })
        .collect();
    let since = if days > 0 { format!(" and TimeCreated[timediff(@SystemTime) <= {}]", days * 86_400_000) } else { String::new() };
    format!("*[System[({}){since}]]", sources.join(" or "))
}

// --- O texto de um evento ---------------------------------------------------------------

/// O conteúdo de `<name …>…</name>` e os atributos dele, a partir de `from`.
fn element<'a>(text: &'a str, name: &str, from: usize) -> Option<(&'a str, &'a str, usize)> {
    let mut at = from;
    loop {
        let start = at + text.get(at..)?.find(&format!("<{name}"))? + 1 + name.len();
        // "<Data" não é "<DataX".
        if !text[start..].starts_with([' ', '>', '/']) {
            at = start;
            continue;
        }
        let close = start + text[start..].find('>')?;
        let attributes = &text[start..close];
        if let Some(attributes) = attributes.strip_suffix('/') {
            return Some((attributes, "", close + 1));
        }
        let end = close + 1 + text[close + 1..].find(&format!("</{name}>"))?;
        return Some((attributes, &text[close + 1..end], end));
    }
}

/// O conteúdo de um elemento dentro do valor de um dado (os que o Windows aninha).
pub fn inside(text: &str, name: &str) -> Option<String> {
    element(text, name, 0).map(|(_, value, _)| plain(value).trim().to_string())
}

/// O valor de um atributo, com aspas simples (as do Windows) ou duplas.
fn attribute(attributes: &str, name: &str) -> String {
    let find = |quote: char| {
        let start = attributes.find(&format!(" {name}={quote}"))? + name.len() + 3;
        attributes[start..].split(quote).next()
    };
    find('\'').or_else(|| find('"')).map(plain).unwrap_or_default()
}

/// Desfaz as marcas do XML.
pub fn plain(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|end| *end <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let known = match &rest[1..end] {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            code => code.strip_prefix("#x").and_then(|hex| u32::from_str_radix(hex, 16).ok()).or_else(|| code.strip_prefix('#')?.parse().ok()).and_then(char::from_u32),
        };
        match known {
            Some(c) => out.push(c),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out + rest
}

pub fn parse(text: &str) -> Option<Event> {
    let (_, system, after) = element(text, "System", 0)?;
    let mut event = Event {
        provider: element(system, "Provider", 0).map(|(attributes, ..)| attribute(attributes, "Name")).unwrap_or_default(),
        id: element(system, "EventID", 0)?.1.trim().parse().ok()?,
        record: element(system, "EventRecordID", 0).and_then(|(_, id, _)| id.trim().parse().ok()).unwrap_or(0),
        time: crate::facts::iso_time(&attribute(element(system, "TimeCreated", 0)?.0, "SystemTime")),
        process: element(system, "Execution", 0).and_then(|(attributes, ..)| attribute(attributes, "ProcessID").parse().ok()).unwrap_or(0),
        user: element(system, "Security", 0).map(|(attributes, ..)| attribute(attributes, "UserID")).unwrap_or_default(),
        data: Vec::new(),
        told: String::new(),
    };
    if let Some((_, data, _)) = element(text, "EventData", after) {
        let mut at = 0;
        while let Some((attributes, value, end)) = element(data, "Data", at) {
            event.data.push((attribute(attributes, "Name"), plain(value).trim().to_string()));
            at = end;
        }
    } else if let Some((_, data, _)) = element(text, "UserData", after) {
        // Aqui cada dado é um elemento com o nome dele, dentro de um só.
        let inner = data.find('>').map_or("", |at| &data[at + 1..]);
        let mut rest = inner;
        while let Some(start) = rest.find('<') {
            rest = &rest[start + 1..];
            let name = rest.split([' ', '>', '/']).next().unwrap_or("");
            let Some(close) = rest.find('>') else { break };
            if name.is_empty() || rest[..close].ends_with('/') {
                rest = &rest[close + 1..];
                continue;
            }
            let Some(end) = rest.find(&format!("</{name}>")) else { break };
            event.data.push((name.to_string(), plain(&rest[close + 1..end]).trim().to_string()));
            rest = &rest[end + name.len() + 3..];
        }
    }
    (event.time > 0).then_some(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn um_evento_com_nomes() {
        let text = "<Event xmlns='x'><System><Provider Name='Microsoft-Windows-Kernel-Power' Guid='{1}'/><EventID>41</EventID><TimeCreated SystemTime='2026-12-24T10:20:30.1234567Z'/>\
            <EventRecordID>77</EventRecordID><Execution ProcessID='4' ThreadID='8'/></System><EventData><Data Name='BugcheckCode'>159</Data><Data Name='Vazio'/>\
            <Data Name='Texto'>a &lt;b&gt; &amp; c&#13;&#x41; &x</Data></EventData></Event>";
        let event = parse(text).unwrap();
        assert_eq!((event.provider.as_str(), event.id, event.record, event.process), ("Microsoft-Windows-Kernel-Power", 41, 77, 4));
        assert_eq!(event.time, crate::facts::filetime(2026, 12, 24, 10, 20, 30));
        assert_eq!((event.number("BugcheckCode"), event.get("Vazio"), event.get("texto"), event.get("nada")), (Some(159), "", "a <b> & c\rA &x", ""));
    }

    #[test]
    fn um_evento_antigo_e_um_de_usuario() {
        let system = "<System><Provider Name=\"Application Error\"/><EventID Qualifiers='0'>1000</EventID><TimeCreated SystemTime=\"2026-01-02T03:04:05Z\"/></System>";
        let old = parse(&format!("<Event>{system}<EventData><Data>a.exe</Data><Data></Data><Data>0x10</Data></EventData></Event>")).unwrap();
        assert_eq!((old.provider.as_str(), old.id, old.at(0), old.at(1), number(old.at(2)), old.at(9)), ("Application Error", 1000, "a.exe", "", Some(16), ""));
        let user = parse(&format!("<Event>{system}<UserData><Info xmlns='y'><Program>b.exe</Program><Nada/><Codigo>7</Codigo></Info></UserData></Event>")).unwrap();
        assert_eq!((user.get("Program"), user.number("Codigo"), user.data.len()), ("b.exe", Some(7), 2));
        assert_eq!((parse("<Event/>"), parse("<Event><System><EventID>x</EventID></System></Event>")), (None, None));
    }

    #[test]
    fn o_motivo_na_frase() {
        let told = |text: &str| Event { told: text.to_string(), ..Default::default() }.reason().to_string();
        assert_eq!(told("O sistema está entrando em suspensão.\r\n\r\nMotivo da Suspensão: Botão ou Tampa\r\n"), "Botão ou Tampa");
        assert_eq!((told("sem motivo"), told("")), (String::new(), String::new()));
    }

    #[test]
    fn o_filtro() {
        assert_eq!(filter(&[("A", &[1, 2]), ("B", &[3])], 1), "*[System[((Provider[@Name='A'] and (EventID=1 or EventID=2)) or (Provider[@Name='B'] and (EventID=3))) and TimeCreated[timediff(@SystemTime) <= 86400000]]]");
        assert_eq!(filter(&[("A", &[1])], 0), "*[System[((Provider[@Name='A'] and (EventID=1)))]]");
    }
}
