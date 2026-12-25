//! As impressoras: estado, fila, papel, driver e porta. Uma de rede fora do ar demora a
//! responder; por isso só se pergunta na thread desta parte.

use windows::Win32::Graphics::Gdi::DEVMODEW;
use windows::Win32::Graphics::Printing::{ClosePrinter, DRIVER_INFO_6W, EnumJobsW, EnumPrinterDriversW, EnumPrintersW, JOB_INFO_1W, OpenPrinterW, PRINTER_HANDLE, PRINTER_INFO_2W};
use windows::core::{PCWSTR, PWSTR};

use super::PRINTERS;
use crate::facts::{Entry, Line, joined, line, under, when};
use crate::perf::thousands;
use crate::person;
use crate::ui::wide;

const LOCAL: u32 = 2;
const CONNECTIONS: u32 = 4;

unsafe fn text(p: PWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string() }.unwrap_or_default().trim().to_string() }
}

/// As listas do spooler: a primeira chamada diz o tamanho; as linhas apontam para dentro
/// do mesmo espaço, que por isso vai alinhado e só se solta no fim.
fn list<T, R>(ask: impl Fn(Option<&mut [u8]>, &mut u32, &mut u32) -> windows::core::Result<()>, read: impl Fn(&T) -> R) -> Vec<R> {
    let (mut size, mut count) = (0, 0);
    let _ = ask(None, &mut size, &mut count);
    // Pode entrar uma linha entre uma chamada e outra.
    size += 4096;
    let mut buffer = vec![0u64; size as usize / 8 + 1];
    // SAFETY: o mesmo espaço, visto como bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), buffer.len() * 8) };
    if ask(Some(bytes), &mut size, &mut count).is_err() || count as usize * size_of::<T>() > buffer.len() * 8 {
        return Vec::new();
    }
    // SAFETY: o spooler preencheu `count` linhas do tipo pedido.
    unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<T>(), count as usize) }.iter().map(read).collect()
}

/// Os sinais ligados, em palavras.
fn told(flags: u32, table: &[(u32, &str)]) -> String {
    table.iter().filter(|(bit, _)| flags & bit != 0).map(|(_, name)| *name).collect::<Vec<_>>().join(" · ")
}

const TROUBLES: u32 = 0x2 | 0x8 | 0x10 | 0x40 | 0x80 | 0x800 | 0x1000 | 0x4_0000 | 0x10_0000 | 0x20_0000 | 0x40_0000;

fn state(status: u32, attributes: u32) -> String {
    const STATES: [(u32, &str); 24] = [
        (0x1, "Em pausa"),
        (0x2, "Com erro"),
        (0x4, "Sendo excluída"),
        (0x8, "Papel preso"),
        (0x10, "Sem papel"),
        (0x20, "Espera o papel à mão"),
        (0x40, "Problema com o papel"),
        (0x80, "Fora do ar"),
        (0x100, "Recebendo dados"),
        (0x200, "Ocupada"),
        (0x400, "Imprimindo"),
        (0x800, "Bandeja de saída cheia"),
        (0x1000, "Indisponível"),
        (0x2000, "Esperando"),
        (0x4000, "Preparando"),
        (0x8000, "Iniciando"),
        (0x1_0000, "Aquecendo"),
        (0x2_0000, "Pouca tinta"),
        (0x4_0000, "Sem tinta"),
        (0x8_0000, "Não conseguiu imprimir a página"),
        (0x10_0000, "Pede atenção"),
        (0x20_0000, "Sem memória"),
        (0x40_0000, "Porta aberta"),
        (0x100_0000, "Economizando energia"),
    ];
    let mut told = told(status, &STATES);
    if attributes & 0x400 != 0 && status & 0x80 == 0 {
        told = joined([told, "Usada fora do ar".to_string()]);
    }
    if told.is_empty() { "Pronta".to_string() } else { told }
}

fn paper(size: i16) -> &'static str {
    match size {
        1 => "Carta",
        5 => "Legal",
        7 => "Executivo",
        8 => "A3",
        9 => "A4",
        11 => "A5",
        12 => "B4",
        13 => "B5",
        70 => "A6",
        _ => "",
    }
}

/// O que ela usa se ninguém escolher outra coisa: papel, pontos por polegada, cor, frente e verso.
fn choices(mode: &DEVMODEW) -> String {
    let has = |bit: u32| mode.dmFields.0 & bit != 0;
    // SAFETY: numa impressora, a união é a do papel.
    let sheet = unsafe { mode.Anonymous1.Anonymous1 };
    let dots = |quality: i16| if quality > 0 { quality as i32 } else { 0 };
    let (x, y) = (if has(0x400) { dots(sheet.dmPrintQuality) } else { 0 }, if has(0x2000) { dots(mode.dmYResolution) } else { 0 });
    let resolution = match (x, y) {
        (0, _) => String::new(),
        (x, y) if y == 0 || x == y => format!("{x} pontos por polegada"),
        (x, y) => format!("{x} × {y} pontos por polegada"),
    };
    joined([
        if has(0x2) { paper(sheet.dmPaperSize).to_string() } else { String::new() },
        resolution,
        if has(0x800) { if mode.dmColor.0 == 2 { "colorida" } else { "preto e branco" }.to_string() } else { String::new() },
        if has(0x1000) && mode.dmDuplex.0 > 1 { "frente e verso".to_string() } else { String::new() },
    ])
}

struct Driver {
    name: String,
    file: String,
    detail: String,
}

fn drivers() -> Vec<Driver> {
    list::<DRIVER_INFO_6W, _>(
        |buffer, size, count| unsafe { EnumPrinterDriversW(PCWSTR::null(), PCWSTR::null(), 6, buffer, size, count) },
        |driver| unsafe {
            let version = driver.dwlDriverVersion;
            let version = if version == 0 { String::new() } else { format!("versão {}.{}.{}.{}", version >> 48, version >> 32 & 0xFFFF, version >> 16 & 0xFFFF, version & 0xFFFF) };
            let date = (driver.ftDriverDate.dwHighDateTime as i64) << 32 | driver.ftDriverDate.dwLowDateTime as i64;
            let date = when(date).split(' ').next().unwrap_or("").to_string();
            Driver { name: text(driver.pName), file: text(driver.pDriverPath), detail: joined([version, date, text(driver.pszMfgName)]) }
        },
    )
}

struct Found {
    name: String,
    driver: String,
    port: String,
    share: String,
    place: String,
    comment: String,
    choices: String,
    status: u32,
    attributes: u32,
    jobs: u32,
    pages: u32,
}

/// Os documentos na fila.
fn jobs(printer: &str) -> Vec<Line> {
    const STATES: [(u32, &str); 10] = [
        (0x1, "Em pausa"),
        (0x2, "Com erro"),
        (0x4, "Sendo excluído"),
        (0x8, "Sendo preparado"),
        (0x10, "Imprimindo"),
        (0x20, "Impressora fora do ar"),
        (0x40, "Sem papel"),
        (0x80, "Impresso"),
        (0x200, "Preso por um erro"),
        (0x400, "Pede atenção"),
    ];
    let mut handle = PRINTER_HANDLE::default();
    let name = wide(printer);
    if unsafe { OpenPrinterW(PCWSTR(name.as_ptr()), &mut handle, None) }.is_err() {
        return Vec::new();
    }
    let out = list::<JOB_INFO_1W, _>(
        |buffer, size, count| unsafe { EnumJobsW(handle, 0, 64, 1, buffer, size, count) },
        |job| unsafe {
            let status = told(job.Status, &STATES);
            let pages = if job.TotalPages > 0 { format!("{} de {} páginas", job.PagesPrinted, job.TotalPages) } else { String::new() };
            line(format!("Na fila: {}", text(job.pDocument)), if status.is_empty() { "Esperando".to_string() } else { status }, joined([pages, text(job.pUserName)])).alert(job.Status & 0x602 != 0)
        },
    );
    unsafe {
        let _ = ClosePrinter(handle);
    }
    out
}

pub fn all() -> Vec<Entry> {
    let found = list::<PRINTER_INFO_2W, _>(
        |buffer, size, count| unsafe { EnumPrintersW(LOCAL | CONNECTIONS, PCWSTR::null(), 2, buffer, size, count) },
        |printer| unsafe {
            Found {
                name: text(printer.pPrinterName),
                driver: text(printer.pDriverName),
                port: text(printer.pPortName),
                share: text(printer.pShareName),
                place: text(printer.pLocation),
                comment: text(printer.pComment),
                choices: printer.pDevMode.as_ref().map_or(String::new(), choices),
                status: printer.Status,
                attributes: printer.Attributes,
                jobs: printer.cJobs,
                pages: printer.AveragePPM,
            }
        },
    );
    let default = person::value(r"Software\Microsoft\Windows NT\CurrentVersion\Windows", "Device").split(',').next().unwrap_or("").to_string();
    let drivers = if found.is_empty() { Vec::new() } else { drivers() };
    let mut lines = Vec::new();
    for printer in &found {
        let main = !default.is_empty() && printer.name.eq_ignore_ascii_case(&default);
        let network = printer.attributes & 0x10 != 0;
        let detail = joined([if main { "padrão".to_string() } else { String::new() }, if network { "de rede".to_string() } else { String::new() }, printer.choices.clone()]);
        let driver = drivers.iter().find(|driver| driver.name.eq_ignore_ascii_case(&printer.driver));
        let own = [
            line(printer.name.clone(), state(printer.status, printer.attributes), detail).alert(printer.status & TROUBLES != 0),
            line("Documentos na fila", thousands(printer.jobs as u64), ""),
            line("Driver", printer.driver.clone(), driver.map_or(String::new(), |driver| driver.detail.clone())).at(driver.map_or(String::new(), |driver| driver.file.clone())),
            line("Porta", printer.port.clone(), ""),
            line("Compartilhada como", if printer.attributes & 8 != 0 { printer.share.clone() } else { String::new() }, ""),
            line("Velocidade", if printer.pages > 0 { format!("{} páginas por minuto", printer.pages) } else { String::new() }, "a que o driver declara"),
            line("Lugar", printer.place.clone(), ""),
            line("Comentário", printer.comment.clone(), ""),
        ];
        lines.extend(own.into_iter().chain(if printer.jobs > 0 { jobs(&printer.name) } else { Vec::new() }).map(|l| l.inside(printer.name.clone())));
    }
    // As de rede são de cada conta: elevado com outra, as de quem usa só estão no registro.
    if crate::elevate::owner().is_some() {
        for key in person::key(r"Printers\Connections").map_or(Vec::new(), |key| key.subkeys()) {
            let name = key.replace(',', "\\");
            if !found.iter().any(|printer| printer.name.eq_ignore_ascii_case(&name)) {
                lines.push(line(name.clone(), "De rede", "o estado só aparece para a conta que a usa").inside(name));
            }
        }
    }
    if lines.is_empty() {
        lines.push(line("Impressoras", "Nenhuma", ""));
    }
    under(PRINTERS, lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{DEVMODE_COLOR, DEVMODE_DUPLEX, DEVMODE_FIELD_FLAGS};

    #[test]
    fn o_estado_da_impressora() {
        assert_eq!((state(0, 0).as_str(), state(0x10, 0).as_str(), state(0x90, 0x400).as_str(), state(0, 0x400).as_str()), ("Pronta", "Sem papel", "Sem papel · Fora do ar", "Usada fora do ar"));
        let mut mode = DEVMODEW { dmFields: DEVMODE_FIELD_FLAGS(0x2 | 0x400 | 0x2000 | 0x800 | 0x1000), dmYResolution: 600, dmColor: DEVMODE_COLOR(2), dmDuplex: DEVMODE_DUPLEX(2), ..Default::default() };
        mode.Anonymous1.Anonymous1.dmPaperSize = 9;
        mode.Anonymous1.Anonymous1.dmPrintQuality = 600;
        assert_eq!(choices(&mode), "A4 · 600 pontos por polegada · colorida · frente e verso");
        // Qualidade negativa é "rascunho" e afins, não pontos.
        mode.Anonymous1.Anonymous1.dmPrintQuality = -1;
        mode.dmFields = DEVMODE_FIELD_FLAGS(0x400);
        assert_eq!(choices(&mode), "");
    }
}
