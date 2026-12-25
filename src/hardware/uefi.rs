//! O que o UEFI guarda na memória da placa-mãe: a ordem de início, as chaves da inicialização
//! segura e os firmwares que o Windows atualiza por ele. Só se lê: nada daqui grava uma variável.

use windows::Win32::Security::SE_SYSTEM_ENVIRONMENT_NAME;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::Win32::System::WindowsProgramming::GetFirmwareEnvironmentVariableW;
use windows::core::HSTRING;

use super::{Line, line, yes_no};
use crate::disks::Node;
use crate::extras::reg_value;
use crate::perf::thousands;
use crate::sections::Key;

/// As variáveis da norma, e as listas do que é aceito e do que é barrado.
const GLOBAL: &str = "{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}";
const SECURITY: &str = "{D719B2CB-3D3A-4596-A3BC-DAD00E67656F}";

/// Uma variável do firmware; `None` se não existe, se o computador iniciou pelo BIOS antigo ou
/// se falta a permissão.
fn variable(name: &str, vendor: &str) -> Option<Vec<u8>> {
    // As listas do que é barrado já passam de 30 KB.
    let mut data = vec![0u8; 128 << 10];
    let got = unsafe { GetFirmwareEnvironmentVariableW(&HSTRING::from(name), &HSTRING::from(vendor), Some(data.as_mut_ptr().cast()), data.len() as u32) } as usize;
    (got > 0 && got <= data.len()).then(|| data[..got].to_vec())
}

/// Uma entrada de início (`Boot0001`): o nome, se está ligada e se fica escondida.
fn entry(data: &[u8]) -> Option<(String, bool, bool)> {
    let flags = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    let name: Vec<u16> = data.get(6..)?.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).take_while(|c| *c != 0).collect();
    let name = String::from_utf16_lossy(&name).trim().to_string();
    (!name.is_empty() && name.chars().all(|c| !c.is_control())).then_some((name, flags & 1 != 0, flags & 8 != 0))
}

/// A ordem de início e por qual entrada o computador ligou desta vez.
fn starts(read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Vec<Line> {
    let numbers = |name: &str| -> Vec<u16> { read(name).map_or(Vec::new(), |data| data.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect()) };
    let named = |number: u16| read(&format!("Boot{number:04X}")).and_then(|data| entry(&data));
    let mut out = Vec::new();
    let current = numbers("BootCurrent").first().copied();
    if let Some((name, ..)) = current.and_then(named) {
        out.push(line("Iniciado agora por", name, "a entrada do UEFI que o computador usou"));
    }
    if let Some((name, ..)) = numbers("BootNext").first().copied().and_then(named) {
        out.push(line("Só na próxima vez, iniciar por", name, "depois volta a valer a ordem de sempre"));
    }
    for (place, number) in numbers("BootOrder").into_iter().take(32).enumerate() {
        let Some((name, on, hidden)) = named(number) else { continue };
        let parts = [format!("Boot{number:04X}"), if on { String::new() } else { "desligada".to_string() }, if hidden { "escondida no menu".to_string() } else { String::new() }];
        out.push(line(format!("Ordem de início: {}ª", place + 1), name, parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("; ")));
    }
    if let Some(wait) = numbers("Timeout").first().filter(|wait| **wait != 0xFFFF) {
        out.push(line("Espera no menu do UEFI", format!("{wait} s"), "antes de iniciar sozinho"));
    }
    out
}

/// Um pedaço de ASN.1: a etiqueta, o conteúdo e o que vem depois.
fn piece(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (tag, first) = (*data.first()?, *data.get(1)? as usize);
    let (length, start) = if first < 0x80 {
        (first, 2)
    } else {
        let count = first & 0x7F;
        // Um certificado não passa de 4 bytes de tamanho; 0x80 é "sem tamanho", que aqui não vale.
        if !(1..=4).contains(&count) {
            return None;
        }
        (data.get(2..2 + count)?.iter().fold(0usize, |sum, byte| sum << 8 | *byte as usize), 2 + count)
    };
    let end = start.checked_add(length)?;
    Some((tag, data.get(start..end)?, data.get(end..)?))
}

/// O nome do dono de um certificado (CN; sem ele, a organização).
fn owner(certificate: &[u8]) -> Option<String> {
    let (_, inside, _) = piece(certificate)?;
    let (_, mut rest, _) = piece(inside)?;
    // A versão é opcional; depois vêm a série, o algoritmo, quem assinou, a validade e o dono.
    if rest.first() == Some(&0xA0) {
        rest = piece(rest)?.2;
    }
    for _ in 0..4 {
        rest = piece(rest)?.2;
    }
    let (_, mut names, _) = piece(rest)?;
    let mut fallback = None;
    while let Some((_, set, next)) = piece(names) {
        names = next;
        let Some((_, pair, _)) = piece(set) else { continue };
        let Some((6, id, value)) = piece(pair) else { continue };
        let Some((kind, text, _)) = piece(value) else { continue };
        // Só o tipo 0x1E é de 16 bits por letra, do byte alto para o baixo.
        let text = if kind == 0x1E { String::from_utf16_lossy(&text.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect::<Vec<_>>()) } else { String::from_utf8_lossy(text).into_owned() };
        match id {
            [0x55, 4, 3] => return Some(text),
            [0x55, 4, 10] => fallback = Some(text),
            _ => {}
        }
    }
    fallback
}

/// Uma lista de assinaturas: os donos dos certificados e quantos programas estão pelo resumo.
fn signatures(mut data: &[u8]) -> (Vec<String>, u32) {
    const CERTIFICATE: u128 = 0xa5c059a1_94e4_4aa7_87b5_ab155c2bf072;
    const HASH: u128 = 0xc1c41626_504c_4092_aca9_41f936934328;
    let (mut owners, mut hashes) = (Vec::new(), 0);
    let word = |d: &[u8], at: usize| d.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) as usize;
    while data.len() >= 28 {
        let kind = windows::core::GUID::from_values(word(data, 0) as u32, word(data, 4) as u16, (word(data, 4) >> 16) as u16, data[8..16].try_into().unwrap_or_default()).to_u128();
        let (size, header, each) = (word(data, 16), word(data, 20), word(data, 24));
        // Cada assinatura começa com os 16 bytes de quem a pôs ali.
        if size < 28 || size > data.len() || each <= 16 || header > size - 28 {
            break;
        }
        for one in data[28 + header..size].chunks_exact(each) {
            match kind {
                CERTIFICATE => owners.extend(owner(&one[16..])),
                HASH => hashes += 1,
                _ => {}
            }
        }
        data = &data[size..];
    }
    owners.dedup();
    (owners, hashes)
}

/// Uma chave de exemplo que o fabricante esqueceu de trocar: qualquer um a tem.
fn sample_key(owner: &str) -> bool {
    let owner = owner.to_uppercase();
    ["DO NOT TRUST", "DO NOT SHIP", "TEST PK", "TEST KEY"].iter().any(|mark| owner.contains(mark))
}

/// As chaves da inicialização segura.
fn keys(read: &dyn Fn(&str, &str) -> Option<Vec<u8>>) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(setup) = read("SetupMode", GLOBAL).and_then(|data| data.first().copied()) {
        out.push(line("Chaves da inicialização segura abertas", yes_no(setup == 1), if setup == 1 { "modo de configuração: qualquer programa pode trocar as chaves" } else { "só quem tem a chave da placa troca as outras" }));
    }
    if let Some((owners, _)) = read("PK", GLOBAL).map(|data| signatures(&data)) {
        let name = owners.first().cloned().unwrap_or_default();
        if !name.is_empty() {
            let why = if sample_key(&name) { "é uma chave de exemplo, que não devia ter saído da fábrica: atualize o BIOS" } else { "o dono da placa-mãe, que manda nas outras chaves" };
            out.push(line("Chave da placa (PK)", name, why));
        }
    }
    for (label, name, vendor, why) in [("Quem pode trocar as listas (KEK)", "KEK", GLOBAL, "de quem são as chaves"), ("O que pode iniciar (db)", "db", SECURITY, "certificados aceitos")] {
        let Some((owners, hashes)) = read(name, vendor).map(|data| signatures(&data)) else { continue };
        let count = owners.len() as u64 + hashes as u64;
        if count > 0 {
            out.push(line(label, thousands(count), if owners.is_empty() { String::new() } else { format!("{why}: {}", owners.join(", ")) }));
        }
    }
    if let Some((owners, hashes)) = read("dbx", SECURITY).map(|data| signatures(&data)) {
        out.push(line("O que está barrado (dbx)", thousands(owners.len() as u64 + hashes as u64), "programas de início e certificados com falha conhecida; o Windows aumenta a lista"));
    }
    out
}

/// O resultado da última atualização, pelo código da norma.
fn attempt(code: u32) -> &'static str {
    match code {
        0 => "a última atualização deu certo",
        1 => "a última atualização falhou",
        2 => "a última atualização falhou por falta de espaço",
        3 => "a última atualização foi recusada: versão errada",
        4 => "a última atualização foi recusada: arquivo errado",
        5 => "a última atualização foi recusada: assinatura",
        6 => "a última atualização foi recusada: precisa da tomada",
        7 => "a última atualização foi recusada: bateria fraca",
        _ => "",
    }
}

/// Os firmwares que o UEFI deixa o Windows atualizar: o da placa-mãe e os de dentro dela.
fn resources() -> Vec<Line> {
    const ENUM: &str = "SYSTEM\\CurrentControlSet\\Enum\\UEFI";
    let Some(root) = Key::open(HKEY_LOCAL_MACHINE, ENUM, KEY_WOW64_64KEY) else { return Vec::new() };
    let mut out = Vec::new();
    for model in root.subkeys() {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, &format!("{ENUM}\\{model}"), KEY_WOW64_64KEY) else { continue };
        for copy in key.subkeys() {
            let Some(node) = Node::by_id(&format!("UEFI\\{model}\\{copy}")) else { continue };
            let ids = reg_value(HKEY_LOCAL_MACHINE, &format!("{ENUM}\\{model}\\{copy}"), "HardwareID");
            let Some(version) = version_of(&ids) else { continue };
            let id = model.trim_start_matches("RES_");
            let path = format!("HARDWARE\\UEFI\\ESRT\\{id}");
            let number = |name: &str| reg_value(HKEY_LOCAL_MACHINE, &path, name).parse::<u32>().ok();
            let kind = match number("Type") {
                Some(1) => "da placa-mãe",
                Some(2) => "de um dispositivo",
                Some(3) => "de um driver do UEFI",
                _ => "",
            };
            let lowest = number("LowestSupportedVersion").filter(|lowest| *lowest > 0).map_or(String::new(), |lowest| format!("aceita voltar até a {lowest:08X}"));
            // Sem nenhuma tentativa não há resultado a contar.
            let last = number("LastAttemptVersion").filter(|last| *last != 0).and(number("LastAttemptStatus")).map_or("", attempt);
            let parts = [kind.to_string(), last.to_string(), lowest, id.to_string()];
            out.push(line(format!("Firmware atualizável: {}", node.name()), format!("{version:08X}"), parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("; ")));
        }
    }
    super::faults::apart(out)
}

/// A versão, no identificador que o Windows dá: "UEFI\RES_{…}&REV_1050000".
fn version_of(ids: &str) -> Option<u32> {
    let ids = ids.to_uppercase();
    let rest = &ids[ids.find("&REV_")? + 5..];
    u32::from_str_radix(&rest[..rest.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(rest.len())], 16).ok()
}

pub(super) fn lines() -> Vec<Line> {
    crate::elevate::enable_privilege(SE_SYSTEM_ENVIRONMENT_NAME);
    let mut out = starts(&|name| variable(name, GLOBAL));
    out.extend(keys(&variable));
    out.extend(resources());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boot(flags: u32, name: &str) -> Vec<u8> {
        let mut data = [&flags.to_le_bytes()[..], &[4, 0]].concat();
        data.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        data.extend([0x7F, 0xFF, 4, 0]);
        data
    }

    #[test]
    fn ordem_de_inicio() {
        let read = |name: &str| match name {
            "BootOrder" => Some(vec![1, 0, 0, 0, 9, 0]),
            "BootCurrent" => Some(vec![1, 0]),
            "Boot0001" => Some(boot(1, "Windows Boot Manager")),
            "Boot0000" => Some(boot(8, "USB")),
            _ => None,
        };
        let lines = starts(&read);
        assert_eq!(lines.iter().map(|l| (l.value.as_str(), l.detail.as_str())).collect::<Vec<_>>(), [("Windows Boot Manager", "a entrada do UEFI que o computador usou"), ("Windows Boot Manager", "Boot0001"), ("USB", "Boot0000; desligada; escondida no menu")]);
        assert_eq!((entry(&[1, 0]), entry(&boot(1, ""))), (None, None));
    }

    fn part(tag: u8, inside: &[u8]) -> Vec<u8> {
        if inside.len() < 0x80 { [&[tag, inside.len() as u8], inside].concat() } else { [&[tag, 0x82, (inside.len() >> 8) as u8, inside.len() as u8], inside].concat() }
    }

    fn certificate(issuer: &str, subject: &str) -> Vec<u8> {
        let name = |text: &str| part(0x30, &part(0x31, &part(0x30, &[part(6, &[0x55, 4, 3]), part(0x13, text.as_bytes())].concat())));
        let body = [part(0xA0, &part(2, &[2])), part(2, &[1]), part(0x30, &[]), name(issuer), part(0x30, &[]), name(subject), part(0x30, &[0; 200])].concat();
        part(0x30, &part(0x30, &body))
    }

    fn list(kind: windows::core::GUID, items: &[Vec<u8>]) -> Vec<u8> {
        let each = 16 + items[0].len();
        let mut data = [&kind.data1.to_le_bytes()[..], &kind.data2.to_le_bytes(), &kind.data3.to_le_bytes(), &kind.data4].concat();
        for number in [28 + each * items.len(), 0, each] {
            data.extend((number as u32).to_le_bytes());
        }
        items.iter().for_each(|item| data.extend([&[0u8; 16][..], item].concat()));
        data
    }

    #[test]
    fn chaves_da_inicializacao_segura() {
        const X509: windows::core::GUID = windows::core::GUID::from_u128(0xa5c059a1_94e4_4aa7_87b5_ab155c2bf072);
        const SHA: windows::core::GUID = windows::core::GUID::from_u128(0xc1c41626_504c_4092_aca9_41f936934328);
        let pair = certificate("Raiz", "DO NOT TRUST - AMI Test PK");
        assert_eq!(owner(&pair).as_deref(), Some("DO NOT TRUST - AMI Test PK"));
        let data = [list(X509, &[pair.clone()]), list(SHA, &[vec![1; 32], vec![2; 32]])].concat();
        assert_eq!(signatures(&data), (vec!["DO NOT TRUST - AMI Test PK".to_string()], 2));
        // Cortada em qualquer ponto, não derruba o programa.
        for end in 0..data.len() {
            signatures(&data[..end]);
        }
        let lines = keys(&|name, _| match name {
            "PK" => Some(list(X509, &[pair.clone()])),
            "SetupMode" => Some(vec![0]),
            "dbx" => Some(data.clone()),
            _ => None,
        });
        assert_eq!(lines.iter().map(|l| l.value.as_str()).collect::<Vec<_>>(), ["Não", "DO NOT TRUST - AMI Test PK", "3"]);
        assert!(lines[1].detail.starts_with("é uma chave de exemplo") && !sample_key("ASUSTeK MotherBoard PK Certificate"));
        assert_eq!((version_of("UEFI\\RES_{X}&REV_1050000 UEFI\\RES_{X}"), version_of("UEFI\\RES_{X}")), (Some(0x0105_0000), None));
    }

    #[test]
    fn uefi_desta_maquina() {
        lines().iter().for_each(|l| println!("{} = {} ({})", l.item, l.value, l.detail));
    }
}
