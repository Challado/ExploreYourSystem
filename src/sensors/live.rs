//! O que o coletor já mede a cada tique (uso, memória, rede), na forma de sensor:
//! entra na página, no popup, no ícone, nos gráficos, nos avisos e no CSV como os outros.

use super::*;

pub const EFFECTIVE: &str = "Frequência efetiva";
/// O fim do nome da de cada processador lógico.
pub(super) const EACH_EFFECTIVE: &str = ", efetiva";
/// O começo do nome dos estados de repouso do processador.
pub(super) const REST: &str = "Repouso em C";
pub(super) const UTILITY: &str = "Uso contando a frequência";
pub(super) const QUEUE: &str = "Fila do processador";
pub(super) const COMPRESSED: &str = "Memória comprimida";

/// Os dispositivos medidos a cada tique. `detail`: a frequência e o repouso são de
/// agora (só se leem com algo aberto); `list`: a lista de processos também; `network`:
/// e as taxas das placas.
pub fn devices(m: &Metrics, detail: bool, list: bool, network: bool) -> Vec<Device> {
    let mut out = vec![Device::plain("cpu", "Processador", "Processador", Class::Processor, processor(m, detail, list))];
    if m.cores > 1 {
        out.push(Device::plain(CORES, CORES_TITLE, CORES_TITLE, Class::Processor, cores(m, detail)));
    }
    out.push(Device::plain(MEMORY, "Memória", "Memória", Class::Memory, memory(m, list)));
    out.push(Device::plain("windows", "Windows", "Windows", Class::System, system(m)));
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
const LOW: &str = "1% mais lentos";

/// Os quadros do programa em primeiro plano; `name` diz como ele se chama.
fn frames(state: &crate::frames::State, name: impl Fn(u32) -> String) -> Option<Device> {
    use crate::frames::State;
    let readings = match state {
        State::Waiting => return None,
        State::Refused => vec![words(FRAMES, Kind::Frames, NOT_REPORTED, "o Windows não deixou contar os quadros dos programas; tenta-se de novo daqui a pouco")],
        State::Measured(pid, frames) => {
            let program = Some(name(*pid)).filter(|name| !name.is_empty()).unwrap_or_else(|| "o programa em primeiro plano".to_string());
            match frames {
                Some(pace) => {
                    let mut out = vec![number(FRAMES, Kind::Frames, pace.rate, program)];
                    // Enquanto não há quadros que cheguem, a linha espera, sem número.
                    out.push(match pace.low {
                        Some(low) => number(LOW, Kind::Frames, low, "a que ritmo saíram os 1% de quadros mais demorados dos últimos 10 segundos: longe da média, o jogo engasga"),
                        None => words(LOW, Kind::Frames, "juntando quadros…", "são precisos pelo menos 100 quadros em 10 segundos"),
                    });
                    out.push(number("Tempo médio de quadro", Kind::Time, 1000.0 / pace.rate, "no último segundo"));
                    out.push(number("Quadro mais demorado", Kind::Time, pace.worst, "no último segundo; bem acima da média, a imagem engasga"));
                    out
                }
                None => vec![words(FRAMES, Kind::Frames, "nenhum agora", format!("{program} está parado ou desenha de um jeito que o Windows não conta"))],
            }
        }
    };
    Some(Device::plain(SCREEN, "Imagem na tela", "Tela", Class::Screen, readings))
}

fn processor(m: &Metrics, detail: bool, list: bool) -> Vec<Reading> {
    let percent = |name: &str, value: f32, detail: &str| number(name, Kind::Percent, value.clamp(0.0, 100.0), detail);
    let mut out = vec![percent(CPU_USE, m.cpu, "a média de todos os processadores lógicos")];
    out.push(percent(CPU_KERNEL, m.privileged, "quanto do tempo é do próprio Windows e dos drivers"));
    out.push(percent("Tempo em DPC", m.dpc, "o que os drivers adiam das interrupções; alto, trava o som e o mouse"));
    out.push(percent("Tempo em interrupções", m.interrupt, "o hardware pedindo atenção"));
    if let Some((index, share)) = busiest(&m.core_usage) {
        out.push(percent("Processador lógico mais ocupado", share, &format!("agora é o {}", index + 1)));
    }
    if detail {
        if let Some(share) = m.counters.utility {
            out.push(percent(UTILITY, share, "acima do uso comum quando o processador está em turbo, e abaixo quando está lento"));
        }
        for (index, share) in m.cstates.iter().enumerate().filter(|(_, share)| **share > 0.0 || m.cstates.iter().any(|share| *share > 0.0)) {
            out.push(percent(&format!("{REST}{}", index + 1), *share, "tempo desligado em parte para economizar energia; quanto maior o número, mais fundo"));
        }
        if m.mhz > 0 {
            if let Some((index, mhz)) = busiest(&m.core_mhz.iter().map(|mhz| *mhz as f32).collect::<Vec<_>>()) {
                out.push(number("Frequência mais alta", Kind::Clock, mhz, format!("agora é a do processador lógico {}", index + 1)));
            }
            out.push(number(CPU_CLOCK, Kind::Clock, m.mhz as f32, format!("média dos núcleos; a maior já vista é {} MHz", thousands(m.mhz_max as u64))));
            let each = m.counters.core_effective.iter().map(|mhz| *mhz as f32).collect::<Vec<_>>();
            if !each.is_empty() {
                out.push(number(EFFECTIVE, Kind::Clock, each.iter().sum::<f32>() / each.len().max(1) as f32, "a média, contando o tempo em repouso"));
            }
        }
    }
    let rates = m.counters.rates;
    out.push(number("Trocas de contexto", Kind::Activity, rates[2], "quantas vezes por segundo um processador passou de uma thread para outra"));
    out.push(number("Chamadas ao sistema", Kind::Activity, rates[3], "pedidos por segundo dos programas ao núcleo do Windows"));
    out.push(number("Interrupções", Kind::Activity, rates[4], "por segundo, de todos os dispositivos e do relógio"));
    if list {
        out.push(number(QUEUE, Kind::Activity, m.counters.queue as f32, "threads prontas, esperando um processador livre"));
    }
    out
}

/// O maior entre vários processadores lógicos, e qual é.
fn busiest(values: &[f32]) -> Option<(usize, f32)> {
    values.iter().copied().enumerate().reduce(|most, one| if one.1 > most.1 { one } else { most }).filter(|_| values.len() > 1)
}

/// O que é do Windows inteiro, e não de uma peça.
fn system(m: &Metrics) -> Vec<Reading> {
    let [processes, threads, handles] = m.counters.open;
    let mut out = vec![
        number("Processos", Kind::Activity, processes as f32, "abertos agora"),
        number("Threads", Kind::Activity, threads as f32, "de todos os processos"),
        number("Identificadores", Kind::Activity, handles as f32, "arquivos, chaves e outros objetos abertos; se só cresce, um programa os esquece abertos"),
    ];
    let [drawing, windows] = crate::counters::session_objects();
    for (name, (now, most)) in [("Objetos de desenho (GDI) da sessão", drawing), ("Objetos de janela (USER) da sessão", windows)] {
        if now > 0 {
            out.push(number(name, Kind::Activity, now as f32, if most >= now { format!("o maior desde o logon foi {}", thousands(most as u64)) } else { String::new() }));
        }
    }
    let links = &m.counters.links;
    if let Some(open) = links.open {
        out.push(number("Conexões TCP estabelecidas", Kind::Activity, open as f32, ""));
        out.push(number("Segmentos TCP reenviados", Kind::Activity, links.resent, "por segundo; muitos o tempo todo são uma rede que perde pacotes"));
    }
    if let Some((coarsest, finest, now)) = crate::compat::timer_resolution() {
        let time = |ticks: u32| Kind::Time.text(ticks as f32 / 10_000.0);
        out.push(number("Relógio do Windows", Kind::Time, now as f32 / 10_000.0, format!("vai de {} a {}; quanto menor, mais vezes o processador acorda", time(finest), time(coarsest))));
    }
    out.push(number("Tempo ligado", Kind::Span, (m.uptime.as_secs() / 60) as f32, "desligar com a inicialização rápida não zera esta conta; reiniciar, sim"));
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

fn memory(m: &Metrics, list: bool) -> Vec<Reading> {
    let of = |used: u64, total: u64| format!("{} de {}", crate::perf::bytes(used as f64), crate::perf::bytes(total as f64));
    let mut out = Vec::new();
    if m.mem_total > 0 {
        out.push(number("RAM usada", Kind::Percent, m.ram_percent(), of(m.mem_used, m.mem_total)));
        out.push(number("RAM disponível", Kind::Data, m.mem_total.saturating_sub(m.mem_used) as f32, "o que os programas ainda podem pedir sem ir ao disco"));
    }
    if m.commit_total > 0 {
        out.push(number("Swap usada", Kind::Percent, m.swap_percent(), of(m.commit_used, m.commit_total)));
        if m.counters.commit_peak > 0 {
            out.push(number("Maior uso da swap", Kind::Data, m.counters.commit_peak as f32, "desde que o Windows ligou"));
        }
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
            out.push(number("Memória com defeito", Kind::Data, lists.bad as f32, "que o Windows deixou de usar por ter dado erro"));
        }
        if let Some(size) = counters.compressed.filter(|_| list) {
            out.push(share(COMPRESSED, size, "o Windows a encolheu para não a mandar ao disco"));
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

/// Desde quando a placa conta.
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
            let speed = adapter.link.0.max(adapter.link.1);
            if speed > 0 {
                readings.push(number("Velocidade do enlace", Kind::Traffic, (speed as f64 / 8.0) as f32, "a que a placa combinou com o outro lado; uma queda costuma ser cabo, porta ou sinal"));
            }
            readings.push(number("Pacotes recebidos por segundo", Kind::Activity, adapter.packets_down as f32, ""));
            readings.push(number("Pacotes enviados por segundo", Kind::Activity, adapter.packets_up as f32, ""));
            readings.push(number("Recebido", Kind::Data, adapter.received as f32, FROM_START));
            readings.push(number("Enviado", Kind::Data, adapter.sent as f32, FROM_START));
            readings.extend(crate::network::pace(&adapter.guid));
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
    const SINCE: &str = "desde que o Windows ligou";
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
    out.push(number("Lido", Kind::Data, load.totals[0] as f32, SINCE));
    out.push(number("Gravado", Kind::Data, load.totals[1] as f32, SINCE));
    out.push(counted("Pedidos divididos", load.splits as u64, "desde que o Windows ligou; muitos são sinal de arquivos em pedaços"));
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
        let pace = |low| crate::frames::Pace { rate: 143.2, worst: 11.4, low };
        let device = frames(&State::Measured(7, Some(pace(Some(88.0)))), name).unwrap();
        assert_eq!((device.readings[0].detail.as_str(), device.readings[0].kind.text(143.2)), ("jogo.exe", "143 fps".to_string()));
        assert_eq!(device.readings.len(), 4);
        assert!(matches!(device.readings[1].value, Value::Number(low) if low == 88.0) && matches!(device.readings[2].value, Value::Number(ms) if (ms - 6.98).abs() < 0.01));
        let waiting = frames(&State::Measured(7, Some(pace(None))), name).unwrap();
        assert!(matches!(waiting.readings[1].value, Value::Text(_)));
        let device = frames(&State::Measured(9, None), name).unwrap();
        assert!(device.readings[0].detail.starts_with("o programa em primeiro plano está"));
    }
}
