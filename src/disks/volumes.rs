//! O que o Windows guarda e decide sobre os volumes: o BitLocker por dentro, as cópias de
//! sombra, o diário de alterações, o uso dos arquivos de paginação e as regras gerais do
//! sistema de arquivos. O que passa pelo WMI é lento e corre à parte, com os demais.

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, STATUS_NOT_SUPPORTED_WITH_CACHED_HANDLE};
use windows::Win32::Storage::Vhd::{STORAGE_DEPENDENCY_INFO, STORAGE_DEPENDENCY_INFO_TYPE_2};
use windows::Win32::System::Ioctl::{FSCTL_GET_REFS_VOLUME_DATA, FSCTL_MANAGE_BYPASS_IO, FSCTL_QUERY_PERSISTENT_VOLUME_STATE, FSCTL_QUERY_USN_JOURNAL};
use windows::Win32::System::ProcessStatus::{ENUM_PAGE_FILE_INFORMATION, K32EnumPageFilesW};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::core::{BOOL, PCWSTR, PWSTR};

use super::{Line, line, space, yes_no};
use crate::compat;
use crate::perf::{percent_text, thousands};
use crate::sections::Key;
use crate::sensors::{Handle, u32_at, u64_at};
use crate::wmi::{Input, Output};

pub const WAITING: &str = "Esperando ativação";

/// O identificador de um volume, só o miolo: "volume{11111111-…}".
pub fn unique(name: &str) -> String {
    let lower = name.to_lowercase();
    lower.find("volume{").and_then(|at| lower[at..].split_inclusive('}').next().map(str::to_string)).unwrap_or_default()
}

fn field<'a>(row: &'a [(String, String)], name: &str) -> &'a str {
    row.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value.trim())
}

// --- BitLocker --------------------------------------------------------------------------------

/// Quanto foi cifrado, com o quê e o que abre. Nunca se pergunta por senha nenhuma: só
/// quais tipos de chave existem.
pub struct Cipher {
    pub volume: String,
    /// O estado, quando o Explorer não tem o que mostrar (volumes montados em pasta).
    state: &'static str,
    detail: String,
}

impl Cipher {
    /// `shown`: o que o Explorer diz, se diz; vale mais, por distinguir a espera da ativação.
    pub fn line(&self, shown: Option<&str>) -> Option<Line> {
        let state = shown.unwrap_or(self.state);
        (!state.is_empty()).then(|| line("BitLocker", state, self.detail.clone()))
    }
}

const PROTECTORS: [(u64, &str); 9] = [
    (1, "TPM"),
    (4, "TPM com PIN"),
    (5, "TPM com pendrive"),
    (6, "TPM com PIN e pendrive"),
    (2, "arquivo de chave"),
    (8, "senha"),
    (7, "certificado"),
    (10, "conta do domínio"),
    (3, "chave de recuperação"),
];

pub fn ciphers() -> Vec<Cipher> {
    const SPACE: &str = "root\\cimv2\\Security\\MicrosoftVolumeEncryption";
    const CLASS: &str = "Win32_EncryptableVolume";
    let Ok(rows) = crate::wmi::query(SPACE, "SELECT DeviceID, ProtectionStatus FROM Win32_EncryptableVolume", 64) else { return Vec::new() };
    let mut out = Vec::new();
    for row in &rows {
        let id = field(row, "DeviceID");
        let Some(key) = id.find("Volume{").and_then(|at| id[at..].split_inclusive('}').next()) else { continue };
        // Só leituras: o andamento, o algoritmo e se há chave de cada tipo.
        let found = crate::wmi::with_object(SPACE, CLASS, key, |object| {
            let numbers = |method: &str, inputs: &[(&str, Input)], outputs: &[&str]| -> Vec<u64> {
                object.call(method, inputs, outputs).unwrap_or_default().into_iter().filter_map(|output| if let Output::Number(value) = output { Some(value) } else { None }).collect()
            };
            let progress = numbers("GetConversionStatus", &[], &["ConversionStatus", "EncryptionPercentage"]);
            let method = numbers("GetEncryptionMethod", &[], &["EncryptionMethod"]);
            let opens = PROTECTORS.iter().filter(|(kind, _)| numbers("GetKeyProtectors", &[("KeyProtectorType", Input::Number(*kind))], &["VolumeKeyProtectorID"]).first().is_some_and(|count| *count > 0)).map(|(_, name)| *name).collect::<Vec<_>>();
            (progress, method, opens)
        });
        let Ok((progress, method, opens)) = found else { continue };
        let (state, detail) = cipher_text(progress.first().copied(), progress.get(1).copied(), method.first().copied(), field(row, "ProtectionStatus"), &opens);
        out.push(Cipher { volume: unique(id), state, detail });
    }
    out
}

fn cipher_text(conversion: Option<u64>, percent: Option<u64>, method: Option<u64>, protection: &str, opens: &[&str]) -> (&'static str, String) {
    let state = match (conversion, protection) {
        (_, "2") => "Bloqueado",
        (Some(0), _) => "Desligado",
        (Some(1), "1") => "Ligado",
        (Some(1), _) => "Suspenso",
        (Some(2), _) => "Criptografando",
        (Some(3), _) => "Descriptografando",
        (Some(4 | 5), _) => "Parado no meio",
        _ => "",
    };
    let mut about = Vec::new();
    let how = match method {
        Some(1) => "AES de 128 bits com difusor",
        Some(2) => "AES de 256 bits com difusor",
        Some(3) => "AES de 128 bits",
        Some(4) => "AES de 256 bits",
        // Fica por conta do SSD: já houve modelos que a faziam mal.
        Some(5) => "pelo próprio disco",
        Some(6) => "XTS-AES de 128 bits",
        Some(7) => "XTS-AES de 256 bits",
        _ => "",
    };
    if let Some(percent) = percent.filter(|percent| conversion != Some(0) && *percent <= 100) {
        about.push(format!("{percent} % criptografado"));
    }
    if !how.is_empty() {
        about.push(how.to_string());
    }
    if !opens.is_empty() {
        about.push(format!("abre com: {}", opens.join(", ")));
    }
    (state, about.join(" · "))
}

// --- Cópias de sombra --------------------------------------------------------------------------

/// O espaço dos pontos de restauração e das versões anteriores, por volume.
pub fn shadows() -> Vec<(String, Line)> {
    let Ok(stores) = crate::wmi::query("root\\cimv2", "SELECT * FROM Win32_ShadowStorage", 64) else { return Vec::new() };
    let copies = crate::wmi::query("root\\cimv2", "SELECT VolumeName, InstallDate FROM Win32_ShadowCopy", 512).unwrap_or_default();
    shadow_lines(&stores, &copies)
}

fn shadow_lines(stores: &[Vec<(String, String)>], copies: &[Vec<(String, String)>]) -> Vec<(String, Line)> {
    let mut out = Vec::new();
    for store in stores {
        let volume = unique(field(store, "Volume"));
        let number = |name: &str| field(store, name).parse::<u64>().ok();
        let Some(used) = number("UsedSpace").filter(|_| !volume.is_empty()) else { continue };
        let mut dates: Vec<&str> = copies.iter().filter(|copy| unique(field(copy, "VolumeName")) == volume).map(|copy| field(copy, "InstallDate")).collect();
        dates.sort();
        let mut about = vec![if dates.len() == 1 { "1 cópia".to_string() } else { format!("{} cópias", dates.len()) }];
        about.extend(number("AllocatedSpace").filter(|size| *size > used).map(|size| format!("reservados {}", space(size as f64))));
        // O maior número possível quer dizer sem limite.
        about.push(number("MaxSpace").filter(|most| *most < 1 << 62).map_or("sem limite".to_string(), |most| format!("o limite é {}", space(most as f64))));
        about.extend(dates.first().and_then(|date| day(date)).map(|date| format!("a mais antiga de {date}")));
        out.push((volume, line("Pontos de restauração e cópias", space(used as f64), about.join(" · "))));
    }
    out
}

/// "20261202103000.000000-180" → "02/12/2026".
fn day(date: &str) -> Option<String> {
    let part = |from: usize, to: usize| date.get(from..to).filter(|part| part.bytes().all(|b| b.is_ascii_digit()));
    Some(format!("{}/{}/{}", part(6, 8)?, part(4, 6)?, part(0, 4)?))
}

// --- O que o próprio volume responde ------------------------------------------------------------

/// O diário de alterações, o ReFS e os ajustes que ficam gravados no volume.
pub fn inside(handle: &Handle) -> Vec<Line> {
    let mut out = Vec::new();
    out.extend(handle.ask(FSCTL_QUERY_USN_JOURNAL, &[], 80).and_then(|d| change_journal(&d)));
    out.extend(handle.ask(FSCTL_GET_REFS_VOLUME_DATA, &[], 160).map(|d| refs_lines(&d)).unwrap_or_default());
    // A pergunta leva os bits que interessam e a versão da estrutura.
    const ASKED: u32 = 0x1 | 0x2000 | 0x4000;
    let ask: Vec<u8> = [0, ASKED, 1, 0].iter().flat_map(|v: &u32| v.to_le_bytes()).collect();
    out.extend(handle.ask(FSCTL_QUERY_PERSISTENT_VOLUME_STATE, &ask, 16).filter(|d| d.len() >= 16).map(|d| kept_state(u32_at(&d, 0))).unwrap_or_default());
    out
}

/// O caminho curto das leituras (BypassIO, do Windows 11 em diante), que o DirectStorage usa: se
/// este volume o aceita e, quando não, que driver o impede. Só pergunta; nada é ligado.
pub fn direct_path(volume: &str) -> Option<Line> {
    // 3 é perguntar; o resto da estrutura de 24 bytes fica em zero. Só vale para o que foi
    // aberto sem cache: com ele, o Windows recusa por causa da pergunta, e não do disco.
    let mut ask = [0u8; 24];
    ask[0] = 3;
    Handle::folder(volume)?.ask(FSCTL_MANAGE_BYPASS_IO, &ask, 352).and_then(|d| direct_text(&d))
}

fn direct_text(d: &[u8]) -> Option<Line> {
    if d.len() < 32 || u32_at(d, 0) != 3 {
        return None;
    }
    // Os textos vêm com o tamanho na frente, e nem sempre com um zero no fim.
    let text = |at: usize, most: usize| {
        let length = crate::sensors::u16_at(d, at) as usize;
        let words = d.get(at + 2..at + 2 + length.min(most) * 2).unwrap_or(&[]).as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).take_while(|c| *c != 0);
        String::from_utf16_lossy(&words.collect::<Vec<_>>()).trim().to_string()
    };
    let (flags, status, driver, reason) = (u32_at(d, 4), u32_at(d, 24), text(28, 32), text(94, 128));
    // Recusou o jeito de perguntar: do disco, nada se sabe.
    if status == STATUS_NOT_SUPPORTED_WITH_CACHED_HANDLE.0 as u32 {
        return None;
    }
    // O bit 0: só a parte do volume está fora do caminho, como com o BitLocker ligado.
    let value = if flags & 1 != 0 { "Em parte" } else if status == 0 { "Sim" } else { "Não" };
    let who = if driver.is_empty() || value == "Sim" { String::new() } else { format!("quem impede é o {driver}") };
    let why = if value == "Sim" { "os jogos com DirectStorage leem sem passar pelos filtros".to_string() } else { reason };
    Some(line("Caminho direto de leitura (BypassIO)", value, [who, why].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(": ")))
}

/// O arquivo por trás de um disco virtual montado (VHD, VHDX) ou de uma imagem de CD (ISO).
pub fn backing(disk: &Handle) -> Vec<Line> {
    // Um disco, e não um volume (2), e de quem ele depende (1).
    const FLAGS: u32 = 1 | 2;
    let mut room = vec![0u64; 512];
    let mut used = 0;
    for _ in 0..2 {
        let size = size_of_val(&room[..]) as u32;
        // A versão da resposta: a que traz os nomes.
        room[0] = 2;
        match compat::storage_dependency(disk.raw(), FLAGS, size, room.as_mut_ptr() as *mut _, &mut used) {
            Some(0) => break,
            Some(code) if code == ERROR_INSUFFICIENT_BUFFER.0 && used > size && used < 1 << 20 => room = vec![0u64; used.div_ceil(8) as usize],
            _ => return Vec::new(),
        }
    }
    let size = size_of_val(&room[..]);
    let entry = size_of::<STORAGE_DEPENDENCY_INFO_TYPE_2>();
    let mut found = Vec::new();
    // SAFETY: o Windows preencheu `room`; a contagem é limitada ao que cabe nele, e os textos
    // apontam para dentro dele.
    unsafe {
        let info = room.as_ptr() as *const STORAGE_DEPENDENCY_INFO;
        let first = &raw const (*info).Anonymous as *const STORAGE_DEPENDENCY_INFO_TYPE_2;
        for index in 0..((*info).NumberEntries as usize).min((size - 8) / entry) {
            let one = first.add(index).read_unaligned();
            let text = |text: PWSTR| if text.is_null() { String::new() } else { text.to_string().unwrap_or_default() };
            found.push((one.AncestorLevel, one.VirtualStorageType.DeviceId, text(one.HostVolumeName), text(one.DependentVolumeRelativePath)));
        }
    }
    found.sort_by_key(|(level, ..)| *level);
    let place = |volume: &str, path: &str| {
        let root = super::mounts(volume).into_iter().next().unwrap_or_else(|| volume.to_string());
        format!("{}\\{}", root.trim_end_matches('\\'), path.trim_start_matches('\\'))
    };
    let files: Vec<(u32, String)> = found.into_iter().filter(|(.., path)| !path.is_empty()).map(|(_, kind, volume, path)| (kind, place(&volume, &path))).collect();
    backing_lines(&files)
}

/// O primeiro é o arquivo do disco; os outros, os discos virtuais em que ele próprio está.
fn backing_lines(files: &[(u32, String)]) -> Vec<Line> {
    let one = |(index, (kind, path)): (usize, &(u32, String))| {
        let kind = match kind {
            1 => "imagem de CD ou DVD (ISO)",
            2 => "disco virtual VHD",
            3 => "disco virtual VHDX",
            4 => "conjunto de discos virtuais (VHD Set)",
            _ => "",
        };
        let name = if index == 0 { "Arquivo por trás".to_string() } else { format!("Arquivo por trás, nível {}", index + 1) };
        Line { icon: path.clone(), ..line(name, path, kind) }
    };
    files.iter().enumerate().map(one).collect()
}

fn change_journal(d: &[u8]) -> Option<Line> {
    let (first, next, most) = (u64_at(d, 8), u64_at(d, 16), u64_at(d, 40));
    (d.len() >= 56 && most > 0 && next >= first && next < 1 << 62).then(|| line("Diário de alterações (USN)", space((next - first) as f64), format!("cresce até {}; é por ele que a busca e as cópias de segurança sabem o que mudou", space(most as f64))))
}

fn refs_lines(d: &[u8]) -> Vec<Line> {
    let (major, minor) = (u32_at(d, 4), u32_at(d, 8));
    if d.len() < 72 || !(1..=9).contains(&major) || minor > 99 {
        return Vec::new();
    }
    let mut out = vec![line("Versão do ReFS", format!("{major}.{minor}"), "")];
    // No Windows 10 em diante a resposta diz como ele confere as próprias tabelas.
    let kind = match crate::sensors::u16_at(d, 80) {
        1 => "CRC-32",
        2 => "CRC-64",
        3 => "ECC",
        4 => "SHA-256",
        _ => "",
    };
    if d.len() >= 82 && !kind.is_empty() {
        out.push(line("Conferência das tabelas", kind, "o ReFS percebe e corrige a tabela estragada"));
    }
    out
}

fn kept_state(flags: u32) -> Vec<Line> {
    let mut out = Vec::new();
    if flags & 0x2000 != 0 {
        out.push(line("Unidade de desenvolvimento", "Sim", if flags & 0x4000 != 0 { "confiável: o antivírus a confere depois, sem segurar os programas" } else { "não marcada como confiável: o antivírus a trata como as outras" }));
    }
    if flags & 1 != 0 {
        out.push(line("Nomes curtos (8.3)", "Desligado", "neste volume; programas muito antigos podem precisar deles"));
    }
    out
}

// --- Arquivos de paginação ----------------------------------------------------------------------

/// Um arquivo de paginação: o caminho ("c:\\pagefile.sys"), o tamanho, o uso e o maior uso.
pub struct PageFile {
    pub path: String,
    pub size: u64,
    pub used: u64,
    pub peak: u64,
}

pub fn page_files() -> Vec<PageFile> {
    unsafe extern "system" fn each(context: *mut core::ffi::c_void, info: *mut ENUM_PAGE_FILE_INFORMATION, path: PCWSTR) -> BOOL {
        // SAFETY: `context` é o vetor passado logo abaixo, vivo durante a chamada; o resto é do Windows.
        unsafe {
            let page = 4096;
            let (info, path) = (&*info, path.to_string().unwrap_or_default());
            let path = path.trim_start_matches("\\??\\").to_string();
            (*(context as *mut Vec<PageFile>)).push(PageFile { path, size: info.TotalSize as u64 * page, used: info.TotalInUse as u64 * page, peak: info.PeakUsage as u64 * page });
        }
        BOOL::from(true)
    }
    let mut out: Vec<PageFile> = Vec::new();
    let _ = unsafe { K32EnumPageFilesW(Some(each), &mut out as *mut _ as *mut core::ffi::c_void) };
    out
}

/// O que se diz do uso, ao lado do tamanho.
pub fn page_file_text(files: &[PageFile], path: &str) -> Option<String> {
    let file = files.iter().find(|file| file.size > 0 && file.path.eq_ignore_ascii_case(path))?;
    Some(format!("em uso {} ({}); o maior uso foi {}", space(file.used as f64), percent_text(file.used as f64 * 100.0 / file.size as f64), space(file.peak as f64)))
}

// --- As regras do Windows --------------------------------------------------------------------------

/// As regras gerais, que valem para todos os volumes. Só aparece o que foi escolhido ou
/// que tem um padrão conhecido.
pub fn rules() -> Vec<Line> {
    const FILES: &str = "SYSTEM\\CurrentControlSet\\Control\\FileSystem";
    const MEMORY: &str = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management";
    let files = Key::open(HKEY_LOCAL_MACHINE, FILES, KEY_WOW64_64KEY);
    let memory = Key::open(HKEY_LOCAL_MACHINE, MEMORY, KEY_WOW64_64KEY);
    let (Some(files), Some(memory)) = (files, memory) else { return Vec::new() };
    rule_lines(|name| files.dword(name).or_else(|| memory.dword(name)), &memory.text("PagingFiles"))
}

fn rule_lines(value: impl Fn(&str) -> Option<u32>, paging: &str) -> Vec<Line> {
    let on = |on: bool| if on { "Ligado" } else { "Desligado" };
    let trims = value("DisableDeleteNotification").unwrap_or(0) == 0;
    let mut out = vec![line("Aviso ao SSD do que foi apagado (TRIM)", on(trims), if trims { "nos volumes NTFS" } else { "nos volumes NTFS: o SSD fica mais lento com o uso" })];
    if let Some(off) = value("RefsDisableDeleteNotification") {
        out.push(line("Aviso do que foi apagado, no ReFS", on(off == 0), ""));
    }
    if let Some(state) = value("NtfsDisableLastAccessUpdate") {
        // O bit de cima só diz que o valor é da época em que o Windows passou a escolher.
        let who = if state & 2 != 0 { "escolha do próprio Windows" } else { "escolha gravada no registro" };
        out.push(line("Gravar a data do último acesso", yes_no(state & 1 == 0), who));
    }
    let short = match value("NtfsDisable8dot3NameCreation") {
        Some(0) => "Em todos os volumes",
        Some(1) => "Em nenhum volume",
        Some(2) => "Cada volume decide",
        Some(3) => "Só no volume do Windows",
        _ => "",
    };
    if !short.is_empty() {
        out.push(line("Criar nomes curtos (8.3)", short, "PROGRA~1 e afins, para programas muito antigos"));
    }
    out.push(line("Caminhos com mais de 260 letras", yes_no(value("LongPathsEnabled") == Some(1)), "só nos programas que os aceitam"));
    if value("NtfsMemoryUsage") == Some(2) {
        out.push(line("Memória do NTFS", "Aumentada", "mais RAM para as tabelas de arquivos"));
    }
    if value("NtfsEncryptPagingFile") == Some(1) {
        out.push(line("Arquivo de paginação criptografado", "Sim", ""));
    }
    if value("ClearPageFileAtShutdown") == Some(1) {
        out.push(line("Limpar a paginação ao desligar", "Sim", "o desligamento demora mais"));
    }
    // "C:\\pagefile.sys 0 0": zero é o tamanho que o Windows escolhe.
    let sizes: Vec<String> = paging
        .split(", ")
        .filter_map(|file| {
            let mut parts = file.rsplitn(3, ' ');
            let (most, least, path) = (parts.next()?.parse::<u64>().ok()?, parts.next()?.parse::<u64>().ok()?, parts.next()?);
            Some(if most == 0 { format!("{path}: o Windows escolhe o tamanho") } else { format!("{path}: de {} a {} MB", thousands(least), thousands(most)) })
        })
        .collect();
    let automatic = paging.contains("?:");
    if automatic || !sizes.is_empty() || paging.is_empty() {
        out.push(line("Arquivos de paginação", if paging.is_empty() { "Nenhum".to_string() } else if automatic { "Automático".to_string() } else { sizes.len().to_string() }, if automatic { String::new() } else { sizes.join(" · ") }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn bitlocker_por_dentro() {
        let on = cipher_text(Some(1), Some(100), Some(6), "1", &["TPM", "chave de recuperação"]);
        assert_eq!((on.0, on.1.as_str()), ("Ligado", "100 % criptografado · XTS-AES de 128 bits · abre com: TPM, chave de recuperação"));
        assert_eq!(cipher_text(Some(0), Some(0), Some(0), "0", &[]), ("Desligado", String::new()));
        assert_eq!([cipher_text(Some(1), None, None, "0", &[]).0, cipher_text(None, None, None, "2", &[]).0, cipher_text(Some(2), None, None, "0", &[]).0, cipher_text(None, None, None, "", &[]).0], ["Suspenso", "Bloqueado", "Criptografando", ""]);
        // O que o Explorer distingue vale mais; sem nada a dizer, não há linha.
        let cipher = Cipher { volume: String::new(), state: "Suspenso", detail: "x".into() };
        assert_eq!([cipher.line(Some(WAITING)).unwrap().value, cipher.line(None).unwrap().value], [WAITING, "Suspenso"]);
        assert!(Cipher { state: "", ..cipher }.line(None).is_none());
    }

    #[test]
    fn copias_de_sombra() {
        const ID: &str = "Volume{1111aaaa-0000-0000-0000-000000000000}";
        let stores = [
            row(&[("Volume", &format!("Win32_Volume.DeviceID=\"\\\\\\\\?\\\\{ID}\\\\\"")), ("UsedSpace", "12670153523"), ("AllocatedSpace", "13958643712"), ("MaxSpace", "26843545600")]),
            row(&[("Volume", "nada"), ("UsedSpace", "1")]),
        ];
        let copies = [row(&[("VolumeName", &format!("\\\\?\\{ID}\\")), ("InstallDate", "20261220080000.000000-180")]), row(&[("VolumeName", &format!("\\\\?\\{ID}\\")), ("InstallDate", "20261202080000.000000-180")])];
        let found = shadow_lines(&stores, &copies);
        assert_eq!((found.len(), found[0].0.as_str()), (1, ID.to_lowercase().as_str()));
        assert_eq!(found[0].1.detail, "2 cópias · reservados 13,0 GB · o limite é 25,0 GB · a mais antiga de 02/12/2026");
        assert_eq!((day("2026"), day("abcdefgh")), (None, None));
    }

    #[test]
    fn respostas_do_volume() {
        let journal: Vec<u8> = [7u64, 1 << 20, 33 << 20, 0, u64::MAX >> 1, 32 << 20, 8 << 20].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(change_journal(&journal).unwrap().value, "32,0 MB");
        assert!(change_journal(&journal[..40]).is_none() && change_journal(&[0; 56]).is_none());
        let mut refs = vec![0u8; 160];
        (refs[0], refs[4], refs[8], refs[80]) = (160, 3, 14, 2);
        let l = refs_lines(&refs);
        assert_eq!((l[0].value.as_str(), l[1].value.as_str()), ("3.14", "CRC-64"));
        assert!(refs_lines(&[0; 160]).is_empty() && refs_lines(&refs[..60]).is_empty());
        assert_eq!([kept_state(0).len(), kept_state(0x6001).len()], [0, 2]);
    }

    #[test]
    fn caminho_direto_e_arquivo_por_tras() {
        let reply = |flags: u8, status: u32, driver: &str, reason: &str| {
            let mut d = vec![0u8; 352];
            (d[0], d[4]) = (3, flags);
            d[24..28].copy_from_slice(&status.to_le_bytes());
            for (at, text) in [(28, driver), (94, reason)] {
                let words: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
                d[at..at + 2].copy_from_slice(&(text.len() as u16).to_le_bytes());
                d[at + 2..at + 2 + words.len()].copy_from_slice(&words);
            }
            direct_text(&d).unwrap()
        };
        assert_eq!(reply(8, 0, "", "").value, "Sim");
        let no = reply(0, 0xC000_0001, "wof.sys", "The filter does not support it.");
        assert_eq!((no.value.as_str(), no.detail.as_str()), ("Não", "quem impede é o wof.sys: The filter does not support it."));
        assert_eq!(reply(9, 0xC000_0001, "fvevol.sys", "").value, "Em parte");
        let mut cached = vec![0u8; 352];
        cached[0] = 3;
        cached[24..28].copy_from_slice(&STATUS_NOT_SUPPORTED_WITH_CACHED_HANDLE.0.to_le_bytes());
        assert!(direct_text(&cached).is_none());
        assert!(direct_text(&[0; 352]).is_none() && direct_text(&[3]).is_none());
        let lines = backing_lines(&[(3, "D:\\a.vhdx".into()), (2, "C:\\b.vhd".into())]);
        assert_eq!((lines[0].value.as_str(), lines[0].icon.as_str(), lines[1].item.as_str()), ("D:\\a.vhdx", "D:\\a.vhdx", "Arquivo por trás, nível 2"));
        assert!(size_of::<STORAGE_DEPENDENCY_INFO>() >= 8 + size_of::<STORAGE_DEPENDENCY_INFO_TYPE_2>());
    }

    #[test]
    fn regras_do_sistema_de_arquivos() {
        let chosen = |list: &'static [(&str, u32)]| move |name: &str| list.iter().find(|(known, _)| *known == name).map(|(_, value)| *value);
        let text = |lines: Vec<Line>| lines.into_iter().map(|l| l.value).collect::<Vec<_>>();
        assert_eq!(text(rule_lines(chosen(&[]), "?:\\pagefile.sys")), ["Ligado", "Não", "Automático"]);
        let all = rule_lines(chosen(&[("DisableDeleteNotification", 1), ("NtfsDisableLastAccessUpdate", 0x8000_0003), ("NtfsDisable8dot3NameCreation", 2), ("LongPathsEnabled", 1), ("ClearPageFileAtShutdown", 1)]), "C:\\pagefile.sys 1024 4096, D:\\pagefile.sys 0 0");
        assert_eq!(all.last().unwrap().detail, "C:\\pagefile.sys: de 1.024 a 4.096 MB · D:\\pagefile.sys: o Windows escolhe o tamanho");
        assert_eq!(text(all), ["Desligado", "Não", "Cada volume decide", "Sim", "Sim", "2"]);
    }

    /// Só lê; o Windows sempre responde às regras.
    #[test]
    fn volumes_desta_maquina() {
        for l in rules() {
            println!("{} = {} ({})", l.item, l.value, l.detail);
        }
        for file in page_files() {
            println!("{} {} {:?}", file.path, file.size, page_file_text(std::slice::from_ref(&file), &file.path));
        }
        println!("{} volumes cifráveis, {} com cópias", ciphers().len(), shadows().len());
    }
}
