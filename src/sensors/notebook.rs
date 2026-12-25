//! O que é próprio de um notebook: o brilho do painel e de onde vem a energia.

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::core::{GUID, HRESULT, IInspectable, Interface};

use super::*;

/// O brilho dos painéis, da última pergunta. Pelo WMI, que pode demorar: outra thread pergunta.
static PANELS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static ASKING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct Panels {
    asked: Option<Instant>,
}

impl Panels {
    /// Num computador de mesa ninguém responde, e pergunta-se só de vez em quando.
    pub fn read(&mut self) -> Option<Device> {
        let found = lock(&PANELS).clone();
        if due(self.asked, if found.is_empty() { ENUMERATE_EVERY * 5 } else { IDLE_EVERY }) && !ASKING.swap(true, Ordering::Relaxed) {
            self.asked = Some(Instant::now());
            std::thread::spawn(|| {
                let rows = crate::wmi::query("root\\wmi", "SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active = TRUE", 8).unwrap_or_default();
                *lock(&PANELS) = rows.iter().filter_map(|row| row.first()?.1.trim().parse().ok()).filter(|level| *level <= 100).collect();
                ASKING.store(false, Ordering::Relaxed);
            });
        }
        panel(&found)
    }
}

fn panel(levels: &[u32]) -> Option<Device> {
    let name = |index: usize| if index > 0 { format!("Brilho da tela ({})", index + 1) } else { "Brilho da tela".to_string() };
    let readings: Vec<Reading> = levels.iter().enumerate().map(|(index, level)| number(name(index), Kind::Percent, *level as f32, "o que o Windows pede ao painel do computador")).collect();
    (!readings.is_empty()).then(|| Device::plain("panel", "Tela do computador", "Tela do computador", Class::Screen, readings))
}

/// `IPowerManagerStatics`, do Windows 10 em diante.
const POWER: GUID = GUID::from_u128(0x1394825d_62ce_4364_98d5_aa28c7fbd15b);

/// Uma resposta do `PowerManager`, pelo lugar dela na tabela da interface.
fn ask(factory: &IInspectable, place: usize) -> Option<i32> {
    // SAFETY: a interface é a pedida, e estes três métodos só devolvem um número.
    unsafe {
        let method = *(*(factory.as_raw() as *const *const usize)).add(place);
        let method: unsafe extern "system" fn(*mut std::ffi::c_void, *mut i32) -> HRESULT = std::mem::transmute(method);
        let mut value = 0;
        method(factory.as_raw(), &mut value).is_ok().then_some(value)
    }
}

/// De onde vem a energia, a economia de bateria e se o carregador dá conta.
pub fn supply() -> Vec<Reading> {
    let mut status = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return Vec::new();
    }
    let factory = crate::compat::winrt_factory("Windows.System.Power.PowerManager", &POWER).map(|factory| unsafe { IInspectable::from_raw(factory) });
    // A economia pode estar ligada e ainda não em uso: vale o que o Windows diz de agora.
    let saver = factory.as_ref().and_then(|factory| ask(factory, 6));
    let charger = factory.as_ref().and_then(|factory| ask(factory, 12));
    supply_words(status.ACLineStatus, saver, charger)
}

fn supply_words(line: u8, saver: Option<i32>, charger: Option<i32>) -> Vec<Reading> {
    let mut out = Vec::new();
    match (line, charger) {
        (0, _) => out.push(words("Alimentação", Kind::Health, "bateria", "")),
        (1, Some(1)) => out.push(words("Alimentação", Kind::Health, "tomada, com carregador fraco", "o carregador dá menos do que o computador gasta, ou menos do que ele pede: a bateria pode baixar mesmo ligada")),
        (1, _) => out.push(words("Alimentação", Kind::Health, "tomada", "")),
        _ => {}
    }
    if let Some(saver) = saver.filter(|saver| (0..=2).contains(saver)) {
        out.push(words("Economia de bateria", Kind::Health, if saver == 2 { "ligada" } else { "desligada" }, "o Windows segura o que roda em segundo plano para a carga durar mais"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brilho() {
        assert!(panel(&[]).is_none());
        assert_eq!(panel(&[40]).unwrap().readings[0].name, "Brilho da tela");
        assert_eq!(panel(&[40, 90]).unwrap().readings[1].name, "Brilho da tela (2)");
    }

    #[test]
    fn de_onde_vem_a_energia() {
        let shown = |line, saver, charger| supply_words(line, saver, charger).iter().map(|r| if let Value::Text(text) = &r.value { text.to_string() } else { String::new() }).collect::<Vec<_>>();
        assert_eq!(shown(1, Some(1), Some(2)), ["tomada", "desligada"]);
        assert_eq!(shown(1, None, Some(1)), ["tomada, com carregador fraco"]);
        assert_eq!(shown(0, Some(2), Some(0)), ["bateria", "ligada"]);
        assert!(shown(255, None, None).is_empty());
        println!("{:?}", supply());
    }
}
