//! A página "Usuários": quem está usando o computador, as contas e os grupos dele, as
//! pastas de cada um e as regras de senha. Senha nenhuma é lida.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::pages::*;
use crate::reg::Key;
use crate::sys::{self, windows};
use crate::text::*;
use crate::win::*;

mod past;

/// `WTS_CONNECTSTATE_CLASS`, do 0 ao 9.
const STATES: [&str; 10] = ["Ativo", "Conectado", "Conectando", "Controlando outra sessão", "Desconectado", "Ocioso", "Esperando conexão", "Reiniciando", "Parado", "Iniciando"];

#[derive(Default)]
struct List(Vec<Row>, String);

impl List {
    fn group(&mut self, name: &str) {
        self.1 = tr(name);
        self.0.push(group(self.1.clone(), PAGES[USERS].columns.len()));
    }
    /// As sete primeiras colunas podem faltar: a última é o que se sabe a mais.
    fn add(&mut self, cells: Vec<Cell>, details: Vec<String>, target: Target) {
        let mut cells = cells;
        cells.resize(PAGES[USERS].columns.len() - 1, Cell::default());
        cells.push(t(details.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ")));
        // No histórico, a mesma conta aparece muitas vezes: a hora as separa.
        self.0.push(Row { key: format!("{}|{}|{}|{}", self.1, cells[0].text, cells[1].text, cells[6].number.unwrap_or(0)), parent: Some(self.1.clone()), cells, target, ..Row::default() });
    }
}

pub fn rows() -> Vec<Row> {
    let mut list = List::default();
    sessions(&mut list);
    if windows().nt {
        accounts(&mut list);
        groups(&mut list);
    }
    profiles(&mut list);
    rules(&mut list);
    if windows().nt {
        past::rights(&mut list);
        past::history(&mut list);
    }
    // Um título sem nada embaixo não diz nada.
    let used: Vec<String> = list.0.iter().filter_map(|row| row.parent.clone()).collect();
    list.0.retain(|row| row.parent.is_some() || used.contains(&row.key));
    list.0
}

/// Quem entrou por este teclado ou de longe, e quando: a sessão, o nome e a hora. Só no XP.
pub fn logons() -> Vec<(u32, String, u64)> {
    let (mut count, mut list, mut out) = (0, 0usize, Vec::new());
    unsafe {
        if LsaEnumerateLogonSessions(&mut count, &mut list) != 0 || list == 0 {
            return out;
        }
        for id in core::slice::from_raw_parts(list as *const [u32; 2], count as usize) {
            let mut data = 0usize;
            if LsaGetLogonSessionData(id.as_ptr(), &mut data) != 0 || data == 0 {
                continue;
            }
            let known = core::slice::from_raw_parts(data as *const u32, 14);
            // `SECURITY_LOGON_SESSION_DATA`: o tamanho, o nome, o tipo de logon, a sessão e a hora.
            if known[0] >= 56 && matches!(known[9], 2 | 10 | 11) {
                let units = core::slice::from_raw_parts(if known[4] == 0 { data as *const u16 } else { known[4] as *const u16 }, if known[4] == 0 { 0 } else { (known[3] & 0xFFFF) as usize / 2 });
                out.push((known[10], String::from_utf16_lossy(units), known[12] as u64 | (known[13] as u64) << 32));
            }
            LsaFreeReturnBuffer(data);
        }
        LsaFreeReturnBuffer(list);
    }
    out
}

/// Há quanto tempo ninguém mexe no teclado nem no mouse, em segundos; do 2000 em diante.
pub fn idle() -> Option<u64> {
    let mut last = [8u32, 0];
    (unsafe { GetLastInputInfo(last.as_mut_ptr()) } != 0).then(|| (unsafe { GetTickCount() }.wrapping_sub(last[1]) / 1000) as u64)
}

fn sessions(list: &mut List) {
    list.group("Sessões");
    let mut own = u32::MAX;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut own) };
    let quiet = idle().filter(|seconds| *seconds >= 60).map_or(String::new(), |seconds| fill("ocioso há {0}", &[&duration(seconds)]));
    let (logons, mut found) = (logons(), false);
    unsafe {
        let (mut sessions, mut count) = (core::ptr::null_mut(), 0);
        if WTSEnumerateSessionsW(0, 0, 1, &mut sessions, &mut count) != 0 {
            for entry in core::slice::from_raw_parts(sessions, count as usize * 3).chunks_exact(3) {
                let raw = |class: u32| {
                    let (mut text, mut size) = (core::ptr::null_mut(), 0);
                    let ok = WTSQuerySessionInformationW(0, entry[0], class, &mut text, &mut size) != 0 && !text.is_null();
                    (ok, text, size)
                };
                let ask = |class: u32| {
                    let (ok, text, _) = raw(class);
                    if !ok {
                        return String::new();
                    }
                    let found = from_wide(text);
                    WTSFreeMemory(text as *mut u32);
                    found
                };
                let user = ask(5);
                if user.is_empty() {
                    continue;
                }
                let mut details = Vec::new();
                // De onde veio: 0 é este computador; 2, a área de trabalho remota.
                let (ok, how, size) = raw(16);
                if ok {
                    details.push(match *how {
                        _ if size < 2 => String::new(),
                        0 => tr("neste computador"),
                        2 => tr("pela Área de trabalho remota"),
                        _ => String::new(),
                    });
                    WTSFreeMemory(how as *mut u32);
                }
                let (ok, address, size) = raw(14);
                if ok {
                    // A família (2 = IPv4) e, a partir do sexto byte, o endereço.
                    let bytes = core::slice::from_raw_parts(address as *const u8, size as usize);
                    details.push(client_address(bytes));
                    WTSFreeMemory(address as *mut u32);
                }
                if entry[0] == own {
                    details.push(quiet.clone());
                }
                let since = logons.iter().filter(|(session, name, _)| *session == entry[0] && name.eq_ignore_ascii_case(&user)).map(|(.., at)| *at).min();
                let cells = alloc::vec![
                    t(user),
                    valued(entry[0].to_string(), entry[0]),
                    t(tr(STATES.get(entry[2] as usize).unwrap_or(&""))),
                    t(from_wide(entry[1] as *const u16)),
                    t(ask(10)),
                    t(ask(7)),
                    when(since),
                ];
                list.add(cells, details, Target::Session(entry[0]));
                found = true;
            }
            WTSFreeMemory(sessions);
        }
    }
    if !found {
        // Sem sessões (95, 98, Me, NT 4): quem está usando o computador.
        list.add(alloc::vec![t(user_name()), t(""), t(tr("Ativo")), t(""), t(computer_name())], alloc::vec![quiet], Target::Nothing);
    }
}

fn client_address(bytes: &[u8]) -> String {
    match bytes {
        [2, 0, 0, 0, _, _, a, b, c, d, ..] if [*a, *b, *c, *d] != [0; 4] => format!("{a}.{b}.{c}.{d}"),
        _ => String::new(),
    }
}

/// Uma lista da biblioteca de rede, em registros de `N` números.
fn network_list<const N: usize>(ask: impl FnOnce(*mut usize, *mut u32, *mut u32) -> u32, mut each: impl FnMut(&[u32; N])) {
    let (mut at, mut read, mut total) = (0usize, 0, 0);
    let code = ask(&mut at, &mut read, &mut total);
    if at != 0 {
        // 234: há mais do que coube; o que veio vale.
        if matches!(code, 0 | 234) {
            unsafe { core::slice::from_raw_parts(at as *const [u32; N], read as usize) }.iter().for_each(&mut each);
        }
        unsafe { NetApiBufferFree(at) };
    }
}

fn accounts(list: &mut List) {
    list.group("Contas deste computador");
    // O nome com o valor zero: alguém a tirou da tela de entrada.
    let hidden = Key::open(HKLM, "Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon\\SpecialAccounts\\UserList");
    network_list(|to, read, total| unsafe { NetUserEnum(0, 3, 2, to, 256 << 10, read, total, 0) }, |user: &[u32; 29]| {
        let text = |at: usize| unsafe { from_wide(user[at] as *const u16) };
        let (state, details) = account(user);
        let mut known = alloc::vec![text(9), text(5)];
        known.extend(details);
        if hidden.as_ref().is_some_and(|key| key.number(&text(0)) == Some(0)) {
            known.push(tr("não aparece na tela de entrada"));
        }
        // Uma hora por bit, se são as 168 da semana.
        if user[17] == 168 && user[18] != 0 {
            known.push(past::hours(unsafe { core::slice::from_raw_parts(user[18] as *const u8, 21) }));
        }
        for (at, note) in [(12, "só entra nestes computadores: {0}"), (7, "roda o script {0} ao entrar"), (4, "a pasta pessoal dela é {0}"), (26, "o perfil dela vem de {0}")] {
            let text = text(at);
            if !text.trim().is_empty() {
                known.push(fill(note, &[text.trim()]));
            }
        }
        list.add(alloc::vec![t(text(0)), valued(user[24].to_string(), user[24]), t(tr(state)), t(""), t(""), t(""), when(Some(user[13]).filter(|at| *at != 0).map(since_1970))], known, Target::Nothing);
    });
}

/// O estado e as particularidades de uma `USER_INFO_3`.
fn account(user: &[u32; 29]) -> (&'static str, Vec<String>) {
    let flag = |bit: u32| user[6] & bit != 0;
    let state = if flag(2) { "Desativada" } else if flag(0x10) { "Bloqueada por senhas erradas" } else { "Ativa" };
    let mut known = Vec::new();
    let mut say = |on: bool, text: &str| {
        if on {
            known.push(tr(text));
        }
    };
    say(user[3] == 2, "administrador");
    say(user[3] == 0, "convidado");
    say(user[13] == 0, "nunca entrou");
    say(flag(0x20), "não exige senha");
    say(flag(0x1_0000), "a senha não vence");
    say(user[28] != 0, "a senha venceu");
    if user[2] != 0 {
        known.push(fill("senha trocada há {0}", &[&duration(user[2] as u64)]));
    }
    // Tudo em um é "não se sabe".
    if !matches!(user[20], 0 | u32::MAX) {
        known.push(fill("entrou {0} vezes", &[&user[20].to_string()]));
    }
    if !matches!(user[19], 0 | u32::MAX) {
        known.push(fill("{0} senhas erradas", &[&user[19].to_string()]));
    }
    if !matches!(user[15], 0 | u32::MAX) {
        known.push(fill("vale até {0}", &[&moment(since_1970(user[15]))]));
    }
    (state, known)
}

fn groups(list: &mut List) {
    let mut found: Vec<(Vec<u16>, String)> = Vec::new();
    network_list(|to, read, total| unsafe { NetLocalGroupEnum(0, 1, to, 256 << 10, read, total, 0) }, |entry: &[u32; 2]| found.push(unsafe { (utf16(&from_wide(entry[0] as *const u16)), from_wide(entry[1] as *const u16)) }));
    list.group("Grupos");
    for (name, about) in found {
        let mut members: Vec<String> = Vec::new();
        // O nível 3 é só o nome, com o domínio.
        network_list(|to, read, total| unsafe { NetLocalGroupGetMembers(0, name.as_ptr() as usize, 3, to, 64 << 10, read, total, 0) }, |entry: &[u32; 1]| members.push(unsafe { from_wide(entry[0] as *const u16) }));
        let who = if members.is_empty() { tr("sem membros") } else { members.join(", ") };
        list.add(alloc::vec![t(unsafe { from_wide(name.as_ptr()) })], alloc::vec![who, about], Target::Nothing);
    }
}

/// As pastas de quem já entrou neste computador.
fn profiles(list: &mut List) {
    list.group("Pastas de cada usuário");
    let root = if windows().nt { "Software\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList" } else { "Software\\Microsoft\\Windows\\CurrentVersion\\ProfileList" };
    for id in Key::open(HKLM, root).map(|key| key.keys()).unwrap_or_default() {
        let Some(key) = Key::open(HKLM, &format!("{root}\\{id}")) else { continue };
        let folder = expand(&key.text("ProfileImagePath").unwrap_or_default());
        if folder.is_empty() {
            continue;
        }
        let state = key.number("State").unwrap_or(0);
        // Com alguém dentro, o registro dele está aberto.
        let open = Key::open(HKU, &id).is_some();
        let file = format!("{folder}\\{}", if windows().nt { "ntuser.dat" } else { "user.dat" });
        let last = Some(&file).filter(|file| !open && sys::at_hand(file)).and_then(|file| sys::stamp_of(file));
        let details = alloc::vec![
            folder.clone(),
            if state & 1 != 0 { tr("obrigatória") } else { String::new() },
            if state & 0x800 != 0 { tr("temporária") } else { String::new() },
            last.map_or(String::new(), |(at, _)| fill("usada pela última vez em {0}", &[&moment(at)])),
        ];
        let name = if id.starts_with("S-1-") { crate::config::name_of(&folder).to_string() } else { id };
        list.add(alloc::vec![t(name), t(""), t(if open { tr("Em uso") } else { String::new() })], details, Target::Nothing);
    }
}

/// Dias, horas ou minutos de uma regra; tudo em um é "nunca".
fn span(seconds: u32) -> String {
    if seconds == u32::MAX { tr("nunca") } else { duration(seconds as u64) }
}

fn rules(list: &mut List) {
    list.group("Entrada e senhas");
    let logon = format!("Software\\Microsoft\\Windows{}\\CurrentVersion\\Winlogon", if windows().nt { " NT" } else { "" });
    if let Some(key) = Key::open(HKLM, &logon) {
        let on = key.text("AutoAdminLogon").is_some_and(|text| text.trim() == "1");
        let mut say = alloc::vec![];
        if on {
            let who = key.text("DefaultUserName").unwrap_or_default();
            // Só se o valor existe: o que está nele não é da conta de ninguém.
            say.push(fill(if key.has("DefaultPassword") { "entra como {0}, com a senha gravada em texto no registro" } else { "entra como {0}" }, &[&who]));
        }
        if on || windows().nt {
            list.add(alloc::vec![t(tr("Entrada automática")), t(""), t(tr(if on { "Ativa" } else { "Desativada" }))], say, Target::Nothing);
        }
    }
    if !windows().nt {
        return;
    }
    let mut rule = |name: &str, value: String| list.add(alloc::vec![t(tr(name))], alloc::vec![value], Target::Nothing);
    let ask = |level: u32, to: &mut [u32]| {
        let mut at = 0usize;
        let ok = unsafe { NetUserModalsGet(0, level, &mut at) } == 0 && at != 0;
        if ok {
            to.copy_from_slice(unsafe { core::slice::from_raw_parts(at as *const u32, to.len()) });
        }
        if at != 0 {
            unsafe { NetApiBufferFree(at) };
        }
        ok
    };
    let (mut password, mut lockout) = ([0u32; 5], [0u32; 3]);
    if ask(0, &mut password) {
        rule("Tamanho mínimo da senha", if password[0] == 0 { tr("nenhum: a senha pode ficar em branco") } else { password[0].to_string() });
        rule("A senha vence em", span(password[1]));
        rule("Senhas antigas que não se repetem", password[4].to_string());
        // Vale se o que as duas respostas têm em comum é igual.
        if let Some((.., flags)) = past::password_flags().filter(|(length, old, _)| (*length, *old) == (password[0], password[4])) {
            let yes_no = |on: bool| tr(if on { "Sim" } else { "Não" });
            rule("Exige senha complexa", yes_no(flags & 1 != 0));
            rule("Guarda as senhas de um jeito que dá para reverter", yes_no(flags & 0x10 != 0));
        }
    }
    if ask(3, &mut lockout) {
        let text = if lockout[2] == 0 { tr("nunca") } else { fill("depois de {0} senhas erradas em {1}, por {2}", &[&lockout[2].to_string(), &span(lockout[1]), &span(lockout[0])]) };
        rule("A conta é bloqueada", text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contas() {
        let mut user = [0u32; 29];
        (user[2], user[3], user[6], user[15], user[19], user[20]) = (90061, 2, 0x1_0202, u32::MAX, 0, u32::MAX);
        let (state, known) = account(&user);
        assert_eq!(state, "Desativada");
        assert_eq!(known, ["administrador", "nunca entrou", "a senha não vence", "senha trocada há 1 d 01:01:01"]);
        (user[3], user[6], user[13], user[20]) = (1, 0x210, 1_000_000_000, 7);
        assert_eq!((account(&user).0, account(&user).1.len()), ("Bloqueada por senhas erradas", 2));
    }

    #[test]
    fn de_onde_veio() {
        assert_eq!(client_address(&[2, 0, 0, 0, 0, 0, 10, 0, 0, 7, 0, 0]), "10.0.0.7");
        assert_eq!(client_address(&[0; 24]), "");
        assert_eq!(client_address(&[2, 0]), "");
        assert_eq!(span(u32::MAX), "nunca");
    }
}
