//! O registro, as pastas e as variáveis de quem **usa** o computador. Elevado com a
//! senha de um administrador, este processo é de outra conta: o que fosse direto a
//! `HKEY_CURRENT_USER` ou a `%APPDATA%` mostraria, e mudaria, o que é dessa outra.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use windows::Win32::Security::{LookupAccountSidW, PSID, SID_NAME_USE};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_WOW64_64KEY};
use windows::core::{PCWSTR, PWSTR};

use crate::sections::Key;

/// Onde fica, de verdade, um caminho de `HKEY_CURRENT_USER`: a raiz e o caminho nela.
pub fn hive(path: &str) -> (HKEY, String) {
    match crate::elevate::owner() {
        Some(sid) => (HKEY_USERS, within(&sid, path)),
        None => (HKEY_CURRENT_USER, path.to_string()),
    }
}

/// As classes de cada conta são um arquivo à parte, com raiz própria.
fn within(sid: &str, path: &str) -> String {
    const CLASSES: &str = "software\\classes";
    match path.get(..CLASSES.len()) {
        Some(start) if start.eq_ignore_ascii_case(CLASSES) && matches!(path.as_bytes().get(CLASSES.len()), None | Some(b'\\')) => format!("{sid}_Classes{}", &path[CLASSES.len()..]),
        _ => format!("{sid}\\{path}"),
    }
}

/// Uma chave de quem usa o computador (`Key::open` já troca a raiz).
pub fn key(path: &str) -> Option<Key> {
    Key::open(HKEY_CURRENT_USER, path, KEY_WOW64_64KEY)
}

/// Um valor em texto ("" se não houver).
pub fn value(path: &str, name: &str) -> String {
    key(path).map_or(String::new(), |key| key.text(name))
}

/// A pasta do perfil ("C:\Users\ana").
pub fn profile() -> String {
    let Some(sid) = crate::elevate::owner() else { return std::env::var("USERPROFILE").unwrap_or_default() };
    let path = format!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\{sid}");
    let raw = Key::open(HKEY_LOCAL_MACHINE, &path, KEY_WOW64_64KEY).map_or(String::new(), |key| key.text("ProfileImagePath"));
    crate::sections::expand(&raw)
}

/// Troca as variáveis (`%USERPROFILE%`, `%APPDATA%`…) pelas de quem usa o computador.
pub fn expand(text: &str) -> String {
    if crate::elevate::owner().is_none() || !text.contains('%') {
        return crate::sections::expand(text);
    }
    let profile = profile();
    let own = key("Environment").map(|key| key.values()).unwrap_or_default();
    let temporary = own.iter().find(|(name, ..)| name.eq_ignore_ascii_case("TEMP")).map_or(String::new(), |(_, kind, data)| crate::sections::reg_list(*kind, data).join(""));
    let temporary = if temporary.is_empty() { format!("{profile}\\AppData\\Local\\Temp") } else { replace(&temporary, "USERPROFILE", &profile) };
    let mut out = text.to_string();
    for (name, with) in [
        ("USERPROFILE", profile.clone()),
        ("APPDATA", format!("{profile}\\AppData\\Roaming")),
        ("LOCALAPPDATA", format!("{profile}\\AppData\\Local")),
        ("TEMP", temporary.clone()),
        ("TMP", temporary),
        ("HOMEPATH", profile.get(2..).unwrap_or_default().to_string()),
        ("USERNAME", crate::elevate::owner_name()),
    ] {
        out = replace(&out, name, &with);
    }
    crate::sections::expand(&out)
}

/// O mesmo, para a conta de outro perfil ("" = de quem usa o computador).
pub fn expand_in(profile: &str, text: &str) -> String {
    if profile.is_empty() {
        return expand(text);
    }
    let mut out = text.to_string();
    for (name, folder) in [("USERPROFILE", ""), ("APPDATA", "\\AppData\\Roaming"), ("LOCALAPPDATA", "\\AppData\\Local")] {
        out = replace(&out, name, &format!("{profile}{folder}"));
    }
    crate::sections::expand(&out)
}

// --- De quem é cada entrada --------------------------------------------------------

/// Marca, na chave de uma linha, o que é de outra conta: "HKU:<sid>".
const OTHER: &str = "HKU:";

/// A marca de uma conta qualquer: "HKCU" para a de quem usa o computador.
pub fn label(sid: &str) -> String {
    if sid.is_empty() || sid.eq_ignore_ascii_case(&crate::elevate::person_sid()) { "HKCU".to_string() } else { format!("{OTHER}{sid}") }
}

/// A raiz e o caminho nela do que é de todos ("HKLM"), de quem usa o computador
/// ("HKCU") ou de outra conta ("HKU:<sid>").
pub fn place(label: &str, path: &str) -> (HKEY, String) {
    match label.strip_prefix(OTHER) {
        Some(sid) => (HKEY_USERS, within(sid, path)),
        None if label.starts_with("HKLM") => (HKEY_LOCAL_MACHINE, path.to_string()),
        None => hive(path),
    }
}

/// O mesmo, como o Editor do Registro escreve: ele roda na conta deste processo, e o
/// que é de outra só se acha por `HKEY_USERS`.
pub fn shown(label: &str, path: &str) -> String {
    let (root, path) = place(label, path);
    let root = if root == HKEY_USERS { "HKEY_USERS" } else if root == HKEY_LOCAL_MACHINE { "HKEY_LOCAL_MACHINE" } else { "HKEY_CURRENT_USER" };
    format!("{root}\\{path}")
}

/// O nome de uma conta, sem o domínio; o próprio SID se ela já não existe.
pub fn account(sid: &str) -> String {
    binary(sid).and_then(|bytes| name_of(&bytes)).unwrap_or_else(|| sid.to_string())
}

/// O nome da conta de um SID em bytes. Pode perguntar à rede: só fora da thread da janela.
pub fn name_of(sid: &[u8]) -> Option<String> {
    static KNOWN: LazyLock<Mutex<HashMap<Vec<u8>, Option<String>>>> = LazyLock::new(Default::default);
    // Revisão, quantas subautoridades, 6 bytes de autoridade e 4 por subautoridade.
    if sid.len() < 8 || sid[0] != 1 || sid.len() != 8 + 4 * sid[1] as usize {
        return None;
    }
    if let Some(known) = KNOWN.lock().ok()?.get(sid) {
        return known.clone();
    }
    let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
    let (mut name_len, mut domain_len) = (256u32, 256u32);
    let mut kind = SID_NAME_USE::default();
    let id = PSID(sid.as_ptr() as *mut _);
    // SAFETY: o tamanho do SID foi conferido acima; as saídas vão com a capacidade delas.
    let found = unsafe { LookupAccountSidW(PCWSTR::null(), id, Some(PWSTR(name.as_mut_ptr())), &mut name_len, Some(PWSTR(domain.as_mut_ptr())), &mut domain_len, &mut kind) };
    let name = found.is_ok().then(|| String::from_utf16_lossy(&name[..name_len as usize])).filter(|name| !name.is_empty());
    KNOWN.lock().ok()?.insert(sid.to_vec(), name.clone());
    name
}

/// "S-1-5-21-…" em bytes.
fn binary(sid: &str) -> Option<Vec<u8>> {
    let mut parts = sid.strip_prefix("S-1-")?.split('-');
    let authority: u64 = parts.next()?.parse().ok()?;
    let parts: Vec<u32> = parts.map(|part| part.parse().ok()).collect::<Option<_>>()?;
    let mut out = vec![1, u8::try_from(parts.len()).ok().filter(|count| *count <= 15)?];
    out.extend_from_slice(&authority.to_be_bytes()[2..]);
    out.extend(parts.iter().flat_map(|part| part.to_le_bytes()));
    Some(out)
}

/// As outras contas de gente que já entraram neste computador: o SID e a pasta do perfil.
pub fn others() -> Vec<(String, String)> {
    const PROFILES: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList";
    let own = crate::elevate::person_sid();
    let Some(list) = Key::open(HKEY_LOCAL_MACHINE, PROFILES, KEY_WOW64_64KEY) else { return Vec::new() };
    list.subkeys()
        .into_iter()
        // As contas locais e de domínio, e as da nuvem; as de serviço não têm partida.
        .filter(|sid| (sid.starts_with("S-1-5-21-") || sid.starts_with("S-1-12-1-")) && !sid.ends_with(".bak") && !sid.eq_ignore_ascii_case(&own))
        .map(|sid| {
            let folder = Key::open(HKEY_LOCAL_MACHINE, &format!("{PROFILES}\\{sid}"), KEY_WOW64_64KEY).map_or(String::new(), |key| key.text("ProfileImagePath"));
            (sid, crate::sections::expand(&folder))
        })
        .collect()
}

fn replace(text: &str, name: &str, with: &str) -> String {
    let mark = format!("%{name}%");
    let (mut out, mut rest) = (String::new(), text);
    // Só ASCII muda de tamanho nenhum ao passar para maiúsculas.
    while let Some(at) = rest.to_ascii_uppercase().find(&mark) {
        out.push_str(&rest[..at]);
        out.push_str(with);
        rest = &rest[at + mark.len()..];
    }
    out + rest
}

/// Uma pasta especial, pelo nome que tem em `User Shell Folders` ("Startup", "AppData",
/// "Local AppData", "Desktop"…).
pub fn folder(name: &str) -> Option<PathBuf> {
    let raw = value("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders", name);
    let path = expand(&raw);
    (!path.is_empty() && !path.contains('%')).then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_ficam_noutra_raiz() {
        assert_eq!(within("S-1-5-21-1", "Software\\Classes\\*\\shellex"), "S-1-5-21-1_Classes\\*\\shellex");
        assert_eq!(within("S-1-5-21-1", "SOFTWARE\\CLASSES"), "S-1-5-21-1_Classes");
        assert_eq!(within("S-1-5-21-1", "Software\\ClassesX"), "S-1-5-21-1\\Software\\ClassesX");
        assert_eq!(within("S-1-5-21-1", "Environment"), "S-1-5-21-1\\Environment");
    }

    #[test]
    fn variaveis_de_outro_perfil() {
        assert_eq!(expand_in(r"C:\Users\ana", r"%LocalAppData%\x\a.exe"), r"C:\Users\ana\AppData\Local\x\a.exe");
        assert_eq!(expand_in(r"C:\Users\ana", r"%USERPROFILE%\a.exe"), r"C:\Users\ana\a.exe");
    }

    #[test]
    fn de_quem_e_cada_entrada() {
        assert_eq!(place("HKLM", "Software\\X"), (HKEY_LOCAL_MACHINE, "Software\\X".to_string()));
        assert_eq!(place("HKU:S-1-5-21-9", "Software\\X"), (HKEY_USERS, "S-1-5-21-9\\Software\\X".to_string()));
        assert_eq!(shown("HKU:S-1-5-21-9", "Software\\Classes\\X"), "HKEY_USERS\\S-1-5-21-9_Classes\\X");
        assert_eq!(shown("HKLM32", "Software\\X"), "HKEY_LOCAL_MACHINE\\Software\\X");
        assert_eq!(label(""), "HKCU");
        assert_eq!(label("S-1-5-21-9"), "HKU:S-1-5-21-9");
        assert_eq!(binary("S-1-5-18"), Some(vec![1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]));
        assert_eq!(binary("Ana"), None);
        assert_eq!(name_of(&[1, 2, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]), None, "tamanho que não confere");
        println!("{} · {:?}", account("S-1-5-18"), others());
    }

    #[test]
    fn variaveis_trocadas() {
        assert_eq!(replace("%UserProfile%\\a;%USERPROFILE%\\é", "USERPROFILE", "C:\\U\\ana"), "C:\\U\\ana\\a;C:\\U\\ana\\é");
        assert_eq!(replace("%PATH%", "TEMP", "x"), "%PATH%");
    }
}
