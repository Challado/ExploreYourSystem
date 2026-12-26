//! O que demora a responder, ou pode não responder: as impressoras (uma de rede desligada
//! prende a pergunta por segundos), o registro de eventos e o WMI.

use super::*;
use crate::com;
use crate::journal::{self, Entry};

pub fn read(facts: &mut Facts) {
    security(facts);
    rules::security(facts);
    printers(facts);
    if windows().nt {
        rules::crashes(facts);
        events(facts);
    } else {
        doctor(facts);
    }
    restore_points(facts);
    rules::programs(facts);
}

// --- Segurança ---------------------------------------------------------------------------

fn security(facts: &mut Facts) {
    facts.group("Segurança");
    // O Centro de Segurança é do XP com o SP2 em diante.
    if windows().nt && (windows().major, windows().minor) >= (5, 1) {
        if let Some(library) = com::Library::open() {
            let space = "root\\SecurityCenter";
            for found in com::query(&library, space, r"SELECT displayName, onAccessScanningEnabled, productUptoDate FROM AntiVirusProduct", &["displayName", "onAccessScanningEnabled", "productUptoDate"]) {
                facts.more("Antivírus", &found[0], joined(vec![tr(if found[1] == "1" { "ligado" } else { "desligado" }), tr(if found[2] == "1" { "atualizado" } else { "desatualizado" })]));
            }
            for found in com::query(&library, space, r"SELECT displayName, enabled FROM FirewallProduct", &["displayName", "enabled"]) {
                facts.more("Firewall", &found[0], tr(if found[1] == "1" { "ligado" } else { "desligado" }));
            }
            if !facts.0.iter().any(|row| row.cells[0].text == tr("Antivírus")) && Key::open(HKLM, "Software\\Microsoft\\Security Center").is_some() {
                facts.add("Antivírus", tr("nenhum informado ao Windows"));
            }
        }
        let profile = "System\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy\\StandardProfile";
        if let Some(on) = Key::open(HKLM, profile).and_then(|key| key.number("EnableFirewall")) {
            facts.add("Firewall do Windows", tr(if on != 0 { "ligado" } else { "desligado" }));
        }
    }
    let policy = "Software\\Policies\\Microsoft\\Windows\\WindowsUpdate\\AU";
    let update = format!("{CURRENT}\\WindowsUpdate\\Auto Update");
    // O que quem administra mandou vale mais do que a pessoa escolheu.
    let mode = [policy, update.as_str()].into_iter().find_map(|path| Key::open(HKLM, path)?.number("AUOptions"));
    if let Some(mode) = mode {
        let text = match mode {
            1 => "Desligadas",
            2 => "Avisam antes de baixar",
            3 => "Baixam sozinhas e avisam antes de instalar",
            4 => "Baixam e instalam sozinhas",
            _ => "",
        };
        // A data vem em UTC, "2005-04-13 12:00:00".
        let last = ["\\Results\\Install", ""].iter().map(|more| from(&format!("{update}{more}"), "LastSuccessTime")).find(|text| !text.is_empty());
        facts.more("Atualizações automáticas", tr(text), last.map_or(String::new(), |at| fill("última instalação: {0} (UTC)", &[&at])));
    }
}

// --- Impressoras ----------------------------------------------------------------------------

/// Uma lista do spooler: os números de cada registro, com os endereços dos textos.
fn spooler<const N: usize>(ask: impl Fn(*mut u8, u32, *mut u32, *mut u32) -> i32, mut each: impl FnMut(&[u32; N])) {
    let (mut needed, mut count) = (0, 0);
    ask(core::ptr::null_mut(), 0, &mut needed, &mut count);
    if needed == 0 || needed > 4 << 20 {
        return;
    }
    let mut data = vec![0u32; needed as usize / 4 + 1];
    if ask(data.as_mut_ptr() as *mut u8, needed, &mut needed, &mut count) != 0 {
        data.chunks_exact(N).take(count as usize).for_each(|entry| each(entry.try_into().unwrap_or(&[0; N])));
    }
}

fn given(at: u32) -> String {
    match at {
        0 => String::new(),
        at if wide() => unsafe { from_wide(at as *const u16) },
        at => unsafe { from_page_pointer(at as *const u8) },
    }
}

/// O que cada bit do estado de uma impressora quer dizer.
const TROUBLES: [(u32, &str); 11] = [
    (0x1, "pausada"),
    (0x2, "Erro"),
    (0x8, "papel preso"),
    (0x10, "sem papel"),
    (0x80, "sem conexão"),
    (0x400, "imprimindo"),
    (0x800, "saída cheia"),
    (0x2_0000, "toner no fim"),
    (0x4_0000, "sem toner"),
    (0x10_0040, "pede atenção"),
    (0x40_0000, "tampa aberta"),
];

fn condition(status: u32, attributes: u32) -> String {
    // `PRINTER_ATTRIBUTE_WORK_OFFLINE`: a pessoa mandou esperar.
    let status = if attributes & 0x400 != 0 { status | 0x80 } else { status };
    let found: Vec<String> = TROUBLES.iter().filter(|(bits, _)| status & bits != 0).map(|(_, text)| tr(text)).collect();
    if found.is_empty() { tr("Pronta") } else { found.join(", ") }
}

/// O papel e a definição que a impressora usa, da `DEVMODE` dela; os campos ficam depois do
/// nome, de 32 letras.
unsafe fn paper(mode: u32) -> String {
    if mode == 0 {
        return String::new();
    }
    let start = mode as usize + if wide() { 64 } else { 32 };
    let field = |at: usize| unsafe { ((start + at) as *const u16).read_unaligned() };
    let used = field(8) as u32 | (field(10) as u32) << 16;
    let size = match field(14) {
        1 if used & 2 != 0 => "Letter",
        5 if used & 2 != 0 => "Legal",
        8 if used & 2 != 0 => "A3",
        9 if used & 2 != 0 => "A4",
        11 if used & 2 != 0 => "A5",
        _ => "",
    };
    let dots = field(26) as i16;
    joined(vec![size.to_string(), if used & 0x400 != 0 && dots > 0 { fill("{0} pontos por polegada", &[&dots.to_string()]) } else { String::new() }])
}

/// O que cada bit do estado de um documento quer dizer.
const JOBS: [(u32, &str); 8] = [
    (0x1, "pausado"),
    (0x2, "Erro"),
    (0x4, "sendo excluído"),
    (0x8, "chegando à fila"),
    (0x10, "imprimindo"),
    (0x20, "sem conexão"),
    (0x40, "sem papel"),
    (0x80, "impresso"),
];

fn job_state(bits: u32) -> String {
    let found: Vec<String> = JOBS.iter().filter(|(bit, _)| bits & bit != 0).map(|(_, text)| tr(text)).collect();
    if found.is_empty() { tr("esperando") } else { found.join(", ") }
}

/// Os documentos que esperam numa impressora (`JOB_INFO_1`).
fn jobs(facts: &mut Facts, printer: &str) {
    let (name, mut open) = (z(printer), 0);
    if aw!(OpenPrinterA / OpenPrinterW(name.ptr(), &mut open, 0)) == 0 {
        return;
    }
    spooler(|to, size, needed, count| aw!(EnumJobsA / EnumJobsW(open, 0, 200, 1, to, size, needed, count)), |job: &[u32; 16]| {
        let (document, said) = (given(job[4]), given(job[6]));
        let state = if said.is_empty() { job_state(job[7]) } else { said };
        let pages = match (job[10], job[11]) {
            (0, _) => String::new(),
            (all, done) => fill("{0} de {1} páginas", &[&done.to_string(), &all.to_string()]),
        };
        let sent: [u16; 8] = core::array::from_fn(|at| (job[12 + at / 2] >> (at % 2 * 16)) as u16);
        // A hora em que chegou vem no horário universal.
        let sent = if sent[0] == 0 { String::new() } else { fill("enviado em {0}", &[&moment(file_time(&sent))]) };
        facts.item(&document, joined(vec![state, pages]), joined(vec![printer.to_string(), given(job[3]), sent]), "");
    });
    unsafe { ClosePrinter(open) };
}

fn printers(facts: &mut Facts) {
    facts.group("Impressoras");
    // `DRIVER_INFO_2`: o nome e o arquivo de cada driver.
    let mut drivers: Vec<(String, String)> = Vec::new();
    spooler(|to, size, needed, count| aw!(EnumPrinterDriversA / EnumPrinterDriversW(0, 0, 2, to, size, needed, count)), |entry: &[u32; 6]| drivers.push((given(entry[1]), given(entry[3]))));
    let device = if windows().nt { Key::open(HKCU, &format!("{NT}\\Windows")).and_then(|key| key.text("Device")) } else { None };
    let device = device.or_else(|| ini_values(&read_file(&format!("{}\\win.ini", sys::windows_folder())).map(|bytes| from_page(&bytes)).unwrap_or_default(), "windows").into_iter().find(|(name, _)| name.eq_ignore_ascii_case("device")).map(|(_, value)| value)).unwrap_or_default();
    let default = device.split(',').next().unwrap_or("").to_string();
    let mut waiting: Vec<String> = Vec::new();
    // As deste computador e as de rede de quem está usando: `PRINTER_INFO_2`.
    spooler(|to, size, needed, count| aw!(EnumPrintersA / EnumPrintersW(2 | 4, 0, 2, to, size, needed, count)), |entry: &[u32; 21]| {
        let (name, driver) = (given(entry[1]), given(entry[4]));
        let path = drivers.iter().find(|(known, _)| *known == driver).map_or("", |(_, path)| path);
        let version = sys::file(path).version;
        let details = vec![
            if !default.is_empty() && name.eq_ignore_ascii_case(&default) { tr("padrão") } else { String::new() },
            if entry[13] & 8 != 0 { fill("compartilhada como {0}", &[&given(entry[2])]) } else { String::new() },
            given(entry[3]),
            format!("{driver} {version}").trim().to_string(),
            unsafe { paper(entry[7]) },
            if entry[20] > 0 { fill("{0} páginas por minuto", &[&entry[20].to_string()]) } else { String::new() },
            given(entry[6]),
            given(entry[5]),
        ];
        let queue = match entry[19] {
            0 => String::new(),
            n => fill("documentos na fila: {0}", &[&n.to_string()]),
        };
        facts.item(&name, joined(vec![condition(entry[18], entry[13]), queue]), joined(details), path);
        // Perguntar de novo a uma impressora de rede sem fila seria esperar à toa.
        if entry[19] > 0 {
            waiting.push(name);
        }
    });
    facts.group("Documentos na fila");
    for name in waiting {
        jobs(facts, &name);
    }
}

// --- Registro de eventos -----------------------------------------------------------------------

/// O nome dos códigos de tela azul mais comuns, como a Microsoft os chama.
const STOPS: [(u32, &str); 22] = [
    (0x0A, "IRQL_NOT_LESS_OR_EQUAL"),
    (0x1A, "MEMORY_MANAGEMENT"),
    (0x1E, "KMODE_EXCEPTION_NOT_HANDLED"),
    (0x23, "FAT_FILE_SYSTEM"),
    (0x24, "NTFS_FILE_SYSTEM"),
    (0x2E, "DATA_BUS_ERROR"),
    (0x3F, "NO_MORE_SYSTEM_PTES"),
    (0x44, "MULTIPLE_IRP_COMPLETE_REQUESTS"),
    (0x4E, "PFN_LIST_CORRUPT"),
    (0x50, "PAGE_FAULT_IN_NONPAGED_AREA"),
    (0x77, "KERNEL_STACK_INPAGE_ERROR"),
    (0x7A, "KERNEL_DATA_INPAGE_ERROR"),
    (0x7B, "INACCESSIBLE_BOOT_DEVICE"),
    (0x7E, "SYSTEM_THREAD_EXCEPTION_NOT_HANDLED"),
    (0x7F, "UNEXPECTED_KERNEL_MODE_TRAP"),
    (0x8E, "KERNEL_MODE_EXCEPTION_NOT_HANDLED"),
    (0x9C, "MACHINE_CHECK_EXCEPTION"),
    (0x9F, "DRIVER_POWER_STATE_FAILURE"),
    (0xC2, "BAD_POOL_CALLER"),
    (0xC5, "DRIVER_CORRUPTED_EXPOOL"),
    (0xD1, "DRIVER_IRQL_NOT_LESS_OR_EQUAL"),
    (0xEA, "THREAD_STUCK_IN_DEVICE_DRIVER"),
];

/// Quantos de cada lista aparecem: os mais novos.
const RECENT: usize = 30;

/// Uma tela azul: o código, o nome dele, os outros números e o arquivo gravado.
pub fn stop(entry: &Entry) -> Option<(u32, &'static str, String, String)> {
    // "Save Dump" traz "0x0000001e (0x…, …)" e o arquivo; "System Error", cada número num texto.
    let first = entry.text(0);
    let digits = first.trim_start_matches("0x").split([' ', '(']).next().unwrap_or("");
    let code = u32::from_str_radix(digits, 16).ok()?;
    let values = if entry.source.eq_ignore_ascii_case("Save Dump") {
        first.split_once('(').map_or(String::new(), |(_, rest)| rest.trim_end_matches(')').to_string())
    } else {
        entry.texts.iter().skip(1).take(4).map(|text| format!("0x{}", text.trim())).collect::<Vec<_>>().join(", ")
    };
    let file = entry.texts.iter().skip(1).find(|text| text.contains(":\\")).cloned().unwrap_or_default();
    let name = STOPS.iter().find(|(known, _)| *known == code & 0xFFFF).map_or("", |(_, name)| name);
    Some((code, name, values, file))
}

fn events(facts: &mut Facts) {
    let system = journal::read(b"System\0", &[("EventLog", &[6005, 6006, 6008]), ("USER32", &[1074]), ("Save Dump", &[1001]), ("System Error", &[1003])]);
    let (_, system) = system.unwrap_or_default();
    facts.group("Telas azuis");
    let mut seen: Vec<(u32, u32)> = Vec::new();
    for entry in &system {
        let Some((code, name, values, file)) = Some(entry).filter(|e| matches!(e.id, 1001 | 1003)).and_then(stop) else { continue };
        // O XP anota a mesma queda pelas duas fontes.
        if seen.len() >= RECENT || seen.iter().any(|(known, time)| *known == code && time.abs_diff(entry.time) < 600) {
            continue;
        }
        seen.push((code, entry.time));
        facts.item(&moment(since_1970(entry.time)), format!("0x{code:08X} {name}"), joined(vec![values, file]), "");
    }

    facts.group("Programas que travaram ou caíram");
    let application = journal::read(b"Application\0", &[("Application Error", &[1000, 1001]), ("Application Hang", &[1002]), ("DrWatson", &[4097]), ("DRWTSN32", &[4097])]);
    let mut crashed: Vec<(String, usize, u32, String)> = Vec::new();
    for entry in application.map_or(Vec::new(), |(_, list)| list) {
        let watson = entry.id == 4097;
        // Programa, versão, módulo, versão dele e endereço; no Dr. Watson, só o programa.
        let name = name_of(entry.text(0)).to_string();
        if name.is_empty() || entry.id == 1001 {
            continue;
        }
        let place = if watson { String::new() } else { joined(vec![entry.text(1).to_string(), if entry.id == 1002 { tr("Não respondendo") } else { fill("no módulo {0} {1}", &[entry.text(2), entry.text(3)]) }]) };
        match crashed.iter_mut().find(|(known, ..)| known.eq_ignore_ascii_case(&name)) {
            Some(known) => known.1 += 1,
            None => crashed.push((name, 1, entry.time, place)),
        }
    }
    for (name, count, last, place) in crashed.into_iter().take(RECENT) {
        facts.item(&name, fill("{0}, a última em {1}", &[&count.to_string(), &moment(since_1970(last))]), place, "");
    }

    facts.group("Partidas e desligamentos");
    for entry in system.iter().filter(|e| matches!(e.id, 1074 | 6005 | 6006 | 6008)).take(RECENT) {
        let (what, details) = match entry.id {
            6005 => ("Windows iniciado", String::new()),
            6006 => ("Windows encerrado", String::new()),
            // Os textos são a hora e a data em que o computador ainda respondia.
            6008 => ("Desligamento inesperado", fill("ainda respondia às {0} de {1}", &[entry.text(0), entry.text(1)])),
            // Quem pediu, o motivo, o tipo, o comentário e a conta.
            _ => ("Desligamento pedido", joined([0, 4, 2, 5, 6].iter().map(|at| if *at == 0 { name_of(entry.text(0).split(" (").next().unwrap_or("")).to_string() } else { entry.text(*at).to_string() }).collect())),
        };
        facts.item(&moment(since_1970(entry.time)), tr(what), details, "");
    }
}

/// No 98 e no Me não há registro de eventos: sobram os arquivos do Dr. Watson.
fn doctor(facts: &mut Facts) {
    facts.group("Programas que travaram ou caíram");
    let folder = format!("{}\\DrWatson", sys::windows_folder());
    let mut found: Vec<(u64, String)> = files_in(&folder).into_iter().filter(|file| file.to_ascii_lowercase().ends_with(".wlg")).filter_map(|file| Some((sys::stamp_of(&format!("{folder}\\{file}"))?.0, file))).collect();
    found.sort();
    for (time, file) in found.into_iter().rev().take(RECENT) {
        facts.item("Dr. Watson", moment(time), &file, &format!("{folder}\\{file}"));
    }
}

// --- Pontos de restauração -------------------------------------------------------------------------

/// "20040512120304.000000-000", em UTC, como `FILETIME`.
fn wmi_time(text: &str) -> Option<u64> {
    let part = |from: usize, to: usize| text.get(from..to).and_then(|part| part.parse::<u16>().ok());
    let parts = [part(0, 4)?, part(4, 6)?, 0, part(6, 8)?, part(8, 10)?, part(10, 12)?, part(12, 14)?, 0];
    Some(file_time(&parts)).filter(|time| *time != 0)
}

fn restore_points(facts: &mut Facts) {
    if !windows().nt || (windows().major, windows().minor) != (5, 1) {
        return;
    }
    facts.group("Pontos de restauração");
    let Some(library) = com::Library::open() else { return };
    let mut found = com::query(&library, "root\\default", r"SELECT CreationTime, Description, SequenceNumber FROM SystemRestore", &["CreationTime", "Description", "SequenceNumber"]);
    found.reverse();
    for point in found.into_iter().take(RECENT) {
        facts.item(&wmi_time(&point[0]).map_or_else(|| point[2].clone(), moment), &point[1], "", "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telas_azuis_das_duas_fontes() {
        let entry = |source: &str, texts: &[&str]| Entry { time: 0, id: 0, source: source.to_string(), texts: texts.iter().map(|t| t.to_string()).collect() };
        let dump = stop(&entry("Save Dump", &["0x0000001e (0xc0000005, 0x80466c1c, 0x00000000, 0x00000000)", "Microsoft Windows 2000 [v15.2195]", "C:\\WINNT\\MEMORY.DMP"])).unwrap();
        assert_eq!((dump.0, dump.2.as_str(), dump.3.as_str()), (0x1E, "0xc0000005, 0x80466c1c, 0x00000000, 0x00000000", "C:\\WINNT\\MEMORY.DMP"));
        let error = stop(&entry("System Error", &["1000008e", "c0000005", "bf80a1b2", "0", "1"])).unwrap();
        assert_eq!((error.0, error.2.as_str()), (0x1000_008E, "0xc0000005, 0xbf80a1b2, 0x0, 0x1"));
        assert!(stop(&entry("System Error", &["%1"])).is_none() && stop(&entry("Save Dump", &[])).is_none());
    }

    #[test]
    fn estado_da_impressora() {
        assert_eq!(condition(0, 0), "Pronta");
        assert_eq!([job_state(0), job_state(0x51)], [tr("esperando"), ["pausado", "imprimindo", "sem papel"].map(tr).join(", ")]);
        assert_eq!(condition(0x10 | 0x2_0000, 0x400), "sem papel, sem conexão, toner no fim");
    }

    #[test]
    fn hora_do_wmi() {
        assert!(wmi_time("20040512120304.000000-000").is_some());
        assert!(wmi_time("2004").is_none() && wmi_time("").is_none() && wmi_time("20049999999999").is_none());
    }
}
