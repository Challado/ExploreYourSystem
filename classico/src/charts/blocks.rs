//! O que a Performance mostra sem gráfico: os números de agora, por assunto; a memória numa
//! barra; e os processos que mais consomem cada coisa.

use super::*;
use crate::reg::Key;
use crate::sys::Process;

/// Um assunto: o nome e as linhas dele.
pub struct Group {
    title: String,
    rows: Vec<(String, String)>,
    /// O que escrever sem nenhuma linha.
    empty: &'static str,
}

pub struct Block {
    title: String,
    /// Só na da memória: cada parte com a cor e o tamanho, em KB.
    parts: Vec<(String, u32, u32)>,
    groups: Vec<Group>,
    /// Todos os assuntos lado a lado, cada um numa coluna.
    beside: bool,
}

/// Quantos processos aparecem em cada lista.
const CONSUMERS: usize = 5;

impl Block {
    /// Os assuntos em colunas: a coluna e a altura em que cada um começa, quantas colunas são
    /// e a altura da maior.
    fn places(&self, app: &App, width: i32) -> (Vec<(usize, i32)>, usize, i32) {
        let most = if self.beside { self.groups.len() } else { (width / app.px(200)) as usize };
        // As listas têm sempre a mesma altura: a página não dança a cada leitura.
        let least = if self.beside { CONSUMERS } else { 1 };
        let heights: Vec<i32> = self.groups.iter().map(|group| app.px(24) + app.px(15) * group.rows.len().max(least) as i32).collect();
        arrange(&heights, most.clamp(1, self.groups.len().max(1)))
    }

    pub fn height(&self, app: &App, width: i32) -> i32 {
        app.px(18) + if self.parts.is_empty() { self.places(app, width).2 } else { app.px(22) + app.px(16) * self.parts.len().div_ceil(3) as i32 }
    }

    pub fn draw(&self, app: &App, frame: &Frame, area: Rect) {
        let s = |v: i32| app.px(v);
        frame.text(app.bold, Rect { bottom: area.top + s(16), ..area }, &self.title, TEXT, 0);
        let area = Rect { top: area.top + s(18), ..area };
        if !self.parts.is_empty() {
            return self.bar(app, frame, area);
        }
        let (places, columns, _) = self.places(app, area.width());
        let gap = s(16);
        let wide = (area.width() - gap * (columns as i32 - 1)) / columns as i32;
        for (group, (column, top)) in self.groups.iter().zip(places) {
            let x = area.left + column as i32 * (wide + gap);
            let mut y = area.top + top;
            frame.text(app.font, Rect::new(x, y, x + wide, y + s(15)), &group.title, BLUE, 0);
            frame.fill(Rect::new(x, y + s(15), x + wide, y + s(15) + 1), GRID);
            y += s(17);
            if group.rows.is_empty() {
                frame.text(app.font, Rect::new(x, y, x + wide, y + s(15)), &tr(group.empty), DIM, 0);
            }
            for (name, value) in &group.rows {
                // O valor aparece inteiro; o nome cede o que faltar.
                let split = (x + wide - frame.width(app.font, value) - 2).max(x + wide / 5);
                frame.text(app.font, Rect::new(x, y, split - s(4), y + s(15)), name, DIM, 0);
                frame.text(app.font, Rect::new(split, y, x + wide, y + s(15)), value, TEXT, 2);
                y += s(15);
            }
        }
    }

    fn bar(&self, app: &App, frame: &Frame, area: Rect) {
        let s = |v: i32| app.px(v);
        let total = self.parts.iter().map(|part| part.2 as u64).sum::<u64>().max(1);
        let bar = Rect { bottom: area.top + s(18), ..area };
        let (mut x, mut before) = (bar.left, 0);
        let wide = area.width() / 3;
        for (slot, (name, color, kb)) in self.parts.iter().enumerate() {
            before += *kb as u64;
            let end = bar.left + (before * bar.width() as u64 / total) as i32;
            frame.fill(Rect { left: x, right: end, ..bar }, *color);
            x = end;
            let (left, top) = (area.left + slot as i32 % 3 * wide, bar.bottom + s(4) + slot as i32 / 3 * s(16));
            frame.fill(Rect::new(left, top + s(4), left + s(8), top + s(12)), *color);
            let text = format!("{name}: {} ({})", size((*kb as u64) << 10), percent(permille(*kb as u64, total)));
            frame.text(app.font, Rect::new(left + s(12), top, left + wide - s(4), top + s(16)), &text, DIM, 0);
        }
        frame.frame(bar, BLUE);
    }

    /// O texto para a área de transferência.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for group in &self.groups {
            out.push_str(&format!("{}\r\n", group.title));
            for (name, value) in &group.rows {
                out.push_str(&format!("  {name}: {value}\r\n"));
            }
        }
        out
    }
}

/// Em que coluna e a que altura fica cada assunto: sempre na coluna mais curta.
fn arrange(heights: &[i32], columns: usize) -> (Vec<(usize, i32)>, usize, i32) {
    let mut ends = alloc::vec![0; columns];
    let places = heights
        .iter()
        .map(|height| {
            let column = (0..columns).min_by_key(|i| ends[*i]).unwrap_or(0);
            let at = ends[column];
            ends[column] += height;
            (column, at)
        })
        .collect();
    (places, columns, ends.into_iter().max().unwrap_or(0))
}

/// O nome do processador não muda: lê-se uma vez.
fn processor() -> String {
    static NAME: Global<Option<String>> = Global::new(None);
    let read = || {
        let key = Key::open(HKLM, "Hardware\\Description\\System\\CentralProcessor\\0")?;
        key.text("ProcessorNameString").or_else(|| key.text("Identifier"))
    };
    NAME.with(|name| name.get_or_insert_with(|| read().unwrap_or_default().trim().to_string()).clone())
}

/// Os números de cada assunto. O que não se sabe não entra: "sem leitura" não é zero.
pub fn numbers(app: &App) -> Block {
    let mut groups: Vec<Group> = Vec::new();
    let mut add = |title: &str, name: String, value: String| {
        if value.is_empty() {
            return;
        }
        let title = tr(title);
        match groups.last_mut().filter(|group| group.title == title) {
            Some(group) => group.rows.push((name, value)),
            None => groups.push(Group { title, rows: Vec::from([(name, value)]), empty: "" }),
        }
    };
    let sys = &app.sys;
    add("Processador", tr("Modelo"), processor());
    let measured = [
        ("Processador", &["cpu|Uso de CPU", "cpu|Frequência", "cpu|Processador lógico mais ocupado", "cpu|Tempo privilegiado", "cpu|Tempo em DPC", "cpu|Tempo em interrupções"][..]),
        ("Sistema", &["windows|Tempo ligado", "windows|Processos", "windows|Threads", "windows|Identificadores", "cpu|Trocas de contexto por segundo", "cpu|Chamadas ao sistema por segundo", "cpu|Interrupções por segundo", "battery|Carga", "battery|Tempo restante"][..]),
        ("Memória", &["memory|RAM usada", "memory|RAM disponível", "memory|Swap usada", "memory|Memória comprometida", "memory|Maior uso da swap", "memory|Cache de arquivos", "memory|Pool paginado", "memory|Pool não paginado", "memory|Páginas buscadas por segundo", "memory|Páginas lidas do disco por segundo", "memory|Páginas gravadas no disco por segundo", "memory|Páginas descartadas por segundo"][..]),
        ("Discos", &["disk|Leitura", "disk|Gravação"][..]),
        ("Placas de rede", &["net|Recebendo", "net|Enviando", "windows|Conexões TCP estabelecidas"][..]),
    ];
    for (title, keys) in measured {
        for key in keys {
            let Some((reading, _)) = app.sensors.find(key) else { continue };
            let value = reading.unit.text(reading.value);
            let of = |used: u32, total: u32| if total > 0 { format!("{value} ({})", percent(permille(used as u64, total as u64))) } else { String::new() };
            let value = match *key {
                "memory|RAM usada" => of(sys.ram_used_k, sys.ram_total_k),
                "memory|Swap usada" => of(sys.swap_used_k, sys.swap_total_k),
                _ => value,
            };
            add(title, reading.label.clone(), value);
        }
        if title == "Discos" {
            let several = sys.drives.len() > 1;
            for drive in &sys.drives {
                let Some(rates) = &drive.rates else { continue };
                let name = |what: &str| if several { fill("disco {0}", &[&drive.number.to_string()]) } else { tr(what) };
                if let Some(busy) = rates.busy {
                    let speed = if several { format!(" · {}", rate(rates.bytes[0] + rates.bytes[1], false)) } else { String::new() };
                    add(title, name("Carga"), format!("{}{speed}", percent(busy)));
                }
                if !several {
                    add(title, tr("Leituras por segundo"), thousands(rates.done[0]));
                    add(title, tr("Gravações por segundo"), thousands(rates.done[1]));
                    add(title, tr("Tempo por operação"), rates.waits[0].map_or("—".to_string(), |wait| Unit::Wait.text(wait as i64)));
                    add(title, tr("Pedidos na fila"), rates.queue.to_string());
                }
            }
            for (reading, _) in app.sensors.all().iter().filter(|(reading, _)| reading.key.starts_with("disk|livre ")) {
                add(title, reading.label.clone(), reading.unit.text(reading.value));
            }
        }
        if title == "Placas de rede" {
            for (reading, _) in app.sensors.all().iter().filter(|(reading, _)| reading.key.starts_with("net:") && reading.key.ends_with("|Velocidade do enlace")) {
                add(title, reading.device.clone(), reading.unit.text(reading.value));
            }
        }
    }
    Block { title: tr("Números de agora"), parts: Vec::new(), groups, beside: false }
}

/// Os que mais usam o processador, a memória e os discos. Da rede e da placa de vídeo, estes
/// Windows não contam o que é de cada processo.
pub fn consumers(app: &App) -> Block {
    let lists: [(&str, fn(&Process) -> Option<u64>, fn(u64) -> String); 3] = [
        ("Processador", |p| p.cpu.map(u64::from), |v| percent(v as u32)),
        ("Memória", |p| Some(p.memory_k as u64), |v| size(v << 10)),
        ("Discos", |p| p.more.io_rate, |v| rate(v, false)),
    ];
    let groups = lists.into_iter().map(|(title, key, say)| {
        let known: Vec<(&Process, u64)> = app.sys.processes.iter().filter(|p| p.pid != 0).filter_map(|p| key(p).map(|value| (p, value))).collect();
        let empty = if known.is_empty() { "não informado" } else { "nenhum" };
        let mut found: Vec<_> = known.into_iter().filter(|(_, value)| *value > 0).collect();
        found.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.pid.cmp(&b.0.pid)));
        Group { title: tr(title), rows: found.into_iter().take(CONSUMERS).map(|(p, value)| (p.name.clone(), say(value))).collect(), empty }
    });
    Block { title: tr("Quem mais consome agora"), parts: Vec::new(), groups: groups.collect(), beside: true }
}

/// A memória repartida: o NT diz quanto é dos arquivos e dos drivers; os outros, só o que está em uso.
pub fn composition(app: &App) -> Block {
    let sys = &app.sys;
    let (cache, fixed) = sys.shares.map_or((0, 0), |shares| (shares.cache, shares.nonpaged));
    let parts = parts(sys.ram_total_k, sys.ram_used_k, cache, fixed).into_iter().map(|(name, color, kb)| (tr(name), color, kb)).collect();
    Block { title: tr("Composição da memória"), parts, groups: Vec::new(), beside: false }
}

fn parts(total: u32, used: u32, cache: u32, fixed: u32) -> Vec<(&'static str, u32, u32)> {
    let cache = cache.min(used);
    let fixed = fixed.min(used - cache);
    let mut out = Vec::from([("Memória em uso", BLUE, used - cache - fixed), ("Pool não paginado", 0x8E44AD, fixed), ("Cache de arquivos", 0x7FB3D8, cache), ("RAM disponível", 0xD5DDE5, total.saturating_sub(used))]);
    out.retain(|part| part.2 > 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memoria_em_pedacos() {
        let sizes = |parts: Vec<(&str, u32, u32)>| parts.into_iter().map(|part| part.2).collect::<Vec<_>>();
        assert_eq!(sizes(parts(1000, 600, 200, 50)), [350, 50, 200, 400]);
        assert_eq!(sizes(parts(1000, 600, 0, 0)), [600, 400]);
        assert_eq!(sizes(parts(1000, 100, 200, 50)), [100, 900], "leituras de momentos diferentes");
    }

    #[test]
    fn cada_assunto_na_coluna_mais_curta() {
        assert_eq!(arrange(&[100, 20, 30], 2), (Vec::from([(0, 0), (1, 0), (1, 20)]), 2, 100));
        assert_eq!(arrange(&[], 1), (Vec::new(), 1, 0));
    }
}
