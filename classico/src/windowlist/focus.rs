//! Qual janela está em uso: quando e por quanto tempo cada uma foi usada e, se a pessoa quiser,
//! o que o Histórico conta (as que abrem, fecham e passam para a frente), que é como se descobre
//! quem rouba o teclado ou pisca e some.
//!
//! O Windows avisa a cada troca do 98 em diante; no 95 e no NT 4 vale o que se vê a cada leitura.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{class_of, pid_of, title, windows_open};
use crate::cell::Global;
use crate::sys::{Event, Sys};
use crate::text::*;
use crate::win::*;

pub const KEY: &str = "history.focus";
pub const LABEL: &str = "Janelas que abrem, fecham e passam para a frente";

/// O que se sabe do uso de uma janela desde que o monitor abriu.
#[derive(Clone, Default)]
pub struct Use {
    pub window: H,
    ms: u64,
    pub times: u32,
    /// Quando deixou de estar em uso; vazio = é a de agora.
    last: String,
}

impl Use {
    pub fn seconds(&self) -> u64 {
        self.ms / 1000
    }
    pub fn last_text(&self) -> String {
        if self.last.is_empty() { tr("agora") } else { self.last.clone() }
    }
}

struct Noted {
    what: &'static str,
    name: String,
    pid: u32,
    /// O nome e o caminho do programa, para quando ele já não estiver aberto.
    program: (String, String),
    details: String,
}

struct Shown {
    window: H,
    /// `None` = já estava aberta quando se começou a olhar.
    since: Option<u32>,
    name: String,
    pid: u32,
    program: (String, String),
}

struct State {
    hooks: [H; 3],
    started: bool,
    noting: bool,
    /// A que está em uso, desde quando, e o nome dela.
    now: Option<(H, u32, String)>,
    uses: Vec<Use>,
    shown: Vec<Shown>,
    noted: Vec<Noted>,
}

static STATE: Global<State> = Global::new(State { hooks: [0; 3], started: false, noting: false, now: None, uses: Vec::new(), shown: Vec::new(), noted: Vec::new() });
/// Um programa que pisca sem parar não enche a memória.
const MOST: usize = 200;

/// A cada leitura: liga ou desliga o que for preciso e passa ao Histórico o que chegou.
pub fn track(sys: &mut Sys, note: bool) {
    let (hooks, noting, started) = STATE.with(|state| (state.hooks, state.noting, core::mem::replace(&mut state.started, true)));
    let mut now = hooks;
    unsafe {
        if !started {
            now[0] = SetWinEventHook(3, 3, 0, told, 0, 0, 0);
        }
        // Mostrar e esconder acontece com cada botão de cada programa: só com a opção ligada.
        if note && hooks[1] == 0 {
            now[1] = SetWinEventHook(0x8002, 0x8003, 0, told, 0, 0, 0);
            now[2] = SetWinEventHook(0x8001, 0x8001, 0, told, 0, 0, 0);
        } else if !note && hooks[1] != 0 {
            UnhookWinEvent(hooks[1]);
            UnhookWinEvent(hooks[2]);
            (now[1], now[2]) = (0, 0);
        }
    }
    STATE.with(|state| {
        (state.hooks, state.noting) = (now, note);
        if !note {
            state.shown.clear();
            state.noted.clear();
        }
        if state.uses.len() > 300 {
            state.uses.retain(|used| unsafe { GetWindowThreadProcessId(used.window, core::ptr::null_mut()) } != 0);
        }
    });
    changed(unsafe { GetForegroundWindow() });
    if note {
        look(hooks[1] == 0 && !noting);
    }
    for one in STATE.with(|state| core::mem::take(&mut state.noted)) {
        let (program, path) = sys.process(one.pid).map_or(one.program, |p| (p.name.clone(), p.info.path.clone()));
        let name = if program.is_empty() { one.name } else { format!("{} — {program}", one.name) };
        sys.note(Event { what: one.what, name, pid: one.pid, path, details: one.details, ..Event::default() });
    }
    STATE.with(|state| {
        for shown in state.shown.iter_mut().filter(|shown| shown.program.0.is_empty()) {
            if let Some(p) = sys.process(shown.pid) {
                shown.program = (p.name.clone(), p.info.path.clone());
            }
        }
    });
}

/// As que já estavam abertas, na primeira vez; depois, as que sumiram sem aviso, com o programa
/// encerrado à força, e, onde o Windows não avisa de nada, também as que apareceram.
fn look(first: bool) {
    let gone: Vec<H> = STATE.with(|state| state.shown.iter().map(|one| one.window).collect());
    for window in gone.into_iter().filter(|window| unsafe { IsWindowVisible(*window) } == 0) {
        closed(window);
    }
    if first || STATE.with(|state| state.hooks[1]) == 0 {
        for window in windows_open().into_iter().filter(|window| unsafe { IsWindowVisible(*window) } != 0) {
            opened(window, first);
        }
    }
}

unsafe extern "system" fn told(_: H, event: u32, window: H, object: i32, child: i32, _: u32, _: u32) {
    if object != 0 || child != 0 || window == 0 {
        return;
    }
    match event {
        3 => changed(window),
        0x8002 => opened(window, false),
        _ => closed(window),
    }
}

fn name_of(window: H) -> String {
    Some(title(window)).filter(|name| !name.is_empty()).unwrap_or_else(|| class_of(window))
}

/// "0,3 s" ou, de um minuto em diante, "00:02:15".
fn lasted(ms: u32) -> String {
    if ms < 60_000 { format!("{} s", tenths(ms as u64 / 100)) } else { duration(ms as u64 / 1000) }
}

fn changed(window: H) {
    let ours = window != 0 && pid_of(window) == unsafe { GetCurrentProcessId() };
    let (name, pid) = if window == 0 { (String::new(), 0) } else { (name_of(window), pid_of(window)) };
    let at = unsafe { GetTickCount() };
    STATE.try_with(|state| {
        if state.now.as_ref().map_or(0, |(now, ..)| *now) == window {
            return;
        }
        let before = turn(state, window, at, moment(present()), name.clone());
        if state.noting && window != 0 && !ours {
            // Quem perdeu a vez, e quanto tempo tinha ficado: é o que diz que ela foi tomada.
            let details = before.filter(|(name, _)| !name.is_empty()).map_or(String::new(), |(name, ms)| fill("tomou a frente de {0}, em uso por {1}", &[&name, &lasted(ms)]));
            note(state, Noted { what: "Janela em uso", name, pid, program: Default::default(), details });
        }
    });
}

fn turn(state: &mut State, window: H, at: u32, time: String, name: String) -> Option<(String, u32)> {
    let left = state.now.take().map(|(old, since, name)| {
        let ms = at.wrapping_sub(since);
        if let Some(used) = state.uses.iter_mut().find(|used| used.window == old) {
            (used.ms, used.last) = (used.ms + ms as u64, time);
        }
        (name, ms)
    });
    if window != 0 {
        if !state.uses.iter().any(|used| used.window == window) {
            state.uses.push(Use { window, ..Use::default() });
        }
        if let Some(used) = state.uses.iter_mut().find(|used| used.window == window) {
            (used.times, used.last) = (used.times + 1, String::new());
        }
        state.now = Some((window, at, name));
    }
    left
}

/// Vale contar uma janela que apareceu? Dicas, menus e listas que se abrem também são janelas.
fn matters(style: u32, extended: u32) -> bool {
    (style & 0xC0_0000 == 0xC0_0000 || extended & 0x4_0000 != 0) && style & 0x4000_0000 == 0 && extended & 0x80 == 0
}

/// `before`: ela já estava lá, e não há o que contar até que se feche.
fn opened(window: H, before: bool) {
    let (style, extended, pid) = unsafe { (GetWindowLongA(window, -16) as u32, GetWindowLongA(window, -20) as u32, pid_of(window)) };
    if !matters(style, extended) || pid == unsafe { GetCurrentProcessId() } {
        return;
    }
    let (name, since) = (name_of(window), unsafe { GetTickCount() });
    STATE.try_with(|state| {
        if name.is_empty() || state.shown.iter().any(|one| one.window == window) {
            return;
        }
        state.shown.push(Shown { window, since: (!before).then_some(since), name: name.clone(), pid, program: Default::default() });
        if !before {
            note(state, Noted { what: "Janela aberta", name, pid, program: Default::default(), details: String::new() });
        }
    });
}

fn closed(window: H) {
    let now = unsafe { GetTickCount() };
    STATE.try_with(|state| {
        let Some(at) = state.shown.iter().position(|one| one.window == window) else { return };
        let one = state.shown.swap_remove(at);
        note(state, Noted { what: "Janela fechada", name: one.name, pid: one.pid, program: one.program, details: one.since.map_or(String::new(), |since| fill("ficou aberta {0}", &[&lasted(now.wrapping_sub(since))])) });
    });
}

fn note(state: &mut State, noted: Noted) {
    if state.noted.len() < MOST {
        state.noted.push(noted);
    }
}

/// O uso de cada janela, com a vez da que está em uso contada até agora.
pub fn uses() -> Vec<Use> {
    let at = unsafe { GetTickCount() };
    STATE.with(|state| {
        let mut uses = state.uses.clone();
        if let Some((window, since, _)) = &state.now
            && let Some(used) = uses.iter_mut().find(|used| used.window == *window)
        {
            used.ms += at.wrapping_sub(*since) as u64;
        }
        uses
    })
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn a_vez_de_cada_uma() {
        let mut state = State { hooks: [0; 3], started: false, noting: false, now: None, uses: Vec::new(), shown: Vec::new(), noted: Vec::new() };
        assert!(turn(&mut state, 1, 1000, "a".to_string(), "um".to_string()).is_none());
        assert_eq!(turn(&mut state, 2, 6000, "b".to_string(), "dois".to_string()), Some(("um".to_string(), 5000)));
        assert_eq!(turn(&mut state, 1, 8000, "c".to_string(), "um".to_string()).unwrap().1, 2000);
        // Nenhuma em uso: a conta para.
        turn(&mut state, 0, 11_000, "d".to_string(), String::new());
        assert!(state.now.is_none());
        assert_eq!((state.uses[0].seconds(), state.uses[0].times, state.uses[0].last.as_str()), (8, 2, "d"));
        assert_eq!((state.uses[1].seconds(), state.uses[1].times, state.uses[1].last.as_str()), (2, 1, "c"));
        assert!(matters(0x14CF_0000, 0x100) && !matters(0x9480_0000, 0x88) && !matters(0x54C0_0000, 0));
    }
}
