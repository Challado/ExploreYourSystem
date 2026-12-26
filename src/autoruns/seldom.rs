//! Os lugares em que quase ninguém olha: cada um é uma linha da tabela, com o jeito como guarda
//! o que carrega. Os que não cabem num jeito comum vêm depois.

use std::collections::HashMap;
use std::path::Path;

use windows::Win32::System::Registry::{KEY_WOW64_64KEY, REG_SAM_FLAGS};

use super::early::texts;
use super::points::{BOOT, CONTROL, CURRENT, NT, SERVICES, VIEWS, bits, shown};
use super::{Finder, Found, Item, LOGON, ONCE, add_group, class, class_item, file_date, is_network, open, own, person, reg_text};
use crate::sections::Data;

/// Como um lugar guarda o que carrega.
#[derive(Clone, Copy)]
enum Shape {
    /// Cada valor da chave é um arquivo.
    Values,
    /// Cada valor da chave é uma linha de comando.
    Commands,
    /// O nome de cada valor é o arquivo.
    Names,
    /// O nome de cada valor é a classe.
    Classes,
    /// Cada subchave tem o arquivo num destes valores (o segundo texto: o nome, se houver).
    Below(&'static [&'static str], &'static str),
    /// Cada subchave tem a linha de comando num destes valores.
    BelowCommand(&'static [&'static str], &'static str),
    /// O nome de cada subchave é a classe, ou o valor padrão dela é.
    BelowClass,
}

struct Place {
    category: &'static [&'static str],
    title: &'static str,
    /// Também o de quem usa o computador.
    own: bool,
    /// Também o registro dos programas de 32 bits.
    narrow: bool,
    path: &'static str,
    shape: Shape,
    when: &'static str,
}

const SYSTEM: &[&str] = &["Sistema"];
const EXPLORER: &[&str] = &["Explorer"];
const MEDIA: &[&str] = &["Multimídia"];

const fn place(category: &'static [&'static str], title: &'static str, (own, narrow): (bool, bool), path: &'static str, shape: Shape, when: &'static str) -> Place {
    Place { category, title, own, narrow, path, shape, when }
}

const PLACES: [Place; 29] = [
    place(SYSTEM, "Bibliotecas que o Windows deixa prontas para todos (KnownDLLs)", (false, false), r"SYSTEM\CurrentControlSet\Control\Session Manager\KnownDLLs", Shape::Values, BOOT),
    place(SYSTEM, "Drivers de fonte", (false, false), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Font Drivers", Shape::Values, BOOT),
    place(SYSTEM, "Relatório de erros — quem ajuda quando um programa trava", (true, true), r"SOFTWARE\Microsoft\Windows\Windows Error Reporting\RuntimeExceptionHelperModules", Shape::Names, "Quando um programa trava"),
    place(SYSTEM, "Telemetria de compatibilidade", (false, false), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\TelemetryController", Shape::BelowCommand(&["Command"], ""), "Com a tarefa de compatibilidade do Windows"),
    place(SYSTEM, "Rede — métodos de entrada (EAP)", (false, false), r"SYSTEM\CurrentControlSet\Services\RasMan\PPP\EAP", Shape::Below(&["Path"], "FriendlyName"), "Ao entrar numa rede com senha"),
    place(SYSTEM, "Criptografia — provedores antigos (CryptoAPI)", (false, true), r"SOFTWARE\Microsoft\Cryptography\Defaults\Provider", Shape::Below(&["Image Path"], ""), "Em cada programa que usa criptografia"),
    place(SYSTEM, "Criptografia — quem diz se uma assinatura vale", (false, true), r"SOFTWARE\Microsoft\Cryptography\Providers\Trust\FinalPolicy", Shape::Below(&["$DLL"], ""), "Ao conferir uma assinatura"),
    place(SYSTEM, "Criptografia — quem lê a assinatura de cada tipo de arquivo", (false, true), r"SOFTWARE\Microsoft\Cryptography\OID\EncodingType 0\CryptSIPDllVerifyIndirectData", Shape::Below(&["Dll"], ""), "Ao conferir uma assinatura"),
    place(SYSTEM, "Serviços de texto e teclados", (false, true), r"SOFTWARE\Microsoft\CTF\TIP", Shape::BelowClass, "Ao digitar com ele"),
    place(SYSTEM, "Métodos de entrada antigos (IME)", (false, false), r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts", Shape::Below(&["Ime File"], "Layout Text"), "Ao digitar com ele"),
    place(SYSTEM, "Acessibilidade — recursos que o Windows sabe abrir", (false, false), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Accessibility\ATs", Shape::BelowCommand(&["StartExe"], "ApplicationName"), "Ao ser ligado na acessibilidade"),
    place(SYSTEM, "Pesquisa do Windows — idiomas trocados", (false, false), r"SYSTEM\CurrentControlSet\Control\ContentIndex\Language", Shape::Below(&["StemmerDLLPathOverride", "WBDLLPathOverride"], ""), "Com a pesquisa do Windows"),
    place(SYSTEM, "Sessão remota — programas copiados para cada conta", (false, true), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Terminal Server\Install\Software\Microsoft\Windows\CurrentVersion\Run", Shape::Commands, LOGON),
    place(SYSTEM, "Sessão remota — programas copiados para cada conta, uma vez", (false, true), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Terminal Server\Install\Software\Microsoft\Windows\CurrentVersion\RunOnce", Shape::Commands, ONCE),
    place(SYSTEM, "Conexão remota — suplementos do programa de conexão", (true, true), r"SOFTWARE\Microsoft\Terminal Server Client\Default\AddIns", Shape::Below(&["Name"], ""), "Ao conectar a outro computador"),
    place(SYSTEM, "Aparelho portátil — ao conectar", (true, true), r"SOFTWARE\Microsoft\Windows CE Services\AutoStartOnConnect", Shape::Commands, "Ao conectar o aparelho"),
    place(SYSTEM, "Aparelho portátil — ao desconectar", (true, true), r"SOFTWARE\Microsoft\Windows CE Services\AutoStartOnDisconnect", Shape::Commands, "Ao desconectar o aparelho"),
    place(SYSTEM, "Logon do Windows — outros shells", (false, false), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\AlternateShells\AvailableShells", Shape::Commands, LOGON),
    place(EXPLORER, "Painel de controle — itens de programas", (true, true), r"SOFTWARE\Microsoft\Windows\CurrentVersion\Control Panel\Cpls", Shape::Values, "Ao abrir o Painel de Controle"),
    place(EXPLORER, "Limpeza de disco", (false, false), r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches", Shape::BelowClass, "Ao limpar um disco"),
    place(EXPLORER, "Ferramentas das propriedades de um disco", (false, false), r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer", Shape::BelowCommand(&[""], ""), "Ao abrir a ferramenta"),
    place(EXPLORER, "Visualização de arquivos", (true, true), r"SOFTWARE\Microsoft\Windows\CurrentVersion\PreviewHandlers", Shape::Classes, "Ao mostrar um arquivo no painel do Explorer"),
    place(EXPLORER, "Reprodução automática — quem se oferece", (true, false), r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\AutoplayHandlers\Handlers", Shape::BelowCommand(&["InitCmdLine"], "Action"), "Ao colocar um disco ou pendrive"),
    place(MEDIA, "Codecs e drivers de som e de vídeo (Drivers32)", (false, true), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Drivers32", Shape::Values, "Ao abrir um vídeo ou som"),
    place(MEDIA, "Leitores de imagem", (false, true), r"SOFTWARE\Classes\CLSID\{7ED96837-96F0-4812-B211-F13C24117ED3}\Instance", Shape::BelowClass, "Ao abrir uma imagem"),
    place(MEDIA, "Gravadores de imagem", (false, true), r"SOFTWARE\Classes\CLSID\{AC757296-3522-4E11-9862-C17BE5A1767E}\Instance", Shape::BelowClass, "Ao gravar uma imagem"),
    place(MEDIA, "Conversores de imagem", (false, true), r"SOFTWARE\Classes\CLSID\{7835EAE8-BF14-49D1-93CE-533A407B2248}\Instance", Shape::BelowClass, "Ao abrir uma imagem"),
    place(MEDIA, "Efeitos de som", (false, false), r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects", Shape::BelowClass, "Com o serviço de som"),
    place(EXPLORER, "Pesquisas do Explorer", (false, false), r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\FindExtensions\Static", Shape::BelowClass, "Com o Explorer"),
];

pub(super) fn read(data: &mut Data, items: &mut Vec<(usize, Item)>, finder: &Finder) {
    for place in &PLACES {
        add_group(data, items, place.category, place.title, listed(place, finder));
    }
    let groups: [(&[&str], &str, fn(&Finder) -> Vec<Item>); 14] = [
        (SYSTEM, "Acessibilidade — recursos ligados", assisting),
        (SYSTEM, "Variáveis de ambiente que carregam código", super::early::variables),
        (SYSTEM, "Extensões do Windows de um arquivo só", single),
        (SYSTEM, "Contadores de desempenho", counters),
        (SYSTEM, "Rede — métodos de entrada de outras empresas (EAP)", methods),
        (SYSTEM, "Criptografia — provedores", providers),
        (SYSTEM, "Classes que uma conta trocou pelas do computador", replaced),
        (SYSTEM, "Compatibilidade — consertos instalados para programas", fixes),
        (SYSTEM, "Transferências que rodam um programa ao terminar (BITS)", transfers),
        (SYSTEM, "Tarefas agendadas que o Agendador não mostra", super::cached::hidden),
        (EXPLORER, "Propriedades de arquivos", properties),
        (EXPLORER, "Discos e pendrives — o que cada um manda abrir", drives),
        (EXPLORER, "Gadgets da área de trabalho", gadgets),
        (&["Office"], "Office — modelos e suplementos das pastas de inicialização", office),
    ];
    for (category, title, read) in groups {
        add_group(data, items, category, title, read(finder));
    }
}

/// O caminho completo como o Editor do Registro o escreve.
fn registry(label: &str, path: &str, node: &str) -> String {
    if label == "HKLM" { shown(path, node) } else { person::shown(label, path) }
}

fn listed(place: &Place, finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for label in ["HKLM", "HKCU"].into_iter().take(if place.own { 2 } else { 1 }) {
        for (view, node) in VIEWS.into_iter().take(if place.narrow && label == "HKLM" { 2 } else { 1 }) {
            let Some(key) = open(label, place.path, view) else { continue };
            let new = one_view(&key, label, place, view, node, finder);
            out.extend(new.into_iter().map(|item| if place.own { Item { weighs: None, ..own(item, label) } } else { item }));
        }
    }
    out
}

fn one_view(key: &crate::sections::Key, label: &str, place: &Place, view: REG_SAM_FLAGS, node: &str, finder: &Finder) -> Vec<Item> {
    let here = registry(label, place.path, node);
    let narrow = !node.is_empty();
    let mut out = Vec::new();
    match place.shape {
        Shape::Values | Shape::Commands => {
            for (name, kind, bytes) in key.values() {
                let command = reg_text(kind, &bytes);
                // Entre as bibliotecas há as pastas em que elas ficam.
                if name.is_empty() || !matches!(kind, 1 | 2) || command.trim().is_empty() || name.starts_with("DllDirectory") {
                    continue;
                }
                let found = if matches!(place.shape, Shape::Values) { finder.library(&command, narrow) } else { finder.program(&command) };
                out.push(bits(Item::fixed(&here, &format!("{node}{name}"), name.as_str(), command, found, place.when), node).changed_by(key.written()));
            }
        }
        Shape::Names => {
            for (file, ..) in key.values().into_iter().filter(|(name, ..)| !name.is_empty()) {
                let name = file.rsplit('\\').next().unwrap_or(&file).to_string();
                out.push(bits(Item::fixed(&here, &format!("{node}{file}"), name, file.as_str(), finder.library(&file, narrow), place.when), node).changed_by(key.written()));
            }
        }
        Shape::Classes => {
            for (id, kind, bytes) in key.values().into_iter().filter(|(name, ..)| name.starts_with('{')) {
                out.push(bits(class_item(format!("fixo||{here}|{id}"), &reg_text(kind, &bytes), &id, view, finder, place.when), node).changed_by(key.written()));
            }
        }
        Shape::Below(values, title) | Shape::BelowCommand(values, title) => {
            for id in key.subkeys() {
                let path = format!("{}\\{id}", place.path);
                let Some(one) = open(label, &path, view) else { continue };
                for value in values {
                    let command = one.text(value);
                    if command.trim().is_empty() {
                        continue;
                    }
                    let name = Some(title).filter(|title| !title.is_empty()).map(|title| crate::facts::indirect(&one.text(title))).filter(|name| !name.is_empty() && !name.starts_with('@')).unwrap_or_else(|| id.clone());
                    let found = if matches!(place.shape, Shape::Below(..)) { finder.library(&command, narrow) } else { finder.program(&command) };
                    let item = bits(Item::fixed(&registry(label, &path, node), &format!("{id}{value}"), name.as_str(), command, found, place.when), node).changed(one.written());
                    out.push(if name == id { item } else { item.note(id.as_str()) });
                }
            }
        }
        Shape::BelowClass => {
            for id in key.subkeys() {
                let path = format!("{}\\{id}", place.path);
                let Some(one) = open(label, &path, view) else { continue };
                let (first, friendly) = (one.text(""), one.text("FriendlyName"));
                let class = if id.starts_with('{') { id.as_str() } else { first.trim() };
                if !class.starts_with('{') {
                    continue;
                }
                let name = [friendly.as_str(), if first.starts_with(['{', '@']) { "" } else { first.as_str() }, if id.starts_with('{') { "" } else { id.as_str() }].into_iter().find(|name| !name.is_empty()).unwrap_or("");
                out.push(bits(class_item(format!("fixo||{}|{id}", registry(label, &path, node)), name, class, view, finder, place.when), node).changed(one.written()));
            }
        }
    }
    out
}

// --- Os de um valor só ---------------------------------------------------------------------

/// Lugares com um arquivo só: a chave, o valor, se vale para os dois registros e quando é usado.
const SINGLE: [(&str, &str, bool, bool, &str); 11] = [
    (r"SOFTWARE\Microsoft\.NETFramework", "DbgManagedDebugger", true, true, "Quando um programa em .NET trava"),
    (r"SOFTWARE\Microsoft\Windows\Windows Error Reporting\Hangs", "Debugger", false, true, "Quando um programa para de responder"),
    (r"SOFTWARE\Microsoft\Windows\Windows Error Reporting", "ReflectDebugger", false, true, "Quando um programa trava"),
    (r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon", "mpnotify", false, true, LOGON),
    (r"SYSTEM\CurrentControlSet\Control\Session Manager", "BootShell", false, true, BOOT),
    (r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Windows", "IconServiceLib", false, false, LOGON),
    (r"SOFTWARE\Microsoft\Office test\Special\Perf", "", true, false, "Em cada programa do Office"),
    (r"SYSTEM\CurrentControlSet\Services\DNS\Parameters", "ServerLevelPluginDll", false, false, "Com o servidor de DNS"),
    (r"SYSTEM\CurrentControlSet\Services\NTDS", "DirectoryServiceExtPt", false, false, "Com o controlador de domínio"),
    (r"SOFTWARE\Microsoft\ServerManager", "CEIPLibrary", false, false, "Com o gerenciador do servidor"),
    (r"SYSTEM\CurrentControlSet\Services\WebClient\Parameters", "SessionDll", false, false, "Com as pastas da Web"),
];

fn single(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for (path, value, narrow, program, when) in SINGLE {
        for label in ["HKLM", "HKCU"].into_iter().take(if value.is_empty() { 2 } else { 1 }) {
            for (view, node) in VIEWS.into_iter().take(if narrow && label == "HKLM" { 2 } else { 1 }) {
                let Some(key) = open(label, path, view) else { continue };
                let command = key.text(value);
                if command.trim().is_empty() {
                    continue;
                }
                let found = if program { finder.program(&command) } else { finder.library(&command, !node.is_empty()) };
                let name = if value.is_empty() { path.rsplit_once("Microsoft\\").map_or(path, |(_, name)| name) } else { value };
                out.push(bits(Item::fixed(&registry(label, path, node), value, name, command, found, when), node).changed_by(key.written()));
            }
        }
    }
    // As listas: a LSA e o servidor de DHCP.
    for (path, value, when) in [(format!("{CONTROL}\\LsaExtensionConfig\\LsaSrv"), "Extensions", BOOT), (format!("{SERVICES}\\DHCPServer\\Parameters"), "CalloutDlls", "Com o servidor de DHCP")] {
        for library in texts("HKLM", &path, value) {
            out.push(Item::fixed(&shown(&path, ""), &format!("{value}{library}"), library.as_str(), library.as_str(), finder.library(&library, false), when).note(value));
        }
    }
    out
}

/// O que a pessoa deixou ligado na acessibilidade: o Windows abre no logon.
fn assisting(finder: &Finder) -> Vec<Item> {
    let path = format!("{NT}\\Accessibility");
    let mut out = Vec::new();
    for label in ["HKCU", "HKLM"] {
        let Some(key) = open(label, &path, KEY_WOW64_64KEY) else { continue };
        for name in key.text("Configuration").split(',').map(str::trim).filter(|name| !name.is_empty()) {
            let known = open("HKLM", &format!("{path}\\ATs\\{name}"), KEY_WOW64_64KEY);
            let read = |value: &str| known.as_ref().map_or(String::new(), |key| key.text(value));
            let (command, title) = (format!("{} {}", read("StartExe"), read("StartParams")), crate::facts::indirect(&read("ApplicationName")));
            let title = if title.is_empty() || title.starts_with('@') { name.to_string() } else { title };
            let item = Item::fixed(&registry(label, &path, ""), name, title, command.trim(), finder.program(&command), LOGON);
            out.push(own(item.note(name).changed_by(key.written()), label));
        }
    }
    out
}

/// A biblioteca que cada serviço oferece a quem lê contadores de desempenho.
fn counters(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for service in open("HKLM", SERVICES, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        let path = format!("{SERVICES}\\{service}\\Performance");
        let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
        let library = key.text("Library");
        if library.is_empty() {
            continue;
        }
        let item = Item::fixed(&shown(&path, ""), &service, service.as_str(), library.as_str(), finder.library(&library, false), "Ao ler os contadores de desempenho");
        out.push(item.changed(key.written()).ignored(key.dword("Disable Performance Counters") == Some(1), "Desativado"));
    }
    out
}

/// Um autor por subchave e, dentro dela, um método por número.
fn methods(finder: &Finder) -> Vec<Item> {
    let base = format!("{SERVICES}\\EapHost\\Methods");
    let mut out = Vec::new();
    for author in open("HKLM", &base, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        for method in open("HKLM", &format!("{base}\\{author}"), KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{base}\\{author}\\{method}");
            let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
            let library = key.text("PeerDllPath");
            if !library.is_empty() {
                let title = Some(crate::facts::indirect(&key.text("PeerFriendlyName"))).filter(|title| !title.is_empty() && !title.starts_with('@')).unwrap_or_else(|| format!("EAP {method}"));
                out.push(Item::fixed(&shown(&path, ""), &method, title, library.as_str(), finder.library(&library, false), "Ao entrar numa rede com senha").note(format!("EAP {method}")).changed(key.written()));
            }
        }
    }
    out
}

/// Os provedores da criptografia de agora (CNG): a parte dos programas e a do núcleo.
fn providers(finder: &Finder) -> Vec<Item> {
    let base = format!("{CONTROL}\\Cryptography\\Providers");
    let mut out = Vec::new();
    for name in open("HKLM", &base, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        for (side, note) in [("UM", ""), ("KM", "no núcleo do Windows")] {
            let path = format!("{base}\\{name}\\{side}");
            let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
            let library = key.text("Image");
            if !library.is_empty() {
                let found = if side == "UM" { finder.library(&library, false) } else { finder.look(&format!("{}\\System32\\drivers\\{library}", finder.windows), "sys", false) };
                out.push(Item::fixed(&shown(&path, ""), &name, name.as_str(), library.as_str(), found, "Em cada programa que usa criptografia").note(note).changed(key.written()));
            }
        }
    }
    out
}

/// Uma classe COM registrada só para uma conta vale no lugar da do computador, em todo programa
/// dela. Muito programa honesto faz isso; quem quer se esconder, também.
fn replaced(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for (view, node) in VIEWS {
        // O registro das classes de cada conta também tem os dois lados.
        let base = if node.is_empty() { "Software\\Classes\\CLSID".to_string() } else { "Software\\Classes\\WOW6432Node\\CLSID".to_string() };
        if !node.is_empty() && !crate::compat::windows_64() {
            continue;
        }
        for id in open("HKCU", &base, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default().into_iter().filter(|id| id.starts_with('{')) {
            let mine = |kind: &str| open("HKCU", &format!("{base}\\{id}\\{kind}"), KEY_WOW64_64KEY);
            let other = mine("TreatAs").map(|key| key.text("")).filter(|other| other.starts_with('{'));
            let Some((kind, key)) = ["InprocServer32", "LocalServer32"].into_iter().find_map(|kind| Some((kind, mine(kind)?))).or_else(|| other.is_some().then(|| Some(("TreatAs", mine("TreatAs")?))).flatten()) else { continue };
            let theirs = super::text_of("HKLM", &format!("Software\\Classes\\CLSID\\{id}\\{kind}"), view, "");
            let own_server = key.text("");
            if other.is_none() && (theirs.is_empty() || own_server.is_empty() || person::expand(&theirs).eq_ignore_ascii_case(&person::expand(&own_server))) {
                continue;
            }
            let title = Some(class(&id, view).title).filter(|title| !title.is_empty()).unwrap_or_else(|| id.clone());
            let found = match &other {
                Some(other) => finder.library(&class(other, view).server, !node.is_empty()),
                None if kind == "LocalServer32" => finder.program(&own_server),
                None => finder.library(&own_server, !node.is_empty()),
            };
            let item = Item::fixed(&person::shown("HKCU", &format!("{base}\\{id}")), &id, title, own_server, found, "Em cada programa que pede esta classe").note(id.as_str());
            let item = item.note(if theirs.is_empty() { String::new() } else { format!("no lugar de {theirs}") }).changed(key.written());
            out.push(Item { weighs: None, ..own(bits(item, node), "HKCU") });
        }
    }
    out
}

/// Os pacotes de consertos (.sdb) que alguém instalou, e em que programas entram.
fn fixes(finder: &Finder) -> Vec<Item> {
    let flags = format!("{NT}\\AppCompatFlags");
    let mut programs: HashMap<String, Vec<String>> = HashMap::new();
    for program in open("HKLM", &format!("{flags}\\Custom"), KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        // O nome do valor é o do pacote: "{…}.sdb".
        for (name, ..) in open("HKLM", &format!("{flags}\\Custom\\{program}"), KEY_WOW64_64KEY).map(|key| key.values()).unwrap_or_default() {
            programs.entry(name.to_lowercase().trim_end_matches(".sdb").to_string()).or_default().push(program.clone());
        }
    }
    let mut out = Vec::new();
    for id in open("HKLM", &format!("{flags}\\InstalledSDB"), KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        let path = format!("{flags}\\InstalledSDB\\{id}");
        let Some(key) = open("HKLM", &path, KEY_WOW64_64KEY) else { continue };
        let (file, title) = (key.text("DatabasePath"), key.text("DatabaseDescription"));
        let mut for_whom = programs.remove(&id.to_lowercase()).unwrap_or_default();
        for_whom.sort_unstable();
        let item = Item::fixed(&shown(&path, ""), &id, if title.is_empty() { id.clone() } else { title }, file.as_str(), finder.look(&file, "sdb", false), "Dentro do programa");
        out.push(item.note(if for_whom.is_empty() { String::new() } else { format!("entra em {}", for_whom.join(", ")) }).changed(key.written()));
    }
    out
}

/// As transferências em segundo plano que chamam um programa ao terminar.
fn transfers(finder: &Finder) -> Vec<Item> {
    let mut out = Vec::new();
    for job in crate::network::jobs() {
        let command = match (job.program.as_str(), job.arguments.as_str()) {
            ("", _) => continue,
            // Os argumentos já começam pelo próprio programa.
            (program, "") => program.to_string(),
            (_, arguments) => arguments.to_string(),
        };
        let mut item = Item::new(format!("fixo||bits:{}|{}", job.owner, job.name), job.name.clone(), command, finder.program(&format!("\"{}\"", job.program.trim_matches('"'))), "Ao terminar a transferência");
        (item.account, item.state) = (job.owner, job.state.to_string());
        out.push(item);
    }
    out
}

/// Quem lê os detalhes de cada tipo de arquivo; uma linha por classe, com os tipos dela.
fn properties(finder: &Finder) -> Vec<Item> {
    let list = format!("{CURRENT}\\PropertySystem\\PropertyHandlers");
    let mut out: Vec<(String, Item, Vec<String>)> = Vec::new();
    for (view, node) in VIEWS {
        for extension in open("HKLM", &list, view).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{list}\\{extension}");
            let Some(key) = open("HKLM", &path, view) else { continue };
            let id = key.text("");
            if !id.starts_with('{') {
                continue;
            }
            let known = format!("{node}{}", id.to_lowercase());
            match out.iter_mut().find(|(other, ..)| *other == known) {
                Some((_, _, extensions)) => extensions.push(extension),
                None => out.push((known, bits(class_item(format!("fixo||{}|{id}", shown(&path, node)), "", &id, view, finder, "Ao mostrar os detalhes de um arquivo"), node).changed(key.written()), vec![extension])),
            }
        }
    }
    out.into_iter().map(|(_, item, extensions)| item.note(some(&extensions))).collect()
}

/// Os primeiros de uma lista e quantos faltam.
fn some(list: &[String]) -> String {
    const SHOWN: usize = 12;
    let first = list.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
    if list.len() > SHOWN { format!("{first} e mais {}", list.len() - SHOWN) } else { first }
}

// --- Discos e pendrives ---------------------------------------------------------------------

/// O que um `autorun.inf` manda abrir: "open", "shellexecute" e os comandos do menu.
fn orders(text: &str) -> Vec<(String, String)> {
    let (mut inside, mut out) = (false, Vec::new());
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line.to_lowercase().starts_with("[autorun");
        } else if let Some((name, value)) = line.split_once('=').filter(|_| inside) {
            let name = name.trim().to_lowercase();
            if (name == "open" || name == "shellexecute" || name.starts_with("shell\\") && name.ends_with("\\command")) && !value.trim().is_empty() {
                out.push((name, value.trim().to_string()));
            }
        }
    }
    out
}

/// As unidades com o disco acordado; as de um disco parado ficam de fora.
fn awake() -> Vec<char> {
    let disks = crate::sensors::disks_present().into_iter().filter(|(_, path, letters)| !letters.is_empty() && crate::sensors::Disk::open(path.clone()).is_some_and(|mut disk| disk.awake(false).is_some()));
    disks.flat_map(|(.., letters)| letters).filter_map(|letter| letter.chars().next()).collect()
}

fn drives(finder: &Finder) -> Vec<Item> {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
    let mut out = Vec::new();
    let mask = unsafe {
        // Sem "insira um disco na unidade".
        let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, None);
        GetLogicalDrives()
    };
    let awake = awake();
    // A e B são de disquete: perguntar faz barulho.
    for letter in (2..26u8).filter(|at| mask & 1 << at != 0).map(|at| (b'A' + at) as char) {
        let root = format!("{letter}:\\");
        // Rede, não; e CD não tem pratos a acordar.
        if !awake.contains(&letter) && unsafe { GetDriveTypeW(windows::core::PCWSTR(crate::ui::wide(&root).as_ptr())) } != 5 {
            continue;
        }
        let file = format!("{root}autorun.inf");
        let Some(size) = std::fs::metadata(&file).ok().filter(|data| data.is_file()).map(|data| data.len()) else { continue };
        let text = if size < 1 << 20 { std::fs::read(&file).map(|bytes| super::decode(&bytes)).unwrap_or_default() } else { String::new() };
        for (order, command) in orders(&text) {
            let whole = if command.get(1..2) == Some(":") || command.starts_with(['"', '%']) { command.clone() } else { format!("{root}{}", command.trim_start_matches(['.', '\\'])) };
            let mut item = Item::new(format!("fixo||arquivo:{file}|{order}"), format!("{letter}: {order}"), command, finder.program(&whole), "Ao abrir o disco");
            item.changed = file_date(&file);
            out.push(item.note(file.as_str()));
        }
    }
    // O que o Explorer guardou de cada unidade que já viu.
    let base = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MountPoints2";
    for id in open("HKCU", base, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        let shell = format!("{base}\\{id}\\shell");
        for verb in open("HKCU", &shell, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
            let path = format!("{shell}\\{verb}\\command");
            let Some(key) = open("HKCU", &path, KEY_WOW64_64KEY) else { continue };
            let command = key.text("");
            // O disco pode não estar aqui agora: não se diz que o arquivo falta.
            if !command.is_empty() {
                let found = Found { missing: false, ..finder.program(&command) };
                let item = Item::fixed(&person::shown("HKCU", &path), &id, format!("{id} \\ {verb}"), command, found, "Ao abrir o disco").changed(key.written());
                out.push(Item { weighs: None, ..own(item, "HKCU") });
            }
        }
    }
    out
}

/// Os da barra lateral do Windows 7, que a Microsoft aposentou por serem inseguros.
fn gadgets(_: &Finder) -> Vec<Item> {
    let Some(file) = person::folder("Local AppData").map(|folder| format!("{}\\Microsoft\\Windows Sidebar\\Settings.ini", folder.display())) else { return Vec::new() };
    if is_network(&file) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read(&file).map(|bytes| super::decode(&bytes)) else { return Vec::new() };
    let mut out = Vec::new();
    for value in text.lines().filter_map(|line| line.trim().strip_prefix("PrivateSetting_GadgetName=")) {
        let folder = person::expand(&value.trim().trim_matches('"').replace("%5C", "\\").replace("%20", " "));
        let name = folder.trim_end_matches('\\').rsplit('\\').next().unwrap_or("").to_string();
        let mut item = Item::new(format!("fixo||arquivo:{file}|{folder}"), name, folder, Found::default(), LOGON);
        item.changed = file_date(&file);
        out.push(own(item, "HKCU"));
    }
    out
}

// --- Office ----------------------------------------------------------------------------------

/// O que o Word e o Excel abrem sozinhos por estar numa pasta deles.
fn office(_: &Finder) -> Vec<Item> {
    const OFFICE: &str = "Software\\Microsoft\\Office";
    let mut folders: Vec<(&str, String)> = Vec::new();
    if let Some(data) = person::folder("AppData") {
        let data = data.to_string_lossy().into_owned();
        folders.extend([("Com o Word", format!("{data}\\Microsoft\\Word\\STARTUP")), ("Com o Excel", format!("{data}\\Microsoft\\Excel\\XLSTART")), ("Com o PowerPoint", format!("{data}\\Microsoft\\AddIns"))]);
    }
    for version in open("HKCU", OFFICE, KEY_WOW64_64KEY).map(|key| key.subkeys()).unwrap_or_default() {
        // As pastas que a pessoa (ou outro programa) trocou.
        for (path, value, when) in [("Word\\Options", "STARTUP-PATH", "Com o Word"), ("Excel\\Options", "AltStartup", "Com o Excel")] {
            let folder = person::expand(&super::text_of("HKCU", &format!("{OFFICE}\\{version}\\{path}"), KEY_WOW64_64KEY, value));
            if !folder.is_empty() {
                folders.push((when, folder));
            }
        }
    }
    for (view, _) in VIEWS {
        for version in open("HKLM", OFFICE, view).map(|key| key.subkeys()).unwrap_or_default() {
            for (program, inside, when) in [("Word", "STARTUP", "Com o Word"), ("Excel", "XLSTART", "Com o Excel")] {
                let root = super::text_of("HKLM", &format!("{OFFICE}\\{version}\\{program}\\InstallRoot"), view, "Path");
                if !root.is_empty() {
                    folders.push((when, format!("{}\\{inside}", root.trim_end_matches('\\'))));
                }
            }
        }
    }
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for (when, folder) in folders {
        if is_network(&folder) || seen.contains(&folder.to_lowercase()) {
            continue;
        }
        seen.push(folder.to_lowercase());
        for entry in std::fs::read_dir(Path::new(&*crate::compat::native(&folder))).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // "~$" é a marca de um documento aberto.
            if name.starts_with("~$") || name.eq_ignore_ascii_case("desktop.ini") || entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let file = format!("{}\\{name}", folder.trim_end_matches('\\'));
            let mut item = Item::new(format!("fixo||arquivo:{file}|office"), name, file.as_str(), Found { file: file.clone(), missing: false }, when);
            item.changed = file_date(&file);
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_um_disco_manda_abrir() {
        let text = "[AutoRun]\r\nicon=a.ico\r\nOpen = inicio.exe /s\r\nshell\\ver\\command=ver.exe\r\nshell\\ver=Ver\r\n[Content]\r\nopen=nada.exe";
        assert_eq!(orders(text), [("open".to_string(), "inicio.exe /s".to_string()), ("shell\\ver\\command".to_string(), "ver.exe".to_string())]);
        assert!(orders("").is_empty() && orders("open=x.exe").is_empty());
    }

    #[test]
    fn lista_comprida() {
        let list: Vec<String> = (0..14).map(|n| format!(".{n}")).collect();
        assert!(some(&list).ends_with(".11 e mais 2") && some(&list[..2]) == ".0, .1" && some(&[]).is_empty());
    }

    #[test]
    fn nenhum_lugar_repetido() {
        for (at, place) in PLACES.iter().enumerate() {
            assert!(PLACES[..at].iter().all(|other| other.title != place.title && other.path != place.path), "{}", place.title);
        }
    }

    /// Todos os lugares respondem, mesmo num Windows sem quase nada, e nada fica sem nome.
    #[test]
    fn todos_os_lugares() {
        let finder = Finder::new();
        let (mut data, mut items) = (Data::default(), Vec::new());
        read(&mut data, &mut items, &finder);
        assert!(items.iter().all(|(_, item)| !item.name.trim().is_empty() && !item.when.is_empty() && !item.key.is_empty()));
        println!("{:?}", data.groups);
    }
}
