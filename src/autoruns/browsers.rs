//! As extensões dos navegadores de cada conta, por navegador e por perfil. Os navegadores não
//! têm lista aqui: são achados pelo jeito como guardam os dados, que é o mesmo nas duas famílias
//! que existem. De cada extensão só se lê o nome, a versão, o identificador, se está ligada e de
//! onde veio; nada do que a pessoa fez no navegador.

use std::path::{Path, PathBuf};

use windows::Win32::System::Registry::KEY_WOW64_64KEY;

use super::{Finder, Found, Item, add_group, open, person, reg_text};
use crate::json;
use crate::sections::Data;

const NODE: &str = "Extensões dos navegadores";
const WHEN: &str = "Com o navegador";
const BUILT_IN: &str = "faz parte do navegador";
/// Maior que isso, o arquivo não é o que se espera.
const LARGEST: u64 = 64 << 20;

/// Uma extensão, como o navegador a anotou.
#[derive(Debug, Default, PartialEq, Clone)]
struct Extension {
    id: String,
    name: String,
    version: String,
    on: bool,
    origin: &'static str,
    /// A pasta dela: dentro da do perfil, ou um caminho inteiro ("" = não se sabe).
    folder: String,
}

pub(super) fn read(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    let own = (person::folder("Local AppData"), person::folder("AppData"), crate::elevate::owner_name(), true);
    let others = person::others().into_iter().filter(|(_, profile)| !profile.is_empty()).map(|(sid, profile)| (Some(PathBuf::from(format!("{profile}\\AppData\\Local"))), Some(PathBuf::from(format!("{profile}\\AppData\\Roaming"))), person::account(&sid), false));
    for (local, roaming, who, mine) in std::iter::once(own).chain(others) {
        let (local, roaming) = (local.unwrap_or_default(), roaming.unwrap_or_default());
        for (browser, profile, folder, found) in chromium(&local, &roaming).into_iter().chain(gecko(&roaming)) {
            let title = if mine { format!("{browser} — {profile}") } else { format!("{browser} — {profile} ({who})") };
            let new = found.into_iter().map(|extension| item(extension, &folder, &who)).collect();
            add_group(data, items, &[NODE, &browser], &title, new);
        }
    }
    add_group(data, items, &[NODE], "Impostas por política", forced());
    add_group(data, items, &[NODE], "Programas com que as extensões conversam", helpers(finder));
}

/// Os programas que uma extensão pode abrir no computador: cada um tem um arquivo que diz qual é e
/// quais extensões podem. São achados onde qualquer navegador os procura: `Empresa\\Programa`.
fn helpers(finder: &Finder) -> Vec<Item> {
    const SOFTWARE: &str = "SOFTWARE";
    const LIST: &str = "NativeMessagingHosts";
    let mut out: Vec<Item> = Vec::new();
    for label in ["HKLM", "HKCU"] {
        for (view, node) in super::points::VIEWS.into_iter().take(if label == "HKLM" { 2 } else { 1 }) {
            let subkeys = |path: &str| open(label, path, view).map(|key| key.subkeys()).unwrap_or_default();
            for company in subkeys(SOFTWARE).into_iter().filter(|name| !name.eq_ignore_ascii_case("Classes") && !name.eq_ignore_ascii_case("WOW6432Node")) {
                let base = format!("{SOFTWARE}\\{company}");
                // Há quem ponha a lista direto na empresa, sem o programa.
                let places = subkeys(&base).into_iter().map(|program| if program.eq_ignore_ascii_case(LIST) { base.clone() } else { format!("{base}\\{program}") });
                for place in places.collect::<Vec<_>>() {
                    for name in subkeys(&format!("{place}\\{LIST}")) {
                        let path = format!("{place}\\{LIST}\\{name}");
                        let Some(key) = open(label, &path, view) else { continue };
                        let file = person::expand(&key.text(""));
                        let text = if file.is_empty() || super::is_network(&file) { String::new() } else { read_small(&file) };
                        let (command, allowed) = helper(&text, &file);
                        let found = if command.is_empty() { Found { missing: !file.is_empty() && text.is_empty(), file: file.clone() } } else { finder.program(&format!("\"{command}\"")) };
                        let registry = if label == "HKLM" { super::points::shown(&path, node) } else { person::shown(label, &path) };
                        let item = Item::fixed(&registry, &name, name.as_str(), if command.is_empty() { file } else { command }, found, "Quando a extensão pede").note(place.trim_start_matches("SOFTWARE\\")).note(json::text(&text, &["description"]));
                        let item = item.note(allowed.join(", ")).changed(key.written());
                        out.push(Item { weighs: None, ..super::own(super::points::bits(item, node), label) });
                    }
                }
            }
        }
    }
    out
}

fn read_small(file: &str) -> String {
    let small = std::fs::metadata(file).is_ok_and(|data| data.len() < 1 << 20);
    if small { std::fs::read(file).map_or(String::new(), |bytes| super::decode(&bytes)) } else { String::new() }
}

/// O programa que o arquivo cita (sem pasta, o da pasta do próprio arquivo) e as extensões que podem chamá-lo.
fn helper(text: &str, file: &str) -> (String, Vec<String>) {
    let program = json::text(text, &["path"]).replace('/', "\\");
    let folder = file.rsplit_once('\\').map_or("", |(folder, _)| folder);
    let program = if program.is_empty() || program.get(1..2) == Some(":") || program.starts_with('\\') { program } else { format!("{folder}\\{program}") };
    let list = |name: &str| json::at(text, &[name]).map_or(Vec::new(), |list| json::items(list).into_iter().filter_map(json::string).collect::<Vec<_>>());
    let who = list("allowed_origins").into_iter().chain(list("allowed_extensions"));
    // "chrome-extension://identificador/": o que interessa é o identificador.
    (program, who.map(|one| one.split_once("://").map_or(one.as_str(), |(_, id)| id).trim_end_matches('/').to_string()).collect())
}

fn item(extension: Extension, profile: &Path, who: &str) -> Item {
    let folder = match extension.folder.as_str() {
        "" => String::new(),
        whole if whole.get(1..2) == Some(":") || whole.starts_with('\\') => whole.to_string(),
        inside => format!("{}\\Extensions\\{inside}", profile.display()),
    };
    let missing = !folder.is_empty() && !folder.starts_with("\\\\") && !Path::new(&folder).exists();
    // As que vêm dentro do próprio navegador anotam uma pasta que nunca existe fora dele.
    let (folder, missing) = if missing && extension.origin == BUILT_IN { (String::new(), false) } else { (folder, missing) };
    let name = if extension.name.is_empty() { extension.id.clone() } else { extension.name };
    let mut item = Item::new(format!("fixo||arquivo:{}|{}", profile.display(), extension.id), name, folder, Found { file: String::new(), missing }, WHEN).note(extension.id).note(extension.origin);
    (item.version, item.account) = (extension.version, who.to_string());
    item.ignored(!extension.on, "Desativada")
}

/// As pastas de até dois níveis dentro de uma ("Empresa" e "Empresa\Programa"), com o nome.
fn folders(root: &Path) -> Vec<(String, PathBuf)> {
    let inside = |folder: &Path| -> Vec<(String, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
        entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path())).collect()
    };
    if root.as_os_str().is_empty() {
        return Vec::new();
    }
    let first = inside(root);
    // "Empresa Programa": é o nome por que se conhece o navegador.
    let second = first.iter().flat_map(|(company, path)| inside(path).into_iter().map(move |(name, path)| (format!("{company} {name}"), path)));
    let mut out: Vec<_> = second.collect();
    out.extend(first);
    out.sort_by_cached_key(|(name, _)| name.to_lowercase());
    out
}

fn load(file: &Path) -> Option<String> {
    std::fs::metadata(file).ok().filter(|data| data.is_file() && data.len() < LARGEST)?;
    std::fs::read(file).ok().map(|bytes| super::decode(&bytes))
}

type Profile = (String, String, PathBuf, Vec<Extension>);

/// Os que guardam cada perfil numa pasta com um arquivo "Preferences", ao lado de um "Local
/// State": em "User Data" ou, em alguns, direto na pasta do programa.
fn chromium(local: &Path, roaming: &Path) -> Vec<Profile> {
    let places = folders(local).into_iter().map(|(name, path)| (name, path.join("User Data"))).chain(folders(roaming));
    let mut out = Vec::new();
    for (browser, root) in places.filter(|(_, root)| root.join("Local State").is_file()) {
        let mut profiles: Vec<PathBuf> = std::fs::read_dir(&root).map(|entries| entries.flatten().map(|entry| entry.path()).collect()).unwrap_or_default();
        profiles.push(root.clone());
        profiles.retain(|path| path.join("Preferences").is_file());
        profiles.sort();
        for profile in profiles {
            let mut found: Vec<Extension> = Vec::new();
            // As protegidas contra alteração ficam num arquivo à parte.
            for file in ["Secure Preferences", "Preferences"] {
                let Some(text) = load(&profile.join(file)) else { continue };
                for extension in settings(&text) {
                    if !found.iter().any(|known| known.id == extension.id) {
                        found.push(extension);
                    }
                }
            }
            for extension in found.iter_mut().filter(|extension| extension.name.is_empty() || extension.name.starts_with("__MSG_") || extension.version.is_empty()) {
                let folder = profile.join("Extensions").join(&extension.folder);
                if let Some(manifest) = load(&folder.join("manifest.json")) {
                    complete(extension, &manifest, |language| load(&folder.join("_locales").join(language).join("messages.json")));
                }
            }
            if !found.is_empty() {
                let name = if profile == root { "Default".to_string() } else { profile.file_name().unwrap_or_default().to_string_lossy().into_owned() };
                out.push((browser.clone(), name, profile, found));
            }
        }
    }
    out
}

/// As extensões do arquivo de preferências: `extensions.settings`, uma por identificador.
fn settings(text: &str) -> Vec<Extension> {
    let list = json::at(text, &["extensions", "settings"]).map(json::members).unwrap_or_default();
    list.into_iter()
        .filter_map(|(id, one)| {
            let folder = json::text(one, &["path"]);
            // Sem pasta, é a lembrança de uma que já saiu.
            if folder.is_empty() || json::number(one, &["state"]) == Some(2) {
                return None;
            }
            // Os mais novos não anotam o estado, só os motivos de estar desligada: uma lista, ou um número.
            let reasons = json::at(one, &["disable_reasons"]).is_some_and(|value| if value.starts_with('[') { !json::items(value).is_empty() } else { value != "0" && value != "null" });
            let on = json::number(one, &["state"]).map_or(!reasons, |state| state == 1);
            Some(Extension { on, folder, name: json::text(one, &["manifest", "name"]), version: json::text(one, &["manifest", "version"]), origin: origin(json::number(one, &["location"]), json::flag(one, &["from_webstore"])), id })
        })
        .collect()
}

/// De onde ela veio, pelo número que o navegador anota.
fn origin(location: Option<i64>, store: Option<bool>) -> &'static str {
    match location {
        Some(1) if store == Some(true) => "instalada pela loja do navegador",
        Some(1) => "instalada pela pessoa",
        Some(2 | 3 | 6) => "instalada por outro programa",
        Some(4 | 8) => "carregada de uma pasta, sem passar pela loja",
        Some(5 | 10) => BUILT_IN,
        Some(7 | 9) => "imposta por política",
        _ => "",
    }
}

/// O nome e a versão que faltam, do manifesto dela. O nome pode ser só a indicação de um texto
/// que muda com o idioma ("__MSG_nome__").
fn complete(extension: &mut Extension, manifest: &str, language: impl Fn(&str) -> Option<String>) {
    if extension.version.is_empty() {
        extension.version = json::text(manifest, &["version"]);
    }
    let name = json::text(manifest, &["name"]);
    let Some(wanted) = name.strip_prefix("__MSG_").and_then(|rest| rest.strip_suffix("__")) else {
        extension.name = name;
        return;
    };
    let current = crate::lang::current().replace('-', "_");
    let short = current.split('_').next().unwrap_or("").to_string();
    let own = json::text(manifest, &["default_locale"]);
    extension.name = [current, short, own]
        .iter()
        .filter(|code| !code.is_empty())
        .filter_map(|code| language(code))
        .find_map(|texts| json::members(&texts).into_iter().find(|(known, _)| known.eq_ignore_ascii_case(wanted)).map(|(_, text)| json::text(text, &["message"])).filter(|text| !text.is_empty()))
        .unwrap_or_default();
}

/// Os que guardam as extensões de cada perfil num "extensions.json", em "Profiles".
fn gecko(roaming: &Path) -> Vec<Profile> {
    let mut out = Vec::new();
    for (browser, root) in folders(roaming) {
        let Ok(entries) = std::fs::read_dir(root.join("Profiles")) else { continue };
        for profile in entries.flatten().map(|entry| entry.path()) {
            let found = load(&profile.join("extensions.json")).map(|text| addons(&text)).unwrap_or_default();
            if !found.is_empty() {
                // "x7k2ab.default-release": o começo é sorteado.
                let name = profile.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let name = name.split_once('.').map_or(name.clone(), |(_, rest)| rest.to_string());
                out.push((browser.clone(), name, profile, found));
            }
        }
    }
    out
}

fn addons(text: &str) -> Vec<Extension> {
    json::at(text, &["addons"])
        .map(json::items)
        .unwrap_or_default()
        .into_iter()
        // Os temas, os dicionários e os idiomas não rodam nada.
        .filter(|one| json::text(one, &["type"]) == "extension")
        .map(|one| {
            let place = json::text(one, &["location"]);
            let origin = match place.as_str() {
                "app-builtin" | "app-builtin-addons" | "app-system-defaults" | "app-system-addons" => BUILT_IN,
                "app-temporary" => "carregada de uma pasta, sem passar pela loja",
                "app-profile" => "instalada pela pessoa",
                other if other.starts_with("winreg-") || other == "app-global" || other.starts_with("app-system-") => "instalada por outro programa",
                _ => "",
            };
            let path = json::text(one, &["path"]);
            Extension { id: json::text(one, &["id"]), name: json::text(one, &["defaultLocale", "name"]), version: json::text(one, &["version"]), on: json::flag(one, &["active"]).unwrap_or(true), origin, folder: if path.get(1..2) == Some(":") { path } else { String::new() } }
        })
        .filter(|extension| !extension.id.is_empty())
        .collect()
}

/// As que uma política instala, e a pessoa não tira: em `Policies\Empresa\Programa`.
fn forced() -> Vec<Item> {
    const POLICIES: &str = "SOFTWARE\\Policies";
    let mut out = Vec::new();
    for label in ["HKLM", "HKCU"] {
        let subkeys = |path: &str| open(label, path, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default();
        for company in subkeys(POLICIES) {
            for program in subkeys(&format!("{POLICIES}\\{company}")) {
                for list in ["ExtensionInstallForcelist", "Extensions\\Install"] {
                    let path = format!("{POLICIES}\\{company}\\{program}\\{list}");
                    let Some(key) = open(label, &path, KEY_WOW64_64KEY) else { continue };
                    for (value, kind, bytes) in key.values() {
                        // "identificador;endereço", ou só o endereço do arquivo.
                        let text = reg_text(kind, &bytes);
                        if text.trim().is_empty() {
                            continue;
                        }
                        let (id, address) = text.split_once(';').unwrap_or((&text, ""));
                        out.push(Item::fixed(&person::shown(label, &path), &value, id.trim(), text.as_str(), Found::default(), WHEN).note(format!("{company} {program}")).note(address.trim()).changed_by(key.written()));
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferencias_de_um_perfil() {
        let text = r#"{"account":{"email":"x"},"extensions":{"settings":{
            "aaaa":{"state":1,"location":1,"from_webstore":true,"path":"aaaa\\1.0_0","manifest":{"name":"Um","version":"1.0"}},
            "bbbb":{"disable_reasons":[1],"location":4,"path":"C:\\minha","manifest":{"name":"Dois","version":"2"}},
            "cccc":{"disable_reasons":[],"location":7,"path":"cccc\\3_0"},
            "dddd":{"disable_reasons":0,"location":5,"path":"C:\\n\\dddd"},
            "eeee":{"state":2,"path":"eeee\\1"},"ffff":{"location":1}}}}"#;
        let found = settings(text);
        assert_eq!(found.iter().map(|e| (e.id.as_str(), e.on)).collect::<Vec<_>>(), [("aaaa", true), ("bbbb", false), ("cccc", true), ("dddd", true)]);
        assert_eq!((found[0].origin, found[0].folder.as_str(), found[0].version.as_str()), ("instalada pela loja do navegador", "aaaa\\1.0_0", "1.0"));
        assert_eq!((found[1].origin, found[2].origin, found[3].origin), ("carregada de uma pasta, sem passar pela loja", "imposta por política", "faz parte do navegador"));
        assert!(settings("{}").is_empty() && settings("").is_empty() && settings("{\"extensions\":{\"settings\":").is_empty());
    }

    #[test]
    fn programa_de_uma_extensao() {
        let (program, who) = helper(r#"{"name":"a","path":"bin/x.exe","allowed_origins":["chrome-extension://abc/"],"allowed_extensions":["a@b"]}"#, "C:\\P\\m.json");
        assert_eq!((program.as_str(), who), ("C:\\P\\bin\\x.exe", vec!["abc".to_string(), "a@b".to_string()]));
        assert_eq!(helper(r#"{"path":"C:\\y.exe"}"#, "C:\\m.json").0, "C:\\y.exe");
        assert_eq!(helper("", "C:\\m.json"), (String::new(), Vec::new()));
    }

    #[test]
    fn nome_que_muda_com_o_idioma() {
        let mut one = Extension::default();
        complete(&mut one, r#"{"name":"__MSG_appName__","version":"4.5","default_locale":"xx"}"#, |code| (code == "xx").then(|| r#"{"outro":{"message":"z"},"APPNAME":{"message":"Bloqueador"}}"#.to_string()));
        assert_eq!((one.name.as_str(), one.version.as_str()), ("Bloqueador", "4.5"));
        complete(&mut one, r#"{"name":"Direto"}"#, |_| None);
        assert_eq!((one.name.as_str(), one.version.as_str()), ("Direto", "4.5"));
        complete(&mut one, r#"{"name":"__MSG_x__"}"#, |_| None);
        assert_eq!(one.name, "", "sem o texto, vale o identificador");
    }

    #[test]
    fn lista_de_complementos() {
        let text = r#"{"schemaVersion":35,"addons":[
            {"id":"a@b","type":"extension","version":"1.2","active":true,"location":"app-profile","defaultLocale":{"name":"Um"},"path":"C:\\p\\a.xpi"},
            {"id":"t","type":"theme","active":true},{"id":"c","type":"extension","version":"3","active":false,"location":"app-builtin","path":null}]}"#;
        let found = addons(text);
        assert_eq!(found.iter().map(|e| (e.id.as_str(), e.name.as_str(), e.on, e.origin)).collect::<Vec<_>>(), [("a@b", "Um", true, "instalada pela pessoa"), ("c", "", false, "faz parte do navegador")]);
        assert_eq!((found[0].folder.as_str(), found[1].folder.as_str()), ("C:\\p\\a.xpi", ""));
    }

    #[test]
    fn achado_pela_pasta() {
        let root = std::env::temp_dir().join(format!("navegadores-{}", std::process::id()));
        let (local, roaming) = (root.join("Local"), root.join("Roaming"));
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let data = local.join("Cia\\Navegador\\User Data");
        write(data.join("Local State"), "{}");
        write(data.join("Profile 1\\Preferences"), r#"{"extensions":{"settings":{"aaaa":{"location":1,"path":"aaaa\\1_0"}}}}"#);
        write(data.join("Profile 1\\Extensions\\aaaa\\1_0\\manifest.json"), r#"{"name":"Um","version":"1"}"#);
        write(roaming.join("Outra\\Programa\\Profiles\\x1.default\\extensions.json"), r#"{"addons":[{"id":"z","type":"extension","active":true}]}"#);
        let found = chromium(&local, &roaming);
        assert_eq!((found.len(), found[0].0.as_str(), found[0].1.as_str(), found[0].3[0].name.as_str()), (1, "Cia Navegador", "Profile 1", "Um"));
        let one = item(found[0].3[0].clone(), &found[0].2, "ana");
        assert!(!one.found.missing && !one.off && one.command.ends_with("aaaa\\1_0"));
        let gone = |origin| item(Extension { id: "a".into(), folder: "C:\\nada\\a".into(), on: true, origin, ..Extension::default() }, Path::new("C:\\"), "ana");
        assert!(!gone(BUILT_IN).found.missing && gone(BUILT_IN).command.is_empty());
        assert!(gone("instalada pela pessoa").found.missing);
        let found = gecko(&roaming);
        assert_eq!((found.len(), found[0].0.as_str(), found[0].1.as_str()), (1, "Outra Programa", "default"));
        let _ = std::fs::remove_dir_all(root);
    }
}
