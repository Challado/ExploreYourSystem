//! Avisos por programa ("Avisar quando abrir", "quando fechar", "quando usar muito
//! processador" ou "muita memória") e o de algo novo que passou a iniciar com o Windows.
//! As regras de cada programa são escolhas permanentes (`keep::Mode`): guardam-se, mostram-se e
//! tiram-se como as outras.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use crate::keep::{Mode, mode_rule};
use crate::metrics::Metrics;

/// Um aviso a mostrar: o título e o texto do balão, e o arquivo de que fala.
pub struct Alert {
    pub title: String,
    pub text: String,
    pub path: String,
}

/// Uma leitura mais espaçada que isto não emenda na anterior: o "por 5 minutos" recomeça.
const GAP: Duration = Duration::from_secs(90);

/// O que se sabe de um programa vigiado.
#[derive(Default)]
struct Watched {
    copies: usize,
    /// Desde quando passa do limite do processador, e se já se avisou.
    busy: Option<Instant>,
    warned: [bool; 2],
}

thread_local! {
    /// `None` = ainda não se olhou: quem já estava aberto não "abriu".
    static KNOWN: RefCell<Option<(Instant, HashMap<String, Watched>)>> = const { RefCell::new(None) };
    static LAST: Cell<i64> = const { Cell::new(0) };
}

/// O que um limite do processador quer dizer: a porcentagem e os minutos.
pub fn busy_limit(value: u32) -> (f32, u32) {
    ((value / 100) as f32, value % 100)
}

/// O que um programa faz agora: as cópias abertas, o processador (%) e a memória (bytes).
#[derive(Default, Clone, Copy)]
struct Now {
    copies: usize,
    cpu: f32,
    memory: u64,
}

/// Os processos acabaram de ser lidos: o que há a avisar.
pub fn track(m: &Metrics) -> Vec<Alert> {
    if LAST.replace(m.now) == m.now {
        return Vec::new();
    }
    let mut open: HashMap<String, Now> = HashMap::new();
    for p in m.procs.values().filter(|p| p.ended.is_none()) {
        let now = open.entry(p.name.to_lowercase()).or_default();
        now.copies += 1;
        now.cpu += p.cpu;
        now.memory += p.own_memory();
    }
    let when = Instant::now();
    KNOWN.with_borrow_mut(|known| {
        let before = known.take();
        let fresh = before.is_none();
        let (last, mut watched) = before.unwrap_or_else(|| (when, HashMap::new()));
        let names: HashSet<String> = crate::keep::alerted().into_iter().collect();
        watched.retain(|name, _| names.contains(name));
        let mut alerts = Vec::new();
        for name in names {
            let now = open.get(&name).copied().unwrap_or_default();
            let new = !watched.contains_key(&name);
            let state = watched.entry(name.clone()).or_default();
            let rule = |mode| mode_rule(mode, &name);
            for (title, text) in judge(state, &now, new || fresh, when, last, [rule(Mode::Opens), rule(Mode::Closes), rule(Mode::Busy), rule(Mode::Heavy)]) {
                let path = m.procs.values().find(|p| p.ended.is_none() && p.name.eq_ignore_ascii_case(&name)).and_then(|p| crate::process::image(p.pid).0).unwrap_or_default();
                alerts.push(Alert { title: title.to_string(), text: format!("{name} — {text}"), path });
            }
            state.copies = now.copies;
        }
        *known = Some((when, watched));
        alerts
    })
}

/// Compara o que o programa faz com o que se quer saber dele. `first`: é a primeira vez que se
/// olha para ele. As regras: abrir, fechar, processador e memória.
fn judge(state: &mut Watched, now: &Now, first: bool, when: Instant, last: Instant, [opens, closes, busy, heavy]: [Option<u32>; 4]) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if !first && opens.is_some() && state.copies == 0 && now.copies > 0 {
        out.push(("Programa aberto", "abriu agora".to_string()));
    }
    if !first && closes.is_some() && state.copies > 0 && now.copies == 0 {
        out.push(("Programa fechado", "fechou agora".to_string()));
    }
    match busy.map(busy_limit) {
        Some((limit, minutes)) if now.cpu > limit => {
            let since = *state.busy.get_or_insert(when);
            let since = if when.duration_since(last) > GAP { *state.busy.insert(when) } else { since };
            if !state.warned[0] && when.duration_since(since) >= Duration::from_secs(60 * minutes as u64) {
                state.warned[0] = true;
                let text = match minutes {
                    1 => format!("acima de {limit:.0} % há 1 minuto: agora {:.0} %", now.cpu),
                    _ => format!("acima de {limit:.0} % há {minutes} minutos: agora {:.0} %", now.cpu),
                };
                out.push(("Muito uso do processador", text));
            }
        }
        // Só avisa de novo depois de voltar ao normal.
        _ => (state.busy, state.warned[0]) = (None, false),
    }
    match heavy.map(|megabytes| (megabytes as u64) << 20) {
        Some(limit) if now.memory > limit => {
            if !std::mem::replace(&mut state.warned[1], true) {
                out.push(("Muita memória em uso", format!("passou de {}: agora {}", crate::perf::bytes(limit as f64), crate::perf::bytes(now.memory as f64))));
            }
        }
        // Com folga, para um programa bem no limite não avisar sem parar.
        Some(limit) if now.memory > limit / 10 * 9 => {}
        _ => state.warned[1] = false,
    }
    out
}

// --- Algo novo iniciando com o Windows ------------------------------------------------------

/// A opção que liga o aviso.
pub const STARTUP_KEY: &str = "startup.watch";
pub const STARTUP_LABEL: &str = "Avisar quando algo novo passar a iniciar com o Windows";
const FILE: &str = "startup.txt";
/// A primeira conferência espera o logon assentar; as outras são espaçadas.
const FIRST: Duration = Duration::from_secs(120);
const EVERY: Duration = Duration::from_secs(20 * 60);

struct Startup {
    path: Option<PathBuf>,
    next: Option<Instant>,
    answer: Option<Receiver<Vec<Alert>>>,
}

static STARTUP: Mutex<Startup> = Mutex::new(Startup { path: None, next: None, answer: None });

pub fn watch_startup(on: bool, folder: Option<PathBuf>) {
    if let Ok(mut startup) = STARTUP.lock() {
        startup.path = folder.map(|folder| folder.join(FILE));
        startup.next = (on && startup.path.is_some()).then(|| Instant::now() + FIRST);
    }
}

pub fn watches_startup() -> bool {
    STARTUP.lock().is_ok_and(|startup| startup.next.is_some())
}

/// A cada tique: começa uma conferência, se é hora, e entrega o que a anterior achou.
pub fn startup() -> Vec<Alert> {
    let Ok(mut startup) = STARTUP.lock() else { return Vec::new() };
    if let Some(found) = startup.answer.as_ref().and_then(|answer| answer.try_recv().ok()) {
        startup.answer = None;
        return found;
    }
    if startup.answer.is_none() && startup.next.is_some_and(|next| Instant::now() >= next) {
        startup.next = Some(Instant::now() + EVERY);
        let Some(path) = startup.path.clone() else { return Vec::new() };
        let (send, answer) = channel();
        startup.answer = Some(answer);
        let _ = std::thread::Builder::new().name("inicializacao".into()).spawn(move || {
            use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
            let com = unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
                CoInitializeEx(None, COINIT_MULTITHREADED).is_ok()
            };
            let _ = send.send(check(&path));
            if com {
                unsafe { CoUninitialize() };
            }
        });
    }
    Vec::new()
}

fn check(path: &std::path::Path) -> Vec<Alert> {
    let rows = crate::autoruns::starters();
    let before = std::fs::read_to_string(path).ok();
    let (new, text) = compare(before.as_deref(), &rows.iter().map(|row| row.key.clone()).collect::<Vec<_>>());
    if let Some(text) = text {
        let _ = std::fs::write(path, text);
    }
    // Uma atualização do Windows traz dezenas de tarefas de uma vez: um aviso só diz tudo.
    const SHOWN: usize = 3;
    let title = || "Passou a iniciar com o Windows".to_string();
    let found: Vec<_> = rows.iter().filter(|row| new.contains(&row.key)).collect();
    let mut out: Vec<Alert> = found
        .iter()
        .take(SHOWN)
        .map(|row| Alert { title: title(), text: format!("{} — {}", row.cells[0], row.cells[crate::autoruns::CELL_COMMAND]), path: row.icon.clone() })
        .collect();
    if found.len() > SHOWN {
        out.push(Alert { title: title(), text: format!("… e mais {} itens: veja em Execuções automáticas", found.len() - SHOWN), path: String::new() });
    }
    out
}

/// As chaves que não estavam na lista gravada, e a lista a gravar (se mudou). Sem lista, tudo o
/// que há é o ponto de partida. O que sai continua conhecido: um programa que se
/// tira e se põe a cada atualização não é novidade.
fn compare(before: Option<&str>, keys: &[String]) -> (HashSet<String>, Option<String>) {
    let known: HashSet<&str> = before.unwrap_or_default().lines().collect();
    // De um assunto que a lista gravada ainda não tinha (os serviços, numa versão nova), o que há é
    // ponto de partida, como na primeira vez.
    const SERVICE: &str = "servico|";
    let first = before.is_some() && !known.iter().any(|key| key.starts_with(SERVICE));
    let new: HashSet<String> = keys.iter().filter(|key| !known.contains(key.as_str())).cloned().collect();
    if new.is_empty() && before.is_some() {
        return (new, None);
    }
    let mut all: Vec<&str> = known.into_iter().chain(new.iter().map(String::as_str)).filter(|key| !key.is_empty()).collect();
    all.sort_unstable();
    let text = all.join("\n") + "\n";
    (if before.is_some() { new.into_iter().filter(|key| !(first && key.starts_with(SERVICE))).collect() } else { HashSet::new() }, Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abrir_fechar_e_exagerar() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let now = |copies, cpu, megabytes: u64| Now { copies, cpu, memory: megabytes << 20 };
        let rules = [Some(1), Some(1), Some(2501), Some(500)];
        let titles = |found: Vec<(&'static str, String)>| found.into_iter().map(|(title, _)| title).collect::<Vec<_>>();
        let mut state = Watched::default();
        let mut step = |now: Now, first, seconds: u64| {
            let found = titles(judge(&mut state, &now, first, after(seconds), after(seconds.saturating_sub(30)), rules));
            state.copies = now.copies;
            found
        };
        assert!(step(now(1, 0.0, 10), true, 0).is_empty(), "já estava aberto");
        assert_eq!(step(now(0, 0.0, 0), false, 30), ["Programa fechado"]);
        assert_eq!(step(now(2, 90.0, 10), false, 60), ["Programa aberto"]);
        assert!(step(now(3, 90.0, 10), false, 90).is_empty(), "outra cópia não é abrir, e ainda não deu um minuto");
        assert_eq!(step(now(3, 90.0, 501), false, 120), ["Muito uso do processador", "Muita memória em uso"]);
        assert!(step(now(3, 90.0, 900), false, 150).is_empty(), "uma vez só");
        assert!(step(now(3, 1.0, 480), false, 180).is_empty());
        assert!(step(now(3, 90.0, 510), false, 210).is_empty(), "não chegou a voltar ao normal na memória");
        assert!(step(now(3, 1.0, 100), false, 240).is_empty());
        assert_eq!(step(now(3, 1.0, 510), false, 270), ["Muita memória em uso"]);
    }

    #[test]
    fn um_buraco_nas_leituras_recomeca_a_conta() {
        let start = Instant::now();
        let mut state = Watched::default();
        let now = Now { copies: 1, cpu: 99.0, memory: 0 };
        assert!(judge(&mut state, &now, true, start, start, [None, None, Some(5001), None]).is_empty());
        assert!(judge(&mut state, &now, false, start + Duration::from_secs(3600), start, [None, None, Some(5001), None]).is_empty());
    }

    #[test]
    fn so_o_novo_avisa() {
        let keys = |list: &[&str]| list.iter().map(|key| key.to_string()).collect::<Vec<_>>();
        let (new, text) = compare(None, &keys(&["b", "a"]));
        assert_eq!((new.len(), text.as_deref()), (0, Some("a\nb\n")));
        let (new, text) = compare(text.as_deref(), &keys(&["b", "c"]));
        assert_eq!((new.into_iter().collect::<Vec<_>>(), text.as_deref()), (keys(&["c"]), Some("a\nb\nc\n")));
        assert_eq!(compare(text.as_deref(), &keys(&["a"])), (HashSet::new(), None));
        // Os primeiros serviços não são novidade; os seguintes, sim.
        let (new, text) = compare(text.as_deref(), &keys(&["d", "servico||servico|x"]));
        assert_eq!(new.into_iter().collect::<Vec<_>>(), keys(&["d"]));
        let (new, _) = compare(text.as_deref(), &keys(&["servico||servico|x", "servico||servico|y"]));
        assert_eq!(new.into_iter().collect::<Vec<_>>(), keys(&["servico||servico|y"]));
    }

    #[test]
    fn limites_por_extenso() {
        assert_eq!((busy_limit(2505), busy_limit(1005)), ((25.0, 5), (10.0, 5)));
    }
}
