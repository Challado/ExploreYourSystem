//! O que o coletor já mede a cada tique (uso, memória, rede), na forma de sensor:
//! entra na página, no popup, no ícone, nos gráficos, nos avisos e no CSV como os outros.

use super::*;

/// O começo do nome dos estados de repouso do processador.
pub(super) const REST: &str = "Repouso em C";

/// Os dispositivos medidos a cada tique. `detail`: a frequência e o repouso são de
/// agora (só se leem com algo aberto); `network`: as taxas das placas também.
pub fn devices(m: &Metrics, detail: bool, network: bool) -> Vec<Device> {
    let mut out = vec![Device::plain("cpu", "Processador", "Processador", Class::Processor, processor(m, detail))];
    if m.cores > 1 {
        out.push(Device::plain(CORES, CORES_TITLE, CORES_TITLE, Class::Processor, cores(m, detail)));
    }
    out.push(Device::plain(MEMORY, "Memória", "Memória", Class::Memory, memory(m)));
    if network {
        out.extend(networks(&m.net.adapters, |guid| radio_of(guid)));
    }
    out.extend(disks(&m.disks));
    out
}

fn processor(m: &Metrics, detail: bool) -> Vec<Reading> {
    let percent = |name: &str, value: f32, detail: &str| number(name, Kind::Percent, value.clamp(0.0, 100.0), detail);
    let mut out = vec![percent(CPU_USE, m.cpu, "a média de todos os processadores lógicos")];
    if detail {
        out.push(percent(CPU_KERNEL, m.privileged, "quanto do tempo é do próprio Windows e dos drivers"));
        out.push(percent("Tempo em DPC", m.dpc, "o que os drivers adiam das interrupções; alto, trava o som e o mouse"));
        out.push(percent("Tempo em interrupções", m.interrupt, "o hardware pedindo atenção"));
        for (index, share) in m.cstates.iter().enumerate().filter(|(_, share)| **share > 0.0 || m.cstates.iter().any(|share| *share > 0.0)) {
            out.push(percent(&format!("{REST}{}", index + 1), *share, "tempo desligado em parte para economizar energia; quanto maior o número, mais fundo"));
        }
        if m.mhz > 0 {
            out.push(number(CPU_CLOCK, Kind::Clock, m.mhz as f32, format!("média dos núcleos; a maior já vista é {} MHz", thousands(m.mhz_max as u64))));
        }
    }
    out
}

fn cores(m: &Metrics, detail: bool) -> Vec<Reading> {
    let mut out: Vec<Reading> = m.core_usage.iter().enumerate().map(|(index, usage)| number(core_name(index), Kind::Percent, usage.clamp(0.0, 100.0), "")).collect();
    if detail {
        out.extend(m.core_mhz.iter().enumerate().filter(|(_, mhz)| **mhz > 0).map(|(index, mhz)| number(core_name(index), Kind::Clock, *mhz as f32, "")));
    }
    out
}

fn memory(m: &Metrics) -> Vec<Reading> {
    let of = |used: u64, total: u64| format!("{} de {}", crate::perf::bytes(used as f64), crate::perf::bytes(total as f64));
    let mut out = Vec::new();
    if m.mem_total > 0 {
        out.push(number("RAM usada", Kind::Percent, m.ram_percent(), of(m.mem_used, m.mem_total)));
    }
    if m.commit_total > 0 {
        out.push(number("Swap usada", Kind::Percent, m.swap_percent(), of(m.commit_used, m.commit_total)));
    }
    out.push(number("Páginas buscadas por segundo", Kind::Activity, m.faults, "pedaços de memória que não estavam à mão, da RAM ou do disco"));
    out
}

const FROM_START: &str = "desde que o Windows ligou a placa";

/// As placas em uso, com o nome que a pessoa dá a elas no Windows.
fn networks(adapters: &[crate::netinfo::Adapter], radio: impl Fn(&str) -> Vec<Reading>) -> Vec<Device> {
    adapters
        .iter()
        .filter(|adapter| adapter.connected)
        .map(|adapter| {
            let (down, up, speed) = (adapter.down as f32, adapter.up as f32, adapter.speed as f32);
            let mut readings = vec![number("Recebendo", Kind::Traffic, down, ""), number("Enviando", Kind::Traffic, up, "")];
            if speed > 0.0 {
                // Quem recebe e envia ao mesmo tempo tem a velocidade inteira em cada sentido.
                let busiest = down.max(up) * 800.0 / speed;
                readings.push(number("Uso da placa", Kind::Percent, busiest.min(100.0), format!("do enlace de {}", crate::perf::link_speed(adapter.speed))));
            }
            readings.extend(radio(&adapter.guid));
            readings.push(counted("Pacotes com erro", adapter.errors.0 + adapter.errors.1, FROM_START));
            readings.push(counted("Pacotes descartados", adapter.discards.0 + adapter.discards.1, FROM_START));
            if !adapter.description.is_empty() {
                readings.push(words("Modelo", Kind::Device, adapter.description.clone(), ""));
            }
            Device::plain(format!("{NETWORK}{}", adapter.name), adapter.name.clone(), adapter.name.clone(), Class::Network, readings)
        })
        .collect()
}

fn radio_of(guid: &str) -> Vec<Reading> {
    snapshot().and_then(|snapshot| snapshot.radios.iter().find(|(own, _)| own.eq_ignore_ascii_case(guid)).map(|(_, readings)| readings.clone())).unwrap_or_default()
}

/// A carga dos discos muda depressa: vem do coletor, e não da thread, que os
/// consulta com folga para não os acordar.
fn disks(meter: &crate::diskload::Meter) -> Vec<Device> {
    let Some(snapshot) = snapshot() else { return Vec::new() };
    meter
        .disks
        .iter()
        .filter_map(|load| {
            let key = disk_key(&load.path);
            let known = snapshot.devices.iter().find(|device| device.key == key)?;
            Some(Device::plain(key, known.title.clone(), known.short.clone(), Class::Disk, load_readings(load)))
        })
        .collect()
}

fn load_readings(load: &crate::diskload::Load) -> Vec<Reading> {
    const WHY: &str = "quanto do tempo o disco passou ocupado; 100 % = saturado, mesmo com pouca velocidade";
    let percent = |name: &str, value: f32, detail: &str| number(name, Kind::Percent, value.clamp(0.0, 100.0), detail);
    let mut out = vec![percent("Carga", load.active, WHY), percent("Carga em leituras", load.read, ""), percent("Carga em gravações", load.write, "")];
    out.push(number("Leitura", Kind::Rate, load.rates[0], ""));
    out.push(number("Gravação", Kind::Rate, load.rates[1], ""));
    // Sem nada pedido não há demora: a última não vale para agora.
    let time = |name: &str, value: Option<f32>, detail: &str| match value {
        Some(value) => number(name, Kind::Time, value, detail),
        None => words(name, Kind::Time, "sem pedidos agora", detail),
    };
    out.push(time("Tempo por operação", load.latency, "da chegada do pedido até a resposta"));
    out.push(time("Tempo por leitura", load.latencies[0], ""));
    out.push(time("Tempo por gravação", load.latencies[1], ""));
    out.push(number("Leituras por segundo", Kind::Activity, load.operations[0], ""));
    out.push(number("Gravações por segundo", Kind::Activity, load.operations[1], ""));
    out.push(number("Pedidos na fila", Kind::Activity, load.queue as f32, "os que esperam a vez neste instante"));
    out
}
