//! O que o Windows anotou contra os drivers e os dispositivos: o driver que não carregou para
//! um dispositivo, o dispositivo que não conseguiu iniciar, e o driver que ele barrou.

use std::collections::HashMap;
use std::time::Duration;

use crate::eventlog::Event;

/// Quantas vezes, quando foi a última e o que houve.
type Count = (usize, String, &'static str);

#[derive(Default)]
pub struct Blame {
    /// Pelo identificador do dispositivo, em minúsculas.
    devices: HashMap<String, Count>,
    /// Pelo nome curto do driver.
    drivers: HashMap<String, Count>,
    /// Pelo nome do arquivo: os que o Windows não deixou abrir.
    pub blocked: HashMap<String, Count>,
}

const PNP: &str = "*[System[Provider[@Name='Microsoft-Windows-Kernel-PnP'] and (EventID=219)]]";
const START: &str = "*[System[(EventID=411)]]";
/// A assinatura que não confere, o driver da lista de bloqueio e o que a regra do computador barra.
const INTEGRITY: &str = "*[System[(EventID=3001 or EventID=3004 or EventID=3023 or EventID=3033 or EventID=3077)]]";

fn add(all: &mut HashMap<String, Count>, name: &str, event: &Event, what: &'static str) {
    if !name.is_empty() {
        all.entry(name.to_lowercase()).or_insert_with(|| (0, event.when(), what)).0 += 1;
    }
}

impl Blame {
    pub fn read() -> Self {
        let ask = |channel, filter| crate::eventlog::query_within(channel, filter, 2000, Duration::from_secs(3)).map_or_else(Vec::new, |(events, _)| events);
        let mut out = Self::default();
        out.refused(&ask("System", PNP));
        out.failed(&ask("Microsoft-Windows-Kernel-PnP/Configuration", START));
        out.barred(&ask("Microsoft-Windows-CodeIntegrity/Operational", INTEGRITY));
        out
    }

    /// Os 219: qual dado é o driver ("\Driver\WudfRd") e qual é o dispositivo se vê pelo valor.
    fn refused(&mut self, events: &[Event]) {
        for event in events {
            let named = |value: &str| value.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("\\Driver\\"));
            for name in ["DriverName", "FailureName"].map(|name| event.get(name)) {
                if named(name) {
                    add(&mut self.drivers, &name[8..], event, "não foi carregado para um dispositivo");
                } else {
                    add(&mut self.devices, name, event, "o driver não foi carregado");
                }
            }
        }
    }

    /// Os 411: o dispositivo, o driver e o serviço dele.
    fn failed(&mut self, events: &[Event]) {
        for event in events {
            add(&mut self.devices, event.get("DeviceInstanceId"), event, "não conseguiu iniciar");
            add(&mut self.drivers, event.get("ServiceName"), event, "um dispositivo dele não conseguiu iniciar");
        }
    }

    /// Só os drivers: o mesmo registro fala também dos programas.
    fn barred(&mut self, events: &[Event]) {
        for event in events {
            let what = match event.id {
                3023 => "o Windows o bloqueia por ter defeitos conhecidos",
                3033 | 3077 => "uma regra do computador não o deixou abrir",
                _ => "a assinatura dele não confere",
            };
            let file = event.data.iter().map(|(_, value)| value.trim()).find(|value| value.to_lowercase().ends_with(".sys"));
            add(&mut self.blocked, file.map_or("", |path| path.rsplit('\\').next().unwrap_or(path)), event, what);
        }
    }

    pub fn device(&self, id: &str) -> String {
        self.devices.get(&id.to_lowercase()).map_or(String::new(), told)
    }

    pub fn driver(&self, short: &str, file: &str) -> Vec<String> {
        [self.blocked.get(&file.to_lowercase()), self.drivers.get(&short.to_lowercase())].into_iter().flatten().map(told).collect()
    }
}

/// Com as mesmas palavras do que o Gerenciador de Serviços anota.
fn told((count, last, what): &Count) -> String {
    if *count == 1 { format!("1, em {last}; {what}") } else { format!("{count}, a última em {last}; {what}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_o_windows_anotou() {
        let event = |id: u32, data: &[(&str, &str)]| Event { id, time: 133_800_000_000_000_000, data: data.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() };
        let mut blame = Blame::default();
        blame.refused(&[event(219, &[("DriverName", "USB\\VID_1\\5"), ("FailureName", "\\Driver\\WudfRd")]), event(219, &[("DriverName", "USB\\VID_1\\5"), ("FailureName", "\\Driver\\WudfRd")])]);
        blame.failed(&[event(411, &[("DeviceInstanceId", "PCI\\VEN_8086\\3"), ("ServiceName", "e1d"), ("Problem", "0xA")])]);
        blame.barred(&[event(3077, &[("File Name", "\\Device\\HarddiskVolume3\\Windows\\System32\\drivers\\Velho.sys"), ("Process Name", "System")]), event(3033, &[("FileNameBuffer", "\\Device\\HarddiskVolume3\\x.dll")])]);
        assert!(blame.device("usb\\vid_1\\5").starts_with("2, a última em ") && blame.device("USB\\VID_1\\5").ends_with("; o driver não foi carregado"));
        assert!(blame.device("PCI\\VEN_8086\\3").ends_with("; não conseguiu iniciar") && blame.device("x").is_empty());
        assert!(blame.driver("WudfRd", "wudfrd.sys")[0].ends_with("; não foi carregado para um dispositivo"));
        assert_eq!((blame.driver("e1d", "velho.sys").len(), blame.blocked.len()), (2, 1));
    }
}
