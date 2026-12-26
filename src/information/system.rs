//! O Windows e o computador: versão, ativação, partida, relógio, memória virtual e
//! pontos de restauração.

use std::ffi::c_void;

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Performance::{PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW};
use windows::Win32::System::ProcessStatus::{ENUM_PAGE_FILE_INFORMATION, K32EnumPageFilesW};
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
use windows::Win32::System::Time::{DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation, GetTimeZoneInformationForYear, TIME_ZONE_INFORMATION};
use windows::core::{BOOL, PCWSTR, w};

use super::{ACTIVATION, BIOS, BOOT, CLOCK, COMPUTER, MENU, PAGING, RESTORE, SLEEP, WINDOWS, environment, gigabytes};
use crate::facts::{Entry, Line, cim_time, field, filetime, joined, lasted, line, local, number, text, under, when};
use crate::perf::bytes;
use crate::sections::reg_list;
use crate::wmi;

const VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

// --- Windows e computador ------------------------------------------------------------------

/// Segundos desde 1970 → FILETIME.
fn unix(seconds: u64) -> i64 {
    (seconds * 10_000_000 + 116_444_736_000_000_000) as i64
}

/// A versão que as pessoas conhecem: "24H2"; antes da 20H2, só o número ("1909").
fn release(display: String, id: String) -> String {
    if display.is_empty() { id } else { display }
}

/// "22631.4602"; sem a revisão (o Windows 7), nada de ponto solto.
fn build(number: &str, revision: &str) -> String {
    if revision.is_empty() { number.to_string() } else { format!("{number}.{revision}") }
}

fn installation(kind: &str) -> &str {
    match kind {
        "Client" => "Windows de computador pessoal",
        "Server" => "Windows de servidor, com janelas",
        "Server Core" => "Windows de servidor, sem janelas",
        other => other,
    }
}

/// O pacote de recursos que o Windows 11 atualiza à parte, pelo nome dele entre os
/// instalados: "MicrosoftWindows.Client.CBS_1000.26100.36.0_x64__cw5n1h2txyewy".
fn experience(names: &[String]) -> String {
    let version = |name: &String| {
        let version = name.strip_prefix("MicrosoftWindows.Client.CBS_")?.split('_').next()?.to_string();
        let parts: Vec<u32> = version.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
        Some((parts, version))
    };
    names.iter().filter_map(version).max().map_or(String::new(), |(_, version)| version)
}

pub fn identity() -> Vec<Entry> {
    let get = |name: &str| text(VERSION, name);
    let own = |name: &str| local(VERSION).and_then(|key| key.dword(name)).map_or(String::new(), |value| value.to_string());
    let number = get("CurrentBuild");
    let mut product = get("ProductName");
    if number.parse::<u32>().is_ok_and(|build| build >= 22000) {
        // O registro continua dizendo "Windows 10" no Windows 11.
        product = product.replace("Windows 10", "Windows 11");
    }
    let mut windows = vec![
        line("Sistema operacional", product, installation(&get("InstallationType"))),
        line("Versão", release(get("DisplayVersion"), get("ReleaseId")), ""),
        line("Service Pack", get("CSDVersion"), ""),
        line("Compilação", build(&number, &own("UBR")), Some(get("BuildLabEx")).filter(|full| !full.is_empty()).unwrap_or_else(|| get("BuildLab"))),
        line("Edição", get("EditionID"), ""),
        line("Pacote de experiência", experience(&local(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Applications").map_or(Vec::new(), |key| key.subkeys())), "os recursos que o Windows atualiza à parte"),
        line("Canal de testes (Insider)", text(r"SOFTWARE\Microsoft\WindowsSelfHost\Applicability", "BranchName"), ""),
    ];
    if let Some(installed) = local(VERSION).and_then(|key| key.dword("InstallDate")).filter(|seconds| *seconds > 0) {
        windows.push(line("Instalado em", when(unix(installed as u64)), "a data muda a cada versão nova do Windows"));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let uptime = unsafe { GetTickCount64() } / 1000;
    if now > uptime {
        let fast = crate::facts::number(r"SYSTEM\CurrentControlSet\Control\Session Manager\Power", "HiberbootEnabled") == Some(1);
        let note = if fast { "com a inicialização rápida, só reiniciar zera esta conta, desligar não" } else { "" };
        windows.push(line("Ligado desde", when(unix(now - uptime)), joined([format!("há {}", lasted(uptime * 1000)), note.to_string()])));
    }
    windows.push(line("Proprietário registrado", get("RegisteredOwner"), ""));
    windows.push(line("Organização registrada", get("RegisteredOrganization"), ""));

    let mut out = under(WINDOWS, windows);
    out.extend(under(COMPUTER, computer()));
    let bios = |label: &str, name: &str| line(label, crate::extras::bios_value(name), "");
    out.extend(under(COMPUTER, [bios("Fabricante", "SystemManufacturer"), bios("Modelo", "SystemProductName"), bios("Placa-mãe", "BaseBoardProduct")]));
    out.extend(under(BIOS, [bios("Fabricante do BIOS", "BIOSVendor"), bios("Versão do BIOS", "BIOSVersion"), line("Data do BIOS", crate::hardware::day_first(&crate::extras::bios_value("BIOSReleaseDate")), "")]));
    out
}

fn computer() -> Vec<Line> {
    // Elevado com a senha de outra conta, o nome desta aparece ao lado.
    let (user, detail) = match crate::elevate::owner() {
        Some(_) => (crate::elevate::owner_name(), format!("este programa roda com a conta {}", crate::process::current_user())),
        None => (crate::process::current_user(), String::new()),
    };
    // A variável do processo diz "x86" num programa de 32 bits; a do sistema, não.
    let native = text(super::MACHINE_VARIABLES, "PROCESSOR_ARCHITECTURE");
    let architecture = if native.is_empty() { environment("PROCESSOR_ARCHITECTURE") } else { native };
    let logical = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    let mut out = vec![
        line("Nome do computador", environment("COMPUTERNAME"), ""),
        line("Usuário", user, detail),
        line("Arquitetura", architecture, if crate::compat::foreign() { "este programa é de 32 bits" } else { "" }),
        line("Processador", text(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").trim(), ""),
        line("Processadores lógicos", if logical > 0 { logical.to_string() } else { String::new() }, ""),
    ];
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
        out.push(line("Memória física", gigabytes(memory.ullTotalPhys), ""));
        out.push(line("Arquivo de paginação + RAM", gigabytes(memory.ullTotalPageFile), ""));
    }
    out
}

// --- Ativação ---------------------------------------------------------------------------------

/// O estado da licença, pelo número que o Windows dá.
fn license(status: &str) -> &'static str {
    match status {
        "0" => "Sem licença",
        "1" => "Ativado",
        "2" => "Prazo inicial para ativar",
        "3" => "Prazo para ativar de novo, por mudança no computador",
        "4" => "Prazo para trocar uma chave que não é original",
        "5" => "Não ativado: o Windows avisa",
        "6" => "Prazo estendido para ativar",
        _ => "",
    }
}

pub fn activation() -> Vec<Entry> {
    // A pergunta com WHERE evita que o Windows confira uma a uma as centenas de licenças.
    const QUERY: &str = "SELECT Name, Description, LicenseStatus, PartialProductKey, GracePeriodRemaining, KeyManagementServiceMachine FROM SoftwareLicensingProduct \
        WHERE ApplicationID='55c92734-d682-4d71-983e-d6ec3f16059f' AND PartialProductKey IS NOT NULL";
    let products = match wmi::query(r"root\cimv2", QUERY, 8) {
        Ok(products) => products,
        Err(error) => return under(ACTIVATION, [line("Ativação", "Não foi possível consultar", error)]),
    };
    if products.is_empty() {
        return under(ACTIVATION, [line("Ativação", "Nenhuma chave instalada", "")]);
    }
    let lines = products.iter().flat_map(|product| {
        let get = |name: &str| field(product, name);
        let state = license(get("LicenseStatus"));
        let minutes = get("GracePeriodRemaining").parse::<u64>().unwrap_or(0);
        [
            line("Ativação", state, get("Name")).alert(get("LicenseStatus") != "1"),
            line("Tipo da licença", get("Description").rsplit(", ").next().unwrap_or(""), ""),
            line("Fim da chave", get("PartialProductKey"), "só os cinco últimos caracteres"),
            line("Prazo que resta", if minutes > 0 { lasted(minutes * 60_000) } else { String::new() }, "depois disso, o Windows pede para ativar de novo"),
            line("Servidor de ativação da empresa", get("KeyManagementServiceMachine"), ""),
        ]
    });
    let mut lines = lines.collect::<Vec<_>>();
    // Só a edição: a chave que está no BIOS nunca é pedida. O Windows 7 não tem este dado.
    if let Ok(found) = wmi::query(r"root\cimv2", "SELECT OA3xOriginalProductKeyDescription FROM SoftwareLicensingService", 1) {
        let edition = found.first().map_or("", |one| field(one, "OA3xOriginalProductKeyDescription"));
        lines.push(line("Edição da chave gravada no BIOS", if edition.is_empty() { "Nenhuma chave no BIOS" } else { key_edition(edition) }, "o instalador do Windows a usa sozinho"));
    }
    under(ACTIVATION, lines)
}

/// "[4.0] Professional OEM:DM" → "Professional OEM:DM".
fn key_edition(text: &str) -> &str {
    text.strip_prefix('[').and_then(|rest| rest.split_once(']')).map_or(text, |(_, name)| name).trim()
}

// --- Partida ------------------------------------------------------------------------------------

pub fn boot() -> Vec<Entry> {
    let mut out = under(BOOT, crate::boot::lines());
    out.extend(under(MENU, crate::boot::entries()));
    out
}

// --- Memória virtual e suspensão ------------------------------------------------------------------

struct PageFile {
    path: String,
    total: u64,
    used: u64,
    peak: u64,
}

unsafe extern "system" fn page_file(context: *mut c_void, info: *mut ENUM_PAGE_FILE_INFORMATION, name: PCWSTR) -> BOOL {
    // SAFETY: `context` é o vetor de `page_files`; os outros dois, o Windows garante.
    unsafe {
        let path = name.to_string().unwrap_or_default();
        let info = &*info;
        (*(context as *mut Vec<PageFile>)).push(PageFile { path, total: info.TotalSize as u64, used: info.TotalInUse as u64, peak: info.PeakUsage as u64 });
    }
    true.into()
}

/// Como o tamanho foi escolhido, pela linha do registro: "?:\pagefile.sys" (o Windows
/// decide tudo), "C:\pagefile.sys 0 0" (só o tamanho) ou "C:\pagefile.sys 1024 4096".
fn sizing(choices: &[String], path: &str) -> String {
    if choices.iter().any(|choice| choice.starts_with("?:")) {
        return "tamanho e unidade automáticos".to_string();
    }
    let Some(choice) = choices.iter().find(|choice| choice.get(..path.len()).is_some_and(|start| start.eq_ignore_ascii_case(path))) else { return String::new() };
    match choice[path.len()..].split_whitespace().map(str::parse::<u64>).collect::<Result<Vec<_>, _>>().as_deref() {
        Ok([]) | Ok([0, ..]) => "tamanho automático".to_string(),
        Ok([low, high]) if low == high => format!("tamanho fixo: {low} MB"),
        Ok([low, high, ..]) => format!("de {low} a {high} MB"),
        _ => String::new(),
    }
}

pub fn moment() -> Vec<Entry> {
    let mut out = under(SLEEP, crate::boot::sleep());
    let mut files: Vec<PageFile> = Vec::new();
    unsafe {
        let _ = K32EnumPageFilesW(Some(page_file), (&mut files as *mut Vec<PageFile>).cast());
    }
    let memory = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
    let choices = local(memory).and_then(|key| key.values().into_iter().find(|(name, ..)| name.eq_ignore_ascii_case("PagingFiles")).map(|(_, kind, data)| reg_list(kind, &data))).unwrap_or_default();
    const PAGE: u64 = 4096;
    let lines: Vec<Line> = files
        .iter()
        .map(|file| {
            let path = file.path.trim_start_matches(r"\??\").to_string();
            let size = |pages: u64| bytes((pages * PAGE) as f64);
            let detail = joined([format!("{} em uso", size(file.used)), format!("no máximo, {}", size(file.peak)), sizing(&choices, &path)]);
            line(path.clone(), size(file.total), detail).at(path)
        })
        .collect();
    let empty = lines.is_empty();
    out.extend(under(PAGING, lines));
    if empty {
        out.extend(under(PAGING, [line("Arquivos de paginação", "Nenhum", "sem eles, a memória que falta não tem para onde ir")]));
    }
    if number(memory, "ClearPageFileAtShutdown") == Some(1) {
        out.extend(under(PAGING, [line("Apaga ao desligar", "Sim", "o desligamento demora mais")]));
    }
    out
}

// --- Relógio ----------------------------------------------------------------------------------------

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryTimerResolution(coarsest: *mut u32, finest: *mut u32, current: *mut u32) -> i32;
}

/// "-03:00", dos minutos que faltam para o horário universal.
fn offset(bias: i32) -> String {
    let minutes = bias.unsigned_abs();
    format!("{}{:02}:{:02}", if bias > 0 { "-" } else { "+" }, minutes / 60, minutes % 60)
}

/// O dia de uma mudança de horário: com o ano em zero, a regra é "o n-ésimo domingo do
/// mês" (`wDay` 5 = o último). Devolve o instante no horário local, como FILETIME.
fn change(rule: &SYSTEMTIME, year: i64) -> i64 {
    if rule.wMonth == 0 {
        return 0;
    }
    let at = |day: i64| filetime(year, rule.wMonth as i64, day, rule.wHour as i64, rule.wMinute as i64, rule.wSecond as i64);
    if rule.wYear != 0 {
        return if rule.wYear as i64 == year { at(rule.wDay as i64) } else { 0 };
    }
    const DAY: i64 = 864_000_000_000;
    // 1º de janeiro de 1601 foi uma segunda-feira.
    let weekday = (at(1) / DAY + 1) % 7;
    let mut day = 1 + (rule.wDayOfWeek as i64 - weekday).rem_euclid(7) + (rule.wDay.max(1) as i64 - 1) * 7;
    let length = [31, if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][rule.wMonth.min(12) as usize - 1];
    while day > length {
        day -= 7;
    }
    at(day)
}

/// A próxima mudança: quando, no relógio de antes dela, e se liga o horário de verão.
fn next_change(zones: &[(i64, TIME_ZONE_INFORMATION)], now: i64) -> Option<(i64, bool)> {
    let of = |(year, zone): &(i64, TIME_ZONE_INFORMATION)| [(change(&zone.DaylightDate, *year), true), (change(&zone.StandardDate, *year), false)];
    zones.iter().flat_map(of).filter(|(at, _)| *at > now).min()
}

/// "dd/mm/aaaa hh:mm" de um instante que já está no horário local.
fn local_text(time: i64) -> String {
    let minutes = time / 600_000_000;
    let days = minutes / 1440;
    // Conta os dias desde 1601 ano a ano: são poucos séculos.
    let leap = |year: i64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let (mut year, mut left) = (1601, days);
    while left >= 365 + i64::from(leap(year)) {
        left -= 365 + i64::from(leap(year));
        year += 1;
    }
    let mut month = 0;
    for length in [31, 28 + i64::from(leap(year)), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        month += 1;
        if left < length {
            break;
        }
        left -= length;
    }
    format!("{:02}/{month:02}/{year} {:02}:{:02}", left + 1, minutes / 60 % 24, minutes % 60)
}

fn zone_lines() -> Vec<Line> {
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // 0 = o fuso não tem horário de verão, 1 = fora dele, 2 = nele.
    let state = unsafe { GetDynamicTimeZoneInformation(&mut zone) };
    if state == u32::MAX {
        return Vec::new();
    }
    let wide = |data: &[u16]| String::from_utf16_lossy(&data[..data.iter().position(|&c| c == 0).unwrap_or(data.len())]);
    let bias = zone.Bias + if state == 2 { zone.DaylightBias } else { zone.StandardBias };
    let mut out = vec![line("Fuso horário", wide(&zone.TimeZoneKeyName), wide(&zone.StandardName)), line("Diferença do horário universal (UTC)", offset(bias), "")];
    let summer = match state {
        2 => "Em vigor",
        1 => "Fora da época",
        _ if zone.DynamicDaylightTimeDisabled != 0 => "Desligado",
        _ => "Este fuso não tem",
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| unix(since.as_secs())) - bias as i64 * 600_000_000;
    let this = local_text(now).get(6..10).and_then(|year| year.parse::<i64>().ok()).unwrap_or(0);
    let zones: Vec<(i64, TIME_ZONE_INFORMATION)> = [this, this + 1]
        .into_iter()
        .filter_map(|year| {
            let mut found = TIME_ZONE_INFORMATION::default();
            unsafe { GetTimeZoneInformationForYear(year as u16, Some(&zone), &mut found) }.is_ok().then_some((year, found))
        })
        .collect();
    let next = if zone.DynamicDaylightTimeDisabled != 0 { None } else { next_change(&zones, now) };
    let next = next.map_or(String::new(), |(at, starts)| if starts { format!("começa em {}", local_text(at)) } else { format!("termina em {}", local_text(at)) });
    out.push(line("Horário de verão", summer, next));
    out
}

/// A diferença entre este relógio e o servidor, em microssegundos (Windows 10 1607 em
/// diante, e só com o serviço de horário rodando).
fn drift() -> Option<f64> {
    unsafe {
        let mut query = PDH_HQUERY::default();
        if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
            return None;
        }
        let read = || {
            let mut counter = PDH_HCOUNTER::default();
            let mut value = PDH_FMT_COUNTERVALUE::default();
            let ok = PdhAddEnglishCounterW(query, w!("\\Windows Time Service\\Computed Time Offset"), 0, &mut counter) == 0
                && PdhCollectQueryData(query) == 0
                && PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut value) == 0
                && value.CStatus == 0;
            ok.then(|| value.Anonymous.doubleValue)
        };
        let found = read();
        PdhCloseQuery(query);
        found
    }
}

/// "time.windows.com,0x9 outro,0x1" → os nomes, sem os sinais.
fn servers(list: &str) -> String {
    list.split_whitespace().filter_map(|server| server.split(',').next()).filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ")
}

pub fn clock() -> Vec<Entry> {
    let mut out = zone_lines();
    let service = r"SYSTEM\CurrentControlSet\Services\W32Time";
    let parameters = format!("{service}\\Parameters");
    let start = number(service, "Start");
    let how = match text(&parameters, "Type").as_str() {
        "NTP" => "Pela Internet",
        "NT5DS" => "Pelo domínio da empresa",
        "AllSync" => "Pela Internet e pelo domínio",
        "NoSync" => "Não é acertado sozinho",
        _ => "",
    };
    out.push(line("Relógio acertado", if start == Some(4) { "Não é acertado sozinho" } else { how }, if start == Some(4) { "o serviço de horário do Windows está desativado" } else { "" }).alert(start == Some(4)));
    out.push(line("Servidor de horário", servers(&text(&parameters, "NtpServer")), ""));
    // 35 diz por quem o relógio passou a ser acertado; 37, que a hora de lá chegou.
    let filter = crate::eventlog::filter(&[("Microsoft-Windows-Time-Service", &[35, 37])], 0);
    if let Some(event) = crate::eventlog::query("System", &filter, 1).and_then(|events| events.into_iter().next()) {
        let source = event.data.iter().find(|(_, value)| value.contains('.')).map_or("", |(_, value)| value.split([',', ' ']).next().unwrap_or(""));
        out.push(line("Último servidor anotado", when(event.time), source));
    }
    if let Some(micro) = drift() {
        out.push(line("Diferença para o servidor", format!("{:.1} ms", micro / 1000.0).replace('.', ","), "a que o serviço de horário calculou por último"));
    }
    let (mut coarse, mut fine, mut now) = (0, 0, 0);
    // SAFETY: três números, que a função só preenche.
    if unsafe { NtQueryTimerResolution(&mut coarse, &mut fine, &mut now) } >= 0 && now > 0 && (now..=1_000_000).contains(&coarse) {
        let text = |units: u32| format!("{}.{:03} ms", units / 10_000, units % 10_000 / 10).replace('.', ",");
        let note = if now < coarse { "algum programa pediu um tique mais fino, o que gasta bateria" } else { "" };
        out.push(line("Tique do temporizador", text(now), joined([format!("o normal é {}", text(coarse)), format!("o mais fino, {}", text(fine)), note.to_string()])));
    }
    under(CLOCK, out)
}

// --- Pontos de restauração -----------------------------------------------------------------------------

fn restore_kind(kind: &str) -> &'static str {
    match kind {
        "0" => "instalação de programa",
        "1" => "remoção de programa",
        "10" => "instalação de driver",
        "12" => "mudança de configuração",
        "13" => "operação cancelada",
        _ => "",
    }
}

pub fn restore() -> Vec<Entry> {
    let mut out = Vec::new();
    match wmi::query(r"root\default", "SELECT Description, CreationTime, SequenceNumber, RestorePointType FROM SystemRestore", 256) {
        Ok(mut points) => {
            points.sort_by_key(|point| std::cmp::Reverse(field(point, "SequenceNumber").parse::<u32>().unwrap_or(0)));
            if points.is_empty() {
                out.push(line("Pontos de restauração", "Nenhum", "o Windows não tem para onde voltar"));
            }
            out.extend(points.iter().map(|point| line(field(point, "Description"), when(cim_time(field(point, "CreationTime"))), restore_kind(field(point, "RestorePointType")))));
        }
        // Os servidores não têm este recurso.
        Err(error) => out.push(line("Pontos de restauração", "Não foi possível consultar", error)),
    }
    let copies = wmi::query(r"root\cimv2", "SELECT InstallDate, VolumeName FROM Win32_ShadowCopy", 512).unwrap_or_default();
    if !copies.is_empty() {
        let last = copies.iter().map(|copy| cim_time(field(copy, "InstallDate"))).max().unwrap_or(0);
        out.push(line("Cópias de sombra", copies.len(), format!("a última em {}", when(last))));
    }
    for store in wmi::query(r"root\cimv2", "SELECT Volume, UsedSpace, MaxSpace FROM Win32_ShadowStorage", 64).unwrap_or_default() {
        let size = |name: &str| field(&store, name).parse::<u64>().ok();
        let Some(used) = size("UsedSpace") else { continue };
        // O maior número possível quer dizer "sem limite".
        let limit = match size("MaxSpace") {
            Some(max) if max < i64::MAX as u64 => format!("de até {}", bytes(max as f64)),
            _ => "sem limite".to_string(),
        };
        out.push(line("Espaço das cópias de sombra", bytes(used as f64), joined([limit, volume(field(&store, "Volume"))])));
    }
    under(RESTORE, out)
}

/// `Win32_Volume.DeviceID="\\\\?\\Volume{…}\\"` → a letra do volume, se tiver.
fn volume(reference: &str) -> String {
    use windows::Win32::Storage::FileSystem::GetVolumePathNamesForVolumeNameW;
    let Some(name) = reference.split('"').nth(1) else { return String::new() };
    let name = crate::ui::wide(&name.replace("\\\\", "\\"));
    let (mut paths, mut length) = ([0u16; 512], 0);
    if unsafe { GetVolumePathNamesForVolumeNameW(PCWSTR(name.as_ptr()), Some(&mut paths), &mut length) }.is_err() {
        return String::new();
    }
    String::from_utf16_lossy(&paths[..paths.iter().position(|&c| c == 0).unwrap_or(0)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_versao_do_windows() {
        assert_eq!((release("24H2".into(), "2009".into()), release(String::new(), "1909".into())), ("24H2".into(), "1909".into()));
        assert_eq!((build("7601", ""), build("22631", "4602")), ("7601".into(), "22631.4602".into()));
        let names = ["Microsoft.X_1.0.0.0_x64__a", "MicrosoftWindows.Client.CBS_1000.22700.9.0_x64__c", "MicrosoftWindows.Client.CBS_1000.26100.36.0_x64__c", "MicrosoftWindows.Client.CBS_x_x64__c"].map(String::from);
        assert_eq!((experience(&names), experience(&names[..1])), ("1000.26100.36.0".into(), String::new()));
    }

    #[test]
    fn a_chave_do_bios() {
        assert_eq!((key_edition("[4.0] Professional OEM:DM"), key_edition("Core")), ("Professional OEM:DM", "Core"));
    }

    #[test]
    fn arquivo_de_paginacao() {
        let choices = |text: &str| vec![text.to_string()];
        assert_eq!(sizing(&choices("?:\\pagefile.sys"), "C:\\pagefile.sys"), "tamanho e unidade automáticos");
        assert_eq!(sizing(&choices("c:\\pagefile.sys 0 0"), "C:\\pagefile.sys"), "tamanho automático");
        assert_eq!(sizing(&choices("c:\\pagefile.sys"), "C:\\pagefile.sys"), "tamanho automático");
        assert_eq!(sizing(&choices("c:\\pagefile.sys 1024 4096"), "C:\\pagefile.sys"), "de 1024 a 4096 MB");
        assert_eq!(sizing(&choices("c:\\pagefile.sys 2048 2048"), "C:\\pagefile.sys"), "tamanho fixo: 2048 MB");
        assert_eq!(sizing(&choices("D:\\pagefile.sys 1 2"), "C:\\pagefile.sys"), "");
    }

    #[test]
    fn horario_de_verao() {
        assert_eq!((offset(180), offset(-330), offset(0)), ("-03:00".into(), "+05:30".into(), "+00:00".into()));
        let rule = |month, week, hour| SYSTEMTIME { wMonth: month, wDay: week, wDayOfWeek: 0, wHour: hour, ..Default::default() };
        // Estados Unidos: do segundo domingo de março ao primeiro de novembro.
        assert_eq!(local_text(change(&rule(3, 2, 2), 2026)), "08/03/2026 02:00");
        assert_eq!(local_text(change(&rule(11, 1, 2), 2026)), "01/11/2026 02:00");
        // Europa: o último domingo de março e de outubro.
        assert_eq!(local_text(change(&rule(3, 5, 1), 2026)), "29/03/2026 01:00");
        assert_eq!(change(&rule(0, 0, 0), 2026), 0);
        let zone = TIME_ZONE_INFORMATION { DaylightDate: rule(3, 5, 1), StandardDate: rule(10, 5, 2), ..Default::default() };
        let next = |now| next_change(&[(2026, zone), (2027, zone)], now).map(|(at, starts)| (local_text(at), starts));
        assert_eq!(next(filetime(2026, 6, 1, 0, 0, 0)), Some(("25/10/2026 02:00".into(), false)));
        assert_eq!(next(filetime(2026, 12, 1, 0, 0, 0)), Some(("28/03/2027 01:00".into(), true)));
        assert_eq!(next_change(&[(2026, TIME_ZONE_INFORMATION::default())], 0), None);
        assert_eq!(servers("time.windows.com,0x9 a.ntp.br,0x1"), "time.windows.com, a.ntp.br");
    }
}
