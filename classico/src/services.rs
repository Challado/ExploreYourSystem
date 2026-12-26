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
    /// Quem mais pode mudar o serviço, e quem mais pode iniciá-lo ou pará-lo.
    changers: String,
    starters: String,
}

/// Mudar as permissões, o dono, ou tudo.
const OWNING: u32 = 0xC_0000 | 0x1000_0000;
/// Mudar a configuração de um serviço, um valor do registro ou o conteúdo de um arquivo: nos três
/// é o mesmo número.
const CHANGE: u32 = 0x2 | OWNING | 0x4000_0000;
/// Iniciar ou parar um serviço.
const RUN: u32 = 0x30 | 0x3000_0000;

/// "S-1-5-32-544" ("" se os bytes não são de um identificador).
fn sid_text(sid: &[u8]) -> String {
    if sid.len() < 8 || sid.len() < 8 + 4 * sid[1] as usize {
        return String::new();
    }
    let parts = sid[8..].chunks_exact(4).take(sid[1] as usize);
    parts.fold(format!("S-{}-{}", sid[0], sid[7]), |text, part| format!("{text}-{}", u32_at(part, 0)))
}

/// As contas a que um descritor de segurança permite algo de `mask`, fora o sistema e os
/// administradores. `None` = qualquer um pode.
fn allowed(descriptor: &[u8], mask: u32) -> Option<Vec<&[u8]>> {
    let mut out: Vec<&[u8]> = Vec::new();
    if descriptor.len() < 20 {
        return Some(out);
    }
    let list = u32_at(descriptor, 16) as usize;
    if list == 0 {
        return if u16_at(descriptor, 2) & 4 != 0 { None } else { Some(out) };
    }
    let count = descriptor.get(list..list + 8).map_or(0, |head| u16_at(head, 4));
    let mut at = list + 8;
    for _ in 0..count {
        let Some(head) = descriptor.get(at..at + 8) else { break };
        let size = u16_at(head, 2) as usize;
        let sid = descriptor.get(at + 8..at + size.max(8)).unwrap_or_default();
        // Só as que permitem, e que valem para o próprio objeto.
        if head[0] == 0 && head[1] & 8 == 0 && u32_at(head, 4) & mask != 0 && sid.len() >= 8 {
            let trusted = matches!(sid_text(sid).as_str(), "S-1-5-18" | "S-1-5-32-544" | "S-1-5-32-549" | "S-1-3-0");
            if !trusted && !out.contains(&sid) {
                out.push(sid);
            }
        }
        if size < 8 {
            break;
        }
        at += size;
    }
    Some(out)
}

/// Os nomes das contas; `skip` tira as que o Windows cria para os serviços.
fn named(found: Option<Vec<&[u8]>>, skip: bool) -> String {
    let Some(sids) = found else { return tr("Todos") };
    let mut names: Vec<String> = Vec::new();
    for sid in sids {
        let id = sid_text(sid);
        if skip && matches!(id.as_str(), "S-1-5-19" | "S-1-5-20") {
            continue;
        }
        let name = Some(unsafe { sys::account(sid.as_ptr() as usize) }).filter(|name| !name.is_empty()).unwrap_or(id);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

/// Duas listas numa só, sem repetir.
fn joined(one: &str, other: &str) -> String {
    let all = tr("Todos");
    if one == all || other == all {
        return all;
    }
    let mut names: Vec<&str> = Vec::new();
    for name in one.split(", ").chain(other.split(", ")).filter(|name| !name.is_empty()) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

/// Quem mais pode trocar o conteúdo de um arquivo.
pub fn writers(path: &str) -> String {
    let mut name = utf16(path);
    name.push(0);
    let (mut data, mut needed) = (vec![0u8; 4096], 0);
    let ok = unsafe { GetFileSecurityW(name.as_ptr(), 4, data.as_mut_ptr(), 4096, &mut needed) } != 0;
    data.truncate(if ok { needed as usize } else { 0 });
    named(allowed(&data, CHANGE), false)
}

/// O que o serviço diz aceitar.
fn accepts(mask: u32) -> String {
    const CONTROLS: [(u32, &str); 8] = [
        (1, "parar"),
        (2, "pausar"),
        (4, "aviso de desligamento"),
        (8, "troca de parâmetros"),
        (0x10, "mudança na rede"),
        (0x20, "mudança de hardware"),
        (0x40, "mudança de energia"),
        (0x80, "troca de sessão"),
    ];
    CONTROLS.iter().filter(|(bit, _)| mask & bit != 0).map(|(_, text)| tr(text)).collect::<Vec<_>>().join(", ")
}

/// O grupo de um serviço que vive num processo comum: o que vem depois do `-k`.
fn host(command: &str) -> &str {
    if !name_of(&executable(command)).eq_ignore_ascii_case("svchost.exe") {
        return "";
    }
    let mut words = command.split_whitespace();
    words.find(|word| word.eq_ignore_ascii_case("-k")).and_then(|_| words.next()).unwrap_or("")
}

/// Um nome que promete uma senha: o que ela é não se mostra.
fn secret(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["PASS", "SENHA", "PWD", "SECRET", "TOKEN", "KEY", "CREDENTIAL", "AUTH", "PRIVATE"].iter().any(|part| name.contains(part))
}

/// As variáveis que o serviço recebe além das do sistema (REG_MULTI_SZ), sem mostrar as senhas.
fn variables(data: &[u8]) -> String {
    let units: Vec<u16> = data.chunks_exact(2).map(|pair| u16_at(pair, 0) as u16).collect();
    let lines = units.split(|unit| *unit == 0).filter(|line| !line.is_empty()).map(String::from_utf16_lossy);
    let shown = lines.map(|line| match line.split_once('=') {
        Some((name, _)) if secret(name) => format!("{name}=•••"),
        _ => line,
    });
    shown.collect::<Vec<_>>().join("; ")
}

/// De quem o serviço depende e que não existe, ou está desativado (início 4).
fn trouble(setup: &Setup, all: &[(&str, u32)]) -> Vec<String> {
    if setup.start == 4 {
        return Vec::new();
    }
    let look = |need: &String| match all.iter().find(|(name, _)| name.eq_ignore_ascii_case(need)) {
        None => Some(fill("depende de {0}, que não existe", &[need])),
        Some((_, 4)) => Some(fill("depende de {0}, que está desativado", &[need])),
        _ => None,
    };
    setup.needs.iter().filter(|need| !need.starts_with('+')).filter_map(look).collect()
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
        // Ler as permissões (0x20000) pode ser negado: fica-se sem elas.
        let mut service = OpenServiceW(manager, name, 0x20001);
        if service == 0 {
            service = OpenServiceW(manager, name, 1);
        }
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
        if QueryServiceObjectSecurity(service, 4, to, 8192, &mut needed) != 0 {
            let bytes = core::slice::from_raw_parts(to, needed.min(8192) as usize);
            (out.changers, out.starters) = (named(allowed(bytes, CHANGE), false), named(allowed(bytes, RUN), false));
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
pub fn driver_path(path: &str, name: &str) -> String {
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
/// mudança do tipo de início e do estado de cada um.
fn noted() -> (Vec<(String, u32, u32)>, Vec<Changed>, Vec<(String, u32, String)>) {
    let mut states: Vec<(String, u32, String)> = Vec::new();
    let mut found: Vec<(String, u32, u32)> = Vec::new();
    let mut changed: Vec<Changed> = Vec::new();
    let events = journal::read(b"System\0", &[("Service Control Manager", &[7000, 7001, 7009, 7011, 7022, 7023, 7024, 7031, 7034, 7036, 7040])]);
    for event in events.map_or(Vec::new(), |(_, list)| list) {
        // Do mais novo para o mais velho: a primeira que aparece é a última que houve.
        if event.id == 7036 {
            if !states.iter().any(|(name, ..)| name == event.text(0)) {
                states.push((event.text(0).to_string(), event.time, event.text(1).to_string()));
            }
            continue;
        }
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
    (found, changed, states)
}

/// O que o modo de segurança carrega: por serviço, arquivo ou grupo, sem rede e com ela.
fn safe_boot() -> [Vec<String>; 2] {
    ["Minimal", "Network"].map(|mode| Key::open(HKLM, &format!("System\\CurrentControlSet\\Control\\SafeBoot\\{mode}")).map_or(Vec::new(), |key| key.keys()))
}

/// O caminho tem espaços e não tem aspas? O Windows tenta antes "C:\Arquivos.exe".
pub fn unquoted(command: &str) -> bool {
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

/// O serviço está rodando agora? Perguntar não o liga.
pub fn is_running(name: &str) -> bool {
    let (name, mut status) = (utf16(name), [0u32; 7]);
    unsafe {
        let manager = OpenSCManagerA(0, 0, 1);
        let service = if manager == 0 { 0 } else { OpenServiceW(manager, name.as_ptr(), 4) };
        let asked = service != 0 && QueryServiceStatus(service, status.as_mut_ptr()) != 0;
        CloseServiceHandle(service);
        CloseServiceHandle(manager);
        asked && status[1] == 4
    }
}

/// O tipo de inicialização de agora, como a página Serviços o escreve.
pub fn start_of(name: &str) -> String {
    let start = Key::open(HKLM, &format!("{ROOT}\\{name}")).and_then(|key| key.number("Start"));
    start.and_then(|start| START.get(start as usize)).map_or(String::new(), |text| tr(text))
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
    let (failures, moved, states) = noted();
    let sockets = if drivers { None } else { crate::connections::waiting() };
    let starts: Vec<(&str, u32)> = found.iter().map(|(_, short, _, setup)| (short.as_str(), setup.start)).collect();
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
        let mut known = trouble(setup, &starts);
        known.extend(notes(entry[2], !drivers, setup, [short, name_of(&path), &setup.group], &safe, leaving));
        if let Some((_, at, from, to)) = moved.iter().find(|(name, ..)| name == long || name == short) {
            known.push(fill("tipo de início mudado em {0}: de {1} para {2}", &[&moment(since_1970(*at)), from, to]));
        }
        let pid = entry.get(9).copied().unwrap_or(0);
        let others: Vec<&str> = found.iter().filter(|(other, name, ..)| pid != 0 && other.get(9) == Some(&pid) && name != short).map(|(_, name, ..)| name.as_str()).collect();
        if !others.is_empty() {
            known.push(fill("divide o processo com: {0}", &[&others.join(", ")]));
        }
        // Quem escreve na chave muda o serviço do mesmo jeito; em "Parameters" está a DLL dele.
        let places = if drivers { &[""][..] } else { &["", "\\Parameters"][..] };
        let changers = places.iter().filter_map(|more| key(more)).fold(setup.changers.clone(), |all, key| joined(&all, &named(allowed(&key.security(), CHANGE), true)));
        let writers = if file.modified.is_some() { writers(&main) } else { String::new() };
        cells.push(t(known.join(" · ")));
        if !drivers {
            // São do processo inteiro, que pode hospedar outros serviços.
            let process = processes.iter().find(|p| p.pid != 0 && p.pid == pid);
            cells.extend([
                when(process.map(|p| p.started)),
                process.and_then(|p| p.time).map_or(t(""), |time| valued(duration(time / 10_000_000), time)),
                process.map_or(t(""), |p| n(p.memory_k)),
            ]);
        }
        cells.extend([t(""), t("")]);
        let size = if file.modified.is_some() { n((file.size as u64).div_ceil(1024) as u32) } else { t("") };
        if drivers {
            cells.extend([t(&file.product), size, t(changers), t(&setup.starters), t(writers)]);
        } else {
            let process = processes.iter().find(|p| p.pid != 0 && p.pid == pid);
            let socket = sockets.as_ref().and_then(|list| list.iter().find(|(known, ..)| pid != 0 && *known == pid));
            let environment = key("").and_then(|key| key.bytes("Environment")).map_or(String::new(), |(_, data)| variables(&data));
            cells.extend([
                t(&file.product),
                size,
                process.map_or(t(""), |p| n(p.threads)),
                process.and_then(|p| p.handles).map_or(t(""), n),
                process.and_then(|p| p.private_k).map_or(t(""), n),
                process.and_then(|p| p.read).map_or(t(""), |bytes| n(bytes >> 10)),
                process.and_then(|p| p.written).map_or(t(""), |bytes| n(bytes >> 10)),
                socket.map_or(t(""), |(_, ports, _)| valued(ports.join(", "), ports.len())),
                socket.filter(|(.., open)| *open > 0).map_or(t(""), |(.., open)| n(*open)),
                t(accepts(entry[4])),
                t(host(&setup.path)),
                t(changers),
                t(&setup.starters),
                t(writers),
                t(environment),
                states.iter().find(|(name, ..)| name == long || name == short).map_or(t(""), |(_, at, state)| valued(format!("{}: {state}", moment(since_1970(*at))), *at)),
                when(file.modified.and_then(|_| crate::image::built(&main))),
                t(if file.modified.is_some() { crate::image::oldest_text(crate::image::about(&main).1) } else { String::new() }),
                t(&file.original),
                t(&file.copyright),
            ]);
        }
        rows.push(Row { key: short.clone(), cells, path: main, pid: entry.get(9).copied().unwrap_or(0), target: Target::Service(short.clone()), ..Row::default() });
    }
    // O que está na memória sem ser um serviço: o próprio núcleo, a HAL, as partes de outros.
    rows.extend(images.iter().map(|image| {
        let path = executable(&if image.path.contains('\\') { image.path.clone() } else { format!("system32\\drivers\\{}", image.path) });
        let file = sys::file(&path);
        let mut cells = vec![t(name_of(&path)), t(tr("Executando")), t(""), t(""), t(&path), t(&file.description), t(&file.company)];
        cells.extend(placed(Some(image)));
        cells.extend([t(&file.version), when(file.modified)]);
        cells.resize(crate::drivers::MODEL, t(""));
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
            cells.resize(crate::drivers::MODEL, t(""));
            cells[20] = t(missing(&path));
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
            cells.resize(crate::drivers::MODEL, t(""));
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
    fn quem_pode_mexer() {
        let sid = |parts: &[u32]| [vec![1, parts.len() as u8, 0, 0, 0, 0, 0, 5], parts.iter().flat_map(|part| part.to_le_bytes()).collect()].concat();
        let descriptor = |entries: &[(u8, u8, u32, &[u8])]| {
            let mut list: Vec<u8> = Vec::new();
            for (kind, flags, mask, sid) in entries {
                list.extend([*kind, *flags]);
                list.extend((8 + sid.len() as u16).to_le_bytes());
                list.extend(mask.to_le_bytes());
                list.extend(*sid);
            }
            let mut out = vec![1, 0, 4, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0, 2, 0];
            out.extend((8 + list.len() as u16).to_le_bytes());
            out.extend((entries.len() as u16).to_le_bytes());
            out.extend([0, 0]);
            out.extend(list);
            out
        };
        let (system, users, power) = (sid(&[18]), sid(&[32, 545]), sid(&[32, 547]));
        let data = descriptor(&[(0, 0, 0xF01FF, &system), (0, 0, 0x2009D, &users), (0, 0, 2, &power), (1, 0, 2, &users), (0, 8, 2, &users)]);
        let who = |mask: u32| allowed(&data, mask).map(|list| list.into_iter().map(sid_text).collect::<Vec<_>>());
        assert_eq!((who(CHANGE), who(RUN)), (Some(vec!["S-1-5-32-547".to_string()]), Some(vec!["S-1-5-32-545".to_string()])));
        // Sem lista nenhuma, todos podem; sem resposta ou com ela cortada, não se diz nada.
        assert_eq!(allowed(&[1, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], CHANGE), None);
        assert_eq!((allowed(&[], CHANGE), allowed(&data[..30], CHANGE)), (Some(Vec::new()), Some(Vec::new())));
        assert_eq!((joined("a, b", "b, c").as_str(), joined("a", &tr("Todos"))), ("a, b, c", tr("Todos")));
    }

    #[test]
    fn dependencia_grupo_e_variaveis() {
        let setup = |start: u32| Setup { start, needs: ["RPCSS", "http", "sumiu", "+rede"].map(|need| need.to_string()).to_vec(), ..Setup::default() };
        let all = [("RpcSs", 2), ("HTTP", 4)];
        assert_eq!(trouble(&setup(2), &all), [fill("depende de {0}, que está desativado", &["http"]), fill("depende de {0}, que não existe", &["sumiu"])]);
        assert!(trouble(&setup(4), &all).is_empty());
        assert_eq!((host("%SystemRoot%\\system32\\svchost.exe -k netsvcs"), host("C:\\a.exe -k b")), ("netsvcs", ""));
        let data: Vec<u8> = "A=1\0MINHA_SENHA=x\0\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(variables(&data), "A=1; MINHA_SENHA=•••");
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
