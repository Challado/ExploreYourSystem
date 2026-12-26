//! Como o Windows liga: quanto demorou, o que o atrasou, que tipo de partida foi e as
//! entradas do menu de partida. Só leitura, do registro de eventos e do registro.

use std::ffi::c_void;

use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CLEANBOOT};

use crate::eventlog::{Event, filter, query};
use crate::facts::{Line, joined, lasted, line, local, text, when, yes_no};
use crate::sections::reg_list;

const PERFORMANCE: &str = "Microsoft-Windows-Diagnostics-Performance";
const CHANNEL: &str = "Microsoft-Windows-Diagnostics-Performance/Operational";
const KERNEL_BOOT: &str = "Microsoft-Windows-Kernel-Boot";

/// As partes de uma partida, com o nome que o evento dá a cada uma.
const PHASES: [(&str, &str, &str); 11] = [
    ("Até a área de trabalho", "MainPathBootTime", ""),
    ("Depois da área de trabalho", "BootPostBootTime", "os programas de início, até o computador sossegar"),
    ("Kernel", "BootKernelInitTime", ""),
    ("Drivers", "BootDriverInitTime", ""),
    ("Dispositivos", "BootDevicesInitTime", ""),
    ("Verificação do disco", "BootAutoChkTime", ""),
    ("Gerenciador de sessão", "BootSmssInitTime", ""),
    ("Serviços essenciais", "BootCriticalServicesInitTime", ""),
    ("Perfil do computador", "BootMachineProfileProcessingTime", "as regras da empresa, se houver"),
    ("Perfil do usuário", "BootUserProfileProcessingTime", ""),
    ("Explorer", "BootExplorerInitTime", ""),
];

fn slow_kind(id: u32) -> &'static str {
    match id {
        101 | 201 => "programa",
        102 | 202 => "driver",
        103 | 203 => "serviço",
        106 => "leitura antecipada do disco",
        109 => "dispositivo",
        _ => "",
    }
}

/// Quem atrasou: o nome amigável, senão o do arquivo.
fn slow(event: &Event) -> Option<Line> {
    let total = event.number("TotalTime")?;
    let friendly = event.get("FriendlyName");
    let name = if friendly.is_empty() { event.get("Name") } else { friendly };
    let extra = event.number("DegradationTime").filter(|time| *time > 0).map_or(String::new(), |time| format!("{} além do normal", lasted(time)));
    let path = event.get("Path").to_string();
    (!name.is_empty()).then(|| line(name, lasted(total), joined([slow_kind(event.id).to_string(), extra, path.clone()])).at(path))
}

/// A partida (100) ou o desligamento (200) mais novo e os culpados anotados junto dele.
fn measured(events: &[Event], id: u32) -> Option<(&Event, Vec<&Event>)> {
    const NEAR: i64 = 10 * 60 * 10_000_000;
    let last = events.iter().find(|event| event.id == id)?;
    let mut late: Vec<&Event> = events.iter().filter(|event| (id + 1..id + 10).contains(&event.id) && (event.time - last.time).abs() < NEAR).collect();
    late.sort_by_key(|event| std::cmp::Reverse(event.number("TotalTime").unwrap_or(0)));
    Some((last, late))
}

fn durations(events: &[Event]) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some((boot, late)) = measured(events, 100)
        && let Some(total) = boot.number("BootTime")
    {
        const NAME: &str = "Última partida medida";
        let worst = late.first().and_then(|event| slow(event)).map_or(String::new(), |l| format!("o mais lento: {}, {}", l.item, l.value));
        out.push(line(NAME, lasted(total), joined([when(boot.time), worst])));
        out.extend(PHASES.iter().filter_map(|(label, name, detail)| Some(line(*label, lasted(boot.number(name)?), *detail).inside(NAME))));
        if let Some(apps) = boot.number("BootNumStartupApps") {
            out.push(line("Programas iniciados junto", apps, "").inside(NAME));
        }
        out.extend(late.iter().filter_map(|event| slow(event)).map(|l| l.inside("O que atrasou a partida")));
        // As outras partidas medidas, para comparar.
        let others: Vec<u64> = events.iter().filter(|event| event.id == 100).filter_map(|event| event.number("BootTime")).collect();
        if others.len() > 1 {
            let average = others.iter().sum::<u64>() / others.len() as u64;
            out.push(line("Média das partidas medidas", lasted(average), format!("de {} partidas; o Windows não mede todas", others.len())));
        }
    }
    if let Some((end, late)) = measured(events, 200)
        && let Some(total) = end.number("ShutdownTime")
    {
        out.push(line("Último desligamento medido", lasted(total), when(end.time)));
        out.extend(late.iter().filter_map(|event| slow(event)).map(|l| l.inside("O que atrasou o desligamento")));
    }
    out
}

/// O `BootType` do kernel.
pub fn kind(value: u64) -> &'static str {
    match value {
        0 => "Completa",
        1 => "Inicialização rápida",
        2 => "Volta da hibernação",
        _ => "",
    }
}

/// Como foi a última partida (`None`: o registro não diz).
fn last_kind() -> Option<Line> {
    let last = query("System", &filter(&[(KERNEL_BOOT, &[27])], 0), 1)?.into_iter().next()?;
    let value = last.number("BootType").or_else(|| crate::eventlog::number(last.at(0)))?;
    let detail = if value == 1 { "o kernel voltou do disco, sem começar do zero" } else { "" };
    Some(line("Tipo da última partida", kind(value), joined([when(last.time), detail.to_string()])))
}

pub fn lines() -> Vec<Line> {
    let mode = match unsafe { GetSystemMetrics(SM_CLEANBOOT) } {
        0 => "Normal",
        1 => "Modo de segurança",
        2 => "Modo de segurança com rede",
        _ => "",
    };
    let mut out = vec![line("Modo da partida", mode, "").alert(mode != "Normal")];
    out.extend(last_kind());
    let ids: &[u32] = &[100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209];
    match query(CHANNEL, &filter(&[(PERFORMANCE, ids)], 0), 400) {
        Some(events) => {
            let found = durations(&events);
            if found.is_empty() {
                out.push(line("Última partida medida", "Nenhuma", "o Windows não anotou nenhuma"));
            }
            out.extend(found);
        }
        // Com administrador e sem resposta, é um Windows sem este registro (os de servidor).
        None => out.push(line("Última partida medida", "Não informado", if crate::elevate::is_elevated() { "" } else { "o registro de desempenho não respondeu; ele pede administrador" })),
    }
    let control = r"SYSTEM\CurrentControlSet\Control";
    out.push(line("Opções que o kernel recebeu", text(control, "SystemStartOptions").trim(), ""));
    out.push(line("Partição do Windows", text(control, "SystemBootDevice"), ""));
    out.push(line("Partição de onde o firmware ligou", text(control, "FirmwareBootDevice"), ""));
    out
}

// --- As entradas de partida -----------------------------------------------------------------

const STORE: &str = "BCD00000000\\Objects";
const MANAGER: &str = "{9dea862c-5cdd-4e70-acc1-f32b344d4795}";

/// Um elemento gravado: o tipo está no meio do número dele.
#[derive(Clone, Debug, PartialEq)]
enum Element {
    Text(String),
    List(Vec<String>),
    Number(u64),
    Flag(bool),
}

/// O formato vem do quarto dígito: 2 texto, 3 objeto, 4 lista, 5 inteiro, 6 sim ou não.
fn element(id: u32, kind: u32, data: &[u8]) -> Option<Element> {
    let list = || reg_list(kind, data).into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>();
    Some(match id >> 24 & 0xF {
        2 | 3 => Element::Text(list().into_iter().next()?),
        4 => Element::List(list()),
        5 if (1..=8).contains(&data.len()) => Element::Number(data.iter().rev().fold(0, |all, byte| all << 8 | *byte as u64)),
        6 if !data.is_empty() => Element::Flag(data[0] != 0),
        _ => return None,
    })
}

/// Os comandos gravam em MB, mas a documentação fala em bytes: o tamanho do número diz.
fn megabytes(value: u64) -> String {
    format!("{} MB", if value >= 1 << 20 { value >> 20 } else { value })
}

/// O nome e o sentido de cada opção; o que não está aqui não aparece.
fn option(id: u32, element: &Element) -> Option<(&'static str, String)> {
    let choice = |names: &[&str], value: u64| names.get(value as usize).map(|name| name.to_string());
    Some(match (id, element) {
        (0x1200_0002, Element::Text(path)) => ("Programa de partida", path.clone()),
        (0x1200_0005, Element::Text(name)) => ("Idioma da partida", name.clone()),
        (0x1200_0030, Element::Text(name)) => ("Opções passadas ao kernel", name.clone()),
        (0x2200_0002, Element::Text(path)) => ("Pasta do Windows", path.clone()),
        (0x1600_0009, Element::Flag(on)) => ("Recuperação automática", yes_no(*on).into()),
        (0x1600_0010, Element::Flag(on)) => ("Depuração do carregador", yes_no(*on).into()),
        (0x1600_0048, Element::Flag(on)) => ("Aceita arquivos alterados (nointegritychecks)", yes_no(*on).into()),
        (0x1600_0049, Element::Flag(on)) => ("Aceita drivers de teste (testsigning)", yes_no(*on).into()),
        (0x2500_0020, Element::Number(value)) => ("Execução de dados (DEP)", choice(&["Só para o Windows", "Todos, menos os escolhidos", "Desligada", "Ligada para todos"], *value)?),
        (0x2500_0021, Element::Number(value)) => ("Endereços de 36 bits (PAE)", choice(&["Automático", "Ligado", "Desligado"], *value)?),
        (0x2600_0024, Element::Flag(on)) => ("Fica na tela azul em vez de reiniciar", yes_no(*on).into()),
        (0x2500_0031, Element::Number(value)) => ("Memória que o Windows ignora", megabytes(*value)),
        (0x2500_0032, Element::Number(value)) => ("Memória para cada programa de 32 bits", megabytes(*value)),
        (0x1500_0007, Element::Number(value)) => ("Memória só até o endereço", format!("0x{value:X}")),
        (0x2600_0040, Element::Flag(on)) => ("Vídeo básico (VGA)", yes_no(*on).into()),
        (0x2600_0060, Element::Flag(on)) => ("Só um processador", yes_no(*on).into()),
        (0x2500_0061, Element::Number(value)) => ("Processadores que o Windows usa", value.to_string()),
        (0x2600_0064, Element::Flag(on)) => ("Mais grupos de processadores", yes_no(*on).into()),
        (0x2500_0080, Element::Number(value)) => ("Modo de segurança", choice(&["Mínimo", "Com rede", "Reparo do Active Directory"], *value)?),
        (0x2600_0081, Element::Flag(on)) => ("Modo de segurança só com o prompt", yes_no(*on).into()),
        (0x2600_0090, Element::Flag(on)) => ("Anota a partida em ntbtlog.txt", yes_no(*on).into()),
        (0x2600_0091, Element::Flag(on)) => ("Mostra os drivers ao ligar", yes_no(*on).into()),
        (0x2600_00A0, Element::Flag(on)) => ("Depuração do kernel", yes_no(*on).into()),
        (0x2600_00A2, Element::Flag(on)) => ("Relógio da placa-mãe obrigatório (useplatformclock)", yes_no(*on).into()),
        (0x2500_00C2, Element::Number(value)) => ("Menu de partida", choice(&["Antigo, em texto", "Gráfico"], *value)?),
        (0x2500_00F0, Element::Number(value)) => ("Hipervisor", choice(&["Desligado", "Automático"], *value)?),
        _ => return None,
    })
}

/// As opções que não são o normal pedem atenção.
fn unusual(id: u32, element: &Element) -> bool {
    match element {
        Element::Flag(true) => matches!(id, 0x1600_0010 | 0x1600_0048 | 0x1600_0049 | 0x2600_0040 | 0x2600_0060 | 0x2600_00A0),
        Element::Number(_) => matches!(id, 0x2500_0031 | 0x2500_0061 | 0x2500_0080),
        _ => false,
    }
}

fn elements(object: &str) -> Vec<(u32, Element)> {
    let path = format!("{STORE}\\{object}\\Elements");
    let Some(key) = local(&path) else { return Vec::new() };
    let mut out: Vec<(u32, Element)> = key
        .subkeys()
        .into_iter()
        .filter_map(|name| {
            let id = u32::from_str_radix(&name, 16).ok()?;
            let (kind, data) = local(&format!("{path}\\{name}"))?.values().into_iter().find(|(name, ..)| name.eq_ignore_ascii_case("Element")).map(|(_, kind, data)| (kind, data))?;
            Some((id, element(id, kind, &data)?))
        })
        .collect();
    out.sort_by_key(|(id, _)| *id);
    out
}

fn found(elements: &[(u32, Element)], id: u32) -> Option<&Element> {
    elements.iter().find(|(known, _)| *known == id).map(|(_, element)| element)
}

/// O menu de partida: quem está nele, quem é o padrão e as opções de cada um.
pub fn entries() -> Vec<Line> {
    let manager = elements(MANAGER);
    if manager.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(Element::Number(seconds)) = found(&manager, 0x2500_0004) {
        out.push(line("Espera no menu de partida", format!("{seconds} s"), ""));
    }
    let default = match found(&manager, 0x2300_0003) {
        Some(Element::Text(id)) => id.clone(),
        _ => String::new(),
    };
    let order = match found(&manager, 0x2400_0001) {
        Some(Element::List(list)) => list.clone(),
        _ => vec![default.clone()],
    };
    for id in order.iter().filter(|id| !id.is_empty()) {
        let own = elements(id);
        let name = match found(&own, 0x1200_0004) {
            Some(Element::Text(name)) => name.clone(),
            _ => id.clone(),
        };
        let state = if id.eq_ignore_ascii_case(&default) { "Padrão" } else { "No menu" };
        out.push(line(name.clone(), state, id.clone()).inside(name.clone()));
        out.extend(own.iter().filter_map(|(id, element)| option(*id, element).map(|(item, value)| line(item, value, "").inside(name.clone()).alert(unusual(*id, element)))));
    }
    out
}

// --- Suspensão ----------------------------------------------------------------------------------

#[link(name = "powrprof")]
unsafe extern "system" {
    fn CallNtPowerInformation(level: i32, input: *const c_void, input_length: u32, output: *mut c_void, output_length: u32) -> i32;
}

fn power<T: Default>(level: i32) -> Option<T> {
    let mut out = T::default();
    // SAFETY: `out` tem o tamanho que se diz.
    (unsafe { CallNtPowerInformation(level, std::ptr::null(), 0, (&mut out as *mut T).cast(), size_of::<T>() as u32) } == 0).then_some(out)
}

/// Um instante contado desde a partida (em 100 ns), como data. `None` = ainda não houve.
fn since_start(moment: u64, now: i64, running: u64) -> Option<i64> {
    let ago = running.checked_sub(moment).filter(|_| moment > 0)?;
    Some(now - ago as i64)
}

fn asked(flags: u32) -> (&'static str, String) {
    // ES_SYSTEM_REQUIRED, ES_DISPLAY_REQUIRED, ES_USER_PRESENT, ES_AWAYMODE_REQUIRED.
    let told = [(1, "algum programa pede o computador acordado"), (2, "algum programa pede a tela ligada"), (0x40, "um programa trabalha com a tela apagada")];
    let told = joined(told.iter().filter(|(bit, _)| flags & bit != 0).map(|(_, text)| text.to_string()));
    (yes_no(flags & 0x43 != 0), told)
}

/// Quem impede a suspensão (não o programa: o Windows só conta que há um) e quando foi a última.
pub fn sleep() -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(flags) = power::<u32>(16) {
        let (value, detail) = asked(flags);
        let detail = if detail.is_empty() { "o estado geral do Windows; os pedidos, um a um, estão em \"Quem impede\"".to_string() } else { detail };
        out.push(line("Impede a suspensão agora", value, detail));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_nanos() as i64 / 100) + 116_444_736_000_000_000;
    let running = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } * 10_000;
    let slept = power::<u64>(15).and_then(|moment| since_start(moment, now, running));
    let woke = power::<u64>(14).and_then(|moment| since_start(moment, now, running));
    if let Some(slept) = slept {
        out.push(line("Última suspensão", when(slept), ""));
    }
    if let Some(woke) = woke {
        let time = slept.filter(|slept| *slept < woke).map_or(String::new(), |slept| format!("dormiu {}", lasted(((woke - slept) / 10_000) as u64)));
        out.push(line("Último despertar", when(woke), time));
    }
    if slept.is_none() && woke.is_none() {
        out.push(line("Última suspensão", "Nenhuma", "não dormiu desde que foi ligado"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: u32, time: i64, data: &[(&str, &str)]) -> Event {
        Event { id, time, data: data.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn quanto_demorou_para_ligar() {
        const MINUTE: i64 = 600_000_000;
        let events = [
            event(101, 99 * MINUTE, &[("Name", "a.exe"), ("FriendlyName", "Programa A"), ("TotalTime", "6200"), ("DegradationTime", "1200"), ("Path", "C:\\a.exe")]),
            event(100, 100 * MINUTE, &[("BootTime", "38400"), ("MainPathBootTime", "14100"), ("BootPostBootTime", "24300"), ("BootNumStartupApps", "7")]),
            event(103, 98 * MINUTE, &[("Name", "svc"), ("TotalTime", "9000")]),
            event(102, 2 * MINUTE, &[("Name", "velho.sys"), ("TotalTime", "99000")]),
            event(100, MINUTE, &[("BootTime", "21600")]),
        ];
        let lines = durations(&events);
        let get = |name: &str| lines.iter().find(|l| l.item == name).cloned().unwrap_or_default();
        assert_eq!(get("Última partida medida").value, "38,4 s");
        assert!(get("Última partida medida").detail.ends_with("o mais lento: svc, 9,0 s"));
        assert_eq!((get("Até a área de trabalho").value.as_str(), get("Kernel").value.as_str()), ("14,1 s", ""));
        assert_eq!(get("Programa A"), line("Programa A", "6,2 s", "programa · 1,2 s além do normal · C:\\a.exe").at("C:\\a.exe").inside("O que atrasou a partida"));
        assert!(get("velho.sys").item.is_empty() && get("Último desligamento medido").item.is_empty());
        assert_eq!(get("Média das partidas medidas").value, "30,0 s");
    }

    #[test]
    fn entradas_de_partida() {
        let wide = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        assert_eq!(element(0x1200_0004, 1, &wide("Windows 11\0")), Some(Element::Text("Windows 11".into())));
        assert_eq!(element(0x2400_0001, 7, &wide("{a}\0{b}\0\0")), Some(Element::List(vec!["{a}".into(), "{b}".into()])));
        assert_eq!(element(0x2500_0004, 3, &[30, 0, 0, 0, 0, 0, 0, 0]), Some(Element::Number(30)));
        assert_eq!(element(0x1600_0049, 3, &[1]), Some(Element::Flag(true)));
        assert_eq!((element(0x2500_0004, 3, &[]), element(0x1100_0001, 3, &[1; 88]), element(0x1600_0049, 3, &[])), (None, None, None));
        assert_eq!(option(0x2500_00F0, &Element::Number(1)), Some(("Hipervisor", "Automático".to_string())));
        assert_eq!((option(0x2500_00F0, &Element::Number(9)), option(0x1234_5678, &Element::Flag(true))), (None, None));
        assert!(unusual(0x1600_0049, &Element::Flag(true)) && !unusual(0x1600_0049, &Element::Flag(false)));
    }

    #[test]
    fn suspensao() {
        assert_eq!((since_start(0, 1000, 100), since_start(40, 1000, 100), since_start(200, 1000, 100)), (None, Some(940), None));
        assert_eq!(asked(0), ("Não", String::new()));
        assert_eq!(asked(0x8000_0002), ("Sim", "algum programa pede a tela ligada".to_string()));
        for l in lines().into_iter().chain(entries()).chain(sleep()) {
            println!("{} | {} = {} ({})", l.inside, l.item, l.value, l.detail);
        }
    }
}
