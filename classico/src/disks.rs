//! A página "Discos": a ficha de cada disco físico, como a do programa principal.
//!
//! O que cada Windows deixa saber: no NT, 2000 e XP, os discos se abrem pelo nome
//! (`\\.\PhysicalDrive0`) e respondem tamanho, partições, barramento e carga; no
//! 98 e no Me, os IDE respondem pelo driver do SMART; no 95, sobram os nomes do
//! registro e as unidades. Só há leituras.

mod optical;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::config::open;
use crate::pages::{Cell, Drive, Node, Row, drives, swapped};
use crate::reg::Key;
use crate::sensors::{WORRYING, ask_disk, device_path, life, open_device, solid};
use crate::sys::{u16_at, u32_at, u64_at, windows};
use crate::text::*;
use crate::win::*;

/// De quanto em quanto se pergunta aos discos; a carga é lida a cada vez.
const EVERY_MS: u32 = 60_000;

// Os assuntos de um disco, na ordem em que aparecem.
const NOW: &str = "Agora";
const HEALTH: &str = "Saúde";
const IDENTITY: &str = "Identificação";
const SIZE: &str = "Tamanho e setores";
const PARTITIONS: &str = "Partições e volumes";
const CONNECTION: &str = "Conexão e controladora";
const FEATURES: &str = "Recursos";
const STATISTICS: &str = "Estatísticas do disco";
const ERRORS: &str = "Registro de erros";
const SELFTESTS: &str = "Autotestes";
const SMART: &str = "SMART";
const SUBJECTS: [&str; 11] = [NOW, HEALTH, IDENTITY, SIZE, PARTITIONS, CONNECTION, FEATURES, STATISTICS, ERRORS, SELFTESTS, SMART];

/// Assunto, nome, valor e detalhes, já traduzidos.
pub type Line = (&'static str, String, String, String);

pub fn line(subject: &'static str, name: &str, value: impl ToString, detail: impl ToString) -> Line {
    (subject, tr(name), value.to_string(), detail.to_string())
}

pub fn yes_no(on: bool) -> String {
    tr(if on { "Sim" } else { "Não" })
}

fn switch(on: bool) -> String {
    tr(if on { "Ligado" } else { "Desligado" })
}

fn exact(bytes: u64) -> String {
    format!("{} bytes", thousands(bytes))
}

#[derive(Default)]
struct Disk {
    number: u8,
    name: String,
    bytes: u64,
    lines: Vec<Line>,
    /// As partições: começo, tamanho, nome e as linhas de cada uma.
    partitions: Vec<Partition>,
    letters: Vec<char>,
    /// Porta, barramento, posição e LUN, no NT.
    place: Option<[u8; 4]>,
}

#[derive(Default, Clone, PartialEq, Debug)]
struct Partition {
    number: u32,
    start: u64,
    length: u64,
    kind: u8,
    boot: bool,
}

/// Os contadores do Windows: bytes lidos e gravados, tempo parado, a hora e a fila;
/// das leituras e das gravações, o tempo (em 100 ns) e quantas foram.
#[derive(Clone, Copy, Default)]
pub struct Load {
    pub time: [u64; 2],
    pub count: [u32; 2],
    pub splits: u32,
    pub read: u64,
    pub written: u64,
    pub idle: u64,
    pub at: u64,
    pub queue: u32,
    pub tick: u32,
}

#[derive(Default)]
pub struct Disks {
    disks: Vec<Disk>,
    /// As unidades, e o disco e o começo de cada uma, quando se sabe.
    drives: Vec<(Drive, Option<(u8, u64)>)>,
    read_at: Option<u32>,
    loads: Vec<(u8, Load)>,
    /// Os leitores de CD e DVD, perguntados uma vez só, até alguém mandar atualizar.
    optical: Option<Vec<optical::Optical>>,
}

// --- O que os discos respondem ---------------------------------------------------------------

pub fn ask(device: H, code: u32, input: &[u8], room: usize) -> Option<Vec<u8>> {
    // Em casas de 64 bits, para o começo ficar alinhado.
    let (mut out, mut got) = (vec![0u64; room.div_ceil(8)], 0);
    let ok = unsafe { DeviceIoControl(device, code, input.as_ptr(), input.len() as u32, out.as_mut_ptr() as *mut u8, room as u32, &mut got, 0) };
    (ok != 0 && got > 0).then(|| out.iter().flat_map(|cell| cell.to_le_bytes()).take((got as usize).min(room)).collect())
}

/// Uma palavra da identificação ATA; 0 e FFFF são de quem não a preencheu.
fn word(page: &[u8], index: usize) -> Option<u16> {
    Some(u16_at(page, index * 2)).filter(|word| !matches!(word, 0 | 0xFFFF))
}

fn bit(page: &[u8], index: usize, bit: u32) -> bool {
    word(page, index).is_some_and(|word| word & 1 << bit != 0)
}

/// Os setores que a identificação diz ter: em 28 bits ou, nos grandes, em 48.
fn sectors(page: &[u8]) -> u64 {
    let long = if bit(page, 83, 10) { u64_at(page, 200) } else { 0 };
    if long > 0 { long } else if u32_at(page, 120) > 0 { u32_at(page, 120) as u64 } else { [1, 3, 6].iter().map(|&i| u16_at(page, i * 2) as u64).product() }
}

/// O modo de transferência escolhido e o melhor que o disco tem. Sem DMA escolhido, sobra o
/// PIO, em que cada dado passa pelo processador.
fn modes(page: &[u8]) -> (String, String) {
    let top = |index: usize, shift: u32, count: u32| (0..count).rev().find(|mode| bit(page, index, mode + shift));
    let pio = || match (top(64, 0, 2), u16_at(page, 102) >> 8) {
        (Some(mode), _) => format!("PIO {}", mode + 3),
        (_, mode @ 0..=2) => format!("PIO {mode}"),
        _ => String::new(),
    };
    let named = |ultra: u32, multi: u32| top(88, ultra, 7).map(|mode| format!("UDMA {mode}")).or_else(|| top(63, multi, 3).map(|mode| format!("DMA {mode}"))).unwrap_or_else(pio);
    (named(8, 8), named(0, 0))
}

fn mode_speed(mode: &str) -> Option<&'static str> {
    const SPEEDS: [(&str, &str); 15] = [("PIO 0", "3,3"), ("PIO 1", "5,2"), ("PIO 2", "8,3"), ("PIO 3", "11,1"), ("PIO 4", "16,7"), ("DMA 0", "4,2"), ("DMA 1", "13,3"), ("DMA 2", "16,7"), ("UDMA 0", "16,7"), ("UDMA 1", "25"), ("UDMA 2", "33"), ("UDMA 3", "44"), ("UDMA 4", "66"), ("UDMA 5", "100"), ("UDMA 6", "133")];
    SPEEDS.iter().find(|(name, _)| *name == mode).map(|(_, speed)| *speed)
}

/// O modo que o driver IDE do XP combinou com este disco: o Windows troca o DMA pelo PIO
/// depois de alguns erros, e não volta sozinho. O nome do disco começa pelo do canal, e a
/// chave da classe do canal guarda um número por posição.
fn channel_mode(drive: u8) -> Option<Line> {
    let own = Key::open(HKLM, "System\\CurrentControlSet\\Services\\Disk\\Enum")?.text(&drive.to_string())?;
    let (channel, place) = channel_of(&own)?;
    let list = "System\\CurrentControlSet\\Enum\\PCIIDE\\IDEChannel";
    let driver = Key::open(HKLM, list)?.keys().iter().find_map(|name| {
        let key = Key::open(HKLM, &format!("{list}\\{name}"))?;
        if key.text("ParentIdPrefix")?.eq_ignore_ascii_case(channel) { key.text("Driver") } else { None }
    })?;
    let key = Key::open(HKLM, &format!("System\\CurrentControlSet\\Control\\Class\\{driver}"))?;
    let mode = timing(key.number(if place == 0 { "MasterDeviceTimingMode" } else { "SlaveDeviceTimingMode" })?)?;
    let detail = if mode.starts_with("PIO") { tr("sem DMA: o processador carrega cada byte, e tudo fica lento") } else { mode_speed(&mode).map_or(String::new(), |speed| fill("até {0} MB/s", &[speed])) };
    Some(line(CONNECTION, "Modo que o Windows usa", mode, detail))
}

/// "IDE\\Disk…\\5&1a2b&0&0.1.0" → "5&1a2b&0" e a posição no cabo (0 = mestre, 1 = escravo).
fn channel_of(id: &str) -> Option<(&str, u8)> {
    let (channel, place) = id.rsplit('\\').next()?.rsplit_once('&')?;
    let target = place.split('.').nth(1)?.parse().ok()?;
    (id.get(..4)?.eq_ignore_ascii_case("IDE\\") && target < 2).then_some((channel, target))
}

/// Um bit por modo: 5 PIO, 3 DMA antigos, 3 DMA e os UDMA. Vale o mais alto.
fn timing(mask: u32) -> Option<String> {
    let top = (0..18).rev().find(|bit| mask & 1 << bit != 0)?;
    Some(match top {
        11.. => format!("UDMA {}", top - 11),
        8.. => format!("DMA {}", top - 8),
        5.. => format!("DMA {} (single-word)", top - 5),
        _ => format!("PIO {top}"),
    })
}

/// O que a identificação de um disco IDE ou SATA conta.
fn identity(page: &[u8]) -> Vec<Line> {
    let mut out = Vec::new();
    let mut add = |subject, name: &str, value: String, detail: String| {
        if !value.is_empty() {
            out.push(line(subject, name, value, detail));
        }
    };
    let none = String::new;
    let rpm = u16_at(page, 434);
    add(IDENTITY, "Tipo", tr(if rpm == 1 { "SSD" } else if bit(page, 0, 7) { "Pendrive ou cartão" } else { "HD (pratos)" }), none());
    add(IDENTITY, "Número de série", swapped(page, 10..20), none());
    add(IDENTITY, "Firmware", swapped(page, 23..27), none());
    if bit(page, 87, 8) && u16_at(page, 216) >> 12 == 5 {
        add(IDENTITY, "Identificador único (WWN)", (108..112).map(|i| format!("{:04X}", u16_at(page, i * 2))).collect(), none());
    }

    let sector = if u16_at(page, 212) >> 14 == 1 && bit(page, 106, 12) { u32_at(page, 234) as u64 * 2 } else { 512 };
    add(SIZE, "Setor lógico", exact(sector), tr("o menor pedaço que se lê ou grava"));
    if u16_at(page, 212) >> 14 == 1 {
        let inside = if bit(page, 106, 13) { sector << (u16_at(page, 212) & 15) } else { sector };
        add(SIZE, "Setor físico", exact(inside), tr("o pedaço que o disco usa por dentro"));
    }
    add(SIZE, "Total de setores", thousands(sectors(page)), none());
    if let (Some(cylinders), Some(heads), Some(track)) = (word(page, 1), word(page, 3), word(page, 6)) {
        add(SIZE, "Cilindros, cabeças e setores", format!("{} × {heads} × {track}", thousands(cylinders as u64)), tr("números de fachada, para programas antigos"));
    }
    if (0x0401..0xFFFF).contains(&rpm) {
        add(SIZE, "Rotação", format!("{} rpm", thousands(rpm as u64)), none());
    }
    if let Some(cache) = word(page, 21).filter(|cache| *cache >= 64) {
        add(SIZE, "Memória cache", size(cache as u64 * 512), none());
    }

    if let Some(speeds) = word(page, 76) {
        let speed = |generation: u16| match generation {
            1 => "1,5 Gb/s",
            2 => "3 Gb/s",
            3 => "6 Gb/s",
            _ => "",
        };
        let now = speed(word(page, 77).map_or(0, |word| word >> 1 & 7));
        let best = (1..=3).rev().find(|generation| speeds & 1 << generation != 0).map_or("", speed);
        let slow = !now.is_empty() && !best.is_empty() && now != best;
        add(CONNECTION, "Velocidade negociada", now.to_string(), if slow { tr("abaixo do que o disco alcança: veja a porta e o cabo") } else { none() });
        add(CONNECTION, "Velocidade máxima", best.to_string(), none());
    } else {
        let (now, best) = modes(page);
        let slow = now.starts_with("PIO") && bit(page, 49, 8);
        let detail = |mode: &str| mode_speed(mode).map_or(none(), |speed| fill("até {0} MB/s", &[speed]));
        add(CONNECTION, "Modo de transferência", now.clone(), if slow { tr("sem DMA: o processador carrega cada byte, e tudo fica lento") } else { detail(&now) });
        if best != now {
            add(CONNECTION, "Modo mais rápido do disco", best.clone(), detail(&best));
        }
    }
    let versions = ["ATA-1", "ATA-2", "ATA-3", "ATA/ATAPI-4", "ATA/ATAPI-5", "ATA/ATAPI-6", "ATA/ATAPI-7", "ATA8-ACS", "ACS-2", "ACS-3", "ACS-4", "ACS-5"];
    add(CONNECTION, "Norma", (0..versions.len()).rev().find(|i| bit(page, 80, *i as u32 + 1)).map_or(none(), |i| versions[i].to_string()), none());
    if bit(page, 76, 8) {
        add(CONNECTION, "Fila de comandos (NCQ)", ((u16_at(page, 150) & 31) + 1).to_string(), tr("pedidos ao mesmo tempo"));
    }

    if rpm == 1 {
        add(FEATURES, "TRIM no disco", yes_no(bit(page, 169, 0)), none());
    }
    // Suportado numa palavra; ligado, noutra.
    for (name, index, place, on) in [("Cache de gravação", 82, 5, 85), ("Leitura antecipada", 82, 6, 85), ("SMART", 82, 0, 85), ("Economia de energia (APM)", 83, 3, 86), ("Redução de ruído (AAM)", 83, 9, 86)] {
        if word(page, index).is_some() {
            add(FEATURES, name, if bit(page, index, place) { switch(bit(page, on, place)) } else { yes_no(false) }, none());
        }
    }
    if bit(page, 119, 7) {
        add(FEATURES, "Estados de energia (EPC)", switch(bit(page, 120, 7)), tr("o disco para por partes: cabeças, rotação, motor"));
    }
    if word(page, 76).is_some() {
        let sides: Vec<String> = [(bit(page, 76, 9), "pedida pelo computador"), (bit(page, 78, 3), "pedida pelo disco")].iter().filter(|(on, _)| *on).map(|(_, name)| tr(name)).collect();
        add(FEATURES, "Economia na conexão SATA", yes_no(!sides.is_empty()), sides.join(", "));
    }
    if bit(page, 119, 1) {
        add(FEATURES, "Conferência do que foi gravado", switch(bit(page, 120, 1)), tr("lê de volta cada gravação"));
    }
    if word(page, 82).is_some() {
        let state = if !bit(page, 128, 0) { "Não" } else if bit(page, 128, 2) { "Bloqueado" } else if bit(page, 128, 1) { "Com senha" } else { "Sem senha" };
        add(FEATURES, "Senha do disco", tr(state), if bit(page, 128, 3) { tr("congelada pelo BIOS até desligar") } else { none() });
        add(FEATURES, "Área oculta (HPA)", yes_no(bit(page, 82, 10)), tr("se o disco aceita esconder setores do sistema"));
    }
    out
}

/// `solid`: memória flash. Alguns números querem dizer outra coisa nos discos de pratos.
fn smart_name(id: u8, solid: bool) -> &'static str {
    match id {
        2 => "Desempenho geral",
        8 => "Desempenho do posicionamento",
        13 => "Erros de leitura corrigidos por software",
        201 => if solid { "Erros não corrigíveis por software" } else { "Erros de leitura por software" },
        22 => "Nível de hélio",
        168 if solid => "Erros na conexão SATA",
        169 | 202 if solid => "Vida restante",
        175 if solid => "Falhas de gravação",
        176 if solid => "Falhas de apagamento",
        178 if solid => "Blocos de reserva usados",
        206 => if solid { "Taxa de erros de gravação" } else { "Altura da cabeça" },
        210 if solid => "Erros corrigidos",
        220 if !solid => "Desvio dos pratos",
        222 if !solid => "Horas de cabeça em uso",
        223 if !solid => "Novas tentativas de carga da cabeça",
        224 if !solid => "Atrito da cabeça",
        225 if !solid => "Recolhimentos da cabeça",
        226 if !solid => "Tempo de carga da cabeça",
        230 if !solid => "Amplitude da cabeça",
        231 if !solid => "Temperatura",
        232 | 233 if !solid => "Do fabricante",
        254 if !solid => "Quedas",
        1 => "Taxa de erros de leitura",
        3 => "Tempo até girar",
        4 => "Partidas do motor",
        5 => "Setores realocados",
        7 => "Taxa de erros de posicionamento",
        9 => "Horas ligado",
        10 => "Novas tentativas de girar",
        11 => "Novas tentativas de calibrar",
        12 => "Vezes ligado",
        170 | 180 | 232 => "Reserva de blocos",
        171 | 181 => "Falhas de gravação",
        172 | 182 => "Falhas de apagamento",
        173 | 177 => "Desgaste das células",
        174 => "Quedas de energia inesperadas",
        179 => "Blocos de reserva usados",
        183 => "Reduções de velocidade do SATA",
        184 => "Erros de ponta a ponta",
        187 => "Erros não corrigíveis",
        188 => "Comandos sem resposta a tempo",
        189 => "Gravações com a cabeça alta demais",
        190 => "Temperatura do ar",
        191 => "Impactos",
        192 => "Recolhimentos por falta de energia",
        193 => "Recolhimentos da cabeça",
        194 => "Temperatura",
        195 => "Erros corrigidos",
        196 => "Realocações",
        197 => "Setores à espera de realocação",
        198 => "Setores ilegíveis",
        199 => "Erros no cabo (CRC)",
        200 => "Taxa de erros de gravação",
        231 => "Vida restante",
        233 => "Indicador de desgaste",
        240 => "Horas de cabeça em uso",
        241 => "Total gravado",
        242 => "Total lido",
        _ => "Do fabricante",
    }
}

/// Todos os atributos do SMART, e o que eles dizem da saúde.
fn smart(data: &[u8], limits: &[u8], solid: bool) -> Vec<Line> {
    let entries = |page: &[u8]| page.get(2..362).map_or(Vec::new(), |table| table.chunks_exact(12).filter(|a| a[0] != 0).map(<[u8]>::to_vec).collect::<Vec<_>>());
    let limits = entries(limits);
    let (mut out, mut below, mut worrying) = (Vec::new(), Vec::new(), Vec::new());
    let mut counts = Vec::new();
    let mut hours = 0;
    for a in entries(data) {
        let limit = limits.iter().find(|l| l[0] == a[0]).map_or(0, |l| l[1]);
        let raw = (0..6).fold(0u64, |raw, byte| raw | (a[5 + byte] as u64) << (8 * byte));
        let critical = a[1] & 1 != 0;
        let name = smart_name(a[0], solid);
        if critical && limit > 0 && a[3] <= limit {
            below.push(tr(name));
        } else if WORRYING.contains(&name) && raw & 0xFFFF_FFFF > 0 {
            worrying.push(tr(name));
        }
        counts.push((name, raw & 0xFFFF_FFFF));
        // A temperatura traz a menor e a maior já vistas nos bytes de cima.
        if a[0] == 194 && (1..=100).contains(&a[5]) {
            out.push(line(NOW, name, format!("{} °C", a[5]), ""));
        }
        let limit = if limit > 0 { limit.to_string() } else { tr("nenhum") };
        let note = if critical { format!(" · {}", tr("atributo crítico")) } else { String::new() };
        if a[0] == 9 {
            // Há quem conte em minutos, ou em pedaços deles: mais de 30 anos não são horas.
            let count = raw & 0xFFFF_FFFF;
            hours = if count <= OLDEST { count } else { 0 };
            out.push(if count <= OLDEST { line(HEALTH, "Tempo ligado", duration(count * 3600), "") } else { line(HEALTH, "Tempo ligado", "—", tr("este disco não conta em horas, e não diz em quê")) });
        }
        out.push((SMART, format!("{:03} {}", a[0], tr(name)), thousands(raw), fill("nota {0} (pior {1}, limite {2}){3}", &[&a[3].to_string(), &a[4].to_string(), &limit, &note])));
    }
    let (state, detail) = match (below.is_empty(), worrying.is_empty()) {
        (false, _) => ("Falha prevista", fill("no limite: {0}; faça uma cópia do que importa", &[&below.join(", ")])),
        (_, false) => ("Atenção", fill("acima de zero: {0}", &[&worrying.join(", ")])),
        _ => ("Sem alertas", tr("o que o próprio disco declara")),
    };
    out.insert(0, line(HEALTH, "Estado", tr(state), detail));
    let life = if solid { life(data) } else { None };
    if let Some((left, detail)) = &life {
        out.push(line(HEALTH, "Vida restante", format!("{left} %"), detail));
    }
    out.push(note(&counts, life.as_ref().map(|(left, _)| *left as u32), below.is_empty(), worrying.is_empty()));
    if let Some(used) = life.map(|(left, _)| 100 - left as u64).filter(|used| (1..100).contains(used) && hours >= 24) {
        out.push(line(HEALTH, "Vida estimada", duration(hours * 3600 / used * (100 - used)), fill("estimativa em tempo ligado, no ritmo de até hoje: {0} % gastos em {1}", &[&used.to_string(), &duration(hours * 3600)])));
    }
    out
}

/// A nota de saúde: o motivo que mais a segura é quem a dá. A mesma conta do outro programa.
fn note(counts: &[(&'static str, u64)], left: Option<u32>, sound: bool, calm: bool) -> Line {
    const CAPS: [(&str, u64, u32, &str); 6] = [
        ("Setores realocados", 100, 30, "muitos setores já foram trocados por outros da reserva"),
        ("Setores realocados", 10, 50, "vários setores já foram trocados por outros da reserva"),
        ("Setores ilegíveis", 0, 50, "há setores que o disco não consegue ler"),
        ("Setores à espera de realocação", 0, 50, "há setores suspeitos à espera de serem trocados"),
        ("Erros não corrigíveis", 0, 60, "houve erros que o disco não conseguiu corrigir"),
        ("Setores realocados", 0, 70, "há setores trocados por outros da reserva"),
    ];
    let mut worst = match left {
        Some(left) if left < 100 => (left, fill("o desgaste: resta {0} % da vida que o fabricante previu", &[&left.to_string()])),
        _ => (100, tr("nada a descontar")),
    };
    if !sound && worst.0 > 10 {
        worst = (10, tr("o próprio disco prevê que vai falhar"));
    }
    for (name, above, cap, why) in CAPS {
        if !calm && cap < worst.0 && counts.iter().any(|(known, count)| *known == name && *count > above) {
            worst = (cap, tr(why));
        }
    }
    line(HEALTH, "Nota de saúde", format!("{} %", worst.0), fill("uma conta deste programa: {0}", &[&worst.1]))
}

/// Mais horas do que isto (30 anos) não são horas.
pub const OLDEST: u64 = 262_800;

/// O autoteste que está correndo agora, na página de valores do SMART.
fn running(page: &[u8]) -> Option<Line> {
    (whole(page) && page[363] >> 4 == 15).then(|| line(SELFTESTS, "Autoteste agora", tr("Em andamento"), fill("falta {0}", &[&format!("{} %", (page[363] & 15) as u32 * 10)])))
}

/// Uma página do SMART inteira: a soma de todos os bytes dá zero.
fn whole(page: &[u8]) -> bool {
    page.len() == 512 && page.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) == 0 && page.iter().any(|b| *b != 0)
}

/// As temperaturas extremas que o disco guarda (registro E0, do SCT).
fn heat(page: &[u8]) -> Vec<Line> {
    let heat = |at: usize| page.get(at).map(|b| *b as i8).filter(|celsius| (-40..=125).contains(celsius) && *celsius != 0).map(|celsius| format!("{celsius} °C"));
    if page.len() != 512 || !matches!(u16_at(page, 0), 2 | 3) || heat(200).is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (name, at, since) in [("Máxima desta vez", 202, "desde que o disco foi ligado"), ("Mínima desta vez", 201, "desde que o disco foi ligado"), ("Temperatura mais alta", 204, "desde novo"), ("Temperatura mais baixa", 203, "desde novo")] {
        out.extend(heat(at).map(|text| line(STATISTICS, name, text, tr(since))));
    }
    out.push(line(STATISTICS, "Vezes acima do limite", thousands(u32_at(page, 206) as u64), tr("medições acima da temperatura que o fabricante recomenda")));
    out
}

/// Os últimos erros que o disco anotou (registro 1), do mais novo ao mais antigo.
fn errors(page: &[u8]) -> Vec<Line> {
    if !whole(page) {
        return Vec::new();
    }
    let mut out = vec![line(ERRORS, "Erros anotados", thousands(u16_at(page, 452) as u64), tr("desde novo; o disco guarda os cinco últimos"))];
    let latest = page[1] as usize;
    if !(1..=5).contains(&latest) {
        return out;
    }
    let entries = (0..5).map(|back| (latest + 4 - back) % 5).map(|slot| &page[62 + slot * 90..92 + slot * 90]).take_while(|entry| entry.iter().any(|b| *b != 0));
    for (order, entry) in entries.enumerate() {
        let kind = match entry[1] {
            e if e & 0x40 != 0 => "Setor ilegível",
            e if e & 0x80 != 0 => "Erro no cabo (CRC)",
            e if e & 0x10 != 0 => "Endereço não encontrado",
            e if e & 0x04 != 0 => "Comando recusado",
            _ => "Outro erro",
        };
        let sector = entry[3] as u64 | (entry[4] as u64) << 8 | (entry[5] as u64) << 16 | ((entry[6] & 0xF) as u64) << 24;
        let mut detail = fill("com {0} h de uso", &[&thousands(u16_at(entry, 28) as u64)]);
        if entry[1] & 0x50 != 0 {
            detail += &format!(" · {}", fill("setor {0}", &[&thousands(sector)]));
        }
        out.push((ERRORS, fill("Erro {0}", &[&(order + 1).to_string()]), tr(kind), detail));
    }
    out
}

/// Quanto dura cada autoteste, na página de valores do SMART.
fn test_times(page: &[u8]) -> Vec<Line> {
    if !whole(page) || page[367] & 0x10 == 0 {
        return Vec::new();
    }
    let long = if page[373] == 0xFF { u16_at(page, 375) } else { page[373] as u16 };
    let list = [("Duração do autoteste curto", page[372] as u16), ("Duração do autoteste completo", long), ("Duração do autoteste de transporte", page[374] as u16)];
    list.iter().filter(|(_, m)| !matches!(m, 0 | 0xFFFF)).map(|(name, m)| line(SELFTESTS, name, if *m < 120 { format!("{m} min") } else { format!("{} h", tenths(*m as u64 / 6)) }, "")).collect()
}

/// O registro dos autotestes, do mais novo para o mais antigo.
fn selftests(page: &[u8]) -> Vec<Line> {
    if !whole(page) {
        return Vec::new();
    }
    let latest = page[508] as usize;
    if !(1..=21).contains(&latest) {
        return vec![line(SELFTESTS, "Autotestes", tr("nenhum até agora"), "")];
    }
    (0..21)
        .map(|back| (latest + 20 - back) % 21)
        .map(|slot| &page[2 + slot * 24..26 + slot * 24])
        .take_while(|entry| entry.iter().any(|b| *b != 0))
        .enumerate()
        .map(|(order, entry)| {
            // Numa leitura que falhou, o setor em que parou.
            let failed = u32_at(entry, 5) & 0x0FFF_FFFF;
            let place = if entry[1] >> 4 == 7 && failed != 0x0FFF_FFFF && failed > 0 { format!(" · {}", fill("setor {0}", &[&thousands(failed as u64)])) } else { String::new() };
            let kind = match entry[0] & 0x7F {
                1 => "Curto",
                2 => "Completo",
                3 => "De transporte",
                4 => "Seletivo",
                _ => "Do fabricante",
            };
            let result = match entry[1] >> 4 {
                0 => "Sem erros",
                1 => "Cancelado",
                2 => "Interrompido",
                3..=8 => "Falhou: faça uma cópia do que importa",
                15 => "Em andamento",
                _ => "Sem resultado",
            };
            (SELFTESTS, fill("Autoteste {0}: {1}", &[&(order + 1).to_string(), &tr(kind)]), tr(result), fill("com {0} h de uso", &[&thousands(u16_at(entry, 2) as u64)]) + &place)
        })
        .collect()
}

fn partition_kind(kind: u8) -> String {
    tr(match kind {
        0x01 => "FAT12",
        0x04 | 0x06 | 0x0E => "FAT16",
        0x05 | 0x0F => "Estendida",
        // O HPFS do OS/2 e do NT usa o mesmo código do NTFS.
        0x07 => "NTFS",
        0x0B | 0x0C => "FAT32",
        0x27 => "Recuperação do Windows",
        0x42 => "Disco dinâmico",
        0x82 => "Linux swap",
        0x83 => "Linux",
        0x8E => "Linux LVM",
        0xEE => "Proteção da GPT",
        _ => "Outro",
    })
}

/// `DRIVE_LAYOUT_INFORMATION`: contagem, assinatura e 32 bytes por partição.
fn layout(d: &[u8]) -> (u32, Vec<Partition>) {
    let count = (u32_at(d, 0) as usize).min(d.len().saturating_sub(8) / 32);
    let list = (0..count)
        .map(|i| &d[8 + i * 32..40 + i * 32])
        .map(|p| Partition { number: u32_at(p, 20), start: u64_at(p, 0), length: u64_at(p, 8), kind: p[24], boot: p[25] != 0 })
        // A estendida é só a embalagem das lógicas.
        .filter(|p| p.length > 0 && p.kind != 0 && p.number > 0)
        .collect();
    (u32_at(d, 4), list)
}

fn bus(kind: u32) -> &'static str {
    ["", "SCSI", "ATAPI", "ATA", "FireWire", "SSA", "Fibre Channel", "USB", "RAID", "iSCSI", "SAS", "SATA", "SD", "MMC"].get(kind as usize).copied().unwrap_or("")
}

/// Um disco pelo número; `None` se ele não existe ou nada responde.
fn read_disk(drive: u8) -> Option<Disk> {
    let nt = windows().nt;
    // Sem direito de administrador, ainda se pergunta o que não exige leitura.
    let device = open_device(&device_path(drive)).or_else(|| nt.then(|| open(&device_path(drive), 0, 3)).flatten())?;
    let mut disk = Disk { number: drive, ..Default::default() };
    let (known, wire) = if nt { (about(device), wiring(device)) } else { (None, None) };
    let geometry = nt.then(|| ask(device, 0x70000, &[], 24)).flatten().filter(|d| d.len() == 24);
    if let Some(page) = ask_disk(device, drive, 0xEC, 0, 1).filter(|page| u16_at(page, 0) & 0x8000 == 0 && sectors(page) > 0) {
        disk.name = swapped(&page, 27..47);
        disk.bytes = sectors(&page) * 512;
        disk.lines = identity(&page);
        if let Some(data) = ask_disk(device, drive, 0xB0, 0xD0, 1) {
            disk.lines.extend(smart(&data, &ask_disk(device, drive, 0xB0, 0xD1, 1).unwrap_or_default(), solid(&page, &data)));
            disk.lines.extend(running(&data));
            disk.lines.extend(test_times(&data));
            disk.lines.extend(ask_disk(device, drive, 0xB0, 0xD5, 1).map(|page| errors(&page)).unwrap_or_default());
            // O registro E0 só existe em quem responde ao SCT.
            if bit(&page, 206, 0) {
                disk.lines.extend(ask_disk(device, drive, 0xB0, 0xD5, 0xE0).map(|page| heat(&page)).unwrap_or_default());
            }
            if let Some(line) = nt.then(|| hidden(device, &page)).flatten() {
                disk.lines.retain(|old| old.1 != line.1);
                disk.lines.push(line);
            }
            // O registro 6 é o dos autotestes.
            disk.lines.extend(ask_disk(device, drive, 0xB0, 0xD5, 6).map(|page| selftests(&page)).unwrap_or_default());
        }
    } else if let Some(d) = &geometry {
        let sector = u32_at(d, 20) as u64;
        disk.bytes = u64_at(d, 0) * u32_at(d, 12) as u64 * u32_at(d, 16) as u64 * sector;
        disk.lines.push(line(SIZE, "Setor lógico", exact(sector), tr("o menor pedaço que se lê ou grava")));
        disk.lines.push(line(SIZE, "Total de setores", thousands(disk.bytes / sector.max(1)), ""));
        disk.lines.push(line(SIZE, "Cilindros, cabeças e setores", format!("{} × {} × {}", thousands(u64_at(d, 0)), u32_at(d, 12), u32_at(d, 16)), tr("números de fachada, para programas antigos")));
        // 11 = mídia removível.
        if u32_at(d, 8) == 11 || known.as_ref().is_some_and(|known| known.removable) {
            disk.lines.push(line(IDENTITY, "Tipo", tr("Pendrive ou cartão"), ""));
        }
    }
    // O tamanho exato só o XP diz; os cilindros deixam o fim de fora.
    if let Some(d) = nt.then(|| ask(device, 0x700A0, &[], 256)).flatten().filter(|d| d.len() >= 32) {
        disk.bytes = u64_at(&d, 24);
    }
    // Quem é, no 2000 e no XP.
    if let Some(known) = known {
        if disk.name.is_empty() {
            disk.name = known.name;
            for (name, text) in [("Número de série", readable(&known.serial)), ("Firmware", known.version)] {
                disk.lines.extend(Some(text).filter(|t| !t.is_empty()).map(|t| line(IDENTITY, name, t, "")));
            }
            disk.lines.push(line(CONNECTION, "Fila de comandos", yes_no(known.queueing), tr("pedidos ao mesmo tempo")));
        }
        disk.lines.extend(Some(bus(known.bus)).filter(|name| !name.is_empty()).map(|name| line(CONNECTION, "Barramento", name, "")));
    }
    if let Some(wire) = wire {
        if disk.name.is_empty() {
            disk.name = wire.name.clone();
        }
        disk.place = Some(wire.place);
        disk.lines.push(wire.line());
        disk.lines.extend(wire.dma.map(|on| line(CONNECTION, "DMA na controladora", switch(on), if on { String::new() } else { tr("sem DMA: o processador carrega cada byte, e tudo fica lento") })));
    }
    disk.lines.extend(nt.then(|| channel_mode(drive)).flatten());
    if nt && windows().major == 4 && read_load(drive).is_none() {
        disk.lines.push(line(NOW, "Carga", tr("não informada"), tr("o NT 4 só conta depois do comando “diskperf -y” e de reiniciar")));
    }
    if let Some(d) = nt.then(|| ask(device, 0x7400C, &[], 8 + 32 * 64)).flatten() {
        let (signature, list) = layout(&d);
        disk.lines.push(line(SIZE, "Partições", list.len(), format!("MBR · {signature:08X}")));
        let taken: u64 = list.iter().map(|p| p.length).sum();
        let free = disk.bytes.saturating_sub(taken);
        // Sempre sobra um pouco, no começo e no fim.
        disk.lines.push(line(SIZE, "Espaço sem partição", if free < 16 << 20 { tr("nada") } else { size(free) }, ""));
        disk.partitions = list;
    }
    unsafe { CloseHandle(device) };
    if disk.bytes == 0 && disk.lines.is_empty() {
        return None;
    }
    if disk.name.is_empty() {
        disk.name = tr("Disco sem nome");
    }
    if disk.bytes > 0 {
        // O fabricante conta de mil em mil; o Windows, de 1024 em 1024.
        disk.lines.insert(0, line(SIZE, "Capacidade", size(disk.bytes), exact(disk.bytes)));
    }
    disk.lines.insert(0, line(IDENTITY, "Modelo", &disk.name, ""));
    if nt {
        disk.lines.push(line(IDENTITY, "Número do disco", drive, device_path(drive)));
    }
    Some(disk)
}

/// Os aparelhos de uma classe que o registro do 95, 98 e Me lista: o nome e as letras.
fn listed(class: &str) -> Vec<(String, Vec<char>, bool)> {
    let mut out = Vec::new();
    for bus in ["ESDI", "SCSI", "USBSTOR"] {
        let Some(models) = Key::open(HKLM, &format!("Enum\\{bus}")) else { continue };
        for model in models.keys() {
            let Some(places) = Key::open(HKLM, &format!("Enum\\{bus}\\{model}")) else { continue };
            for place in places.keys() {
                let Some(key) = Key::open(HKLM, &format!("Enum\\{bus}\\{model}\\{place}")) else { continue };
                if key.text("Class").is_some_and(|own| own.eq_ignore_ascii_case(class)) {
                    let letters: Vec<char> = key.text("CurrentDriveLetterAssignment").unwrap_or_default().chars().filter(char::is_ascii_alphabetic).collect();
                    // Só os presentes têm letra: os antigos continuam no registro.
                    if !letters.is_empty() {
                        out.push((key.text("DeviceDesc").unwrap_or_default().trim().to_string(), letters, bus == "ESDI"));
                    }
                }
            }
        }
    }
    out
}

/// O disco e o começo de uma unidade, como cada Windows os informa.
fn place_of(letter: char) -> Option<(u8, u64)> {
    if windows().nt {
        let device = open(&format!("\\\\.\\{letter}:"), 0, 3)?;
        let number = ask(device, 0x2D1080, &[], 12).filter(|d| d.len() == 12 && u32_at(d, 0) == 7).map(|d| u32_at(&d, 4) as u8);
        let extent = ask(device, 0x560000, &[], 8 + 24 * 8).filter(|d| d.len() >= 32);
        unsafe { CloseHandle(device) };
        return match (extent, number) {
            (Some(d), _) => Some((u32_at(&d, 8) as u8, u64_at(&d, 16))),
            (_, Some(number)) => {
                // Antes do 2000, o começo vem da própria partição, e exige leitura.
                let device = open(&format!("\\\\.\\{letter}:"), 0x8000_0000, 3)?;
                let start = ask(device, 0x74004, &[], 32).map(|d| u64_at(&d, 0));
                unsafe { CloseHandle(device) };
                Some((number, start?))
            }
            _ => None,
        };
    }
    // `DRIVE_MAP_INFO`, pela função 440Dh do DOS: a unidade do BIOS (80h em
    // diante) e o setor em que a partição começa. O 95 de fábrica não a tem.
    let device = open("\\\\.\\vwin32", 0, 3)?;
    let mut map = [0u8; 16];
    map[0] = 16;
    let registers = [letter as u32 - 'A' as u32 + 1, map.as_mut_ptr() as usize as u32, 0x086F, 0x440D, 0, 0, 1];
    let bytes: Vec<u8> = registers.iter().flat_map(|r| r.to_le_bytes()).collect();
    let reply = ask(device, 1, &bytes, 28);
    unsafe { CloseHandle(device) };
    // O bit 0 das bandeiras diz que o DOS recusou. O disco escreveu em `map`.
    let map: [u8; 16] = unsafe { core::ptr::read_volatile(&map) };
    (reply.is_some_and(|d| u32_at(&d, 24) & 1 == 0) && map[3] >= 0x80 && map[3] < 0xFF).then(|| (map[3] & 0x7F, u64_at(&map, 8) * 512))
}

/// `DISK_PERFORMANCE`. A do NT 4, menor, não conta o tempo parado: fica sem a carga.
fn counters(d: &[u8]) -> Option<Load> {
    let whole = d.len() >= 64;
    (d.len() >= 44).then(|| Load { read: u64_at(d, 0), written: u64_at(d, 8), idle: if whole { u64_at(d, 32) } else { 0 }, at: if whole { u64_at(d, 56) } else { 0 }, queue: u32_at(d, if whole { 48 } else { 40 }), tick: 0,
        time: [u64_at(d, 16), u64_at(d, 24)], count: [0, 4].map(|i| u32_at(d, if whole { 40 } else { 32 } + i)), splits: if whole { u32_at(d, 52) } else { 0 } })
}

/// Só o nome, para os gráficos.
pub fn name_of(drive: u8) -> String {
    let Some(device) = open(&device_path(drive), 0, 3) else { return String::new() };
    let name = about(device).map(|about| about.name).filter(|name| !name.is_empty()).or_else(|| wiring(device).map(|wire| wire.name));
    unsafe { CloseHandle(device) };
    name.unwrap_or_default()
}

pub fn read_load(drive: u8) -> Option<Load> {
    if !windows().nt {
        return None;
    }
    let device = open(&device_path(drive), 0, 3)?;
    let reply = ask(device, 0x70020, &[], 88);
    unsafe { CloseHandle(device) };
    let mut load = counters(&reply?)?;
    load.tick = unsafe { GetTickCount() };
    Some(load)
}

/// O que se tira de duas leituras: o tempo ocupado em décimos de %, os bytes e as
/// operações por segundo, e quanto cada uma demorou, em décimos de milissegundo.
#[derive(Clone, Copy, Default)]
pub struct Rates {
    pub busy: Option<u32>,
    pub bytes: [u64; 2],
    pub done: [u64; 2],
    /// De qualquer operação, das leituras e das gravações; `None` sem nenhuma.
    pub waits: [Option<u64>; 3],
    /// De quantos bytes foi cada uma, em média.
    pub each: [Option<u64>; 2],
    pub queue: u32,
}

impl Load {
    pub fn age(&self) -> u32 {
        unsafe { GetTickCount() }.wrapping_sub(self.tick)
    }

    pub fn since(&self, before: &Load) -> Rates {
        let ms = self.tick.wrapping_sub(before.tick).max(1) as u64;
        let elapsed = self.at.saturating_sub(before.at);
        let busy = (elapsed > 0 && self.idle >= before.idle).then(|| 1000u64.saturating_sub((self.idle - before.idle).min(elapsed) * 1000 / elapsed) as u32);
        let bytes = [self.read.saturating_sub(before.read), self.written.saturating_sub(before.written)];
        let done = [0, 1].map(|i| self.count[i].wrapping_sub(before.count[i]) as u64);
        let spent = [0, 1].map(|i| self.time[i].saturating_sub(before.time[i]));
        let wait = |time: u64, count: u64| (count > 0).then(|| time / count / 1000);
        Rates {
            busy,
            bytes: bytes.map(|bytes| bytes * 1000 / ms),
            done: done.map(|done| done * 1000 / ms),
            waits: [wait(spent[0] + spent[1], done[0] + done[1]), wait(spent[0], done[0]), wait(spent[1], done[1])],
            each: [0, 1].map(|i| (done[i] > 0).then(|| bytes[i] / done[i])),
            queue: self.queue,
        }
    }
}

/// A carga entre duas leituras, em linhas.
fn load_lines(before: Option<&Load>, now: &Load) -> Vec<Line> {
    let mut out = Vec::new();
    let rates = before.map(|before| now.since(before));
    if let Some(rates) = &rates {
        out.extend(rates.busy.map(|busy| line(NOW, "Carga", percent(busy), tr("tempo ocupado"))));
        out.push(line(NOW, "Leitura", rate(rates.bytes[0], false), ""));
        out.push(line(NOW, "Gravação", rate(rates.bytes[1], false), ""));
    }
    out.push(line(NOW, "Pedidos na fila", now.queue, ""));
    if let Some(rates) = &rates {
        for (name, wait) in ["Tempo por operação", "Tempo por leitura", "Tempo por gravação"].into_iter().zip(rates.waits) {
            out.push(line(NOW, name, wait.map_or("—".to_string(), |wait| format!("{} ms", tenths(wait))), ""));
        }
        for (i, name) in ["Leituras por segundo", "Gravações por segundo"].into_iter().enumerate() {
            out.push(line(NOW, name, thousands(rates.done[i]), rates.each[i].map_or(String::new(), |each| fill("de {0} cada uma, em média", &[&size(each)]))));
        }
    }
    out.push(line(NOW, "Lido desde que o Windows ligou", size(now.read), exact(now.read)));
    out.push(line(NOW, "Gravado desde que o Windows ligou", size(now.written), exact(now.written)));
    out.push(line(NOW, "Pedidos divididos", thousands(now.splits as u64), tr("um arquivo em pedaços ou um pedido grande demais; desde que o Windows ligou")));
    out
}

/// O que um disco ou leitor diz de si no 2000 e no XP (`STORAGE_DEVICE_DESCRIPTOR`).
#[derive(Default)]
pub struct About {
    /// O fabricante com o modelo.
    pub name: String,
    pub version: String,
    pub serial: String,
    pub bus: u32,
    pub removable: bool,
    /// Aceita vários pedidos ao mesmo tempo?
    pub queueing: bool,
}

pub fn about(device: H) -> Option<About> {
    let d = ask(device, 0x2D1400, &[0; 12], 1024).filter(|d| d.len() >= 36)?;
    // Os textos ficam onde a resposta aponta.
    let text = |at: usize| match u32_at(&d, at) as usize {
        start if start >= 36 && start < d.len() => from_page(&d[start..]).trim().to_string(),
        _ => String::new(),
    };
    Some(About { name: format!("{} {}", text(12), text(16)).trim().to_string(), version: text(20), serial: text(24), bus: u32_at(&d, 28), removable: d[10] != 0, queueing: d[11] != 0 })
}

/// Alguns drivers do XP dão o número de série em hexadecimal, dois algarismos por letra.
fn readable(serial: &str) -> String {
    let pairs: Option<Vec<u8>> = (serial.len() >= 8 && serial.len().is_multiple_of(2) && serial.is_ascii()).then(|| serial.as_bytes().chunks(2).map(|pair| core::str::from_utf8(pair).ok().and_then(|pair| u8::from_str_radix(pair, 16).ok())).collect()).flatten();
    match pairs.map(|bytes| String::from_utf8(bytes).unwrap_or_default()) {
        Some(text) if !text.trim().is_empty() && text.bytes().all(|b| (0x20..0x7F).contains(&b)) => text.trim().to_string(),
        _ => serial.to_string(),
    }
}

/// Onde o aparelho está ligado, pelo mapa que o NT guarda no registro.
struct Wire {
    place: [u8; 4],
    driver: String,
    /// O nome que o aparelho deu: o único no NT 4.
    name: String,
    dma: Option<bool>,
}

impl Wire {
    fn line(&self) -> Line {
        let place = self.place.map(|number| number.to_string());
        line(CONNECTION, "Controladora", if self.driver.is_empty() { "—" } else { &self.driver }, fill("porta {0}, barramento {1}, posição {2}, LUN {3}", &[&place[0], &place[1], &place[2], &place[3]]))
    }
}

/// `IOCTL_SCSI_GET_ADDRESS`: serve também aos IDE, que o NT trata do mesmo jeito.
fn wiring(device: H) -> Option<Wire> {
    let d = ask(device, 0x41018, &[], 8).filter(|d| d.len() == 8)?;
    let port = format!("Hardware\\DeviceMap\\Scsi\\Scsi Port {}", d[4]);
    let key = Key::open(HKLM, &port);
    let own = Key::open(HKLM, &format!("{port}\\Scsi Bus {}\\Target Id {}\\Logical Unit Id {}", d[5], d[6], d[7]));
    Some(Wire {
        place: [d[4], d[5], d[6], d[7]],
        driver: key.as_ref().and_then(|key| key.text("Driver")).unwrap_or_default(),
        name: own.and_then(|key| key.text("Identifier")).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" "),
        dma: key.and_then(|key| key.number("DMAEnabled")).map(|on| on != 0),
    })
}

/// Os setores que o disco esconde do sistema: a diferença entre o último que ele tem de
/// verdade (o comando só pergunta, e não mexe no motor) e o último que ele mostra.
fn hidden(device: H, page: &[u8]) -> Option<Line> {
    if !bit(page, 82, 10) || !bit(page, 85, 10) {
        return None;
    }
    let long = bit(page, 83, 10);
    // `ATA_PASS_THROUGH_EX`, sem dados: o tamanho, as bandeiras, o prazo e os registros.
    let mut packet = [0u8; 40];
    (packet[0], packet[2], packet[12]) = (40, if long { 9 } else { 1 }, 5);
    (packet[37], packet[38]) = (0x40, if long { 0x27 } else { 0xF8 });
    let bytes = concealed(&ask(device, 0x4D02C, &packet, 40)?, long, sectors(page))?;
    Some(line(FEATURES, "Área oculta (HPA)", if bytes == 0 { tr("nada escondido") } else { size(bytes) }, if bytes == 0 { String::new() } else { tr("o disco tem mais setores do que mostra") }))
}

/// Os registros da resposta: o anterior (24..) guarda a metade de cima dos de 48 bits.
fn concealed(d: &[u8], long: bool, shown: u64) -> Option<u64> {
    // Prontos, sem erro: qualquer outra coisa é recusa.
    if d.len() < 40 || d[38] & 0x41 != 0x40 {
        return None;
    }
    let low = u32::from_le_bytes([d[34], d[35], d[36], 0]) as u64;
    let last = if long { low | (u32::from_le_bytes([d[26], d[27], d[28], 0]) as u64) << 24 } else { low | ((d[37] & 15) as u64) << 24 };
    // Um número menor do que o mostrado não é deste comando; diferença grande demais, também não.
    let more = (last + 1).checked_sub(shown)?;
    (last > 0 && more <= shown).then_some(more * 512)
}

/// O que o Windows anotou de cada disco: o defeito, quantas vezes e a última.
#[derive(Default)]
struct Noted {
    since: Option<u32>,
    list: Vec<(u8, &'static str, u32, u32)>,
}

/// Quem anota, o número do aviso e o que ele quer dizer.
const COMPLAINTS: [(&[u8], u32, &str); 9] = [
    (b"disk", 7, "Setor ilegível"),
    (b"disk", 9, "Sem resposta a tempo"),
    (b"disk", 11, "Erro da controladora"),
    (b"disk", 15, "Disco não estava pronto"),
    (b"disk", 51, "Erro ao trocar memória com o disco"),
    (b"disk", 52, "Falha prevista"),
    (b"atapi", 9, "Sem resposta a tempo"),
    (b"atapi", 11, "Erro da controladora"),
    (b"ntfs", 55, "Sistema de arquivos com defeito"),
];

pub fn complaint(source: &[u8], id: u32) -> Option<&'static str> {
    COMPLAINTS.iter().find(|(name, number, _)| name.eq_ignore_ascii_case(source) && *number == id).map(|(.., text)| *text)
}

/// "\Device\Harddisk0\D", "\Device\Ide\IdeDeviceP0T0L0-3" ou "C:": o disco de que se fala.
fn culprit(texts: &[String], wires: &[(u8, [u8; 4])], letters: &[(char, u8)]) -> Option<u8> {
    let number = |text: &str, mark: &str| text.find(mark).and_then(|at| text[at + mark.len()..].split(|c: char| !c.is_ascii_digit()).next()?.parse::<u8>().ok());
    texts.iter().find_map(|text| {
        if let Some(disk) = number(text, "Harddisk") {
            return Some(disk);
        }
        if let Some(port) = number(text, "IdeDeviceP").or_else(|| number(text, "IdePort")).or_else(|| number(text, "ScsiPort")) {
            let mut on = wires.iter().filter(|(_, place)| place[0] == port && number(text, "T").is_none_or(|target| place[2] == target));
            // Numa porta com dois discos, não dá para saber qual foi.
            return on.next().map(|(disk, _)| *disk).filter(|_| on.next().is_none());
        }
        let mut chars = text.trim().chars();
        let letter = chars.next()?.to_ascii_uppercase();
        if chars.next() == Some(':') { letters.iter().find(|(own, _)| *own == letter).map(|(_, disk)| *disk) } else { None }
    })
}

impl Noted {
    fn lines(&self, disk: u8) -> Vec<Line> {
        let since = crate::hardware::stamp(self.since.unwrap_or(0));
        let mine: Vec<_> = self.list.iter().filter(|known| known.0 == disk).collect();
        let total: u32 = mine.iter().map(|known| known.2).sum();
        // O número é dado na partida: um disco novo pode herdar os erros de outro.
        let mut out = vec![line(ERRORS, "Erros anotados pelo Windows", thousands(total as u64), fill("desde {0}, pelo número do disco, que muda quando se trocam os cabos", &[&since]))];
        out.extend(mine.iter().map(|(_, what, count, last)| line(ERRORS, what, thousands(*count as u64), fill("a última em {0}", &[&crate::hardware::stamp(*last)]))));
        out
    }
}

/// Uma passada pelo registro de eventos do sistema.
fn noted(wires: &[(u8, [u8; 4])], letters: &[(char, u8)]) -> Noted {
    let mut out = Noted::default();
    out.since = crate::hardware::each_event(|event| {
        let Some(what) = complaint(event.source, event.id) else { return };
        let Some(disk) = culprit(&event.texts(), wires, letters) else { return };
        match out.list.iter_mut().find(|known| known.0 == disk && known.1 == what) {
            Some(known) => known.2 += 1,
            None => out.list.push((disk, what, 1, event.time)),
        }
    });
    out
}

/// A função 7303h do DOS (95 OSR2 em diante): bytes por unidade de alocação, as livres e o
/// total.
fn clusters(letter: char) -> Option<(u64, u32, u32)> {
    let device = open("\\\\.\\vwin32", 0, 3)?;
    let root = [letter as u8, b':', b'\\', 0];
    let mut space = [0u8; 44];
    space[0] = 44;
    let registers = [0, root.as_ptr() as usize as u32, 44, 0x7303, space.as_mut_ptr() as usize as u32, 0, 1];
    let bytes: Vec<u8> = registers.iter().flat_map(|r| r.to_le_bytes()).collect();
    // 6 = as funções 73xxh.
    let reply = ask(device, 6, &bytes, 28);
    unsafe { CloseHandle(device) };
    // O DOS escreveu em `space`, sem que o compilador saiba.
    let space: [u8; 44] = unsafe { core::ptr::read_volatile(&space) };
    (reply.is_some_and(|d| u32_at(&d, 24) & 1 == 0)).then(|| allocation(&space)).flatten()
}

fn allocation(d: &[u8]) -> Option<(u64, u32, u32)> {
    let (sectors, bytes, open, all) = (u32_at(d, 4), u32_at(d, 8), u32_at(d, 12), u32_at(d, 16));
    ((1..=256).contains(&sectors) && matches!(bytes, 512..=4096) && all > 0 && open <= all).then_some((sectors as u64 * bytes as u64, open, all))
}

/// O que o sistema de arquivos sabe fazer, pelas marcas que ele dá.
fn accepted(flags: u32) -> Vec<(&'static str, String, String)> {
    let able: Vec<String> = [(0x10, "compressão"), (0x20000, "criptografia de arquivos (EFS)"), (0x20, "cotas"), (0x40, "arquivos esparsos")].iter().filter(|(bit, _)| flags & bit != 0).map(|(_, name)| tr(name)).collect();
    let mut out = Vec::from([("Recursos do sistema de arquivos", able.join(", "), String::new())]);
    if flags & 0x8000 != 0 {
        // No NT, a marca é a da compressão do próprio NTFS.
        out.push(("Volume compactado", tr("Sim"), if windows().nt { String::new() } else { tr("pelo DriveSpace: o volume inteiro é um arquivo de outra unidade") }));
    }
    if flags & 0x80000 != 0 {
        out.push(("Somente leitura", tr("Sim"), String::new()));
    }
    out
}

/// A tabela de arquivos do NTFS e se há uma verificação marcada; do 2000 em diante.
fn tables(letter: char) -> Vec<(&'static str, String, String)> {
    let mut out = Vec::new();
    // Para a tabela é preciso ler o volume; sem poder, ainda se sabe da verificação.
    let path = format!("\\\\.\\{letter}:");
    let Some(device) = open(&path, 0x8000_0000, 3).or_else(|| open(&path, 0, 3)) else { return out };
    // `FSCTL_GET_NTFS_VOLUME_DATA` e `FSCTL_IS_VOLUME_DIRTY`.
    if let Some((bytes, record)) = ask(device, 0x90064, &[], 96).and_then(|d| table(&d)) {
        out.push(("Tabela de arquivos (MFT)", size(bytes), fill("registros de {0} bytes", &[&record.to_string()])));
    }
    if let Some(d) = ask(device, 0x90078, &[], 4).filter(|d| d.len() == 4) {
        let dirty = u32_at(&d, 0) & 1 != 0;
        out.push(("Verificação pendente", yes_no(dirty), if dirty { tr("o Windows verifica o volume na próxima partida") } else { String::new() }));
    }
    unsafe { CloseHandle(device) };
    out
}

/// O tamanho da tabela e o de cada registro dela.
fn table(d: &[u8]) -> Option<(u64, u32)> {
    let record = u32_at(d.get(..64)?, 48);
    (record.is_power_of_two() && (512..=65536).contains(&record)).then(|| (u64_at(d, 56), record))
}

fn volume_lines(drive: &Drive) -> Vec<Line> {
    let mut out = Vec::new();
    let mut add = |name: &str, value: String, detail: String| {
        if !value.is_empty() {
            out.push(line(PARTITIONS, name, value, detail));
        }
    };
    add("Montado em", format!("{}:", drive.letter), tr(drive.kind));
    add("Nome do volume", drive.label.clone(), String::new());
    add("Sistema de arquivos", drive.system.clone(), String::new());
    if let Some((free, total)) = drive.space.filter(|(_, total)| *total > 0) {
        let share = |part: u64| percent((part / 1024 * 1000 / (total / 1024).max(1)) as u32);
        add("Espaço livre", size(free), format!("{} · {}", share(free), fill("de {0}", &[&size(total)])));
        add("Espaço usado", size(total.saturating_sub(free)), share(total.saturating_sub(free)));
        let root = [drive.letter as u8, b':', b'\\', 0];
        let (mut sectors, mut bytes, mut open, mut all) = (0, 0, 0, 0);
        // No 95, 98 e Me, essa conta para nos 2 GB; a do DOS para FAT32 diz a verdade.
        let (nt, large) = (windows().nt, total >= 2 << 30);
        if let Some((cluster, open, all)) = if nt { None } else { clusters(drive.letter) } {
            add("Unidade de alocação", exact(cluster), tr("o menor espaço que um arquivo ocupa"));
            add("Total de unidades de alocação", thousands(all as u64), fill("livres: {0}", &[&thousands(open as u64)]));
        } else if (nt || !large) && unsafe { GetDiskFreeSpaceA(root.as_ptr(), &mut sectors, &mut bytes, &mut open, &mut all) } != 0 && sectors > 0 {
            add("Unidade de alocação", exact(sectors as u64 * bytes as u64), tr("o menor espaço que um arquivo ocupa"));
            add("Total de unidades de alocação", thousands(all as u64), fill("livres: {0}", &[&thousands(open as u64)]));
        }
        let (mut label, mut system, mut serial, mut b, mut c) = ([0u16; 64], [0u16; 64], 0u32, 0, 0);
        if unsafe { GetVolumeInformationA(root.as_ptr(), label.as_mut_ptr(), 128, &mut serial, &mut b, &mut c, system.as_mut_ptr(), 128) } != 0 {
            for (name, value, detail) in accepted(c) {
                add(name, value, detail);
            }
            add("Número de série do volume", format!("{:04X}-{:04X}", serial >> 16, serial & 0xFFFF), String::new());
        }
        // Só leitura; e só do que está sempre no lugar, para não acordar um disquete.
        if windows().nt && windows().major >= 5 && drive.kind == "Disco local" {
            for (name, value, detail) in tables(drive.letter) {
                add(name, value, detail);
            }
        }
    }
    out
}

// --- A página -----------------------------------------------------------------------------------

impl Disks {
    /// Na próxima vez, pergunta tudo de novo.
    pub fn forget(&mut self) {
        (self.read_at, self.optical) = (None, None);
    }

    fn gather(&mut self) {
        let nt = windows().nt;
        self.disks = (0..if nt { 16 } else { 4 }).filter_map(read_disk).collect();
        self.drives = drives().into_iter().map(|drive| {
            // Rede e CD não estão em disco nenhum; disquete ligaria o motor.
            let place = if drive.kind == "Disco local" || nt && drive.kind == "Removível" && !matches!(drive.letter, 'A' | 'B') { place_of(drive.letter) } else { None };
            (drive, place)
        }).collect();
        if !nt {
            // O BIOS numera os discos do jeito dele: com um só não há dúvida.
            let alone = self.disks.len() == 1;
            for (_, place) in &mut self.drives {
                *place = place.filter(|_| alone).map(|(_, start)| (self.disks[0].number, start));
            }
            for (name, letters, ide) in listed("DiskDrive") {
                // Os IDE já responderam por si, e aqui só teriam um nome genérico.
                if !ide || self.disks.is_empty() {
                    let mut disk = Disk { number: 0x80 + self.disks.len() as u8, name: if name.is_empty() { tr("Disco sem nome") } else { name }, ..Default::default() };
                    disk.lines.push(line(IDENTITY, "Modelo", &disk.name, ""));
                    for (drive, place) in &mut self.drives {
                        if letters.contains(&drive.letter) {
                            *place = Some((disk.number, 0));
                        }
                    }
                    self.disks.push(disk);
                }
            }
        }
        for disk in &mut self.disks {
            disk.letters = self.drives.iter().filter(|(_, place)| place.is_some_and(|(number, _)| number == disk.number)).map(|(drive, _)| drive.letter).collect();
        }
        if nt {
            let wires: Vec<(u8, [u8; 4])> = self.disks.iter().filter_map(|disk| Some((disk.number, disk.place?))).collect();
            let letters: Vec<(char, u8)> = self.drives.iter().filter_map(|(drive, place)| Some((drive.letter, (*place)?.0))).collect();
            let noted = noted(&wires, &letters);
            for disk in self.disks.iter_mut().filter(|_| noted.since.is_some()) {
                disk.lines.extend(noted.lines(disk.number));
            }
        }
        if self.optical.is_none() {
            let places: Vec<(char, u8)> = self.drives.iter().filter(|(drive, _)| nt && drive.kind == "CD-ROM").filter_map(|(drive, _)| Some((drive.letter, optical::place(drive.letter)?))).collect();
            self.optical = Some(optical::all(&places));
        }
    }

    pub fn rows(&mut self) -> Vec<Row> {
        let now = unsafe { GetTickCount() };
        if self.read_at.is_none_or(|at| now.wrapping_sub(at) >= EVERY_MS) {
            self.gather();
            self.read_at = Some(now);
        }
        let mut rows = Vec::new();
        for disk in &self.disks {
            let load = read_load(disk.number);
            let before = self.loads.iter().position(|(number, _)| *number == disk.number);
            let mut lines = load.map_or(Vec::new(), |load| load_lines(before.map(|i| &self.loads[i].1), &load));
            if let Some(load) = load {
                match before {
                    Some(i) => self.loads[i].1 = load,
                    None => self.loads.push((disk.number, load)),
                }
            }
            lines.extend(disk.lines.iter().cloned());
            disk_rows(&mut rows, disk, &lines, &self.drives);
        }
        let readers = self.optical.as_deref().unwrap_or_default();
        for one in readers {
            let letters: Vec<String> = one.letters.iter().map(|letter| format!("{letter}:")).collect();
            let top = format!("optical{}", one.number);
            rows.push(node(&top, None, if letters.is_empty() { one.name.clone() } else { format!("{} — {}", one.name, letters.join(" ")) }));
            for subject in SUBJECTS.into_iter().filter(|subject| one.lines.iter().any(|line| line.0 == *subject)) {
                let key = format!("{top}|{subject}");
                rows.push(node(&key, Some(&top), tr(subject)));
                one.lines.iter().filter(|line| line.0 == subject).for_each(|line| rows.push(item(&key, line)));
            }
        }
        // As que não se sabe em que disco estão, e as que não estão em nenhum.
        let loose: Vec<&Drive> = self.drives.iter().filter(|(drive, _)| !readers.iter().any(|one| one.letters.contains(&drive.letter))).filter(|(_, place)| !place.is_some_and(|(number, _)| self.disks.iter().any(|disk| disk.number == number))).map(|(drive, _)| drive).collect();
        if !loose.is_empty() {
            rows.push(node("drives", None, tr("Unidades")));
        }
        for drive in loose {
            let key = format!("drives|{}", drive.letter);
            rows.push(node(&key, Some("drives"), fill("Unidade {0}", &[&format!("{}:", drive.letter)])));
            volume_lines(drive).iter().for_each(|line| rows.push(item(&key, line)));
        }
        if self.disks.is_empty() {
            rows.insert(0, item_text("none", None, [tr("Este Windows não informa isto."), String::new(), String::new()]));
        }
        rows
    }
}

/// As linhas de um disco: ele, os assuntos e, nas partições, cada uma.
fn disk_rows(rows: &mut Vec<Row>, disk: &Disk, lines: &[Line], drives: &[(Drive, Option<(u8, u64)>)]) {
    let letters: Vec<String> = disk.letters.iter().map(|letter| format!("{letter}:")).collect();
    let place = if disk.number < 0x80 { fill("disco {0}", &[&disk.number.to_string()]) } else { String::new() };
    let about: Vec<String> = [place, letters.join(" ")].into_iter().filter(|part| !part.is_empty()).collect();
    let top = format!("disk{}", disk.number);
    rows.push(node(&top, None, format!("{} — {}", disk.name, about.join(", "))));
    let mine: Vec<(&Drive, u64)> = drives.iter().filter_map(|(drive, place)| place.filter(|(number, _)| *number == disk.number).map(|(_, start)| (drive, start))).collect();
    for subject in SUBJECTS {
        let own: Vec<&Line> = lines.iter().filter(|line| line.0 == subject).collect();
        let key = format!("{top}|{subject}");
        if !own.is_empty() || subject == PARTITIONS && !(mine.is_empty() && disk.partitions.is_empty()) {
            rows.push(node(&key, Some(&top), tr(subject)));
        }
        own.iter().for_each(|line| rows.push(item(&key, line)));
        if subject != PARTITIONS {
            continue;
        }
        let inside = |p: &Partition, start: u64| start >= p.start && start < p.start + p.length;
        for p in &disk.partitions {
            let drive = mine.iter().find(|(_, start)| inside(p, *start)).map(|(drive, _)| *drive);
            let mut name = fill("Partição {0}", &[&p.number.to_string()]);
            if let Some(drive) = drive {
                name += &format!(" ({}:)", drive.letter);
            }
            let key = format!("{key}|{}", p.number);
            rows.push(node(&key, Some(&format!("{top}|{subject}")), name));
            let notes = format!("0x{:02X}{}", p.kind, if p.boot { format!(" · {}", tr("ativa (é dela que o BIOS parte)")) } else { String::new() });
            let straight = tr(if p.start % 4096 == 0 { "alinhada" } else { "desalinhada: cada gravação custa mais ao disco" });
            // Só faz diferença nos discos de 4096 bytes por dentro.
            let straight = if lines.iter().any(|l| l.1 == tr("Setor físico") && l.2 != exact(512)) { straight } else { String::new() };
            for line in [line(subject, "Tipo", partition_kind(p.kind), notes), line(subject, "Tamanho", size(p.length), exact(p.length)), line(subject, "Começo", size(p.start), straight)] {
                rows.push(item(&key, &line));
            }
            drive.map(volume_lines).unwrap_or_default().iter().for_each(|line| rows.push(item(&key, line)));
        }
        // Sem a lista das partições (95, 98 e Me), só as unidades.
        for (drive, _) in mine.iter().filter(|(_, start)| !disk.partitions.iter().any(|p| inside(p, *start))) {
            let key = format!("{key}|{}", drive.letter);
            rows.push(node(&key, Some(&format!("{top}|{subject}")), fill("Unidade {0}", &[&format!("{}:", drive.letter)])));
            volume_lines(drive).iter().for_each(|line| rows.push(item(&key, line)));
        }
    }
}

pub fn item(parent: &str, line: &Line) -> Row {
    item_text(&format!("{parent}|{}", line.1), Some(parent), [line.1.clone(), line.2.clone(), line.3.clone()])
}

fn item_text(key: &str, parent: Option<&str>, cells: [String; 3]) -> Row {
    Row { key: key.to_string(), parent: parent.map(str::to_string), cells: cells.into_iter().map(|text| Cell { text, number: None }).collect(), ..Row::default() }
}

pub fn node(key: &str, parent: Option<&str>, name: String) -> Row {
    Row { node: Node::Fixed, ..item_text(key, parent, [name, String::new(), String::new()]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_o_volume_aceita() {
        assert_eq!(accepted(0x30).remove(0).1, [tr("compressão"), tr("cotas")].join(", "));
        assert_eq!((accepted(0x8006).len(), accepted(0x80000)[1].0, accepted(0).len()), (2, "Somente leitura", 1));
        let mut d = [0u8; 96];
        (d[49], d[59]) = (4, 1);
        assert_eq!((table(&d), table(&[0; 96]), table(&d[..60])), (Some((1 << 24, 1024)), None, None));
    }

    fn value<'a>(lines: &'a [Line], name: &str) -> &'a str {
        lines.iter().find(|l| l.1 == name).map_or("", |l| &l.2)
    }

    #[test]
    fn identificacao_de_um_ide() {
        let mut page = vec![0u8; 512];
        let words = [(0, 0x0040u16), (1, 16383), (3, 16), (6, 63), (21, 4096), (60, 0x5E80), (61, 0x0950), (80, 0x007E), (82, 0x346B), (85, 0x3469), (88, 0x203F), (128, 9)];
        for (index, word) in words {
            page[index * 2..index * 2 + 2].copy_from_slice(&word.to_le_bytes());
        }
        page[54..62].copy_from_slice(b"TS8004A0");
        let lines = identity(&page);
        assert_eq!(sectors(&page), 0x0950_5E80);
        assert_eq!([value(&lines, "Modo de transferência"), value(&lines, "Norma"), value(&lines, "Memória cache")], ["UDMA 5", "ATA/ATAPI-6", &size(2 << 20)]);
        assert_eq!([value(&lines, "Cache de gravação"), value(&lines, "Senha do disco"), value(&lines, "Cilindros, cabeças e setores")], ["Ligado", "Sem senha", &format!("{} × 16 × 63", thousands(16383))]);
        assert_eq!(value(&lines, "Setor lógico"), "512 bytes");
    }

    #[test]
    fn saude_e_atributos() {
        let (mut data, mut limits) = (vec![0u8; 512], vec![0u8; 512]);
        data[2..14].copy_from_slice(&[5, 1, 0, 100, 100, 3, 0, 0, 0, 0, 0, 0]);
        data[14..26].copy_from_slice(&[194, 0, 0, 60, 50, 38, 0, 20, 0, 55, 0, 0]);
        limits[2..4].copy_from_slice(&[5, 36]);
        let lines = smart(&data, &limits, false);
        assert_eq!([value(&lines, "Estado"), value(&lines, "Temperatura"), value(&lines, "005 Setores realocados")], ["Atenção", "38 °C", "3"]);
        data[5] = 36;
        assert_eq!(value(&smart(&data, &limits, false), "Estado"), "Falha prevista");
        assert_eq!(value(&smart(&[], &[], false), "Estado"), "Sem alertas");
    }

    #[test]
    fn sem_dma() {
        let mut page = vec![0u8; 512];
        for (index, word) in [(49, 0x0300u16), (51, 0x0200), (63, 0x0007), (64, 0x0003), (88, 0x003F)] {
            page[index * 2..index * 2 + 2].copy_from_slice(&word.to_le_bytes());
        }
        assert_eq!(modes(&page), ("PIO 4".to_string(), "UDMA 5".to_string()));
        let lines = identity(&page);
        assert_eq!([value(&lines, "Modo de transferência"), value(&lines, "Modo mais rápido do disco")], ["PIO 4", "UDMA 5"]);
        page[127] = 4;
        assert_eq!(modes(&page).0, "DMA 2");
        assert_eq!(modes(&[0; 512]), ("PIO 0".to_string(), "PIO 0".to_string()));
        // O que o driver do XP guarda: PIO 4 com UDMA 5, só PIO, nada.
        assert_eq!([0x10010, 0x10, 0].map(timing), [Some("UDMA 5".to_string()), Some("PIO 4".to_string()), None]);
        assert_eq!(channel_of("IDE\\DiskX_1.0\\5&1a2b&0&0.1.0"), Some(("5&1a2b&0", 1)));
        assert!(channel_of("SCSI\\DiskX\\5&1a2b&0&0.1.0").is_none() && channel_of("IDE\\x").is_none());
    }

    #[test]
    fn tamanho_escondido() {
        let mut d = [0u8; 40];
        d[38] = 0x50;
        (d[34], d[35], d[36], d[26]) = (0xFF, 0xFF, 0xFF, 1);
        assert_eq!(concealed(&d, true, 0x0200_0000 - 2048), Some(1 << 20));
        assert_eq!(concealed(&d, false, 0x0100_0000), Some(0));
        assert!(concealed(&d, true, 0x0300_0000).is_none() && concealed(&d, true, 10).is_none());
        d[38] = 0x51;
        assert!(concealed(&d, true, 0x0200_0000).is_none());
    }

    #[test]
    fn unidades_do_fat32() {
        let mut d = [0u8; 44];
        for (at, value) in [(4usize, 32u32), (8, 512), (12, 1000), (16, 1_200_000)] {
            d[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(allocation(&d), Some((16384, 1000, 1_200_000)));
        assert!(allocation(&[0; 44]).is_none() && allocation(&[0xFF; 44]).is_none());
    }

    #[test]
    fn numero_de_serie_em_letras() {
        assert_eq!([readable("4142434431323334"), readable("0123456789AB"), readable("ABC")], ["ABCD1234", "0123456789AB", "ABC"]);
    }

    #[test]
    fn de_quem_e_o_erro() {
        let wires = [(0, [0, 0, 0, 0]), (1, [1, 0, 0, 0]), (2, [1, 0, 1, 0])];
        let who = |text: &str| culprit(&[text.to_string()], &wires, &[('C', 2)]);
        assert_eq!([who("\\Device\\Harddisk3\\D"), who("\\Device\\Ide\\IdePort0"), who("\\Device\\Ide\\IdePort1"), who("\\Device\\Ide\\IdeDeviceP1T1L0-e"), who("C:"), who("")], [Some(3), Some(0), None, Some(2), Some(2), None]);
        assert_eq!((complaint(b"Disk", 7), complaint(b"disk", 8)), (Some("Setor ilegível"), None));
        let noted = Noted { since: Some(1), list: vec![(0, "Setor ilegível", 3, 5), (1, "Falha prevista", 1, 5)] };
        assert_eq!((value(&noted.lines(0), "Erros anotados pelo Windows"), noted.lines(1).len(), noted.lines(2).len()), ("3", 2, 1));
    }

    #[test]
    fn nota_e_vida() {
        let mut data = vec![0u8; 512];
        data[2..14].copy_from_slice(&[202, 0, 0, 93, 93, 7, 0, 0, 0, 0, 0, 0]);
        data[14..26].copy_from_slice(&[9, 0, 0, 90, 90, 0, 0, 0, 1, 0, 0, 0]);
        let lines = smart(&data, &[], true);
        assert_eq!([value(&lines, "Vida restante"), value(&lines, "Tempo ligado"), value(&lines, "Nota de saúde")], ["93 %", "—", "93 %"]);
        // O mesmo número, num disco de pratos, é outra coisa.
        assert_eq!(value(&smart(&data, &[], false), "Vida restante"), "");
        (data[26], data[29], data[30], data[31]) = (197, 100, 100, 4);
        assert_eq!(value(&smart(&data, &[], false), "Nota de saúde"), "50 %");
        data[363] = 0xF3;
        data[511] = 0u8.wrapping_sub(data.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)));
        assert_eq!(running(&data).map(|line| line.3), Some(fill("falta {0}", &["30 %"])));
    }

    #[test]
    fn discos_desta_maquina() {
        for row in Disks::default().rows() {
            std::println!("{} = {} | {}", row.key, row.cells[1].text, row.cells[2].text);
        }
    }

    #[test]
    fn particoes_e_unidades_no_disco() {
        let mut d = vec![0u8; 8 + 32 * 2];
        d[0] = 2;
        d[4] = 0xAB;
        for (i, kind) in [(0usize, 7u8), (1, 0x0F)] {
            let p = 8 + i * 32;
            d[p + 1] = 0x7E;
            d[p + 11] = 1;
            d[p + 20] = 1 - i as u8;
            d[p + 24] = kind;
        }
        let (signature, partitions) = layout(&d);
        assert_eq!((signature, partitions.len()), (0xAB, 1));
        assert_eq!(partitions[0], Partition { number: 1, start: 32256, length: 1 << 24, kind: 7, boot: false });
        let disk = Disk { name: "X".to_string(), partitions, letters: vec!['C'], ..Default::default() };
        let drive = |letter| Drive { letter, kind: "Disco local", label: String::new(), system: "NTFS".to_string(), space: None };
        let mut rows = Vec::new();
        disk_rows(&mut rows, &disk, &[], &[(drive('C'), Some((0, 32256))), (drive('D'), Some((1, 32256)))]);
        assert_eq!(rows.iter().filter(|r| r.node == Node::Fixed).map(|r| r.cells[0].text.as_str()).collect::<Vec<_>>(), ["X — disco 0, C:", PARTITIONS, "Partição 1 (C:)"]);
        assert!(layout(&[]).1.is_empty());
        // Cada linha se distingue das outras, e toda linha de cima existe.
        for row in &rows {
            assert_eq!(rows.iter().filter(|other| other.key == row.key).count(), 1, "{}", row.key);
            assert!(row.parent.as_ref().is_none_or(|parent| rows.iter().any(|other| other.key == *parent)));
        }
    }

    #[test]
    fn carga_entre_duas_leituras() {
        let before = Load { tick: 1000, ..Default::default() };
        let now = Load { read: 2 << 20, idle: 7_500_000, at: 10_000_000, queue: 2, tick: 2000, time: [2_500_000, 0], count: [32, 0], ..Default::default() };
        let mut old = [0u8; 48];
        old[40] = 3;
        assert!(counters(&old).is_some_and(|load| load.queue == 3 && load.at == 0) && counters(&[0; 20]).is_none());
        let lines = load_lines(Some(&before), &now);
        assert_eq!([value(&lines, "Carga"), value(&lines, "Leitura"), value(&lines, "Pedidos na fila")], [&percent(250), &rate(2 << 20, false), "2"]);
        assert_eq!([value(&lines, "Leituras por segundo"), value(&lines, "Tempo por leitura"), value(&lines, "Tempo por gravação")], ["32", &format!("{} ms", tenths(78)), "—"]);
    }

    #[test]
    fn erros_e_calor() {
        let mut page = vec![0u8; 512];
        (page[1], page[62], page[63], page[66], page[90], page[452]) = (1, 0, 0x40, 2, 9, 3);
        page[511] = 0u8.wrapping_sub(page.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)));
        let list = errors(&page);
        assert_eq!((list.len(), value(&list, "Erros anotados"), list[1].2.as_str()), (2, "3", "Setor ilegível"));
        assert!(errors(&[1; 100]).is_empty() && test_times(&page).is_empty());
        let mut page = vec![0u8; 512];
        page[0] = 3;
        page[200..205].copy_from_slice(&[36, 21, 44, 0xFD, 58]);
        let list = heat(&page);
        assert_eq!([value(&list, "Máxima desta vez"), value(&list, "Temperatura mais baixa")], ["44 °C", "-3 °C"]);
    }
}
