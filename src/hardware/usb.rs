//! A árvore USB: cada hub, sob o hub em que está, e o que há em cada porta dele, com a
//! velocidade, a que o aparelho alcança e quanta energia pede. Quem responde é o driver do hub,
//! e não os aparelhos: os que estão dormindo continuam dormindo.

use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_GETIDLIST_FILTER_PRESENT, CM_GETIDLIST_FILTER_SERVICE, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CR_SUCCESS};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_Manufacturer};
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::core::{GUID, PCWSTR};

use super::{Line, line};
use crate::disks::{ADDRESS, Node, usb_link};
use crate::sections::{Key, tell_apart};
use crate::sensors::{Handle, instance_id, interfaces};

const HUB: GUID = GUID::from_u128(0xf18a0e88_c30c_11d0_8815_00a0c906bed8);
const NODE: u32 = 0x220408;
const DESCRIPTOR: u32 = 0x220410;
const CONNECTION: u32 = 0x220448;
const CONNECTOR: u32 = 0x220458;
const CONNECTION_V2: u32 = 0x22045C;

/// O que o hub diz de uma porta.
#[derive(Clone, Debug, Default, PartialEq)]
struct Port {
    number: u32,
    /// 0 = vazia, 1 = ligada; acima, o que deu errado.
    status: u32,
    speed: u8,
    /// Da resposta nova: 1 = em USB 3, 2 = aceita USB 3, 4 = em USB 3.1, 8 = aceita USB 3.1.
    fast: u32,
    hub: bool,
    /// A versão do USB que o aparelho segue, em decimal codificado: 0x0320.
    version: u16,
    class: u8,
    vendor: u16,
    product: u16,
    /// A revisão do aparelho.
    release: u16,
    /// O que ele pede, em mA; 0 = não perguntado.
    current: u32,
    /// A velocidade exata e as pistas, de 10 Gb/s para cima; vazio = este Windows não diz.
    link: String,
    /// Do conector: 1 = ao alcance da pessoa, 8 = tipo C.
    connector: u32,
}

fn word(d: &[u8], at: usize) -> u16 {
    d.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn dword(d: &[u8], at: usize) -> u32 {
    word(d, at) as u32 | (word(d, at + 2) as u32) << 16
}

/// A resposta do hub sobre uma porta (`USB_NODE_CONNECTION_INFORMATION_EX`), sem alinhamento.
fn port(d: &[u8]) -> Option<Port> {
    (d.len() >= 35).then(|| Port { number: dword(d, 0), status: dword(d, 31), speed: d[23], hub: d[24] != 0, version: word(d, 6), class: d[8], vendor: word(d, 12), product: word(d, 14), release: word(d, 16), ..Default::default() })
}

/// A energia que a configuração do aparelho pede: em passos de 2 mA, ou de 8 no USB 3.
fn current(descriptor: &[u8], fast: bool) -> u32 {
    if descriptor.len() >= 9 && descriptor[0] == 9 && descriptor[1] == 2 { descriptor[8] as u32 * if fast { 8 } else { 2 } } else { 0 }
}

fn speed(port: &Port) -> &str {
    if port.fast & 4 != 0 && !port.link.is_empty() {
        return &port.link;
    }
    match (port.fast, port.speed) {
        (fast, _) if fast & 4 != 0 => "USB 3 (10 Gb/s ou mais)",
        (fast, speed) if fast & 1 != 0 || speed == 3 => "USB 3 (5 Gb/s)",
        (_, 2) => "USB 2 (480 Mb/s)",
        (_, 1) => "USB 1 (12 Mb/s)",
        _ => "USB 1 (1,5 Mb/s)",
    }
}

fn trouble(status: u32) -> &'static str {
    match status {
        2 => "não foi reconhecido",
        3 => "falhou",
        4 => "puxou energia demais e foi cortado",
        5 => "não há energia para ele nesta porta",
        6 => "não há velocidade livre para ele nesta porta",
        7 => "há hubs demais, um atrás do outro",
        8 => "não funciona atrás deste hub antigo",
        9 => "o Windows ainda está reconhecendo",
        10 => "está reiniciando",
        _ => "",
    }
}

/// O tipo pelo número da classe; 0 e 0xEF dizem "veja cada parte".
fn class(code: u8) -> &'static str {
    match code {
        1 => "áudio",
        2 | 0x0A => "comunicação",
        3 => "teclado, mouse ou controle",
        6 => "câmera",
        7 => "impressora",
        8 => "armazenamento",
        9 => "hub",
        0x0B => "leitor de cartão com chip",
        0x0E => "vídeo",
        0xE0 => "sem fio",
        _ => "",
    }
}

/// A linha de uma porta ocupada. `name` e `more` são o que o Windows chama o aparelho e o que ele
/// diz de si.
fn port_line(port: &Port, name: &str, more: &str) -> Line {
    let title = if name.is_empty() { format!("Porta {}", port.number) } else { format!("Porta {}: {name}", port.number) };
    let mut parts = Vec::new();
    if !more.is_empty() && !name.contains(more) {
        parts.push(more.to_string());
    }
    if port.status != 1 {
        return line(title, "Com problema", [trouble(port.status).to_string()].into_iter().chain(parts).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("; "));
    }
    parts.push(class(port.class).to_string());
    if port.fast & 0xA != 0 && port.fast & 5 == 0 {
        parts.push("aceita USB 3: veja a porta e o cabo".to_string());
    } else if port.fast & 8 != 0 && port.fast & 4 == 0 {
        parts.push("aceita 10 Gb/s ou mais: veja a porta e o cabo".to_string());
    }
    if port.current > 0 {
        parts.push(format!("pede até {} mA", port.current));
    }
    parts.push(format!("VID {:04X}, PID {:04X}, revisão {:X}.{:02X}", port.vendor, port.product, port.release >> 8, port.release & 0xFF));
    if port.version > 0 {
        parts.push(format!("segue o USB {:X}.{:X}", port.version >> 8, port.version >> 4 & 0xF));
    }
    if port.connector & 8 != 0 {
        parts.push("conector tipo C".to_string());
    }
    parts.retain(|part| !part.is_empty());
    line(title, speed(port), parts.join("; "))
}

struct Hub {
    node: Node,
    name: String,
    ports: Vec<Port>,
}

/// Pergunta ao hub por cada porta. `asleep` diz se o aparelho de uma porta está dormindo.
fn ask(path: &str, awake: impl Fn(u32) -> bool) -> Option<Vec<Port>> {
    let hub = Handle::open(path, GENERIC_WRITE.0)?;
    // `USB_NODE_INFORMATION`: o tipo (0 = hub) e o descritor, com o número de portas.
    let about = hub.ask(NODE, &[0; 76], 76).filter(|d| d.len() >= 7 && dword(d, 0) == 0)?;
    let ports = (1..=about[6] as u32).filter_map(|number| {
        let mut request = number.to_le_bytes().to_vec();
        request.resize(35, 0);
        let mut found = port(&hub.ask(CONNECTION, &request, 35)?)?;
        found.fast = hub.ask(CONNECTION_V2, &[number.to_le_bytes(), 16u32.to_le_bytes(), 4u32.to_le_bytes(), [0; 4]].concat(), 16).map_or(0, |d| dword(&d, 12));
        if found.fast & 4 != 0 {
            found.link = usb_link(&hub, number).unwrap_or_default();
        }
        found.connector = hub.ask(CONNECTOR, &[number.to_le_bytes(), [0; 4], [0; 4], [0; 4], [0; 4]].concat(), 20).map_or(0, |d| dword(&d, 8));
        if found.status == 1 && awake(number) {
            // O descritor da configuração em uso; o driver o pede ao aparelho, que está acordado.
            let mut request = number.to_le_bytes().to_vec();
            request.extend([0x80, 6, 0, 2, 0, 0, 9, 0]);
            request.resize(21, 0);
            found.current = hub.ask(DESCRIPTOR, &request, 21).and_then(|d| Some(current(d.get(12..)?, found.fast & 5 != 0 || found.speed == 3))).unwrap_or(0);
        }
        Some(found)
    });
    Some(ports.collect())
}

/// Os dispositivos presentes que um driver do Windows atende.
fn served_by(service: &str) -> Vec<Node> {
    let service: Vec<u16> = service.encode_utf16().chain([0]).collect();
    let flags = CM_GETIDLIST_FILTER_SERVICE | CM_GETIDLIST_FILTER_PRESENT;
    let mut length = 0;
    let buffer = unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut length, PCWSTR(service.as_ptr()), flags) != CR_SUCCESS || length < 2 {
            return Vec::new();
        }
        let mut buffer = vec![0u16; length as usize];
        if CM_Get_Device_ID_ListW(PCWSTR(service.as_ptr()), &mut buffer, flags) != CR_SUCCESS {
            return Vec::new();
        }
        buffer
    };
    buffer.split(|c| *c == 0).filter(|id| !id.is_empty()).filter_map(|id| Node::by_id(&String::from_utf16_lossy(id))).collect()
}

/// O que o computador tem de USB4 e de Thunderbolt: o controlador, as portas dele e o que está
/// ligado nelas, cada um sob o de cima. Só os que o driver do próprio Windows atende.
pub(super) fn routers() -> Vec<(Vec<String>, Vec<Line>)> {
    let mut nodes: Vec<(Node, bool)> = served_by("Usb4HostRouter").into_iter().map(|node| (node, true)).collect();
    nodes.extend(served_by("Usb4DeviceRouter").into_iter().map(|node| (node, false)));
    nodes.sort_by_key(|(node, _)| node.id());
    let names = tell_apart(nodes.iter().map(|(node, _)| Some(node.name()).filter(|name| !name.is_empty()).unwrap_or_else(|| "USB4".to_string())).collect());
    let at = |node: Node| nodes.iter().position(|(known, _)| *known == node);
    let mut out: Vec<(Vec<String>, Vec<Line>)> = Vec::new();
    for (node, host) in &nodes {
        let mut path = Vec::new();
        let mut above = at(*node);
        while let Some(index) = above.filter(|_| path.len() < 8) {
            path.insert(0, names[index].clone());
            above = nodes[index].0.parent().and_then(at);
        }
        // Logo abaixo do controlador o Windows põe uma raiz que representa as portas dele.
        let root = !host && node.parent().and_then(at).is_some_and(|index| nodes[index].1);
        path.insert(0, "USB4 e Thunderbolt".to_string());
        let mut lines = vec![line("O que é", if *host { "Controlador" } else if root { "Portas do computador" } else { "Aparelho ligado" }, "")];
        let maker = node.text(&DEVPKEY_Device_Manufacturer);
        if !maker.is_empty() {
            lines.push(line("Fabricante", maker, ""));
        }
        if let Some(on) = node.powered() {
            lines.push(line("Energia", if on { "ligado" } else { "dormindo" }, ""));
        }
        lines.extend(node.notes().into_iter().map(|(name, value, why)| line(name, value, why)));
        out.push((path, lines));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Os aparelhos USB presentes, com o dispositivo de cada um.
fn devices() -> Vec<Node> {
    const ENUM: &str = "SYSTEM\\CurrentControlSet\\Enum\\USB";
    let Some(root) = Key::open(HKEY_LOCAL_MACHINE, ENUM, KEY_WOW64_64KEY) else { return Vec::new() };
    let mut found = Vec::new();
    for model in root.subkeys() {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, &format!("{ENUM}\\{model}"), KEY_WOW64_64KEY) else { continue };
        found.extend(key.subkeys().iter().filter_map(|copy| Node::by_id(&format!("USB\\{model}\\{copy}"))));
    }
    found
}

/// Cada hub: o caminho dele, de cima para baixo, e as linhas das portas.
pub(super) fn tree() -> Vec<(Vec<String>, Vec<Line>)> {
    let devices = devices();
    let on = |hub: Node, number: u32| devices.iter().copied().find(|node| node.number(&ADDRESS) == Some(number) && node.parent() == Some(hub));
    let mut hubs: Vec<Hub> = Vec::new();
    for path in interfaces(&HUB) {
        let Some(node) = Node::by_id(&instance_id(&path)) else { continue };
        // Um hub que está dormindo não é perguntado: para responder ele acordaria.
        let ports = if node.powered() == Some(false) { None } else { ask(&path, |number| on(node, number).is_some_and(|device| device.powered() == Some(true))) };
        hubs.push(Hub { node, name: node.name(), ports: ports.unwrap_or_default() });
    }
    hubs.sort_by_key(|hub| hub.node.id());
    let names = tell_apart(hubs.iter().map(|hub| hub.name.clone()).collect());
    let mut out: Vec<(Vec<String>, Vec<Line>)> = Vec::new();
    for hub in &hubs {
        let mut path = Vec::new();
        let mut at = Some(hub.node);
        while let Some(index) = at.and_then(|node| hubs.iter().position(|hub| hub.node == node)).filter(|_| path.len() < 8) {
            path.insert(0, names[index].clone());
            at = hubs[index].node.parent();
        }
        let busy = hub.ports.iter().filter(|port| port.status != 0).count();
        let mut lines = vec![if hub.ports.is_empty() {
            line("Portas", "não informado", if hub.node.powered() == Some(false) { "o hub está dormindo, sem nada ligado a ele" } else { "o hub não respondeu" })
        } else {
            line("Portas", hub.ports.len(), format!("{busy} em uso"))
        }];
        for port in &hub.ports {
            if port.status == 0 {
                // As de dentro do computador, vazias, não servem a ninguém.
                if port.connector & 1 != 0 {
                    lines.push(line(format!("Porta {}", port.number), "livre", if port.connector & 8 != 0 { "conector tipo C" } else { "" }));
                }
                continue;
            }
            let device = on(hub.node, port.number);
            let name = device.map(Node::name).unwrap_or_default();
            lines.push(port_line(port, &name, &device.map(|node| node.text(&DEVPKEY_Device_BusReportedDeviceDesc)).unwrap_or_default()));
        }
        out.push((path, lines));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A porta 3 com um SSD externo de 10 Gb/s ligado por um cabo de USB 2.
    #[test]
    fn uma_porta() {
        let mut d = vec![0u8; 35];
        d[0] = 3;
        d[4..22].copy_from_slice(&[18, 1, 0x20, 3, 0, 0, 0, 9, 0x81, 0x07, 0x81, 0x55, 0x10, 1, 1, 2, 3, 1]);
        (d[23], d[31]) = (2, 1);
        let mut found = port(&d).unwrap();
        assert_eq!((found.number, found.vendor, found.product, found.version, found.speed, found.status), (3, 0x0781, 0x5581, 0x0320, 2, 1));
        assert_eq!(port(&d[..20]), None);
        (found.fast, found.current) = (0xA, current(&[9, 2, 32, 0, 1, 1, 0, 0x80, 250], false));
        let l = port_line(&found, "Armazenamento USB", "Extreme");
        assert_eq!((l.item.as_str(), l.value.as_str()), ("Porta 3: Armazenamento USB", "USB 2 (480 Mb/s)"));
        assert_eq!(l.detail, "Extreme; aceita USB 3: veja a porta e o cabo; pede até 500 mA; VID 0781, PID 5581, revisão 1.10; segue o USB 3.2");
        assert_eq!((current(&[9, 2, 0, 0, 0, 0, 0, 0, 112], true), current(&[9, 4], false)), (896, 0));
        let mut quick = Port { fast: 0xF, ..Default::default() };
        assert_eq!(speed(&quick), "USB 3 (10 Gb/s ou mais)");
        quick.link = "USB 3 (20 Gb/s, 2 pistas)".to_string();
        assert_eq!(speed(&quick), "USB 3 (20 Gb/s, 2 pistas)");
        let broken = port_line(&Port { number: 1, status: 4, ..Default::default() }, "", "");
        assert_eq!((broken.item.as_str(), broken.value.as_str(), broken.detail.as_str()), ("Porta 1", "Com problema", "puxou energia demais e foi cortado"));
    }

    #[test]
    fn arvore_usb_desta_maquina() {
        for (path, lines) in routers().into_iter().chain(tree()) {
            println!("{}", path.join(" > "));
            lines.iter().for_each(|l| println!("  {} = {} ({})", l.item, l.value, l.detail));
        }
    }
}
