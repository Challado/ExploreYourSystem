//! O SSD NVMe dentro de uma caixinha USB. O Windows só vê um disco USB, e cada fabricante do
//! chip que faz a ponte inventou o seu jeito de repassar uma pergunta ao SSD. Só se pergunta aos
//! chips conhecidos, e só o que lê: a identificação e os registros, nunca um comando que grave.

use super::*;

/// Quem fez o chip da caixinha: é o que decide a forma da pergunta.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chip {
    /// Alguns modelos servem também a discos SATA: estes respondem ao outro caminho.
    Jmicron,
    Asmedia,
    Realtek,
}

/// Os que se sabe serem pontes para NVMe: fabricante e produto do USB.
const KNOWN: [(u16, u16, Chip); 27] = [
    (0x152D, 0x0581, Chip::Jmicron),
    (0x152D, 0x0583, Chip::Jmicron),
    (0x152D, 0xA581, Chip::Jmicron),
    (0x152D, 0xB581, Chip::Jmicron),
    (0x152D, 0xA583, Chip::Jmicron),
    (0x21C4, 0x0003, Chip::Jmicron),
    (0x21C4, 0x0030, Chip::Jmicron),
    (0x21C4, 0xB06A, Chip::Jmicron),
    (0x30DE, 0x1000, Chip::Jmicron),
    (0x174C, 0x2362, Chip::Asmedia),
    (0x174C, 0x2364, Chip::Asmedia),
    (0x174C, 0x2463, Chip::Asmedia),
    (0x1058, 0x266E, Chip::Asmedia),
    (0x13FE, 0x6500, Chip::Asmedia),
    (0x14B0, 0x020B, Chip::Asmedia),
    (0x1B1C, 0x1A20, Chip::Asmedia),
    (0x1E91, 0xDE79, Chip::Asmedia),
    (0x32AC, 0x0005, Chip::Asmedia),
    (0x0BDA, 0x9210, Chip::Realtek),
    (0x0BDA, 0x9211, Chip::Realtek),
    (0x0BDA, 0x9220, Chip::Realtek),
    (0x0DD8, 0x9210, Chip::Realtek),
    (0x2EB9, 0x9211, Chip::Realtek),
    (0x1DE1, 0xE101, Chip::Realtek),
    (0x2174, 0x7010, Chip::Realtek),
    (0x21C4, 0xB083, Chip::Realtek),
    (0x04E8, 0x61FD, Chip::Asmedia),
];

/// O fabricante e o produto de um identificador do USB ("USB\\VID_152D&PID_0583\\…").
pub fn usb_ids(id: &str) -> Option<(u16, u16)> {
    let id = id.to_uppercase();
    let part = |name: &str| u16::from_str_radix(id.split(name).nth(1)?.get(..4)?, 16).ok();
    Some((part("VID_")?, part("PID_")?))
}

/// O chip por trás de um disco USB, pelo aparelho em que ele está.
pub fn chip_of(path: &str) -> Option<Chip> {
    let ids = usb_ids(&crate::disks::Node::of(path)?.parent()?.id())?;
    KNOWN.iter().find(|(vendor, product, _)| (*vendor, *product) == ids).map(|(.., chip)| *chip)
}

/// O que se pede ao SSD: a identificação (6) ou um registro (2).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Question {
    opcode: u8,
    space: u32,
    /// O primeiro parâmetro (CDW10 na norma).
    first: u32,
}

/// Acima disto as pontes travam ou devolvem a resposta anterior.
const MOST: usize = 512;
const SIGNATURE: u32 = 0x454D_564E;

/// `kind` 1 = identificação, 2 = registro, como na consulta do Windows; `sub` é a partição do
/// SSD. O tamanho é o que se pede de verdade.
fn question(kind: u32, value: u32, sub: u32, room: usize) -> Option<(Question, usize)> {
    match (kind, value) {
        (1, 0 | 1) if value == 1 || sub == 1 => Some((Question { opcode: 6, space: sub, first: value }, room)),
        (2, 1..=0xFF) => {
            let room = room.min(MOST) / 4 * 4;
            (room > 0).then(|| (Question { opcode: 2, space: u32::MAX, first: (room as u32 / 4 - 1) << 16 | value }, room))
        }
        _ => None,
    }
}

/// O comando de um passo só da ASMedia e da Realtek.
fn single(chip: Chip, ask: Question, room: usize) -> [u8; 16] {
    let first = ask.first.to_le_bytes();
    let mut cdb = [0u8; 16];
    if chip == Chip::Asmedia {
        (cdb[0], cdb[1], cdb[3], cdb[6], cdb[7]) = (0xE6, ask.opcode, first[0], first[3], first[2]);
    } else {
        let size = (room as u16).to_le_bytes();
        (cdb[0], cdb[1], cdb[2], cdb[3], cdb[4]) = (0xE4, size[0], size[1], ask.opcode, first[0]);
    }
    cdb
}

/// Um dos três passos da JMicron: o pedido (0), os dados (2) e o resultado (15).
fn step(protocol: u8, room: usize) -> [u8; 12] {
    let size = (room as u32).to_be_bytes();
    [0xA1, 0x80 | protocol, 0, size[1], size[2], size[3], 0, 0, 0, 0, 0, 0]
}

/// O pedido que vai no primeiro passo.
fn block(ask: Question) -> Vec<u8> {
    let mut out = vec![0u8; 512];
    for (at, value) in [(0, SIGNATURE), (8, ask.opcode as u32), (12, ask.space), (0x30, ask.first)] {
        out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    out
}

/// O resultado traz a mesma assinatura e, no estado, zero se deu certo.
fn accepted(reply: &[u8]) -> bool {
    reply.len() >= 24 && u32_at(reply, 0) == SIGNATURE && u32_at(reply, 20) >> 17 == 0
}

/// Uma página do SSD atrás da ponte. O que ela não entrega de uma vez vem em zeros.
pub fn page(handle: &Handle, chip: Chip, kind: u32, value: u32, sub: u32, room: usize) -> Option<Vec<u8>> {
    let (ask, real) = question(kind, value, sub, room)?;
    let mut data = if chip == Chip::Jmicron {
        let done = |(status, ..): &(u8, Vec<u8>, Vec<u8>)| *status == 0;
        scsi_exchange(handle, &step(0, 512), &block(ask), 0).filter(done)?;
        let (.., data) = scsi_exchange(handle, &step(2, real), &[], real).filter(done)?;
        let (.., result) = scsi_exchange(handle, &step(15, 512), &[], 512).filter(done)?;
        accepted(&result).then_some(data)?
    } else {
        scsi_exchange(handle, &single(chip, ask, real), &[], real).filter(|(status, ..)| *status == 0)?.2
    };
    // Uma página em branco é a ponte dizendo sim sem perguntar nada.
    data.iter().any(|byte| *byte != 0).then_some(())?;
    data.resize(room, 0);
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_chips_conhecidos() {
        assert_eq!(usb_ids("USB\\VID_152D&PID_0583\\0123456789"), Some((0x152D, 0x0583)));
        assert_eq!(usb_ids("USB\\Vid_174c&Pid_2362&MI_00\\6&1"), Some((0x174C, 0x2362)));
        assert_eq!((usb_ids("PCI\\VEN_8086&DEV_2822"), usb_ids("USB\\VID_12")), (None, None));
        for (i, (vendor, product, _)) in KNOWN.iter().enumerate() {
            assert!(!KNOWN[..i].iter().any(|(v, p, _)| (v, p) == (vendor, product)));
        }
    }

    #[test]
    fn a_pergunta_de_cada_um() {
        // O registro de saúde: 128 palavras, a contar de zero.
        let (health, room) = question(2, 2, 0, 512).unwrap();
        assert_eq!((health, room), (Question { opcode: 2, space: u32::MAX, first: 0x007F_0002 }, 512));
        assert_eq!(single(Chip::Asmedia, health, 512), [0xE6, 2, 0, 2, 0, 0, 0, 0x7F, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(single(Chip::Realtek, health, 512), [0xE4, 0, 2, 2, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let sent = block(health);
        assert_eq!((&sent[..4], sent[8], u32_at(&sent, 12), u32_at(&sent, 0x30)), (&b"NVME"[..], 2, u32::MAX, 0x007F_0002));
        assert_eq!((step(0, 512), step(15, 512)), ([0xA1, 0x80, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0], [0xA1, 0x8F, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]));
        // A identificação vem inteira; um registro maior, só o começo.
        assert_eq!(question(1, 1, 0, 4096).unwrap(), (Question { opcode: 6, space: 0, first: 1 }, 4096));
        assert_eq!(question(2, 6, 0, 564).unwrap().1, 512);
        // Nada além de ler: outra partição, um ajuste.
        assert_eq!((question(1, 0, 2, 4096), question(3, 6, 0, 0), question(2, 2, 0, 3)), (None, None, None));
    }

    #[test]
    fn o_resultado() {
        let mut reply = vec![0u8; 512];
        assert!(!accepted(&reply));
        reply[..4].copy_from_slice(b"NVME");
        assert!(accepted(&reply));
        reply[23] = 2;
        assert!(!accepted(&reply));
    }
}
