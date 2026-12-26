//! O Windows Update: como está configurado, quando funcionou por último, o que espera um
//! reinício e o histórico de instalações. Nada aqui procura atualizações na Internet.

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::UpdateAgent::{AutomaticUpdates, IAutomaticUpdates, IAutomaticUpdates2, IUpdate2, IUpdateSession, UpdateSession};
use windows::Win32::System::Variant::{VARIANT, VT_DATE};
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::core::{BSTR, Interface};

use super::{AWAITING, INSTALLED, RESTART, UPDATE};
use crate::facts::{Entry, Line, iso_time, joined, line, local, number, text, under, when};
use crate::sections::reg_list;

const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
const SETTINGS: &str = r"SOFTWARE\Microsoft\WindowsUpdate\UX\Settings";

/// Uma data do COM: dias desde 30/12/1899, aqui sempre em UTC.
fn date(days: f64) -> i64 {
    // Antes de 1990, a data quer dizer "nunca".
    if (32_874.0..100_000.0).contains(&days) { crate::facts::filetime(1899, 12, 30, 0, 0, 0) + (days * 864e9) as i64 } else { 0 }
}

fn variant_date(value: windows::core::Result<VARIANT>) -> i64 {
    // SAFETY: o campo só é lido com o tipo de data.
    value.ok().filter(|value| value.vt() == VT_DATE).map_or(0, |value| date(unsafe { value.Anonymous.Anonymous.Anonymous.date }))
}

fn start(service: &str) -> Option<u32> {
    number(&format!(r"SYSTEM\CurrentControlSet\Services\{service}"), "Start")
}

fn service(label: &str, name: &str) -> Line {
    let value = match start(name) {
        Some(2) => "Automático",
        Some(3) => "Manual (inicia quando preciso)",
        Some(4) => "Desativado",
        // O orquestrador só existe do Windows 10 em diante.
        None => return line(label, "", ""),
        _ => "Não informado",
    };
    line(label, value, "").alert(value == "Desativado")
}

/// O que acontece com uma atualização nova, na ordem em que o Windows decide.
fn automatic(stopped: bool, forbidden: bool, policy: Option<u32>, own: Option<u32>, modern: bool) -> (&'static str, &'static str) {
    const COMPANY: &str = "por política da empresa ou de um programa";
    let told = |option: u32| match option {
        1 => "Desativadas",
        2 => "Só avisa",
        3 => "Baixa e avisa",
        4 => "Baixa e instala",
        5 => "Cada administrador escolhe",
        7 => "Baixa, instala e avisa antes de reiniciar",
        _ => "",
    };
    match (policy, own) {
        _ if stopped => ("Desativadas", "o serviço do Windows Update está desativado"),
        _ if forbidden => ("Desativadas por política", ""),
        (Some(option), _) if !told(option).is_empty() => (told(option), COMPANY),
        // Do Windows 10 em diante o valor antigo não vale mais: sem política, ele instala.
        _ if modern => ("Baixa e instala", ""),
        (_, Some(option)) if !told(option).is_empty() => (told(option), ""),
        _ => ("Não informado", ""),
    }
}

pub fn state() -> Vec<Entry> {
    let au = format!("{POLICY}\\AU");
    let modern = crate::compat::version() >= (10, 0);
    let old = r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update";
    let (value, detail) = automatic(start("wuauserv") == Some(4), number(&au, "NoAutoUpdate") == Some(1), number(&au, "AUOptions"), number(old, "AUOptions"), modern);
    let mut out = vec![line("Atualizações automáticas", value, detail).alert(value.starts_with("Desativadas"))];
    let paused = iso_time(&text(SETTINGS, "PauseUpdatesExpiryTime"));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_nanos() as i64 / 100 + 116_444_736_000_000_000);
    if modern {
        let paused = if paused > now { format!("Até {}", when(paused)) } else { "Não".to_string() };
        out.push(line("Em pausa", paused, ""));
        if let (Some(from), Some(to)) = (number(SETTINGS, "ActiveHoursStart"), number(SETTINGS, "ActiveHoursEnd")) {
            out.push(line("Horário ativo", format!("Das {from} h às {to} h"), "nele o Windows não reinicia sozinho"));
        }
    }
    // Uma chamada local: não sai procurando nada.
    // SAFETY: COM já iniciado nesta thread; os objetos se soltam sozinhos.
    let results = unsafe { CoCreateInstance::<_, IAutomaticUpdates>(&AutomaticUpdates, None, CLSCTX_INPROC_SERVER).and_then(|updates| updates.cast::<IAutomaticUpdates2>()).and_then(|updates| updates.Results()) };
    if let Ok(results) = results {
        let told = |time: i64| if time > 0 { when(time) } else { "Nunca".to_string() };
        let (searched, installed) = unsafe { (variant_date(results.LastSearchSuccessDate()), variant_date(results.LastInstallationSuccessDate())) };
        // Trinta dias sem procurar é tempo demais.
        out.push(line("Última procura que deu certo", told(searched), "").alert(searched > 0 && now - searched > 30 * 864_000_000_000));
        out.push(line("Última instalação que deu certo", told(installed), ""));
    }
    let server = if number(&au, "UseWUServer") == Some(1) { text(POLICY, "WUServer") } else { String::new() };
    out.push(line("Servidor de atualizações da empresa", server, ""));
    if number(POLICY, "TargetReleaseVersion") == Some(1) {
        out.push(line("Versão do Windows fixada", text(POLICY, "TargetReleaseVersionInfo"), "não passa dela, por política"));
    }
    if modern {
        out.extend(delays());
    }
    out.push(service("Serviço Windows Update (wuauserv)", "wuauserv"));
    out.push(service("Serviço Orquestrador de Atualizações (UsoSvc)", "UsoSvc"));
    let mut out = under(UPDATE, out);
    out.extend(under(RESTART, restart()));
    out
}

/// Por quanto tempo se seguram as atualizações; a política vale sobre a escolha da pessoa.
fn held(policy: Option<u32>, own: Option<u32>) -> (String, &'static str) {
    let (days, by) = if policy.is_some() { (policy, "por política da empresa ou de um programa") } else { (own, "") };
    // O Windows aceita até um ano.
    match days.filter(|days| *days <= 365) {
        Some(0) | None => ("Sem adiar".to_string(), by),
        Some(1) => ("1 dia".to_string(), by),
        Some(days) => (format!("{days} dias"), by),
    }
}

/// Os ajustes que mudam o que chega e quando (Windows 10 em diante).
fn delays() -> Vec<Line> {
    let days = |name: &str| held(number(POLICY, name), number(SETTINGS, name));
    let (versions, by) = days("DeferFeatureUpdatesPeriodInDays");
    let (monthly, from) = days("DeferQualityUpdatesPeriodInDays");
    let mut out = vec![line("Versões novas do Windows adiadas", versions, by), line("Atualizações mensais adiadas", monthly, from)];
    let without = number(POLICY, "ExcludeWUDriversInQualityUpdate").or_else(|| number(SETTINGS, "ExcludeWUDriversInQualityUpdate")) == Some(1);
    out.push(line("Drivers pelo Windows Update", if without { "Não" } else { "Sim" }, if without { "por política da empresa ou de um programa" } else { "" }));
    // Só existe do Windows 11 22H2 em diante: sem o valor, o botão está desligado.
    let build = text(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber").parse::<u32>().unwrap_or(0);
    if build >= 22_621 {
        out.push(line("Receber as novidades assim que saírem", crate::facts::yes_no(number(SETTINGS, "IsContinuousInnovationOptedIn") == Some(1)), ""));
    }
    out
}

/// As que faltam instalar, pelo que o Windows já sabe: a procura não sai do computador.
pub fn waiting() -> Vec<Entry> {
    const NAME: &str = "Atualizações à espera";
    let ask = || -> windows::core::Result<Vec<Line>> {
        // SAFETY: COM já iniciado nesta thread; os objetos se soltam sozinhos.
        unsafe {
            let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)?;
            let searcher = session.CreateUpdateSearcher()?;
            searcher.SetOnline(false.into())?;
            let list = searcher.Search(&BSTR::from("IsInstalled=0"))?.Updates()?;
            let mut out = Vec::new();
            for index in 0..list.Count()?.min(200) {
                let Ok(update) = list.get_Item(index) else { continue };
                let is = |answer: windows::core::Result<VARIANT_BOOL>| answer.is_ok_and(|answer| answer.as_bool());
                let value = match () {
                    () if is(update.IsHidden()) => "Escondida",
                    () if is(update.IsDownloaded()) => "Baixada, falta instalar",
                    () => "Falta baixar",
                };
                let driver = update.Type().is_ok_and(|kind| kind.0 == 2);
                // DECIMAL: só o valor inteiro interessa.
                let size = update.MaxDownloadSize().map_or(0, |size| size.Anonymous2.Lo64);
                let size = if size > 0 { format!("até {}", crate::perf::bytes(size as f64)) } else { String::new() };
                let severity = update.MsrcSeverity().map_or("", |grade| graded(&String::from_utf16_lossy(&grade)));
                let restart = update.cast::<IUpdate2>().is_ok_and(|update| is(update.RebootRequired()));
                let detail = joined([severity.to_string(), if driver { "driver".to_string() } else { String::new() }, size, if restart { "pede para reiniciar".to_string() } else { String::new() }]);
                out.push(line(update.Title().map_or(String::new(), |title| String::from_utf16_lossy(&title)), value, detail).alert(severity == "crítica"));
            }
            if out.is_empty() {
                out.push(line(NAME, "Nenhuma", "pela última procura que o Windows fez"));
            }
            Ok(out)
        }
    };
    under(AWAITING, ask().unwrap_or_else(|error| vec![line(NAME, "Não foi possível consultar", error.message())]))
}

/// A gravidade que a Microsoft dá: vem sempre em inglês.
fn graded(severity: &str) -> &'static str {
    match severity {
        "Critical" => "crítica",
        "Important" => "importante",
        "Moderate" => "moderada",
        "Low" => "leve",
        _ => "",
    }
}

/// As trocas de arquivo que esperam a próxima partida: pares de origem e destino, e o
/// destino vazio quer dizer apagar.
fn renames(list: &[String]) -> Vec<(String, String)> {
    let clean = |path: &str| path.trim_start_matches('!').trim_start_matches("*1").trim_start_matches(r"\??\").to_string();
    list.chunks(2).filter(|pair| !pair[0].is_empty()).map(|pair| (clean(&pair[0]), pair.get(1).map_or(String::new(), |to| clean(to)))).collect()
}

/// Um REG_MULTI_SZ com os vazios no lugar: eles contam, porque a lista vem em pares.
fn pairs(data: &[u8]) -> Vec<String> {
    let units: Vec<u16> = data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    let mut out: Vec<String> = units.split(|unit| *unit == 0).map(String::from_utf16_lossy).collect();
    // O fim da lista: o zero do último texto e o dela mesma.
    while out.len() > 1 && out.last().is_some_and(String::is_empty) && out.len() % 2 == 1 {
        out.pop();
    }
    out
}

/// O que será trocado ou apagado na próxima partida: de onde e para onde ("" = apagar).
pub fn pending() -> Vec<(String, String)> {
    let session = r"SYSTEM\CurrentControlSet\Control\Session Manager";
    let raw = local(session).and_then(|key| key.values().into_iter().find(|(name, ..)| name.eq_ignore_ascii_case("PendingFileRenameOperations")));
    raw.map_or(Vec::new(), |(_, kind, data)| if kind == 7 { renames(&pairs(&data)) } else { renames(&reg_list(kind, &data)) })
}

fn restart() -> Vec<Line> {
    let windows = r"SOFTWARE\Microsoft\Windows\CurrentVersion";
    let mut reasons = Vec::new();
    for (key, why) in [(r"WindowsUpdate\Auto Update\RebootRequired", "Windows Update"), (r"Component Based Servicing\RebootPending", "Componentes do Windows")] {
        if local(&format!("{windows}\\{key}")).is_some() {
            reasons.push(why);
        }
    }
    let files = pending();
    let mut out = vec![line("Reinício pendente", if reasons.is_empty() { "Não" } else { "Sim" }, reasons.join(" · ")).alert(!reasons.is_empty())];
    // Um arquivo temporário para apagar não pede reinício: só fica dito.
    let count = files.len();
    if count > 0 {
        out.push(line("Arquivos a trocar na próxima partida", count, ""));
    }
    out.extend(files.into_iter().take(200).map(|(from, to)| {
        let name = from.rsplit('\\').next().unwrap_or(&from).to_string();
        if to.is_empty() { line(name, "Apagar", from.clone()).at(from) } else { line(name, "Trocar", joined([to, format!("por {from}")])).at(from) }
    }));
    out
}

pub fn history() -> Vec<Entry> {
    let ask = || -> windows::core::Result<Vec<Line>> {
        // SAFETY: a leitura é do histórico gravado neste computador.
        unsafe {
            let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)?;
            let searcher = session.CreateUpdateSearcher()?;
            let total = searcher.GetTotalHistoryCount()?;
            if total <= 0 {
                return Ok(vec![line("Atualizações", "Nenhuma", "no histórico que o Windows guarda")]);
            }
            let list = searcher.QueryHistory(0, total.min(200))?;
            let mut out = Vec::new();
            for index in 0..list.Count()? {
                let Ok(entry) = list.get_Item(index) else { continue };
                let removed = entry.Operation().is_ok_and(|operation| operation.0 == 2);
                let code = entry.HResult().unwrap_or(0) as u32;
                let (value, bad) = result(entry.ResultCode().map_or(0, |result| result.0), removed);
                let error = if bad && code != 0 { format!("erro 0x{code:08X}: {}", windows::core::HRESULT(code as i32).message().trim()).trim_end_matches([':', ' ']).to_string() } else { String::new() };
                out.push(line(entry.Title().map_or(String::new(), |title| String::from_utf16_lossy(&title)), value, joined([when(date(entry.Date().unwrap_or(0.0))), error])).alert(bad));
            }
            Ok(out)
        }
    };
    under(INSTALLED, ask().unwrap_or_else(|error| vec![line("Atualizações", "Não foi possível consultar", error.message())]))
}

/// `OperationResultCode`, e se é uma falha.
fn result(code: i32, removed: bool) -> (&'static str, bool) {
    match (code, removed) {
        (0, _) => ("Não começou", false),
        (1, _) => ("Em andamento", false),
        (2, false) => ("Instalada", false),
        (2, true) => ("Removida", false),
        (3, false) => ("Instalada, com erros", true),
        (3, true) => ("Removida, com erros", true),
        (4, _) => ("Falhou", true),
        (5, _) => ("Cancelada", false),
        _ => ("Não informado", false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atualizacoes_automaticas() {
        assert_eq!(automatic(true, false, Some(4), None, true).0, "Desativadas");
        assert_eq!(automatic(false, true, Some(4), None, true).0, "Desativadas por política");
        assert_eq!(automatic(false, false, Some(2), Some(4), false), ("Só avisa", "por política da empresa ou de um programa"));
        assert_eq!((automatic(false, false, None, Some(1), false).0, automatic(false, false, None, Some(1), true).0), ("Desativadas", "Baixa e instala"));
        assert_eq!(automatic(false, false, None, None, false).0, "Não informado");
    }

    #[test]
    fn o_que_espera_o_reinicio() {
        let raw: Vec<u8> = "\\??\\C:\\a.tmp\0\0\\??\\C:\\novo.dll\0!\\??\\C:\\velho.dll\0\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let list = pairs(&raw);
        assert_eq!(renames(&list), [("C:\\a.tmp".to_string(), String::new()), ("C:\\novo.dll".to_string(), "C:\\velho.dll".to_string())]);
        // Uma só, para apagar: o fim da lista se confunde com o destino vazio.
        let raw: Vec<u8> = "\\??\\C:\\a.tmp\0\0\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(renames(&pairs(&raw)), [("C:\\a.tmp".to_string(), String::new())]);
        assert!(renames(&pairs(&[0, 0])).is_empty());
    }

    #[test]
    fn quanto_se_adia() {
        const COMPANY: &str = "por política da empresa ou de um programa";
        assert_eq!((held(Some(30), Some(5)), held(None, Some(1))), (("30 dias".into(), COMPANY), ("1 dia".into(), "")));
        assert_eq!((held(None, None).0, held(None, Some(0xFFFF_FFFF)).0), ("Sem adiar".to_string(), "Sem adiar".to_string()));
        assert_eq!((graded("Critical"), graded("")), ("crítica", ""));
    }

    #[test]
    fn datas_do_historico() {
        assert_eq!(date(46_380.5), crate::facts::filetime(2026, 12, 24, 12, 0, 0));
        assert_eq!((date(0.0), date(2.0)), (0, 0));
        assert_eq!((result(4, false), result(2, true).0), (("Falhou", true), "Removida"));
    }
}
