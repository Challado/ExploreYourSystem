//! As portas da chamada remota de procedimentos: o Windows abre várias portas altas (49664 em
//! diante), e só o mapa delas diz de que serviço cada uma é.

use std::collections::BTreeMap;
use std::time::Duration;

use windows::Win32::System::Rpc::{RPC_IF_ID, RpcBindingFree, RpcBindingToStringBindingW, RpcMgmtEpEltInqBegin, RpcMgmtEpEltInqDone, RpcMgmtEpEltInqNextW, RpcStringFreeW};
use windows::core::PWSTR;

use crate::kept::Kept;

/// "ncacn_ip_tcp:NOME[49667]": o protocolo (TCP?) e a porta.
fn place(binding: &str) -> Option<(bool, u16)> {
    let (tcp, rest) = match binding.rsplit_once('@').map_or(binding, |(_, rest)| rest).split_once(':')? {
        ("ncacn_ip_tcp" | "ncacn_http", rest) => (true, rest),
        ("ncadg_ip_udp", rest) => (false, rest),
        _ => return None,
    };
    let inside = rest.rsplit_once('[')?.1.split([',', ']']).next()?;
    Some((tcp, inside.rsplit('=').next()?.parse().ok()?))
}

/// O que cada porta atende, com os nomes que os próprios serviços deram.
pub static PORTS: Kept<BTreeMap<(bool, u16), Vec<String>>> = Kept::new(Duration::from_secs(60), || {
    let mut out: BTreeMap<(bool, u16), Vec<String>> = BTreeMap::new();
    if !crate::compat::real_windows() {
        return out;
    }
    // SAFETY: cada texto e cada ligação que a chamada entrega se devolve na mesma volta.
    unsafe {
        let mut walk = std::ptr::null_mut();
        if RpcMgmtEpEltInqBegin(None, 0, None, None, None, &mut walk).0 != 0 {
            return out;
        }
        for _ in 0..4096 {
            let (mut id, mut binding, mut note) = (RPC_IF_ID::default(), std::ptr::null_mut(), PWSTR::null());
            if RpcMgmtEpEltInqNextW(walk as *const *const _, &mut id, Some(&mut binding), None, Some(&mut note)).0 != 0 {
                break;
            }
            let take = |text: &mut PWSTR| {
                let copy = if text.is_null() { String::new() } else { text.to_string().unwrap_or_default() };
                if !text.is_null() {
                    let _ = RpcStringFreeW(text);
                }
                copy
            };
            let note = take(&mut note);
            let mut text = PWSTR::null();
            if !binding.is_null() {
                let _ = RpcBindingToStringBindingW(binding, &mut text);
                let _ = RpcBindingFree(&mut binding);
            }
            if let Some(place) = place(&take(&mut text)) {
                let names = out.entry(place).or_default();
                let note = note.trim().to_string();
                if !note.is_empty() && !names.contains(&note) {
                    names.push(note);
                }
            }
        }
        let _ = RpcMgmtEpEltInqDone(&mut walk);
    }
    out
});

/// O que se diz de uma porta: os três primeiros nomes.
pub fn text(ports: &BTreeMap<(bool, u16), Vec<String>>, tcp: bool, port: u16) -> String {
    match ports.get(&(tcp, port)) {
        None => String::new(),
        Some(names) if names.is_empty() => "serviço que não diz o nome".to_string(),
        Some(names) if names.len() > 3 => format!("{} e mais {}", names[..3].join(", "), names.len() - 3),
        Some(names) => names.join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_porta_de_uma_ligacao() {
        assert_eq!(place("ncacn_ip_tcp:PC[49667]"), Some((true, 49667)));
        assert_eq!(place("0d3c7f20-1c8d-4654-a1b3-51563b298bda@ncadg_ip_udp:PC[1025]"), Some((false, 1025)));
        assert_eq!(place("ncacn_ip_tcp:10.0.0.2[endpoint=135,Security=x]"), Some((true, 135)));
        assert!(["ncalrpc:[umpo]", "ncacn_np:\\\\PC[\\pipe\\lsass]", "ncacn_ip_tcp:PC", ""].iter().all(|text| place(text).is_none()));
    }

    #[test]
    fn os_nomes_de_uma_porta() {
        let ports = BTreeMap::from([((true, 1), vec![]), ((true, 2), ["a", "b", "c", "d", "e"].map(String::from).to_vec())]);
        assert_eq!((text(&ports, true, 2), text(&ports, true, 1), text(&ports, false, 2)), ("a, b, c e mais 2".into(), "serviço que não diz o nome".into(), String::new()));
        println!("{:?}", PORTS.wait());
    }
}
