//! O que a página dos drivers mostra além da lista deles: como cada arquivo foi feito, que
//! dispositivos o usam, os filtros das classes, os dispositivos, os pacotes guardados e a
//! memória do núcleo por etiqueta.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::cell::Shared;
use crate::config::name_of;
use crate::hardware::devices::{self, Device};
use crate::image;
use crate::pages::*;
use crate::reg::Key;
use crate::sys::{self, u16_at, u32_at, windows};
use crate::text::*;
use crate::win::*;

/// A primeira das colunas que só esta parte preenche; ver `More::cells`.
pub const MODEL: usize = 29;
/// Os assuntos da página, na ordem em que aparecem.
pub const SUBJECTS: [&str; 7] = ["Resumo", "Drivers", "Filtros das classes de dispositivos", "Dispositivos com problema", "Dispositivos", "Pacotes de driver", "Memória do núcleo por etiqueta"];

// --- O arquivo ---------------------------------------------------------------------------

/// Um arquivo de driver maior que isto não é desta época: lê-se só o começo.
const MOST: usize = 4 << 20;

/// A biblioteca do núcleo e o modelo de quem a usa.
const MODELS: [(&str, &str); 16] = [
    ("wdfldr.sys", "KMDF"),
    ("fltmgr.sys", "Minifiltro"),
    ("ndis.sys", "NDIS"),
    ("storport.sys", "Storport"),
    ("scsiport.sys", "SCSIPort"),
    ("portcls.sys", "PortCls"),
    ("drmk.sys", "DRMK"),
    ("ks.sys", "Kernel Streaming"),
    ("videoprt.sys", "VideoPort"),
    ("hidclass.sys", "HID"),
    ("hidparse.sys", "HID"),
    ("usbd.sys", "USB"),
    ("usbport.sys", "USB"),
    ("bthport.sys", "Bluetooth"),
    ("fwpkclnt.sys", "WFP"),
    ("tdi.sys", "TDI"),
];

/// Uma parte do arquivo: onde fica na memória, o tamanho lá, onde fica no arquivo, o tamanho
/// nele e o que se pode fazer com ela.
type Part = [u32; 5];

/// O cabeçalho de um PE: onde começam as informações dele e as partes.
fn parts(d: &[u8]) -> Option<(usize, Vec<Part>)> {
    let at = u32_at(d, 0x3C) as usize;
    if d.get(..2) != Some(b"MZ") || d.get(at..at.checked_add(4)?) != Some(b"PE\0\0") {
        return None;
    }
    let table = at + 24 + u16_at(d, at + 20) as usize;
    let count = (u16_at(d, at + 6) as usize).min(96);
    let list = d.get(table..table + count * 40)?.chunks_exact(40).map(|s| [u32_at(s, 12), u32_at(s, 8).max(u32_at(s, 16)), u32_at(s, 20), u32_at(s, 16), u32_at(s, 36)]).collect();
    Some((at, list))
}

/// Com que modelo o driver foi feito, pelas bibliotecas que chama.
fn models(d: &[u8]) -> String {
    let at = u32_at(d, 0x3C) as usize;
    if d.get(..2) == Some(b"MZ") && matches!(d.get(at..at.saturating_add(2)), Some(b"LE" | b"LX")) {
        return "VxD".into();
    }
    let Some((at, parts)) = parts(d) else { return String::new() };
    let wide = u16_at(d, at + 24) == 0x20B;
    let place = |at: u32| parts.iter().find(|p| at >= p[0] && at - p[0] < p[1]).map(|p| (at - p[0] + p[2]) as usize);
    let text = |at: u32| {
        let rest = place(at).and_then(|at| d.get(at..)).unwrap_or(&[]);
        from_page(&rest[..rest.iter().take(128).position(|b| *b == 0).unwrap_or(0)])
    };
    let folder = at + 24 + if wide { 112 } else { 96 } + 8;
    let Some(table) = Some(u32_at(d, folder)).filter(|at| *at != 0).and_then(place) else { return String::new() };
    let (mut libraries, mut stacked) = (Vec::new(), false);
    for one in d.get(table..).unwrap_or(&[]).chunks_exact(20).take(256) {
        if u32_at(one, 12) == 0 {
            break;
        }
        libraries.push(text(u32_at(one, 12)).to_ascii_lowercase());
        let list = Some(u32_at(one, 0)).filter(|at| *at != 0).unwrap_or(u32_at(one, 16));
        let Some(list) = place(list) else { continue };
        let step = if wide { 8 } else { 4 };
        for index in 0..4096 {
            let entry = u32_at(d, list + index * step);
            let by_number = u32_at(d, list + index * step + step - 4) >> 31 != 0;
            if entry == 0 {
                break;
            }
            stacked |= !by_number && matches!(text(entry.saturating_add(2)).as_str(), "IoAttachDeviceToDeviceStack" | "IoAttachDeviceToDeviceStackSafe");
        }
    }
    let mut out: Vec<String> = Vec::new();
    for (library, model) in MODELS {
        if libraries.iter().any(|name| name == library) && !out.iter().any(|known| known == model) {
            out.push(model.into());
        }
    }
    if out.is_empty() && libraries.iter().any(|name| name == "ntoskrnl.exe") {
        out.push(if stacked { "WDM".into() } else { tr("Nativo (kernel)") });
    }
    out.join(", ")
}

/// O modelo de um arquivo, lembrado enquanto ele não mudar: tirá-lo é ler o arquivo inteiro.
fn model_of(path: &str) -> String {
    static KEPT: Shared<Vec<(String, (u64, u32), String)>> = Shared::new(Vec::new());
    if !sys::at_hand(path) {
        return String::new();
    }
    let Some(stamp) = sys::stamp_of(path) else { return String::new() };
    let key = path.to_uppercase();
    if let Some(found) = KEPT.with(|all| all.iter().find(|(known, when, _)| *known == key && *when == stamp).map(|(.., text)| text.clone())) {
        return found;
    }
    let found = models(&image::head(path, (stamp.1 as usize).min(MOST)));
    KEPT.with(|all| {
        all.retain(|(known, ..)| *known != key);
        all.push((key, stamp, found.clone()));
    });
    found
}

// --- O que se acrescenta a cada linha --------------------------------------------------------

/// As colunas do fim da página, na ordem delas.
#[derive(Default)]
pub struct More {
    pub models: String,
    pub users: Vec<String>,
    pub package: String,
    pub built: Option<u64>,
    pub oldest: String,
    pub original: String,
    pub copyright: String,
    pub provider: String,
    pub bus: String,
    pub place: String,
    pub parent: String,
    pub filters: String,
    pub hardware: String,
    pub compatible: String,
    pub chosen: String,
    pub section: String,
    pub id: String,
    pub accepts: String,
    pub power: &'static str,
    pub wake: &'static str,
    /// A memória de uma etiqueta: a que não vai para o disco, a que vai, os pedidos e o quanto cresceu.
    pub pool: Option<[u64; 4]>,
}

impl More {
    /// O que o arquivo de um driver diz de si.
    pub fn of(path: &str) -> Self {
        let file = sys::file(path);
        if file.modified.is_none() {
            return Self::default();
        }
        Self { models: model_of(path), built: image::built(path), oldest: image::oldest_text(image::about(path).1), original: file.original, copyright: file.copyright, ..Self::default() }
    }

    pub fn cells(self) -> Vec<Cell> {
        let mut out = vec![
            t(self.models),
            valued(counted(&self.users), self.users.len()),
            t(self.package),
            when(self.built),
            t(self.oldest),
            t(self.original),
            t(self.copyright),
            t(self.provider),
            t(self.bus),
            t(self.place),
            t(self.parent),
            t(self.filters),
            t(self.hardware),
            t(self.compatible),
            t(self.chosen),
            t(self.section),
            t(self.id),
            t(self.accepts),
            t(tr(self.power)),
            t(tr(self.wake)),
        ];
        out.extend(match self.pool {
            Some([fixed, paged, open, grown]) => [n(fixed.div_ceil(1024)), n(paged.div_ceil(1024)), n(open), n(grown.div_ceil(1024))],
            None => core::array::from_fn(|_| t("")),
        });
        out
    }
}

/// Vários nomes numa célula: os repetidos uma vez só, com a conta, e no máximo uma dúzia.
fn counted(names: &[String]) -> String {
    let mut found: Vec<(&String, u32)> = Vec::new();
    for name in names {
        match found.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => found.push((name, 1)),
        }
    }
    let more = found.len() > 12;
    found.truncate(12);
    let list: Vec<String> = found.into_iter().map(|(name, count)| if count == 1 { name.clone() } else { format!("{name} (x{count})") }).collect();
    list.join(", ") + if more { ", ..." } else { "" }
}

// --- Os dispositivos ---------------------------------------------------------------------------

/// Um dispositivo com o que o registro diz do driver dele.
struct Used {
    device: Device,
    /// Os arquivos ou serviços que cuidam dele, em minúsculas e sem a extensão.
    drivers: Vec<String>,
    package: String,
}

fn stem(name: &str) -> String {
    let name = name_of(name.trim().trim_start_matches('*')).to_ascii_lowercase();
    name.split('.').next().unwrap_or("").to_string()
}

/// Uma lista do registro; o 95, 98 e Me a guardam num texto só, com vírgulas.
fn list(key: &Key, name: &str) -> Vec<String> {
    let found = key.list(name);
    let parts = found.iter().flat_map(|text| text.split(',')).map(str::trim).filter(|text| !text.is_empty());
    parts.map(String::from).collect()
}

fn used(device: Device) -> Used {
    let nt = windows().nt;
    let mut drivers = Vec::new();
    let mut package = String::new();
    if let Some(class) = device.class_key() {
        package = class.text("InfPath").unwrap_or_default().trim().to_string();
        if !nt {
            // Quem carrega o dispositivo e quem a porta dele usa, em nomes que mudam com a classe.
            let names = ["DevLoader", "Driver", "PortDriver", "MiniVxDs", "NTMPDriver", "DeviceVxDs", "ContentVxDs"];
            drivers = names.iter().flat_map(|name| list(&class, name)).map(|name| stem(&name)).collect();
        }
    }
    if nt {
        drivers.extend(device.key().and_then(|key| key.text("Service")).map(|name| name.to_ascii_lowercase()));
    }
    drivers.retain(|name| !name.is_empty());
    drivers.dedup();
    Used { device, drivers, package }
}

/// O nome de uma classe de dispositivos, no idioma do Windows.
fn class_of(device: &Device) -> String {
    let class = device.own.split('\\').next().unwrap_or("");
    class_name(class)
}

fn class_name(class: &str) -> String {
    if class.is_empty() {
        return String::new();
    }
    let key = Key::open(HKLM, &format!("{}\\{class}", devices::classes()));
    let name = key.and_then(|key| key.text("").or_else(|| key.text("Class"))).unwrap_or_default();
    // O 95, 98 e Me usam o próprio nome da classe como chave.
    if name.trim().is_empty() && !class.starts_with('{') { class.to_string() } else { name.trim().to_string() }
}

/// O estado de energia e se ele sabe acordar o computador, de um `CM_POWER_DATA`: o tamanho, o
/// estado (1 = D0 … 4 = D3) e o que ele sabe fazer.
fn power(data: &[u8]) -> (&'static str, &'static str) {
    if data.len() < 12 || u32_at(data, 0) < 12 {
        return ("", "");
    }
    let state = ["", "Ligado (D0)", "Economia leve (D1)", "Economia (D2)", "Desligado (D3)"].get(u32_at(data, 4) as usize).unwrap_or(&"");
    (state, if u32_at(data, 8) & 0xF0_00F0 != 0 { "Capaz" } else { "" })
}

/// O que `CM_DEVCAP_*` diz do dispositivo.
fn abilities(flags: u32) -> String {
    let known = [
        (0x4, "é removível"),
        (0x2, "pode ser ejetado"),
        (0x1, "pode ser travado no lugar"),
        (0x80, "pode sair sem aviso"),
        (0x8, "é uma base de encaixe"),
        (0x10, "tem número de série próprio"),
        (0x40, "funciona sem driver"),
        (0x100, "está desligado pelo hardware"),
        (0x400, "só abre com permissão"),
    ];
    known.iter().filter(|(bit, _)| flags & bit != 0).map(|(_, text)| tr(text)).collect::<Vec<_>>().join(", ")
}

/// Perguntado ao gerente de configuração: a energia (do XP em diante) e a quem está ligado.
fn asked(path: &str, names: &[(String, String)]) -> (&'static str, &'static str, String) {
    let id: Vec<u8> = path.bytes().chain([0]).collect();
    let (mut node, mut parent, mut kind) = (0u32, 0u32, 0u32);
    let (mut data, mut size) = ([0u8; 64], 64u32);
    unsafe {
        if CM_Locate_DevNodeA(&mut node, id.as_ptr(), 0) != 0 {
            return ("", "", String::new());
        }
        // 0x1F = CM_DRP_DEVICE_POWER_DATA.
        let told = CM_Get_DevNode_Registry_PropertyA(node, 0x1F, &mut kind, data.as_mut_ptr(), &mut size, 0) == 0;
        let (state, wake) = power(&data[..if told { size.min(64) as usize } else { 0 }]);
        let mut above = [0u8; 256];
        let known = CM_Get_Parent(&mut parent, node, 0) == 0 && CM_Get_Device_IDA(parent, above.as_mut_ptr(), 256, 0) == 0;
        let above = if known { from_page(&above) } else { String::new() };
        (state, wake, names.iter().find(|(id, _)| id.eq_ignore_ascii_case(&above)).map_or(String::new(), |(_, name)| name.clone()))
    }
}

fn device_row(one: &Used, drivers: &[Row], names: &[(String, String)]) -> Row {
    let device = &one.device;
    let (own, class) = (device.key(), device.class_key());
    let text = |key: &Option<Key>, name: &str| key.as_ref().and_then(|key| key.text(name)).unwrap_or_default().trim().to_string();
    let both = |name: &str| own.as_ref().map_or(Vec::new(), |key| list(key, name)).join(", ");
    let driver = drivers.iter().find(|row| one.drivers.iter().any(|name| *name == row.key.to_ascii_lowercase() || !windows().nt && *name == stem(&row.path)));
    let cell = |at: usize| driver.map_or(String::new(), |row| row.cells[at].text.clone());
    let trouble = device.problem.filter(|code| *code != 0);
    let (power, wake, parent) = asked(&device.path, names);
    let filters = [both("UpperFilters"), both("LowerFilters")].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(", ");
    let mut cells = vec![t(""); MODEL];
    cells[0] = t(&device.name);
    cells[1] = t(match trouble {
        Some(code) => fill("código {0}", &[&code.to_string()]),
        None if device.problem.is_some() => tr("Funcionando"),
        None => String::new(),
    });
    (cells[3], cells[4], cells[5], cells[6]) = (t(one.drivers.join(", ")), t(cell(4)), t(text(&class, "DriverDesc")), t(text(&own, "Mfg")));
    cells[10] = t(text(&class, "DriverVersion"));
    cells[11] = dated(&text(&class, "DriverDate"));
    cells[18] = t(class_of(device));
    cells[20] = t(trouble.map_or(String::new(), |code| tr(devices::problem(code))));
    cells.extend(
        More {
            models: cell(MODEL),
            package: one.package.clone(),
            provider: text(&class, "ProviderName"),
            bus: device.bus.clone(),
            place: text(&own, "LocationInformation"),
            parent,
            filters,
            hardware: both("HardwareID"),
            compatible: both("CompatibleIDs"),
            chosen: text(&class, "MatchingDeviceId"),
            section: text(&class, "InfSection"),
            id: device.path.clone(),
            accepts: abilities(own.as_ref().and_then(|key| key.number("Capabilities")).unwrap_or(0)),
            power,
            wake,
            ..More::default()
        }
        .cells(),
    );
    Row { key: format!("{}\\{}", if trouble.is_some() { "trouble" } else { "device" }, device.path), cells, path: driver.map_or(String::new(), |row| row.path.clone()), ..Row::default() }
}

/// A data de um driver ("7-1-2001" ou "07/01/2001", o mês na frente), que se ordena por ela.
fn dated(text: &str) -> Cell {
    let parts: Vec<u32> = text.split(['-', '/']).filter_map(|part| part.trim().parse().ok()).collect();
    let [month @ 1..=12, day @ 1..=31, year @ 1980..=9999] = parts[..] else { return t("") };
    valued(crate::network::driver_date(text), year * 10000 + month * 100 + day)
}

// --- Os filtros das classes ---------------------------------------------------------------------

/// Os drivers que se metem entre o Windows e todos os dispositivos de uma classe; só no NT.
fn class_filters(drivers: &[Row]) -> Vec<Row> {
    let mut out = Vec::new();
    for class in Key::open(HKLM, devices::classes()).filter(|_| windows().nt).map_or(Vec::new(), |key| key.keys()) {
        let Some(key) = Key::open(HKLM, &format!("{}\\{class}", devices::classes())) else { continue };
        for (value, place) in [("UpperFilters", "acima do driver do dispositivo"), ("LowerFilters", "abaixo do driver do dispositivo")] {
            for name in list(&key, value) {
                let known = drivers.iter().find(|row| row.key.eq_ignore_ascii_case(&name));
                let mut cells = known.map_or_else(|| vec![t(""); PAGES[DRIVERS].columns.len()], |row| row.cells.clone());
                if known.is_none() {
                    (cells[0], cells[3], cells[1], cells[20]) = (t(&name), t(&name), t(tr("Não instalado")), t(tr("sem este driver, os dispositivos da classe podem não funcionar")));
                }
                (cells[18], cells[21]) = (t(class_name(&class)), t(tr(place)));
                out.push(Row { key: format!("class\\{class}\\{value}\\{name}"), cells, path: known.map_or(String::new(), |row| row.path.clone()), ..Row::default() });
            }
        }
    }
    out
}

// --- Os pacotes -----------------------------------------------------------------------------------

/// Um .inf: de 16 bits por letra, com a marca no começo, ou na página de código daqui.
fn inf_text(data: &[u8]) -> String {
    match data {
        [0xFF, 0xFE, rest @ ..] => String::from_utf16_lossy(&rest.chunks_exact(2).map(|pair| u16_at(pair, 0)).collect::<Vec<_>>()),
        _ => from_page(data),
    }
}

/// A classe, quem o fez, a data e a versão.
fn inf(text: &str) -> [String; 4] {
    // O que vem depois do ponto e vírgula é comentário, menos entre aspas.
    let clean: Vec<String> = text
        .lines()
        .map(|line| {
            let mut quoted = false;
            let end = line.find(|c| {
                quoted ^= c == '"';
                c == ';' && !quoted
            });
            line[..end.unwrap_or(line.len())].to_string()
        })
        .collect();
    let text = clean.join("\n");
    let (version, strings) = (ini_values(&text, "Version"), ini_values(&text, "Strings"));
    let get = |all: &[(String, String)], name: &str| all.iter().find(|(known, _)| known.trim_matches('"').eq_ignore_ascii_case(name)).map_or(String::new(), |(_, value)| value.trim_matches('"').to_string());
    let value = |name: &str| {
        let value = get(&version, name);
        value.strip_prefix('%').and_then(|rest| rest.strip_suffix('%')).map(|token| get(&strings, token)).unwrap_or(value)
    };
    let stamp = value("DriverVer");
    let (date, number) = stamp.split_once(',').unwrap_or((&stamp, ""));
    let class = Some(value("ClassGUID")).filter(|id| windows().nt && !id.is_empty()).unwrap_or_else(|| value("Class"));
    [class, value("Provider"), date.trim().to_string(), number.trim().to_string()]
}

/// Os .inf que não vieram com o Windows: "oem12.inf" no NT e no 98; o 95 e o 98 guardam outros,
/// com o nome de fábrica, numa pasta à parte.
fn packages(devices: &[Used]) -> Vec<Row> {
    let folder = format!("{}\\INF", sys::windows_folder());
    let added = |name: &str| name.to_ascii_lowercase().strip_prefix("oem").and_then(|rest| rest.strip_suffix(".inf").map(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))).unwrap_or(false);
    let mut files: Vec<(String, String)> = files_in(&folder).into_iter().filter(|name| added(name)).map(|name| (format!("{folder}\\{name}"), name)).collect();
    let other = format!("{folder}\\OTHER");
    files.extend(files_in(&other).into_iter().filter(|name| name.to_ascii_lowercase().ends_with(".inf")).map(|name| (format!("{other}\\{name}"), name)));
    files
        .into_iter()
        .map(|(path, name)| {
            let (stamp, size) = sys::stamp_of(&path).unwrap_or_default();
            let [class, provider, date, version] = inf(&inf_text(&image::head(&path, (size as usize).min(MOST))));
            let same = |package: &str| package.eq_ignore_ascii_case(&name) || name_of(package).eq_ignore_ascii_case(&name);
            let users: Vec<String> = devices.iter().filter(|one| same(&one.package)).map(|one| one.device.name.clone()).collect();
            let mut cells = vec![t(""); MODEL];
            (cells[0], cells[3], cells[4], cells[6]) = (t(&name), t(&name), t(&path), t(&provider));
            cells[1] = t(tr(if users.is_empty() { "Sem uso agora" } else { "Em uso" }));
            (cells[10], cells[11], cells[18]) = (t(version), dated(&date), t(class_name(&class)));
            cells[19] = when(Some(stamp));
            cells[25] = n(size.div_ceil(1024));
            cells.extend(More { users, package: name.clone(), provider, ..More::default() }.cells());
            Row { key: format!("package\\{path}"), cells, path, ..Row::default() }
        })
        .collect()
}

// --- A memória do núcleo --------------------------------------------------------------------------

/// `SystemPoolTagInformation`, em 32 bits: a etiqueta; pedidos, devoluções e bytes da paginada; os
/// três da outra. Só responde o Windows que soma por etiqueta: o 2003, ou os outros quando
/// alguém pede isso a eles. Devolve a etiqueta, a não paginada, a paginada e os pedidos.
fn tags(data: &[u8]) -> Vec<(u32, [u64; 3])> {
    let mut out: Vec<(u32, [u64; 3])> = Vec::new();
    for one in data.get(4..).unwrap_or(&[]).chunks_exact(28).take(u32_at(data, 0) as usize) {
        let word = |at: usize| u32_at(one, at) as u64;
        let tag = u32_at(one, 0) & 0x7FFF_FFFF;
        let sums = [word(24), word(12), word(4).saturating_sub(word(8)) + word(16).saturating_sub(word(20))];
        match out.iter_mut().find(|(known, _)| *known == tag) {
            Some((_, all)) => all.iter_mut().zip(sums).for_each(|(all, more)| *all += more),
            None => out.push((tag, sums)),
        }
    }
    out.retain(|(tag, sums)| *tag != 0 && sums[0] + sums[1] > 0);
    out.sort_by_key(|(_, sums)| core::cmp::Reverse(sums[0] + sums[1]));
    out
}

/// As etiquetas que uma instrução do código carrega.
fn mentioned(d: &[u8], wanted: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    for [.., start, length, traits] in parts(d).map_or(Vec::new(), |(_, parts)| parts) {
        if traits & 0x2000_0000 == 0 {
            continue;
        }
        let code = d.get(start as usize..(start as usize).saturating_add(length as usize).min(d.len())).unwrap_or(&[]);
        for at in 1..code.len().saturating_sub(3) {
            // PUSH número; MOV registrador, número; MOV [registrador + n], número.
            let loaded = matches!(code[at - 1], 0x68 | 0xB8..=0xBF) || at >= 3 && code[at - 3] == 0xC7 && code[at - 2] & 0xC0 == 0x40;
            if loaded && code[at] >= 0x20 {
                let tag = u32_at(code, at) & 0x7FFF_FFFF;
                if wanted.binary_search(&tag).is_ok() && !out.contains(&tag) {
                    out.push(tag);
                }
            }
        }
    }
    out
}

fn tag_name(tag: u32) -> String {
    tag.to_le_bytes().iter().map(|b| if (0x20..0x7F).contains(b) { *b as char } else { '.' }).collect::<String>().trim_end().to_string()
}

/// Abaixo disto uma etiqueta só faz número: fica num nó à parte.
const SMALL: u64 = 256 << 10;

/// Em que nó uma linha entra dentro do assunto dela: a classe, ou o das etiquetas pequenas.
pub fn part(row: &Row) -> String {
    match subject(row) {
        kind if [SUBJECTS[2], SUBJECTS[3], SUBJECTS[4], SUBJECTS[5]].contains(&kind) => row.cells[18].text.clone(),
        _ if row.key.starts_with("tag\\small\\") => format!("< {}", size(SMALL)),
        _ => String::new(),
    }
}

/// O que cada etiqueta tinha na primeira vez que se olhou, e quando foi.
static FIRST: Shared<(u64, Vec<(u32, u64)>)> = Shared::new((0, Vec::new()));
/// As etiquetas que cada driver traz no código, pelo caminho; lidos uma vez só.
static SEEN: Shared<Vec<(String, Vec<u32>)>> = Shared::new(Vec::new());

fn tag_rows(found: &[(u32, [u64; 3])], files: &[String]) -> Vec<Row> {
    let mut wanted: Vec<u32> = found.iter().map(|(tag, _)| *tag).collect();
    wanted.sort_unstable();
    for file in files.iter().filter(|file| sys::at_hand(file)) {
        if !SEEN.with(|seen| seen.iter().any(|(known, _)| known == file)) {
            let size = sys::stamp_of(file).map_or(0, |(_, size)| size as usize);
            let tags = mentioned(&image::head(file, size.min(MOST)), &wanted);
            SEEN.with(|seen| seen.push((file.clone(), tags)));
        }
    }
    let first: Vec<(u32, u64)> = FIRST.with(|first| {
        if first.0 == 0 {
            *first = (present(), found.iter().map(|(tag, sums)| (*tag, sums[0] + sums[1])).collect());
        }
        first.1.clone()
    });
    found
        .iter()
        .map(|(tag, [fixed, paged, open])| {
            let users: Vec<String> = SEEN.with(|seen| seen.iter().filter(|(_, tags)| tags.contains(tag)).map(|(file, _)| name_of(file).to_string()).collect());
            let before = first.iter().find(|(known, _)| known == tag).map_or(0, |(_, total)| *total);
            let mut cells = vec![t(""); MODEL];
            let total = fixed + paged;
            (cells[0], cells[1], cells[8]) = (t(tag_name(*tag)), valued(size(total), total), n(total.div_ceil(1024)));
            cells[21] = t(if users.is_empty() { tr("não aparece no código de nenhum driver carregado") } else { fill("aparece no código de: {0}", &[&counted(&users)]) });
            cells.extend(More { pool: Some([*fixed, *paged, *open, total.saturating_sub(before)]), ..More::default() }.cells());
            Row { key: format!("tag\\{}{tag:08x}", if total < SMALL { "small\\" } else { "" }), cells, ..Row::default() }
        })
        .collect()
}

// --- A página --------------------------------------------------------------------------------------

/// O assunto de uma linha, pela chave: nome de serviço não leva barra.
pub fn subject(row: &Row) -> &'static str {
    match row.key.split_once('\\').map(|(start, _)| start) {
        Some("summary") => SUBJECTS[0],
        Some("class") => SUBJECTS[2],
        Some("trouble") => SUBJECTS[3],
        Some("device") => SUBJECTS[4],
        Some("package") => SUBJECTS[5],
        Some("tag") => SUBJECTS[6],
        _ => SUBJECTS[1],
    }
}

/// Um resumo, um dispositivo sem driver ou uma etiqueta: a linha não fala de arquivo nenhum.
pub fn fileless(row: &Row) -> bool {
    row.path.is_empty() && subject(row) != SUBJECTS[1]
}

/// Completa a lista dos drivers: em cada um, quem o usa e o pacote dele; e as outras partes.
pub fn complete(mut rows: Vec<Row>) -> Vec<Row> {
    let devices: Vec<Used> = devices::all().into_iter().filter(|device| !device.own.is_empty() || device.problem.is_some()).map(used).collect();
    let names: Vec<(String, String)> = devices.iter().map(|one| (one.device.path.clone(), one.device.name.clone())).collect();
    for row in rows.iter_mut().filter(|row| row.cells.len() == MODEL) {
        let (key, file) = (row.key.to_ascii_lowercase(), stem(&row.path));
        let mine: Vec<&Used> = devices.iter().filter(|one| one.drivers.iter().any(|name| *name == key || !windows().nt && *name == file)).collect();
        let users = mine.iter().map(|one| one.device.name.clone()).collect();
        let package = mine.iter().map(|one| one.package.clone()).find(|package| !package.is_empty()).unwrap_or_default();
        row.cells.extend(More { users, package, ..More::of(&row.path) }.cells());
    }
    let found = sys::ask(22, 64 << 10).filter(|_| windows().nt).map_or(Vec::new(), |(data, _)| tags(&data));
    let packages = packages(&devices);
    let troubled = devices.iter().filter(|one| one.device.problem.is_some_and(|code| code != 0)).count();
    let mut out = Vec::new();
    let mut say = |name: &str, value: String, detail: String| {
        let mut cells = vec![t(""); PAGES[DRIVERS].columns.len()];
        (cells[0], cells[1], cells[21]) = (t(tr(name)), t(value), t(detail));
        out.push(Row { key: format!("summary\\{name}"), cells, ..Row::default() });
    };
    say("Dispositivos no computador", devices.len().to_string(), String::new());
    say("Dispositivos com problema", if troubled == 0 { tr("Nenhum") } else { troubled.to_string() }, String::new());
    say("Pacotes instalados", packages.len().to_string(), String::new());
    if windows().nt {
        let settings = Key::open(HKLM, "System\\CurrentControlSet\\Control\\Session Manager\\Memory Management");
        let tested = settings.and_then(|key| key.text("VerifyDrivers")).unwrap_or_default();
        say("Verificador de drivers", tr(if tested.trim().is_empty() { "Desligado" } else { "Ligado" }), tested.trim().to_string());
        let sum = |which: fn(&[u64; 3]) -> u64| size(found.iter().map(|(_, sums)| which(sums)).sum());
        let (value, detail) = if found.is_empty() { (tr("Não informado"), tr("este Windows só soma por etiqueta quando alguém liga isso nele")) } else { (sum(|sums| sums[0] + sums[1]), fill("{0} sempre na memória", &[&sum(|sums| sums[0])])) };
        say("Memória pedida pelos drivers e pelo núcleo", value, detail);
    }
    let files: Vec<String> = rows.iter().filter(|row| !row.cells[7].text.is_empty()).map(|row| row.path.clone()).collect();
    out.extend(class_filters(&rows));
    out.extend(devices.iter().map(|one| device_row(one, &rows, &names)));
    out.extend(packages);
    if !found.is_empty() {
        out.extend(tag_rows(&found, &files));
    }
    rows.extend(out);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um driver de mentira, com uma parte só: a lista de bibliotecas e as funções da primeira.
    fn driver(libraries: &[&str], function: &str) -> Vec<u8> {
        let mut b = vec![0u8; 0x800];
        let mut put = |at: usize, bytes: &[u8]| b[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"MZ");
        put(0x3C, &0x80u32.to_le_bytes());
        put(0x80, b"PE\0\0\x4C\x01\x01\0");
        put(0x94, &224u16.to_le_bytes());
        put(0x98, &0x10Bu16.to_le_bytes());
        put(0x98 + 104, &0x1000u32.to_le_bytes());
        for (at, value) in [(8, 0x400u32), (12, 0x1000), (16, 0x400), (20, 0x400), (36, 0x6000_0020)] {
            put(0x98 + 224 + at, &value.to_le_bytes());
        }
        for (i, library) in libraries.iter().enumerate() {
            put(0x400 + i * 20, &0x1300u32.to_le_bytes());
            put(0x40C + i * 20, &(0x1100 + i as u32 * 0x20).to_le_bytes());
            put(0x500 + i * 0x20, library.as_bytes());
        }
        put(0x700, &0x1380u32.to_le_bytes());
        put(0x782, function.as_bytes());
        put(0x7F0, b"\x68Ntfx\x90Junk");
        b
    }

    #[test]
    fn modelo_do_driver() {
        assert_eq!(models(&driver(&["ntoskrnl.exe", "NDIS.SYS", "TDI.SYS"], "x")), "NDIS, TDI");
        assert_eq!(models(&driver(&["ntoskrnl.exe", "HAL.dll"], "IoAttachDeviceToDeviceStack")), "WDM");
        assert_eq!(models(&driver(&["ntoskrnl.exe"], "IoCreateDevice")), "Nativo (kernel)");
        let mut old = vec![0u8; 0x100];
        old[..2].copy_from_slice(b"MZ");
        old[0x3C] = 0x80;
        old[0x80..0x82].copy_from_slice(b"LE");
        assert_eq!((models(&old), models(b"MZ"), models(&[])), ("VxD".to_string(), String::new(), String::new()));
    }

    #[test]
    fn etiquetas() {
        let tag = |text: &[u8; 4]| u32::from_le_bytes(*text);
        let mut wanted = [tag(b"Ntfx"), tag(b"Junk")];
        wanted.sort_unstable();
        assert_eq!(mentioned(&driver(&[], ""), &wanted), [tag(b"Ntfx")]);
        let mut data = 2u32.to_le_bytes().to_vec();
        for (name, numbers) in [(b"Ntfx", [9u32, 4, 6000, 3, 1, 200]), (b"Vazi", [1, 1, 0, 0, 0, 0])] {
            data.extend(name);
            numbers.iter().for_each(|number| data.extend(number.to_le_bytes()));
        }
        assert_eq!(tags(&data), [(tag(b"Ntfx"), [200, 6000, 7])]);
        assert_eq!((tags(&data[..20]), tags(&[]), tag_name(tag(b"Ab  "))), (Vec::new(), Vec::new(), "Ab".to_string()));
    }

    #[test]
    fn etiquetas_pequenas_a_parte() {
        let rows = tag_rows(&[(0x6666_744E, [600 << 10, 100 << 10, 7]), (0x6B6E_754A, [1000, 0, 1])], &[]);
        assert_eq!(rows.iter().map(|row| (row.cells[1].number, row.cells[8].number, subject(row))).collect::<Vec<_>>(), [(Some(700 << 10), Some(700), SUBJECTS[6]), (Some(1000), Some(1), SUBJECTS[6])]);
        assert_eq!((part(&rows[0]), part(&rows[1])), (String::new(), format!("< {}", size(SMALL))));
    }

    #[test]
    fn um_pacote() {
        let text = "[Version]\r\nClass=Net ; rede\r\nProvider=%Quem%\r\nDriverVer=07/01/2001, 5.1.2600.0\r\n[Strings]\r\nQuem=\"Fabrica; Cia\"";
        assert_eq!(inf(text), ["Net", "Fabrica; Cia", "07/01/2001", "5.1.2600.0"]);
        let wide: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(inf_text(&wide), text);
        assert_eq!((dated("7-1-2001").number, dated("99/99/2001").number, dated("").number), (Some(20010701), None, None));
    }

    #[test]
    fn um_dispositivo() {
        let data = |state: u32, abilities: u32| [56u32, state, abilities].iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!((power(&data(1, 0x10)), power(&data(4, 1)), power(&[])), (("Ligado (D0)", "Capaz"), ("Desligado (D3)", ""), ("", "")));
        assert_eq!(abilities(0x84), "é removível, pode sair sem aviso");
        assert_eq!((stem("*vmm32"), stem("C:\\X\\Serial.VXD")), ("vmm32".to_string(), "serial".to_string()));
        let names: Vec<String> = ["a", "b", "a"].map(String::from).to_vec();
        assert_eq!(counted(&names), "a (x2), b");
    }

    #[test]
    fn a_pagina_inteira() {
        let rows = complete(crate::services::rows(DRIVERS));
        let mut keys: Vec<&String> = rows.iter().map(|row| &row.key).collect();
        keys.sort();
        let all = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), all);
        for row in &rows {
            assert_eq!(row.cells.len(), PAGES[DRIVERS].columns.len(), "{}", row.key);
        }
        assert_eq!(PAGES[DRIVERS].columns[MODEL].name, "Modelo do driver");
        assert!(SUBJECTS[4] == subject(&Row { key: "device\\PCI\\x".into(), ..Row::default() }) && SUBJECTS[1] == subject(&Row { key: "\t\\SystemRoot\\x".into(), ..Row::default() }));
    }
}
