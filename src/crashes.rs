//! Os defeitos que o Windows anotou, um a um: telas azuis (código, sentido e arquivo),
//! programas que falharam ou travaram e serviços que caíram. Lê o registro de eventos.

use crate::eventlog::{Event, filter, number, query};
use crate::facts::when;

/// Quantos eventos de cada tipo valem a leitura.
pub const MOST: usize = 200;

// --- Telas azuis ------------------------------------------------------------------------

/// O nome oficial e, nas comuns, o que costuma querer dizer.
const STOPS: [(u32, &str, &str); 62] = [
    (0x01, "APC_INDEX_MISMATCH", "um driver não desfez o que começou"),
    (0x0A, "IRQL_NOT_LESS_OR_EQUAL", "um driver leu a memória numa hora proibida"),
    (0x18, "REFERENCE_BY_POINTER", "um driver soltou um objeto vezes demais"),
    (0x19, "BAD_POOL_HEADER", "a memória do kernel foi estragada por um driver"),
    (0x1A, "MEMORY_MANAGEMENT", "memória estragada: teste os pentes de RAM"),
    (0x1E, "KMODE_EXCEPTION_NOT_HANDLED", "um driver cometeu um erro que ninguém tratou"),
    (0x21, "QUOTA_UNDERFLOW", ""),
    (0x23, "FAT_FILE_SYSTEM", "erro no sistema de arquivos: verifique o disco"),
    (0x24, "NTFS_FILE_SYSTEM", "erro no sistema de arquivos: verifique o disco"),
    (0x34, "CACHE_MANAGER", "erro no cache de arquivos"),
    (0x3B, "SYSTEM_SERVICE_EXCEPTION", "erro num serviço do kernel, quase sempre de um driver"),
    (0x3D, "INTERRUPT_EXCEPTION_NOT_HANDLED", ""),
    (0x4E, "PFN_LIST_CORRUPT", "a lista de páginas da memória foi estragada"),
    (0x50, "PAGE_FAULT_IN_NONPAGED_AREA", "leitura de memória que não existe: driver ou pente de RAM"),
    (0x51, "REGISTRY_ERROR", "o registro não pôde ser lido: verifique o disco"),
    (0x5C, "HAL_INITIALIZATION_FAILED", ""),
    (0x74, "BAD_SYSTEM_CONFIG_INFO", "o registro do sistema está estragado"),
    (0x77, "KERNEL_STACK_INPAGE_ERROR", "o disco não devolveu um pedaço da memória virtual"),
    (0x7A, "KERNEL_DATA_INPAGE_ERROR", "o disco não devolveu um pedaço da memória virtual"),
    (0x7B, "INACCESSIBLE_BOOT_DEVICE", "o Windows não alcançou o disco de partida"),
    (0x7E, "SYSTEM_THREAD_EXCEPTION_NOT_HANDLED", "um driver cometeu um erro que ninguém tratou"),
    (0x7F, "UNEXPECTED_KERNEL_MODE_TRAP", "defeito de hardware ou pilha do kernel esgotada"),
    (0x80, "NMI_HARDWARE_FAILURE", "o hardware acusou uma falha"),
    (0x8E, "KERNEL_MODE_EXCEPTION_NOT_HANDLED", "um driver cometeu um erro que ninguém tratou"),
    (0x9C, "MACHINE_CHECK_EXCEPTION", "o processador acusou erro de hardware"),
    (0x9F, "DRIVER_POWER_STATE_FAILURE", "um driver não acompanhou a suspensão ou a volta dela"),
    (0xA0, "INTERNAL_POWER_ERROR", "erro ao suspender ou hibernar"),
    (0xA5, "ACPI_BIOS_ERROR", "o BIOS não segue o que o Windows espera"),
    (0xBE, "ATTEMPTED_WRITE_TO_READONLY_MEMORY", "um driver escreveu onde não podia"),
    (0xC1, "SPECIAL_POOL_DETECTED_MEMORY_CORRUPTION", "um driver passou do fim da memória dele"),
    (0xC2, "BAD_POOL_CALLER", "um driver pediu memória do jeito errado"),
    (0xC4, "DRIVER_VERIFIER_DETECTED_VIOLATION", "o verificador de drivers pegou um erro"),
    (0xC5, "DRIVER_CORRUPTED_EXPOOL", "um driver estragou a memória do kernel"),
    (0xCA, "PNP_DETECTED_FATAL_ERROR", "erro ao reconhecer um dispositivo"),
    (0xCE, "DRIVER_UNLOADED_WITHOUT_CANCELLING_PENDING_OPERATIONS", "um driver saiu com trabalho pela metade"),
    (0xD1, "DRIVER_IRQL_NOT_LESS_OR_EQUAL", "um driver leu a memória numa hora proibida"),
    (0xD5, "DRIVER_PAGE_FAULT_IN_FREED_SPECIAL_POOL", "um driver usou memória que já tinha devolvido"),
    (0xE2, "MANUALLY_INITIATED_CRASH", "provocada de propósito pelo teclado"),
    (0xEA, "THREAD_STUCK_IN_DEVICE_DRIVER", "um driver ficou preso, quase sempre o de vídeo"),
    (0xEF, "CRITICAL_PROCESS_DIED", "um processo de que o Windows depende terminou"),
    (0xF4, "CRITICAL_OBJECT_TERMINATION", "um processo de que o Windows depende terminou: verifique o disco"),
    (0xF7, "DRIVER_OVERRAN_STACK_BUFFER", "um driver passou do fim da memória dele"),
    (0xFC, "ATTEMPTED_EXECUTE_OF_NOEXECUTE_MEMORY", "um driver executou memória de dados"),
    (0xFE, "BUGCODE_USB_DRIVER", "erro na USB: um dispositivo ou o driver dele"),
    (0x101, "CLOCK_WATCHDOG_TIMEOUT", "um núcleo do processador parou de responder"),
    (0x109, "CRITICAL_STRUCTURE_CORRUPTION", "o kernel foi alterado por um driver ou por memória ruim"),
    (0x10D, "WDF_VIOLATION", "um driver usou mal o próprio modelo"),
    (0x10E, "VIDEO_MEMORY_MANAGEMENT_INTERNAL", "erro na memória da placa de vídeo"),
    (0x113, "VIDEO_DXGKRNL_FATAL_ERROR", "erro na parte de vídeo do kernel"),
    (0x116, "VIDEO_TDR_FAILURE", "a placa de vídeo parou de responder e não voltou"),
    (0x119, "VIDEO_SCHEDULER_INTERNAL_ERROR", "a placa de vídeo cometeu um erro grave"),
    (0x124, "WHEA_UNCORRECTABLE_ERROR", "erro de hardware que o processador acusou"),
    (0x12B, "FAULTY_HARDWARE_CORRUPTED_PAGE", "um bit da memória mudou sozinho: teste os pentes de RAM"),
    (0x133, "DPC_WATCHDOG_VIOLATION", "um driver demorou demais"),
    (0x139, "KERNEL_SECURITY_CHECK_FAILURE", "o kernel achou os próprios dados estragados"),
    (0x13A, "KERNEL_MODE_HEAP_CORRUPTION", "a memória do kernel foi estragada por um driver"),
    (0x144, "BUGCODE_USB3_DRIVER", "erro na USB: um dispositivo ou o driver dele"),
    (0x154, "UNEXPECTED_STORE_EXCEPTION", "erro na memória comprimida: verifique o disco"),
    (0x15F, "CONNECTED_STANDBY_WATCHDOG_TIMEOUT_LIVEDUMP", "um driver não deixou o computador dormir"),
    (0x1CA, "SYNTHETIC_WATCHDOG_TIMEOUT", "o Windows inteiro parou de responder"),
    (0xC000_021A, "WINLOGON_FATAL_ERROR", "a tela de entrada ou o subsistema do Windows caiu"),
    (0xC000_0221, "STATUS_IMAGE_CHECKSUM_MISMATCH", "um arquivo do sistema está estragado"),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stop {
    pub time: i64,
    pub code: u32,
    pub parameters: Vec<u64>,
    /// O arquivo com a memória do momento.
    pub dump: String,
}

impl Stop {
    fn known(&self) -> (&'static str, &'static str) {
        STOPS.iter().find(|(code, ..)| *code == self.code).map_or(("", ""), |(_, name, cause)| (*name, *cause))
    }

    /// "0x0000009F DRIVER_POWER_STATE_FAILURE".
    pub fn title(&self) -> String {
        format!("0x{:08X} {}", self.code, self.known().0).trim_end().to_string()
    }

    pub fn cause(&self) -> &'static str {
        self.known().1
    }

    pub fn detail(&self) -> String {
        let parameters: Vec<String> = self.parameters.iter().map(|value| format!("0x{value:X}")).collect();
        let parameters = if parameters.is_empty() { String::new() } else { format!("parâmetros: {}", parameters.join(" ")) };
        crate::facts::joined([self.cause().to_string(), parameters, self.dump.clone()])
    }
}

/// "0x0000009f (0x0000000000000003, 0xffff…, …)", que o Windows põe no primeiro dado.
fn stop_text(text: &str) -> Option<(u32, Vec<u64>)> {
    let (code, rest) = text.split_once('(').unwrap_or((text, ""));
    let parameters = rest.trim_end().trim_end_matches(')').split(',').filter_map(number).collect();
    Some((u32::try_from(number(code)?).ok()?, parameters))
}

fn stop_of(event: &Event) -> Option<Stop> {
    if event.id == 41 {
        let code = u32::try_from(event.number("BugcheckCode")?).ok().filter(|code| *code != 0)?;
        let parameters = (1..=4).filter_map(|n| event.number(&format!("BugcheckParameter{n}"))).collect();
        return Some(Stop { time: event.time, code, parameters, dump: String::new() });
    }
    let (code, parameters) = stop_text(event.at(0))?;
    Some(Stop { time: event.time, code, parameters, dump: event.at(1).to_string() })
}

/// O relato (1001) e o desligamento no susto (41) contam a mesma tela azul, com minutos
/// de diferença: fica o relato, que tem o arquivo.
fn merged(mut stops: Vec<Stop>) -> Vec<Stop> {
    const NEAR: i64 = 30 * 60 * 10_000_000;
    stops.sort_by_key(|stop| (stop.dump.is_empty(), std::cmp::Reverse(stop.time)));
    let mut out: Vec<Stop> = Vec::new();
    for stop in stops {
        if stop.dump.is_empty() && out.iter().any(|known| known.code == stop.code && (known.time - stop.time).abs() < NEAR) {
            continue;
        }
        out.push(stop);
    }
    out.sort_by_key(|stop| std::cmp::Reverse(stop.time));
    out
}

const REPORTED: &str = "Microsoft-Windows-WER-SystemErrorReporting";
pub const POWER: &str = "Microsoft-Windows-Kernel-Power";

/// As telas azuis que o registro ainda guarda, da mais nova à mais antiga.
pub fn stops(days: u64) -> Option<Vec<Stop>> {
    let events = query("System", &filter(&[(REPORTED, &[1001]), (POWER, &[41])], days), MOST)?;
    Some(merged(events.iter().filter_map(stop_of).collect()))
}

// --- Programas ---------------------------------------------------------------------------

/// O que quer dizer o código com que um programa caiu.
pub fn exception(code: u32) -> &'static str {
    match code {
        0x8000_0003 => "parou num ponto de depuração",
        0xC000_0005 => "acessou memória que não era dele",
        0xC000_0006 => "o disco ou a rede não devolveu um pedaço do programa",
        0xC000_0008 => "usou um identificador que já não valia",
        0xC000_001D => "instrução que este processador não conhece",
        0xC000_0094 => "divisão por zero",
        0xC000_0096 => "instrução reservada ao kernel",
        0xC000_00FD => "esgotou a pilha",
        0xC000_0135 => "falta uma DLL",
        0xC000_0139 => "a DLL encontrada não tem a função pedida",
        0xC000_0142 => "uma DLL não conseguiu iniciar",
        0xC000_0374 => "estragou a própria memória",
        0xC000_0409 => "encerrou-se ao perceber os próprios dados estragados",
        0xC000_0417 => "passou um valor inválido à biblioteca C",
        0xE043_4352 | 0xE043_4F4D => "erro do .NET que o programa não tratou",
        0xE06D_7363 => "erro do C++ que o programa não tratou",
        _ => "",
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Crash {
    pub time: i64,
    pub program: String,
    pub path: String,
    /// Parou de responder, em vez de cair.
    pub hung: bool,
    /// Onde e como: "ntdll.dll 10.0.1 · 0xC0000005 · acessou memória…".
    pub detail: String,
}

fn crash_of(event: &Event) -> Option<Crash> {
    let path = |text: &str| if text.contains(":\\") { text.to_string() } else { String::new() };
    let crash = match event.id {
        // Pelo lugar: programa, versão, data, módulo, versão, data, código, posição, PID, início, caminhos.
        1000 => {
            let code = u32::from_str_radix(event.at(6).trim_start_matches("0x"), 16).unwrap_or(0);
            let module = format!("em {} {}", event.at(3), event.at(4)).trim_end().to_string();
            let module = if event.at(3).is_empty() || event.at(3) == "unknown" { String::new() } else { module };
            let code_text = if code == 0 { String::new() } else { format!("0x{code:08X}") };
            Crash { program: event.at(0).into(), path: path(event.at(10)), detail: crate::facts::joined([module, code_text, exception(code).to_string()]), ..Default::default() }
        }
        1002 => Crash { program: event.at(0).into(), path: path(event.at(5)), hung: true, ..Default::default() },
        // Um texto só: "Application: x.exe", "Exception Info: System.…".
        1026 => {
            let text = event.at(0);
            let after = |mark: &str| text.lines().find_map(|part| part.trim().strip_prefix(mark)).map_or(String::new(), |part| part.trim().to_string());
            Crash { program: after("Application:"), detail: crate::facts::joined([".NET".to_string(), after("Exception Info:")]), ..Default::default() }
        }
        _ => return None,
    };
    (!crash.program.is_empty()).then_some(Crash { time: event.time, ..crash })
}

/// Um programa do .NET é anotado duas vezes, na mesma hora: fica a que diz o erro.
fn single(crashes: Vec<Crash>) -> Vec<Crash> {
    const NEAR: i64 = 60 * 10_000_000;
    let named = |crash: &Crash| crash.detail.starts_with(".NET");
    let twin = |crash: &Crash| !named(crash) && crashes.iter().any(|other| named(other) && other.program.eq_ignore_ascii_case(&crash.program) && (other.time - crash.time).abs() < NEAR);
    let path = |crash: &Crash| crashes.iter().find(|other| !other.path.is_empty() && other.program.eq_ignore_ascii_case(&crash.program)).map_or(String::new(), |other| other.path.clone());
    crashes.iter().filter(|crash| !twin(crash)).map(|crash| Crash { path: if crash.path.is_empty() { path(crash) } else { crash.path.clone() }, ..crash.clone() }).collect()
}

/// Os programas que falharam ou travaram, do mais novo ao mais antigo.
pub fn crashes(days: u64) -> Option<Vec<Crash>> {
    let sources: [(&str, &[u32]); 3] = [("Application Error", &[1000]), ("Application Hang", &[1002]), (".NET Runtime", &[1026])];
    Some(single(query("Application", &filter(&sources, days), MOST)?.iter().filter_map(crash_of).collect()))
}

/// Uma linha por programa: quantas vezes, a última e onde.
pub fn by_program(crashes: &[Crash]) -> Vec<(String, String, String, String)> {
    let mut out: Vec<(String, String, String, String)> = Vec::new();
    for crash in crashes {
        if out.iter().any(|(program, ..)| program.eq_ignore_ascii_case(&crash.program)) {
            continue;
        }
        let same: Vec<&Crash> = crashes.iter().filter(|other| other.program.eq_ignore_ascii_case(&crash.program)).collect();
        let hung = same.iter().filter(|crash| crash.hung).count();
        let told = |count: usize, one: &str, many: &dyn Fn(usize) -> String| match count {
            0 => String::new(),
            1 => one.to_string(),
            n => many(n),
        };
        let value = crate::facts::joined([told(same.len() - hung, "falhou uma vez", &|n| format!("falhou {n} vezes")), told(hung, "travou uma vez", &|n| format!("travou {n} vezes"))]);
        let detail = crate::facts::joined([format!("a última em {}", when(crash.time)), crash.detail.clone()]);
        out.push((crash.program.clone(), value, detail, crash.path.clone()));
    }
    out
}

// --- Serviços ----------------------------------------------------------------------------

pub const MANAGER: &str = "Service Control Manager";
/// Não iniciaram, terminaram com erro ou caíram.
pub const FAILED: [u32; 8] = [7000, 7009, 7011, 7022, 7023, 7024, 7031, 7034];

/// "%%1053" é um erro do Windows: vira o texto dele.
fn error_text(text: &str) -> String {
    match text.strip_prefix("%%").and_then(|code| code.parse::<u32>().ok()) {
        Some(code) => win32_text(code),
        None => text.to_string(),
    }
}

/// "erro 1603: …", com a frase do Windows.
pub fn win32_text(code: u32) -> String {
    let message = windows::core::HRESULT(((code & 0xFFFF) | 0x8007_0000) as i32).message();
    format!("erro {code}: {}", message.trim()).trim_end_matches([':', ' ']).to_string()
}

/// O serviço, o que houve com ele e o que o Windows acrescenta.
pub fn service_event(event: &Event) -> Option<(String, &'static str, String)> {
    let at = |index| event.at(index).to_string();
    Some(match event.id {
        7000 => (at(0), "não iniciou", error_text(event.at(1))),
        7009 => (at(1), "não respondeu ao iniciar", number(event.at(0)).map_or(String::new(), |time| format!("depois de {} s", time / 1000))),
        7011 => (at(1), "não respondeu a um pedido", number(event.at(0)).map_or(String::new(), |time| format!("depois de {} s", time / 1000))),
        7022 => (at(0), "travou ao iniciar", String::new()),
        7023 | 7024 => (at(0), "terminou com erro", error_text(event.at(1))),
        7031 | 7034 => (at(0), "caiu", number(event.at(1)).filter(|times| *times > 1).map_or(String::new(), |times| format!("já são {times} vezes"))),
        7045 => (at(0), "instalado", crate::facts::joined([at(1), at(4)])),
        _ => return None,
    })
    .filter(|(name, ..)| !name.is_empty())
}

pub fn services(days: u64) -> Option<Vec<Event>> {
    query("System", &filter(&[(MANAGER, &FAILED)], days), MOST)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: u32, time: i64, data: &[(&str, &str)]) -> Event {
        Event { id, time, data: data.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn telas_azuis() {
        const MINUTE: i64 = 600_000_000;
        let report = event(1001, 100 * MINUTE, &[("param1", "0x0000009f (0x0000000000000003, 0xffffc001, 0x0, 0x10)"), ("param2", "C:\\WINDOWS\\Minidump\\1.dmp")]);
        let power = event(41, 98 * MINUTE, &[("BugcheckCode", "159"), ("BugcheckParameter1", "0x3"), ("BugcheckParameter2", "0xffffc001")]);
        let other = event(41, 10 * MINUTE, &[("BugcheckCode", "4660")]);
        let outage = event(41, 5 * MINUTE, &[("BugcheckCode", "0")]);
        let stops = merged([&power, &report, &other, &outage].into_iter().filter_map(stop_of).collect());
        assert_eq!(stops.len(), 2);
        assert_eq!((stops[0].title().as_str(), stops[0].dump.as_str()), ("0x0000009F DRIVER_POWER_STATE_FAILURE", "C:\\WINDOWS\\Minidump\\1.dmp"));
        assert_eq!(stops[0].detail(), "um driver não acompanhou a suspensão ou a volta dela · parâmetros: 0x3 0xFFFFC001 0x0 0x10 · C:\\WINDOWS\\Minidump\\1.dmp");
        // Um código fora da tabela aparece só com o número.
        assert_eq!((stops[1].title().as_str(), stops[1].detail().as_str()), ("0x00001234", ""));
        assert_eq!((stop_text("x"), stop_text("")), (None, None));
        assert!(STOPS.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }

    #[test]
    fn programas_que_cairam() {
        let names = ["", "", "", "", "", "", "", "", "", "", ""];
        let data = |values: [&'static str; 11]| names.into_iter().zip(values).collect::<Vec<_>>();
        let fall = |time, path| event(1000, time, &data(["a.exe", "1.0", "x", "ntdll.dll", "10.0", "x", "c0000005", "00", "12", "x", path]));
        let hang = event(1002, 50, &[("", "A.exe"), ("", "1.0")]);
        let net = event(1026, 2_000_000_000, &[("", "Application: b.exe\nFramework Version: v4\nException Info: System.IO.IOException\n   at X")]);
        let twin = event(1000, 2_010_000_000, &data(["b.exe", "1", "x", "KERNELBASE.dll", "1", "x", "e0434352", "0", "1", "x", "D:\\b.exe"]));
        let list = single([twin, net, fall(900, "C:\\a.exe"), hang, fall(10, "nada")].iter().filter_map(crash_of).collect());
        assert_eq!(list.len(), 4);
        assert_eq!((list[0].detail.as_str(), list[0].path.as_str()), (".NET · System.IO.IOException", "D:\\b.exe"));
        assert_eq!(list[1].detail, "em ntdll.dll 10.0 · 0xC0000005 · acessou memória que não era dele");
        let grouped = by_program(&list);
        assert_eq!((grouped.len(), grouped[1].0.as_str(), grouped[1].1.as_str(), grouped[1].3.as_str()), (2, "a.exe", "falhou 2 vezes · travou uma vez", "C:\\a.exe"));
    }

    #[test]
    fn servicos_que_cairam() {
        let told = |id, data: &[(&str, &str)]| service_event(&event(id, 1, data));
        assert_eq!(told(7031, &[("param1", "Spooler"), ("param2", "3")]), Some(("Spooler".into(), "caiu", "já são 3 vezes".into())));
        assert_eq!(told(7009, &[("param1", "30000"), ("param2", "X")]), Some(("X".into(), "não respondeu ao iniciar", "depois de 30 s".into())));
        assert_eq!(told(7000, &[]), None);
        assert_eq!(told(1, &[("", "x")]), None);
        assert!(told(7000, &[("param1", "Y"), ("param2", "%%2")]).unwrap().2.starts_with("erro 2"));
    }

    #[test]
    fn defeitos_desta_maquina() {
        println!("{:?}\n{:?}\n{:?}", stops(0), crashes(30), services(30).map(|list| list.iter().filter_map(service_event).collect::<Vec<_>>()));
    }
}
