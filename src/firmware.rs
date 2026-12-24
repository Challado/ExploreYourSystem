//! Sensores que só o firmware do notebook conhece. Num notebook quem mede as
//! ventoinhas é o controlador da placa, próprio de cada marca, e não um chip
//! padrão (`superio`); algumas marcas entregam a leitura pelo WMI. Aqui, o dos
//! notebooks Acer das linhas de jogos (Nitro e Predator): classe
//! `AcerGamingFunction`, método `GetGamingSysInfo`.
//!
//! Só lê. O WMI pode demorar ou travar: as perguntas são feitas numa thread só
//! delas, e quem lê os sensores leva a última resposta.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const ENABLED_KEY: &str = "sensors.firmware";

const NAMESPACE: &str = "root\\wmi";
const CLASS: &str = "AcerGamingFunction";
const METHOD: &str = "GetGamingSysInfo";
const INPUT: &str = "gmInput";
const OUTPUT: &str = "gmOutput";

/// As perguntas: que sensores existem, e o valor de um (o número dele vai no
/// segundo byte).
const ASK_LIST: u32 = 0;
const ASK_VALUE: u32 = 1;

/// Uma resposta mais velha que isto não vale mais.
const STALE: Duration = Duration::from_secs(45);
/// O WMI pode ainda não estar de pé quando o programa abre com o Windows.
const RETRY: Duration = Duration::from_secs(60);
const TRIES: u32 = 3;
/// "Tempo esgotado", na numeração do WMI.
const TIMEOUT: &str = "0x80041069";

/// O que cada sensor mede: o número, o nome e a explicação.
const FANS: [(u32, &str); 2] = [(2, "Ventoinha do processador"), (6, "Ventoinha da GPU")];
const TEMPERATURES: [(u32, &str, &str); 3] =
    [(1, "Processador", SOURCE), (10, "GPU", SOURCE), (3, "Sistema", "firmware da Acer; em alguns modelos este não acompanha o uso")];
pub const SOURCE: &str = "firmware da Acer";

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    /// Ainda perguntando.
    #[default]
    Unknown,
    /// Desligada nas Opções.
    Off,
    /// Esta máquina não tem nenhuma interface conhecida.
    Absent,
    /// A interface existe, mas não respondeu: o código do Windows ou do firmware.
    Refused(String),
    Ready,
}

impl State {
    /// Por que faltam as ventoinhas, se a explicação é daqui. `notebook`: numa
    /// máquina de mesa quem as informa é o chip da placa-mãe.
    pub fn why_missing(&self, notebook: bool) -> Option<String> {
        let why = match self {
            State::Refused(code) => return Some(format!("o firmware da Acer não respondeu (código {code})")),
            State::Ready => Some("o firmware da Acer responde, mas nenhuma ventoinha girou até agora"),
            _ if !notebook => None,
            State::Unknown => Some("verificando a leitura direta"),
            State::Off => Some("a leitura pelo firmware do notebook está desligada nas Opções"),
            State::Absent => Some("num notebook, só o firmware de cada marca informa; por enquanto o programa conhece o da Acer (Nitro e Predator)"),
        };
        why.map(str::to_string)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measures {
    /// (nome, RPM); 0 = parada.
    pub fans: Vec<(&'static str, f32)>,
    /// (nome, °C, explicação).
    pub temperatures: Vec<(&'static str, f32, &'static str)>,
}

#[derive(Default)]
struct Latest {
    state: State,
    measures: Measures,
    at: Option<Instant>,
}

static ENABLED: AtomicBool = AtomicBool::new(true);
static LATEST: Mutex<Option<Latest>> = Mutex::new(None);
static ASKER: OnceLock<std::thread::Thread> = OnceLock::new();

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// A última resposta, e o pedido da próxima.
pub fn read() -> (State, Measures) {
    if !ENABLED.load(Ordering::Relaxed) {
        return (State::Off, Measures::default());
    }
    ASKER.get_or_init(|| std::thread::spawn(ask_forever).thread().clone()).unpark();
    match LATEST.lock().unwrap_or_else(|poison| poison.into_inner()).as_ref() {
        Some(latest) if latest.state == State::Ready && latest.at.is_none_or(|at| at.elapsed() > STALE) => (State::Refused(TIMEOUT.to_string()), Measures::default()),
        Some(latest) => (latest.state.clone(), latest.measures.clone()),
        None => (State::Unknown, Measures::default()),
    }
}

fn publish(state: State, measures: Measures) {
    *LATEST.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(Latest { state, measures, at: Some(Instant::now()) });
}

fn ask_forever() {
    let mut absent = 0;
    loop {
        match crate::wmi::has_class(NAMESPACE, CLASS) {
            Ok(true) => {
                absent = 0;
                // Só volta quando o firmware para de responder.
                let error = crate::wmi::with_object(NAMESPACE, CLASS, converse).unwrap_or_else(|error| error);
                publish(State::Refused(code(&error).to_string()), Measures::default());
            }
            Ok(false) => {
                absent += 1;
                publish(State::Absent, Measures::default());
                if absent >= TRIES {
                    return;
                }
            }
            // O próprio WMI falhou: não se sabe se a máquina tem a interface.
            Err(_) => publish(State::Absent, Measures::default()),
        }
        std::thread::sleep(RETRY);
    }
}

/// O número no fim de uma mensagem de erro do WMI: "… (0x80041003)".
fn code(error: &str) -> &str {
    error.rsplit_once('(').map_or(error, |(_, code)| code.trim_end_matches(')'))
}

/// Pergunta até o firmware parar de responder; devolve o último erro.
fn converse(object: &crate::wmi::Object) -> String {
    let ask = |question: u32| object.call(METHOD, INPUT, question, OUTPUT);
    let listed = ask(ASK_LIST).ok().and_then(listed).unwrap_or(0);
    // Os que já marcaram alguma coisa: um zero deles é uma ventoinha parada.
    let mut known = listed;
    let mut failures = 0;
    loop {
        if ENABLED.load(Ordering::Relaxed) {
            match measure(ask, &mut known) {
                Ok(measures) => {
                    failures = 0;
                    publish(State::Ready, measures);
                }
                Err(error) => {
                    failures += 1;
                    if failures == TRIES {
                        return error;
                    }
                }
            }
        }
        // `read` a acorda no compasso de quem olha.
        std::thread::park();
    }
}

/// Uma volta por todos os sensores; o último erro se nenhum respondeu.
fn measure(ask: impl Fn(u32) -> Result<u64, String>, known: &mut u16) -> Result<Measures, String> {
    let mut out = Measures::default();
    let (mut answered, mut error) = (false, String::new());
    let mut value = |sensor: u32| {
        let raw = ask(ASK_VALUE | sensor << 8).map_err(|why| error = why).ok()?;
        let Some(value) = answer(raw) else {
            error = format!("{:02X}", raw & 0xFF);
            return None;
        };
        answered = true;
        if value != 0 {
            *known |= bit(sensor);
        }
        (*known & bit(sensor) != 0).then_some(value as f32)
    };
    for (sensor, name) in FANS {
        out.fans.extend(value(sensor).filter(|rpm| *rpm < 20_000.0).map(|rpm| (name, rpm)));
    }
    for (sensor, name, detail) in TEMPERATURES {
        // Zero é um sensor desligado (a placa de vídeo dormindo).
        out.temperatures.extend(value(sensor).filter(|celsius| (1.0..=130.0).contains(celsius)).map(|celsius| (name, celsius, detail)));
    }
    if answered { Ok(out) } else { Err(error) }
}

/// O lugar de um sensor na lista dos que existem.
fn bit(sensor: u32) -> u16 {
    1 << (sensor - 1)
}

/// O valor de uma resposta: o primeiro byte diz se deu certo (0), e o número
/// vem nos dois seguintes.
fn answer(raw: u64) -> Option<u16> {
    (raw & 0xFF == 0).then_some((raw >> 8) as u16)
}

/// Os sensores que existem, um bit para cada.
fn listed(raw: u64) -> Option<u16> {
    (raw & 0xFF == 0).then_some((raw >> 24) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respostas_do_firmware() {
        assert_eq!(answer(2900 << 8), Some(2900));
        assert_eq!(answer(2900 << 8 | 1), None, "o firmware recusou");
        assert_eq!(answer(0xFFFF_FF00_0000 | 61 << 8), Some(61), "o que vem acima não é do valor");
        assert_eq!(listed(0b10_0010 << 24), Some(bit(2) | bit(6)));
        assert_eq!(listed(1), None);
    }

    #[test]
    fn uma_volta_pelos_sensores() {
        let firmware = |values: [(u32, u64); 5]| move |question: u32| values.iter().find(|(id, _)| ASK_VALUE | id << 8 == question).map(|(_, value)| value << 8).ok_or(String::new());
        let mut known = 0;
        let hot = measure(firmware([(1, 71), (2, 3100), (3, 48), (6, 0), (10, 0)]), &mut known).unwrap();
        assert_eq!(hot.fans, [("Ventoinha do processador", 3100.0)], "a que nunca girou pode não existir");
        assert_eq!(hot.temperatures.iter().map(|(name, celsius, _)| (*name, *celsius)).collect::<Vec<_>>(), [("Processador", 71.0), ("Sistema", 48.0)]);
        let cool = measure(firmware([(1, 40), (2, 0), (3, 0), (6, 2500), (10, 45)]), &mut known).unwrap();
        assert_eq!(cool.fans, [("Ventoinha do processador", 0.0), ("Ventoinha da GPU", 2500.0)], "a que já girou aparece parada");
        // Declarada pelo firmware, aparece mesmo sem ter girado.
        assert_eq!(measure(firmware([(1, 0), (2, 0), (3, 0), (6, 0), (10, 0)]), &mut (bit(2) | bit(6))).unwrap().fans.len(), 2);
        assert_eq!(measure(|_| Err("falhou (0x80041003)".into()), &mut known).map_err(|error| code(&error).to_string()), Err("0x80041003".into()));
        assert_eq!(measure(|_| Ok(1), &mut known), Err("01".into()));
    }

    #[test]
    fn o_motivo_da_falta() {
        assert_eq!(State::Absent.why_missing(false), None, "numa máquina de mesa o motivo é o do chip");
        assert!(State::Absent.why_missing(true).is_some() && State::Refused("01".into()).why_missing(false).is_some());
    }
}
