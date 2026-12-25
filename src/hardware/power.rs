//! O que o Windows manda o processador fazer: o plano de energia em uso e as
//! escolhas dele, tanto as que aparecem no Painel de Controle quanto as escondidas.

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::System::Power::{GetPwrCapabilities, GetSystemPowerStatus, PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex, PowerReadFriendlyName, SYSTEM_POWER_CAPABILITIES, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::core::GUID;

use super::{Line, line, yes_no};
use crate::sections::Key;

const PROCESSOR_SETTINGS: u128 = 0x54533251_82be_4824_96c1_47b60b740d00;
const DISK: u128 = 0x0012ee47_9041_4b5d_9b77_535fba8b1442;
const SLEEP: u128 = 0x238c9fa8_0aad_41ed_83f4_97be242c8f20;

#[derive(Clone, Copy)]
enum Shape {
    Percent,
    /// Zero quer dizer sem limite.
    Megahertz,
    /// 0 = potência, 100 = economia.
    Bias,
    /// Zero quer dizer nunca.
    Seconds,
    /// Zero quer dizer nunca.
    Milliseconds,
    Names(&'static [&'static str]),
}

const BOOST: &[&str] = &["Desligado", "Ligado", "Agressivo", "Eficiente", "Eficiente e agressivo", "Agressivo até a frequência garantida", "Eficiente e agressivo até a frequência garantida"];

const SETTINGS: [(&str, u128, Shape, &str); 8] = [
    ("Estado mínimo do processador", 0x893dee8e_2bef_41e0_89c6_b55d0929964c, Shape::Percent, "não baixa a frequência além disso"),
    ("Estado máximo do processador", 0xbc5038f7_23e0_4960_96da_33abaf5935ec, Shape::Percent, "abaixo de 100 % ele nunca usa o turbo"),
    ("Limite de frequência", 0x75b0ae3f_bce0_45a7_8c89_c9611c25e100, Shape::Megahertz, "o teto que o plano impõe"),
    ("Modo do turbo", 0xbe337238_0d82_4146_a960_4f3749d470c7, Shape::Names(BOOST), "como ele passa da frequência base"),
    ("Preferência de energia (EPP)", 0x36687f9e_e3a5_4dbf_b1dc_15eb381c6863, Shape::Bias, "0 % é todo o desempenho; 100 %, toda a economia"),
    ("Frequência escolhida pelo processador", 0x8baa4a8a_14c6_4451_8e8b_14bdbd197537, Shape::Names(&["Não", "Sim"]), "em vez de pelo Windows"),
    ("Núcleos sempre acordados", 0x0cc5b647_c1df_4637_891a_dec35c318583, Shape::Percent, "os outros podem ser estacionados quando sobra folga"),
    ("Resfriamento", 0x94d3a615_a899_4ac5_ae2b_e4d8f634367f, Shape::Names(&["Passivo", "Ativo"]), "ativo acelera a ventoinha antes de baixar a frequência; passivo, o contrário"),
];

/// O que o plano manda fazer com o resto do computador: o grupo, a escolha e como se lê.
const OTHERS: [(&str, u128, u128, Shape, &str); 9] = [
    ("Economia no PCI Express", 0x501a4d13_42af_4429_9fd1_a8218c268e20, 0xee12f906_d277_404b_b6da_e5fa1a576df5, Shape::Names(&["Desligada", "Moderada", "Máxima"]), "a conexão das placas e dos SSDs dorme quando está parada, e demora um pouco a voltar"),
    ("Suspensão dos aparelhos USB", 0x2a737441_1930_4402_8d77_b2bebba308a3, 0x48e6b7a6_50f5_4782_a5d4_53bb8f07e226, Shape::Names(&["Não", "Sim"]), "um aparelho USB parado pode ser desligado sozinho"),
    ("Desligar os discos parados", DISK, 0x6738e2c4_e8a5_4a42_b16a_e040e769756e, Shape::Seconds, "os discos de pratos param de girar"),
    ("Economia na conexão SATA", DISK, 0x0b2d69d7_a2a1_449c_9680_f91c70521c60, Shape::Names(&["Desligada", "Pedida pelo Windows", "Pedida pelo Windows ou pelo disco", "Pedida pelo disco", "Máxima"]), "o cabo dorme quando o disco está parado"),
    ("Economia dos SSDs NVMe", DISK, 0xd639518a_e56d_4345_8af2_b9f32fb26109, Shape::Milliseconds, "quanto tempo parado até o SSD economizar"),
    ("Apagar a tela", 0x7516b95f_f776_4464_8c53_06167f40cc99, 0x3c0bc021_c8a8_4e07_a973_6b14cbcb2b7e, Shape::Seconds, "depois desse tempo sem uso"),
    ("Suspender o computador", SLEEP, 0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da, Shape::Seconds, "depois desse tempo sem uso"),
    ("Hibernar o computador", SLEEP, 0x9d7815a6_7ee4_497e_8888_515a05f02364, Shape::Seconds, "depois desse tempo sem uso"),
    ("Tarefas podem acordar o computador", SLEEP, 0xbd3b718a_0680_4d9d_8ab2_e1d2b4ac806d, Shape::Names(&["Não", "Sim", "Só as importantes"]), "as que têm hora marcada"),
];

fn shown(shape: Shape, value: u32) -> Option<String> {
    match shape {
        Shape::Percent | Shape::Bias => (value <= 100).then(|| format!("{value} %")),
        Shape::Megahertz => Some(if value == 0 { "sem limite".to_string() } else { super::mhz(value) }),
        Shape::Seconds => Some(if value == 0 { "nunca".to_string() } else { super::span(value as u64) }),
        Shape::Milliseconds => Some(if value == 0 { "nunca".to_string() } else { format!("{} ms", crate::perf::thousands(value as u64)) }),
        Shape::Names(names) => names.get(value as usize).map(|name| name.to_string()),
    }
}

/// O nome do modo de energia das Configurações.
fn mode(id: GUID) -> &'static str {
    match id.to_u128() {
        0 => "Equilibrado",
        0xded574b5_45a0_4f42_8737_46345c09c238 => "Melhor desempenho",
        0x3af9b8d9_7c97_431d_ad78_34a8bfea439f => "Desempenho melhor",
        0x961cc777_2547_4f9d_8174_7d86181b8a7a => "Melhor eficiência energética",
        _ => "",
    }
}

fn scheme_name(scheme: &GUID) -> String {
    let mut size = 0;
    unsafe {
        let _ = PowerReadFriendlyName(None, Some(scheme), None, None, None, &mut size);
        let mut buffer = vec![0u8; size as usize + 2];
        if size == 0 || PowerReadFriendlyName(None, Some(scheme), None, None, Some(buffer.as_mut_ptr()), &mut size).is_err() {
            return String::new();
        }
        let wide: Vec<u16> = buffer.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).take_while(|c| *c != 0).collect();
        String::from_utf16_lossy(&wide)
    }
}

pub fn lines() -> Vec<Line> {
    let mut out = Vec::new();
    let Some(scheme) = active() else { return out };
    let name = scheme_name(&scheme);
    if !name.is_empty() {
        out.push(line("Plano de energia", name, "escolhe-se nas Opções de Energia do Windows"));
    }
    if let Some(mode) = crate::compat::power_mode().map(mode).filter(|name| !name.is_empty()) {
        out.push(line("Modo de energia", mode, "escolhe-se nas Configurações do Windows"));
    }
    out.extend(settings(&scheme, &SETTINGS.map(|(name, id, shape, why)| (name, PROCESSOR_SETTINGS, id, shape, why))));
    out
}

/// O que o plano manda fazer com o resto do computador.
pub fn others() -> Vec<Line> {
    active().map_or(Vec::new(), |scheme| settings(&scheme, &OTHERS))
}

/// O plano de energia em uso.
fn active() -> Option<GUID> {
    let mut found: *mut GUID = std::ptr::null_mut();
    if unsafe { PowerGetActiveScheme(None, &mut found) }.is_err() || found.is_null() {
        return None;
    }
    // SAFETY: a função entregou um GUID alocado com `LocalAlloc`.
    unsafe {
        let scheme = *found;
        LocalFree(Some(HLOCAL(found.cast())));
        Some(scheme)
    }
}

/// As escolhas do plano, a que vale agora e a da outra fonte de energia.
fn settings(scheme: &GUID, list: &[(&str, u128, u128, Shape, &str)]) -> Vec<Line> {
    let mut out = Vec::new();
    let mut status = SYSTEM_POWER_STATUS::default();
    // 128 = não há bateria; 255 = não se sabe. Na tomada: 1.
    let battery = unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.BatteryFlag & 128 == 0;
    let unplugged = battery && status.ACLineStatus == 0;
    for (name, group, id, shape, why) in list.iter().copied() {
        let (group, setting) = (GUID::from_u128(group), GUID::from_u128(id));
        let (mut plugged, mut portable) = (0, 0);
        let plugged = unsafe { PowerReadACValueIndex(None, Some(scheme), Some(&group), Some(&setting), &mut plugged) }.is_ok().then_some(plugged);
        let portable = (unsafe { PowerReadDCValueIndex(None, Some(scheme), Some(&group), Some(&setting), &mut portable) } == 0).then_some(portable);
        let text = |value: Option<u32>| value.and_then(|value| shown(shape, value));
        let (now, other) = if unplugged { (text(portable), text(plugged)) } else { (text(plugged), text(portable)) };
        let Some(now) = now else { continue };
        // Num notebook há uma escolha para a tomada e outra para a bateria.
        let detail = match other.filter(|_| battery) {
            Some(other) if other != now && unplugged => format!("{why}; na tomada: {other}"),
            Some(other) if other != now => format!("{why}; na bateria: {other}"),
            _ => why.to_string(),
        };
        out.push(line(name, now, detail));
    }
    out
}

/// Como este computador dorme e acorda: o que o BIOS oferece e o Windows usa.
pub fn sleep_lines() -> Vec<Line> {
    let mut has = SYSTEM_POWER_CAPABILITIES::default();
    if unsafe { GetPwrCapabilities(&mut has) } == 0 {
        return Vec::new();
    }
    sleep(&has, fast_startup())
}

/// A escolha do Painel de Controle: o Windows guarda parte da memória ao desligar.
fn fast_startup() -> bool {
    let Some(key) = Key::open(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Power", KEY_WOW64_64KEY) else { return false };
    key.values().iter().any(|(name, _, data)| name.eq_ignore_ascii_case("HiberbootEnabled") && data.first() == Some(&1))
}

fn sleep(has: &SYSTEM_POWER_CAPABILITIES, fast: bool) -> Vec<Line> {
    let states: Vec<&str> = [(has.AoAc, "S0"), (has.SystemS1, "S1"), (has.SystemS2, "S2"), (has.SystemS3, "S3")].into_iter().filter(|(on, _)| *on != 0).map(|(_, name)| name).collect();
    let how = if has.AoAc != 0 {
        "suspensão moderna: a tela apaga e o computador continua ligado, em baixo consumo"
    } else if has.SystemS3 != 0 {
        "só a memória continua ligada"
    } else if states.is_empty() {
        "nem o BIOS nem o driver de vídeo oferecem"
    } else {
        "o processador para, mas quase tudo continua ligado"
    };
    let kept = has.HiberFilePresent != 0;
    let mut out = vec![line("Suspensão", if states.is_empty() { "Não".to_string() } else { states.join(", ") }, how)];
    out.push(line("Hibernação", yes_no(has.SystemS4 != 0 && kept), if has.SystemS4 != 0 && !kept { "o computador aceita, mas está desligada no Windows" } else { "guarda a memória no disco e desliga" }));
    out.push(line("Inicialização rápida", yes_no(fast && kept), "o Windows guarda parte dele no disco ao desligar"));
    // 1 é acordado; acima disso, o estado mais fundo de que o relógio o tira.
    out.push(line("Acorda em hora marcada", yes_no(has.RtcWake.0 > 1), "uma tarefa agendada pode tirar o computador da suspensão"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plano_de_energia() {
        assert_eq!((shown(Shape::Percent, 5), shown(Shape::Percent, 101)), (Some("5 %".into()), None));
        assert_eq!((shown(Shape::Megahertz, 0), shown(Shape::Megahertz, 3200)), (Some("sem limite".into()), Some("3.200 MHz".into())));
        assert_eq!((shown(Shape::Names(BOOST), 2), shown(Shape::Names(BOOST), 9)), (Some("Agressivo".into()), None));
        assert_eq!((shown(Shape::Seconds, 0), shown(Shape::Seconds, 1200), shown(Shape::Milliseconds, 200)), (Some("nunca".into()), Some("20 min".into()), Some("200 ms".into())));
        assert_eq!([mode(GUID::zeroed()), mode(GUID::from_u128(1))], ["Equilibrado", ""]);
        for l in lines().into_iter().chain(sleep_lines()) {
            println!("{} = {} ({})", l.item, l.value, l.detail);
        }
    }

    #[test]
    fn estados_de_suspensao() {
        let has = SYSTEM_POWER_CAPABILITIES { SystemS3: 1, SystemS4: 1, ..Default::default() };
        let values = |has: &SYSTEM_POWER_CAPABILITIES| sleep(has, true).into_iter().map(|l| l.value).collect::<Vec<_>>();
        assert_eq!(values(&has), ["S3", "Não", "Não", "Não"]);
        assert_eq!(sleep(&has, true)[1].detail, "o computador aceita, mas está desligada no Windows");
        let modern = SYSTEM_POWER_CAPABILITIES { AoAc: 1, SystemS4: 1, HiberFilePresent: 1, ..Default::default() };
        assert_eq!(values(&modern), ["S0", "Sim", "Sim", "Não"]);
    }
}
