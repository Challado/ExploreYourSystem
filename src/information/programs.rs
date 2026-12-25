//! Os componentes de que os programas dependem, os recursos opcionais do Windows, os
//! programas padrão e as máquinas virtuais.

use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, KEY_WOW64_64KEY};
use windows::Win32::UI::Shell::{ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR, ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME, AssocQueryStringW};
use windows::core::{PCWSTR, PWSTR};

use super::{COMPONENTS, DEFAULTS, FEATURES, MACHINES};
use crate::facts::{Entry, Line, field, joined, lasted, line, local, local_32, number, text, under};
use crate::sections::Key;
use crate::ui::wide;
use crate::{person, wmi};

/// O número que o .NET Framework 4 grava, por versão: vale a maior que não passe dele.
const FRAMEWORK: [(u32, &str); 11] =
    [(378_389, "4.5"), (378_675, "4.5.1"), (379_893, "4.5.2"), (393_295, "4.6"), (394_254, "4.6.1"), (394_802, "4.6.2"), (460_798, "4.7"), (461_308, "4.7.1"), (461_808, "4.7.2"), (528_040, "4.8"), (533_320, "4.8.1")];

fn framework(release: u32) -> &'static str {
    FRAMEWORK.iter().rfind(|(number, _)| *number <= release).map_or("4", |(_, version)| version)
}

/// Uma chave nas duas visões do registro: cada instalador escolhe a sua.
fn views(path: &str) -> impl Iterator<Item = (Key, &'static str)> {
    [(local(path), "64 bits"), (local_32(path), "32 bits")].into_iter().filter_map(|(key, bits)| Some((key?, bits)))
}

/// "10.0.1" vem depois de "9.0.2": compara os números, não o texto.
fn order(version: &str) -> Vec<u32> {
    version.split(['.', '-']).map(|part| part.parse().unwrap_or(0)).collect()
}

fn components() -> Vec<Line> {
    let mut out = Vec::new();
    const NDP: &str = r"SOFTWARE\Microsoft\NET Framework Setup\NDP";
    if let Some(release) = number(&format!("{NDP}\\v4\\Full"), "Release") {
        out.push(line(".NET Framework 4", framework(release), text(&format!("{NDP}\\v4\\Full"), "Version")));
    }
    for (name, key) in [(".NET Framework 3.5", "v3.5"), (".NET Framework 3.0", "v3.0"), (".NET Framework 2.0", "v2.0.50727")] {
        let path = format!("{NDP}\\{key}");
        if number(&path, "Install") == Some(1) {
            let pack = number(&path, "SP").filter(|pack| *pack > 0).map_or(String::new(), |pack| format!("Service Pack {pack}"));
            out.push(line(name, text(&path, "Version"), pack));
        }
    }
    // O .NET de hoje: cada parte, com todas as versões lado a lado.
    for architecture in ["x64", "arm64", "x86"] {
        let path = format!(r"SOFTWARE\dotnet\Setup\InstalledVersions\{architecture}\sharedfx");
        let names: std::collections::BTreeSet<String> = views(&path).flat_map(|(key, _)| key.subkeys()).collect();
        for name in names {
            let mut versions: Vec<String> = views(&format!("{path}\\{name}")).flat_map(|(key, _)| key.values()).map(|(version, ..)| version).filter(|version| version.starts_with(|c: char| c.is_ascii_digit())).collect();
            versions.sort_by_key(|version| std::cmp::Reverse(order(version)));
            versions.dedup();
            let label = match name.as_str() {
                "Microsoft.NETCore.App" => ".NET".to_string(),
                "Microsoft.WindowsDesktop.App" => ".NET para programas com janelas".to_string(),
                "Microsoft.AspNetCore.App" => ".NET para sites".to_string(),
                other => other.to_string(),
            };
            out.push(line(label, versions.join(", "), architecture));
        }
    }
    for architecture in ["x64", "arm64", "x86"] {
        let path = format!(r"SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\{architecture}");
        let found = views(&path).find(|(key, _)| key.dword("Installed") == Some(1)).map(|(key, _)| key.text("Version"));
        if let Some(version) = found {
            out.push(line("Visual C++ 2015 e mais novos", version.trim_start_matches('v'), architecture));
        }
    }
    let shell = |engine: &str| text(&format!(r"SOFTWARE\Microsoft\PowerShell\{engine}\PowerShellEngine"), "PowerShellVersion");
    out.push(line("PowerShell do Windows", Some(shell("3")).filter(|version| !version.is_empty()).unwrap_or_else(|| shell("1")), ""));
    let core = r"SOFTWARE\Microsoft\PowerShellCore\InstalledVersions";
    let mut newer: Vec<String> = views(core).flat_map(|(key, _)| key.subkeys()).flat_map(|id| views(&format!("{core}\\{id}")).map(|(key, _)| key.text("SemanticVersion")).collect::<Vec<_>>()).filter(|version| !version.is_empty()).collect();
    newer.sort();
    newer.dedup();
    out.extend(newer.into_iter().map(|version| line("PowerShell", version, "")));
    for (name, id) in [("Microsoft Edge", "{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}"), ("WebView2", "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}")] {
        let path = format!(r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{id}");
        let machine = views(&path).map(|(key, _)| key.text("pv")).find(|version| !version.is_empty());
        let own = Some(person::value(&path, "pv")).filter(|version| !version.is_empty());
        let detail = if machine.is_none() && own.is_some() { "só para este usuário" } else { "" };
        out.push(line(name, machine.or(own).filter(|version| version != "0.0.0.0").unwrap_or_default(), detail));
    }
    let explorer = r"SOFTWARE\Microsoft\Internet Explorer";
    let version = text(explorer, "svcVersion");
    out.push(line("Internet Explorer", if version.is_empty() { text(explorer, "Version") } else { version }, ""));
    let windows = std::env::var("SystemRoot").unwrap_or_default();
    for (name, file) in [("Windows Installer", "msi.dll"), ("Biblioteca C do Windows (UCRT)", "ucrtbase.dll")] {
        let path = format!("{windows}\\System32\\{file}");
        out.push(line(name, crate::process::file_info(&path).version.split(' ').next().unwrap_or(""), "").at(path));
    }
    out
}

pub fn installed() -> Vec<Entry> {
    let mut out = under(COMPONENTS, components());
    out.extend(under(DEFAULTS, defaults()));
    out
}

// --- Programas padrão ---------------------------------------------------------------------------

/// O que o Windows sabe de um tipo de arquivo ou de um programa registrado.
fn association(kind: ASSOCSTR, name: &str) -> String {
    let name = wide(name);
    let mut out = [0u16; 512];
    let mut length = out.len() as u32;
    let found = unsafe { AssocQueryStringW(ASSOCF_INIT_IGNOREUNKNOWN, kind, PCWSTR(name.as_ptr()), PCWSTR::null(), Some(PWSTR(out.as_mut_ptr())), &mut length) };
    if found.is_err() {
        return String::new();
    }
    String::from_utf16_lossy(&out[..out.iter().position(|&c| c == 0).unwrap_or(0)])
}

/// O programa por trás de um `ProgId`: o nome que ele declara (os da loja), senão o do executável.
fn program(id: &str) -> (String, String) {
    let declared = Key::open(HKEY_CLASSES_ROOT, &format!("{id}\\Application"), KEY_WOW64_64KEY).map_or(String::new(), |key| key.text("ApplicationName"));
    let declared = crate::facts::indirect(&declared);
    let name = if declared.is_empty() { association(ASSOCSTR_FRIENDLYAPPNAME, id) } else { declared };
    (name, association(ASSOCSTR_EXECUTABLE, id))
}

fn defaults() -> Vec<Line> {
    const WANTED: [(&str, &str); 16] = [
        ("Navegador", "https"),
        ("Correio", "mailto"),
        ("Páginas (.html)", ".html"),
        ("PDF", ".pdf"),
        ("Texto (.txt)", ".txt"),
        ("Documento (.docx)", ".docx"),
        ("Planilha (.xlsx)", ".xlsx"),
        ("Foto (.jpg)", ".jpg"),
        ("Imagem (.png)", ".png"),
        ("Música (.mp3)", ".mp3"),
        ("Vídeo (.mp4)", ".mp4"),
        ("Vídeo (.mkv)", ".mkv"),
        ("Compactado (.zip)", ".zip"),
        ("Compactado (.rar)", ".rar"),
        ("Compactado (.7z)", ".7z"),
        ("Torrent (.torrent)", ".torrent"),
    ];
    WANTED
        .iter()
        .map(|(label, what)| {
            let choice = if what.starts_with('.') { format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{what}\UserChoice") } else { format!(r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\{what}\UserChoice") };
            let chosen = person::value(&choice, "ProgId");
            // Sem escolha da pessoa vale o que está registrado para o tipo.
            let (name, file) = program(if chosen.is_empty() { what } else { &chosen });
            let detail = if chosen.is_empty() { "ninguém escolheu: vale o do Windows".to_string() } else { chosen };
            line(*label, if name.is_empty() && file.is_empty() { "Nenhum".to_string() } else if name.is_empty() { file.clone() } else { name }, detail).at(file)
        })
        .collect()
}

// --- Máquinas virtuais ------------------------------------------------------------------------------

/// `EnabledState` de uma máquina do Hyper-V.
fn state(value: &str) -> &'static str {
    match value {
        "2" => "Ligada",
        "3" => "Desligada",
        "4" => "Desligando",
        "6" | "32769" => "Salva",
        "9" | "32768" => "Em pausa",
        "10" | "32770" => "Ligando",
        "32771" => "Tirando um retrato",
        "32773" => "Salvando",
        "32774" => "Parando",
        "32776" => "Pausando",
        "32777" => "Voltando",
        _ => "",
    }
}

pub fn machines() -> Vec<Entry> {
    let mut out = Vec::new();
    // O próprio computador vem na mesma classe, com o nome dele no lugar do identificador.
    for machine in wmi::query(r"root\virtualization\v2", "SELECT Name, ElementName, EnabledState, OnTimeInMilliseconds FROM Msvm_ComputerSystem", 256).unwrap_or_default() {
        let id = field(&machine, "Name");
        if id.len() != 36 || id.matches('-').count() != 4 {
            continue;
        }
        let on = field(&machine, "OnTimeInMilliseconds").parse::<u64>().unwrap_or(0);
        out.push(line(field(&machine, "ElementName"), state(field(&machine, "EnabledState")), joined(["Hyper-V".to_string(), if on > 0 { format!("há {}", lasted(on)) } else { String::new() }])));
    }
    const LINUX: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let main = person::value(LINUX, "DefaultDistribution");
    for id in person::key(LINUX).map_or(Vec::new(), |key| key.subkeys()) {
        let Some(key) = person::key(&format!("{LINUX}\\{id}")) else { continue };
        let name = key.text("DistributionName");
        if name.is_empty() {
            continue;
        }
        let folder = key.text("BasePath").trim_start_matches(r"\\?\").to_string();
        let disk = Some(format!("{folder}\\ext4.vhdx")).filter(|path| std::fs::metadata(path).is_ok());
        let size = disk.as_ref().and_then(|path| std::fs::metadata(path).ok()).map_or(String::new(), |data| crate::perf::bytes(data.len() as f64));
        let version = format!("WSL {}", key.dword("Version").unwrap_or(1));
        out.push(line(name, version, joined([if id.eq_ignore_ascii_case(&main) { "padrão".to_string() } else { String::new() }, size, folder.clone()])).at(disk.unwrap_or(folder)));
    }
    if out.is_empty() {
        out.push(line("Máquinas virtuais", "Nenhuma", "nem do Hyper-V nem do subsistema para Linux"));
    }
    under(MACHINES, out)
}

// --- Recursos do Windows -------------------------------------------------------------------------------

pub fn features() -> Vec<Entry> {
    match wmi::query(r"root\cimv2", "SELECT Name, Caption, InstallState FROM Win32_OptionalFeature", 1024) {
        Err(error) => under(FEATURES, [line("Recursos do Windows", "Não foi possível consultar", error)]),
        Ok(rows) => {
            let mut lines: Vec<Line> = rows
                .iter()
                .filter_map(|row| {
                    let (name, caption) = (field(row, "Name"), field(row, "Caption"));
                    let (state, inside) = match field(row, "InstallState") {
                        "1" => ("Ligado", "Ligados"),
                        "2" => ("Desligado", "Desligados"),
                        "3" => ("Ausente", "Ausentes"),
                        _ => return None,
                    };
                    Some(line(if caption.is_empty() { name } else { caption }, state, if caption.is_empty() { "" } else { name }).inside(inside))
                })
                .collect();
            lines.sort_by_key(|l| (l.inside != "Ligados", l.inside == "Ausentes", l.item.to_lowercase()));
            under(FEATURES, lines)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versoes_dos_componentes() {
        assert_eq!([framework(1), framework(378_389), framework(461_814), framework(528_049), framework(533_325)], ["4", "4.5", "4.7.2", "4.8", "4.8.1"]);
        assert!(order("10.0.1") > order("9.0.11") && order("8.0.11") > order("8.0.9"));
        assert_eq!((state("2"), state("32769"), state("77")), ("Ligada", "Salva", ""));
    }
}
