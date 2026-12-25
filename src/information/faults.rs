//! O que já deu errado: telas azuis, programas e serviços que falharam, os arquivos que
//! sobraram e o índice de estabilidade do Windows.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::{CRASHED, DUMPS, REPORTS, SERVICES, STABILITY, STOPS, WRITES};
use crate::crashes;
use crate::facts::{Entry, Line, cim_time, field, joined, line, local, number, text, under, when};
use crate::perf::{bytes, thousands};
use crate::sections::expand;
use crate::{person, wmi};

const DAYS: u64 = 30;

/// O registro que não respondeu e o que respondeu "nada" são coisas diferentes.
fn silent(item: &str) -> Line {
    line(item, "Não informado", "o registro de eventos não respondeu")
}

pub fn recorded() -> Vec<Entry> {
    let mut out = Vec::new();
    match crashes::stops(0) {
        None => out.extend(under(STOPS, [silent("Telas azuis")])),
        Some(stops) if stops.is_empty() => out.extend(under(STOPS, [line("Telas azuis", "Nenhuma", "no que o registro ainda guarda")])),
        Some(stops) => out.extend(under(STOPS, stops.iter().map(|stop| line(when(stop.time), stop.title(), stop.detail()).at(stop.dump.clone())))),
    }
    match crashes::crashes(DAYS) {
        None => out.extend(under(CRASHED, [silent("Programas")])),
        Some(list) if list.is_empty() => out.extend(under(CRASHED, [line("Programas", "Nenhum", format!("nos últimos {DAYS} dias"))])),
        Some(list) => out.extend(under(CRASHED, crashes::by_program(&list).into_iter().map(|(program, value, detail, path)| line(program, value, detail).at(path)))),
    }
    match crashes::services(DAYS) {
        None => out.extend(under(SERVICES, [silent("Serviços")])),
        Some(events) => {
            let failed: Vec<(i64, (String, &str, String))> = events.iter().filter_map(|event| Some((event.time, crashes::service_event(event)?))).collect();
            let mut lines: Vec<Line> = Vec::new();
            for (time, (name, what, detail)) in &failed {
                // Do mais novo ao mais antigo: a primeira vez que o nome aparece é a última falha.
                if lines.iter().any(|l| l.item == *name) {
                    continue;
                }
                let times = failed.iter().filter(|(_, (other, ..))| other == name).count();
                let times = if times > 1 { format!("{times} vezes em {DAYS} dias") } else { String::new() };
                lines.push(line(name.clone(), *what, joined([format!("a última em {}", when(*time)), times, detail.clone()])));
            }
            if lines.is_empty() {
                lines.push(line("Serviços", "Nenhum", format!("nos últimos {DAYS} dias")));
            }
            out.extend(under(SERVICES, lines));
        }
    }
    out.extend(under(DUMPS, dumps()));
    out.extend(under(WRITES, writes()));
    out
}

// --- O que uma tela azul grava ----------------------------------------------------------------

const CONTROL: &str = r"SYSTEM\CurrentControlSet\Control\CrashControl";

/// `CrashDumpEnabled`: 7 (automático) chegou no Windows 8.
fn dump_kind(value: u32, filtered: bool) -> &'static str {
    match (value, filtered) {
        (0, _) => "Nada",
        (1, true) => "Só a memória em uso",
        (1, false) => "A memória inteira",
        (2, _) => "A memória do kernel",
        (3, _) => "Um resumo pequeno",
        (7, _) => "A memória do kernel, tamanho automático",
        _ => "",
    }
}

fn full(name: &str, normal: &str) -> String {
    let path = expand(&text(CONTROL, name));
    if path.is_empty() { expand(normal) } else { path }
}

fn writes() -> Vec<Line> {
    let kind = number(CONTROL, "CrashDumpEnabled");
    let on = |name: &str| number(CONTROL, name) == Some(1);
    let mut out = vec![
        line("Guarda da memória", kind.map_or("Não informado", |kind| dump_kind(kind, on("FilterPages"))), "serve para achar o driver culpado").alert(kind == Some(0)),
        line("Reinicia sozinho", crate::facts::yes_no(on("AutoReboot")), "com isso ligado, a tela azul some antes de ser lida"),
        line("Grava por cima do anterior", crate::facts::yes_no(on("Overwrite")), ""),
    ];
    if kind.is_some_and(|kind| kind != 0) {
        let small = kind == Some(3);
        out.push(line("Arquivo da memória", if small { String::new() } else { full("DumpFile", r"%SystemRoot%\MEMORY.DMP") }, ""));
        out.push(line("Pasta dos resumos", full("MinidumpDir", r"%SystemRoot%\Minidump"), ""));
    }
    // Os programas também podem guardar a memória ao falhar.
    const LOCAL: &str = r"SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps";
    if let Some(key) = local(LOCAL) {
        let kind = match key.dword("DumpType") {
            Some(2) => "a memória inteira",
            Some(0) => "o que o programa escolher",
            _ => "um resumo pequeno",
        };
        out.push(line("Programas que falham", "Também gravam", joined([kind.to_string(), Some(key.text("DumpFolder")).filter(|path| !path.is_empty()).unwrap_or_else(|| r"%LOCALAPPDATA%\CrashDumps".to_string())])));
    }
    out
}

// --- Os arquivos que sobraram --------------------------------------------------------------------

struct Kept {
    path: PathBuf,
    size: u64,
    time: i64,
}

fn kept(path: PathBuf) -> Option<Kept> {
    let data = std::fs::metadata(&path).ok()?;
    let time = data.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |since| since.as_nanos() as i64 / 100 + 116_444_736_000_000_000);
    Some(Kept { path, size: data.len(), time })
}

fn inside(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect()
}

fn dumps() -> Vec<Line> {
    let named = |path: &PathBuf| path.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("dmp"));
    let folder = |path: String| inside(Path::new(&path)).into_iter().filter(named).collect::<Vec<_>>();
    let programs = Some(text(r"SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps", "DumpFolder")).filter(|path| !path.is_empty()).unwrap_or_else(|| r"%LOCALAPPDATA%\CrashDumps".to_string());
    let mut out = Vec::new();
    for (kind, paths) in [
        ("memória inteira de uma tela azul", vec![PathBuf::from(full("DumpFile", r"%SystemRoot%\MEMORY.DMP"))]),
        ("resumo de uma tela azul", folder(full("MinidumpDir", r"%SystemRoot%\Minidump"))),
        ("memória de um programa que falhou", folder(person::expand(&programs))),
    ] {
        let mut files: Vec<Kept> = paths.into_iter().filter_map(kept).collect();
        files.sort_by_key(|file| std::cmp::Reverse(file.time));
        out.extend(files.iter().take(100).map(|file| {
            let name = file.path.file_name().map_or(String::new(), |name| name.to_string_lossy().into_owned());
            line(name, bytes(file.size as f64), joined([when(file.time), kind.to_string()])).at(file.path.to_string_lossy())
        }));
    }
    if out.is_empty() {
        out.push(line("Arquivos de memória", "Nenhum", ""));
    }
    out
}

// --- Relatórios de erro ------------------------------------------------------------------------------

/// Um `Report.wer`: linhas "nome=valor" em UTF-16. O nome do defeito, o programa e quando.
fn report(content: &str) -> Option<(String, String, i64)> {
    let get = |name: &str| content.lines().find_map(|text| text.trim_start_matches('\u{feff}').strip_prefix(name)?.strip_prefix('=')).unwrap_or("").trim();
    let kind = if get("FriendlyEventName").is_empty() { get("EventType") } else { get("FriendlyEventName") };
    let program = [get("AppName"), get("Sig[0].Value")].into_iter().find(|text| !text.is_empty()).unwrap_or("");
    (!kind.is_empty()).then(|| (kind.to_string(), program.to_string(), get("EventTime").parse().unwrap_or(0)))
}

fn utf16(data: &[u8]) -> String {
    String::from_utf16_lossy(&data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<_>>())
}

pub fn reports() -> Vec<Entry> {
    let machine = PathBuf::from(expand(r"%ProgramData%\Microsoft\Windows\WER"));
    let own = person::folder("Local AppData").map(|path| path.join(r"Microsoft\Windows\WER"));
    let folders: Vec<PathBuf> = std::iter::once(machine).chain(own).flat_map(|root| ["ReportArchive", "ReportQueue"].map(|name| root.join(name))).flat_map(|folder| inside(&folder)).filter(|path| path.is_dir()).collect();
    let mut found: Vec<(i64, Line)> = Vec::new();
    let mut size = 0;
    for folder in &folders {
        size += inside(folder).into_iter().filter_map(|path| std::fs::metadata(path).ok()).map(|data| data.len()).sum::<u64>();
        let file = folder.join("Report.wer");
        let Some((kind, program, time)) = std::fs::read(&file).ok().and_then(|data| report(&utf16(&data))) else { continue };
        let waiting = folder.parent().is_some_and(|parent| parent.ends_with("ReportQueue"));
        found.push((time, line(if program.is_empty() { kind.clone() } else { program }, when(time), joined([kind, if waiting { "ainda não enviado".to_string() } else { String::new() }])).at(file.to_string_lossy())));
    }
    found.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    let mut out = vec![line("Relatórios guardados", if folders.is_empty() { "Nenhum".to_string() } else { thousands(folders.len() as u64) }, if folders.is_empty() { String::new() } else { bytes(size as f64) })];
    if number(r"SOFTWARE\Microsoft\Windows\Windows Error Reporting", "Disabled") == Some(1) {
        out.push(line("Relatório de erros do Windows", "Desligado", ""));
    }
    out.extend(found.into_iter().take(100).map(|(_, l)| l));
    under(REPORTS, out)
}

// --- Estabilidade --------------------------------------------------------------------------------------

/// "7.4315" → 7,4.
fn index(text: &str) -> Option<f64> {
    text.replace(',', ".").parse().ok().filter(|value| (0.0..=10.0).contains(value))
}

pub fn stability() -> Vec<Entry> {
    const NAME: &str = "Índice de estabilidade";
    let rows = match wmi::query(r"root\cimv2", "SELECT SystemStabilityIndex, TimeGenerated FROM Win32_ReliabilityStabilityMetrics", 4096) {
        Ok(rows) => rows,
        Err(error) => return under(STABILITY, [line(NAME, "Não foi possível consultar", error)]),
    };
    let mut points: Vec<(i64, f64)> = rows.iter().filter_map(|row| Some((cim_time(field(row, "TimeGenerated")), index(field(row, "SystemStabilityIndex"))?))).filter(|(time, _)| *time > 0).collect();
    points.sort_by_key(|(time, _)| *time);
    let Some((last, now)) = points.last() else {
        return under(STABILITY, [line(NAME, "Não informado", "o Windows não está coletando estes dados")]);
    };
    let told = |value: f64| format!("{value:.1} de 10").replace('.', ",");
    let month = last - 30 * 864_000_000_000;
    let worst = points.iter().filter(|(time, _)| *time >= month).min_by(|a, b| a.1.total_cmp(&b.1));
    let mut out = vec![line(NAME, told(*now), when(*last))];
    if let Some((time, value)) = worst {
        out.push(line("O pior em 30 dias", told(*value), when(*time)));
    }
    under(STABILITY, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn um_relatorio_de_erro() {
        let content = "\u{feff}Version=1\r\nEventType=APPCRASH\r\nEventTime=134000000000000000\r\nSig[0].Name=Nome\r\nSig[0].Value=a.exe\r\nFriendlyEventName=Parou de funcionar\r\nAppName=Programa A\r\n";
        assert_eq!(report(content), Some(("Parou de funcionar".into(), "Programa A".into(), 134_000_000_000_000_000)));
        assert_eq!(report("EventType=BlueScreen\nSig[0].Value=9f"), Some(("BlueScreen".into(), "9f".into(), 0)));
        assert_eq!(report("nada"), None);
        assert_eq!(utf16(&[65, 0, 233, 0, 1]), "Aé");
    }

    #[test]
    fn estabilidade_e_memoria() {
        assert_eq!((index("7.4315"), index("7,4"), index("11"), index("")), (Some(7.4315), Some(7.4), None, None));
        assert_eq!((dump_kind(7, false), dump_kind(1, true), dump_kind(9, false)), ("A memória do kernel, tamanho automático", "Só a memória em uso", ""));
    }
}
