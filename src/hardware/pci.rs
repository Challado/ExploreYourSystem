//! O que o Windows sabe de cada dispositivo do barramento PCI além do nome: a conexão, como ele
//! pede atenção, o tamanho dos pacotes, o que aceita e o que o Windows reservou para ele. Tudo
//! vem das propriedades do Gerenciador de Dispositivos: nada é perguntado ao dispositivo.

use windows::Win32::Foundation::DEVPROPKEY;

use super::{Line, Pci, exact, line, pci_class, yes_no};
use crate::disks::{Resources, key};
use crate::perf::thousands;

const fn property(pid: u32) -> DEVPROPKEY {
    key(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62, pid)
}

const TYPE: DEVPROPKEY = property(1);
const PAYLOAD: DEVPROPKEY = property(6);
const PAYLOAD_MAX: DEVPROPKEY = property(7);
const REQUEST_MAX: DEVPROPKEY = property(8);
const INTERRUPTS: DEVPROPKEY = property(14);
const MESSAGES: DEVPROPKEY = property(15);
const REPORTS: DEVPROPKEY = property(17);
const SRIOV: DEVPROPKEY = property(26);
const LABEL: DEVPROPKEY = property(28);
const ACS: DEVPROPKEY = property(29);
const ATS: DEVPROPKEY = property(33);
const SERIAL: DEVPROPKEY = property(40);

/// O papel dele no barramento.
fn role(code: u32) -> &'static str {
    match code {
        0 => "PCI comum",
        1 | 7 => "PCI-X",
        2 | 3 => "Dispositivo PCI Express",
        4 => "Dentro do processador ou do chipset",
        6 => "Ponte PCI comum",
        8 => "Porta raiz do PCI Express",
        9 => "Entrada de um comutador PCI Express",
        10 => "Saída de um comutador PCI Express",
        11 | 12 => "Ponte entre PCI Express e PCI-X",
        14 => "Coletor de avisos do PCI Express",
        _ => "",
    }
}

/// Os modos de pedir atenção que ele aceita, do mais novo.
fn interrupts(flags: u32) -> String {
    [(4, "MSI-X"), (2, "MSI"), (1, "linha (INTx)")].into_iter().filter(|(bit, _)| flags & bit != 0).map(|(_, name)| name).collect::<Vec<_>>().join(", ")
}

/// Pacotes de 128 bytes, dobrando a cada código.
fn packet(code: Option<u32>) -> Option<String> {
    code.filter(|code| *code <= 5).map(|code| format!("{} bytes", thousands(128 << code)))
}

fn reserved(found: &Resources) -> Vec<Line> {
    let mut out = Vec::new();
    // As mensagens (MSI) têm números negativos: não são linhas de verdade.
    let lines: Vec<String> = found.lines.iter().filter(|number| **number < 1024).map(u32::to_string).collect();
    if !lines.is_empty() {
        out.push(line("Linha de interrupção (IRQ)", lines.join(", "), ""));
    }
    if !found.channels.is_empty() {
        out.push(line("Canal de DMA", found.channels.iter().map(u32::to_string).collect::<Vec<_>>().join(", "), ""));
    }
    if !found.ports.is_empty() {
        out.push(line("Portas de entrada e saída", found.ports.iter().map(|(start, end)| format!("{start:04X}–{end:04X}")).collect::<Vec<_>>().join(", "), "em hexadecimal"));
    }
    if !found.memory.is_empty() {
        let size = |(start, end): &(u64, u64)| end.saturating_sub(*start).saturating_add(1);
        let total = found.memory.iter().map(size).fold(0, u64::saturating_add);
        let ranges = found.memory.iter().map(|range| format!("{:X} ({})", range.0, exact(size(range)))).collect::<Vec<_>>().join(", ");
        out.push(line("Memória reservada", exact(total), format!("a partir de {ranges}")));
    }
    out
}

/// A ficha de um dispositivo.
pub(super) fn sheet(pci: &Pci) -> Vec<Line> {
    let node = pci.node;
    let number = |key: &DEVPROPKEY| node.number(key);
    // Sim ou não: o Windows guarda num byte, e o "sim" é -1.
    let flag = |key: &DEVPROPKEY| node.property(key).first().map(|byte| *byte != 0);
    let role = number(&TYPE).map_or("", role);
    let mut out = vec![line("Tipo", pci_class(pci.class), role)];
    if let [Some((now, rate)), most] = node.pci_link() {
        // O que chega a mais do que usa agora pode estar economizando, ou num slot menor.
        out.push(line("Conexão PCI Express", &now, match most {
            Some((most, _)) if most != now => format!("{rate}; aceita até {most}"),
            _ => rate,
        }));
    }
    if let Some((bus, device, function)) = node.place() {
        out.push(line("Lugar no barramento", format!("{bus}:{device}.{function}"), format!("barramento {bus}, dispositivo {device}, função {function}")));
    }
    let label = node.text(&LABEL);
    if !label.is_empty() {
        out.push(line("Nome na placa-mãe", label, ""));
    }
    out.push(line("Identificador", &pci.id, format!("revisão {:02X}", pci.revision)));
    if let Some(on) = node.powered() {
        out.push(line("Ligado agora", yes_no(on), if on { "" } else { "o Windows o desligou para economizar" }));
    }
    if let Some(flags) = number(&INTERRUPTS).filter(|flags| flags & 7 != 0) {
        let count = number(&MESSAGES).filter(|count| (2..=4096).contains(count)).map_or(String::new(), |count| format!("até {} mensagens", thousands(count as u64)));
        out.push(line("Interrupções aceitas", interrupts(flags), count));
    }
    if let Some(size) = packet(number(&PAYLOAD)) {
        let mut parts = Vec::new();
        parts.extend(packet(number(&PAYLOAD_MAX)).filter(|most| *most != size).map(|most| format!("aceita até {most}")));
        parts.extend(packet(number(&REQUEST_MAX)).map(|most| format!("pede leituras de até {most}")));
        out.push(line("Tamanho dos pacotes", size, parts.join("; ")));
    }
    if let Some(on) = flag(&REPORTS) {
        out.push(line("Avisa erros da conexão (AER)", yes_no(on), ""));
    }
    let shares = match number(&SRIOV) {
        Some(0) => "Pronta para usar",
        Some(1) => "Falta a placa-mãe isolar o dispositivo (ACS)",
        Some(2) => "Falta um driver que a use",
        Some(3) => "Falta número de barramento",
        Some(4) => "Falta espaço de endereços",
        _ => "",
    };
    if !shares.is_empty() {
        out.push(line("Divide-se entre máquinas virtuais (SR-IOV)", shares, ""));
    }
    let isolates = match number(&ACS) {
        Some(0) => "Sim",
        Some(1) => "Não precisa",
        Some(2) => "Não",
        _ => "",
    };
    if !isolates.is_empty() {
        out.push(line("Isola o que passa por ele (ACS)", isolates, ""));
    }
    if let Some(on) = flag(&ATS) {
        out.push(line("Guarda endereços já traduzidos (ATS)", yes_no(on), ""));
    }
    let serial = node.property(&SERIAL);
    if let Ok(serial) = <[u8; 8]>::try_from(serial.as_slice()).map(u64::from_le_bytes)
        && !matches!(serial, 0 | u64::MAX)
    {
        out.push(line("Número de série", format!("{serial:016X}"), ""));
    }
    out.extend(node.resources().iter().flat_map(reserved));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupcoes_pacotes_e_faixas() {
        assert_eq!([interrupts(7), interrupts(1), interrupts(0)], ["MSI-X, MSI, linha (INTx)", "linha (INTx)", ""]);
        assert_eq!([packet(Some(0)), packet(Some(5)), packet(Some(6)), packet(None)], [Some("128 bytes".into()), Some("4.096 bytes".into()), None, None]);
        let found = Resources { lines: vec![16, u32::MAX - 3], channels: vec![], ports: vec![(0x3000, 0x307F)], memory: vec![(0xE000_0000, 0xEFFF_FFFF), (0xF700_0000, 0xF700_3FFF)] };
        let lines = reserved(&found);
        assert_eq!(lines.iter().map(|l| l.value.as_str()).collect::<Vec<_>>(), ["16", "3000–307F", "262.160 KB"]);
        assert_eq!(lines[2].detail, "a partir de E0000000 (256 MB), F7000000 (16 KB)");
        assert!(reserved(&Resources::default()).is_empty());
        assert_eq!([role(8), role(5)], ["Porta raiz do PCI Express", ""]);
    }
}
