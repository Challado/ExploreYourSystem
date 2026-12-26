//! O firewall do Windows XP (SP2) diante das conexões: o que ele faria com quem chegasse a cada
//! porta e o que ele barrou, se estiver anotando. E as portas que o Windows separou.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cell::{Global, Shared};
use crate::network::Job;
use crate::reg::Key;
use crate::win::*;

/// Uma pergunta: o programa, se é TCP, se é IPv6 e a porta.
pub type Question = (String, bool, bool, u16);

static WANTED: Shared<Vec<Question>> = Shared::new(Vec::new());
static KNOWN: Global<Vec<(Question, u32, &'static str)>> = Global::new(Vec::new());
const REFRESH_MS: u32 = 600_000;

static ANSWERS: Job<Vec<(Question, &'static str)>> = Job::new(|_| {
    let wanted = WANTED.with(core::mem::take);
    let library = crate::com::Library::open();
    let wall = library.as_ref().and_then(crate::com::Firewall::open);
    wanted
        .into_iter()
        .map(|question| {
            let answer = wall.as_ref().and_then(|wall| wall.passes(&question.0, question.2, question.3, question.1));
            let text = match answer {
                None => "",
                Some((false, _)) => "Barra",
                Some((true, true)) => "Deixa entrar, com restrição",
                Some((true, false)) => "Deixa entrar",
            };
            (question, text)
        })
        .collect()
});

/// O que o firewall faria com quem chegasse a cada porta; vazio enquanto não se sabe.
pub fn of(questions: &[Question]) -> Vec<&'static str> {
    let now = unsafe { GetTickCount() };
    let ready = ANSWERS.take().unwrap_or_default();
    KNOWN.with(|known| {
        for (question, answer) in ready {
            known.retain(|(old, ..)| *old != question);
            known.push((question, now, answer));
        }
        let find = |question: &Question| known.iter().find(|(old, ..)| old == question);
        let mut missing: Vec<Question> = Vec::new();
        for question in questions {
            if find(question).is_none_or(|(_, at, _)| now.wrapping_sub(*at) >= REFRESH_MS) && !missing.contains(question) {
                missing.push(question.clone());
            }
        }
        if !missing.is_empty() && ANSWERS.idle() {
            WANTED.with(|wanted| *wanted = missing);
            ANSWERS.start(Vec::new());
        }
        questions.iter().map(|question| find(question).map_or("", |(.., answer)| answer)).collect()
    })
}

/// Uma tentativa barrada, somada às iguais.
#[derive(Clone, PartialEq, Debug)]
pub struct Barred {
    pub protocol: String,
    pub from: String,
    pub from_port: u16,
    pub to: String,
    pub to_port: u16,
    /// Chegava de fora? `None` = o registro não diz.
    pub inward: Option<bool>,
    pub times: u32,
    /// "2004-08-12 10:20:30", como ele a escreveu.
    pub first: String,
    pub last: String,
}

/// O arquivo em que o firewall anota: "data hora ação protocolo de para porta porta …", e no fim
/// se chegava ou saía.
fn parse(text: &str) -> Vec<Barred> {
    let mut out: Vec<Barred> = Vec::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.len() < 8 || words[2] != "DROP" {
            continue;
        }
        let when = [words[0], words[1]].join(" ");
        let inward = match words.last() {
            Some(&"RECEIVE") => Some(true),
            Some(&"SEND") => Some(false),
            _ => None,
        };
        let port = |at: usize| words[at].parse::<u16>().unwrap_or(0);
        // A porta emprestada a quem começa muda a cada vez: não conta.
        let (from_port, to_port) = (if inward == Some(true) { 0 } else { port(6) }, port(7));
        let one = Barred { protocol: words[3].to_string(), from: words[4].to_string(), from_port, to: words[5].to_string(), to_port, inward, times: 1, first: when.clone(), last: when };
        match out.iter_mut().find(|old| (&old.protocol, &old.from, old.from_port, &old.to, old.to_port, old.inward) == (&one.protocol, &one.from, one.from_port, &one.to, one.to_port, one.inward)) {
            Some(old) => (old.times, old.last) = (old.times + 1, one.last),
            None => out.push(one),
        }
    }
    out.sort_by(|a, b| b.last.cmp(&a.last));
    out.truncate(200);
    out
}

pub enum Found {
    List(Vec<Barred>),
    /// Este Windows não anota, ou a anotação está desligada.
    Silent,
    /// Não há firewall do Windows.
    Nothing,
}

/// O que o firewall anotou por último.
pub fn barred() -> Found {
    const POLICY: &str = "SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy";
    if Key::open(HKLM, POLICY).is_none() {
        return Found::Nothing;
    }
    let logging = ["StandardProfile", "DomainProfile"].iter().filter_map(|profile| Key::open(HKLM, &[POLICY, profile, "Logging"].join("\\"))).find(|key| key.number("LogDroppedPackets").unwrap_or(0) != 0);
    let Some(logging) = logging else { return Found::Silent };
    let path = logging.text("LogFilePath").filter(|path| !path.is_empty()).unwrap_or_else(|| "%windir%\\pfirewall.log".to_string());
    let path = crate::text::expand(&path);
    // Pode ter 4 MB, e a página pergunta a cada volta: só se lê de novo o que mudou.
    static KEPT: Global<(Option<(u64, u64)>, Vec<Barred>)> = Global::new((None, Vec::new()));
    let stamp = crate::sys::stamp_of(&path).map(|(modified, size)| (modified, size as u64));
    if let Some(list) = KEPT.with(|kept| (kept.0.is_some() && kept.0 == stamp).then(|| kept.1.clone())) {
        return Found::List(list);
    }
    let bytes = crate::config::read_file(&path).unwrap_or_default();
    // Só o fim: é o que interessa, e um arquivo cheio tem 4 MB.
    let end = &bytes[bytes.len().saturating_sub(128 << 10)..];
    let start = if end.len() < bytes.len() { end.iter().position(|b| *b == b'\n').map_or(0, |at| at + 1) } else { 0 };
    let list = parse(&String::from_utf8_lossy(&end[start..]));
    KEPT.with(|kept| *kept = (stamp, list.clone()));
    Found::List(list)
}

/// "1433-1434": o começo e o fim de uma faixa.
fn range(text: &str) -> Option<(u16, u16)> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    let (first, last) = (first.trim().parse().ok()?, last.trim().parse().ok()?);
    (first <= last).then_some((first, last))
}

/// As portas que o Windows (2000 e XP) não empresta a ninguém, porque alguém mandou separar.
pub fn reserved() -> Vec<(u16, u16)> {
    Key::open(HKLM, "SYSTEM\\CurrentControlSet\\Services\\Tcpip\\Parameters").map_or(Vec::new(), |key| key.list("ReservedPorts").iter().filter_map(|text| range(text)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_o_firewall_anotou() {
        let text = "#Version: 1.5\r\n#Fields: date time action protocol src-ip dst-ip src-port dst-port size\r\n2004-08-12 10:20:30 DROP TCP 10.0.0.9 10.0.0.2 4001 445 48 S 1 0 64240 - - - RECEIVE\r\n2004-08-12 10:20:33 DROP TCP 10.0.0.9 10.0.0.2 4002 445 48 S 1 0 64240 - - - RECEIVE\r\n2004-08-12 10:20:31 OPEN TCP 10.0.0.2 1.1.1.1 1025 80 - - - - - - - - -\r\n2004-08-12 10:21:00 DROP ICMP 10.0.0.9 10.0.0.2 - - 60 - - - - 8 0 - RECEIVE\r\n2004 x\r\n";
        let found = parse(text);
        assert_eq!(found.iter().map(|b| (b.protocol.as_str(), b.to_port, b.from_port, b.times, b.inward)).collect::<Vec<_>>(), [("ICMP", 0, 0, 1, Some(true)), ("TCP", 445, 0, 2, Some(true))]);
        assert_eq!((found[1].first.as_str(), found[1].last.as_str()), ("2004-08-12 10:20:30", "2004-08-12 10:20:33"));
    }

    #[test]
    fn portas_separadas() {
        assert_eq!((range("1433-1434"), range("80"), range("9-2"), range("x")), (Some((1433, 1434)), Some((80, 80)), None, None));
        let _ = (barred(), reserved());
    }

    #[test]
    fn o_que_ele_responde() {
        let ask = [("C:\\nada.exe".to_string(), true, false, 80)];
        for _ in 0..100 {
            of(&ask);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::println!("{:?}", of(&ask));
    }
}
