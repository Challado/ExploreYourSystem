//! O Bluetooth do computador: o rádio (quem fez, a versão, o endereço) e os aparelhos que o
//! Windows já conhece. Nada é procurado no ar: só se lê o que ele guarda.

use windows::Win32::Devices::Bluetooth::{BLUETOOTH_DEVICE_INFO, BLUETOOTH_RADIO_INFO};
use windows::Win32::Foundation::SYSTEMTIME;

use super::{BLUETOOTH, Entry, Line, facts, line, yes_no};
use crate::compat;
use crate::sensors::{Handle, u16_at};

/// As perguntas ao driver do rádio (`IOCTL_BTH_GET_LOCAL_INFO`).
const LOCAL_INFO: u32 = 0x41_0000;

fn text(data: &[u16]) -> String {
    String::from_utf16_lossy(&data[..data.iter().position(|c| *c == 0).unwrap_or(data.len())]).trim().to_string()
}

/// "AA:BB:CC:DD:EE:FF", dos 48 bits de baixo.
fn address(value: u64) -> String {
    (0..6).rev().map(|byte| format!("{:02X}", value >> (byte * 8) & 0xFF)).collect::<Vec<_>>().join(":")
}

/// O fabricante do chip, pelo número que a associação do Bluetooth deu a ele.
fn maker(id: u16) -> &'static str {
    match id {
        0 => "Ericsson",
        2 => "Intel",
        4 => "Toshiba",
        6 => "Microsoft",
        8 => "Motorola",
        9 => "Infineon",
        10 => "Qualcomm (CSR)",
        13 => "Texas Instruments",
        15 => "Broadcom",
        29 | 0xB8 | 0xD7 => "Qualcomm",
        0x25 => "NXP",
        0x45 => "Atheros",
        0x46 => "MediaTek",
        0x48 => "Marvell",
        0x4C => "Apple",
        0x59 => "Nordic Semiconductor",
        0x5B => "Ralink",
        0x5D => "Realtek",
        0x131 => "Cypress",
        _ => "",
    }
}

/// A versão da norma pelo número que o rádio informa.
fn release(version: u8) -> Option<&'static str> {
    const NAMES: [&str; 19] = ["1.0b", "1.1", "1.2", "2.0 + EDR", "2.1 + EDR", "3.0 + HS", "4.0", "4.1", "4.2", "5.0", "5.1", "5.2", "5.3", "5.4", "6.0", "6.1", "6.2", "6.3", "7.0"];
    NAMES.get(version as usize).copied()
}

/// A versão, da resposta do driver: ela vem depois do fabricante e da revisão, que o Windows
/// também dá por outra via. Só vale se os dois conferem no lugar esperado.
fn version(d: &[u8], maker: u16, revision: u16) -> Option<u8> {
    // Estruturas alinhadas: 272 bytes do aparelho, os sinais, a versão do HCI e os recursos.
    const MAKER: usize = 288;
    (d.len() > MAKER + 4 && u16_at(d, MAKER) == maker && u16_at(d, MAKER + 2) == revision).then(|| d[MAKER + 4])
}

fn radio_lines(info: &BLUETOOTH_RADIO_INFO, local: Option<&[u8]>, seen: Option<bool>) -> Vec<Line> {
    let known = maker(info.manufacturer);
    let norm = local.and_then(|d| version(d, info.manufacturer, info.lmpSubversion)).and_then(release);
    // SAFETY: as duas formas do endereço ocupam os mesmos 8 bytes.
    let place = unsafe { info.address.Anonymous.ullLong };
    vec![
        line("Nome para os outros aparelhos", text(&info.szName), ""),
        line("Versão do Bluetooth", norm.unwrap_or(""), format!("revisão {:04X}h do chip", info.lmpSubversion)),
        line("Fabricante do chip", if known.is_empty() { format!("nº {}", info.manufacturer) } else { known.to_string() }, ""),
        line("Endereço do rádio", if place == 0 { String::new() } else { address(place) }, ""),
        line("Aparece para os outros aparelhos", seen.map_or("", yes_no), "quem procura por perto o encontra"),
    ]
}

/// O tipo de aparelho, da classe que ele declara: o grupo nos bits 8 a 12, e o detalhe abaixo.
fn kind(class: u32) -> &'static str {
    let minor = class >> 2 & 0x3F;
    match class >> 8 & 0x1F {
        1 => "computador",
        2 => "telefone",
        3 => "ponto de rede",
        4 => match minor {
            1 | 2 | 6 => "fone de ouvido",
            4 => "microfone",
            5 | 7 | 10 => "caixa de som",
            8 => "som do carro",
            _ => "áudio e vídeo",
        },
        5 => match (minor >> 4, minor & 0xF) {
            (1, _) => "teclado",
            (2, _) => "mouse ou outro apontador",
            (3, _) => "teclado com apontador",
            (_, 1 | 2) => "controle de jogo",
            (_, 3) => "controle remoto",
            _ => "periférico",
        },
        6 => "imagem ou impressão",
        7 => "de vestir",
        8 => "brinquedo",
        9 => "saúde",
        _ => "",
    }
}

/// Só o dia: a documentação não diz em que fuso o Windows guarda a hora.
fn day(time: &SYSTEMTIME) -> String {
    if time.wYear < 2000 { String::new() } else { format!("{:02}/{:02}/{}", time.wDay, time.wMonth, time.wYear) }
}

struct Known {
    address: u64,
    name: String,
    connected: bool,
    about: Vec<String>,
}

fn classic(info: &BLUETOOTH_DEVICE_INFO) -> Known {
    let (seen, used) = (day(&info.stLastSeen), day(&info.stLastUsed));
    let mut about = vec![kind(info.ulClassofDevice).to_string()];
    about.push(if info.fAuthenticated.as_bool() { String::new() } else { "sem pareamento".to_string() });
    about.push(if seen.is_empty() { seen } else { format!("visto pela última vez em {seen}") });
    about.push(if used.is_empty() { used } else { format!("usado pela última vez em {used}") });
    // SAFETY: as duas formas do endereço ocupam os mesmos 8 bytes.
    Known { address: unsafe { info.Address.Anonymous.ullLong }, name: text(&info.szName), connected: info.fConnected.as_bool(), about }
}

/// Uma linha por aparelho, os conectados primeiro. O mesmo aparelho pode vir pelas duas vias.
fn device_lines(mut known: Vec<Known>) -> Vec<Line> {
    known.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    let mut seen = Vec::new();
    known.retain(|one| !seen.contains(&one.address) && { seen.push(one.address); true });
    let show = |one: Known| {
        let place = address(one.address);
        let about = one.about.into_iter().chain([place.clone()]).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        line(if one.name.is_empty() { place } else { one.name }, if one.connected { "Conectado" } else { "Desconectado" }, about)
    };
    known.into_iter().map(show).collect()
}

pub fn gather() -> Vec<Entry> {
    let Some(library) = compat::Bluetooth::open() else { return Vec::new() };
    let radios = library.radios();
    let several = radios.len() > 1;
    let mut out = Vec::new();
    for (index, (handle, info, seen)) in radios.into_iter().enumerate() {
        let local = Handle::own(handle).ask(LOCAL_INFO, &[], 512);
        let part = if several { format!("Rádio {}", index + 1) } else { String::new() };
        out.extend(facts(BLUETOOTH, &part, radio_lines(&info, local.as_deref(), Some(seen))));
    }
    let mut known: Vec<Known> = library.devices().iter().map(classic).collect();
    // Os de baixo consumo (mouses, relógios) não entram naquela lista: são dispositivos do Windows.
    known.extend(crate::sensors::low_energy().into_iter().map(|(address, name, connected)| Known { address, name, connected, about: vec!["Bluetooth de baixo consumo".to_string()] }));
    out.extend(facts(BLUETOOTH, "Aparelhos conhecidos", device_lines(known)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_radio() {
        let mut info = BLUETOOTH_RADIO_INFO { lmpSubversion: 0x1234, manufacturer: 2, ..Default::default() };
        info.address.Anonymous.ullLong = 0xA4B1_C1D2_E3F4;
        info.szName[..2].copy_from_slice(&[b'P' as u16, b'C' as u16]);
        let mut reply = vec![0u8; 296];
        reply[288..293].copy_from_slice(&[2, 0, 0x34, 0x12, 12]);
        let lines = radio_lines(&info, Some(&reply), Some(false));
        assert_eq!(lines.iter().map(|l| l.value.as_str()).collect::<Vec<_>>(), ["PC", "5.3", "Intel", "A4:B1:C1:D2:E3:F4", "Não"]);
        // O fabricante não confere: a versão não é lida de lugar nenhum.
        reply[288] = 3;
        assert_eq!(radio_lines(&info, Some(&reply), None)[1].value, "");
        assert!(version(&[2; 8], 2, 0).is_none() && release(19).is_none());
        assert_eq!(size_of::<windows::Win32::Devices::Bluetooth::BTH_DEVICE_INFO>(), 272);
    }

    #[test]
    fn os_aparelhos() {
        let mut phone = BLUETOOTH_DEVICE_INFO { ulClassofDevice: 0x5A_020C, fAuthenticated: true.into(), ..Default::default() };
        phone.Address.Anonymous.ullLong = 1;
        (phone.stLastSeen.wYear, phone.stLastSeen.wMonth, phone.stLastSeen.wDay) = (2026, 12, 24);
        let low = |address, name: &str, connected| Known { address, name: name.into(), connected, about: vec!["x".into()] };
        let lines = device_lines(vec![classic(&phone), low(2, "Mouse", true), low(2, "Mouse", false)]);
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0].item.as_str(), lines[0].value.as_str(), lines[0].detail.as_str()), ("Mouse", "Conectado", "x · 00:00:00:00:00:02"));
        assert_eq!((lines[1].item.as_str(), lines[1].detail.as_str()), ("00:00:00:00:00:01", "telefone · visto pela última vez em 24/12/2026 · 00:00:00:00:00:01"));
        assert_eq!([kind(0x240404), kind(0x000540), kind(0x000580), kind(0x000508), kind(0x1F00)], ["fone de ouvido", "teclado", "mouse ou outro apontador", "controle de jogo", ""]);
    }
}
