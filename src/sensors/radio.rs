//! O sinal das placas sem fio: Wi-Fi (o serviço do Windows) e rede celular.

use windows::Win32::NetworkManagement::MobileBroadband::{IMbnInterface, IMbnInterfaceManager, IMbnSignal};
use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetUBound};
use windows::core::{IUnknown, Interface};

use super::*;

const CONNECTION: i32 = 7;
const CHANNEL: i32 = 8;
const STRENGTH: i32 = 0x1000_0102;
/// Do Windows 11 24H2 em diante: a força de cada enlace em uso, sem pedir a localização.
const LIVE_QUALITY: i32 = 19;
const DENIED: u32 = 5;

/// O gerente da rede celular; o crate `windows` não traz o identificador dele.
const MOBILE_MANAGER: GUID = GUID::from_u128(0xBDFEE05A_4418_11DD_90ED_001C257CCFF1);

/// Quem pergunta pelo sinal, na thread dos sensores.
#[derive(Default)]
pub struct Radios {
    /// A última busca por placas de rede celular, e as achadas.
    looked: Option<Instant>,
    mobiles: Vec<IMbnInterface>,
    /// Quando se perguntou pela antena.
    asked: Option<Instant>,
}

/// A placa, a força (dBm) e os pormenores da antena em uso; perguntados numa thread
/// própria, porque o modem demora a responder.
static ANTENNA: Mutex<Option<(String, f64, String)>> = Mutex::new(None);
const ANTENNA_EVERY: Duration = Duration::from_secs(15);

/// A escala da telefonia para a força do sinal de referência: de -140 a -44 dBm.
fn antenna(dbm: f64, detail: &str) -> Reading {
    number("Sinal da antena (RSRP)", Kind::Signal, ((dbm + 140.0) * 100.0 / 96.0).clamp(0.0, 100.0) as f32, format!("{dbm:.0} dBm · {detail}"))
}

impl Radios {
    /// O identificador de cada placa sem fio conectada e o que ela diz do sinal.
    pub fn read(&mut self) -> Vec<(String, Vec<Reading>)> {
        let mut out = Vec::new();
        // Aberta e fechada a cada leitura: o serviço pode parar e voltar.
        if let Some(session) = crate::compat::wifi_open() {
            for (guid, state) in wifi_cards(&crate::compat::wifi_interfaces(session)) {
                if state == 1 {
                    let ask = |what| crate::compat::wifi_query(session, &guid, what);
                    let mut card = wifi(ask(CONNECTION), ask(STRENGTH).ok(), ask(CHANNEL).ok());
                    card.extend(ask(LIVE_QUALITY).map(|d| crate::network::links(&d)).unwrap_or_default().into_iter().map(|(band, dbm)| {
                        number(format!("Sinal em {band}"), Kind::Signal, ((dbm + 100) * 2).clamp(0, 100) as f32, format!("{dbm} dBm"))
                    }));
                    out.push((braced(&guid), card));
                }
            }
            crate::compat::wifi_close(session);
        }
        if due(self.looked, ENUMERATE_EVERY) {
            self.looked = Some(Instant::now());
            self.mobiles = mobiles().unwrap_or_default();
        }
        if self.mobiles.is_empty() {
            *ANTENNA.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
        } else if due(self.asked, ANTENNA_EVERY) {
            self.asked = Some(Instant::now());
            std::thread::spawn(|| {
                // SAFETY: a thread é nossa; sai do COM como entrou.
                let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
                let found = crate::network::strongest();
                if com {
                    unsafe { windows::Win32::System::Com::CoUninitialize() };
                }
                *ANTENNA.lock().unwrap_or_else(|poison| poison.into_inner()) = found;
            });
        }
        let heard = ANTENNA.lock().unwrap_or_else(|poison| poison.into_inner()).clone();
        for mobile in &self.mobiles {
            let strength = mobile.cast::<IMbnSignal>().and_then(|signal| unsafe { signal.GetSignalStrength() });
            if let (Ok(id), Ok(strength)) = (unsafe { mobile.InterfaceID() }, strength) {
                let id = String::from_utf16_lossy(&id);
                let mut card: Vec<Reading> = cellular(strength).into_iter().collect();
                card.extend(heard.iter().filter(|(own, ..)| own.eq_ignore_ascii_case(&id)).map(|(_, dbm, detail)| antenna(*dbm, detail)));
                out.push((id, card));
            }
        }
        out
    }
}

pub fn mobiles() -> Option<Vec<IMbnInterface>> {
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let manager: IMbnInterfaceManager = CoCreateInstance(&MOBILE_MANAGER, None, CLSCTX_INPROC_SERVER).ok()?;
        let list = manager.GetInterfaces().ok()?;
        for index in 0..=SafeArrayGetUBound(list, 1).unwrap_or(-1) {
            let mut item: Option<IUnknown> = None;
            if SafeArrayGetElement(list, &index, &mut item as *mut _ as *mut c_void).is_ok() {
                out.extend(item.and_then(|item| item.cast::<IMbnInterface>().ok()));
            }
        }
        let _ = SafeArrayDestroy(list);
    }
    Some(out)
}

/// `WLAN_INTERFACE_INFO_LIST`: o identificador e o estado de cada placa (1 = conectada).
pub fn wifi_cards(list: &[u8]) -> Vec<(GUID, u32)> {
    const SIZE: usize = 532;
    list.get(8..)
        .unwrap_or_default()
        .chunks_exact(SIZE)
        .take(u32_at(list, 0) as usize)
        .map(|item| {
            let tail: [u8; 8] = item[8..16].try_into().unwrap_or_default();
            // O estado vem depois do nome.
            (GUID::from_values(u32_at(item, 0), u16_at(item, 4), u16_at(item, 6), tail), u32_at(item, 528))
        })
        .collect()
}

fn braced(guid: &GUID) -> String {
    format!("{{{guid:?}}}")
}

/// O sinal, o canal, a geração e o nome da rede. `connection`:
/// `WLAN_CONNECTION_ATTRIBUTES`, ou o erro de quem não pode saber.
fn wifi(connection: Result<Vec<u8>, u32>, strength: Option<Vec<u8>>, channel: Option<Vec<u8>>) -> Vec<Reading> {
    let mut out = Vec::new();
    let known = connection.as_ref().ok().filter(|d| d.len() >= 588);
    let dbm = strength.filter(|d| d.len() >= 4).map(|d| u32_at(&d, 0) as i32).filter(|dbm| (-120..0).contains(dbm));
    // O Windows dá 0 % a -100 dBm e 100 % a -50.
    let quality = known.map(|d| u32_at(d, 576) as f32).filter(|quality| *quality <= 100.0).or(dbm.map(|dbm| ((dbm + 100) * 2).clamp(0, 100) as f32));
    let level = dbm.map_or(String::new(), |dbm| format!("{dbm} dBm"));
    match quality {
        Some(quality) => out.push(number("Sinal", Kind::Signal, quality, level)),
        None if connection.as_ref().err() == Some(&DENIED) => out.push(words("Sinal", Kind::Signal, NOT_REPORTED, "o Windows só o informa com a localização ligada, em Configurações, Privacidade")),
        None => out.push(words("Sinal", Kind::Signal, NOT_REPORTED, "")),
    }
    if let Some(d) = known {
        // Em kbps, o que a placa usa neste instante em cada sentido.
        for (name, at) in [("Enlace para receber", 580), ("Enlace para enviar", 584)] {
            let rate = u32_at(d, at);
            if rate > 0 {
                out.push(number(name, Kind::Traffic, rate as f32 * 125.0, "a velocidade que o rádio escolheu agora, conforme o sinal"));
            }
        }
        let length = u32_at(d, 520).min(32) as usize;
        let name = String::from_utf8_lossy(&d[524..524 + length]).trim().to_string();
        if !name.is_empty() {
            out.push(words("Rede sem fio", Kind::Device, name, generation(u32_at(d, 568))));
        }
    }
    if let Some(channel) = channel.filter(|d| d.len() >= 4).map(|d| u32_at(&d, 0)).filter(|channel| (1..=233).contains(channel)) {
        out.push(words("Canal", Kind::Device, channel.to_string(), ""));
    }
    out
}

/// `DOT11_PHY_TYPE`, com o nome que vem na caixa do roteador.
pub fn generation(kind: u32) -> &'static str {
    match kind {
        4 => "802.11a",
        5 => "802.11b",
        6 => "802.11g",
        7 => "Wi-Fi 4 (802.11n)",
        8 => "Wi-Fi 5 (802.11ac)",
        9 => "WiGig (802.11ad)",
        10 => "Wi-Fi 6 (802.11ax)",
        11 => "Wi-Fi 7 (802.11be)",
        _ => "",
    }
}

/// A escala da telefonia: de 0 (-113 dBm ou menos) a 31 (-51 dBm ou mais).
fn cellular(strength: u32) -> Option<Reading> {
    (strength <= 31).then(|| number("Sinal", Kind::Signal, strength as f32 * 100.0 / 31.0, format!("{} dBm", strength as i32 * 2 - 113)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sinal_do_wifi() {
        let mut d = vec![0u8; 600];
        d[520..524].copy_from_slice(&4u32.to_le_bytes());
        d[524..528].copy_from_slice(b"casa");
        d[568..572].copy_from_slice(&10u32.to_le_bytes());
        for (at, value) in [(576, 82u32), (580, 1_201_000), (584, 960_000)] {
            d[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let out = wifi(Ok(d), Some((-59i32).to_le_bytes().to_vec()), Some(36u32.to_le_bytes().to_vec()));
        assert_eq!(out[0], number("Sinal", Kind::Signal, 82.0, "-59 dBm"));
        assert_eq!(out[1].value, Value::Number(150_125_000.0));
        assert_eq!(out[3], words("Rede sem fio", Kind::Device, "casa", "Wi-Fi 6 (802.11ax)"));
        assert_eq!(out[4].value, Value::Text("36".into()));
        // Sem permissão para o resto, a força basta para o percentual.
        let out = wifi(Err(DENIED), Some((-60i32).to_le_bytes().to_vec()), None);
        assert_eq!(out, [number("Sinal", Kind::Signal, 80.0, "-60 dBm")]);
        assert!(matches!(&wifi(Err(DENIED), None, None)[0].value, Value::Text(text) if text == NOT_REPORTED));
    }

    #[test]
    fn placas_sem_fio() {
        let mut list = vec![0u8; 8 + 532 * 2];
        list[0] = 2;
        list[8..16].copy_from_slice(&[0x78, 0x56, 0x34, 0x12, 0xBC, 0x9A, 0xF0, 0xDE]);
        list[8 + 528] = 1;
        let found = wifi_cards(&list);
        assert_eq!(found.iter().map(|(_, state)| *state).collect::<Vec<_>>(), [1, 0]);
        assert_eq!(braced(&found[0].0), "{12345678-9ABC-DEF0-0000-000000000000}");
        assert!(wifi_cards(&[]).is_empty());
    }

    #[test]
    fn sinal_da_rede_celular() {
        assert_eq!(cellular(31).unwrap().detail, "-51 dBm");
        assert_eq!(cellular(0).unwrap().value, Value::Number(0.0));
        assert_eq!(antenna(-98.0, "4G (LTE)"), number("Sinal da antena (RSRP)", Kind::Signal, 43.75, "-98 dBm · 4G (LTE)"));
        // 99 = desconhecido.
        assert!(cellular(99).is_none());
    }
}
