//! O que o Windows já anotou de cada disco e de cada volume no registro de eventos: erros,
//! reinícios da controladora, danos no sistema de arquivos, a última otimização e os discos
//! que já estiveram neste computador. É lento para reler: uma vez ao abrir e no F5.

use super::{Line, line};
use crate::eventlog::{Event, query, since};
use crate::perf::thousands;

/// O que os defeitos de disco querem dizer, pelo número do evento.
const DISK_FAULTS: [(u32, &str, &str); 7] = [
    (7, "Setores defeituosos", "o disco não conseguiu ler: copie o que importa"),
    (11, "Erros da controladora", "cabo, conector, energia ou o próprio disco"),
    (51, "Erros ao paginar", "falhou ao trocar memória com o disco"),
    (52, "Avisos de falha próxima", "o próprio disco avisou: faça uma cópia do que importa"),
    (153, "Pedidos repetidos", "o disco demorou ou errou, e o Windows pediu de novo"),
    (154, "Falhas de hardware", "o disco respondeu com defeito"),
    (157, "Retiradas sem aviso", "sumiu com o Windows ligado: cabo, energia ou desconexão"),
];

/// Um defeito para o Histórico: o que foi, onde e o que quer dizer.
pub struct Noted {
    pub name: &'static str,
    pub about: &'static str,
    pub place: String,
    /// É do volume (o sistema de arquivos), e não do disco.
    pub volume: bool,
}

const RESETS: (&str, &str) = ("Reinícios da controladora", "um disco dela parou de responder: cabo, energia ou o próprio disco");
const DAMAGE: (&str, &str) = ("Danos no sistema de arquivos", "o Windows achou uma estrutura estragada; vale conferir com o chkdsk");
const LATE: (&str, &str) = ("Falhas ao gravar o diário", "o Windows não conseguiu gravar a tabela de arquivos na hora");

/// O 98 também diz que está tudo bem; só com ação pedida é defeito.
fn damaged(event: &Event) -> bool {
    event.id == 55 || event.id == 98 && event.number("CorruptionActionState").is_some_and(|state| state != 0)
}

/// O que um evento quer dizer, sozinho.
fn noted_of(event: &Event) -> Option<Noted> {
    if PORTS.contains(&event.provider.as_str()) {
        return Some(Noted { name: RESETS.0, about: RESETS.1, place: event.provider.clone(), volume: false });
    }
    if event.provider == "disk" {
        let (_, name, about) = DISK_FAULTS.iter().find(|(id, ..)| *id == event.id)?;
        return Some(Noted { name, about, place: disk_number(event).map_or(String::new(), |number| format!("disco {number}")), volume: false });
    }
    let (name, about) = if damaged(event) { DAMAGE } else if matches!(event.id, 137 | 140) { LATE } else { return None };
    // A letra, se ele a traz; senão, o nome do dispositivo.
    let letter = |value: &&str| value.trim_end_matches('\\').len() == 2 && value.as_bytes()[1] == b':';
    let values = || event.data.iter().map(|(_, value)| value.trim());
    let place = values().find(letter).or_else(|| values().find(|value| names_volume(value))).unwrap_or("").to_string();
    Some(Noted { name, about, place, volume: true })
}

/// Os defeitos dos últimos dias, um a um.
pub fn noted(days: u64, limit: usize) -> Vec<(Event, Noted)> {
    let ids = DISK_FAULTS.map(|(id, ..)| id);
    let mut sources: Vec<(&str, &[u32])> = vec![("disk", &ids), ("Ntfs", &[55, 98, 137, 140]), ("Microsoft-Windows-Ntfs", &[55, 98, 137, 140])];
    sources.extend(PORTS.map(|port| (port, &[129u32][..])));
    // O Windows recusa um filtro com perguntas demais: vão aos poucos.
    let events = sources.chunks(3).flat_map(|some| query("System", &crate::eventlog::filter(some, days), limit).unwrap_or_default());
    events.filter_map(|event| noted_of(&event).map(|about| (event, about))).collect()
}

/// Quem fala com os discos: o evento 129 é dele.
const PORTS: [&str; 14] = ["storahci", "stornvme", "msahci", "UASPStor", "iaStorA", "iaStorAC", "iaStorAVC", "iaStorV", "iaStorVD", "iaStor", "amd_sata", "amdsata", "nvstor", "secnvme"];

#[derive(Default)]
pub struct Journal {
    /// Desde quando o registro do sistema vai; "" = não se deixou ler.
    since: String,
    disks: Vec<Event>,
    ports: Vec<Event>,
    volumes: Vec<Event>,
    /// As otimizações, do registro dos aplicativos.
    tuned: Vec<Event>,
    /// Cada vez que um disco chegou.
    arrivals: Vec<Event>,
}

/// "EventID=7 or EventID=11".
fn any(ids: &[u32]) -> String {
    ids.iter().map(|id| format!("EventID={id}")).collect::<Vec<_>>().join(" or ")
}

fn from(names: &[&str]) -> String {
    format!("Provider[{}]", names.iter().map(|name| format!("@Name='{name}'")).collect::<Vec<_>>().join(" or "))
}

impl Journal {
    pub fn read() -> Self {
        const MOST: usize = 5000;
        let read = |channel: &str, filter: &str| query(channel, &format!("*[System[{filter}]]"), MOST).unwrap_or_default();
        let system = |filter: String| read("System", &filter);
        Self {
            since: since("System"),
            disks: system(format!("{} and ({})", from(&["disk"]), any(&DISK_FAULTS.map(|(id, ..)| id)))),
            ports: system(format!("{} and (EventID=129)", from(&PORTS))),
            volumes: system(format!("{} and ({})", from(&["Ntfs", "Microsoft-Windows-Ntfs"]), any(&[55, 98, 137, 140]))),
            tuned: read("Application", &format!("{} and (EventID=258)", from(&["Microsoft-Windows-Defrag", "Defrag"]))),
            arrivals: read("Microsoft-Windows-Partition/Diagnostic", "EventID=1006"),
        }
    }

    /// Os defeitos de um disco, pelo número dele e pela porta ("\\Device\\RaidPort0").
    pub fn of_disk(&self, number: u32, port: &str) -> Vec<Line> {
        if self.since.is_empty() {
            return vec![line("Erros registrados pelo Windows", crate::sensors::NOT_REPORTED, "o registro de eventos não se deixou ler")];
        }
        let own: Vec<&Event> = self.disks.iter().filter(|event| disk_number(event) == Some(number)).collect();
        let mut out = vec![line(
            "Erros registrados pelo Windows",
            if own.is_empty() { "Nenhum".to_string() } else { thousands(own.len() as u64) },
            format!("do disco {number}; o registro vem desde {}, e o número de um disco pode mudar de uma partida para outra", self.since),
        )];
        for (id, name, about) in DISK_FAULTS {
            out.extend(counted(name, about, own.iter().copied().filter(|event| event.id == id)));
        }
        let same = |event: &&Event| !port.is_empty() && event.data.iter().any(|(_, value)| value.trim_end_matches('\0').eq_ignore_ascii_case(port));
        out.extend(counted(RESETS.0, RESETS.1, self.ports.iter().filter(same)));
        out
    }

    /// O que houve com um volume: a letra ("C:"), o nome do dispositivo e o identificador.
    pub fn of_volume(&self, letter: &str, device: &str, id: &str) -> Vec<Line> {
        let mut out = Vec::new();
        let own: Vec<&Event> = self.volumes.iter().filter(|event| about_volume(event, letter, device, id)).collect();
        out.extend(counted(DAMAGE.0, DAMAGE.1, own.iter().copied().filter(|event| damaged(event))));
        out.extend(counted(LATE.0, LATE.1, own.iter().copied().filter(|event| matches!(event.id, 137 | 140))));
        if let Some(last) = self.tuned.iter().find(|event| about_volume(event, letter, device, id)) {
            // O nome da operação já vem no idioma do Windows.
            let kind = last.data.iter().map(|(_, value)| value.trim()).find(|value| value.len() > 2 && !names_volume(value) && value.chars().any(char::is_alphabetic)).unwrap_or("");
            out.push(line("Última otimização", last.when(), kind));
        }
        out
    }

    /// Os discos que já estiveram aqui: um por número de série, do mais recente ao mais
    /// antigo. `present`: os de agora, que não contam de novo.
    pub fn past(&self, present: &[(String, String)]) -> Vec<Line> {
        struct Known<'a> {
            event: &'a Event,
            first: i64,
        }
        let mut found: Vec<(String, Known)> = Vec::new();
        for event in &self.arrivals {
            // Sem tamanho é a partida, não a chegada.
            if event.number("Capacity").unwrap_or(0) == 0 {
                continue;
            }
            let key = format!("{}|{}", event.get("Model").trim(), event.get("SerialNumber").trim());
            match found.iter_mut().find(|(known, _)| *known == key) {
                Some((_, known)) => known.first = known.first.min(event.time),
                None => found.push((key, Known { event, first: event.time })),
            }
        }
        let mut out = Vec::new();
        for (_, Known { event, first }) in found {
            let (maker, model, serial) = (event.get("Manufacturer").trim(), event.get("Model").trim(), event.get("SerialNumber").trim());
            if present.iter().any(|(own, number)| !model.is_empty() && own.contains(model) && (serial.is_empty() || same_serial(number, serial))) {
                continue;
            }
            let name = [Some(maker).filter(|maker| *maker != "NULL"), Some(model).filter(|model| *model != "NULL")].into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
            let first = crate::process::local_time(first);
            let mut about = vec![format!("último uso em {}", event.when())];
            if first != event.when() {
                about.push(format!("o primeiro, em {first}"));
            }
            if !serial.is_empty() && serial != "NULL" {
                about.push(format!("série {serial}"));
            }
            let size = event.number("Capacity").unwrap_or(0);
            out.push(line(if name.is_empty() { "Sem nome" } else { &name }, crate::sensors::amount(size as f64), about.join(" · ")));
        }
        out
    }
}

/// A série às vezes vem com espaços, ponto no fim ou zeros na frente.
fn same_serial(a: &str, b: &str) -> bool {
    let clean = |text: &str| text.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    let (a, b) = (clean(a), clean(b));
    !a.is_empty() && !b.is_empty() && (a.ends_with(&b) || b.ends_with(&a))
}

/// Uma linha com a contagem e o último, ou nenhuma se não houve.
fn counted<'a>(name: &str, about: &str, events: impl Iterator<Item = &'a Event>) -> Option<Line> {
    let (mut count, mut last) = (0u64, None::<&Event>);
    for event in events {
        count += 1;
        last = last.filter(|known| known.time >= event.time).or(Some(event));
    }
    last.map(|last| line(name, thousands(count), format!("{about}; o último em {}", last.when())))
}

/// O número do disco de que o evento fala: "\\Device\\Harddisk1\\DR1".
fn disk_number(event: &Event) -> Option<u32> {
    event.data.iter().find_map(|(_, value)| {
        let rest = value.split("\\Harddisk").nth(1)?;
        rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
    })
}

/// O dado é o nome de um volume?
fn names_volume(value: &str) -> bool {
    let value = value.trim();
    value.starts_with('\\') || value.contains("Volume{") || value.contains(":)") || value.trim_end_matches('\\').len() == 2 && value.as_bytes().get(1) == Some(&b':')
}

/// A letra manda: o número do dispositivo muda de uma partida para outra.
fn about_volume(event: &Event, letter: &str, device: &str, id: &str) -> bool {
    let values = || event.data.iter().map(|(_, value)| value.trim().trim_end_matches('\\'));
    let is_letter = |value: &str| value.len() == 2 && value.ends_with(':');
    // "Dados (D:)" é como a otimização diz.
    let inside = |value: &str| !letter.is_empty() && value.to_uppercase().ends_with(&format!("({})", letter.to_uppercase()));
    if values().any(|value| is_letter(value) || value.ends_with(":)")) {
        return values().any(|value| !letter.is_empty() && value.eq_ignore_ascii_case(letter) || inside(value));
    }
    let unique = id.trim_end_matches('\\').rsplit('\\').next().unwrap_or("").to_lowercase();
    values().any(|value| !device.is_empty() && value.eq_ignore_ascii_case(device) || !unique.is_empty() && value.to_lowercase().contains(&unique))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: u32, time: i64, data: &[(&str, &str)]) -> Event {
        Event { provider: "x".into(), id, time, data: data.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn erros_de_cada_disco() {
        let journal = Journal {
            since: "01/01/2026".into(),
            disks: vec![event(7, 9, &[("", r"\Device\Harddisk1\DR1")]), event(153, 5, &[("", r"\Device\Harddisk10\DR4"), ("", "0x10")]), event(7, 8, &[("", r"\Device\Harddisk1\DR1")]), event(51, 1, &[("", "nada")])],
            ports: vec![event(129, 3, &[("", r"\Device\RaidPort1")])],
            ..Default::default()
        };
        let values = |number, port: &str| journal.of_disk(number, port).into_iter().map(|l| format!("{}={}", l.item, l.value)).collect::<Vec<_>>();
        assert_eq!(values(1, r"\Device\RaidPort1"), ["Erros registrados pelo Windows=2", "Setores defeituosos=2", "Reinícios da controladora=1"]);
        assert_eq!(values(10, r"\Device\RaidPort0"), ["Erros registrados pelo Windows=1", "Pedidos repetidos=1"]);
        assert_eq!(values(0, ""), ["Erros registrados pelo Windows=Nenhum"]);
        // Sem o registro não se diz "nenhum".
        assert_eq!(Journal::default().of_disk(0, "")[0].value, crate::sensors::NOT_REPORTED);
    }

    #[test]
    fn o_que_houve_com_um_volume() {
        let id = r"\\?\Volume{11111111-2222-3333-4444-555555555555}";
        let journal = Journal {
            volumes: vec![
                event(98, 9, &[("DriveName", "C:"), ("DeviceName", r"\Device\HarddiskVolume3"), ("CorruptionActionState", "0")]),
                event(98, 8, &[("DriveName", "D:"), ("DeviceName", r"\Device\HarddiskVolume3"), ("CorruptionActionState", "2")]),
                event(140, 7, &[("VolumeId", id), ("DeviceName", r"\Device\HarddiskVolume9")]),
            ],
            tuned: vec![event(258, 6, &[("", "retrim"), ("", "(C:)")]), event(258, 5, &[("", "desfragmentação"), ("", "Dados (D:)")]), event(258, 4, &[("", "análise"), ("", id)])],
            ..Default::default()
        };
        let values = |letter: &str, device: &str| journal.of_volume(letter, device, id).into_iter().map(|l| format!("{}={}", l.item, if l.item.starts_with("Última") { l.detail } else { l.value })).collect::<Vec<_>>();
        // A letra do evento vale mais que o número do dispositivo.
        assert_eq!(values("C:", r"\Device\HarddiskVolume3"), ["Falhas ao gravar o diário=1", "Última otimização=retrim"]);
        assert_eq!(values("D:", ""), ["Danos no sistema de arquivos=1", "Falhas ao gravar o diário=1", "Última otimização=desfragmentação"]);
        assert_eq!(values("", ""), ["Falhas ao gravar o diário=1", "Última otimização=análise"]);
    }

    #[test]
    fn cada_defeito_no_historico() {
        let of = |provider: &str, id, data: &[(&str, &str)]| noted_of(&Event { provider: provider.into(), ..event(id, 1, data) }).map(|one| (one.name, one.place, one.volume));
        assert_eq!(of("disk", 153, &[("", r"\Device\Harddisk2\DR2")]), Some(("Pedidos repetidos", "disco 2".into(), false)));
        assert_eq!(of("storahci", 129, &[]), Some((RESETS.0, "storahci".into(), false)));
        assert_eq!(of("Ntfs", 98, &[("DriveName", "D:"), ("DeviceName", r"\Device\HarddiskVolume3"), ("CorruptionActionState", "2")]), Some((DAMAGE.0, "D:".into(), true)));
        assert_eq!(of("Ntfs", 98, &[("DriveName", "D:"), ("CorruptionActionState", "0")]), None);
        assert_eq!(of("Microsoft-Windows-Ntfs", 140, &[("VolumeId", ""), ("DeviceName", r"\Device\HarddiskVolume9")]), Some((LATE.0, r"\Device\HarddiskVolume9".into(), true)));
    }

    #[test]
    fn discos_que_ja_estiveram_aqui() {
        let disk = |time, model: &str, serial: &str, size: &str| event(1006, time, &[("Manufacturer", "NULL"), ("Model", model), ("SerialNumber", serial), ("Capacity", size)]);
        let journal = Journal { arrivals: vec![disk(9 << 40, "Ultra", "AA1", "64000000000"), disk(8 << 40, "Ultra", "AA1", "0"), disk(5 << 40, "Ultra", "AA1", "64000000000"), disk(4 << 40, "WDC WD10", "WD-123", "1000204886016")], ..Default::default() };
        let past = journal.past(&[("WDC WD10".into(), "  wd-123".into())]);
        assert_eq!(past.len(), 1);
        assert!(past[0].item == "Ultra" && past[0].detail.contains("o primeiro, em") && past[0].detail.ends_with("série AA1"), "{past:?}");
        assert_eq!(journal.past(&[]).len(), 2);
    }
}
