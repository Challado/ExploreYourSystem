//! O que o Windows já anotou de defeito do computador: os erros que o próprio hardware
//! acusou, por tipo e por quem errou. As telas azuis e os desligamentos no susto só são
//! contados aqui; uma por uma, estão no `crashes.rs`.

use super::{Line, line};
use crate::eventlog::{Event, query, since};
use crate::perf::thousands;

/// O nome, quem anota, o que se procura e o que dizer quando não há.
pub type Fault = (&'static str, &'static str, &'static str);

const FAULTS: [Fault; 3] = [
    ("Erros de hardware registrados", "Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (Level=1 or Level=2 or Level=3)", "Nenhum"),
    ("Telas azuis", "Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting'] and (EventID=1001)", "Nenhuma"),
    ("Desligamentos inesperados", "Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41)", "Nenhum"),
];

/// Quantos eventos de cada tipo valem a leitura.
const MOST: usize = 20_000;

/// Os eventos mais novos de um registro, até `most`; `None` se ele não abre.
fn search(channel: &str, filter: &str, most: usize) -> Option<Vec<Event>> {
    query(channel, &format!("*[System[{filter}]]"), most)
}

/// Quantos há e o mais novo; nada se nunca houve.
fn tally(channel: &str, filter: &str) -> Option<(String, Event)> {
    let events = search(channel, filter, MOST)?;
    let total = thousands(events.len() as u64);
    events.into_iter().next().map(|last| (total, last))
}

/// Duas linhas não podem ter o mesmo nome.
pub(super) fn apart(mut lines: Vec<Line>) -> Vec<Line> {
    let names = crate::sections::tell_apart(lines.iter().map(|l| l.item.clone()).collect());
    lines.iter_mut().zip(names).for_each(|(l, name)| l.item = name);
    lines
}

/// Os erros de hardware por tipo: o nome, o número do evento e de quem é.
const KINDS: [(&str, u32); 5] = [
    ("Erros do PCI Express corrigidos", 17),
    ("Erros graves do processador", 18),
    ("Erros do processador corrigidos", 19),
    ("Erros graves da memória", 46),
    ("Erros da memória corrigidos", 47),
];

/// Quem errou, pelo que o evento guarda. `device` acha o nome pelo lugar no PCI.
fn culprit(event: &Event, device: &dyn Fn((u32, u32, u32)) -> Option<String>) -> String {
    let number = |name: &str| event.number(name).map(|value| value as u32);
    let place = |names: [&str; 3]| Some((number(names[0])?, number(names[1])?, number(names[2])?));
    match event.id {
        17 => {
            // Atrás da porta está quem erra; a porta é só quem avisa.
            let far = place(["SecondaryBus", "SecondaryDevice", "SecondaryFunction"]).filter(|place| *place != (0, 0, 0)).and_then(device);
            let near = place(["Bus", "Device", "Function"]);
            far.or_else(|| near.and_then(device)).or_else(|| near.map(|(bus, device, function)| format!("barramento {bus}, dispositivo {device}, função {function}"))).unwrap_or_default()
        }
        18 | 19 => match (number("ApicId"), number("MCABank")) {
            (Some(core), Some(bank)) => format!("núcleo de número APIC {core}, banco {bank}"),
            _ => String::new(),
        },
        46 | 47 => event.number("PhysicalAddress").filter(|at| *at != 0).map(|at| format!("no endereço 0x{at:X}")).unwrap_or_default(),
        _ => String::new(),
    }
}

/// Os erros dos últimos dias, um a um, para o Histórico: o evento, o tipo e quem errou.
pub fn noted(days: u64, limit: usize) -> Vec<(Event, &'static str, String)> {
    let filter = format!("*[System[Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (Level=1 or Level=2 or Level=3) and TimeCreated[timediff(@SystemTime) <= {}]]]", days * 86_400_000);
    let named = |event: &Event| KINDS.iter().find(|(_, id)| *id == event.id).map_or("O computador acusou um erro", |(name, _)| *name);
    query("System", &filter, limit).unwrap_or_default().into_iter().map(|event| (named(&event), culprit(&event, &|_| None), event)).map(|(name, who, event)| (event, name, who)).collect()
}

pub(super) fn lines(device: &dyn Fn((u32, u32, u32)) -> Option<String>) -> Vec<Line> {
    let mut out: Vec<Line> = count("System", &FAULTS).into_iter().map(|(item, value, detail)| line(item, value, detail)).collect();
    // Só os tipos que já aconteceram: "nenhum" já está dito acima.
    for (name, id) in KINDS {
        let Some((total, last)) = tally("System", &format!("Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (EventID={id})")) else { continue };
        let who = culprit(&last, device);
        out.push(line(name, total, [who, format!("o último em {}", last.when())].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("; ")));
    }
    if let Some((total, last)) = tally("System", "Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=86 or EventID=88)") {
        out.push(line("Desligamentos por calor", total, format!("o último em {}", last.when())));
    }
    if let Some((total, last)) = tally("System", "Provider[@Name='Microsoft-Windows-Kernel-Processor-Power'] and (EventID=37)") {
        let detail = match last.number("CapDurationInSeconds") {
            Some(seconds) => format!("na última, por {}, em {}: calor, bateria ou carregador fraco", super::span(seconds), last.when()),
            None => format!("a última em {}: calor, bateria ou carregador fraco", last.when()),
        };
        out.push(line("Vezes em que o BIOS segurou o processador", total, detail));
    }
    let test = tally("System", "Provider[@Name='Microsoft-Windows-MemoryDiagnostics-Results'] and (EventID=1101 or EventID=1102 or EventID=1201 or EventID=1202)");
    if let Some((_, test)) = test {
        out.push(line("Teste de memória do Windows", if matches!(test.id, 1102 | 1202) { "Com erros" } else { "Sem erros" }, format!("em {}", test.when())));
    }
    out
}

/// O que o firmware declarou de cada processador lógico na última partida (evento 55): o grupo,
/// o número, a frequência nominal e a menor e a maior, em MHz, e quem escolhe a frequência.
pub(super) fn capabilities(processors: usize) -> Vec<Capability> {
    let events = search("System", "Provider[@Name='Microsoft-Windows-Kernel-Processor-Power'] and (EventID=55)", processors.min(1024)).unwrap_or_default();
    let mut out: Vec<Capability> = Vec::new();
    for event in &events {
        let Some(found) = capability(event) else { continue };
        // O mesmo de novo já é da partida anterior.
        if out.iter().any(|known| (known.group, known.number) == (found.group, found.number)) {
            break;
        }
        out.push(found);
    }
    out.sort_by_key(|c| (c.group, c.number));
    if out.len() == processors { out } else { Vec::new() }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Capability {
    pub group: u32,
    pub number: u32,
    pub nominal: u32,
    pub least: u32,
    pub most: u32,
    /// 1 = estados P, 2 = o teto do ACPI, 3 = CPPC.
    pub way: u32,
}

fn capability(event: &Event) -> Option<Capability> {
    let number = |name: &str| event.number(name).map(|value| value as u32);
    let nominal = number("NominalFrequency").filter(|mhz| (200..10_000).contains(mhz))?;
    let share = |name: &str| number(name).filter(|percent| (1..=1000).contains(percent)).map_or(0, |percent| nominal * percent / 100);
    Some(Capability { group: number("Group")?, number: number("Number")?, nominal, least: share("MinimumPerformancePercent"), most: share("MaximumPerformancePercent"), way: number("PerformanceImplementation").unwrap_or(0) })
}

/// Conta os eventos de um registro: o nome, quantos e desde quando.
pub fn count(channel: &str, faults: &[Fault]) -> Vec<(&'static str, String, String)> {
    // Sem o começo do registro, "nenhum" não quer dizer nada.
    let since = since(channel);
    if since.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (name, filter, none) in faults.iter().copied() {
        let Some(found) = search(channel, filter, MOST) else { continue };
        out.push(match found.first() {
            None => (name, none.to_string(), format!("o registro do Windows vem desde {since}")),
            Some(last) => (name, thousands(found.len() as u64), format!("o último em {}; o registro do Windows vem desde {since}", last.when())),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: u32, fields: &[(&str, &str)]) -> Event {
        Event { id, data: fields.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn falhas_desta_maquina() {
        for l in lines(&|_| None) {
            println!("{} = {} ({})", l.item, l.value, l.detail);
        }
    }

    #[test]
    fn quem_errou_e_o_que_o_nucleo_alcanca() {
        let pci = event(17, &[("Bus", "0x0"), ("Device", "0x1c"), ("Function", "0x0"), ("SecondaryBus", "0x3"), ("SecondaryDevice", "0x0"), ("SecondaryFunction", "0x0")]);
        assert_eq!(culprit(&pci, &|place| (place == (3, 0, 0)).then(|| "SSD".to_string())), "SSD");
        assert_eq!(culprit(&pci, &|_| None), "barramento 0, dispositivo 28, função 0");
        assert_eq!(culprit(&event(19, &[("ApicId", "6"), ("MCABank", "5")]), &|_| None), "núcleo de número APIC 6, banco 5");
        assert_eq!(culprit(&event(47, &[("PhysicalAddress", "0x1f00")]), &|_| None), "no endereço 0x1F00");
        let core = capability(&event(55, &[("Group", "0"), ("Number", "3"), ("NominalFrequency", "3400"), ("MaximumPerformancePercent", "145"), ("MinimumPerformancePercent", "16"), ("PerformanceImplementation", "3")]));
        assert_eq!(core, Some(Capability { group: 0, number: 3, nominal: 3400, least: 544, most: 4930, way: 3 }));
        assert_eq!(capability(&event(55, &[("Group", "0"), ("Number", "3")])), None);
    }
}
