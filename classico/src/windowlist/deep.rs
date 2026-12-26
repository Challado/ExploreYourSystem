//! O que se sabe de uma janela perguntando ao programa dela, ou abrindo o processo: tudo aqui
//! roda noutra linha de execução.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{collect, pid_of};
use crate::cell::Global;
use crate::network::Job;
use crate::pages::{Cell, Module, modules_of, valued};
use crate::sys::windows;
use crate::text::*;
use crate::win::*;

#[derive(Clone, Default, Debug)]
pub struct Answer {
    window: H,
    /// Em quantos milésimos o programa atendeu; `PATIENCE` = não atendeu a tempo; `None` = não se
    /// perguntou, por ela não estar à vista.
    taken: Option<u32>,
    /// Os programas que têm janelas dentro dela sem ser o dono.
    pub guests: Vec<u32>,
    /// A biblioteca ou o programa cujo código a desenha.
    pub module: String,
    pub hotkey: String,
}

type Apart = Vec<(H, String)>;

/// Quanto se espera por um programa.
const PATIENCE: u32 = 500;
const AGAIN_MS: u32 = 8_000;

static KNOWN: Global<(Vec<Answer>, Apart, u32)> = Global::new((Vec::new(), Vec::new(), 0));
static ANSWERS: Job<(Vec<Answer>, Apart)> = Job::new(|given| {
    let mut modules: Vec<(u32, Vec<Module>)> = Vec::new();
    (given.iter().map(|window| question(*window as H, &mut modules)).collect(), read_apart())
});

impl Answer {
    pub fn response(&self) -> Cell {
        match self.taken {
            None => Cell::default(),
            Some(PATIENCE..) => valued(fill("mais de {0} ms", &[&PATIENCE.to_string()]), PATIENCE),
            Some(0) => valued(tr("menos de 1 ms"), 0),
            Some(ms) => valued(format!("{ms} ms"), ms),
        }
    }
}

/// Recolhe o que chegou e, se envelheceu, pergunta de novo.
pub fn ask(windows: &[H]) {
    let now = unsafe { GetTickCount() }.max(1);
    let ready = ANSWERS.take();
    KNOWN.with(|(known, apart, at)| {
        if let Some((answers, others)) = ready {
            (*known, *apart) = (answers, others);
        }
        if ANSWERS.idle() && (*at == 0 || now.wrapping_sub(*at) >= AGAIN_MS || windows.iter().filter(|window| !known.iter().any(|one| one.window == **window)).count() > 2) {
            *at = now;
            ANSWERS.start(windows.iter().map(|window| *window as u32).collect());
        }
    });
}

pub fn of(window: H) -> Answer {
    KNOWN.with(|(known, ..)| known.iter().find(|one| one.window == window).cloned()).unwrap_or_default()
}

/// As janelas das áreas de trabalho que não são a que se vê, com o nome da de cada uma.
pub fn apart() -> Apart {
    KNOWN.with(|(_, apart, _)| apart.clone())
}

struct Count {
    pid: u32,
    others: Vec<u32>,
}

unsafe extern "system" fn other(child: H, total: isize) -> i32 {
    let (total, pid) = (unsafe { &mut *(total as *mut Count) }, pid_of(child));
    if pid != 0 && pid != total.pid && !total.others.contains(&pid) {
        total.others.push(pid);
    }
    1
}

fn question(window: H, modules: &mut Vec<(u32, Vec<Module>)>) -> Answer {
    let mut count = Count { pid: pid_of(window), others: Vec::new() };
    let base = unsafe {
        EnumChildWindows(window, other, &mut count as *mut Count as isize);
        GetClassLongA(window, -16)
    };
    let taken = (unsafe { IsWindowVisible(window) } != 0).then(|| {
        let start = instant();
        if send(window, 0).is_some() { instant().wrapping_sub(start).min(PATIENCE - 1) } else { PATIENCE }
    });
    if !modules.iter().any(|(pid, _)| *pid == count.pid) {
        modules.push((count.pid, modules_of(count.pid)));
    }
    let module = modules.iter().find(|(pid, _)| *pid == count.pid).and_then(|(_, list)| list.iter().find(|module| base != 0 && module.base == base));
    Answer {
        window,
        taken,
        guests: count.others,
        module: module.map_or(String::new(), |module| module.path.clone()),
        // `WM_GETHOTKEY`
        hotkey: if taken.is_some_and(|taken| taken < PATIENCE) { send(window, 0x33).map_or(String::new(), |answer| hotkey_text(answer as u32, key_name)) } else { String::new() },
    }
}

/// Uma mensagem que o programa atende, sem esperar por quem está travado.
fn send(window: H, message: u32) -> Option<usize> {
    let mut answer = 0;
    // `SMTO_ABORTIFHUNG`
    (unsafe { SendMessageTimeoutA(window, message, 0, 0, 2, PATIENCE, &mut answer) } != 0).then_some(answer)
}

/// Milésimos de segundo, com a precisão que a máquina tiver.
fn instant() -> u32 {
    let (mut count, mut pace) = (0u64, 0u64);
    unsafe {
        if QueryPerformanceFrequency(&mut pace) != 0 && pace >= 1000 && QueryPerformanceCounter(&mut count) != 0 {
            return (count / (pace / 1000)) as u32;
        }
        GetTickCount()
    }
}

/// A combinação de teclas que um atalho do Windows deu à janela.
fn hotkey_text(answer: u32, name: impl Fn(u32, bool) -> String) -> String {
    let (key, with) = (answer & 0xFF, answer >> 8 & 0xFF);
    if key == 0 {
        return String::new();
    }
    // Ctrl, Alt e Shift; o bit 8 é das teclas repetidas à direita.
    let held = [(2, 0x11), (4, 0x12), (1, 0x10)].into_iter().filter(|(bit, _)| with & bit != 0).map(|(_, key)| name(key, false));
    held.chain([name(key, with & 8 != 0)]).collect::<Vec<_>>().join(" + ")
}

fn key_name(key: u32, extended: bool) -> String {
    let mut text = [0u8; 64];
    let place = unsafe { MapVirtualKeyA(key, 0) } << 16 | u32::from(extended) << 24;
    if unsafe { GetKeyNameTextA(place as i32, text.as_mut_ptr(), 64) } > 0 { from_page(&text) } else { format!("0x{key:02X}") }
}

// --- As áreas de trabalho do NT ---------------------------------------------------------------

unsafe extern "system" fn each_desktop(name: *const u8, list: isize) -> i32 {
    unsafe {
        let mut copy = Vec::new();
        while copy.len() < 255 && *name.add(copy.len()) != 0 {
            copy.push(*name.add(copy.len()));
        }
        copy.push(0);
        (*(list as *mut Vec<Vec<u8>>)).push(copy);
    }
    1
}

/// Além da que se vê há a do logon, a da proteção de tela e as que um programa cria, às vezes
/// para esconder as janelas dele. Só o que esta conta pode olhar.
fn read_apart() -> Apart {
    if !windows().nt {
        return Vec::new();
    }
    let (mut ours, mut names) = ([0u8; 256], Vec::<Vec<u8>>::new());
    unsafe {
        // `UOI_NAME`
        GetUserObjectInformationA(GetThreadDesktop(GetCurrentThreadId()), 2, ours.as_mut_ptr(), 256, &mut 0);
        EnumDesktopsA(GetProcessWindowStation(), each_desktop, &mut names as *mut _ as isize);
    }
    let ours = from_page(&ours);
    let mut out = Vec::new();
    for raw in names {
        let name = from_page(&raw);
        // `DESKTOP_READOBJECTS | DESKTOP_ENUMERATE`: só olhar.
        let desktop = if name.eq_ignore_ascii_case(&ours) { 0 } else { unsafe { OpenDesktopA(raw.as_ptr(), 0, 0, 0x41) } };
        if desktop == 0 {
            continue;
        }
        let mut list: Vec<H> = Vec::new();
        unsafe {
            EnumDesktopWindows(desktop, collect, &mut list as *mut _ as isize);
            CloseDesktop(desktop);
        }
        out.extend(list.into_iter().map(|window| (window, name.clone())));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teclas_e_tempos() {
        extern crate std;
        let name = |key: u32, extended: bool| format!("{key:X}{}", if extended { "e" } else { "" });
        assert_eq!(hotkey_text(0, name), "");
        assert_eq!(hotkey_text(0x0600 | 0x4E, name), "11 + 12 + 4E");
        assert_eq!(hotkey_text(0x0900 | 0x25, name), "10 + 25e");
        let text = |taken: Option<u32>| Answer { taken, ..Answer::default() }.response().text;
        assert_eq!([None, Some(0), Some(12), Some(500)].map(text), ["", "menos de 1 ms", "12 ms", "mais de 500 ms"]);
        std::println!("{:?}", read_apart());
        for window in super::super::windows_open() {
            std::println!("{:?}", question(window, &mut Vec::new()));
        }
    }
}
