//! O Firewall do Windows: o estado que vale em cada perfil (com o que a política da
//! empresa muda) e as regras, agrupadas como o Windows as agrupa.

use std::collections::HashMap;

use windows::Win32::NetworkManagement::WindowsFirewall::{INetFwPolicy2, INetFwRule, NET_FW_PROFILE_TYPE2};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSIDFromProgID, CoCreateInstance, IDispatch};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{Interface, w};

use super::{INBOUND, OUTBOUND, PROFILES};
use crate::facts::{Entry, Line, indirect, joined, line, under, yes_no};
use crate::sections::expand;

const NAMES: [(i32, &str, &str); 3] = [(1, "Perfil de domínio", "domínio"), (2, "Perfil particular", "particular"), (4, "Perfil público", "público")];

fn policy() -> windows::core::Result<INetFwPolicy2> {
    unsafe {
        let class = CLSIDFromProgID(w!("HNetCfg.FwPolicy2"))?;
        CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)
    }
}

pub fn profiles() -> Vec<Entry> {
    let policy = match policy() {
        Ok(policy) => policy,
        Err(error) => return under(PROFILES, [line("Firewall do Windows", "Não foi possível consultar", error.message())]),
    };
    let mut out = Vec::new();
    unsafe {
        let current = policy.CurrentProfileTypes().unwrap_or(0);
        for (bit, name, _) in NAMES {
            let profile = NET_FW_PROFILE_TYPE2(bit);
            let on = policy.get_FirewallEnabled(profile).map(|on| on.as_bool());
            let value = match on {
                Ok(true) => "Ativado",
                Ok(false) => "Desativado",
                Err(_) => "Não informado",
            };
            // 0 = bloquear, 1 = permitir.
            let used = current & bit != 0;
            let own = line(name, value, if used { "em uso agora" } else { "" }).alert(matches!(on, Ok(false)));
            // Desligado, é uma linha só: não precisa de um nível para ela.
            out.push(if matches!(on, Ok(true)) { own.inside(name) } else { own });
            if !matches!(on, Ok(true)) {
                continue;
            }
            let all = policy.get_BlockAllInboundTraffic(profile).is_ok_and(|all| all.as_bool());
            let inbound = match policy.get_DefaultInboundAction(profile).map(|action| action.0) {
                Ok(_) if all => ("Bloqueada", "até a dos programas permitidos"),
                Ok(0) => ("Bloqueada", "menos a das regras de entrada"),
                Ok(1) => ("Permitida", "menos a das regras que bloqueiam"),
                _ => ("", ""),
            };
            out.push(line("Entrada não solicitada", inbound.0, inbound.1).alert(inbound.0 == "Permitida").inside(name));
            let outbound = match policy.get_DefaultOutboundAction(profile).map(|action| action.0) {
                Ok(0) => "Bloqueada",
                Ok(1) => "Permitida",
                _ => "",
            };
            out.push(line("Saída", outbound, "").inside(name));
            if let Ok(silent) = policy.get_NotificationsDisabled(profile) {
                out.push(line("Avisa ao bloquear um programa", yes_no(!silent.as_bool()), "").inside(name));
            }
        }
        // Quem manda: 1 = a política da empresa ignora as regras daqui, 2 = bloqueia toda a entrada.
        let says = match policy.LocalPolicyModifyState().map(|state| state.0) {
            Ok(0) => "",
            Ok(1) => "A política da empresa vale sobre o que se mudar aqui",
            Ok(2) => "Toda a entrada está bloqueada, com ou sem regra",
            _ => "",
        };
        out.push(line("Mudanças feitas aqui", says, ""));
    }
    under(PROFILES, out)
}

/// Uma regra, já sem o COM.
#[derive(Default)]
struct Rule {
    name: String,
    group: String,
    program: String,
    service: String,
    protocol: i32,
    ports: String,
    remote_ports: String,
    addresses: String,
    remote: String,
    profiles: i32,
    allow: bool,
    on: bool,
    edge: bool,
}

fn protocol(number: i32) -> String {
    match number {
        1 => "ICMPv4".to_string(),
        2 => "IGMP".to_string(),
        6 => "TCP".to_string(),
        17 => "UDP".to_string(),
        41 => "IPv6".to_string(),
        47 => "GRE".to_string(),
        58 => "ICMPv6".to_string(),
        256 => String::new(),
        other => format!("protocolo {other}"),
    }
}

/// As portas com nome próprio nas regras.
fn port_names(ports: &str) -> String {
    let named = ports.split(',').map(str::trim).filter(|port| !port.is_empty()).map(|port| match port {
        "RPC" => "dinâmicas do RPC",
        "RPC-EPMap" => "135, do RPC",
        "IPHTTPS" => "443, do IPHTTPS",
        "Teredo" => "do Teredo",
        "mDNS" => "5353, do mDNS",
        "PlayToDiscovery" | "Ply2Disc" => "da procura de aparelhos de som e vídeo",
        other => other,
    });
    named.collect::<Vec<_>>().join(", ")
}

/// Endereços: "*" é qualquer um, e não se diz.
fn addresses(list: &str) -> String {
    if list.is_empty() || list == "*" {
        return String::new();
    }
    let one = |part: &str| match part {
        "LocalSubnet" => "rede local".to_string(),
        "DNS" => "servidores DNS".to_string(),
        "DHCP" => "servidores DHCP".to_string(),
        "WINS" => "servidores WINS".to_string(),
        "DefaultGateway" => "roteador".to_string(),
        "Internet" => "Internet".to_string(),
        // "10.0.0.1/255.255.255.255" é um endereço só.
        other => other.trim_end_matches("/255.255.255.255").to_string(),
    };
    list.split(',').map(str::trim).filter(|part| !part.is_empty()).map(one).collect::<Vec<_>>().join(", ")
}

fn rule_line(rule: &Rule) -> Line {
    let any = |ports: &str| ports.is_empty() || ports == "*";
    let kind = protocol(rule.protocol);
    let ports = if any(&rule.ports) { kind } else { format!("{kind} {}", port_names(&rule.ports)) };
    let profiles: Vec<&str> = NAMES.iter().filter(|(bit, ..)| rule.profiles & bit != 0).map(|(.., name)| *name).collect();
    let profiles = if profiles.len() == 3 { "todos os perfis".to_string() } else { profiles.join(", ") };
    let remote = addresses(&rule.remote);
    let local = addresses(&rule.addresses);
    let value = match (rule.allow, rule.on) {
        (true, true) => "Permite",
        (false, true) => "Bloqueia",
        (true, false) => "Desligada (permitiria)",
        (false, false) => "Desligada (bloquearia)",
    };
    let detail = joined([
        ports.trim().to_string(),
        if any(&rule.remote_ports) { String::new() } else { format!("porta de lá: {}", port_names(&rule.remote_ports)) },
        if remote.is_empty() { String::new() } else { format!("só com {remote}") },
        if local.is_empty() { String::new() } else { format!("só neste endereço: {local}") },
        profiles,
        if rule.service.is_empty() || rule.service == "*" { String::new() } else { format!("serviço {}", rule.service) },
        if rule.edge { "aceita vindo da Internet por dentro do roteador".to_string() } else { String::new() },
        rule.program.clone(),
    ]);
    let file = if rule.program.contains(":\\") { rule.program.clone() } else { String::new() };
    line(rule.name.clone(), value, detail).inside(if rule.group.is_empty() { "Sem grupo".to_string() } else { rule.group.clone() }).at(file)
}

/// O nome de uma regra. O de um aplicativo da loja mora no pacote dele
/// ("@{Microsoft.Nome_1.0_x64__8wekyb?ms-resource://…}"); sem o texto, vale o do pacote.
fn title(written: &str) -> String {
    let found = indirect(written);
    if !found.is_empty() {
        return found;
    }
    let package = written.trim_start_matches("@{").split(['_', '?']).next().unwrap_or("");
    if package.is_empty() { "Sem nome".to_string() } else { package.to_string() }
}

unsafe fn read(rule: &INetFwRule, groups: &mut HashMap<String, String>) -> (bool, Rule) {
    unsafe {
        let text = |value: windows::core::Result<windows::core::BSTR>| value.map_or(String::new(), |text| String::from_utf16_lossy(&text));
        let group = text(rule.Grouping());
        let group = groups.entry(group.clone()).or_insert_with(|| Some(indirect(&group)).filter(|name| !name.is_empty()).unwrap_or(group)).clone();
        let ported = matches!(rule.Protocol().unwrap_or(256), 6 | 17);
        let read = Rule {
            name: title(&text(rule.Name())),
            group,
            program: Some(text(rule.ApplicationName())).filter(|path| path != "*").map_or(String::new(), |path| expand(&path)),
            service: text(rule.ServiceName()),
            protocol: rule.Protocol().unwrap_or(256),
            ports: if ported { text(rule.LocalPorts()) } else { String::new() },
            remote_ports: if ported { text(rule.RemotePorts()) } else { String::new() },
            addresses: text(rule.LocalAddresses()),
            remote: text(rule.RemoteAddresses()),
            profiles: rule.Profiles().unwrap_or(0),
            allow: rule.Action().is_ok_and(|action| action.0 == 1),
            on: rule.Enabled().is_ok_and(|on| on.as_bool()),
            edge: rule.EdgeTraversal().is_ok_and(|edge| edge.as_bool()),
        };
        (rule.Direction().is_ok_and(|direction| direction.0 == 2), read)
    }
}

pub fn rules() -> Vec<Entry> {
    let (mut inbound, mut outbound): (Vec<Rule>, Vec<Rule>) = Default::default();
    let failed = |error: windows::core::Error| under(INBOUND, [line("Regras", "Não foi possível consultar", error.message())]);
    let mut groups = HashMap::new();
    let ask = || -> windows::core::Result<IEnumVARIANT> { unsafe { policy()?.Rules()?._NewEnum()?.cast() } };
    let list = match ask() {
        Ok(list) => list,
        Err(error) => return failed(error),
    };
    unsafe {
        loop {
            let (mut item, mut count) = ([VARIANT::default()], 0);
            if list.Next(&mut item, &mut count).is_err() || count == 0 {
                break;
            }
            let Some(rule) = IDispatch::try_from(&item[0]).ok().and_then(|object| object.cast::<INetFwRule>().ok()) else { continue };
            let (out, rule) = read(&rule, &mut groups);
            if out { outbound.push(rule) } else { inbound.push(rule) };
        }
    }
    let mut entries = Vec::new();
    for (place, mut rules) in [(INBOUND, inbound), (OUTBOUND, outbound)] {
        // As ligadas primeiro: são as que valem.
        rules.sort_by_key(|rule| (rule.group.is_empty(), rule.group.to_lowercase(), !rule.on, rule.name.to_lowercase()));
        entries.extend(under(place, rules.iter().map(rule_line)));
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uma_regra_em_palavras() {
        let rule = Rule { name: "Jogo".into(), program: r"C:\Jogos\x.exe".into(), protocol: 6, ports: "27015,RPC".into(), profiles: 0x7FFF_FFFF, allow: true, on: true, remote: "LocalSubnet,10.0.0.1/255.255.255.255".into(), service: "*".into(), ..Default::default() };
        let l = rule_line(&rule);
        assert_eq!((port_names("443,IPHTTPS,"), addresses("LocalSubnet,")), ("443, 443, do IPHTTPS".to_string(), "rede local".to_string()));
        assert_eq!([title("Jogo"), title("@{Microsoft.Nome_1.0_x64__abc?ms-resource://Microsoft.Nome/x}"), title("")], ["Jogo", "Microsoft.Nome", "Sem nome"]);
        assert_eq!((l.value.as_str(), l.inside.as_str(), l.file.as_str()), ("Permite", "Sem grupo", r"C:\Jogos\x.exe"));
        assert_eq!(l.detail, r"TCP 27015, dinâmicas do RPC · só com rede local, 10.0.0.1 · todos os perfis · C:\Jogos\x.exe");
        let l = rule_line(&Rule { protocol: 256, remote: "*".into(), profiles: 6, group: "Rede".into(), ..Default::default() });
        assert_eq!((l.value.as_str(), l.detail.as_str(), l.inside.as_str()), ("Desligada (bloquearia)", "particular, público", "Rede"));
    }
}
