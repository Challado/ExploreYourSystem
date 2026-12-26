//! O pouco de COM que se usa: o Agendador de Tarefas, os atalhos e as perguntas ao WMI.
//! Os objetos são chamados pela posição de cada função na tabela deles, a mesma desde que
//! foram publicados. Só na linha de execução das páginas demoradas.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::text::{from_wide, utf16};
use crate::win::*;

/// Chama a função de número `$at` de um objeto, que aparece duas vezes: tem de ser uma
/// variável. Todo parâmetro é um número de 32 bits.
macro_rules! call {
    ($object:expr, $at:expr $(, $value:expr)*) => {
        core::mem::transmute::<usize, unsafe extern "system" fn(usize $(, call!(@ $value))*) -> i32>(*(*($object.0 as *const usize) as *const usize).add($at))($object.0 $(, $value as usize)*)
    };
    (@ $value:expr) => { usize };
}

/// Um objeto, devolvido quando sai de uso.
pub struct Object(usize);

impl Drop for Object {
    fn drop(&mut self) {
        unsafe { call!(self, 2) };
    }
}

/// Um número de classe ou de interface.
pub type Id = [u32; 4];

const fn id(first: u32, second: u16, third: u16, rest: [u8; 8]) -> Id {
    [first, second as u32 | (third as u32) << 16, u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]), u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]])]
}

/// Liga o COM nesta linha de execução, e o desliga no fim.
pub struct Library(());

impl Library {
    pub fn open() -> Option<Self> {
        (unsafe { CoInitialize(0) } >= 0).then_some(Self(()))
    }
    /// O mesmo, de um objeto que vive em outro processo.
    fn make_local(&self, class: &Id, face: &Id) -> Option<Object> {
        let mut out = 0;
        (unsafe { CoCreateInstance(class.as_ptr(), 0, 4, face.as_ptr(), &mut out) } >= 0 && out != 0).then_some(Object(out))
    }
    fn make(&self, class: &Id, face: &Id) -> Option<Object> {
        let mut out = 0;
        (unsafe { CoCreateInstance(class.as_ptr(), 0, 1, face.as_ptr(), &mut out) } >= 0 && out != 0).then_some(Object(out))
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// Liga o COM na linha de execução da janela, para ficar: quando a última que o usa o encerra, o
/// Windows descarrega as bibliotecas dele, mesmo com outra ainda dentro delas, à espera de um ícone.
pub fn hold() {
    static HELD: AtomicBool = AtomicBool::new(false);
    if !HELD.swap(true, Ordering::Relaxed) {
        unsafe { CoInitialize(0) };
    }
}

/// Um texto que o objeto alocou, já devolvido.
unsafe fn given(at: usize) -> String {
    if at == 0 {
        return String::new();
    }
    unsafe {
        let text = from_wide(at as *const u16);
        CoTaskMemFree(at);
        text
    }
}

// --- Firewall do Windows XP ---------------------------------------------------------------

/// O gerente do firewall, do SP2 do XP em diante.
pub struct Firewall(Object);

impl Firewall {
    pub fn open(library: &Library) -> Option<Self> {
        let class = id(0x304C_E942, 0x6E39, 0x40D8, [0x94, 0x3A, 0xB9, 0x13, 0xC4, 0x0C, 0x9C, 0xD4]);
        let face = id(0xF789_8AF5, 0xCAC4, 0x4632, [0xA2, 0xEC, 0xDA, 0x06, 0xE5, 0x11, 0x1A, 0xF2]);
        library.make(&class, &face).map(Self)
    }

    /// Se quem chegasse a uma porta deste programa entraria, e se só alguns.
    pub fn passes(&self, program: &str, v6: bool, port: u16, tcp: bool) -> Option<(bool, bool)> {
        let manager = &self.0;
        // Duas VARIANT: o tipo nos dois primeiros bytes, o valor no oitavo.
        let (mut allowed, mut restricted) = ([0u32; 4], [0u32; 4]);
        unsafe {
            let (path, any) = (SysAllocString(utf16(program).as_ptr()), SysAllocString([0u16].as_ptr()));
            let good = call!(manager, 10, path, u32::from(v6), port, any, if tcp { 6u32 } else { 17 }, allowed.as_mut_ptr(), restricted.as_mut_ptr()) >= 0;
            SysFreeString(path);
            SysFreeString(any);
            // 11: um sim ou não.
            (good && allowed[0] & 0xFFFF == 11).then(|| (allowed[2] & 0xFFFF != 0, restricted[2] & 0xFFFF != 0))
        }
    }
}

// --- Agendador de Tarefas ----------------------------------------------------------------

const TASKS: [u8; 8] = [0xB1, 0x1F, 0, 0xAA, 0, 0x53, 5, 3];

#[derive(Default)]
pub struct Task {
    pub name: String,
    pub program: String,
    pub arguments: String,
    pub account: String,
    pub author: String,
    pub triggers: Vec<String>,
    /// Data e hora locais; ano zero = nenhuma.
    pub next: [u16; 8],
    pub last: [u16; 8],
    pub exit: u32,
    pub disabled: bool,
    pub comment: String,
    pub folder: String,
    /// O estado, as marcas, os minutos sem uso que ela espera e o tempo máximo, em ms.
    pub state: u32,
    pub flags: u32,
    pub idle: u32,
    pub limit: u32,
}

/// As tarefas agendadas do 98 ao XP, e do 95 e do NT 4 com o Internet Explorer novo;
/// `None` = este Windows não tem o agendador.
pub fn tasks(library: &Library) -> Option<Vec<Task>> {
    let scheduler = library.make(&id(0x148B_D52A, 0xA2AB, 0x11CE, TASKS), &id(0x148B_D527, 0xA2AB, 0x11CE, TASKS))?;
    let mut out = Vec::new();
    unsafe {
        let mut list = 0;
        if call!(scheduler, 5, &mut list as *mut usize) < 0 || list == 0 {
            return None;
        }
        let list = Object(list);
        loop {
            let (mut names, mut count) = (0usize, 0u32);
            if call!(list, 3, 1, &mut names as *mut usize, &mut count as *mut u32) != 0 || count == 0 {
                break;
            }
            let name = *(names as *const usize);
            let mut found = 0;
            if call!(scheduler, 6, name, id(0x148B_D524, 0xA2AB, 0x11CE, TASKS).as_ptr(), &mut found as *mut usize) >= 0 && found != 0 {
                out.push(task(&Object(found), from_wide(name as *const u16)));
            }
            CoTaskMemFree(name);
            CoTaskMemFree(names);
        }
    }
    Some(out)
}

unsafe fn task(task: &Object, name: String) -> Task {
    unsafe {
        let text = |at: usize| {
            let mut found = 0;
            if call!(task, at, &mut found as *mut usize) >= 0 { given(found) } else { String::new() }
        };
        let day = |at: usize| {
            let mut found = [0u16; 8];
            // Só o zero (S_OK) traz uma data: "nunca" também é um sucesso.
            if call!(task, at, found.as_mut_ptr()) == 0 { found } else { [0; 8] }
        };
        let number = |at: usize| {
            let mut found = 0u32;
            call!(task, at, &mut found as *mut u32);
            found
        };
        let mut triggers = Vec::new();
        for index in 0..number(5) & 0xFFFF {
            let mut found = 0;
            if call!(task, 7, index, &mut found as *mut usize) >= 0 {
                triggers.push(given(found));
            }
        }
        let (flags, mut wait, mut left) = (number(29), 0u16, 0u16);
        call!(task, 11, &mut wait as *mut u16, &mut left as *mut u16);
        Task { name, comment: text(19), folder: text(37), state: number(16), flags, idle: wait as u32, limit: number(43), program: text(33), arguments: text(35), account: text(31), author: text(21), triggers, next: day(9), last: day(15), exit: number(17), disabled: flags & 4 != 0 }
    }
}

// --- Atalhos --------------------------------------------------------------------------------

const SHELL: [u8; 8] = [0xC0, 0, 0, 0, 0, 0, 0, 0x46];

/// Para onde um atalho aponta: o arquivo e os parâmetros.
pub fn shortcut(library: &Library, path: &str) -> Option<(String, String)> {
    let wide = crate::text::wide();
    let link = library.make(&id(0x2_1401, 0, 0, SHELL), &id(if wide { 0x2_14F9 } else { 0x2_14EE }, 0, 0, SHELL))?;
    unsafe {
        let mut file = 0;
        if call!(link, 0, id(0x10B, 0, 0, SHELL).as_ptr(), &mut file as *mut usize) < 0 || file == 0 {
            return None;
        }
        // Aqui o nome é sempre em UTF-16.
        let file = Object(file);
        if call!(file, 5, utf16(path).as_ptr(), 0) < 0 {
            return None;
        }
        let target = crate::text::read(260, |to, n| {
            call!(link, 3, to, n, 0, 0);
        });
        let arguments = crate::text::read(1024, |to, n| {
            call!(link, 10, to, n);
        });
        (!target.is_empty()).then_some((target, arguments))
    }
}

/// Grava um atalho para um programa.
pub fn make_shortcut(library: &Library, path: &str, program: &str, arguments: &str, folder: &str) -> bool {
    let wide = crate::text::wide();
    let Some(link) = library.make(&id(0x2_1401, 0, 0, SHELL), &id(if wide { 0x2_14F9 } else { 0x2_14EE }, 0, 0, SHELL)) else { return false };
    // SAFETY: as posições são as da interface publicada, e os textos vivem até o fim da chamada.
    unsafe {
        // O caminho, os parâmetros e a pasta em que o programa começa.
        for (at, value) in [(20, program), (11, arguments), (9, folder)] {
            let value = crate::text::z(value);
            if call!(link, at, value.at()) < 0 {
                return false;
            }
        }
        let mut file = 0;
        if call!(link, 0, id(0x10B, 0, 0, SHELL).as_ptr(), &mut file as *mut usize) < 0 || file == 0 {
            return false;
        }
        let file = Object(file);
        call!(file, 6, utf16(path).as_ptr(), 1) >= 0
    }
}

// --- Transferências em segundo plano ----------------------------------------------------------

/// O nome, o programa que roda no fim e os argumentos dele, de cada transferência de todos.
pub fn jobs(library: &Library) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let class = id(0x4991_D34B, 0x80A1, 0x4291, [0x83, 0xB6, 0x33, 0x28, 0x36, 0x6B, 0x90, 0x97]);
    let face = id(0x5CE3_4C0D, 0x0DC9, 0x4C1F, [0x89, 0x7C, 0xDA, 0xA1, 0xB7, 0x8C, 0xEE, 0x7C]);
    let Some(manager) = library.make_local(&class, &face) else { return out };
    // SAFETY: como acima; cada texto devolvido é lido e liberado por `given`.
    unsafe {
        let mut list = 0;
        // 1 = de todas as contas: só para o administrador.
        if (call!(manager, 5, 1, &mut list as *mut usize) < 0 || list == 0) && (call!(manager, 5, 0, &mut list as *mut usize) < 0 || list == 0) {
            return out;
        }
        let list = Object(list);
        loop {
            let (mut job, mut count) = (0usize, 0u32);
            if call!(list, 3, 1, &mut job as *mut usize, &mut count as *mut u32) != 0 || job == 0 {
                break;
            }
            let (job, mut second) = (Object(job), 0);
            // Só do BITS 1.5 em diante uma transferência sabe rodar um programa.
            if call!(job, 0, id(0x54B5_0739, 0x686F, 0x45EB, [0x9D, 0xFF, 0xD6, 0xA9, 0xA0, 0xFA, 0xA9, 0xAF]).as_ptr(), &mut second as *mut usize) < 0 || second == 0 {
                continue;
            }
            let (second, mut name, mut program, mut arguments) = (Object(second), 0usize, 0usize, 0usize);
            call!(second, 17, &mut name as *mut usize);
            call!(second, 35, &mut program as *mut usize, &mut arguments as *mut usize);
            out.push((given(name), given(program), given(arguments)));
        }
    }
    out
}

// --- WMI ---------------------------------------------------------------------------------------

/// As respostas de uma pergunta ao WMI (do 2000 em diante): de cada uma, os valores de
/// `names`, na ordem. Vazio se ele não existe ou não respondeu.
pub fn query(library: &Library, space: &str, question: &str, names: &[&str]) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let text = |text: &str| unsafe { SysAllocString(utf16(text).as_ptr()) };
    unsafe {
        // O WMI exige que quem pergunta se identifique; vale para o programa inteiro.
        CoInitializeSecurity(0, -1, 0, 0, 0, 3, 0, 0, 0);
        let Some(locator) = library.make(&id(0x4590_F811, 0x1D3A, 0x11D0, [0x89, 0x1F, 0, 0xAA, 0, 0x4B, 0x2E, 0x24]), &id(0xDC12_A687, 0x737F, 0x11CF, [0x88, 0x4D, 0, 0xAA, 0, 0x4B, 0x2E, 0x24])) else { return out };
        let (space, language, question) = (text(space), text("WQL"), text(question));
        let (mut services, mut answers) = (0, 0);
        if call!(locator, 3, space, 0, 0, 0, 0, 0, 0, &mut services as *mut usize) >= 0 && services != 0 {
            let services = Object(services);
            if call!(services, 20, language, question, 0x30, 0, &mut answers as *mut usize) >= 0 && answers != 0 {
                let answers = Object(answers);
                while out.len() < 256 {
                    let (mut one, mut count) = (0, 0u32);
                    // No máximo cinco segundos por resposta.
                    if call!(answers, 4, 5000, 1, &mut one as *mut usize, &mut count as *mut u32) != 0 || one == 0 {
                        break;
                    }
                    let one = Object(one);
                    out.push(names.iter().map(|name| value(&one, name)).collect());
                }
            }
        }
        [space, language, question].into_iter().for_each(|text| SysFreeString(text));
    }
    out
}

unsafe fn value(object: &Object, name: &str) -> String {
    // VARIANT: o tipo nos dois primeiros bytes e o valor no oitavo.
    let mut found = [0u32; 4];
    unsafe {
        if call!(object, 4, utf16(name).as_ptr(), 0, found.as_mut_ptr(), 0, 0) < 0 {
            return String::new();
        }
        let text = match found[0] & 0xFFFF {
            8 => from_wide(found[2] as *const u16),
            11 => alloc::format!("{}", (found[2] & 0xFFFF != 0) as u32),
            2 | 3 | 17 | 18 | 19 => alloc::format!("{}", found[2]),
            _ => String::new(),
        };
        VariantClear(found.as_mut_ptr());
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeros_de_classe() {
        // {148BD52A-A2AB-11CE-B11F-00AA00530503}, como fica na memória.
        let bytes: Vec<u8> = id(0x148B_D52A, 0xA2AB, 0x11CE, TASKS).iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(bytes, [0x2A, 0xD5, 0x8B, 0x14, 0xAB, 0xA2, 0xCE, 0x11, 0xB1, 0x1F, 0, 0xAA, 0, 0x53, 5, 3]);
    }

    #[test]
    fn objetos_desta_maquina() {
        let Some(library) = Library::open() else { return };
        let list = tasks(&library);
        std::println!("tarefas: {:?}", list.map(|list| list.iter().map(|t| (t.name.clone(), t.program.clone(), t.triggers.clone())).collect::<Vec<_>>()));
        std::println!("WMI: {:?}", query(&library, "root\\cimv2", "SELECT Caption, NumberOfProcesses, Primary FROM Win32_OperatingSystem", &["Caption", "NumberOfProcesses", "Primary"]));
        assert!(shortcut(&library, "Z:\\nao\\existe.lnk").is_none());
    }
}
