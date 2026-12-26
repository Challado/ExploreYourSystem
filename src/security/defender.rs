//! O antivírus do Windows, pelo que ele mesmo responde (Windows 8.1 em diante): sem
//! resposta, a página diz que não sabe em vez de supor que está ligado.

use super::{ATTACK, BARRED, EXCLUSIONS, PROTECTION, SCANS, THREATS};
use crate::facts::{Entry, Line, cim_time, field, joined, line, number, text, under, when};
use crate::wmi;

const SPACE: &str = r"root\Microsoft\Windows\Defender";
const KEY: &str = r"SOFTWARE\Microsoft\Windows Defender";
const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows Defender";

type Object = Vec<(String, String)>;

fn on(value: &str) -> &'static str {
    match value {
        "Sim" => "Ativado",
        "Não" => "Desativado",
        _ => "",
    }
}

fn mode(value: &str) -> &str {
    match value {
        "Normal" => "Ativo",
        "Passive Mode" | "Passive" => "Modo passivo",
        "SxS Passive Mode" => "Modo passivo, com verificações periódicas",
        "EDR Block Mode" => "Modo passivo, bloqueando o que passar",
        other if other.starts_with("Not") => "Parado",
        other => other,
    }
}

pub fn all() -> Vec<Entry> {
    let mut out = Vec::new();
    let one = |class: &str| wmi::query(SPACE, &format!("SELECT * FROM {class}"), 1).ok().and_then(|found| found.into_iter().next());
    let status: Option<Object> = one("MSFT_MpComputerStatus");
    let prefer: Option<Object> = one("MSFT_MpPreference");
    match &status {
        Some(status) => {
            out.extend(under(PROTECTION, protection(status)));
            out.extend(under(SCANS, scans(status, prefer.as_ref())));
        }
        None => out.extend(under(PROTECTION, silent())),
    }
    out.extend(under(PROTECTION, [tamper(status.as_ref()), smartscreen()]));
    if let Some(prefer) = &prefer {
        out.extend(under(PROTECTION, extras(prefer)));
        out.extend(under(EXCLUSIONS, exclusions(prefer)));
        out.extend(under(ATTACK, attack(prefer)));
    }
    if status.is_some() {
        out.extend(under(THREATS, threats()));
    }
    out
}

/// Sem resposta: desligado de propósito, ou ninguém sabe.
fn silent() -> Vec<Line> {
    let policy = number(POLICY, "DisableAntiSpyware") == Some(1);
    let service = number(r"SYSTEM\CurrentControlSet\Services\WinDefend", "Start");
    let (value, detail) = match service {
        _ if policy => ("Desativado", "por política da empresa ou de um programa"),
        Some(4) => ("Desativado", "o serviço dele está desativado"),
        None => ("Ausente", "este Windows está sem ele"),
        _ => ("Não informado", "o serviço dele não respondeu; outro antivírus pode estar no comando"),
    };
    vec![line("Proteção em tempo real", value, detail)]
}

fn protection(status: &Object) -> Vec<Line> {
    let get = |name: &str| field(status, name);
    let running = mode(get("AMRunningMode"));
    // Com outro antivírus no comando, desligado é o normal.
    let passive = running.starts_with("Modo passivo");
    let guard = |label: &str, name: &str, detail: &str| line(label, on(get(name)), detail).alert(get(name) == "Não" && !passive);
    vec![
        line("Modo", running, if passive { "outro antivírus está no comando" } else { "" }),
        guard("Proteção em tempo real", "RealTimeProtectionEnabled", "verifica cada arquivo ao ser aberto"),
        guard("Antivírus", "AntivirusEnabled", ""),
        guard("Vigia do comportamento", "BehaviorMonitorEnabled", "procura programas que agem como vírus"),
        guard("Arquivos baixados e anexos", "IoavProtectionEnabled", ""),
        guard("Ataques pela rede", "NISEnabled", ""),
        line("Versão do antivírus", get("AMProductVersion"), ""),
        line("Versão do motor", get("AMEngineVersion"), ""),
    ]
}

fn tamper(status: Option<&Object>) -> Line {
    const NAME: &str = "Proteção contra adulteração";
    let told = status.map_or("", |status| on(field(status, "IsTamperProtected")));
    let value = if !told.is_empty() {
        told
    } else {
        // Antes do Windows 10 1903 a classe não a traz: 5 é ligada, 4 e 0, desligada.
        match number(&format!("{KEY}\\Features"), "TamperProtection") {
            Some(5 | 1) => "Ativado",
            Some(0 | 4) => "Desativado",
            _ => "Não informado",
        }
    };
    line(NAME, value, "impede que outro programa desligue o antivírus")
}

fn smartscreen() -> Line {
    const NAME: &str = "SmartScreen para aplicativos";
    let policy = r"SOFTWARE\Policies\Microsoft\Windows\System";
    match number(policy, "EnableSmartScreen") {
        Some(0) => return line(NAME, "Desativado", "por política da empresa ou de um programa").alert(true),
        Some(_) => return line(NAME, if text(policy, "ShellSmartScreenLevel").eq_ignore_ascii_case("block") { "Ativado (bloquear)" } else { "Ativado (avisar)" }, "por política da empresa ou de um programa"),
        None => {}
    }
    let own = text(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer", "SmartScreenEnabled").to_lowercase();
    let value = match own.as_str() {
        "off" => "Desativado",
        "" if crate::compat::version() < (6, 2) => "Só do Windows 8 em diante",
        "" => "Padrão do Windows (avisar)",
        "requireadmin" => "Ativado (exige administrador)",
        "block" => "Ativado (bloquear)",
        _ => "Ativado (avisar)",
    };
    line(NAME, value, "").alert(own == "off")
}

/// Uma data de atualização ou de verificação: antes de 1990, o Windows quer dizer nunca.
fn moment(value: &str) -> String {
    let at = cim_time(value);
    if at < crate::facts::filetime(1990, 1, 1, 0, 0, 0) { "Nunca".to_string() } else { when(at) }
}

fn scans(status: &Object, prefer: Option<&Object>) -> Vec<Line> {
    let get = |name: &str| field(status, name);
    let age = get("AntivirusSignatureAge").parse::<u32>().ok().filter(|days| *days < 65_535);
    let old = age.is_some_and(|days| days > 7);
    let took = |start: &str, end: &str| {
        let (start, end) = (cim_time(get(start)), cim_time(get(end)));
        if start > 0 && end > start { format!("levou {}", crate::facts::lasted(((end - start) / 10_000) as u64)) } else { String::new() }
    };
    let mut out = vec![
        line("Definições de vírus", get("AntivirusSignatureVersion"), age.map_or(String::new(), |days| match days {
            0 => "de hoje".to_string(),
            1 => "de ontem".to_string(),
            n => format!("de {n} dias atrás"),
        }))
        .alert(old),
        line("Definições atualizadas em", moment(get("AntivirusSignatureLastUpdated")), ""),
        line("Definições de ataques pela rede", get("NISSignatureVersion"), ""),
        line("Última verificação rápida", moment(get("QuickScanEndTime")), took("QuickScanStartTime", "QuickScanEndTime")),
        line("Última verificação completa", moment(get("FullScanEndTime")), took("FullScanStartTime", "FullScanEndTime")),
    ];
    if let Some(prefer) = prefer {
        out.push(line("Verificação agendada", schedule(field(prefer, "ScanScheduleDay")), ""));
        let limit = field(prefer, "ScanAvgCPULoadFactor").parse::<u32>().ok().filter(|limit| (1..=100).contains(limit));
        out.push(line("Limite do processador na verificação", limit.map_or(String::new(), |limit| format!("{limit}%")), ""));
        let hours = field(prefer, "SignatureUpdateInterval").parse::<u32>().ok().filter(|hours| (1..=24).contains(hours));
        out.push(line("Procura definições novas", hours.map_or(String::new(), |hours| format!("A cada {hours} h")), ""));
    }
    out
}

fn schedule(day: &str) -> &'static str {
    match day {
        "0" => "Todos os dias",
        "1" => "Aos domingos",
        "2" => "Às segundas-feiras",
        "3" => "Às terças-feiras",
        "4" => "Às quartas-feiras",
        "5" => "Às quintas-feiras",
        "6" => "Às sextas-feiras",
        "7" => "Aos sábados",
        "8" => "Nunca",
        _ => "",
    }
}

/// Desligado, ligado ou só anotando, comum a várias proteções.
fn level(value: &str) -> &'static str {
    match value {
        "0" => "Desativado",
        "1" => "Ativado",
        "2" => "Só anota, sem bloquear",
        // Das pastas protegidas: só o que escreve direto nos setores do disco.
        "3" => "Só bloqueia quem escreve direto no disco",
        "4" => "Só anota quem escreve direto no disco",
        "6" => "Avisa e deixa passar",
        _ => "",
    }
}

fn extras(prefer: &Object) -> Vec<Line> {
    let get = |name: &str| field(prefer, name);
    let cloud = match get("MAPSReporting") {
        "0" => "Desativado",
        "1" | "2" => "Ativado",
        _ => "",
    };
    let samples = match get("SubmitSamplesConsent") {
        "0" => "Pergunta sempre",
        "1" => "Só os que não têm dados pessoais",
        "2" => "Nunca",
        "3" => "Todos, sem perguntar",
        _ => "",
    };
    vec![
        line("Consulta à nuvem", cloud, "os suspeitos são conferidos nos servidores da Microsoft"),
        line("Envio de arquivos suspeitos", samples, ""),
        line("Programas indesejados", level(get("PUAProtection")), "os que vêm de carona em outros"),
        line("Pastas protegidas contra sequestro", level(get("EnableControlledFolderAccess")), "só programas de confiança mexem nos seus documentos"),
        line("Bloqueio de sites perigosos", level(get("EnableNetworkProtection")), "em todos os programas"),
    ]
}

/// As listas do WMI chegam juntas por ", ", e uma vírgula pode ser de um caminho: só se
/// separa onde começa outro.
fn paths(list: &str) -> Vec<String> {
    let starts = |rest: &str| {
        let bytes = rest.as_bytes();
        rest.starts_with(['%', '\\', '*', '…']) || (bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    };
    let mut out: Vec<String> = Vec::new();
    for part in list.split(", ").filter(|part| !part.is_empty()) {
        match out.last_mut() {
            Some(last) if !starts(part) => *last = format!("{last}, {part}"),
            _ => out.push(part.to_string()),
        }
    }
    out
}

fn exclusions(prefer: &Object) -> Vec<Line> {
    let get = |name: &str| field(prefer, name);
    // Sem licença para ver, o Windows põe uma frase no lugar da lista.
    let hidden = |list: &str| list.starts_with("N/A");
    let mut out = Vec::new();
    for (label, name) in [("Pasta ou arquivo", "ExclusionPath"), ("Programa", "ExclusionProcess")] {
        if !hidden(get(name)) {
            let names = if name == "ExclusionPath" { paths(get(name)) } else { get(name).split(", ").filter(|part| !part.is_empty()).map(String::from).collect() };
            out.extend(names.into_iter().map(|path| line(label, path.clone(), "").at(if path.contains('\\') { path } else { String::new() })));
        }
    }
    for (label, name) in [("Tipo de arquivo", "ExclusionExtension"), ("Endereço", "ExclusionIpAddress")] {
        if !hidden(get(name)) {
            out.extend(get(name).split(", ").filter(|part| !part.is_empty()).map(|one| line(label, one, "")));
        }
    }
    if ["ExclusionPath", "ExclusionProcess", "ExclusionExtension"].iter().any(|name| hidden(get(name))) {
        out.push(line("Fora da verificação", "Não informado", "só um administrador vê esta lista"));
    } else if out.is_empty() {
        out.push(line("Fora da verificação", "Nada", "tudo é verificado"));
    }
    out
}

/// As regras que barram os caminhos preferidos dos ataques.
const RULES: [(&str, &str); 19] = [
    ("56a863a9-875e-4185-98a7-b882c64b5ce5", "Drivers assinados com falhas conhecidas"),
    ("9e6c4e1f-7d60-472f-ba1a-a39ef669e4b2", "Roubo de senhas da memória do Windows"),
    ("e6db77e5-3df2-4cf1-b95a-636979351e5b", "Programas que se escondem no WMI"),
    ("7674ba52-37eb-4a4f-a9a1-f0f9a1619a2c", "Leitor de PDF que abre outros programas"),
    ("d4f940ab-401b-4efc-aadc-ad5f3c50688a", "Office que abre outros programas"),
    ("26190899-1602-49e8-8b27-eb1d0a1ce869", "Correio do Office que abre outros programas"),
    ("3b576869-a4ec-4529-8536-b80a7769e899", "Office que cria executáveis"),
    ("75668c1f-73b5-4cf0-bb93-3ecf5cb7cc84", "Office que mexe dentro de outros programas"),
    ("92e97fa1-2edf-4476-bdd6-9dd0b4dddc7b", "Macros do Office que chamam o Windows"),
    ("be9ba2d9-53ea-4cdc-84e5-9b1eeee46550", "Executáveis que chegam por correio"),
    ("01443614-cd74-433a-b99e-2ecdc07bfc25", "Executáveis novos ou que quase ninguém tem"),
    ("5beb7efe-fd9a-4556-801d-275e5ffc04cc", "Scripts embaralhados de propósito"),
    ("d3e037e1-3eb8-44c8-a917-57927947596d", "Scripts que abrem o que baixaram"),
    ("d1e49aac-8f56-4280-b9ba-993a6d77406c", "Programas abertos de longe, pelo WMI"),
    ("33ddedf1-c6e0-47cb-833e-de6133960387", "Reinício em modo de segurança"),
    ("b2b3f03d-6a65-4f7b-a9c7-1c7ef74a9ba4", "Programas de pendrive sem assinatura"),
    ("c0033c00-d16d-4114-a5a0-dc9b3a7d2ceb", "Cópias das ferramentas do Windows"),
    ("a8f5898e-1dc8-49a9-9878-85004b8a61e6", "Programas plantados em servidores de sites"),
    ("c1db55ab-c21a-4637-bb3f-a12568109d35", "Programas que agem como os de sequestro"),
];

fn attack(prefer: &Object) -> Vec<Line> {
    let list = |name: &str| field(prefer, name).split(", ").filter(|part| !part.is_empty()).map(String::from).collect::<Vec<_>>();
    let (ids, actions) = (list("AttackSurfaceReductionRules_Ids"), list("AttackSurfaceReductionRules_Actions"));
    if ids.is_empty() {
        return vec![line("Regras", "Nenhuma", "de fábrica o Windows não liga nenhuma")];
    }
    let lines = ids.iter().zip(&actions).map(|(id, action)| {
        let id = id.trim_matches(['{', '}']).to_lowercase();
        let name = RULES.iter().find(|(known, _)| *known == id).map_or(id.as_str(), |(_, name)| *name).to_string();
        line(name, if action == "1" { "Bloqueia" } else { level(action) }, id)
    });
    lines.collect()
}

/// Uma vez em que o antivírus barrou um programa por uma regra, ou só anotou que barraria.
pub struct Barred {
    pub time: i64,
    pub record: u64,
    pub blocks: bool,
    pub rule: String,
    /// O programa barrado e no que ele tentou mexer.
    pub process: String,
    pub target: String,
}

fn barred_of(event: &crate::eventlog::Event) -> Option<Barred> {
    let rule = match event.id {
        1121 | 1122 => {
            let id = event.get("ID").trim_matches(['{', '}']).to_lowercase();
            RULES.iter().find(|(known, _)| *known == id).map_or(if id.is_empty() { "Redução da superfície de ataque".to_string() } else { id.clone() }, |(_, name)| name.to_string())
        }
        1123 | 1124 => "Pastas protegidas contra sequestro".to_string(),
        1127 | 1128 => "Escrita direta no disco".to_string(),
        _ => return None,
    };
    Some(Barred { time: event.time, record: event.record, blocks: matches!(event.id, 1121 | 1123 | 1127), rule, process: event.get("Process Name").to_string(), target: event.get("Path").to_string() })
}

/// O que as regras e as pastas protegidas barraram nos últimos dias, do mais novo ao mais
/// antigo. `None`: o registro do antivírus não se deixa ler.
pub fn barred(days: u64, limit: usize) -> Option<Vec<Barred>> {
    let filter = crate::eventlog::filter(&[("Microsoft-Windows-Windows Defender", &[1121, 1122, 1123, 1124, 1127, 1128])], days);
    Some(crate::eventlog::query("Microsoft-Windows-Windows Defender/Operational", &filter, limit)?.iter().filter_map(barred_of).collect())
}

/// O mesmo programa barrado várias vezes no mesmo lugar é uma linha, com a conta.
fn told(list: Vec<Barred>) -> Vec<Line> {
    let mut found: Vec<(Barred, usize)> = Vec::new();
    for one in list {
        match found.iter_mut().find(|(known, _)| (known.blocks, &known.rule, &known.process, &known.target) == (one.blocks, &one.rule, &one.process, &one.target)) {
            Some((_, times)) => *times += 1,
            None => found.push((one, 1)),
        }
    }
    let lines = found.into_iter().map(|(one, times)| {
        let name = one.process.rsplit('\\').next().filter(|name| !name.is_empty()).unwrap_or("Programa não informado").to_string();
        let last = if times > 1 { format!("{times} vezes, a última em {}", when(one.time)) } else { when(one.time) };
        let item = if one.process.contains(":\\") { one.process.clone() } else { String::new() };
        line(name, if one.blocks { "Bloqueado" } else { "Só anotado, sem bloquear" }, joined([one.rule, one.target, last])).at(item)
    });
    lines.collect()
}

pub fn barred_lines() -> Vec<Entry> {
    const DAYS: u64 = 30;
    let lines = match barred(DAYS, 500) {
        None => vec![line("Programas barrados", "Não informado", "o registro de eventos do antivírus não respondeu")],
        Some(list) if list.is_empty() => vec![line("Programas barrados", "Nenhum", format!("nos últimos {DAYS} dias"))],
        Some(list) => told(list),
    };
    under(BARRED, lines)
}

fn outcome(status: &str) -> (&'static str, bool) {
    match status {
        "1" => ("Encontrada", true),
        "2" => ("Limpa", false),
        "3" => ("Em quarentena", false),
        "4" => ("Removida", false),
        "5" => ("Permitida", true),
        "6" => ("Bloqueada", false),
        "102" => ("Não foi para a quarentena", true),
        "103" => ("Não foi removida", true),
        "104" => ("Não foi permitida", false),
        "105" => ("Deixada como estava", true),
        "107" => ("Não foi bloqueada", true),
        _ => ("Não informado", false),
    }
}

fn threats() -> Vec<Line> {
    let Ok(found) = wmi::query(SPACE, "SELECT * FROM MSFT_MpThreatDetection", 200) else { return Vec::new() };
    let names = wmi::query(SPACE, "SELECT ThreatID, ThreatName FROM MSFT_MpThreat", 200).unwrap_or_default();
    let mut lines: Vec<(i64, Line)> = found
        .iter()
        .map(|one| {
            let get = |name: &str| field(one, name);
            let at = cim_time(get("InitialDetectionTime"));
            let name = names.iter().find(|known| field(known, "ThreatID") == get("ThreatID")).map_or("", |known| field(known, "ThreatName"));
            let (value, alert) = outcome(get("ThreatStatusID"));
            // "file:_C:\\pasta\\x.exe", "containerfile:_…": o caminho vem depois do sublinhado.
            let resource = get("Resources").split(", ").next().unwrap_or("").to_string();
            let file = resource.split_once(":_").map_or("", |(_, path)| path).split("->").next().unwrap_or("").to_string();
            let known = if name.is_empty() { format!("Ameaça {}", get("ThreatID")) } else { name.to_string() };
            (at, line(known, value, joined([when(at), if file.is_empty() { resource } else { file.clone() }, get("ProcessName").to_string()])).at(file).alert(alert))
        })
        .collect();
    lines.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    if lines.is_empty() {
        return vec![line("Ameaças", "Nenhuma", "no que o Windows ainda guarda")];
    }
    lines.into_iter().map(|(_, l)| l).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(fields: &[(&str, &str)]) -> Object {
        fields.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn o_que_o_antivirus_responde() {
        let status = object(&[("AMRunningMode", "Normal"), ("RealTimeProtectionEnabled", "Não"), ("AntivirusEnabled", "Sim")]);
        let lines = protection(&status);
        assert_eq!((lines[0].value.as_str(), lines[1].value.as_str(), lines[1].alert, lines[2].alert), ("Ativo", "Desativado", true, false));
        // Outro no comando: desligado, e sem alarme.
        let status = object(&[("AMRunningMode", "Passive Mode"), ("RealTimeProtectionEnabled", "Não")]);
        assert!(!protection(&status)[1].alert);
        // Um Windows que não diz o modo não ganha um inventado.
        assert_eq!(protection(&object(&[]))[1].value, "");
        assert_eq!((moment("16010101000000.000000+000"), schedule("8"), level("6")), ("Nunca".into(), "Nunca", "Avisa e deixa passar"));
        assert!(["0", "1", "2", "3", "4", "6"].iter().all(|value| !level(value).is_empty()));
    }

    #[test]
    fn o_que_foi_barrado() {
        let event = |id, time, data: &[(&str, &str)]| crate::eventlog::Event { id, time, data: object(data), ..Default::default() };
        let rule = event(1121, 9, &[("ID", "{D4F940AB-401B-4EFC-AADC-AD5F3C50688A}"), ("Path", r"C:\x.exe"), ("Process Name", r"C:\Office\winword.exe")]);
        let folder = event(1124, 5, &[("Path", r"%userprofile%\Documents"), ("Process Name", r"C:\jogo.exe")]);
        let list: Vec<Barred> = [&rule, &rule, &folder, &event(5007, 1, &[])].into_iter().filter_map(barred_of).collect();
        let lines = told(list);
        assert_eq!(lines.iter().map(|l| (l.item.as_str(), l.value.as_str())).collect::<Vec<_>>(), [("winword.exe", "Bloqueado"), ("jogo.exe", "Só anotado, sem bloquear")]);
        assert!(lines[0].detail.starts_with("Office que abre outros programas") && lines[0].detail.contains("2 vezes"), "{}", lines[0].detail);
    }

    #[test]
    fn listas_do_antivirus() {
        assert_eq!(paths(r"C:\a, b\c, D:\x, %TEMP%\y"), [r"C:\a, b\c", r"D:\x", r"%TEMP%\y"]);
        let lines = exclusions(&object(&[("ExclusionPath", r"C:\Temp"), ("ExclusionExtension", ".iso, .vhd"), ("ExclusionProcess", "")]));
        assert_eq!(lines.iter().map(|l| l.value.as_str()).collect::<Vec<_>>(), [r"C:\Temp", ".iso", ".vhd"]);
        assert_eq!(exclusions(&object(&[("ExclusionPath", "N/A: Must be an administrator to view exclusions")]))[0].value, "Não informado");
        assert_eq!(exclusions(&object(&[]))[0].value, "Nada");
        let rules = attack(&object(&[("AttackSurfaceReductionRules_Ids", "C1DB55AB-C21A-4637-BB3F-A12568109D35, 00000000-0000-0000-0000-000000000001"), ("AttackSurfaceReductionRules_Actions", "1, 2")]));
        assert_eq!((rules[0].value.as_str(), rules[1].value.as_str()), ("Bloqueia", "Só anota, sem bloquear"));
        assert!(rules[0].item.starts_with("Programas que agem") && rules[1].item.starts_with("00000000"));
    }
}
