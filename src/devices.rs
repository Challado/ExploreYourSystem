//! A página dos drivers além da lista deles: o que está carregado sem ser serviço, os
//! filtros (do sistema de arquivos e das classes de dispositivos), cada dispositivo com o
//! driver que usa e o problema que tem, e os pacotes de driver guardados no computador.
//!
//! Tudo o que não é serviço tem a chave começando por um assunto e uma barra
//! ("device\\…"): nome de serviço não leva barra, e por isso nunca se confundem.

use std::collections::{HashMap, HashSet};

use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CR_SUCCESS, SP_INF_SIGNER_INFO_V2_W, SetupDiGetClassDescriptionW, SetupGetInfDriverStoreLocationW, SetupVerifyInfFileW};
use windows::Win32::Foundation::{DEVPROPKEY, GetLastError};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::Win32::System::Services::SERVICE_DRIVER;
use windows::core::{GUID, PCWSTR};

use crate::disks::{Node, key};
use crate::perf::{bytes, thousands};
use crate::process;
use crate::sections::{Data, Key, Row, Step, own, text, windows_directory};
use crate::services::{self, Diary, Entry, File, driver_path, registry_list, state_name};
use crate::ui::wide;

/// As colunas que os filtros e os menus procuram pelo número.
pub const CELL_KIND: usize = 3;
pub const CELL_COMPANY: usize = 6;
pub const CELL_STATE: usize = 8;
pub const CELL_NOTES: usize = 27;
pub const CELL_POWER: usize = 32;
pub const CELL_CHANGERS: usize = 23;
pub const CELL_WRITERS: usize = 38;
const COLUMNS: usize = 40;

/// Uma linha da página, com os nomes no lugar dos números das colunas.
#[derive(Default)]
struct Line {
    key: String,
    icon: String,
    name: String,
    start: String,
    short: String,
    kind: String,
    path: String,
    product: String,
    company: String,
    description: String,
    state: String,
    version: String,
    date: String,
    memory: String,
    address: String,
    package: String,
    altitude: String,
    depends: String,
    above: String,
    exit: String,
    faults: String,
    installed: String,
    changed: String,
    error_control: String,
    load_group: String,
    changers: String,
    size: String,
    order: String,
    device: String,
    notes: Vec<String>,
    /// A assinatura do pacote e quem assinou; a dos outros é `Table::sign` quem preenche.
    signature: &'static str,
    signer: String,
    reported: String,
    parent: String,
    power: &'static str,
    wake: &'static str,
    provider: String,
    safe: &'static str,
    switched: String,
    starters: String,
    writers: String,
    installer: String,
}

impl Line {
    fn row(self, group: usize) -> Row {
        let cells: [String; COLUMNS] = [
            self.name, self.start, self.short, self.kind, self.path, self.product, self.company, self.description, self.state, self.version, self.date, self.memory, self.address, self.package,
            self.altitude, self.depends, self.above, self.exit, self.faults, self.installed, self.changed, self.error_control, self.load_group, self.changers, self.size, self.order, self.device, self.notes.join("; "),
            // A assinatura e quem assinou: `sections::SIGNED`.
            self.signature.to_string(), self.signer,
            self.reported, self.parent, self.power.to_string(), self.wake.to_string(), self.provider, self.safe.to_string(), self.switched, self.starters, self.writers, self.installer,
        ];
        Row { key: self.key, cells: cells.to_vec(), icon: self.icon, group }
    }
}

// --- O que está carregado ------------------------------------------------------------------

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buffer: *mut std::ffi::c_void, length: u32, returned: *mut u32) -> i32;
}

/// Um arquivo que o núcleo do Windows carregou.
#[derive(Debug, PartialEq, Clone)]
struct Loaded {
    path: String,
    /// 0 = o Windows não conta (precisa de administrador, e do mesmo tamanho de ponteiro).
    base: u64,
    size: u32,
    order: u16,
}

fn loaded() -> Vec<Loaded> {
    const MODULES: u32 = 11;
    let mut size = 256 * 1024u32;
    for _ in 0..6 {
        let mut buffer = vec![0u64; size as usize / 8];
        let mut needed = 0;
        let status = unsafe { NtQuerySystemInformation(MODULES, buffer.as_mut_ptr().cast(), size, &mut needed) };
        if status >= 0 {
            let bytes: Vec<u8> = buffer.iter().flat_map(|part| part.to_le_bytes()).collect();
            let mut found = parse_loaded(&bytes, size_of::<usize>());
            // De 32 bits num Windows de 64, o endereço vem cortado pela metade.
            if crate::compat::foreign() {
                found.iter_mut().for_each(|module| module.base = 0);
            }
            return found;
        }
        size = (size * 2).max(needed.saturating_add(16 * 1024)).min(16 << 20) & !7;
    }
    Vec::new()
}

/// A lista como o núcleo a entrega: a contagem e, para cada um, dois ponteiros que não
/// interessam, o endereço, o tamanho, a ordem e o caminho em 256 letras.
fn parse_loaded(data: &[u8], pointer: usize) -> Vec<Loaded> {
    let entry = 3 * pointer + 16 + 256;
    let count = data.get(..4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let mut out = Vec::new();
    for module in data.get(pointer..).unwrap_or(&[]).chunks_exact(entry).take(count.min(4096)) {
        let number = |at: usize, size: usize| module[at..at + size].iter().rev().fold(0u64, |all, b| all << 8 | *b as u64);
        let name = &module[3 * pointer + 16..];
        let name = &name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())];
        if name.is_empty() {
            continue;
        }
        out.push(Loaded { path: loaded_path(&String::from_utf8_lossy(name)), base: number(2 * pointer, pointer), size: number(3 * pointer, 4) as u32, order: number(3 * pointer + 8, 2) as u16 });
    }
    out
}

/// O caminho comum de um arquivo do núcleo; alguns vêm sem a letra ("\Windows\…").
fn loaded_path(raw: &str) -> String {
    let windir = windows_directory();
    match raw.get(..windir.len().saturating_sub(2)) {
        Some(start) if windir.get(2..).is_some_and(|folder| folder.eq_ignore_ascii_case(start)) => format!("{}{raw}", &windir[..2]),
        // Só o nome: um dos primeiros, carregado antes de haver pastas.
        _ if !raw.contains('\\') => format!("{windir}\\System32\\drivers\\{raw}"),
        _ => driver_path(raw, raw),
    }
}

fn file_name(path: &str) -> String {
    path.rsplit('\\').next().unwrap_or(path).to_lowercase()
}

// --- Filtros do sistema de arquivos -----------------------------------------------------------

/// Um filtro e onde ele fica na pilha: os de altitude maior veem tudo primeiro.
#[derive(Debug, PartialEq, Default)]
struct Filter {
    name: String,
    altitude: String,
    instances: Option<u32>,
    volumes: Vec<String>,
}

/// Os filtros carregados agora; sem permissão para perguntar, os que o registro lista.
fn filters(entries: &[Entry]) -> (Vec<Filter>, bool) {
    if let Some(raw) = crate::compat::filters() {
        let mut found: Vec<Filter> = raw.iter().filter_map(|data| parse_filter(data)).collect();
        for filter in &mut found {
            let volumes = crate::compat::filter_instances(&filter.name).unwrap_or_default();
            filter.volumes = volumes.iter().filter_map(|data| parse_volume(data)).map(|volume| crate::compat::filter_volume(&volume).unwrap_or(volume)).collect();
            filter.volumes.sort();
            filter.volumes.dedup();
        }
        return (found, true);
    }
    let from_registry = |e: &Entry| {
        let path = format!("SYSTEM\\CurrentControlSet\\Services\\{}\\Instances", e.name);
        let instances = Key::open(HKEY_LOCAL_MACHINE, &path, KEY_WOW64_64KEY)?;
        let name = Some(instances.text("DefaultInstance")).filter(|name| !name.is_empty()).or_else(|| instances.subkeys().into_iter().next())?;
        let altitude = Key::open(HKEY_LOCAL_MACHINE, &format!("{path}\\{name}"), KEY_WOW64_64KEY)?.text("Altitude");
        (!altitude.is_empty()).then(|| Filter { name: e.name.clone(), altitude, ..Default::default() })
    };
    (entries.iter().filter_map(from_registry).collect(), false)
}

fn wide_at(data: &[u8], length_at: usize) -> Option<String> {
    let half = |at: usize| data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let (length, offset) = (half(length_at)?, half(length_at + 2)?);
    let units: Vec<u16> = data.get(offset..offset + length)?.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    Some(text(&units)).filter(|text| !text.is_empty())
}

/// `FILTER_AGGREGATE_STANDARD_INFORMATION`: o tipo diz se é dos novos ou dos antigos, que
/// não contam em quantos volumes estão.
fn parse_filter(data: &[u8]) -> Option<Filter> {
    let number = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let modern = number(4)? & 1 != 0;
    let names = if modern { 20 } else { 12 };
    Some(Filter { name: wide_at(data, names)?, altitude: wide_at(data, names + 4).unwrap_or_default(), instances: if modern { number(16) } else { None }, volumes: Vec::new() })
}

/// O volume, de um `INSTANCE_FULL_INFORMATION`.
fn parse_volume(data: &[u8]) -> Option<String> {
    wide_at(data, 12)
}

/// O que se faz em cada faixa de altitude, pela tabela pública da Microsoft.
fn altitude_kind(altitude: &str) -> &'static str {
    const RANGES: [(u32, u32, &str); 24] = [
        (420000, 429999, "Filtro antigo"),
        (400000, 409999, "No topo da pilha"),
        (392000, 394999, "Monitor de segurança"),
        (360000, 389999, "Monitor de atividade"),
        (340000, 349999, "Recuperação de apagados"),
        (320000, 329999, "Antivírus"),
        (300000, 309999, "Replicação"),
        (280000, 289999, "Cópia de segurança contínua"),
        (272000, 274999, "Exame de conteúdo por segurança"),
        (260000, 269999, "Exame de conteúdo"),
        (240000, 249999, "Cotas de espaço"),
        (220000, 229999, "Recuperação do sistema"),
        (200000, 209999, "Discos em cluster"),
        (180000, 189999, "Armazenamento em níveis"),
        (170000, 174999, "Imagens de disco"),
        (160000, 169999, "Compressão"),
        (140000, 149999, "Criptografia"),
        (130000, 139999, "Virtualização"),
        (120000, 129999, "Cotas de espaço físico"),
        (100000, 109999, "Arquivos em uso"),
        (80000, 89999, "Reforço de segurança"),
        (60000, 69999, "Proteção contra cópia"),
        (52000, 54999, "Segurança, na base da pilha"),
        (40000, 49999, "Na base da pilha"),
    ];
    let whole = altitude.split('.').next().and_then(|text| text.parse::<u32>().ok()).unwrap_or(0);
    if (20000..=29999).contains(&whole) { "Do próprio Windows" } else { RANGES.iter().find(|(from, to, _)| (*from..=*to).contains(&whole)).map_or("", |(.., name)| name) }
}

// --- Dispositivos -------------------------------------------------------------------------------

const DEVICE: u128 = 0xa45c254e_df1c_4efd_8020_67d146a850e0;
const DRIVER: u128 = 0xa8b865dd_2e3d_4094_ad97_e593a70c75d6;
const TIMES: u128 = 0x83da6326_97a6_4088_9453_a1923f573b29;
const HARDWARE_IDS: DEVPROPKEY = key(DEVICE, 3);
const SERVICE: DEVPROPKEY = key(DEVICE, 6);
const CLASS: DEVPROPKEY = key(DEVICE, 9);
const CLASS_ID: DEVPROPKEY = key(DEVICE, 10);
const MANUFACTURER: DEVPROPKEY = key(DEVICE, 13);
const LOCATION: DEVPROPKEY = key(DEVICE, 15);
const UPPER: DEVPROPKEY = key(DEVICE, 19);
const LOWER: DEVPROPKEY = key(DEVICE, 20);
const DRIVER_DATE: DEVPROPKEY = key(DRIVER, 2);
const DRIVER_VERSION: DEVPROPKEY = key(DRIVER, 3);
const DRIVER_NAME: DEVPROPKEY = key(DRIVER, 4);
const DRIVER_INF: DEVPROPKEY = key(DRIVER, 5);
const PROVIDER: DEVPROPKEY = key(DRIVER, 9);
const INSTALLED: DEVPROPKEY = key(TIMES, 100);
const FIRST_SEEN: DEVPROPKEY = key(TIMES, 101);
const LAST_ARRIVAL: DEVPROPKEY = key(TIMES, 102);
const LAST_REMOVAL: DEVPROPKEY = key(TIMES, 103);
const RELATIONS: u128 = 0x4340a6c5_93fa_4706_972c_7b648008a5a7;
const PARENT: DEVPROPKEY = key(RELATIONS, 8);
const PROBLEM_STATUS: DEVPROPKEY = key(RELATIONS, 12);
/// O nome que o próprio aparelho disse ao ser ligado, e não o que o driver dá a todos iguais.
const REPORTED: DEVPROPKEY = key(0x540b947e_8b40_45bc_a8a2_6a0b894cbda2, 4);
const POWER_DATA: DEVPROPKEY = key(DEVICE, 32);

/// Escrito nos detalhes de quem espera o computador reiniciar.
pub const RESTART: &str = "falta reiniciar o computador para a mudança valer";

/// Não está no computador agora: é o que o Windows guarda de quem já esteve.
const ABSENT: &str = "Desconectado";
/// DN_NEED_RESTART: uma mudança espera o computador reiniciar.
const NEED_RESTART: u32 = 0x100;

/// O que o número do problema quer dizer, os mesmos do Gerenciador de Dispositivos.
fn problem_text(code: u32) -> &'static str {
    match code {
        1 => "não está configurado",
        2 | 8 | 20 | 23 => "o carregador do driver falhou",
        3 => "driver danificado, ou falta de memória",
        4 | 5 | 9 | 13 | 17 | 27 | 33..=36 => "o Windows não conseguiu identificar os recursos de que ele precisa",
        6 | 12 | 15 | 30 => "conflito de recursos com outro dispositivo",
        7 | 37 => "o driver, ou um filtro dele, não se iniciou",
        10 => "não conseguiu iniciar",
        11 => "o driver fez o Windows travar e foi deixado de fora",
        14 => "falta reiniciar o computador",
        16 => "o Windows não sabe de todos os recursos que ele usa",
        18 => "o driver precisa ser instalado de novo",
        19 => "o registro dele está incompleto ou danificado",
        21 => "está sendo removido",
        22 => "desativado por alguém",
        24 => "não está presente, ou falta parte do driver",
        25 | 26 => "falta terminar a instalação do Windows",
        28 => "sem driver instalado",
        29 => "desativado pelo firmware do computador",
        31 => "o Windows não consegue carregar os drivers dele",
        32 => "o serviço do driver está desativado",
        38 => "a versão anterior do driver ainda está na memória",
        39 => "o driver está danificado ou não existe",
        40 => "a chave do serviço do driver é inválida",
        41 => "o driver carregou, mas o dispositivo não foi encontrado",
        42 => "há outro igual já funcionando",
        43 => "o driver avisou que o dispositivo parou de funcionar",
        44 => "um programa ou serviço o desligou",
        46 => "o computador está desligando",
        47 => "pronto para ser retirado, e ainda no lugar",
        48 => "o Windows bloqueia este driver por ter defeitos conhecidos",
        49 => "o registro do Windows passou do tamanho máximo",
        50 => "o Windows não conseguiu aplicar todas as propriedades",
        51 => "espera por outro dispositivo",
        52 => "o Windows não confirma a assinatura do driver",
        53 => "reservado para o depurador do núcleo",
        54 => "falhou e está sendo reiniciado",
        55 => "bloqueado até alguém entrar no computador",
        56 => "a configuração de rede dele não terminou",
        57 => "não pôde ser entregue à máquina virtual",
        _ => "",
    }
}

fn state_of(status: Option<(u32, u32)>) -> (String, bool) {
    const STARTED: u32 = 8;
    const HAS_PROBLEM: u32 = 0x400;
    match status {
        // 45: a lembrança de um dispositivo que não está aqui.
        None | Some((_, 45)) => (ABSENT.to_string(), false),
        Some((flags, code)) if flags & HAS_PROBLEM != 0 && code != 0 => match problem_text(code) {
            "" => (format!("Código {code}"), true),
            text => (format!("Código {code}: {text}"), true),
        },
        Some((flags, _)) if flags & STARTED != 0 => ("Funcionando".to_string(), false),
        Some(_) => ("Parado".to_string(), false),
    }
}

/// Os identificadores de todos os dispositivos, também dos que não estão no computador.
fn device_ids() -> Vec<String> {
    let mut size = 0;
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut size, PCWSTR::null(), 0) != CR_SUCCESS || size == 0 {
            return Vec::new();
        }
        let mut buffer = vec![0u16; size as usize + 1024];
        if CM_Get_Device_ID_ListW(PCWSTR::null(), &mut buffer, 0) != CR_SUCCESS {
            return Vec::new();
        }
        buffer.split(|c| *c == 0).filter(|id| !id.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

/// O nome de uma classe de dispositivos no idioma do Windows ("Adaptadores de rede").
fn class_name(id: &GUID, fallback: &str) -> String {
    let mut buffer = [0u16; 256];
    let found = *id != GUID::zeroed() && unsafe { SetupDiGetClassDescriptionW(id, &mut buffer, None) }.is_ok();
    Some(text(&buffer)).filter(|name| found && !name.is_empty()).unwrap_or_else(|| fallback.to_string())
}

fn guid(data: &[u8]) -> GUID {
    let Some(b) = data.get(..16) else { return GUID::zeroed() };
    let mut last = [0; 8];
    last.copy_from_slice(&b[8..]);
    GUID { data1: u32::from_le_bytes([b[0], b[1], b[2], b[3]]), data2: u16::from_le_bytes([b[4], b[5]]), data3: u16::from_le_bytes([b[6], b[7]]), data4: last }
}

/// "{4d36e96c-e325-11ce-bfc1-08002be10318}", como está no registro e nos .inf.
fn parse_guid(text: &str) -> Option<GUID> {
    let digits: String = text.trim().trim_matches(['{', '}']).split('-').collect();
    (digits.len() == 32).then(|| u128::from_str_radix(&digits, 16).ok()).flatten().map(GUID::from_u128)
}

/// Só o dia, sem passar pelo fuso: o Windows grava a meia-noite de Greenwich, e no horário
/// daqui sairia o dia anterior.
fn day(filetime: u64) -> String {
    if filetime == 0 {
        return String::new();
    }
    // Dias desde 1/3/0000, na conta de ciclos de 400 anos.
    let days = (filetime / 864_000_000_000) as i64 + 584_694;
    let (cycle, rest) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (rest - rest / 1460 + rest / 36524 - rest / 146_096) / 365;
    let day = rest - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    format!("{date:02}/{month:02}/{}", cycle * 400 + year + i64::from(month <= 2))
}

/// Um dispositivo, com o que os pacotes precisam saber dele.
struct Device {
    line: Line,
    package: String,
    present: bool,
    trouble: bool,
}

/// O estado de energia em que o dispositivo está e se ele é capaz de acordar o computador,
/// de um `CM_POWER_DATA`: o tamanho, o estado (1 = D0 … 4 = D3) e o que ele sabe fazer.
fn power_of(data: &[u8]) -> (&'static str, bool) {
    // PDCAP_WAKE_FROM_D0 a D3 e _S0 a S3.
    const WAKES: u32 = 0xF0 | 0xF0_0000;
    let word = |at: usize| data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if data.len() < 12 || (word(0) as usize) < 12 {
        return ("", false);
    }
    let state = match word(4) {
        1 => "Ligado (D0)",
        2 => "Economia leve (D1)",
        3 => "Economia (D2)",
        4 => "Desligado (D3)",
        _ => "",
    };
    (state, word(8) & WAKES != 0)
}

/// Quem o Windows deixa (ou deixaria) acordar o computador, pelo identificador em minúsculas:
/// a caixa "Permitir que este dispositivo acorde o computador" do Gerenciador de Dispositivos.
fn wakers() -> HashMap<String, bool> {
    crate::wmi::query("root\\wmi", "SELECT InstanceName, Enable FROM MSPower_DeviceWakeEnable", 0).map_or_else(|_| HashMap::new(), |found| wakers_from(&found))
}

fn wakers_from(found: &[Vec<(String, String)>]) -> HashMap<String, bool> {
    found
        .iter()
        .filter_map(|object| {
            // O WMI põe um número no fim do identificador: "USB\\VID_…\\5&1_0".
            let id = crate::facts::field(object, "InstanceName").rsplit_once('_')?.0.to_lowercase();
            Some((id, crate::facts::field(object, "Enable") == "Sim"))
        })
        .collect()
}

/// Quem fez o dispositivo. Nos de driver genérico o fabricante é só um rótulo entre
/// parênteses ("(Dispositivos de sistema padrão)"): aí vale quem fez o driver.
fn maker(manufacturer: String, provider: &str) -> String {
    let named = !manufacturer.is_empty() && !manufacturer.starts_with('(');
    if named || provider.is_empty() { manufacturer } else { provider.to_string() }
}

/// O que se sabe de um driver pelo nome curto dele.
type Drivers<'a> = HashMap<String, (&'a Entry, &'a File)>;

fn device(id: &str, drivers: &Drivers, wakers: &HashMap<String, bool>) -> Option<Device> {
    let node = Node::remembered(id).or_else(|| Node::by_id(id))?;
    let status = node.status();
    let (state, trouble) = state_of(status);
    let present = state != ABSENT;
    let service = node.text(&SERVICE);
    let owner = drivers.get(&service.to_lowercase());
    let package = node.text(&DRIVER_INF);
    let date = node.property(&DRIVER_DATE);
    let mut notes = Vec::new();
    if present && status.is_some_and(|(flags, _)| flags & NEED_RESTART != 0) {
        notes.push(RESTART.to_string());
    }
    if trouble {
        // O número que o núcleo devolveu, quando o Windows (8 em diante) o guarda.
        if let Some(code) = node.number(&PROBLEM_STATUS).filter(|code| *code != 0) {
            notes.push(format!("o núcleo respondeu 0x{code:08X}"));
        }
    }
    let list = |key: &DEVPROPKEY| {
        let units: Vec<u16> = node.property(key).chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        units.split(|unit| *unit == 0).filter(|part| !part.is_empty()).map(String::from_utf16_lossy).collect::<Vec<_>>()
    };
    let around: Vec<String> = [list(&UPPER), list(&LOWER)].concat();
    if !around.is_empty() {
        notes.push(format!("filtros: {}", around.join(", ")));
    }
    let place = node.text(&LOCATION);
    if !place.is_empty() {
        notes.push(place);
    }
    for (key, now) in [(&FIRST_SEEN, true), (&LAST_ARRIVAL, present), (&LAST_REMOVAL, !present)] {
        let time = node.time(key);
        if now && !time.is_empty() {
            notes.push(if *key == FIRST_SEEN { format!("visto pela primeira vez em {time}") } else if present { format!("conectado desde {time}") } else { format!("retirado em {time}") });
        }
    }
    if let Some(hardware) = list(&HARDWARE_IDS).into_iter().next().filter(|hardware| !id.to_lowercase().starts_with(&hardware.to_lowercase())) {
        notes.push(hardware);
    }
    // De quem já não está aqui, a energia é a de quando saiu.
    let (power, wakes) = if present { power_of(&node.property(&POWER_DATA)) } else { ("", false) };
    let wake = match wakers.get(&id.to_lowercase()).filter(|_| present) {
        Some(true) => "Autorizado",
        Some(false) => "Não autorizado",
        None if wakes => "Capaz",
        None => "",
    };
    let provider = node.text(&PROVIDER);
    let name = Some(node.name()).filter(|name| !name.is_empty()).unwrap_or_else(|| id.to_string());
    let line = Line {
        key: format!("device\\{id}"),
        // Igual ao nome de sempre, não diz nada a mais.
        reported: Some(node.text(&REPORTED)).filter(|said| *said != name).unwrap_or_default(),
        parent: Some(node.text(&PARENT)).filter(|id| !id.is_empty()).and_then(|id| Node::remembered(&id)).map_or(String::new(), Node::name),
        power,
        wake,
        icon: owner.map_or(String::new(), |(e, _)| e.file.clone()),
        name,
        start: owner.map_or(String::new(), |(e, _)| e.start.to_string()),
        short: service,
        kind: class_name(&guid(&node.property(&CLASS_ID)), &node.text(&CLASS)),
        path: owner.map_or(String::new(), |(e, _)| e.file.clone()),
        product: owner.map_or(String::new(), |(_, file)| file.info.product.clone()),
        company: maker(node.text(&MANUFACTURER), &provider),
        provider,
        description: node.text(&DRIVER_NAME),
        state,
        version: node.text(&DRIVER_VERSION),
        date: day(date.get(..8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap_or_default()))),
        package: package.clone(),
        installed: node.time(&INSTALLED),
        device: id.to_string(),
        notes,
        ..Default::default()
    };
    Some(Device { line, package: package.to_lowercase(), present, trouble })
}

// --- Filtros das classes ---------------------------------------------------------------------------

/// Os drivers que se metem entre o Windows e todos os dispositivos de uma classe: um que
/// falte faz sumir o teclado ou a unidade de CD.
fn class_filters(drivers: &Drivers) -> Vec<Line> {
    const CLASSES: &str = "SYSTEM\\CurrentControlSet\\Control\\Class";
    let Some(classes) = Key::open(HKEY_LOCAL_MACHINE, CLASSES, KEY_WOW64_64KEY) else { return Vec::new() };
    let mut out = Vec::new();
    for id in classes.subkeys() {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, &format!("{CLASSES}\\{id}"), KEY_WOW64_64KEY) else { continue };
        for (value, place) in [("UpperFilters", "acima do driver do dispositivo"), ("LowerFilters", "abaixo do driver do dispositivo")] {
            for name in registry_list(&key, value) {
                let class = class_name(&parse_guid(&id).unwrap_or_default(), &key.text("Class"));
                let mut line = driver_of(&name, drivers);
                line.key = format!("class\\{id}\\{value}\\{name}");
                line.kind = class;
                line.notes = vec![place.to_string()];
                if !drivers.contains_key(&name.to_lowercase()) {
                    line.state = "Não instalado".to_string();
                    line.notes.push("sem este driver, os dispositivos da classe podem não funcionar".to_string());
                }
                out.push(line);
            }
        }
    }
    out
}

/// O que se sabe de um driver, para as linhas que falam dele por outro motivo.
fn driver_of(name: &str, drivers: &Drivers) -> Line {
    let Some((e, file)) = drivers.get(&name.to_lowercase()) else { return Line { name: name.to_string(), short: name.to_string(), ..Default::default() } };
    Line {
        icon: e.file.clone(),
        name: e.display.clone(),
        start: e.start.to_string(),
        short: e.name.clone(),
        path: e.file.clone(),
        product: file.info.product.clone(),
        company: file.info.company.clone(),
        description: if e.description.is_empty() { file.info.description.clone() } else { e.description.clone() },
        state: state_name(e.state).to_string(),
        version: file.info.version.clone(),
        date: file.date.clone(),
        ..Default::default()
    }
}

// --- Pacotes ---------------------------------------------------------------------------------------

/// O que um .inf diz do pacote dele.
#[derive(Debug, Default, PartialEq)]
struct Inf {
    class: String,
    class_id: String,
    provider: String,
    date: String,
    version: String,
}

/// Os .inf são de 16 bits por letra (com a marca no começo) ou de 8.
fn inf_text(data: &[u8]) -> String {
    match data {
        [0xFF, 0xFE, rest @ ..] => String::from_utf16_lossy(&rest.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<_>>()),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // Sem marca, o que passa do ASCII depende do idioma de quem escreveu.
        _ => String::from_utf8(data.to_vec()).unwrap_or_else(|_| data.iter().map(|b| *b as char).collect()),
    }
}

fn parse_inf(text: &str) -> Inf {
    let (mut section, mut version, mut strings) = (String::new(), HashMap::new(), HashMap::new());
    for line in text.lines() {
        // O ";" começa um comentário, menos entre aspas.
        let mut quoted = false;
        let end = line.find(|c| {
            quoted ^= c == '"';
            c == ';' && !quoted
        });
        let line = line[..end.unwrap_or(line.len())].trim();
        if let Some(name) = line.strip_prefix('[') {
            section = name.trim_end_matches(']').trim().to_lowercase();
        } else if let Some((name, value)) = line.split_once('=') {
            let (name, value) = (name.trim().trim_matches('"').to_lowercase(), value.trim().trim_matches('"').to_string());
            match section.as_str() {
                "version" => version.entry(name).or_insert(value),
                "strings" => strings.entry(name).or_insert(value),
                _ => continue,
            };
        }
    }
    let get = |name: &str| -> String {
        let value = version.get(name).cloned().unwrap_or_default();
        match value.strip_prefix('%').and_then(|rest| rest.strip_suffix('%')) {
            Some(token) => strings.get(&token.to_lowercase()).cloned().unwrap_or_default(),
            None => value,
        }
    };
    let stamp = get("driverver");
    let (date, number) = stamp.split_once(',').unwrap_or((&stamp, ""));
    // O mês vem na frente.
    let parts: Vec<u32> = date.split('/').filter_map(|part| part.trim().parse().ok()).collect();
    let date = if let [month @ 1..=12, day @ 1..=31, year @ 1980..=9999] = parts[..] { format!("{day:02}/{month:02}/{year}") } else { String::new() };
    Inf { class: get("class"), class_id: get("classguid"), provider: get("provider"), date, version: number.trim().to_string() }
}

/// Quanto ocupa uma pasta, com as de dentro.
pub fn folder_size(folder: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else { return 0 };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            // Um atalho para outra pasta contaria o que não é daqui (ou daria voltas).
            Ok(meta) if meta.file_type().is_symlink() => 0,
            Ok(meta) if meta.is_dir() => folder_size(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Quem assinou um pacote, conferido pelo Windows no catálogo que o acompanha.
fn package_signature(inf: &str) -> (&'static str, String) {
    let mut info = SP_INF_SIGNER_INFO_V2_W { cbSize: size_of::<SP_INF_SIGNER_INFO_V2_W>() as u32, ..Default::default() };
    let path = wide(inf);
    // SAFETY: o caminho termina em zero e a estrutura vai com o tamanho dela.
    let code = unsafe { if SetupVerifyInfFileW(PCWSTR(path.as_ptr()), None, &mut info).as_bool() { 0 } else { GetLastError().0 } };
    // Copiado antes: em 32 bits a estrutura não é alinhada.
    let signer = info.DigitalSigner;
    let verdict = signature_text(code);
    (verdict, if matches!(verdict, "" | "Sem assinatura") { String::new() } else { text(&signer) })
}

/// O que se conclui da resposta do Windows, com as palavras da coluna "Assinatura".
fn signature_text(code: u32) -> &'static str {
    use windows::Win32::Foundation as f;
    const NO_SIGNATURE: u32 = 0x800B_0100;
    match f::WIN32_ERROR(code) {
        f::WIN32_ERROR(0) | f::ERROR_AUTHENTICODE_TRUSTED_PUBLISHER => "Válida",
        // Assinado por quem o fez, sem que ninguém neste computador tenha dito que confia nele.
        f::ERROR_AUTHENTICODE_TRUST_NOT_ESTABLISHED | f::ERROR_AUTHENTICODE_PUBLISHER_NOT_TRUSTED => "Não confirmada",
        f::ERROR_AUTHENTICODE_DISALLOWED => "Inválida",
        f::ERROR_NO_CATALOG_FOR_OEM_INF | f::ERROR_NO_AUTHENTICODE_CATALOG | f::WIN32_ERROR(NO_SIGNATURE) => "Sem assinatura",
        _ => "",
    }
}

fn packages() -> Vec<Line> {
    let folder = format!("{}\\INF", windows_directory());
    let Ok(entries) = std::fs::read_dir(&folder) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        // "oem12.inf": os que não vieram com o Windows.
        if !name.strip_prefix("oem").and_then(|rest| rest.strip_suffix(".inf")).is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        let path = format!("{folder}\\{name}");
        let inf = std::fs::read(&path).map(|data| parse_inf(&inf_text(&data))).unwrap_or_default();
        let mut buffer = [0u16; 520];
        let stored = if unsafe { SetupGetInfDriverStoreLocationW(PCWSTR(wide(&path).as_ptr()), None, PCWSTR::null(), &mut buffer, None) }.is_ok() { text(&buffer) } else { String::new() };
        let size = std::path::Path::new(&*crate::compat::native(&stored)).parent().filter(|_| !stored.is_empty()).map_or(0, folder_size);
        let (signature, signer) = package_signature(&path);
        out.push(Line {
            key: format!("package\\{name}"),
            signature,
            signer,
            provider: inf.provider.clone(),
            name: stored.rsplit('\\').next().filter(|name| !name.is_empty()).unwrap_or(&name).to_string(),
            short: name.clone(),
            kind: class_name(&parse_guid(&inf.class_id).unwrap_or_default(), &inf.class),
            path: if stored.is_empty() { path } else { stored },
            company: inf.provider,
            version: inf.version,
            date: inf.date,
            installed: entry.metadata().ok().and_then(|meta| meta.created().ok()).map_or(String::new(), |time| process::local_time(services::filetime(time))),
            package: name,
            size: if size == 0 { String::new() } else { thousands(size.div_ceil(1024)) },
            ..Default::default()
        });
    }
    out
}

/// Quem usa cada pacote e quais já foram substituídos por um mais novo do mesmo nome.
fn judge_packages(packages: &mut [Line], devices: &[Device]) {
    let mut uses: HashMap<&str, (usize, usize)> = HashMap::new();
    for device in devices.iter().filter(|device| !device.package.is_empty()) {
        let count = uses.entry(&device.package).or_default();
        if device.present { count.0 += 1 } else { count.1 += 1 }
    }
    let rank = |line: &Line| {
        let day = line.date.split('/').rev().fold(0u32, |all, part| all * 100 + part.parse::<u32>().unwrap_or(0));
        (day, line.version.split('.').map(|part| part.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>())
    };
    let mut newest: HashMap<String, (u32, Vec<u32>)> = HashMap::new();
    for line in packages.iter() {
        let best = newest.entry(line.name.to_lowercase()).or_default();
        *best = rank(line).max(best.clone());
    }
    for line in packages {
        (line.state, line.notes) = match uses.get(line.short.as_str()) {
            Some((0, absent)) => ("Sem uso agora".to_string(), vec![if *absent == 1 { "de 1 dispositivo desconectado".to_string() } else { format!("de {absent} dispositivos desconectados") }]),
            Some((1, _)) => ("Em uso".to_string(), vec!["por 1 dispositivo".to_string()]),
            Some((present, _)) => ("Em uso".to_string(), vec![format!("por {present} dispositivos")]),
            None => ("Sem uso".to_string(), Vec::new()),
        };
        if newest.get(&line.name.to_lowercase()).is_some_and(|best| *best > rank(line)) {
            line.notes.push("há outro mais novo com este nome".to_string());
        }
    }
}

// --- A página ---------------------------------------------------------------------------------------

pub fn drivers(_: Vec<u32>) -> Data {
    // As leituras demoradas correm ao mesmo tempo.
    let (diary, stored, modules, wakers) = (std::thread::spawn(Diary::read), std::thread::spawn(packages), std::thread::spawn(loaded), std::thread::spawn(wakers));
    let listed = services::list(SERVICE_DRIVER, true);
    let entries = listed.as_deref().unwrap_or(&[]);
    let paths: Vec<&str> = entries.iter().map(|e| e.file.as_str()).collect();
    let files = services::files(&paths);
    let known: Drivers = entries.iter().zip(&files).map(|(e, file)| (e.name.to_lowercase(), (e, file))).collect();
    let ids = device_ids();
    let wakers = wakers.join().unwrap_or_default();
    let devices: Vec<Device> = std::thread::scope(|scope| {
        let parts: Vec<_> = ids.chunks(ids.len().div_ceil(4).max(1)).map(|part| scope.spawn(|| part.iter().filter_map(|id| device(id, &known, &wakers)).collect::<Vec<_>>())).collect();
        parts.into_iter().flat_map(|part| part.join().unwrap_or_default()).collect()
    });
    let (diary, mut stored, modules) = (diary.join().unwrap_or_default(), stored.join().unwrap_or_default(), modules.join().unwrap_or_default());
    judge_packages(&mut stored, &devices);

    let mut data = Data::default();
    let summary = data.group("Resumo", &["Resumo"]);
    let states: Vec<usize> = services::GROUPS.iter().map(|name| data.group(*name, &["Drivers", name])).collect();
    let orphans = data.group("Carregados sem serviço", &["Drivers", "Carregados sem serviço"]);
    let stack = data.group("Filtros do sistema de arquivos", &["Filtros", "Sistema de arquivos"]);
    let classes = data.group("Filtros das classes de dispositivos", &["Filtros", "Classes de dispositivos"]);
    let broken = data.group("Dispositivos com problema", &["Dispositivos com problema"]);
    let working = data.group("Dispositivos", &["Dispositivos"]);
    let shelf = data.group("Pacotes de driver", &["Pacotes de driver"]);

    let mut rows = Vec::new();
    let (filters, live) = filters(entries);
    for row in summary_lines(&modules, &devices, &stored) {
        rows.push(row.row(summary));
    }
    let (above, safe) = (services::Dependents::read(), services::SafeMode::read());
    let by_file: HashMap<String, &Loaded> = modules.iter().map(|module| (file_name(&module.path), module)).collect();
    let mut seen: HashSet<String> = HashSet::new();
    for (e, file) in entries.iter().zip(&files) {
        let mut line = driver_of(&e.name, &known);
        if let Some(module) = by_file.get(&file_name(&e.file)) {
            seen.insert(file_name(&module.path));
            memory(&mut line, module);
        }
        line.key = e.name.clone();
        line.kind = e.kind.to_string();
        line.depends = e.depends.join(", ");
        line.above = above.of(&e.name);
        line.safe = safe.of(e, true);
        line.switched = diary.switched(e);
        line.exit = e.exit.clone();
        line.faults = diary.faults(e);
        line.installed = diary.installed(e);
        line.changed = e.changed.clone();
        line.error_control = e.error_control.to_string();
        line.load_group = e.load_group.clone();
        line.changers = e.changers.clone();
        line.starters = e.starters.clone();
        line.writers = file.writers.clone();
        line.installer = diary.installer(e);
        line.size = if file.found { thousands(file.size.div_ceil(1024)) } else { String::new() };
        line.altitude = filters.iter().find(|filter| filter.name.eq_ignore_ascii_case(&e.name)).map_or(String::new(), |filter| filter.altitude.clone());
        line.notes = above.trouble(&e.name).iter().chain(&e.notes).cloned().collect();
        if !file.found && !e.file.is_empty() {
            line.notes.insert(0, services::MISSING.to_string());
        }
        rows.push(line.row(states[services::group_of(e.state)]));
    }
    // Os do núcleo do Windows, as cópias para gravar a tela azul, e o que não se registrou.
    let loose: Vec<&Loaded> = modules.iter().filter(|module| !seen.contains(&file_name(&module.path))).collect();
    let paths: Vec<&str> = loose.iter().map(|module| module.path.as_str()).collect();
    for (module, file) in loose.iter().zip(services::files(&paths)) {
        let name = module.path.rsplit('\\').next().unwrap_or(&module.path).to_string();
        let mut line = Line {
            key: format!("module\\{}", module.path.to_lowercase()),
            icon: module.path.clone(),
            path: module.path.clone(),
            product: file.info.product,
            company: file.info.company,
            description: file.info.description,
            state: "Carregado".to_string(),
            version: file.info.version,
            date: file.date,
            size: if file.found { thousands(file.size.div_ceil(1024)) } else { String::new() },
            ..Default::default()
        };
        if !file.found {
            // O Windows as cria só na memória, para ter com que gravar se ele próprio cair.
            line.notes.push(if name.to_lowercase().starts_with("dump_") { "cópia só na memória, para gravar os dados de uma tela azul".to_string() } else { services::MISSING.to_string() });
        }
        line.name = name;
        memory(&mut line, module);
        rows.push(line.row(orphans));
    }
    for filter in filters {
        let mut line = driver_of(&filter.name, &known);
        line.key = format!("filter\\{}", filter.name);
        line.kind = altitude_kind(&filter.altitude).to_string();
        line.altitude = filter.altitude;
        if live {
            if !filter.volumes.is_empty() {
                line.notes.push(format!("nos volumes {}", filter.volumes.join(", ")));
            } else if filter.instances == Some(0) {
                line.notes.push("em nenhum volume agora".to_string());
            }
        } else {
            line.notes.push("pelo registro: o Windows não deixou perguntar quais estão ativos".to_string());
        }
        rows.push(line.row(stack));
    }
    rows.extend(class_filters(&known).into_iter().map(|line| line.row(classes)));
    rows.extend(devices.into_iter().map(|device| device.line.row(if device.trouble { broken } else { working })));
    rows.extend(stored.into_iter().map(|line| line.row(shelf)));
    // Na pilha de filtros a ordem é a de quem vê os arquivos primeiro.
    let altitude = |row: &Row| if row.group == stack { -(row.cells[14].parse::<f64>().unwrap_or(0.0) * 1e4) as i64 } else { 0 };
    let named = |row: &Row| if row.group == summary { String::new() } else { row.cells[0].to_lowercase() };
    rows.sort_by_cached_key(|row| (row.group, altitude(row), named(row)));
    data.rows = rows;
    data
}

fn memory(line: &mut Line, module: &Loaded) {
    line.memory = thousands((module.size as u64).div_ceil(1024));
    line.order = (module.order as u32 + 1).to_string();
    if module.base != 0 {
        line.address = if module.base > u32::MAX as u64 { format!("0x{:016X}", module.base) } else { format!("0x{:08X}", module.base) };
    }
}

fn summary_lines(modules: &[Loaded], devices: &[Device], packages: &[Line]) -> Vec<Line> {
    let said = |name: &str, value: String, detail: String| Line { key: format!("summary\\{name}"), name: own(name), state: value, notes: Some(detail).filter(|text| !text.is_empty()).into_iter().collect(), ..Default::default() };
    let mut out = Vec::new();
    if !modules.is_empty() {
        out.push(said("Drivers carregados", thousands(modules.len() as u64), format!("ocupam {} da memória", bytes(modules.iter().map(|module| module.size as f64).sum()))));
    }
    let trouble = devices.iter().filter(|device| device.trouble).count();
    let present = devices.iter().filter(|device| device.present).count();
    if present > 0 {
        out.push(said("Dispositivos no computador", thousands(present as u64), format!("e mais {} que já estiveram", thousands((devices.len() - present) as u64))));
        out.push(said("Dispositivos com problema", if trouble == 0 { "Nenhum".to_string() } else { trouble.to_string() }, String::new()));
    }
    if !packages.is_empty() {
        let idle = packages.iter().filter(|line| line.state != "Em uso").count();
        out.push(said("Pacotes instalados", packages.len().to_string(), if idle == 0 { String::new() } else { format!("{idle} sem uso agora") }));
    }
    let settings = Key::open(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management", KEY_WOW64_64KEY);
    if let Some(settings) = settings {
        let (value, detail) = verifier(&settings.text("VerifyDrivers"), settings.dword("VerifyDriverLevel"));
        out.push(said("Verificador de drivers", value, detail));
    }
    out
}

/// O teste que o Windows faz dos drivers a pedido: deixa o computador lento, e às vezes
/// alguém o esquece ligado.
fn verifier(drivers: &str, level: Option<u32>) -> (String, String) {
    match (drivers.trim(), level) {
        ("", _) => ("Desligado".to_string(), String::new()),
        ("*", _) => ("Ligado".to_string(), "para todos os drivers; deixa o computador mais lento".to_string()),
        (names, Some(level)) => ("Ligado".to_string(), format!("para {names}, com o nível 0x{level:X}; deixa o computador mais lento")),
        (names, None) => ("Ligado".to_string(), format!("para {names}; deixa o computador mais lento")),
    }
}

/// O assunto de uma linha, para o filtro rápido.
pub fn subject(row: &Row) -> String {
    match row.key.split_once('\\').map(|(start, _)| start) {
        None | Some("module") => "Drivers",
        Some("filter" | "class") => "Filtros",
        Some("device") => "Dispositivos",
        Some("package") => "Pacotes de driver",
        _ => "Resumo",
    }
    .to_string()
}

/// O estado de um driver, com o nome que a escolha gravada sempre teve ("" para o resto).
pub fn state(row: &Row) -> String {
    if row.key.contains('\\') {
        return String::new();
    }
    match row.cells.get(CELL_STATE).map(String::as_str) {
        Some("Executando") => services::GROUPS[0],
        Some("Pausado") => services::GROUPS[1],
        Some("Parado") => services::GROUPS[3],
        _ => services::GROUPS[2],
    }
    .to_string()
}

/// É um serviço (o que se inicia, para e exclui) e não outra coisa da página?
pub fn is_service(key: &str) -> bool {
    !key.contains('\\')
}

pub fn absent(row: &Row) -> bool {
    row.key.starts_with("device\\") && row.cells.get(CELL_STATE).is_some_and(|state| state == ABSENT)
}

/// Os níveis da linha na árvore, abaixo do grupo: a classe de dispositivos e dos pacotes.
pub fn steps(row: &Row) -> Option<Vec<Step>> {
    let kind = row.cells.get(CELL_KIND).map_or("", String::as_str);
    match row.key.split_once('\\').map(|(start, _)| start) {
        None => None,
        Some("device") if !row.cells.get(CELL_STATE).is_some_and(|state| state.starts_with("Código")) && !kind.is_empty() => Some(vec![Step::many(kind)]),
        Some("package" | "class") if !kind.is_empty() => Some(vec![Step::many(kind)]),
        Some(_) => Some(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modulos_do_nucleo() {
        for pointer in [8usize, 4] {
            let entry = 3 * pointer + 16 + 256;
            let mut data = vec![0u8; pointer + entry * 3];
            data[0] = 2;
            for (i, (name, base, size)) in [("\\SystemRoot\\system32\\ntoskrnl.exe", 0x8000_1000u64, 0x1000u32), ("dump_x.sys", 0, 5)].into_iter().enumerate() {
                let at = pointer + i * entry;
                data[at + 2 * pointer..at + 3 * pointer].copy_from_slice(&base.to_le_bytes()[..pointer]);
                data[at + 3 * pointer..at + 3 * pointer + 4].copy_from_slice(&size.to_le_bytes());
                data[at + 3 * pointer + 8] = i as u8;
                data[at + 3 * pointer + 16..][..name.len()].copy_from_slice(name.as_bytes());
            }
            let found = parse_loaded(&data, pointer);
            assert_eq!(found.iter().map(|m| (m.base, m.size, m.order)).collect::<Vec<_>>(), [(0x8000_1000, 0x1000, 0), (0, 5, 1)]);
            assert!(found[0].path.to_lowercase().ends_with(":\\windows\\system32\\ntoskrnl.exe") && found[1].path.ends_with("\\dump_x.sys"), "{found:?}");
        }
        // Uma contagem que não cabe nos dados não leva a ler fora deles.
        assert!(parse_loaded(&[255, 0, 0, 0, 1], 8).is_empty() && parse_loaded(&[], 4).is_empty());
        let windir = windows_directory();
        assert_eq!(loaded_path(&format!("{}\\x.sys", &windir[2..])), format!("{windir}\\x.sys"));
    }

    fn put(data: &mut Vec<u8>, at: usize, text: &str) {
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let offset = data.len() as u16;
        data[at..at + 2].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
        data[at + 2..at + 4].copy_from_slice(&offset.to_le_bytes());
        data.extend(bytes);
    }

    #[test]
    fn filtros_de_arquivos() {
        let mut modern = vec![0u8; 28];
        (modern[4], modern[16]) = (1, 3);
        put(&mut modern, 20, "WdFilter");
        put(&mut modern, 24, "328010");
        assert_eq!(parse_filter(&modern), Some(Filter { name: "WdFilter".into(), altitude: "328010".into(), instances: Some(3), volumes: Vec::new() }));
        let mut old = vec![0u8; 20];
        old[4] = 2;
        put(&mut old, 12, "antigo");
        assert_eq!(parse_filter(&old), Some(Filter { name: "antigo".into(), ..Default::default() }));
        let mut instance = vec![0u8; 20];
        put(&mut instance, 12, "\\Device\\HarddiskVolume3");
        assert_eq!(parse_volume(&instance).as_deref(), Some("\\Device\\HarddiskVolume3"));
        // Cortados, não são lidos.
        assert_eq!((parse_filter(&modern[..30]), parse_filter(&[]), parse_volume(&instance[..30])), (None, None, None));
        assert_eq!(["328010", "46000", "180451.5", "", "999999", "25000"].map(altitude_kind), ["Antivírus", "Na base da pilha", "Armazenamento em níveis", "", "", "Do próprio Windows"]);
    }

    #[test]
    fn estado_de_um_dispositivo() {
        assert_eq!(state_of(Some((8, 0))), ("Funcionando".into(), false));
        assert_eq!(state_of(Some((0x400, 28))), ("Código 28: sem driver instalado".into(), true));
        assert_eq!(state_of(Some((0x400, 900))), ("Código 900".into(), true));
        assert_eq!((state_of(None), state_of(Some((0x400, 45)))), ((ABSENT.into(), false), (ABSENT.into(), false)));
        // Todos os números que o Windows define têm explicação.
        assert!((1..=57).filter(|code| *code != 45).all(|code| !problem_text(code).is_empty()));
    }

    #[test]
    fn energia_de_um_dispositivo() {
        let data = |state: u32, abilities: u32| [56u32, state, abilities, 0, 0, 0].iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!([power_of(&data(1, 0x1)), power_of(&data(4, 0x89)), power_of(&data(0, 0x80_0000))], [("Ligado (D0)", false), ("Desligado (D3)", true), ("", true)]);
        assert_eq!((power_of(&data(1, 1)[..8]), power_of(&[]), power_of(&[0; 24])), (("", false), ("", false), ("", false)));
        let object = |name: &str, on: &str| vec![("Enable".to_string(), on.to_string()), ("InstanceName".to_string(), name.to_string())];
        let found = wakers_from(&[object("USB\\VID_046D&PID_C52B\\5&1_0", "Sim"), object("PCI\\VEN_8086\\3&2_0", "Não"), object("", "Sim")]);
        assert_eq!((found.get("usb\\vid_046d&pid_c52b\\5&1"), found.get("pci\\ven_8086\\3&2"), found.len()), (Some(&true), Some(&false), 2));
    }

    #[test]
    fn quem_fez_o_dispositivo() {
        // O driver é da Microsoft, mas o pendrive não.
        assert_eq!(maker("SanDisk".into(), "Microsoft"), "SanDisk");
        assert_eq!(maker("(Dispositivos de sistema padrão)".into(), "Microsoft"), "Microsoft");
        assert_eq!((maker(String::new(), "Intel"), maker("(padrão)".into(), "")), ("Intel".to_string(), "(padrão)".to_string()));
        assert_eq!([0, 0xE000_0241, 0xE000_0242, 0xE000_022F, 0x800B_0100, 5].map(signature_text), ["Válida", "Válida", "Não confirmada", "Sem assinatura", "Sem assinatura", ""]);
    }

    #[test]
    fn o_dia_sem_o_fuso() {
        // 1/1/1601, 1/1/1970, 29/2/2024 e 31/12/1999.
        assert_eq!([1, 116_444_736_000_000_000, 133_536_384_000_000_000, 125_910_720_000_000_000].map(day), ["01/01/1601", "01/01/1970", "29/02/2024", "31/12/1999"]);
        assert_eq!(day(0), "");
    }

    #[test]
    fn um_pacote() {
        let text = "; cabeçalho\r\n[Version]\r\nSignature = \"$WINDOWS NT$\"\r\nClass=Display ; a classe\r\nClassGuid={4d36e968-e325-11ce-bfc1-08002be10318}\r\nProvider=%Quem%\r\nDriverVer = 11/14/2026, 32.0.15.6094\r\n[Outra]\r\nClass=x\r\n[Strings]\r\nQuem = \"Fabrica; Cia\"\r\n[Strings.0416]\r\nQuem=\"z\"";
        let inf = parse_inf(text);
        assert_eq!(inf, Inf { class: "Display".into(), class_id: "{4d36e968-e325-11ce-bfc1-08002be10318}".into(), provider: "Fabrica; Cia".into(), date: "14/11/2026".into(), version: "32.0.15.6094".into() });
        let wide: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(parse_inf(&inf_text(&wide)), inf);
        assert_eq!(parse_inf("[Version]\nDriverVer=99/99/2020"), Inf::default());
        assert_eq!(parse_guid(&inf.class_id).map(|id| id.data1), Some(0x4d36e968));
        assert_eq!((parse_guid(""), parse_guid("{4d36}")), (None, None));
        let mut packages = vec![
            Line { name: "a.inf".into(), short: "oem1.inf".into(), date: "01/02/2020".into(), version: "1.9".into(), ..Default::default() },
            Line { name: "A.inf".into(), short: "oem2.inf".into(), date: "01/02/2020".into(), version: "1.10".into(), ..Default::default() },
        ];
        let device = |package: &str, present| Device { line: Line::default(), package: package.into(), present, trouble: false };
        judge_packages(&mut packages, &[device("oem2.inf", true), device("oem2.inf", true), device("oem1.inf", false), device("", true)]);
        assert_eq!((packages[0].state.as_str(), packages[0].notes.join("; ").as_str()), ("Sem uso agora", "de 1 dispositivo desconectado; há outro mais novo com este nome"));
        assert_eq!((packages[1].state.as_str(), packages[1].notes.join("; ").as_str()), ("Em uso", "por 2 dispositivos"));
    }

    #[test]
    fn verificador_de_drivers() {
        assert_eq!(verifier("", Some(0x9BB)).0, "Desligado");
        assert_eq!(verifier("a.sys", Some(0x9BB)), ("Ligado".into(), "para a.sys, com o nível 0x9BB; deixa o computador mais lento".into()));
    }

    #[test]
    fn drivers_desta_maquina() {
        let start = std::time::Instant::now();
        let data = drivers(Vec::new());
        println!("em {:?}", start.elapsed());
        let titles: Vec<&str> = crate::sections::SECTIONS[5].columns.iter().map(|c| c.title).collect();
        assert_eq!(titles.len(), COLUMNS);
        assert_eq!((titles[CELL_STATE], titles[CELL_NOTES], titles[CELL_KIND], titles[CELL_COMPANY]), ("Estado", "Detalhes", "Tipo de driver", "Nome da empresa"));
        for row in &data.rows {
            assert_eq!(row.cells.len(), COLUMNS);
            println!("[{}] {}", data.path(row.group).join(" > "), row.cells.iter().zip(&titles).filter(|(cell, _)| !cell.is_empty()).map(|(cell, title)| format!("{title}={cell}")).collect::<Vec<_>>().join(" | "));
        }
        let mut keys: Vec<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), data.rows.len());
    }
}
