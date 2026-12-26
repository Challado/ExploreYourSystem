//! O que o registro de segurança do NT conta das contas (quem entrou, quem não conseguiu e o
//! que mudou nelas), os direitos que a política dá e as horas em que cada uma pode entrar.

use super::*;
use crate::journal::{self, Entry};

/// O tipo da entrada, pelo número do Windows.
fn logon_type(kind: &str) -> &'static str {
    match kind {
        "2" => "No computador",
        "3" => "Pela rede",
        "4" => "Tarefa agendada",
        "5" => "Serviço",
        "7" => "Desbloqueio",
        "8" => "Pela rede, com a senha sem proteção",
        "9" => "Com as credenciais de outra conta",
        "10" => "Área de trabalho remota",
        "11" => "No computador, com a senha guardada nele",
        _ => "Outro",
    }
}

/// Por que uma entrada falhou: cada motivo tem um número de evento só dele.
fn failure(id: u32) -> &'static str {
    match id {
        529 => "nome ou senha errados",
        530 => "fora do horário permitido",
        531 => "a conta está desativada",
        532 => "a conta venceu",
        533 => "deste computador ela não pode entrar",
        534 => "a conta não tem direito a este tipo de entrada",
        535 => "a senha venceu",
        536 => "o serviço que confere as senhas estava parado",
        539 => "a conta está bloqueada",
        _ => "",
    }
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Kind {
    Entered,
    Refused,
    Changed,
}

/// Uma linha do histórico: o que houve, com quem, em que domínio, de que computador e o resto.
struct Past {
    kind: Kind,
    time: u32,
    user: String,
    what: String,
    domain: String,
    from: String,
    notes: Vec<String>,
}

fn told(entry: &Entry) -> Option<Past> {
    let text = |at: usize| Some(entry.text(at)).filter(|text| *text != "-").unwrap_or("").to_string();
    let past = |kind, user, what: &str, domain, from, notes| Some(Past { kind, time: entry.time, user, what: tr(what), domain, from, notes });
    // Quem mudou uma conta: o "$" no fim é o do próprio computador.
    let by = |who: String| if who.ends_with('$') { tr("pelo próprio Windows") } else if who.is_empty() { who } else { fill("por {0}", &[&who]) };
    match entry.id {
        // As dos serviços e as anônimas não são de uma pessoa.
        528 | 540 => {
            let kind = text(3);
            if matches!(kind.as_str(), "0" | "4" | "5") || entry.id == 540 && (text(6).is_empty() || text(6).eq_ignore_ascii_case(&computer_name())) || text(0).is_empty() || text(0).ends_with('$') {
                return None;
            }
            past(Kind::Entered, text(0), logon_type(&kind), text(1), text(6), Vec::new())
        }
        551 => past(Kind::Entered, text(0), "Saiu", text(1), String::new(), Vec::new()),
        529..=536 | 539 => past(Kind::Refused, text(0), logon_type(&text(2)), text(1), text(5), Vec::from([tr(failure(entry.id))])),
        644 => past(Kind::Refused, text(0), "Bloqueada", String::new(), text(2), Vec::new()),
        624 | 626 | 627 | 628 | 629 | 630 => {
            let own = entry.id == 627 && text(0).eq_ignore_ascii_case(&text(3));
            let what = match entry.id {
                624 => "Conta criada",
                626 => "Conta ativada",
                627 if own => "Trocou a própria senha",
                627 | 628 => "Senha redefinida",
                629 => "Conta desativada",
                _ => "Conta excluída",
            };
            past(Kind::Changed, text(0), what, text(1), String::new(), Vec::from([if own { String::new() } else { by(text(3)) }]))
        }
        // O NT 4 dá só o identificador de quem entrou no grupo; do 2000 em diante vem antes um
        // nome. O grupo é o texto depois do identificador, e quem fez, três adiante.
        636 | 637 => {
            let at = (0..2).find(|at| entry.text(*at).contains("S-1-"))?;
            let id = entry.text(at).trim_start_matches("%{").trim_end_matches('}').to_string();
            let name = identifier(&id).map(|sid| unsafe { sys::account(sid.as_ptr() as usize) }).filter(|name| !name.is_empty()).unwrap_or(id);
            past(Kind::Changed, name, if entry.id == 636 { "Posta num grupo" } else { "Tirada de um grupo" }, String::new(), String::new(), Vec::from([fill("grupo: {0}", &[entry.text(at + 1)]), by(text(at + 4))]))
        }
        _ => None,
    }
}

/// "S-1-5-21-…" como o Windows o guarda: a versão, quantas partes, a autoridade e as partes.
fn identifier(text: &str) -> Option<Vec<u32>> {
    let mut parts = text.strip_prefix("S-1-")?.split('-').map(|part| part.parse::<u32>().ok());
    let authority = parts.next()??;
    let subs: Vec<u32> = parts.collect::<Option<_>>()?;
    let count = u32::try_from(subs.len()).ok().filter(|count| (1..=15).contains(count))?;
    // A autoridade tem seis bytes, com o mais alto primeiro.
    Some([1 | count << 8, authority.swap_bytes()].into_iter().chain(subs).collect())
}

pub(super) fn history(list: &mut List) {
    sys::security_privilege();
    let ids: Vec<u32> = (528..=536).chain([539, 540, 551, 624, 626, 627, 628, 629, 630, 636, 637, 644]).collect();
    let found = journal::read(b"Security\0", &[("Security", &ids)]);
    let since = found.as_ref().map(|(since, _)| *since);
    let mut all: Vec<Past> = found.map_or(Vec::new(), |(_, entries)| entries.iter().filter_map(told).collect());
    all.dedup_by(|b, a| (a.time, &a.user, &a.what) == (b.time, &b.user, &b.what));
    let titles = [
        (Kind::Entered, "Entradas e saídas", "Nenhuma entrada anotada"),
        (Kind::Refused, "Tentativas que falharam", "Nenhuma tentativa anotada"),
        (Kind::Changed, "Mudanças nas contas", "Nenhuma mudança anotada"),
    ];
    for (kind, title, none) in titles {
        list.group(title);
        let mut lines = all.iter().filter(|past| past.kind == kind).take(300).peekable();
        if lines.peek().is_none() {
            // Vazio e "não deixou ler" são coisas diferentes, e a auditoria vem desligada.
            let (name, note) = match since {
                None => ("O Windows não deixou ler o registro de segurança", String::new()),
                Some(0) => (none, String::new()),
                Some(since) => (none, fill("o registro do Windows vem desde {0}", &[&moment(since_1970(since))])),
            };
            list.add(alloc::vec![t(tr(name))], alloc::vec![note, tr("só aparece o que a auditoria do Windows está anotando")], Target::Nothing);
        }
        for past in lines {
            let user = if past.user.is_empty() { tr("Sem nome") } else { past.user.clone() };
            list.add(alloc::vec![t(user), t(""), t(&past.what), t(""), t(&past.from), t(&past.domain), when(Some(since_1970(past.time)))], past.notes.clone(), Target::Nothing);
        }
    }
}

/// Destes o Windows não informa o nome por extenso.
const ENTRY: [(&str, &str); 10] = [
    ("SeInteractiveLogonRight", "Entrar neste computador"),
    ("SeNetworkLogonRight", "Entrar pela rede"),
    ("SeRemoteInteractiveLogonRight", "Entrar pela área de trabalho remota"),
    ("SeBatchLogonRight", "Entrar como tarefa agendada"),
    ("SeServiceLogonRight", "Entrar como serviço"),
    ("SeDenyInteractiveLogonRight", "Proibido de entrar neste computador"),
    ("SeDenyNetworkLogonRight", "Proibido de entrar pela rede"),
    ("SeDenyRemoteInteractiveLogonRight", "Proibido de entrar pela área de trabalho remota"),
    ("SeDenyBatchLogonRight", "Proibido de entrar como tarefa agendada"),
    ("SeDenyServiceLogonRight", "Proibido de entrar como serviço"),
];

const PRIVILEGES: [&str; 28] = [
    "SeAssignPrimaryTokenPrivilege", "SeAuditPrivilege", "SeBackupPrivilege", "SeChangeNotifyPrivilege", "SeCreateGlobalPrivilege", "SeCreatePagefilePrivilege", "SeCreatePermanentPrivilege",
    "SeCreateTokenPrivilege", "SeDebugPrivilege", "SeEnableDelegationPrivilege", "SeImpersonatePrivilege", "SeIncreaseBasePriorityPrivilege", "SeIncreaseQuotaPrivilege", "SeLoadDriverPrivilege",
    "SeLockMemoryPrivilege", "SeMachineAccountPrivilege", "SeManageVolumePrivilege", "SeProfileSingleProcessPrivilege", "SeRemoteShutdownPrivilege", "SeRestorePrivilege", "SeSecurityPrivilege",
    "SeShutdownPrivilege", "SeSystemEnvironmentPrivilege", "SeSystemProfilePrivilege", "SeSystemtimePrivilege", "SeTakeOwnershipPrivilege", "SeTcbPrivilege", "SeUndockPrivilege",
];

/// Um texto como a segurança do NT pede (`UNICODE_STRING`); vale enquanto `units` existir.
fn counted(units: &[u16]) -> [usize; 2] {
    let size = units.len() * 2;
    [size | size << 16, units.as_ptr() as usize]
}

/// Quem tem cada direito, pela política deste computador.
pub(super) fn rights(list: &mut List) {
    list.group("Direitos");
    let (attributes, mut policy) = ([0u32; 6], 0usize);
    // Ver a política e traduzir os nomes dela: nada que mude algo.
    if unsafe { LsaOpenPolicy(0, attributes.as_ptr(), 0x801, &mut policy) } != 0 {
        return list.add(alloc::vec![t(tr("O Windows não informou"))], Vec::new(), Target::Nothing);
    }
    for (name, title) in ENTRY.into_iter().chain(PRIVILEGES.map(|name| (name, ""))) {
        let units: Vec<u16> = name.encode_utf16().collect();
        let (right, mut at, mut count) = (counted(&units), 0usize, 0u32);
        // Falha quando ninguém tem o direito, ou quando este Windows não o conhece.
        if unsafe { LsaEnumerateAccountsWithUserRight(policy, right.as_ptr(), &mut at, &mut count) } != 0 || at == 0 {
            continue;
        }
        let who: Vec<String> = unsafe { core::slice::from_raw_parts(at as *const usize, count as usize) }.iter().map(|sid| unsafe { sys::account(*sid) }).filter(|name| !name.is_empty()).collect();
        unsafe { LsaFreeMemory(at) };
        let title = if title.is_empty() { described(name) } else { tr(title) };
        let count = if count == 1 { tr("1 conta") } else { fill("{0} contas", &[&count.to_string()]) };
        list.add(alloc::vec![t(title), t(""), t(count)], alloc::vec![who.join(", "), name.to_string()], Target::Nothing);
    }
    unsafe { LsaClose(policy) };
}

fn described(name: &str) -> String {
    let (wide, mut text, mut size, mut language) = (utf16(name), [0u16; 256], 256, 0);
    let ok = unsafe { LookupPrivilegeDisplayNameW(0, wide.as_ptr(), text.as_mut_ptr(), &mut size, &mut language) };
    let text = if ok != 0 { unsafe { from_wide(text.as_ptr()) } } else { String::new() };
    if text.is_empty() { name.to_string() } else { text }
}

/// O que só o banco das contas diz das senhas: o tamanho mínimo, quantas ele lembra e as marcas.
pub(super) fn password_flags() -> Option<(u32, u32, u32)> {
    if sys::imitated() {
        return None;
    }
    let computer: Vec<u16> = computer_name().encode_utf16().collect();
    let (name, attributes) = (counted(&computer), [24u32, 0, 0, 0, 0, 0]);
    let (mut server, mut sid, mut domain, mut found, mut out) = (0usize, 0usize, 0usize, 0usize, None);
    unsafe {
        // Conectar e achar um domínio; depois, só ler as regras das senhas.
        if SamConnect(0, &mut server, 0x21, attributes.as_ptr()) != 0 {
            return None;
        }
        if SamLookupDomainInSamServer(server, name.as_ptr(), &mut sid) == 0 && sid != 0 {
            if SamOpenDomain(server, 1, sid, &mut domain) == 0 {
                if SamQueryInformationDomain(domain, 1, &mut found) == 0 && found != 0 {
                    let known = core::slice::from_raw_parts(found as *const u32, 2);
                    out = Some((known[0] & 0xFFFF, known[0] >> 16, known[1]));
                    SamFreeMemory(found);
                }
                SamCloseHandle(domain);
            }
            SamFreeMemory(sid);
        }
        SamCloseHandle(server);
    }
    out
}

/// Os minutos que a hora daqui está à frente da de Greenwich, agora.
fn zone() -> i32 {
    let (now, mut here) = (present(), 0u64);
    unsafe { FileTimeToLocalFileTime(&now, &mut here) };
    ((here as i64 - now as i64) / 600_000_000) as i32
}

pub(super) fn hours(bits: &[u8]) -> String {
    allowed(bits, zone())
}

/// As horas da semana em que uma conta pode entrar: 21 bytes, um bit por hora, a partir do
/// domingo à meia-noite de Greenwich. "" = a qualquer hora.
fn allowed(bits: &[u8], offset: i32) -> String {
    if bits.iter().all(|byte| *byte == 0xFF) {
        return String::new();
    }
    if bits.iter().all(|byte| *byte == 0) {
        return tr("não pode entrar em horário nenhum");
    }
    // De quinze em quinze minutos: há lugares com meia hora, e com três quartos, de diferença.
    let mut open = [[false; 96]; 7];
    for hour in (0..168).filter(|hour| bits.get(hour / 8).is_some_and(|byte| byte >> (hour % 8) & 1 != 0)) {
        for quarter in 0..4 {
            let at = (hour as i32 * 60 + quarter * 15 + offset).rem_euclid(7 * 24 * 60) as usize / 15;
            open[at / 96][at % 96] = true;
        }
    }
    // Os dias de horário igual ficam juntos; a semana começa na segunda.
    let mut groups: Vec<(Vec<String>, String)> = Vec::new();
    for (nth, day) in [1, 2, 3, 4, 5, 6, 0].into_iter().enumerate() {
        let clock = |at: usize| format!("{:02}:{:02}", at / 4, at % 4 * 15);
        let starts = (0..96).filter(|at| open[day][*at] && (*at == 0 || !open[day][*at - 1]));
        let ranges: Vec<String> = starts.map(|from| format!("{}–{}", clock(from), clock((from..96).find(|at| !open[day][*at]).unwrap_or(96)))).collect();
        if ranges.is_empty() {
            continue;
        }
        // O nome curto do dia, como o Windows o escreve.
        let (name, ranges) = (region_text(0x31 + nth as u32), ranges.join(", "));
        match groups.iter_mut().find(|(_, known)| *known == ranges) {
            Some((days, _)) => days.push(name),
            None => groups.push((Vec::from([name]), ranges)),
        }
    }
    fill("só pode entrar em: {0}", &[&groups.iter().map(|(days, ranges)| format!("{} {ranges}", days.join(", "))).collect::<Vec<_>>().join(" / ")])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u32, texts: &[&str]) -> Entry {
        Entry { time: 9, id, source: "Security".into(), texts: texts.iter().map(|text| text.to_string()).collect() }
    }

    #[test]
    fn entradas_e_mudancas() {
        let one = |id: u32, texts: &[&str]| told(&entry(id, texts)).map(|past| (past.kind, past.user, past.what, past.from, past.notes.join("; ")));
        assert_eq!(one(528, &["Ana", "PC", "(0x0,0x1)", "2", "User32", "Negotiate", "PC"]), Some((Kind::Entered, "Ana".into(), "No computador".into(), "PC".into(), "".into())));
        // Um serviço, o próprio computador e a rede daqui para cá.
        assert!(one(528, &["LOCAL SERVICE", "NT AUTHORITY", "x", "5"]).is_none() && one(540, &["PC$", "D", "x", "3", "", "", "OUTRO"]).is_none() && one(540, &["Ana", "D", "x", "3"]).is_none());
        assert_eq!(one(529, &["ana", "PC", "10", "User32", "Negotiate", "LONGE"]), Some((Kind::Refused, "ana".into(), "Área de trabalho remota".into(), "LONGE".into(), "nome ou senha errados".into())));
        assert_eq!(one(624, &["bia", "PC", "%{S-1-5-21-1}", "Ana", "PC"]).map(|past| (past.2, past.4)), Some((tr("Conta criada"), fill("por {0}", &["Ana"]))));
        assert_eq!(one(627, &["ana", "PC", "x", "Ana", "PC"]).map(|past| (past.2, past.4)), Some((tr("Trocou a própria senha"), "".into())));
        let grouped = fill("grupo: {0}", &["Administradores"]) + "; " + &tr("pelo próprio Windows");
        // No NT 4 e do 2000 em diante.
        let id = "%{S-1-5-21-1-2-3-1009}";
        assert_eq!(one(636, &[id, "Administradores", "Builtin", "x", "PC$", "D"]).map(|past| past.4), Some(grouped.clone()));
        assert_eq!(one(637, &["-", id, "Administradores", "Builtin", "x", "PC$", "D"]).map(|past| (past.1, past.4)), Some(("S-1-5-21-1-2-3-1009".into(), grouped)));
        assert!(one(636, &["x"]).is_none() && one(999, &[]).is_none());
    }

    #[test]
    fn identificador_escrito() {
        assert_eq!(identifier("S-1-5-32-544"), Some(Vec::from([0x201, 0x0500_0000, 32, 544])));
        assert_eq!((identifier("S-1-5"), identifier("x"), identifier("S-1-5-a")), (None, None, None));
    }

    #[test]
    fn horas_em_que_a_conta_entra() {
        assert_eq!((allowed(&[0xFF; 21], -180), allowed(&[0; 21], 0)), (String::new(), tr("não pode entrar em horário nenhum")));
        // De segunda a sexta, das 11 às 21 de Greenwich: das 8 às 18 daqui.
        let mut bits = [0u8; 21];
        for hour in (1..6).flat_map(|day| (11..21).map(move |hour| day * 24 + hour)) {
            bits[hour / 8] |= 1 << (hour % 8);
        }
        let told = allowed(&bits, -180);
        assert!(told.ends_with(" 08:00–18:00") && !told.contains(" / "), "{told}");
        assert!(allowed(&bits, 330).contains("16:30–24:00"));
    }
}
