//! Os dispositivos que o Windows conhece, por barramento: o driver, o problema (se há um) e
//! o que cada um ocupa: interrupção, DMA, portas e memória.
//!
//! O 2000 e o XP respondem pelo gerente de configuração; no NT 4, sobra o mapa que o
//! núcleo deixa no registro; o 95, 98 e Me só dizem, no registro da memória, quem está aí e
//! com que problema (o formato do que cada um ocupa lá não é documentado).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::reg::Key;
use crate::sys::{u16_at, u32_at, u64_at, windows};
use crate::win::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Memory,
    Ports,
    Dma,
    Irq,
}

/// Do começo ao fim, os dois dentro; numa interrupção ou canal de DMA, o número.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Resource {
    pub kind: Kind,
    pub from: u64,
    pub to: u64,
    pub shared: bool,
}

#[derive(Default, PartialEq, Clone)]
pub struct Device {
    /// "PCI", "ISAPNP", "USB"… e o resto da identificação: o modelo e a instância.
    pub bus: String,
    pub path: String,
    pub name: String,
    /// Só no PCI: "VEN_8086&DEV_1234", a revisão, a classe e a subclasse (0x0600 é a ponte).
    pub id: String,
    pub revision: String,
    pub class: u32,
    pub driver: String,
    /// A chave da classe dele: "Display\\0000", "{4D36E968-…}\\0001".
    pub own: String,
    /// `None` = este Windows não disse; 0 = nenhum.
    pub problem: Option<u32>,
    pub resources: Vec<Resource>,
}

/// Do Vista em diante o nome vem com a origem dele: "@machine.inf,%nome%;Nome".
fn plain(name: &str) -> &str {
    let name = name.trim();
    if name.starts_with('@') { name.rsplit(';').next().unwrap_or(name) } else { name }
}

/// Os algarismos depois de uma marca: "…&CC_0600" → "0600".
fn after<'a>(text: &'a str, mark: &str, digits: usize) -> Option<&'a str> {
    let start = text.find(mark)? + mark.len();
    text.get(start..start + digits)
}

/// O que o 95, 98 e Me têm no computador agora: a identificação, em maiúsculas, e o problema.
pub fn present() -> Vec<(String, u32)> {
    let list = "Config Manager\\Enum";
    let keys = Key::open(HKDYN, list).map(|key| key.keys()).unwrap_or_default();
    keys.iter()
        .filter_map(|name| {
            let key = Key::open(HKDYN, &format!("{list}\\{name}"))?;
            Some((key.text("HardWareKey")?.to_ascii_uppercase(), key.number("Problem").unwrap_or(0)))
        })
        .collect()
}

/// A versão e a data do driver, da chave da classe dele.
fn driver(own: &str) -> String {
    if own.is_empty() {
        return String::new();
    }
    let Some(key) = Key::open(HKLM, &format!("{}\\{own}", classes())) else { return String::new() };
    let text = |name: &str| key.text(name).unwrap_or_default().trim().to_string();
    let parts = [text("DriverVersion"), crate::network::driver_date(&text("DriverDate")), text("ProviderName")];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

/// As classes de que se fala fora daqui: o nome no 95, 98 e Me, e a do 2000 e do XP.
pub const DISPLAY: [&str; 2] = ["Display\\", "{4D36E968-"];
pub const MEDIA: [&str; 2] = ["MEDIA\\", "{4D36E96C-"];
pub const MODEM: [&str; 2] = ["Modem\\", "{4D36E96D-"];
pub const PORTS: [&str; 2] = ["Ports\\", "{4D36E978-"];
pub const INFRARED: [&str; 2] = ["Infrared\\", "{6BDD1FC5-"];

/// Onde ficam as chaves de classe.
pub fn classes() -> &'static str {
    if windows().nt { "System\\CurrentControlSet\\Control\\Class" } else { "System\\CurrentControlSet\\Services\\Class" }
}

impl Device {
    pub fn is(&self, class: [&str; 2]) -> bool {
        class.iter().any(|name| self.own.get(..name.len()).is_some_and(|start| start.eq_ignore_ascii_case(name)))
    }

    /// A chave com o que o driver guardou deste dispositivo.
    pub fn class_key(&self) -> Option<Key> {
        if self.own.is_empty() { None } else { Key::open(HKLM, &format!("{}\\{}", classes(), self.own)) }
    }

    /// A do próprio dispositivo.
    pub fn key(&self) -> Option<Key> {
        Key::open(HKLM, &format!("{}\\{}", if windows().nt { "System\\CurrentControlSet\\Enum" } else { "Enum" }, self.path))
    }
}

/// Tudo o que está no computador agora, menos o que é só um programa (raiz do NT).
pub fn all() -> Vec<Device> {
    let nt = windows().nt;
    let base = if nt { "System\\CurrentControlSet\\Enum" } else { "Enum" };
    let here = if nt { Vec::new() } else { present() };
    let mut out = Vec::new();
    let keys = |path: &str| Key::open(HKLM, path).map(|key| key.keys()).unwrap_or_default();
    for bus in keys(base) {
        for model in keys(&format!("{base}\\{bus}")) {
            if model.to_ascii_uppercase().starts_with("LEGACY_") {
                continue;
            }
            for copy in keys(&format!("{base}\\{bus}\\{model}")) {
                let path = format!("{bus}\\{model}\\{copy}");
                let Some(key) = Key::open(HKLM, &format!("{base}\\{path}")) else { continue };
                let known = here.iter().find(|(id, _)| *id == path.to_ascii_uppercase());
                // No 95 sem a lista da memória, vale o que o registro guarda.
                let there = if nt { Key::open(HKLM, &format!("{base}\\{path}\\Control")).is_some() } else { here.is_empty() || known.is_some() };
                let name = ["FriendlyName", "DeviceDesc"].into_iter().filter_map(|name| key.text(name)).map(|name| plain(&name).to_string()).find(|name| !name.is_empty()).unwrap_or_default();
                if !there || name.is_empty() {
                    continue;
                }
                // Uma lista de textos, em letras de um ou de dois bytes.
                let kinds: String = ["CompatibleIDs", "HardwareID"].iter().filter_map(|name| key.bytes(name)).flat_map(|(_, data)| data).filter(|b| *b != 0).map(char::from).collect();
                let class = after(&kinds.to_ascii_uppercase(), "CC_", 4).and_then(|digits| u32::from_str_radix(digits, 16).ok()).unwrap_or(0xFFFF);
                let (problem, resources) = if nt { asked(&path) } else { (known.map(|(_, problem)| *problem), asked(&path).1) };
                let own = key.text("Driver").unwrap_or_default();
                out.push(Device {
                    id: model.split('&').take(2).collect::<Vec<_>>().join("&"),
                    revision: after(&model.to_ascii_uppercase(), "REV_", 2).unwrap_or("00").to_string(),
                    driver: driver(&own),
                    own,
                    bus: bus.to_ascii_uppercase(),
                    path,
                    name,
                    class,
                    problem,
                    resources,
                });
            }
        }
    }
    if nt && out.iter().all(|device: &Device| device.resources.is_empty()) {
        out.extend(mapped());
    }
    out
}

/// O problema e o que ocupa, perguntados ao gerente de configuração.
fn asked(path: &str) -> (Option<u32>, Vec<Resource>) {
    let (mut node, mut status, mut problem) = (0u32, 0u32, 0u32);
    // A identificação é sempre em letras comuns: a função de um byte serve a todos.
    let id: Vec<u8> = path.bytes().chain([0]).collect();
    unsafe {
        if CM_Locate_DevNodeA(&mut node, id.as_ptr(), 0) != 0 {
            return (None, Vec::new());
        }
        let known = CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) == 0;
        // 0x400 = tem problema; sem isso o número não quer dizer nada.
        (known.then_some(if status & 0x400 != 0 { problem } else { 0 }), taken(node))
    }
}

unsafe fn taken(node: u32) -> Vec<Resource> {
    let (mut out, mut config) = (Vec::new(), 0usize);
    unsafe {
        // 2 = o que foi dado a ele.
        if CM_Get_First_Log_Conf(&mut config, node, 2) != 0 {
            return out;
        }
        let mut last = config;
        for _ in 0..64 {
            let (mut next, mut kind, mut size) = (0usize, 0u32, 0u32);
            let more = CM_Get_Next_Res_Des(&mut next, last, 0, &mut kind, 0) == 0;
            if last != config {
                CM_Free_Res_Des_Handle(last);
            }
            if !more {
                break;
            }
            if CM_Get_Res_Des_Data_Size(&mut size, next, 0) == 0 && (16..4096).contains(&size) {
                let mut data = vec![0u8; size as usize];
                if CM_Get_Res_Des_Data(next, data.as_mut_ptr(), size, 0) == 0 {
                    out.extend(described(kind, &data));
                }
            }
            last = next;
        }
        CM_Free_Log_Conf_Handle(config);
    }
    out.dedup();
    out
}

/// O cabeçalho de cada tipo: `MEM_DES`, `IO_DES`, `DMA_DES` e `IRQ_DES_32`.
fn described(kind: u32, d: &[u8]) -> Option<Resource> {
    let range = |kind| {
        let (from, to) = (u64_at(d, 8), u64_at(d, 16));
        (d.len() >= 24 && to >= from && to > 0).then_some(Resource { kind, from, to, shared: false })
    };
    let number = |kind, shared| (d.len() >= 16 && u32_at(d, 12) < 256).then(|| Resource { kind, from: u32_at(d, 12) as u64, to: u32_at(d, 12) as u64, shared });
    match kind {
        1 => range(Kind::Memory),
        2 => range(Kind::Ports),
        3 => number(Kind::Dma, false),
        4 => number(Kind::Irq, u32_at(d, 8) & 1 != 0),
        _ => None,
    }
}

/// O mapa do núcleo: um driver por chave, um dispositivo por valor.
fn mapped() -> Vec<Device> {
    let base = "Hardware\\ResourceMap";
    let keys = |path: &str| Key::open(HKLM, path).map(|key| key.keys()).unwrap_or_default();
    let mut out = Vec::new();
    for class in keys(base) {
        for driver in keys(&format!("{base}\\{class}")) {
            let Some(key) = Key::open(HKLM, &format!("{base}\\{class}\\{driver}")) else { continue };
            let mut resources: Vec<Resource> = Vec::new();
            for (name, _) in key.values().into_iter().filter(|(name, _)| name.to_ascii_lowercase().ends_with(".raw")) {
                for one in key.bytes(&name).map_or(Vec::new(), |(_, data)| listed(&data)) {
                    if !resources.contains(&one) {
                        resources.push(one);
                    }
                }
            }
            if !resources.is_empty() {
                out.push(Device { bus: String::new(), path: format!("{class}\\{driver}"), name: format!("{driver} ({class})"), resources, class: 0xFFFF, ..Default::default() });
            }
        }
    }
    out
}

/// `CM_RESOURCE_LIST`: quantos barramentos, e em cada um uma lista de 16 bytes por recurso.
fn listed(d: &[u8]) -> Vec<Resource> {
    let (mut out, mut at) = (Vec::new(), 4);
    for _ in 0..u32_at(d, 0).min(16) {
        let count = u32_at(d, at + 12).min(256);
        at += 16;
        for _ in 0..count {
            let Some(one) = d.get(at..at + 16) else { return out };
            at += 16;
            let shared = one[1] == 3;
            let (start, length) = (u64_at(one, 4), u32_at(one, 12) as u64);
            match one[0] {
                1 | 3 if length > 0 => out.push(Resource { kind: if one[0] == 1 { Kind::Ports } else { Kind::Memory }, from: start, to: start + length - 1, shared }),
                2 if u16_at(one, 6) == 0 && one[5] == 0 => out.push(Resource { kind: Kind::Irq, from: one[4] as u64, to: one[4] as u64, shared }),
                4 if u32_at(one, 4) < 8 => out.push(Resource { kind: Kind::Dma, from: one[4] as u64, to: one[4] as u64, shared }),
                // Dados do próprio driver, que vêm logo depois.
                5 => at = at.saturating_add(u32_at(one, 4) as usize),
                _ => {}
            }
        }
    }
    out
}

/// Os de um tipo, escritos como sempre se escreveram: portas e memória em hexadecimal.
pub fn written(resources: &[Resource], kind: Kind) -> Vec<String> {
    let mut list: Vec<&Resource> = resources.iter().filter(|one| one.kind == kind).collect();
    list.sort_by_key(|one| one.from);
    list.iter()
        .map(|one| match kind {
            Kind::Irq | Kind::Dma => one.from.to_string(),
            Kind::Ports => if one.from == one.to { format!("{:03X}", one.from) } else { format!("{:03X}-{:03X}", one.from, one.to) },
            Kind::Memory => format!("{:08X}-{:08X}", one.from, one.to),
        })
        .collect()
}

/// Os que têm problema, com as palavras do Gerenciador de Dispositivos ditas em poucas.
pub fn problem(code: u32) -> &'static str {
    match code {
        1 => "sem configuração",
        3 => "o driver está estragado, ou falta memória",
        10 => "não conseguiu iniciar",
        12 => "não sobrou interrupção, porta ou memória para ele",
        14 => "falta reiniciar o computador",
        16 => "o Windows não sabe tudo o que ele ocupa",
        18 | 19 => "o driver precisa ser instalado de novo",
        21 => "está sendo removido",
        22 => "desativado por alguém",
        24 | 45 => "não está mais aí",
        28 => "sem driver",
        29 => "desligado no BIOS",
        31 | 32 | 37 | 38 | 39 | 40 => "o driver não carregou",
        43 => "ele mesmo avisou que falhou",
        _ => "com problema",
    }
}

/// Cada interrupção e quem a usa, em ordem.
pub fn interrupts(devices: &[Device]) -> Vec<(u32, Vec<String>, bool)> {
    let mut out: Vec<(u32, Vec<String>, bool)> = Vec::new();
    for device in devices {
        for one in device.resources.iter().filter(|one| one.kind == Kind::Irq) {
            let number = one.from as u32;
            let at = out.iter().position(|known| known.0 == number).unwrap_or_else(|| {
                out.push((number, Vec::new(), true));
                out.len() - 1
            });
            if !out[at].1.contains(&device.name) {
                out[at].1.push(device.name.clone());
            }
            out[at].2 &= one.shared;
        }
    }
    out.sort_by_key(|known| known.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_um_dispositivo_ocupa() {
        let mut memory = vec![0u8; 32];
        memory[8..16].copy_from_slice(&0xE000_0000u64.to_le_bytes());
        memory[16..24].copy_from_slice(&0xE000_FFFFu64.to_le_bytes());
        let mut irq = vec![0u8; 20];
        (irq[8], irq[12]) = (1, 11);
        let all: Vec<Resource> = [(1, &memory), (2, &memory), (4, &irq), (3, &irq), (6, &irq)].into_iter().filter_map(|(kind, d)| described(kind, d)).collect();
        assert_eq!(all.iter().map(|one| (one.kind, one.shared)).collect::<Vec<_>>(), [(Kind::Memory, false), (Kind::Ports, false), (Kind::Irq, true), (Kind::Dma, false)]);
        assert_eq!((written(&all, Kind::Memory), written(&all, Kind::Irq)), (vec!["E0000000-E000FFFF".to_string()], vec!["11".to_string()]));
        // Uma estrutura de outro tamanho, ou sem sentido, não vale.
        assert!(described(1, &memory[..20]).is_none() && described(4, &[0xFF; 20]).is_none() && described(2, &[0; 24]).is_none());
    }

    #[test]
    fn o_mapa_do_nucleo() {
        let mut d = vec![1u8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0];
        d.extend(4u32.to_le_bytes());
        let mut put = |kind: u8, share: u8, a: u32, b: u32, c: u32| {
            d.extend([kind, share, 0, 0]);
            [a, b, c].iter().for_each(|v| d.extend(v.to_le_bytes()));
        };
        put(1, 1, 0x3F8, 0, 8);
        put(2, 3, 4, 4, 1);
        put(5, 0, 0, 0, 0);
        put(4, 1, 2, 0, 0);
        // O começo da lista: tipo do barramento, número dele, versão e quantos são.
        assert_eq!(u32_at(&d, 16), 4);
        let found = listed(&d);
        assert_eq!((written(&found, Kind::Ports), written(&found, Kind::Irq), written(&found, Kind::Dma)), (vec!["3F8-3FF".to_string()], vec!["4".to_string()], vec!["2".to_string()]));
        assert!(found[1].shared && listed(&d[..30]).is_empty() && listed(&[]).is_empty());
    }

    #[test]
    fn quem_usa_cada_interrupcao() {
        let one = |name: &str, number: u64, shared| Device { name: name.into(), resources: vec![Resource { kind: Kind::Irq, from: number, to: number, shared }], ..Default::default() };
        assert_eq!([plain(" Porta COM1 "), plain("@machine.inf,%acpi0004_desc%;ACPI Module Device")], ["Porta COM1", "ACPI Module Device"]);
        let list = interrupts(&[one("som", 11, true), one("teclado", 1, false), one("rede", 11, true), one("porta", 5, false), one("outra", 5, true)]);
        assert_eq!(list.iter().map(|(n, who, fine)| (*n, who.len(), *fine)).collect::<Vec<_>>(), [(1, 1, false), (5, 2, false), (11, 2, true)]);
    }

    #[test]
    fn dispositivos_desta_maquina() {
        for device in all() {
            std::println!("{} | {} | {:?} | {} | {:?}", device.path, device.name, device.problem, device.driver, device.resources);
        }
    }
}
