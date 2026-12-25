//! O que o coletor já mede a cada tique (uso, memória, rede), na forma de sensor:
//! entra na página, no popup, no ícone, nos gráficos, nos avisos e no CSV como os outros.

use super::*;

pub const EFFECTIVE: &str = "Frequência efetiva";
/// O fim do nome da de cada processador lógico.
pub(super) const EACH_EFFECTIVE: &str = ", efetiva";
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
    out.extend(frames(&crate::frames::read(), |pid| crate::sections::name_of(m, pid)));
    out
}

/// O dispositivo de mentira da imagem na tela.
pub(super) const SCREEN: &str = "frames";
const FRAMES: &str = "Quadros por segundo";

/// Os quadros do programa em primeiro plano; `name` diz como ele se chama.
fn frames(state: &crate::frames::State, name: impl Fn(u32) -> String) -> Option<Device> {
    use crate::frames::State;
    let readings = match state {
        State::Waiting => return None,
        State::Refused => vec![words(FRAMES, Kind::Frames, NOT_REPORTED, "o Windows não deixou contar os quadros dos programas; tenta-se de novo daqui a pouco")],
        State::Measured(pid, frames) => {
            let program = Some(name(*pid)).filter(|name| !name.is_empty()).unwrap_or_else(|| "o programa em primeiro plano".to_string());
            match frames {
                Some((rate, worst)) => vec![
                    number(FRAMES, Kind::Frames, *rate, program),
                    number("Quadro mais demorado", Kind::Time, *worst, "no último segundo; bem acima da média, a imagem engasga"),
                ],
                None => vec![words(FRAMES, Kind::Frames, "nenhum agora", format!("{program} está parado ou desenha de um jeito que o Windows não conta"))],
            }
        }
    };
    Some(Device::plain(SCREEN, "Imagem na tela", "Tela", Class::Screen, readings))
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
            let each = m.counters.core_effective.iter().map(|mhz| *mhz as f32).collect::<Vec<_>>();
            out.push(number(EFFECTIVE, Kind::Clock, each.iter().sum::<f32>() / each.len().max(1) as f32, "a média, contando o tempo em repouso"));
        }
        let rates = m.counters.rates;
        out.push(number("Trocas de contexto", Kind::Activity, rates[2], "quantas vezes por segundo um processador passou de uma thread para outra"));
        out.push(number("Chamadas ao sistema", Kind::Activity, rates[3], "pedidos por segundo dos programas ao núcleo do Windows"));
        out.push(number("Interrupções", Kind::Activity, rates[4], "por segundo, de todos os dispositivos e do relógio"));
        out.push(number("Fila do processador", Kind::Activity, m.counters.queue as f32, "threads prontas, esperando um processador livre"));
    }
    out
}

fn cores(m: &Metrics, detail: bool) -> Vec<Reading> {
    let mut out: Vec<Reading> = m.core_usage.iter().enumerate().map(|(index, usage)| number(core_name(index), Kind::Percent, usage.clamp(0.0, 100.0), "")).collect();
    if detail {
        out.extend(m.core_mhz.iter().enumerate().filter(|(_, mhz)| **mhz > 0).map(|(index, mhz)| number(core_name(index), Kind::Clock, *mhz as f32, "")));
        let each = m.counters.core_effective.iter().map(|mhz| *mhz as f32).collect::<Vec<_>>().into_iter().enumerate().filter(|(index, _)| m.core_mhz[*index] > 0);
        out.extend(each.map(|(index, mhz)| number(format!("Processador lógico {}, efetiva", index + 1), Kind::Clock, mhz, "contando o tempo em repouso")));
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
    let counters = &m.counters;
    if m.mem_total > 0 {
        let share = |name: &str, size: u64, why: &str| {
            let of = of(size, m.mem_total);
            number(name, Kind::Percent, (size as f32 / m.mem_total as f32 * 100.0).min(100.0), if why.is_empty() { of } else { format!("{of}; {why}") })
        };
        if let Some(lists) = &counters.lists {
            out.push(share("Memória em espera", lists.waiting(), "guarda o que já foi lido, e é cedida na hora a quem precisar"));
            out.push(share("Memória modificada", lists.modified, "falta gravar no disco antes de ser cedida"));
            out.push(share("Memória livre", lists.unused(), "sem nada dentro"));
        }
        if let Some(size) = counters.compressed {
            out.push(share("Memória comprimida", size, "o Windows a encolheu para não a mandar ao disco"));
        }
        out.push(share("Pool paginado", counters.pools[0], "memória do núcleo que pode ir ao disco"));
        out.push(share("Pool não paginado", counters.pools[1], "memória do núcleo que fica sempre na RAM"));
    }
    if !counters.page_files.is_empty() {
        let sum = |part: fn(&crate::counters::PageFile) -> u64| counters.page_files.iter().map(part).sum::<u64>();
        out.push(number("Arquivo de paginação em uso", Kind::Percent, counters.page_file_percent(), of(sum(|file| file.used), sum(|file| file.size))));
    }
    out.push(number("Páginas lidas do disco", Kind::Activity, counters.rates[0], "por segundo; muitas o tempo todo é memória que falta"));
    out.push(number("Páginas gravadas no disco", Kind::Activity, counters.rates[1], "por segundo"));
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
            let mut readings = vec![number("Recebendo", Kind::Traffic, adapter.down as f32, ""), number("Enviando", Kind::Traffic, adapter.up as f32, "")];
            if let Some((share, receiving)) = adapter.busiest() {
                let speed = crate::perf::link_speed(if receiving { adapter.link.1 } else { adapter.link.0 });
                let detail = if receiving { format!("do enlace de {speed}, no recebimento") } else { format!("do enlace de {speed}, no envio") };
                readings.push(number("Uso da placa", Kind::Percent, share.min(100.0) as f32, detail));
            }
            readings.extend(radio(&adapter.guid));
            readings.push(counted("Pacotes com erro", adapter.errors.0 + adapter.errors.1, FROM_START));
            readings.push(counted("Pacotes descartados", adapter.discards.0 + adapter.discards.1, FROM_START));
            if !adapter.description.is_empty() {
                readings.push(words("Modelo", Kind::Device, adapter.description.clone(), ""));
            }
            // Pelo identificador: a pessoa pode trocar o nome da conexão.
            Device::plain(format!("{NETWORK}{}", adapter.guid), adapter.name.clone(), adapter.name.clone(), Class::Network, readings)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::State;

    #[test]
    fn os_quadros_na_forma_de_sensor() {
        let name = |pid: u32| if pid == 7 { "jogo.exe".to_string() } else { String::new() };
        assert!(frames(&State::Waiting, name).is_none());
        let device = frames(&State::Measured(7, Some((143.2, 11.4))), name).unwrap();
        assert_eq!((device.readings[0].detail.as_str(), device.readings[0].kind.text(143.2)), ("jogo.exe", "143 fps".to_string()));
        assert_eq!(device.readings.len(), 2);
        let device = frames(&State::Measured(9, None), name).unwrap();
        assert!(device.readings[0].detail.starts_with("o programa em primeiro plano está"));
    }
}
