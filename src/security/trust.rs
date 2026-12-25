//! Os certificados raiz que não estão na lista da Microsoft: quem os acrescenta pode se
//! passar por qualquer site.

use std::ffi::c_void;

use windows::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_OPEN_STORE_FLAGS, CERT_QUERY_ENCODING_TYPE, CERT_SHA1_HASH_PROP_ID, CERT_STORE_OPEN_EXISTING_FLAG, CERT_STORE_PROV_SYSTEM_REGISTRY_W, CERT_STORE_READONLY_FLAG, CertCloseStore,
    CertEnumCertificatesInStore, CertGetCertificateContextProperty, CertGetNameStringW, CertOpenStore,
};

use super::ROOTS;
use crate::facts::{Entry, joined, line, under, when};
use crate::ui::wide;

const CURRENT_USER: u32 = 1 << 16;
const LOCAL_MACHINE: u32 = 2 << 16;
const USERS: u32 = 6 << 16;
const GROUP_POLICY: u32 = 8 << 16;
const ENTERPRISE: u32 = 9 << 16;

struct Certificate {
    print: String,
    name: String,
    expires: i64,
}

unsafe fn described(context: *const CERT_CONTEXT) -> Certificate {
    unsafe {
        let (mut hash, mut length) = ([0u8; 20], 20u32);
        let print = match CertGetCertificateContextProperty(context, CERT_SHA1_HASH_PROP_ID, Some(hash.as_mut_ptr() as *mut c_void), &mut length) {
            Ok(()) => hash.iter().map(|byte| format!("{byte:02X}")).collect(),
            Err(_) => String::new(),
        };
        let mut name = [0u16; 256];
        CertGetNameStringW(context, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut name));
        let end = (*(*context).pCertInfo).NotAfter;
        Certificate { print, name: String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]), expires: (end.dwHighDateTime as i64) << 32 | end.dwLowDateTime as i64 }
    }
}

/// Um depósito como está no registro, sem os outros que o Windows soma a ele.
fn store(place: u32, name: &str) -> Vec<Certificate> {
    let name = wide(name);
    let mut out = Vec::new();
    // SAFETY: só leitura; cada contexto é solto pela chamada seguinte.
    unsafe {
        let flags = CERT_OPEN_STORE_FLAGS(place | CERT_STORE_READONLY_FLAG.0 | CERT_STORE_OPEN_EXISTING_FLAG.0);
        let Ok(store) = CertOpenStore(CERT_STORE_PROV_SYSTEM_REGISTRY_W, CERT_QUERY_ENCODING_TYPE(0), None, flags, Some(name.as_ptr() as *const c_void)) else { return out };
        let mut context = CertEnumCertificatesInStore(store, None);
        while !context.is_null() {
            out.push(described(context));
            context = CertEnumCertificatesInStore(store, Some(context));
        }
        let _ = CertCloseStore(Some(store), 0);
    }
    out
}

pub fn roots() -> Vec<Entry> {
    // A lista da Microsoft, com as autoridades que este Windows já precisou conferir.
    let known: Vec<String> = store(LOCAL_MACHINE, "AuthRoot").into_iter().map(|one| one.print).collect();
    let person = crate::elevate::owner().map_or((CURRENT_USER, "Root".to_string()), |sid| (USERS, format!("{sid}\\Root")));
    let mut out = Vec::new();
    let places = [
        (LOCAL_MACHINE, "Root".to_string(), "Para todos"),
        (GROUP_POLICY, "Root".to_string(), "Pela política da empresa"),
        (ENTERPRISE, "Root".to_string(), "Pelo domínio da empresa"),
        (person.0, person.1, "Só para este usuário"),
    ];
    for (place, name, whose) in places {
        let mut list = store(place, &name);
        list.retain(|one| !known.contains(&one.print));
        list.sort_by_key(|one| one.name.to_lowercase());
        out.extend(list.into_iter().map(|one| {
            // Os da própria Microsoft moram aqui mesmo; o nome é o que ele declara.
            let own = if one.name.starts_with("Microsoft ") { "diz ser da Microsoft, que não os põe na lista" } else { "" };
            line(one.name, whose, joined([format!("vale até {}", when(one.expires).split(' ').next().unwrap_or("")), own.to_string(), one.print]))
        }));
    }
    if out.is_empty() {
        out.push(line("Certificados", "Nenhum", ""));
    }
    under(ROOTS, out)
}
