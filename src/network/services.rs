//! O que o Windows faz com a rede sem que se veja: a segurança dos compartilhamentos, a
//! procura de nomes na rede local, os ajustes do IP, os endereços repartidos, as equipes e
//! os comutadores virtuais, os limites de velocidade, os endereços HTTP reservados, as
//! transferências em segundo plano e os caminhos que ele já mediu.

use std::ffi::c_void;
use std::net::IpAddr;

use windows::Networking::Connectivity::{ConnectionProfile, INetworkInformationStatics};
use windows::Networking::NetworkOperators::{INetworkOperatorTetheringManagerStatics2, NetworkOperatorTetheringManager};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Globalization::GetUserDefaultLangID;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIpPathTable};
use windows::Win32::Networking::BackgroundIntelligentTransferService::{BG_JOB_ENUM_ALL_USERS, BG_JOB_PROGRESS, BackgroundCopyManager, IBackgroundCopyJob, IBackgroundCopyJob2, IBackgroundCopyManager};
use windows::Win32::Networking::HttpServer::{
    HTTP_INITIALIZE_CONFIG, HTTP_SERVICE_CONFIG_ID, HTTP_SERVICE_CONFIG_SSL_QUERY, HTTP_SERVICE_CONFIG_SSL_SET, HTTP_SERVICE_CONFIG_URLACL_QUERY, HTTP_SERVICE_CONFIG_URLACL_SET, HTTPAPI_VERSION, HttpInitialize,
    HttpQueryServiceConfiguration, HttpServiceConfigQueryNext, HttpServiceConfigSSLCertInfo, HttpServiceConfigUrlAclInfo, HttpTerminate,
};
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows::Win32::Security::PSID;
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Services::{CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS};
use windows::core::{HSTRING, Interface, PWSTR};

use super::address::{inet, span};
use super::system::{get, local};
use super::{BITS, Entry, HTTP, INTERNET, IP, LIMITS, Line, NAT, NEARBY_NAMES, PATHS, SHARES, SWITCHES, facts, line, yes_no};
use crate::perf::{bytes, link_speed, thousands};
use crate::wmi;

type Object = Vec<(String, String)>;

const STANDARD: &str = r"root\StandardCimv2";
/// Compilado só para conferir a tela, fora do Windows: ali estas funções não existem.
const MOCK: bool = cfg!(target_env = "gnu");

fn ask(class: &str, most: usize) -> Vec<Object> {
    wmi::query(STANDARD, &format!("SELECT * FROM {class}"), most).unwrap_or_default()
}

// --- Compartilhamentos e nomes na rede local --------------------------------------------

/// Um ajuste de sim ou não: o que o serviço responde, o que está no registro ou, sem
/// nenhum dos dois, só que vale o padrão.
fn told<'a>(answered: &'a str, stored: Option<u32>) -> &'a str {
    match (answered, stored) {
        ("", None) => "O padrão deste Windows",
        ("", Some(on)) => yes_no(on != 0),
        (answer, _) => answer,
    }
}

fn setting(item: &str, answered: &str, stored: Option<u32>, detail: &str) -> Line {
    line(item, told(answered, stored), detail)
}

const SMB: &str = r"root\Microsoft\Windows\SMB";
const SMB_SERVER: &str = r"SYSTEM\CurrentControlSet\Services\LanmanServer\Parameters";
const SMB_CLIENT: &str = r"SYSTEM\CurrentControlSet\Services\LanmanWorkstation\Parameters";

/// O que o compartilhamento responde de si (Windows 8 em diante).
fn smb(class: &str) -> Object {
    wmi::answer(SMB, class, "GetConfiguration").ok().and_then(|found| found.into_iter().next()).unwrap_or_default()
}

/// Entrar em servidores como convidado: a política manda no ajuste.
fn guest() -> Option<u32> {
    let get = |path: &str| local(path).and_then(|key| key.dword("AllowInsecureGuestAuth"));
    get(r"SOFTWARE\Policies\Microsoft\Windows\LanmanWorkstation").or_else(|| get(SMB_CLIENT))
}

/// Exige assinatura de quem chega, exige a dos outros e entra como convidado: as mesmas
/// respostas aqui e na página Segurança.
pub fn share_rules() -> [String; 3] {
    let (server, client) = (smb("MSFT_SmbServerConfiguration"), smb("MSFT_SmbClientConfiguration"));
    let stored = |path: &str| local(path).and_then(|key| key.dword("RequireSecuritySignature"));
    [
        told(get(&server, "RequireSecuritySignature"), stored(SMB_SERVER)).to_string(),
        told(get(&client, "RequireSecuritySignature"), stored(SMB_CLIENT)).to_string(),
        told(get(&client, "EnableInsecureGuestLogons"), guest()).to_string(),
    ]
}

/// O SMB 1 de um lado: o ajuste, se há, e se a peça dele está instalada.
fn old_smb(answered: &str, stored: Option<u32>, installed: bool) -> &'static str {
    match (installed, answered, stored) {
        (false, ..) => "Não instalado",
        (_, "Não", _) | (_, "", Some(0)) => "Desligado",
        _ => "Ligado",
    }
}

fn sharing() -> Vec<Entry> {
    let (server, client) = (smb("MSFT_SmbServerConfiguration"), smb("MSFT_SmbClientConfiguration"));
    let own = local(SMB_SERVER);
    let other = local(SMB_CLIENT);
    let own = |name: &str| own.as_ref().and_then(|key| key.dword(name));
    let other = |name: &str| other.as_ref().and_then(|key| key.dword(name));
    let root = std::env::var("SystemRoot").unwrap_or_default();
    let there = |driver: &str| std::path::Path::new(&*crate::compat::native(&format!(r"{root}\System32\drivers\{driver}"))).exists();
    // Início 4 = desativado.
    let old_client = local(r"SYSTEM\CurrentControlSet\Services\mrxsmb10").and_then(|key| key.dword("Start")).map(|start| u32::from(start != 4));
    const OLD: &str = "protocolo antigo e inseguro";
    facts(
        SHARES,
        "Segurança",
        vec![
            line("SMB 1 para quem se liga aqui", old_smb(get(&server, "EnableSMB1Protocol"), own("SMB1"), there("srv.sys")), OLD),
            line("SMB 1 para ligar-se a outros", old_smb("", old_client, old_client.is_some() && there("mrxsmb10.sys")), OLD),
            setting("Exige assinatura de quem se liga aqui", get(&server, "RequireSecuritySignature"), own("RequireSecuritySignature"), "sem ela, dá para alterar os dados no caminho"),
            setting("Exige assinatura dos outros", get(&client, "RequireSecuritySignature"), other("RequireSecuritySignature"), "sem ela, dá para alterar os dados no caminho"),
            setting("Cifra o que compartilha", get(&server, "EncryptData"), own("EncryptData"), "SMB 3"),
            setting("Recusa quem não cifra", get(&server, "RejectUnencryptedAccess"), own("RejectUnencryptedAccess"), "só vale com a cifra ligada"),
            setting("Entra em servidores como convidado, sem senha", get(&client, "EnableInsecureGuestLogons"), guest(), "inseguro: não dá para saber se o servidor é o certo"),
        ],
    )
}

/// As perguntas que vão a todos os vizinhos quando o servidor de nomes não sabe responder.
fn neighbours_names() -> Vec<Entry> {
    let policy = local(r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient");
    let policy = |name: &str| policy.as_ref().and_then(|key| key.dword(name));
    let cache = local(r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters").and_then(|key| key.dword("EnableMDNS"));
    let build = local(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").and_then(|key| key.text("CurrentBuildNumber").parse::<u32>().ok()).unwrap_or(0);
    let state = |stored: Option<u32>| if stored == Some(0) { "Desligada" } else { "Ligada" };
    let from = |stored: Option<u32>| if stored.is_some() { "ajustado por diretiva ou no registro" } else { "o padrão do Windows" };
    let mut out = vec![line("Pergunta aos vizinhos (LLMNR)", state(policy("EnableMulticast")), from(policy("EnableMulticast")))];
    // O Windows só fala mDNS da versão 1703 do 10 em diante.
    if build >= 15063 {
        out.push(line("Pergunta aos vizinhos (mDNS)", state(cache), from(cache)));
    }
    if crate::compat::version() >= (6, 2) {
        let stored = policy("DisableSmartNameResolution");
        let state = if stored == Some(1) { "Desligada" } else { "Ligada" };
        out.push(line("Pergunta em todas as placas ao mesmo tempo", state, "com uma VPN, os nomes podem vazar para a rede de fora"));
    }
    facts(NEARBY_NAMES, "", out)
}

// --- O IP -------------------------------------------------------------------------------

/// "00000007000000.000000:000" (dias, horas, minutos, segundos): em segundos.
fn interval(text: &str) -> Option<u64> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<u64>().ok();
    text.ends_with(":000").then_some(())?;
    Some(number(0, 8)? * 86400 + number(8, 10)? * 3600 + number(10, 12)? * 60 + number(12, 14)?)
}

fn ip_lines(object: &Object, v6: bool) -> Vec<Line> {
    let on = |name: &str| match get(object, name) {
        "0" => "Desligado",
        "1" => "Ligado",
        _ => "",
    };
    let pick = |name: &str, names: &[&'static str]| get(object, name).parse::<usize>().ok().and_then(|at| names.get(at).copied()).unwrap_or("");
    let lasting = |name: &str| interval(get(object, name)).map_or(String::new(), span);
    let mut out = vec![
        line("Saltos permitidos (TTL)", get(object, "DefaultHopLimit"), "quantos roteadores um pacote daqui pode atravessar"),
        line("Repassa a multidifusão", on("MulticastForwarding"), ""),
        line("Multidifusão", pick(if v6 { "MldLevel" } else { "IGMPLevel" }, &["Não envia nem recebe", "Só envia", "Envia e recebe"]), if v6 { "MLD" } else { "IGMP" }),
        line("Aceita que o roteador mude o caminho", on("IcmpRedirects"), "ICMP"),
        line("Percebe o cabo solto", on("DhcpMediaSense"), "solta o endereço quando a rede cai"),
    ];
    if v6 {
        out.push(line("Final do endereço sorteado", on("RandomizeIdentifiers"), "em vez de feito com o endereço físico da placa"));
        out.push(line("Endereços temporários", pick("UseTemporaryAddresses", &["Não usa", "Usa", "Usa sempre", "Usa, contados por placa"]), "trocados de tempos em tempos, para os sites não seguirem o aparelho"));
        out.push(line("Um temporário é usado por", lasting("MaxPreferredLifetime"), "depois, um novo toma o lugar dele"));
        out.push(line("Um temporário vale por", lasting("MaxValidLifetime"), ""));
    }
    out
}

fn stack() -> Vec<Entry> {
    let one = |class: &str, part: &str, v6: bool| ask(class, 1).first().map_or_else(Vec::new, |object| facts(IP, part, ip_lines(object, v6)));
    let mut out = one("MSFT_NetIPv4Protocol", "IPv4", false);
    out.extend(one("MSFT_NetIPv6Protocol", "IPv6", true));
    out
}

// --- Endereços repartidos (máquinas virtuais e contêineres) -------------------------------

fn protocol(code: &str) -> &str {
    match code {
        "6" => "TCP",
        "17" => "UDP",
        other => other,
    }
}

fn mapped(object: &Object) -> Line {
    let detail = [get(object, "NatName"), if get(object, "Active") == "Não" { "parada" } else { "" }].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    line(
        format!("Porta {} ({})", get(object, "ExternalPort"), protocol(get(object, "Protocol"))),
        format!("{}:{}", get(object, "InternalIPAddress"), get(object, "InternalPort")),
        detail,
    )
}

fn shared_addresses() -> Vec<Entry> {
    let nets = ask("MSFT_NetNat", 64);
    if nets.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<Line> = nets
        .iter()
        .map(|object| {
            let inside = [get(object, "InternalIPInterfaceAddressPrefix"), get(object, "InternalRoutingDomainId")].into_iter().find(|text| !text.is_empty()).unwrap_or("—");
            let detail = if get(object, "Active") == "Não" { "parada" } else { "máquinas virtuais e contêineres saem para a rede por aqui" };
            line(get(object, "Name"), inside, detail)
        })
        .collect();
    lines.push(line("Conexões repartidas agora", thousands(ask("MSFT_NetNatSession", 10_000).len() as u64), ""));
    lines.extend(ask("MSFT_NetNatStaticMapping", 256).iter().map(mapped));
    facts(NAT, "", lines)
}

// --- Equipes de placas e comutadores virtuais -----------------------------------------------

fn teaming(mode: &str) -> &'static str {
    match mode {
        "0" => "O comutador precisa ser ajustado junto",
        "1" => "Não depende do comutador",
        "2" => "Combinada com o comutador (LACP)",
        _ => "",
    }
}

fn balance(way: &str) -> &'static str {
    match way {
        "0" => "reparte pelas portas",
        "2" => "reparte pelos endereços IP",
        "3" => "reparte pelos endereços físicos",
        "4" => "reparte pelas máquinas virtuais",
        "5" => "reparte conforme o movimento",
        _ => "",
    }
}

fn switches() -> Vec<Entry> {
    let members = ask("MSFT_NetLbfoTeamMember", 64);
    let mut out = Vec::new();
    for team in ask("MSFT_NetLbfoTeam", 32) {
        let name = get(&team, "Name");
        let cards: Vec<&str> = members.iter().filter(|member| get(member, "Team") == name).map(|member| get(member, "Name")).collect();
        let detail = [cards.join(", ").as_str(), balance(get(&team, "LoadBalancingAlgorithm"))].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        out.push(line(format!("Equipe de placas {name}"), teaming(get(&team, "TeamingMode")), detail));
    }
    // Sem o Hyper-V, o espaço de nomes não existe.
    const VIRTUAL: &str = r"root\virtualization\v2";
    let found = wmi::query(VIRTUAL, "SELECT Name, ElementName, HealthState FROM Msvm_VirtualEthernetSwitch", 64).unwrap_or_default();
    if !found.is_empty() {
        let ports = wmi::query(VIRTUAL, "SELECT SystemName FROM Msvm_EthernetSwitchPort", 4096).unwrap_or_default();
        for switch in &found {
            let used = ports.iter().filter(|port| get(port, "SystemName") == get(switch, "Name")).count();
            let health = match get(switch, "HealthState") {
                "5" => "Funcionando",
                "20" | "25" => "Com defeito",
                _ => "—",
            };
            out.push(line(format!("Comutador virtual {}", get(switch, "ElementName")), health, format!("portas em uso: {used}")));
        }
    }
    facts(SWITCHES, "", out)
}

// --- Limites de velocidade --------------------------------------------------------------------

/// O valor da primeira propriedade cujo nome começa assim: o fim varia com a versão.
fn starting<'a>(object: &'a Object, start: &str) -> &'a str {
    object.iter().find(|(name, value)| name.starts_with(start) && !value.is_empty()).map_or("", |(_, value)| value)
}

fn limit(object: &Object) -> Line {
    let rate = starting(object, "ThrottleRate").parse::<u64>().ok().filter(|bits| *bits > 0 && *bits != u64::MAX);
    let program = starting(object, "AppPathName");
    let mark = starting(object, "DSCP").parse::<i32>().ok().filter(|mark| (0..64).contains(mark));
    let detail = [program.to_string(), mark.map_or(String::new(), |mark| format!("marca DSCP {mark}"))].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    line(get(object, "Name"), rate.map_or("Sem limite de velocidade".to_string(), link_speed), detail)
}

// --- Endereços HTTP reservados ------------------------------------------------------------------

/// Os donos de um descritor de segurança em texto: os códigos das permissões que ele dá.
fn allowed(sddl: &str) -> Vec<&str> {
    sddl.split('(').skip(1).filter_map(|ace| ace.split(')').next()).filter(|ace| ace.starts_with('A')).filter_map(|ace| ace.split(';').nth(5)).collect()
}

pub fn account(code: &str) -> String {
    let mut sid = PSID::default();
    // SAFETY: o SID que vem é nosso, e solto depois de lido.
    unsafe {
        if ConvertStringSidToSidW(&HSTRING::from(code), &mut sid).is_err() || sid.0.is_null() {
            return code.to_string();
        }
        let name = crate::process::account(sid);
        LocalFree(Some(HLOCAL(sid.0)));
        if name.is_empty() { code.to_string() } else { name }
    }
}

/// Uma lista do serviço HTTP: cada resposta, em palavras de 8 bytes, vai a `each`.
fn http_list(id: HTTP_SERVICE_CONFIG_ID, query: impl Fn(u32) -> (*const c_void, u32), mut each: impl FnMut(*const c_void)) {
    let mut buffer = vec![0u64; 512];
    for index in 0..4096 {
        let (input, length) = query(index);
        let mut need = 0;
        let mut go = |buffer: &mut Vec<u64>| unsafe { HttpQueryServiceConfiguration(None, id, Some(input), length, Some(buffer.as_mut_ptr().cast()), (buffer.len() * 8) as u32, Some(&mut need), None) };
        let mut status = go(&mut buffer);
        // 122 = não coube.
        if status == 122 && need as usize > buffer.len() * 8 {
            buffer = vec![0u64; (need as usize).div_ceil(8)];
            status = unsafe { HttpQueryServiceConfiguration(None, id, Some(input), length, Some(buffer.as_mut_ptr().cast()), need, Some(&mut need), None) };
        }
        if status != 0 {
            return;
        }
        each(buffer.as_ptr().cast());
    }
}

unsafe fn wide(text: PWSTR) -> String {
    if text.is_null() { String::new() } else { unsafe { text.to_string() }.unwrap_or_default() }
}

fn http() -> Vec<Entry> {
    if MOCK {
        return Vec::new();
    }
    let version = HTTPAPI_VERSION { HttpApiMajorVersion: 2, HttpApiMinorVersion: 0 };
    // SAFETY: só se lê a configuração; os endereços dentro das respostas apontam para elas.
    unsafe {
        if HttpInitialize(version, HTTP_INITIALIZE_CONFIG, None) != 0 {
            return Vec::new();
        }
        let (mut places, mut keys) = (Vec::new(), Vec::new());
        let asked = std::cell::Cell::new(HTTP_SERVICE_CONFIG_URLACL_QUERY { QueryDesc: HttpServiceConfigQueryNext, ..Default::default() });
        http_list(
            HttpServiceConfigUrlAclInfo,
            |index| {
                let mut query = asked.get();
                query.dwToken = index;
                asked.set(query);
                (asked.as_ptr() as *const c_void, size_of::<HTTP_SERVICE_CONFIG_URLACL_QUERY>() as u32)
            },
            |found| {
                let found = &*(found as *const HTTP_SERVICE_CONFIG_URLACL_SET);
                let who = allowed(&wide(found.ParamDesc.pStringSecurityDescriptor)).iter().map(|code| account(code)).collect::<Vec<_>>().join(", ");
                places.push(line(wide(found.KeyDesc.pUrlPrefix), "Reservado", who));
            },
        );
        let asked = std::cell::Cell::new(HTTP_SERVICE_CONFIG_SSL_QUERY { QueryDesc: HttpServiceConfigQueryNext, ..Default::default() });
        http_list(
            HttpServiceConfigSSLCertInfo,
            |index| {
                let mut query = asked.get();
                query.dwToken = index;
                asked.set(query);
                (asked.as_ptr() as *const c_void, size_of::<HTTP_SERVICE_CONFIG_SSL_QUERY>() as u32)
            },
            |found| {
                let found = &*(found as *const HTTP_SERVICE_CONFIG_SSL_SET);
                let place = found.KeyDesc.pIpPort;
                if place.is_null() {
                    return;
                }
                // A porta vem logo depois da família, na ordem da rede.
                let port = u16::from_be_bytes(*((place as *const u8).add(2) as *const [u8; 2]));
                let ip = super::address::ip_of(place).map_or("*".to_string(), |ip| ip.to_string());
                let hash = &found.ParamDesc;
                let print = if hash.pSslHash.is_null() { &[][..] } else { std::slice::from_raw_parts(hash.pSslHash as *const u8, hash.SslHashLength.min(64) as usize) };
                keys.push(line(format!("{ip}:{port}"), print.iter().map(|b| format!("{b:02X}")).collect::<String>(), wide(hash.pSslCertStoreName)));
            },
        );
        let _ = HttpTerminate(HTTP_INITIALIZE_CONFIG, None);
        places.sort_by(|a, b| a.item.cmp(&b.item));
        let mut out = facts(HTTP, "", places);
        out.extend(facts(HTTP, "Certificados", together(keys)));
        out
    }
}

// --- Transferências em segundo plano --------------------------------------------------------------

fn running(service: &str) -> bool {
    // SAFETY: os identificadores são nossos e fechados aqui.
    unsafe {
        let Ok(manager) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return false };
        let mut status = SERVICE_STATUS::default();
        if let Ok(service) = OpenServiceW(manager, &HSTRING::from(service), SERVICE_QUERY_STATUS) {
            let _ = QueryServiceStatus(service, &mut status);
            let _ = CloseServiceHandle(service);
        }
        let _ = CloseServiceHandle(manager);
        status.dwCurrentState == SERVICE_RUNNING
    }
}

fn job_state(state: i32) -> &'static str {
    ["Na fila", "Conectando", "Transferindo", "Suspensa", "Com erro", "Vai tentar de novo", "Transferida", "Concluída", "Cancelada"].get(state as usize).copied().unwrap_or("")
}

/// "84,0 MB de 160 MB"; o tamanho pode não ser conhecido ainda.
fn progress(done: u64, total: u64) -> String {
    if total == u64::MAX { bytes(done as f64) } else { format!("{} de {}", bytes(done as f64), bytes(total as f64)) }
}

/// Um texto que o Windows aloca e nós soltamos.
fn taken(text: windows::core::Result<PWSTR>) -> String {
    text.map_or(String::new(), |text| unsafe {
        let own = wide(text);
        CoTaskMemFree(Some(text.0 as *const c_void));
        own
    })
}

fn job(job: &IBackgroundCopyJob) -> Line {
    // SAFETY: só perguntas ao serviço.
    unsafe {
        let mut done = BG_JOB_PROGRESS::default();
        let known = job.GetProgress(&mut done).is_ok();
        let state = job.GetState().map_or(-1, |state| state.0);
        let who = taken(job.GetOwner());
        let failed = if [4, 5].contains(&state) { job.GetError().map_or(String::new(), |error| taken(error.GetErrorDescription(GetUserDefaultLangID() as u32)).trim().to_string()) } else { String::new() };
        let priority = job.GetPriority().map_or("", |level| ["em primeiro plano", "prioridade alta", "prioridade normal", "prioridade baixa"].get(level.0 as usize).copied().unwrap_or(""));
        let detail = [if known { progress(done.BytesTransferred, done.BytesTotal) } else { String::new() }, if who.is_empty() { who } else { account(&who) }, priority.to_string(), failed];
        line(taken(job.GetDisplayName()), job_state(state), detail.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))
    }
}

/// Uma transferência que chama um programa ao terminar ou ao falhar.
pub struct Job {
    pub name: String,
    pub owner: String,
    pub state: &'static str,
    pub program: String,
    pub arguments: String,
}

/// As que chamam um programa. O serviço parado não é ligado por isto.
pub fn jobs() -> Vec<Job> {
    let mut out = Vec::new();
    if !running("BITS") {
        return out;
    }
    // SAFETY: só perguntas ao serviço, na thread que iniciou o COM; os textos são soltos por `taken`.
    unsafe {
        let Ok(jobs) = CoCreateInstance::<_, IBackgroundCopyManager>(&BackgroundCopyManager, None, CLSCTX_LOCAL_SERVER).and_then(|manager| manager.EnumJobs(BG_JOB_ENUM_ALL_USERS)) else { return out };
        for _ in 0..500 {
            let (mut next, mut got) = ([None], 0);
            if jobs.Next(&mut next, &mut got).is_err() || got == 0 {
                break;
            }
            let Some(job) = next[0].as_ref() else { continue };
            let Ok(second) = job.cast::<IBackgroundCopyJob2>() else { continue };
            let (mut program, mut arguments) = (PWSTR::null(), PWSTR::null());
            if second.GetNotifyCmdLine(&mut program, &mut arguments).is_err() {
                continue;
            }
            let own = |text: PWSTR| if text.is_null() { String::new() } else { taken(Ok(text)) };
            let (program, arguments) = (own(program), own(arguments));
            if !program.is_empty() {
                out.push(Job { name: taken(job.GetDisplayName()), owner: account(&taken(job.GetOwner())), state: job_state(job.GetState().map_or(-1, |state| state.0)), program, arguments });
            }
        }
    }
    out
}

fn transfers() -> Vec<Entry> {
    // Perguntar ligaria o serviço: parado, ele não tem o que contar.
    if !running("BITS") {
        return facts(BITS, "", vec![line("Nenhuma transferência", "—", "o serviço que as faz está parado")]);
    }
    let mut out = Vec::new();
    // SAFETY: só perguntas ao serviço, na thread que iniciou o COM.
    unsafe {
        let jobs = CoCreateInstance::<_, IBackgroundCopyManager>(&BackgroundCopyManager, None, CLSCTX_LOCAL_SERVER).and_then(|manager| manager.EnumJobs(BG_JOB_ENUM_ALL_USERS).or_else(|_| manager.EnumJobs(0)));
        let Ok(jobs) = jobs else { return facts(BITS, "", vec![line("Transferências", "Este Windows não informa", "o serviço que as faz não respondeu")]) };
        for _ in 0..500 {
            let (mut next, mut got) = ([None], 0);
            if jobs.Next(&mut next, &mut got).is_err() || got == 0 {
                break;
            }
            out.extend(next[0].as_ref().map(job));
        }
    }
    if out.is_empty() {
        out.push(line("Nenhuma transferência", "—", ""));
    }
    facts(BITS, "", out)
}

/// Portas seguidas com o mesmo certificado numa linha só: há programa que reserva cem.
fn together(keys: Vec<Line>) -> Vec<Line> {
    let mut out: Vec<(String, u16, u16, Line)> = Vec::new();
    let mut other = Vec::new();
    for key in keys {
        let Some((ip, port)) = key.item.rsplit_once(':').and_then(|(ip, port)| Some((ip.to_string(), port.parse::<u16>().ok()?))) else {
            other.push(key);
            continue;
        };
        match out.last_mut() {
            Some((known, _, last, one)) if *known == ip && last.checked_add(1) == Some(port) && (&one.value, &one.detail) == (&key.value, &key.detail) => *last = port,
            _ => out.push((ip, port, port, key)),
        }
    }
    let named = out.into_iter().map(|(ip, first, last, one)| if first == last { one } else { Line { item: format!("{ip}:{first}–{last}"), ..one } });
    named.chain(other).collect()
}

// --- Caminhos medidos -----------------------------------------------------------------------------

/// Um destino com que este computador conversou: quanto demora a ida e a volta, segundo o
/// próprio Windows. Só os que ele mediu.
fn path_line(to: IpAddr, next: Option<IpAddr>, mean: u32, wobble: u32, mtu: u32, reachable: bool) -> Line {
    let detail = [
        if mtu > 0 { format!("maior pacote: {} bytes", thousands(mtu as u64)) } else { String::new() },
        next.filter(|next| !next.is_unspecified() && *next != to).map_or(String::new(), |next| format!("por {next}")),
        if reachable { String::new() } else { "não respondeu da última vez".to_string() },
    ];
    line(to.to_string(), format!("{mean} ± {wobble} ms"), detail.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))
}

/// Um segundo redondo, sem variar, é de onde o Windows parte antes de medir.
fn measured(mean: u32, wobble: u32) -> bool {
    mean > 0 && (mean, wobble) != (1000, 0)
}

pub fn paths() -> Vec<Entry> {
    if MOCK {
        return Vec::new();
    }
    let mut found = Vec::new();
    // SAFETY: a tabela é do Windows e solta aqui.
    unsafe {
        let mut table = std::ptr::null_mut();
        if GetIpPathTable(AF_UNSPEC, &mut table).0 != 0 || table.is_null() {
            return Vec::new();
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        for row in rows.iter().filter(|row| measured(row.RttMean, row.RttDeviation)) {
            let Some(to) = inet(&row.Destination) else { continue };
            found.push((row.RttMean, path_line(to, inet(&row.CurrentNextHop), row.RttMean, row.RttDeviation, row.PathMtu, row.IsReachable != 0)));
        }
        FreeMibTable(table as *const c_void);
    }
    found.sort_by_key(|(mean, _)| std::cmp::Reverse(*mean));
    found.truncate(300);
    facts(PATHS, "", found.into_iter().map(|(_, l)| l).collect())
}

// --- Ponto de acesso móvel ----------------------------------------------------------------------------

/// A Internet deste computador repartida por Wi-Fi, a das Configurações (do Windows 10 em
/// diante). A senha dela nunca é pedida.
fn hotspot() -> Option<Vec<Line>> {
    let profiles = crate::compat::winrt_factory("Windows.Networking.Connectivity.NetworkInformation", &INetworkInformationStatics::IID)?;
    let managers = crate::compat::winrt_factory("Windows.Networking.NetworkOperators.NetworkOperatorTetheringManager", &INetworkOperatorTetheringManagerStatics2::IID)?;
    // SAFETY: as fábricas vieram com a interface pedida; as tabelas são as do tipo.
    let manager = unsafe {
        let profiles = INetworkInformationStatics::from_raw(profiles);
        let managers = INetworkOperatorTetheringManagerStatics2::from_raw(managers);
        let (mut profile, mut manager) = (std::ptr::null_mut(), std::ptr::null_mut());
        if (Interface::vtable(&profiles).GetInternetConnectionProfile)(Interface::as_raw(&profiles), &mut profile).is_err() || profile.is_null() {
            return None;
        }
        let profile = ConnectionProfile::from_raw(profile);
        if (Interface::vtable(&managers).CreateFromConnectionProfile)(Interface::as_raw(&managers), Interface::as_raw(&profile), &mut manager).is_err() || manager.is_null() {
            return None;
        }
        NetworkOperatorTetheringManager::from_raw(manager)
    };
    let state = match manager.TetheringOperationalState().ok()?.0 {
        1 => "Ligado",
        2 => "Desligado",
        3 => "Mudando",
        _ => return None,
    };
    let point = manager.GetCurrentAccessPointConfiguration().ok();
    let band = match point.as_ref().and_then(|point| point.Band().ok()).map(|band| band.0) {
        Some(1) => "2,4 GHz",
        Some(2) => "5 GHz",
        Some(3) => "6 GHz",
        _ => "",
    };
    let name = point.and_then(|point| point.Ssid().ok()).map_or(String::new(), |name| name.to_string_lossy());
    let mut out = vec![line("Ponto de acesso móvel", state, [name.as_str(), band].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))];
    if state == "Ligado" {
        if let (Ok(now), Ok(most)) = (manager.ClientCount(), manager.MaxClientCount()) {
            out.push(line("Aparelhos no ponto de acesso móvel", format!("{now} de {most}"), ""));
        }
        if let Ok(list) = manager.GetTetheringClients() {
            for client in (0..list.Size().unwrap_or(0).min(64)).filter_map(|index| list.GetAt(index).ok()) {
                let names = client.HostNames().map_or(Vec::new(), |names| (0..names.Size().unwrap_or(0).min(4)).filter_map(|index| Some(names.GetAt(index).ok()?.ToString().ok()?.to_string_lossy())).collect());
                out.push(line("Aparelho ligado", client.MacAddress().map_or(String::new(), |mac| mac.to_string_lossy()), names.join(" · ")));
            }
        }
    }
    Some(out)
}

/// Tudo isto, na thread das perguntas demoradas.
pub fn gather() -> Vec<Entry> {
    let mut out = sharing();
    out.extend(neighbours_names());
    out.extend(stack());
    out.extend(shared_addresses());
    out.extend(switches());
    out.extend(facts(LIMITS, "", ask("MSFT_NetQosPolicySettingData", 256).iter().map(limit).collect()));
    out.extend(http());
    out.extend(transfers());
    out.extend(facts(INTERNET, "", hotspot().unwrap_or_default()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(pairs: &[(&str, &str)]) -> Object {
        pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn a_seguranca_dos_compartilhamentos() {
        assert_eq!([old_smb("", None, false), old_smb("Não", None, true), old_smb("", Some(0), true), old_smb("Sim", Some(0), true), old_smb("", None, true)], ["Não instalado", "Desligado", "Desligado", "Ligado", "Ligado"]);
        assert_eq!(setting("x", "", None, "").value, "O padrão deste Windows");
        assert_eq!([setting("x", "", Some(1), "").value, setting("x", "Não", Some(1), "").value], ["Sim", "Não"]);
    }

    #[test]
    fn os_ajustes_do_ip() {
        assert_eq!([interval("00000007000000.000000:000"), interval("00000001013005.000000:000"), interval("20260101000000.000000-180"), interval("")], [Some(604800), Some(91805), None, None]);
        let lines = facts(IP, "", ip_lines(&object(&[("DefaultHopLimit", "128"), ("UseTemporaryAddresses", "1"), ("MaxPreferredLifetime", "00000001000000.000000:000"), ("RandomizeIdentifiers", "7")]), true));
        assert_eq!(lines.iter().map(|(_, _, l)| l.value.as_str()).collect::<Vec<_>>(), ["128", "Usa", "1 dia e 0 h"]);
    }

    #[test]
    fn quem_pode_num_descritor() {
        assert_eq!(allowed("D:(A;;GX;;;NS)(D;;GX;;;WD)(A;;GA;;;S-1-5-80-1)"), ["NS", "S-1-5-80-1"]);
        assert!(allowed("").is_empty());
    }

    #[test]
    fn portas_limites_e_caminhos() {
        let port = object(&[("NatName", "rede"), ("Protocol", "6"), ("ExternalPort", "80"), ("InternalIPAddress", "172.16.0.2"), ("InternalPort", "8080"), ("Active", "Sim")]);
        assert_eq!(mapped(&port), line("Porta 80 (TCP)", "172.16.0.2:8080", "rede"));
        let rule = object(&[("Name", "lenta"), ("AppPathNameMatchCondition", "a.exe"), ("ThrottleRateAction", "2000000"), ("DSCPAction", "-1")]);
        assert_eq!(limit(&rule).detail, "a.exe");
        assert_eq!(limit(&object(&[("Name", "marca"), ("DSCPAction", "46")])), line("marca", "Sem limite de velocidade", "marca DSCP 46"));
        let to: IpAddr = "8.8.8.8".parse().unwrap();
        assert_eq!([measured(24, 6), measured(1000, 0), measured(1000, 500), measured(0, 0)], [true, false, true, false]);
        let key = |item: &str, print: &str| line(item, print, "MY");
        let found = together(vec![key("0.0.0.0:44300", "A"), key("0.0.0.0:44301", "A"), key("0.0.0.0:44302", "B"), key("*:443", "A"), key("*:444", "A"), key("*:446", "A")]);
        assert_eq!(found, [key("0.0.0.0:44300–44301", "A"), key("0.0.0.0:44302", "B"), key("*:443–444", "A"), key("*:446", "A")]);
        assert_eq!(path_line(to, Some("10.0.0.1".parse().unwrap()), 24, 6, 1500, true), line("8.8.8.8", "24 ± 6 ms", "maior pacote: 1.500 bytes · por 10.0.0.1"));
        assert_eq!(progress(0, u64::MAX), bytes(0.0));
    }
}
