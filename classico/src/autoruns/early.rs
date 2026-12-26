//! O que o Windows abre antes de qualquer programa (serviços, drivers e subsistemas, o Winsock) e o
//! que fica à espera de uma ocasião: codecs, provedores, itens do Painel de Controle, consertos.
//! Quase tudo é uma chave do registro com uma de poucas formas; cada lugar é uma linha de `PLACES`.

use super::*;

const SERVICES: &str = "System\\CurrentControlSet\\Services";

pub(super) fn read(list: &mut List) {
    for (category, title, path, shape) in PLACES {
        list.add(category, title, listed(path, shape));
    }
    let nt = windows().nt;
    if nt {
        list.add("Sistema", "Subsistemas do Windows", subsystems());
        list.add("Sistema", "Arquivos a trocar ou apagar na próxima partida", replaced());
        list.add("Sistema", "Variáveis de ambiente que carregam código", variables());
        list.add("Sistema", "Classes que uma conta trocou pelas do computador", own_classes());
        list.add("Sistema", "Compatibilidade — consertos instalados para programas", fixes());
        list.add("Sistema", "Transferências que rodam um programa ao terminar (BITS)", transfers());
    } else {
        // No 95, 98 e Me os codecs estão num arquivo, como no Windows 3.1.
        let text = read_text(&format!("{}\\system.ini", sys::windows_folder()));
        let codecs = ini_values(&text, "drivers32").into_iter().filter(|(_, file)| !file.is_empty());
        list.add("Multimídia", CODECS, codecs.map(|(name, file)| Entry::dll(name, &file)).collect());
    }
    list.add("Sistema", "Contadores de desempenho", counters());
    list.add("Sistema", "Rede — por onde passa o tráfego dos programas (Winsock)", carriers());
    list.add("Sistema", "Rede — quem responde pelos nomes (Winsock)", resolvers());
    list.add("Explorer", "Discos e pendrives — o que cada um manda abrir", drives());
    list.add("Office", "Office — modelos e suplementos das pastas de inicialização", office());
}

/// Os serviços e os drivers que o Windows inicia sozinho. A ficha completa está nas páginas deles.
pub(super) fn started(list: &mut List) {
    if !windows().nt {
        let root = format!("{SERVICES}\\VxD");
        let made = keys(HKLM, &root).into_iter().filter_map(|name| {
            let file = text(HKLM, &format!("{root}\\{name}"), "StaticVxD");
            // Com asterisco, está dentro do próprio VMM32.
            let path = if file.starts_with('*') { String::new() } else { search(&file) };
            (!file.is_empty()).then(|| Entry { path, command: file, name, place: format!("HKLM\\{root}"), ..Entry::default() })
        });
        return list.add(GROUP, TITLES[0], made.collect());
    }
    // Drivers que o carregador traz, os do começo e os automáticos; e os serviços automáticos.
    let mut found: [Vec<Entry>; 4] = Default::default();
    for name in keys(HKLM, SERVICES) {
        let place = format!("{SERVICES}\\{name}");
        let Some(key) = Key::open(HKLM, &place) else { continue };
        let (Some(kind), Some(start)) = (key.number("Type"), key.number("Start")) else { continue };
        let driver = kind & 0xB != 0;
        let group = match (driver, start) {
            (true, 0..=2) => start as usize,
            (false, 2) if kind & 0x30 != 0 => 3,
            _ => continue,
        };
        let get = |value: &str| key.text(value).unwrap_or_default().trim().to_string();
        let image = get("ImagePath");
        // Num processo dividido (svchost), quem faz o serviço é a biblioteca.
        let library = [key.inside("Parameters"), Key::open(HKLM, &place)].into_iter().flatten().find_map(|key| key.text("ServiceDll")).map_or(String::new(), |file| expand(&file));
        let path = if !library.is_empty() { library } else if driver { crate::services::driver_path(&image, &name) } else { search(&executable(&image)) };
        let shown = Some(get("DisplayName")).filter(|name| !name.is_empty() && !name.starts_with('@')).unwrap_or_else(|| name.clone());
        let command = if image.is_empty() { path.clone() } else { image };
        let account = if driver { String::new() } else { get("ObjectName") };
        let details = [name.clone(), account].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ");
        let entry = Entry { name: shown, command, path, details, place: format!("HKLM\\{place}"), target: Target::Service(name), ..Entry::default() };
        found[group].push(entry);
    }
    for (title, mut entries) in TITLES.into_iter().zip(found) {
        entries.sort_by_key(|entry| entry.name.to_lowercase());
        list.add(GROUP, title, entries);
    }
}

const GROUP: &str = "Serviços e drivers";
const TITLES: [&str; 4] = ["Drivers que carregam junto com o Windows", "Drivers do começo da partida", "Drivers automáticos", "Serviços automáticos"];
const CODECS: &str = "Codecs e drivers de som e de vídeo (Drivers32)";
/// A chave (`starter_key`) é a de um serviço ou driver?
pub fn is_started(key: &str) -> bool {
    TITLES.iter().any(|title| key.split('|').next() == Some(title.to_lowercase().as_str()))
}

// --- As chaves que só mudam de lugar -----------------------------------------------------------

#[derive(Clone, Copy)]
enum Shape {
    /// Cada valor da chave é um arquivo.
    Files,
    /// Cada valor da chave é uma linha de comando.
    Commands,
    /// Cada subchave tem o arquivo neste valor (o segundo texto: o do nome, se houver).
    Below(&'static str, &'static str),
    /// Cada subchave tem a linha de comando neste valor.
    BelowCommand(&'static str, &'static str),
    /// O nome de cada subchave é a classe, ou o valor padrão dela é.
    BelowClass,
}

const PLACES: [(&str, &str, &str, Shape); 24] = [
    ("Sistema", "Bibliotecas que o Windows deixa prontas para todos (KnownDLLs)", "System\\CurrentControlSet\\Control\\SessionManager\\KnownDLLs", Shape::Files),
    ("Sistema", "Bibliotecas que o Windows deixa prontas para todos (KnownDLLs)", "System\\CurrentControlSet\\Control\\Session Manager\\KnownDLLs", Shape::Files),
    ("Sistema", "Drivers de fonte", "Software\\Microsoft\\Windows NT\\CurrentVersion\\Font Drivers", Shape::Files),
    ("Sistema", "Provedores de impressão", "System\\CurrentControlSet\\Control\\Print\\Providers", Shape::Below("Name", "")),
    ("Sistema", "Rede — métodos de entrada (EAP)", "System\\CurrentControlSet\\Services\\RasMan\\PPP\\EAP", Shape::Below("Path", "FriendlyName")),
    ("Sistema", "Criptografia — provedores antigos (CryptoAPI)", "Software\\Microsoft\\Cryptography\\Defaults\\Provider", Shape::Below("Image Path", "")),
    ("Sistema", "Criptografia — quem diz se uma assinatura vale", "Software\\Microsoft\\Cryptography\\Providers\\Trust\\FinalPolicy", Shape::Below("$DLL", "")),
    ("Sistema", "Criptografia — quem lê a assinatura de cada tipo de arquivo", "Software\\Microsoft\\Cryptography\\OID\\EncodingType 0\\CryptSIPDllVerifyIndirectData", Shape::Below("Dll", "")),
    ("Sistema", "Serviços de texto e teclados", "Software\\Microsoft\\CTF\\TIP", Shape::BelowClass),
    ("Sistema", "Métodos de entrada antigos (IME)", "System\\CurrentControlSet\\Control\\Keyboard Layouts", Shape::Below("Ime File", "Layout Text")),
    ("Sistema", "Pesquisa do Windows — idiomas trocados", "System\\CurrentControlSet\\Control\\ContentIndex\\Language", Shape::Below("StemmerDLLPathOverride", "")),
    ("Sistema", "Sessão remota — programas copiados para cada conta", "Software\\Microsoft\\Windows NT\\CurrentVersion\\Terminal Server\\Install\\Software\\Microsoft\\Windows\\CurrentVersion\\Run", Shape::Commands),
    ("Sistema", "Conexão remota — suplementos do programa de conexão", "Software\\Microsoft\\Terminal Server Client\\Default\\AddIns", Shape::Below("Name", "")),
    ("Sistema", "Aparelho portátil — ao conectar", "Software\\Microsoft\\Windows CE Services\\AutoStartOnConnect", Shape::Commands),
    ("Sistema", "Aparelho portátil — ao desconectar", "Software\\Microsoft\\Windows CE Services\\AutoStartOnDisconnect", Shape::Commands),
    ("Explorer", "Painel de controle — itens de programas", "Software\\Microsoft\\Windows\\CurrentVersion\\Control Panel\\Cpls", Shape::Files),
    ("Explorer", "Limpeza de disco", "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VolumeCaches", Shape::BelowClass),
    ("Explorer", "Ferramentas das propriedades de um disco", "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MyComputer", Shape::BelowCommand("", "")),
    ("Explorer", "Reprodução automática — quem se oferece", "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\AutoplayHandlers\\Handlers", Shape::BelowCommand("InitCmdLine", "Action")),
    ("Explorer", "Pesquisas do Explorer", "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FindExtensions\\Static", Shape::BelowClass),
    ("Internet Explorer", "Protocolos — quem atende cada um", "Software\\Classes\\PROTOCOLS\\Handler", Shape::Below("CLSID", "")),
    ("Internet Explorer", "Filtros do que chega da Internet", "Software\\Classes\\PROTOCOLS\\Filter", Shape::Below("CLSID", "")),
    ("Multimídia", CODECS, "Software\\Microsoft\\Windows NT\\CurrentVersion\\Drivers32", Shape::Files),
    ("Sistema", "Hora do Windows — de onde ela vem", "System\\CurrentControlSet\\Services\\W32Time\\TimeProviders", Shape::Below("DllName", "")),
];

fn listed(path: &str, shape: Shape) -> Vec<Entry> {
    let place = format!("HKLM\\{path}");
    let Some(key) = Key::open(HKLM, path) else { return Vec::new() };
    if matches!(shape, Shape::Files | Shape::Commands) {
        // Entre as bibliotecas há a pasta em que elas ficam.
        let values = key.values().into_iter().filter(|(name, value)| !name.is_empty() && !value.is_empty() && !name.eq_ignore_ascii_case("DllDirectory"));
        let one = |(name, value): (String, String)| Entry { place: place.clone(), ..if matches!(shape, Shape::Files) { Entry::dll(name, &value) } else { Entry::new(name, value) } };
        return values.map(one).collect();
    }
    let one = |id: String| {
        let one = key.inside(&id)?;
        let get = |value: &str| one.text(value).unwrap_or_default().trim().to_string();
        let place = format!("{place}\\{id}");
        let (value, title, library) = match shape {
            Shape::Below(value, title) => (value, title, true),
            Shape::BelowCommand(value, title) => (value, title, false),
            _ => {
                let class_id = if id.starts_with('{') { id.clone() } else { get("") };
                return class_id.starts_with('{').then(|| {
                    let found = class("", &class_id);
                    Entry { name: if id.starts_with('{') { found.name.clone() } else { id }, place, ..found }
                });
            }
        };
        let value = get(value);
        if value.is_empty() {
            return None;
        }
        let name = Some(title).filter(|title| !title.is_empty()).map(get).filter(|name| !name.is_empty() && !name.starts_with('@'));
        let details = if name.is_some() { id.clone() } else { String::new() };
        let made = if value.starts_with('{') { class("", &value) } else if library { Entry::dll("", &value) } else { Entry::new("", &value) };
        Some(Entry { name: name.unwrap_or(id), details, place, ..made })
    };
    key.keys().into_iter().filter_map(one).collect()
}

// --- Os que têm forma própria --------------------------------------------------------------------

/// Os programas que fazem o Windows funcionar: o que o gerenciador de sessão abre primeiro.
fn subsystems() -> Vec<Entry> {
    let path = format!("{CONTROL}\\Session Manager\\SubSystems");
    let values = Key::open(HKLM, &path).map(|key| key.values()).unwrap_or_default();
    // Os outros valores são listas de nomes, não comandos.
    values.into_iter().filter(|(_, command)| command.contains('\\')).map(|(name, command)| Entry { place: format!("HKLM\\{path}"), ..Entry::new(name, command) }).collect()
}

/// Os pares de `PendingFileRenameOperations`: o arquivo e para onde vai ("" = é apagado).
fn pairs(data: &[u8]) -> Vec<(String, String)> {
    let units: Vec<u16> = data.chunks_exact(2).map(|two| u16::from_le_bytes([two[0], two[1]])).collect();
    let texts: Vec<String> = units.split(|unit| *unit == 0).map(String::from_utf16_lossy).collect();
    let plain = |text: &str| text.trim_start_matches('!').trim_start_matches("\\??\\").to_string();
    texts.chunks_exact(2).take_while(|pair| !pair[0].is_empty()).map(|pair| (plain(&pair[0]), plain(&pair[1]))).collect()
}

fn replaced() -> Vec<Entry> {
    let path = format!("{CONTROL}\\Session Manager");
    let data = Key::open(HKLM, &path).and_then(|key| key.bytes("PendingFileRenameOperations")).map(|(_, data)| data).unwrap_or_default();
    let one = |(from, to): (String, String)| {
        let details = if to.is_empty() { tr("vai ser apagado") } else { fill("vai para {0}", &[&to]) };
        Entry { name: name_of(&from).to_string(), command: from.clone(), path: from, details, place: format!("HKLM\\{path}"), ..Entry::default() }
    };
    pairs(&data).into_iter().map(one).collect()
}

/// As variáveis de ambiente que fazem um programa carregar mais do que o dele.
fn variables() -> Vec<Entry> {
    const NAMES: [&str; 5] = ["COR_PROFILER", "COR_PROFILER_PATH", "JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "PYTHONSTARTUP"];
    let mut out = Vec::new();
    for (root, short, path) in [(HKLM, "HKLM", format!("{CONTROL}\\Session Manager\\Environment")), (HKCU, "HKCU", "Environment".to_string())] {
        for name in NAMES {
            let value = text(root, &path, name);
            if value.is_empty() {
                continue;
            }
            // O perfilador do .NET só entra com a outra variável ligada.
            let off = name.starts_with("COR_") && text(root, &path, "COR_ENABLE_PROFILING") != "1";
            let made = if value.starts_with('{') { class("", &value) } else { Entry { path: search(&executable(&value)), ..Entry::default() } };
            out.push(Entry { name: name.to_string(), command: value, details: if off { tr("Perfilador desligado") } else { String::new() }, odd: !off, place: format!("{short}\\{path}"), ..made });
        }
    }
    out
}

/// As classes que o registro da pessoa troca pelas do computador; do 2000 em diante.
fn own_classes() -> Vec<Entry> {
    let root = "Software\\Classes\\CLSID";
    let one = |id: String| {
        let path = format!("{root}\\{id}");
        let get = |root: H| ["InprocServer32", "LocalServer32"].iter().map(|name| text(root, &format!("{path}\\{name}"), "")).find(|file| !file.is_empty());
        let (mine, normal) = (get(HKCU)?, get(HKLM)?);
        let name = Some(text(HKLM, &path, "")).filter(|name| !name.is_empty()).unwrap_or(id);
        (!mine.eq_ignore_ascii_case(&normal)).then(|| Entry { odd: true, details: fill("no computador: {0}", &[&normal]), place: format!("HKCU\\{path}"), ..Entry::dll(name, &mine) })
    };
    keys(HKCU, root).into_iter().filter_map(one).collect()
}

/// Os bancos de consertos de compatibilidade que um programa instalou; do XP em diante.
fn fixes() -> Vec<Entry> {
    let root = format!("{NT}\\AppCompatFlags");
    let mut out = Vec::new();
    for id in keys(HKLM, &format!("{root}\\InstalledSDB")) {
        let path = format!("{root}\\InstalledSDB\\{id}");
        let (file, name) = (text(HKLM, &path, "DatabasePath"), text(HKLM, &path, "DatabaseDescription"));
        // Em que programas ele mexe: os que o citam em "Custom".
        let custom = format!("{root}\\Custom");
        let programs = keys(HKLM, &custom).into_iter().filter(|program| Key::open(HKLM, &format!("{custom}\\{program}")).is_some_and(|key| key.has(&format!("{id}.sdb")))).collect::<Vec<_>>().join(", ");
        out.push(Entry { name: if name.is_empty() { id } else { name }, command: file.clone(), path: file, details: programs, odd: true, place: format!("HKLM\\{path}"), ..Entry::default() });
    }
    out
}

fn transfers() -> Vec<Entry> {
    // Perguntar ligaria o serviço; com ele parado não há transferência nenhuma andando.
    if !crate::services::is_running("BITS") {
        return Vec::new();
    }
    let Some(library) = com::Library::open() else { return Vec::new() };
    com::jobs(&library).into_iter().filter(|(_, program, _)| !program.is_empty()).map(|(name, program, arguments)| Entry { path: search(&expand(&program)), odd: true, ..Entry::new(name, format!("\"{program}\" {arguments}").trim()) }).collect()
}

/// As bibliotecas que respondem pelos contadores de desempenho.
fn counters() -> Vec<Entry> {
    let one = |service: String| {
        let path = format!("{SERVICES}\\{service}\\Performance");
        let library = text(HKLM, &path, "Library");
        (!library.is_empty()).then(|| Entry { place: format!("HKLM\\{path}"), ..Entry::dll(service, &library) })
    };
    keys(HKLM, SERVICES).into_iter().filter_map(one).collect()
}

const WINSOCK: &str = "System\\CurrentControlSet\\Services\\WinSock2\\Parameters";

/// Uma ficha do catálogo: o arquivo (260 letras), depois a descrição do protocolo, com o
/// comprimento da corrente e, no fim, o nome — em UTF-16 no NT, na página de código no 95.
fn carrier(data: &[u8]) -> Option<(String, String, u32)> {
    const PATH: usize = 260;
    const CHAIN: usize = PATH + 20 + 16 + 4;
    const NAME: usize = CHAIN + 32 + 9 * 4 + 8;
    let (path, name) = (from_page(data.get(..PATH)?), data.get(NAME..)?);
    let name = if name.get(1) == Some(&0) {
        let units: Vec<u16> = name.chunks_exact(2).map(|two| u16::from_le_bytes([two[0], two[1]])).take_while(|unit| *unit != 0).collect();
        String::from_utf16_lossy(&units)
    } else {
        from_page(name)
    };
    (!path.is_empty()).then(|| (path, name, sys::u32_at(data, CHAIN)))
}

fn carriers() -> Vec<Entry> {
    let list = format!("{WINSOCK}\\Protocol_Catalog9\\Catalog_Entries");
    let one = |id: String| {
        let path = format!("{list}\\{id}");
        let (library, name, chain) = carrier(&Key::open(HKLM, &path)?.bytes("PackedCatalogItem")?.1)?;
        // Corrente de um é quem fala com o Windows; o resto se põe no caminho.
        let details = if chain == 1 { String::new() } else { tr("no meio do caminho: o tráfego dos outros passa por ele") };
        Some(Entry { details, odd: chain != 1, place: format!("HKLM\\{path}"), ..Entry::dll(name, &library) })
    };
    keys(HKLM, &list).into_iter().filter_map(one).collect()
}

fn resolvers() -> Vec<Entry> {
    let list = format!("{WINSOCK}\\NameSpace_Catalog5\\Catalog_Entries");
    let one = |id: String| {
        let path = format!("{list}\\{id}");
        let (library, name) = (text(HKLM, &path, "LibraryPath"), text(HKLM, &path, "DisplayString"));
        (!library.is_empty()).then(|| Entry { place: format!("HKLM\\{path}"), ..Entry::dll(if name.is_empty() { id } else { name }, &library) })
    };
    keys(HKLM, &list).into_iter().filter_map(one).collect()
}

/// O `autorun.inf` da raiz dos discos fixos. Disquete e CD não: teriam de girar.
fn drives() -> Vec<Entry> {
    let mut out = Vec::new();
    let present = unsafe { GetLogicalDrives() };
    for letter in (0..26u8).filter(|bit| present >> bit & 1 != 0).map(|bit| (b'A' + bit) as char) {
        let file = format!("{letter}:\\autorun.inf");
        if !sys::at_hand(&file) || sys::stamp_of(&file).is_none() {
            continue;
        }
        for (name, value) in ini_values(&read_text(&file), "autorun") {
            let lower = name.to_ascii_lowercase();
            if value.is_empty() || !(lower == "open" || lower == "shellexecute" || lower.ends_with("\\command")) {
                continue;
            }
            let program = executable(&value);
            let path = if program.contains(':') { program } else { format!("{letter}:\\{}", program.trim_start_matches('\\')) };
            out.push(Entry { name: format!("{letter}: {name}"), command: value, path, odd: true, place: file.clone(), ..Entry::default() });
        }
    }
    out
}

/// O que o Office abre com ele: as pastas de cada programa e de cada pessoa.
fn office() -> Vec<Entry> {
    let data = text(HKCU, &format!("{CURRENT}\\Explorer\\Shell Folders"), "AppData");
    let data = if data.is_empty() { format!("{}\\Application Data", sys::windows_folder()) } else { data };
    let mut folders: Vec<(&str, String)> = [("Excel", "Excel\\XLSTART"), ("Word", "Word\\Startup"), ("Outlook", "Outlook")].into_iter().map(|(program, folder)| (program, format!("{data}\\Microsoft\\{folder}"))).collect();
    let root = "Software\\Microsoft\\Office";
    // Do 97 (8.0) ao 2010 (14.0), o último que abre no XP.
    for version in keys(HKLM, root) {
        for (program, folder) in [("Excel", "XLSTART"), ("Word", "STARTUP")] {
            let path = text(HKLM, &format!("{root}\\{version}\\{program}\\InstallRoot"), "Path");
            if !path.is_empty() {
                folders.push((program, format!("{}\\{folder}", path.trim_end_matches('\\'))));
            }
        }
    }
    let mut out: Vec<Entry> = Vec::new();
    for (program, folder) in folders.into_iter().filter(|(_, folder)| sys::at_hand(folder)) {
        for file in files_in(&folder) {
            let path = format!("{folder}\\{file}");
            // Na pasta do Outlook só interessa o projeto de macros.
            let skip = file.eq_ignore_ascii_case("desktop.ini") || file.starts_with('~') || program == "Outlook" && !file.eq_ignore_ascii_case("VbaProject.OTM");
            if !skip && !out.iter().any(|known| known.path.eq_ignore_ascii_case(&path)) {
                out.push(Entry { name: file, command: path.clone(), path, details: program.to_string(), place: folder.clone(), ..Entry::default() });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ficha_do_winsock() {
        let mut data = vec![0u8; 260 + 116 + 512];
        data[..11].copy_from_slice(b"C:\\a\\b.dll\0");
        data[300] = 2;
        data[376..380].copy_from_slice(b"TCP\0");
        assert_eq!(carrier(&data), Some(("C:\\a\\b.dll".to_string(), "TCP".to_string(), 2)));
        data[376..384].copy_from_slice(b"T\0C\0P\0\0\0");
        assert_eq!(carrier(&data).unwrap().1, "TCP");
        assert_eq!(carrier(&data[..300]), None);
    }

    #[test]
    fn trocas_da_proxima_partida() {
        let text = "\\??\\C:\\a.dll\0\0\\??\\C:\\b.new\0!\\??\\C:\\b.dll\0\0";
        let data: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(pairs(&data), [pair("C:\\a.dll", ""), pair("C:\\b.new", "C:\\b.dll")]);
        assert!(pairs(&[]).is_empty());
    }
}
