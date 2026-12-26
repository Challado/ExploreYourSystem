//! A página Informações adicionais: o Windows, o computador, as pastas, as fontes, o som, as
//! impressoras, os componentes e o que já falhou. Cada parte se lê numa thread própria
//! (`facts`): a ativação ou uma impressora de rede demoram, e o resto não espera por elas.

mod faults;
mod media;
pub use media::device_name;
pub use setup::language_name;
mod printers;
mod programs;
mod setup;
mod system;

use std::time::Duration;

use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
use windows::core::PCWSTR;

use crate::facts::{Entry, HOUR, Line, ONCE, Page, Part, Place, joined, line, local, under};
use crate::metrics::Metrics;
use crate::person;
use crate::sections::{Data, Key, Row, Step, expand, reg_text};
use crate::ui::wide;

pub const WINDOWS: Place = ("Sistema", "Windows");
pub const ACTIVATION: Place = ("Sistema", "Ativação");
pub const COMPUTER: Place = ("Sistema", "Computador");
pub const BIOS: Place = ("Sistema", "BIOS");
pub const BOOT: Place = ("Sistema", "Partida");
pub const MENU: Place = ("Sistema", "Menu de partida");
pub const SLEEP: Place = ("Suspensão", "A última");
pub const HOLDERS: Place = ("Suspensão", "Quem impede");
pub const TIMERS: Place = ("Suspensão", "Despertadores marcados");
pub const WAKERS: Place = ("Suspensão", "Aparelhos que podem acordar o computador");
pub const CLOCK: Place = ("Sistema", "Relógio");
pub const PAGING: Place = ("Sistema", "Arquivos de paginação");
pub const RESTORE: Place = ("Sistema", "Pontos de restauração");
pub const RECOVERY: Place = ("Sistema", "Ambiente de recuperação");
pub const FORMER: Place = ("Sistema", "Versões anteriores");
pub const CLOUD: Place = ("Sistema", "Conta de trabalho ou escola");
pub const DIAGNOSTICS: Place = ("Sistema", "Dados de diagnóstico");
pub const STABILITY: Place = ("Falhas", "Estabilidade");
pub const STOPS: Place = ("Falhas", "Telas azuis");
pub const CRASHED: Place = ("Falhas", "Programas que falharam");
pub const SERVICES: Place = ("Falhas", "Serviços que falharam");
pub const DUMPS: Place = ("Falhas", "Arquivos de memória");
pub const REPORTS: Place = ("Falhas", "Relatórios de erro");
pub const WRITES: Place = ("Falhas", "O que uma tela azul grava");
const FORMATS: Place = ("Regional", "Formatos");
const PAGES: Place = ("Regional", "Páginas de código");
pub const LANGUAGES: Place = ("Regional", "Idiomas instalados");
const KEYBOARDS: Place = ("Regional", "Layouts de teclado");
const FOLDERS: Place = ("Pastas", "Do sistema");
const PERSONAL: Place = ("Pastas", "Do usuário");
const SHARES: Place = ("Pastas", "Compartilhadas");
const DRIVES: Place = ("Unidades", "");
pub const BIN: Place = ("Lixeira", "");
const USER_VARIABLES: Place = ("Variáveis de ambiente", "Do usuário");
const ENVIRONMENT: Place = ("Variáveis de ambiente", "Do sistema");
const SESSION_VARIABLES: Place = ("Variáveis de ambiente", "Da sessão");
const FONTS: Place = ("Fontes instaladas", "Do sistema");
const OWN_FONTS: Place = ("Fontes instaladas", "Do usuário");
pub const CARDS: Place = ("Áudio e vídeo", "Placas de vídeo");
pub const PLAYBACK: Place = ("Áudio e vídeo", "Saídas de som");
pub const RECORDING: Place = ("Áudio e vídeo", "Entradas de som");
pub const SESSIONS: Place = ("Áudio e vídeo", "Programas usando o som");
pub const SOUND: Place = ("Áudio e vídeo", "Dispositivos de som");
pub const CODECS: Place = ("Áudio e vídeo", "Codecs");
pub const CODECS_32: Place = ("Áudio e vídeo", "Codecs de 32 bits");
pub const PRINTERS: Place = ("Impressoras", "");
pub const COMPONENTS: Place = ("Componentes", "");
pub const FEATURES: Place = ("Recursos do Windows", "");
pub const DEFAULTS: Place = ("Programas padrão", "");
pub const MACHINES: Place = ("Máquinas virtuais", "");
const KNOWN_DLLS: Place = ("DLLs conhecidas", "");
const ODBC: Place = ("Drivers ODBC", "");

/// Na ordem em que aparecem.
const ORDER: [Place; 52] = [
    WINDOWS, ACTIVATION, COMPUTER, BIOS, BOOT, MENU, CLOCK, PAGING, RESTORE, RECOVERY, FORMER, CLOUD, DIAGNOSTICS, SLEEP, HOLDERS, TIMERS, WAKERS, STABILITY, STOPS, CRASHED, SERVICES, DUMPS, REPORTS, WRITES, FORMATS, PAGES, LANGUAGES, KEYBOARDS, FOLDERS, PERSONAL, SHARES,
    DRIVES, BIN, USER_VARIABLES, ENVIRONMENT, SESSION_VARIABLES, FONTS, OWN_FONTS, CARDS, PLAYBACK, RECORDING, SESSIONS, SOUND, CODECS, CODECS_32, PRINTERS, COMPONENTS, FEATURES, DEFAULTS, MACHINES, KNOWN_DLLS, ODBC,
];

static PAGE: Page = Page::new(
    "info",
    &ORDER,
    &[
        Part { places: &[WINDOWS, COMPUTER, BIOS], every: Duration::from_secs(60), read: system::identity },
        Part { places: &[SLEEP, PAGING], every: Duration::from_secs(5), read: system::moment },
        Part { places: &[HOLDERS, TIMERS], every: Duration::from_secs(20), read: crate::awake::holders },
        Part { places: &[WAKERS], every: Duration::from_secs(60), read: crate::awake::wakers },
        Part { places: &[CLOCK], every: Duration::from_secs(30), read: system::clock },
        Part { places: &[ACTIVATION], every: ONCE, read: system::activation },
        Part { places: &[BOOT, MENU], every: HOUR, read: system::boot },
        Part { places: &[RESTORE], every: HOUR, read: system::restore },
        Part { places: &[RECOVERY, FORMER, DIAGNOSTICS, LANGUAGES], every: HOUR, read: setup::all },
        Part { places: &[CLOUD], every: HOUR, read: setup::cloud },
        Part { places: &[BIN], every: HOUR, read: setup::bins },
        Part { places: &[STABILITY], every: ONCE, read: faults::stability },
        Part { places: &[STOPS, DUMPS, CRASHED, SERVICES, WRITES], every: Duration::from_secs(600), read: faults::recorded },
        Part { places: &[REPORTS], every: HOUR, read: faults::reports },
        Part { places: &[FORMATS, PAGES, KEYBOARDS], every: HOUR, read: regional },
        Part { places: &[FOLDERS, PERSONAL, USER_VARIABLES, ENVIRONMENT, SESSION_VARIABLES], every: HOUR, read: places },
        Part { places: &[SHARES], every: Duration::from_secs(60), read: shares },
        Part { places: &[DRIVES], every: HOUR, read: drives },
        Part { places: &[FONTS, OWN_FONTS], every: HOUR, read: fonts },
        Part { places: &[CARDS, SOUND], every: HOUR, read: media::cards },
        Part { places: &[PLAYBACK, RECORDING], every: Duration::from_secs(5), read: media::endpoints },
        Part { places: &[SESSIONS], every: Duration::from_secs(5), read: crate::sound::lines },
        Part { places: &[CODECS, CODECS_32, KNOWN_DLLS, ODBC], every: ONCE, read: files },
        Part { places: &[PRINTERS], every: Duration::from_secs(30), read: printers::all },
        Part { places: &[COMPONENTS, DEFAULTS], every: HOUR, read: programs::installed },
        Part { places: &[MACHINES], every: Duration::from_secs(30), read: programs::machines },
        Part { places: &[FEATURES], every: ONCE, read: programs::features },
    ],
);

pub fn section(_: &Metrics) -> Data {
    PAGE.show()
}

pub fn invalidate() {
    PAGE.invalidate();
}

/// Na árvore: as unidades pelo tipo e as fontes pela família.
pub fn steps(row: &Row) -> Vec<Step> {
    let name = row.cells.first().map_or("", String::as_str);
    let value = row.cells.get(1).map_or("", String::as_str);
    if name.ends_with(":\\") {
        return vec![Step::several(name.bytes().next().unwrap_or(0) as usize, value)];
    }
    match font_family(name) {
        Some(family) if row.icon.to_lowercase().contains("\\fonts\\") => vec![Step::many(family)],
        _ => Vec::new(),
    }
}

/// A família de uma fonte do registro: "Arial Bold Italic (TrueType)" → "Arial".
fn font_family(name: &str) -> Option<String> {
    const STYLES: [&str; 24] = [
        "Regular", "Bold", "Italic", "Oblique", "Light", "Semilight", "Demilight", "Semibold", "Demibold", "Medium", "Black", "Heavy", "Thin", "Extralight", "Extrabold", "Ultralight", "Ultrabold", "Condensed", "Narrow", "Semi", "Extra", "Ultra", "Demi",
        "Book",
    ];
    let name = name.split(" (").next()?;
    // Um arquivo com várias famílias: "MS Gothic & MS PGothic".
    let mut words: Vec<&str> = name.split(" & ").next()?.split(' ').filter(|word| !word.is_empty()).collect();
    while words.len() > 1 && words.last().is_some_and(|last| last.parse::<u32>().is_ok() || STYLES.iter().any(|style| style.eq_ignore_ascii_case(last))) {
        words.pop();
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// Os valores de texto de uma chave, em ordem alfabética do nome.
pub fn listed(key: Option<Key>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = key.map_or(Vec::new(), |key| key.values().into_iter().map(|(name, kind, data)| (name, reg_text(kind, &data))).collect());
    out.sort_by_key(|(name, _)| name.to_lowercase());
    out
}

fn windows_folder() -> String {
    std::env::var("SystemRoot").unwrap_or_default()
}

// --- Regional ----------------------------------------------------------------------------

fn regional() -> Vec<Entry> {
    let international = r"Control Panel\International";
    let mut out: Vec<Entry> = under(
        FORMATS,
        [
            ("Localidade", "LocaleName"),
            ("Idioma", "sLanguage"),
            ("País", "sCountry"),
            ("Data abreviada", "sShortDate"),
            ("Data por extenso", "sLongDate"),
            ("Hora", "sTimeFormat"),
            ("Separador decimal", "sDecimal"),
            ("Separador de milhar", "sThousand"),
            ("Símbolo da moeda", "sCurrency"),
        ]
        .map(|(label, name)| line(label, person::value(international, name), "")),
    );
    let measure = match person::value(international, "iMeasure").as_str() {
        "0" => "Métrico",
        "1" => "Americano",
        _ => "",
    };
    out.extend(under(FORMATS, [line("Sistema de medidas", measure, "")]));
    let mut name = [0u16; 85];
    // SAFETY: funções sem efeito, que só devolvem números ou escrevem no nosso espaço.
    let (ansi, oem, length) = unsafe { (windows::Win32::Globalization::GetACP(), windows::Win32::Globalization::GetOEMCP(), windows::Win32::Globalization::GetSystemDefaultLocaleName(&mut name)) };
    let system = String::from_utf16_lossy(name.get(..(length as usize).saturating_sub(1)).unwrap_or_default());
    out.extend(under(
        PAGES,
        [
            line("Programas sem Unicode", ansi, if ansi == 65001 { "UTF-8" } else { "a página errada troca os acentos dos programas antigos" }),
            line("Prompt de comando", oem, ""),
            line("Localidade do sistema", system, "a dos programas sem Unicode"),
        ],
    ));
    // Na ordem em que o Windows os carrega.
    let mut layouts = listed(person::key(r"Keyboard Layout\Preload"));
    layouts.sort_by_key(|(order, _)| order.parse::<u32>().unwrap_or(u32::MAX));
    for (order, id) in layouts {
        // O usuário pode ter trocado o layout de um idioma por outro.
        let substitute = person::value(r"Keyboard Layout\Substitutes", &id);
        let actual = if substitute.is_empty() { id.clone() } else { substitute };
        let key = local(&format!(r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{actual}"));
        let (name, file) = key.map_or(Default::default(), |key| (key.text("Layout Text"), key.text("Layout File")));
        let path = if file.is_empty() { String::new() } else { format!("{}\\System32\\{file}", windows_folder()) };
        out.extend(under(KEYBOARDS, [line(format!("Layout {order}"), if name.is_empty() { id.clone() } else { name }, id).at(path)]));
    }
    out
}

// --- Pastas e variáveis --------------------------------------------------------------------

fn environment(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

const MACHINE_VARIABLES: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

fn places() -> Vec<Entry> {
    let windows = windows_folder();
    // Num programa de 32 bits, `ProgramFiles` é a pasta dos de 32.
    let programs = Some(environment("ProgramW6432")).filter(|path| !path.is_empty()).unwrap_or_else(|| environment("ProgramFiles"));
    let folder = |label: &str, path: String| line(label, path.trim_end_matches('\\'), "").at(path.trim_end_matches('\\'));
    let mut out = under(
        FOLDERS,
        [
            folder("Windows", windows.clone()),
            folder("Sistema", format!("{windows}\\System32")),
            folder("Arquivos de Programas", programs),
            folder("Arquivos de Programas (x86)", environment("ProgramFiles(x86)")),
            folder("Dados de programas", environment("ProgramData")),
            folder("Público", environment("PUBLIC")),
        ],
    );
    let own = |name: &str| person::folder(name).map_or(String::new(), |path| path.to_string_lossy().into_owned());
    let temporary = person::expand("%TEMP%");
    out.extend(under(
        PERSONAL,
        [
            folder("Perfil do usuário", person::profile()),
            folder("Dados de aplicativos", own("AppData")),
            folder("Dados de aplicativos (local)", own("Local AppData")),
            folder("Temporários", if temporary.contains('%') { String::new() } else { temporary }),
            folder("Área de trabalho", own("Desktop")),
            folder("Documentos", own("Personal")),
            folder("Downloads", own("{374DE290-123F-4565-9164-39C4925E467B}")),
            folder("Imagens", own("My Pictures")),
            folder("Músicas", own("My Music")),
            folder("Vídeos", own("My Video")),
            folder("Menu Iniciar ▸ Programas", own("Programs")),
            folder("Inicializar", own("Startup")),
        ],
    ));
    out.extend(variables());
    out
}

/// De onde vem cada variável: do usuário, do sistema ou só desta sessão.
fn variables() -> Vec<Entry> {
    let of_user = listed(person::key("Environment"));
    let of_system = listed(local(MACHINE_VARIABLES));
    let mut all: Vec<(String, String)> = if crate::elevate::owner().is_some() {
        // As deste processo são da conta que o elevou: as de quem usa vêm do registro.
        let volatile = listed(person::key("Volatile Environment"));
        let own: Vec<(String, String)> = of_user.iter().map(|(name, value)| (name.clone(), person::expand(value))).chain(volatile).collect();
        let shared = of_system.iter().filter(|(name, _)| !own.iter().any(|(known, _)| known.eq_ignore_ascii_case(name))).map(|(name, value)| (name.clone(), person::expand(value)));
        shared.chain(own.iter().cloned()).collect()
    } else {
        std::env::vars_os().map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned())).collect()
    };
    all.sort_by_key(|(name, _)| name.to_lowercase());
    let knows = |list: &[(String, String)], name: &str| list.iter().any(|(known, _)| known.eq_ignore_ascii_case(name));
    all.into_iter()
        .flat_map(|(name, value)| {
            // O Path é a soma dos dois; no mais, o do usuário vale sobre o do sistema.
            let place = match () {
                () if knows(&of_user, &name) && !name.eq_ignore_ascii_case("path") => USER_VARIABLES,
                () if knows(&of_system, &name) => ENVIRONMENT,
                () => SESSION_VARIABLES,
            };
            under(place, [line(name, value, "")])
        })
        .collect()
}

/// As pastas que este computador oferece na rede, da mesma fonte da página Rede.
fn shares() -> Vec<Entry> {
    under(SHARES, crate::network::shared_folders().into_iter().map(|(name, path, detail)| {
        let file = if path.contains(":\\") { path.clone() } else { String::new() };
        line(name, path, detail).at(file)
    }))
}

// --- Unidades ---------------------------------------------------------------------------------

fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64).replace('.', ",")
}

/// O tipo, o sistema de arquivos, o rótulo e o espaço de uma unidade ("C:\").
fn drive(root: &str) -> Line {
    let path = wide(root);
    let kind = match unsafe { GetDriveTypeW(PCWSTR(path.as_ptr())) } {
        2 => "Removível",
        3 => "Disco local",
        4 => "Rede",
        5 => "CD/DVD",
        6 => "Disco em memória",
        _ => "Desconhecida",
    };
    let (mut label, mut system) = ([0u16; 64], [0u16; 32]);
    let mut parts = Vec::new();
    let text = |buf: &[u16]| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
    if unsafe { GetVolumeInformationW(PCWSTR(path.as_ptr()), Some(&mut label), None, None, None, Some(&mut system)) }.is_ok() {
        parts.extend([text(&system), text(&label)]);
    }
    if let Some((free, total)) = crate::extras::free_space(root) {
        parts.push(format!("{} livres de {}", gigabytes(free), gigabytes(total)));
    }
    line(root, kind, joined(parts)).at(root)
}

fn drives() -> Vec<Entry> {
    let mask = unsafe { GetLogicalDrives() };
    let roots: Vec<String> = (0..26u8).filter(|letter| mask & (1 << letter) != 0).map(|letter| format!("{}:\\", (b'A' + letter) as char)).collect();
    // Uma unidade de rede fora do ar demora, e as outras não esperam por ela.
    let lines: Vec<Line> = std::thread::scope(|scope| roots.iter().map(|root| scope.spawn(|| drive(root))).collect::<Vec<_>>().into_iter().filter_map(|thread| thread.join().ok()).collect());
    under(DRIVES, lines)
}

// --- Fontes e arquivos do sistema ----------------------------------------------------------------

fn fonts() -> Vec<Entry> {
    const PATH: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
    let folder = format!("{}\\Fonts\\", windows_folder());
    let of = |place: Place, key: Option<Key>| {
        under(
            place,
            listed(key).into_iter().map(|(name, file)| {
                let path = if file.contains('\\') { file.clone() } else { format!("{folder}{file}") };
                line(name, file, "").at(path)
            }),
        )
    };
    let mut out = of(FONTS, local(PATH));
    out.extend(of(OWN_FONTS, person::key(PATH)));
    out
}

/// A versão e a empresa de cada arquivo, no detalhe da linha dele.
fn described(place: Place, lines: Vec<Line>) -> Vec<Entry> {
    let paths: Vec<&str> = lines.iter().map(|l| l.file.as_str()).collect();
    let infos = crate::process::file_infos(&paths);
    let lines: Vec<Line> = lines.iter().zip(infos).map(|(l, info)| Line { detail: joined([l.detail.clone(), info.version, info.company]), ..l.clone() }).collect();
    under(place, lines)
}

fn files() -> Vec<Entry> {
    let windows = windows_folder();
    let codecs = |view, folder: &str| -> Vec<Line> {
        listed(Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Drivers32", view))
            .into_iter()
            .map(|(name, file)| {
                let path = if file.contains('\\') { file.clone() } else { format!("{windows}\\{folder}\\{file}") };
                line(format!("Codec {name}"), file, "").at(path)
            })
            .collect()
    };
    let mut out = described(CODECS, codecs(KEY_WOW64_64KEY, "System32"));
    out.extend(described(CODECS_32, codecs(KEY_WOW64_32KEY, "SysWOW64")));

    // As que o Windows só carrega da pasta do sistema.
    let mut dlls = listed(local(r"SYSTEM\CurrentControlSet\Control\Session Manager\KnownDLLs"));
    dlls.sort_by_key(|(_, file)| file.to_lowercase());
    let dlls = dlls.into_iter().map(|(name, file)| {
        // "DllDirectory" e afins são pastas, não DLLs.
        let path = if file.contains('\\') || file.contains('%') { String::new() } else { format!("{windows}\\System32\\{file}") };
        line(name, file, "").at(path)
    });
    out.extend(described(KNOWN_DLLS, dlls.collect()));

    // Drivers ODBC registrados, de 64 e de 32 bits.
    let mut drivers = Vec::new();
    for (view, bits) in [(KEY_WOW64_64KEY, ""), (KEY_WOW64_32KEY, " (32 bits)")] {
        let Some(key) = Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\ODBC\ODBCINST.INI\ODBC Drivers", view) else { continue };
        let mut names: Vec<String> = key.values().into_iter().map(|(name, _, _)| name).filter(|name| !name.is_empty()).collect();
        names.sort_by_key(|name| name.to_lowercase());
        // No registro de 32 bits, o `System32` escrito é o `SysWOW64` de verdade.
        let (system, narrow) = (format!("{windows}\\System32\\").to_lowercase(), format!("{windows}\\SysWOW64\\"));
        let real = |file: String| match file.get(system.len()..) {
            Some(rest) if !bits.is_empty() && file.to_lowercase().starts_with(&system) && std::path::Path::new(&narrow).is_dir() => format!("{narrow}{rest}"),
            _ => file,
        };
        for driver in names {
            let file = Key::open(HKEY_LOCAL_MACHINE, &format!(r"SOFTWARE\ODBC\ODBCINST.INI\{driver}"), view).map_or(String::new(), |key| real(expand(&key.text("Driver"))));
            drivers.push(line(format!("{driver}{bits}"), if file.is_empty() { "registrado".to_string() } else { file.clone() }, "").at(file));
        }
    }
    out.extend(described(ODBC, drivers));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(steps: Vec<Step>) -> Vec<String> {
        steps.into_iter().map(|step| step.name).collect()
    }

    fn row(cells: &[&str], icon: &str) -> Row {
        Row { key: String::new(), cells: cells.iter().map(|cell| cell.to_string()).collect(), icon: icon.to_string(), group: 0 }
    }

    #[test]
    fn niveis_das_informacoes() {
        let fonts = "C:\\Windows\\Fonts\\a.ttf";
        for (name, family) in [
            ("Arial (TrueType)", "Arial"),
            ("Arial Bold Italic (TrueType)", "Arial"),
            ("Segoe UI Semilight Italic (TrueType)", "Segoe UI"),
            ("Bold (TrueType)", "Bold"),
            ("MS Gothic & MS UI Gothic (TrueType)", "MS Gothic"),
            ("Courier 10,12,15", "Courier 10,12,15"),
        ] {
            assert_eq!(names(steps(&row(&[name, "a.ttf"], fonts))), [family]);
        }
        assert_eq!(names(steps(&row(&["D:\\", "Rede", "NTFS"], ""))), ["Rede"]);
        assert!(steps(&row(&["Versão", "24H2"], "")).is_empty());
    }

    #[test]
    fn informacoes_desta_maquina() {
        PAGE.print();
    }
}
