//! Avisos por programa ("Avisar quando…": abrir, fechar, usar muito processador ou muita
//! memória) e o de algo novo que passou a iniciar com o Windows. Aparecem no balão
//! (`notice`) e no Histórico.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::app::{change, with};
use crate::cell::{Global, Shared};
use crate::config::{self, Config};
use crate::limits::Alert;
use crate::network::Job;
use crate::pages::{AUTORUNS, HISTORY, PROCESSES, process_key};
use crate::sys::{Sys, windows};
use crate::text::*;
use crate::ui::Menu;

/// O que se quer saber de um programa: a posição em `KINDS`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Opens,
    Closes,
    /// O valor é a porcentagem vezes 100, mais os minutos.
    Busy,
    /// O valor é em megabytes.
    Heavy,
}

/// Cada aviso, a chave em que é gravado (`nome:valor|nome:valor`) e o nome dele.
pub const KINDS: [(Kind, &str, &str); 4] = [
    (Kind::Opens, "alert.opens.keep", "Avisar quando abrir"),
    (Kind::Closes, "alert.closes.keep", "Avisar quando fechar"),
    (Kind::Busy, "alert.busy.keep", "Avisar quando usar muito processador"),
    (Kind::Heavy, "alert.heavy.keep", "Avisar quando usar muita memória"),
];
const BUSY_LEVELS: [(&str, u32); 6] =
    [("Mais de 10 % por 5 minutos", 1005), ("Mais de 25 % por 1 minuto", 2501), ("Mais de 25 % por 5 minutos", 2505), ("Mais de 50 % por 1 minuto", 5001), ("Mais de 50 % por 5 minutos", 5005), ("Mais de 80 % por 1 minuto", 8001)];
/// Na medida destes computadores: um processo de 32 bits não passa de 2 GB, 3 com um ajuste.
const HEAVY_LEVELS: [(&str, u32); 6] = [("Mais de 50 MB", 50), ("Mais de 100 MB", 100), ("Mais de 250 MB", 250), ("Mais de 500 MB", 500), ("Mais de 1 GB", 1024), ("Mais de 2 GB", 2048)];

/// As escolhas de um tipo: o programa (minúsculas) e o valor.
fn rules(config: &Config, kind: Kind) -> Vec<(String, u32)> {
    config.get(KINDS[kind as usize].1).unwrap_or("").split('|').filter_map(|rule| rule.rsplit_once(':')).filter_map(|(name, value)| Some((name.to_string(), value.parse().ok()?))).collect()
}

fn rule(config: &Config, kind: Kind, name: &str) -> Option<u32> {
    let name = name.to_lowercase();
    rules(config, kind).into_iter().find(|(own, _)| *own == name).map(|(_, value)| value)
}

/// Guarda, troca ou tira (`None`) uma escolha.
fn put(config: &mut Config, kind: Kind, name: &str, value: Option<u32>) {
    let (name, mut list) = (name.to_lowercase(), rules(config, kind));
    list.retain(|(own, _)| *own != name);
    list.extend(value.map(|value| (name, value)));
    let key = KINDS[kind as usize].1;
    if list.is_empty() {
        config.remove(key);
    } else {
        config.set(key, list.iter().map(|(name, value)| format!("{name}:{value}")).collect::<Vec<_>>().join("|"));
    }
}

pub fn set(kind: Kind, name: &str, value: Option<u32>) {
    change(|config| put(config, kind, name, value));
}

/// Os programas com algum aviso, em ordem, sem repetir.
pub fn programs(config: &Config) -> Vec<String> {
    let mut names: Vec<String> = KINDS.iter().flat_map(|(kind, ..)| rules(config, *kind)).map(|(name, _)| name).collect();
    names.sort();
    names.dedup();
    names
}

/// Os avisos de um programa: o tipo e como se escreve, com o nível.
pub fn of(config: &Config, name: &str) -> Vec<(Kind, String)> {
    let level = |kind: Kind, value: u32| levels(kind).iter().find(|(_, own)| *own == value).map(|(text, _)| tr(text));
    KINDS.iter().filter_map(|(kind, _, title)| rule(config, *kind, name).map(|value| (*kind, level(*kind, value).map_or(tr(title), |level| format!("{}: {level}", tr(title)))))).collect()
}

fn levels(kind: Kind) -> &'static [(&'static str, u32)] {
    match kind {
        Kind::Busy => &BUSY_LEVELS,
        Kind::Heavy => &HEAVY_LEVELS,
        _ => &[],
    }
}

// --- O menu ---------------------------------------------------------------------------------

/// Quantos comandos o menu usa, a partir do que lhe derem.
pub const COMMANDS: usize = 40;
const BUSY: usize = 10;
const HEAVY: usize = 20;

/// "Avisar quando…": o que está escolhido para o programa, com a marca.
pub fn menu(base: usize, name: &str) -> Menu {
    let now = with(|app| KINDS.map(|(kind, ..)| rule(&app.config, kind, name))).unwrap_or_default();
    let menu = Menu::popup();
    menu.check(base, KINDS[0].2, now[0].is_some()).check(base + 1, KINDS[1].2, now[1].is_some());
    // O 95, o 98 e o Me não contam o processador de cada programa.
    for (kind, first) in [(Kind::Busy, BUSY), (Kind::Heavy, HEAVY)].into_iter().filter(|(kind, _)| *kind != Kind::Busy || windows().nt) {
        let (sub, now) = (Menu::popup(), now[kind as usize]);
        sub.check(base + first, "Não avisar", now.is_none());
        for (i, (text, value)) in levels(kind).iter().enumerate() {
            sub.check(base + first + 1 + i, text, now == Some(*value));
        }
        menu.sub_marked(KINDS[kind as usize].2, sub, now.is_some());
    }
    menu
}

/// O que se escolheu em `menu`, contado de `base`.
pub fn chosen(command: usize, name: &str) {
    let (kind, level) = match command {
        0 | 1 => {
            let kind = KINDS[command].0;
            let on = with(|app| rule(&app.config, kind, name).is_some()) == Some(true);
            return set(kind, name, (!on).then_some(1));
        }
        HEAVY.. => (Kind::Heavy, command - HEAVY),
        BUSY.. => (Kind::Busy, command - BUSY),
        _ => return,
    };
    set(kind, name, level.checked_sub(1).and_then(|at| levels(kind).get(at)).map(|(_, value)| *value));
}

// --- A hora de avisar -----------------------------------------------------------------------

/// Uma leitura mais espaçada que isto, em milésimos, não emenda na anterior: o "por 5 minutos"
/// recomeça.
const GAP: u32 = 90_000;

/// O que se sabe de um programa vigiado.
#[derive(Default)]
struct Watched {
    copies: usize,
    /// Desde quando passa do limite do processador, e se já se avisou (processador e memória).
    busy: Option<u32>,
    warned: [bool; 2],
}

/// O que um programa faz agora: as cópias abertas, o processador (milésimos) e a memória (KB).
#[derive(Default, Clone, Copy)]
struct Now {
    copies: usize,
    cpu: u32,
    memory_k: u64,
}

/// A hora da última leitura e os programas vigiados; `None` = ainda não se olhou: quem já
/// estava aberto não "abriu".
static KNOWN: Global<Option<(u32, Vec<(String, Watched)>)>> = Global::new(None);

/// Alguém quer saber de algum programa?
pub fn any(config: &Config) -> bool {
    KINDS.iter().any(|(_, key, _)| config.get(key).is_some_and(|rules| !rules.is_empty()))
}

/// Os processos acabaram de ser lidos: o que há a avisar, e de que arquivo.
pub fn track(sys: &Sys, config: &Config) -> Vec<(Alert, String)> {
    KNOWN.with(|known| {
        if !any(config) {
            *known = None;
            return Vec::new();
        }
        let when = unsafe { crate::win::GetTickCount() };
        let fresh = known.is_none();
        let (last, watched) = known.get_or_insert_with(|| (when, Vec::new()));
        let names = programs(config);
        watched.retain(|(name, _)| names.contains(name));
        let mut alerts = Vec::new();
        for name in names {
            let mut now = Now::default();
            let mut first = None;
            for p in sys.processes.iter().filter(|p| p.name.to_lowercase() == name) {
                now.copies += 1;
                now.cpu += p.cpu.unwrap_or(0);
                now.memory_k += p.private_k.unwrap_or(p.memory_k) as u64;
                first = first.or(Some(p));
            }
            let at = watched.iter().position(|(own, _)| *own == name);
            let state = match at {
                Some(at) => &mut watched[at].1,
                None => {
                    watched.push((name.clone(), Watched::default()));
                    &mut watched.last_mut().unwrap().1
                }
            };
            let rules = KINDS.map(|(kind, ..)| rule(config, kind, &name));
            for (title, text) in judge(state, &now, at.is_none() || fresh, when, *last, rules) {
                // O que fechou só está no Histórico.
                let (page, key) = first.map_or((HISTORY, String::new()), |p| (PROCESSES, process_key(p.pid)));
                let shown = first.map_or(name.as_str(), |p| p.name.as_str());
                alerts.push((Alert { title, text: format!("{shown} — {text}"), key, page }, first.map_or(String::new(), |p| p.info.path.clone())));
            }
            state.copies = now.copies;
        }
        *last = when;
        alerts
    })
}

/// Compara o que o programa faz com o que se quer saber dele. `first`: é a primeira vez que se
/// olha para ele. As regras: abrir, fechar, processador e memória.
fn judge(state: &mut Watched, now: &Now, first: bool, when: u32, last: u32, [opens, closes, busy, heavy]: [Option<u32>; 4]) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if !first && opens.is_some() && state.copies == 0 && now.copies > 0 {
        out.push(("Programa aberto", tr("abriu agora")));
    }
    if !first && closes.is_some() && state.copies > 0 && now.copies == 0 {
        out.push(("Programa fechado", tr("fechou agora")));
    }
    match busy.map(|value| (value / 100, value % 100)) {
        Some((limit, minutes)) if now.cpu > limit * 10 => {
            if when.wrapping_sub(last) > GAP {
                state.busy = None;
            }
            let since = *state.busy.get_or_insert(when);
            if !state.warned[0] && when.wrapping_sub(since) >= 60_000 * minutes {
                state.warned[0] = true;
                let (limit, minutes, now) = (limit.to_string(), minutes.to_string(), (now.cpu / 10).to_string());
                let text = if minutes == "1" { fill("acima de {0} % há 1 minuto: agora {1} %", &[&limit, &now]) } else { fill("acima de {0} % há {1} minutos: agora {2} %", &[&limit, &minutes, &now]) };
                out.push(("Muito uso do processador", text));
            }
        }
        // Só avisa de novo depois de voltar ao normal.
        _ => (state.busy, state.warned[0]) = (None, false),
    }
    match heavy.map(|megabytes| (megabytes as u64) << 10) {
        Some(limit) if now.memory_k > limit => {
            if !core::mem::replace(&mut state.warned[1], true) {
                out.push(("Muita memória em uso", fill("passou de {0}: agora {1}", &[&size(limit << 10), &size(now.memory_k << 10)])));
            }
        }
        // Com folga, para um programa bem no limite não avisar sem parar.
        Some(limit) if now.memory_k > limit / 10 * 9 => {}
        _ => state.warned[1] = false,
    }
    out
}

// --- Algo novo iniciando com o Windows ------------------------------------------------------

/// A opção que liga o aviso.
pub const STARTUP_KEY: &str = "startup.watch";
pub const STARTUP_LABEL: &str = "Avisar quando algo novo passar a iniciar com o Windows";
/// A primeira conferência espera o logon assentar; as outras são espaçadas.
const FIRST: u32 = 120_000;
const EVERY: u32 = 20 * 60_000;

/// Quando é a próxima, e o arquivo com o que já se conhece.
static NEXT: Global<Option<u32>> = Global::new(None);
static FILE: Shared<String> = Shared::new(String::new());
/// O nome, o comando e o arquivo de cada um que apareceu.
static WORK: Job<Vec<[String; 3]>> = Job::new(|_| {
    unsafe { crate::win::SetThreadPriority(crate::win::GetCurrentThread(), -2) };
    let path = FILE.with(|path| path.clone());
    let found = crate::autoruns::starters();
    let before = config::read_file(&path).map(|bytes| String::from_utf8_lossy(&bytes).to_string());
    let keys: Vec<String> = found.iter().map(|(key, _)| key.clone()).collect();
    let (new, text) = compare(before.as_deref(), &keys, crate::text::present());
    if let Some(text) = text {
        config::write_file(&path, text.as_bytes());
    }
    found.into_iter().filter(|(key, _)| new.contains(key)).map(|(_, item)| item).collect()
});

/// A cada tique: começa uma conferência, se é hora, e entrega o que a anterior achou.
pub fn startup(config: &Config) -> Vec<(Alert, String)> {
    let found = WORK.take().unwrap_or_default();
    let now = unsafe { crate::win::GetTickCount() };
    NEXT.with(|next| {
        // O arquivo também diz quando cada um apareceu, mesmo com o aviso desligado.
        FILE.with(|path| {
            if path.is_empty() {
                *path = config::beside(config.path(), "startup.txt");
            }
        });
        if !config.on(STARTUP_KEY, true) {
            *next = None;
        } else if now.wrapping_sub(*next.get_or_insert(now.wrapping_add(FIRST))) < 1 << 31 {
            *next = Some(now.wrapping_add(EVERY));
            WORK.start(Vec::new());
        }
    });
    // Uma instalação grande traz muitos de uma vez: poucos avisos dizem tudo.
    const SHOWN: usize = 3;
    let alert = |text: String| Alert { title: "Passou a iniciar com o Windows", text, key: String::new(), page: AUTORUNS };
    let rest = found.len().saturating_sub(SHOWN);
    let mut out: Vec<(Alert, String)> = found.into_iter().take(SHOWN).map(|[name, command, path]| (alert(format!("{name} — {command}")), path)).collect();
    if rest > 0 {
        out.push((alert(fill("… e mais {0} itens: veja em Execuções automáticas", &[&rest.to_string()])), String::new()));
    }
    out
}

/// Uma linha da lista: a chave e, nos que apareceram depois dela, a hora (`FILETIME`).
fn known(line: &str) -> (&str, Option<u64>) {
    line.rsplit_once('\t').and_then(|(key, at)| Some((key, Some(at.parse().ok()?)))).unwrap_or((line, None))
}

/// Quando cada item apareceu: só os que surgiram com o programa já acompanhando.
pub fn seen() -> Vec<(String, u64)> {
    let bytes = config::read_file(&FILE.with(|path| path.clone())).unwrap_or_default();
    String::from_utf8_lossy(&bytes).lines().map(known).filter_map(|(key, at)| Some((key.to_string(), at?))).collect()
}

/// As chaves que não estavam na lista gravada, e a lista a gravar (se mudou). Sem lista, tudo o
/// que há é o ponto de partida; o mesmo para os serviços, numa lista de antes de eles entrarem. O que sai continua conhecido: um programa que se tira e se põe
/// a cada atualização não é novidade.
fn compare(before: Option<&str>, keys: &[String], now: u64) -> (Vec<String>, Option<String>) {
    let lines: Vec<&str> = before.unwrap_or_default().lines().filter(|line| !line.is_empty()).collect();
    let found: Vec<&str> = lines.iter().map(|line| known(line).0).collect();
    let fresh: Vec<&String> = keys.iter().filter(|key| !found.contains(&key.as_str())).collect();
    if fresh.is_empty() && before.is_some() {
        return (Vec::new(), None);
    }
    let services = found.iter().any(|key| crate::autoruns::is_started(key));
    let news: Vec<String> = fresh.iter().filter(|key| before.is_some() && (services || !crate::autoruns::is_started(key))).map(|key| key.to_string()).collect();
    let mut all: Vec<String> = lines.into_iter().map(String::from).chain(fresh.into_iter().map(|key| if news.contains(key) { format!("{key}\t{now}") } else { key.clone() })).collect();
    all.sort_unstable();
    all.dedup();
    (news, Some(all.join("\r\n") + "\r\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abrir_fechar_e_exagerar() {
        // O relógio do Windows dá a volta no meio.
        let start = u32::MAX - 100_000;
        let now = |copies, cpu, megabytes: u64| Now { copies, cpu, memory_k: megabytes << 10 };
        let rules = [Some(1), Some(1), Some(2501), Some(500)];
        let mut state = Watched::default();
        let mut step = |now: Now, first, seconds: u32| {
            let at = |seconds: u32| start.wrapping_add(seconds * 1000);
            let found: Vec<&str> = judge(&mut state, &now, first, at(seconds), at(seconds.saturating_sub(30)), rules).into_iter().map(|(title, _)| title).collect();
            state.copies = now.copies;
            found
        };
        assert!(step(now(1, 0, 10), true, 0).is_empty(), "já estava aberto");
        assert_eq!(step(now(0, 0, 0), false, 30), ["Programa fechado"]);
        assert_eq!(step(now(2, 900, 10), false, 60), ["Programa aberto"]);
        assert!(step(now(3, 900, 10), false, 90).is_empty(), "outra cópia não é abrir, e ainda não deu um minuto");
        assert_eq!(step(now(3, 900, 501), false, 120), ["Muito uso do processador", "Muita memória em uso"]);
        assert!(step(now(3, 900, 900), false, 150).is_empty(), "uma vez só");
        assert!(step(now(3, 10, 480), false, 180).is_empty());
        assert!(step(now(3, 900, 510), false, 210).is_empty(), "não chegou a voltar ao normal na memória");
        assert!(step(now(3, 10, 100), false, 240).is_empty());
        assert_eq!(step(now(3, 10, 510), false, 270), ["Muita memória em uso"]);
    }

    #[test]
    fn um_buraco_nas_leituras_recomeca_a_conta() {
        let mut state = Watched::default();
        let now = Now { copies: 1, cpu: 990, memory_k: 0 };
        assert!(judge(&mut state, &now, true, 0, 0, [None, None, Some(5001), None]).is_empty());
        assert!(judge(&mut state, &now, false, 3_600_000, 0, [None, None, Some(5001), None]).is_empty());
        let found = judge(&mut state, &now, false, 3_660_000, 3_600_000, [None, None, Some(5001), None]);
        assert_eq!(found[0].1, "acima de 50 % há 1 minuto: agora 99 %");
    }

    #[test]
    fn so_o_novo_avisa() {
        let keys = |list: &[&str]| list.iter().map(|key| key.to_string()).collect::<Vec<_>>();
        let (new, text) = compare(None, &keys(&["b", "a"]), 7);
        assert_eq!((new.len(), text.as_deref()), (0, Some("a\r\nb\r\n")));
        // O que apareceu depois leva a hora, e continua conhecido se sair.
        let (new, text) = compare(text.as_deref(), &keys(&["b", "c"]), 7);
        assert_eq!((new, text.as_deref()), (keys(&["c"]), Some("a\r\nb\r\nc\t7\r\n")));
        assert_eq!(compare(text.as_deref(), &keys(&["a", "c"]), 8), (Vec::new(), None));
        // Os primeiros serviços não são novidade; os seguintes, sim.
        let (one, two) = ("serviços automáticos|x|x", "serviços automáticos|y|y");
        let (new, text) = compare(text.as_deref(), &keys(&["d", one]), 9);
        assert_eq!(new, keys(&["d"]));
        assert_eq!(compare(text.as_deref(), &keys(&[one, two]), 9).0, keys(&[two]));
    }

    #[test]
    fn escolhas_gravadas_e_lidas() {
        let mut config = Config::load(Some("Z:\\nao\\existe.ini".to_string()));
        assert!(!any(&config));
        put(&mut config, Kind::Opens, "Notepad.exe", Some(1));
        put(&mut config, Kind::Heavy, "NOTEPAD.EXE", Some(100));
        put(&mut config, Kind::Heavy, "a=b.exe", Some(77));
        assert_eq!((config.get("alert.heavy.keep"), programs(&config)), (Some("notepad.exe:100|a=b.exe:77"), Vec::from(["a=b.exe", "notepad.exe"].map(String::from))));
        assert_eq!(of(&config, "notepad.exe"), [(Kind::Opens, "Avisar quando abrir".to_string()), (Kind::Heavy, "Avisar quando usar muita memória: Mais de 100 MB".to_string())]);
        // Um valor de outra versão não some nem inventa um nível.
        assert_eq!(of(&config, "a=b.exe")[0].1, "Avisar quando usar muita memória");
        put(&mut config, Kind::Heavy, "a=b.exe", None);
        put(&mut config, Kind::Heavy, "notepad.exe", None);
        put(&mut config, Kind::Opens, "notepad.exe", None);
        assert!(!any(&config) && programs(&config).is_empty());
        for (i, (kind, ..)) in KINDS.iter().enumerate() {
            assert_eq!(*kind as usize, i);
        }
        assert!(BUSY + BUSY_LEVELS.len() < HEAVY && HEAVY + HEAVY_LEVELS.len() < COMMANDS);
    }
}
