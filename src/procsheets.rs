//! As abas de "Detalhes do processo" que se leem sob demanda: Segurança, Ambiente, Memória,
//! Identificadores e Módulos. Cada uma é uma função que devolve as linhas de uma folha
//! (`sheet.rs`), chamada numa thread à parte.

use std::collections::HashMap;

use windows::Win32::Foundation::LUID;
use windows::Win32::Security::Authentication::Identity::{LsaFreeReturnBuffer, LsaGetLogonSessionData, SECURITY_LOGON_SESSION_DATA};
use windows::Win32::Security::{
    LookupPrivilegeDisplayNameW, LookupPrivilegeNameW, TOKEN_GROUPS, TOKEN_PRIVILEGES, TOKEN_STATISTICS, TokenCapabilities, TokenGroups, TokenPrivileges, TokenStatistics,
};
use windows::core::{PCWSTR, PWSTR};

use crate::memory::{self, Kind};
use crate::perf::thousands;
use crate::process::{self, Parameters, local_time};
use crate::procinfo;
use crate::sheet::{Cell, Page, Row, Shape, ours, raw, row, value};

const DENIED: &str = "O Windows não deixou consultar este processo.";

pub const SECURITY: Shape = Shape { key: "details.security", columns: &[("Item", 270, false), ("Valor", 170, false), ("Detalhe", 380, false)], every: 0, folders: false };
pub const ENVIRONMENT: Shape = Shape { key: "details.environment", columns: &[("Item", 200, false), ("Valor", 460, false)], every: 0, folders: false };
pub const MEMORY: Shape = Shape {
    key: "details.memory",
    columns: &[("Endereço", 160, false), ("Tamanho (K)", 90, true), ("Tipo", 150, false), ("Proteção", 160, false), ("Arquivo", 380, false)],
    every: 5,
    folders: false,
};
pub const OBJECTS: Shape =
    Shape { key: "details.objects", columns: &[("Item", 270, false), ("Valor", 330, false), ("Identificador", 90, true), ("Acesso", 150, false), ("Situação", 190, false), ("Tamanho (K)", 90, true), ("Cópias", 70, true), ("Marcas do identificador", 180, false)], every: 5, folders: false };
pub const MODULES: Shape = Shape {
    key: "details.modules",
    // As quatro primeiras vêm de antes: as larguras gravadas continuam valendo.
    columns: &[
        ("Nome do módulo", 150, false),
        ("Base", 118, false),
        ("Tamanho", 76, true),
        ("Caminho", 420, false),
        ("Versão", 110, false),
        ("Descrição", 220, false),
        ("Nome da empresa", 160, false),
        ("Assinatura", 110, false),
        ("Signatário", 190, false),
        ("Arquitetura", 80, false),
        ("Proteções do arquivo", 200, false),
        ("Arquivo modificado em", 140, false),
        ("Compilado em", 140, false),
        ("Carregado em", 140, false),
        ("Motivo da carga", 200, false),
        ("Referências", 90, true),
        ("Código .NET", 90, false),
        ("Nome original do arquivo", 170, false),
        ("Direitos autorais", 240, false),
        ("Baixado de", 240, false),
    ],
    every: 0,
    folders: true,
};

fn yes(value: Option<bool>) -> Cell {
    ours(match value {
        Some(true) => "Sim",
        Some(false) => "Não",
        None => "não informado",
    })
}

// --- Segurança -------------------------------------------------------------------------------------

/// Um privilégio: ligado, desligado ou tirado do token (SE_PRIVILEGE_*).
fn privilege_state(attributes: u32) -> &'static str {
    match attributes {
        _ if attributes & 4 != 0 => "Removido",
        _ if attributes & 2 != 0 => "Ligado",
        _ => "Desligado",
    }
}

/// O que um grupo faz no token (SE_GROUP_*).
fn group_state(attributes: u32) -> String {
    let mut out = vec![if attributes & 0x10 != 0 {
        "Só para negar acesso"
    } else if attributes & 0x4 != 0 {
        "Ativo"
    } else {
        "Inativo"
    }];
    if attributes & 0x8 != 0 {
        out.push("Dono dos objetos criados");
    }
    if attributes & 0xC000_0000 == 0xC000_0000 {
        out.push("Sessão de logon");
    }
    out.join(", ")
}

/// O nome de um privilégio ("SeDebugPrivilege") e o que o Windows diz que ele permite.
fn privilege_name(id: &LUID) -> (String, String) {
    let mut name = [0u16; 128];
    let mut length = name.len() as u32;
    if unsafe { LookupPrivilegeNameW(None, id, Some(PWSTR(name.as_mut_ptr())), &mut length) }.is_err() {
        return (format!("0x{:X}", id.LowPart), String::new());
    }
    let mut meaning = [0u16; 512];
    let (mut room, mut language) = (meaning.len() as u32, 0u32);
    let found = unsafe { LookupPrivilegeDisplayNameW(None, PCWSTR(name.as_ptr()), Some(PWSTR(meaning.as_mut_ptr())), &mut room, &mut language) }.is_ok();
    let text = |letters: &[u16]| String::from_utf16_lossy(&letters[..letters.iter().position(|&c| c == 0).unwrap_or(0)]);
    (text(&name), if found { text(&meaning) } else { String::new() })
}

fn logon_kind(kind: u32) -> &'static str {
    match kind {
        0 => "Sistema",
        2 => "No próprio computador",
        3 => "Pela rede",
        4 => "Tarefa agendada",
        5 => "Serviço",
        7 => "Desbloqueio da tela",
        8 => "Pela rede, com senha em texto",
        9 => "Com outras credenciais",
        10 => "Área de trabalho remota",
        11 => "No próprio computador, sem consultar o domínio",
        12 | 13 => "Área de trabalho remota ou desbloqueio, sem consultar o domínio",
        _ => "",
    }
}

/// A sessão de logon em que o processo nasceu. Só administradores veem as dos outros.
fn logon(id: &LUID) -> Vec<Row> {
    let mut data: *mut SECURITY_LOGON_SESSION_DATA = std::ptr::null_mut();
    if unsafe { LsaGetLogonSessionData(id, &mut data) }.0 < 0 || data.is_null() {
        return Vec::new();
    }
    // SAFETY: a chamada deu certo: a estrutura e os textos dela valem até serem devolvidos.
    let rows = unsafe {
        let session = &*data;
        let text = |s: &windows::Win32::Security::Authentication::Identity::LSA_UNICODE_STRING| {
            if s.Buffer.is_null() { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(s.Buffer.0, s.Length as usize / 2)) }
        };
        let mut rows = Vec::new();
        let mut line = |title: &str, cell: Cell| {
            if !cell.text.is_empty() {
                rows.push(row("Conta", [ours(title), cell]));
            }
        };
        line("Tipo de logon", ours(logon_kind(session.LogonType)));
        line("Logon em", ours(local_time(session.LogonTime)));
        line("Autenticação", raw(text(&session.AuthenticationPackage)));
        line("Servidor de logon", raw(text(&session.LogonServer)));
        rows
    };
    unsafe {
        let _ = LsaFreeReturnBuffer(data as *const _);
    }
    rows
}

/// Quem assinou o arquivo do programa, por extenso.
fn signed(pid: u32) -> Vec<Row> {
    let Some(path) = process::image(pid).0 else { return Vec::new() };
    let found = crate::signature::check(&path);
    let mut rows = vec![row("Assinatura do arquivo", [ours("Assinatura do arquivo"), ours(found.text()), ours(if found.sentence() == found.text() { "" } else { found.sentence() })])];
    let mut line = |title: &str, cell: Cell| {
        if !cell.text.is_empty() {
            rows.push(row("Assinatura do arquivo", [ours(title), cell]));
        }
    };
    line("Signatário", raw(found.signer.clone()));
    line("Emissor do certificado", raw(found.issuer.clone()));
    line("Assinado em", ours(local_time(found.signed)));
    let origin = crate::origin::of(&path);
    line("Baixado de", ours(origin.text()));
    if !origin.from.is_empty() {
        line("Página do endereço", raw(origin.page));
    }
    line("Modo de compatibilidade", ours(crate::origin::compatibility_now(&path)));
    rows
}

pub fn security(pid: u32) -> Page {
    let mut rows = signed(pid);
    let identity = process::identity(pid);
    let Some(token) = procinfo::token(pid) else { return Page::notice(DENIED) };
    let ask = |class| procinfo::token_information(token.0, class);
    let (account, traits) = procinfo::fresh(pid);
    let mut line = |group: &str, title: &str, cell: Cell| {
        if !cell.text.is_empty() {
            rows.push(row(group, [ours(title), cell]));
        }
    };
    line("Conta", "Usuário", raw(identity.user.clone()));
    line("Conta", "SID do usuário", raw(account.sid));
    line("Conta", "Integridade", ours(identity.integrity));
    line("Conta", "Elevação", ours(identity.elevation()));
    line("Conta", "Acesso à interface (UIAccess)", yes(account.ui_access));
    line("Conta", "SID do AppContainer", raw(account.container));
    line("Conta", "Sessão de logon", raw(account.logon));
    // SAFETY (as três consultas): cada classe devolve a estrutura do nome dela, num espaço
    // alinhado, com a contagem na frente das linhas.
    if let Some(statistics) = ask(TokenStatistics) {
        rows.extend(logon(&unsafe { &*(statistics.as_ptr() as *const TOKEN_STATISTICS) }.AuthenticationId));
    }
    for (i, (_, title, ..)) in procinfo::GUARDS.iter().enumerate() {
        let state = procinfo::guard_text(i, traits.guards[i]);
        rows.push(row("Proteções", [ours(*title), ours(if state.is_empty() { "não informado" } else { state })]));
    }
    let protection = crate::actions::platform(pid).protection;
    if !protection.is_empty() {
        rows.push(row("Proteções", [ours("Proteção"), ours(protection)]));
    }
    rows.push(row("Proteções", [ours("Essencial para o Windows"), yes(traits.critical)]));
    for (title, state) in crate::consent::of_program(&process::image(pid).0.unwrap_or_default(), &traits.package) {
        rows.push(row("Câmera, microfone e localização", [ours(title), ours(state)]));
    }
    if let Some(buffer) = ask(TokenPrivileges) {
        let list = unsafe {
            let head = &*(buffer.as_ptr() as *const TOKEN_PRIVILEGES);
            std::slice::from_raw_parts(head.Privileges.as_ptr(), head.PrivilegeCount as usize)
        };
        for privilege in list {
            let (name, meaning) = privilege_name(&privilege.Luid);
            rows.push(row("Privilégios", [raw(name), ours(privilege_state(privilege.Attributes.0)), raw(meaning)]));
        }
    }
    for (class, title) in [(TokenGroups, "Grupos"), (TokenCapabilities, "Permissões do AppContainer")] {
        let Some(buffer) = ask(class) else { continue };
        let list = unsafe {
            let head = &*(buffer.as_ptr() as *const TOKEN_GROUPS);
            std::slice::from_raw_parts(head.Groups.as_ptr(), head.GroupCount as usize)
        };
        for group in list {
            let sid = procinfo::sid_text(group.Sid);
            // O rótulo de integridade também vem aqui, e já está lá em cima.
            if group.Attributes & 0x20 != 0 {
                continue;
            }
            let name = Some(process::account(group.Sid)).filter(|name| !name.is_empty()).unwrap_or_else(|| sid.clone());
            rows.push(row(title, [raw(name), ours(group_state(group.Attributes)), raw(sid)]));
        }
    }
    Page { rows, pending: false }
}

// --- Ambiente --------------------------------------------------------------------------------------

/// O nome sugere uma senha ou uma chave, ou o próprio valor traz uma: não se mostra.
pub fn secret(name: &str, content: &str) -> bool {
    const HINTS: [&str; 14] =
        ["PASS", "SENHA", "PWD", "SECRET", "TOKEN", "KEY", "CREDENTIAL", "AUTH", "PRIVATE", "COOKIE", "SESSION_ID", "CONNECTIONSTRING", "CONNECTION_STRING", "SIGNATURE"];
    const HARMLESS: [&str; 5] = ["PWD", "OLDPWD", "KEYBOARD", "KEYMAP", "SSH_AUTH_SOCK"];
    let name = name.to_uppercase();
    let content = content.to_lowercase();
    // "https://usuario:senha@servidor"
    let inside = content.split("://").skip(1).any(|rest| rest.split(['/', '?']).next().and_then(|host| host.rsplit_once('@')).is_some_and(|(who, _)| who.contains(':')));
    let told = ["password=", "pwd=", "passwd=", "accountkey=", "secret="].iter().any(|hint| content.contains(hint));
    !HARMLESS.contains(&name.as_str()) && HINTS.iter().any(|hint| name.contains(hint)) || inside || told
}

/// O bloco de variáveis: "nome=valor", cada uma terminada em zero, e um zero no fim.
fn variables(block: &[u16]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = block
        .split(|&c| c == 0)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| {
            let line = String::from_utf16_lossy(line);
            // As que começam por "=" são do interpretador de comandos ("=C:=C:\pasta").
            let at = line.get(1..)?.find('=')? + 1;
            Some((line[..at].to_string(), line[at + 1..].to_string()))
        })
        .collect();
    out.sort_by_key(|(name, _)| name.to_lowercase());
    out
}

/// O bloco de variáveis de ambiente de um processo, da memória dele.
fn block(parameters: &Parameters) -> Option<Vec<u16>> {
    let (mut at, mut size) = ([0usize; 1], [0usize; 1]);
    if !parameters.read(parameters.at + Parameters::ENVIRONMENT, &mut at) || at[0] == 0 {
        return None;
    }
    if parameters.read(parameters.at + Parameters::ENVIRONMENT_SIZE, &mut size) && (4..=8 << 20).contains(&size[0]) {
        let mut block = vec![0u16; size[0] / 2];
        if parameters.read(at[0], &mut block) && block.windows(2).any(|pair| pair == [0, 0]) {
            return Some(block);
        }
    }
    // Sem um tamanho que sirva: página por página, até os dois zeros do fim.
    let mut out: Vec<u16> = Vec::new();
    while out.len() < 4 << 20 {
        let from = at[0] + out.len() * 2;
        let mut page = vec![0u16; (4096 - from % 4096).div_ceil(2)];
        if !parameters.read(from, &mut page) {
            break;
        }
        let before = out.len().saturating_sub(1);
        out.extend(page);
        if out[before..].windows(2).any(|pair| pair == [0, 0]) {
            return Some(out);
        }
    }
    None
}

pub fn environment(pid: u32) -> Page {
    let Some(parameters) = Parameters::of(pid) else { return Page::notice(DENIED) };
    let mut rows = Vec::new();
    for (title, field) in [("Pasta de trabalho", Parameters::CURRENT_DIRECTORY), ("Área de trabalho das janelas", Parameters::DESKTOP)] {
        if let Some(text) = parameters.text(field) {
            rows.push(row("Início", [ours(title), raw(text)]));
        }
    }
    match block(&parameters) {
        Some(block) => {
            for (name, content) in variables(&block) {
                let shown = if secret(&name, &content) { ours("(oculto: parece uma senha ou uma chave)") } else { raw(content) };
                rows.push(row("Variáveis de ambiente", [raw(name), shown]));
            }
        }
        None => rows.push(row("Variáveis de ambiente", [ours("(indisponível)")])),
    }
    Page { rows, pending: false }
}

// --- Memória ---------------------------------------------------------------------------------------

fn size(bytes: u64) -> Cell {
    value(thousands(bytes / 1024), bytes as f64)
}

fn memory_kind(region: &memory::Region) -> Cell {
    if let Some(thread) = region.stack {
        return ours(format!("Pilha da thread {thread}"));
    }
    ours(match region.kind {
        _ if region.heap => "Área de dados (heap)",
        Kind::Private => "Privada",
        Kind::Image => "Módulo",
        Kind::Mapped if region.file.is_empty() => "Compartilhada",
        Kind::Mapped => "Arquivo mapeado",
    })
}

pub fn memory(pid: u32) -> Page {
    let Some(map) = memory::map(pid) else { return Page::notice(DENIED) };
    let mut rows = Vec::new();
    let mut total = |title: &str, of: &dyn Fn(&memory::Region) -> bool| {
        let found: Vec<_> = map.iter().filter(|region| of(region)).collect();
        if !found.is_empty() {
            let bytes = found.iter().map(|region| region.size as u64).sum();
            rows.push(row("Resumo", [ours(title), size(bytes), ours(if found.len() == 1 { "1 região".to_string() } else { format!("{} regiões", thousands(found.len() as u64)) })]));
        }
    };
    total("Privada", &|r| !r.reserved && r.kind == Kind::Private);
    total("Módulos", &|r| !r.reserved && r.kind == Kind::Image);
    total("Mapeada", &|r| !r.reserved && r.kind == Kind::Mapped);
    total("Só reservada", &|r| r.reserved);
    total("Gravável e executável", &|r| r.risky());
    if let Some(shares) = memory::shares(pid) {
        for (title, bytes) in [("Em uso, só deste processo", shares.private), ("Em uso, que se pode dividir", shares.shareable), ("Em uso, dividida com outros agora", shares.shared)] {
            rows.push(row("Resumo", [ours(title), size(bytes)]));
        }
    }
    for region in &map {
        let group = match region.kind {
            _ if region.reserved => "Só reservada",
            _ if region.risky() => "Gravável e executável",
            Kind::Private => "Privada",
            Kind::Image => "Módulos",
            Kind::Mapped if region.file.is_empty() => "Compartilhada sem arquivo",
            Kind::Mapped => "Arquivos mapeados",
        };
        let address = value(format!("0x{:012X}", region.at), region.at as f64);
        let protection = if region.reserved { "" } else { memory::protection_text(region.protection) };
        rows.push(row(group, [address, size(region.size as u64), memory_kind(region), ours(protection), raw(region.file.clone())]));
    }
    // As que merecem um olhar vêm logo depois do resumo.
    let place = |row: &Row| ["Resumo", "Gravável e executável", "Privada", "Módulos", "Arquivos mapeados", "Compartilhada sem arquivo"].iter().position(|group| *group == row.group).unwrap_or(9);
    rows.sort_by_key(place);
    Page { rows, pending: false }
}

// --- Identificadores --------------------------------------------------------------------------------

pub fn objects(pid: u32) -> Page {
    let Some(found) = crate::objects::list(Some(pid)) else { return Page::notice("Este Windows não informa os identificadores abertos.") };
    if found.counts.is_empty() {
        return Page::notice(DENIED);
    }
    let mut rows = Vec::new();
    let plain = |title: &str, count: u32| row("Resumo", [ours(title), value(thousands(count as u64), count as f64)]);
    rows.push(plain("Abertos agora", found.counts.values().sum()));
    let traits = procinfo::fresh_pulse(pid);
    rows.extend(traits.handles.map(|peak| plain("Pico de identificadores", peak)));
    if let Some([gdi, user, peak_gdi, peak_user]) = traits.gui {
        for (title, now) in [("Objetos GDI", gdi), ("Pico de objetos GDI", peak_gdi), ("Objetos de usuário", user), ("Pico de objetos de usuário", peak_user)] {
            rows.push(plain(title, now));
        }
    }
    // Cada processo tem um limite, e a sessão inteira, o dela (nunca mais de 65.536 de cada).
    let (gdi, user) = procinfo::quotas();
    if gdi > 0 && user > 0 {
        rows.push(plain("Limite de objetos GDI por processo", gdi));
        rows.push(plain("Limite de objetos de usuário por processo", user));
    }
    for (title, kind) in [("Objetos GDI de toda a sessão", 0), ("Objetos de usuário de toda a sessão", 1)] {
        // GR_GLOBAL no lugar do processo.
        let all = unsafe { windows::Win32::System::Threading::GetGuiResources(windows::Win32::Foundation::HANDLE(-2isize as *mut _), windows::Win32::System::Threading::GET_GUI_RESOURCES_FLAGS(kind)) };
        if all > 0 {
            rows.push(plain(title, all));
        }
    }
    for job in crate::objects::jobs_of(pid) {
        let group = "Objeto de trabalho";
        if !job.name.is_empty() {
            rows.push(row(group, [ours("Nome"), raw(job.name)]));
        }
        rows.push(row(group, [ours("Processos agora"), value(job.active.to_string(), job.active as f64)]));
        rows.push(row(group, [ours("Processos desde o começo"), value(job.total.to_string(), job.total as f64)]));
        for (title, time) in [("Tempo do usuário", job.time[0]), ("Tempo privilegiado", job.time[1])] {
            rows.push(row(group, [ours(title), value(crate::facts::lasted(time / 10_000), time as f64)]));
        }
        for (title, bytes) in [("Pico de memória do conjunto", job.peaks[0]), ("Pico de memória de um só processo", job.peaks[1])] {
            // Zero: o Windows só faz esta conta em alguns conjuntos.
            if bytes > 0 {
                rows.push(row(group, [ours(title), value(format!("{} K", thousands(bytes / 1024)), bytes as f64)]));
            }
        }
        if job.limits.is_empty() {
            rows.push(row(group, [ours("Limites"), ours("Nenhum")]));
        }
        rows.extend(job.limits.into_iter().map(|(title, limit)| row(group, [ours(title), ours(limit)])));
    }
    let mut counts: Vec<_> = found.counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for (kind, count) in counts {
        let title = if kind.is_empty() { "Outros" } else { crate::objects::kind_text(&kind) };
        rows.push(row("Quantos de cada tipo", [ours(title), value(thousands(count as u64), count as f64)]));
    }
    let handle = |handle: u64| value(format!("0x{handle:X}"), handle as f64);
    let copies = |copies: u32| if copies == 0 { ours("") } else { value(thousands(copies as u64), copies as f64) };
    let files = crate::handles::open_files(Some(pid));
    let states = crate::openfiles::states(pid, &files);
    for (file, state) in files.into_iter().zip(states) {
        rows.push(row("Arquivos e pastas", [
            ours(file.kind.text()),
            raw(file.path),
            handle(file.handle),
            ours(crate::objects::access_text(file.kind.rights(), file.access)),
            ours(state),
            file.size.map_or(ours(""), |size| value(thousands(size.div_ceil(1024)), size as f64)),
            copies(file.copies),
            ours(crate::openfiles::marks_text(file.inherited, file.guarded)),
        ]));
    }
    for object in found.objects {
        let access = crate::objects::access_text(&object.kind, object.access);
        let marks = crate::openfiles::marks_text(object.inherited, object.guarded);
        rows.push(row("Outros objetos", [ours(crate::objects::kind_text(&object.kind)), raw(object.name), handle(object.handle), ours(access), ours(""), ours(""), copies(object.copies), ours(marks)]));
    }
    Page { rows, pending: false }
}

// --- Processos abertos por ele ----------------------------------------------------------------------

/// Um processo que este abriu, como estava no último tique.
#[derive(Clone, PartialEq, Debug)]
pub struct Child {
    pid: u32,
    create: i64,
    name: String,
    /// Quem o abriu, quando não foi diretamente este ("" = foi este).
    through: String,
    cpu: f32,
    memory: u64,
    ended: bool,
}

pub const CHILDREN: Shape = Shape {
    key: "details.children",
    columns: &[
        ("Nome da imagem", 170, false),
        ("PID", 60, true),
        ("Estado", 100, false),
        ("CPU (% do computador)", 100, true),
        ("Mem usada (K)", 100, true),
        ("Horário de inicialização", 140, false),
        ("Aberto por meio de", 170, false),
        ("Linha de comando", 420, false),
    ],
    every: 2,
    folders: false,
};

/// Os que ele abriu e os que estes abriram, em qualquer profundidade.
pub fn children_of(m: &crate::metrics::Metrics, pid: u32, create: i64) -> Vec<Child> {
    let mut out: Vec<Child> = Vec::new();
    let mut parents = vec![(pid, create, String::new())];
    while let Some((parent, born, through)) = parents.pop() {
        for p in m.procs.values() {
            // Um número reaproveitado: quem nasceu antes não pode ser filho.
            if p.starter != parent || p.pid == parent || p.create < born || out.iter().any(|known| known.pid == p.pid) {
                continue;
            }
            out.push(Child { pid: p.pid, create: p.create, name: p.name.clone(), through: through.clone(), cpu: p.cpu, memory: p.working_set, ended: p.ended.is_some() });
            parents.push((p.pid, p.create, format!("{} ({})", p.name, p.pid)));
        }
    }
    out.sort_by_key(|child| (child.create, child.pid));
    out
}

/// Atualiza a lista: os que saíram dela ficam, como encerrados.
pub fn follow(known: &mut Vec<Child>, now: Vec<Child>) {
    for old in known.iter_mut() {
        match now.iter().find(|child| child.pid == old.pid && child.create == old.create) {
            // Quando o do meio se encerra, perde-se quem abriu quem: vale o que já se sabia.
            Some(child) => *old = Child { through: old.through.clone(), ..child.clone() },
            None => (old.ended, old.cpu, old.memory) = (true, 0.0, 0),
        }
    }
    let new: Vec<Child> = now.into_iter().filter(|child| !known.iter().any(|old| old.pid == child.pid && old.create == child.create)).collect();
    known.extend(new);
    // Um compilador abre milhares por hora: ficam os mais novos.
    if known.len() > 2000 {
        known.drain(..known.len() - 2000);
    }
}

pub fn children(list: &std::sync::Mutex<Vec<Child>>) -> Page {
    static LINES: std::sync::Mutex<Option<HashMap<(u32, i64), String>>> = std::sync::Mutex::new(None);
    let list = list.lock().map(|list| list.clone()).unwrap_or_default();
    if list.is_empty() {
        return Page::notice("Ele não abriu nenhum processo que ainda exista.");
    }
    let rows = list.into_iter().map(|child| {
        let key = (child.pid, child.create);
        let known = LINES.lock().ok().and_then(|lines| lines.as_ref()?.get(&key).cloned());
        let line = known.unwrap_or_else(|| {
            let line = if child.ended { String::new() } else { process::image(child.pid).1.unwrap_or_default() };
            if let Ok(mut lines) = LINES.lock() {
                let lines = lines.get_or_insert_with(HashMap::new);
                if lines.len() > 4000 {
                    lines.clear();
                }
                lines.insert(key, line.clone());
            }
            line
        });
        row("", [
            raw(child.name),
            value(child.pid.to_string(), child.pid as f64),
            ours(if child.ended { "Encerrado" } else { "Em execução" }),
            value(if child.ended { String::new() } else { format!("{:.1}", child.cpu).replace('.', ",") }, child.cpu as f64),
            value(if child.ended { String::new() } else { thousands(child.memory / 1024) }, child.memory as f64),
            date(child.create),
            raw(child.through),
            raw(line),
        ])
    });
    Page { rows: rows.collect(), pending: false }
}

// --- Módulos ---------------------------------------------------------------------------------------

fn date(filetime: i64) -> Cell {
    value(local_time(filetime), filetime as f64)
}

pub fn modules(pid: u32, born: i64) -> Page {
    let list = match process::modules(pid) {
        Ok(list) => list,
        Err(error) => return Page::notice(error.message().trim_end()),
    };
    let paths: Vec<&str> = list.iter().map(|module| module.path.as_str()).collect();
    let infos = process::file_infos(&paths);
    let notes = memory::loader(pid, born);
    let folder = |path: &str| path.rsplit_once('\\').map_or(String::new(), |(folder, _)| folder.to_string());
    // O Windows escreve a mesma pasta ora com maiúsculas, ora sem: vale a primeira forma.
    let mut forms: HashMap<String, String> = HashMap::new();
    let mut form = |path: &str| {
        let folder = folder(path);
        forms.entry(folder.to_lowercase()).or_insert(folder).clone()
    };
    let (mut rows, mut pending) = (Vec::new(), false);
    for (module, info) in list.iter().zip(infos) {
        let file = crate::pe::known(&module.path);
        let header = file.header.unwrap_or_default();
        let signature = crate::signature::of(&module.path);
        pending |= signature.is_none() && !module.path.is_empty();
        let note = notes.get(&module.base).copied().unwrap_or_default();
        rows.push(row(
            &form(&module.path),
            [
                raw(module.name.clone()),
                value(format!("0x{:012X}", module.base), module.base as f64),
                value(format!("{} K", thousands(module.size as u64 / 1024)), module.size as f64),
                raw(module.path.clone()),
                raw(info.version),
                raw(info.description),
                raw(info.company),
                ours(crate::signature::cell(&module.path)),
                signature.map_or(ours(""), |found| raw(found.signer.clone())),
                raw(crate::pe::machine_text(header.machine)),
                ours(if file.size == 0 { String::new() } else { header.guards() }),
                date(file.modified),
                date(header.built.unwrap_or(0)),
                date(note.time.unwrap_or(0)),
                ours(memory::reason_text(note.reason)),
                match note.count {
                    _ if note.pinned => ours("Fixo"),
                    Some(count) => value(count.to_string(), count as f64),
                    None => ours(""),
                },
                ours(if file.size == 0 { "" } else { crate::facts::yes_no(header.net) }),
                raw(info.original),
                raw(info.copyright),
                ours(crate::origin::of(&module.path).text()),
            ],
        ));
    }
    // O que está mapeado sem ser código também prende o arquivo no disco.
    let mut seen: HashMap<String, (usize, usize)> = HashMap::new();
    for region in memory::map(pid).unwrap_or_default().into_iter().filter(|region| region.kind == Kind::Mapped && !region.file.is_empty()) {
        seen.entry(region.file).or_insert((region.base, 0)).1 += region.size;
    }
    let mut data: Vec<_> = seen.into_iter().collect();
    data.sort_by_key(|(path, _)| path.to_lowercase());
    for (path, (base, bytes)) in data {
        let name = path.rsplit('\\').next().unwrap_or("").to_string();
        let title = crate::lang::tr("Arquivos de dados mapeados").into_owned();
        rows.push(row(&title, [raw(name), value(format!("0x{base:012X}"), base as f64), value(format!("{} K", thousands(bytes as u64 / 1024)), bytes as f64), raw(path)]));
    }
    for gone in memory::unloaded(pid) {
        let built = gone.stamp as i64 * 10_000_000 + 116_444_736_000_000_000;
        let mut cells = vec![raw(gone.name), value(format!("0x{:012X}", gone.at), gone.at as f64), value(format!("{} K", thousands(gone.size as u64 / 1024)), gone.size as f64)];
        cells.resize(12, Cell::default());
        // Compilação reproduzível põe outra coisa no lugar da data: só vale a que é possível.
        cells.push(if gone.stamp >= 725_846_400 && built <= crate::metrics::filetime_now() { date(built) } else { ours("") });
        rows.push(row(&crate::lang::tr("Já descarregados"), cells));
    }
    Page { rows, pending }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variaveis_e_segredos() {
        let text = "=C:=C:\\x\0Path=C:\\Windows;D:\\a=b\0ALLUSERSPROFILE=C:\\ProgramData\0\0lixo=1\0";
        let block: Vec<u16> = text.encode_utf16().collect();
        let found = variables(&block);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0], ("=C:".to_string(), "C:\\x".to_string()));
        assert_eq!(found[2], ("Path".to_string(), "C:\\Windows;D:\\a=b".to_string()));
        for name in ["DB_PASSWORD", "aws_secret_access_key", "GITHUB_TOKEN", "API_KEY", "SENHA_BANCO", "MYSQL_PWD"] {
            assert!(secret(name, "x"), "{name}");
        }
        assert!(secret("PROXY", "http://ana:123@servidor:8080/a"));
        assert!(secret("BANCO", "Server=x;Password=123;"));
        for (name, content) in [("PWD", "C:\\x"), ("Path", "C:\\a"), ("SITE", "https://exemplo.com/a@b"), ("KEYBOARD", "abnt2")] {
            assert!(!secret(name, content), "{name}");
        }
    }

    #[test]
    fn estados() {
        assert_eq!((privilege_state(3), privilege_state(0), privilege_state(4)), ("Ligado", "Desligado", "Removido"));
        assert_eq!(group_state(0x7), "Ativo");
        assert_eq!(group_state(0x10), "Só para negar acesso");
        assert_eq!(group_state(0xF), "Ativo, Dono dos objetos criados");
        assert_eq!(group_state(0xC000_0007), "Ativo, Sessão de logon");
    }

    #[test]
    fn os_que_ele_abriu() {
        let child = |pid, through: &str, memory| Child { pid, create: pid as i64 * 10, name: format!("{pid}.exe"), through: through.into(), cpu: 1.0, memory, ended: false };
        let mut known = vec![child(1, "", 5), child(2, "1.exe (1)", 5)];
        // O 1 terminou; o 2 continua sabendo por quem foi aberto; o 3 é novo.
        follow(&mut known, vec![child(2, "", 9), child(3, "", 7)]);
        assert_eq!(known.iter().map(|c| (c.pid, c.ended, c.memory)).collect::<Vec<_>>(), [(1, true, 0), (2, false, 9), (3, false, 7)]);
        assert_eq!(known[1].through, "1.exe (1)");
        let page = children(&std::sync::Mutex::new(known));
        assert_eq!((page.rows.len(), page.rows[0].cells[2].text.as_str(), page.rows[1].cells[2].text.as_str()), (3, "Encerrado", "Em execução"));
    }

    #[test]
    fn folhas_deste_processo() {
        let me = std::process::id();
        for (name, page) in [("segurança", security(me)), ("ambiente", environment(me)), ("memória", memory(me)), ("identificadores", objects(me)), ("módulos", modules(me, 0)), ("janelas", crate::windowlist::of_process(me)), ("conexões", crate::connections::of_process(me))] {
            println!("== {name}: {}", page.rows.len());
            for row in page.rows.iter().take(14) {
                println!("  [{}] {}", row.group, row.cells.iter().map(|cell| cell.text.as_str()).collect::<Vec<_>>().join(" | "));
            }
            assert!(!page.rows.is_empty());
        }
    }
}
