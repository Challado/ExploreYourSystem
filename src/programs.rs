//! Desinstaladores: o que está instalado neste computador, e o que se sabe de cada coisa.
//! A lista do registro (a que o próprio Windows mostra), o cadastro do Windows Installer,
//! as atualizações dos programas e os aplicativos da Loja.

use std::collections::{HashMap, HashSet};

use windows::ApplicationModel::{Package as StorePackage, PackageSignatureKind};
use windows::Management::Deployment::PackageManager;
use windows::System::ProcessorArchitecture;
use windows::Win32::Globalization::GetLocaleInfoW;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Registry::{
    HKEY, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_SAM_FLAGS, RegDeleteTreeW, RegOpenKeyExW,
};
use windows::core::{GUID, HSTRING, IInspectable, Interface, PCWSTR};

use crate::perf::thousands;
use crate::sections::{Data, Key, Row, executable_of, expand, reg_text, windows_directory};
use crate::ui::wide;
use crate::{person, process};

/// As colunas da seção, na ordem de `sections::SECTIONS`.
pub const CELL_COMMAND: usize = 3;
pub const CELL_DATE: usize = 4;
pub const CELL_FOLDER: usize = 6;
pub const CELL_OWNER: usize = 7;
pub const CELL_BITS: usize = 8;
pub const CELL_KIND: usize = 9;
const CELL_SIZE: usize = 5;
const CELL_DETAILS: usize = 17;
const CELL_USED: usize = 20;
#[cfg(test)]
pub const CELLS: usize = 22;
/// As que começam escondidas.
pub const TUCKED: [usize; 6] = [11, 13, 14, 15, 16, 19];

const LIST: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";

/// Os grupos, na ordem em que aparecem.
const GROUPS: [&str; 4] = ["Programas", "Atualizações", "Aplicativos da Loja", HIDDEN];
const PROGRAMS: usize = 0;
const UPDATES: usize = 1;
const STORE: usize = 2;
const INTERNAL: usize = 3;
/// O que o Windows não mostra em "Aplicativos instalados".
pub const HIDDEN: &str = "Componentes ocultos pelo Windows";

const EVERYONE: &str = "todos os usuários";

#[derive(Default, Clone)]
struct Entry {
    key: String,
    group: usize,
    name: String,
    company: String,
    version: String,
    uninstall: String,
    installed: String,
    size: String,
    folder: String,
    owner: String,
    bits: String,
    kind: String,
    installer: String,
    source: String,
    site: String,
    contact: String,
    code: String,
    package: String,
    language: String,
    details: Vec<String>,
    icon: String,
    /// A família de um aplicativo da Loja: é por ela que o Windows anota o uso.
    family: String,
    used: Option<(i64, Option<u32>)>,
}

impl Entry {
    fn row(self) -> Row {
        let details = self.details.into_iter().filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join(" · ");
        Row {
            key: self.key,
            cells: vec![
                self.name, self.company, self.version, self.uninstall, self.installed, self.size, self.folder, self.owner, self.bits, self.kind, self.installer, self.source, self.site, self.contact,
                self.code, self.package, self.language, details,
                // A assinatura e quem assinou: `sections::SIGNED`.
                String::new(), String::new(),
                self.used.map_or(String::new(), |(last, _)| crate::facts::when(last)),
                self.used.and_then(|(_, times)| times).map_or(String::new(), |times| thousands(u64::from(times))),
            ],
            icon: self.icon,
            group: self.group,
        }
    }
}

/// O programa de que a assinatura fala: o do próprio produto. O instalador do Windows e um
/// desenho solto não dizem nada dele.
pub fn signed(row: &Row) -> &str {
    let file = row.icon.to_lowercase();
    if file.ends_with(".exe") && !file.ends_with("\\msiexec.exe") { &row.icon } else { "" }
}

pub fn section(_: Vec<u32>) -> Data {
    let products = products();
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    // De todos, nas duas visões; de quem usa o computador; e das contas abertas agora.
    let others = person::others().into_iter().map(|(sid, _)| person::label(&sid));
    for label in ["HKLM", "HKLM32", "HKCU"].map(str::to_string).into_iter().chain(others) {
        registered(&label, &products, &mut seen, &mut entries);
    }
    entries.extend(unlisted(&products, &seen));
    entries.extend(patches(&products, &seen));
    entries.extend(store());
    let uses = crate::used::read();
    for entry in entries.iter_mut().filter(|entry| entry.group != UPDATES) {
        let icon = Some(&entry.icon).filter(|icon| !icon.to_lowercase().ends_with("\\msiexec.exe")).map_or("", |icon| icon.as_str());
        entry.used = if entry.family.is_empty() { crate::used::of(&uses, &person::expand(&entry.folder), icon, &executable_of(&entry.uninstall)) } else { crate::used::of_family(&uses, &entry.family) };
    }

    let mut data = Data::default();
    for (index, title) in GROUPS.into_iter().enumerate() {
        let mut rows: Vec<Row> = entries.iter().filter(|entry| entry.group == index).cloned().map(Entry::row).collect();
        if rows.is_empty() {
            continue;
        }
        rows.sort_by_cached_key(|row| row.cells[0].to_lowercase());
        let group = data.group(title, &[]);
        data.rows.extend(rows.into_iter().map(|row| Row { group, ..row }));
    }
    data
}

// --- A lista do registro ------------------------------------------------------------

/// A visão do registro de uma marca ("HKLM32" é a de 32 bits).
fn view(label: &str) -> REG_SAM_FLAGS {
    match label {
        "HKLM32" => KEY_WOW64_32KEY,
        "HKLM" => KEY_WOW64_64KEY,
        // O que é de cada conta não tem duas visões.
        _ => REG_SAM_FLAGS(0),
    }
}

fn registered(label: &str, products: &HashMap<String, Product>, seen: &mut HashSet<String>, out: &mut Vec<Entry>) {
    let (root, path) = person::place(label, LIST);
    let Some(list) = Key::open(root, &path, view(label)) else { return };
    let owner = match label.strip_prefix("HKU:") {
        Some(sid) => person::account(sid),
        None if label == "HKCU" => crate::elevate::owner_name(),
        None => EVERYONE.to_string(),
    };
    let bits = match label {
        "HKLM" if crate::compat::windows_64() => "64 bits",
        "HKLM" | "HKLM32" => "32 bits",
        _ => "",
    };
    for subkey in list.subkeys() {
        let Some(key) = Key::open(root, &format!("{path}\\{subkey}"), view(label)) else { continue };
        let values = Values(key.values());
        if let Some(mut entry) = listed(&subkey, &values) {
            seen.insert(subkey.to_lowercase());
            entry.key = format!("{label}\\{subkey}");
            (entry.owner, entry.bits) = (owner.clone(), bits.to_string());
            if entry.installed.is_empty() {
                // Sem a data, sabe-se que foi até a última vez em que a entrada mudou.
                entry.installed = Some(day(key.written())).filter(|day| !day.is_empty()).map_or(String::new(), |day| format!("≤ {day}"));
            }
            if let Some(product) = products.get(&subkey.to_lowercase()) {
                product.complete(&mut entry);
            }
            if let Some(file) = absent(&entry.uninstall, |file| std::path::Path::new(&*crate::compat::native(file)).exists()) {
                entry.details.insert(0, format!("{LOST}: {file}"));
            }
            out.push(entry);
        }
    }
}

/// O que abre os detalhes de uma entrada cujo desinstalador sumiu, e a de um pacote guardado.
const LOST: &str = "o desinstalador não existe mais";
const LOST_PACKAGE: &str = "o pacote guardado não existe mais: o Windows pode não conseguir desinstalar";
const EVERY_NEW: &str = "o Windows o instala para cada conta nova";

/// O programa da linha de desinstalação, se ele não existe. Só se diz isso com certeza: um
/// caminho inteiro, deste computador, e sem dúvida de onde ele acaba.
fn absent(command: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    let file = person::expand(&executable_of(command));
    let lower = file.to_lowercase();
    let whole = file.get(1..3) == Some(":\\") && !file.contains('%') && (command.trim_start().starts_with('"') || lower.ends_with(".exe"));
    // Sem aspas, "C:\A b.exe c.exe" podia ser as duas coisas; o primeiro é o que o Windows tenta.
    (whole && !exists(&file)).then_some(file)
}

// --- O tamanho da pasta, a pedido -------------------------------------------------------------

/// A pasta que vale medir: a do programa que não diz o tamanho, se é só dele e existe.
pub fn measurable(key: &str, cells: &[String]) -> String {
    let folder = person::expand(cells.get(CELL_FOLDER).map_or("", String::as_str).trim().trim_matches('"'));
    // Os aplicativos da Loja ficam numa pasta fechada até para administradores.
    if key.starts_with("loja\\") || !crate::used::own_folder(&folder.trim_end_matches('\\').to_lowercase()) { String::new() } else { folder }
}

/// Põe nas linhas o que já foi medido; `true` se algo mudou.
pub fn fill_sizes(rows: &mut [Row]) -> bool {
    let mut changed = false;
    for row in rows.iter_mut().filter(|row| row.cells.len() > CELL_SIZE && !row.cells[CELL_FOLDER].is_empty()) {
        let folder = person::expand(row.cells[CELL_FOLDER].trim().trim_matches('"'));
        let cell = match crate::accounts::measured(&folder) {
            Some(Some(size)) => thousands(size.div_ceil(1024)),
            Some(None) => "medindo…".to_string(),
            None => continue,
        };
        if row.cells[CELL_SIZE] != cell {
            row.cells[CELL_SIZE] = cell;
            changed = true;
        }
    }
    changed
}

/// Os valores de uma entrada da lista.
struct Values(Vec<(String, u32, Vec<u8>)>);

impl Values {
    fn text(&self, name: &str) -> String {
        self.0.iter().find(|(known, ..)| known.eq_ignore_ascii_case(name)).map_or(String::new(), |(_, kind, data)| reg_text(*kind, data)).trim().to_string()
    }

    /// Um número; há quem o escreva como texto.
    fn number(&self, name: &str) -> u32 {
        let (_, kind, data) = match self.0.iter().find(|(known, ..)| known.eq_ignore_ascii_case(name)) {
            Some(value) => value,
            None => return 0,
        };
        match (kind, data.first_chunk::<4>()) {
            (4, Some(bytes)) => u32::from_le_bytes(*bytes),
            _ => reg_text(*kind, data).trim().parse().unwrap_or(0),
        }
    }
}

/// Uma entrada da lista de programas; `None` se ela nem nome tem.
fn listed(subkey: &str, values: &Values) -> Option<Entry> {
    let (name, uninstall) = (values.text("DisplayName"), values.text("UninstallString"));
    if name.is_empty() {
        return None;
    }
    let (parent, release) = (values.text("ParentDisplayName"), values.text("ReleaseType"));
    let update = update_kind(&release, !parent.is_empty() || !values.text("ParentKeyName").is_empty());
    // Componentes internos e o que não tem como ser desinstalado: o Windows não mostra.
    let hidden = values.number("SystemComponent") == 1 || uninstall.is_empty();
    let msi = values.number("WindowsInstaller") == 1;
    let quiet = values.text("QuietUninstallString");
    let first = |names: &[&str]| names.iter().map(|name| values.text(name)).find(|text| !text.is_empty()).unwrap_or_default();
    Some(Entry {
        group: if update.is_some() { UPDATES } else if hidden { INTERNAL } else { PROGRAMS },
        icon: icon(&values.text("DisplayIcon"), &uninstall),
        company: values.text("Publisher"),
        version: values.text("DisplayVersion"),
        installed: install_date(&values.text("InstallDate")).unwrap_or_default(),
        size: Some(values.number("EstimatedSize")).filter(|size| *size > 0).map_or(String::new(), |size| thousands(u64::from(size))),
        folder: values.text("InstallLocation").trim_matches('"').to_string(),
        kind: update.unwrap_or(if hidden { "Componente" } else { "Programa" }).to_string(),
        installer: if msi { "Windows Installer" } else { "Próprio" }.to_string(),
        source: values.text("InstallSource"),
        site: first(&["URLInfoAbout", "HelpLink", "URLUpdateInfo"]),
        contact: first(&["Contact", "HelpTelephone"]),
        code: subkey.to_string(),
        language: language(values.number("Language")),
        details: vec![
            if parent.is_empty() { String::new() } else { format!("atualiza {parent}") },
            if values.number("NoRemove") == 1 { "não pode ser removido".to_string() } else { String::new() },
            if values.number("NoModify") == 1 { "não pode ser modificado".to_string() } else { String::new() },
            if quiet.is_empty() { String::new() } else { format!("desinstala sem perguntar: {quiet}") },
            values.text("Comments").split_whitespace().collect::<Vec<_>>().join(" "),
        ],
        name,
        uninstall,
        ..Default::default()
    })
}

/// O tipo de uma atualização; `None` se a entrada é de um programa.
fn update_kind(release: &str, child: bool) -> Option<&'static str> {
    match release.to_lowercase().replace(' ', "").as_str() {
        "securityupdate" => Some("Atualização de segurança"),
        "servicepack" => Some("Service pack"),
        "update" | "hotfix" | "updaterollup" => Some("Atualização"),
        _ => child.then_some("Atualização"),
    }
}

/// O ícone declarado ("arquivo,índice") ou, na falta, o do próprio desinstalador.
fn icon(declared: &str, uninstall: &str) -> String {
    let declared = declared.trim().trim_matches('"');
    let declared = declared.rsplit_once(',').map_or(declared, |(file, index)| {
        if index.trim().trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) { file } else { declared }
    });
    if !declared.is_empty() {
        expand(declared.trim_matches('"'))
    } else if uninstall.to_lowercase().starts_with("msiexec") {
        format!("{}\\System32\\msiexec.exe", windows_directory())
    } else {
        executable_of(uninstall)
    }
}

/// "20261224" em "24/12/2026". Há quem escreva no formato do lugar, que não se adivinha.
fn install_date(text: &str) -> Option<String> {
    let text = text.trim();
    if text.len() != 8 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let (year, month, day) = (&text[..4], &text[4..6], &text[6..]);
    (("1990"..="2100").contains(&year) && ("01"..="12").contains(&month) && ("01"..="31").contains(&day)).then(|| format!("{day}/{month}/{year}"))
}

/// Só o dia de um FILETIME.
fn day(time: i64) -> String {
    process::local_time(time).split(' ').next().unwrap_or("").to_string()
}

/// O nome de um idioma do Windows (1046 = português do Brasil).
fn language(id: u32) -> String {
    /// `LOCALE_SLOCALIZEDDISPLAYNAME`.
    const NAME: u32 = 2;
    let mut buf = [0u16; 128];
    // Um pacote pode dizer vários idiomas, e só o primeiro vem no número.
    let len = if id == 0 { 0 } else { unsafe { GetLocaleInfoW(id, NAME, Some(&mut buf)) } };
    if len > 1 { String::from_utf16_lossy(&buf[..len as usize - 1]) } else { String::new() }
}

// --- O cadastro do Windows Installer --------------------------------------------------

/// Um produto do Windows Installer, e a conta de que ele é (`None` = de todos).
#[derive(Default, Clone)]
struct Product {
    code: String,
    sid: Option<String>,
    name: String,
    publisher: String,
    version: String,
    date: String,
    folder: String,
    source: String,
    file: String,
    site: String,
    /// O pacote guardado em `C:\Windows\Installer`, sem o qual não há como desinstalar.
    package: String,
    language: String,
    transforms: String,
    twin: bool,
}

impl Product {
    /// O que a lista do registro não diz.
    fn complete(&self, entry: &mut Entry) {
        let fill = |to: &mut String, from: &str| {
            if to.is_empty() {
                *to = from.to_string();
            }
        };
        fill(&mut entry.folder, &self.folder);
        fill(&mut entry.source, &self.source);
        fill(&mut entry.site, &self.site);
        fill(&mut entry.language, &self.language);
        entry.package = self.package.clone();
        entry.details.push(if self.file.is_empty() { String::new() } else { format!("instalado de {}", self.file) });
        entry.details.push(if self.transforms.is_empty() { String::new() } else { format!("com as transformações {}", self.transforms) });
        entry.details.push(if self.twin { "instalado mais de uma vez".to_string() } else { String::new() });
        if !self.package.is_empty() && !std::path::Path::new(&*crate::compat::native(&self.package)).is_file() {
            entry.details.push(LOST_PACKAGE.to_string());
        }
    }
}

/// O tamanho de um código entre chaves, com o zero do fim.
const CODE: usize = 39;
/// As três formas de instalar: de uma conta (com ou sem um administrador) e de todos.
const ANY: u32 = 7;
const MACHINE: i32 = 4;
const MORE: u32 = 234;
/// "S-1-1-0": as de todas as contas, que só um administrador vê.
const ALL_ACCOUNTS: &str = "s-1-1-0";

fn read(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|unit| *unit == 0).unwrap_or(buf.len())])
}

/// Um dado que se pergunta com um espaço para a resposta, e de novo se ela não coube.
fn property(ask: impl Fn(*mut u16, *mut u32) -> u32) -> String {
    let mut buf = vec![0u16; 512];
    for _ in 0..3 {
        let mut len = buf.len() as u32;
        match ask(buf.as_mut_ptr(), &mut len) {
            0 => return read(&buf),
            MORE => buf = vec![0u16; len as usize + 1],
            _ => break,
        }
    }
    String::new()
}

/// Os produtos do Windows Installer, pelo código em minúsculas.
fn products() -> HashMap<String, Product> {
    let mut out = HashMap::new();
    let Some(crate::compat::Installer { products: list, product: ask, .. }) = crate::compat::installer() else { return out };
    for accounts in [Some(ALL_ACCOUNTS), None] {
        let accounts = accounts.map(wide);
        for index in 0..20_000 {
            let (mut code, mut sid, mut context, mut len) = ([0u16; CODE], [0u16; 256], 0i32, 256u32);
            // SAFETY: os espaços têm o tamanho que a função pede.
            let status = unsafe { list(PCWSTR::null(), accounts.as_ref().map_or(PCWSTR::null(), |sid| PCWSTR(sid.as_ptr())), ANY, index, code.as_mut_ptr(), &mut context, sid.as_mut_ptr(), &mut len) };
            if status != 0 {
                break;
            }
            let sid = Some(read(&sid)).filter(|sid| context != MACHINE && !sid.is_empty());
            let (wide_code, wide_sid) = (wide(&read(&code)), sid.as_deref().map(wide));
            let get = |name: &str| {
                let name = wide(name);
                property(|buf, len| unsafe { ask(PCWSTR(wide_code.as_ptr()), wide_sid.as_ref().map_or(PCWSTR::null(), |sid| PCWSTR(sid.as_ptr())), context, PCWSTR(name.as_ptr()), buf, len) })
            };
            let product = Product {
                code: read(&code),
                name: get("InstalledProductName"),
                publisher: get("Publisher"),
                version: get("VersionString"),
                date: get("InstallDate"),
                folder: get("InstallLocation"),
                source: get("InstallSource"),
                file: get("PackageName"),
                site: get("URLInfoAbout"),
                package: get("LocalPackage"),
                language: language(get("Language").parse().unwrap_or(0)),
                transforms: get("Transforms").trim_matches(['@', '|', ';', ':']).to_string(),
                twin: get("InstanceType") == "1",
                sid,
            };
            out.entry(product.code.to_lowercase()).or_insert(product);
        }
        // Quem não é administrador só vê as suas: aí vale a segunda pergunta.
        if !out.is_empty() {
            break;
        }
    }
    out
}

fn owner_of(sid: &Option<String>) -> String {
    sid.as_deref().map_or(EVERYONE.to_string(), person::account)
}

/// Os produtos que o Windows Installer conhece e que não têm entrada na lista.
fn unlisted(products: &HashMap<String, Product>, seen: &HashSet<String>) -> Vec<Entry> {
    let mut out = Vec::new();
    for (code, product) in products.iter().filter(|(code, _)| !seen.contains(*code)) {
        let mut entry = Entry {
            key: format!("msi\\{code}"),
            group: INTERNAL,
            name: if product.name.is_empty() { product.code.clone() } else { product.name.clone() },
            company: product.publisher.clone(),
            version: product.version.clone(),
            uninstall: format!("msiexec.exe /x {}", product.code),
            installed: install_date(&product.date).unwrap_or_default(),
            owner: owner_of(&product.sid),
            kind: "Componente".to_string(),
            installer: "Windows Installer".to_string(),
            code: product.code.clone(),
            icon: format!("{}\\System32\\msiexec.exe", windows_directory()),
            ..Default::default()
        };
        entry.details.push("sem entrada na lista de programas".to_string());
        product.complete(&mut entry);
        out.push(entry);
    }
    out
}

/// As atualizações que o Windows Installer aplicou aos produtos dele.
fn patches(products: &HashMap<String, Product>, seen: &HashSet<String>) -> Vec<Entry> {
    /// Aplicadas, substituídas, obsoletas e só registradas.
    const ANY_STATE: u32 = 15;
    let mut out: Vec<Entry> = Vec::new();
    let Some(crate::compat::Installer { patches: list, patch: ask, .. }) = crate::compat::installer() else { return out };
    for accounts in [Some(ALL_ACCOUNTS), None] {
        let accounts = accounts.map(wide);
        for index in 0..20_000 {
            let (mut code, mut target, mut sid, mut context, mut len) = ([0u16; CODE], [0u16; CODE], [0u16; 256], 0i32, 256u32);
            // SAFETY: os espaços têm o tamanho que a função pede.
            let status = unsafe {
                list(PCWSTR::null(), accounts.as_ref().map_or(PCWSTR::null(), |sid| PCWSTR(sid.as_ptr())), ANY, ANY_STATE, index, code.as_mut_ptr(), target.as_mut_ptr(), &mut context, sid.as_mut_ptr(), &mut len)
            };
            if status != 0 {
                break;
            }
            let (code, target) = (read(&code), read(&target));
            // As do Office e outras também têm entrada na lista, com o código no nome.
            if seen.iter().any(|known| known.contains(&code.to_lowercase())) {
                continue;
            }
            let sid = Some(read(&sid)).filter(|sid| context != MACHINE && !sid.is_empty());
            let (wide_code, wide_target, wide_sid) = (wide(&code), wide(&target), sid.as_deref().map(wide));
            let get = |name: &str| {
                let name = wide(name);
                property(|buf, len| unsafe { ask(PCWSTR(wide_code.as_ptr()), PCWSTR(wide_target.as_ptr()), wide_sid.as_ref().map_or(PCWSTR::null(), |sid| PCWSTR(sid.as_ptr())), context, PCWSTR(name.as_ptr()), buf, len) })
            };
            let product = products.get(&target.to_lowercase());
            let name = get("DisplayName");
            out.push(Entry {
                key: format!("patch\\{code}{target}"),
                group: UPDATES,
                name: if name.is_empty() { code.clone() } else { name },
                company: product.map_or(String::new(), |product| product.publisher.clone()),
                // Só o que o próprio pacote diz que sabe desfazer.
                uninstall: if get("Uninstallable") == "1" { format!("msiexec.exe /package {target} /uninstall {code}") } else { String::new() },
                installed: install_date(&get("InstallDate")).unwrap_or_default(),
                owner: owner_of(&sid),
                kind: "Atualização".to_string(),
                installer: "Windows Installer".to_string(),
                site: get("MoreInfoURL"),
                package: get("LocalPackage"),
                icon: format!("{}\\System32\\msiexec.exe", windows_directory()),
                details: vec![
                    product.map_or(String::new(), |product| format!("atualiza {}", product.name)),
                    match get("State").as_str() {
                        "2" => "substituída por outra",
                        "4" => "obsoleta",
                        "8" => "registrada, mas não aplicada",
                        _ => "",
                    }
                    .to_string(),
                ],
                code,
                ..Default::default()
            });
        }
        if !out.is_empty() {
            break;
        }
    }
    out
}

// --- Aplicativos da Loja ------------------------------------------------------------------

/// Um pacote da Loja (ou do próprio Windows, no mesmo formato).
#[derive(Clone, Default, Debug)]
pub struct Package {
    pub family: String,
    pub full: String,
    pub name: String,
    pub publisher: String,
    pub folder: String,
    /// Uma biblioteca de que outros precisam, ou só os textos e imagens de um deles.
    pub framework: bool,
    pub resource: bool,
    version: String,
    bits: &'static str,
    installed: String,
    origin: &'static str,
    developer: bool,
    description: String,
}

/// Quem responde pelos pacotes (Windows 8 em diante). O COM da thread sai junto.
struct Manager {
    manager: Option<PackageManager>,
    initialized: bool,
}

impl Manager {
    fn new() -> Self {
        /// `IActivationFactory`: a fábrica de um objeto sem argumentos.
        const ACTIVATION: GUID = GUID::from_u128(0x00000035_0000_0000_c000_000000000046);
        // SAFETY: par com o CoUninitialize do Drop.
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let manager = crate::compat::winrt_factory("Windows.Management.Deployment.PackageManager", &ACTIVATION).and_then(|factory| {
            // SAFETY: a fábrica veio com a interface pedida, cujo único método próprio, o
            // sétimo da tabela, cria o objeto.
            unsafe {
                let factory = IInspectable::from_raw(factory);
                let activate = *(*(factory.as_raw() as *const *const usize)).add(6);
                let activate: unsafe extern "system" fn(*mut std::ffi::c_void, *mut *mut std::ffi::c_void) -> windows::core::HRESULT = std::mem::transmute(activate);
                let mut made = std::ptr::null_mut();
                if activate(factory.as_raw(), &mut made).is_err() || made.is_null() {
                    return None;
                }
                IInspectable::from_raw(made).cast().ok()
            }
        });
        Self { manager, initialized }
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.manager = None;
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

/// Os pacotes de quem usa o computador.
pub fn packages() -> Vec<Package> {
    let made = Manager::new();
    let Some(manager) = &made.manager else { return Vec::new() };
    let Ok(list) = manager.FindPackagesByUserSecurityId(&HSTRING::from(crate::elevate::person_sid())) else { return Vec::new() };
    list.into_iter().filter_map(|package| package_of(&package)).collect()
}

fn package_of(package: &StorePackage) -> Option<Package> {
    let id = package.Id().ok()?;
    let text = |text: windows::core::Result<HSTRING>| text.map_or(String::new(), |text| text.to_string_lossy());
    let full = text(id.FullName());
    let short = text(id.Name());
    Some(Package {
        family: text(id.FamilyName()),
        // Um nome que não se resolve volta como referência ("ms-resource:…").
        name: Some(text(package.DisplayName())).filter(|name| !name.trim().is_empty() && !name.starts_with("ms-resource:")).unwrap_or(short),
        publisher: Some(text(package.PublisherDisplayName())).filter(|name| !name.trim().is_empty() && !name.starts_with("ms-resource:")).unwrap_or_else(|| common_name(&text(id.Publisher()))),
        folder: Some(text(package.InstalledPath())).filter(|folder| !folder.is_empty()).unwrap_or_else(|| folder_of(&full)),
        framework: package.IsFramework().unwrap_or(false),
        resource: package.IsResourcePackage().unwrap_or(false),
        version: id.Version().map_or(String::new(), |v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision)),
        bits: match id.Architecture() {
            Ok(ProcessorArchitecture::X64) => "64 bits",
            Ok(ProcessorArchitecture::X86 | ProcessorArchitecture::X86OnArm64) => "32 bits",
            Ok(ProcessorArchitecture::Arm64) => "ARM de 64 bits",
            Ok(ProcessorArchitecture::Arm) => "ARM de 32 bits",
            Ok(ProcessorArchitecture::Neutral) => "32 e 64 bits",
            _ => "",
        },
        installed: package.InstalledDate().map_or(String::new(), |date| day(date.universal_time)),
        origin: match package.SignatureKind() {
            Ok(PackageSignatureKind::Store) => "Loja",
            Ok(PackageSignatureKind::System) => "Windows",
            Ok(PackageSignatureKind::Developer) => "Desenvolvedor",
            Ok(PackageSignatureKind::Enterprise) => "Empresa",
            Ok(PackageSignatureKind::None) => "Sem assinatura",
            _ => "",
        },
        developer: package.IsDevelopmentMode().unwrap_or(false),
        description: Some(text(package.Description())).filter(|text| !text.starts_with("ms-resource:")).unwrap_or_default(),
        full,
    })
}

/// "CN=Empresa, O=…" em "Empresa".
fn common_name(publisher: &str) -> String {
    publisher.split(',').find_map(|part| part.trim().strip_prefix("CN=")).unwrap_or(publisher).trim_matches('"').to_string()
}

/// Onde o Windows põe o que vem da Loja; só vale se a pasta existe.
fn folder_of(full: &str) -> String {
    let folder = expand(&format!("%ProgramFiles%\\WindowsApps\\{full}"));
    if !full.is_empty() && std::path::Path::new(&*crate::compat::native(&folder)).is_dir() { folder } else { String::new() }
}

fn store() -> Vec<Entry> {
    let made = Manager::new();
    let Some(manager) = &made.manager else { return Vec::new() };
    let own = crate::elevate::person_sid();
    // Todos, com de quem é cada um, só para administradores; senão, os da pessoa.
    let everyone: Vec<Package> = manager.FindPackages().map_or(Vec::new(), |list| list.into_iter().filter_map(|package| package_of(&package)).collect());
    let shared = !everyone.is_empty();
    let mut seen = HashSet::new();
    let mut list = if shared { everyone } else { packages() };
    // Os que cada conta nova recebe (Windows 10 em diante, só para administradores).
    let given: Vec<Package> = manager.FindProvisionedPackages().map_or(Vec::new(), |list| list.into_iter().filter_map(|package| package_of(&package)).collect());
    let families: HashSet<String> = given.iter().map(|package| package.family.to_lowercase()).collect();
    list.extend(given.into_iter().filter(|package| !package.family.is_empty()));
    list.into_iter()
        .filter(|package| seen.insert(package.full.to_lowercase()))
        .map(|package| {
            let mut sids: Vec<String> = Vec::new();
            if shared && let Ok(users) = manager.FindUsers(&HSTRING::from(package.full.as_str())) {
                sids = users.into_iter().filter_map(|user| Some(user.UserSecurityId().ok()?.to_string_lossy())).collect();
            }
            sids.sort_by_key(|sid| !sid.eq_ignore_ascii_case(&own));
            let owner = match sids.is_empty() {
                true if shared => "nenhuma conta".to_string(),
                true => crate::elevate::owner_name(),
                false => sids.iter().map(|sid| person::account(sid)).collect::<Vec<_>>().join(", "),
            };
            let part = package.framework || package.resource;
            Entry {
                key: format!("loja\\{}", package.full),
                group: if part { INTERNAL } else { STORE },
                name: package.name,
                company: package.publisher,
                version: package.version,
                installed: package.installed,
                folder: package.folder,
                owner,
                bits: package.bits.to_string(),
                kind: if package.framework { "Biblioteca da Loja" } else if package.resource { "Textos e imagens de um aplicativo" } else { "Aplicativo da Loja" }.to_string(),
                installer: "Loja".to_string(),
                source: package.origin.to_string(),
                code: package.full,
                details: vec![if !part && families.contains(&package.family.to_lowercase()) { EVERY_NEW.to_string() } else { String::new() }, if package.developer { "em desenvolvimento".to_string() } else { String::new() }, package.description.split_whitespace().collect::<Vec<_>>().join(" ")],
                family: package.family,
                ..Default::default()
            }
        })
        .collect()
}

// --- Filtros --------------------------------------------------------------------------------

/// O que o Windows não mostra na lista dele.
pub fn internal(row: &Row) -> bool {
    row.cells.get(CELL_KIND).is_some_and(|kind| matches!(kind.as_str(), "Componente" | "Biblioteca da Loja" | "Textos e imagens de um aplicativo"))
}

fn told(row: &Row, notes: &[&str]) -> bool {
    row.cells.get(CELL_DETAILS).is_some_and(|details| notes.iter().any(|note| details.contains(note)))
}

/// O desinstalador, ou o pacote de que ele depende, não existe mais.
pub fn stuck(row: &Row) -> bool {
    told(row, &[LOST, LOST_PACKAGE])
}

pub fn provisioned(row: &Row) -> bool {
    told(row, &[EVERY_NEW])
}

/// Usado, mas não nos últimos noventa dias. De quem o Windows nada anotou, não se afirma nada.
pub fn unused(row: &Row) -> bool {
    let Some(date) = row.cells.get(CELL_USED).and_then(|text| text.split(' ').next()).filter(|date| !date.is_empty()) else { return false };
    sortable(date) < sortable(&day(crate::metrics::filetime_now() - 90 * 24 * 3600 * 10_000_000))
}

/// "24/12/2026" em "20261224".
fn sortable(date: &str) -> String {
    date.split('/').rev().collect()
}

/// Instalado (ou mudado, quando não há a data) nos últimos trinta dias.
pub fn recent(row: &Row) -> bool {
    let Some(date) = row.cells.get(CELL_DATE).map(|date| date.trim_start_matches("≤ ")).filter(|date| !date.is_empty()) else { return false };
    sortable(date) >= sortable(&day(crate::metrics::filetime_now() - 30 * 24 * 3600 * 10_000_000))
}

// --- Ações ----------------------------------------------------------------------------------

/// As partes da chave de uma linha que mora na lista do registro ("HKLM32\nome").
fn parts(key: &str) -> Option<(&str, &str)> {
    key.split_once('\\').filter(|(label, subkey)| (label.starts_with("HKLM") || *label == "HKCU" || label.starts_with("HKU:")) && !subkey.is_empty())
}

/// O caminho da entrada, como o Editor do Registro o escreve; `None` se ela não está lá.
pub fn registry_path(key: &str) -> Option<String> {
    let (label, subkey) = parts(key)?;
    let list = if label == "HKLM32" { LIST.replacen("Software\\", "Software\\WOW6432Node\\", 1) } else { LIST.to_string() };
    Some(person::shown(label, &format!("{list}\\{subkey}")))
}

/// Um dado da entrada (InstallLocation, ModifyPath…).
pub fn value(key: &str, name: &str) -> String {
    let Some((label, subkey)) = parts(key) else { return String::new() };
    let (root, path) = person::place(label, &format!("{LIST}\\{subkey}"));
    let raw = Key::open(root, &path, view(label)).and_then(|key| key.value(name)).map_or(String::new(), |(kind, data)| reg_text(kind, &data));
    person::expand(&raw)
}

/// Tira a entrada da lista de programas instalados. O programa em si não é
/// desinstalado: serve para as entradas que sobraram de um programa que já
/// não existe.
pub fn remove(key: &str) -> Result<(), String> {
    // Sem nome, apagaria a lista inteira.
    let (label, subkey) = parts(key).ok_or("Entrada sem nome.")?;
    let (root, path) = person::place(label, LIST);
    // DELETE (0x10000) para apagar a subchave.
    let access = REG_SAM_FLAGS(0x0001_0000) | KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE | KEY_SET_VALUE | view(label);
    let mut handle = HKEY::default();
    let status = unsafe { RegOpenKeyExW(root, PCWSTR(wide(&path).as_ptr()), None, access, &mut handle) };
    if status.is_err() {
        return Err(crate::autoruns::explain(status.0));
    }
    let list = Key::own(handle);
    let status = unsafe { RegDeleteTreeW(list.raw(), PCWSTR(wide(subkey).as_ptr())) };
    if status.is_err() { Err(crate::autoruns::explain(status.0)) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(list: &[(&str, &str)], numbers: &[(&str, u32)]) -> Values {
        let text = |text: &str| text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let texts = list.iter().map(|(name, value)| (name.to_string(), 1, text(value)));
        Values(texts.chain(numbers.iter().map(|(name, value)| (name.to_string(), 4, value.to_le_bytes().to_vec()))).collect())
    }

    #[test]
    fn uma_entrada_da_lista() {
        let entry = listed("X", &values(&[("DisplayName", "Editor"), ("UninstallString", r#""C:\X\u.exe" /s"#), ("InstallDate", "20261224"), ("InstallLocation", r#""C:\X""#)], &[("EstimatedSize", 214_332), ("WindowsInstaller", 1), ("NoModify", 1)])).unwrap();
        assert_eq!((entry.group, entry.kind.as_str(), entry.installer.as_str()), (PROGRAMS, "Programa", "Windows Installer"));
        assert_eq!((entry.installed.as_str(), entry.size.as_str(), entry.folder.as_str()), ("24/12/2026", "214.332", r"C:\X"));
        assert_eq!((entry.icon.clone(), entry.row().cells.len()), (r"C:\X\u.exe".to_string(), CELLS));
        // Sem nome não é uma entrada; sem desinstalador, ou marcada, o Windows a esconde.
        assert!(listed("X", &values(&[("UninstallString", "a.exe")], &[])).is_none());
        assert_eq!(listed("X", &values(&[("DisplayName", "A")], &[])).unwrap().group, INTERNAL);
        assert_eq!(listed("X", &values(&[("DisplayName", "A"), ("UninstallString", "a.exe")], &[("SystemComponent", 1)])).unwrap().group, INTERNAL);
        let update = listed("X", &values(&[("DisplayName", "A"), ("UninstallString", "a.exe"), ("ParentKeyName", "B"), ("ParentDisplayName", "Editor"), ("ReleaseType", "Security Update")], &[("SystemComponent", 1)])).unwrap();
        assert_eq!((update.group, update.kind.as_str(), update.details[0].as_str()), (UPDATES, "Atualização de segurança", "atualiza Editor"));
    }

    #[test]
    fn desinstalador_que_sumiu() {
        let gone = |command: &str| absent(command, |_| false);
        assert_eq!(gone(r#""C:\X y\u.exe" /s"#).as_deref(), Some(r"C:\X y\u.exe"));
        assert_eq!(gone(r"C:\X y\u.exe /s").as_deref(), Some(r"C:\X y\u.exe"));
        for unsure in ["MsiExec.exe /X{0}", r"C:\X y\u.cmd /s", "", r"\\pc\x\u.exe", "u.exe"] {
            assert_eq!(gone(unsure), None, "{unsure}");
        }
        assert_eq!(absent(r"C:\X\u.exe", |_| true), None);
    }

    #[test]
    fn uso_nos_filtros() {
        let row = |last: i64| Entry { used: Some((last, Some(1500))), details: vec![format!("{LOST}: C:\\u.exe")], ..Default::default() }.row();
        let now = crate::metrics::filetime_now();
        const DAY: i64 = 24 * 3600 * 10_000_000;
        assert!(unused(&row(now - 100 * DAY)) && !unused(&row(now - 10 * DAY)) && !unused(&Entry::default().row()));
        assert!(stuck(&row(now)) && !stuck(&Entry::default().row()) && !provisioned(&row(now)));
        assert_eq!(row(now).cells[21], "1.500");
    }

    #[test]
    fn tamanho_a_pedido() {
        let folder = std::env::temp_dir().join(format!("medir-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a"), vec![0u8; 3000]).unwrap();
        let mut rows = [Entry { folder: folder.to_string_lossy().into_owned(), ..Default::default() }.row()];
        assert!(!fill_sizes(&mut rows), "ninguém pediu");
        crate::accounts::measure(&rows[0].cells[CELL_FOLDER]);
        for _ in 0..100 {
            fill_sizes(&mut rows);
            if rows[0].cells[CELL_SIZE] == "3" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(rows[0].cells[CELL_SIZE], "3");
        let _ = std::fs::remove_dir_all(folder);
        let cells = |folder: &str| Entry { folder: folder.into(), ..Default::default() }.row().cells;
        assert_eq!((measurable("HKLM\\x", &cells("C:\\Jogo")).as_str(), measurable("HKLM\\x", &cells("C:\\Windows")).as_str(), measurable("loja\\x", &cells("C:\\Jogo")).as_str()), ("C:\\Jogo", "", ""));
    }

    #[test]
    fn data_da_instalacao() {
        assert_eq!(install_date("20261224").as_deref(), Some("24/12/2026"));
        for wrong in ["", "12/24/2026", "20261324", "20260100", "24122026", "2026122é"] {
            assert_eq!(install_date(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn icone_e_tipo() {
        assert_eq!(icon(r#""C:\X\a.exe",-101"#, ""), r"C:\X\a.exe");
        assert_eq!(icon(r"C:\X, Y\a.exe", ""), r"C:\X, Y\a.exe");
        assert!(icon("", "MsiExec.exe /I{0}").ends_with("msiexec.exe"));
        assert_eq!((update_kind("Service Pack", false), update_kind("", true), update_kind("Retail", false)), (Some("Service pack"), Some("Atualização"), None));
        assert_eq!((common_name("CN=\"Loja X\", O=Y"), common_name("Y")), ("Loja X".to_string(), "Y".to_string()));
    }

    #[test]
    fn a_chave_diz_onde_a_entrada_mora() {
        assert_eq!(registry_path("HKLM32\\X").as_deref(), Some(r"HKEY_LOCAL_MACHINE\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\X"));
        assert_eq!(registry_path("HKU:S-1-5-21-9\\X").as_deref(), Some(r"HKEY_USERS\S-1-5-21-9\Software\Microsoft\Windows\CurrentVersion\Uninstall\X"));
        for other in ["loja\\X", "patch\\X", "msi\\X", "HKLM\\", "HKLM"] {
            assert_eq!(registry_path(other), None, "{other}");
            assert!(remove(other).is_err());
        }
    }

    #[test]
    fn programas_desta_maquina() {
        let data = section(Vec::new());
        assert!(data.rows.iter().all(|row| row.cells.len() == CELLS && row.group < data.groups.len()));
        for row in data.rows.iter().take(40) {
            println!("{} | {}", data.groups[row.group], row.cells.join(" | "));
        }
        println!("{:?}", packages().iter().take(5).collect::<Vec<_>>());
    }
}
