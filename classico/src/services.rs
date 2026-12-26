//! Os serviços e os drivers do Windows NT, com tudo o que o gerenciador deles sabe, e os
//! drivers virtuais (VxD) do Windows 95, 98 e Me.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::config::name_of;
use crate::journal;
use crate::pages::*;
use crate::reg::Key;
use crate::sys::{self, u16_at, u32_at, windows};
use crate::text::*;
use crate::win::*;

/// Os drivers do núcleo, os de sistema de arquivos e os que reconhecem volumes.
const DRIVER: u32 = 0x0B;
const SERVICE: u32 = 0x30;
const ROOT: &str = "System\\CurrentControlSet\\Services";

/// Percorre os serviços: cada um em 11 números (ou 9, onde não há a chamada nova), que
/// começam pelo endereço do nome curto e do nome por extenso.
fn enumerate(manager: H, kind: u32, state: u32, mut each: impl FnMut(&[u32])) {
    // Do 2000 em diante vem também o número do processo.
    let with_pid = windows().major >= 5;
    let words = if with_pid { 11 } else { 9 };
    let mut data = vec![0u32; 16 << 10];
    let (mut needed, mut count, mut resume) = (0, 0, 0);
    loop {
        let (to, size) = (data.as_mut_ptr() as *mut u8, data.len() as u32 * 4);
        let ok = unsafe {
            if with_pid { EnumServicesStatusExW(manager, 0, kind, state, to, size, &mut needed, &mut count, &mut resume, 0) } else { EnumServicesStatusW(manager, kind, state, to, size, &mut needed, &mut count, &mut resume) }
        };
        let more = ok == 0 && unsafe { GetLastError() } == 234;
        data.chunks_exact(words).take(count as usize).for_each(&mut each);
        if !more || count == 0 {
            return;
        }
    }
}

/// Os serviços que cada processo hospeda, pelo nome curto; só do 2000 em diante.
pub fn hosts() -> Vec<(u32, String)> {
    let mut found: Vec<(u32, String)> = Vec::new();
    if windows().major < 5 {
        return found;
    }
    let manager = unsafe { OpenSCManagerA(0, 0, 5) };
    if manager != 0 {
        enumerate(manager, SERVICE, 1, |entry| {
            let name = unsafe { from_wide(entry[0] as *const u16) };
            match found.iter_mut().find(|(pid, _)| *pid == entry[9]) {
                Some((_, list)) => *list = format!("{list}, {name}"),
                None => found.push((entry[9], name)),
            }
        });
        unsafe { CloseServiceHandle(manager) };
    }
    found
}

#[derive(Default)]
struct Setup {
    start: u32,
    error: u32,
    path: String,
    group: String,
    needs: Vec<String>,
    account: String,
    about: String,
    failing: String,
}

/// Uma lista de textos que termina num vazio.
unsafe fn wide_list(mut at: *const u16) -> Vec<String> {
    let mut list = Vec::new();
    while !at.is_null() && list.len() < 256 {
        let text = unsafe { from_wide(at) };
        if text.is_empty() {
            break;
        }
        at = unsafe { at.add(text.encode_utf16().count() + 1) };
        list.push(text);
    }
    list
}

unsafe fn setup(manager: H, name: *const u16) -> Setup {
    let mut out = Setup { start: 9, error: 9, ..Setup::default() };
    unsafe {
        let service = OpenServiceW(manager, name, 1);
        if service == 0 {
            return out;
        }
        let (mut data, mut needed) = (vec![0u32; 2048], 0);
        let to = data.as_mut_ptr() as *mut u8;
        if QueryServiceConfigW(service, to, 8192, &mut needed) != 0 {
            let text = |at: usize| from_wide(data[at] as *const u16);
            out = Setup { start: data[1], error: data[2], path: text(3), group: text(4), needs: wide_list(data[6] as *const u16), account: text(7), ..out };
        }
        // Estas duas só existem do 2000 em diante.
        if QueryServiceConfig2W(service, 1, to, 8192, &mut needed) != 0 {
            out.about = from_wide(data[0] as *const u16);
        }
        if QueryServiceConfig2W(service, 2, to, 8192, &mut needed) != 0 && data[4] != 0 {
            let steps = core::slice::from_raw_parts(data[4] as *const u32, data[3].min(16) as usize * 2);
            out.failing = on_failure(steps, &from_wide(data[2] as *const u16));
        }
        CloseServiceHandle(service);
    }
    out
}

/// O que o Windows faz a cada queda: o tipo e a espera, em milissegundos.
fn on_failure(steps: &[u32], command: &str) -> String {
    if steps.chunks_exact(2).all(|step| step[0] == 0) {
        return String::new();
    }
    let step = |step: &[u32]| {
        let what = match step[0] {
            1 => tr("reiniciar o serviço"),
            2 => tr("reiniciar o computador"),
            3 => fill("executar {0}", &[command]),
            _ => return tr("nada"),
        };
        if step[1] >= 1000 { format!("{what} ({} s)", step[1] / 1000) } else { what }
    };
    steps.chunks_exact(2).map(step).collect::<Vec<_>>().join(", ")
}

fn state(entry: &[u32], start: u32) -> &'static str {
    match entry[3] {
        // 1077: ninguém o iniciou desde a partida.
        1 if start == 2 && !matches!(entry[5], 0 | 1077) => "Parado com erro",
        1 => "Parado",
        2 => "Iniciando",
        3 => "Parando",
        4 => "Executando",
        5 => "Retomando",
        6 => "Pausando",
        7 => "Pausado",
        _ => "Mudando de estado",
    }
}

/// O código com que saiu e o que ele quer dizer.
fn exit(entry: &[u32]) -> Cell {
    match entry[5] {
        _ if entry[3] != 1 => t(""),
        0 | 1077 => t(""),
        // 1066: o código é do próprio serviço.
        1066 => valued(fill("{0}, do próprio serviço", &[&entry[6].to_string()]), entry[6]),
        code => valued(format!("{code}: {}", explain(code)), code),
    }
}

/// O caminho do driver; sem nenhum, vale o de costume.
fn driver_path(path: &str, name: &str) -> String {
    if path.is_empty() { format!("{}\\system32\\drivers\\{name}.sys", sys::windows_folder()) } else { executable(path) }
}

/// Uma imagem que o núcleo carregou.
struct Image {
    path: String,
    base: u32,
    size: u32,
    order: u32,
}

/// Os drivers na memória, na ordem em que entraram.
fn loaded() -> Vec<Image> {
    sys::ask(11, 64 << 10).map_or(Vec::new(), |(data, _)| images(&data))
}

/// Os registros `RTL_PROCESS_MODULE_INFORMATION` de 32 bits (284 bytes).
fn images(data: &[u8]) -> Vec<Image> {
    let list = data.get(4..).unwrap_or_default().chunks_exact(284).take(u32_at(data, 0) as usize);
    list.map(|m| Image { base: u32_at(m, 8), size: u32_at(m, 12), order: u16_at(m, 20) as u32, path: from_page(&m[28..]) }).collect()
}

fn same_file(a: &str, b: &str) -> bool {
    name_of(a).eq_ignore_ascii_case(name_of(b))
}

/// As mudanças do tipo de início: o serviço, quando, e de qual para qual, nas palavras do Windows.
type Changed = (String, u32, String, String);

/// As vezes que cada serviço caiu ou não iniciou, pelo nome por extenso, e a última; e a última
/// mudança do tipo de início de cada um.
fn noted() -> (Vec<(String, u32, u32)>, Vec<Changed>) {
    let mut found: Vec<(String, u32, u32)> = Vec::new();
    let mut changed: Vec<Changed> = Vec::new();
    let events = journal::read(b"System\0", &[("Service Control Manager", &[7000, 7001, 7009, 7011, 7022, 7023, 7024, 7031, 7034, 7040])]);
    for event in events.map_or(Vec::new(), |(_, list)| list) {
        // Do mais novo para o mais velho: a primeira que aparece é a última que houve.
        if event.id == 7040 {
            if !changed.iter().any(|(name, ..)| name == event.text(0)) {
                changed.push((event.text(0).to_string(), event.time, event.text(1).to_string(), event.text(2).to_string()));
            }
            continue;
        }
        // Nos dois de espera esgotada o nome é o segundo texto.
        let name = event.text(matches!(event.id, 7009 | 7011) as usize);
        match found.iter_mut().find(|(known, ..)| known == name) {
            Some((_, count, _)) => *count += 1,
            None => found.push((name.to_string(), 1, event.time)),
        }
    }
    (found, changed)
}

/// O que o modo de segurança carrega: por serviço, arquivo ou grupo, sem rede e com ela.
fn safe_boot() -> [Vec<String>; 2] {
    ["Minimal", "Network"].map(|mode| Key::open(HKLM, &format!("System\\CurrentControlSet\\Control\\SafeBoot\\{mode}")).map_or(Vec::new(), |key| key.keys()))
}

/// O caminho tem espaços e não tem aspas? O Windows tenta antes "C:\Arquivos.exe".
fn unquoted(command: &str) -> bool {
    let command = command.trim();
    !command.starts_with('"') && command.contains('\\') && executable(command).contains(' ')
}

/// O que mais se sabe de um serviço, cada coisa numa frase.
fn notes(kind: u32, service: bool, setup: &Setup, names: [&str; 3], safe: &[Vec<String>; 2], leaving: bool) -> Vec<String> {
    let [plain, network] = [0, 1].map(|mode| safe[mode].iter().any(|one| names.iter().any(|name| !name.is_empty() && one.eq_ignore_ascii_case(name))));
    [
        (leaving, "excluído: some quando parar ou quando o Windows reiniciar"),
        (kind & 0x100 != 0, "pode mostrar janelas na área de trabalho"),
        (plain, "roda também no modo de segurança"),
        (network && !plain, "roda também no modo de segurança com rede"),
        (service && unquoted(&setup.path), "caminho com espaços e sem aspas: um programa de nome parecido pode abrir no lugar dele"),
    ]
    .into_iter()
    .filter(|(is, _)| *is)
    .map(|(_, text)| tr(text))
    .collect()
}

pub fn rows(page: usize) -> Vec<Row> {
    if !windows().nt {
        return if page == DRIVERS { virtual_drivers() } else { message("Este Windows não informa isto.", PAGES[page].columns.len()) };
    }
    let drivers = page == DRIVERS;
    let manager = unsafe { OpenSCManagerA(0, 0, 5) };
    if manager == 0 {
        return message("Este Windows não informa isto.", PAGES[page].columns.len());
    }
    let mut found: Vec<(Vec<u32>, String, String, Setup)> = Vec::new();
    // Os dois juntos: um serviço pode depender de um driver, e o contrário.
    enumerate(manager, DRIVER | SERVICE, 3, |entry| unsafe {
        // Um nome que o Windows devolve sem achar o texto dele: vale o curto.
        let shown = Some(from_wide(entry[1] as *const u16)).filter(|name| !name.starts_with('@')).unwrap_or_else(|| from_wide(entry[0] as *const u16));
        found.push((entry.to_vec(), from_wide(entry[0] as *const u16), shown, setup(manager, entry[0] as *const u16)));
    });
    unsafe { CloseServiceHandle(manager) };
    let (failures, moved) = noted();
    let mut images = if drivers { loaded() } else { Vec::new() };
    let (safe, processes) = (safe_boot(), if drivers { Vec::new() } else { sys::nt_processes() });
    let mut rows: Vec<Row> = Vec::new();
    for (entry, short, long, setup) in found.iter().filter(|(entry, ..)| (entry[2] & DRIVER != 0) == drivers) {
        // Quem precisa deste; "+" na frente é um grupo inteiro.
        let group = format!("+{}", setup.group);
        let wanted = |need: &String| need.eq_ignore_ascii_case(short) || group.len() > 1 && need.eq_ignore_ascii_case(&group);
        let above: Vec<&str> = found.iter().filter(|(.., other)| other.needs.iter().any(wanted)).map(|(_, name, ..)| name.as_str()).collect();
        let below: Vec<String> = setup.needs.iter().map(|need| need.strip_prefix('+').map_or_else(|| need.clone(), |group| fill("grupo {0}", &[group]))).collect();
        let key = |more: &str| Key::open(HKLM, &format!("{ROOT}\\{short}{more}"));
        let library = [key("\\Parameters"), key("")].into_iter().flatten().find_map(|key| key.text("ServiceDll")).map_or(String::new(), |text| expand(&text));
        let path = if drivers { driver_path(&setup.path, short) } else { search(&executable(&setup.path)) };
        // Num processo dividido (svchost), quem faz o serviço é a DLL.
        let main = if library.is_empty() { path.clone() } else { library.clone() };
        let file = sys::file(&main);
        let (changed, leaving) = key("").map_or((0, false), |key| (key.changed(), key.number("DeleteFlag") == Some(1)));
        let failed = failures.iter().find(|(name, ..)| name == long || name == short);
        let kind = match entry[2] {
            kind if kind & 1 != 0 => "KERNEL_DRIVER",
            kind if kind & 2 != 0 => "FILE_SYSTEM_DRIVER",
            kind if kind & 8 != 0 => "RECOGNIZER_DRIVER",
            kind if kind & 0x10 != 0 => "WIN32_OWN_PROCESS",
            _ => "WIN32_SHARE_PROCESS",
        };
        let error = ["segue sem avisar", "avisa e segue", "tenta a última configuração boa", "tenta a última configuração boa; depois, tela azul"].get(setup.error as usize);
        let mut cells = vec![
            t(long),
            t(tr(state(entry, setup.start))),
            t(tr(START.get(setup.start as usize).unwrap_or(&""))),
            t(short),
            t(if drivers { &path } else { &setup.path }),
            t(if setup.about.is_empty() { &file.description } else { &setup.about }),
            t(&file.company),
        ];
        if drivers {
            let image = images.iter().position(|image| same_file(&image.path, &path)).map(|at| images.remove(at));
            cells.extend(placed(image.as_ref()));
        } else {
            cells.extend([entry.get(9).filter(|pid| **pid != 0).map_or(t(""), |pid| id(*pid)), t(&setup.account), t(&library), t(&setup.failing)]);
        }
        cells.extend([
            t(&file.version),
            when(file.modified),
            exit(entry),
            failed.map_or(t(""), |(_, count, last)| valued(fill("{0}, a última em {1}", &[&count.to_string(), &moment(since_1970(*last))]), *count)),
            t(below.join(", ")),
            valued(above.join(", "), above.len()),
            t(error.map_or(String::new(), |text| tr(text))),
            t(&setup.group),
            t(kind),
            when(Some(changed)),
            t(missing(&main)),
        ]);
        let mut known = notes(entry[2], !drivers, setup, [short, name_of(&path), &setup.group], &safe, leaving);
        if let Some((_, at, from, to)) = moved.iter().find(|(name, ..)| name == long || name == short) {
            known.push(fill("tipo de início mudado em {0}: de {1} para {2}", &[&moment(since_1970(*at)), from, to]));
        }
        cells.push(t(known.join(" · ")));
        if !drivers {
            // São do processo inteiro, que pode hospedar outros serviços.
            let process = processes.iter().find(|p| p.pid != 0 && entry.get(9) == Some(&p.pid));
            cells.extend([
                when(process.map(|p| p.started)),
                process.and_then(|p| p.time).map_or(t(""), |time| valued(duration(time / 10_000_000), time)),
                process.map_or(t(""), |p| n(p.memory_k)),
            ]);
        }
        cells.extend([t(""), t("")]);
        rows.push(Row { key: short.clone(), cells, path: main, pid: entry.get(9).copied().unwrap_or(0), target: Target::Service(short.clone()), ..Row::default() });
    }
    // O que está na memória sem ser um serviço: o próprio núcleo, a HAL, as partes de outros.
    rows.extend(images.iter().map(|image| {
        let path = executable(&if image.path.contains('\\') { image.path.clone() } else { format!("system32\\drivers\\{}", image.path) });
        let file = sys::file(&path);
        let mut cells = vec![t(name_of(&path)), t(tr("Executando")), t(""), t(""), t(&path), t(&file.description), t(&file.company)];
        cells.extend(placed(Some(image)));
        cells.extend([t(&file.version), when(file.modified)]);
        cells.resize(PAGES[DRIVERS].columns.len(), t(""));
        Row { key: format!("\t{}", image.path), cells, path, ..Row::default() }
    }));
    rows
}

/// Onde o núcleo pôs a imagem, o tamanho e a vez em que ela entrou.
fn placed(image: Option<&Image>) -> [Cell; 3] {
    image.map_or([t(""), t(""), t("")], |image| [valued(if image.base == 0 { String::new() } else { format!("0x{:08X}", image.base) }, image.base), n(image.size >> 10), n(image.order)])
}

/// Os drivers virtuais (VxD) do Windows 95, 98 e Me.
fn virtual_drivers() -> Vec<Row> {
    let root = format!("{ROOT}\\VxD");
    let Some(key) = Key::open(HKLM, &root) else { return Vec::new() };
    key.keys()
        .into_iter()
        .map(|name| {
            let entry = Key::open(HKLM, &format!("{root}\\{name}"));
            let file = entry.as_ref().and_then(|e| e.text("StaticVxD")).unwrap_or_default();
            let start = entry.and_then(|e| e.bytes("Start")).map_or(9, |(_, data)| data.first().copied().unwrap_or(9));
            // Com asterisco, está dentro do próprio VMM32.
            let path = if file.starts_with('*') || file.is_empty() { String::new() } else { search(&file) };
            let about = sys::file(&path);
            let mut cells = vec![t(&name), t(""), t(tr(START.get(start as usize).unwrap_or(&""))), t(&name), t(if path.is_empty() { &file } else { &path }), t(&about.description), t(&about.company), t(""), t(""), t(""), t(&about.version), when(about.modified)];
            cells.resize(PAGES[DRIVERS].columns.len() - 4, t(""));
            cells.extend([t(missing(&path)), t(""), t(""), t("")]);
            Row { key: name.clone(), cells, path, ..Row::default() }
        })
        .chain(io_drivers())
        .collect()
}

/// Os que cuidam dos discos no 95, 98 e Me: estão numa pasta, e não no registro.
fn io_drivers() -> Vec<Row> {
    let folder = format!("{}\\SYSTEM\\IOSUBSYS", sys::windows_folder());
    let drivers = files_in(&folder).into_iter().filter(|file| [".vxd", ".pdr", ".mpd", ".386"].iter().any(|end| file.to_ascii_lowercase().ends_with(end)));
    drivers
        .map(|file| {
            let path = format!("{folder}\\{file}");
            let about = sys::file(&path);
            let short = file.split('.').next().unwrap_or("").to_string();
            let mut cells = vec![t(&file), t(""), t(""), t(short), t(&path), t(&about.description), t(&about.company), t(""), t(""), t(""), t(&about.version), when(about.modified)];
            cells.resize(PAGES[DRIVERS].columns.len(), t(""));
            (cells[17], cells[21]) = (t("IOSUBSYS"), t(tr("o Windows o carrega ao iniciar, se o aparelho dele existir")));
            Row { key: format!("IOSUBSYS\\{file}"), cells, path, ..Row::default() }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_fazer_se_cair() {
        assert_eq!(on_failure(&[1, 60000, 1, 0, 0, 0], ""), "reiniciar o serviço (60 s), reiniciar o serviço, nada");
        assert_eq!(on_failure(&[3, 0], "c:\\a.exe"), "executar c:\\a.exe");
        assert_eq!(on_failure(&[0, 0, 0, 0], ""), "");
    }

    #[test]
    fn o_estado_e_a_saida() {
        let entry = |state: u32, code: u32| [0, 0, 0x10, state, 0, code, 42, 0, 0, 0, 0];
        assert_eq!((state(&entry(1, 0), 2), state(&entry(1, 1067), 2), state(&entry(1, 1067), 3), state(&entry(1, 1077), 2), state(&entry(3, 0), 2)), ("Parado", "Parado com erro", "Parado", "Parado", "Parando"));
        assert_eq!((exit(&entry(4, 5)).text.as_str(), exit(&entry(1, 1077)).text.as_str(), exit(&entry(1, 1066)).number), ("", "", Some(42)));
        assert!(exit(&entry(1, 1067)).text.starts_with("1067"));
    }

    #[test]
    fn o_que_mais_se_sabe() {
        let safe = [vec!["Eventlog".to_string(), "Base".to_string()], vec!["Eventlog".to_string(), "Dhcp".to_string()]];
        let setup = |path: &str| Setup { path: path.to_string(), ..Setup::default() };
        assert_eq!(notes(0x110, true, &setup("C:\\Meus Programas\\a.exe /x"), ["eventlog", "a.exe", ""], &safe, true).len(), 4);
        assert_eq!(notes(0x10, true, &setup("\"C:\\Meus Programas\\a.exe\" /x"), ["dhcp", "a.exe", ""], &safe, false), [tr("roda também no modo de segurança com rede")]);
        assert_eq!(notes(1, false, &setup("C:\\a b\\c.sys"), ["x", "c.sys", "Base"], &safe, false), [tr("roda também no modo de segurança")]);
        assert!(!unquoted("system32\\svchost.exe -k a b") && !unquoted("C:\\a.exe C:\\b c.txt") && unquoted("C:\\a b\\c.exe"));
    }

    #[test]
    fn imagens_do_nucleo() {
        let mut data = vec![0u8; 4 + 284 * 2];
        data[0] = 2;
        let second = &mut data[4 + 284..];
        second[8..12].copy_from_slice(&0x8040_0000u32.to_le_bytes());
        second[12..16].copy_from_slice(&0x2_0000u32.to_le_bytes());
        second[20] = 1;
        second[28..28 + 24].copy_from_slice(b"\\SystemRoot\\System32\\hal");
        let list = images(&data);
        assert_eq!((list.len(), list[1].base, list[1].size, list[1].order, list[1].path.as_str()), (2, 0x8040_0000, 0x2_0000, 1, "\\SystemRoot\\System32\\hal"));
        assert!(images(&data[..100]).is_empty());
        assert_eq!(driver_path("", "Beep"), format!("{}\\system32\\drivers\\Beep.sys", sys::windows_folder()));
    }
}
