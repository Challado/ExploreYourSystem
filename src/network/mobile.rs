//! Rede celular: o modem, o chip e a operadora, pelo serviço de banda larga móvel.

use windows::Win32::NetworkManagement::MobileBroadband::{IMbnInterface, IMbnRadio, IMbnRegistration, IMbnSignal, MBN_INTERFACE_CAPS};
use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetUBound};
use windows::core::{BSTR, Interface};

use windows::Networking::NetworkOperators::{IMobileBroadbandModemStatics, MobileBroadbandModem};

use super::{Entry, Line, MOBILE, facts, line};

/// As tecnologias de dados de uma soma de sinais, da mais nova para a mais antiga.
pub fn technologies(class: u32) -> String {
    const ALL: [(u32, &str); 15] = [
        (0x80, "5G"),
        (0x40, "5G (apoiado no 4G)"),
        (0x20, "4G (LTE)"),
        (0x10, "3G (HSUPA)"),
        (0x08, "3G (HSDPA)"),
        (0x04, "3G (UMTS)"),
        (0x02, "2G (EDGE)"),
        (0x01, "2G (GPRS)"),
        (0x40_0000, "UMB"),
        (0x20_0000, "EV-DO Rev. B"),
        (0x08_0000, "1xEV-DV"),
        (0x04_0000, "EV-DO Rev. A"),
        (0x02_0000, "EV-DO"),
        (0x10_0000, "3xRTT"),
        (0x01_0000, "1xRTT"),
    ];
    ALL.iter().filter(|(bit, _)| class & bit != 0).map(|(_, name)| *name).collect::<Vec<_>>().join(", ")
}

fn ready(state: i32) -> (&'static str, &'static str) {
    match state {
        0 => ("Modem desligado", ""),
        1 => ("Pronto", ""),
        2 => ("Sem chip", ""),
        3 => ("Chip com defeito", ""),
        4 => ("Falhou", ""),
        5 => ("Chip sem linha ativada", ""),
        6 => ("Bloqueado", "pede o PIN do chip"),
        7 => ("Bloqueado", "o PIN foi errado demais: pede o código de desbloqueio (PUK)"),
        8 => ("Sem perfil no eSIM", ""),
        _ => ("", ""),
    }
}

fn register(state: i32) -> &'static str {
    match state {
        1 => "Fora da rede",
        2 => "Procurando a rede",
        3 => "Na rede da operadora",
        4 => "Em roaming",
        5 => "Na rede de uma parceira",
        6 => "Recusado pela operadora",
        _ => "",
    }
}

/// A taxa de erros da telefonia, de 0 a 7: até quantos por cento dos bits.
fn errors(level: u32) -> &'static str {
    ["menos de 0,2 %", "0,2–0,4 %", "0,4–0,8 %", "0,8–1,6 %", "1,6–3,2 %", "3,2–6,4 %", "6,4–12,8 %", "mais de 12,8 %"].get(level as usize).copied().unwrap_or("")
}

fn text(asked: windows::core::Result<BSTR>) -> String {
    asked.map_or(String::new(), |text| String::from_utf16_lossy(&text))
}

fn modem(mobile: &IMbnInterface) -> Vec<Entry> {
    let (mut now, mut own) = (Vec::new(), Vec::new());
    // SAFETY: só perguntas; os textos que vêm são soltos por quem os recebe.
    unsafe {
        if let Ok(state) = mobile.GetReadyState() {
            let (state, detail) = ready(state.0);
            now.push(line("Estado", state, detail));
        }
        if let Ok(home) = mobile.GetHomeProvider() {
            now.push(line("Operadora do chip", String::from_utf16_lossy(&home.providerName), String::from_utf16_lossy(&home.providerID)));
        }
        if let Ok(registration) = mobile.cast::<IMbnRegistration>() {
            if let Ok(state) = registration.GetRegisterState() {
                now.push(line("Registro", register(state.0), ""));
            }
            now.push(line("Operadora em uso", text(registration.GetProviderName()), text(registration.GetProviderID())));
            now.push(line("Tecnologia em uso", registration.GetCurrentDataClass().map_or(String::new(), technologies), ""));
            now.push(line("Tecnologias da rede", registration.GetAvailableDataClasses().map_or(String::new(), technologies), ""));
            now.push(line("Aviso da operadora", text(registration.GetRoamingText()), ""));
            for (item, code) in [("Erro ao entrar na rede", registration.GetRegistrationNetworkError()), ("Erro ao entrar na rede de dados", registration.GetPacketAttachNetworkError())] {
                if let Ok(code) = code
                    && code != 0
                {
                    now.push(line(item, format!("código {code}"), ""));
                }
            }
        }
        if let Ok(signal) = mobile.cast::<IMbnSignal>() {
            if let Ok(level) = signal.GetSignalStrength()
                && level <= 31
            {
                now.push(line("Sinal", format!("{} %", level * 100 / 31), format!("{} dBm", level as i32 * 2 - 113)));
            }
            if let Ok(level) = signal.GetSignalError() {
                now.push(line("Erros no sinal", errors(level), ""));
            }
        }
        if let Ok(connection) = mobile.GetConnection() {
            let (mut state, mut profile) = (Default::default(), BSTR::new());
            if connection.GetConnectionState(&mut state, &mut profile).is_ok() {
                let state = ["", "Conectada", "Conectando", "Desconectada", "Desconectando"].get(state.0 as usize).copied().unwrap_or("");
                now.push(line("Conexão de dados", state, String::from_utf16_lossy(&profile)));
            }
        }
        if let Ok(radio) = mobile.cast::<IMbnRadio>() {
            let on = |on: i32| if on == 1 { "Ligado" } else { "Desligado" };
            if let Ok(state) = radio.SoftwareRadioState() {
                own.push(line("Rádio no Windows", on(state.0), "o botão da rede celular e o modo avião"));
            }
            if let Ok(state) = radio.HardwareRadioState() {
                own.push(line("Rádio na chave do aparelho", on(state.0), "a chave ou a tecla do notebook"));
            }
        }
        let mut caps = MBN_INTERFACE_CAPS::default();
        if mobile.GetInterfaceCapability(&mut caps).is_ok() {
            own.push(line("Fabricante do modem", String::from_utf16_lossy(&caps.manufacturer), ""));
            own.push(line("Modelo do modem", String::from_utf16_lossy(&caps.model), ""));
            own.push(line("Programa interno do modem", String::from_utf16_lossy(&caps.firmwareInfo), ""));
            own.push(line("Tecnologias do modem", technologies(caps.dataClass), ""));
            own.push(line("Número do modem (IMEI)", String::from_utf16_lossy(&caps.deviceID), "identifica o aparelho: não o publique"));
        }
        if let Ok(subscriber) = mobile.GetSubscriberInformation() {
            own.push(line("Número do chip (ICCID)", text(subscriber.SimIccID()), "identifica o chip: não o publique"));
            own.push(line("Assinante (IMSI)", text(subscriber.SubscriberID()), "identifica a linha: não o publique"));
            if let Ok(list) = subscriber.TelephoneNumbers() {
                for index in 0..=SafeArrayGetUBound(list, 1).unwrap_or(-1) {
                    let mut number = BSTR::new();
                    if SafeArrayGetElement(list, &index, &mut number as *mut _ as *mut _).is_ok() {
                        own.push(line("Telefone da linha", String::from_utf16_lossy(&number), ""));
                    }
                }
                let _ = SafeArrayDestroy(list);
            }
        }
    }
    let mut out = facts(MOBILE, "", now);
    out.extend(facts(MOBILE, "Modem e chip", own));
    out
}

/// O que cada modem diz, pelo identificador da placa.
pub fn cards() -> Vec<(String, Vec<Entry>)> {
    let modems = crate::sensors::mobiles().unwrap_or_default();
    modems.iter().filter_map(|mobile| Some((String::from_utf16_lossy(&unsafe { mobile.InterfaceID() }.ok()?), modem(mobile)))).collect()
}

// --- As antenas -------------------------------------------------------------------------

/// Uma antena que o modem ouve.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    /// 5G ou 4G.
    kind: &'static str,
    /// É por ela que o aparelho fala.
    serving: bool,
    /// Força e qualidade do sinal de referência (RSRP e RSRQ), e a folga sobre o ruído.
    power: Option<f64>,
    quality: Option<f64>,
    noise: Option<f64>,
    id: Option<i32>,
    channel: Option<i32>,
}

impl Cell {
    /// Os números que fazem sentido: um modem que não sabe manda qualquer coisa.
    fn power(&self) -> Option<f64> {
        self.power.filter(|dbm| (-157.0..=-30.0).contains(dbm))
    }

    fn detail(&self) -> String {
        let decibels = |value: f64| format!("{value:.0} dB");
        [
            self.kind.to_string(),
            self.quality.filter(|db| (-43.0..=20.0).contains(db)).map_or(String::new(), |db| format!("qualidade {}", decibels(db))),
            self.noise.filter(|db| (-23.0..=40.0).contains(db)).map_or(String::new(), |db| format!("folga sobre o ruído {}", decibels(db))),
            self.channel.filter(|channel| *channel > 0).map_or(String::new(), |channel| format!("canal {channel}")),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }

    fn line(&self) -> Option<Line> {
        let power = format!("{:.0} dBm", self.power()?);
        let name = if self.serving { "Sinal da antena em uso (RSRP)".to_string() } else { self.id.map_or("Antena vizinha".to_string(), |id| format!("Antena vizinha {id}")) };
        Some(line(name, power, self.detail()))
    }
}

/// O modem do Windows e as antenas que ele ouve (do Windows 10 em diante). Demora: só em
/// thread própria.
pub fn cells() -> Option<(String, Vec<Cell>)> {
    let factory = crate::compat::winrt_factory("Windows.Networking.NetworkOperators.MobileBroadbandModem", &IMobileBroadbandModemStatics::IID)?;
    // SAFETY: a fábrica veio com a interface pedida; a tabela dela é a do tipo.
    let modem = unsafe {
        let factory = IMobileBroadbandModemStatics::from_raw(factory);
        let mut modem = std::ptr::null_mut();
        if (Interface::vtable(&factory).GetDefault)(Interface::as_raw(&factory), &mut modem).is_err() || modem.is_null() {
            return None;
        }
        MobileBroadbandModem::from_raw(modem)
    };
    let network = modem.CurrentNetwork().ok()?;
    let card = network.NetworkAdapter().and_then(|adapter| adapter.NetworkAdapterId()).ok()?;
    let found = wait!(network.GetCellsInfoAsync())?;
    let mut out = Vec::new();
    macro_rules! hear {
        ($list:expr, $kind:literal, $serving:literal, $noise:expr) => {
            if let Ok(list) = $list {
                for cell in (0..list.Size().unwrap_or(0).min(64)).filter_map(|index| list.GetAt(index).ok()) {
                    out.push(Cell {
                        kind: $kind,
                        serving: $serving,
                        power: cell.ReferenceSignalReceivedPowerInDBm().and_then(|value| value.Value()).ok(),
                        quality: cell.ReferenceSignalReceivedQualityInDBm().and_then(|value| value.Value()).ok(),
                        noise: $noise(&cell),
                        id: cell.PhysicalCellId().and_then(|value| value.Value()).ok(),
                        channel: cell.ChannelNumber().and_then(|value| value.Value()).ok(),
                    });
                }
            }
        };
    }
    use windows::Networking::NetworkOperators::{MobileBroadbandCellLte, MobileBroadbandCellNR};
    let clean = |cell: &MobileBroadbandCellNR| cell.SignalToNoiseRatioInDB().and_then(|value| value.Value()).ok();
    let unknown = |_: &MobileBroadbandCellLte| None;
    hear!(found.ServingCellsNR(), "5G", true, clean);
    hear!(found.ServingCellsLte(), "4G (LTE)", true, unknown);
    hear!(found.NeighboringCellsNR(), "5G", false, clean);
    hear!(found.NeighboringCellsLte(), "4G (LTE)", false, unknown);
    Some((format!("{{{card:?}}}"), out))
}

/// A antena em uso mais forte: a placa, a força em dBm e o resto em palavras.
pub fn strongest() -> Option<(String, f64, String)> {
    let (card, cells) = cells()?;
    let (power, cell) = cells.iter().filter(|cell| cell.serving).filter_map(|cell| Some((cell.power()?, cell))).max_by(|a, b| a.0.total_cmp(&b.0))?;
    Some((card, power, cell.detail()))
}

/// As antenas, na placa do modem.
pub fn antennas() -> Vec<(String, Vec<Entry>)> {
    cells().map_or_else(Vec::new, |(card, cells)| vec![(card, facts(MOBILE, "Antenas", cells.iter().filter_map(Cell::line).collect()))])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_antenas() {
        let cell = Cell { kind: "4G (LTE)", serving: true, power: Some(-98.0), quality: Some(-11.0), id: Some(212), channel: Some(1300), ..Default::default() };
        assert_eq!(cell.line(), Some(line("Sinal da antena em uso (RSRP)", "-98 dBm", "4G (LTE) · qualidade -11 dB · canal 1300")));
        assert_eq!(Cell { serving: false, ..cell.clone() }.line().unwrap().item, "Antena vizinha 212");
        // O que o modem não sabe vem fora da escala.
        assert_eq!(Cell { power: Some(0.0), ..cell }.line(), None);
    }

    #[test]
    fn tecnologias_e_erros() {
        assert_eq!(technologies(0x60), "5G (apoiado no 4G), 4G (LTE)");
        assert_eq!(technologies(0), "");
        assert_eq!([errors(0), errors(7), errors(99)], ["menos de 0,2 %", "mais de 12,8 %", ""]);
    }
}
