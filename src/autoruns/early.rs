//! O que o Windows põe de pé antes de alguém entrar: os serviços e os drivers automáticos,
//! as bibliotecas que ficam prontas para todos, os subsistemas e o que está marcado para
//! acontecer uma vez, na próxima partida.

use windows::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};
use windows::Win32::System::Services::{SERVICE_DRIVER, SERVICE_WIN32};

use super::points::{BOOT, CONTROL, SERVICES, shown};
use super::{Finder, Found, Item, add_group, is_network, open, person, reg_text};
use crate::sections::{Data, reg_list};

const NEXT: &str = "Uma vez, na próxima partida";

pub(super) fn read(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    started(data, items);
    const SYSTEM: [&str; 1] = ["Sistema"];
    let mut add = |title: &str, new: Vec<Item>| add_group(data, items, &SYSTEM, title, new);
    add("Subsistemas do Windows", subsystems(finder));
    add("Arquivos a trocar ou apagar na próxima partida", replaced());
    add("Programa que o fabricante guardou no BIOS", planted(finder));
    add("Rede — por onde passa o tráfego dos programas (Winsock)", carriers(finder));
    add("Rede — quem responde pelos nomes (Winsock)", resolvers(finder));
}

/// Os serviços e os drivers que o Windows inicia sozinho. A ficha completa está nas páginas deles.
pub(super) fn started(data: &mut Data, items: &mut Vec<(usize, Item)>) {
    let kinds = [(SERVICE_WIN32, false), (SERVICE_DRIVER, true)];
    for (kind, driver) in kinds {
        let mut found: [Vec<Item>; 3] = Default::default();
        for entry in crate::services::list(kind, driver).unwrap_or_default() {
            let (group, when) = match entry.start {
                "Boot" => (0, "Ao carregar o Windows"),
                "Sistema" => (1, "Ao iniciar o núcleo do Windows"),
                "Automático" => (2, BOOT),
                "Automático (atrasado)" => (2, "Na inicialização, uns dois minutos depois"),
                _ => continue,
            };
            let missing = entry.notes.iter().any(|note| note == crate::services::MISSING);
            let file = Found { file: entry.file.clone(), missing };
            let name = if entry.display.is_empty() { entry.name.clone() } else { entry.display.clone() };
            let mut item = Item::new(format!("servico||{}|{}", if driver { "driver" } else { "servico" }, entry.name), name, entry.command.clone(), file, when);
            item.description = entry.description.clone();
            item.account = entry.account.clone();
            item.changed = entry.changed.clone();
            item.result = entry.exit.clone();
            item.pid = if driver { 0 } else { entry.pid };
            if entry.state == 1 && group == 2 && entry.triggers.is_empty() {
                item.state = "Parado".to_string();
            }
            item.details = std::iter::once(entry.name).chain(entry.notes.into_iter().filter(|note| note != crate::services::MISSING && note != crate::services::UNQUOTED)).collect();
            if !entry.triggers.is_empty() {
                item.details.push(entry.triggers);
            }
            found[group].push(item);
        }
        let titles = ["Drivers que carregam junto com o Windows", "Drivers do começo da partida", if driver { "Drivers automáticos" } else { "Serviços automáticos" }];
        for (title, new) in titles.into_iter().zip(found) {
            add_group(data, items, &["Serviços e drivers"], title, new);
        }
    }
}

/// Os programas que fazem o Windows funcionar: o que o gerenciador de sessão abre primeiro.
fn subsystems(finder: &Finder) -> Vec<Item> {
    let path = format!("{CONTROL}\\Session Manager\\SubSystems");
    let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { return Vec::new() };
    let mut out = Vec::new();
    for (name, kind, bytes) in key.values() {
        let command = reg_text(kind, &bytes);
        // Os outros valores são listas de nomes, não comandos.
        if !command.contains('\\') {
            continue;
        }
        out.push(Item::fixed(&shown(&path, ""), &name, name.as_str(), command.as_str(), finder.program(&command), BOOT).changed_by(key.written()));
    }
    out
}

/// O que ficou combinado para quando ninguém estiver usando os arquivos.
fn replaced() -> Vec<Item> {
    let path = format!("{CONTROL}\\Session Manager");
    let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { return Vec::new() };
    let mut out = Vec::new();
    for (index, (from, to)) in crate::security::pending_renames().into_iter().enumerate() {
        let name = from.rsplit('\\').next().unwrap_or(&from).to_string();
        let missing = !is_network(&from) && !std::path::Path::new(&*crate::compat::native(&from)).exists();
        let item = Item::fixed(&shown(&path, ""), &format!("troca{index}"), name, from.as_str(), Found { file: from.clone(), missing }, NEXT);
        out.push(item.note(if to.is_empty() { "vai ser apagado".to_string() } else { format!("vai para {to}") }).changed_by(key.written()));
    }
    out
}

/// A tabela WPBT: o Windows grava o programa dela no disco e o roda a cada partida.
fn planted(finder: &Finder) -> Vec<Item> {
    let line = crate::hardware::planted();
    if line.value != "Sim" {
        return Vec::new();
    }
    let off = open("HKLM", &format!("{CONTROL}\\Session Manager"), KEY_WOW64_64KEY).and_then(|key| key.dword("DisableWpbtExecution")) == Some(1);
    // É com este nome que o Windows o deixa no disco.
    let file = format!("{}\\System32\\wpbbin.exe", finder.windows);
    let there = std::path::Path::new(&*crate::compat::native(&file)).is_file();
    let found = if there { Found { file: file.clone(), missing: false } } else { Found::default() };
    vec![Item::new("fixo||bios:WPBT|WPBT".to_string(), "WPBT", if there { file } else { String::new() }, found, BOOT).note(line.detail).ignored(off, "Desligado neste Windows")]
}

/// Uma ficha do catálogo do Winsock: o arquivo (260 letras), depois a descrição do protocolo, em
/// que o nome é o último campo e o comprimento da corrente vem depois do identificador.
fn carrier(bytes: &[u8]) -> Option<(String, String, u32)> {
    const PATH: usize = 260;
    /// Do começo da descrição (WSAPROTOCOL_INFOW): cinco números, o identificador e o do catálogo.
    const CHAIN: usize = 20 + 16 + 4;
    /// Mais a corrente (um número e sete lugares) e nove números.
    const NAME: usize = CHAIN + 32 + 9 * 4 + 8;
    let path = bytes.get(..PATH)?;
    let path = String::from_utf8_lossy(&path[..path.iter().position(|byte| *byte == 0)?]).into_owned();
    let chain = bytes.get(PATH + CHAIN..PATH + CHAIN + 4)?;
    let name: Vec<u16> = bytes.get(PATH + NAME..)?.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).take_while(|unit| *unit != 0).collect();
    Some((path, String::from_utf16_lossy(&name), u32::from_le_bytes(chain.try_into().ok()?)))
}

/// As duas listas, a de 64 bits e a de 32: cada programa carrega a sua.
const SIDES: [(&str, &str); 2] = [("Catalog_Entries64", ""), ("Catalog_Entries", " (32 bits)")];

fn sides() -> impl Iterator<Item = (&'static str, &'static str, bool)> {
    let wide = crate::compat::windows_64();
    // Num Windows de 32 bits só há a segunda, e ela é a de todos.
    SIDES.into_iter().filter(move |(list, _)| wide || *list == "Catalog_Entries").map(move |(list, mark)| (list, if wide { mark } else { "" }, wide && !mark.is_empty()))
}

fn carriers(finder: &Finder) -> Vec<Item> {
    const WHEN: &str = "Em cada programa que usa a rede";
    let base = format!("{SERVICES}\\WinSock2\\Parameters");
    let mut out: Vec<Item> = Vec::new();
    for (list, mark, narrow) in sides() {
        let list = format!("{base}\\Protocol_Catalog9\\{list}");
        for id in open("HKLM", &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{list}\\{id}");
            let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
            let Some((library, name, chain)) = key.value("PackedCatalogItem").and_then(|(_, bytes)| carrier(&bytes)) else { continue };
            let name = crate::facts::indirect(&name);
            let item = Item::fixed(&shown(&path, ""), &id, format!("{name}{mark}"), library.as_str(), finder.library(&library, narrow), WHEN);
            // Corrente de um é quem fala com o Windows; o resto se põe no caminho.
            out.push(item.note(if chain == 1 { "" } else { "no meio do caminho: o tráfego dos outros passa por ele" }).changed(key.written()));
        }
    }
    if let Some(key) = open("HKLM", &base, KEY_WOW64_64KEY) {
        let library = key.text("AutodialDLL");
        if !library.is_empty() {
            out.push(Item::fixed(&shown(&base, ""), "AutodialDLL", "AutodialDLL", library.as_str(), finder.library(&library, false), WHEN).changed_by(key.written()));
        }
    }
    out
}

fn resolvers(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for (list, mark, narrow) in sides() {
        let list = format!("{SERVICES}\\WinSock2\\Parameters\\NameSpace_Catalog5\\{list}");
        for id in open("HKLM", &list, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{list}\\{id}");
            let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
            let library = key.text("LibraryPath");
            if library.is_empty() {
                continue;
            }
            let name = Some(crate::facts::indirect(&key.text("DisplayString"))).filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone());
            let item = Item::fixed(&shown(&path, ""), &id, format!("{name}{mark}"), library.as_str(), finder.library(&library, narrow), "Ao procurar um nome na rede");
            out.push(item.changed(key.written()).ignored(key.dword("Enabled") == Some(0), "Desativado"));
        }
    }
    out
}

// --- Variáveis que carregam código ---------------------------------------------------------

/// As variáveis de ambiente que fazem um programa carregar mais do que o dele: o nome, em que
/// programas, e se o valor é uma classe COM, um arquivo ou uma linha de opções.
const VARIABLES: [(&str, &str, Kind); 13] = [
    ("COR_PROFILER", "Em cada programa em .NET Framework", Kind::Class),
    ("COR_PROFILER_PATH", "Em cada programa em .NET Framework", Kind::File),
    ("COR_PROFILER_PATH_64", "Em cada programa em .NET Framework", Kind::File),
    ("COR_PROFILER_PATH_32", "Em cada programa em .NET Framework", Kind::File),
    ("CORECLR_PROFILER", "Em cada programa em .NET", Kind::Class),
    ("CORECLR_PROFILER_PATH", "Em cada programa em .NET", Kind::File),
    ("CORECLR_PROFILER_PATH_64", "Em cada programa em .NET", Kind::File),
    ("CORECLR_PROFILER_PATH_32", "Em cada programa em .NET", Kind::File),
    ("DOTNET_STARTUP_HOOKS", "Em cada programa em .NET", Kind::File),
    ("JAVA_TOOL_OPTIONS", "Em cada programa em Java", Kind::Options),
    ("_JAVA_OPTIONS", "Em cada programa em Java", Kind::Options),
    ("NODE_OPTIONS", "Em cada programa em Node.js", Kind::Options),
    ("PYTHONSTARTUP", "Em cada janela do Python", Kind::File),
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Class,
    File,
    Options,
}

pub(super) fn variables(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for (label, path) in [("HKLM", format!("{CONTROL}\\Session Manager\\Environment")), ("HKCU", "Environment".to_string())] {
        let Some(key) = open(label, &path, KEY_WOW64_64KEY) else { continue };
        for (name, when, kind) in VARIABLES {
            let value = key.text(name);
            if value.trim().is_empty() {
                continue;
            }
            let (command, found) = match kind {
                Kind::Class => {
                    let server = [KEY_WOW64_64KEY, KEY_WOW64_32KEY].into_iter().map(|view| super::class(&value, view).server).find(|server| !server.is_empty()).unwrap_or_default();
                    (value.clone(), if server.is_empty() { Found::default() } else { finder.library(&server, false) })
                }
                // Os ganchos podem ser vários, separados como no PATH.
                Kind::File => (value.clone(), finder.library(value.split(';').next().unwrap_or(""), false)),
                Kind::Options => (value.clone(), Found::default()),
            };
            // O perfilador do .NET só entra com a outra variável ligada.
            let switch = match name.split_once('_') {
                Some(("COR", _)) => "COR_ENABLE_PROFILING",
                Some(("CORECLR", _)) => "CORECLR_ENABLE_PROFILING",
                _ => "",
            };
            let off = !switch.is_empty() && key.text(switch).trim() != "1";
            let item = Item::fixed(&person::shown(label, &path), name, name, command, found, when).changed_by(key.written()).ignored(off, "Perfilador desligado");
            out.push(Item { weighs: None, ..super::own(item, label) });
        }
    }
    out
}

/// Uma lista de textos de um valor, ou nada.
pub(super) fn texts(label: &str, path: &str, name: &str) -> Vec<String> {
    let value = open(label, path, KEY_WOW64_64KEY).and_then(|key| key.value(name));
    value.map_or(Vec::new(), |(kind, bytes)| reg_list(kind, &bytes)).into_iter().filter(|text| !text.trim().is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ficha_do_winsock() {
        let mut bytes = vec![0u8; 260 + 628];
        bytes[..11].copy_from_slice(b"C:\\a\\b.dll\0");
        bytes[260 + 40] = 2;
        let name: Vec<u8> = "Rede X".encode_utf16().flat_map(u16::to_le_bytes).collect();
        bytes[260 + 116..260 + 116 + name.len()].copy_from_slice(&name);
        assert_eq!(carrier(&bytes), Some(("C:\\a\\b.dll".to_string(), "Rede X".to_string(), 2)));
        // A conta dos lugares é a da estrutura que o Windows declara.
        assert_eq!(size_of::<windows::Win32::Networking::WinSock::WSAPROTOCOL_INFOW>(), 116 + 512);
        assert_eq!(std::mem::offset_of!(windows::Win32::Networking::WinSock::WSAPROTOCOL_INFOW, szProtocol), 116);
        assert_eq!(std::mem::offset_of!(windows::Win32::Networking::WinSock::WSAPROTOCOL_INFOW, ProtocolChain), 40);
        assert_eq!(carrier(&bytes[..200]), None);
    }
}
