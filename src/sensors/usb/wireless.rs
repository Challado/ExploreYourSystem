//! A bateria de mouses, teclados e fones sem fio da Logitech, ligados ao receptor da própria marca
//! (ou pelo cabo): o Windows não a mostra. As perguntas são as da norma que a fabricante
//! publica (HID++): o aparelho diz em que lugar guarda cada recurso, e o recurso responde.

use super::*;

pub const VENDOR: u16 = 0x046D;

/// Quem pergunta: volta igual na resposta, e a distingue das outras.
const WHO: u8 = 0x0D;
const SHORT: (u8, usize) = (0x10, 7);
const LONG: (u8, usize) = (0x11, 20);
const NAME: u16 = 0x0005;
/// Os três jeitos de dizer a carga, do mais novo ao mais antigo.
const BATTERY: [u16; 3] = [0x1004, 0x1000, 0x1001];

const EVERY: Duration = Duration::from_secs(60);
/// Quem dorme não responde: a carga que ele disse por último ainda vale.
const KEEP: Duration = Duration::from_secs(12 * 3600);
const PATIENCE: u32 = 250;

/// Um receptor, ou um aparelho no cabo. Os recados curtos e os longos chegam por portas
/// separadas no Windows.
struct Receiver {
    path: String,
    short: Option<String>,
    long: Option<String>,
    link: Option<Link<Pipe>>,
    read: Option<Instant>,
    known: Vec<Known>,
}

struct Known {
    /// 1 a 6 no receptor; 0xFF pelo cabo.
    index: u8,
    /// Onde ele guarda a carga; nenhum nos da norma antiga.
    battery: Option<(u16, u8)>,
    name: String,
    level: Vec<Reading>,
    at: Option<Instant>,
}

struct Link<T> {
    short: Option<T>,
    long: Option<T>,
}

/// Uma resposta: o que veio, ou o código do erro na norma antiga.
#[derive(Debug, PartialEq)]
enum Answer {
    Data(Vec<u8>),
    Old(u8),
    Refused,
}

impl<T: Talk> Link<T> {
    /// Manda ao aparelho `index` e espera a resposta, que pode vir por qualquer das duas portas.
    fn ask(&mut self, index: u8, place: u8, function: u8, rest: &[u8]) -> Option<Answer> {
        [&mut self.short, &mut self.long].into_iter().flatten().for_each(Talk::flush);
        let mut message = vec![0, index, place, function];
        message.extend(rest);
        let (pipe, (number, size)) = match (&mut self.short, &mut self.long) {
            (Some(short), _) if message.len() <= SHORT.1 => (short, SHORT),
            (_, Some(long)) => (long, LONG),
            _ => return None,
        };
        message[0] = number;
        message.resize(size, 0);
        pipe.send(&message).then_some(())?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(PATIENCE as u64) {
            let mut any = false;
            for pipe in [&mut self.short, &mut self.long].into_iter().flatten() {
                let Some(data) = pipe.next(10) else { continue };
                any = true;
                match data[..] {
                    [_, from, 0x8F, a, b, code, ..] if from == index && (a, b) == (place, function) => return Some(Answer::Old(code)),
                    [_, from, 0xFF, a, b, ..] if from == index && (a, b) == (place, function) => return Some(Answer::Refused),
                    [_, from, a, b, ref rest @ ..] if from == index && (a, b) == (place, function) => return Some(Answer::Data(rest.to_vec())),
                    _ => {}
                }
            }
            if !any && cfg!(test) {
                break;
            }
        }
        None
    }

    /// Um recurso da norma nova: `function` é a pergunta que se faz a ele.
    fn feature(&mut self, index: u8, place: u8, function: u8, rest: &[u8]) -> Option<Vec<u8>> {
        match self.ask(index, place, function << 4 | WHO, rest)? {
            Answer::Data(data) => Some(data),
            _ => None,
        }
    }

    /// Onde o aparelho guarda um recurso; `None` se não o tem.
    fn place(&mut self, index: u8, feature: u16) -> Option<u8> {
        let [high, low] = feature.to_be_bytes();
        self.feature(index, 0, 0, &[high, low])?.first().copied().filter(|place| *place > 0)
    }

    /// Há alguém ali? Responde quem é.
    fn meet(&mut self, index: u8) -> Option<Known> {
        let known = |battery, name| Some(Known { index, battery, name, level: Vec::new(), at: None });
        match self.ask(index, 0, 1 << 4 | WHO, &[0, 0, 0x5A])? {
            Answer::Data(data) if data.first().is_some_and(|major| *major >= 2) && data.get(2) == Some(&0x5A) => {
                let battery = BATTERY.into_iter().find_map(|feature| Some((feature, self.place(index, feature)?)));
                let name = self.name(index).unwrap_or_default();
                battery.and_then(|battery| known(Some(battery), name))
            }
            // "Não conheço a pergunta": é da norma antiga. O próprio receptor também responde assim.
            Answer::Old(1) if index != 0xFF => known(None, String::new()),
            _ => None,
        }
    }

    fn name(&mut self, index: u8) -> Option<String> {
        let place = self.place(index, NAME)?;
        let length = self.feature(index, place, 0, &[])?.first().copied()?.min(64) as usize;
        let mut name = Vec::new();
        while name.len() < length {
            let part = self.feature(index, place, 1, &[name.len() as u8])?;
            let part: Vec<u8> = part.into_iter().take(length - name.len()).take_while(|c| *c != 0).collect();
            if part.is_empty() {
                break;
            }
            name.extend(part);
        }
        Some(ascii_at(&name, 0))
    }

    fn level(&mut self, known: &Known) -> Option<Vec<Reading>> {
        let Some((feature, place)) = known.battery else {
            // Na antiga são registros: num a carga em %, no outro só um degrau.
            return match self.ask(known.index, 0x81, 0x0D, &[0, 0, 0])? {
                Answer::Data(data) if data.first().is_some_and(|level| (1..=100).contains(level)) => Some(vec![charge(data[0], matches!(data.get(2).map(|state| state >> 6), Some(1)))]),
                _ => match self.ask(known.index, 0x81, 0x07, &[0, 0, 0])? {
                    Answer::Data(data) => step(match data.first()? {
                        1..=2 => 0,
                        3..=4 => 1,
                        5..=6 => 2,
                        7 => 3,
                        _ => return None,
                    }),
                    _ => None,
                },
            };
        };
        let data = self.feature(known.index, place, u8::from(feature == 0x1004), &[])?;
        let at = |index: usize| data.get(index).copied().unwrap_or(0);
        match feature {
            0x1004 if (1..=100).contains(&at(0)) => Some(vec![charge(at(0), matches!(at(2), 1 | 2))]),
            // Os que não contam em %: um bit por degrau.
            0x1004 => (0..4).rev().find(|bit| at(1) >> bit & 1 != 0).and_then(step),
            0x1000 => (1..=100).contains(&at(0)).then(|| vec![charge(at(0), matches!(at(2), 1 | 2 | 4))]),
            _ => {
                let volts = u16::from_be_bytes([at(0), at(1)]) as f32 / 1000.0;
                (2.5..5.0).contains(&volts).then(|| vec![number("Tensão", Kind::Voltage, volts, if at(2) & 0x80 != 0 && at(2) & 7 == 0 { CHARGING } else { "este aparelho não diz a carga em %, só a tensão da bateria" })])
            }
        }
    }
}

const CHARGING: &str = "carregando";

fn charge(level: u8, charging: bool) -> Reading {
    number("Carga", Kind::Percent, level as f32, if charging { CHARGING } else { "o que o aparelho disse ao receptor" })
}

/// Só quatro degraus: um percentual seria inventado.
fn step(level: usize) -> Option<Vec<Reading>> {
    ["vazia", "baixa", "média", "cheia"].get(level).map(|text| vec![words("Carga", Kind::Health, *text, "o que o aparelho disse ao receptor")])
}

#[derive(Default)]
pub struct Receivers(Vec<Receiver>);

/// O que as portas de um mesmo aparelho têm em comum: o caminho sem o número da porta.
fn family(path: &str) -> String {
    let path = path.to_lowercase();
    let mut parts = path.split('#').map(str::to_string).collect::<Vec<_>>();
    if let Some(ids) = parts.get_mut(1) {
        *ids = ids.split("&col").next().unwrap_or_default().to_string();
    }
    if let Some(instance) = parts.get_mut(2) {
        *instance = instance.rsplit_once('&').map_or(instance.clone(), |(start, _)| start.to_string());
    }
    parts.truncate(3);
    parts.join("#")
}

/// Os receptores do fabricante são todos os produtos C5xx.
fn is_receiver(path: &str) -> bool {
    path.contains("pid_c5")
}

impl Receivers {
    /// Acha as portas da norma entre as do teclado e as do mouse: as da página do fabricante
    /// com o tamanho dos recados.
    pub fn look(&mut self, paths: Vec<String>) {
        let mut found: Vec<Receiver> = Vec::new();
        for path in paths {
            let Some((caps, _)) = Handle::open(&path, 0).and_then(|handle| describe(&handle)) else { continue };
            let sizes = (caps.InputReportByteLength as usize, caps.OutputReportByteLength as usize);
            if caps.UsagePage < 0xFF00 || ![SHORT.1, LONG.1].iter().any(|size| sizes == (*size, *size)) {
                continue;
            }
            let family = family(&path);
            let index = found.iter().position(|receiver| receiver.path == family).unwrap_or_else(|| {
                found.push(Receiver { path: family, short: None, long: None, link: None, read: None, known: Vec::new() });
                found.len() - 1
            });
            *(if sizes.0 == SHORT.1 { &mut found[index].short } else { &mut found[index].long }) = Some(path);
        }
        // Os que continuam no lugar mantêm o que já se sabe.
        for receiver in found.iter_mut() {
            if let Some(old) = self.0.iter().position(|old| old.path == receiver.path && old.short == receiver.short && old.long == receiver.long) {
                *receiver = self.0.swap_remove(old);
            }
        }
        self.0 = found;
    }

    pub fn close(&mut self) {
        for receiver in &mut self.0 {
            (receiver.link, receiver.read) = (None, None);
            receiver.known.clear();
        }
    }

    /// Com a opção desligada: há um receptor, e o que ele sabe só vem se perguntado. O que usa
    /// cabo fala a mesma língua, mas não tem carga a dizer: fica de fora.
    pub fn silent(&self) -> Option<Device> {
        self.0.iter().any(|receiver| is_receiver(&receiver.path)).then(|| Device::plain("battery|logitech", "Logitech", "Logitech", Class::Battery, vec![words("Leitura", Kind::Health, NOT_REPORTED, SILENT)]))
    }

    pub fn read(&mut self) -> Vec<Device> {
        let mut out: Vec<Device> = Vec::new();
        for receiver in &mut self.0 {
            if due(receiver.read, EVERY) {
                receiver.read = Some(Instant::now());
                let open = |path: &Option<String>| path.as_ref().and_then(|path| Pipe::open(path, true));
                let link = receiver.link.get_or_insert_with(|| Link { short: open(&receiver.short), long: open(&receiver.long) });
                turn(link, &mut receiver.known);
                if receiver.known.is_empty() {
                    receiver.link = None;
                }
            }
            for known in receiver.known.iter().filter(|known| known.at.is_some_and(|at| at.elapsed() < KEEP)) {
                let name = if known.name.is_empty() { format!("Aparelho sem fio {}", known.index) } else { known.name.clone() };
                let key = format!("battery|logitech|{}|{}", known.name.to_lowercase().replace('|', " "), known.index);
                if !out.iter().any(|device| device.key == key) {
                    out.push(Device::plain(key, name.clone(), name, Class::Battery, known.level.clone()));
                }
            }
        }
        out
    }
}

/// Uma volta por um receptor: quem está ali e com quanta carga.
fn turn<T: Talk>(link: &mut Link<T>, known: &mut Vec<Known>) {
    let wired = known.iter().any(|one| one.index == 0xFF);
    let places: Vec<u8> = if wired { vec![0xFF] } else { [0xFF].into_iter().chain(1..=6).collect() };
    for index in places {
        if !known.iter().any(|one| one.index == index) {
            let Some(new) = link.meet(index) else { continue };
            known.push(new);
        }
        if let Some(one) = known.iter_mut().find(|one| one.index == index)
            && let Some(level) = link.level(one)
        {
            (one.level, one.at) = (level, Some(Instant::now()));
        }
        // Pelo cabo há um só.
        if index == 0xFF && known.iter().any(|one| one.index == 0xFF) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receptor_calado() {
        let receiver = |path: &str| Receiver { path: family(path), short: None, long: None, link: None, read: None, known: Vec::new() };
        let wired = receiver(r"\\?\HID#VID_046D&PID_C08B&MI_01&Col01#8&1&0&0000#{x}");
        let dongle = receiver(r"\\?\HID#VID_046D&PID_C52B&MI_02&Col01#8&2&0&0000#{x}");
        assert!(Receivers(vec![wired]).silent().is_none());
        assert_eq!(Receivers(vec![dongle]).silent().map(|device| device.readings), Some(vec![words("Leitura", Kind::Health, NOT_REPORTED, SILENT)]));
    }

    /// Um receptor de mentira com um mouse novo na porta 1, um teclado antigo na 2 e um que dorme.
    #[derive(Default)]
    struct Fake {
        out: std::collections::VecDeque<Vec<u8>>,
        asleep: bool,
    }

    impl Talk for Fake {
        fn next(&mut self, _: u32) -> Option<Vec<u8>> {
            self.out.pop_front()
        }
        fn feature(&mut self, _: u8, _: usize) -> Option<Vec<u8>> {
            None
        }
        fn send(&mut self, message: &[u8]) -> bool {
            assert_eq!(message.len(), SHORT.1);
            let (index, place, function, rest) = (message[1], message[2], message[3], &message[4..]);
            let long = |data: &[u8]| {
                let mut out = vec![0x11, index, place, function];
                out.extend(data);
                out.resize(20, 0);
                out
            };
            let error = |code: u8| vec![0x10, index, 0x8F, place, function, code, 0];
            // Um movimento do mouse no meio: não é resposta.
            self.out.push_back(vec![0x11, 1, 9, 0, 1, 2, 3]);
            let answer = match (index, place, function & 0xF0) {
                (1, ..) if self.asleep => return true,
                (1, 0, 0x10) => long(&[4, 5, rest[2]]),
                (1, 0, 0) => long(&[match u16::from_be_bytes([rest[0], rest[1]]) {
                    0x0005 => 3,
                    0x1000 => 6,
                    _ => 0,
                }]),
                (1, 3, 0) => long(&[20]),
                (1, 3, 0x10) => long(if rest[0] == 0 { b"Mouse sem fio de" } else { b" mesa\0\0" }),
                (1, 6, 0) => long(&[70, 50, 1]),
                (2, 0x81, _) if function == 0x0D => vec![0x10, 2, 0x81, 0x0D, 45, 0, 0],
                (2, ..) => error(1),
                (0xFF, ..) => error(1),
                _ => error(8),
            };
            self.out.push_back(answer);
            true
        }
    }

    #[test]
    fn um_receptor_com_dois() {
        let mut link = Link { short: Some(Fake::default()), long: None };
        let mut known = Vec::new();
        turn(&mut link, &mut known);
        assert_eq!(known.iter().map(|one| (one.index, one.name.as_str(), one.battery)).collect::<Vec<_>>(), [(1, "Mouse sem fio de mes", Some((0x1000, 6))), (2, "", None)]);
        assert_eq!((&known[0].level, &known[1].level), (&vec![charge(70, true)], &vec![charge(45, false)]));
        // Dormindo, fica a última carga.
        link.short.as_mut().unwrap().asleep = true;
        turn(&mut link, &mut known);
        assert_eq!(known[0].level, [charge(70, true)]);
    }

    #[test]
    fn as_portas_de_um_so() {
        let (a, b) = (r"\\?\HID#VID_046D&PID_C52B&MI_02&Col01#8&1a2b&0&0000#{4d1e55b2}", r"\\?\hid#vid_046d&pid_c52b&mi_02&col02#8&1a2b&0&0001#{4d1e55b2}");
        assert_eq!(family(a), family(b));
        assert_ne!(family(a), family(r"\\?\hid#vid_046d&pid_c52b&mi_02&col02#8&9999&0&0001#{4d1e55b2}"));
    }

    #[test]
    fn degraus() {
        assert_eq!(step(1), Some(vec![words("Carga", Kind::Health, "baixa", "o que o aparelho disse ao receptor")]));
        assert_eq!(step(9), None);
    }
}
