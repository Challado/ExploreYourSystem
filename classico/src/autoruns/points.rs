//! O resto dos lugares de onde algo se abre sozinho: o que o msconfig desligou, o que entra
//! nos menus do Explorer, os controles baixados pelo navegador, os provedores de rede e os
//! scripts da diretiva.

use super::*;

pub(super) fn read(list: &mut List) {
    disabled(list);
    let blocked = Key::open(HKLM, &format!("{CURRENT}\\Shell Extensions\\Blocked")).map(|key| key.values()).unwrap_or_default();
    let blocked: Vec<String> = blocked.into_iter().map(|(id, _)| id.to_ascii_lowercase()).collect();
    let mark = |mut entry: Entry, id: &str, places: &[String]| {
        let off = blocked.contains(&id.to_ascii_lowercase()).then(|| tr("Bloqueada"));
        entry.details = off.into_iter().chain(places.iter().cloned()).collect::<Vec<_>>().join(", ");
        entry
    };
    for (kind, title) in [("ContextMenuHandlers", "Menus de contexto"), ("PropertySheetHandlers", "Páginas das propriedades"), ("DragDropHandlers", "Menus de arrastar e soltar"), ("CopyHookHandlers", "Ganchos de cópia de pastas"), ("ColumnHandlers", "Colunas do Explorer")] {
        // A mesma classe costuma valer para vários tipos de item: uma linha só.
        let mut found: Vec<(String, String, Vec<String>)> = Vec::new();
        for (class, what) in KINDS {
            let path = format!("{class}\\shellex\\{kind}");
            for name in keys(HKCR, &path) {
                let Some((id, name)) = handler(&name, &text(HKCR, &format!("{path}\\{name}"), "")) else { continue };
                match found.iter_mut().find(|(known, ..)| known.eq_ignore_ascii_case(&id)) {
                    Some((.., places)) => places.push(tr(what)),
                    None => found.push((id, name, vec![tr(what)])),
                }
            }
        }
        list.at("HKEY_CLASSES_ROOT", "Explorer", title, found.into_iter().map(|(id, name, places)| mark(named(name, &id), &id, &places)).collect());
    }
    list.at("HKEY_CLASSES_ROOT", "Explorer", "Comandos dos menus de contexto", commands());
    let overlays = format!("{CURRENT}\\Explorer\\ShellIconOverlayIdentifiers");
    list.at(&format!("HKLM\\{overlays}"), "Explorer", "Sobreposições dos ícones", keys(HKLM, &overlays).into_iter().map(|name| (text(HKLM, &format!("{overlays}\\{name}"), ""), name)).filter(|(id, _)| id.starts_with('{')).map(|(id, name)| mark(named(name, &id), &id, &[])).collect());
    for (root, short) in [(HKLM, "HKLM"), (HKCU, "HKCU")] {
        let approved = Key::open(root, &format!("{CURRENT}\\Shell Extensions\\Approved")).map(|key| key.values()).unwrap_or_default();
        list.at(&format!("{short}\\{CURRENT}\\Shell Extensions\\Approved"), "Explorer", &fill("Extensões do shell — {0}\\{1}\\Approved", &[short, "…\\Shell Extensions"]), approved.into_iter().filter(|(id, _)| id.starts_with('{')).map(|(id, name)| mark(named(name, &id), &id, &[])).collect());
    }
    list.at("HKLM\\Software\\Microsoft\\Code Store Database\\Distribution Units", "Internet Explorer", "Controles ActiveX baixados da Internet", downloaded());

    let mut prompt = Vec::new();
    for (root, whose) in [(HKLM, "todos os usuários"), (HKCU, "este usuário")] {
        let command = text(root, "Software\\Microsoft\\Command Processor", "AutoRun");
        if !command.is_empty() {
            prompt.push(Entry { details: tr(whose), odd: true, ..Entry::new("AutoRun", command) });
        }
    }
    list.at("Software\\Microsoft\\Command Processor", "Sistema", "A cada prompt de comando", prompt);
    if windows().nt {
        list.at(&format!("HKLM\\{CONTROL}\\NetworkProvider\\Order"), "Sistema", "Rede — provedores, na ordem em que são perguntados", providers());
        list.add("Sistema", "Diretiva de grupo — scripts e extensões", scripts());
        let helpers = Key::open(HKLM, "Software\\Microsoft\\NetSh").map(|key| key.values()).unwrap_or_default();
        list.at("HKLM\\Software\\Microsoft\\NetSh", "Sistema", "Netsh — auxiliares", helpers.into_iter().filter(|(_, dll)| !dll.is_empty()).map(|(name, dll)| Entry::dll(name, &dll)).collect());
    } else {
        // As bibliotecas que o cliente de rede do 95 ao Me carrega antes do logon.
        let services = format!("{CONTROL}\\MPRServices");
        list.at(&format!("HKLM\\{services}"), "Sistema", "Carregadas com a rede, antes do logon — MPRServices", keys(HKLM, &services).into_iter().map(|name| (text(HKLM, &format!("{services}\\{name}"), "DllName"), name)).filter(|(dll, _)| !dll.is_empty()).map(|(dll, name)| Entry::dll(name, &dll)).collect());
    }
}

const KINDS: [(&str, &str); 6] = [
    ("*", "todos os arquivos"),
    ("AllFilesystemObjects", "arquivos e pastas"),
    ("Directory", "pastas"),
    ("Directory\\Background", "o fundo das pastas"),
    ("Folder", "pastas e itens do Explorer"),
    ("Drive", "unidades"),
];

/// Uma classe, com o nome que o lugar dá a ela, se der algum.
fn named(name: String, id: &str) -> Entry {
    let found = class("", id);
    if name.is_empty() { found } else { Entry { name, ..found } }
}

/// A classe e o nome de uma extensão: a classe está no valor, ou é o próprio nome da chave.
fn handler(name: &str, value: &str) -> Option<(String, String)> {
    let (name, value) = (name.trim(), value.trim());
    if value.starts_with('{') {
        return Some((value.to_string(), if name.starts_with('{') { String::new() } else { name.to_string() }));
    }
    name.starts_with('{').then(|| (name.to_string(), value.to_string()))
}

/// Os comandos que alguém pôs no menu do botão direito.
fn commands() -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for (kind, what) in KINDS {
        for verb in keys(HKCR, &format!("{kind}\\shell")) {
            let path = format!("{kind}\\shell\\{verb}");
            let command = text(HKCR, &format!("{path}\\command"), "");
            if command.is_empty() {
                continue;
            }
            let name = Some(text(HKCR, &path, "")).filter(|name| !name.is_empty()).unwrap_or_else(|| verb.clone());
            match out.iter_mut().find(|known| known.name == name && known.command == command) {
                Some(known) => known.details = format!("{}, {}", known.details, tr(what)),
                None => out.push(Entry { details: tr(what), ..Entry::new(name, command) }),
            }
        }
    }
    out
}

/// O que o msconfig (ou quem faz como ele) tirou da partida, e que pode voltar.
fn disabled(list: &mut List) {
    for (root, short) in [(HKLM, "HKLM"), (HKCU, "HKCU")] {
        for name in ["Run-", "RunOnce-", "RunServices-"] {
            let path = format!("{CURRENT}\\{name}");
            let values = Key::open(root, &path).map(|key| key.values()).unwrap_or_default();
            let entries = values.into_iter().filter(|(_, command)| !command.is_empty()).map(|(value, command)| Entry { details: tr("Desativada"), target: Target::Value(root, path.clone(), value.clone()), ..Entry::new(&value, command) });
            list.add("Registro", &format!("{short}\\…\\{name}"), entries.collect());
        }
    }
    // Do XP em diante: uma chave por item, com o comando e de onde ele saiu.
    let root = "Software\\Microsoft\\Shared Tools\\MSConfig";
    let mut out = Vec::new();
    for (kind, from) in [("startupreg", "key"), ("startupfolder", "location")] {
        for name in keys(HKLM, &format!("{root}\\{kind}")) {
            let Some(key) = Key::open(HKLM, &format!("{root}\\{kind}\\{name}")) else { continue };
            let get = |value: &str| key.text(value).unwrap_or_default();
            let place = if kind == "startupreg" { format!("{}\\{}", get("hkey"), get(from)) } else { get(from) };
            // O nome da chave da pasta é o caminho, com "^" no lugar das barras.
            let name = Some(get("item")).filter(|item| !item.is_empty()).unwrap_or_else(|| name_of(&name.replace('^', "\\")).to_string());
            out.push(Entry { details: [tr("Desativada"), place].join(" · "), ..Entry::new(name, get("command")) });
        }
    }
    list.at(&format!("HKLM\\{root}"), "Registro", "Desligados pelo msconfig", out);
}

/// Os controles que o navegador baixou de um site e instalou.
fn downloaded() -> Vec<Entry> {
    let root = "Software\\Microsoft\\Code Store Database\\Distribution Units";
    let one = |id: String| {
        let path = format!("{root}\\{id}");
        let file = Key::open(HKLM, &format!("{path}\\Contains\\Files")).map(|key| key.values()).unwrap_or_default().into_iter().map(|(name, _)| name).find(|name| !name.is_empty());
        let known = class("", &id);
        let title = [text(HKLM, &path, ""), known.name].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
        let file = if known.path.is_empty() { file.unwrap_or_default() } else { known.path };
        let details = [text(HKLM, &format!("{path}\\DownloadInformation"), "CODEBASE"), text(HKLM, &format!("{path}\\InstalledVersion"), "").replace(',', ".")];
        Entry { name: title, command: id, path: file, details: details.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · "), ..Entry::default() }
    };
    keys(HKLM, root).into_iter().map(one).collect()
}

/// Os provedores de rede: recebem o nome e a senha no logon.
fn providers() -> Vec<Entry> {
    let order = text(HKLM, &format!("{CONTROL}\\NetworkProvider\\Order"), "ProviderOrder");
    let one = |service: &str| {
        let path = format!("System\\CurrentControlSet\\Services\\{service}\\NetworkProvider");
        let library = text(HKLM, &path, "ProviderPath");
        let name = Some(text(HKLM, &path, "Name")).filter(|name| !name.is_empty()).unwrap_or_else(|| service.to_string());
        (!library.is_empty()).then(|| Entry { details: service.to_string(), ..Entry::dll(name, &library) })
    };
    order.split(',').map(str::trim).filter(|name| !name.is_empty()).filter_map(one).collect()
}

/// Os scripts que a diretiva de grupo roda, e quando.
fn scripts() -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for base in ["Software\\Policies\\Microsoft\\Windows\\System\\Scripts".to_string(), format!("{CURRENT}\\Group Policy\\Scripts"), format!("{CURRENT}\\Group Policy\\State\\Machine\\Scripts")] {
        for root in [HKLM, HKCU] {
            for (stage, when) in [("Startup", "Com o Windows"), ("Shutdown", "Ao desligar"), ("Logon", "No logon"), ("Logoff", "Ao sair da conta")] {
                for policy in keys(root, &format!("{base}\\{stage}")) {
                    let path = format!("{base}\\{stage}\\{policy}");
                    let (folder, name) = (text(root, &path, "FileSysPath"), text(root, &path, "DisplayName"));
                    for number in keys(root, &path) {
                        let path = format!("{path}\\{number}");
                        let file = text(root, &path, "Script");
                        // Sem pasta, o script está na da própria diretiva.
                        let whole = if file.contains('\\') || folder.is_empty() { file.clone() } else { format!("{folder}\\Scripts\\{stage}\\{file}") };
                        let command = format!("{whole} {}", text(root, &path, "Parameters")).trim().to_string();
                        let details = [tr(when), name.clone()].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ");
                        // O Windows guarda a mesma lista em mais de uma chave.
                        if !file.is_empty() && !out.iter().any(|known| known.command == command && known.details == details) {
                            out.push(Entry { name: file, command, path: whole, details, ..Entry::default() });
                        }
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
    fn a_classe_de_uma_extensao() {
        let pair = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!([handler("Abrir", " {1} "), handler("{2}", "Nome"), handler("{2}", "{3}"), handler("Nada", "")], [pair("{1}", "Abrir"), pair("{2}", "Nome"), pair("{3}", ""), None]);
    }

    #[test]
    fn o_que_o_msconfig_desligou() {
        let path = "Software\\Microsoft\\Windows\\CurrentVersion\\RunServices-";
        let key = Key::create(HKCU, path).unwrap();
        assert!(key.set_text("ExploreTeste", "C:\\x.exe"));
        let mut list = List::default();
        disabled(&mut list);
        assert!(key.delete("ExploreTeste"));
        let row = list.0.iter().find(|row| row.cells[0].text == "ExploreTeste").unwrap();
        assert_eq!((row.cells[4].text.as_str(), row.command.as_str()), ("Desativada", "C:\\x.exe"));
    }
}
