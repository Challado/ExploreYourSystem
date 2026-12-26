//! Qual janela está em uso: o Windows avisa a cada troca, e daí saem quando e por quanto tempo
//! cada uma foi usada e, se a pessoa quiser, o que o Histórico conta (as que abrem, fecham e
//! passam para a frente), que é como se descobre quem rouba o teclado ou pisca e some.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetForegroundWindow, GetWindowLongW, IsWindow, IsWindowVisible, WINEVENT_OUTOFCONTEXT, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW};

use crate::metrics::{Metrics, filetime_now};

pub const KEY: &str = "history.focus";
pub const LABEL: &str = "Janelas que abrem, fecham e passam para a frente";
static NOTING: AtomicBool = AtomicBool::new(false);

/// O que se sabe do uso de uma janela desde que o monitor abriu.
#[derive(Clone, Copy, Default)]
pub struct Use {
    pub spent: Duration,
    pub times: u32,
    /// Quando ela deixou de estar em uso; 0 = é a de agora, ou nunca foi.
    pub last: i64,
    pub now: bool,
}

struct Noted {
    at: i64,
    kind: &'static str,
    text: String,
    detail: String,
    pid: u32,
    path: String,
}

struct Shown {
    /// `None` = já estava aberta quando se começou a olhar.
    since: Option<Instant>,
    text: String,
    pid: u32,
    path: String,
}

#[derive(Default)]
struct State {
    /// A que está em uso, desde quando, e como ela se chama.
    now: Option<(usize, Instant, String)>,
    uses: Option<HashMap<usize, Use>>,
    shown: Option<HashMap<usize, Shown>>,
    noted: Vec<Noted>,
}

static STATE: Mutex<State> = Mutex::new(State { now: None, uses: None, shown: None, noted: Vec::new() });
/// Entre duas leituras não cabe tanta novidade: um programa que pisca sem parar não enche a memória.
const MOST: usize = 500;

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

thread_local! {
    static HOOKS: Cell<[Option<HWINEVENTHOOK>; 3]> = const { Cell::new([None; 3]) };
}

pub fn noting() -> bool {
    NOTING.load(Ordering::Relaxed)
}

/// Começa a acompanhar. Na thread da tela: é ela que recebe os avisos.
pub fn start(note: bool) {
    let hook = |first: u32, last: u32| {
        let hook = unsafe { SetWinEventHook(first, last, None, Some(told), 0, 0, WINEVENT_OUTOFCONTEXT) };
        (!hook.is_invalid()).then_some(hook)
    };
    if HOOKS.get()[0].is_none() {
        changed(unsafe { GetForegroundWindow() });
        HOOKS.set([hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND), None, None]);
    }
    NOTING.store(note, Ordering::Relaxed);
    let [front, show, gone] = HOOKS.get();
    // Mostrar e esconder acontece com cada botão de cada programa: só com a opção ligada.
    if note && show.is_none() {
        HOOKS.set([front, hook(EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE), hook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_DESTROY)]);
        for hwnd in super::top_windows() {
            if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                opened(hwnd, true);
            }
        }
    } else if !note {
        for hook in [show, gone].into_iter().flatten() {
            let _ = unsafe { UnhookWinEvent(hook) };
        }
        HOOKS.set([front, None, None]);
        let mut state = state();
        (state.shown, state.noted) = (None, Vec::new());
    }
}

unsafe extern "system" fn told(_: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, child: i32, _: u32, _: u32) {
    // Só a janela em si (OBJID_WINDOW), não os botões e textos dela.
    if object != 0 || child != 0 || hwnd.is_invalid() {
        return;
    }
    match event {
        EVENT_SYSTEM_FOREGROUND => changed(hwnd),
        EVENT_OBJECT_SHOW => opened(hwnd, false),
        _ => closed(hwnd),
    }
}

/// O título e, na falta dele, a classe; e de que programa ela é.
fn about(hwnd: HWND) -> (String, u32, String) {
    let pid = super::pid_of(hwnd);
    let path = crate::process::image(pid).0.unwrap_or_default();
    let name = [super::window_title(hwnd), super::class_of(hwnd)].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
    let image = path.rsplit('\\').next().unwrap_or("");
    let text = if image.is_empty() { name } else { format!("{name} — {image}") };
    (text, pid, path)
}

fn changed(hwnd: HWND) {
    let handle = hwnd.0 as usize;
    if state().now.as_ref().is_some_and(|(now, ..)| *now == handle) {
        return;
    }
    let ours = super::pid_of(hwnd) == std::process::id();
    let (text, pid, path) = if noting() && !hwnd.is_invalid() { about(hwnd) } else { Default::default() };
    let mut state = state();
    let before = turn(&mut state, handle, Instant::now(), filetime_now(), text.clone());
    if noting() && !hwnd.is_invalid() && !ours {
        // Quem perdeu a vez, e quanto tempo tinha ficado: é o que diz que ela foi tomada.
        let detail = before.filter(|(name, _)| !name.is_empty()).map_or(String::new(), |(name, spent)| format!("tomou a frente de {name}, em uso por {}", crate::facts::lasted(spent.as_millis() as u64)));
        note(&mut state, Noted { at: filetime_now(), kind: "Janela em uso", text, detail, pid, path });
    }
}

/// Fecha a conta da que estava em uso e abre a da nova. Devolve o nome da anterior e quanto
/// durou a vez dela.
fn turn(state: &mut State, handle: usize, at: Instant, time: i64, name: String) -> Option<(String, Duration)> {
    let before = state.now.take();
    let uses = state.uses.get_or_insert_with(HashMap::new);
    let left = before.map(|(old, since, name)| {
        let spent = at.saturating_duration_since(since);
        let one = uses.entry(old).or_default();
        (one.spent, one.last, one.now) = (one.spent + spent, time, false);
        (name, spent)
    });
    if handle != 0 {
        let one = uses.entry(handle).or_default();
        (one.times, one.last, one.now) = (one.times + 1, 0, true);
        state.now = Some((handle, at, name));
    }
    left
}

/// Vale contar uma janela que apareceu? Dicas, menus e listas que se abrem também são janelas.
fn matters(style: u32, ex: u32) -> bool {
    (style & WS_CAPTION.0 == WS_CAPTION.0 || ex & WS_EX_APPWINDOW.0 != 0) && ex & WS_EX_TOOLWINDOW.0 == 0
}

/// `before`: ela já estava lá, e não há o que contar até que se feche.
fn opened(hwnd: HWND, before: bool) {
    let (style, ex) = unsafe { (GetWindowLongW(hwnd, GWL_STYLE) as u32, GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) };
    if !matters(style, ex) || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd || super::pid_of(hwnd) == std::process::id() {
        return;
    }
    let (text, pid, path) = about(hwnd);
    let mut state = state();
    let shown = state.shown.get_or_insert_with(HashMap::new);
    if text.is_empty() || shown.contains_key(&(hwnd.0 as usize)) {
        return;
    }
    shown.insert(hwnd.0 as usize, Shown { since: (!before).then(Instant::now), text: text.clone(), pid, path: path.clone() });
    if !before {
        note(&mut state, Noted { at: filetime_now(), kind: "Janela aberta", text, detail: String::new(), pid, path });
    }
}

fn closed(hwnd: HWND) {
    let mut state = state();
    let Some(shown) = state.shown.as_mut().and_then(|shown| shown.remove(&(hwnd.0 as usize))) else { return };
    let detail = shown.since.map_or(String::new(), |since| format!("ficou aberta {}", crate::facts::lasted(since.elapsed().as_millis() as u64)));
    note(&mut state, Noted { at: filetime_now(), kind: "Janela fechada", text: shown.text, detail, pid: shown.pid, path: shown.path });
}

fn note(state: &mut State, noted: Noted) {
    if state.noted.len() < MOST {
        state.noted.push(noted);
    }
}

/// Passa para o Histórico o que chegou desde a última vez.
pub fn track(m: &mut Metrics) {
    // O aviso de quem passou para a frente pode se perder: aqui se confere.
    changed(unsafe { GetForegroundWindow() });
    // Um programa encerrado à força leva as janelas sem que o Windows avise.
    let shown: Vec<usize> = state().shown.iter().flatten().map(|(handle, _)| *handle).collect();
    for hwnd in shown.into_iter().map(|handle| HWND(handle as *mut _)) {
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            closed(hwnd);
        }
    }
    let noted = {
        let mut state = state();
        if let Some(uses) = state.uses.as_mut().filter(|uses| uses.len() > 500) {
            uses.retain(|handle, _| unsafe { IsWindow(Some(HWND(*handle as *mut _))) }.as_bool());
        }
        std::mem::take(&mut state.noted)
    };
    for one in noted {
        m.note_at(one.at, one.kind, one.text, one.detail, one.pid, one.path);
    }
}

/// O uso de cada janela até agora, com a vez da que está em uso contada até este instante.
pub fn uses() -> HashMap<usize, Use> {
    let state = state();
    let mut uses = state.uses.clone().unwrap_or_default();
    if let Some((handle, since, _)) = &state.now
        && let Some(one) = uses.get_mut(handle)
    {
        one.spent += since.elapsed();
    }
    uses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vez_de_cada_uma() {
        let (mut state, start) = (State::default(), Instant::now());
        let after = |seconds: u64| start + Duration::from_secs(seconds);
        assert!(turn(&mut state, 1, start, 100, "um".into()).is_none());
        assert_eq!(turn(&mut state, 2, after(5), 105, "dois".into()), Some(("um".into(), Duration::from_secs(5))));
        assert_eq!(turn(&mut state, 1, after(7), 107, "um".into()).unwrap().1, Duration::from_secs(2));
        // Nenhuma em uso (a tela bloqueada): a conta para.
        turn(&mut state, 0, after(10), 110, String::new());
        assert!(state.now.is_none());
        let uses = state.uses.unwrap();
        let one = uses[&1];
        assert_eq!((one.spent.as_secs(), one.times, one.last, one.now), (8, 2, 110, false));
        assert_eq!((uses[&2].spent.as_secs(), uses[&2].times, uses[&2].last), (2, 1, 107));
    }

    #[test]
    fn as_que_se_contam() {
        assert!(matters(0x14CF_0000, 0x100) && matters(0x9000_0000, 0x4_0000));
        // Uma dica, um menu e uma paleta de ferramentas.
        assert!(!matters(0x9480_0000, 0x88) && !matters(0x9480_0000, 0) && !matters(0x14C8_0000, 0x80));
    }
}
