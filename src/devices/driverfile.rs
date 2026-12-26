//! O que o arquivo de um driver diz de si além do que qualquer executável diz: com que modelo
//! foi feito (pelas bibliotecas do núcleo que ele chama), se a integridade da memória o aceita
//! e, no código dele, com que etiquetas pede memória ao Windows. Nada do arquivo é executado.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};

/// O que se tira do arquivo; tudo vazio se ele não é um driver que se saiba ler.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Traits {
    /// "KMDF 1.33", "Minifiltro", "NDIS"…, na ordem de `MODELS`.
    pub models: Vec<String>,
    /// Por que a integridade da memória (HVCI) não deixa abri-lo.
    pub refused: Vec<&'static str>,
}

/// Quanto se lê de uma parte do arquivo atrás das bibliotecas e da versão do modelo.
const MOST: u32 = 4 << 20;
/// E de código, atrás das etiquetas.
const MOST_CODE: u32 = 32 << 20;

const EXECUTE: u32 = 0x2000_0000;
const WRITE: u32 = 0x8000_0000;
/// Páginas de 4 KB: sem isso não há como dar a cada parte a proteção dela.
const PAGE: u32 = 0x1000;

/// A biblioteca do núcleo e o modelo de quem a usa.
const MODELS: [(&str, &str); 21] = [
    ("wdfldr.sys", "KMDF"),
    ("fltmgr.sys", "Minifiltro"),
    ("ndis.sys", "NDIS"),
    ("storport.sys", "Storport"),
    ("scsiport.sys", "SCSIPort"),
    ("ataport.sys", "ATAPort"),
    ("portcls.sys", "PortCls"),
    ("drmk.sys", "DRMK"),
    ("ks.sys", "Kernel Streaming"),
    ("videoprt.sys", "VideoPort"),
    ("dxgkrnl.sys", "WDDM"),
    ("hidclass.sys", "HID"),
    ("hidparse.sys", "HID"),
    ("usbd.sys", "USB"),
    ("usbport.sys", "USB"),
    ("ucx01000.sys", "USB"),
    ("bthport.sys", "Bluetooth"),
    ("fwpkclnt.sys", "WFP"),
    ("tdi.sys", "TDI"),
    ("netio.sys", "WSK"),
    ("winhvr.sys", "Hyper-V"),
];

struct Section {
    start: u32,
    length: u32,
    raw: u32,
    raw_length: u32,
    traits: u32,
}

struct Image<R> {
    read: R,
    machine: u16,
    wide: bool,
    base: u64,
    align: u32,
    imports: u32,
    sections: Vec<Section>,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    u32_at(data, at) as u64 | (u32_at(data, at + 4) as u64) << 32
}

impl<R: FnMut(u64, &mut [u8]) -> bool> Image<R> {
    fn open(mut read: R) -> Option<Self> {
        let mut dos = [0u8; 64];
        if !read(0, &mut dos) || dos[..2] != *b"MZ" {
            return None;
        }
        let at = u32_at(&dos, 60) as u64;
        let mut nt = [0u8; 24 + 240];
        if !read(at, &mut nt) && !read(at, &mut nt[..24 + 224]) || nt[..4] != *b"PE\0\0" {
            return None;
        }
        let wide = match u16_at(&nt, 24) {
            0x10B => false,
            0x20B => true,
            _ => return None,
        };
        let mut table = vec![0u8; u16_at(&nt, 6).min(96) as usize * 40];
        if !read(at + 24 + u16_at(&nt, 20) as u64, &mut table) {
            return None;
        }
        let sections = table
            .chunks_exact(40)
            .map(|s| Section { start: u32_at(s, 12), length: u32_at(s, 8).max(u32_at(s, 16)), raw: u32_at(s, 20), raw_length: u32_at(s, 16), traits: u32_at(s, 36) })
            .collect();
        let folders = 24 + if wide { 112 } else { 96 };
        Some(Self {
            read,
            machine: u16_at(&nt, 4),
            wide,
            base: if wide { u64_at(&nt, 24 + 24) } else { u32_at(&nt, 24 + 28) as u64 },
            align: u32_at(&nt, 24 + 32),
            imports: if u32_at(&nt, folders - 4) > 1 { u32_at(&nt, folders + 8) } else { 0 },
            sections,
        })
    }

    /// Os bytes de uma parte, no máximo `most`.
    fn bytes(&mut self, index: usize, most: u32) -> Vec<u8> {
        let section = &self.sections[index];
        let mut data = vec![0u8; section.raw_length.min(most) as usize];
        if (self.read)(section.raw as u64, &mut data) { data } else { Vec::new() }
    }

    /// Em que parte está uma posição da memória.
    fn holder(&self, at: u32) -> Option<usize> {
        self.sections.iter().position(|s| at >= s.start && at - s.start < s.length)
    }

    /// As bibliotecas que ele chama, em minúsculas, e se chama alguma das funções dadas.
    fn imports(&mut self, wanted: &[&str]) -> (Vec<String>, bool) {
        let (mut names, mut called) = (Vec::new(), false);
        let Some(index) = Some(self.imports).filter(|at| *at != 0).and_then(|at| self.holder(at)) else { return (names, called) };
        let (start, data) = (self.sections[index].start, self.bytes(index, MOST));
        // Os nomes podem estar noutra parte que a lista deles.
        let mut other: Option<(usize, Vec<u8>)> = None;
        let mut text = |image: &mut Self, at: u32| -> String {
            let cut = |data: &[u8], at: u32| {
                let rest = data.get(at as usize..).unwrap_or(&[]);
                String::from_utf8_lossy(&rest[..rest.iter().take(128).position(|b| *b == 0).unwrap_or(0)]).into_owned()
            };
            if at >= start && at - start < data.len() as u32 {
                return cut(&data, at - start);
            }
            let Some(holder) = image.holder(at) else { return String::new() };
            if other.as_ref().is_none_or(|(known, _)| *known != holder) {
                other = Some((holder, image.bytes(holder, MOST)));
            }
            other.as_ref().map_or(String::new(), |(_, data)| cut(data, at - image.sections[holder].start))
        };
        let table = (self.imports - start) as usize;
        for one in data.get(table..).unwrap_or(&[]).chunks_exact(20).take(256) {
            let name = u32_at(one, 12);
            if name == 0 {
                break;
            }
            let library = text(self, name).to_ascii_lowercase();
            if !called && !wanted.is_empty() {
                // A lista de nomes; sem ela, a dos endereços diz o mesmo antes de o driver abrir.
                let list = Some(u32_at(one, 0)).filter(|at| *at != 0).unwrap_or(u32_at(one, 16));
                let step = if self.wide { 8 } else { 4 };
                for index in 0..4096u32 {
                    let Some(at) = list.checked_sub(start).map(|at| at as usize + index as usize * step) else { break };
                    let entry = if self.wide { u64_at(&data, at) } else { u32_at(&data, at) as u64 | ((u32_at(&data, at) as u64) >> 31) << 63 };
                    if entry == 0 {
                        break;
                    }
                    // Pelo número, e não pelo nome.
                    if entry >> 63 == 0 && wanted.contains(&text(self, entry as u32 + 2).as_str()) {
                        called = true;
                        break;
                    }
                }
            }
            names.push(library);
        }
        (names, called)
    }

    /// A versão do KMDF que o driver pede: a ficha que ele entrega ao carregador, achada pelo
    /// nome da biblioteca ("KmdfLibrary") a que ela aponta.
    fn framework(&mut self) -> Option<(u32, u32)> {
        let name: Vec<u8> = "KmdfLibrary\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let parts: Vec<(u32, Vec<u8>)> = (0..self.sections.len())
            .filter(|index| self.sections[*index].traits & EXECUTE == 0)
            .collect::<Vec<_>>()
            .into_iter()
            .map(|index| (self.sections[index].start, self.bytes(index, MOST)))
            .collect();
        let places: Vec<u64> = parts.iter().flat_map(|(start, data)| data.windows(name.len()).enumerate().step_by(2).filter(|(_, bytes)| *bytes == name).map(|(at, _)| self.base + *start as u64 + at as u64).collect::<Vec<_>>()).collect();
        // O tamanho da ficha, o ponteiro para o nome, e a versão em três números.
        let (step, size, version) = if self.wide { (8, 0x30, 16) } else { (4, 0x20, 8) };
        parts.iter().find_map(|(_, data)| {
            (0..data.len().saturating_sub(size)).step_by(step).find_map(|at| {
                let pointer = if self.wide { u64_at(data, at + 8) } else { u32_at(data, at + 4) as u64 };
                let (major, minor) = (u32_at(data, at + version), u32_at(data, at + version + 4));
                (u32_at(data, at) as usize == size && places.contains(&pointer) && major == 1 && minor < 100).then_some((major, minor))
            })
        })
    }

    fn traits(&mut self) -> Traits {
        let (libraries, stacked) = self.imports(&["IoAttachDeviceToDeviceStack", "IoAttachDeviceToDeviceStackSafe"]);
        let mut models: Vec<String> = Vec::new();
        for (library, model) in MODELS {
            if libraries.iter().any(|name| name == library) && !models.iter().any(|known| known == model) {
                models.push(model.to_string());
            }
        }
        if models.first().is_some_and(|model| model == "KMDF")
            && let Some((major, minor)) = self.framework()
        {
            models[0] = format!("KMDF {major}.{minor}");
        }
        if models.is_empty() && libraries.iter().any(|name| name == "ntoskrnl.exe") {
            models.push(if stacked { "WDM" } else { "Nativo (kernel)" }.to_string());
        }
        let mut refused = Vec::new();
        if self.sections.iter().any(|s| s.traits & (EXECUTE | WRITE) == EXECUTE | WRITE) {
            refused.push("tem uma parte que se grava e se executa");
        }
        if self.align < PAGE {
            refused.push("as partes dele não começam em páginas inteiras");
        }
        Traits { models, refused }
    }
}

fn open(path: &str) -> Option<Image<impl FnMut(u64, &mut [u8]) -> bool>> {
    let mut file = std::fs::File::open(&*crate::compat::native(path)).ok()?;
    Image::open(move |at, out: &mut [u8]| file.seek(SeekFrom::Start(at)).is_ok() && file.read_exact(out).is_ok())
}

pub fn read(path: &str) -> Traits {
    if path.is_empty() { Traits::default() } else { open(path).map_or(Traits::default(), |mut image| image.traits()) }
}

/// Quais das etiquetas o código do arquivo usa: só valem onde uma instrução as carrega.
pub fn tags(path: &str, wanted: &HashSet<u32>) -> HashSet<u32> {
    let mut out = HashSet::new();
    let Some(mut image) = open(path) else { return out };
    for index in 0..image.sections.len() {
        if image.sections[index].traits & EXECUTE != 0 {
            let code = image.bytes(index, MOST_CODE);
            mentioned(&code, image.machine, wanted, &mut out);
        }
    }
    out
}

/// A etiqueta sem o sinal que o Windows antigo punha na última letra.
pub fn bare(tag: u32) -> u32 {
    tag & 0x7FFF_FFFF
}

fn mentioned(code: &[u8], machine: u16, wanted: &HashSet<u32>, out: &mut HashSet<u32>) {
    let mut take = |tag: u32| {
        let tag = bare(tag);
        if wanted.contains(&tag) {
            out.insert(tag);
        }
    };
    if machine == 0xAA64 {
        // MOVZ com a metade de baixo e MOVK com a de cima, no mesmo registrador.
        for pair in code.windows(8).step_by(4) {
            let (low, high) = (u32_at(pair, 0), u32_at(pair, 4));
            if low & 0xFFE0_0000 == 0x5280_0000 && high & 0xFFE0_0000 == 0x72A0_0000 && low & 31 == high & 31 {
                take((low >> 5 & 0xFFFF) | (high >> 5 & 0xFFFF) << 16);
            }
        }
        return;
    }
    // As letras de uma etiqueta passam do espaço; isso descarta quase tudo sem procurar.
    for at in 1..code.len().saturating_sub(3) {
        let byte = |more: usize| code[at + more];
        if byte(0) < 0x20 || byte(1) < 0x20 || byte(2) < 0x20 {
            continue;
        }
        // MOV registrador, número; PUSH número; MOV [pilha], número.
        let loaded = matches!(code[at - 1], 0xB8..=0xBF | 0x68) || at >= 4 && code[at - 4] == 0xC7 && code[at - 3] == 0x44 && code[at - 2] == 0x24 || at >= 3 && code[at - 3] == 0xC7 && code[at - 2] & 0xC0 == 0x40;
        if loaded {
            take(u32_at(code, at));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um driver de mentira: o cabeçalho, uma parte de dados (com a lista de bibliotecas, os
    /// nomes e a ficha do KMDF) e uma de código.
    fn driver(wide: bool, libraries: &[&str], function: &str, code_traits: u32) -> Vec<u8> {
        let mut b = vec![0u8; 0x1800];
        let mut put = |at: usize, bytes: &[u8]| b[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"MZ");
        put(60, &0x80u32.to_le_bytes());
        put(0x80, b"PE\0\0");
        put(0x84, &(if wide { 0x8664u16 } else { 0x14C }).to_le_bytes());
        put(0x86, &2u16.to_le_bytes());
        let size: u16 = if wide { 240 } else { 224 };
        put(0x94, &size.to_le_bytes());
        put(0x98, &(if wide { 0x20Bu16 } else { 0x10B }).to_le_bytes());
        let base = 0x1_0000u64;
        if wide { put(0x98 + 24, &base.to_le_bytes()) } else { put(0x98 + 28, &(base as u32).to_le_bytes()) }
        put(0x98 + 32, &0x1000u32.to_le_bytes());
        let folders = 0x98 + if wide { 112 } else { 96 };
        put(folders - 4, &16u32.to_le_bytes());
        put(folders + 8, &0x1000u32.to_le_bytes());
        for (i, (start, raw, traits)) in [(0x1000u32, 0x400u32, 0x4000_0000u32), (0x2000, 0x1400, code_traits)].into_iter().enumerate() {
            let at = 0x98 + size as usize + i * 40;
            put(at + 8, &0x1000u32.to_le_bytes());
            put(at + 12, &start.to_le_bytes());
            put(at + 16, &(if i == 0 { 0x1000u32 } else { 0x400 }).to_le_bytes());
            put(at + 20, &raw.to_le_bytes());
            put(at + 36, &traits.to_le_bytes());
        }
        // Os dados começam em 0x400 no arquivo e em 0x1000 na memória.
        for (i, library) in libraries.iter().enumerate() {
            let name = 0x400 + i * 0x20;
            put(0x400 + i * 20, &0x1300u32.to_le_bytes());
            put(0x400 + i * 20 + 12, &(name as u32 + 0x1000).to_le_bytes());
            put(0x400 + name, library.as_bytes());
        }
        if wide { put(0x700, &0x1380u64.to_le_bytes()) } else { put(0x700, &0x1380u32.to_le_bytes()) }
        put(0x782, function.as_bytes());
        put(0xA00, &"KmdfLibrary\0".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        if wide {
            put(0xB00, &0x30u32.to_le_bytes());
            put(0xB08, &(base + 0x1600).to_le_bytes());
            put(0xB10, &1u32.to_le_bytes());
            put(0xB14, &33u32.to_le_bytes());
        } else {
            put(0xB00, &0x20u32.to_le_bytes());
            put(0xB04, &(base as u32 + 0x1600).to_le_bytes());
            put(0xB08, &1u32.to_le_bytes());
            put(0xB0C, &11u32.to_le_bytes());
        }
        b
    }

    fn traits(bytes: &[u8]) -> Traits {
        Image::open(|at, out: &mut [u8]| bytes.get(at as usize..at as usize + out.len()).map(|from| out.copy_from_slice(from)).is_some()).map_or(Traits::default(), |mut image| image.traits())
    }

    #[test]
    fn modelo_do_driver() {
        let names = |bytes: &[u8]| traits(bytes).models.join(", ");
        assert_eq!(names(&driver(true, &["ntoskrnl.exe", "WDFLDR.SYS", "NDIS.SYS"], "x", 0x6000_0000)), "KMDF 1.33, NDIS");
        assert_eq!(names(&driver(false, &["WDFLDR.SYS"], "x", 0x6000_0000)), "KMDF 1.11");
        for wide in [true, false] {
            assert_eq!(names(&driver(wide, &["ntoskrnl.exe", "HAL.dll"], "IoAttachDeviceToDeviceStack", 0x6000_0000)), "WDM");
            assert_eq!(names(&driver(wide, &["ntoskrnl.exe"], "IoCreateDevice", 0x6000_0000)), "Nativo (kernel)");
        }
        assert_eq!(names(&driver(true, &["usbd.sys", "hidparse.sys", "hidclass.sys"], "x", 0x6000_0000)), "HID, USB");
        assert_eq!((traits(b"MZ"), traits(&driver(true, &["x"], "x", 0)[..0x200])), (Traits::default(), Traits::default()));
    }

    #[test]
    fn integridade_da_memoria() {
        assert!(traits(&driver(true, &["ntoskrnl.exe"], "x", 0x6000_0020)).refused.is_empty());
        assert_eq!(traits(&driver(true, &["ntoskrnl.exe"], "x", 0xE200_0020)).refused, ["tem uma parte que se grava e se executa"]);
        let mut small = driver(true, &["ntoskrnl.exe"], "x", 0x6000_0020);
        small[0x98 + 32..0x98 + 36].copy_from_slice(&0x80u32.to_le_bytes());
        assert_eq!(traits(&small).refused, ["as partes dele não começam em páginas inteiras"]);
    }

    #[test]
    fn etiquetas_no_codigo() {
        let tag = |text: &[u8; 4]| u32::from_le_bytes(*text);
        let wanted: HashSet<u32> = [tag(b"Ntfx"), tag(b"Abcd"), tag(b"File"), tag(b"Junk")].into();
        let find = |code: &[u8], machine: u16| {
            let mut out = HashSet::new();
            mentioned(code, machine, &wanted, &mut out);
            let mut out: Vec<String> = out.into_iter().map(|tag| String::from_utf8_lossy(&tag.to_le_bytes()).into_owned()).collect();
            out.sort();
            out
        };
        // mov r8d; mov [rsp+20h]; um texto solto não conta.
        assert_eq!(find(b"\x90\x41\xB8Ntfx\x90\xC7\x44\x24\x20Abcd\x00Junk\x00\x00", 0x8664), ["Abcd", "Ntfx"]);
        assert_eq!(find(b"File\x90\x90", 0x14C), Vec::<String>::new(), "no começo não há instrução antes");
        assert_eq!(find(b"\x68File\x90", 0x14C), ["File"]);
        let [a, b] = [tag(b"File") & 0xFFFF, tag(b"File") >> 16];
        let arm: Vec<u8> = [0x5280_0000 | a << 5 | 2, 0x72A0_0000 | b << 5 | 2].iter().flat_map(|w: &u32| w.to_le_bytes()).collect();
        assert_eq!(find(&arm, 0xAA64), ["File"]);
        assert!(find(&[], 0x8664).is_empty() && find(&arm[..5], 0xAA64).is_empty());
    }
}
