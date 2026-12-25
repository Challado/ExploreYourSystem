//! As seções que vieram depois das primeiras: Histórico de ações e
//! Informações adicionais (as demais entram mais abaixo).

use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::core::PCWSTR;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

use crate::metrics::Metrics;
use crate::perf::thousands;
use crate::process;
use crate::sections::{Data, Keep, Key, Row, Step, expand, reg_list, reg_text};
use crate::ui::wide;

// --- Histórico de ações -----------------------------------------------------------

/// Registrar processos no histórico mesmo sem janela nem popup abertos.
static HISTORY_BACKGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_history_background(on: bool) {
    HISTORY_BACKGROUND.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn history_background() -> bool {
    HISTORY_BACKGROUND.load(std::sync::atomic::Ordering::Relaxed)
}

static HISTORY_CONNECTIONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// As conexões TCP vistas na última leitura: chave → (texto, pid, executável).
static CONNECTIONS: Mutex<Option<std::collections::HashMap<String, (String, u32, String)>>> = Mutex::new(None);

/// Liga ou desliga o registro de conexões TCP no histórico.
pub fn set_history_connections(on: bool) {
    HISTORY_CONNECTIONS.store(on, std::sync::atomic::Ordering::Relaxed);
    if !on {
        // Ao religar, a primeira leitura volta a ser só a referência.
        if let Ok(mut seen) = CONNECTIONS.lock() {
            *seen = None;
        }
    }
}

pub fn history_connections() -> bool {
    HISTORY_CONNECTIONS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Compara as conexões TCP de agora com as da leitura anterior e anota no
/// histórico as que abriram e as que fecharam. A primeira leitura só serve de
/// referência (o que já estava aberto não é novidade).
pub fn track_connections(m: &mut Metrics) {
    let mut now = std::collections::HashMap::new();
    for row in crate::sections::connections(m).rows {
        // Só TCP com os dois lados: escutas e UDP não são "conexões".
        let cell = |i: usize| row.cells.get(i).map_or("", String::as_str);
        if !cell(2).starts_with("TCP") || cell(5).is_empty() {
            continue;
        }
        let text = format!("{}: {}:{} → {}:{} ({})", cell(0), cell(3), cell(4), cell(5), cell(6), cell(2));
        let pid = cell(1).parse().unwrap_or(0);
        now.insert(row.key, (text, pid, row.icon));
    }
    let Ok(mut seen) = CONNECTIONS.lock() else { return };
    if let Some(before) = seen.as_ref() {
        for (key, (text, pid, path)) in &now {
            if !before.contains_key(key) {
                m.note("Conexão aberta", text.clone(), *pid, path.clone());
            }
        }
        for (key, (text, pid, path)) in before {
            if !now.contains_key(key) {
                m.note("Conexão fechada", text.clone(), *pid, path.clone());
            }
        }
    }
    *seen = Some(now);
}

/// Os eventos que o coletor anotou (processos que abriram e fecharam), do mais
/// novo para o mais antigo.
pub fn history(m: &Metrics) -> Data {
    let rows = m
        .history
        .iter()
        .rev()
        .map(|event| Row {
            key: event.seq.to_string(),
            cells: vec![process::local_time(event.at), event.kind.to_string(), event.text.clone(), if event.pid == 0 { String::new() } else { event.pid.to_string() }],
            icon: event.path.clone(),
            group: 0,
        })
        .collect();
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Arquivos abertos ---------------------------------------------------------------

/// Arquivos e pastas de disco que cada processo mantém abertos.
pub fn open_files(_: Vec<u32>) -> Data {
    let mut names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let rows = crate::handles::open_files()
        .into_iter()
        .map(|file| {
            let name = names
                .entry(file.pid)
                .or_insert_with(|| process::image(file.pid).0.map_or(String::new(), |path| path.rsplit('\\').next().unwrap_or("").to_string()))
                .clone();
            Row {
                key: format!("{}:{}", file.pid, file.handle),
                cells: vec![name, file.pid.to_string(), if file.directory { "Pasta" } else { "Arquivo" }.to_string(), file.path.clone()],
                icon: file.path,
                group: 0,
            }
        })
        .collect();
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Informações adicionais ---------------------------------------------------------

/// O que o BIOS diz da máquina, pelo nome que o Windows dá.
pub fn bios_value(name: &str) -> String {
    reg_value(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\BIOS", name)
}

/// Um valor do registro como texto (REG_SZ, REG_EXPAND_SZ ou REG_DWORD).
pub fn reg_value(root: HKEY, path: &str, name: &str) -> String {
    let Some(key) = Key::open(root, path, KEY_WOW64_64KEY) else { return String::new() };
    key.values()
        .into_iter()
        .find(|(value, _, _)| value.eq_ignore_ascii_case(name))
        .map(|(_, kind, data)| match kind {
            4 if data.len() >= 4 => u32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string(),
            _ => reg_text(kind, &data),
        })
        .unwrap_or_default()
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64).replace('.', ",")
}

fn environment(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Rótulo, sistema de arquivos e espaço de uma unidade ("C:\").
fn drive(root: &str) -> String {
    let path = wide(root);
    let kind = match unsafe { GetDriveTypeW(PCWSTR(path.as_ptr())) } {
        2 => "Removível",
        3 => "Disco local",
        4 => "Rede",
        5 => "CD/DVD",
        6 => "Disco em memória",
        _ => "Desconhecida",
    };
    let (mut label, mut system) = ([0u16; 64], [0u16; 32]);
    let mut parts = vec![kind.to_string()];
    let text = |buf: &[u16]| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
    if unsafe { GetVolumeInformationW(PCWSTR(path.as_ptr()), Some(&mut label), None, None, None, Some(&mut system)) }.is_ok() {
        parts.extend([text(&system), text(&label)].into_iter().filter(|s| !s.is_empty()));
    }
    if let Some((free, total)) = free_space(root) {
        parts.push(format!("{} livres de {}", gigabytes(free), gigabytes(total)));
    }
    parts.join(" — ")
}

/// O espaço livre e o total de uma unidade ("C:\\"), em bytes.
pub fn free_space(root: &str) -> Option<(u64, u64)> {
    let path: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
    let (mut free, mut total) = (0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), None, Some(&mut total), Some(&mut free)) }.ok()?;
    (total > 0).then_some((free, total))
}

pub fn information(_: Vec<u32>) -> Data {
    const SYSTEM: usize = 0;
    const COMPUTER: usize = 1;
    const BIOS: usize = 2;
    const FORMATS: usize = 3;
    const KEYBOARDS: usize = 4;
    const FOLDERS: usize = 5;
    const PERSONAL: usize = 6;
    const SHARES: usize = 7;
    const DRIVES: usize = 8;
    const USER_VARIABLES: usize = 9;
    const ENVIRONMENT: usize = 10;
    const SESSION_VARIABLES: usize = 11;
    const FONTS: usize = 12;
    const CARDS: usize = 13;
    const SOUND: usize = 14;
    const CODECS: usize = 15;
    const PRINTERS: usize = 16;
    const KNOWN_DLLS: usize = 17;
    const ODBC: usize = 18;
    // O assunto e a parte dele, na ordem das constantes.
    let groups = [
        ("Sistema", "Windows"),
        ("Sistema", "Computador"),
        ("Sistema", "BIOS"),
        ("Regional", "Formatos"),
        ("Regional", "Layouts de teclado"),
        ("Pastas", "Do sistema"),
        ("Pastas", "Do usuário"),
        ("Pastas", "Compartilhadas"),
        ("Unidades", ""),
        ("Variáveis de ambiente", "Do usuário"),
        ("Variáveis de ambiente", "Do sistema"),
        ("Variáveis de ambiente", "Da sessão"),
        ("Fontes instaladas", ""),
        ("Áudio e vídeo", "Placas de vídeo"),
        ("Áudio e vídeo", "Dispositivos de som"),
        ("Áudio e vídeo", "Codecs"),
        ("Impressoras", ""),
        ("DLLs conhecidas", ""),
        ("Drivers ODBC", ""),
    ];
    let mut rows: Vec<Row> = Vec::new();
    let mut add = |group: usize, name: &str, value: String, icon: &str| {
        if !value.is_empty() {
            rows.push(Row { key: format!("{group}:{name}"), cells: vec![name.to_string(), value], icon: icon.to_string(), group });
        }
    };

    // Sistema.
    let version = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let local = |name: &str| reg_value(HKEY_LOCAL_MACHINE, version, name);
    let build = local("CurrentBuild");
    let mut product = local("ProductName");
    if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        // O registro continua dizendo "Windows 10" no Windows 11.
        product = product.replace("Windows 10", "Windows 11");
    }
    add(COMPUTER, "Nome do computador", environment("COMPUTERNAME"), "");
    add(COMPUTER, "Usuário", format!("{}\\{}", environment("USERDOMAIN"), environment("USERNAME")), "");
    add(SYSTEM, "Sistema operacional", product, "");
    add(SYSTEM, "Versão", local("DisplayVersion"), "");
    add(SYSTEM, "Compilação", format!("{build}.{}", local("UBR")), "");
    add(SYSTEM, "Edição", local("EditionID"), "");
    // InstallDate: segundos desde 1970.
    let filetime = |unix_seconds: u64| (unix_seconds * 10_000_000 + 116_444_736_000_000_000) as i64;
    if let Ok(installed) = local("InstallDate").parse::<u64>()
        && installed > 0
    {
        add(SYSTEM, "Instalado em", process::local_time(filetime(installed)), "");
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let uptime = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    if now > uptime {
        add(SYSTEM, "Ligado desde", process::local_time(filetime(now - uptime)), "");
    }
    add(SYSTEM, "Proprietário registrado", local("RegisteredOwner"), "");
    add(SYSTEM, "Organização registrada", local("RegisteredOrganization"), "");
    add(COMPUTER, "Arquitetura", environment("PROCESSOR_ARCHITECTURE"), "");
    add(COMPUTER, "Processador", reg_value(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").trim().to_string(), "");
    add(COMPUTER, "Processadores lógicos", std::thread::available_parallelism().map_or(String::new(), |n| n.to_string()), "");
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
        add(COMPUTER, "Memória física", gigabytes(memory.ullTotalPhys), "");
        add(COMPUTER, "Arquivo de paginação + RAM", gigabytes(memory.ullTotalPageFile), "");
    }
    for (group, label, name) in [
        (COMPUTER, "Fabricante", "SystemManufacturer"),
        (COMPUTER, "Modelo", "SystemProductName"),
        (COMPUTER, "Placa-mãe", "BaseBoardProduct"),
        (BIOS, "Fabricante do BIOS", "BIOSVendor"),
        (BIOS, "Versão do BIOS", "BIOSVersion"),
        (BIOS, "Data do BIOS", "BIOSReleaseDate"),
    ] {
        add(group, label, bios_value(name), "");
    }

    // Regional.
    let international = r"Control Panel\International";
    for (label, name) in [
        ("Localidade", "LocaleName"),
        ("Idioma", "sLanguage"),
        ("País", "sCountry"),
        ("Data abreviada", "sShortDate"),
        ("Data por extenso", "sLongDate"),
        ("Hora", "sTimeFormat"),
        ("Separador decimal", "sDecimal"),
        ("Separador de milhar", "sThousand"),
        ("Símbolo da moeda", "sCurrency"),
    ] {
        add(FORMATS, label, reg_value(HKEY_CURRENT_USER, international, name), "");
    }
    let measure = match reg_value(HKEY_CURRENT_USER, international, "iMeasure").as_str() {
        "0" => "Métrico",
        "1" => "Americano",
        _ => "",
    };
    add(FORMATS, "Sistema de medidas", measure.to_string(), "");
    add(FORMATS, "Fuso horário", reg_value(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation", "TimeZoneKeyName"), "");

    // Pastas (a linha leva o caminho, para Explorar e Propriedades).
    let windows = environment("SystemRoot");
    let folders = [
        ("Windows", windows.clone()),
        ("Sistema", format!("{windows}\\System32")),
        ("Temporários", std::env::temp_dir().to_string_lossy().trim_end_matches('\\').to_string()),
        ("Arquivos de Programas", environment("ProgramFiles")),
        ("Arquivos de Programas (x86)", environment("ProgramFiles(x86)")),
        ("Dados de programas", environment("ProgramData")),
        ("Público", environment("PUBLIC")),
    ];
    let mut personal = vec![
        ("Perfil do usuário", environment("USERPROFILE")),
        ("Dados de aplicativos", environment("APPDATA")),
        ("Dados de aplicativos (local)", environment("LOCALAPPDATA")),
    ];
    let shell = r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";
    for (label, name) in [
        ("Área de trabalho", "Desktop"),
        ("Documentos", "Personal"),
        ("Downloads", "{374DE290-123F-4565-9164-39C4925E467B}"),
        ("Imagens", "My Pictures"),
        ("Músicas", "My Music"),
        ("Vídeos", "My Video"),
        ("Menu Iniciar ▸ Programas", "Programs"),
        ("Inicializar", "Startup"),
    ] {
        personal.push((label, expand(&reg_value(HKEY_CURRENT_USER, shell, name))));
    }
    for (group, list) in [(FOLDERS, &folders[..]), (PERSONAL, &personal)] {
        for (label, path) in list {
            add(group, label, path.clone(), path);
        }
    }

    // Unidades.
    let mask = unsafe { GetLogicalDrives() };
    for letter in 0..26u8 {
        if mask & (1 << letter) != 0 {
            let root = format!("{}:\\", (b'A' + letter) as char);
            add(DRIVES, &root, drive(&root), &root);
        }
    }

    // Variáveis de ambiente.
    let mut variables: Vec<(String, String)> =
        std::env::vars_os().map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned())).collect();
    variables.sort_by_key(|(name, _)| name.to_lowercase());
    // De onde vem cada uma: do usuário, do sistema ou só desta sessão.
    let defined = |root: HKEY, path: &str| -> Vec<String> { Key::open(root, path, KEY_WOW64_64KEY).map_or(Vec::new(), |key| key.values().into_iter().map(|(name, _, _)| name.to_lowercase()).collect()) };
    let of_user = defined(HKEY_CURRENT_USER, "Environment");
    let of_system = defined(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment");
    for (name, value) in variables {
        let known = name.to_lowercase();
        // O Path é a soma dos dois; no mais, o do usuário vale sobre o do sistema.
        let group = match () {
            () if of_user.contains(&known) && known != "path" => USER_VARIABLES,
            () if of_system.contains(&known) => ENVIRONMENT,
            () => SESSION_VARIABLES,
        };
        add(group, &name, value, "");
    }

    // Fontes instaladas.
    if let Some(key) = Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts", KEY_WOW64_64KEY) {
        let mut fonts: Vec<(String, String)> = key.values().into_iter().map(|(name, kind, data)| (name, reg_text(kind, &data))).collect();
        fonts.sort_by_key(|(name, _)| name.to_lowercase());
        let folder = format!("{windows}\\Fonts\\");
        for (name, file) in fonts {
            let path = if file.contains('\\') { file.clone() } else { format!("{folder}{file}") };
            add(FONTS, &name, file, &path);
        }
    }

    // Áudio e vídeo: placas de vídeo, dispositivos de som e codecs registrados.
    let field = |row: &[(String, String)], name: &str| row.iter().find(|(property, _)| property.eq_ignore_ascii_case(name)).map_or(String::new(), |(_, value)| value.clone());
    if let Ok(cards) = crate::wmi::query("root\\cimv2", "SELECT Name, DriverVersion, AdapterRAM, VideoModeDescription FROM Win32_VideoController", 16) {
        for (i, card) in cards.iter().enumerate() {
            let mut details = vec![field(card, "Name")];
            if !field(card, "DriverVersion").is_empty() {
                details.push(format!("driver {}", field(card, "DriverVersion")));
            }
            if !field(card, "VideoModeDescription").is_empty() {
                details.push(field(card, "VideoModeDescription"));
            }
            add(CARDS, &format!("Placa de vídeo {}", i + 1), details.join(" · "), "");
        }
    }
    if let Ok(devices) = crate::wmi::query("root\\cimv2", "SELECT Name, Manufacturer, Status FROM Win32_SoundDevice", 32) {
        for (i, device) in devices.iter().enumerate() {
            let mut details = vec![field(device, "Name")];
            for extra in [field(device, "Manufacturer"), field(device, "Status")] {
                if !extra.is_empty() {
                    details.push(extra);
                }
            }
            add(SOUND, &format!("Dispositivo de som {}", i + 1), details.join(" · "), "");
        }
    }
    if let Some(key) = Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Drivers32", KEY_WOW64_64KEY) {
        let mut codecs: Vec<(String, String)> = key.values().into_iter().map(|(name, kind, data)| (name, reg_text(kind, &data))).collect();
        codecs.sort_by_key(|(name, _)| name.to_lowercase());
        for (name, file) in codecs {
            let path = if file.contains('\\') { file.clone() } else { format!("{windows}\\System32\\{file}") };
            add(CODECS, &format!("Codec {name}"), file, &path);
        }
    }

    // DLLs conhecidas: as que o Windows só carrega da pasta do sistema.
    if let Some(key) = Key::open(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\KnownDLLs", KEY_WOW64_64KEY) {
        let mut dlls: Vec<(String, String)> = key.values().into_iter().map(|(name, kind, data)| (name, reg_text(kind, &data))).collect();
        dlls.sort_by_key(|(_, file)| file.to_lowercase());
        for (name, file) in dlls {
            // "DllDirectory" e afins são pastas, não DLLs.
            let path = if file.contains('\\') || file.contains('%') { String::new() } else { format!("{windows}\\System32\\{file}") };
            add(KNOWN_DLLS, &name, file, &path);
        }
    }

    // Impressoras instaladas, com o driver e a porta; a padrão é a do usuário.
    let default_printer = reg_value(HKEY_CURRENT_USER, r"Software\Microsoft\Windows NT\CurrentVersion\Windows", "Device");
    let default_printer = default_printer.split(',').next().unwrap_or("").to_string();
    let printers = r"SYSTEM\CurrentControlSet\Control\Print\Printers";
    if let Some(key) = Key::open(HKEY_LOCAL_MACHINE, printers, KEY_WOW64_64KEY) {
        let mut names = key.subkeys();
        names.sort_by_key(|name| name.to_lowercase());
        for name in names {
            let path = format!("{printers}\\{name}");
            let mut details: Vec<String> = [("driver", "Printer Driver"), ("porta", "Port"), ("local", "Location")]
                .into_iter()
                .map(|(label, value)| (label, reg_value(HKEY_LOCAL_MACHINE, &path, value)))
                .filter(|(_, value)| !value.is_empty())
                .map(|(label, value)| format!("{label} {value}"))
                .collect();
            if !default_printer.is_empty() && name.eq_ignore_ascii_case(&default_printer) {
                details.push("padrão".to_string());
            }
            // Sem nenhum dado ainda assim aparece: a impressora existe.
            add(PRINTERS, &name, if details.is_empty() { "instalada".to_string() } else { details.join(" · ") }, "");
        }
    }

    // Layouts de teclado do usuário, na ordem em que o Windows os carrega.
    if let Some(key) = Key::open(HKEY_CURRENT_USER, r"Keyboard Layout\Preload", KEY_WOW64_64KEY) {
        let mut layouts: Vec<(String, String)> = key.values().into_iter().map(|(name, kind, data)| (name, reg_text(kind, &data))).collect();
        layouts.sort_by_key(|(order, _)| order.parse::<u32>().unwrap_or(u32::MAX));
        for (order, id) in layouts {
            // O usuário pode ter trocado o layout de um idioma por outro.
            let substitute = reg_value(HKEY_CURRENT_USER, r"Keyboard Layout\Substitutes", &id);
            let actual = if substitute.is_empty() { id.clone() } else { substitute };
            let name = reg_value(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{actual}"), "Layout Text");
            let file = reg_value(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{actual}"), "Layout File");
            let path = if file.is_empty() { String::new() } else { format!("{windows}\\System32\\{file}") };
            add(KEYBOARDS, &format!("Layout {order}"), if name.is_empty() { id } else { format!("{name} ({id})") }, &path);
        }
    }

    // Drivers ODBC registrados, de 64 e de 32 bits.
    for (view, bits) in [(KEY_WOW64_64KEY, ""), (windows::Win32::System::Registry::KEY_WOW64_32KEY, " (32 bits)")] {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\ODBC\ODBCINST.INI\ODBC Drivers", view) else { continue };
        let mut drivers: Vec<String> = key.values().into_iter().map(|(name, _, _)| name).filter(|name| !name.is_empty()).collect();
        drivers.sort_by_key(|name| name.to_lowercase());
        for driver in drivers {
            let file = Key::open(HKEY_LOCAL_MACHINE, &format!(r"SOFTWARE\ODBC\ODBCINST.INI\{driver}"), view)
                .and_then(|key| key.values().into_iter().find(|(name, _, _)| name.eq_ignore_ascii_case("Driver")))
                .map_or(String::new(), |(_, kind, data)| expand(&reg_text(kind, &data)));
            add(ODBC, &format!("{driver}{bits}"), if file.is_empty() { "registrado".to_string() } else { file.clone() }, &file);
        }
    }

    // Pastas que este computador compartilha na rede (as administrativas,
    // como C$, o Windows cria sozinho e não ficam nesta lista).
    if let Some(key) = Key::open(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Services\LanmanServer\Shares", KEY_WOW64_64KEY) {
        let mut shares: Vec<(String, Vec<String>)> = key.values().into_iter().map(|(name, kind, data)| (name, reg_list(kind, &data))).collect();
        shares.sort_by_key(|(name, _)| name.to_lowercase());
        for (name, fields) in shares {
            let field = |wanted: &str| fields.iter().find_map(|field| field.strip_prefix(wanted)).unwrap_or("").to_string();
            let (path, remark) = (field("Path="), field("Remark="));
            let value = if remark.is_empty() { path.clone() } else { format!("{path} — {remark}") };
            add(SHARES, &name, value, &path);
        }
    }

    let mut data = Data { rows, ..Default::default() };
    for (subject, part) in groups {
        if part.is_empty() {
            data.group(subject, &[]);
        } else {
            data.group(format!("{subject} — {part}"), &[subject, part]);
        }
    }
    data
}

/// Na árvore: as unidades pelo tipo e as fontes pela família.
pub fn information_steps(row: &Row) -> Vec<Step> {
    let name = row.cells.first().map_or("", String::as_str);
    let value = row.cells.get(1).map_or("", String::as_str);
    if name.ends_with(":\\") {
        let kind = value.split(" — ").next().unwrap_or("");
        return vec![Step { name: kind.to_string(), place: name.bytes().next().unwrap_or(0) as usize, keep: Keep::Several }];
    }
    match font_family(name) {
        Some(family) if row.icon.to_lowercase().contains("\\fonts\\") => vec![Step { name: family, place: crate::sections::LOOSE, keep: Keep::Many }],
        _ => Vec::new(),
    }
}

/// A família de uma fonte do registro: "Arial Bold Italic (TrueType)" → "Arial".
fn font_family(name: &str) -> Option<String> {
    const STYLES: [&str; 24] = [
        "Regular", "Bold", "Italic", "Oblique", "Light", "Semilight", "Demilight", "Semibold", "Demibold", "Medium", "Black", "Heavy", "Thin", "Extralight", "Extrabold", "Ultralight", "Ultrabold", "Condensed", "Narrow", "Semi", "Extra", "Ultra", "Demi",
        "Book",
    ];
    let name = name.split(" (").next()?;
    // Um arquivo com várias famílias: "MS Gothic & MS PGothic".
    let mut words: Vec<&str> = name.split(" & ").next()?.split(' ').filter(|word| !word.is_empty()).collect();
    while words.len() > 1 && words.last().is_some_and(|last| last.parse::<u32>().is_ok() || STYLES.iter().any(|style| style.eq_ignore_ascii_case(last))) {
        words.pop();
    }
    (!words.is_empty()).then(|| words.join(" "))
}


// --- Segurança -------------------------------------------------------------------

/// O estado de um produto do Centro de Segurança (`productState`).
fn product_state(state: &str) -> String {
    let Ok(state) = state.parse::<u32>() else { return String::new() };
    let enabled = (state >> 12) & 0xF == 1;
    let current = state & 0xFF == 0;
    format!("{}, {}", if enabled { "Ativado" } else { "Desativado" }, if current { "atualizado" } else { "desatualizado" })
}

pub fn security(_: Vec<u32>) -> Data {
    const CENTER: usize = 0;
    const FIREWALL: usize = 1;
    const DEFENDER: usize = 2;
    const UAC: usize = 3;
    const UPDATE: usize = 4;
    const SYSTEM: usize = 5;
    let groups = ["Centro de Segurança", "Firewall do Windows", "Microsoft Defender", "Controle de Conta de Usuário", "Windows Update", "Sistema"];
    let mut rows: Vec<Row> = Vec::new();
    let mut add = |group: usize, name: &str, state: String, detail: String| {
        let icon = if detail.to_lowercase().ends_with(".exe") { detail.clone() } else { String::new() };
        rows.push(Row { key: format!("{group}:{}:{name}", rows.len()), cells: vec![name.to_string(), state, detail], icon, group });
    };
    let on_off = |value: &str, on: &str| match value {
        "" => "Não informado".to_string(),
        v if v == on => "Ativado".to_string(),
        _ => "Desativado".to_string(),
    };
    let local = |path: &str, name: &str| reg_value(HKEY_LOCAL_MACHINE, path, name);

    // Centro de Segurança: o que os produtos instalados declaram ao Windows.
    for (class, kind) in [("AntiVirusProduct", "Antivírus"), ("FirewallProduct", "Firewall"), ("AntiSpywareProduct", "Antispyware")] {
        match crate::wmi::query(r"root\SecurityCenter2", &format!("SELECT * FROM {class}"), 32) {
            Ok(products) if products.is_empty() && class == "FirewallProduct" => {
                add(CENTER, kind, "Nenhum produto de terceiros".to_string(), "Vale o Firewall do Windows, abaixo.".to_string())
            }
            Ok(products) if products.is_empty() => add(CENTER, kind, "Nenhum produto registrado".to_string(), String::new()),
            Ok(products) => {
                for product in products {
                    let get = |name: &str| product.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or(String::new(), |(_, v)| v.clone());
                    add(CENTER, &format!("{kind}: {}", get("displayName")), product_state(&get("productState")), expand(&get("pathToSignedProductExe")));
                }
            }
            Err(error) => add(CENTER, kind, "Não foi possível consultar".to_string(), error),
        }
    }

    // Firewall do Windows, por perfil de rede.
    let policy = r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy";
    for (profile, label) in [("DomainProfile", "Perfil de domínio"), ("StandardProfile", "Perfil particular"), ("PublicProfile", "Perfil público")] {
        let path = format!("{policy}\\{profile}");
        let inbound = match local(&path, "DefaultInboundAction").as_str() {
            "0" => "entrada não solicitada: permitida",
            "" | "1" => "entrada não solicitada: bloqueada",
            _ => "",
        };
        add(FIREWALL, label, on_off(&local(&path, "EnableFirewall"), "1"), inbound.to_string());
    }

    // Microsoft Defender.
    let defender = r"SOFTWARE\Microsoft\Windows Defender";
    let realtime = match local(&format!("{defender}\\Real-Time Protection"), "DisableRealtimeMonitoring").as_str() {
        "1" => "Desativado",
        _ => "Ativado",
    };
    let passive = local(defender, "PassiveMode") == "1";
    add(DEFENDER, "Proteção em tempo real", if passive { "Modo passivo".to_string() } else { realtime.to_string() }, if passive { "Outro antivírus está no comando.".to_string() } else { String::new() });
    let tamper = match local(&format!("{defender}\\Features"), "TamperProtection").as_str() {
        "5" | "1" => "Ativado",
        "" => "Não informado",
        _ => "Desativado",
    };
    add(DEFENDER, "Proteção contra adulteração", tamper.to_string(), String::new());
    let smartscreen = local(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer", "SmartScreenEnabled");
    let smartscreen = match smartscreen.to_lowercase().as_str() {
        "off" => "Desativado",
        "" => "Padrão do Windows (avisar)",
        "requireadmin" => "Ativado (exige administrador)",
        _ => "Ativado (avisar)",
    };
    add(DEFENDER, "SmartScreen para aplicativos", smartscreen.to_string(), String::new());

    // Controle de Conta de Usuário.
    let system = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
    add(UAC, "Controle de Conta de Usuário (UAC)", on_off(&local(system, "EnableLUA"), "1"), String::new());
    let consent = match local(system, "ConsentPromptBehaviorAdmin").as_str() {
        "0" => "Elevar sem perguntar",
        "1" => "Pedir credenciais na área de trabalho segura",
        "2" => "Pedir confirmação na área de trabalho segura (sempre notificar)",
        "3" => "Pedir credenciais",
        "4" => "Pedir confirmação",
        "5" => "Pedir confirmação para programas que não são do Windows (padrão)",
        _ => "Não informado",
    };
    add(UAC, "Pedido de elevação para administradores", consent.to_string(), String::new());
    add(UAC, "Área de trabalho segura no pedido", on_off(&local(system, "PromptOnSecureDesktop"), "1"), String::new());

    // Windows Update.
    let start = |service: &str| match local(&format!("SYSTEM\\CurrentControlSet\\Services\\{service}"), "Start").as_str() {
        "2" => "Automático",
        "3" => "Manual (inicia quando preciso)",
        "4" => "Desativado",
        _ => "Não informado",
    };
    add(UPDATE, "Serviço Windows Update (wuauserv)", start("wuauserv").to_string(), String::new());
    add(UPDATE, "Serviço Orquestrador de Atualizações (UsoSvc)", start("UsoSvc").to_string(), String::new());
    let policy = match local(r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU", "NoAutoUpdate").as_str() {
        "1" => "Desativadas por política",
        _ => "Ativadas",
    };
    add(UPDATE, "Atualizações automáticas", policy.to_string(), String::new());

    // Sistema.
    let secure_boot = local(r"SYSTEM\CurrentControlSet\Control\SecureBoot\State", "UEFISecureBootEnabled");
    add(SYSTEM, "Inicialização Segura (Secure Boot)", on_off(&secure_boot, "1"), String::new());
    let vbs = local(r"SYSTEM\CurrentControlSet\Control\DeviceGuard", "EnableVirtualizationBasedSecurity");
    add(SYSTEM, "Segurança baseada em virtualização", on_off(&vbs, "1"), String::new());
    let integrity = local(r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity", "Enabled");
    add(SYSTEM, "Integridade da memória (isolamento de núcleo)", on_off(&integrity, "1"), String::new());
    let remote = local(r"SYSTEM\CurrentControlSet\Control\Terminal Server", "fDenyTSConnections");
    add(SYSTEM, "Área de Trabalho Remota", on_off(&remote, "0"), String::new());

    Data { groups: groups.iter().map(|g| g.to_string()).collect(), rows, ..Default::default() }
}

// --- Navegador WMI -----------------------------------------------------------------

/// Onde o navegador está: o espaço de nomes e, se houver, a classe aberta.
struct WmiView {
    namespace: String,
    class: Option<String>,
}

static WMI: Mutex<WmiView> = Mutex::new(WmiView { namespace: String::new(), class: None });

fn wmi_view() -> std::sync::MutexGuard<'static, WmiView> {
    let mut view = WMI.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if view.namespace.is_empty() {
        view.namespace = r"root\CIMV2".to_string();
    }
    view
}

/// Segue uma linha do navegador: entra num espaço de nomes, abre uma classe
/// ou volta. Devolve se havia para onde ir.
pub fn wmi_open(key: &str) -> bool {
    let mut view = wmi_view();
    if let Some(namespace) = key.strip_prefix("ns:") {
        view.namespace = namespace.to_string();
        view.class = None;
    } else if let Some(class) = key.strip_prefix("class:") {
        view.class = Some(class.to_string());
    } else if key == "back" {
        view.class = None;
    } else {
        return false;
    }
    true
}

pub fn wmi_browser(_: Vec<u32>) -> Data {
    let (namespace, class) = {
        let view = wmi_view();
        (view.namespace.clone(), view.class.clone())
    };
    let mut data = Data::default();
    let row = |key: String, name: String, value: String, kind: &str, group: usize| Row { key, cells: vec![name, value, kind.to_string()], icon: String::new(), group };
    let Some(class) = class else {
        // A lista do espaço de nomes: os filhos dele e as classes.
        data.groups.push(format!("Espaços de nomes em {namespace}"));
        if let Some((parent, _)) = namespace.rsplit_once('\\') {
            data.rows.push(row(format!("ns:{parent}"), format!("‹ Subir para {parent}"), String::new(), "Espaço de nomes", 0));
        }
        for child in crate::wmi::namespaces(&namespace).unwrap_or_default() {
            data.rows.push(row(format!("ns:{namespace}\\{child}"), child, String::new(), "Espaço de nomes", 0));
        }
        data.groups.push(format!("Classes de {namespace} (duplo clique abre)"));
        match crate::wmi::classes(&namespace, false) {
            Ok(classes) => data.rows.extend(classes.into_iter().map(|class| row(format!("class:{class}"), class, String::new(), "Classe", 1))),
            Err(error) => data.rows.push(row("error".to_string(), "Não foi possível listar as classes".to_string(), error, "", 1)),
        }
        return data;
    };

    data.groups.push("Navegação".to_string());
    data.rows.push(row("back".to_string(), format!("‹ Voltar para as classes de {namespace}"), String::new(), "", 0));
    // Os tipos das propriedades vêm da definição da classe.
    let info = crate::wmi::class_info(&namespace, &class);
    let types: std::collections::HashMap<String, String> = info.as_ref().map_or_else(|_| Default::default(), |info| info.properties.iter().cloned().collect());
    // As instâncias, cada uma num grupo.
    const LIMIT: usize = 200;
    match crate::wmi::query(&namespace, &format!("SELECT * FROM {class}"), LIMIT) {
        Ok(instances) if instances.is_empty() => {
            data.groups.push("Instâncias".to_string());
            data.rows.push(row("none".to_string(), "Nenhuma instância".to_string(), String::new(), "", 1));
        }
        Ok(instances) => {
            let total = instances.len();
            for (index, instance) in instances.into_iter().enumerate() {
                let caption = ["Name", "Caption", "DeviceID", "Description", "displayName"]
                    .iter()
                    .find_map(|wanted| instance.iter().find(|(name, value)| name.eq_ignore_ascii_case(wanted) && !value.is_empty()))
                    .map_or(String::new(), |(_, value)| format!(": {value}"));
                let more = if total == LIMIT { " (lista limitada)" } else { "" };
                let title = format!("Instância {} de {total}{more}{caption}", index + 1);
                let group = data.group(title.as_str(), &["Instâncias", &title]);
                for (name, value) in instance {
                    let kind = types.get(&name).map_or("", String::as_str);
                    data.rows.push(row(format!("i{index}:{name}"), name.clone(), value, kind, group));
                }
            }
        }
        Err(error) => {
            data.groups.push("Instâncias".to_string());
            data.rows.push(row("error2".to_string(), "Não foi possível consultar as instâncias".to_string(), error, "", 1));
        }
    }
    // Por último, a definição da classe.
    let group = data.groups.len();
    data.groups.push(format!("{class}: propriedades e métodos"));
    match info {
        Ok(info) => {
            data.rows.extend(info.properties.iter().map(|(name, kind)| row(format!("p:{name}"), name.clone(), String::new(), kind, group)));
            data.rows.extend(info.methods.iter().map(|name| row(format!("m:{name}"), format!("{name}()"), String::new(), "Método", group)));
        }
        Err(error) => data.rows.push(row("error".to_string(), "Não foi possível ler a classe".to_string(), error, "", group)),
    }
    data
}

/// Na árvore: as classes pelo começo do nome ("Win32", e dentro dele
/// "Win32_PerfRawData") e a definição de uma em propriedades e métodos.
pub fn wmi_steps(row: &Row) -> Vec<Step> {
    let several = |place, name: &str| vec![Step { name: name.to_string(), place, keep: Keep::Several }];
    if let Some(class) = row.key.strip_prefix("class:") {
        let start = class.len() - class.trim_start_matches('_').len();
        // Os cortes em cada "_", depois do primeiro nome.
        let cuts: Vec<usize> = class[start..].match_indices('_').map(|(at, _)| start + at).take(2).collect();
        let whole = if cuts.is_empty() && start > 0 { vec![&class[..start]] } else { cuts.iter().map(|&at| &class[..at]).collect() };
        return whole.into_iter().map(|name| Step { name: name.to_string(), place: crate::sections::LOOSE, keep: Keep::Many }).collect();
    }
    match row.key.split_once(':') {
        Some(("p", _)) => several(0, "Propriedades"),
        Some(("m", _)) => several(1, "Métodos"),
        _ => Vec::new(),
    }
}

/// Na árvore da comparação: o que houve e com o quê.
pub fn comparison_steps(row: &Row) -> Vec<Step> {
    const CHANGES: [(&str, &str); 3] = [("Adicionado", "Adicionados"), ("Removido", "Removidos"), ("Alterado", "Alterados")];
    const ITEMS: [(&str, &str); 4] = [("Pasta", "Pastas"), ("Arquivo", "Arquivos"), ("Chave", "Chaves"), ("Valor", "Valores")];
    let step = |names: &[(&str, &str)], cell: usize| {
        let place = names.iter().position(|(one, _)| row.cells.get(cell).is_some_and(|text| text == one))?;
        Some(Step { name: names[place].1.to_string(), place, keep: Keep::Several })
    };
    [step(&CHANGES, 0), step(&ITEMS, 1)].into_iter().flatten().collect()
}

// --- Imagens do sistema --------------------------------------------------------------

/// Uma imagem sendo criada em segundo plano.
struct Creating {
    name: String,
    progress: Arc<crate::snapshot::Progress>,
    /// O resultado, quando a criação termina com erro.
    error: Option<String>,
    done: bool,
}

static CREATING: Mutex<Option<Creating>> = Mutex::new(None);
/// A imagem marcada para comparação (caminho do arquivo).
static MARKED: Mutex<Option<String>> = Mutex::new(None);
/// As duas imagens da comparação aberta: (antiga, nova).
static COMPARING: Mutex<Option<(String, String)>> = Mutex::new(None);
/// A pasta das imagens, ao lado do arquivo de configurações.
static IMAGES_DIR: OnceLock<PathBuf> = OnceLock::new();

fn lock<T>(mutex: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Diz onde as imagens ficam (chamado uma vez, na partida).
pub fn set_images_dir(dir: PathBuf) {
    let _ = IMAGES_DIR.set(dir);
}

fn images_dir() -> PathBuf {
    IMAGES_DIR.get().cloned().unwrap_or_else(|| std::env::temp_dir().join("ExploreYourSystem").join("snapshots"))
}

fn scope_label(scope: crate::snapshot::Scope) -> &'static str {
    match scope {
        crate::snapshot::Scope::Files => "Arquivos",
        crate::snapshot::Scope::Registry => "Registro",
        crate::snapshot::Scope::Both => "Arquivos e registro",
    }
}

/// As imagens guardadas e, no alto, a que está sendo criada.
pub fn images(_: &Metrics) -> Data {
    let mut rows = Vec::new();
    {
        let mut creating = lock(&CREATING);
        if let Some(state) = creating.as_ref() {
            let items = thousands(state.progress.items.load(Ordering::Relaxed));
            let (status, detail) = match (&state.error, state.done) {
                (Some(error), _) => ("Falhou", error.clone()),
                (None, true) => ("Concluída", String::new()),
                (None, false) => ("Criando…", format!("{items} itens lidos (botão direito ▸ Cancelar criação)")),
            };
            rows.push(Row { key: "creating".to_string(), cells: vec![state.name.clone(), status.to_string(), String::new(), detail, String::new()], icon: String::new(), group: 0 });
            // Concluída sem erro: a linha some e a imagem aparece na lista.
            if state.done && state.error.is_none() {
                rows.clear();
                *creating = None;
            }
        }
    }
    let marked = lock(&MARKED).clone();
    for info in crate::snapshot::list(&images_dir()) {
        let path = info.path.to_string_lossy().into_owned();
        let mut content = Vec::new();
        if info.files > 0 {
            content.push(format!("{} arquivos", thousands(info.files)));
        }
        if info.keys > 0 {
            content.push(format!("{} chaves", thousands(info.keys)));
            content.push(format!("{} valores", thousands(info.values)));
        }
        let name = if marked.as_deref() == Some(path.as_str()) { format!("{} (marcada para comparar)", info.name) } else { info.name };
        rows.push(Row { key: path.clone(), cells: vec![name, info.created, scope_label(info.scope).to_string(), content.join(", "), path.clone()], icon: path, group: 0 });
    }
    Data { groups: Vec::new(), rows, ..Default::default() }
}

/// Começa a criar uma imagem em segundo plano. `scope`: 0 arquivos, 1 registro, 2 ambos.
pub fn create_image(scope: usize) -> Result<(), String> {
    let mut creating = lock(&CREATING);
    if creating.as_ref().is_some_and(|state| !state.done) {
        return Err("Já há uma imagem sendo criada.".to_string());
    }
    let scope = [crate::snapshot::Scope::Files, crate::snapshot::Scope::Registry, crate::snapshot::Scope::Both][scope.min(2)];
    // Agora, em FILETIME (centenas de nanossegundos desde 1601).
    let since_1601 = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() / 100) as i64 + 116_444_736_000_000_000;
    let now = process::local_time(since_1601);
    // "19/12/2026 10:45:02" → "2026-12-19 10.45.02" (ordena e serve de nome de arquivo).
    let stamp = match (now.get(6..10), now.get(3..5), now.get(0..2), now.get(11..)) {
        (Some(year), Some(month), Some(day), Some(time)) => format!("{year}-{month}-{day} {}", time.replace(':', ".")),
        _ => now.replace(['/', ':'], "-"),
    };
    let name = format!("{stamp} {}", scope_label(scope));
    let progress = Arc::new(crate::snapshot::Progress::default());
    *creating = Some(Creating { name: name.clone(), progress: progress.clone(), error: None, done: false });
    drop(creating);
    let dir = images_dir();
    let spawned = std::thread::Builder::new().name("imagem".into()).spawn(move || {
        let _ = std::fs::create_dir_all(&dir);
        let result = crate::snapshot::create(&dir, &name, scope, &progress);
        if let Some(state) = lock(&CREATING).as_mut() {
            state.done = true;
            state.error = result.err().filter(|error| error != "Cancelado");
        }
    });
    if spawned.is_err() {
        *lock(&CREATING) = None;
        return Err("Não foi possível iniciar a criação da imagem.".to_string());
    }
    Ok(())
}

/// Há uma imagem sendo criada agora?
pub fn creating_image() -> bool {
    lock(&CREATING).as_ref().is_some_and(|state| !state.done)
}

pub fn cancel_image() {
    if let Some(state) = lock(&CREATING).as_ref() {
        state.progress.cancel.store(true, Ordering::Relaxed);
    }
}

/// Marca (ou desmarca) a imagem que será comparada com outra.
pub fn mark_image(path: &str) {
    let mut marked = lock(&MARKED);
    *marked = if marked.as_deref() == Some(path) { None } else { Some(path.to_string()) };
}

pub fn marked_image() -> Option<String> {
    lock(&MARKED).clone()
}

/// Prepara a comparação entre a imagem marcada e `path` (a mais antiga das
/// duas vem primeiro: os nomes começam pela data).
pub fn compare_images(path: &str) -> bool {
    let Some(marked) = marked_image().filter(|marked| marked != path) else { return false };
    let (old, new) = if marked.as_str() <= path { (marked, path.to_string()) } else { (path.to_string(), marked) };
    *lock(&COMPARING) = Some((old, new));
    true
}

pub fn delete_image(path: &str) -> Result<(), String> {
    let mut marked = lock(&MARKED);
    if marked.as_deref() == Some(path) {
        *marked = None;
    }
    crate::snapshot::delete(std::path::Path::new(path))
}

/// As diferenças entre as duas imagens escolhidas.
pub fn comparison(_: Vec<u32>) -> Data {
    const LIMIT: usize = 50_000;
    let mut data = Data { groups: vec!["Navegação".to_string()], rows: Vec::new(), ..Default::default() };
    data.rows.push(Row {
        key: "back".to_string(),
        cells: vec!["‹ Voltar".to_string(), String::new(), "para a lista de imagens do sistema (duplo clique ou Enter)".to_string(), String::new()],
        icon: String::new(),
        group: 0,
    });
    let Some((old, new)) = lock(&COMPARING).clone() else { return data };
    let name = |path: &str| std::path::Path::new(path).file_stem().map_or(String::new(), |stem| stem.to_string_lossy().into_owned());
    match crate::snapshot::compare(std::path::Path::new(&old), std::path::Path::new(&new), LIMIT) {
        Ok(differences) => {
            let more = if differences.len() >= LIMIT { " — lista limitada" } else { "" };
            data.groups.push(format!("De \"{}\" para \"{}\"{more}", name(&old), name(&new)));
            if differences.is_empty() {
                data.rows.push(Row { key: "same".to_string(), cells: vec!["Nenhuma diferença".to_string(), String::new(), String::new(), String::new()], icon: String::new(), group: 1 });
            }
            for (index, difference) in differences.into_iter().enumerate() {
                let change = match difference.change {
                    crate::snapshot::Change::Added => "Adicionado",
                    crate::snapshot::Change::Removed => "Removido",
                    crate::snapshot::Change::Modified => "Alterado",
                };
                let (item, on_disk) = match difference.item {
                    crate::snapshot::Item::File => ("Arquivo", true),
                    crate::snapshot::Item::Folder => ("Pasta", true),
                    crate::snapshot::Item::Key => ("Chave", false),
                    crate::snapshot::Item::Value => ("Valor", false),
                };
                // Só o que ainda existe em disco serve para Explorar e Propriedades.
                let icon = if on_disk && difference.change != crate::snapshot::Change::Removed { difference.path.clone() } else { String::new() };
                data.rows.push(Row { key: index.to_string(), cells: vec![change.to_string(), item.to_string(), difference.path, difference.detail], icon, group: 1 });
            }
        }
        Err(error) => {
            data.groups.push("Comparação".to_string());
            data.rows.push(Row { key: "error".to_string(), cells: vec!["Não foi possível comparar".to_string(), String::new(), error, String::new()], icon: String::new(), group: 1 });
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(steps: Vec<Step>) -> Vec<String> {
        steps.into_iter().map(|step| step.name).collect()
    }

    fn row(key: &str, cells: &[&str], icon: &str) -> Row {
        Row { key: key.to_string(), cells: cells.iter().map(|cell| cell.to_string()).collect(), icon: icon.to_string(), group: 0 }
    }

    #[test]
    fn niveis_das_informacoes() {
        let fonts = "C:\\Windows\\Fonts\\a.ttf";
        for (name, family) in [
            ("Arial (TrueType)", "Arial"),
            ("Arial Bold Italic (TrueType)", "Arial"),
            ("Segoe UI Semilight Italic (TrueType)", "Segoe UI"),
            ("Bold (TrueType)", "Bold"),
            ("MS Gothic & MS UI Gothic (TrueType)", "MS Gothic"),
            ("Courier 10,12,15", "Courier 10,12,15"),
        ] {
            assert_eq!(names(information_steps(&row("", &[name, "a.ttf"], fonts))), [family]);
        }
        assert_eq!(names(information_steps(&row("", &["D:\\", "Rede — NTFS"], ""))), ["Rede"]);
        assert!(information_steps(&row("", &["Versão", "24H2"], "")).is_empty());
    }

    #[test]
    fn niveis_do_wmi_e_da_comparacao() {
        for (class, path) in [
            ("Win32_Process", &["Win32"][..]),
            ("Win32_PerfRawData_PerfOS_Memory", &["Win32", "Win32_PerfRawData"]),
            ("__Event", &["__"]),
            ("__NAMESPACE_X", &["__NAMESPACE"]),
            ("StdRegProv", &[]),
        ] {
            assert_eq!(names(wmi_steps(&row(&format!("class:{class}"), &[class], ""))), path);
        }
        assert_eq!(names(wmi_steps(&row("m:Create", &["Create()"], ""))), ["Métodos"]);
        assert!(wmi_steps(&row("i0:Name", &["Name"], "")).is_empty());
        assert_eq!(names(comparison_steps(&row("0", &["Removido", "Chave"], ""))), ["Removidos", "Chaves"]);
        assert!(comparison_steps(&row("back", &["‹ Voltar", ""], "")).is_empty());
    }
}
