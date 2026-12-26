//! As unidades ópticas (CD, DVD e Blu-ray): o que cada uma lê e grava, o disco que está
//! dentro e a região dos DVDs. Só se pergunta à unidade; o disco dentro dela não é lido,
//! e uma parada não gira.

use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Ioctl::{IOCTL_STORAGE_CHECK_VERIFY2, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY};
use windows::core::{GUID, PCWSTR};

use super::{Line, Node, line, usb_speed, yes_no};
use crate::perf::{bytes, thousands};
use crate::sensors::{Handle, ascii_at, bus_name, property, scsi_command, u32_at};
use crate::ui::wide;

const CDROM: GUID = GUID::from_u128(0x53f56308_b6bf_11d0_94f2_00a0c91efb8b);
const GET_CONFIGURATION: u32 = 0x24058;

/// Uma unidade e as linhas dela.
#[derive(Clone, Default)]
pub struct Drive {
    pub path: String,
    /// "Modelo — E:".
    pub name: String,
    pub lines: Vec<Line>,
    /// O que muda quando se troca o disco de dentro, e a letra.
    pub seen: (Option<u32>, String),
}

/// As unidades desta máquina. Só se pergunta de novo à que trocou de disco ou de letra,
/// a não ser que `all` mande.
pub fn drives(before: &[Drive], all: bool) -> Vec<Drive> {
    let letters = letters();
    let look = |path: String| {
        let handle = Handle::open(&path, 0)?;
        let letter = number(&handle).and_then(|own| letters.iter().find(|(known, _)| *known == own)).map(|(_, letter)| letter.clone()).unwrap_or_default();
        // Quantas trocas houve; sem disco, a unidade não responde.
        let seen = (handle.ask(IOCTL_STORAGE_CHECK_VERIFY2, &[], 4).filter(|d| d.len() >= 4).map(|d| u32_at(&d, 0)), letter);
        match before.iter().find(|known| !all && known.path == path && known.seen == seen) {
            Some(known) => Some(known.clone()),
            None => read(path, &handle, seen),
        }
    };
    crate::sensors::interfaces(&CDROM).into_iter().filter_map(look).collect()
}

/// O número de cada unidade óptica com letra.
fn letters() -> Vec<(u32, String)> {
    const OPTICAL: u32 = 5;
    let mask = unsafe { GetLogicalDrives() };
    let roots = (0..26u8).filter(|bit| mask >> bit & 1 != 0).map(|bit| format!("{}:", (b'A' + bit) as char));
    roots.filter(|letter| unsafe { GetDriveTypeW(PCWSTR(wide(&format!("{letter}\\")).as_ptr())) } == OPTICAL).filter_map(|letter| Some((number(&Handle::open(&format!("\\\\.\\{letter}"), 0)?)?, letter))).collect()
}

fn number(handle: &Handle) -> Option<u32> {
    // O tipo 2 é o das unidades ópticas.
    handle.ask(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], 12).filter(|d| d.len() >= 8 && u32_at(d, 0) == 2).map(|d| u32_at(&d, 4))
}

fn read(path: String, handle: &Handle, seen: (Option<u32>, String)) -> Option<Drive> {
    let about = handle.ask(IOCTL_STORAGE_QUERY_PROPERTY, &property(0), 1024).filter(|d| d.len() >= 32)?;
    // Cada texto pelo lugar que a resposta diz; zero é que não há.
    let text = |at: usize| Some(u32_at(&about, at) as usize).filter(|start| *start > 0).map_or(String::new(), |start| ascii_at(&about, start));
    let model = [text(12), text(16)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    let letter = seen.1.clone();
    let mut lines = vec![line("Modelo", if model.is_empty() { crate::sensors::NOT_REPORTED } else { &model }, "")];
    if !letter.is_empty() {
        lines.push(Line { icon: format!("{letter}\\"), ..line("Montado em", &letter, "") });
    }
    for (name, value) in [("Firmware", text(20)), ("Número de série", text(24))] {
        if !value.is_empty() {
            lines.push(line(name, value, ""));
        }
    }
    let bus = bus_name(u32_at(&about, 28));
    if !bus.is_empty() {
        lines.push(line("Barramento", bus, ""));
    }
    lines.extend(Node::of(&path).and_then(Node::parent).filter(|above| above.id().to_uppercase().starts_with("USB\\")).and_then(usb_speed));
    lines.extend(super::volumes::backing(handle));
    // Perguntar de verdade exige abrir para leitura, e o resto, como administrador.
    if let Some(handle) = Handle::open(&path, GENERIC_READ.0) {
        // Todos os recursos, a partir do primeiro; dois ponteiros reservados no fim.
        let ask = vec![0u8; 8 + 2 * size_of::<usize>()];
        lines.extend(handle.ask(GET_CONFIGURATION, &ask, 4096).map(|d| configuration(&d)).unwrap_or_default());
    }
    if let Some(handle) = Handle::open(&path, GENERIC_READ.0 | GENERIC_WRITE.0) {
        let ask = |cdb: &[u8], room: usize| scsi_command(&handle, cdb, room).filter(|(status, ..)| *status == 0).map(|(.., data)| data);
        lines.extend(ask(&[0xA4, 0, 0, 0, 0, 0, 0, 0, 0, 8, 8, 0], 8).map(|d| region(&d)).unwrap_or_default());
        lines.extend(ask(&[0x5A, 0, 0x2A, 0, 0, 0, 0, 0, 64, 0], 64).map(|d| speeds(&d)).unwrap_or_default());
    }
    let name = if model.is_empty() { "Unidade óptica".to_string() } else { model };
    Some(Drive { path, name: if letter.is_empty() { format!("{name} — sem letra") } else { format!("{name} — {letter}") }, lines, seen })
}

/// O nome de um tipo de disco, e se é de gravar.
fn profile(code: u16) -> Option<(&'static str, bool)> {
    Some(match code {
        0x08 => ("CD-ROM", false),
        0x09 => ("CD-R", true),
        0x0A => ("CD-RW", true),
        0x10 => ("DVD-ROM", false),
        0x11 => ("DVD-R", true),
        0x12 => ("DVD-RAM", true),
        0x13 | 0x14 => ("DVD-RW", true),
        0x15 | 0x16 => ("DVD-R DL", true),
        0x17 => ("DVD-RW DL", true),
        0x1A => ("DVD+RW", true),
        0x1B => ("DVD+R", true),
        0x2A => ("DVD+RW DL", true),
        0x2B => ("DVD+R DL", true),
        0x40 => ("BD-ROM", false),
        0x41 | 0x42 => ("BD-R", true),
        0x43 => ("BD-RE", true),
        0x50 => ("HD DVD-ROM", false),
        0x51 => ("HD DVD-R", true),
        0x52 => ("HD DVD-RAM", true),
        _ => return None,
    })
}

/// A resposta com os recursos da unidade: um cabeçalho de 8 bytes, com o disco de dentro, e
/// cada recurso com o código, os sinais e o tamanho.
fn configuration(d: &[u8]) -> Vec<Line> {
    let word = |at: usize| (d.get(at).copied().unwrap_or(0) as u16) << 8 | d.get(at + 1).copied().unwrap_or(0) as u16;
    if d.len() < 12 || word(8) != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (mut reads, mut writes, mut locks, mut others) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut at = 8;
    for _ in 0..128 {
        let (code, size) = (word(at), d.get(at + 3).copied().unwrap_or(0) as usize);
        let Some(data) = d.get(at + 4..at + 4 + size) else { break };
        match code {
            0 if at == 8 => {
                for entry in data.chunks_exact(4) {
                    if let Some((name, records)) = profile((entry[0] as u16) << 8 | entry[1] as u16) {
                        let list = if records { &mut writes } else { &mut reads };
                        if !list.contains(&name) {
                            list.push(name);
                        }
                    }
                }
            }
            0 => break,
            0x106 => locks.push("CSS (DVD)"),
            0x10D => locks.push("AACS (Blu-ray)"),
            0x10C if data.len() >= 8 => {
                // Ano, mês e dia em letras, dois algarismos de cada vez.
                let digits = ascii_at(data, 0);
                if digits.len() >= 8 && digits.bytes().take(8).all(|b| b.is_ascii_digit()) && matches!(&digits[..2], "19" | "20") {
                    others.push(line("Data do firmware", format!("{}/{}/{}", &digits[6..8], &digits[4..6], &digits[..4]), ""));
                }
            }
            _ => {}
        }
        at += 4 + size;
    }
    let inside = match word(6) {
        0 => "sem disco".to_string(),
        code => profile(code).map_or("disco de tipo desconhecido".to_string(), |(name, _)| name.to_string()),
    };
    out.push(line("Disco na unidade", inside, ""));
    if !reads.is_empty() || !writes.is_empty() {
        out.push(line("Lê", reads.into_iter().rev().chain(writes.iter().copied()).collect::<Vec<_>>().join(", "), ""));
        out.push(line("Grava", if writes.is_empty() { "nada: só leitura".to_string() } else { writes.join(", ") }, ""));
    }
    if !locks.is_empty() {
        out.push(line("Filmes protegidos", locks.join(", "), "a unidade tem as chaves; o programa que toca também precisa delas"));
    }
    out.extend(others);
    out
}

/// A região dos DVDs de filme, e quantas vezes ainda se troca.
fn region(d: &[u8]) -> Vec<Line> {
    if d.len() < 8 || d[1] != 6 {
        return Vec::new();
    }
    // Cada bit em zero é uma região aceita.
    let open: Vec<String> = (0..8).filter(|bit| d[5] >> bit & 1 == 0).map(|bit| (bit + 1).to_string()).collect();
    let (value, about) = match (d[4] >> 6, open.len()) {
        (_, 8) if d[6] == 0 => ("Todas".to_string(), "a unidade não confere a região"),
        (0, _) | (_, 8) => ("Nenhuma escolhida".to_string(), "o primeiro DVD de filme a escolhe"),
        (3, _) => (open.join(", "), "definitiva: as trocas acabaram"),
        _ => (open.join(", "), ""),
    };
    vec![line("Região do DVD", value, about), line("Trocas de região que restam", d[4] & 7, if d[4] >> 3 & 7 > 0 { format!("o fabricante ainda pode zerar a conta {} vezes", d[4] >> 3 & 7) } else { String::new() })]
}

/// A velocidade e a memória, da página antiga de recursos (2A), que as unidades ainda têm.
fn speeds(d: &[u8]) -> Vec<Line> {
    let word = |at: usize| (d.get(at).copied().unwrap_or(0) as u32) << 8 | d.get(at + 1).copied().unwrap_or(0) as u32;
    let at = 8 + word(6) as usize;
    if d.get(at).is_none_or(|code| code & 0x3F != 0x2A) || d.len() < at + 14 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (fastest, memory) = (word(at + 8), word(at + 12));
    // 1x de CD são 176,4 KB por segundo.
    if (176..=20_000).contains(&fastest) {
        out.push(line("Leitura mais rápida de CD", format!("{}×", (fastest as f64 / 176.4).round()), format!("{} KB/s", thousands(fastest as u64))));
    }
    if (64..=32_768).contains(&memory) {
        out.push(line("Memória da unidade", bytes(memory as f64 * 1024.0), ""));
    }
    out.push(line("Toca CD de áudio", yes_no(d[at + 4] & 1 != 0), ""));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_a_unidade_le_e_grava() {
        let mut d = vec![0, 0, 0, 60, 0, 0, 0, 0x10];
        d.extend([0, 0, 3, 24, 0, 0x2B, 0, 0, 0, 0x1B, 0, 0, 0, 0x11, 0, 0, 0, 0x10, 1, 0, 0, 0x0A, 0, 0, 0, 0x08, 0, 0]);
        d.extend([0, 1, 3, 4, 0, 0, 0, 7]);
        d.extend([1, 6, 1, 4, 0, 0, 0, 1]);
        d.extend([1, 0x0C, 3, 16]);
        d.extend(b"20140312103000\0\0");
        let text: Vec<String> = configuration(&d).into_iter().map(|l| format!("{}={}", l.item, l.value)).collect();
        assert_eq!(text, ["Disco na unidade=DVD-ROM", "Lê=CD-ROM, DVD-ROM, DVD+R DL, DVD+R, DVD-R, CD-RW", "Grava=DVD+R DL, DVD+R, DVD-R, CD-RW", "Filmes protegidos=CSS (DVD)", "Data do firmware=12/03/2014"]);
        d[7] = 0;
        assert_eq!(configuration(&d)[0].value, "sem disco");
        // Curta, vazia ou de outra coisa.
        assert!(configuration(&[]).is_empty() && configuration(&[0; 8]).is_empty() && configuration(&[1; 64]).is_empty());
        for end in 12..d.len() {
            let _ = configuration(&d[..end]);
        }
    }

    #[test]
    fn regiao_do_dvd() {
        let text = |d: [u8; 8]| region(&d).into_iter().map(|l| l.value).collect::<Vec<_>>();
        assert_eq!(text([0, 6, 0, 0, 0x40 | 4 << 3 | 3, 0xF7, 1, 0]), ["4", "3"]);
        assert_eq!(text([0, 6, 0, 0, 4 << 3 | 5, 0xFF, 1, 0]), ["Nenhuma escolhida", "5"]);
        assert_eq!(text([0, 6, 0, 0, 0, 0, 0, 0])[0], "Todas");
        assert!(text([0; 8]).is_empty() && region(&[0, 6]).is_empty());
    }

    #[test]
    fn pagina_de_velocidade() {
        let mut d = vec![0u8; 64];
        (d[8], d[9], d[12]) = (0x2A, 24, 1);
        d[16..18].copy_from_slice(&8467u16.to_be_bytes());
        d[20..22].copy_from_slice(&2048u16.to_be_bytes());
        let text: Vec<String> = speeds(&d).into_iter().map(|l| l.value).collect();
        assert_eq!(text, ["48×", "2,00 MB", "Sim"]);
        assert!(speeds(&[0; 64]).is_empty() && speeds(&[]).is_empty() && speeds(&d[..12]).is_empty());
    }

    /// Só pergunta às unidades desta máquina, se houver.
    #[test]
    fn unidades_opticas_desta_maquina() {
        for drive in drives(&[], true) {
            println!("== {} ({})", drive.name, drive.path);
            drive.lines.iter().for_each(|l| println!("   {} = {} [{}]", l.item, l.value, l.detail));
        }
    }
}
