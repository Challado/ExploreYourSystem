//! A página "Informações adicionais": o que se lê depressa. O que pode demorar (as
//! impressoras, o registro de eventos, o WMI) está em `info/late.rs` e chega depois.

mod late;
mod rules;

pub use late::stop;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::aw;
use crate::config::{name_of, read_file};
use crate::pages::*;
use crate::reg::Key;
use crate::sys::{self, Machine, u16_at, windows};
use crate::text::*;
use crate::win::*;

const CURRENT: &str = "Software\\Microsoft\\Windows\\CurrentVersion";
const NT: &str = "Software\\Microsoft\\Windows NT\\CurrentVersion";
const CONTROL: &str = "System\\CurrentControlSet\\Control";

pub fn rows(part: usize) -> Vec<Row> {
    let mut facts = Facts::default();
    if part == 0 { quick(&mut facts) } else { late::read(&mut facts) }
    // Um título sem nada embaixo não diz nada.
    let used: Vec<String> = facts.0.iter().filter_map(|row| row.parent.clone()).collect();
    facts.0.retain(|row| row.parent.is_some() || used.contains(&row.key));
    facts.0
}

/// As linhas e o grupo em que as próximas entram.
#[derive(Default)]
struct Facts(Vec<Row>, String);

impl Facts {
    fn group(&mut self, name: &str) {
        self.1 = tr(name);
        self.0.push(group(self.1.clone(), PAGES[INFO].columns.len()));
    }
    fn add(&mut self, name: &str, value: impl ToString) {
        self.more(name, value, "");
    }
    fn more(&mut self, name: &str, value: impl ToString, details: impl ToString) {
        self.item(&tr(name), value, details, "");
    }
    /// Uma linha cujo nome não é nosso (uma impressora, uma variável), e o arquivo dela.
    fn item(&mut self, name: &str, value: impl ToString, details: impl ToString, path: &str) {
        let (value, details) = (value.to_string(), details.to_string());
        if !value.trim().is_empty() || !details.trim().is_empty() {
            let cells = vec![t(name), t(value.trim()), t(details.trim())];
            self.0.push(Row { key: format!("{}|{name}|{}", self.1, self.0.len()), parent: Some(self.1.clone()), cells, path: path.to_string(), ..Row::default() });
        }
    }
    /// Um arquivo do sistema: a versão e o que ele é.
    fn file(&mut self, name: &str, file: &str) {
        let path = search(file);
        let about = sys::file(&path);
        if about.modified.is_some() {
            self.item(name, about.version, joined(vec![about.description, path.clone()]), &path);
        }
    }
}

fn from(path: &str, name: &str) -> String {
    Key::open(HKLM, path).and_then(|key| key.text(name)).unwrap_or_default()
}

fn yes_no(on: bool) -> &'static str {
    if on { "Sim" } else { "Não" }
}

fn joined(parts: Vec<String>) -> String {
    parts.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn quick(facts: &mut Facts) {
    let w = windows();
    system(facts);
    starting(facts);

    facts.group("Processador");
    let cpu = "Hardware\\Description\\System\\CentralProcessor\\0";
    let name = from(cpu, "ProcessorNameString");
    facts.add("Modelo", if name.is_empty() { from(cpu, "Identifier") } else { name });
    facts.add("Fabricante", from(cpu, "VendorIdentifier"));
    if let Some(mhz) = Key::open(HKLM, cpu).and_then(|key| key.number("~MHz")) {
        facts.add("Frequência", format!("{mhz} MHz"));
    }
    let machine = Machine::read();
    facts.add("Processadores lógicos", machine.processors);

    facts.group("Placa-mãe");
    let (board, pnp) = ("Hardware\\Description\\System", "Enum\\Root\\*PNP0C01\\0000");
    facts.add("Fabricante do BIOS", from(pnp, "BIOSName"));
    facts.add("Versão do BIOS", if w.nt { from(board, "SystemBiosVersion") } else { from(pnp, "BIOSVersion") });
    facts.add("Data do BIOS", if w.nt { from(board, "SystemBiosDate") } else { from(pnp, "BIOSDate") });

    memory(facts, &machine);

    facts.group("Placas de vídeo (GPU)");
    let class = if w.nt { format!("{CONTROL}\\Class\\{{4D36E968-E325-11CE-BFC1-08002BE10318}}") } else { "System\\CurrentControlSet\\Services\\Class\\Display".to_string() };
    for key in Key::open(HKLM, &class).map(|key| key.keys()).unwrap_or_default().iter().filter(|key| key.starts_with("00")) {
        facts.add("Placa", from(&format!("{class}\\{key}"), "DriverDesc"));
    }
    unsafe {
        let dc = GetDC(0);
        facts.add("Resolução", format!("{} × {}, {}", GetSystemMetrics(0), GetSystemMetrics(1), fill("{0} bits por pixel", &[&(GetDeviceCaps(dc, 12) * GetDeviceCaps(dc, 14)).to_string()])));
        ReleaseDC(0, dc);
    }

    facts.group("Unidades");
    for drive in drives() {
        let name = if drive.label.is_empty() { tr(drive.kind) } else { format!("{} ({})", tr(drive.kind), drive.label) };
        let space = drive.space.map_or(String::new(), |(free, total)| fill("{0} livres de {1}", &[&size(free), &size(total)]));
        facts.item(&format!("{}:", drive.letter), joined(vec![name, drive.system]), space, "");
    }

    rules::recycle_bin(facts);

    regional(facts);
    folders(facts);
    variables(facts);
    codecs(facts);
    // O som e o vídeo continuam no ramo que os codecs abriram.
    let mut above = "Áudio e vídeo";
    for (group, name, value) in crate::media::all() {
        if group != above {
            facts.group(group);
            above = group;
        }
        facts.add(&name, value);
    }
    components(facts);
}

fn system(facts: &mut Facts) {
    let w = windows();
    let version = if w.nt { NT } else { CURRENT };
    facts.group("Sistema operacional");
    facts.add("Sistema operacional", format!("{} {}", sys::windows_name(), sys::service_pack()));
    // No 95 e no 98, a letra da edição ("B", "A").
    facts.more("Versão", format!("{}.{}.{}", w.major, w.minor, w.build), from(version, if w.nt { "BuildLab" } else { "SubVersionNumber" }));
    let day = if w.nt {
        Key::open(HKLM, version).and_then(|key| key.number("InstallDate")).filter(|at| *at != 0).map(|at| moment(since_1970(at)))
    } else {
        Key::open(HKLM, version).and_then(|key| key.bytes("FirstInstallDateTime")).and_then(|(_, data)| dos_date(&data, now()[0])).map(|at| format!("{} {}", date(&at), clock(&at)))
    };
    facts.add("Instalado em", day.unwrap_or_default());
    facts.add("Proprietário registrado", from(version, "RegisteredOwner"));
    facts.add("Organização registrada", from(version, "RegisteredOrganization"));
    facts.add("Nome do computador", computer_name());
    facts.add("Usuário", user_name());
    let up = sys::uptime();
    facts.more("Sistema ligado há", duration(up), fill("desde {0}", &[&moment(present().saturating_sub(up * 10_000_000))]));
}

/// Uma data e hora do MS-DOS em quatro bytes. A ordem das duas metades não é documentada
/// aqui: vale só se uma delas faz sentido, e a outra não.
fn dos_date(data: &[u8], this_year: u16) -> Option<[u16; 8]> {
    let read = |day: u16, time: u16| {
        let parts = [1980 + (day >> 9), day >> 5 & 15, 0, day & 31, time >> 11, time >> 5 & 63, (time & 31) * 2, 0];
        ((1995..=this_year).contains(&parts[0]) && (1..13).contains(&parts[1]) && parts[3] > 0 && parts[4] < 24 && parts[5] < 60 && parts[6] < 60).then_some(parts)
    };
    if data.len() != 4 {
        return None;
    }
    let (low, high) = (u16_at(data, 0), u16_at(data, 2));
    match (read(high, low), read(low, high)) {
        (Some(one), None) | (None, Some(one)) => Some(one),
        _ => None,
    }
}

/// Como o Windows partiu, o que ele lê ao partir e o que está marcado para a próxima vez.
fn starting(facts: &mut Facts) {
    facts.group("Partida do Windows");
    let how = match unsafe { GetSystemMetrics(67) } {
        0 => "normal",
        2 => "modo seguro, com rede",
        _ => "modo seguro",
    };
    facts.add("Modo", tr(how));
    let boot = from(&format!("{CURRENT}\\Setup"), "BootDir");
    let boot = if boot.is_empty() { "C:\\".to_string() } else { boot };
    let text = |path: &str| read_file(path).map(|bytes| from_page(&bytes)).unwrap_or_default();
    let mut waiting = 0;
    if windows().nt {
        facts.add("Opções de partida", from(CONTROL, "SystemStartOptions"));
        let menu = text(&format!("{}\\boot.ini", &sys::windows_folder()[..2.min(sys::windows_folder().len())]));
        for (place, system) in ini_values(&menu, r"operating systems") {
            facts.more("Menu de partida", system, place);
        }
        let session = format!("{CONTROL}\\Session Manager");
        if let Some((_, data)) = Key::open(HKLM, &session).and_then(|key| key.bytes("PendingFileRenameOperations")) {
            waiting = renames(&data);
        }
        let memory = Key::open(HKLM, &format!("{session}\\Memory Management"));
        let checked = memory.as_ref().and_then(|key| key.text("VerifyDrivers")).unwrap_or_default();
        if !checked.is_empty() {
            let level = memory.and_then(|key| key.number("VerifyDriverLevel")).unwrap_or(0);
            facts.more("Verificador de drivers", tr("Ligado"), format!("{checked} · 0x{level:X}"));
        }
    } else {
        let options = ini_values(&text(&format!("{boot}msdos.sys")), "options");
        facts.add("Opções de partida", options.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join(", "));
        waiting = ini_values(&text(&format!("{}\\wininit.ini", sys::windows_folder())), "rename").len();
    }
    let update = Key::open(HKLM, &format!("{CURRENT}\\WindowsUpdate\\Auto Update\\RebootRequired")).is_some();
    let mut why = Vec::new();
    if update {
        why.push(tr("uma atualização do Windows pede"));
    }
    if waiting > 0 {
        why.push(fill("{0} arquivos a trocar na próxima partida", &[&waiting.to_string()]));
    }
    facts.more("Reinício pendente", tr(yes_no(!why.is_empty())), why.join(" · "));
}

/// Quantos arquivos se trocam ou se apagam: os textos vêm aos pares, e o segundo pode ser vazio.
fn renames(data: &[u8]) -> usize {
    let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let texts: Vec<&[u16]> = units.split(|c| *c == 0).collect();
    texts.chunks(2).take_while(|pair| !pair[0].is_empty()).count()
}

unsafe extern "system" fn page_file(list: usize, info: *const u32, name: *const u16) -> i32 {
    // `ENUM_PAGE_FILE_INFORMATION`: o tamanho, o que está em uso e o pico, em páginas.
    unsafe { (*(list as *mut Vec<(String, [u32; 3])>)).push((from_wide(name), [*info.add(2), *info.add(3), *info.add(4)])) };
    1
}

fn memory(facts: &mut Facts, machine: &Machine) {
    facts.group("Memória");
    let [total, used, all, busy] = machine.memory;
    facts.add("Memória física", fill("{0} livres de {1}", &[&size(total - used), &size(total)]));
    facts.add("Arquivo de paginação + RAM", fill("{0} livres de {1}", &[&size(all - busy), &size(all)]));
    let pages = |count: u32| size(count as u64 * machine.page as u64);
    let mut files: Vec<(String, [u32; 3])> = Vec::new();
    unsafe { EnumPageFilesW(page_file, &mut files as *mut _ as usize) };
    for (name, [whole, used, peak]) in files {
        facts.more("Arquivo de paginação", fill("{0} em uso de {1}", &[&pages(used), &pages(whole)]), joined(vec![name.trim_start_matches("\\??\\").to_string(), fill("pico de {0}", &[&pages(peak)])]));
    }
    // O que a pessoa escolheu: "C:\pagefile.sys 1536 3072", em MB; zeros deixam com o Windows.
    if let Some((_, data)) = Key::open(HKLM, &format!("{CONTROL}\\Session Manager\\Memory Management")).and_then(|key| key.bytes("PagingFiles")) {
        let set = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>();
        for file in set.split(|c| *c == 0).filter(|file| !file.is_empty()) {
            let file = String::from_utf16_lossy(file);
            let mut parts = file.rsplitn(3, ' ');
            if let (Some(Ok(most)), Some(Ok(least)), Some(path)) = (parts.next().map(str::parse::<u64>), parts.next().map(str::parse::<u64>), parts.next()) {
                let text = if most == 0 { tr("tamanho escolhido pelo Windows") } else { fill("de {0} a {1}", &[&size(least << 20), &size(most << 20)]) };
                facts.more("Arquivo de paginação configurado", text, path);
            }
        }
    }
}

fn regional(facts: &mut Facts) {
    facts.group("Regional");
    facts.more("Idioma", region_text(2), fill("Página de código {0}", &[&unsafe { GetACP() }.to_string()]));
    facts.add("País", region_text(6));
    for (name, kind) in [("Data abreviada", 0x1F), ("Data por extenso", 0x20), ("Hora", 0x1003), ("Separador decimal", 0xE), ("Separador de milhar", 0xF), ("Símbolo da moeda", 0x14)] {
        facts.add(name, region_text(kind));
    }
    facts.add("Sistema de medidas", tr(if region_text(0xD) == "1" { "Americano" } else { "Métrico" }));
    // `TIME_ZONE_INFORMATION`: a diferença em minutos, e os nomes, em UTF-16 em todos os Windows.
    let mut zone = [0u32; 43];
    let summer = unsafe { GetTimeZoneInformation(zone.as_mut_ptr()) } == 2;
    let units = unsafe { core::slice::from_raw_parts(zone.as_ptr() as *const u16, 86) };
    let name = &units[if summer { 44 } else { 2 }..][..32];
    let shift = zone[0] as i32 + zone[if summer { 42 } else { 21 }] as i32;
    let name = String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(32)]);
    let clock = format!("UTC{}{:02}:{:02}", if shift > 0 { "-" } else { "+" }, shift.unsigned_abs() / 60, shift.unsigned_abs() % 60);
    facts.more("Fuso horário", clock, joined(vec![name, if summer { tr("horário de verão") } else { String::new() }]));

    rules::time_server(facts);
    rules::languages(facts);
    let mut layouts = [0usize; 32];
    let count = unsafe { GetKeyboardLayoutList(32, layouts.as_mut_ptr()) }.clamp(0, 32) as usize;
    let root = format!("{CONTROL}\\Keyboard Layouts");
    for layout in &layouts[..count] {
        let device = (*layout as u32) >> 16;
        // Começando em F, é o número do layout, e não o idioma dele.
        let id = if device & 0xF000 == 0xF000 {
            let wanted = format!("{:04x}", device & 0xFFF);
            Key::open(HKLM, &root).map(|key| key.keys()).unwrap_or_default().into_iter().find(|id| from(&format!("{root}\\{id}"), "Layout Id").eq_ignore_ascii_case(&wanted)).unwrap_or_default()
        } else {
            format!("{device:08x}")
        };
        if !id.is_empty() {
            facts.more("Layouts de teclado", from(&format!("{root}\\{id}"), "Layout Text"), id);
        }
    }
}

fn folders(facts: &mut Facts) {
    facts.group("Pastas");
    facts.add("Windows", sys::windows_folder());
    facts.add("Arquivos de Programas", from(CURRENT, "ProgramFilesDir"));
    facts.add("Temporários", variable("TEMP"));
    let shell = format!("{CURRENT}\\Explorer\\Shell Folders");
    let Some(key) = Key::open(HKCU, &shell) else { return };
    for (name, value) in [("Área de trabalho", "Desktop"), ("Documentos", "Personal"), ("Imagens", "My Pictures"), ("Músicas", "My Music"), ("Menu Iniciar ▸ Programas", "Programs"), ("Inicializar", "Startup"), ("Dados de aplicativos", "AppData"), ("Dados de aplicativos (local)", "Local AppData"), ("Internet temporária", "Cache")] {
        facts.add(name, key.text(value).unwrap_or_default());
    }
}

fn variable(name: &str) -> String {
    let name = z(name);
    read(1024, |to, n| {
        aw!(GetEnvironmentVariableA / GetEnvironmentVariableW(name.ptr(), to, n));
    })
}

fn variables(facts: &mut Facts) {
    facts.group("Variáveis de ambiente");
    let mut list: Vec<(String, String)> = Vec::new();
    let mut add = |text: String| {
        // As que começam com "=" são a pasta de cada unidade.
        if let Some((name, value)) = text.split_once('=').filter(|(name, _)| !name.is_empty()) {
            list.push((name.to_string(), value.to_string()));
        }
    };
    unsafe {
        if wide() {
            let start = GetEnvironmentStringsW();
            let mut at = start;
            while !at.is_null() && *at != 0 {
                let text = from_wide(at);
                at = at.add(text.encode_utf16().count() + 1);
                add(text);
            }
            FreeEnvironmentStringsW(start);
        } else {
            let mut at = GetEnvironmentStrings();
            while !at.is_null() && *at != 0 {
                let length = (0..32768).take_while(|&i| *at.add(i) != 0).count();
                add(from_page(core::slice::from_raw_parts(at, length)));
                at = at.add(length + 1);
            }
        }
    }
    list.sort_by_key(|(name, _)| name.to_lowercase());
    for (name, value) in list {
        facts.item(&name, value, "", "");
    }
}

fn codecs(facts: &mut Facts) {
    facts.group("Áudio e vídeo");
    let mut codecs: Vec<(String, String)> = if windows().nt {
        Key::open(HKLM, &format!("{NT}\\Drivers32")).map(|key| key.values()).unwrap_or_default()
    } else {
        ini_values(&read_file(&format!("{}\\system.ini", sys::windows_folder())).map(|bytes| from_page(&bytes)).unwrap_or_default(), "drivers32")
    };
    codecs.retain(|(name, file)| !name.is_empty() && !file.is_empty());
    codecs.sort();
    for (name, file) in codecs {
        let path = search(&file);
        let about = sys::file(&path);
        facts.item(&fill("Codec {0}", &[&name]), file, joined(vec![about.description, about.version]), &path);
    }
}

/// O que os programas pedem e não vem com todo Windows: um por um, com a versão.
fn components(facts: &mut Facts) {
    facts.group("Componentes");
    facts.add("Internet Explorer", from("Software\\Microsoft\\Internet Explorer", "Version"));
    facts.add("DirectX", from("Software\\Microsoft\\DirectX", "Version"));
    let net = "Software\\Microsoft\\NET Framework Setup\\NDP";
    for name in Key::open(HKLM, net).map(|key| key.keys()).unwrap_or_default() {
        let Some(key) = Key::open(HKLM, &format!("{net}\\{name}")).filter(|key| key.number("Install") == Some(1)) else { continue };
        let version = key.text("Version").unwrap_or_else(|| name.trim_start_matches('v').to_string());
        facts.item(".NET Framework", version, key.number("SP").filter(|sp| *sp > 0).map_or(String::new(), |sp| format!("Service Pack {sp}")), "");
    }
    facts.add("PowerShell", from("Software\\Microsoft\\PowerShell\\1\\PowerShellEngine", "PowerShellVersion"));
    facts.add("MDAC", from("Software\\Microsoft\\DataAccess", "FullInstallVer"));
    for file in ["msi.dll", "comctl32.dll", "shell32.dll", "shlwapi.dll", "wininet.dll", "ole32.dll", "oleaut32.dll", "riched20.dll", "gdiplus.dll", "msvcrt.dll", "msvcp60.dll", "msvcr71.dll", "mfc42.dll", "msvbvm50.dll", "msvbvm60.dll"] {
        facts.file(file, file);
    }

    facts.group("Atualizações instaladas");
    updates(facts);

    facts.group("Drivers ODBC");
    let root = "Software\\ODBC\\ODBCINST.INI";
    for (name, _) in Key::open(HKLM, &format!("{root}\\ODBC Drivers")).map(|key| key.values()).unwrap_or_default().into_iter().filter(|(name, _)| !name.is_empty()) {
        let path = search(&expand(&from(&format!("{root}\\{name}"), "Driver")));
        facts.item(&name, sys::file(&path).version, &path, &path);
    }

    facts.group("Fontes e bibliotecas");
    let fonts: Vec<String> = Key::open(HKLM, &format!("{}\\Fonts", if windows().nt { NT } else { CURRENT })).map(|key| key.values()).unwrap_or_default().into_iter().map(|(name, _)| name.replace(" (TrueType)", "")).collect();
    let known: Vec<String> = Key::open(HKLM, &format!("{CONTROL}\\{}\\KnownDLLs", if windows().nt { "Session Manager" } else { "SessionManager" })).map(|key| key.values()).unwrap_or_default().into_iter().map(|(_, file)| file).filter(|file| !file.contains(['\\', '%'])).collect();
    for (name, mut list) in [("Fontes instaladas", fonts), ("DLLs conhecidas", known)] {
        list.retain(|text| !text.is_empty());
        list.sort_by_key(|text| text.to_lowercase());
        if !list.is_empty() {
            facts.more(name, list.len(), list.join(", "));
        }
    }
}

/// As correções, que cada família do Windows anota num lugar.
fn updates(facts: &mut Facts) {
    // NT 4 e 2000 (e as antigas do XP): uma chave por correção.
    let old = format!("{NT}\\HotFix");
    for name in Key::open(HKLM, &old).map(|key| key.keys()).unwrap_or_default() {
        let Some(key) = Key::open(HKLM, &format!("{old}\\{name}")).filter(|key| key.number("Installed") == Some(1)) else { continue };
        // A data não é anotada; a chave foi escrita na instalação.
        facts.item(&name, moment_or_empty(key.changed()), key.text("Fix Description").unwrap_or_default(), "");
    }
    // Do 2000 em diante por produto e pacote; no 95, 98 e Me, só por produto.
    for root in ["Software\\Microsoft\\Updates".to_string(), format!("{CURRENT}\\Setup\\Updates")] {
        let keys = |path: &str| Key::open(HKLM, path).map(|key| key.keys()).unwrap_or_default();
        let mut open: Vec<(String, u8)> = keys(&root).into_iter().map(|name| (format!("{root}\\{name}"), 0)).collect();
        while let Some((path, depth)) = open.pop() {
            let Some(key) = Key::open(HKLM, &path) else { continue };
            let text = |name: &str| key.text(name).unwrap_or_default();
            let about = [text("Description"), text("")].into_iter().find(|text| !text.is_empty());
            let name = name_of(&path).to_string();
            if about.is_none() && depth < 3 {
                // Só as chaves que dividem as correções: as "Filelist" de dentro delas, não.
                open.extend(keys(&path).into_iter().map(|name| (format!("{path}\\{name}"), depth + 1)));
            } else if let Some(about) = about.filter(|_| !facts.0.iter().any(|row| row.cells[0].text == name)) {
                let by = text("InstalledBy");
                facts.item(&name, text("InstalledDate"), joined(vec![about, if by.is_empty() { by } else { fill("por {0}", &[&by]) }]), "");
            }
        }
    }
}

fn moment_or_empty(time: u64) -> String {
    if time == 0 { String::new() } else { moment(time) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_do_ms_dos() {
        // 14/06/1999, 10:20:30: a data na metade de cima.
        let (day, time) = ((19u16 << 9) | (6 << 5) | 14, (10u16 << 11) | (20 << 5) | 15);
        let bytes = |low: u16, high: u16| [low.to_le_bytes(), high.to_le_bytes()].concat();
        let read = |data: Vec<u8>| dos_date(&data, 2010).map(|p| (p[0], p[1], p[3], p[4], p[5], p[6]));
        assert_eq!(read(bytes(time, day)), Some((1999, 6, 14, 10, 20, 30)));
        assert_eq!(read(bytes(0xFFFF, 0xFFFF)), None);
        assert_eq!(read(vec![1, 2]), None);
        // Das duas maneiras daria uma data: não se escolhe.
        assert_eq!(read(bytes(day, day)), None);
    }

    #[test]
    fn trocas_na_proxima_partida() {
        let data: Vec<u8> = "\\??\\C:\\a.dll\0\0\\??\\C:\\b.tmp\0!\\??\\C:\\b.dll\0\0".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!((renames(&data), renames(&[]), renames(&[0, 0])), (2, 0, 0));
    }

}
