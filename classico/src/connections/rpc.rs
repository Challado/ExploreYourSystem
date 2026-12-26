//! As portas da chamada remota de procedimentos: o Windows abre algumas (1025 em diante), e só o
//! mapa delas diz de que serviço cada uma é. Do NT em diante.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::network::Job;
use crate::win::*;

/// "ncacn_ip_tcp:NOME[1026]": o protocolo (TCP?) e a porta.
fn place(binding: &str) -> Option<(bool, u16)> {
    let (tcp, rest) = match binding.rsplit_once('@').map_or(binding, |(_, rest)| rest).split_once(':')? {
        ("ncacn_ip_tcp" | "ncacn_http", rest) => (true, rest),
        ("ncadg_ip_udp", rest) => (false, rest),
        _ => return None,
    };
    let inside = rest.rsplit_once('[')?.1.split([',', ']']).next()?;
    Some((tcp, inside.rsplit('=').next()?.parse().ok()?))
}

/// Cada porta e os nomes que os próprios serviços deram.
pub type Ports = Vec<((bool, u16), Vec<String>)>;

pub static PORTS: Job<Ports> = Job::new(|_| {
    let mut out: Ports = Vec::new();
    unsafe {
        let mut walk = 0usize;
        if RpcMgmtEpEltInqBegin(0, 0, 0, 0, 0, &mut walk) != 0 {
            return out;
        }
        let take = |text: &mut usize| {
            let copy = if *text == 0 { String::new() } else { crate::text::from_page_pointer(*text as *const u8) };
            if *text != 0 {
                RpcStringFreeA(text);
            }
            copy
        };
        for _ in 0..2048 {
            let (mut id, mut binding, mut note, mut text) = ([0u32; 5], 0usize, 0usize, 0usize);
            if RpcMgmtEpEltInqNextA(walk, id.as_mut_ptr(), &mut binding, 0, &mut note) != 0 {
                break;
            }
            let note = take(&mut note).trim().to_string();
            if binding != 0 {
                RpcBindingToStringBindingA(binding, &mut text);
                RpcBindingFree(&mut binding);
            }
            let Some(place) = place(&take(&mut text)) else { continue };
            let at = out.iter().position(|(known, _)| *known == place).unwrap_or_else(|| {
                out.push((place, Vec::new()));
                out.len() - 1
            });
            if !note.is_empty() && !out[at].1.contains(&note) {
                out[at].1.push(note);
            }
        }
        RpcMgmtEpEltInqDone(&mut walk);
    }
    out
});

/// O que se diz de uma porta: os três primeiros nomes.
pub fn text(ports: &Ports, tcp: bool, port: u16) -> String {
    match ports.iter().find(|(known, _)| *known == (tcp, port)) {
        None => String::new(),
        Some((_, names)) if names.is_empty() => crate::text::tr("serviço que não diz o nome"),
        Some((_, names)) if names.len() > 3 => crate::text::fill("{0} e mais {1}", &[&names[..3].join(", "), &(names.len() - 3).to_string()]),
        Some((_, names)) => names.join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_porta_de_uma_ligacao() {
        assert_eq!((place("ncacn_ip_tcp:PC[1026]"), place("x@ncadg_ip_udp:PC[1025]")), (Some((true, 1026)), Some((false, 1025))));
        assert!(["ncalrpc:[umpo]", "ncacn_ip_tcp:PC", ""].iter().all(|text| place(text).is_none()));
    }

    #[test]
    fn os_nomes_de_uma_porta() {
        let names = |all: &[&str]| all.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        let ports: Ports = Vec::from([((true, 1), Vec::new()), ((true, 2), names(&["a", "b", "c", "d"]))]);
        assert_eq!((text(&ports, true, 2), text(&ports, false, 2)), ("a, b, c e mais 1".into(), String::new()));
    }
}
