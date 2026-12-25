//! Sensores que só o firmware do computador conhece. Num notebook quem mede as
//! ventoinhas é o controlador da placa, próprio de cada marca, e não um chip
//! padrão (`superio`); a maioria das marcas entrega a leitura pelo WMI. Aqui fica
//! a parte comum: achar a interface desta máquina e perguntar; cada marca está
//! em `firmware/brands.rs`.
//!
//! Só lê. O WMI pode demorar ou travar: as perguntas são feitas numa thread só
//! delas, e quem lê os sensores leva a última resposta.

mod brands;
mod devices;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW};
use windows::core::{GUID, PCWSTR};

use crate::lang::localized;

use crate::sensors::{Kind, Reading, number};
use crate::wmi::{Input, Output};

pub const ENABLED_KEY: &str = "sensors.firmware";
/// A leitura das placas de mesa da ASUS, que só começa autorizada.
pub const RISKY_KEY: &str = "sensors.firmware.asus";
const OFFERED_KEY: &str = "sensors.firmware.asus.offered";
const RISK: &str = "Em algumas placas-mãe da ASUS, ler os sensores pelo firmware pode travar uma ventoinha (parada ou no máximo) ou congelar uma temperatura: é um defeito do BIOS.";
const CARE: &str = "Nas primeiras horas, não deixe o computador sozinho. Se acontecer, desligue esta leitura nas Opções e reinicie; um BIOS mais novo pode resolver.";
/// O que uma leitura devolve quando a autorização foi retirada.
const REVOKED: &str = "revoked";
/// As marcas conhecidas, para as Opções: são nomes, não se traduzem.
pub const BRANDS: &str = "Acer, ASUS, Clevo, Dell, Dynabook, Gigabyte, Honor, HP, Huawei, Lenovo, Microsoft, MSI, Quanta, Razer, Tongfang, Toshiba, Xiaomi";

/// Uma resposta mais velha que isto não vale mais.
const STALE: Duration = Duration::from_secs(45);
/// O WMI pode ainda não estar de pé quando o programa abre com o Windows.
const RETRY: Duration = Duration::from_secs(60);
const TRIES: u32 = 3;
/// Na numeração do WMI: "tempo esgotado", "o provedor não sabe fazer isto" e
/// "não encontrado".
const TIMEOUT: &str = "0x80041069";
const NOT_CAPABLE: &str = "0x80041024";

pub const CPU: &str = "Processador";
pub const GPU: &str = "GPU";
pub const SYSTEM: &str = "Sistema";
pub const MEMORY: &str = "Memória";

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    /// Ainda perguntando.
    #[default]
    Unknown,
    /// Desligada nas Opções.
    Off,
    /// Esta máquina não tem nenhuma interface conhecida.
    Absent,
    /// A interface existe, mas perguntar tem risco, e ninguém autorizou ainda.
    Waiting,
    /// A interface existe, mas não respondeu: a marca e o código do Windows ou
    /// do firmware.
    Refused(&'static str, String),
    Ready(&'static str),
}

impl State {
    /// Por que faltam as ventoinhas, se a explicação é daqui. `notebook`: numa
    /// máquina de mesa quem as informa é o chip da placa-mãe.
    pub fn why_missing(&self, notebook: bool) -> Option<String> {
        match self {
            State::Refused(brand, code) => Some(format!("o firmware da {brand} não respondeu (código {code})")),
            State::Ready(brand) => Some(format!("o firmware da {brand} responde, mas não informou nenhuma ventoinha até agora")),
            State::Waiting => Some("a placa-mãe da ASUS informa, mas ler pode travar uma ventoinha: autorize nas Opções, aba Sensores".to_string()),
            // Nestas quem lê é o driver, e o motivo é o dele.
            _ if !notebook || crate::embedded::module().is_some() => None,
            State::Unknown => Some("verificando a leitura direta".to_string()),
            State::Off => Some("a leitura pelo firmware do notebook está desligada nas Opções".to_string()),
            State::Absent => Some("num notebook, só o firmware de cada marca informa; o deste o programa ainda não conhece".to_string()),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measures {
    /// (nome, RPM, explicação); 0 = parada.
    pub fans: Vec<(String, f32, String)>,
    /// (nome, °C, explicação).
    pub temperatures: Vec<(String, f32, String)>,
    /// A máxima que o fabricante dá a uma ventoinha ou temperatura, pelo nome.
    limits: Vec<(String, f32)>,
    /// O que mais o firmware mede na placa: força das ventoinhas, tensões…
    pub others: Vec<Reading>,
    /// O que ele sabe da bateria.
    pub battery: Vec<Reading>,
}

/// O que uma ventoinha resfria, quando o firmware diz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Cpu,
    Gpu,
    Other,
}

impl Measures {
    /// Junta uma ventoinha. A segunda do mesmo lugar ganha número; a que não se
    /// sabe de onde é leva a posição na lista do firmware.
    pub fn fan(&mut self, place: Place, position: usize, rpm: f32, source: &str) {
        let base = match place {
            Place::Cpu => "Ventoinha do processador".to_string(),
            Place::Gpu => "Ventoinha da GPU".to_string(),
            Place::Other => format!("Ventoinha {position}"),
        };
        let mut name = base.clone();
        let mut number = 1;
        while self.fans.iter().any(|(known, ..)| *known == name) {
            number += 1;
            name = format!("{base} {number}");
        }
        self.fans.push((name, rpm, source.to_string()));
    }

    /// Junta uma temperatura, se é de verdade: zero é um sensor desligado (a
    /// placa de vídeo dormindo), e um nome repetido não acrescenta nada.
    pub fn temperature(&mut self, name: &str, celsius: f32, source: &str) {
        if (1.0..=130.0).contains(&celsius) && !self.temperatures.iter().any(|(known, ..)| known == name) {
            self.temperatures.push((name.to_string(), celsius, source.to_string()));
        }
    }

    /// A força com que uma ventoinha está ligada, em %. Vem depois da rotação
    /// dela, e leva o mesmo nome. Zero com ela girando é o firmware que não sabe.
    pub fn duty(&mut self, percent: f32, source: &str) {
        if let Some((fan, ..)) = self.fans.last().filter(|(_, rpm, _)| (0.0..=100.5).contains(&percent) && (percent > 0.0 || *rpm == 0.0)) {
            let name = fan.replacen("Ventoinha", "Força da ventoinha", 1);
            self.others.push(number(name, Kind::Percent, percent.min(100.0), source));
        }
    }

    pub fn limit(&self, name: &str) -> Option<f32> {
        self.limits.iter().find(|(known, _)| known == name).map(|(_, celsius)| *celsius)
    }

    /// A máxima da última ventoinha.
    pub fn top_speed(&mut self, rpm: f32) {
        if let Some((fan, ..)) = self.fans.last().filter(|_| (1000.0..20_000.0).contains(&rpm)) {
            self.limits.push((fan.clone(), rpm));
        }
    }

    pub fn hottest(&mut self, name: &str, celsius: f32) {
        if (40.0..=130.0).contains(&celsius) && self.limit(name).is_none() {
            self.limits.push((name.to_string(), celsius));
        }
    }

    /// Uma medida de outro tipo, se o nome ainda não apareceu.
    pub fn other(&mut self, name: &str, kind: Kind, value: f32, source: &str) {
        if !self.others.iter().any(|known| known.kind == kind && known.name == name) {
            self.others.push(number(name, kind, value, source));
        }
    }

    pub fn battery_cycles(&mut self, cycles: u16) {
        if (1..=5000).contains(&cycles) {
            self.battery.push(number("Ciclos de carga", Kind::Count, cycles as f32, ""));
        }
    }

    pub fn battery_temperature(&mut self, celsius: f32, source: &str) {
        if (1.0..=100.0).contains(&celsius) {
            self.battery.push(number("Bateria", Kind::Temperature, celsius, source));
        }
    }

    /// A corrente da bateria; o sentido já está na taxa de carga ou descarga.
    pub fn battery_current(&mut self, amps: f32, source: &str) {
        if amps.abs() < 50.0 {
            self.battery.push(number("Corrente", Kind::Current, amps.abs(), source));
        }
    }

    /// Completa com o que veio de outro lugar.
    pub fn join(&mut self, other: Measures) {
        if self.fans.is_empty() {
            self.fans = other.fans;
        }
        for (name, celsius, source) in other.temperatures {
            self.temperature(&name, celsius, &source);
        }
        self.limits.extend(other.limits);
        self.others.extend(other.others);
        self.battery.extend(other.battery);
    }
}

/// "firmware da Acer": de onde veio uma medida.
pub fn source(brand: &str) -> String {
    format!("firmware da {brand}")
}

/// Quem já marcou alguma coisa, um bit para cada: um zero dele é uma ventoinha
/// parada; o de quem nunca girou pode ser só uma que não existe.
#[derive(Clone, Copy, Default)]
pub struct Seen(pub u32);

impl Seen {
    pub fn rpm(&mut self, index: usize, rpm: f32) -> Option<f32> {
        if !(0.0..20_000.0).contains(&rpm) {
            return None;
        }
        if rpm > 0.0 {
            self.0 |= 1 << index;
        }
        (self.0 & 1 << index != 0).then_some(rpm)
    }
}

/// O que é lento de perguntar ou quase não muda: lido de vez em quando, e
/// repetido nas outras voltas.
struct Slowly {
    every: u32,
    turn: u32,
    last: Measures,
}

impl Slowly {
    fn new(every: u32) -> Self {
        Self { every, turn: 0, last: Measures::default() }
    }

    fn read(&mut self, out: &mut Measures, ask: impl FnOnce(&mut Measures)) {
        if self.turn.is_multiple_of(self.every) {
            self.last = Measures::default();
            ask(&mut self.last);
        }
        self.turn += 1;
        out.join(self.last.clone());
    }
}

/// Com quem se fala: um objeto do WMI, ou um de mentira nos testes.
trait Firmware {
    fn ask(&self, _method: &str, _inputs: &[(&str, Input)], _outputs: &[&str]) -> Result<Vec<Output>, String> {
        Err(NOT_CAPABLE.to_string())
    }

    fn rows(&self, _class: &str) -> Result<Vec<Vec<(String, String)>>, String> {
        Err(NOT_CAPABLE.to_string())
    }

    /// Um pedido e uma resposta no formato do próprio firmware.
    fn exchange(&self, _place: &str, _request: &[u8]) -> Result<Vec<u8>, String> {
        Err(NOT_CAPABLE.to_string())
    }

    /// Um método pelo número dele e o da interface: só os de leitura.
    fn block(&self, _interface: &GUID, _method: u32, _input: &[u8]) -> Result<Vec<u8>, String> {
        Err(NOT_CAPABLE.to_string())
    }

    fn number(&self, method: &str, inputs: &[(&str, Input)], output: &str) -> Result<u64, String> {
        match self.ask(method, inputs, &[output])?.first() {
            Some(Output::Number(value)) => Ok(*value),
            _ => Err(NOT_CAPABLE.to_string()),
        }
    }

    fn bytes(&self, method: &str, inputs: &[(&str, Input)], output: &str) -> Result<Vec<u8>, String> {
        match self.ask(method, inputs, &[output])?.pop() {
            Some(Output::Bytes(bytes)) => Ok(bytes),
            _ => Err(NOT_CAPABLE.to_string()),
        }
    }
}

impl Firmware for crate::wmi::Object<'_> {
    fn ask(&self, method: &str, inputs: &[(&str, Input)], outputs: &[&str]) -> Result<Vec<Output>, String> {
        self.call(method, inputs, outputs)
    }

    fn rows(&self, class: &str) -> Result<Vec<Vec<(String, String)>>, String> {
        crate::wmi::Object::rows(self, class)
    }

    fn exchange(&self, place: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        crate::wmi::Object::exchange(self, place, request)
    }

    fn block(&self, interface: &GUID, method: u32, input: &[u8]) -> Result<Vec<u8>, String> {
        devices::block(interface, method, input)
    }
}

/// Uma volta por todos os sensores.
type Reader = Box<dyn FnMut(&dyn Firmware) -> Result<Measures, String>>;

/// Um jeito de perguntar.
struct Interface {
    brand: &'static str,
    namespace: &'static str,
    class: &'static str,
    /// Parte do nome da instância que responde; vazio = a primeira.
    instance: &'static str,
    /// Os fabricantes em que esta classe quer dizer isto; vazio = o nome basta.
    makers: &'static [&'static str],
    /// O menor intervalo entre duas voltas.
    every: Duration,
    /// Descobre o que existe; erro se nada do que se procura está ali.
    start: fn(&dyn Firmware) -> Result<Reader, String>,
}

/// O mesmo por um dispositivo do Windows, sem WMI.
struct Device {
    /// Sem namespace nem classe; sem fabricantes, é `open` quem confere a máquina.
    interface: Interface,
    open: fn() -> Option<Box<dyn Firmware>>,
}

/// O que o BIOS diz da máquina.
pub struct Machine {
    pub maker: String,
    pub board_maker: String,
    pub board: String,
    pub family: String,
    pub version: String,
}

pub fn machine() -> &'static Machine {
    static MACHINE: OnceLock<Machine> = OnceLock::new();
    MACHINE.get_or_init(|| {
        let read = |name: &str| crate::extras::bios_value(name).trim().to_string();
        Machine { maker: read("SystemManufacturer"), board_maker: read("BaseBoardManufacturer"), board: read("BaseBoardProduct"), family: read("SystemFamily"), version: read("SystemVersion") }
    })
}

impl Machine {
    fn made_by(&self, makers: &[&str]) -> bool {
        [&self.maker, &self.board_maker].iter().any(|name| {
            let name = name.to_lowercase();
            // Pelo começo da palavra: "ASUSTeK" é da "asus".
            name.split(|c: char| !c.is_alphanumeric()).any(|word| makers.iter().any(|maker| word.starts_with(maker)))
        })
    }
}

#[derive(Default)]
struct Latest {
    state: State,
    measures: Measures,
    at: Option<Instant>,
}

static ENABLED: AtomicBool = AtomicBool::new(true);
static RISKY: AtomicBool = AtomicBool::new(false);
static ACCEPTED: AtomicBool = AtomicBool::new(false);
static LATEST: Mutex<Option<Latest>> = Mutex::new(None);
static ASKER: OnceLock<std::thread::Thread> = OnceLock::new();

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn risky() -> bool {
    RISKY.load(Ordering::Relaxed)
}

pub fn set_risky(on: bool) {
    if RISKY.swap(on, Ordering::Relaxed) != on && crate::embedded::module() == Some(crate::embedded::ASUS) {
        crate::kernel::reload();
    }
}

/// O aviso, antes de autorizar.
pub fn accept_risk(owner: Option<HWND>) -> bool {
    let text = localized(&format!("{RISK}\n\n{CARE}\n\nLer mesmo assim?"));
    let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | if owner.is_none() { MB_SETFOREGROUND } else { MESSAGEBOX_STYLE(0) };
    unsafe { MessageBoxW(owner, PCWSTR(text.as_ptr()), PCWSTR(localized("Placa-mãe").as_ptr()), style) == IDYES }
}

/// Achada uma placa dessas, pergunta. Uma vez só: depois, fica nas Opções.
/// Chamada pela janela principal, de tempos em tempos.
pub fn offer() {
    if ACCEPTED.swap(false, Ordering::Relaxed) {
        crate::with_app(|app| app.set_option(RISKY_KEY, true));
    }
    if !enabled() || !crate::elevate::is_elevated() {
        return;
    }
    let waiting = matches!(LATEST.lock().unwrap_or_else(|poison| poison.into_inner()).as_ref(), Some(Latest { state: State::Waiting, .. }));
    // A instância de teste não abre caixas na tela de ninguém.
    if !waiting || std::env::args().any(|arg| arg == "--offscreen") || crate::with_app(|app| app.option(OFFERED_KEY, false)) != Some(false) {
        return;
    }
    crate::with_app(|app| app.set_option(OFFERED_KEY, true));
    std::thread::spawn(|| {
        if accept_risk(None) {
            set_risky(true);
            // A gravação é da thread da janela.
            ACCEPTED.store(true, Ordering::Relaxed);
        }
    });
}

/// A última resposta, e o pedido da próxima.
pub fn read() -> (State, Measures) {
    if !ENABLED.load(Ordering::Relaxed) {
        return (State::Off, Measures::default());
    }
    ASKER.get_or_init(|| std::thread::spawn(ask_forever).thread().clone()).unpark();
    match LATEST.lock().unwrap_or_else(|poison| poison.into_inner()).as_ref() {
        Some(Latest { state: State::Ready(brand), at, .. }) if at.is_none_or(|at| at.elapsed() > STALE) => (State::Refused(brand, TIMEOUT.to_string()), Measures::default()),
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
        let mut waiting = false;
        // A primeira que recusou: é a mais própria da marca.
        let mut refused = None;
        let mut known: Vec<(&str, Vec<String>)> = Vec::new();
        for interface in brands::INTERFACES {
            if !interface.makers.is_empty() && !machine().made_by(interface.makers) {
                continue;
            }
            if !known.iter().any(|(namespace, _)| *namespace == interface.namespace) {
                known.push((interface.namespace, crate::wmi::classes(interface.namespace, false).unwrap_or_default()));
            }
            if !known.iter().any(|(namespace, classes)| *namespace == interface.namespace && classes.iter().any(|class| class.eq_ignore_ascii_case(interface.class))) {
                continue;
            }
            if interface.class == brands::RISKY && !risky() {
                waiting = true;
                continue;
            }
            // Só volta quando a interface recusa ou para de responder.
            let error = crate::wmi::with_object(interface.namespace, interface.class, interface.instance, |object| converse(interface, object)).unwrap_or_else(|error| error);
            if error == REVOKED {
                waiting = true;
            } else {
                refused.get_or_insert((interface.brand, code(&error).to_string()));
            }
        }
        for Device { interface, open } in devices::DEVICES {
            if (interface.makers.is_empty() || machine().made_by(interface.makers))
                && let Some(device) = open()
            {
                let error = converse(interface, &*device);
                refused.get_or_insert((interface.brand, code(&error).to_string()));
            }
        }
        match refused {
            _ if waiting => {
                absent = 0;
                publish(State::Waiting, Measures::default());
            }
            Some((brand, code)) => {
                absent = 0;
                publish(State::Refused(brand, code), Measures::default());
            }
            None => {
                publish(State::Absent, Measures::default());
                // Uma lista vazia é o próprio WMI que falhou: não se sabe se a
                // máquina tem a interface.
                absent += known.iter().any(|(_, classes)| !classes.is_empty()) as u32;
                if absent >= TRIES {
                    return;
                }
            }
        }
        // Quem lê os sensores acorda esta thread a toda hora: só interessa se a
        // autorização veio.
        let started = Instant::now();
        while started.elapsed() < RETRY && !(waiting && risky()) {
            std::thread::park_timeout(RETRY.saturating_sub(started.elapsed()));
        }
    }
}

/// O número no fim de uma mensagem de erro do WMI: "… (0x80041003)".
fn code(error: &str) -> &str {
    error.rsplit_once('(').map_or(error, |(_, code)| code.trim_end_matches(')'))
}

/// Pergunta até o firmware parar de responder; devolve o último erro.
fn converse(interface: &Interface, firmware: &dyn Firmware) -> String {
    let mut reader: Option<Reader> = None;
    let mut failures = 0;
    loop {
        let started = Instant::now();
        if ENABLED.load(Ordering::Relaxed) {
            let read = match &mut reader {
                Some(read) => read(firmware),
                None => (interface.start)(firmware).and_then(|read| reader.insert(read)(firmware)),
            };
            match read {
                Ok(measures) => {
                    failures = 0;
                    publish(State::Ready(interface.brand), measures);
                }
                Err(error) => {
                    failures += 1;
                    if failures == TRIES || error == REVOKED {
                        return error;
                    }
                }
            }
        }
        // `read` a acorda no compasso de quem olha.
        loop {
            std::thread::park();
            if started.elapsed() >= interface.every {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nomes_e_ventoinhas_paradas() {
        let mut measures = Measures::default();
        for (position, place) in [Place::Cpu, Place::Gpu, Place::Other, Place::Cpu].into_iter().enumerate() {
            measures.fan(place, position + 1, 2000.0, "x");
        }
        let names: Vec<&str> = measures.fans.iter().map(|(name, ..)| name.as_str()).collect();
        assert_eq!(names, ["Ventoinha do processador", "Ventoinha da GPU", "Ventoinha 3", "Ventoinha do processador 2"]);
        measures.temperature(GPU, 0.0, "x");
        measures.temperature(CPU, 60.0, "x");
        measures.temperature(CPU, 61.0, "x");
        assert_eq!(measures.temperatures, [(CPU.to_string(), 60.0, "x".to_string())]);
        let mut seen = Seen::default();
        assert_eq!((seen.rpm(0, 0.0), seen.rpm(0, 900.0), seen.rpm(0, 0.0), seen.rpm(1, 65535.0)), (None, Some(900.0), Some(0.0), None));
    }

    #[test]
    fn o_motivo_da_falta() {
        assert_eq!(State::Absent.why_missing(false), None, "numa máquina de mesa o motivo é o do chip");
        assert!(State::Absent.why_missing(true).is_some());
        assert_eq!(State::Refused("MSI", "01".into()).why_missing(false).unwrap(), "o firmware da MSI não respondeu (código 01)");
        assert_eq!(code("falhou (0x80041003)"), "0x80041003");
    }

    #[test]
    fn a_marca_da_maquina() {
        let machine = Machine { maker: "Avell High Performance".into(), board_maker: "Standard".into(), board: String::new(), family: String::new(), version: String::new() };
        assert!(machine.made_by(&["tuxedo", "avell"]) && !machine.made_by(&["xmg"]));
        let machine = Machine { maker: "ASUSTeK COMPUTER INC.".into(), board_maker: "Optimised".into(), board: String::new(), family: String::new(), version: String::new() };
        assert!(machine.made_by(&["asus"]) && !machine.made_by(&["timi"]), "vale o começo da palavra");
    }
}
