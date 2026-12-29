//! Quem usa o computador: as sessões abertas e, lidas noutra thread, as contas, os grupos,
//! as pastas de cada um, os logons sem sessão, o histórico de entradas, as regras das
//! senhas, os direitos de cada conta e as áreas de trabalho.
//!
//! As linhas que não são sessões têm a chave começando por um assunto e uma barra
//! ("account\\…"): a de uma sessão é só o número dela.

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, LPARAM, LUID};
use windows::Win32::NetworkManagement::NetManagement::{
    FILTER_NORMAL_ACCOUNT, LOCALGROUP_INFO_1, LOCALGROUP_MEMBERS_INFO_2, NetApiBufferFree, NetLocalGroupEnum, NetLocalGroupGetMembers, NetUserEnum, NetUserGetInfo, NetUserModalsGet, USER_INFO_3,
    USER_INFO_24, USER_MODALS_INFO_0, USER_MODALS_INFO_2, USER_MODALS_INFO_3,
};
use windows::Win32::Security::Authentication::Identity::{
    LSA_ENUMERATION_INFORMATION, LSA_HANDLE, LSA_OBJECT_ATTRIBUTES, LSA_UNICODE_STRING, LsaClose, LsaEnumerateAccountsWithUserRight, LsaEnumerateLogonSessions, LsaFreeMemory, LsaFreeReturnBuffer,
    LsaGetLogonSessionData, LsaOpenPolicy, SECURITY_LOGON_SESSION_DATA,
};
use windows::Win32::Security::{LookupPrivilegeDisplayNameW, PSID};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_WOW64_64KEY};
use windows::Win32::System::RemoteDesktop::{
    WTS_CLIENT_ADDRESS, WTS_CLIENT_DISPLAY, WTS_INFO_CLASS, WTS_SESSION_INFOW, WTSActive, WTSClientAddress, WTSClientBuildNumber, WTSClientDirectory, WTSClientDisplay, WTSClientName, WTSClientProtocolType,
    WTSConnected, WTSDisconnected, WTSEnumerateSessionsW, WTSFreeMemory, WTSINFOEXW, WTSINFOW, WTSQuerySessionInformationW, WTSSessionInfo, WTSSessionInfoEx, WTSUserName,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CloseWindowStation, DESKTOP_CONTROL_FLAGS, EnumDesktopsW, EnumWindowStationsW, GetProcessWindowStation, GetUserObjectInformationW, OpenDesktopW, OpenWindowStationW, UOI_HEAPSIZE, UOI_IO, UOI_NAME,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

use crate::metrics::Metrics;
use crate::perf::{bytes, thousands};
use crate::process::local_time;
use crate::sections::{Data, Key, Row, Step, current_session, expand, own, pwstr, text};
use crate::services::{account_name, sid_text};
use crate::ui::wide;

/// As colunas que os menus e os filtros procuram pelo número.
pub const CELL_STATE: usize = 2;
#[cfg(test)]
const CELL_NOTES: usize = 27;
const COLUMNS: usize = 28;

/// Uma linha da página, com os nomes no lugar dos números das colunas.
#[derive(Default, Clone)]
struct Line {
    key: String,
    icon: String,
    user: String,
    id: String,
    state: String,
    client: String,
    session: String,
    domain: String,
    logon: String,
    connected: String,
    idle: String,
    processes: String,
    cpu: String,
    memory: String,
    disconnected: String,
    address: String,
    protocol: String,
    screen: String,
    build: String,
    folder: String,
    received: String,
    sent: String,
    locked: String,
    full_name: String,
    last_logon: String,
    password: String,
    profile: String,
    size: String,
    sid: String,
    notes: Vec<String>,
}

impl Line {
    fn row(self, group: usize) -> Row {
        let cells: [String; COLUMNS] = [
            self.user, self.id, self.state, self.client, self.session, self.domain, self.logon, self.connected, self.idle, self.processes, self.cpu, self.memory, self.disconnected, self.address,
            self.protocol, self.screen, self.build, self.folder, self.received, self.sent, self.locked, self.full_name, self.last_logon, self.password, self.profile, self.size, self.sid, self.notes.join("; "),
        ];
        Row { key: self.key, cells: cells.to_vec(), icon: self.icon, group }
    }
}

// --- As sessões --------------------------------------------------------------------------------

/// A duração da coluna "Ocioso há", como horas:minutos:segundos. Os dígitos
/// lidos em sequência crescem com o tempo, e é assim que a tabela ordena as
/// colunas numéricas.
fn idle_text(seconds: u64) -> String {
    format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// Há quanto tempo não há teclado nem mouse nesta sessão, em segundos.
pub(crate) fn own_idle_seconds() -> Option<u64> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        GetLastInputInfo(&mut info).as_bool().then(|| {
            // O contador de 32 bits dá a volta a cada 49 dias: a subtração acompanha.
            (windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(info.dwTime) / 1000) as u64
        })
    }
}

/// O que o serviço de sessões responde, se tem ao menos `least` bytes.
fn ask_session<T>(session: u32, class: WTS_INFO_CLASS, least: usize, read: impl Fn(*const u8) -> T) -> Option<T> {
    let (mut buffer, mut bytes) = (PWSTR::null(), 0u32);
    unsafe {
        WTSQuerySessionInformationW(None, session, class, &mut buffer, &mut bytes).ok()?;
        let found = (!buffer.is_null() && bytes as usize >= least).then(|| read(buffer.0 as *const u8));
        WTSFreeMemory(buffer.0 as *mut c_void);
        found
    }
}

/// Quando cada sessão com alguém entrou (FILETIME).
pub fn entries() -> Vec<(u32, i64)> {
    let mut out = Vec::new();
    // SAFETY: a lista é do Windows, lida até `count` e devolvida.
    unsafe {
        let (mut sessions, mut count) = (std::ptr::null_mut::<WTS_SESSION_INFOW>(), 0u32);
        if WTSEnumerateSessionsW(None, 0, 1, &mut sessions, &mut count).is_ok() {
            for session in std::slice::from_raw_parts(sessions, count as usize) {
                let info = ask_session(session.SessionId, WTSSessionInfo, size_of::<WTSINFOW>(), |data| std::ptr::read_unaligned(data as *const WTSINFOW));
                out.extend(info.map(|info| (session.SessionId, info.LogonTime)));
            }
            WTSFreeMemory(sessions as *mut c_void);
        }
    }
    out
}

/// O endereço de quem se conectou: o IPv4 vem dois bytes adiante, o IPv6 desde o começo.
fn client_address(family: u32, address: &[u8; 20]) -> String {
    match family {
        2 if address[2..6] != [0; 4] => Ipv4Addr::new(address[2], address[3], address[4], address[5]).to_string(),
        23 => {
            let mut whole = [0; 16];
            whole.copy_from_slice(&address[..16]);
            if whole == [0; 16] { String::new() } else { Ipv6Addr::from(whole).to_string() }
        }
        _ => String::new(),
    }
}

/// O Windows 7 troca os dois valores (um defeito que a documentação admite).
fn locked(flags: i32, windows_7: bool) -> &'static str {
    match (flags, windows_7) {
        (0, false) | (1, true) => "Sim",
        (1, false) | (0, true) => "Não",
        _ => "",
    }
}

/// A tela de quem se conectou. As cores vêm por um código, não pelo número de bits.
fn screen(width: u32, height: u32, depth: u32) -> String {
    let bits = match depth {
        1 => 4,
        2 => 8,
        4 => 16,
        8 | 24 => 24,
        16 => 15,
        32 => 32,
        _ => return format!("{width} × {height}"),
    };
    format!("{width} × {height}, {bits} bits")
}

fn session_lines(m: &Metrics) -> Vec<Line> {
    let mut lines = Vec::new();
    let own = current_session();
    unsafe {
        let (mut sessions, mut count) = (std::ptr::null_mut::<WTS_SESSION_INFOW>(), 0u32);
        if WTSEnumerateSessionsW(None, 0, 1, &mut sessions, &mut count).is_err() {
            return lines;
        }
        for session in std::slice::from_raw_parts(sessions, count as usize) {
            let id = session.SessionId;
            let words = |class| ask_session(id, class, 2, |data| pwstr(PWSTR(data as *mut u16))).unwrap_or_default();
            let user = words(WTSUserName);
            if user.is_empty() {
                continue; // sessões de serviço e de espera de logon
            }
            let state = match session.State {
                s if s == WTSActive => "Ativo",
                s if s == WTSConnected => "Conectado",
                s if s == WTSDisconnected => "Desconectado",
                _ => "Inativo",
            };
            // Domínio, horários (logon, conexão, última entrada) e o que passou pela rede.
            let info = ask_session(id, WTSSessionInfo, size_of::<WTSINFOW>(), |data| std::ptr::read_unaligned(data as *const WTSINFOW));
            let time = |pick: fn(&WTSINFOW) -> i64| info.as_ref().map_or(String::new(), |info| local_time(pick(info)));
            // A sessão em que o programa roda sabe da própria ociosidade na
            // hora; as outras, pelo horário da última entrada (o Windows nem
            // sempre o preenche em sessões locais).
            let idle = if id == own {
                own_idle_seconds()
            } else {
                info.as_ref().filter(|info| info.LastInputTime > 0 && info.CurrentTime >= info.LastInputTime).map(|info| ((info.CurrentTime - info.LastInputTime) / 10_000_000) as u64)
            };
            // O que a sessão está gastando, somado dos processos dela.
            let (mut processes, mut cpu, mut memory) = (0u32, 0f32, 0u64);
            for p in m.procs.values().filter(|p| p.ended.is_none() && p.session == id) {
                processes += 1;
                cpu += p.cpu;
                memory += p.working_set;
            }
            let remote = ask_session(id, WTSClientProtocolType, 2, |data| std::ptr::read_unaligned(data as *const u16)).unwrap_or(0) == 2;
            // Na tela do próprio computador não há cliente: os números viriam zerados.
            let far = |value: String| if remote { value } else { String::new() };
            let traffic = |pick: fn(&WTSINFOW) -> u32| far(info.as_ref().map(pick).filter(|total| *total != 0).map_or(String::new(), |total| bytes(total as f64)));
            let flags = ask_session(id, WTSSessionInfoEx, size_of::<WTSINFOEXW>(), |data| std::ptr::read_unaligned(data as *const WTSINFOEXW)).filter(|info| info.Level == 1).map(|info| info.Data.WTSInfoExLevel1.SessionFlags);
            let used = |value: String| if processes == 0 { String::new() } else { value };
            lines.push(Line {
                key: id.to_string(),
                user,
                id: id.to_string(),
                state: state.to_string(),
                client: words(WTSClientName),
                session: pwstr(session.pWinStationName),
                domain: info.as_ref().map_or(String::new(), |info| text(&info.Domain)),
                logon: time(|info| info.LogonTime),
                connected: time(|info| info.ConnectTime),
                idle: idle.map_or(String::new(), idle_text),
                processes: used(processes.to_string()),
                cpu: used(format!("{cpu:.0}")),
                memory: used(thousands(memory / 1024)),
                disconnected: if session.State == WTSDisconnected { time(|info| info.DisconnectTime) } else { String::new() },
                address: far(ask_session(id, WTSClientAddress, size_of::<WTS_CLIENT_ADDRESS>(), |data| std::ptr::read_unaligned(data as *const WTS_CLIENT_ADDRESS)).map_or(String::new(), |a| client_address(a.AddressFamily, &a.Address))),
                protocol: if remote { "Área de trabalho remota".to_string() } else { "Neste computador".to_string() },
                screen: far(ask_session(id, WTSClientDisplay, size_of::<WTS_CLIENT_DISPLAY>(), |data| std::ptr::read_unaligned(data as *const WTS_CLIENT_DISPLAY)).filter(|d| d.HorizontalResolution != 0).map_or(String::new(), |d| screen(d.HorizontalResolution, d.VerticalResolution, d.ColorDepth))),
                build: far(ask_session(id, WTSClientBuildNumber, 4, |data| std::ptr::read_unaligned(data as *const u32)).filter(|build| *build != 0).map_or(String::new(), |build| build.to_string())),
                folder: far(words(WTSClientDirectory)),
                received: traffic(|info| info.IncomingBytes),
                sent: traffic(|info| info.OutgoingBytes),
                locked: flags.map_or(String::new(), |flags| locked(flags, crate::compat::version() == (6, 1)).to_string()),
                ..Default::default()
            });
        }
        WTSFreeMemory(sessions as *mut c_void);
    }
    lines
}

// --- Contas e grupos ------------------------------------------------------------------------------

/// Uma resposta do NetApi, devolvida ao Windows no fim.
struct Answer(*mut u8);

impl Drop for Answer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { NetApiBufferFree(Some(self.0 as *const c_void)) };
        }
    }
}

impl Answer {
    /// Os itens da resposta. `T` é o do nível pedido.
    unsafe fn items<T>(&self, count: u32) -> &[T] {
        if self.0.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(self.0 as *const T, count as usize) } }
    }
}

/// O máximo que o NetApi devolve de uma vez: tudo.
const ALL: u32 = u32::MAX;
/// O que ele escreve onde não há prazo.
const FOREVER: u32 = u32::MAX;

unsafe fn sid_bytes(sid: PSID) -> Vec<u8> {
    if sid.is_invalid() {
        return Vec::new();
    }
    // Revisão, quantas partes, seis bytes da autoridade e quatro por parte.
    unsafe {
        let count = *(sid.0 as *const u8).add(1) as usize;
        std::slice::from_raw_parts(sid.0 as *const u8, 8 + 4 * count).to_vec()
    }
}

/// O SID de uma conta deste computador: o dele com mais uma parte no fim.
fn with_part(computer: &[u8], part: u32) -> Vec<u8> {
    if computer.len() < 8 {
        return Vec::new();
    }
    let mut sid = computer.to_vec();
    sid[1] += 1;
    sid.extend(part.to_le_bytes());
    sid
}

/// "S-1-5-…" de volta a bytes.
fn parse_sid(text: &str) -> Option<Vec<u8>> {
    let mut parts = text.strip_prefix("S-")?.split('-');
    let revision: u8 = parts.next()?.parse().ok()?;
    let authority: u64 = parts.next()?.parse().ok()?;
    let rest = parts.map(|part| part.parse::<u32>().ok()).collect::<Option<Vec<_>>>()?;
    let mut sid = vec![revision, u8::try_from(rest.len()).ok()?];
    sid.extend(&authority.to_be_bytes()[2..]);
    sid.extend(rest.iter().flat_map(|part| part.to_le_bytes()));
    Some(sid)
}

fn computer_sid() -> Vec<u8> {
    let mut answer = Answer(std::ptr::null_mut());
    unsafe {
        if NetUserModalsGet(PCWSTR::null(), 2, &mut answer.0) != 0 {
            return Vec::new();
        }
        answer.items::<USER_MODALS_INFO_2>(1).first().map_or(Vec::new(), |info| sid_bytes(info.usrmod2_domain_id))
    }
}

/// Um grupo deste computador e quem está nele.
#[derive(Clone)]
struct Group {
    name: String,
    comment: String,
    /// O nome, o SID e o tipo de cada um.
    members: Vec<(String, String, i32)>,
}

fn groups() -> Vec<Group> {
    let mut answer = Answer(std::ptr::null_mut());
    let (mut count, mut total) = (0, 0);
    unsafe {
        // 234: há mais do que coube, e o que veio vale.
        if !matches!(NetLocalGroupEnum(PCWSTR::null(), 1, &mut answer.0, ALL, &mut count, &mut total, None), 0 | 234) {
            return Vec::new();
        }
        answer
            .items::<LOCALGROUP_INFO_1>(count)
            .iter()
            .map(|group| {
                let mut inside = Answer(std::ptr::null_mut());
                let (mut count, mut total) = (0, 0);
                let found = matches!(NetLocalGroupGetMembers(PCWSTR::null(), group.lgrpi1_name, 2, &mut inside.0, ALL, &mut count, &mut total, None), 0 | 234);
                let members = if found { inside.items::<LOCALGROUP_MEMBERS_INFO_2>(count) } else { &[] };
                Group {
                    name: pwstr(group.lgrpi1_name),
                    comment: pwstr(group.lgrpi1_comment),
                    members: members.iter().map(|member| (pwstr(member.lgrmi2_domainandname), sid_text(&sid_bytes(member.lgrmi2_sid)), member.lgrmi2_sidusage.0)).collect(),
                }
            })
            .collect()
    }
}

/// O que os números do Windows dizem de uma conta: o estado e o resto, em frases.
fn account_notes(flags: u32, part: u32, administrator: bool) -> (&'static str, Vec<String>) {
    let state = if flags & 0x2 != 0 { "Desativada" } else if flags & 0x10 != 0 { "Bloqueada" } else { "Ativa" };
    let notes = [
        (administrator, "administrador"),
        (part == 500, "a conta de administrador que vem com o Windows"),
        (part == 501, "a conta de convidado do Windows"),
        (matches!(part, 503 | 504), "conta interna do Windows"),
        (flags & 0x20 != 0, "pode não ter senha"),
        (flags & 0x40 != 0, "não pode trocar a própria senha"),
        (flags & 0x1_0000 != 0, "a senha não vence"),
    ];
    (state, notes.iter().filter(|(is, _)| *is).map(|(_, note)| note.to_string()).collect())
}

/// Segundos desde 1970, como o NetApi conta, no horário daqui.
fn from_1970(seconds: u64) -> String {
    local_time(seconds as i64 * 10_000_000 + 116_444_736_000_000_000)
}

/// As horas da semana em que uma conta pode entrar: 21 bytes, um bit por hora, a partir do
/// domingo à meia-noite de Greenwich. "" = a qualquer hora. `offset`: os minutos daqui até lá.
fn allowed_hours(bits: &[u8], offset: i32) -> Option<String> {
    const WEEK: i32 = 7 * 24 * 60;
    if bits.iter().all(|byte| *byte == 0xFF) {
        return None;
    }
    if bits.iter().all(|byte| *byte == 0) {
        return Some("não pode entrar em horário nenhum".to_string());
    }
    // De quinze em quinze minutos: há lugares com meia hora, e com três quartos, de diferença.
    let mut open = [[false; 96]; 7];
    for hour in (0..168).filter(|hour| bits.get(hour / 8).is_some_and(|byte| byte >> (hour % 8) & 1 != 0)) {
        for quarter in 0..4 {
            let at = (hour as i32 * 60 + quarter * 15 + offset).rem_euclid(WEEK) as usize / 15;
            open[at / 96][at % 96] = true;
        }
    }
    let mut groups: Vec<(i16, String)> = Vec::new();
    // A semana começa na segunda.
    for day in [1, 2, 3, 4, 5, 6, 0] {
        let edge = |at: usize| at == 0 || !open[day][at - 1];
        let clock = |at: usize| format!("{:02}:{:02}", at / 4, at % 4 * 15);
        let ranges: Vec<String> = (0..96).filter(|at| open[day][*at] && edge(*at)).map(|from| format!("{}–{}", clock(from), clock((from..96).find(|at| !open[day][*at]).unwrap_or(96)))).collect();
        if ranges.is_empty() {
            continue;
        }
        let ranges = ranges.join(", ");
        match groups.iter_mut().find(|(_, known)| *known == ranges) {
            Some((days, _)) => *days |= 1 << day,
            None => groups.push((1 << day, ranges)),
        }
    }
    Some(format!("só pode entrar em: {}", groups.iter().map(|(days, ranges)| format!("{} {ranges}", crate::schtasks::weekdays(*days))).collect::<Vec<_>>().join(" / ")))
}

/// Os minutos que a hora daqui está à frente da de Greenwich, agora.
fn zone() -> i32 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut found = TIME_ZONE_INFORMATION::default();
    // 2 = no horário de verão.
    let summer = unsafe { GetTimeZoneInformation(&mut found) } == 2;
    -(found.Bias + if summer { found.DaylightBias } else { found.StandardBias })
}

/// As contas que alguém tirou da tela de entrada: o nome com o valor zero.
fn hidden_accounts() -> Vec<String> {
    let list = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon\\SpecialAccounts\\UserList";
    crate::facts::local(list).map(|key| key.values()).unwrap_or_default().into_iter().filter(|(_, kind, data)| *kind == 4 && data[..] == [0; 4]).map(|(name, ..)| name).collect()
}

/// As contas (pelo SID) que têm um PIN neste computador (Windows 10 em diante). O PIN em si
/// não está ali: só o cadastro dele.
fn with_pin() -> Vec<String> {
    crate::facts::local("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Authentication\\LogonUI\\NgcPin\\Credentials").map(|key| key.subkeys()).unwrap_or_default()
}

fn accounts(administrators: &[String], groups: &[Group]) -> Vec<Line> {
    let computer = computer_sid();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let (hidden, pins, zone) = (hidden_accounts(), with_pin(), zone());
    let (mut lines, mut resume) = (Vec::new(), 0u32);
    loop {
        let mut answer = Answer(std::ptr::null_mut());
        let (mut count, mut total) = (0, 0);
        let result = unsafe { NetUserEnum(PCWSTR::null(), 3, FILTER_NORMAL_ACCOUNT, &mut answer.0, ALL, &mut count, &mut total, Some(&mut resume)) };
        if !matches!(result, 0 | 234) {
            break;
        }
        for info in unsafe { answer.items::<USER_INFO_3>(count) } {
            let name = unsafe { pwstr(info.usri3_name) };
            let part = info.usri3_user_id;
            let sid = sid_text(&with_part(&computer, part));
            let (state, mut notes) = account_notes(info.usri3_flags.0, part, administrators.contains(&sid));
            if info.usri3_password_expired != 0 {
                notes.push("precisa trocar a senha para entrar".to_string());
            }
            if let Some(identity) = internet_identity(&name) {
                notes.push(if identity.is_empty() { "entra com uma conta da Microsoft".to_string() } else { format!("entra com a conta da Microsoft {identity}") });
            }
            if pins.iter().any(|known| !sid.is_empty() && known.eq_ignore_ascii_case(&sid)) {
                notes.push("tem um PIN do Windows Hello neste computador".to_string());
            }
            if hidden.iter().any(|known| known.eq_ignore_ascii_case(&name)) {
                notes.push("não aparece na tela de entrada".to_string());
            }
            // Uma hora por bit, se são as 168 da semana.
            if info.usri3_units_per_week == 168 && !info.usri3_logon_hours.is_null() {
                notes.extend(allowed_hours(unsafe { std::slice::from_raw_parts(info.usri3_logon_hours, 21) }, zone));
            }
            let mut extra = |text: PWSTR, note: fn(&str) -> String| {
                let text = if text.is_null() { String::new() } else { unsafe { pwstr(text) } };
                if !text.trim().is_empty() {
                    notes.push(note(text.trim()));
                }
            };
            extra(info.usri3_workstations, |text| format!("só entra nestes computadores: {}", text.split([',', ' ']).filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ")));
            extra(info.usri3_script_path, |text| format!("roda o script {text} ao entrar"));
            extra(info.usri3_home_dir, |text| format!("a pasta pessoal dela é {text}"));
            extra(info.usri3_profile, |text| format!("o perfil dela vem de {text}"));
            if info.usri3_acct_expires != FOREVER {
                notes.push(format!("a conta vence em {}", from_1970(info.usri3_acct_expires as u64)));
            }
            if info.usri3_num_logons != 0 && info.usri3_num_logons != u32::MAX {
                notes.push(if info.usri3_num_logons == 1 { "entrou 1 vez".to_string() } else { format!("entrou {} vezes", thousands(info.usri3_num_logons as u64)) });
            }
            if info.usri3_bad_pw_count != 0 && info.usri3_bad_pw_count != u32::MAX {
                notes.push(if info.usri3_bad_pw_count == 1 { "1 senha errada desde a última certa".to_string() } else { format!("{} senhas erradas desde a última certa", info.usri3_bad_pw_count) });
            }
            // Quem está num grupo também aparece sob ele; aqui, todos os de uma conta de uma vez.
            let inside: Vec<&str> = groups.iter().filter(|group| !sid.is_empty() && group.members.iter().any(|(_, member, _)| *member == sid)).map(|group| group.name.as_str()).collect();
            match inside[..] {
                [] => {}
                [only] => notes.push(format!("no grupo {only}")),
                _ => notes.push(format!("nos grupos {}", inside.join(", "))),
            }
            let comment = unsafe { pwstr(info.usri3_comment) };
            if !comment.is_empty() {
                notes.push(comment);
            }
            lines.push(Line {
                key: format!("account\\{part}"),
                user: name,
                id: part.to_string(),
                state: state.to_string(),
                full_name: unsafe { pwstr(info.usri3_full_name) },
                last_logon: if info.usri3_last_logon == 0 { "nunca".to_string() } else { from_1970(info.usri3_last_logon as u64) },
                // De uma conta que nunca teve senha não há o que contar.
                password: if info.usri3_password_age == 0 { String::new() } else { from_1970(now.saturating_sub(info.usri3_password_age as u64)) },
                sid,
                notes,
                ..Default::default()
            });
        }
        if result == 0 || count == 0 || lines.len() > 5000 {
            break;
        }
    }
    lines
}

/// A conta da Microsoft por trás de uma conta daqui (Windows 8 em diante).
fn internet_identity(name: &str) -> Option<String> {
    if crate::compat::version() < (6, 2) {
        return None;
    }
    let mut answer = Answer(std::ptr::null_mut());
    unsafe {
        if NetUserGetInfo(PCWSTR::null(), PCWSTR(wide(name).as_ptr()), 24, &mut answer.0) != 0 {
            return None;
        }
        answer.items::<USER_INFO_24>(1).first().filter(|info| info.usri24_internet_identity.as_bool()).map(|info| pwstr(info.usri24_internet_principal_name))
    }
}

/// De que tipo é quem está num grupo.
fn member_kind(kind: i32) -> &'static str {
    match kind {
        1 => "Conta",
        2 | 4 => "Grupo",
        5 => "Do próprio Windows",
        6 => "Conta excluída",
        9 => "Computador",
        _ => "Desconhecida",
    }
}

fn group_lines(groups: &[Group]) -> Vec<Line> {
    let mut lines = Vec::new();
    for group in groups {
        lines.push(Line {
            key: format!("group\\{}", group.name),
            user: group.name.clone(),
            state: match group.members.len() {
                0 => "Vazio".to_string(),
                1 => "1 membro".to_string(),
                count => format!("{count} membros"),
            },
            notes: Some(group.comment.clone()).filter(|text| !text.is_empty()).into_iter().collect(),
            ..Default::default()
        });
        for (name, sid, kind) in &group.members {
            lines.push(Line {
                key: format!("member\\{}\\{sid}", group.name),
                user: if name.is_empty() { sid.clone() } else { name.clone() },
                state: member_kind(*kind).to_string(),
                sid: sid.clone(),
                ..Default::default()
            });
        }
    }
    lines
}

// --- As pastas de cada um -----------------------------------------------------------------------------

/// Os tamanhos já medidos, por pasta: só a pedido, porque é preciso percorrer tudo.
/// `None` = medindo.
static SIZES: Mutex<Option<HashMap<String, Option<u64>>>> = Mutex::new(None);

fn sizes() -> std::sync::MutexGuard<'static, Option<HashMap<String, Option<u64>>>> {
    SIZES.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Mede a pasta de um perfil noutra thread; o resultado aparece na coluna do tamanho.
pub fn measure(folder: &str) {
    let folder = folder.to_string();
    {
        let mut all = sizes();
        // Já está sendo medida: não se começa de novo.
        if all.get_or_insert_with(HashMap::new).insert(folder.clone(), None) == Some(None) {
            return;
        }
    }
    std::thread::spawn(move || {
        let size = crate::devices::folder_size(std::path::Path::new(&folder));
        sizes().get_or_insert_with(HashMap::new).insert(folder, Some(size));
    });
}

/// O tamanho de uma pasta que alguém mandou medir: `Some(None)` enquanto se mede.
pub fn measured(folder: &str) -> Option<Option<u64>> {
    sizes().as_ref()?.get(folder).copied()
}

/// A pasta do perfil de uma linha ("" se ela não é de um perfil).
pub fn profile_folder(key: &str, cells: &[String]) -> String {
    if key.starts_with("profile\\") { cells.get(24).cloned().unwrap_or_default() } else { String::new() }
}

/// O que as marcas de um perfil dizem dele.
fn profile_notes(state: u32, exists: bool, orphan: bool, copy: bool) -> Vec<String> {
    [
        (state & 0x800 != 0, "perfil temporário: o verdadeiro não abriu, e o que se grava nele se perde"),
        (state & 0x1 != 0, "perfil obrigatório: nada do que se muda fica gravado"),
        (state & 0x80 != 0, "perfil de convidado"),
        (copy, "cópia de um perfil que não abriu"),
        (!exists, "a pasta não existe mais"),
        (orphan, "a conta não existe mais"),
    ]
    .iter()
    .filter(|(is, _)| *is)
    .map(|(_, note)| note.to_string())
    .collect()
}

fn profiles() -> Vec<Line> {
    const LIST: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList";
    let Some(list) = Key::open(HKEY_LOCAL_MACHINE, LIST, KEY_WOW64_64KEY) else { return Vec::new() };
    let mut lines = Vec::new();
    for id in list.subkeys() {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, &format!("{LIST}\\{id}"), KEY_WOW64_64KEY) else { continue };
        let sid = id.trim_end_matches(".bak");
        let folder = expand(&key.text("ProfileImagePath"));
        if folder.is_empty() {
            continue;
        }
        let name = parse_sid(sid).map_or(sid.to_string(), |bytes| account_name(&bytes));
        // O registro da conta só está aberto enquanto o perfil está em uso.
        let loaded = Key::open(HKEY_USERS, sid, KEY_WOW64_64KEY).is_some() && sid == id;
        let time = |name: &str| (key.dword(&format!("{name}High")).unwrap_or(0) as i64) << 32 | key.dword(&format!("{name}Low")).unwrap_or(0) as i64;
        let exists = std::path::Path::new(&*crate::compat::native(&folder)).is_dir();
        let (opened, closed) = (local_time(time("LocalProfileLoadTime")), local_time(time("LocalProfileUnloadTime")));
        let mut notes = profile_notes(key.dword("State").unwrap_or(0), exists, name == sid, sid != id);
        if loaded && !opened.is_empty() {
            notes.push(format!("aberto em {opened}"));
        } else if !closed.is_empty() {
            notes.push(format!("usado até {closed}"));
        }
        lines.push(Line {
            key: format!("profile\\{id}"),
            icon: if exists { folder.clone() } else { String::new() },
            user: name,
            state: if loaded { "Em uso" } else { "Fora de uso" }.to_string(),
            profile: folder,
            sid: sid.to_string(),
            notes,
            ..Default::default()
        });
    }
    lines
}

// --- Logons ---------------------------------------------------------------------------------------------

fn logon_type(kind: u32) -> &'static str {
    match kind {
        0 => "Do próprio Windows",
        2 => "No computador",
        3 => "Pela rede",
        4 => "Tarefa agendada",
        5 => "Serviço",
        7 => "Desbloqueio",
        8 => "Pela rede, com a senha sem proteção",
        9 => "Com as credenciais de outra conta",
        10 => "Área de trabalho remota",
        11 => "No computador, com a senha guardada nele",
        12 => "Área de trabalho remota, com a senha guardada",
        13 => "Desbloqueio, com a senha guardada",
        _ => "Outro",
    }
}

fn lsa_text(text: &LSA_UNICODE_STRING) -> String {
    if text.Buffer.is_null() { String::new() } else { String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text.Buffer.0, text.Length as usize / 2) }) }
}

/// Todos os logons abertos, com sessão ou sem (rede, tarefas, serviços).
fn logons() -> Vec<Line> {
    let mut lines = Vec::new();
    unsafe {
        let (mut count, mut list) = (0u32, std::ptr::null_mut::<LUID>());
        if LsaEnumerateLogonSessions(&mut count, &mut list).is_err() || list.is_null() {
            return lines;
        }
        for id in std::slice::from_raw_parts(list, count as usize) {
            let mut data = std::ptr::null_mut::<SECURITY_LOGON_SESSION_DATA>();
            if LsaGetLogonSessionData(id, &mut data).is_err() || data.is_null() {
                continue;
            }
            // Sem o tamanho esperado, seria outra versão da ficha.
            if (*data).Size as usize >= std::mem::offset_of!(SECURITY_LOGON_SESSION_DATA, UserFlags) {
                let info = &*data;
                let whole = info.Size as usize >= size_of::<SECURITY_LOGON_SESSION_DATA>();
                let (user, package, server) = (lsa_text(&info.UserName), lsa_text(&info.AuthenticationPackage), lsa_text(&info.LogonServer));
                let mut notes = Vec::new();
                if !package.is_empty() {
                    notes.push(format!("conferido por {package}"));
                }
                if !server.is_empty() {
                    notes.push(format!("no servidor {server}"));
                }
                if whole && info.LastLogonInfo.FailedAttemptCountSinceLastSuccessfulLogon != 0 {
                    let count = info.LastLogonInfo.FailedAttemptCountSinceLastSuccessfulLogon;
                    notes.push(if count == 1 { "1 senha errada antes desta entrada".to_string() } else { format!("{count} senhas erradas antes desta entrada") });
                }
                let upn = lsa_text(&info.Upn);
                if !upn.is_empty() {
                    notes.push(upn);
                }
                let sid = sid_text(&sid_bytes(info.Sid));
                lines.push(Line {
                    key: format!("logon\\{:08X}{:08X}", id.HighPart, id.LowPart),
                    user: if !user.is_empty() { user } else if !sid.is_empty() { sid.clone() } else { own("Sem nome") },
                    id: info.Session.to_string(),
                    state: logon_type(info.LogonType).to_string(),
                    domain: lsa_text(&info.LogonDomain),
                    logon: local_time(info.LogonTime),
                    last_logon: if whole { local_time(info.LastLogonInfo.LastSuccessfulLogon) } else { String::new() },
                    password: if whole { local_time(info.PasswordLastSet) } else { String::new() },
                    sid,
                    notes,
                    ..Default::default()
                });
            }
            let _ = LsaFreeReturnBuffer(data as *const c_void);
        }
        let _ = LsaFreeReturnBuffer(list as *const c_void);
    }
    lines
}

// --- Histórico de entradas ----------------------------------------------------------------------------------

/// Por que uma tentativa falhou, pelo código do Windows.
fn failure(status: &str, detail: &str) -> String {
    let code = |text: &str| u32::from_str_radix(text.trim_start_matches("0x"), 16).unwrap_or(0);
    // O detalhe é o mais preciso; sem ele vale o geral.
    let code = Some(code(detail)).filter(|code| *code != 0).unwrap_or(code(status));
    let known = match code {
        0xC000_0064 => "a conta não existe",
        0xC000_006A => "senha errada",
        0xC000_006D => "nome ou senha errados",
        0xC000_006E => "as restrições da conta não deixam",
        0xC000_006F => "fora do horário permitido",
        0xC000_0070 => "deste computador ela não pode entrar",
        0xC000_0071 | 0xC000_0224 => "a senha venceu",
        0xC000_0072 => "a conta está desativada",
        0xC000_015B => "a conta não tem direito a este tipo de entrada",
        0xC000_0193 => "a conta venceu",
        0xC000_0234 => "a conta está bloqueada",
        0xC000_005E => "nenhum servidor respondeu para conferir a senha",
        0xC000_0192 => "o serviço que confere as senhas estava parado",
        0 => return String::new(),
        _ => return format!("código 0x{code:08X}"),
    };
    known.to_string()
}

/// Um evento do registro de segurança, na linha da página. `None` = não é de uma pessoa.
fn history_line(event: &crate::eventlog::Event) -> Option<Line> {
    let (user, domain, sid) = (event.get("TargetUserName"), event.get("TargetDomainName"), event.get("TargetUserSid"));
    // As contas que o Windows cria para desenhar a tela entram a cada sessão, e as dos
    // computadores terminam em "$".
    if user.is_empty() && event.id != 4625 || sid.starts_with("S-1-5-90-") || sid.starts_with("S-1-5-96-") || user.ends_with('$') {
        return None;
    }
    let kind: u32 = event.get("LogonType").parse().unwrap_or(u32::MAX);
    let mut notes = Vec::new();
    let state = match event.id {
        4624 => logon_type(kind),
        4625 => {
            let why = failure(event.get("Status"), event.get("SubStatus"));
            if !why.is_empty() {
                notes.push(why);
            }
            logon_type(kind)
        }
        4647 => "Saiu",
        4740 => "Bloqueada",
        4800 => "Bloqueou a tela",
        4801 => "Desbloqueou a tela",
        _ => return None,
    };
    let program = event.get("ProcessName");
    if event.id == 4625 && !program.is_empty() {
        notes.push(program.to_string());
    }
    Some(Line {
        key: format!("history\\{}\\{}\\{user}\\{state}", event.id, event.time),
        user: if user.is_empty() { own("Sem nome") } else { user.to_string() },
        state: state.to_string(),
        // No bloqueio, o campo do domínio traz o computador de onde vieram os erros.
        client: if event.id == 4740 { domain } else { event.get("WorkstationName") }.to_string(),
        domain: if event.id == 4740 { "" } else { domain }.to_string(),
        logon: event.when(),
        address: Some(event.get("IpAddress")).filter(|address| !matches!(*address, "::1" | "127.0.0.1")).unwrap_or("").to_string(),
        notes,
        ..Default::default()
    })
}

/// O que mudou numa conta ou num grupo, e quem mudou. Os grupos dizem quem entrou ou saiu.
fn change_line(event: &crate::eventlog::Event) -> Option<Line> {
    let target = event.get("TargetUserName");
    let state = match event.id {
        4720 => "Conta criada",
        4722 => "Conta ativada",
        4723 => "Trocou a própria senha",
        4724 => "Senha redefinida",
        4725 => "Conta desativada",
        4726 => "Conta excluída",
        4731 => "Grupo criado",
        4732 => "Posta num grupo",
        4733 => "Tirada de um grupo",
        4734 => "Grupo excluído",
        4767 => "Conta desbloqueada",
        4781 => "Conta com outro nome",
        _ => return None,
    };
    let mut notes = Vec::new();
    let (user, sid) = match event.id {
        4732 | 4733 => {
            notes.push(format!("grupo: {target}"));
            // O nome só vem das contas de um domínio; das daqui, só o SID.
            let (name, sid) = (event.get("MemberName"), event.get("MemberSid"));
            let name = name.split(',').next().unwrap_or("").trim_start_matches("CN=").trim_start_matches("cn=");
            (if name.is_empty() { parse_sid(sid).map_or(sid.to_string(), |bytes| account_name(&bytes)) } else { name.to_string() }, sid)
        }
        4781 => {
            notes.push(format!("antes se chamava {}", event.get("OldTargetUserName")));
            (event.get("NewTargetUserName").to_string(), event.get("TargetSid"))
        }
        _ => (target.to_string(), event.get("TargetSid")),
    };
    let who = event.get("SubjectUserName");
    if !who.is_empty() && event.id != 4723 {
        // O "$" no fim é o do próprio computador: foi o Windows.
        notes.push(if who.ends_with('$') { "pelo próprio Windows".to_string() } else { format!("por {who}") });
    }
    Some(Line {
        key: format!("history\\{}\\{}\\{user}\\{target}", event.id, event.time),
        user: if user.is_empty() { own("Sem nome") } else { user },
        state: state.to_string(),
        domain: event.get("TargetDomainName").to_string(),
        logon: event.when(),
        sid: sid.to_string(),
        notes,
        ..Default::default()
    })
}

const SESSIONS_LOG: &str = "Microsoft-Windows-TerminalServices-LocalSessionManager/Operational";

/// As sessões de quem se conectou de longe, do mais novo ao mais antigo, como vieram os
/// eventos. A saída não diz de onde era: vale o endereço que a mesma sessão tinha.
fn remote_lines(events: &[crate::eventlog::Event]) -> Vec<Line> {
    let mut far: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    for event in events.iter().rev() {
        let (session, address) = (event.get("SessionID"), event.get("Address"));
        let state = match event.id {
            21 => "Entrou",
            23 => "Saiu",
            24 => "Caiu ou se desconectou",
            25 => "Voltou",
            _ => continue,
        };
        // Na tela do próprio computador, o lugar do endereço traz uma palavra, e não um endereço.
        let known: Option<String> = address.split('%').next().and_then(|text| text.parse::<std::net::IpAddr>().ok()).map(|_| address.to_string());
        let address = match (event.id, known) {
            (23, _) => far.remove(session),
            (_, Some(address)) => {
                far.insert(session.to_string(), address.clone());
                Some(address)
            }
            _ => {
                far.remove(session);
                None
            }
        };
        let Some(address) = address else { continue };
        let (domain, user) = event.get("User").split_once('\\').unwrap_or(("", event.get("User")));
        out.push(Line {
            key: format!("history\\remote\\{}\\{}\\{user}\\{session}", event.id, event.time),
            user: if user.is_empty() { own("Sem nome") } else { user.to_string() },
            id: session.to_string(),
            state: state.to_string(),
            domain: domain.to_string(),
            logon: event.when(),
            address,
            ..Default::default()
        });
    }
    out.reverse();
    out
}

#[derive(Default, Clone)]
struct History {
    entered: Vec<Line>,
    refused: Vec<Line>,
    locked: Vec<Line>,
    changed: Vec<Line>,
    /// As sessões remotas têm um registro só delas, que não depende da auditoria.
    remote: Vec<Line>,
    remote_since: String,
    /// "" = o Windows não deixou ler.
    since: String,
}

/// Distingue as chaves iguais.
fn number(seen: &mut HashMap<String, u32>, line: &mut Line) {
    let count = seen.entry(line.key.clone()).or_default();
    *count += 1;
    if *count > 1 {
        line.key.push_str(&format!("\\{count}"));
    }
}

fn history() -> History {
    let read = |what: &str, most: usize| -> Vec<Line> {
        let (events, _) = crate::eventlog::query_within("Security", &format!("*[System[{what}]]"), most, Duration::from_secs(3)).unwrap_or_default();
        let mut lines: Vec<Line> = Vec::new();
        for event in &events {
            let Some(line) = history_line(event) else { continue };
            // A entrada de um administrador é anotada duas vezes: com e sem os poderes.
            if !lines.last().is_some_and(|last| (&last.user, &last.logon, &last.state) == (&line.user, &line.logon, &line.state)) {
                lines.push(line);
            }
        }
        lines
    };
    let people = "(EventID=4624)]] and *[EventData[Data[@Name='LogonType']='2' or Data[@Name='LogonType']='7' or Data[@Name='LogonType']='10' or Data[@Name='LogonType']='11'";
    let network = "(EventID=4624)]] and *[EventData[Data[@Name='LogonType']='3' or Data[@Name='LogonType']='8'";
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut unique = |mut lines: Vec<Line>| {
        lines.iter_mut().for_each(|line| number(&mut seen, line));
        lines
    };
    let remote_since = crate::eventlog::since(SESSIONS_LOG);
    let sessions = crate::eventlog::query_within(SESSIONS_LOG, "*[System[(EventID=21 or EventID=23 or EventID=24 or EventID=25)]]", 600, Duration::from_secs(3)).unwrap_or_default().0;
    let remote = unique(remote_lines(&sessions));
    let since = crate::eventlog::since("Security");
    if since.is_empty() {
        return History { remote, remote_since, ..Default::default() };
    }
    const WORKED: &str = "*[System[band(Keywords,9007199254740992)]]";
    // Só o que deu certo: a tentativa recusada de trocar uma senha leva o mesmo número.
    let ids = [4720, 4722, 4723, 4724, 4725, 4726, 4731, 4732, 4733, 4734, 4767, 4781].map(|id| format!("EventID={id}")).join(" or ");
    let changes = crate::eventlog::query_within("Security", &format!("*[System[({ids})]] and {WORKED}"), 300, Duration::from_secs(3)).unwrap_or_default().0;
    let changed = unique(changes.iter().filter_map(change_line).collect());
    let (refused, locked) = (read("(EventID=4625)", 300), read("(EventID=4740)", 100));
    let mut entered = [read(people, 300), read("(EventID=4647 or EventID=4800 or EventID=4801)", 300)].concat();
    // Pela rede, só as que vieram de outro computador.
    entered.extend(read(network, 600).into_iter().filter(|line| !line.address.is_empty()));
    // Dois eventos iguais no mesmo segundo são duas linhas.
    let [entered, refused, locked] = [entered, refused, locked].map(unique);
    History { entered, refused, locked, changed, remote, remote_since, since }
}

/// O que se diz no lugar de um histórico vazio.
fn nothing(key: &str, name: &str, since: &str) -> Line {
    // As sessões remotas têm registro próprio, que o Windows sempre escreve.
    let audited = key != "remote";
    let unread = if audited { "O Windows não deixou ler o registro de segurança" } else { "O Windows não deixou ler o registro das sessões" };
    let (name, note) = if since.is_empty() { (unread, String::new()) } else { (name, format!("o registro do Windows vem desde {since}")) };
    let mut notes = vec![note, if audited { "só aparece o que a auditoria do Windows está anotando" } else { "" }.to_string()];
    notes.retain(|note| !note.is_empty());
    Line { key: format!("history\\{key}"), user: own(name), notes, ..Default::default() }
}

// --- As regras das senhas ----------------------------------------------------------------------------------

/// Uma regra: o nome, o valor e o que ele quer dizer.
fn rule(name: &str, value: String, note: &str) -> Line {
    Line { key: format!("policy\\{name}"), user: own(name), state: value, notes: Some(note.to_string()).filter(|text| !text.is_empty()).into_iter().collect(), ..Default::default() }
}

fn password_rules(length: u32, oldest: u32, youngest: u32, remembered: u32) -> Vec<Line> {
    let term = |seconds: u32, none: &str| if matches!(seconds, 0 | FOREVER) { none.to_string() } else { crate::services::span(seconds) };
    vec![
        rule("Tamanho mínimo da senha", if length == 0 { "Nenhum".to_string() } else { format!("{length} caracteres") }, if length == 0 { "uma conta pode ficar sem senha" } else { "" }),
        rule("Validade da senha", term(oldest, "Não vence"), ""),
        rule("Espera para trocar de novo a senha", term(youngest, "Nenhuma"), ""),
        rule("Senhas antigas que não podem voltar", if remembered == 0 { "Nenhuma".to_string() } else { remembered.to_string() }, ""),
    ]
}

/// O que o banco das contas diz das senhas, além do que a rede informa.
fn property_rules(flags: u32) -> Vec<Line> {
    const COMPLEX: u32 = 0x1;
    const REVERSIBLE: u32 = 0x10;
    let (complex, reversible) = (flags & COMPLEX != 0, flags & REVERSIBLE != 0);
    vec![
        rule("Exige senha complexa", crate::facts::yes_no(complex).to_string(), if complex { "maiúsculas, minúsculas, números e símbolos, três destes, e sem o nome da conta" } else { "uma senha só de letras, ou só de números, é aceita" }),
        rule("Guarda as senhas de um jeito que dá para reverter", crate::facts::yes_no(reversible).to_string(), if reversible { "quem copiar o banco das contas descobre todas" } else { "" }),
    ]
}

fn lockout_rules(threshold: u32, duration: u32, window: u32) -> Vec<Line> {
    if threshold == 0 {
        return vec![rule("Bloqueio por senha errada", "Desligado".to_string(), "dá para tentar senhas sem limite")];
    }
    let mut out = vec![rule("Bloqueio por senha errada", format!("depois de {threshold} erros"), "")];
    out.push(rule("Duração do bloqueio", if matches!(duration, 0 | FOREVER) { "Até um administrador liberar".to_string() } else { crate::services::span(duration) }, ""));
    out.push(rule("A conta dos erros recomeça depois de", crate::services::span(window), ""));
    out
}

/// Entrar sem perguntar a senha. Diz se ela está gravada às claras, nunca qual é.
fn automatic_logon(on: &str, user: &str, written: bool) -> Line {
    let enabled = on.trim() == "1" && !user.is_empty();
    let mut line = rule("Entrada automática", if enabled { "Ligada" } else { "Desligada" }.to_string(), "");
    if enabled {
        line.notes.push(format!("entra como {user}"));
    }
    if written {
        line.notes.push("há uma senha gravada sem proteção no registro do Windows".to_string());
    }
    line
}

fn policy() -> Vec<Line> {
    let mut lines = Vec::new();
    unsafe {
        let mut answer = Answer(std::ptr::null_mut());
        if NetUserModalsGet(PCWSTR::null(), 0, &mut answer.0) == 0
            && let Some(info) = answer.items::<USER_MODALS_INFO_0>(1).first()
        {
            lines.extend(password_rules(info.usrmod0_min_passwd_len, info.usrmod0_max_passwd_age, info.usrmod0_min_passwd_age, info.usrmod0_password_hist_len));
            // Vale se os números que as duas respostas têm em comum são os mesmos.
            if let Some((length, remembered, flags)) = crate::compat::password_properties(&computer_sid())
                && (u32::from(length), u32::from(remembered)) == (info.usrmod0_min_passwd_len, info.usrmod0_password_hist_len)
            {
                lines.extend(property_rules(flags));
            }
        }
        let mut answer = Answer(std::ptr::null_mut());
        if NetUserModalsGet(PCWSTR::null(), 3, &mut answer.0) == 0
            && let Some(info) = answer.items::<USER_MODALS_INFO_3>(1).first()
        {
            lines.extend(lockout_rules(info.usrmod3_lockout_threshold, info.usrmod3_lockout_duration, info.usrmod3_lockout_observation_window));
        }
    }
    if let Some(key) = Key::open(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon", KEY_WOW64_64KEY) {
        // Do valor da senha só interessa se existe e se tem algo além do zero do fim.
        let written = key.value("DefaultPassword").is_some_and(|(_, data)| data.len() > 2);
        let on = match key.dword("AutoAdminLogon") {
            Some(number) => number.to_string(),
            None => key.text("AutoAdminLogon"),
        };
        lines.push(automatic_logon(&on, &key.text("DefaultUserName"), written));
    }
    lines
}

// --- Direitos -----------------------------------------------------------------------------------------------

/// Os direitos de entrada: destes o Windows não informa o nome por extenso.
const ENTRY_RIGHTS: [(&str, &str); 10] = [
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

const PRIVILEGES: [&str; 36] = [
    "SeAssignPrimaryTokenPrivilege", "SeAuditPrivilege", "SeBackupPrivilege", "SeChangeNotifyPrivilege", "SeCreateGlobalPrivilege", "SeCreatePagefilePrivilege", "SeCreatePermanentPrivilege",
    "SeCreateSymbolicLinkPrivilege", "SeCreateTokenPrivilege", "SeDebugPrivilege", "SeDelegateSessionUserImpersonatePrivilege", "SeEnableDelegationPrivilege", "SeImpersonatePrivilege",
    "SeIncreaseBasePriorityPrivilege", "SeIncreaseQuotaPrivilege", "SeIncreaseWorkingSetPrivilege", "SeLoadDriverPrivilege", "SeLockMemoryPrivilege", "SeMachineAccountPrivilege", "SeManageVolumePrivilege",
    "SeProfileSingleProcessPrivilege", "SeRelabelPrivilege", "SeRemoteShutdownPrivilege", "SeRestorePrivilege", "SeSecurityPrivilege", "SeShutdownPrivilege", "SeSyncAgentPrivilege",
    "SeSystemEnvironmentPrivilege", "SeSystemProfilePrivilege", "SeSystemtimePrivilege", "SeTakeOwnershipPrivilege", "SeTcbPrivilege", "SeTimeZonePrivilege", "SeTrustedCredManAccessPrivilege",
    "SeUndockPrivilege", "SeUnsolicitedInputPrivilege",
];

fn privilege_name(name: &str) -> String {
    let (mut buffer, mut language) = ([0u16; 256], 0);
    let mut size = buffer.len() as u32;
    let found = unsafe { LookupPrivilegeDisplayNameW(PCWSTR::null(), PCWSTR(wide(name).as_ptr()), Some(PWSTR(buffer.as_mut_ptr())), &mut size, &mut language) };
    Some(text(&buffer)).filter(|text| found.is_ok() && !text.is_empty()).unwrap_or_else(|| name.to_string())
}

/// Quem tem cada direito, dado pela política deste computador.
fn rights() -> Vec<Line> {
    /// Ver a política e traduzir os nomes dela.
    const VIEW: u32 = 0x1 | 0x800;
    let mut lines = Vec::new();
    let mut policy = LSA_HANDLE::default();
    if unsafe { LsaOpenPolicy(None, &LSA_OBJECT_ATTRIBUTES::default(), VIEW, &mut policy) }.is_err() {
        return lines;
    }
    let names = ENTRY_RIGHTS.iter().map(|(name, title)| (*name, own(title))).chain(PRIVILEGES.iter().map(|name| (*name, String::new())));
    for (name, title) in names {
        let mut units: Vec<u16> = name.encode_utf16().collect();
        let size = (units.len() * 2) as u16;
        let right = LSA_UNICODE_STRING { Length: size, MaximumLength: size, Buffer: PWSTR(units.as_mut_ptr()) };
        let (mut buffer, mut count) = (std::ptr::null_mut::<c_void>(), 0);
        // Falha quando ninguém tem o direito, ou quando este Windows não o conhece.
        if unsafe { LsaEnumerateAccountsWithUserRight(policy, Some(&right), &mut buffer, &mut count) }.is_err() || buffer.is_null() {
            continue;
        }
        let holders: Vec<Vec<u8>> = unsafe { std::slice::from_raw_parts(buffer as *const LSA_ENUMERATION_INFORMATION, count as usize).iter().map(|item| sid_bytes(item.Sid)).collect() };
        let _ = unsafe { LsaFreeMemory(Some(buffer)) };
        lines.push(Line {
            key: format!("right\\{name}"),
            user: if title.is_empty() { privilege_name(name) } else { title },
            state: if holders.len() == 1 { "1 conta".to_string() } else { format!("{} contas", holders.len()) },
            notes: vec![name.to_string()],
            ..Default::default()
        });
        for sid in &holders {
            let id = sid_text(sid);
            lines.push(Line { key: format!("holder\\{name}\\{id}"), user: account_name(sid), sid: id, ..Default::default() });
        }
    }
    let _ = unsafe { LsaClose(policy) };
    lines
}

// --- Estações e áreas de trabalho -----------------------------------------------------------------------------

unsafe extern "system" fn collect(name: PCWSTR, list: LPARAM) -> BOOL {
    // SAFETY: `list` é o vetor de quem chamou, vivo durante a enumeração.
    unsafe { (*(list.0 as *mut Vec<String>)).push(name.to_string().unwrap_or_default()) };
    BOOL::from(true)
}

/// Um dado de quatro bytes de uma estação ou área de trabalho.
fn object_number(object: HANDLE, what: windows::Win32::System::StationsAndDesktops::USER_OBJECT_INFORMATION_INDEX) -> Option<u32> {
    let (mut value, mut used) = (0u32, 0);
    unsafe { GetUserObjectInformationW(object, what, Some(&mut value as *mut u32 as *mut c_void), 4, Some(&mut used)) }.ok()?;
    (used == 4).then_some(value)
}

fn desktops() -> Vec<Line> {
    /// Listar e ler: não se muda nada.
    const ENUMERATE: u32 = 0x1 | 0x2;
    const READ_OBJECTS: u32 = 0x1;
    let mut lines = Vec::new();
    unsafe {
        let mut stations: Vec<String> = Vec::new();
        let _ = EnumWindowStationsW(Some(collect), LPARAM(&mut stations as *mut _ as isize));
        let mut ours = [0u16; 128];
        if let Ok(station) = GetProcessWindowStation() {
            let _ = GetUserObjectInformationW(HANDLE(station.0), UOI_NAME, Some(ours.as_mut_ptr() as *mut c_void), size_of_val(&ours) as u32, None);
        }
        let ours = text(&ours);
        for station in stations {
            let mut names: Vec<String> = Vec::new();
            if let Ok(handle) = OpenWindowStationW(PCWSTR(wide(&station).as_ptr()), false, ENUMERATE) {
                let _ = EnumDesktopsW(Some(handle), Some(collect), LPARAM(&mut names as *mut _ as isize));
                let _ = CloseWindowStation(handle);
            }
            if names.is_empty() {
                lines.push(Line { key: format!("desktop\\{station}"), user: station.clone(), ..Default::default() });
            }
            for name in names {
                let mut line = Line { key: format!("desktop\\{station}\\{name}"), user: format!("{station}\\{name}"), ..Default::default() };
                // Só da estação em que estamos dá para abrir as áreas.
                if station.eq_ignore_ascii_case(&ours)
                    && let Ok(desktop) = OpenDesktopW(PCWSTR(wide(&name).as_ptr()), DESKTOP_CONTROL_FLAGS(0), false, READ_OBJECTS)
                {
                    let object = HANDLE(desktop.0);
                    line.state = match object_number(object, UOI_IO) {
                        Some(0) => "Fora da tela".to_string(),
                        Some(_) => "Na tela".to_string(),
                        None => String::new(),
                    };
                    if let Some(size) = object_number(object, UOI_HEAPSIZE).filter(|size| *size != 0) {
                        line.notes.push(format!("{} de memória para janelas e menus", bytes(size as f64 * 1024.0)));
                    }
                    let _ = CloseDesktop(desktop);
                }
                lines.push(line);
            }
        }
    }
    lines
}

// --- A página ----------------------------------------------------------------------------------------------------

/// O que é lido noutra thread.
#[derive(Default)]
struct Sheet {
    accounts: Vec<Line>,
    groups: Vec<Line>,
    profiles: Vec<Line>,
    logons: Vec<Line>,
    history: History,
    policy: Vec<Line>,
    rights: Vec<Line>,
    desktops: Vec<Line>,
}

struct State {
    sheet: Option<Arc<Sheet>>,
    at: Option<Instant>,
    /// Percorrer o registro de segurança é o que demora: de vez em quando, ou com F5.
    history_at: Option<Instant>,
    loading: bool,
}

static STATE: Mutex<State> = Mutex::new(State { sheet: None, at: None, history_at: None, loading: false });
const EVERY: Duration = Duration::from_secs(30);
const HISTORY_EVERY: Duration = Duration::from_secs(300);

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// F5: pergunta tudo de novo.
pub fn invalidate() {
    let mut state = state();
    (state.at, state.history_at) = (None, None);
}

/// O que já se sabe; se passou da hora, manda perguntar de novo.
fn ask() -> Option<Arc<Sheet>> {
    let mut now = state();
    if !now.loading && now.at.is_none_or(|at| at.elapsed() >= EVERY) {
        now.loading = true;
        let known = now.history_at.filter(|at| at.elapsed() < HISTORY_EVERY).and(now.sheet.as_ref().map(|sheet| sheet.history.clone()));
        let old = now.sheet.clone();
        std::thread::spawn(move || {
            let fresh = known.is_none();
            // Na primeira vez, o resto aparece sem esperar pelo registro de segurança.
            let history_now = known.or_else(|| old.map(|sheet| sheet.history.clone()));
            let mut sheet = gather(history_now.clone().unwrap_or_default());
            if history_now.is_none() {
                state().sheet = Some(Arc::new(Sheet { history: History { since: WAITING.to_string(), remote_since: WAITING.to_string(), ..Default::default() }, ..copy(&sheet) }));
            }
            if fresh {
                sheet.history = history();
            }
            let mut now = state();
            now.sheet = Some(Arc::new(sheet));
            (now.at, now.loading) = (Some(Instant::now()), false);
            if fresh {
                now.history_at = now.at;
            }
        });
    }
    now.sheet.clone()
}

/// No lugar da data, enquanto o registro de segurança ainda está sendo lido.
const WAITING: &str = "…";

fn copy(sheet: &Sheet) -> Sheet {
    Sheet {
        accounts: sheet.accounts.clone(),
        groups: sheet.groups.clone(),
        profiles: sheet.profiles.clone(),
        logons: sheet.logons.clone(),
        history: sheet.history.clone(),
        policy: sheet.policy.clone(),
        rights: sheet.rights.clone(),
        desktops: sheet.desktops.clone(),
    }
}

fn gather(history: History) -> Sheet {
    let groups = groups();
    let administrators = administrators(&groups);
    Sheet { accounts: accounts(&administrators, &groups), groups: group_lines(&groups), profiles: profiles(), logons: logons(), history, policy: policy(), rights: rights(), desktops: desktops() }
}

/// Os administradores se acham pelo SID de quem está no grupo; o grupo muda de nome com o idioma.
fn administrators(groups: &[Group]) -> Vec<String> {
    let bosses = parse_sid("S-1-5-32-544").map_or(String::new(), |sid| account_name(&sid));
    let bosses = bosses.rsplit('\\').next().unwrap_or("").to_string();
    groups.iter().filter(|group| group.name.eq_ignore_ascii_case(&bosses)).flat_map(|group| group.members.iter().map(|(_, sid, _)| sid.clone())).collect()
}

/// As contas (o estado e se é de administrador) e os grupos (quem está neles), para as imagens.
pub fn roster() -> (Vec<(String, String)>, Vec<(String, String)>) {
    let groups = groups();
    let administrators = administrators(&groups);
    let accounts = accounts(&administrators, &[]).into_iter().map(|one| {
        let how = if administrators.contains(&one.sid) { format!("{}, administrador", one.state) } else { one.state };
        (one.user, how)
    });
    let accounts = accounts.collect();
    let members = |group: &Group| {
        let mut names: Vec<&str> = group.members.iter().map(|(name, sid, _)| if name.is_empty() { sid.as_str() } else { name.as_str() }).collect();
        names.sort_unstable();
        if names.is_empty() { "Vazio".to_string() } else { names.join(", ") }
    };
    (accounts, groups.iter().map(|group| (group.name.clone(), members(group))).collect())
}

pub fn users(m: &Metrics) -> Data {
    let mut data = Data::default();
    let add = |data: &mut Data, title: &str, path: &[&str], lines: Vec<Line>| {
        let group = data.group(title, path);
        // Todo Windows tem contas, grupos, logons e direitos: lista vazia é falta de resposta.
        let lines = if lines.is_empty() { vec![Line { key: format!("none\\{title}"), user: own("O Windows não informou"), ..Default::default() }] } else { lines };
        data.rows.extend(lines.into_iter().map(|line| line.row(group)));
    };
    add(&mut data, "Sessões", &["Sessões"], session_lines(m));
    let Some(sheet) = ask() else { return data };
    let measured = sizes().clone().unwrap_or_default();
    let mut profiles = sheet.profiles.clone();
    for line in &mut profiles {
        line.size = match measured.get(&line.profile) {
            Some(Some(size)) => bytes(*size as f64),
            Some(None) => "medindo…".to_string(),
            None => String::new(),
        };
    }
    add(&mut data, "Contas deste computador", &["Contas deste computador"], sheet.accounts.clone());
    add(&mut data, "Grupos", &["Grupos"], sheet.groups.clone());
    add(&mut data, "Perfis", &["Perfis"], profiles);
    add(&mut data, "Logons", &["Logons"], sheet.logons.clone());
    const HISTORY: &str = "Histórico de entradas";
    let past = &sheet.history;
    for (key, title, place, none, lines, since) in [
        ("entered", "Histórico de entradas — entradas e saídas", "Entradas e saídas", "Nenhuma entrada anotada", &past.entered, &past.since),
        ("refused", "Histórico de entradas — tentativas que falharam", "Tentativas que falharam", "Nenhuma tentativa anotada", &past.refused, &past.since),
        ("locked", "Histórico de entradas — contas bloqueadas", "Contas bloqueadas", "Nenhum bloqueio anotado", &past.locked, &past.since),
        ("changed", "Histórico de entradas — mudanças nas contas", "Mudanças nas contas", "Nenhuma mudança anotada", &past.changed, &past.since),
        ("remote", "Histórico de entradas — sessões remotas", "Sessões remotas", "Nenhuma sessão remota anotada", &past.remote, &past.remote_since),
    ] {
        let lines = if since == WAITING {
            vec![Line { key: format!("history\\{key}"), user: own("Lendo o registro de eventos…"), ..Default::default() }]
        } else if lines.is_empty() {
            vec![nothing(key, none, since)]
        } else {
            lines.clone()
        };
        add(&mut data, title, &[HISTORY, place], lines);
    }
    add(&mut data, "Senhas e bloqueio", &["Senhas e bloqueio"], sheet.policy.clone());
    add(&mut data, "Direitos", &["Direitos"], sheet.rights.clone());
    add(&mut data, "Áreas de trabalho do Windows", &["Áreas de trabalho do Windows"], sheet.desktops.clone());
    data
}

/// É uma sessão (a que se desconecta, trava e recebe mensagens) e não outra coisa da página?
pub fn is_session(key: &str) -> bool {
    !key.contains('\\')
}

/// Os níveis da linha na árvore, abaixo do grupo: os logons pelo tipo.
pub fn steps(row: &Row) -> Vec<Step> {
    let kind = row.cells.get(CELL_STATE).map_or("", String::as_str);
    if row.key.starts_with("logon\\") && !kind.is_empty() { vec![Step::several(crate::sections::LOOSE, kind)] } else { Vec::new() }
}

/// Quem está num grupo fica sob ele, e quem tem um direito, sob o direito.
pub fn whole(row: &Row) -> Vec<String> {
    let Some((kind, rest)) = row.key.split_once('\\') else { return Vec::new() };
    let above = match kind {
        "member" => "group",
        "holder" => "right",
        _ => return Vec::new(),
    };
    rest.rsplit_once('\\').map(|(name, _)| format!("{above}\\{name}")).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eventlog::Event;

    /// Ordenar "Ocioso há" pelos dígitos em sequência tem de dar a ordem do tempo.
    #[test]
    fn ocioso_cresce_com_o_tempo() {
        let digits = |s: u64| idle_text(s).replace(':', "").parse::<u64>().unwrap();
        let times = [0, 5, 59, 60, 61, 3599, 3600, 7261, 86400, 90000, 360_000];
        assert!(times.windows(2).all(|pair| digits(pair[0]) < digits(pair[1])));
        assert_eq!((idle_text(0), idle_text(90), idle_text(90061)), ("0:00:00".into(), "0:01:30".into(), "25:01:01".into()));
    }

    #[test]
    fn de_onde_veio_a_sessao() {
        let mut address = [0u8; 20];
        address[2..6].copy_from_slice(&[192, 168, 0, 1]);
        assert_eq!(client_address(2, &address), "192.168.0.1");
        let mut six = [0u8; 20];
        (six[0], six[1], six[15]) = (0xFE, 0x80, 1);
        assert_eq!(client_address(23, &six), "fe80::1");
        assert_eq!([screen(1920, 1080, 32), screen(800, 600, 4), screen(800, 600, 99)], ["1920 × 1080, 32 bits", "800 × 600, 16 bits", "800 × 600"]);
        assert_eq!([client_address(2, &[0; 20]), client_address(23, &[0; 20]), client_address(0, &address)], ["", "", ""]);
        assert_eq!([locked(0, false), locked(1, false), locked(0, true), locked(1, true), locked(-1, false)], ["Sim", "Não", "Não", "Sim", ""]);
    }

    #[test]
    fn contas_e_sids() {
        let sid = parse_sid("S-1-5-21-1-2-3").unwrap();
        assert_eq!(sid_text(&with_part(&sid, 500)), "S-1-5-21-1-2-3-500");
        assert_eq!((parse_sid("x"), parse_sid("S-1-5-a"), with_part(&[], 1)), (None, None, Vec::new()));
        assert_eq!(account_notes(0x202, 501, false), ("Desativada", vec!["a conta de convidado do Windows".to_string()]));
        assert_eq!(account_notes(0x10200 | 0x20, 1001, true), ("Ativa", ["administrador", "pode não ter senha", "a senha não vence"].map(String::from).to_vec()));
        assert_eq!(account_notes(0x210, 1001, false).0, "Bloqueada");
        assert_eq!(profile_notes(0x800, false, false, true).len(), 3);
    }

    #[test]
    fn entradas_do_registro_de_seguranca() {
        let event = |id, data: &[(&str, &str)]| Event { id, time: 134_000_000_000_000_000, data: data.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(), ..Default::default() };
        let line = history_line(&event(4625, &[("TargetUserName", "ana"), ("LogonType", "3"), ("Status", "0xc000006d"), ("SubStatus", "0xc000006a"), ("IpAddress", "192.168.0.40"), ("WorkstationName", "-"), ("ProcessName", "-")])).unwrap();
        assert_eq!((line.state.as_str(), line.notes.join("; ").as_str(), line.address.as_str(), line.client.as_str()), ("Pela rede", "senha errada", "192.168.0.40", ""));
        // As contas que desenham a tela e as dos computadores não são de ninguém.
        assert!(history_line(&event(4624, &[("TargetUserName", "DWM-1"), ("TargetUserSid", "S-1-5-90-0-1")])).is_none());
        assert!(history_line(&event(4624, &[("TargetUserName", "PC$")])).is_none());
        let line = history_line(&event(4740, &[("TargetUserName", "ana"), ("TargetDomainName", "SALA")])).unwrap();
        assert_eq!((line.client.as_str(), line.domain.as_str()), ("SALA", ""));
        assert_eq!((failure("0xc0000234", "0x0").as_str(), failure("0xc0001234", "").as_str(), failure("", "").as_str()), ("a conta está bloqueada", "código 0xC0001234", ""));
    }

    #[test]
    fn regras_das_senhas() {
        let said = |lines: Vec<Line>| lines.iter().map(|line| line.state.clone()).collect::<Vec<_>>();
        assert_eq!(said(password_rules(0, FOREVER, 0, 0)), ["Nenhum", "Não vence", "Nenhuma", "Nenhuma"]);
        assert_eq!(said(password_rules(8, 42 * 86400, 86400, 24)), ["8 caracteres", "42 dias", "1 dia", "24"]);
        assert_eq!(said(lockout_rules(10, 600, 600)), ["depois de 10 erros", "10 min", "10 min"]);
        assert_eq!(said(lockout_rules(0, 600, 600)), ["Desligado"]);
        assert_eq!(said(lockout_rules(5, FOREVER, 60))[1], "Até um administrador liberar");
        let line = automatic_logon("1", "ana", true);
        assert_eq!((line.state.as_str(), line.notes.len()), ("Ligada", 2));
        assert_eq!(automatic_logon("0", "ana", false).state, "Desligada");
    }

    #[test]
    fn partes_e_sessoes() {
        let row = |key: &str| Row { key: key.into(), ..Default::default() };
        assert_eq!(whole(&row("member\\Usuários\\S-1-5-4")), ["group\\Usuários"]);
        assert_eq!(whole(&row("holder\\SeDebugPrivilege\\S-1-5-32-544")), ["right\\SeDebugPrivilege"]);
        assert!(whole(&row("1")).is_empty() && whole(&row("group\\x")).is_empty());
        assert!(is_session("1") && !is_session("logon\\0"));
    }

    #[test]
    fn usuarios_desta_maquina() {
        let m = Metrics::new();
        users(&m);
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            if !state().loading {
                break;
            }
        }
        let data = users(&m);
        let titles: Vec<&str> = crate::sections::SECTIONS[10].columns.iter().map(|c| c.title).collect();
        assert_eq!((titles.len(), titles[CELL_STATE], titles[CELL_NOTES], titles[24]), (COLUMNS, "Estado", "Detalhes", "Pasta do perfil"));
        for row in &data.rows {
            assert_eq!(row.cells.len(), COLUMNS);
            println!("[{}] {}", data.path(row.group).join(" > "), row.cells.iter().zip(&titles).filter(|(cell, _)| !cell.is_empty()).map(|(cell, title)| format!("{title}={cell}")).collect::<Vec<_>>().join(" | "));
        }
        let mut keys: Vec<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), data.rows.len());
    }

    fn event(id: u32, time: i64, data: &[(&str, &str)]) -> crate::eventlog::Event {
        crate::eventlog::Event { id, time, data: data.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn horas_em_que_a_conta_entra() {
        assert_eq!(allowed_hours(&[0xFF; 21], -180), None);
        assert_eq!(allowed_hours(&[0; 21], 0).as_deref(), Some("não pode entrar em horário nenhum"));
        // De segunda a sexta, das 11 às 21 de Greenwich: das 8 às 18 daqui.
        let mut bits = [0u8; 21];
        for hour in (1..6).flat_map(|day| (11..21).map(move |hour| day * 24 + hour)) {
            bits[hour / 8] |= 1 << (hour % 8);
        }
        let told = allowed_hours(&bits, -180).unwrap();
        assert!(told.starts_with("só pode entrar em: ") && told.ends_with(" 08:00–18:00") && !told.contains(" / "), "{told}");
        assert!(allowed_hours(&bits, 330).unwrap().contains("16:30–24:00"));
        // A que passa da meia-noite vira dois dias.
        let mut one = [0u8; 21];
        one[0] = 1;
        assert!(allowed_hours(&one, -60).unwrap().ends_with(" 23:00–24:00"));
    }

    #[test]
    fn mudancas_nas_contas() {
        let line = change_line(&event(4720, 5, &[("TargetUserName", "ana"), ("TargetDomainName", "PC"), ("TargetSid", "S-1-5-21-1-1001"), ("SubjectUserName", "bia")])).unwrap();
        assert_eq!((line.user.as_str(), line.state.as_str(), line.notes.join("; ").as_str()), ("ana", "Conta criada", "por bia"));
        let line = change_line(&event(4732, 5, &[("MemberName", "CN=Ana,OU=X"), ("MemberSid", "S-1-5-21-1-1001"), ("TargetUserName", "Administradores"), ("SubjectUserName", "PC$")])).unwrap();
        assert_eq!((line.user.as_str(), line.state.as_str(), line.notes.join("; ").as_str()), ("Ana", "Posta num grupo", "grupo: Administradores; pelo próprio Windows"));
        let line = change_line(&event(4733, 5, &[("MemberName", "-"), ("MemberSid", "S-1-5-21-1-2-3-1001"), ("TargetUserName", "X")])).unwrap();
        assert!(line.user.contains("1001"), "a conta que já não existe fica com o SID");
        let line = change_line(&event(4781, 5, &[("OldTargetUserName", "a"), ("NewTargetUserName", "b")])).unwrap();
        assert_eq!((line.user.as_str(), line.notes[0].as_str()), ("b", "antes se chamava a"));
        assert!(change_line(&event(4738, 5, &[])).is_none());
    }

    #[test]
    fn sessoes_remotas() {
        // Do mais novo ao mais antigo, como o registro entrega.
        let events = [
            event(23, 9, &[("User", "PC\\ana"), ("SessionID", "2")]),
            event(25, 8, &[("User", "PC\\ana"), ("SessionID", "2"), ("Address", "10.0.0.7")]),
            event(24, 7, &[("User", "PC\\ana"), ("SessionID", "2"), ("Address", "10.0.0.5")]),
            event(21, 6, &[("User", "PC\\ana"), ("SessionID", "2"), ("Address", "10.0.0.5")]),
            event(23, 5, &[("User", "PC\\bia"), ("SessionID", "1")]),
            event(21, 4, &[("User", "PC\\bia"), ("SessionID", "1"), ("Address", "LOCAL")]),
        ];
        let lines = remote_lines(&events);
        assert_eq!(lines.iter().map(|line| (line.state.as_str(), line.address.as_str(), line.user.as_str())).collect::<Vec<_>>(), [("Saiu", "10.0.0.7", "ana"), ("Voltou", "10.0.0.7", "ana"), ("Caiu ou se desconectou", "10.0.0.5", "ana"), ("Entrou", "10.0.0.5", "ana")]);
    }

    #[test]
    fn marcas_das_senhas() {
        let states = |flags| property_rules(flags).into_iter().map(|line| line.state).collect::<Vec<_>>();
        assert_eq!((states(0x11), states(0)), (vec!["Sim".to_string(), "Sim".to_string()], vec!["Não".to_string(), "Não".to_string()]));
        println!("{:?} · {:?} · {:?} · {}", crate::compat::password_properties(&computer_sid()), hidden_accounts(), with_pin().len(), zone());
    }
}
