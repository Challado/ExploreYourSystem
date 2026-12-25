//! O que o serviço de armazenamento do Windows 8 em diante sabe: os Espaços de
//! Armazenamento, com os discos que somem do resto do Windows ao entrar num conjunto, e a
//! opinião dele sobre cada disco. Pelo WMI, que é lento: uma vez ao abrir e no F5.

use super::{Line, line, space};
use crate::perf::thousands;
use crate::sensors::bus_name;

type Rows = Vec<Vec<(String, String)>>;

/// Um conjunto e o que há nele.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pool {
    pub name: String,
    /// Cada parte: "Conjunto", um disco virtual ou um disco físico.
    pub parts: Vec<(String, Vec<Line>)>,
}

#[derive(Default)]
pub struct Storage {
    pub pools: Vec<Pool>,
    /// O que se sabe de cada disco, pelo número dele: (o assunto é saúde?, linha).
    disks: Vec<(u32, bool, Line)>,
}

/// As tabelas, como o WMI as entrega.
#[derive(Default)]
struct Tables {
    pools: Rows,
    virtuals: Rows,
    physical: Rows,
    /// Quem é de quem.
    pool_disks: Rows,
    pool_virtuals: Rows,
    counters: Rows,
}

/// `counters`: ler também as contagens, que podem acordar um disco parado.
pub fn read(counters: bool) -> Storage {
    let ask = |what: &str| crate::wmi::query("root\\Microsoft\\Windows\\Storage", what, 256).unwrap_or_default();
    let physical = ask("SELECT * FROM MSFT_PhysicalDisk");
    if physical.is_empty() {
        return Storage::default();
    }
    // O conjunto que junta os discos soltos sempre existe, e não é um conjunto de verdade.
    let pools = ask("SELECT * FROM MSFT_StoragePool WHERE IsPrimordial = FALSE");
    let deep = |what: &str| if pools.is_empty() { Vec::new() } else { ask(what) };
    let tables = Tables {
        virtuals: deep("SELECT * FROM MSFT_VirtualDisk"),
        pool_disks: deep("SELECT * FROM MSFT_StoragePoolToPhysicalDisk"),
        pool_virtuals: deep("SELECT * FROM MSFT_StoragePoolToVirtualDisk"),
        counters: if counters { ask("SELECT * FROM MSFT_StorageReliabilityCounter") } else { Vec::new() },
        pools,
        physical,
    };
    arrange(&tables)
}

impl Storage {
    /// As linhas de um disco: de saúde, ou da conexão e das estatísticas.
    pub fn of_disk(&self, number: u32, health: bool) -> impl Iterator<Item = &Line> {
        self.disks.iter().filter(move |(own, kind, _)| *own == number && *kind == health).map(|(.., l)| l)
    }
}

fn field<'a>(row: &'a [(String, String)], name: &str) -> &'a str {
    row.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value.trim())
}

fn number(row: &[(String, String)], name: &str) -> Option<u64> {
    field(row, name).parse().ok()
}

/// As referências do WMI trazem o identificador com barras e aspas a mais.
fn bare(text: &str) -> String {
    text.chars().filter(|c| !matches!(c, '\\' | '"')).collect::<String>().to_lowercase()
}

fn health(row: &[(String, String)]) -> &'static str {
    match field(row, "HealthStatus") {
        "0" => "Saudável",
        "1" => "Atenção",
        "2" => "Ruim",
        _ => "",
    }
}

/// O que o Windows diz do funcionamento; "2" é tudo bem, e não precisa ser dito.
fn working(row: &[(String, String)]) -> String {
    let words = field(row, "OperationalStatus").split(',').filter_map(|code| {
        Some(match code.trim() {
            "3" => "degradado",
            "4" => "sob pressão",
            "5" => "falha prevista",
            "6" => "com erro",
            "7" => "erro sem conserto",
            "8" => "começando",
            "9" => "parando",
            "10" => "parado",
            "11" => "em manutenção",
            "12" => "sem contato",
            "13" => "não responde",
            "15" => "adormecido",
            "53250" => "fora do ar",
            "53252" => "destacado",
            "53253" => "incompleto",
            _ => return None,
        })
    });
    words.collect::<Vec<_>>().join(", ")
}

fn media(row: &[(String, String)]) -> &'static str {
    match field(row, "MediaType") {
        "3" => "HD (pratos)",
        "4" => "SSD",
        "5" => "Memória persistente",
        _ => "",
    }
}

fn arrange(t: &Tables) -> Storage {
    let mut out = Storage::default();
    // Dentro de `links`, os de `pool` que estão em `rows`.
    let of = |pool: &[(String, String)], links: &Rows, side: &str, rows: &Rows| -> Vec<Vec<(String, String)>> {
        let id = bare(field(pool, "ObjectId"));
        let mine: Vec<String> = links.iter().filter(|link| !id.is_empty() && bare(field(link, "StoragePool")).contains(&id)).map(|link| bare(field(link, side))).collect();
        rows.iter().filter(|row| { let own = bare(field(row, "ObjectId")); !own.is_empty() && mine.iter().any(|known| known.contains(&own)) }).cloned().collect()
    };
    for pool in &t.pools {
        let mut parts = Vec::new();
        let (size, used) = (number(pool, "Size").unwrap_or(0), number(pool, "AllocatedSize").unwrap_or(0));
        let mut own = vec![line("Estado", health(pool), working(pool))];
        if size > 0 {
            own.push(line("Tamanho", space(size as f64), ""));
            own.push(line("Entregue aos discos virtuais", space(used as f64), format!("livres: {}", space(size.saturating_sub(used) as f64))));
        }
        if field(pool, "IsReadOnly") == "Sim" {
            own.push(line("Somente leitura", "Sim", ""));
        }
        own.retain(|l| !l.value.is_empty());
        parts.push(("Conjunto".to_string(), own));
        for disk in of(pool, &t.pool_virtuals, "VirtualDisk", &t.virtuals) {
            parts.push((format!("Disco virtual: {}", field(&disk, "FriendlyName")), virtual_lines(&disk)));
        }
        for disk in of(pool, &t.pool_disks, "PhysicalDisk", &t.physical) {
            let count = t.counters.iter().find(|row| !field(row, "DeviceId").is_empty() && field(row, "DeviceId") == field(&disk, "DeviceId"));
            parts.push((format!("Disco: {}", field(&disk, "FriendlyName")), physical_lines(&disk, count.map(Vec::as_slice))));
        }
        // Dois discos iguais no conjunto continuam sendo dois.
        let names = crate::sections::tell_apart(parts.iter().map(|(name, _)| name.clone()).collect());
        out.pools.push(Pool { name: field(pool, "FriendlyName").to_string(), parts: names.into_iter().zip(parts.into_iter().map(|(_, lines)| lines)).collect() });
    }
    for disk in &t.physical {
        let Some(id) = number(disk, "DeviceId").and_then(|id| u32::try_from(id).ok()) else { continue };
        if !health(disk).is_empty() {
            out.disks.push((id, true, line("Estado para o Windows", health(disk), working(disk))));
        }
        let place = field(disk, "PhysicalLocation");
        if !place.is_empty() {
            out.disks.push((id, false, line("Local físico", place, "")));
        }
        let Some(count) = t.counters.iter().find(|row| number(row, "DeviceId") == Some(id as u64)) else { continue };
        for (name, item) in [("ReadLatencyMax", "Maior espera por leitura"), ("WriteLatencyMax", "Maior espera por gravação"), ("FlushLatencyMax", "Maior espera por esvaziar o cache")] {
            if let Some(ms) = number(count, name).filter(|ms| (1..3_600_000).contains(ms)) {
                out.disks.push((id, true, line(item, format!("{} ms", thousands(ms)), "a maior que o Windows mediu neste disco")));
            }
        }
    }
    out
}

fn virtual_lines(disk: &[(String, String)]) -> Vec<Line> {
    let mut out = vec![line("Estado", health(disk), working(disk))];
    let copies = number(disk, "NumberOfDataCopies").unwrap_or(0);
    let kind = match field(disk, "ResiliencySettingName") {
        "Simple" => "Simples",
        "Mirror" => "Espelho",
        "Parity" => "Paridade",
        other => other,
    };
    let bears = match number(disk, "PhysicalDiskRedundancy") {
        Some(0) => "se um disco falhar, os dados se perdem".to_string(),
        Some(1) => "aguenta a falha de um disco".to_string(),
        Some(many) => format!("aguenta a falha de {many} discos"),
        None => String::new(),
    };
    out.push(line("Proteção", kind, bears));
    if copies > 1 {
        out.push(line("Cópias dos dados", copies, ""));
    }
    if let Some(columns) = number(disk, "NumberOfColumns").filter(|columns| *columns > 0) {
        out.push(line("Colunas", columns, "discos em que cada gravação se divide"));
    }
    if let Some(size) = number(disk, "Size").filter(|size| *size > 0) {
        let whole = match field(disk, "ProvisioningType") {
            "1" => "cresce conforme o uso",
            "2" => "reservado por inteiro",
            _ => "",
        };
        out.push(line("Tamanho", space(size as f64), whole));
    }
    if let Some(real) = number(disk, "FootprintOnPool").filter(|size| *size > 0) {
        out.push(line("Ocupa no conjunto", space(real as f64), "com as cópias"));
    }
    if let Some(cache) = number(disk, "WriteCacheSize").filter(|size| *size > 0) {
        out.push(line("Cache de gravação", space(cache as f64), ""));
    }
    out.retain(|l| !l.value.is_empty());
    out
}

fn physical_lines(disk: &[(String, String)], count: Option<&[(String, String)]>) -> Vec<Line> {
    let mut out = vec![line("Estado", health(disk), working(disk))];
    let part = match field(disk, "Usage") {
        "3" => "Reserva, à espera de uma falha",
        "4" => "Aposentado: não recebe mais dados",
        "5" => "Diário de gravação",
        "1" | "2" => "Dados",
        _ => "",
    };
    out.push(line("Papel no conjunto", part, ""));
    out.push(line("Tipo", media(disk), ""));
    out.push(line("Capacidade", number(disk, "Size").map_or(String::new(), |size| space(size as f64)), number(disk, "AllocatedSize").map_or(String::new(), |used| format!("em uso no conjunto: {}", space(used as f64)))));
    out.push(line("Número de série", field(disk, "SerialNumber"), ""));
    out.push(line("Firmware", field(disk, "FirmwareVersion"), ""));
    out.push(line("Barramento", bus_name(number(disk, "BusType").unwrap_or(0) as u32), ""));
    out.push(line("Local físico", field(disk, "PhysicalLocation"), ""));
    if let Some(count) = count {
        let text = |name: &str, unit: &str| number(count, name).map_or(String::new(), |value| format!("{} {unit}", thousands(value)));
        // Zero é de quem não informa: nenhum disco funciona a 0 °C.
        out.push(line("Temperatura", number(count, "Temperature").filter(|c| (1..=120).contains(c)).map_or(String::new(), |c| format!("{c} °C")), ""));
        out.push(line("Vida útil usada", text("Wear", "%"), ""));
        out.push(line("Tempo ligado", number(count, "PowerOnHours").filter(|h| *h > 0).map_or(String::new(), crate::sensors::hours), ""));
        out.push(line("Erros de leitura não corrigidos", text("ReadErrorsUncorrected", "").trim(), ""));
        out.push(line("Erros de gravação não corrigidos", text("WriteErrorsUncorrected", "").trim(), ""));
    }
    out.retain(|l| !l.value.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn um_conjunto_com_um_disco_a_menos() {
        // O identificador tem aspas e barras, que na referência vêm dobradas.
        let id = |name: &str| format!("{{1}}\\\\PC\\root/Microsoft/Windows/Storage/x:ObjectId=\"{name}\"");
        let link = |class: &str, name: &str| format!("{class}.ObjectId=\"{{1}}\\\\\\\\PC\\\\root/Microsoft/Windows/Storage/x:ObjectId=\\\"{name}\\\"\"");
        let tables = Tables {
            pools: vec![row(&[("ObjectId", &id("P1")), ("FriendlyName", "Arquivos"), ("Size", "8000000000000"), ("AllocatedSize", "4000000000000"), ("HealthStatus", "1"), ("OperationalStatus", "3")])],
            virtuals: vec![row(&[("ObjectId", &id("V1")), ("FriendlyName", "Fotos"), ("ResiliencySettingName", "Mirror"), ("NumberOfDataCopies", "2"), ("PhysicalDiskRedundancy", "1"), ("Size", "2199023255552"), ("ProvisioningType", "1"), ("HealthStatus", "0"), ("OperationalStatus", "2")])],
            physical: vec![
                row(&[("ObjectId", &id("D1")), ("DeviceId", "1"), ("FriendlyName", "HD 4T"), ("MediaType", "3"), ("Usage", "1"), ("HealthStatus", "2"), ("OperationalStatus", "13"), ("Size", "4000000000000")]),
                row(&[("ObjectId", &id("D2")), ("DeviceId", "2"), ("FriendlyName", "HD 4T"), ("MediaType", "3"), ("Usage", "3"), ("HealthStatus", "0"), ("OperationalStatus", "2")]),
                row(&[("ObjectId", &id("D9")), ("DeviceId", "0"), ("FriendlyName", "Solto"), ("HealthStatus", "0"), ("PhysicalLocation", "Integrated : Port 1")]),
            ],
            pool_disks: vec![row(&[("StoragePool", &link("MSFT_StoragePool", "P1")), ("PhysicalDisk", &link("MSFT_PhysicalDisk", "D1"))]), row(&[("StoragePool", &link("MSFT_StoragePool", "P1")), ("PhysicalDisk", &link("MSFT_PhysicalDisk", "D2"))])],
            pool_virtuals: vec![row(&[("StoragePool", &link("MSFT_StoragePool", "P1")), ("VirtualDisk", &link("MSFT_VirtualDisk", "V1"))])],
            counters: vec![row(&[("DeviceId", "0"), ("ReadLatencyMax", "1234"), ("WriteLatencyMax", "0")]), row(&[("DeviceId", "1"), ("Temperature", "38"), ("Wear", "0"), ("ReadErrorsUncorrected", "7")])],
        };
        let found = arrange(&tables);
        let pool = &found.pools[0];
        assert_eq!(pool.parts.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Conjunto", "Disco virtual: Fotos", "Disco: HD 4T", "Disco: HD 4T (2)"]);
        let text = |part: usize, item: &str| pool.parts[part].1.iter().find(|l| l.item == item).map(|l| format!("{}|{}", l.value, l.detail)).unwrap_or_default();
        assert_eq!([text(0, "Estado"), text(1, "Estado"), text(1, "Proteção"), text(1, "Tamanho")], ["Atenção|degradado", "Saudável|", "Espelho|aguenta a falha de um disco", "2,00 TB|cresce conforme o uso"]);
        assert_eq!([text(2, "Estado"), text(2, "Temperatura"), text(2, "Erros de leitura não corrigidos"), text(3, "Papel no conjunto"), text(3, "Temperatura")], ["Ruim|não responde", "38 °C|", "7|", "Reserva, à espera de uma falha|", ""]);
        // O solto não entra no conjunto, e a página dele ganha o que o Windows sabe.
        assert_eq!(found.of_disk(0, true).map(|l| l.value.as_str()).collect::<Vec<_>>(), ["Saudável", "1.234 ms"]);
        assert_eq!(found.of_disk(0, false).count(), 1);
        assert_eq!(arrange(&Tables::default()).pools, []);
    }
}
