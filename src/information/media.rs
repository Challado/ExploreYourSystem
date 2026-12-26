//! Placas de vídeo e som: as placas, pelo WMI, e as saídas e entradas de som, com o
//! formato, o volume e qual é a padrão.

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATEMASK_ALL, EDataFlow, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, PKEY_AudioEndpoint_FormFactor, PKEY_AudioEngine_DeviceFormat, eCapture, eCommunications, eConsole,
    eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

use super::{CARDS, PLAYBACK, RECORDING, SOUND};
use crate::facts::{Entry, Line, field, joined, line, under};
use crate::perf::thousands;
use crate::wmi;

/// "1920 × 1080, 32 bits · 60 Hz" ("" sem monitor ligado).
fn mode([width, height, bits, rate]: [&str; 4]) -> String {
    let known = |text: &str| !matches!(text, "" | "0");
    if !known(width) || !known(height) {
        return String::new();
    }
    let size = if known(bits) { format!("{width} × {height}, {bits} bits") } else { format!("{width} × {height}") };
    // 1 é "a taxa de fábrica da placa", que não diz quanto é.
    joined([size, if known(rate) && rate != "1" { format!("{rate} Hz") } else { String::new() }])
}

pub fn cards() -> Vec<Entry> {
    let mut out = Vec::new();
    for card in wmi::query("root\\cimv2", "SELECT Name, DriverVersion, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentBitsPerPixel, CurrentRefreshRate FROM Win32_VideoController", 16).unwrap_or_default() {
        let driver = field(&card, "DriverVersion");
        let mode = mode(["CurrentHorizontalResolution", "CurrentVerticalResolution", "CurrentBitsPerPixel", "CurrentRefreshRate"].map(|name| field(&card, name)));
        // Sem monitor ligado não há modo, e a placa existe mesmo assim.
        out.extend(under(CARDS, [line(field(&card, "Name"), if mode.is_empty() { "sem monitor".to_string() } else { mode }, if driver.is_empty() { String::new() } else { format!("driver {driver}") })]));
    }
    for device in wmi::query("root\\cimv2", "SELECT Name, Manufacturer, Status FROM Win32_SoundDevice", 32).unwrap_or_default() {
        let status = match field(&device, "Status") {
            "OK" => "Funcionando",
            "" => "Não informado",
            other => other,
        };
        out.extend(under(SOUND, [line(field(&device, "Name"), status, field(&device, "Manufacturer")).alert(!matches!(status, "Funcionando" | "Não informado"))]));
    }
    out
}

/// O que é, de verdade, uma saída ou entrada (`EndpointFormFactor`).
fn shape(form: u32) -> &'static str {
    ["pela rede", "alto-falantes", "entrada ou saída de linha", "fones de ouvido", "microfone", "fones com microfone", "telefone", "digital, sem descompactar", "digital (S/PDIF)", "pelo cabo do monitor"].get(form as usize).copied().unwrap_or("")
}

/// Um `WAVEFORMATEX`: a taxa, os bits de verdade e os canais.
fn format(data: &[u8]) -> String {
    let word = |at: usize| data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let (Some(tag), Some(channels), Some(low), Some(high), Some(bits)) = (word(0), word(2), word(4), word(6), word(14)) else { return String::new() };
    let rate = (high as u32) << 16 | low as u32;
    // No formato estendido, os bits que valem vêm à parte (24 dentro de 32).
    let bits = if tag == 0xFFFE { word(18).filter(|valid| (1..=bits).contains(valid)).unwrap_or(bits) } else { bits };
    if !(1000..=1_000_000).contains(&rate) || !(1..=64).contains(&channels) || !(1..=64).contains(&bits) {
        return String::new();
    }
    let channels = match channels {
        1 => "mono".to_string(),
        2 => "estéreo".to_string(),
        n => format!("{n} canais"),
    };
    joined([format!("{} Hz", thousands(rate as u64)), format!("{bits} bits"), channels])
}

enum Value {
    Text(String),
    Number(u32),
    Bytes(Vec<u8>),
}

fn property(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<Value> {
    unsafe {
        let mut raw: PROPVARIANT = store.GetValue(key).ok()?;
        let inner = &raw.Anonymous.Anonymous;
        // SAFETY: cada braço da união só é lido com o tipo que a acompanha: texto (31),
        // inteiro (19) e bloco (65).
        let value = match inner.vt.0 {
            31 if !inner.Anonymous.pwszVal.is_null() => inner.Anonymous.pwszVal.to_string().ok().map(Value::Text),
            19 => Some(Value::Number(inner.Anonymous.ulVal)),
            65 if !inner.Anonymous.blob.pBlobData.is_null() => Some(Value::Bytes(std::slice::from_raw_parts(inner.Anonymous.blob.pBlobData, inner.Anonymous.blob.cbSize as usize).to_vec())),
            _ => None,
        };
        let _ = PropVariantClear(&mut raw);
        value
    }
}

fn identifier(device: &IMMDevice) -> String {
    unsafe {
        let Ok(id) = device.GetId() else { return String::new() };
        let text = id.to_string().unwrap_or_default();
        crate::compat::CoTaskMemFree(id.0 as *const _);
        text
    }
}

/// O nome com que o Windows mostra uma saída ou entrada de som.
pub fn device_name(device: &IMMDevice) -> String {
    let store = unsafe { device.OpenPropertyStore(STGM_READ) };
    match store.ok().and_then(|store| property(&store, &PKEY_Device_FriendlyName)) {
        Some(Value::Text(name)) => name,
        _ => String::new(),
    }
}

fn endpoint(device: &IMMDevice, defaults: &[String; 2]) -> Option<(u32, Line)> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let Some(Value::Text(name)) = property(&store, &PKEY_Device_FriendlyName) else { return None };
        let state = device.GetState().ok()?.0;
        let id = identifier(device);
        let value = match state {
            1 if id == defaults[0] => "Padrão",
            1 if id == defaults[1] => "Padrão para chamadas",
            1 => "Em uso",
            2 => "Desativado",
            4 => "Não está presente",
            8 => "Nada ligado",
            _ => return None,
        };
        let form = match property(&store, &PKEY_AudioEndpoint_FormFactor) {
            Some(Value::Number(form)) => shape(form),
            _ => "",
        };
        let sound = match property(&store, &PKEY_AudioEngine_DeviceFormat) {
            Some(Value::Bytes(data)) => format(&data),
            _ => String::new(),
        };
        let volume = if state == 1 { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok() } else { None };
        let muted = volume.as_ref().and_then(|volume| volume.GetMute().ok()).is_some_and(|muted| muted.as_bool());
        let level = volume.and_then(|volume| volume.GetMasterVolumeLevelScalar().ok()).map_or(String::new(), |level| format!("volume em {}%", (level * 100.0).round() as u32));
        let detail = joined([form.to_string(), sound, level, if muted { "sem som".to_string() } else { String::new() }]);
        Some((state, line(name, value, detail)))
    }
}

pub fn endpoints() -> Vec<Entry> {
    let mut out = Vec::new();
    unsafe {
        let Ok(list) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        // A padrão é de cada conta: a desta não é a de quem usa o computador.
        let own = crate::elevate::owner().is_none();
        for (place, flow) in [(PLAYBACK, eRender), (RECORDING, eCapture)] {
            let default = |flow: EDataFlow, role| if own { list.GetDefaultAudioEndpoint(flow, role).map_or(String::new(), |device| identifier(&device)) } else { String::new() };
            let defaults = [default(flow, eConsole), default(flow, eCommunications)];
            let Ok(found) = list.EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATEMASK_ALL)) else { continue };
            let mut lines: Vec<(u32, Line)> = (0..found.GetCount().unwrap_or(0)).filter_map(|index| endpoint(&found.Item(index).ok()?, &defaults)).collect();
            // As que funcionam primeiro; o Windows guarda também as que já se foram.
            lines.sort_by_key(|(state, _)| *state != DEVICE_STATE_ACTIVE.0);
            out.extend(under(place, lines.into_iter().map(|(_, l)| l)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_formato_do_som() {
        let wave = |tag: u16, channels: u16, rate: u32, bits: u16, valid: u16| [&tag.to_le_bytes()[..], &channels.to_le_bytes(), &rate.to_le_bytes(), &[0; 6], &bits.to_le_bytes(), &22u16.to_le_bytes(), &valid.to_le_bytes(), &[0; 20]].concat();
        assert_eq!(format(&wave(1, 2, 44_100, 16, 0)), "44.100 Hz · 16 bits · estéreo");
        assert_eq!(format(&wave(0xFFFE, 6, 48_000, 32, 24)), "48.000 Hz · 24 bits · 6 canais");
        assert_eq!(format(&wave(0xFFFE, 1, 48_000, 32, 0)), "48.000 Hz · 32 bits · mono");
        assert_eq!((format(&wave(1, 0, 48_000, 16, 0)), format(&[1, 0, 2])), (String::new(), String::new()));
        assert_eq!((shape(3), shape(9), shape(10)), ("fones de ouvido", "pelo cabo do monitor", ""));
    }
}
