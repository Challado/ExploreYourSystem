//! O resto do que o Windows anotou nos últimos dias: atualizações, programas que entraram e
//! saíram, falta de memória, ameaças, e os defeitos de disco, de vídeo e do computador. O que
//! outra página já lê vem de lá, com as mesmas palavras.

use super::{DAYS, EACH, Entry};
use crate::crashes;
use crate::eventlog::{Event, filter, inside, number, query};
use crate::facts::{joined, lasted};

const UPDATE: &str = "Microsoft-Windows-WindowsUpdateClient";
const INSTALLER: &str = "MsiInstaller";
const EXHAUSTION: &str = "Microsoft-Windows-Resource-Exhaustion-Detector";
const DEFENDER: &str = "Microsoft-Windows-Windows Defender";
const LOGGER: &str = "Microsoft-Windows-Eventlog";
const VIDEO: &str = "Display";

/// Os assuntos da árvore, na ordem, e os tipos de cada um.
const SUBJECTS: [(&str, &[&str]); 13] = [
    ("Energia", &["Partida", "Desligamento", "Desligamento inesperado", "Pedido de desligamento", "Suspensão", "Retomada"]),
    ("Falhas", &["Tela azul", "Programa que travou", "Programa que falhou", "Falta de memória"]),
    ("Hardware", &["Erro de disco", "Erro no sistema de arquivos", "Vídeo reiniciado", "Erro de hardware"]),
    ("Segurança", &["Ameaça encontrada", "Ameaça tratada", "Proteção desligada", "Proteção ligada", "Barrado pelo antivírus", "Anotado pelo antivírus", "Registro apagado"]),
    ("Atualizações", &["Atualização instalada", "Atualização que falhou"]),
    ("Programas", &["Programa instalado", "Programa removido", "Instalação que falhou"]),
    ("Serviços", &["Serviço instalado", "Serviço que falhou", "Serviço iniciado", "Serviço parado", "Início de serviço alterado"]),
    ("Dispositivos", &["Dispositivo conectado", "Dispositivo removido"]),
    ("Processos", &["Processo iniciado", "Processo encerrado"]),
    ("Janelas", &["Janela aberta", "Janela fechada", "Janela em uso"]),
    ("Conexões", &["Conexão aberta", "Conexão fechada"]),
    ("Arquivos", &["Arquivo"]),
    ("Sistema", &["Sistema", "Sensor", "Aviso"]),
];

/// O assunto de um tipo de evento e o lugar dele.
pub fn subject(kind: &str) -> Option<(usize, &'static str)> {
    SUBJECTS.iter().position(|(_, kinds)| kinds.contains(&kind)).map(|place| (place, SUBJECTS[place].0))
}

/// O número de cada evento só é único dentro do registro dele.
fn entry(channel: &str, event: &Event, kind: &'static str, text: impl Into<String>, detail: String) -> Entry {
    Entry { key: format!("log:{channel}:{}", event.record), at: event.time, kind, text: text.into(), detail, path: String::new() }
}

pub fn read() -> Vec<Entry> {
    let ask = |channel: &str, provider: &str, ids: &[u32]| query(channel, &filter(&[(provider, ids)], DAYS), EACH).unwrap_or_default();
    let mut out: Vec<Entry> = Vec::new();
    out.extend(ask("System", UPDATE, &[19, 20]).iter().filter_map(update));
    out.extend(programs(&ask("Application", INSTALLER, &[1033, 1034, 11707, 11708, 11724, 11725])));
    out.extend(ask("System", EXHAUSTION, &[2004]).iter().map(memory));
    out.extend(ask("Microsoft-Windows-Windows Defender/Operational", DEFENDER, &[1116, 1117, 5000, 5001]).iter().filter_map(threat));
    out.extend(crate::security::barred(DAYS, EACH).unwrap_or_default().into_iter().map(|one| {
        let kind = if one.blocks { "Barrado pelo antivírus" } else { "Anotado pelo antivírus" };
        let program = one.process.rsplit('\\').next().unwrap_or("").to_string();
        Entry { key: format!("log:defender:{}", one.record), at: one.time, kind, text: if program.is_empty() { one.rule.clone() } else { program }, detail: joined([one.rule, one.target]), path: one.process }
    }));
    out.extend(ask("System", crashes::MANAGER, &[7040]).iter().filter_map(start_type));
    out.extend(ask("System", LOGGER, &[104]).iter().map(|event| cleared("System", event)));
    out.extend(ask("Security", LOGGER, &[1102]).iter().map(|event| cleared("Security", event)));
    // Um disco ruim repete o mesmo erro centenas de vezes seguidas.
    let mut faults: Vec<Entry> = Vec::new();
    faults.extend(crate::disks::recorded(DAYS, EACH).into_iter().map(|(event, about)| {
        let kind = if about.volume { "Erro no sistema de arquivos" } else { "Erro de disco" };
        entry("System", &event, kind, about.name, joined([about.place, about.about.to_string()]))
    }));
    faults.extend(crate::hardware::noted(DAYS, EACH).into_iter().map(|(event, name, who)| entry("System", &event, "Erro de hardware", name, who)));
    faults.extend(ask("System", VIDEO, &[4101]).iter().map(|event| entry("System", event, "Vídeo reiniciado", "O driver de vídeo parou de responder e foi reiniciado", event.at(0).trim().to_string())));
    out.extend(gathered(faults));
    out
}

/// O mesmo aviso repetido em menos de uma hora vira uma linha só, com a conta.
fn gathered(mut list: Vec<Entry>) -> Vec<Entry> {
    const NEAR: i64 = 3_600 * 10_000_000;
    // Do mais antigo ao mais novo: a chave é a do primeiro, que não muda quando chega outro.
    list.sort_by_key(|entry| entry.at);
    let mut out: Vec<(Entry, u32, i64)> = Vec::new();
    for entry in list {
        match out.iter_mut().rev().find(|(known, _, last)| entry.at - last < NEAR && (known.kind, &known.text, &known.detail) == (entry.kind, &entry.text, &entry.detail)) {
            Some((_, times, last)) => (*times, *last) = (*times + 1, entry.at),
            None => {
                let at = entry.at;
                out.push((entry, 1, at));
            }
        }
    }
    out.into_iter()
        .map(|(mut entry, times, last)| {
            if times > 1 {
                entry.detail = joined([entry.detail, format!("{times} vezes em {}", lasted((last - entry.at) as u64 / 10_000))]);
            }
            entry
        })
        .collect()
}

fn error_code(text: &str) -> String {
    let Some(code) = number(text).filter(|code| *code != 0) else { return String::new() };
    let message = windows::core::HRESULT(code as u32 as i32).message();
    format!("erro 0x{:08X}: {}", code as u32, message.trim()).trim_end_matches([':', ' ']).to_string()
}

fn update(event: &Event) -> Option<Entry> {
    // Sem nome, a ordem é a de sempre: o título, precedido do erro quando falha.
    let failed = event.id == 20;
    let title = Some(event.get("updateTitle")).filter(|title| !title.is_empty()).unwrap_or(event.at(usize::from(failed)));
    let error = if failed { error_code(Some(event.get("errorCode")).filter(|code| !code.is_empty()).unwrap_or(event.at(0))) } else { String::new() };
    (!title.is_empty()).then(|| entry("System", event, if failed { "Atualização que falhou" } else { "Atualização instalada" }, title, error))
}

/// "Product: Nome -- Installation completed successfully.": só o nome, que o resto é uma frase.
fn product(text: &str) -> &str {
    let name = text.split(" -- ").next().unwrap_or(text);
    name.split_once([':', '：']).map_or(name, |(_, name)| name).trim()
}

/// Cada instalação deixa dois avisos: a frase (117xx) e a ficha, com versão e fabricante (103x).
/// Vale a ficha; a frase só quando está sozinha.
fn programs(events: &[Event]) -> Vec<Entry> {
    const NEAR: i64 = 120 * 10_000_000;
    let sheets: Vec<&Event> = events.iter().filter(|event| event.id < 2000).collect();
    let mut out: Vec<Entry> = Vec::new();
    for event in &sheets {
        // Nome, versão, idioma, resultado, fabricante.
        let code = number(event.at(3)).unwrap_or(0);
        let (kind, removal) = if event.id == 1034 { ("Programa removido", true) } else { ("Programa instalado", false) };
        // 3010 e 1641: deu certo e pede para reiniciar.
        let failed = !matches!(code, 0 | 3010 | 1641);
        let version = if event.at(1).is_empty() { String::new() } else { format!("versão {}", event.at(1)) };
        let error = if failed { crashes::win32_text(code as u32) } else { String::new() };
        let maker = Some(event.at(4)).filter(|maker| !maker.starts_with('(')).unwrap_or("").to_string();
        let what = if failed && removal { "ao remover".to_string() } else { String::new() };
        out.push(entry("Application", event, if failed { "Instalação que falhou" } else { kind }, event.at(0), joined([version, maker, what, error])));
    }
    for event in events.iter().filter(|event| event.id > 2000) {
        let name = product(event.at(0));
        let told = sheets.iter().any(|sheet| (sheet.time - event.time).abs() < NEAR && sheet.at(0).trim().eq_ignore_ascii_case(name));
        let kind = match event.id {
            11707 => "Programa instalado",
            11724 => "Programa removido",
            _ => "Instalação que falhou",
        };
        if !told && !name.is_empty() {
            out.push(entry("Application", event, kind, name, if event.id == 11725 { "ao remover".to_string() } else { String::new() }));
        }
    }
    out.retain(|entry| !entry.text.is_empty());
    out
}

/// Acabou a memória que o Windows pode prometer: quem mais a tinha, do maior ao menor.
fn memory(event: &Event) -> Entry {
    let list = event.get("ProcessInfo");
    let who = (1..=3).filter_map(|place| {
        let one = inside(list, &format!("Process_{place}"))?;
        let name = inside(&one, "Name").filter(|name| !name.is_empty())?;
        let bytes = inside(&one, "CommitCharge").and_then(|bytes| number(&bytes)).filter(|bytes| *bytes > 0);
        Some(bytes.map_or(name.clone(), |bytes| format!("{name} ({})", crate::perf::bytes(bytes as f64))))
    });
    let who = who.collect::<Vec<_>>().join(", ");
    let (used, most) = (inside(event.get("SystemInfo"), "SystemCommitCharge"), inside(event.get("SystemInfo"), "SystemCommitLimit"));
    let load = match (used.and_then(|text| number(&text)), most.and_then(|text| number(&text))) {
        (Some(used), Some(most)) if most > 0 => format!("{} de {} em uso", crate::perf::bytes(used as f64), crate::perf::bytes(most as f64)),
        _ => String::new(),
    };
    entry("System", event, "Falta de memória", "A memória virtual quase acabou", joined([who, load]))
}

fn threat(event: &Event) -> Option<Entry> {
    let at = |kind, text: &str, detail| Some(entry("defender", event, kind, text, detail));
    match event.id {
        5001 => return at("Proteção desligada", "A proteção em tempo real do antivírus foi desligada", String::new()),
        5000 => return at("Proteção ligada", "A proteção em tempo real do antivírus foi ligada", String::new()),
        _ => {}
    }
    let name = event.get("Threat Name");
    // "file:_C:\\pasta\\x.exe; …": o que interessa é o caminho.
    let path = event.get("Path").split(';').next().unwrap_or("");
    let path = path.split_once(":_").map_or(path, |(_, path)| path).to_string();
    let action = if event.id == 1117 { event.get("Action Name").to_string() } else { String::new() };
    let error = if event.id == 1117 { error_code(event.get("Error Code")) } else { String::new() };
    if name.is_empty() {
        return None;
    }
    at(if event.id == 1117 { "Ameaça tratada" } else { "Ameaça encontrada" }, name, joined([action, event.get("Severity Name").to_string(), path, error]))
}

/// O nome do serviço, como iniciava e como passou a iniciar, nas palavras do Windows.
fn start_type(event: &Event) -> Option<Entry> {
    let (name, old, new) = (event.at(0), event.at(1), event.at(2));
    (!name.is_empty()).then(|| entry("System", event, "Início de serviço alterado", name, format!("de {old} para {new}")))
}

fn cleared(channel: &str, event: &Event) -> Entry {
    let domain = event.get("SubjectDomainName");
    let user = event.get("SubjectUserName");
    let who = if domain.is_empty() || user.is_empty() { user.to_string() } else { format!("{domain}\\{user}") };
    let log = Some(event.get("Channel")).filter(|log| !log.is_empty()).unwrap_or(channel);
    entry(channel, event, "Registro apagado", log, joined([who, event.get("BackupPath").to_string()]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 600_000_000;

    fn event(id: u32, time: i64, data: &[(&str, &str)]) -> Event {
        Event { id, time, record: time as u64, data: data.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn atualizacoes_e_instalacoes() {
        let good = update(&event(19, 1, &[("updateTitle", "KB1"), ("updateGuid", "{1}")])).unwrap();
        assert_eq!((good.kind, good.text.as_str(), good.detail.as_str()), ("Atualização instalada", "KB1", ""));
        let bad = update(&event(20, 1, &[("errorCode", "0x80070005"), ("updateTitle", "KB2")])).unwrap();
        assert!(bad.kind == "Atualização que falhou" && bad.text == "KB2" && bad.detail.starts_with("erro 0x80070005"));
        let sheet = |id, time, code: &str| event(id, time, &[("", "Editor"), ("", "1.2"), ("", "1033"), ("", code), ("", "Fábrica"), ("", "(NULL)")]);
        let said = |id, time| event(id, time, &[("", "Product: Editor -- Installation completed successfully.")]);
        // Os dois avisos da mesma instalação são um; o de depois, sozinho, conta.
        let list = programs(&[sheet(1033, MINUTE, "0"), said(11707, MINUTE + 1), said(11724, 60 * MINUTE), sheet(1034, 90 * MINUTE, "1603")]);
        assert_eq!(list.iter().map(|one| (one.kind, one.text.as_str())).collect::<Vec<_>>(), [("Programa instalado", "Editor"), ("Instalação que falhou", "Editor"), ("Programa removido", "Editor")]);
        assert_eq!(list[0].detail, "versão 1.2 · Fábrica");
        assert!(list[1].detail.starts_with("versão 1.2 · Fábrica · ao remover"));
        assert_eq!((product("Produto: A: B -- pronto"), product("sem nada")), ("A: B", "sem nada"));
    }

    #[test]
    fn faltou_memoria() {
        let processes = "<Process_1><Name>a.exe</Name><ID>7</ID><CommitCharge>1073741824</CommitCharge></Process_1><Process_2><Name>b.exe</Name><CommitCharge>0</CommitCharge></Process_2>";
        let one = memory(&event(2004, 1, &[("SystemInfo", "<SystemCommitLimit>4294967296</SystemCommitLimit><SystemCommitCharge>4187593113</SystemCommitCharge>"), ("ProcessInfo", processes)]));
        assert!(one.detail.starts_with("a.exe (1,0") && one.detail.contains(", b.exe · 3,9") && one.detail.ends_with("em uso"), "{}", one.detail);
        assert_eq!(memory(&event(2004, 1, &[])).detail, "");
    }

    #[test]
    fn ameacas_e_registros() {
        let found = threat(&event(1116, 1, &[("Threat Name", "Teste"), ("Severity Name", "Grave"), ("Path", r"file:_C:\a\x.exe; webfile:_C:\b")])).unwrap();
        assert_eq!((found.kind, found.detail.as_str()), ("Ameaça encontrada", r"Grave · C:\a\x.exe"));
        assert_eq!((threat(&event(5001, 1, &[])).unwrap().kind, threat(&event(1117, 1, &[]))), ("Proteção desligada", None));
        let clear = cleared("System", &event(104, 3, &[("SubjectUserName", "ana"), ("SubjectDomainName", "PC"), ("Channel", "Application")]));
        assert_eq!((clear.text.as_str(), clear.detail.as_str(), clear.key.as_str()), ("Application", r"PC\ana", "log:System:3"));
        assert_eq!(start_type(&event(7040, 1, &[("", "BITS"), ("", "manual"), ("", "automático")])).unwrap().detail, "de manual para automático");
    }

    #[test]
    fn o_mesmo_erro_repetido() {
        let one = |at: i64, text: &str| Entry { key: at.to_string(), at, kind: "Erro de disco", text: text.into(), ..Default::default() };
        let list = gathered(vec![one(5 * MINUTE, "a"), one(MINUTE, "a"), one(3 * MINUTE, "b"), one(200 * MINUTE, "a")]);
        assert_eq!(list.iter().map(|one| (one.key.as_str(), one.detail.as_str())).collect::<Vec<_>>(), [("600000000", "2 vezes em 4 min 0 s"), ("1800000000", ""), ("120000000000", "")]);
    }

    #[test]
    fn todo_tipo_tem_assunto() {
        let source = concat!(include_str!("log.rs"), include_str!("../journal.rs"));
        for kind in ["Partida", "Sensor", "Arquivo", "Conexão aberta", "Dispositivo conectado", "Serviço iniciado", "Tela azul", "Erro de hardware"] {
            assert!(subject(kind).is_some(), "{kind}");
        }
        assert_eq!((subject("Tela azul"), subject("?")), (Some((1, "Falhas")), None));
        for (_, kinds) in SUBJECTS {
            assert!(kinds.iter().all(|kind| source.matches(&format!("\"{kind}\"")).count() > 0));
        }
    }
}
