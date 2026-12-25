//! Rede celular: o modem, o chip e a operadora, pelo serviço de banda larga móvel.

use windows::Win32::NetworkManagement::MobileBroadband::{IMbnInterface, IMbnRadio, IMbnRegistration, IMbnSignal, MBN_INTERFACE_CAPS};
use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetUBound};
use windows::core::{BSTR, Interface};

use super::{Entry, MOBILE, facts, line};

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
        7 => ("Modem bloqueado", "preso a uma operadora"),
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
    ["menos de 0,2 %", "de 0,2 a 0,4 %", "de 0,4 a 0,8 %", "de 0,8 a 1,6 %", "de 1,6 a 3,2 %", "de 3,2 a 6,4 %", "de 6,4 a 12,8 %", "mais de 12,8 %"].get(level as usize).copied().unwrap_or("")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tecnologias_e_erros() {
        assert_eq!(technologies(0x60), "5G (apoiado no 4G), 4G (LTE)");
        assert_eq!(technologies(0), "");
        assert_eq!([errors(0), errors(7), errors(99)], ["menos de 0,2 %", "mais de 12,8 %", ""]);
    }
}
