//! Os discos que fazem parte de um RAID da Intel. O Windows só vê o conjunto pronto; o driver
//! dele aceita perguntas a cada disco, por uma porta que todos os controladores da época do SATA
//! combinaram (CSMI). Só se pergunta a esse driver, e só com comandos que leem.

use super::*;

const IOCTL_SCSI_MINIPORT: u32 = 0x0004_D008;
/// O cabeçalho de todo pedido, e onde começam o estado e os dados da resposta de um comando.
const HEADER: usize = 28;
const STATUS: usize = HEADER + 44;
const DATA: usize = STATUS + 92;
const SECONDS: u32 = 10;

const DRIVER_INFO: (u32, &[u8; 8]) = (1, b"CSMIALL\0");
const PHY_INFO: (u32, &[u8; 8]) = (20, b"CSMISAS\0");
const COMMAND: (u32, &[u8; 8]) = (25, b"CSMISAS\0");

/// Onde um disco está: o controlador, a porta e o endereço dele.
#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    adapter: u32,
    pub number: u8,
    phy: u8,
    port: u8,
    address: [u8; 8],
}

/// Um pedido inteiro; `rest` é o tamanho do que vem depois do cabeçalho.
fn request((code, signature): (u32, &[u8; 8]), rest: usize) -> Vec<u8> {
    let mut out = vec![0u8; HEADER + rest];
    out[4..12].copy_from_slice(signature);
    for (at, value) in [(0, HEADER as u32), (12, SECONDS), (16, code), (24, rest as u32)] {
        out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    out
}

fn send(handle: &Handle, request: &[u8]) -> Option<Vec<u8>> {
    // O driver diz no campo em 20 se aceitou.
    handle.ask(IOCTL_SCSI_MINIPORT, request, request.len()).filter(|reply| reply.len() == request.len() && u32_at(reply, 20) == 0)
}

fn adapter(number: u32) -> Option<Handle> {
    Handle::open(&format!("\\\\.\\Scsi{number}:"), GENERIC_READ.0 | GENERIC_WRITE.0)
}

/// As portas com um disco SATA, da lista de até 32 que o controlador dá.
fn ports(adapter: u32, reply: &[u8]) -> Vec<Port> {
    let info = reply.get(HEADER..).unwrap_or_default();
    let count = info.first().map_or(0, |count| (*count as usize).min(32));
    let mut out: Vec<Port> = (0..count)
        .filter_map(|index| {
            let phy = info.get(4 + index * 64..4 + (index + 1) * 64)?;
            // O que está ligado do outro lado: tipo (0 = nada) e a língua dele (1 = SATA, 4 = SATA por SAS).
            let attached = &phy[36..64];
            (phy[0] != 0 && attached[0] != 0 && attached[3] & 5 != 0).then(|| Port { adapter, number: attached[20], phy: phy[20], port: phy[28], address: attached[12..20].try_into().unwrap_or_default() })
        })
        .collect();
    // Uns numeram o disco, outros a porta do controlador: vale o que os distingue.
    let twins = |out: &[Port]| (1..out.len()).any(|i| out[..i].iter().any(|known| known.number == out[i].number));
    if twins(&out) {
        out.iter_mut().for_each(|port| port.number = port.phy);
    }
    if twins(&out) {
        out.iter_mut().enumerate().for_each(|(index, port)| port.number = index as u8);
    }
    out
}

/// Um comando ATA mandado a um dos discos.
fn packet(port: &Port, [feature, count, low, mid, high, device, command]: Command, room: usize) -> Vec<u8> {
    let mut out = request(COMMAND, DATA - HEADER + 4 + room);
    let at = HEADER;
    (out[at], out[at + 1]) = (port.phy, port.port);
    out[at + 4..at + 12].copy_from_slice(&port.address);
    // Um quadro "do computador ao disco", que traz um comando.
    let frame = [0x27, 0x80, command, feature, low, mid, high, device, 0, 0, 0, 0, count];
    out[at + 16..at + 29].copy_from_slice(&frame);
    // 0x10 = pelo caminho simples; 1 = lê, 4 = sem dados.
    let flags: u32 = if room > 0 { 0x11 } else { 0x14 };
    out[at + 36..at + 40].copy_from_slice(&flags.to_le_bytes());
    out[at + 40..at + 44].copy_from_slice(&(room as u32).to_le_bytes());
    out
}

/// Os registradores que o disco devolveu; alguns drivers não os repassam.
fn registers(reply: &[u8]) -> Option<Registers> {
    let frame = reply.get(STATUS + 4..STATUS + 24)?;
    frame[2..14].iter().any(|byte| *byte != 0).then(|| Registers { count: frame[12], mid: frame[5], high: frame[6], status: frame[2] })
}

impl Port {
    pub fn page(&self, command: Command, room: usize) -> Option<Vec<u8>> {
        let reply = send(&adapter(self.adapter)?, &packet(self, command, room))?;
        if registers(&reply).is_some_and(|registers| registers.status & 1 != 0) {
            return None;
        }
        reply.get(DATA..DATA + room).map(<[u8]>::to_vec)
    }

    pub fn registers(&self, command: Command) -> Option<Registers> {
        registers(&send(&adapter(self.adapter)?, &packet(self, command, 0))?)
    }

    /// O controlador, aberto: é o que serve de alça para um destes discos.
    pub fn open(&self) -> Option<Handle> {
        adapter(self.adapter)
    }
}

/// A identificação: modelo, série, firmware, tamanho e se tem pratos.
pub fn identity(port: Port, page: &[u8]) -> Option<Disk> {
    let text = |from: usize, words: usize| {
        let bytes: Vec<u8> = page.get(from * 2..(from + words) * 2)?.chunks_exact(2).flat_map(|pair| [pair[1], pair[0]]).collect();
        Some(ascii_at(&bytes, 0))
    };
    let word = |index: usize| u16_at(page, index * 2) as u64;
    let model = text(27, 20).filter(|model| !model.is_empty())?;
    let serial = text(10, 10)?;
    let sectors = if word(83) & 0x400 != 0 { u64_at(page, 200) } else { u32_at(page, 120) as u64 };
    // Setores lógicos maiores do que 512 vêm ditos em palavras de 16 bits.
    let sector = if word(106) & 0xD000 == 0x5000 { u32_at(page, 234) as u64 * 2 } else { 512 };
    Some(Disk {
        path: format!("raid#{}#", if serial.is_empty() { format!("{}-{}", port.adapter, port.number) } else { serial.clone() }),
        number: 1000 + port.adapter * 32 + port.number as u32,
        identified: true,
        firmware: text(23, 4)?,
        bus: BUS_RAID,
        bytes: sectors * sector,
        sector: sector as u32,
        rotational: (0x0401..0xFFFF).contains(&word(217)),
        by_driver: Some(false),
        port: Some(port),
        model,
        serial,
        ..Default::default()
    })
}

/// Os discos de todos os controladores da Intel em modo RAID.
pub fn find() -> Vec<Disk> {
    let mut out = Vec::new();
    for number in 0..16 {
        let Some(handle) = adapter(number) else { continue };
        let Some(driver) = send(&handle, &request(DRIVER_INFO, 176)) else { continue };
        if !ascii_at(&driver, HEADER).to_lowercase().starts_with("iastor") {
            continue;
        }
        let Some(list) = send(&handle, &request(PHY_INFO, 2052)) else { continue };
        out.extend(ports(number, &list).into_iter().filter_map(|port| {
            let page = port.page([0, 1, 0, 0, 0, 0xA0, 0xEC], 512)?;
            identity(port, &page)
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(entries: &[(u8, u8, u8)]) -> Vec<u8> {
        let mut out = vec![0u8; HEADER + 2052];
        out[HEADER] = entries.len() as u8;
        for (i, (kind, protocol, number)) in entries.iter().enumerate() {
            let at = HEADER + 4 + i * 64;
            (out[at], out[at + 20], out[at + 28]) = (0x10, i as u8, i as u8);
            (out[at + 36], out[at + 39], out[at + 56], out[at + 48]) = (*kind, *protocol, *number, 0x50 + i as u8);
        }
        out
    }

    #[test]
    fn as_portas_com_disco() {
        let found = ports(2, &list(&[(0x10, 1, 0), (0, 0, 0), (0x10, 1, 2), (0x10, 8, 3)]));
        assert_eq!(found.iter().map(|p| (p.adapter, p.number, p.phy, p.address[0])).collect::<Vec<_>>(), [(2, 0, 0, 0x50), (2, 2, 2, 0x52)]);
        // Todos com o mesmo número: vale a porta do controlador.
        assert_eq!(ports(0, &list(&[(0x10, 1, 0), (0x10, 1, 0)])).iter().map(|p| p.number).collect::<Vec<_>>(), [0, 1]);
        assert!(ports(0, &[]).is_empty());
    }

    #[test]
    fn o_comando() {
        let port = Port { adapter: 0, number: 1, phy: 3, port: 4, address: [9; 8] };
        let sent = packet(&port, SMART_VALUES, 512);
        assert_eq!((sent.len(), u32_at(&sent, 24) as usize), (168 + 512, 168 + 512 - HEADER));
        assert_eq!((&sent[4..12], u32_at(&sent, 16)), (&b"CSMISAS\0"[..], 25));
        assert_eq!(&sent[HEADER..HEADER + 5], &[3, 4, 0, 0, 9]);
        assert_eq!(&sent[HEADER + 16..HEADER + 29], &[0x27, 0x80, 0xB0, 0xD0, 0, 0x4F, 0xC2, 0xA0, 0, 0, 0, 0, 1]);
        assert_eq!((u32_at(&sent, HEADER + 36), u32_at(&sent, HEADER + 40)), (0x11, 512));
        // A resposta: sem os registradores, não se sabe; com eles, o estado e a contagem.
        let mut reply = packet(&port, CHECK_POWER_MODE, 0);
        assert_eq!(registers(&reply), None);
        (reply[STATUS + 6], reply[STATUS + 16]) = (0x50, 0);
        assert!(registers(&reply).unwrap().standby());
    }

    #[test]
    fn quem_e_o_disco() {
        let port = Port { adapter: 0, number: 1, phy: 1, port: 1, address: [0; 8] };
        let mut page = vec![0u8; 512];
        let mut put = |word: usize, text: &str, words: usize| {
            for (i, pair) in format!("{text:<width$}", width = words * 2).as_bytes().chunks(2).enumerate() {
                (page[(word + i) * 2], page[(word + i) * 2 + 1]) = (pair[1], pair[0]);
            }
        };
        put(10, "S1", 10);
        put(23, "FW01", 4);
        put(27, "DISCO TESTE", 20);
        page[167] = 4;
        page[200..208].copy_from_slice(&1_953_525_168u64.to_le_bytes());
        page[434..436].copy_from_slice(&7200u16.to_le_bytes());
        let disk = identity(port.clone(), &page).unwrap();
        assert_eq!((disk.model.as_str(), disk.serial.as_str(), disk.firmware.as_str(), disk.bytes, disk.rotational), ("DISCO TESTE", "S1", "FW01", 1_000_204_886_016, true));
        assert_eq!(disk.title(), "DISCO TESTE — no RAID, porta 1");
        assert!(identity(port, &[0; 512]).is_none());
    }
}
