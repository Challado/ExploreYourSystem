//! O que cada dispositivo ocupa do computador — linhas de interrupção, canais de DMA e portas —
//! visto do outro lado: cada recurso e de quem ele é. A memória, que são faixas demais, fica na
//! ficha de cada dispositivo PCI.

use std::collections::BTreeMap;

use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};

use super::{Line, line};
use crate::disks::{Node, Resources};
use crate::sections::Key;

/// Os dispositivos presentes nos barramentos cujos dispositivos ocupam recursos.
fn devices() -> Vec<Node> {
    const ENUM: &str = "SYSTEM\\CurrentControlSet\\Enum";
    let subkeys = |path: &str| Key::open(HKEY_LOCAL_MACHINE, path, KEY_WOW64_64KEY).map_or(Vec::new(), |key| key.subkeys());
    let mut out = Vec::new();
    for bus in ["ACPI", "ACPI_HAL", "PCI", "PCIIDE", "ISAPNP", "ROOT", "LPTENUM"] {
        for model in subkeys(&format!("{ENUM}\\{bus}")) {
            out.extend(subkeys(&format!("{ENUM}\\{bus}\\{model}")).iter().filter_map(|copy| Node::by_id(&format!("{bus}\\{model}\\{copy}"))));
        }
    }
    out
}

/// Junta por recurso: cada linha, canal e faixa, com quem os usa.
fn shared(found: &[(String, Resources)]) -> [(&'static str, Vec<Line>); 3] {
    fn put<K: Ord>(map: &mut BTreeMap<K, Vec<String>>, key: K, name: &str) {
        let names = map.entry(key).or_default();
        if !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    }
    let (mut lines, mut channels, mut ports) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    for (name, resources) in found {
        // Acima disso são mensagens (MSI), que cada dispositivo tem só suas.
        resources.lines.iter().filter(|number| **number < 1024).for_each(|number| put(&mut lines, *number, name));
        resources.channels.iter().for_each(|number| put(&mut channels, *number, name));
        resources.ports.iter().for_each(|range| put(&mut ports, *range, name));
    }
    // Interrupções seguidas do mesmo dono valem uma linha: o ACPI fica com dezenas.
    let mut spans: Vec<(u32, u32, Vec<String>)> = Vec::new();
    for (number, names) in lines {
        match spans.last_mut() {
            Some((_, last, owner)) if *last + 1 == number && *owner == names => *last = number,
            _ => spans.push((number, number, names)),
        }
    }
    let one = |item: String, names: Vec<String>| {
        let detail = if names.len() > 1 { format!("{} dispositivos dividem", names.len()) } else { String::new() };
        line(item, names.join(", "), detail)
    };
    [
        ("Interrupções (IRQ)", spans.into_iter().map(|(first, last, names)| one(if first == last { format!("IRQ {first}") } else { format!("IRQ {first}–{last}") }, names)).collect()),
        ("Canais de DMA", channels.into_iter().map(|(number, names)| one(format!("DMA {number}"), names)).collect()),
        ("Portas de entrada e saída", ports.into_iter().map(|((start, end), names)| one(format!("{start:04X}–{end:04X}"), names)).collect()),
    ]
}

/// As linhas do assunto e as listas dele.
pub(super) fn sheet() -> (Vec<Line>, Vec<(&'static str, Vec<Line>)>) {
    let nodes = devices();
    // O código 12 do Gerenciador de Dispositivos: não sobrou recurso livre para ele.
    let left: Vec<String> = nodes.iter().filter(|node| node.problem() == Some(12)).map(|node| node.name()).collect();
    let found: Vec<(String, Resources)> = nodes.iter().filter_map(|node| Some((node.name(), node.resources()?))).filter(|(name, _)| !name.is_empty()).collect();
    let state = if left.is_empty() { line("Conflitos", "nenhum", "todo dispositivo recebeu os recursos que pediu") } else { line("Conflitos", left.len(), format!("sem recurso livre para: {}", left.join(", "))) };
    let mut out = if nodes.is_empty() { Vec::new() } else { vec![state] };
    if found.is_empty() {
        out.push(line("Recursos reservados", "não informado", if crate::compat::foreign() { "o Windows de 64 bits não os conta a um programa de 32" } else { "o Windows não respondeu por nenhum dispositivo" }));
    }
    (out, shared(&found).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cada_recurso_e_de_quem_e() {
        let of = |name: &str, lines: &[u32], ports: &[(u64, u64)]| (name.to_string(), Resources { lines: lines.to_vec(), ports: ports.to_vec(), ..Default::default() });
        let [(_, lines), (_, channels), (_, ports)] = shared(&[of("Som", &[17], &[]), of("Rede", &[17, 4, u32::MAX - 1], &[(0x3000, 0x307F)]), of("Som", &[17], &[])]);
        assert_eq!(lines, [line("IRQ 4", "Rede", ""), line("IRQ 17", "Som, Rede", "2 dispositivos dividem")]);
        assert_eq!((channels.len(), ports), (0, vec![line("3000–307F", "Rede", "")]));
        let [(_, lines), ..] = shared(&[of("ACPI", &[55, 56, 57, 59], &[]), of("Som", &[57], &[])]);
        assert_eq!(lines, [line("IRQ 55–56", "ACPI", ""), line("IRQ 57", "ACPI, Som", "2 dispositivos dividem"), line("IRQ 59", "ACPI", "")]);
        let (state, lists) = sheet();
        state.iter().chain(lists.iter().flat_map(|(_, list)| list)).for_each(|l| println!("{} = {} ({})", l.item, l.value, l.detail));
    }
}
