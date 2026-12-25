//! Os erros que o próprio hardware acusou ao Windows desde que ele ligou, contados no registro de
//! eventos: um que aparece de vez em quando não trava nada, mas é o primeiro sinal de um pente, um
//! encaixe ou um ajuste ruim.

use super::*;
use crate::eventlog::Event;

const EVERY: Duration = Duration::from_secs(120);
/// Mais do que isto é contado como "pelo menos".
const MOST: usize = 2000;

static FOUND: Mutex<Option<Reading>> = Mutex::new(None);
static ASKING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct Errors {
    asked: Option<Instant>,
}

impl Errors {
    /// A contagem que se tem; a procura no registro demora e fica com outra thread.
    pub fn read(&mut self) -> Option<Reading> {
        if due(self.asked, EVERY) && !ASKING.swap(true, Ordering::Relaxed) {
            self.asked = Some(Instant::now());
            std::thread::spawn(|| {
                let found = ask();
                // Uma falha passageira não apaga o que já se sabia.
                if found.is_some() {
                    *lock(&FOUND) = found;
                }
                ASKING.store(false, Ordering::Relaxed);
            });
        }
        lock(&FOUND).clone()
    }
}

fn ask() -> Option<Reading> {
    let up = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    // O filtro conta o tempo para trás a partir de agora, em milissegundos.
    let filter = format!("*[System[Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (Level=1 or Level=2 or Level=3) and TimeCreated[timediff(@SystemTime) <= {up}]]]");
    // Um registro que não se deixa ler não é zero.
    crate::eventlog::query("System", &filter, MOST).map(|events| count(&events))
}

/// O que os eventos dizem: quantos, de onde vieram e quando foi o último (o primeiro da lista).
fn count(events: &[Event]) -> Reading {
    const SINCE: &str = "desde que o Windows ligou";
    let mut parts: Vec<&str> = Vec::new();
    for event in events {
        let part = match event.id {
            17 => "PCI Express",
            18 | 19 => "processador",
            47 => "memória",
            _ => "outros",
        };
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    let last = events.first().map(Event::when);
    let detail = match last {
        Some(last) => format!("{SINCE}: {}; o último em {last}", parts.join(", ")),
        None => SINCE.to_string(),
    };
    counted("Erros de hardware", events.len() as u64, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contagem_dos_erros() {
        let event = |id: u32| Event { id, time: 134_000_000_000_000_000, ..Default::default() };
        let reading = count(&[event(17), event(17), event(47)]);
        assert_eq!(reading.value, Value::Number(3.0));
        assert!(reading.detail.starts_with("desde que o Windows ligou: PCI Express, memória; o último em "), "{}", reading.detail);
        assert_eq!(count(&[]).detail, "desde que o Windows ligou");
        println!("{:?}", ask());
    }
}
