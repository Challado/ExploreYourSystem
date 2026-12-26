//! O que a Performance mostra sem gráfico: os números de agora, por assunto; a memória por
//! estado, numa barra; e os processos que mais consomem cada coisa.

use super::*;
use crate::hardware::Brief;

const ROW: f32 = 15.0;
const HEAD: f32 = 20.0;
/// A largura mínima de uma coluna de números, e a parte dela que é do nome.
const COLUMN: f32 = 270.0;
const NAME: f32 = 0.52;

/// A barra da memória com o título e as duas linhas da legenda.
pub const BAR_HEIGHT: f32 = TITLE + 22.0 + 6.0 + 2.0 * ROW + 14.0;
/// Quantos processos aparecem em cada lista.
const CONSUMERS: usize = 5;
pub const TOP_HEIGHT: f32 = TITLE + HEAD + CONSUMERS as f32 * ROW + 14.0;

pub struct Group {
    title: &'static str,
    rows: Vec<(String, String)>,
}

impl Group {
    fn height(&self) -> f32 {
        HEAD + self.rows.len() as f32 * ROW + 8.0
    }
}

fn of(part: f64, whole: f64) -> String {
    format!("{} de {}", bytes(part), bytes(whole))
}

/// Os números de cada assunto. O que não se sabe não entra: "sem leitura" não é zero.
pub fn groups(m: &Metrics, brief: Option<&Brief>, disk: &str) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    let mut add = |title: &'static str, name: &str, value: String| {
        if value.is_empty() {
            return;
        }
        match out.last_mut().filter(|group| group.title == title) {
            Some(group) => group.rows.push((name.to_string(), value)),
            None => out.push(Group { title, rows: vec![(name.to_string(), value)] }),
        }
    };
    let mhz = |value: u32| if value > 0 { format!("{} MHz", thousands(value as u64)) } else { String::new() };
    let rate = |value: f32| format!("{}/s", thousands(value.max(0.0) as u64));
    let counters = &m.counters;
    let (sheet, modules) = brief.map_or((&[][..], &[][..]), |brief| (&brief.processor[..], &brief.memory[..]));

    const CPU: &str = "Processador";
    add(CPU, "Uso", percent_text(m.cpu as f64));
    add(CPU, "Frequência média", mhz(m.mhz));
    add(CPU, "Frequência efetiva", mhz(counters.effective));
    if let Some(celsius) = m.sensors.cpu_now {
        add(CPU, "Temperatura", unit_text(Unit::Celsius, celsius));
    }
    add(CPU, "Fila do processador", thousands(counters.queue as u64));
    for (name, value) in sheet {
        add(CPU, name, value.clone());
    }

    const SYSTEM: &str = "Sistema";
    add(SYSTEM, "Tempo ligado", crate::facts::lasted(m.uptime.as_millis() as u64));
    for (name, count) in ["Processos", "Threads", "Identificadores"].into_iter().zip(counters.open) {
        add(SYSTEM, name, thousands(count as u64));
    }
    add(SYSTEM, "Trocas de contexto", rate(counters.rates[2]));
    add(SYSTEM, "Chamadas ao sistema", rate(counters.rates[3]));
    add(SYSTEM, "Interrupções", rate(counters.rates[4]));
    if let Some(battery) = &m.battery {
        add(SYSTEM, "Bateria", percent_text(battery.percent as f64));
        if let Some(left) = battery.seconds_left {
            add(SYSTEM, "Tempo restante", crate::facts::lasted(left as u64 * 1000));
        }
    }

    const RAM: &str = "Memória";
    let size = |value: u64| bytes(value as f64);
    add(RAM, "Memória em uso", of(m.mem_used as f64, m.mem_total as f64));
    add(RAM, "RAM disponível", size(m.mem_total.saturating_sub(m.mem_used)));
    add(RAM, "Memória comprometida", of(m.commit_used as f64, m.commit_total as f64));
    if counters.commit_peak > 0 {
        add(RAM, "Maior uso da swap", size(counters.commit_peak));
    }
    if let Some(squeezed) = counters.compressed {
        add(RAM, "Memória comprimida", size(squeezed));
    }
    if m.cache > 0 {
        add(RAM, "Cache de arquivos", size(m.cache));
    }
    for (name, pool) in ["Pool paginado", "Pool não paginado"].into_iter().zip(counters.pools) {
        if pool > 0 {
            add(RAM, name, size(pool));
        }
    }
    if !counters.page_files.is_empty() {
        let sum = |part: fn(&counters::PageFile) -> u64| counters.page_files.iter().map(part).sum::<u64>() as f64;
        add(RAM, "Arquivo de paginação", of(sum(|file| file.used), sum(|file| file.size)));
    }
    add(RAM, "Páginas faltantes", rate(m.faults));
    add(RAM, "Páginas lidas do disco", rate(counters.rates[0]));
    for (name, value) in modules {
        add(RAM, name, value.clone());
    }
    if let Some(held) = reserved(m, brief) {
        add(RAM, "Reservada para o hardware", size(held));
    }

    const DISKS: &str = "Discos";
    // O escolhido vem por inteiro; dos outros, a carga e a velocidade.
    let chosen = m.disks.find(disk).map(|(disk, _)| disk).or_else(|| m.disks.busiest());
    for load in &m.disks.disks {
        add(DISKS, load.name.trim_end_matches(':'), format!("{} · {}/s", percent_text(load.active as f64), bytes((load.rates[0] + load.rates[1]) as f64)));
        if chosen.is_some_and(|disk| disk.path == load.path) {
            add(DISKS, "Lido", format!("{}/s", bytes(load.rates[0] as f64)));
            add(DISKS, "Gravado", format!("{}/s", bytes(load.rates[1] as f64)));
            add(DISKS, "Leituras e gravações", format!("{} · {}", rate(load.operations[0]), rate(load.operations[1])));
            add(DISKS, "Pedidos na fila", thousands(load.queue as u64));
            if let Some(latency) = load.latency {
                add(DISKS, "Tempo por operação", unit_text(Unit::Of(Kind::Time), latency));
            }
        }
    }

    const NETWORK: &str = "Rede";
    add(NETWORK, "Recebendo", traffic(m.net_down));
    add(NETWORK, "Enviando", traffic(m.net_up));
    for adapter in m.net.adapters.iter().filter(|adapter| adapter.hardware && adapter.connected) {
        add(NETWORK, &adapter.name, if adapter.speed > 0 { link_speed(adapter.speed) } else { adapter.kind.to_string() });
    }
    if let Some(address) = m.addresses.first() {
        add(NETWORK, "Endereço", address.clone());
    }
    if let Some(open) = counters.links.open {
        add(NETWORK, "Conexões TCP estabelecidas", thousands(open as u64));
    }

    const GPU: &str = "Placas de vídeo";
    for adapter in m.gpus.all().take(MAX_GPU_ROWS) {
        let title = if adapter.npu { "NPU" } else { GPU };
        add(title, &adapter.name, if adapter.asleep { "em repouso".to_string() } else { percent_text(adapter.usage as f64) });
        let (used, limit) = if adapter.integrated { (adapter.shared, adapter.shared_limit) } else { (adapter.dedicated, adapter.dedicated_limit) };
        add(title, if adapter.npu { "Memória da NPU" } else { "Memória da GPU" }, if limit > 0 { of(used as f64, limit as f64) } else { size(used) });
        if adapter.temperature > 0.0 && !adapter.asleep {
            add(title, "Temperatura", unit_text(Unit::Celsius, adapter.temperature));
        }
    }
    out
}

/// A memória que os pentes têm e o Windows não recebeu.
fn reserved(m: &Metrics, brief: Option<&Brief>) -> Option<u64> {
    let installed = brief?.installed;
    (installed > m.mem_total && m.mem_total > 0).then(|| installed - m.mem_total)
}

/// O texto para a área de transferência, no idioma da tela.
pub fn text(m: &Metrics, brief: Option<&Brief>, disk: &str) -> String {
    let mut out = String::new();
    for group in groups(m, brief, disk) {
        out.push_str(&format!("{}\r\n", crate::lang::tr(group.title)));
        for (name, value) in &group.rows {
            out.push_str(&format!("  {}: {}\r\n", crate::lang::tr(name), crate::lang::tr(value)));
        }
    }
    out
}

/// Em que coluna e a que altura fica cada assunto: sempre na coluna mais curta.
fn arrange(groups: &[Group], width: f32) -> (Vec<(usize, f32)>, usize, f32) {
    let columns = ((width / COLUMN).floor() as usize).clamp(1, groups.len().max(1));
    let mut ends = vec![0.0f32; columns];
    let places = groups
        .iter()
        .map(|group| {
            let column = (0..columns).min_by(|a, b| ends[*a].total_cmp(&ends[*b])).unwrap_or(0);
            let at = ends[column];
            ends[column] += group.height();
            (column, at)
        })
        .collect();
    (places, columns, ends.into_iter().fold(0.0, f32::max))
}

/// A altura da seção; nada a mostrar não ocupa lugar.
pub fn height(groups: &[Group], width: f32) -> f32 {
    if groups.is_empty() { 0.0 } else { TITLE + arrange(groups, width).2 + 8.0 }
}

impl Painter<'_> {
    pub fn numbers(&mut self, groups: &[Group], left: f32, right: f32, y: f32) {
        if groups.is_empty() {
            return;
        }
        let gfx = self.gfx;
        self.text("Números de agora", &gfx.title, left, y, right, y + TITLE, TEXT);
        let (places, columns, _) = arrange(groups, right - left);
        let wide = (right - left - (columns - 1) as f32 * GAP) / columns as f32;
        for (group, (column, at)) in groups.iter().zip(places) {
            let x = left + column as f32 * (wide + GAP);
            let mut y = y + TITLE + at;
            self.text(group.title, &gfx.left, x, y, x + wide, y + HEAD - 3.0, rgb(BLUE, 1.0));
            self.fill(Rect { left: x, top: y + HEAD - 3.0, right: x + wide, bottom: y + HEAD - 2.0 }, GRID);
            y += HEAD;
            for (name, value) in &group.rows {
                // O nome do processador pede mais lugar que o dos números.
                let split = x + wide * if value.chars().count() > 26 { 0.22 } else { NAME };
                self.text(name, &gfx.left, x, y, split - 4.0, y + ROW, TEXT_DIM);
                self.text(value, &gfx.right, split, y, x + wide, y + ROW, TEXT);
                y += ROW;
            }
        }
    }

    /// A memória numa barra: em uso, comprimida, modificada, em espera, livre e a que o
    /// Windows não recebeu.
    pub fn composition(&mut self, m: &Metrics, brief: Option<&Brief>, left: f32, right: f32, y: f32) {
        let gfx = self.gfx;
        self.text("Composição da memória", &gfx.title, left, y, right, y + TITLE, TEXT);
        let parts = parts(m.mem_used, m.mem_total, m.counters.lists, m.counters.compressed.unwrap_or(0), reserved(m, brief).unwrap_or(0));
        let total: u64 = parts.iter().map(|part| part.2).sum();
        let bar = Rect { left, top: y + TITLE, right, bottom: y + TITLE + 22.0 };
        let mut x = bar.left;
        for (_, color, size) in &parts {
            let end = x + (bar.right - bar.left) * *size as f32 / total.max(1) as f32;
            self.fill(Rect { left: x, right: end, ..bar }, rgb(*color, 0.85));
            x = end;
        }
        self.frame(bar);
        let wide = (right - left) / 3.0;
        for (slot, (name, color, size)) in parts.iter().enumerate() {
            let (left, top) = (left + (slot % 3) as f32 * wide, bar.bottom + 6.0 + (slot / 3) as f32 * ROW);
            self.fill(Rect { left, top: top + 3.0, right: left + 9.0, bottom: top + 12.0 }, rgb(*color, 0.85));
            let label = format!("{name}: {} ({})", bytes(*size as f64), percent_text(*size as f64 * 100.0 / total.max(1) as f64));
            self.text(&label, &gfx.left, left + 14.0, top, left + wide - 6.0, top + ROW, TEXT);
        }
    }

    /// Os que mais usam o processador, a memória, os discos, a rede e a placa de vídeo.
    pub fn consumers(&mut self, m: &Metrics, left: f32, right: f32, y: f32) {
        let gfx = self.gfx;
        self.text("Quem mais consome agora", &gfx.title, left, y, right, y + TITLE, TEXT);
        type Measure = (&'static str, Option<fn(&Proc) -> f32>, fn(f32) -> String);
        let network: Option<fn(&Proc) -> f32> = crate::etwnet::running().then_some(|p| p.net[0] + p.net[1]);
        // O que chegou aos discos; sem essa leitura, a E/S de cada um.
        let disks: fn(&Proc) -> f32 = if m.procs.values().any(|p| p.disk.is_some()) { |p| p.disk.map_or(0.0, |(rates, _)| rates[0] + rates[1]) } else { |p| p.io[0] + p.io[1] };
        let video: Option<fn(&Proc) -> f32> = (m.gpu_ready == Some(true)).then_some(|p| p.gpu);
        let lists: [Measure; 5] = [
            ("Processador", Some(|p| p.cpu), |v| format!("{} %", decimal(v as f64, 1))),
            ("Memória", Some(|p| if p.private_ws > 0 { p.private_ws } else { p.working_set } as f32), |v| bytes(v as f64)),
            ("Discos", Some(disks), |v| format!("{}/s", bytes(v as f64))),
            ("Rede", network, |v| traffic(v as f64)),
            ("Placas de vídeo", video, |v| format!("{} %", decimal(v as f64, 1))),
        ];
        let wide = (right - left - 4.0 * GAP) / 5.0;
        for (column, (title, key, say)) in lists.into_iter().enumerate() {
            let x = left + column as f32 * (wide + GAP);
            let mut y = y + TITLE;
            self.text(title, &gfx.left, x, y, x + wide, y + HEAD - 3.0, rgb(BLUE, 1.0));
            self.fill(Rect { left: x, top: y + HEAD - 3.0, right: x + wide, bottom: y + HEAD - 2.0 }, GRID);
            y += HEAD;
            let Some(key) = key else {
                self.text("não informado", &gfx.left, x, y, x + wide, y + ROW, TEXT_DIM);
                continue;
            };
            let mut found: Vec<(&Proc, f32)> = m.procs.values().filter(|p| p.ended.is_none()).map(|p| (p, key(p))).filter(|(_, value)| *value >= 0.05).collect();
            found.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.pid.cmp(&b.0.pid)));
            if found.is_empty() {
                self.text("nenhum", &gfx.left, x, y, x + wide, y + ROW, TEXT_DIM);
            }
            for (process, value) in found.into_iter().take(CONSUMERS) {
                let split = x + wide - 66.0;
                self.text(&process.name, &gfx.left, x, y, split - 4.0, y + ROW, TEXT);
                self.text(&say(value), &gfx.right, split, y, x + wide, y + ROW, TEXT);
                y += ROW;
            }
        }
    }
}

/// Os pedaços da memória: nome, cor e tamanho. Sem as listas do Windows, só em uso e disponível.
fn parts(used: u64, total: u64, lists: Option<counters::Lists>, compressed: u64, reserved: u64) -> Vec<(&'static str, u32, u64)> {
    let mut out = match lists {
        Some(lists) => {
            let (modified, waiting, free) = (lists.modified, lists.waiting(), lists.unused());
            let own = total.saturating_sub(modified + waiting + free);
            let compressed = compressed.min(own);
            vec![("Memória em uso", BLUE, own - compressed), ("Memória comprimida", 0x8E44AD, compressed), ("Memória modificada", 0xE67E22, modified), ("Memória em espera", 0x7FB3D8, waiting), ("Memória livre", 0xD5DDE5, free)]
        }
        None => vec![("Memória em uso", BLUE, used), ("RAM disponível", 0xD5DDE5, total.saturating_sub(used))],
    };
    out.push(("Reservada para o hardware", 0x5D6D7E, reserved));
    out.retain(|part| part.2 > 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memoria_em_pedacos() {
        let lists = counters::Lists { free: 100, zeroed: 50, modified: 30, bad: 0, standby: [10; 8] };
        let found = parts(0, 1000, Some(lists), 40, 24);
        assert_eq!(found.iter().map(|part| part.2).collect::<Vec<_>>(), [700, 40, 30, 80, 150, 24]);
        assert_eq!(found.iter().map(|part| part.2).sum::<u64>(), 1024);
        assert_eq!(parts(600, 1000, None, 0, 0).iter().map(|part| part.2).collect::<Vec<_>>(), [600, 400]);
    }

    #[test]
    fn cada_assunto_na_coluna_mais_curta() {
        let group = |rows: usize| Group { title: "Rede", rows: vec![(String::new(), String::new()); rows] };
        let groups = [group(10), group(2), group(3)];
        let (places, columns, tall) = arrange(&groups, 2.0 * COLUMN + 10.0);
        assert_eq!((columns, places[0].0, places[1], places[2].0), (2, 0, (1, 0.0), 1));
        assert_eq!(tall, groups[0].height());
        assert_eq!(arrange(&groups, 100.0).1, 1);
        assert_eq!(height(&[], 500.0), 0.0);
    }
}
