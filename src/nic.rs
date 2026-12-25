//! Dados da placa de rede: o driver, o que foi negociado no enlace, os contadores que a placa mantém e as
//! configurações avançadas do driver.
//!
//! Vem de dois lugares, ambos só de leitura e sem precisar de administrador:
//! perguntas diretas ao driver (os OIDs do NDIS, por
//! `IOCTL_NDIS_QUERY_GLOBAL_STATS`) e o registro (a chave de classe do
//! adaptador, onde o driver publica cada configuração e os nomes dos valores).
//! Não há lista livre de contadores: cada driver responde
//! a um subconjunto dos OIDs padrão, e o que ele recusa é listado à parte.
//!
//! O módulo não depende do resto do programa.

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE};
use windows::Win32::NetworkManagement::Ndis::{
    OID_802_3_CURRENT_ADDRESS, OID_802_3_MAXIMUM_LIST_SIZE, OID_802_3_PERMANENT_ADDRESS, OID_802_3_RCV_ERROR_ALIGNMENT, OID_802_3_RCV_OVERRUN,
    OID_802_3_XMIT_DEFERRED, OID_802_3_XMIT_HEARTBEAT_FAILURE, OID_802_3_XMIT_LATE_COLLISIONS, OID_802_3_XMIT_MAX_COLLISIONS,
    OID_802_3_XMIT_MORE_COLLISIONS, OID_802_3_XMIT_ONE_COLLISION, OID_802_3_XMIT_TIMES_CRS_LOST, OID_802_3_XMIT_UNDERRUN,
    OID_GEN_CURRENT_PACKET_FILTER, OID_GEN_LINK_STATE, OID_GEN_MAX_LINK_SPEED, OID_GEN_MAXIMUM_FRAME_SIZE,
    OID_GEN_MAXIMUM_SEND_PACKETS, OID_GEN_MAXIMUM_TOTAL_SIZE, OID_GEN_RCV_CRC_ERROR, OID_GEN_RCV_DISCARDS, OID_GEN_RCV_ERROR, OID_GEN_RCV_NO_BUFFER,
    OID_GEN_RCV_OK, OID_GEN_RECEIVE_BUFFER_SPACE, OID_GEN_STATISTICS, OID_GEN_TRANSMIT_BUFFER_SPACE, OID_GEN_TRANSMIT_QUEUE_LENGTH,
    OID_GEN_XMIT_DISCARDS, OID_GEN_XMIT_ERROR, OID_GEN_XMIT_OK,
};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_MULTI_SZ, REG_QWORD, REG_VALUE_TYPE, RRF_RT_ANY, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegLoadMUIStringW, RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR};

const IOCTL_NDIS_QUERY_GLOBAL_STATS: u32 = 0x0017_0002;
/// A classe dos adaptadores de rede no registro.
const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";

/// Um bloco de dados da placa: título e pares rótulo/valor.
pub struct Block {
    pub title: &'static str,
    pub rows: Vec<(String, String)>,
    /// O que o driver recusou responder.
    pub missing: Vec<&'static str>,
}

/// Tudo o que se sabe da placa, em blocos prontos para mostrar.
#[derive(Default)]
pub struct Nic {
    pub blocks: Vec<Block>,
    /// O identificador do dispositivo no Windows.
    pub device: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

fn speed(bits: u64) -> String {
    match bits {
        0 | u64::MAX => "—".to_string(),
        b if b >= 1_000_000_000 => format!("{} Gbps", trim(b as f64 / 1e9)),
        b if b >= 1_000_000 => format!("{} Mbps", trim(b as f64 / 1e6)),
        b => format!("{} kbps", trim(b as f64 / 1e3)),
    }
}

fn trim(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').replace('.', ",")
}

// --- Perguntas ao driver ---------------------------------------------------------

struct Device(HANDLE);

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Device {
    /// Abre a placa pelo GUID da interface, sem pedir acesso nenhum: basta
    /// para as consultas.
    fn open(guid: &str) -> Option<Self> {
        let path = wide(&format!(r"\\.\{guid}"));
        let handle = unsafe {
            CreateFileW(PCWSTR(path.as_ptr()), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
        };
        handle.ok().map(Self)
    }

    /// A resposta crua a um OID, se o driver responde.
    fn query(&self, oid: u32) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; 512];
        let mut got = 0u32;
        unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_NDIS_QUERY_GLOBAL_STATS,
                Some(&oid as *const u32 as *const c_void),
                4,
                Some(buf.as_mut_ptr() as *mut c_void),
                buf.len() as u32,
                Some(&mut got),
                None,
            )
            .ok()?;
        }
        buf.truncate(got as usize);
        Some(buf)
    }

    /// Um contador: os drivers respondem com 32 ou 64 bits.
    fn number(&self, oid: u32) -> Option<u64> {
        let data = self.query(oid)?;
        match data.len() {
            4 => Some(u32::from_le_bytes(data[..4].try_into().ok()?) as u64),
            8 => Some(u64::from_le_bytes(data[..8].try_into().ok()?)),
            _ => None,
        }
    }
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    data.get(at..at + 8).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes)
}

fn mac(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-")
}

/// O que foi negociado no enlace.
fn link(device: &Device) -> Block {
    let mut rows = Vec::new();
    let mut add = |label: &str, value: String| rows.push((label.to_string(), value));
    // NDIS_LINK_STATE: cabeçalho (4), mídia, duplex, (4), envio, recebimento, pausa, negociação.
    if let Some(state) = device.query(OID_GEN_LINK_STATE).filter(|d| d.len() >= 40) {
        let (tx, rx) = (u64_at(&state, 16), u64_at(&state, 24));
        add("Velocidade negociada", if tx == rx { speed(tx) } else { format!("{} (envio) / {} (recebimento)", speed(tx), speed(rx)) });
        let duplex = match u32_at(&state, 8) {
            1 => "Half duplex (um sentido por vez)",
            2 => "Full duplex (os dois sentidos juntos)",
            _ => "Desconhecido",
        };
        add("Duplex", duplex.to_string());
        let pause = match u32_at(&state, 32) {
            0 => "Sem suporte",
            1 => "Só envia quadros de pausa",
            2 => "Só obedece a quadros de pausa",
            3 => "Envia e obedece (Rx e Tx)",
            _ => "Desconhecido",
        };
        add("Controle de fluxo (pausa)", pause.to_string());
        let flags = u32_at(&state, 36);
        let negotiated: Vec<&str> =
            [(1, "velocidade de envio"), (2, "velocidade de recebimento"), (4, "duplex"), (8, "pausa")].into_iter().filter(|(bit, _)| flags & bit != 0).map(|(_, name)| name).collect();
        add("Negociação automática", if negotiated.is_empty() { "Não (valores fixos)".to_string() } else { format!("Sim: {}", negotiated.join(", ")) });
    }
    // NDIS_LINK_SPEED: envio e recebimento.
    if let Some(max) = device.query(OID_GEN_MAX_LINK_SPEED).filter(|d| d.len() >= 16) {
        let (tx, rx) = (u64_at(&max, 0), u64_at(&max, 8));
        add("Velocidade máxima da placa", if tx == rx { speed(tx) } else { format!("{} / {}", speed(tx), speed(rx)) });
    }
    let permanent = device.query(OID_802_3_PERMANENT_ADDRESS).filter(|d| d.len() == 6);
    let current = device.query(OID_802_3_CURRENT_ADDRESS).filter(|d| d.len() == 6);
    if let Some(permanent) = &permanent {
        let changed = current.as_ref().is_some_and(|c| c != permanent);
        add("Endereço físico de fábrica", format!("{}{}", mac(permanent), if changed { "  (o endereço em uso foi trocado)" } else { "" }));
    }
    if let Some(size) = device.number(OID_GEN_MAXIMUM_FRAME_SIZE) {
        let total = device.number(OID_GEN_MAXIMUM_TOTAL_SIZE).map_or(String::new(), |t| format!("  (quadro inteiro: {} bytes)", thousands(t)));
        add("Maior carga por quadro", format!("{} bytes{total}", thousands(size)));
    }
    if let Some(filter) = device.number(OID_GEN_CURRENT_PACKET_FILTER) {
        let kinds: Vec<&str> = [(1, "dirigidos"), (2, "multidifusão inscrita"), (4, "toda multidifusão"), (8, "difusão"), (0x20, "PROMÍSCUO (tudo o que passa no cabo)")]
            .into_iter()
            .filter(|(bit, _)| filter & bit != 0)
            .map(|(_, name)| name)
            .collect();
        add("Quadros aceitos (filtro)", if kinds.is_empty() { "Nenhum".to_string() } else { kinds.join(", ") });
    }
    if let Some(size) = device.number(OID_802_3_MAXIMUM_LIST_SIZE) {
        add("Endereços de multidifusão que cabem", thousands(size));
    }
    if let (Some(tx), Some(rx)) = (device.number(OID_GEN_TRANSMIT_BUFFER_SPACE), device.number(OID_GEN_RECEIVE_BUFFER_SPACE)) {
        add("Memória de envio / recebimento da placa", format!("{} / {} bytes", thousands(tx), thousands(rx)));
    }
    // Tudo ligado é a placa dizendo que não tem limite.
    if let Some(packets) = device.number(OID_GEN_MAXIMUM_SEND_PACKETS).filter(|packets| *packets < u32::MAX as _) {
        add("Pacotes por pedido de envio", thousands(packets));
    }
    Block { title: "Enlace negociado", rows, missing: Vec::new() }
}

/// NDIS_STATISTICS_INFO: cabeçalho (4), quais valem (4) e dezoito contadores de 64 bits.
/// (bit em SupportedStatistics, posição do contador, rótulo). Os bits pulam do 10 para o 15:
/// os quatro do meio são de outra coisa.
const STATISTICS: [(u32, usize, &str); 18] = [
    (0x0000_0001, 3, "Quadros dirigidos recebidos"),
    (0x0000_0002, 4, "Quadros de multidifusão recebidos"),
    (0x0000_0004, 5, "Quadros de difusão recebidos"),
    (0x0000_0008, 2, "Bytes recebidos"),
    (0x0000_0010, 0, "Recebidos e descartados"),
    (0x0000_0020, 1, "Recebidos com erro"),
    (0x0000_0040, 7, "Quadros dirigidos enviados"),
    (0x0000_0080, 8, "Quadros de multidifusão enviados"),
    (0x0000_0100, 9, "Quadros de difusão enviados"),
    (0x0000_0200, 6, "Bytes enviados"),
    (0x0000_0400, 10, "Erros de envio"),
    (0x0000_8000, 11, "Envios descartados"),
    (0x0001_0000, 12, "Bytes dirigidos recebidos"),
    (0x0002_0000, 13, "Bytes de multidifusão recebidos"),
    (0x0004_0000, 14, "Bytes de difusão recebidos"),
    (0x0008_0000, 15, "Bytes dirigidos enviados"),
    (0x0010_0000, 16, "Bytes de multidifusão enviados"),
    (0x0020_0000, 17, "Bytes de difusão enviados"),
];

/// O que a placa conta, e o que ela diz não contar.
fn statistics(info: &[u8]) -> (Vec<(String, u64)>, Vec<&'static str>) {
    let supported = u32_at(info, 4);
    let (counted, missing): (Vec<_>, Vec<_>) = STATISTICS.into_iter().partition(|(bit, ..)| supported & bit != 0);
    (counted.into_iter().map(|(_, slot, label)| (label.to_string(), u64_at(info, 8 + slot * 8))).collect(), missing.into_iter().map(|(.., label)| label).collect())
}

/// Os contadores que a placa mantém.
fn counters(device: &Device) -> Block {
    let mut rows = Vec::new();
    let mut missing = Vec::new();
    if let Some(info) = device.query(OID_GEN_STATISTICS).filter(|d| d.len() >= 152) {
        let (counted, absent) = statistics(&info);
        rows.extend(counted.into_iter().map(|(label, value)| (label, thousands(value))));
        missing = absent;
    } else {
        for (oid, label) in [
            (OID_GEN_RCV_OK, "Quadros recebidos sem erro"),
            (OID_GEN_XMIT_OK, "Quadros enviados sem erro"),
            (OID_GEN_RCV_ERROR, "Recebidos com erro"),
            (OID_GEN_XMIT_ERROR, "Erros de envio"),
            (OID_GEN_RCV_DISCARDS, "Recebidos e descartados"),
            (OID_GEN_XMIT_DISCARDS, "Envios descartados"),
        ] {
            match device.number(oid) {
                Some(value) => rows.push((label.to_string(), thousands(value))),
                None => missing.push(label),
            }
        }
    }
    for (oid, label) in [
        (OID_GEN_RCV_NO_BUFFER, "Recebidos e perdidos por falta de buffer"),
        (OID_GEN_RCV_CRC_ERROR, "Erros de CRC no recebimento"),
        (OID_GEN_TRANSMIT_QUEUE_LENGTH, "Quadros na fila de envio"),
        (OID_802_3_RCV_ERROR_ALIGNMENT, "Erros de alinhamento"),
        (OID_802_3_RCV_OVERRUN, "Estouros no recebimento (overrun)"),
        (OID_802_3_XMIT_UNDERRUN, "Faltas de dados no envio (underrun)"),
        (OID_802_3_XMIT_ONE_COLLISION, "Envios após uma colisão"),
        (OID_802_3_XMIT_MORE_COLLISIONS, "Envios após várias colisões"),
        (OID_802_3_XMIT_MAX_COLLISIONS, "Envios abandonados por excesso de colisões"),
        (OID_802_3_XMIT_LATE_COLLISIONS, "Colisões tardias"),
        (OID_802_3_XMIT_DEFERRED, "Envios adiados (meio ocupado)"),
        (OID_802_3_XMIT_TIMES_CRS_LOST, "Perdas de portadora durante o envio"),
        (OID_802_3_XMIT_HEARTBEAT_FAILURE, "Falhas de batimento (heartbeat)"),
    ] {
        match device.number(oid) {
            Some(value) => rows.push((label.to_string(), thousands(value))),
            None => missing.push(label),
        }
    }
    Block { title: "Contadores da placa", rows, missing }
}

// --- Registro --------------------------------------------------------------------

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

impl Key {
    fn open(parent: HKEY, path: &str) -> Option<Self> {
        let mut key = HKEY::default();
        let status = unsafe { RegOpenKeyExW(parent, PCWSTR(wide(path).as_ptr()), None, KEY_READ, &mut key) };
        (status == ERROR_SUCCESS).then_some(Self(key))
    }

    /// Um valor como texto: números viram decimal; listas, itens separados por vírgula.
    fn value(&self, name: &str) -> Option<String> {
        let mut buf = vec![0u16; 2048];
        let mut size = (buf.len() * 2) as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let status = unsafe {
            RegGetValueW(self.0, PCWSTR::null(), PCWSTR(wide(name).as_ptr()), RRF_RT_ANY, Some(&mut kind), Some(buf.as_mut_ptr() as *mut c_void), Some(&mut size))
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, size as usize) };
        if kind == REG_DWORD && bytes.len() >= 4 {
            return Some(u32_at(bytes, 0).to_string());
        }
        if kind == REG_QWORD && bytes.len() >= 8 {
            return Some(u64_at(bytes, 0).to_string());
        }
        let units = &buf[..(size as usize / 2).min(buf.len())];
        if kind == REG_MULTI_SZ {
            let items: Vec<String> = units.split(|u| *u == 0).filter(|part| !part.is_empty()).map(String::from_utf16_lossy).collect();
            return Some(items.join(", "));
        }
        let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }

    /// Um texto que pode estar gravado como referência a um recurso
    /// ("@arquivo,-número"): o Windows resolve no idioma do usuário.
    fn text(&self, name: &str) -> Option<String> {
        let raw = self.value(name)?;
        if !raw.starts_with('@') {
            return Some(raw);
        }
        let mut buf = vec![0u16; 512];
        let status = unsafe { RegLoadMUIStringW(self.0, PCWSTR(wide(name).as_ptr()), Some(PWSTR(buf.as_mut_ptr())), (buf.len() * 2) as u32, None, 0, PCWSTR::null()) };
        if status != ERROR_SUCCESS {
            // "@arquivo.inf,%nome%;Texto": o texto literal vem depois do ponto e vírgula.
            return Some(raw.rsplit(';').next().unwrap_or(&raw).to_string());
        }
        let end = buf.iter().position(|u| *u == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0.. {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let status = unsafe { RegEnumKeyExW(self.0, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
            if status != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        names
    }
}

/// A chave de classe do adaptador: a que tem o GUID da interface.
fn class_key(guid: &str) -> Option<Key> {
    let class = Key::open(HKEY_LOCAL_MACHINE, CLASS)?;
    class.subkeys().into_iter().filter(|name| name.len() == 4 && name.bytes().all(|b| b.is_ascii_digit())).find_map(|name| {
        let key = Key::open(class.0, &name)?;
        key.value("NetCfgInstanceId").is_some_and(|id| id.eq_ignore_ascii_case(guid)).then_some(key)
    })
}

/// "3-24-2026" (mês-dia-ano, como o Windows grava) → "24/03/2026".
fn driver_date(raw: &str) -> String {
    let parts: Vec<&str> = raw.split('-').collect();
    match parts.as_slice() {
        [month, day, year] => format!("{day:0>2}/{month:0>2}/{year}"),
        _ => raw.to_string(),
    }
}

/// "(6,0,0)", como o barramento PCI grava → "PCI: barramento 6, dispositivo 0, função 0".
fn location(raw: &str) -> String {
    let numbers: Vec<&str> = raw.trim().trim_start_matches('(').trim_end_matches(')').split(',').map(str::trim).collect();
    match numbers.as_slice() {
        [bus, device, function] if numbers.iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) => {
            format!("PCI: barramento {bus}, dispositivo {device}, função {function}")
        }
        _ => raw.to_string(),
    }
}

/// O driver e o dispositivo.
fn driver(key: &Key) -> Block {
    let mut rows = Vec::new();
    let mut add = |label: &str, value: Option<String>| {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            rows.push((label.to_string(), value));
        }
    };
    add("Dispositivo", key.text("DriverDesc"));
    add("Fornecedor do driver", key.text("ProviderName"));
    add("Versão do driver", key.value("DriverVersion"));
    add("Data do driver", key.value("DriverDate").map(|d| driver_date(&d)));
    let instance = key.value("DeviceInstanceID");
    let device = instance.as_ref().and_then(|id| Key::open(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Enum\{id}")));
    let service = device.as_ref().and_then(|d| d.value("Service"));
    let image = service
        .as_ref()
        .and_then(|s| Key::open(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Services\{s}")))
        .and_then(|s| s.value("ImagePath"))
        .map(|path| path.trim_start_matches(r"\SystemRoot\").to_string());
    add("Arquivo do driver", image);
    add("Serviço do driver", service);
    add("Arquivo de instalação (INF)", key.value("InfPath").map(|inf| match key.value("InfSection") {
        Some(section) if !section.is_empty() => format!("{inf}, seção {section}"),
        _ => inf,
    }));
    add("Fabricante", device.as_ref().and_then(|d| d.text("Mfg")));
    add("Local no barramento", device.as_ref().and_then(|d| d.text("LocationInformation")).map(|place| location(&place)));
    add("Identificador do hardware", key.value("MatchingDeviceId"));
    add("Instância do dispositivo", instance);
    Block { title: "Driver e dispositivo", rows, missing: Vec::new() }
}

/// As configurações avançadas que o driver publica, com o valor em uso.
fn settings(key: &Key) -> Block {
    let mut rows = Vec::new();
    if let Some(params) = Key::open(key.0, r"Ndi\Params") {
        for keyword in params.subkeys() {
            let Some(param) = Key::open(params.0, &keyword) else { continue };
            let label = param.text("ParamDesc").filter(|d| !d.is_empty()).unwrap_or_else(|| keyword.trim_start_matches('*').to_string());
            // Sem valor gravado, vale o padrão do driver.
            let (raw, default) = match key.value(&keyword) {
                Some(raw) => (raw, false),
                None => (param.value("default").unwrap_or_default(), true),
            };
            // Nas listas de escolha, o nome do valor está em Enum.
            let named = Key::open(param.0, "Enum").and_then(|names| names.text(&raw));
            let mut value = match named {
                Some(name) if !name.is_empty() => name,
                _ if raw.is_empty() => "—".to_string(),
                _ => raw,
            };
            if default {
                value.push_str("  (padrão)");
            }
            rows.push((label, value));
        }
    }
    rows.sort_by_key(|(label, _)| label.to_lowercase());
    Block { title: "Configurações do driver", rows, missing: Vec::new() }
}

impl Nic {
    /// O que muda: o enlace e os contadores, perguntados ao driver pelo GUID da
    /// interface ("{…}").
    pub fn live(guid: &str) -> Vec<Block> {
        let mut blocks = Device::open(guid).map_or(Vec::new(), |device| vec![link(&device), counters(&device)]);
        blocks.retain(|block| !block.rows.is_empty());
        blocks
    }

    /// O que não muda sozinho: o driver e as configurações dele, do registro.
    pub fn still(guid: &str) -> Self {
        let Some(key) = class_key(guid) else { return Self::default() };
        let mut blocks = vec![driver(&key), settings(&key)];
        blocks.retain(|block| !block.rows.is_empty());
        Self { blocks, device: key.value("DeviceInstanceID").unwrap_or_default() }
    }
}

/// As interfaces que têm um dispositivo no registro.
pub fn guids() -> Vec<String> {
    let Some(class) = Key::open(HKEY_LOCAL_MACHINE, CLASS) else { return Vec::new() };
    class.subkeys().iter().filter_map(|name| Key::open(class.0, name)?.value("NetCfgInstanceId")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contadores_que_o_driver_informa() {
        // O cabeçalho, os sinais e 18 contadores de 64 bits.
        let fake = |flags: u32| {
            let mut info = vec![0u8; 8 + 18 * 8];
            info[4..8].copy_from_slice(&flags.to_le_bytes());
            for slot in 0..18u64 {
                info[8 + slot as usize * 8..][..8].copy_from_slice(&(100 + slot).to_le_bytes());
            }
            info
        };
        let all = STATISTICS.iter().fold(0, |sum, (bit, ..)| sum | bit);
        let (known, missing) = statistics(&fake(all));
        assert_eq!((known.len(), missing.len()), (18, 0));
        for (bit, slot, name) in STATISTICS {
            let (known, missing) = statistics(&fake(bit));
            assert_eq!((known, missing.len()), (vec![(name.to_string(), 100 + slot as u64)], 17));
        }
    }
}
