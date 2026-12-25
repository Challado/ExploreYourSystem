//! Quanto cada rede gastou, dia a dia e por programa: a conta que o Windows faz sozinho
//! (a das Configurações), do 8 em diante.

use windows::Networking::Connectivity::{ConnectionProfile, DataUsageGranularity, INetworkInformationStatics, NetworkUsageStates, TriStates};
use windows::core::Interface;

use super::{COMPUTER, Entry, Line, USAGE, facts, line};
use crate::perf::bytes;

const DAY: i64 = 24 * 3600 * 10_000_000;

/// Espera uma pergunta ao Windows, por até cinco segundos.
macro_rules! wait {
    ($asked:expr) => {
        $asked.ok().and_then(|pending| {
            for _ in 0..250 {
                // 0 = ainda perguntando; 1 = respondeu.
                match pending.Status().ok()?.0 {
                    0 => std::thread::sleep(std::time::Duration::from_millis(20)),
                    1 => return pending.GetResults().ok(),
                    _ => return None,
                }
            }
            None
        })
    };
}

fn spent(item: impl Into<String>, down: u64, up: u64) -> Line {
    line(item, bytes((down + up) as f64), format!("{} recebidos e {} enviados", bytes(down as f64), bytes(up as f64)))
}

/// Só a data, de "24/12/2026 10:20:30".
fn date(time: i64) -> String {
    crate::process::local_time(time).split(' ').next().unwrap_or("").to_string()
}

fn profile_entries(profile: &ConnectionProfile, now: i64) -> Vec<Entry> {
    let name = profile.ProfileName().map_or(String::new(), |name| name.to_string_lossy());
    let states = NetworkUsageStates { Roaming: TriStates::DoNotCare, Shared: TriStates::DoNotCare };
    let at = |time: i64| windows_time::DateTime { universal_time: time };
    let total = |days: i64| {
        let list = wait!(profile.GetNetworkUsageAsync(at(now - days * DAY), at(now), DataUsageGranularity::Total, states))?;
        let one = list.GetAt(0).ok()?;
        Some((one.BytesReceived().ok()?, one.BytesSent().ok()?, one.ConnectionDuration().map_or(0, |d| d.duration)))
    };
    let mut lines = Vec::new();
    let mut month = 0;
    for (days, item) in [(1, "Nas últimas 24 horas"), (7, "Nos últimos 7 dias"), (30, "Nos últimos 30 dias")] {
        if let Some((down, up, connected)) = total(days) {
            lines.push(spent(item, down, up));
            if days == 30 {
                month = down + up;
                lines.push(line("Tempo conectada em 30 dias", super::address::span(connected.max(0) as u64 / 10_000_000), ""));
            }
        }
    }
    // Rede parada há um mês não interessa.
    if month == 0 {
        return Vec::new();
    }
    let mut out = facts(USAGE, &name, lines);
    if let Some(days) = wait!(profile.GetNetworkUsageAsync(at(now - 30 * DAY), at(now), DataUsageGranularity::PerDay, states)) {
        let size = days.Size().unwrap_or(0);
        let lines = (0..size).rev().filter_map(|index| {
            let day = days.GetAt(index).ok()?;
            let (down, up) = (day.BytesReceived().ok()?, day.BytesSent().ok()?);
            (down + up > 0).then(|| spent(date(now - (size - 1 - index) as i64 * DAY), down, up))
        });
        out.extend(facts(USAGE, &format!("{name}, por dia"), lines.collect()));
    }
    if let Some(programs) = wait!(profile.GetAttributedNetworkUsageAsync(at(now - 30 * DAY), at(now), states)) {
        let mut found: Vec<(u64, Line)> = (0..programs.Size().unwrap_or(0).min(500))
            .filter_map(|index| {
                let one = programs.GetAt(index).ok()?;
                let (down, up) = (one.BytesReceived().ok()?, one.BytesSent().ok()?);
                let name = one.AttributionName().ok()?.to_string_lossy();
                (down + up > 0 && !name.is_empty()).then(|| (down + up, spent(name, down, up)))
            })
            .collect();
        found.sort_by_key(|(sum, _)| std::cmp::Reverse(*sum));
        out.extend(facts(USAGE, &format!("{name}, por programa em 30 dias"), found.into_iter().map(|(_, l)| l).collect()));
    }
    out
}

/// O gasto de cada rede, na placa dela; as desligadas ficam no computador.
pub fn cards() -> Vec<(String, Vec<Entry>)> {
    let Some(factory) = crate::compat::winrt_factory("Windows.Networking.Connectivity.NetworkInformation", &INetworkInformationStatics::IID) else { return Vec::new() };
    // SAFETY: só lê o relógio.
    let clock = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    let now = (clock.dwHighDateTime as i64) << 32 | clock.dwLowDateTime as i64;
    // SAFETY: a fábrica veio com a interface pedida; a tabela dela é a do tipo.
    let profiles = unsafe {
        let factory = INetworkInformationStatics::from_raw(factory);
        let mut list = std::ptr::null_mut();
        if (Interface::vtable(&factory).GetConnectionProfiles)(Interface::as_raw(&factory), &mut list).is_err() || list.is_null() {
            return Vec::new();
        }
        windows_collections::IVectorView::<ConnectionProfile>::from_raw(list)
    };
    let mut out = Vec::new();
    for index in 0..profiles.Size().unwrap_or(0).min(40) {
        let Ok(profile) = profiles.GetAt(index) else { continue };
        let card = profile.NetworkAdapter().and_then(|adapter| adapter.NetworkAdapterId());
        let card = card.map_or(COMPUTER.to_string(), |guid| format!("{{{guid:?}}}"));
        let entries = profile_entries(&profile, now);
        if !entries.is_empty() {
            out.push((card, entries));
        }
    }
    out
}
