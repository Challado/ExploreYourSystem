//! De onde este Windows veio e com quem ele fala: as versões que já estiveram aqui, o ambiente de
//! recuperação, os idiomas, a conta de trabalho ou escola, os dados de diagnóstico e a Lixeira.

use windows::Win32::Globalization::{EnumUILanguagesW, GetLocaleInfoEx, GetSystemDefaultUILanguage, GetUserDefaultUILanguage, LCIDToLocaleName, LOCALE_SLOCALIZEDDISPLAYNAME, MUI_LANGUAGE_NAME};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Ioctl::IOCTL_STORAGE_GET_DEVICE_NUMBER;
use windows::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
use windows::core::{BOOL, PCWSTR};

use super::{BIN, CLOUD, DIAGNOSTICS, FORMER, LANGUAGES, RECOVERY};
use crate::facts::{Entry, Line, joined, line, local, number, under, when};
use crate::perf::{bytes, thousands};
use crate::sensors::{Handle, u32_at};
use crate::ui::wide;

pub fn all() -> Vec<Entry> {
    let mut out = under(RECOVERY, recovery());
    out.extend(under(FORMER, former()));
    out.extend(under(DIAGNOSTICS, diagnostics()));
    out.extend(under(LANGUAGES, languages()));
    out
}

// --- Versões anteriores --------------------------------------------------------------------

/// "Source OS (Updated on 5/12/2025 14:23:11)": quando esta versão deu lugar à seguinte, na
/// escrita americana (mês antes do dia) e no relógio daqui.
fn replaced(name: &str) -> Option<String> {
    let text = name.strip_prefix("Source OS")?.split_once("(Updated")?.1.trim_start().strip_prefix("on ")?.strip_suffix(')')?;
    let numbers: Vec<i64> = text.split(|c: char| !c.is_ascii_digit()).filter(|part| !part.is_empty()).map(|part| part.parse().ok()).collect::<Option<_>>()?;
    let [month @ 1..=12, day @ 1..=31, year @ 2000..=2200, hour, minute, second] = numbers[..] else { return None };
    Some(format!("{day:02}/{month:02}/{year} {hour:02}:{minute:02}:{second:02}"))
}

fn former() -> Vec<Line> {
    const SETUP: &str = r"SYSTEM\Setup";
    let names = local(SETUP).map_or(Vec::new(), |key| key.subkeys());
    let mut found: Vec<(i64, Line)> = Vec::new();
    for name in names.iter().filter(|name| name.starts_with("Source OS")) {
        let Some(key) = local(&format!("{SETUP}\\{name}")) else { continue };
        let build = key.text("CurrentBuild");
        let mut product = key.text("ProductName");
        if build.parse::<u32>().is_ok_and(|build| build >= 22000) {
            product = product.replace("Windows 10", "Windows 11");
        }
        let release = Some(key.text("DisplayVersion")).filter(|text| !text.is_empty()).unwrap_or_else(|| key.text("ReleaseId"));
        let installed = key.dword("InstallDate").filter(|seconds| *seconds > 0).map_or(0, |seconds| (seconds as i64 + 11_644_473_600) * 10_000_000);
        let revision = key.dword("UBR").map_or(build.clone(), |revision| format!("{build}.{revision}"));
        let until = replaced(name).map_or(String::new(), |at| format!("até {at}"));
        let since = if installed > 0 { format!("instalado em {}", when(installed)) } else { String::new() };
        found.push((installed, line(format!("{product} {release}").trim(), revision, joined([since, until]))));
    }
    found.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    if found.is_empty() {
        return vec![line("Versões anteriores", "Nenhuma", "este Windows não veio de uma atualização de versão, ou não a anotou")];
    }
    found.into_iter().map(|(_, l)| l).collect()
}

// --- Recuperação ---------------------------------------------------------------------------

/// O atributo de um elemento: `<InstallState state="1"/>`.
fn attribute<'a>(xml: &'a str, element: &str, name: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{element} "))? + element.len() + 1;
    let tag = &xml[start..start + xml[start..].find('>')?];
    let from = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    tag[from..].split('"').next()
}

/// O ReAgent.xml não é documentado: só o 0 e o 1 têm sentido sabido, e o resto não se adivinha.
fn agent(xml: &str) -> (&'static str, String) {
    let state = match attribute(xml, "InstallState", "state") {
        Some("1") => "Ativado",
        Some("0") => "Desativado",
        _ => "Não informado",
    };
    (state, attribute(xml, "WinreLocation", "path").unwrap_or("").to_string())
}

fn recovery() -> Vec<Line> {
    const NAME: &str = "Ambiente de recuperação (WinRE)";
    let path = format!("{}\\System32\\Recovery\\ReAgent.xml", super::windows_folder());
    let raw = std::fs::read(&*crate::compat::native(&path));
    let Ok(raw) = raw else { return vec![line(NAME, "Não informado", "o Windows não deixou ler o arquivo que diz")] };
    // Gravado em UTF-8 ou, por ferramentas antigas, em UTF-16.
    let xml = if raw.starts_with(&[0xFF, 0xFE]) { String::from_utf16_lossy(&raw[2..].chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<_>>()) } else { String::from_utf8_lossy(&raw).into_owned() };
    let (state, place) = agent(&xml);
    let about = if state == "Desativado" { "sem ele, consertar um Windows que não parte pede um pendrive de instalação" } else { "onde o Windows abre quando não consegue partir" };
    vec![line(NAME, state, about).at(path).alert(state == "Desativado"), line("Pasta dele", place, "na partição de recuperação, ou nesta")]
}

// --- Idiomas -------------------------------------------------------------------------------

fn locale_name(language: u16) -> String {
    let mut name = [0u16; 85];
    let length = unsafe { LCIDToLocaleName(language as u32, Some(&mut name), 0) };
    String::from_utf16_lossy(name.get(..(length as usize).saturating_sub(1)).unwrap_or_default())
}

/// O nome de um idioma, no idioma do Windows; o código dele (pt-BR) se o Windows não o sabe.
pub fn language_name(language: u16) -> String {
    let code = locale_name(language);
    let name = shown_name(&code);
    if name.is_empty() { code } else { name }
}

fn shown_name(code: &str) -> String {
    let (mut shown, wide) = ([0u16; 128], wide(code));
    let length = unsafe { GetLocaleInfoEx(PCWSTR(wide.as_ptr()), LOCALE_SLOCALIZEDDISPLAYNAME, Some(&mut shown)) };
    String::from_utf16_lossy(shown.get(..(length as usize).saturating_sub(1)).unwrap_or_default())
}

unsafe extern "system" fn language(name: PCWSTR, out: isize) -> BOOL {
    // SAFETY: `out` é o vetor de `languages`; o nome, o Windows garante.
    unsafe { (*(out as *mut Vec<String>)).push(name.to_string().unwrap_or_default()) };
    true.into()
}

/// Os idiomas em que este Windows sabe mostrar as janelas dele.
fn languages() -> Vec<Line> {
    let mut found: Vec<String> = Vec::new();
    if unsafe { EnumUILanguagesW(Some(language), MUI_LANGUAGE_NAME, &mut found as *mut Vec<String> as isize) }.is_err() {
        return Vec::new();
    }
    found.sort_by_key(|name| name.to_lowercase());
    let (own, first) = unsafe { (locale_name(GetUserDefaultUILanguage()), locale_name(GetSystemDefaultUILanguage())) };
    // Com o programa elevado por outra conta, o "em uso" seria o dela.
    let own = if crate::elevate::owner().is_some() { String::new() } else { own };
    let lines = found.into_iter().map(|name| {
        let label = shown_name(&name);
        let marks = [(name.eq_ignore_ascii_case(&own), "em uso"), (name.eq_ignore_ascii_case(&first), "o que veio com o Windows")];
        let detail = joined(marks.into_iter().filter(|(on, _)| *on).map(|(_, text)| text.to_string()));
        line(if label.is_empty() { name.clone() } else { label }, name, detail)
    });
    lines.collect()
}

// --- Conta de trabalho e diagnóstico -------------------------------------------------------

pub fn cloud() -> Vec<Entry> {
    const NAME: &str = "Ligado a uma empresa ou escola (Entra)";
    let found = if crate::compat::real_windows() { crate::compat::cloud_account() } else { None };
    let lines = match found {
        None => vec![line(NAME, "Não informado", "só do Windows 10 1607 em diante")],
        Some(None) => vec![line(NAME, "Não", "o domínio de uma rede local está na página Rede")],
        Some(Some(account)) => vec![
            line(
                NAME,
                match account.kind {
                    1 => "Sim, o computador",
                    2 => "Sim, só a conta",
                    _ => "Não informado",
                },
                "",
            ),
            line("Empresa ou escola", account.tenant, account.domain),
            line("Quem fez a ligação", account.email, ""),
            line("Conta em uso", account.user, ""),
            line("Identificador do computador", account.device, ""),
            line("Administrado de longe por", account.manager, "quem manda nos ajustes deste computador"),
        ],
    };
    under(CLOUD, lines)
}

/// `AllowTelemetry`: o que o Windows manda à Microsoft.
fn telemetry(level: Option<u32>) -> &'static str {
    match level {
        Some(0) => "Nada (só nas edições de empresa)",
        Some(1) => "Só os obrigatórios",
        Some(2) => "Os obrigatórios e mais alguns",
        Some(3) => "Os obrigatórios e os opcionais",
        Some(_) => "Não informado",
        None => "O padrão deste Windows",
    }
}

fn diagnostics() -> Vec<Line> {
    if crate::compat::version() < (10, 0) {
        return vec![line("Dados de diagnóstico enviados", "Não informado", "só do Windows 10 em diante")];
    }
    let policy = number(r"SOFTWARE\Policies\Microsoft\Windows\DataCollection", "AllowTelemetry");
    let own = number(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\DataCollection", "AllowTelemetry");
    let service = match number(r"SYSTEM\CurrentControlSet\Services\DiagTrack", "Start") {
        Some(2) => "Automático",
        Some(3) => "Manual (inicia quando preciso)",
        Some(4) => "Desativado",
        None => "Ausente",
        _ => "Não informado",
    };
    vec![
        line("Dados de diagnóstico enviados", telemetry(policy.or(own)), if policy.is_some() { "por política da empresa ou de um programa" } else { "" }),
        line("Serviço que os envia (DiagTrack)", service, if service == "Desativado" { "sem ele, nada é enviado" } else { "" }),
    ]
}

// --- Lixeira -------------------------------------------------------------------------------

/// A ficha que a Lixeira guarda de cada coisa apagada (`$I…`): a versão (1 ou 2) e o tamanho.
fn thrown(sheet: &[u8]) -> Option<u64> {
    let word = |at: usize| Some(u64::from_le_bytes(sheet.get(at..at + 8)?.try_into().ok()?));
    matches!(word(0)?, 1 | 2).then(|| word(8))?.filter(|size| *size < 1 << 50)
}

/// Quantas coisas e quantos bytes há na Lixeira de uma unidade.
fn bin(root: &str) -> Option<(u64, u64)> {
    let Some(sid) = crate::elevate::owner() else {
        let path = wide(root);
        let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        unsafe { SHQueryRecycleBinW(PCWSTR(path.as_ptr()), &mut info) }.ok()?;
        return Some((info.i64NumItems.max(0) as u64, info.i64Size.max(0) as u64));
    };
    // O Windows responderia pela conta que elevou o programa: a de quem usa se lê na pasta.
    let mut sum = (0, 0);
    for one in std::fs::read_dir(format!("{root}$Recycle.Bin\\{sid}")).ok()?.flatten() {
        if one.file_name().to_string_lossy().starts_with("$I")
            && let Some(size) = std::fs::read(one.path()).ok().and_then(|sheet| thrown(&sheet))
        {
            sum = (sum.0 + 1, sum.1 + size);
        }
    }
    Some(sum)
}

/// O disco desta unidade parou para poupar energia? Pergunta-se ao Windows, sem tocar no disco.
fn resting(letter: char) -> bool {
    let number = |handle: Handle| handle.ask(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], 12).filter(|data| data.len() >= 8).map(|data| u32_at(&data, 4));
    let Some(number) = Handle::open(&format!("\\\\.\\{letter}:"), 0).and_then(number) else { return false };
    Handle::open(&format!("\\\\.\\PhysicalDrive{number}"), 0).is_some_and(|disk| disk.resting())
}

pub fn bins() -> Vec<Entry> {
    let mask = unsafe { GetLogicalDrives() };
    let mut lines = Vec::new();
    for letter in (0..26u8).filter(|letter| mask & (1 << letter) != 0).map(|letter| (b'A' + letter) as char) {
        let root = format!("{letter}:\\");
        let path = wide(&root);
        // As de rede, as removíveis e os CDs não têm Lixeira.
        if unsafe { GetDriveTypeW(PCWSTR(path.as_ptr())) } != 3 {
            continue;
        }
        let name = format!("Lixeira da unidade {letter}:");
        if resting(letter) {
            lines.push(line(name, "Não informado", "o disco está em repouso, e não é acordado para isto"));
            continue;
        }
        lines.push(match bin(&root) {
            None => line(name, "Não informado", ""),
            Some((0, _)) => line(name, "Vazia", ""),
            Some((items, size)) => line(name, bytes(size as f64), format!("{} itens", thousands(items))),
        });
    }
    under(BIN, lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_versao_que_deu_lugar() {
        assert_eq!(replaced("Source OS (Updated on 5/12/2025 14:23:11)"), Some("12/05/2025 14:23:11".to_string()));
        assert_eq!((replaced("Source OS (Updated on ontem)"), replaced("Outra"), replaced("Source OS (Updated on 25/12/2025 1:2:3)")), (None, None, None));
    }

    #[test]
    fn o_ambiente_de_recuperacao() {
        let xml = r#"<?xml version='1.0'?><WindowsRE version="2.0"><WinreLocation path="\Recovery\WindowsRE" id="0" offset="5"/><InstallState state="1"/><OsInstallAvailable state="0"/></WindowsRE>"#;
        assert_eq!(agent(xml), ("Ativado", r"\Recovery\WindowsRE".to_string()));
        assert_eq!((agent("<InstallState state=\"0\"/>").0, agent("<InstallState state=\"7\"/>").0, agent("").0), ("Desativado", "Não informado", "Não informado"));
    }

    #[test]
    fn a_ficha_da_lixeira() {
        let sheet = |version: u64, size: u64| [version.to_le_bytes(), size.to_le_bytes(), [0; 8]].concat();
        assert_eq!((thrown(&sheet(2, 4096)), thrown(&sheet(1, 7)), thrown(&sheet(9, 7)), thrown(&[2, 0])), (Some(4096), Some(7), None, None));
        assert_eq!((telemetry(Some(1)), telemetry(None)), ("Só os obrigatórios", "O padrão deste Windows"));
    }
}
