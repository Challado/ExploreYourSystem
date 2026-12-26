//! O que o fabricante declara na tabela SMBIOS além do básico: o tipo da placa, os estados do
//! gabinete, as sondas, as partes do BIOS, a correção de erros dos caches e o mapa da memória.
//! Só interpreta, com teste; o que vem vazio não vira linha.

use super::smbios::{self, Item};
use super::{Line, decimal, exact, line, yes_no};
use crate::perf::thousands;

/// O estado que o BIOS anotou de uma sonda ou de uma parte do gabinete.
fn probe_state(code: u8) -> &'static str {
    match code {
        3 => "Normal",
        4 => "Aviso",
        5 => "Crítico",
        6 => "Sem recuperação",
        _ => "",
    }
}

/// O tipo da placa e o que ela aceita.
pub fn board(items: &[Item]) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(board) = items.iter().find(|item| item.kind == 2) {
        let kind = board.byte(0x0D).map_or("", smbios::board);
        if !kind.is_empty() {
            out.push(line("Tipo da placa", kind, ""));
        }
    }
    out
}

/// O gabinete: a tranca, os estados ao ligar, a altura e os cabos de força.
pub fn chassis(items: &[Item]) -> Vec<Line> {
    let mut out = Vec::new();
    let Some(chassis) = items.iter().find(|item| item.kind == 3) else { return out };
    if chassis.byte(5).is_some_and(|kind| kind & 0x80 != 0) {
        out.push(line("Tranca do gabinete", "Sim", "ele tem lugar para uma"));
    }
    for (label, at) in [("Gabinete ao ligar", 9), ("Fonte ao ligar", 0x0A)] {
        let state = chassis.byte(at).map_or("", probe_state);
        if !state.is_empty() {
            out.push(line(label, state, "segundo o BIOS"));
        }
    }
    let lock = chassis.byte(0x0C).map_or("", smbios::security);
    if !lock.is_empty() {
        out.push(line("Proteção das portas do gabinete", lock, "contra ligar teclado e outros aparelhos por fora"));
    }
    if let Some(height) = chassis.byte(0x11).filter(|height| *height > 0) {
        out.push(line("Altura do gabinete", format!("{height} U"), "em unidades de bastidor (rack), de 4,45 cm"));
    }
    if let Some(cords) = chassis.byte(0x12).filter(|cords| *cords > 1) {
        out.push(line("Cabos de força", cords, ""));
    }
    // O código vem depois da lista de peças, que tem o tamanho que o próprio item diz.
    if let (Some(count), Some(size)) = (chassis.byte(0x13), chassis.byte(0x14)) {
        let code = chassis.text(0x15 + count as usize * size as usize);
        if !code.is_empty() {
            out.push(line("Código do gabinete (SKU)", code, ""));
        }
    }
    out
}

/// As sondas que o BIOS declara (tipos 26 a 29). São números de fábrica: nunca o valor de agora.
pub fn probes(items: &[Item]) -> Vec<Line> {
    let mut found: Vec<(String, String, String)> = Vec::new();
    for item in items {
        // O campo do nome, o do valor de fábrica e quanto vale cada unidade dele.
        let (name, nominal, unit, scale) = match item.kind {
            26 => (4, 0x14, "V", 1000.0),
            27 => (0x0E, 0x0C, "rpm", 1.0),
            28 => (4, 0x14, "°C", 10.0),
            29 => (4, 0x14, "A", 1000.0),
            _ => continue,
        };
        // 0x8000 é "não sei", em todos eles.
        let read = |at: usize| item.word(at).filter(|raw| *raw != 0x8000).map(|raw| raw as i16 as f64 / scale);
        let kind = ["Tensão declarada pelo BIOS", "Ventoinha declarada pelo BIOS", "Temperatura declarada pelo BIOS", "Corrente declarada pelo BIOS"][item.kind as usize - 26];
        let title = Some(item.text(name)).filter(|text| !text.is_empty() && text.chars().any(|c| c.is_ascii_alphanumeric()));
        let state = probe_state(item.byte(if item.kind == 27 { 6 } else { 5 }).unwrap_or(0) >> 5);
        let mut parts = Vec::new();
        if item.kind != 27
            && let (Some(most), Some(least)) = (read(6), read(8))
            && most > least
        {
            parts.push(format!("mede de {} a {} {unit}", decimal(least), decimal(most)));
        }
        if !state.is_empty() {
            parts.push(state.to_lowercase());
        }
        let value = read(nominal).filter(|value| *value > 0.0).map(|value| format!("{} {unit}", decimal(value)));
        // Só o nome, sem número nem estado, não diz nada a ninguém.
        if value.is_none() && parts.is_empty() {
            continue;
        }
        let label = title.map_or(kind.to_string(), |title| format!("{kind}: {title}"));
        found.push((label, value.unwrap_or_else(|| "não informado".to_string()), parts.join("; ")));
    }
    let names = crate::sections::tell_apart(found.iter().map(|(name, ..)| name.clone()).collect());
    names.into_iter().zip(found).map(|(name, (_, value, detail))| line(name, value, detail)).collect()
}

/// O controlador de gerência dos servidores (tipo 38).
pub fn management(items: &[Item]) -> Vec<Line> {
    let mut out = Vec::new();
    for item in items.iter().filter(|item| item.kind == 38) {
        let Some(version) = item.byte(5).filter(|version| *version != 0) else { continue };
        let way = match item.byte(4) {
            Some(1) => "KCS",
            Some(2) => "SMIC",
            Some(3) => "BT",
            Some(4) => "SSIF",
            _ => "",
        };
        let mut parts = vec!["cuida do computador de longe, mesmo desligado".to_string()];
        parts.extend((!way.is_empty()).then(|| format!("o Windows fala com ele por {way}")));
        out.push(line("Controlador de gerência (BMC)", format!("IPMI {}.{}", version >> 4, version & 0xF), parts.join("; ")));
    }
    out
}

/// Como a última partida terminou para o BIOS (tipo 32) e o registro de eventos dele (tipo 15).
pub fn boot(items: &[Item]) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(code) = items.iter().find(|item| item.kind == 32).and_then(|item| item.byte(0x0A)) {
        let state = match code {
            0 => "Sem erros",
            1 => "Nenhum disco para iniciar",
            2 => "O sistema de sempre não carregou",
            3 => "O BIOS achou uma falha no hardware",
            4 => "O sistema achou uma falha no hardware",
            5 => "Pedida pela pessoa, no teclado",
            6 => "Violação de segurança",
            7 => "Pedida por um programa",
            8 => "O vigia do computador o reiniciou",
            _ => "",
        };
        // De 9 em diante cada fabricante tem os seus números.
        let value = if state.is_empty() { format!("código {code}") } else { state.to_string() };
        out.push(line("Última partida, segundo o BIOS", value, ""));
    }
    if let Some((log, size)) = items.iter().find(|item| item.kind == 15).and_then(|item| Some((item, item.word(4)?))).filter(|(_, size)| *size > 0) {
        let status = log.byte(0x0B).unwrap_or(0);
        let detail = if status & 1 == 0 {
            "sem dados válidos"
        } else if status & 2 != 0 {
            "cheio: o BIOS não anota mais nada até ele ser limpo"
        } else {
            "o que o BIOS anota de erros, para ler na tela de configuração dele"
        };
        out.push(line("Registro de eventos do BIOS", format!("{} bytes", thousands(size as u64)), detail));
    }
    out
}

/// O programa que o fabricante guarda no BIOS para o Windows rodar a cada partida (tabela WPBT);
/// sem bytes, não há a tabela.
pub fn planted(table: &[u8]) -> Line {
    let name = "Programa do BIOS que o Windows roda (WPBT)";
    let number = |at: usize| table.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    // Depois do cabeçalho de 36 bytes: o tamanho, o endereço, a forma, o tipo e os argumentos.
    let size = number(36);
    if !table.starts_with(b"WPBT") || table.len() < 52 || size == 0 {
        return line(name, yes_no(false), "");
    }
    let length = u16::from_le_bytes([table[50], table[51]]) as usize;
    let words: Vec<u16> = table.get(52..52 + length).unwrap_or(&[]).as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).take_while(|c| *c != 0).collect();
    let words = String::from_utf16_lossy(&words).trim().to_string();
    let mut parts = vec![format!("o fabricante gravou no BIOS um programa de {} KB, que volta mesmo depois de formatar", thousands((size as u64).div_ceil(1024)))];
    parts.extend((!words.is_empty()).then(|| format!("argumentos: {words}")));
    line(name, yes_no(true), parts.join("; "))
}

/// O que o BIOS carrega dentro: o código da AMD ou da Intel e os firmwares que ele conhece.
pub fn firmware(items: &[Item]) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(version) = smbios::agesa(items) {
        out.push(line("AGESA", version, "o código da AMD dentro do BIOS"));
    }
    let mut parts: Vec<(String, String, String)> = smbios::intel_parts(items).into_iter().map(|(name, version)| (name, version, "parte do código da Intel dentro do BIOS".to_string())).collect();
    for item in items.iter().filter(|item| item.kind == 45) {
        let (name, version) = (item.text(4), item.text(5));
        if name.is_empty() || version.is_empty() {
            continue;
        }
        let lowest = item.text(0x0B);
        let about = [item.text(0x0A), item.text(9), if lowest.is_empty() { String::new() } else { format!("aceita voltar até a {lowest}") }];
        parts.push((name, version, about.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("; ")));
    }
    let names = crate::sections::tell_apart(parts.iter().map(|(name, ..)| name.clone()).collect());
    out.extend(names.into_iter().zip(parts).map(|(name, (_, version, detail))| line(format!("Firmware: {name}"), version, detail)));
    out
}

/// O que a tabela acrescenta a um cache: a correção de erros e como ele grava.
pub fn cache(items: &[Item], level: u8) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items.iter().filter(|item| item.kind == 7) {
        let about = item.word(5).unwrap_or(0);
        // Os três primeiros bits são o nível, contado do zero; o 7 diz se está ligado.
        if (about & 7) as u8 + 1 != level || about & 0x80 == 0 {
            continue;
        }
        let correction = match item.byte(0x10) {
            Some(3) => "sem correção de erros",
            Some(4) => "acusa erros (paridade)",
            Some(5) => "corrige um bit (ECC)",
            Some(6) => "corrige vários bits (ECC)",
            _ => "",
        };
        let way = match about >> 8 & 3 {
            0 => "grava direto no nível de cima",
            1 => "grava no nível de cima só ao ceder o lugar",
            _ => "",
        };
        for part in [correction, way] {
            if !part.is_empty() && !out.iter().any(|known| known == part) {
                out.push(part.to_string());
            }
        }
    }
    out
}

/// Os endereços de um pente e o erro que o BIOS anotou nele; `item` é o tipo 17 dele.
pub fn module(items: &[Item], item: &Item) -> Vec<Line> {
    let mut out = Vec::new();
    let handle = item.word(2);
    for (index, map) in items.iter().filter(|map| map.kind == 20 && map.word(0x0C) == handle).enumerate() {
        let Some((start, end)) = smbios::range(map, 0x13) else { continue };
        let detail = match map.byte(0x11) {
            Some(0) => "não intercalado",
            Some(position @ 1..=0xFE) if position > 0 => "intercalado com outro pente, para somar a velocidade dos dois",
            _ => "",
        };
        let name = if index == 0 { "Endereços".to_string() } else { format!("Endereços ({})", index + 1) };
        out.push(line(name, format!("de {} a {}", place(start), place(end + 1)), detail));
    }
    // 0xFFFE: não diz; 0xFFFF: não houve erro.
    if let Some(error) = item.word(6).filter(|handle| *handle < 0xFFFE).and_then(|handle| error_of(items, handle)) {
        out.push(line("Erro anotado pelo BIOS", error, ""));
    }
    out
}

/// Um endereço, sem sobra: "0", "16 GB".
fn place(at: u64) -> String {
    if at == 0 { "0".to_string() } else { exact(at) }
}

fn error_of(items: &[Item], handle: u16) -> Option<&'static str> {
    let item = items.iter().find(|item| matches!(item.kind, 18 | 33) && item.word(2) == Some(handle))?;
    Some(match item.byte(4)? {
        3 => "Nenhum",
        4 => "Leitura errada",
        5 => "Erro de paridade",
        6 => "Um bit errado",
        7 => "Dois bits errados",
        8 => "Vários bits errados",
        9 => "Quatro bits errados",
        0x0A => "Soma de conferência errada",
        0x0B => "Erro de CRC",
        0x0C => "Um bit errado, corrigido",
        0x0D => "Erro corrigido",
        0x0E => "Erro sem correção",
        _ => return None,
    })
}

/// O resumo dos bancos de encaixes: quantos são, os encaixes que têm e o erro anotado.
pub fn arrays(items: &[Item]) -> Vec<Line> {
    let mut out = Vec::new();
    let all: Vec<&Item> = items.iter().filter(|item| item.kind == 16 && item.byte(5) == Some(3)).collect();
    if all.len() > 1 {
        let slots: u32 = all.iter().filter_map(|item| item.word(0x0D)).map(u32::from).sum();
        out.push(line("Bancos de encaixes", all.len(), if slots > 0 { format!("com {} encaixes ao todo", thousands(slots as u64)) } else { String::new() }));
    }
    if let Some(error) = all.iter().find_map(|item| error_of(items, item.word(0x0B).filter(|handle| *handle < 0xFFFE)?)).filter(|error| *error != "Nenhum") {
        out.push(line("Erro anotado pelo BIOS", error, ""));
    }
    let ranges = items.iter().filter(|item| item.kind == 19).filter_map(|item| smbios::range(item, 0x0F)).count();
    if ranges > 1 {
        out.push(line("Faixas de endereços da memória", ranges, "a memória aparece em pedaços: os dispositivos ocupam o espaço entre eles"));
    }
    out
}

/// O que um slot aceita além de servir de encaixe.
pub fn slot(extra: &smbios::SlotExtra) -> Vec<String> {
    let mut out = Vec::new();
    if (1..=8).contains(&extra.generation) {
        out.push(format!("PCI Express {}.0", extra.generation));
    }
    let width = smbios::slot_width(extra.width);
    if !width.is_empty() {
        out.push(format!("tamanho de {width}"));
    }
    if extra.hot_plug {
        out.push("aceita trocar com o computador ligado".to_string());
    }
    if extra.surprise {
        out.push("aceita retirar sem avisar".to_string());
    }
    if extra.bifurcation {
        out.push("aceita dividir as pistas (bifurcação)".to_string());
    }
    if extra.cxl > 0 {
        out.push(format!("CXL {}.0", extra.cxl));
    }
    if extra.low {
        out.push("perfil baixo".to_string());
    }
    out
}

/// O perfil que o fabricante declarou na tabela FACP do ACPI.
pub fn profile(facp: &[u8]) -> Option<Line> {
    let name = smbios::profile(*facp.get(45).filter(|_| facp.starts_with(b"FACP"))?);
    (!name.is_empty()).then(|| line("Perfil declarado", name, "o fabricante diz ao Windows que tipo de computador é"))
}

/// Sem TPM à parte: quem o faz por dentro do processador assina com estes nomes.
pub fn inside_processor(maker: &str) -> Option<&'static str> {
    match maker.trim_matches(char::from(0)).trim() {
        "AMD" => Some("dentro do processador AMD"),
        "INTC" => Some("dentro do chipset ou do processador Intel"),
        "MSFT" => Some("de uma máquina virtual da Microsoft"),
        "" => None,
        _ => Some("num chip à parte"),
    }
}

/// O que o soquete aceita e o que o processador declara (tipo 4).
pub fn socket(item: &Item) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(most) = item.word(0x14).filter(|mhz| (100..20_000).contains(mhz)) {
        out.push(line("Frequência máxima do soquete", super::mhz(most as u32), "a maior que a placa-mãe aceita, segundo o BIOS"));
    }
    // O bit 2 são os 64 bits, o 3 mais de um núcleo, o 4 mais de uma linha em cada.
    let powers = item.word(0x26).unwrap_or(0);
    if powers & 0xFC != 0 {
        out.push(line("Controle de energia (BIOS)", yes_no(powers & 0x80 != 0), "o processador muda de frequência e de tensão"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::smbios::{parse, tests::build};
    use super::*;

    fn values(lines: &[Line]) -> Vec<(&str, &str)> {
        lines.iter().map(|l| (l.item.as_str(), l.value.as_str())).collect()
    }

    #[test]
    fn gabinete_placa_e_sondas() {
        let table = [
            build(2, &[(0x0D, &[10])], 0x0F, &[]),
            // Duas peças de três bytes antes do código.
            build(3, &[(5, &[0x83]), (9, &[3, 4]), (0x0C, &[4]), (0x11, &[2, 2, 2, 3]), (0x1B, &[1])], 0x1C, &["SKU-9"]),
            build(26, &[(4, &[1, 0x63]), (6, &[0xE0, 0x2E, 0, 0]), (0x14, &[0xB0, 0x04])], 0x16, &["CPU"]),
            build(27, &[(6, &[0x63]), (0x0C, &[0x98, 0x08, 1])], 0x0F, &["CPU_FAN"]),
            build(28, &[(4, &[1, 0x43]), (6, &[0, 0x80, 0, 0x80]), (0x14, &[0, 0x80])], 0x16, &["Vazio"]),
        ]
        .concat();
        let items = parse(&table);
        assert_eq!(values(&board(&items)), [("Tipo da placa", "Placa principal")]);
        let lines = chassis(&items);
        assert_eq!(values(&lines)[1..], [("Gabinete ao ligar", "Normal"), ("Fonte ao ligar", "Aviso"), ("Proteção das portas do gabinete", "Portas de fora trancadas"), ("Altura do gabinete", "2 U"), ("Cabos de força", "2"), ("Código do gabinete (SKU)", "SKU-9")]);
        let lines = probes(&items);
        assert_eq!(values(&lines), [("Tensão declarada pelo BIOS: CPU", "1,2 V"), ("Ventoinha declarada pelo BIOS: CPU_FAN", "2.200 rpm")]);
        assert_eq!(lines[0].detail, "mede de 0 a 12 V; normal");
        assert!(profile(b"FACP").is_none() && profile(&[&b"FACP"[..], &[0; 41], &[1]].concat()).is_some_and(|l| l.value == "Computador de mesa"));
    }

    #[test]
    fn gerencia_partida_e_programa_do_bios() {
        let table = [
            build(38, &[(4, &[1, 0x20])], 0x12, &[]),
            build(32, &[(0x0A, &[8])], 0x0B, &[]),
            build(15, &[(4, &[0, 0x10]), (0x0B, &[3])], 0x17, &[]),
        ]
        .concat();
        let items = parse(&table);
        let lines = management(&items);
        assert_eq!((values(&lines), lines[0].detail.as_str()), (vec![("Controlador de gerência (BMC)", "IPMI 2.0")], "cuida do computador de longe, mesmo desligado; o Windows fala com ele por KCS"));
        let lines = boot(&items);
        assert_eq!(values(&lines), [("Última partida, segundo o BIOS", "O vigia do computador o reiniciou"), ("Registro de eventos do BIOS", "4.096 bytes")]);
        assert!(lines[1].detail.starts_with("cheio"));
        assert!(boot(&[]).is_empty() && management(&[]).is_empty());
        let mut table = [&b"WPBT"[..], &[0; 32], &70_000u32.to_le_bytes(), &[0; 8], &[1, 1, 6, 0]].concat();
        table.extend("/s\0".encode_utf16().flat_map(u16::to_le_bytes));
        let l = planted(&table);
        assert_eq!((l.value.as_str(), l.detail.as_str()), ("Sim", "o fabricante gravou no BIOS um programa de 69 KB, que volta mesmo depois de formatar; argumentos: /s"));
        assert_eq!([planted(&[]).value, planted(&table[..40]).value], ["Não", "Não"]);
    }

    #[test]
    fn caches_pentes_e_bios() {
        let mut module17 = build(17, &[(6, &[0x50, 0])], 0x15, &[]);
        module17[2..4].copy_from_slice(&[0x40, 0]);
        let mut error = build(18, &[(4, &[6])], 0x17, &[]);
        error[2..4].copy_from_slice(&[0x50, 0]);
        let table = [
            build(7, &[(5, &[0x82, 1]), (0x10, &[5])], 0x13, &[]),
            build(7, &[(5, &[0x02, 1]), (0x10, &[6])], 0x13, &[]),
            module17,
            error,
            build(20, &[(8, &[0xFF, 0xFF, 0xFF, 0]), (0x0C, &[0x40, 0]), (0x11, &[1])], 0x13, &[]),
            build(45, &[(4, &[1, 2]), (9, &[0, 3, 4])], 0x18, &["NIC", "1.2", "Intel", "1.0"]),
        ]
        .concat();
        let items = parse(&table);
        // O segundo está desligado.
        assert_eq!(cache(&items, 3), ["corrige um bit (ECC)", "grava no nível de cima só ao ceder o lugar"]);
        assert!(cache(&items, 1).is_empty());
        let lines = module(&items, &items[2]);
        assert_eq!(values(&lines), [("Endereços", "de 0 a 16 GB"), ("Erro anotado pelo BIOS", "Um bit errado")]);
        let lines = firmware(&items);
        assert_eq!((values(&lines), lines[0].detail.as_str()), (vec![("Firmware: NIC", "1.2")], "Intel; aceita voltar até a 1.0"));
        let extra = smbios::SlotExtra { bifurcation: true, generation: 5, width: 13, ..Default::default() };
        assert_eq!(slot(&extra), ["PCI Express 5.0", "tamanho de x16", "aceita dividir as pistas (bifurcação)"]);
    }
}
