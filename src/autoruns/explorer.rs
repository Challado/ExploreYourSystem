//! O que o Explorer, o Internet Explorer, o Office e quem toca vídeo carregam: as
//! extensões do shell, os objetos da área de trabalho, os protocolos e os suplementos.

use std::collections::HashSet;

use windows::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_SAM_FLAGS};

use super::points::{VIEWS, bits, shown};
use super::{Finder, Item, LOGON, add_group, class, class_item, open, own, person, reg_text, text_of};
use crate::sections::Data;

const CURRENT: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion";
const EXTENSIONS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions";
const EXPLORER: &str = "Com o Explorer";
const BROWSER: &str = "Com o Internet Explorer";

pub(super) fn read(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    let blocked: HashSet<String> = ["HKLM", "HKCU"]
        .into_iter()
        .flat_map(|label| VIEWS.map(|(view, _)| (label, view)))
        .filter_map(|(label, view)| open(label, &format!("{EXTENSIONS}\\Blocked"), view))
        .flat_map(|key| key.values().into_iter().map(|(name, ..)| name.to_lowercase()))
        .collect();
    const PLACE: [&str; 1] = ["Explorer"];
    for label in ["HKLM", "HKCU"] {
        add_group(data, items, &PLACE, &format!("Extensões do shell — {label}\\{EXTENSIONS}\\Approved"), approved(label, &blocked, finder));
    }
    for (key_name, title) in HANDLERS {
        add_group(data, items, &PLACE, title, handlers(key_name, &blocked, finder));
    }
    add_group(data, items, &PLACE, "Comandos do menu de contexto", verbs(finder));
    add_group(data, items, &PLACE, "Sobreposições dos ícones", overlays(&blocked, finder));
    add_group(data, items, &PLACE, "Explorer — objetos carregados com a área de trabalho", desktop(finder));
    add_group(data, items, &PLACE, "Protocolos e filtros de conteúdo", protocols(finder));
    add_group(data, items, &[], "Internet Explorer — objetos auxiliares, barras e extensões", browser(finder));
    add_group(data, items, &[], "Office — suplementos", office(finder));
    for (list, title) in [("CLSID\\{083863F1-70DE-11D0-BD40-00A0C911CE86}\\Instance", "Filtros de vídeo e de som — DirectShow"), ("MediaFoundation\\Transforms", "Filtros de vídeo e de som — Media Foundation")] {
        add_group(data, items, &["Multimídia"], title, media(list, finder));
    }
}

/// Um item que o Explorer deixa de carregar se estiver na lista de bloqueio. `place` é
/// o que torna a chave da linha única, e onde ela mora no registro.
fn extension(label: &str, place: &str, name: &str, clsid: &str, view: REG_SAM_FLAGS, blocked: &HashSet<String>, finder: &Finder) -> Item {
    let mut item = class_item(format!("shellext|{label}|{place}|{clsid}"), name, clsid, view, finder, EXPLORER);
    if blocked.contains(&clsid.to_lowercase()) {
        (item.off, item.state) = (true, "Bloqueada".to_string());
    }
    item
}

/// As extensões do shell aprovadas (menus de contexto, colunas, sobreposições…).
fn approved(label: &str, blocked: &HashSet<String>, finder: &Finder) -> Vec<Item> {
    let Some(key) = open(label, &format!("{EXTENSIONS}\\Approved"), KEY_WOW64_64KEY) else { return Vec::new() };
    let values = key.values().into_iter().filter(|(clsid, ..)| clsid.starts_with('{'));
    values.map(|(clsid, kind, bytes)| own_place(extension(label, "clsid", &reg_text(kind, &bytes), &clsid, KEY_WOW64_64KEY, blocked, finder), label)).collect()
}

/// De quem é o registro, sem a medida da partida (que é de quem roda no logon).
fn own_place(item: Item, label: &str) -> Item {
    Item { weighs: None, ..own(item, label) }
}

/// Os pontos de extensão do Explorer, em cada tipo de item.
const HANDLERS: [(&str, &str); 5] = [
    ("ContextMenuHandlers", "Menus de contexto"),
    ("PropertySheetHandlers", "Páginas das propriedades"),
    ("DragDropHandlers", "Menus de arrastar e soltar"),
    ("CopyHookHandlers", "Ganchos de cópia de pastas"),
    ("ColumnHandlers", "Colunas do Explorer"),
];

const KINDS: [(&str, &str); 7] = [
    ("*", "todos os arquivos"),
    ("AllFilesystemObjects", "arquivos e pastas"),
    ("Directory", "pastas"),
    ("Directory\\Background", "o fundo das pastas"),
    ("Folder", "pastas e itens do Explorer"),
    ("Drive", "unidades"),
    ("DesktopBackground", "a área de trabalho"),
];

/// Em que visões uma classe está registrada. As listas de `Software\Classes` são as mesmas
/// em 64 e em 32 bits; as classes que elas citam, não.
fn sides(clsid: &str) -> Vec<(REG_SAM_FLAGS, &'static str)> {
    let mut out: Vec<_> = VIEWS.into_iter().filter(|(view, _)| !class(clsid, *view).server.is_empty()).collect();
    if out.is_empty() {
        out.push(VIEWS[0]);
    }
    out
}

fn handlers(key_name: &str, blocked: &HashSet<String>, finder: &Finder) -> Vec<Item> {
    // A mesma classe costuma valer para vários tipos de item: uma linha só.
    let mut out: Vec<(String, Item, Vec<&str>)> = Vec::new();
    for label in ["HKLM", "HKCU"] {
        for (kind, what) in KINDS {
            let list = format!("Software\\Classes\\{kind}\\shellex\\{key_name}");
            for name in open(label, &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
                let path = format!("{list}\\{name}");
                let Some(key) = open(label, &path, KEY_WOW64_64KEY) else { continue };
                let Some((clsid, title)) = handler(&name, &key.text("")) else { continue };
                let registry = person::shown(label, &path);
                for (view, node) in sides(&clsid) {
                    let same = format!("{label}{node}{}", clsid.to_lowercase());
                    if let Some((_, _, places)) = out.iter_mut().find(|(known, ..)| *known == same) {
                        if !places.contains(&what) {
                            places.push(what);
                        }
                        continue;
                    }
                    let place = if node.is_empty() { registry.clone() } else { format!("{}{registry}", super::NARROW) };
                    let item = extension(label, &place, &title, &clsid, view, blocked, finder).changed(key.written());
                    out.push((same, bits(own_place(item, label), node), vec![what]));
                }
            }
        }
    }
    out.into_iter().map(|(_, item, places)| places.into_iter().fold(item, |item, place| item.note(place))).collect()
}

/// A classe e o nome de uma subchave de extensão: o CLSID está no valor padrão, ou é o
/// próprio nome dela.
fn handler(name: &str, value: &str) -> Option<(String, String)> {
    let (name, value) = (name.trim(), value.trim());
    if value.starts_with('{') {
        let title = if name.starts_with('{') { "" } else { name };
        return Some((value.to_string(), title.to_string()));
    }
    name.starts_with('{').then(|| (name.to_string(), value.to_string()))
}

/// Os comandos que o menu de contexto oferece sem extensão nenhuma: `shell\<nome>\command`.
fn verbs(finder: &Finder) -> Vec<Item> {
    const WHEN: &str = "Ao ser escolhido no menu de contexto";
    let mut out = Vec::new();
    for label in ["HKLM", "HKCU"] {
        for (kind, what) in KINDS {
            let list = format!("Software\\Classes\\{kind}\\shell");
            for name in open(label, &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
                let path = format!("{list}\\{name}");
                let Some(key) = open(label, &path, KEY_WOW64_64KEY) else { continue };
                let run = open(label, &format!("{path}\\command"), KEY_WOW64_64KEY);
                let part = |value: &str| run.as_ref().map_or(String::new(), |run| run.text(value));
                let command = part("");
                // Quem não tem comando aponta para uma classe COM, no comando ou no próprio item.
                let class = [part("DelegateExecute"), key.text("ExplorerCommandHandler")].into_iter().find(|text| text.starts_with('{')).unwrap_or_default();
                let title = [key.text("MUIVerb"), key.text("")].into_iter().map(|text| crate::facts::indirect(&text)).find(|text| !text.trim().is_empty()).unwrap_or_else(|| name.clone()).replace('&', "");
                let registry = person::shown(label, &path);
                let item = match (command.trim().is_empty(), class.is_empty()) {
                    (true, true) => continue,
                    (true, false) => class_item(format!("fixo||{registry}|comando"), &title, &class, KEY_WOW64_64KEY, finder, WHEN),
                    _ => {
                        let found = finder.program(&command);
                        Item::fixed(&registry, "comando", title, command, found, WHEN)
                    }
                };
                let has = |name: &str| key.value(name).is_some();
                let item = own_place(item, label).note(what).note(if has("Extended") { "só com a tecla Shift" } else { "" }).changed(key.written());
                out.push(item.ignored(has("LegacyDisable"), "Desativado").ignored(has("ProgrammaticAccessOnly"), "Fora do menu: só para programas"));
            }
        }
    }
    out
}

/// As marcas sobre os ícones (sincronizado, com erro…): o Windows só usa as primeiras.
fn overlays(blocked: &HashSet<String>, finder: &Finder) -> Vec<Item> {
    const USED: usize = 15;
    let list = format!("{CURRENT}\\Explorer\\ShellIconOverlayIdentifiers");
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        // Em ordem alfabética, e há nomes que começam com espaços para passar à frente.
        let mut names = open("HKLM", &list, view).map(|key| key.subkeys()).unwrap_or_default();
        names.sort_by_cached_key(|name| name.to_lowercase());
        for (place, name) in names.into_iter().enumerate() {
            let path = format!("{list}\\{name}");
            let Some(key) = open("HKLM", &path, view) else { continue };
            let Some((clsid, title)) = handler(&name, &key.text("")) else { continue };
            let registry = shown(&path, node);
            let item = extension("HKLM", &registry, &title, &clsid, view, blocked, finder).changed(key.written()).note(format!("posição {} na ordem", place + 1));
            out.push(bits(if place < USED { item } else { Item { key: format!("fixo||{registry}|{clsid}"), ..item }.ignored(true, "Fora das 15 que o Windows usa") }, node));
        }
    }
    out
}

/// Ganchos do Explorer, carregados com a área de trabalho.
fn desktop(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        let delayed = format!("{CURRENT}\\ShellServiceObjectDelayLoad");
        for (name, kind, bytes) in open("HKLM", &delayed, view).map(|key| key.values()).unwrap_or_default() {
            let clsid = reg_text(kind, &bytes);
            if clsid.starts_with('{') {
                out.push(bits(class_item(format!("fixo||{}|atraso{name}", shown(&delayed, node)), &name, &clsid, view, finder, LOGON), node).note("objeto de serviço"));
            }
        }
        let services = format!("{CURRENT}\\Explorer\\ShellServiceObjects");
        for clsid in open("HKLM", &services, view).map(|key| key.subkeys()).unwrap_or_default().into_iter().filter(|name| name.starts_with('{')) {
            let path = format!("{services}\\{clsid}");
            out.push(bits(class_item(format!("fixo||{}|servico", shown(&path, node)), "", &clsid, view, finder, LOGON), node).note("objeto de serviço"));
        }
        for (key_name, kind) in [("ShellExecuteHooks", "gancho de execução"), ("SharedTaskScheduler", "agendador compartilhado")] {
            let path = format!("{CURRENT}\\Explorer\\{key_name}");
            for (clsid, value, bytes) in open("HKLM", &path, view).map(|key| key.values()).unwrap_or_default().into_iter().filter(|(name, ..)| name.starts_with('{')) {
                out.push(bits(class_item(format!("fixo||{}|{clsid}", shown(&path, node)), &reg_text(value, &bytes), &clsid, view, finder, EXPLORER), node).note(kind));
            }
        }
    }
    // Os suplementos da barra de idiomas têm o arquivo na própria chave.
    for label in ["HKLM", "HKCU"] {
        let list = "Software\\Microsoft\\CTF\\LangBarAddin";
        for id in open(label, list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{list}\\{id}");
            let Some(key) = open(label, &path, KEY_WOW64_64KEY) else { continue };
            let library = key.text("FilePath");
            if !library.is_empty() {
                let found = finder.library(&library, false);
                let item = Item::fixed(&person::shown(label, &path), &id, id.as_str(), library, found, LOGON).note("barra de idiomas").changed(key.written());
                out.push(own_place(item, label).ignored(key.dword("Enable") == Some(0), "Desativado"));
            }
        }
    }
    out
}

/// Quem atende cada protocolo ("ms-help:") e quem mexe no conteúdo que chega.
fn protocols(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for label in ["HKLM", "HKCU"] {
        for (key_name, kind) in [("Filter", "filtro de conteúdo"), ("Handler", "protocolo")] {
            let list = format!("Software\\Classes\\PROTOCOLS\\{key_name}");
            for name in open(label, &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
                let path = format!("{list}\\{name}");
                let clsid = text_of(label, &path, KEY_WOW64_64KEY, "CLSID");
                if !clsid.starts_with('{') {
                    continue;
                }
                for (view, node) in sides(&clsid) {
                    let item = class_item(format!("fixo||{}|{kind}{node}", person::shown(label, &path)), &name, &clsid, view, finder, "Ao abrir um endereço ou conteúdo deste tipo");
                    out.push(bits(own_place(item, label), node).note(kind));
                }
            }
        }
    }
    out
}

/// Internet Explorer: objetos auxiliares, barras e botões. O começo do nome dá o nível na
/// árvore (`sections::autorun_steps`).
fn browser(finder: &Finder) -> Vec<Item> {
    const TOOLBAR: &str = "SOFTWARE\\Microsoft\\Internet Explorer\\Toolbar";
    const BUTTONS: &str = "SOFTWARE\\Microsoft\\Internet Explorer\\Extensions";
    let helpers = format!("{CURRENT}\\Explorer\\Browser Helper Objects");
    let named = |kind: &str, item: Item| Item { name: format!("{kind}: {}", item.name), ..item };
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        for clsid in open("HKLM", &helpers, view).map(|key| key.subkeys()).unwrap_or_default() {
            let registry = shown(&format!("{helpers}\\{clsid}"), node);
            out.push(bits(named("Objeto auxiliar", class_item(format!("fixo||{registry}|bho"), "", &clsid, view, finder, BROWSER)), node));
        }
        for (clsid, ..) in open("HKLM", TOOLBAR, view).map(|key| key.values()).unwrap_or_default().into_iter().filter(|(name, ..)| name.starts_with('{')) {
            out.push(bits(named("Barra de ferramentas", class_item(format!("fixo||{}|barra{clsid}", shown(TOOLBAR, node)), "", &clsid, view, finder, BROWSER)), node));
        }
    }
    for (label, view, node) in [("HKLM", KEY_WOW64_64KEY, ""), ("HKLM", KEY_WOW64_32KEY, "WOW6432Node\\"), ("HKCU", KEY_WOW64_64KEY, "")] {
        for id in open(label, BUTTONS, view).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{BUTTONS}\\{id}");
            let Some(key) = open(label, &path, view) else { continue };
            let first = |names: [&str; 2]| names.into_iter().map(|name| key.text(name)).find(|text| !text.is_empty()).unwrap_or_default();
            let title = Some(first(["ButtonText", "MenuText"])).filter(|title| !title.is_empty()).unwrap_or_else(|| id.clone());
            let registry = if label == "HKLM" { shown(&path, node) } else { person::shown(label, &path) };
            // O que o botão faz: um programa, um script ou uma classe COM.
            let command = first(["Exec", "Script"]);
            let class = first(["ClsidExtension", "BandCLSID"]);
            let item = if command.is_empty() && class.starts_with('{') {
                class_item(format!("fixo||{registry}|{id}"), &title, &class, view, finder, BROWSER)
            } else {
                let found = finder.program(&command);
                Item::fixed(&registry, &id, title, command, found, BROWSER)
            };
            out.push(bits(own_place(named("Extensão", item), label), node).changed(key.written()));
        }
    }
    out
}

/// O que um suplemento do Office faz ao abrir o programa (`LoadBehavior`), e se carrega.
fn loading(behavior: u32) -> (bool, &'static str) {
    match behavior {
        0 | 1 => (false, "Não carrega sozinho"),
        2 => (false, "Desligado depois de falhar"),
        3 => (true, "Carrega ao abrir"),
        8 | 9 => (true, "Carrega quando usado"),
        16 => (true, "Carrega na próxima vez"),
        _ => (true, ""),
    }
}

fn office(finder: &Finder) -> Vec<Item> {
    const OFFICE: &str = "Software\\Microsoft\\Office";
    // O Office instalado pela internet guarda o dele num registro à parte.
    const CLICK: &str = "Software\\Microsoft\\Office\\ClickToRun\\REGISTRY\\MACHINE\\Software\\Microsoft\\Office";
    let mut out: Vec<Item> = Vec::new();
    for (label, view, node, root) in [("HKLM", KEY_WOW64_64KEY, "", OFFICE), ("HKLM", KEY_WOW64_32KEY, "WOW6432Node\\", OFFICE), ("HKLM", KEY_WOW64_64KEY, "", CLICK), ("HKCU", KEY_WOW64_64KEY, "", OFFICE)] {
        for program in open(label, root, view).map(|key| key.subkeys()).unwrap_or_default() {
            let list = format!("{root}\\{program}\\Addins");
            for id in open(label, &list, view).map(|key| key.subkeys()).unwrap_or_default() {
                let path = format!("{list}\\{id}");
                let Some(key) = open(label, &path, view) else { continue };
                let Some(behavior) = key.dword("LoadBehavior") else { continue };
                let class = ["HKCU", "HKLM"].into_iter().map(|label| text_of(label, &format!("Software\\Classes\\{id}\\CLSID"), view, "")).find(|text| text.starts_with('{'));
                let title = Some(key.text("FriendlyName")).filter(|title| !title.is_empty()).unwrap_or_else(|| id.clone());
                let registry = if label == "HKLM" { shown(&path, node) } else { person::shown(label, &path) };
                let when = format!("Com o {program}");
                let mut item = match (class, key.text("Manifest")) {
                    (Some(class), _) => class_item(format!("fixo||{registry}|{id}"), &title, &class, view, finder, &when),
                    // Os feitos em .NET apontam para um manifesto ("file:///C:/…/x.vsto|vstolocal").
                    (None, manifest) => {
                        let file = manifest.split('|').next().unwrap_or("").trim_start_matches("file:///").replace('/', "\\");
                        let found = if file.contains(":\\") && !file.contains("%20") { finder.library(&file, false) } else { Default::default() };
                        Item::fixed(&registry, &id, title, manifest, found, &when)
                    }
                };
                let (on, state) = loading(behavior);
                (item.off, item.description) = (!on, key.text("Description"));
                if item.state.is_empty() {
                    item.state = state.to_string();
                }
                out.push(bits(own_place(item, label), node).note(id).changed(key.written()));
            }
        }
    }
    out
}

/// As classes que qualquer programa de vídeo ou de som pode carregar.
fn media(list: &str, finder: &Finder) -> Vec<Item> {
    let list = format!("SOFTWARE\\Classes\\{list}");
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        for id in open("HKLM", &list, view).map(|key| key.subkeys()).unwrap_or_default() {
            // Entre as classes há uma subchave só de categorias.
            if id.trim_matches(['{', '}']).split('-').count() != 5 {
                continue;
            }
            let path = format!("{list}\\{id}");
            let Some(key) = open("HKLM", &path, view) else { continue };
            // Os do Media Foundation vêm sem chaves.
            let clsid = Some(key.text("CLSID")).filter(|text| text.starts_with('{')).unwrap_or_else(|| format!("{{{}}}", id.trim_matches(['{', '}'])));
            let name = [key.text("FriendlyName"), key.text("")].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
            let item = class_item(format!("fixo||{}|{id}", shown(&path, node)), &name, &clsid, view, finder, "Ao abrir um vídeo ou som");
            out.push(bits(item, node).changed(key.written()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classe_de_uma_extensao() {
        let (id, other) = ("{00000000-0000-0000-0000-000000000001}", "{00000000-0000-0000-0000-000000000002}");
        assert_eq!(handler(" Marca1", id), Some((id.into(), "Marca1".into())));
        assert_eq!(handler(id, "Nome"), Some((id.into(), "Nome".into())));
        assert_eq!(handler(id, other), Some((other.into(), String::new())));
        assert_eq!(handler("Nome", ""), None);
    }

    #[test]
    fn suplemento_que_falhou_nao_carrega() {
        assert_eq!(loading(3), (true, "Carrega ao abrir"));
        assert!(!loading(2).0 && !loading(0).0 && loading(9).0);
    }
}
