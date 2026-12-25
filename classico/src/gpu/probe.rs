//! O que o OpenGL, o DirectDraw e o Direct3D dizem da placa. Perguntar carrega o driver dela
//! no programa que pergunta, e um driver velho pode cair ali: por isso quem pergunta é outro
//! processo, uma cópia deste com `--gpu-probe`, que escreve o que descobre e sai. O que já
//! foi escrito vale mesmo se ele não chegar ao fim.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::sys::u32_at;
use crate::text::*;
use crate::win::*;

pub const FLAG: &str = "--gpu-probe";
/// Nos testes, a cópia é a dos testes: o que ela roda é só o `o_auxiliar`.
const ASK: &str = if cfg!(test) { "gpu::probe::tests::o_auxiliar --exact --ignored --nocapture" } else { FLAG };
/// Quanto se espera por um driver travado.
const PATIENCE_MS: u32 = 20_000;

pub type Answers = Vec<(String, String)>;

// --- Quem pergunta ---------------------------------------------------------------------------

#[derive(Default)]
pub enum Probe {
    #[default]
    Idle,
    Running { process: H, pipe: H, since: u32 },
    Done { answers: Answers, stuck: bool },
}

impl Probe {
    /// O que já se sabe; começa a perguntar na primeira vez, e nunca espera.
    pub fn poll(&mut self) -> Option<(&Answers, bool)> {
        match *self {
            Probe::Idle => *self = start().map_or(Probe::Done { answers: Vec::new(), stuck: false }, |(process, pipe)| Probe::Running { process, pipe, since: unsafe { GetTickCount() } }),
            Probe::Running { process, pipe, since } => unsafe {
                let ended = WaitForSingleObject(process, 0) == 0;
                let stuck = !ended && GetTickCount().wrapping_sub(since) > PATIENCE_MS;
                if ended || stuck {
                    if stuck {
                        TerminateProcess(process, 1);
                    }
                    let (mut text, mut ready, mut got) = (vec![0u8; 8192], 0, 0);
                    // Só o que já está lá: ler um cano vazio esperaria para sempre.
                    if PeekNamedPipe(pipe, core::ptr::null_mut(), 0, 0, &mut ready, 0) != 0 && ready > 0 {
                        ReadFile(pipe, text.as_mut_ptr(), ready.min(8192), &mut got, 0);
                    }
                    CloseHandle(pipe);
                    CloseHandle(process);
                    *self = Probe::Done { answers: parse(&text[..got as usize]), stuck };
                }
            },
            Probe::Done { .. } => {}
        }
        if let Probe::Done { answers, stuck } = self { Some((answers, *stuck)) } else { None }
    }
}

fn parse(text: &[u8]) -> Answers {
    String::from_utf8_lossy(text).lines().filter_map(|line| line.split_once('\t')).map(|(key, value)| (key.to_string(), value.trim().to_string())).filter(|(_, value)| !value.is_empty()).collect()
}

fn start() -> Option<(H, H)> {
    unsafe {
        let (mut read, mut write) = (0, 0);
        // `SECURITY_ATTRIBUTES`: o outro processo herda a ponta em que escreve.
        let shared = [12usize, 0, 1];
        if CreatePipe(&mut read, &mut write, shared.as_ptr(), 8192) == 0 {
            return None;
        }
        let mut name = [0u16; 262];
        GetModuleFileNameA(0, name.as_mut_ptr(), 520);
        let path = name.iter().flat_map(|unit| unit.to_le_bytes()).take_while(|b| *b != 0).collect::<Vec<u8>>();
        let mut line: Vec<u8> = b"\"".iter().chain(&path).chain(b"\" ").chain(ASK.as_bytes()).chain(&[0]).copied().collect();
        // `STARTUPINFO` com as saídas trocadas (0x100), sem o cursor de espera (0x80).
        let (mut about, mut made) = ([0u32; 17], [0usize; 4]);
        (about[0], about[11], about[15]) = (68, 0x180, write as u32);
        let ok = CreateProcessA(0, line.as_mut_ptr(), 0, 0, 1, 0, 0, 0, about.as_ptr(), made.as_mut_ptr()) != 0;
        CloseHandle(write);
        if !ok {
            CloseHandle(read);
            return None;
        }
        CloseHandle(made[1] as H);
        Some((made[0] as H, read))
    }
}

// --- Quem responde ---------------------------------------------------------------------------

/// Quem saiu da página não volta para encerrar um auxiliar travado: ele se encerra.
unsafe extern "system" fn give_up(_: usize) -> u32 {
    unsafe {
        Sleep(PATIENCE_MS + 5_000);
        TerminateProcess(GetCurrentProcess(), 1);
    }
    0
}

/// O processo auxiliar inteiro.
pub fn run() {
    let out = unsafe {
        // Se um driver cair, que caia calado.
        SetErrorMode(0x8003);
        let mut id = 0;
        CloseHandle(CreateThread(0, 0, give_up, 0, 0, &mut id));
        GetStdHandle(-11i32 as u32)
    };
    let mut put = |key: &str, value: String| {
        // Um valor por linha, curto: tudo cabe na folga do cano, e ninguém espera ninguém.
        let line: String = alloc::format!("{key}\t{}\n", value.chars().filter(|c| !c.is_control()).take(200).collect::<String>());
        let mut written = 0;
        unsafe { WriteFile(out, line.as_ptr(), line.len() as u32, &mut written, 0) };
    };
    direct_draw(&mut put);
    direct_3d(&mut put);
    open_gl(&mut put);
}

/// Um método de um objeto COM, pelo lugar dele na tabela.
unsafe fn method(object: usize, index: usize) -> usize {
    unsafe { *((*(object as *const usize)) as *const usize).add(index) }
}

unsafe fn release(object: usize) {
    unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(usize) -> u32>(method(object, 2))(object) };
}

fn direct_draw(put: &mut dyn FnMut(&str, String)) {
    unsafe {
        let mut object = 0;
        if DirectDrawCreate(0, &mut object, 0) != 0 || object == 0 {
            return;
        }
        // Cada DirectX só aceita os tamanhos que conhece: o de 7, o de 5 e o de 3.
        let caps: unsafe extern "system" fn(usize, *mut u32, *mut u32) -> i32 = core::mem::transmute(method(object, 11));
        for size in [380u32, 364, 316] {
            let (mut own, mut soft) = ([0u32; 96], [0u32; 96]);
            (own[0], soft[0]) = (size, size);
            if caps(object, own.as_mut_ptr(), soft.as_mut_ptr()) == 0 {
                put("ddraw", own[1].to_string());
                put("ddraw.total", own[15].to_string());
                put("ddraw.free", own[16].to_string());
                break;
            }
        }
        let frequency: unsafe extern "system" fn(usize, *mut u32) -> i32 = core::mem::transmute(method(object, 15));
        let mut hertz = 0;
        if frequency(object, &mut hertz) == 0 {
            put("ddraw.hertz", hertz.to_string());
        }
        release(object);
    }
}

fn direct_3d(put: &mut dyn FnMut(&str, String)) {
    unsafe {
        // O 9 e, sem ele, o 8: a tabela muda em um lugar, e as contas ficam onde estavam.
        let nine = Direct3DCreate9(32);
        let (object, place, version) = if nine != 0 { (nine, 14, "9") } else { (Direct3DCreate8(220), 13, "8") };
        if object == 0 {
            return;
        }
        put("d3d", version.to_string());
        let caps: unsafe extern "system" fn(usize, u32, u32, *mut u32) -> i32 = core::mem::transmute(method(object, place));
        let mut found = [0u32; 96];
        // A primeira placa, e só o que ela faz por si (HAL).
        if caps(object, 0, 1, found.as_mut_ptr()) == 0 {
            let shader = |raw: u32| if raw & 0xFFFF == 0 { String::new() } else { format!("{}.{}", raw >> 8 & 0xFF, raw & 0xFF) };
            put("d3d.vertex", shader(found[49]));
            put("d3d.pixel", shader(found[51]));
            put("d3d.texture", format!("{} × {}", found[22], found[23]));
            put("d3d.units", found[38].to_string());
            // 0x10000: a placa faz também a geometria.
            put("d3d.geometry", (found[7] >> 16 & 1).to_string());
        } else {
            put("d3d.none", "1".to_string());
        }
        release(object);
    }
}

fn open_gl(put: &mut dyn FnMut(&str, String)) {
    unsafe {
        let window = CreateWindowExA(0, c"STATIC".as_ptr() as T, core::ptr::null(), 0x8000_0000, 0, 0, 16, 16, 0, 0, 0, 0);
        let dc = GetDC(window);
        // `PIXELFORMATDESCRIPTOR`: numa janela, com OpenGL e dois quadros.
        let mut format = [0u8; 40];
        (format[0], format[2], format[4], format[9], format[23]) = (40, 1, 0x25, 16, 16);
        let chosen = ChoosePixelFormat(dc, format.as_ptr());
        if chosen != 0 && SetPixelFormat(dc, chosen, format.as_ptr()) != 0 {
            DescribePixelFormat(dc, chosen, 40, format.as_mut_ptr());
            let context = wglCreateContext(dc);
            if context != 0 && wglMakeCurrent(dc, context) != 0 {
                let text = |name: u32| {
                    let at = glGetString(name);
                    if at.is_null() { String::new() } else { from_page_pointer(at) }
                };
                let flags = u32_at(&format, 4);
                // Genérico sem aceleração é o do próprio Windows, no processador.
                put("gl.kind", if flags & 0x40 == 0 { "icd" } else if flags & 0x1000 != 0 { "mcd" } else { "soft" }.to_string());
                put("gl.version", text(0x1F02));
                put("gl.vendor", text(0x1F00));
                put("gl.renderer", text(0x1F01));
                put("gl.extensions", text(0x1F03).split_whitespace().count().to_string());
                let mut number = 0i32;
                glGetIntegerv(0x0D33, &mut number);
                put("gl.texture", number.to_string());
                put("gl.depth", format[23].to_string());
                wglMakeCurrent(0, 0);
                wglDeleteContext(context);
            }
        }
        ReleaseDC(window, dc);
        DestroyWindow(window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respostas_do_auxiliar() {
        let list = parse(b"gl.version\t1.4.0\r\nsem nada\nd3d.vertex\t\nd3d\t9\ncortad");
        assert_eq!(list, [("gl.version".to_string(), "1.4.0".to_string()), ("d3d".to_string(), "9".to_string())]);
    }

    #[test]
    #[ignore = "é o processo auxiliar do teste de baixo"]
    fn o_auxiliar() {
        run();
    }

    /// O caminho inteiro: outro processo, o cano e o que ele escreveu.
    #[test]
    fn aceleracao_desta_maquina() {
        let mut probe = Probe::default();
        for _ in 0..200 {
            if let Some((answers, stuck)) = probe.poll() {
                std::println!("{answers:?} {stuck}");
                return assert!(!stuck);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("o auxiliar não terminou");
    }
}
