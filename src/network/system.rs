//! O que é do computador inteiro: a identidade dele na rede, a Internet, o proxy, os nomes
//! guardados, os ajustes do TCP, os compartilhamentos, a VPN e o que já deu errado.

use std::ffi::c_void;

use windows::Win32::Foundation::{FILETIME, VARIANT_TRUE};
use windows::Win32::NetworkManagement::IpHelper::{ConvertInterfaceAliasToLuid, FIXED_INFO_W2KSP1, GetIfEntry2, GetNetworkParams, MIB_IF_ROW2};
use windows::Win32::NetworkManagement::NetManagement::{NetApiBufferFree, NetGetJoinInformation};
use windows::Win32::NetworkManagement::Rras::{
    HRASCONN, RAS_PROJECTION_INFO, RAS_STATS, RASAPIVERSION_601, RASCONNSTATUSW, RASCONNW, RASENTRYNAMEW, RASTUNNELENDPOINT, RasEnumConnectionsW, RasEnumEntriesW, RasGetConnectStatusW, RasGetConnectionStatistics,
    RasGetProjectionInfoEx,
};
use windows::Win32::NetworkManagement::WindowsFirewall::{INetConnection, INetSharingManager, NetSharingManager};
use windows::Win32::Networking::NetworkListManager::{INetwork, INetworkConnection, INetworkConnectionCost, INetworkListManager, NLM_DATAPLAN_STATUS, NLM_ENUM_NETWORK_ALL, NetworkListManager};
use windows::Win32::Networking::WinHttp::{WINHTTP_PROXY_INFO, WinHttpGetDefaultProxyConfiguration};
use windows::Win32::Networking::WinSock::{WSACleanup, WSADATA, WSAEnumNameSpaceProvidersW, WSANAMESPACE_INFOW, WSAPROTOCOL_INFOW, WSAStartup, WSCEnumProtocols, WSCGetProviderPath};
use windows::Win32::Storage::FileSystem::{FILE_INFO_3, NetFileEnum, NetSessionEnum, NetShareEnum, SESSION_INFO_10, SHARE_INFO_1, SHARE_INFO_502};
use windows::Win32::System::Com::StructuredStorage::IPropertyBag;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{Interface, PCWSTR, PWSTR, w};

use super::address::span;
use super::{ACCESS, CACHE, CIPHERED, Entry, FAULTS, HOSTS, IDENTITY, INTERNET, KNOWN, LIBRARY, Line, PORTS, PROXY, REMOTE, RULES, SHARES, TCP, facts, line, yes_no};
use crate::perf::{bytes, thousands};
use crate::person;
use crate::sections::Key;
use crate::wmi;

pub(super) fn local(path: &str) -> Option<Key> {
    Key::open(HKEY_LOCAL_MACHINE, path, KEY_WOW64_64KEY)
}

unsafe fn text(p: PWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string() }.unwrap_or_default() }
}

/// Texto de tamanho fixo, na página de código do Windows (nomes de máquina são ASCII).
fn narrow(data: &[i8]) -> String {
    data.iter().take_while(|c| **c != 0).map(|c| *c as u8 as char).collect()
}

fn fixed(data: &[u16]) -> String {
    String::from_utf16_lossy(&data[..data.iter().position(|c| *c == 0).unwrap_or(data.len())])
}

// --- Identificação --------------------------------------------------------------------

pub fn identity() -> Vec<Entry> {
    let mut out = Vec::new();
    let mut bytes = 0u32;
    unsafe {
        let _ = GetNetworkParams(None, &mut bytes);
        let mut buffer = vec![0u64; (bytes as usize).max(size_of::<FIXED_INFO_W2KSP1>()).div_ceil(8)];
        bytes = (buffer.len() * 8) as u32;
        if GetNetworkParams(Some(buffer.as_mut_ptr() as *mut FIXED_INFO_W2KSP1), &mut bytes).0 == 0 {
            let info = &*(buffer.as_ptr() as *const FIXED_INFO_W2KSP1);
            out.push(line("Nome na rede", narrow(&info.HostName), "o do TCP/IP e do DNS"));
            out.push(line("Domínio do DNS", narrow(&info.DomainName), "completa o nome"));
            let node = match info.NodeType {
                1 => "Difusão",
                2 => "Pergunta ao servidor WINS",
                4 => "Difusão e depois o servidor WINS",
                8 => "Servidor WINS e depois a difusão",
                _ => "",
            };
            out.push(line("Procura de nomes antigos (NetBIOS)", node, ""));
            out.push(line("Encaminha pacotes entre as placas", yes_no(info.EnableRouting != 0), "com isso ligado, funciona como um roteador"));
            out.push(line("Repassa perguntas do WINS", yes_no(info.EnableProxy != 0), ""));
        }
        let mut name = [0u16; 256];
        let mut length = name.len() as u32;
        if GetComputerNameExW(ComputerNameNetBIOS, Some(PWSTR(name.as_mut_ptr())), &mut length).is_ok() {
            out.insert(1.min(out.len()), line("Nome para o Windows antigo (NetBIOS)", fixed(&name), "até 15 letras"));
        }
        let (mut joined, mut kind) = (PWSTR::null(), Default::default());
        if NetGetJoinInformation(None, &mut joined, &mut kind) == 0 {
            let name = text(joined);
            let _ = NetApiBufferFree(Some(joined.0 as *const c_void));
            match kind.0 {
                2 => out.push(line("Grupo de trabalho", name, "")),
                3 => out.push(line("Domínio do Windows", name, "o computador é administrado por ele")),
                _ => {}
            }
        }
    }
    if let Some(key) = local(r"SYSTEM\CurrentControlSet\Services\LanmanServer\Parameters") {
        out.push(line("Descrição na rede", key.text("srvcomment"), "o que os outros veem ao lado do nome"));
    }
    if let Some(key) = local(r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters") {
        out.push(line("Finais tentados nos nomes curtos", key.text("SearchList"), "lista fixada à mão ou pela empresa"));
    }
    facts(IDENTITY, "", out)
}

// --- Rede e Internet ------------------------------------------------------------------

#[derive(Default)]
pub struct Access {
    pub cards: Vec<(String, Vec<Entry>)>,
    pub system: Vec<Entry>,
}

/// O que se alcança em IPv4 e em IPv6, dos sinais do Windows.
fn reach(flags: i32) -> [&'static str; 2] {
    [(0x40, 0x20, 0x10, 0x1), (0x400, 0x200, 0x100, 0x2)].map(|(internet, routed, subnet, silent)| match flags {
        f if f & internet != 0 => "Internet",
        f if f & routed != 0 => "Rede local, com roteador",
        f if f & subnet != 0 => "Só os vizinhos",
        f if f & silent != 0 => "Ligada, sem tráfego",
        _ => "Nada",
    })
}

fn category(kind: i32) -> &'static str {
    match kind {
        0 => "Pública",
        1 => "Particular",
        2 => "Do domínio",
        _ => "",
    }
}

/// O custo dos dados, dos sinais do Windows: ilimitado, com franquia, e o que já passou.
fn cost(flags: u32) -> (&'static str, String) {
    let value = match flags & 0xFFFF {
        1 => "Ilimitada",
        2 => "Limitada, com franquia",
        4 => "Limitada, paga pelo que usa",
        _ => "",
    };
    let notes = [(0x1_0000, "passou da franquia"), (0x2_0000, "rede congestionada"), (0x4_0000, "em roaming"), (0x8_0000, "perto do fim da franquia")];
    (value, notes.iter().filter(|(bit, _)| flags & bit != 0).map(|(_, note)| *note).collect::<Vec<_>>().join(" · "))
}

fn time(low: u32, high: u32) -> String {
    let time = (high as i64) << 32 | low as i64;
    if time > 0 { crate::process::local_time(time) } else { String::new() }
}

fn moment(time_of: FILETIME) -> String {
    time(time_of.dwLowDateTime, time_of.dwHighDateTime)
}

/// O firewall do Windows no perfil da rede: a política da empresa vale mais.
fn firewall(kind: i32) -> &'static str {
    let profile = ["PublicProfile", "StandardProfile", "DomainProfile"].get(kind as usize).copied().unwrap_or("");
    let policy = local(&format!(r"SOFTWARE\Policies\Microsoft\WindowsFirewall\{profile}")).and_then(|key| key.dword("EnableFirewall"));
    let own = || local(&format!(r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\{profile}")).and_then(|key| key.dword("EnableFirewall"));
    match policy.or_else(own) {
        Some(0) => "Desligado",
        Some(_) => "Ligado",
        None => "",
    }
}

/// O que atrapalha a Internet, anotado na própria rede: uma página de entrada, um proxy.
fn obstacle(network: &INetwork) -> &'static str {
    let Ok(bag) = network.cast::<IPropertyBag>() else { return "" };
    let read = |name: PCWSTR| unsafe {
        let mut value = VARIANT::default();
        // SAFETY: a propriedade é um inteiro de 32 bits, e o tipo é conferido (3 e 19).
        match bag.Read(name, &mut value, None) {
            Ok(()) if [3, 19].contains(&value.Anonymous.Anonymous.vt.0) => value.Anonymous.Anonymous.Anonymous.ulVal,
            _ => 0,
        }
    };
    let flags = read(w!("NA_InternetConnectivityV4")) | read(w!("NA_InternetConnectivityV6"));
    match flags {
        f if f & 1 != 0 => "uma página de entrada segura a conexão: abra o navegador",
        f if f & 2 != 0 => "por um proxy",
        _ => "",
    }
}

fn connection(link: &INetworkConnection) -> Option<(String, Vec<Entry>)> {
    let mut out = Vec::new();
    unsafe {
        let guid = link.GetAdapterId().ok()?;
        let network = link.GetNetwork().ok()?;
        out.push(line("Rede", network.GetName().map_or(String::new(), |name| String::from_utf16_lossy(&name)), ""));
        let kind = network.GetCategory().map_or(-1, |kind| kind.0);
        let seen = if kind == 0 { "este computador fica escondido dos outros" } else { "os outros podem ver este computador" };
        out.push(line("Tipo da rede", category(kind), if kind < 0 { "" } else { seen }));
        out.push(line("Firewall do Windows nesta rede", firewall(kind), ""));
        let [v4, v6] = reach(link.GetConnectivity().map_or(0, |flags| flags.0));
        out.push(line("Alcance em IPv4", v4, obstacle(&network)));
        out.push(line("Alcance em IPv6", v6, ""));
        let domain = ["", "Sim, sem se identificar", "Sim, identificado"].get(network.GetDomainType().map_or(0, |kind| kind.0) as usize).copied().unwrap_or("");
        out.push(line("Rede de um domínio", domain, ""));
        let [mut a, mut b, mut c, mut d] = [0u32; 4];
        if network.GetTimeCreatedAndConnected(&mut a, &mut b, &mut c, &mut d).is_ok() {
            out.push(line("Conectada desde", time(c, d), ""));
            out.push(line("Conhecida desde", time(a, b), ""));
        }
        if let Ok(price) = link.cast::<INetworkConnectionCost>() {
            let (value, detail) = price.GetCost().map_or(("", String::new()), cost);
            out.push(line("Franquia de dados", value, detail));
            let mut plan = NLM_DATAPLAN_STATUS::default();
            if price.GetDataPlanStatus(&mut plan).is_ok() {
                let known = |value: u32| (value != u32::MAX).then_some(value);
                let mega = |value: u32| bytes(value as f64 * 1048576.0);
                if let Some(used) = known(plan.UsageData.UsageInMegabytes) {
                    out.push(line("Gasto da franquia", mega(used), moment(plan.UsageData.LastSyncTime)));
                }
                if let Some(limit) = known(plan.DataLimitInMegabytes) {
                    out.push(line("Tamanho da franquia", mega(limit), ""));
                }
                out.push(line("A franquia recomeça em", moment(plan.NextBillingCycle), ""));
            }
        }
        Some((format!("{{{guid:?}}}"), facts(ACCESS, "", out)))
    }
}

/// As redes: a de cada placa, e as que o Windows já conhece.
pub fn access() -> Access {
    let mut out = Access::default();
    unsafe {
        let Ok(manager) = CoCreateInstance::<_, INetworkListManager>(&NetworkListManager, None, CLSCTX_ALL) else { return out };
        let [v4, v6] = reach(manager.GetConnectivity().map_or(0, |flags| flags.0));
        out.system.extend(facts(INTERNET, "", vec![line("Alcance em IPv4", v4, "pela melhor das conexões"), line("Alcance em IPv6", v6, "pela melhor das conexões")]));
        if let Ok(links) = manager.GetNetworkConnections() {
            let mut next = [None];
            while links.Next(&mut next, None).is_ok() {
                let Some(link) = next[0].take() else { break };
                out.cards.extend(connection(&link));
            }
        }
        if let Ok(networks) = manager.GetNetworks(NLM_ENUM_NETWORK_ALL) {
            let mut known = Vec::new();
            let mut next = [None];
            while networks.Next(&mut next, None).is_ok() {
                let Some(network) = next[0].take() else { break };
                let [mut a, mut b, mut c, mut d] = [0u32; 4];
                let _ = network.GetTimeCreatedAndConnected(&mut a, &mut b, &mut c, &mut d);
                let on = network.IsConnected().is_ok_and(|on| on == VARIANT_TRUE);
                let kind = category(network.GetCategory().map_or(-1, |kind| kind.0));
                let value = if on { "Conectada".to_string() } else { time(c, d) };
                let detail = [kind.to_string(), format!("conhecida desde {}", time(a, b))].join(" · ");
                known.push(((d as u64) << 32 | c as u64, line(network.GetName().map_or(String::new(), |name| String::from_utf16_lossy(&name)), value, detail)));
            }
            // A de uso mais recente primeiro.
            known.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
            out.system.extend(facts(KNOWN, "", known.into_iter().map(|(_, l)| l).collect()));
        }
    }
    out
}

/// As placas que repartem a Internet com outras (o compartilhamento do Windows).
pub fn sharing() -> Vec<(String, Vec<Entry>)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(manager) = CoCreateInstance::<_, INetSharingManager>(&NetSharingManager, None, CLSCTX_ALL) else { return out };
        let Ok(all) = manager.EnumEveryConnection().and_then(|all| all._NewEnum()).and_then(|all| all.cast::<IEnumVARIANT>()) else { return out };
        let (mut next, mut got) = ([VARIANT::default()], 0);
        while all.Next(&mut next, &mut got).is_ok() && got == 1 {
            // SAFETY: a coleção só tem objetos; o tipo é conferido (9 e 13).
            let inner = &next[0].Anonymous.Anonymous;
            let object = if [9, 13].contains(&inner.vt.0) { inner.Anonymous.punkVal.as_ref().and_then(|object| object.cast::<INetConnection>().ok()) } else { None };
            next = [VARIANT::default()];
            let Some(object) = object else { continue };
            let Ok(guid) = manager.get_NetConnectionProps(&object).and_then(|props| props.Guid()) else { continue };
            let Ok(config) = manager.get_INetSharingConfigurationForINetConnection(&object) else { continue };
            let on = config.SharingEnabled().is_ok_and(|on| on == VARIANT_TRUE);
            let role = config.SharingConnectionType().map_or("", |kind| if kind.0 == 0 { "esta tem a Internet, que as outras usam" } else { "esta recebe a Internet de outra" });
            out.push((String::from_utf16_lossy(&guid), facts(ACCESS, "", vec![line("Internet repartida com outros", yes_no(on), if on { role } else { "" })])));
        }
    }
    out
}

// --- Proxy ----------------------------------------------------------------------------

/// Os sinais das conexões do Windows: 2 = servidor, 4 = roteiro, 8 = procura sozinho.
fn automatic(data: &[u8]) -> bool {
    data.get(8).is_some_and(|flags| flags & 8 != 0)
}

pub fn proxy() -> Vec<Entry> {
    let mut own = Vec::new();
    if let Some(key) = person::key(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings") {
        let on = key.dword("ProxyEnable") == Some(1);
        own.push(line("Usa um servidor proxy", yes_no(on), "a escolha de quem usa este computador"));
        own.push(line("Servidor", key.text("ProxyServer"), if on { "" } else { "guardado, sem uso" }));
        own.push(line("Endereços que vão direto", key.text("ProxyOverride"), ""));
        own.push(line("Roteiro de configuração (PAC)", key.text("AutoConfigURL"), ""));
        let detect = key.values().into_iter().find(|(name, ..)| name == "AutoDetect").map(|(_, _, data)| data.first() == Some(&1));
        let connections = person::key(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Connections");
        let detect = detect.or_else(|| connections?.values().into_iter().find(|(name, ..)| name == "DefaultConnectionSettings").map(|(_, _, data)| automatic(&data)));
        if let Some(on) = detect {
            own.push(line("Procura o proxy da rede sozinho", yes_no(on), "WPAD"));
        }
    }
    let mut services = Vec::new();
    unsafe {
        let mut info = WINHTTP_PROXY_INFO::default();
        if WinHttpGetDefaultProxyConfiguration(&mut info).is_ok() {
            // 1 = direto, 3 = por um servidor.
            services.push(line("Usa um servidor proxy", yes_no(info.dwAccessType.0 == 3), "vale para os serviços do Windows"));
            services.push(line("Servidor", text(info.lpszProxy), ""));
            services.push(line("Endereços que vão direto", text(info.lpszProxyBypass), ""));
            for p in [info.lpszProxy, info.lpszProxyBypass] {
                if !p.is_null() {
                    let _ = windows::Win32::Foundation::GlobalFree(Some(windows::Win32::Foundation::HGLOBAL(p.0 as *mut c_void)));
                }
            }
        }
    }
    let mut out = facts(PROXY, "", own);
    out.extend(facts(PROXY, "Dos serviços do Windows", services));
    out
}

// --- Nomes ----------------------------------------------------------------------------

type Object = Vec<(String, String)>;

pub(super) fn get<'a>(object: &'a Object, name: &str) -> &'a str {
    object.iter().find(|(found, _)| found.eq_ignore_ascii_case(name)).map_or("", |(_, value)| value)
}

/// As linhas que valem num arquivo de nomes: o endereço, cada nome e, no `lmhosts`, os
/// avisos que vêm depois de `#`.
fn hosts(content: &str, tagged: bool) -> Vec<Line> {
    let mut out = Vec::new();
    for text in content.lines() {
        let (bare, tags) = text.split_once('#').unwrap_or((text, ""));
        let mut words = bare.split_whitespace();
        if let Some(address) = words.next() {
            let blocked = ["0.0.0.0", "127.0.0.1", "::1", "::"].contains(&address);
            let detail = if tagged && !tags.is_empty() { format!("#{}", tags.trim()) } else if blocked { "aponta para esta máquina: na prática, bloqueado".to_string() } else { String::new() };
            out.extend(words.map(|name| line(name, address, detail.clone())));
        }
    }
    out
}

fn record(kind: u32) -> String {
    match kind {
        1 => "A (IPv4)".to_string(),
        2 => "NS (servidor de nomes)".to_string(),
        5 => "CNAME (apelido)".to_string(),
        6 => "SOA (dono da zona)".to_string(),
        12 => "PTR (nome de um endereço)".to_string(),
        15 => "MX (correio)".to_string(),
        16 => "TXT (texto)".to_string(),
        28 => "AAAA (IPv6)".to_string(),
        33 => "SRV (serviço)".to_string(),
        65 => "HTTPS".to_string(),
        0 => String::new(),
        other => format!("registro do tipo {other}"),
    }
}

fn cached(object: &Object) -> Line {
    let name = Some(get(object, "Entry")).filter(|name| !name.is_empty()).unwrap_or(get(object, "Name"));
    let number = |field: &str| get(object, field).parse::<u64>().ok();
    known_name(name, number("Type").unwrap_or(0) as u32, number("Status").unwrap_or(0) as i32, get(object, "Data"), number("TimeToLive"))
}

/// Um nome guardado: o que ele responde, ou que não há resposta, e até quando vale.
fn known_name(name: &str, kind: u32, status: i32, data: &str, left: Option<u64>) -> Line {
    let value = match status {
        9003 => "Não existe",
        9701 => "Sem resposta desse tipo",
        _ => data,
    };
    let left = left.map_or(String::new(), |seconds| format!("vale por mais {}", span(seconds)));
    line(name, if value.is_empty() { "—" } else { value }, [record(kind), left].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))
}

/// Uma pergunta de nome vista passar: o nome, a resposta, e quem perguntou, o quê e quando.
pub fn asked(question: &crate::etwnet::Question, program: &str) -> Line {
    let answer = match question.status {
        0 if question.addresses.is_empty() => "—".to_string(),
        0 => question.addresses.iter().map(|ip| ip.to_string()).collect::<Vec<_>>().join(", "),
        9003 => "Não existe".to_string(),
        9701 => "Sem resposta desse tipo".to_string(),
        1460 => "Sem resposta do servidor".to_string(),
        error => format!("erro {error}"),
    };
    let who = if program.is_empty() { format!("PID {}", question.pid) } else { format!("{program} (PID {})", question.pid) };
    line(&question.name, answer, [who, record(question.kind), crate::process::local_time(question.at)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))
}

/// Os endereços a que os nomes guardados levam. Mais de um nome pode dar no mesmo.
pub fn cached_addresses() -> Vec<(std::net::IpAddr, String)> {
    let pairs: Vec<(String, String)> = match wmi::query(r"root\StandardCimv2", "SELECT Entry, Data FROM MSFT_DNSClientCache WHERE Status = 0 AND (Type = 1 OR Type = 28)", 1000) {
        Ok(objects) => objects.iter().map(|object| (get(object, "Data").to_string(), get(object, "Entry").to_string())).collect(),
        Err(_) => crate::compat::cached_names().unwrap_or_default().into_iter().filter(|name| name.status == 0).map(|name| (name.data, name.name)).collect(),
    };
    pairs.into_iter().filter_map(|(data, name)| Some((data.trim().parse().ok()?, name))).collect()
}

pub fn names() -> Vec<Entry> {
    let mut cache: Vec<Line> = match wmi::query(r"root\StandardCimv2", "SELECT * FROM MSFT_DNSClientCache", 1000) {
        Ok(objects) => objects.iter().map(cached).collect(),
        Err(_) => match crate::compat::cached_names() {
            Some(names) => names.iter().map(|name| known_name(&name.name, name.kind as u32, name.status, &name.data, Some(name.left as u64).filter(|left| *left > 0))).collect(),
            None => vec![line("Nomes guardados", crate::sensors::NOT_REPORTED, "o serviço Cliente DNS está parado")],
        },
    };
    cache.sort_by_key(|l| l.item.to_lowercase());
    let mut out = facts(CACHE, "", cache);
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let content = |name: &str| String::from_utf8_lossy(&std::fs::read(format!(r"{system}\System32\drivers\etc\{name}")).unwrap_or_default()).into_owned();
    let list = hosts(&content("hosts"), false);
    out.extend(facts(HOSTS, "", if list.is_empty() { vec![line("Nomes fixados", "Nenhum", "o arquivo só tem comentários")] } else { list }));
    out.extend(facts(HOSTS, "Nomes do Windows antigo (lmhosts)", hosts(&content("lmhosts"), true)));
    const KNOWN_SERVERS: &str = r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DohWellKnownServers";
    if let Some(key) = local(KNOWN_SERVERS) {
        let mode = local(r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters").and_then(|key| key.dword("EnableAutoDoh"));
        let mut servers = Vec::new();
        if let Some(mode) = mode {
            servers.push(line("Usa sempre que o servidor souber", yes_no(mode == 2), ""));
        }
        servers.extend(key.subkeys().into_iter().map(|server| {
            let address = local(&format!(r"{KNOWN_SERVERS}\{server}")).map_or(String::new(), |key| key.text("Template"));
            line(server, address, "servidor que o Windows conhece")
        }));
        out.extend(facts(CIPHERED, "", servers));
    }
    out
}

/// Os domínios que têm servidor de DNS próprio (NRPT: a empresa ou a VPN os põem) e as
/// portas que o Windows repassa a outro endereço (`netsh interface portproxy`).
pub fn rules() -> Vec<Entry> {
    let mut domains = Vec::new();
    for path in [r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient\DnsPolicyConfig", r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig"] {
        for rule in local(path).map_or(Vec::new(), |key| key.subkeys()) {
            let Some(key) = local(&format!(r"{path}\{rule}")) else { continue };
            let servers = [key.text("GenericDNSServers"), key.text("DirectAccessDNSServers")].into_iter().find(|servers| !servers.is_empty()).unwrap_or("—".into());
            domains.push(line(key.text("Name"), servers.replace(';', ", "), "regra da empresa ou de uma VPN"));
        }
    }
    let mut ports = Vec::new();
    for (path, note) in [("v4tov4", "IPv4 → IPv4"), ("v4tov6", "IPv4 → IPv6"), ("v6tov4", "IPv6 → IPv4"), ("v6tov6", "IPv6 → IPv6")] {
        let all = local(&format!(r"SYSTEM\CurrentControlSet\Services\PortProxy\{path}\tcp")).map_or(Vec::new(), |key| key.values());
        ports.extend(all.iter().map(|(from, kind, to)| line(port_of(from), port_of(&crate::sections::reg_text(*kind, to)), note)));
    }
    let mut out = facts(RULES, "", domains);
    out.extend(facts(PORTS, "", ports));
    out
}

/// "0.0.0.0/8080" como se escreve: "0.0.0.0:8080".
fn port_of(place: &str) -> String {
    match place.rsplit_once('/') {
        Some((address, port)) if address.contains(':') => format!("[{address}]:{port}"),
        Some((address, port)) => format!("{address}:{port}"),
        None => place.to_string(),
    }
}

// --- TCP ------------------------------------------------------------------------------

/// Uma propriedade do WMI: o nome, o que dizer, os nomes dos valores e a unidade.
type Property = (&'static str, &'static str, &'static [&'static str], &'static str);

const OFF_ON: &[&str] = &["Desligado", "Ligado"];
const WINDOW: &[&str] = &["Desligada", "Muito restrita", "Restrita", "Normal", "Experimental"];
const TEMPLATE: [Property; 17] = [
    ("AutoTuningLevelLocal", "Janela de recebimento que cresce", WINDOW, ""),
    ("AutoTuningLevelGroupPolicy", "A mesma, pela empresa", WINDOW, ""),
    ("ScalingHeuristics", "Diminui a janela se a rede não aguenta", OFF_ON, ""),
    ("CongestionProvider", "Controle de congestionamento", &["O padrão do Windows", "", "CTCP", "DCTCP", "NewReno", "CUBIC", "BBR2"], ""),
    ("EcnCapability", "Aviso de congestionamento (ECN)", OFF_ON, ""),
    ("Timestamps", "Hora em cada pacote", &["Desligado", "Ligado", "Se o outro lado pedir"], ""),
    ("InitialCongestionWindow", "Pacotes no começo, sem esperar resposta", &[], ""),
    ("InitialRto", "Espera antes de repetir, no começo", &[], "ms"),
    ("MinRto", "Menor espera antes de repetir", &[], "ms"),
    ("MaxSynRetransmissions", "Tentativas de abrir uma conexão", &[], ""),
    ("NonSackRttResiliency", "Tolera atraso variável sem SACK", OFF_ON, ""),
    ("DelayedAckTimeout", "Espera para confirmar o recebimento", &[], "ms"),
    ("DelayedAckFrequency", "Confirma a cada tantos pacotes", &[], ""),
    ("CwndRestart", "Recomeça devagar depois de parado", OFF_ON, ""),
    ("MemoryPressureProtection", "Proteção contra falta de memória", &["Desligado", "Ligado", "O padrão do Windows"], ""),
    ("DynamicPortRangeStartPort", "Primeira porta para conexões daqui", &[], ""),
    ("DynamicPortRangeNumberOfPorts", "Quantas portas para conexões daqui", &[], ""),
];
const GLOBAL: [Property; 7] = [
    ("ReceiveSideScaling", "Reparte o recebimento entre os núcleos (RSS)", OFF_ON, ""),
    ("ReceiveSegmentCoalescing", "Junta os recebimentos (RSC)", OFF_ON, ""),
    ("TaskOffload", "Deixa a placa fazer parte do trabalho", OFF_ON, ""),
    ("Chimney", "Entrega a conexão inteira à placa", &["Desligado", "Ligado", "Automático"], ""),
    ("NetworkDirect", "Acesso direto à memória (RDMA)", OFF_ON, ""),
    ("NetworkDirectAcrossIPSubnets", "Acesso direto entre redes diferentes", &["Não", "Sim"], ""),
    ("PacketCoalescingFilter", "Junta os pacotes de difusão antes de avisar", OFF_ON, ""),
];

/// "@%SystemRoot%\\system32\\nlasvc.dll,-1000", sem o texto que devia estar lá → "nlasvc.dll".
fn file_name(written: &str) -> String {
    if !written.starts_with('@') {
        return written.to_string();
    }
    let path = written.split(',').next().unwrap_or("");
    path.rsplit('\\').next().unwrap_or("").trim_start_matches('@').to_string()
}

fn describe(object: &Object, properties: &[Property]) -> Vec<Line> {
    properties
        .iter()
        .map(|(property, item, names, unit)| {
            let raw = get(object, property);
            // Fora da lista, a empresa não escolheu nada.
            if *property == "AutoTuningLevelGroupPolicy" && raw.parse::<usize>().is_ok_and(|at| at >= names.len()) {
                return line(*item, "", "");
            }
            let named = raw.parse::<usize>().ok().and_then(|at| names.get(at)).filter(|name| !name.is_empty());
            let value = match named {
                Some(name) => name.to_string(),
                None if raw.is_empty() => String::new(),
                None if !names.is_empty() => format!("código {raw}"),
                None if !unit.is_empty() => format!("{raw} {unit}"),
                None => raw.to_string(),
            };
            line(*item, value, "")
        })
        .collect()
}

/// O que alguém mudou à mão no registro: sem o valor, vale o do Windows.
const TWEAKS: [(&str, &str, &str); 10] = [
    ("DefaultTTL", "Saltos que um pacote aguenta (TTL)", ""),
    ("TcpTimedWaitDelay", "Segundos até liberar uma porta fechada", ""),
    ("MaxUserPort", "Última porta para conexões daqui", ""),
    ("TcpNumConnections", "Máximo de conexões", ""),
    ("KeepAliveTime", "Tempo até conferir uma conexão parada", "em milissegundos"),
    ("TcpMaxDataRetransmissions", "Repetições antes de desistir", ""),
    ("EnablePMTUDiscovery", "Descobre o maior pacote do caminho", "1 = sim"),
    ("Tcp1323Opts", "Janelas grandes e hora nos pacotes", ""),
    ("SackOpts", "Confirmação seletiva (SACK)", "1 = sim"),
    ("IPEnableRouter", "Encaminha pacotes entre as placas", "1 = sim"),
];

pub fn tcp() -> Vec<Entry> {
    let mut out = Vec::new();
    let ask = |class: &str| wmi::query(r"root\StandardCimv2", &format!("SELECT * FROM {class}"), 32).unwrap_or_default();
    if let Some(object) = ask("MSFT_NetOffloadGlobalSetting").first() {
        out.extend(facts(TCP, "", describe(object, &GLOBAL)));
    }
    let tuned = local(r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters");
    let tweaks = TWEAKS.iter().filter_map(|(name, item, detail)| Some(line(*item, tuned.as_ref()?.dword(name)?, *detail))).collect();
    out.extend(facts(TCP, "Mudado no registro", tweaks));
    let v6 = local(r"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters").and_then(|key| key.dword("DisabledComponents")).unwrap_or(0);
    if v6 != 0 {
        out.extend(facts(TCP, "Mudado no registro", vec![line("Partes do IPv6 desligadas", format!("0x{v6:X}"), if v6 & 0xFF == 0xFF { "todo ele" } else { "" })]));
    }
    for object in ask("MSFT_NetTCPSetting") {
        let name = get(&object, "SettingName");
        // "Automatic" só escolhe entre os outros: não tem valores.
        let lines = describe(&object, &TEMPLATE);
        if !name.is_empty() && lines.iter().filter(|l| !l.value.is_empty()).count() > 3 {
            out.extend(facts(TCP, &format!("Modelo {name}"), lines));
        }
    }
    out
}

// --- Compartilhamentos ----------------------------------------------------------------

/// Chama uma das listas do serviço de rede e entrega cada linha.
unsafe fn list<T>(call: impl Fn(*mut *mut u8, *mut u32, *mut u32) -> u32, mut each: impl FnMut(&T)) -> bool {
    let (mut data, mut read, mut total) = (std::ptr::null_mut(), 0, 0);
    let status = call(&mut data, &mut read, &mut total);
    if !data.is_null() {
        // SAFETY: o serviço põe `read` linhas do tipo pedido em `data`.
        unsafe {
            if status == 0 || status == 234 {
                std::slice::from_raw_parts(data as *const T, read as usize).iter().for_each(&mut each);
            }
            let _ = NetApiBufferFree(Some(data as *const c_void));
        }
    }
    status == 0 || status == 234
}

/// Quem leva o tráfego dos programas e quem lhes responde pelos nomes. Um programa pode
/// se pôr no meio dos dois: antivírus, controle dos pais e também o que não presta.
pub fn library() -> Vec<Entry> {
    let mut carriers: Vec<Line> = Vec::new();
    let mut names = Vec::new();
    unsafe {
        let mut data = WSADATA::default();
        if WSAStartup(0x0202, &mut data) != 0 {
            return Vec::new();
        }
        let (mut size, mut error) = (0, 0);
        WSCEnumProtocols(None, None, &mut size, &mut error);
        let mut list = vec![WSAPROTOCOL_INFOW::default(); size as usize / size_of::<WSAPROTOCOL_INFOW>() + 1];
        size = (list.len() * size_of::<WSAPROTOCOL_INFOW>()) as u32;
        let count = WSCEnumProtocols(None, Some(list.as_mut_ptr()), &mut size, &mut error);
        for one in list.iter().take(count.max(0) as usize) {
            let (mut path, mut length) = ([0u16; 260], 260);
            WSCGetProviderPath(&one.ProviderId, PWSTR(path.as_mut_ptr()), &mut length, &mut error);
            let detail = if one.ProtocolChain.ChainLen == 1 { "fala direto com o Windows" } else { "um programa no meio do caminho: o tráfego dos outros passa por ele" };
            let path = Some(fixed(&path)).filter(|path| !path.is_empty()).unwrap_or("—".into());
            let one = line(fixed(&one.szProtocol), path, detail);
            if !carriers.contains(&one) {
                carriers.push(one);
            }
        }
        // Os nomes vêm depois das fichas, no mesmo bloco.
        let mut room = 16u32 << 10;
        let mut block = vec![0u64; room as usize / 8];
        let count = WSAEnumNameSpaceProvidersW(&mut room, block.as_mut_ptr() as *mut WSANAMESPACE_INFOW);
        for at in 0..count.max(0) as usize {
            let one = &*(block.as_ptr() as *const WSANAMESPACE_INFOW).add(at);
            let kind = match one.dwNameSpace {
                12 => "DNS e arquivo hosts",
                15 => "Domínio e rede local",
                16 => "Bluetooth",
                37 | 38 | 39 => "Nomes entre vizinhos (PNRP)",
                _ => "Outro",
            };
            let written = one.lpszIdentifier.to_string().unwrap_or_default();
            let title = Some(crate::facts::indirect(&written)).filter(|title| !title.is_empty()).unwrap_or_else(|| file_name(&written));
            names.push(line(title, kind, if one.fActive.as_bool() { "" } else { "desligado" }));
        }
        WSACleanup();
    }
    let mut out = facts(LIBRARY, "Quem leva o tráfego dos programas", carriers);
    out.extend(facts(LIBRARY, "Quem responde pelos nomes", names));
    out
}

const ALL: u32 = u32::MAX;

fn share_kind(kind: u32, name: &str) -> &'static str {
    match (kind & 0xFF, kind & 0x8000_0000 != 0 || name.ends_with('$')) {
        (0, true) => "pasta, escondida: feita pelo Windows ou de propósito",
        (0, false) => "pasta",
        (1, _) => "impressora",
        (2, _) => "dispositivo",
        (3, _) => "comunicação entre programas",
        _ => "",
    }
}

/// O que este computador oferece aos outros (também nas Informações adicionais).
pub fn offered() -> Vec<Line> {
    let mut given = Vec::new();
    unsafe {
        // O nível 502 (pasta e uso) pede administrador; o 1, não.
        let full = list::<SHARE_INFO_502>(
            |data, read, total| NetShareEnum(None, 502, data, ALL, read, total, None),
            |share| {
                let (name, path) = (text(share.shi502_netname), text(share.shi502_path));
                let used = if share.shi502_current_uses > 0 { format!("em uso por {}", share.shi502_current_uses) } else { String::new() };
                let detail = [share_kind(share.shi502_type.0, &name).to_string(), text(share.shi502_remark), used].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                given.push(line(name, if path.is_empty() { "—".to_string() } else { path }, detail));
            },
        );
        if !full {
            list::<SHARE_INFO_1>(
                |data, read, total| NetShareEnum(None, 1, data, ALL, read, total, None),
                |share| {
                    let name = text(share.shi1_netname);
                    given.push(line(name.clone(), "—", share_kind(share.shi1_type.0, &name)));
                },
            );
        }
    }
    given
}

/// Um dos caminhos que o SMB 3 achou até um servidor: ele pode usar vários ao mesmo tempo.
fn channel(object: &Object) -> Line {
    let field = |name: &str| get(object, name);
    let state = match (field("Failed"), field("Selected")) {
        ("Sim", _) => "Falhou",
        (_, "Sim") => "Em uso",
        _ => "De reserva",
    };
    let mut about = vec![field("ClientInterfaceFriendlyName").to_string()];
    if !field("ClientIpAddress").is_empty() && !field("ServerIpAddress").is_empty() {
        about.push(format!("de {} para {}", field("ClientIpAddress"), field("ServerIpAddress")));
    }
    if !field("CurrentChannels").is_empty() && !field("MaxChannels").is_empty() {
        about.push(format!("{} de {} conexões", field("CurrentChannels"), field("MaxChannels")));
    }
    if !matches!(field("FailureCount"), "" | "0") {
        about.push(format!("falhas: {}", field("FailureCount")));
    }
    about.retain(|part| !part.is_empty());
    line(format!(r"\\{}", field("ServerName")), state, about.join(" · "))
}

pub fn shares() -> Vec<Entry> {
    let (given, mut people, mut files) = (offered(), Vec::new(), Vec::new());
    unsafe {
        list::<SESSION_INFO_10>(
            |data, read, total| NetSessionEnum(None, None, None, 10, data, ALL, read, total, None),
            |session| people.push(line(text(session.sesi10_cname), text(session.sesi10_username), format!("há {}, parada há {}", span(session.sesi10_time as u64), span(session.sesi10_idle_time as u64)))),
        );
        list::<FILE_INFO_3>(
            |data, read, total| NetFileEnum(None, None, None, 3, data, ALL, read, total, None),
            |file| files.push(line(text(file.fi3_pathname), text(file.fi3_username), if file.fi3_num_locks > 0 { format!("{} travas", file.fi3_num_locks) } else { String::new() })),
        );
    }
    let mut drives = Vec::new();
    if let Some(key) = person::key("Network") {
        for letter in key.subkeys() {
            if let Some(drive) = person::key(&format!("Network\\{letter}")) {
                drives.push(line(format!("Unidade {}:", letter.to_uppercase()), drive.text("RemotePath"), drive.text("UserName")));
            }
        }
    }
    let servers = wmi::query(r"root\Microsoft\Windows\SMB", "SELECT * FROM MSFT_SmbConnection", 128).unwrap_or_default();
    let servers = servers
        .iter()
        .map(|object| {
            let on = |name: &str, label: &str| if get(object, name) == "Sim" { label.to_string() } else { String::new() };
            let opens = format!("{} arquivos abertos", get(object, "NumOpens"));
            let detail = [get(object, "UserName").to_string(), opens, on("Encrypted", "cifrada"), on("Signed", "assinada")];
            let dialect = get(object, "Dialect");
            line(format!(r"\\{}\{}", get(object, "ServerName"), get(object, "ShareName")), if dialect.is_empty() { "SMB".to_string() } else { format!("SMB {dialect}") }, detail.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "))
        })
        .collect();
    let paths = wmi::query(r"root\Microsoft\Windows\SMB", "SELECT * FROM MSFT_SmbMultichannelConnection", 128).unwrap_or_default();
    let mut out = facts(SHARES, "O que este computador oferece", given);
    out.extend(facts(SHARES, "Quem está ligado aqui", people));
    out.extend(facts(SHARES, "Arquivos abertos daqui", files));
    out.extend(facts(SHARES, "Unidades de rede", drives));
    out.extend(facts(SHARES, "Servidores em uso", servers));
    out.extend(facts(SHARES, "Caminhos até os servidores (SMB Multichannel)", paths.iter().map(channel).collect()));
    out
}

// --- VPN e discagem -------------------------------------------------------------------

fn dial(state: i32) -> &'static str {
    match state {
        0 | 1 => "Abrindo",
        2..=4 => "Conectando",
        5..=13 => "Identificando-se",
        14..=16 => "Identificada",
        0x2000 => "Conectada",
        0x2001 => "Desconectada",
        _ => "Em andamento",
    }
}

fn device(kind: &str) -> &'static str {
    match kind.to_lowercase().as_str() {
        "vpn" => "VPN",
        "modem" => "Modem",
        "isdn" => "ISDN",
        "pppoe" => "Banda larga (PPPoE)",
        _ => "",
    }
}

/// O perfil de quem usa o computador, se for outra conta: a agenda dela está lá.
fn phonebooks() -> Vec<Option<String>> {
    let mut out = vec![None];
    if let Some(sid) = crate::elevate::owner()
        && let Some(key) = local(&format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"))
    {
        out.push(Some(format!(r"{}\AppData\Roaming\Microsoft\Network\Connections\Pbk\rasphone.pbk", key.text("ProfileImagePath"))));
    }
    out
}

/// O que a placa de uma VPN já recebeu e enviou, pelo nome da conexão.
fn card_bytes(name: &str) -> Option<(u64, u64)> {
    let mut row = MIB_IF_ROW2::default();
    unsafe {
        (ConvertInterfaceAliasToLuid(&windows::core::HSTRING::from(name), &mut row.InterfaceLuid).0 == 0 && GetIfEntry2(&mut row).0 == 0).then_some((row.InOctets, row.OutOctets))
    }
}

/// A cifra das VPNs por IKEv2.
fn vpn_cipher(kind: u32) -> &'static str {
    ["", "DES, quebrada", "3DES, antiga", "AES-128", "AES-192", "AES-256"].get(kind as usize).copied().unwrap_or("")
}

/// A cifra da discagem e do PPTP (MPPE), que vem nos sinais da compressão.
fn dial_cipher(options: u32) -> &'static str {
    match options {
        _ if options & 0x40 != 0 => "MPPE de 128 bits",
        _ if options & 0x10 != 0 => "MPPE de 56 bits, quebrada",
        _ if options & 0x20 != 0 => "MPPE de 40 bits, quebrada",
        _ => "",
    }
}

/// O que as duas pontas combinaram: endereços, cifra e como cada uma se identificou.
fn projection(handle: HRASCONN) -> Vec<Line> {
    let mut info = RAS_PROJECTION_INFO { version: RASAPIVERSION_601, ..Default::default() };
    // Com folga: atrás da estrutura vêm as listas de endereços do servidor.
    let mut room = [0u64; 256];
    let mut size = size_of_val(&room) as u32;
    // SAFETY: a área é maior que a estrutura e alinhada em 8; o tipo diz qual forma ela traz.
    unsafe {
        let at = room.as_mut_ptr().cast::<RAS_PROJECTION_INFO>();
        at.write(info);
        if RasGetProjectionInfoEx(handle, Some(at), &mut size) != 0 {
            return Vec::new();
        }
        info = at.read();
        match info.r#type.0 {
            2 => {
                let p = info.Anonymous.ikev2;
                let v4 = |address: windows::Win32::Networking::WinSock::IN_ADDR| std::net::Ipv4Addr::from(address.S_un.S_addr.to_ne_bytes());
                let mut out = address_pair(p.dwIPv4NegotiationError, v4(p.ipv4Address).into(), v4(p.ipv4ServerAddress).into());
                out.extend(address_pair(p.dwIPv6NegotiationError, std::net::Ipv6Addr::from(p.ipv6Address.u.Byte).into(), std::net::Ipv6Addr::from(p.ipv6ServerAddress.u.Byte).into()));
                out.push(line("Cifra", vpn_cipher(p.dwEncryptionMethod), "IKEv2"));
                out.push(line("Quem conecta se identifica por", ["", "certificado do computador", "usuário e servidor (EAP)", "chave combinada"].get(p.dwAuthenticationProtocol as usize).copied().unwrap_or(""), ""));
                let flags = p.dwFlags.0 as u32;
                out.push(line("Continua ao trocar de rede (MOBIKE)", yes_no(flags & 1 != 0), ""));
                let nat = match (flags & 2 != 0, flags & 4 != 0) {
                    (true, true) => "Os dois lados",
                    (true, _) => "Este computador",
                    (_, true) => "O servidor",
                    _ => "Nenhum dos dois",
                };
                out.push(line("Quem está atrás de um roteador (NAT)", nat, ""));
                out
            }
            1 => {
                let p = info.Anonymous.ppp;
                let v4 = |address: windows::Win32::Networking::WinSock::IN_ADDR| std::net::Ipv4Addr::from(address.S_un.S_addr.to_ne_bytes());
                let mut out = address_pair(p.dwIPv4NegotiationError, v4(p.ipv4Address).into(), v4(p.ipv4ServerAddress).into());
                if p.dwCcpError == 0 {
                    out.push(line("Cifra", dial_cipher(p.dwCcpOptions), "a do próprio PPP; o túnel pode ter outra por fora"));
                }
                let by = match (p.dwAuthenticationProtocol.0, p.dwAuthenticationData.0) {
                    (0xC023, _) => "PAP, a senha vai sem cifra",
                    (0xC223, 0x05) => "CHAP",
                    (0xC223, 0x81) => "MS-CHAP v2",
                    (0xC227, _) => "usuário e servidor (EAP)",
                    _ => "",
                };
                out.push(line("Quem conecta se identifica por", by, ""));
                out
            }
            _ => Vec::new(),
        }
    }
}

fn address_pair(error: u32, own: std::net::IpAddr, server: std::net::IpAddr) -> Vec<Line> {
    if error != 0 || own.is_unspecified() {
        return Vec::new();
    }
    let item = if own.is_ipv4() { "Endereço na VPN" } else { "Endereço IPv6 na VPN" };
    vec![line(item, own, if server.is_unspecified() { String::new() } else { format!("servidor {server}") })]
}

pub fn remote() -> Vec<Entry> {
    let mut out = Vec::new();
    let mut on: Vec<String> = Vec::new();
    unsafe {
        let mut found = vec![RASCONNW { dwSize: size_of::<RASCONNW>() as u32, ..Default::default() }; 16];
        let (mut bytes_read, mut count) = ((found.len() * size_of::<RASCONNW>()) as u32, 0);
        if RasEnumConnectionsW(Some(found.as_mut_ptr()), &mut bytes_read, &mut count) == 0 {
            for connection in &found[..(count as usize).min(16)] {
                // As estruturas são compactadas: copia antes de usar.
                let (handle, name, kind, via): (HRASCONN, _, _, _) = (connection.hrasconn, connection.szEntryName, connection.szDeviceType, connection.szDeviceName);
                let name = fixed(&name);
                let mut lines = vec![line("Tipo", device(&fixed(&kind)), fixed(&via))];
                let mut status = RASCONNSTATUSW { dwSize: size_of::<RASCONNSTATUSW>() as u32, ..Default::default() };
                if RasGetConnectStatusW(handle, &mut status) == 0 {
                    lines.insert(0, line("Estado", dial(status.rasconnstate.0), if status.dwError != 0 { format!("erro {}", status.dwError) } else { String::new() }));
                    lines.push(line("Servidor", fixed(&status.szPhoneNumber), ""));
                    // SAFETY: o tipo diz qual das duas formas de endereço está lá.
                    let end = |end: RASTUNNELENDPOINT| match end.dwType {
                        1 => std::net::Ipv4Addr::from(end.Anonymous.ipv4.S_un.S_addr.to_ne_bytes()).to_string(),
                        2 => std::net::Ipv6Addr::from(end.Anonymous.ipv6.u.Byte).to_string(),
                        _ => String::new(),
                    };
                    lines.push(line("Endereço do servidor na Internet", end(status.remoteEndPoint), "a ponta de fora do túnel"));
                    lines.push(line("Endereço daqui na rede de fora", end(status.localEndPoint), "a ponta de cá do túnel"));
                }
                lines.extend(projection(handle));
                let mut stats = RAS_STATS { dwSize: size_of::<RAS_STATS>() as u32, ..Default::default() };
                if RasGetConnectionStatistics(handle, &mut stats) == 0 {
                    lines.push(line("Conectada há", span(stats.dwConnectDuration as u64 / 1000), ""));
                    // Os da VPN são de 32 bits e recomeçam a cada 4 GB; os da placa dela, não.
                    let (received, sent) = card_bytes(&name).unwrap_or((stats.dwBytesRcved as u64, stats.dwBytesXmited as u64));
                    lines.push(line("Recebido", bytes(received as f64), format!("{} quadros", thousands(stats.dwFramesRcved as u64))));
                    lines.push(line("Enviado", bytes(sent as f64), format!("{} quadros", thousands(stats.dwFramesXmited as u64))));
                    let errors = stats.dwCrcErr as u64 + stats.dwTimeoutErr as u64 + stats.dwAlignmentErr as u64 + stats.dwHardwareOverrunErr as u64 + stats.dwFramingErr as u64 + stats.dwBufferOverrunErr as u64;
                    lines.push(line("Erros", thousands(errors), ""));
                    lines.push(line("Compressão", format!("{} %", stats.dwCompressionRatioIn), format!("{} % no envio", stats.dwCompressionRatioOut)));
                    lines.push(line("Velocidade", crate::perf::link_speed(stats.dwBps as u64), ""));
                }
                out.extend(facts(REMOTE, &name, lines));
                on.push(name);
            }
        }
        let mut saved = Vec::new();
        for book in phonebooks() {
            let path = book.map(|path| crate::ui::wide(&path));
            let path = path.as_ref().map_or(PCWSTR::null(), |path| PCWSTR(path.as_ptr()));
            let mut found = vec![RASENTRYNAMEW { dwSize: size_of::<RASENTRYNAMEW>() as u32, ..Default::default() }; 64];
            let (mut bytes_read, mut count) = ((found.len() * size_of::<RASENTRYNAMEW>()) as u32, 0);
            if RasEnumEntriesW(None, path, Some(found.as_mut_ptr()), &mut bytes_read, &mut count) == 0 {
                for entry in &found[..(count as usize).min(64)] {
                    let name = { entry.szEntryName };
                    let everyone = { entry.dwFlags } == 1;
                    let l = line(fixed(&name), if on.contains(&fixed(&name)) { "Conectada" } else { "Desconectada" }, if everyone { "de todos os usuários" } else { "só deste usuário" });
                    if !saved.contains(&l) {
                        saved.push(l);
                    }
                }
            }
        }
        out.extend(facts(REMOTE, "", if saved.is_empty() && on.is_empty() { vec![line("Conexões guardadas", "Nenhuma", "as VPNs com programa próprio aparecem como placas")] } else { saved }));
    }
    out
}

// --- Falhas ---------------------------------------------------------------------------

pub fn faults() -> Vec<Entry> {
    use crate::hardware::faults::{Fault, count};
    const SYSTEM: [Fault; 8] = [
        ("Reinícios da placa de rede", "Provider[@Name='Microsoft-Windows-NDIS'] and (EventID=10400)", "Nenhum"),
        ("Avisos do driver da placa de rede", "Provider[@Name='Microsoft-Windows-NDIS'] and (EventID=10317)", "Nenhum"),
        ("Endereço IP repetido na rede", "Provider[@Name='Tcpip'] and (EventID=4198 or EventID=4199)", "Nenhum"),
        ("Portas esgotadas", "Provider[@Name='Tcpip'] and (EventID=4227 or EventID=4231)", "Nenhuma vez"),
        ("Endereço não obtido do DHCP", "Provider[@Name='Microsoft-Windows-Dhcp-Client'] and (EventID=1001 or EventID=1003 or EventID=1006 or EventID=1007)", "Nenhuma vez"),
        ("Endereço recusado ou perdido no DHCP", "Provider[@Name='Microsoft-Windows-Dhcp-Client'] and (EventID=1000 or EventID=1002 or EventID=1005)", "Nenhuma vez"),
        ("Nomes sem resposta do DNS", "Provider[@Name='Microsoft-Windows-DNS-Client'] and (EventID=1014)", "Nenhum"),
        ("Nome de computador repetido na rede", "Provider[@Name='NetBT'] and (EventID=4319 or EventID=4321)", "Nenhum"),
    ];
    const WIRELESS: [Fault; 3] = [
        ("Quedas do Wi-Fi", "EventID=8003", "Nenhuma"),
        ("Conexões ao Wi-Fi que falharam", "EventID=8002", "Nenhuma"),
        ("Senha ou segurança do Wi-Fi recusada", "EventID=11006", "Nenhuma vez"),
    ];
    const PROFILE: [Fault; 2] = [("Redes conectadas", "EventID=10000", "Nenhuma"), ("Redes desconectadas", "EventID=10001", "Nenhuma")];
    let mut lines = Vec::new();
    for (channel, faults) in [("System", &SYSTEM[..]), ("Microsoft-Windows-WLAN-AutoConfig/Operational", &WIRELESS[..]), ("Microsoft-Windows-NetworkProfile/Operational", &PROFILE[..])] {
        lines.extend(count(channel, faults).into_iter().map(|(item, value, detail)| line(item, value, detail)));
    }
    facts(FAULTS, "", lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_caminhos_do_smb() {
        let object = |pairs: &[(&str, &str)]| pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect::<Object>();
        let path = channel(&object(&[("ServerName", "nas"), ("ClientInterfaceFriendlyName", "Ethernet"), ("ClientIpAddress", "10.0.0.2"), ("ServerIpAddress", "10.0.0.9"), ("Selected", "Sim"), ("Failed", "Não"), ("CurrentChannels", "4"), ("MaxChannels", "4"), ("FailureCount", "0")]));
        assert_eq!((path.item.as_str(), path.value.as_str(), path.detail.as_str()), (r"\\nas", "Em uso", "Ethernet · de 10.0.0.2 para 10.0.0.9 · 4 de 4 conexões"));
        assert_eq!(channel(&object(&[("ServerName", "nas"), ("Failed", "Sim"), ("FailureCount", "2")])), line(r"\\nas", "Falhou", "falhas: 2"));
    }

    #[test]
    fn o_arquivo_hosts() {
        let list = hosts("# comentário\r\n127.0.0.1 localhost casa # nota\r\n\r\n10.0.0.5\tservidor\r\n", false);
        assert_eq!(list.iter().map(|l| (l.item.as_str(), l.value.as_str())).collect::<Vec<_>>(), [("localhost", "127.0.0.1"), ("casa", "127.0.0.1"), ("servidor", "10.0.0.5")]);
        assert!(list[2].detail.is_empty() && !list[0].detail.is_empty());
        assert_eq!([port_of("0.0.0.0/8080"), port_of("::1/80"), port_of("x")], ["0.0.0.0:8080", "[::1]:80", "x"]);
        assert_eq!(hosts("10.0.0.6 PDC #PRE #DOM:CASA\n#INCLUDE x", true), [line("PDC", "10.0.0.6", "#PRE #DOM:CASA")]);
    }

    #[test]
    fn alcance_custo_e_tipo() {
        assert_eq!([file_name(r"@%SystemRoot%\system32\nlasvc.dll,-1000"), file_name("Tcpip")], ["nlasvc.dll", "Tcpip"]);
        assert_eq!(reach(0x440), ["Internet", "Internet"]);
        assert_eq!(reach(0x12), ["Só os vizinhos", "Ligada, sem tráfego"]);
        assert_eq!(cost(0x4_0002), ("Limitada, com franquia", "em roaming".to_string()));
        assert_eq!([share_kind(0x8000_0000, "C$"), share_kind(1, "HP")], ["pasta, escondida: feita pelo Windows ou de propósito", "impressora"]);
        assert!(automatic(&[70, 0, 0, 0, 5, 0, 0, 0, 9]) && !automatic(&[70, 0, 0, 0, 5, 0, 0, 0, 1]));
    }

    #[test]
    fn um_nome_guardado() {
        let object: Object = [("Entry", "a.com"), ("Data", "1.2.3.4"), ("Type", "1"), ("Status", "0"), ("TimeToLive", "70")].map(|(name, value)| (name.to_string(), value.to_string())).into();
        assert_eq!(cached(&object), line("a.com", "1.2.3.4", "A (IPv4) · vale por mais 1 min"));
        let object: Object = [("Entry", "b.com"), ("Type", "99"), ("Status", "9003")].map(|(name, value)| (name.to_string(), value.to_string())).into();
        assert_eq!(cached(&object), line("b.com", "Não existe", "registro do tipo 99"));
    }

    #[test]
    fn um_modelo_do_tcp() {
        let object: Object = [("AutoTuningLevelLocal", "3"), ("CongestionProvider", "5"), ("Timestamps", "9"), ("InitialRto", "3000")].map(|(name, value)| (name.to_string(), value.to_string())).into();
        let lines = facts(TCP, "", describe(&object, &TEMPLATE));
        assert_eq!(lines.iter().map(|(_, _, l)| l.value.as_str()).collect::<Vec<_>>(), ["Normal", "CUBIC", "código 9", "3000 ms"]);
    }
}
