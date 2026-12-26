//! A bateria do que está ligado sem fio: aparelhos Bluetooth, que o Windows
//! acompanha, e controles de jogo.

use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW};
use windows::Win32::Foundation::DEVPROPKEY;

use super::*;
use crate::disks::Node;

/// A carga, de 0 a 100, num byte.
const LEVEL: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5), pid: 2 };
const CONNECTED: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x83DA6326_97A6_4088_9453_A1923F573B29), pid: 15 };
/// O que junta as várias partes de um aparelho só.
const CONTAINER: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x8C7ED206_3F8A_4827_B3AB_AE9E1FAEFC6C), pid: 2 };

const EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Accessories {
    read: Option<Instant>,
    found: Vec<Device>,
}

impl Accessories {
    pub fn read(&mut self) -> Vec<Device> {
        if due(self.read, EVERY) {
            self.read = Some(Instant::now());
            let parts: Vec<Part> = ["BTHENUM", "BTHLE", "BTHLEDEVICE", "BTHHFENUM"].into_iter().flat_map(present).filter_map(|id| Part::of(&id)).collect();
            self.found = join(parts);
            self.found.extend((0..4).filter_map(|index| gamepad(index, crate::compat::gamepad_battery(index)?)));
        }
        self.found.clone()
    }
}

/// O que o Windows sabe de um pedaço de um aparelho (o áudio, o controle remoto…).
struct Part {
    /// O próprio aparelho, e não um serviço dele: é o que tem o melhor nome.
    whole: bool,
    container: Vec<u8>,
    name: String,
    level: Option<u8>,
    connected: Option<bool>,
}

impl Part {
    fn of(id: &str) -> Option<Self> {
        let node = Node::by_id(id)?;
        let byte = |key: &DEVPROPKEY| node.property(key).first().copied();
        let container = node.property(&CONTAINER);
        let whole = id.split('\\').nth(1).is_some_and(|part| part.to_uppercase().starts_with("DEV_"));
        (container.len() == 16).then(|| Self { whole, container, name: node.name(), level: byte(&LEVEL).filter(|level| *level <= 100), connected: byte(&CONNECTED).map(|on| on != 0) })
    }
}

/// Os aparelhos Bluetooth de baixo consumo que o Windows conhece: o endereço, o nome e se estão
/// conectados agora.
pub fn low_energy() -> Vec<(u64, String, bool)> {
    present("BTHLE").iter().filter_map(|id| Some((radio_address(id)?, Part::of(id)?))).map(|(address, part)| (address, part.name, part.connected == Some(true))).collect()
}

/// O endereço num identificador de aparelho inteiro: "BTHLE\\DEV_AABBCCDDEEFF\\…".
fn radio_address(id: &str) -> Option<u64> {
    let part = id.split('\\').nth(1)?.to_uppercase();
    let digits = part.strip_prefix("DEV_").filter(|digits| digits.len() == 12)?;
    u64::from_str_radix(digits, 16).ok()
}

/// Os identificadores dos dispositivos presentes de um barramento.
fn present(bus: &str) -> Vec<String> {
    let bus = wide(bus);
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    unsafe {
        let mut length = 0;
        if CM_Get_Device_ID_List_SizeW(&mut length, PCWSTR(bus.as_ptr()), flags) != CR_SUCCESS || length < 2 {
            return Vec::new();
        }
        let mut buffer = vec![0u16; length as usize];
        if CM_Get_Device_ID_ListW(PCWSTR(bus.as_ptr()), &mut buffer, flags) != CR_SUCCESS {
            return Vec::new();
        }
        buffer.split(|c| *c == 0).filter(|part| !part.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

/// Um dispositivo por aparelho conectado que diz a carga. O Windows guarda a
/// última carga de um desligado: esse fica de fora.
fn join(parts: Vec<Part>) -> Vec<Device> {
    let mut out: Vec<Device> = Vec::new();
    for part in parts.iter().filter(|part| part.level.is_some()) {
        let key = format!("battery|{}", part.container.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        let same = || parts.iter().filter(|other| other.container == part.container);
        let off = same().any(|other| other.connected == Some(false)) && !same().any(|other| other.connected == Some(true));
        if off || out.iter().any(|device| device.key == key) {
            continue;
        }
        let name = same().find(|other| other.whole && !other.name.is_empty()).unwrap_or(part).name.clone();
        let name = if name.is_empty() { "Aparelho Bluetooth".to_string() } else { name };
        let level = number("Carga", Kind::Percent, f32::from(part.level.unwrap_or(0)), "o que o aparelho informou ao Windows por último");
        out.push(Device::plain(key, name.clone(), name, Class::Battery, vec![level]));
    }
    out
}

fn gamepad(index: u32, (kind, level): (u8, u8)) -> Option<Device> {
    // 0 = desconectado, 1 = com fio, 255 = não sabe.
    let cells = match kind {
        2 => "pilhas alcalinas",
        3 => "pilhas recarregáveis",
        _ => return None,
    };
    let level = ["vazia", "baixa", "média", "cheia"].get(level as usize)?;
    let name = format!("Controle de jogo {}", index + 1);
    // Só quatro níveis: um percentual seria inventado.
    Some(Device::plain(format!("battery|pad{index}"), name.clone(), name, Class::Battery, vec![words("Carga", Kind::Health, *level, cells)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(container: u8, whole: bool, name: &str, level: Option<u8>, connected: Option<bool>) -> Part {
        Part { whole, container: vec![container; 16], name: name.into(), level, connected }
    }

    #[test]
    fn um_por_aparelho() {
        let found = join(vec![
            part(1, true, "Fone", None, Some(true)),
            part(1, false, "Fone Hands-Free AG", Some(70), None),
            part(1, false, "Fone Avrcp", Some(70), None),
            // Desligado: a carga guardada não é de agora.
            part(2, true, "Mouse", Some(40), Some(false)),
            part(3, true, "", Some(55), None),
        ]);
        assert_eq!(found.iter().map(|d| d.title.as_str()).collect::<Vec<_>>(), ["Fone", "Aparelho Bluetooth"]);
        assert_eq!(found[0].readings[0].value, Value::Number(70.0));
        assert_eq!(found[0].readings.len(), 1);
    }

    #[test]
    fn endereco_no_identificador() {
        assert_eq!(radio_address("BTHLE\\Dev_c47c8d010203\\7&1&0&C47C8D010203"), Some(0xC47C_8D01_0203));
        assert!(radio_address("BTHLE\\{1812}\\7&1").is_none() && radio_address("BTHLE").is_none());
    }

    #[test]
    fn controles_de_jogo() {
        assert_eq!(gamepad(0, (3, 2)).unwrap().readings, [words("Carga", Kind::Health, "média", "pilhas recarregáveis")]);
        assert!(gamepad(0, (1, 3)).is_none() && gamepad(0, (0, 0)).is_none() && gamepad(0, (2, 9)).is_none());
    }
}
