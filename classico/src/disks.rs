//! A página "Discos": a ficha de cada disco físico, como a do programa principal.
//!
//! O que cada Windows deixa saber: no NT, 2000 e XP, os discos se abrem pelo nome
//! (`\\.\PhysicalDrive0`) e respondem tamanho, partições, barramento e carga; no
//! 98 e no Me, os IDE respondem pelo driver do SMART; no 95, sobram os nomes do
//! registro e as unidades. Só há leituras.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::config::open;
use crate::pages::{Cell, Drive, Node, Row, drives, swapped};
use crate::reg::Key;
use crate::sensors::{WORRYING, ask_disk, device_path, open_device};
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
    } else if let Some(mode) = (0..7).rev().find(|mode| bit(page, 88, mode + 8)) {
        let speed = ["16,7", "25", "33", "44", "66", "100", "133"][mode as usize];
        add(CONNECTION, "Modo de transferência", format!("UDMA {mode}"), fill("até {0} MB/s", &[speed]));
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

fn smart_name(id: u8) -> &'static str {
    match id {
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
fn smart(data: &[u8], limits: &[u8]) -> Vec<Line> {
    let entries = |page: &[u8]| page.get(2..362).map_or(Vec::new(), |table| table.chunks_exact(12).filter(|a| a[0] != 0).map(<[u8]>::to_vec).collect::<Vec<_>>());
    let limits = entries(limits);
    let (mut out, mut below, mut worrying) = (Vec::new(), Vec::new(), Vec::new());
    for a in entries(data) {
        let limit = limits.iter().find(|l| l[0] == a[0]).map_or(0, |l| l[1]);
        let raw = (0..6).fold(0u64, |raw, byte| raw | (a[5 + byte] as u64) << (8 * byte));
        let critical = a[1] & 1 != 0;
        let name = smart_name(a[0]);
        if critical && limit > 0 && a[3] <= limit {
            below.push(tr(name));
        } else if WORRYING.contains(&name) && raw & 0xFFFF_FFFF > 0 {
            worrying.push(tr(name));
        }
        // A temperatura traz a menor e a maior já vistas nos bytes de cima.
        if a[0] == 194 && (1..=100).contains(&a[5]) {
            out.push(line(NOW, name, format!("{} °C", a[5]), ""));
        }
        let limit = if limit > 0 { limit.to_string() } else { tr("nenhum") };
        let note = if critical { format!(" · {}", tr("atributo crítico")) } else { String::new() };
        out.push((SMART, format!("{:03} {}", a[0], tr(name)), thousands(raw), fill("nota {0} (pior {1}, limite {2}){3}", &[&a[3].to_string(), &a[4].to_string(), &limit, &note])));
    }
    let (state, detail) = match (below.is_empty(), worrying.is_empty()) {
        (false, _) => ("Falha prevista", fill("no limite: {0}; faça uma cópia do que importa", &[&below.join(", ")])),
        (_, false) => ("Atenção", fill("acima de zero: {0}", &[&worrying.join(", ")])),
        _ => ("Sem alertas", tr("o que o próprio disco declara")),
    };
    out.push(line(HEALTH, "Estado", tr(state), detail));
    out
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
            (SELFTESTS, fill("Autoteste {0}: {1}", &[&(order + 1).to_string(), &tr(kind)]), tr(result), fill("com {0} h de uso", &[&thousands(u16_at(entry, 2) as u64)]))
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
    let geometry = nt.then(|| ask(device, 0x70000, &[], 24)).flatten().filter(|d| d.len() == 24);
    if let Some(page) = ask_disk(device, drive, 0xEC, 0, 1).filter(|page| u16_at(page, 0) & 0x8000 == 0 && sectors(page) > 0) {
        disk.name = swapped(&page, 27..47);
        disk.bytes = sectors(&page) * 512;
        disk.lines = identity(&page);
        if let Some(data) = ask_disk(device, drive, 0xB0, 0xD0, 1) {
            disk.lines.extend(smart(&data, &ask_disk(device, drive, 0xB0, 0xD1, 1).unwrap_or_default()));
            disk.lines.extend(test_times(&data));
            disk.lines.extend(ask_disk(device, drive, 0xB0, 0xD5, 1).map(|page| errors(&page)).unwrap_or_default());
            // O registro E0 só existe em quem responde ao SCT.
            if bit(&page, 206, 0) {
                disk.lines.extend(ask_disk(device, drive, 0xB0, 0xD5, 0xE0).map(|page| heat(&page)).unwrap_or_default());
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
        if u32_at(d, 8) == 11 {
            disk.lines.push(line(IDENTITY, "Tipo", tr("Pendrive ou cartão"), ""));
        }
    }
    // O tamanho exato só o XP diz; os cilindros deixam o fim de fora.
    if let Some(d) = nt.then(|| ask(device, 0x700A0, &[], 256)).flatten().filter(|d| d.len() >= 32) {
        disk.bytes = u64_at(&d, 24);
    }
    // Quem é, no 2000 e no XP.
    if let Some((name, version, _, kind)) = nt.then(|| descriptor(device)).flatten() {
        if disk.name.is_empty() {
            disk.name = name;
            disk.lines.extend(Some(version).filter(|t| !t.is_empty()).map(|t| line(IDENTITY, "Firmware", t, "")));
        }
        disk.lines.extend(Some(bus(kind)).filter(|name| !name.is_empty()).map(|name| line(CONNECTION, "Barramento", name, "")));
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

/// Os discos que o registro do 95, 98 e Me lista: o nome e as letras.
fn listed() -> Vec<(String, Vec<char>, bool)> {
    let mut out = Vec::new();
    for bus in ["ESDI", "SCSI", "USBSTOR"] {
        let Some(models) = Key::open(HKLM, &format!("Enum\\{bus}")) else { continue };
        for model in models.keys() {
            let Some(places) = Key::open(HKLM, &format!("Enum\\{bus}\\{model}")) else { continue };
            for place in places.keys() {
                let Some(key) = Key::open(HKLM, &format!("Enum\\{bus}\\{model}\\{place}")) else { continue };
                if key.text("Class").is_some_and(|class| class.eq_ignore_ascii_case("DiskDrive")) {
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

/// O fabricante com o modelo e o número de série, no 2000 e no XP: ficam onde a
/// resposta aponta.
pub fn descriptor(device: H) -> Option<(String, String, String, u32)> {
    let d = ask(device, 0x2D1400, &[0; 12], 1024).filter(|d| d.len() >= 36)?;
    let text = |at: usize| match u32_at(&d, at) as usize {
        start if start >= 36 && start < d.len() => from_page(&d[start..]).trim().to_string(),
        _ => String::new(),
    };
    Some((format!("{} {}", text(12), text(16)).trim().to_string(), text(20), text(24), u32_at(&d, 28)))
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
        if unsafe { GetDiskFreeSpaceA(root.as_ptr(), &mut sectors, &mut bytes, &mut open, &mut all) } != 0 && sectors > 0 {
            add("Unidade de alocação", exact(sectors as u64 * bytes as u64), tr("o menor espaço que um arquivo ocupa"));
            add("Total de unidades de alocação", thousands(all as u64), fill("livres: {0}", &[&thousands(open as u64)]));
        }
        let (mut label, mut system, mut serial, mut b, mut c) = ([0u16; 64], [0u16; 64], 0u32, 0, 0);
        if unsafe { GetVolumeInformationA(root.as_ptr(), label.as_mut_ptr(), 128, &mut serial, &mut b, &mut c, system.as_mut_ptr(), 128) } != 0 {
            add("Número de série do volume", format!("{:04X}-{:04X}", serial >> 16, serial & 0xFFFF), String::new());
        }
    }
    out
}

// --- A página -----------------------------------------------------------------------------------

impl Disks {
    /// Na próxima vez, pergunta tudo de novo.
    pub fn forget(&mut self) {
        self.read_at = None;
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
            for (name, letters, ide) in listed() {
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
        // As que não se sabe em que disco estão, e as que não estão em nenhum.
        let loose: Vec<&Drive> = self.drives.iter().filter(|(_, place)| !place.is_some_and(|(number, _)| self.disks.iter().any(|disk| disk.number == number))).map(|(drive, _)| drive).collect();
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
        let lines = smart(&data, &limits);
        assert_eq!([value(&lines, "Estado"), value(&lines, "Temperatura"), value(&lines, "005 Setores realocados")], ["Atenção", "38 °C", "3"]);
        data[5] = 36;
        assert_eq!(value(&smart(&data, &limits), "Estado"), "Falha prevista");
        assert_eq!(value(&smart(&[], &[]), "Estado"), "Sem alertas");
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
