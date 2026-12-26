//! O que o próprio Windows anotou, para o Histórico: partidas, desligamentos, telas azuis,
//! programas e serviços que falharam, o que se instalou e os erros dos discos. Só o NT tem o
//! registro de eventos. E o nome de um aparelho USB que chega ou sai.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cell::Global;
use crate::config::name_of;
use crate::journal::{self, Entry};
use crate::network::Job;
use crate::reg::Key;
use crate::sys::{Event, windows};
use crate::text::*;
use crate::win::*;

pub const KEY: &str = "history.windows";
pub const NAME: &str = "O que o Windows anotou (partidas, telas azuis, falhas e instalações, de 30 dias)";
/// O Windows guarda meses; aqui interessa o que é recente.
const DAYS: u32 = 30;
const MOST: usize = 400;
/// De quanto em quanto tempo se relê, em ms.
const AGAIN: u32 = 60_000;

static READING: Job<Vec<(u64, Event)>> = Job::new(|_| read());

#[derive(Default)]
struct State {
    found: Vec<(u64, Event)>,
    at: Option<u32>,
    /// "Limpar o histórico": o que é mais antigo não volta à lista.
    since: u64,
}

static STATE: Global<Option<State>> = Global::new(None);

/// O que já se leu, do mais novo ao mais antigo: a hora e o que houve.
pub fn with_all<R>(work: impl FnOnce(&[(u64, Event)]) -> R) -> R {
    STATE.with(|state| {
        let state = state.get_or_insert_with(State::default);
        if let Some(found) = READING.take() {
            state.found = found;
        }
        let now = unsafe { GetTickCount() };
        if windows().nt && state.at.is_none_or(|at| now.wrapping_sub(at) > AGAIN) && READING.start(Vec::new()) {
            state.at = Some(now);
        }
        let end = state.found.iter().position(|(at, _)| *at <= state.since).unwrap_or(state.found.len());
        work(&state.found[..end])
    })
}

pub fn clear() {
    STATE.with(|state| state.get_or_insert_with(State::default).since = present());
}

fn read() -> Vec<(u64, Event)> {
    let oldest = (present() / 10_000_000).saturating_sub(11_644_473_600) as u32;
    let oldest = oldest.saturating_sub(DAYS * 86_400);
    let system: [(&str, &[u32]); 10] = [
        ("EventLog", &[6005, 6006, 6008]),
        ("USER32", &[1074]),
        ("Save Dump", &[1001]),
        ("System Error", &[1003]),
        ("Service Control Manager", &[7000, 7001, 7022, 7023, 7024, 7026, 7031, 7034, 7040]),
        ("NtServicePack", &[4377]),
        ("Windows Update Agent", &[19, 20]),
        ("disk", &[]),
        ("atapi", &[]),
        ("ntfs", &[55]),
    ];
    let application: [(&str, &[u32]); 5] = [("Application Error", &[1000]), ("Application Hang", &[1002]), ("DrWatson", &[4097]), ("DRWTSN32", &[4097]), ("MsiInstaller", &[11707, 11724, 11708, 11725])];
    let mut list = journal::read(b"System\0", &system).map_or(Vec::new(), |(_, list)| list);
    list.extend(journal::read(b"Application\0", &application).map_or(Vec::new(), |(_, list)| list));
    list.retain(|entry| entry.time >= oldest);
    list.sort_by_key(|entry| core::cmp::Reverse(entry.time));
    let mut out: Vec<(u64, Event)> = Vec::new();
    for entry in &list {
        let Some(event) = told(entry) else { continue };
        // O mesmo defeito, repetido no mesmo minuto, conta uma vez; e o XP anota a mesma tela
        // azul por duas fontes.
        let (at, near) = (since_1970(entry.time), if event.what == "Tela azul" { 600 } else { 60 });
        if out.iter().rev().take_while(|(other, _)| other - at < near * 10_000_000).any(|(_, other)| (other.what, &other.name) == (event.what, &event.name)) {
            continue;
        }
        out.push((at, Event { when: local(at), ..event }));
        if out.len() >= MOST {
            break;
        }
    }
    out
}

/// Um registro nas palavras do Histórico; `None` = não interessa.
fn told(entry: &Entry) -> Option<Event> {
    let joined = |parts: &[&str]| parts.iter().map(|part| part.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let event = |what, name: String, details: String| Some(Event { what, name, details, ..Event::default() });
    let source = entry.source.to_ascii_lowercase();
    match (source.as_str(), entry.id) {
        ("eventlog", 6005) => event("Partida", tr("O Windows foi iniciado"), String::new()),
        ("eventlog", 6006) => event("Desligamento", tr("O Windows foi desligado"), String::new()),
        // Os textos são a hora e a data em que o computador ainda respondia.
        ("eventlog", _) => event("Desligamento inesperado", tr("O computador parou sem desligar o Windows"), fill("ainda respondia às {0} de {1}", &[entry.text(0), entry.text(1)])),
        ("user32", _) => {
            // Quem pediu, o motivo, o tipo, o comentário e a conta.
            let program = entry.text(0).split(" (").next().unwrap_or("");
            event("Pedido de desligamento", name_of(program).to_string(), joined(&[entry.text(4), entry.text(2), entry.text(5), entry.text(6)])).map(|event| Event { path: if program.contains(":\\") { program.to_string() } else { String::new() }, ..event })
        }
        ("save dump" | "system error", _) => {
            let (code, name, values, file) = crate::info::stop(entry)?;
            event("Tela azul", format!("0x{code:08X} {name}").trim().to_string(), values).map(|event| Event { path: file, ..event })
        }
        // O nome, o início de antes e o de agora, nas palavras do Windows.
        ("service control manager", 7040) => event("Início de serviço alterado", entry.text(0).to_string(), fill("de {0} para {1}", &[entry.text(1), entry.text(2)])),
        ("service control manager", id) => {
            // Nestes dois não há um serviço só: o texto é a lista deles.
            let details = if id == 7026 { "" } else { entry.text(1) };
            // "%%2" é o código do erro, que o Windows troca pela frase dele.
            let details = details.strip_prefix("%%").and_then(|code| code.parse().ok()).map_or_else(|| if matches!(id, 7031 | 7034) { String::new() } else { details.to_string() }, |code| explain(code));
            event("Serviço que falhou", entry.text(0).split_whitespace().collect::<Vec<_>>().join(", "), details).map(|event| if id == 7026 { event } else { Event { name: entry.text(0).to_string(), ..event } })
        }
        ("ntservicepack", _) => event("Atualização instalada", joined(&[entry.text(0), entry.text(1)]), String::new()),
        ("windows update agent", id) => event(if id == 19 { "Atualização instalada" } else { "Atualização que falhou" }, entry.text(if id == 19 || entry.texts.len() < 2 { 0 } else { 1 }).to_string(), if id == 19 { String::new() } else { entry.text(0).to_string() }),
        ("application error", _) => event("Programa que falhou", entry.text(0).to_string(), joined(&[entry.text(1), &fill("no módulo {0} {1}", &[entry.text(2), entry.text(3)])])),
        ("application hang", _) => event("Programa que travou", entry.text(0).to_string(), entry.text(1).to_string()),
        ("drwatson" | "drwtsn32", _) => event("Programa que falhou", name_of(entry.text(0)).to_string(), String::new()),
        ("msiinstaller", id) => {
            // "Product: Nome -- Installation completed successfully.", no idioma do pacote.
            let (product, rest) = entry.text(0).split_once(" -- ").unwrap_or((entry.text(0), ""));
            let name = product.split_once(": ").map_or(product, |(_, name)| name);
            let what = match id {
                11707 => "Programa instalado",
                11724 => "Programa removido",
                11708 => "Instalação que falhou",
                _ => "Remoção que falhou",
            };
            event(what, name.to_string(), rest.to_string())
        }
        _ => event("Erro de disco", tr(crate::disks::complaint(source.as_bytes(), entry.id)?), entry.text(0).to_string()),
    }
    .filter(|event| !event.name.is_empty())
}

// --- Dispositivos USB ---------------------------------------------------------------------------

/// Pede ao Windows que avise dos aparelhos USB que chegam e saem; do 98 em diante.
pub fn watch_devices(window: H) {
    // `DEV_BROADCAST_DEVICEINTERFACE`, com a classe de um aparelho USB inteiro.
    let request = [32u32, 5, 0, 0xA5DC_BF10, 0x11D2_6530, 0xC000_1F90, 0xED51_B94F, 0];
    // Vale até a janela fechar: soltar antes não serviria para nada.
    unsafe { RegisterDeviceNotificationA(window, request.as_ptr(), 0) };
}

/// "\\?\USB#VID_046D&PID_C077#5&1a2b#{a5dc…}" → "USB\VID_046D&PID_C077\5&1a2b".
fn instance(path: &str) -> Option<String> {
    let rest = path.strip_prefix("\\\\?\\").or_else(|| path.strip_prefix("\\\\.\\"))?;
    let (name, _) = rest.rsplit_once("#{")?;
    (name.matches('#').count() == 2).then(|| name.replace('#', "\\"))
}

/// O nome e o detalhe de um aparelho, do aviso do Windows; `None` se ele é de outra coisa.
pub fn device(broadcast: *const u32) -> Option<(String, String)> {
    let path = unsafe {
        let size = *broadcast as usize;
        if *broadcast.add(1) != 5 || !(30..4096).contains(&size) {
            return None;
        }
        // Tamanho, tipo, reservado e a classe ocupam 28 bytes; o resto é o nome. A janela é
        // "A" no 95/98/Me e "W" no NT, e o nome vem como ela.
        let bytes = core::slice::from_raw_parts((broadcast as *const u8).add(28), size - 28);
        if wide() { String::from_utf16_lossy(&bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect::<Vec<_>>()) } else { from_page(bytes) }
    };
    let instance = instance(&path)?;
    let root = if windows().nt { "System\\CurrentControlSet\\Enum" } else { "Enum" };
    let known = Key::open(HKLM, &format!("{root}\\{instance}"));
    let text = |name: &str| known.as_ref().and_then(|key| key.text(name)).unwrap_or_default();
    let name = [text("FriendlyName"), text("DeviceDesc")].into_iter().find(|name| !name.is_empty()).unwrap_or_else(|| instance.clone());
    Some((name, [text("Mfg"), instance].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ")))
}

/// Uma hora do mundo (UTC) nas partes da hora daqui.
fn local(time: u64) -> [u16; 8] {
    let (mut here, mut parts) = (0u64, [0u16; 8]);
    unsafe {
        FileTimeToLocalFileTime(&time, &mut here);
        FileTimeToSystemTime(&here, parts.as_mut_ptr());
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(source: &str, id: u32, texts: &[&str]) -> Entry {
        Entry { time: 1_100_000_000, id, source: source.into(), texts: texts.iter().map(|text| text.to_string()).collect() }
    }

    #[test]
    fn nas_palavras_do_historico() {
        let one = |source: &str, id: u32, texts: &[&str]| told(&entry(source, id, texts)).map(|event| (event.what, event.name, event.details));
        assert_eq!(one("MsiInstaller", 11707, &["Product: Editor 2 -- Installation completed successfully."]), Some(("Programa instalado", "Editor 2".into(), "Installation completed successfully.".into())));
        assert_eq!(one("Service Control Manager", 7034, &["Spooler", "3"]), Some(("Serviço que falhou", "Spooler".into(), "".into())));
        assert_eq!(one("Service Control Manager", 7026, &["\r\nCdrom\r\nFdc"]).map(|event| event.1), Some("Cdrom, Fdc".into()));
        assert_eq!(one("Disk", 7, &["\\Device\\Harddisk0\\D"]), Some(("Erro de disco", tr("Setor ilegível"), "\\Device\\Harddisk0\\D".into())));
        assert_eq!(one("disk", 999, &["x"]), None);
        assert_eq!(one("Service Control Manager", 7040, &["Temas", "auto start", "disabled"]).map(|event| event.2), Some(fill("de {0} para {1}", &["auto start", "disabled"])));
        assert_eq!(one("NtServicePack", 4377, &["Windows XP", "KB828741"]).map(|event| event.1), Some("Windows XP · KB828741".into()));
        let asked = told(&entry("USER32", 1074, &["C:\\WINDOWS\\Explorer.EXE", "PC", "Outro", "0x0", "reiniciar", "", "PC\\Ana"])).unwrap();
        assert_eq!((asked.name.as_str(), asked.details.as_str(), asked.path.as_str()), ("Explorer.EXE", "reiniciar · Outro · PC\\Ana", "C:\\WINDOWS\\Explorer.EXE"));
    }

    #[test]
    fn aparelho_usb_pelo_aviso() {
        assert_eq!(instance("\\\\?\\USB#Vid_046d&Pid_c077#5&1a2b&0&1#{a5dcbf10-6530-11d2-901f-00c04fb951ed}").as_deref(), Some("USB\\Vid_046d&Pid_c077\\5&1a2b&0&1"));
        assert_eq!((instance("\\\\?\\USB#x"), instance("")), (None, None));
        // `DEV_BROADCAST_VOLUME` é outra coisa.
        assert_eq!(device([18u32, 2, 0, 4, 0].as_ptr()), None);
    }

    #[test]
    fn o_que_o_windows_anotou_nesta_maquina() {
        for (at, event) in read().iter().take(5) {
            std::println!("{} {} {} {}", moment(*at), event.what, event.name, event.details);
        }
    }
}
