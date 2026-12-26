//! O que está em funcionamento na hora da imagem: as portas à escuta, as contas, os grupos e os
//! serviços em execução. Um assunto que o Windows não deixou ler fica de fora, em vez de vazio.

use std::collections::BTreeMap;

use windows::Win32::System::Services::SERVICE_WIN32;

use super::cmp_name;

/// Os nomes no arquivo, em ordem alfabética: a comparação depende dela.
pub const ACCOUNTS: &str = "accounts";
pub const GROUPS: &str = "groups";
pub const PORTS: &str = "ports";
const SERVICES: &str = "services";

/// De cada item, o nome e como ele está.
type Items = Vec<(String, String)>;

pub fn read() -> Vec<(&'static str, Items)> {
    let (accounts, groups) = crate::accounts::roster();
    let found = [(ACCOUNTS, accounts), (GROUPS, groups), (PORTS, ports()), (SERVICES, services())];
    // Todo Windows tem uma conta, um grupo, uma porta e um serviço: nada lido é "não informado".
    found.into_iter().filter(|(_, items)| !items.is_empty()).map(|(subject, items)| (subject, ordered(items))).collect()
}

fn ordered(mut items: Items) -> Items {
    items.sort_by(|a, b| cmp_name(&a.0, &b.0));
    items.dedup_by(|a, b| a.0 == b.0);
    items
}

/// Daqui em diante o Windows sorteia o número da porta: outro número não é outra coisa.
const DRAWN: u16 = 49_152;

fn ports() -> Items {
    let mut programs: BTreeMap<u32, String> = BTreeMap::new();
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for socket in crate::connections::sockets().iter().filter(|socket| socket.waits()) {
        let program = programs.entry(socket.pid).or_insert_with(|| program(socket.pid)).clone();
        let kind = if socket.tcp { "TCP" } else { "UDP" };
        if let Some((name, how)) = port(kind, socket.tcp, socket.local_port, program) {
            let all = found.entry(name).or_default();
            if !all.contains(&how) {
                all.push(how);
            }
        }
    }
    found.into_iter().map(|(name, mut how)| {
        how.sort();
        (name, how.join(", "))
    }).collect()
}

/// "TCP 445" e quem a atende; das sorteadas, uma linha por programa. As UDP sorteadas são de
/// quem pergunta, não de quem atende.
fn port(kind: &str, tcp: bool, number: u16, program: String) -> Option<(String, String)> {
    match (number >= DRAWN, tcp) {
        (false, _) => Some((format!("{kind} {number}"), program)),
        (true, true) => Some((format!("{kind} {program}"), "porta sorteada pelo Windows".to_string())),
        (true, false) => None,
    }
}

fn program(pid: u32) -> String {
    let path = if pid > 4 { crate::process::image(pid).0.unwrap_or_default() } else { String::new() };
    match path.rsplit('\\').next().filter(|name| !name.is_empty()) {
        Some(name) => name.to_string(),
        None if pid <= 4 => "System".to_string(),
        None => format!("PID {pid}"),
    }
}

/// Os serviços de cada sessão levam um número que muda a cada logon ("CDPUserSvc_5a3f1").
fn steady(name: &str) -> &str {
    match name.rsplit_once('_') {
        Some((base, end)) if (4..=8).contains(&end.len()) && end.bytes().all(|b| b.is_ascii_hexdigit()) && end.bytes().any(|b| b.is_ascii_digit()) => base,
        _ => name,
    }
}

fn services() -> Items {
    let running = crate::services::list(SERVICE_WIN32, false).unwrap_or_default().into_iter().filter(|one| one.state == 4);
    running.map(|one| (steady(&one.name).to_string(), one.start.to_string())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_muda_sozinho_nao_conta() {
        assert_eq!((steady("CDPUserSvc_5a3f1"), steady("Net_Driver"), steady("a_facade"), steady("Dnscache")), ("CDPUserSvc", "Net_Driver", "a_facade", "Dnscache"));
        let port = |tcp, number| port(if tcp { "TCP" } else { "UDP" }, tcp, number, "a.exe".to_string());
        assert_eq!(port(true, 445), Some(("TCP 445".to_string(), "a.exe".to_string())));
        assert_eq!(port(true, 50_000).unwrap().0, "TCP a.exe");
        assert_eq!((port(false, 53).unwrap().0.as_str(), port(false, 60_000)), ("UDP 53", None));
    }

    #[test]
    fn estado_desta_maquina() {
        for (subject, items) in read() {
            println!("{subject}: {items:?}");
            assert!(items.windows(2).all(|pair| cmp_name(&pair[0].0, &pair[1].0).is_lt()));
        }
    }
}
