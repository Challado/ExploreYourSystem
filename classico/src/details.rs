//! A caixa "Detalhes": tudo o que se sabe de uma linha, também o que não está nas colunas
//! à vista. De um processo, ainda as threads, os módulos, as janelas e os privilégios.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::app::with;
use crate::aw;
use crate::cell::{Global, Shared};
use crate::config::name_of;
use crate::network::Job;
use crate::pages::{self, *};
use crate::several;
use crate::sys::{self, Sys, Thread, u32_at, windows};
use crate::text::*;
use crate::ui::*;
use crate::win::*;
use crate::window::Look;

pub const CLASS: &str = "ExploreYourSystemClassicoDetalhes";
const CLOSE: usize = 2;
const COPY: usize = 3;
const LIST: usize = 20;

/// Um título (sem valor) ou um nome e o que se diz dele.
type Line = (String, Option<String>);

/// A caixa aberta.
struct Open {
    text: String,
    list: H,
    path: String,
    /// As linhas que esperam ler o arquivo inteiro.
    late: Vec<usize>,
    /// As linhas que são títulos, em negrito como os nós das páginas.
    titles: Vec<usize>,
}

static OPEN: Global<Option<Open>> = Global::new(None);

/// O arquivo a ler por inteiro, a vez em que foi pedido (muda quando a caixa fecha, e aí a
/// leitura para), e quem o lê: a assinatura, quem assinou e os resumos.
static WHOLE: Shared<String> = Shared::new(String::new());
static TURN: AtomicU32 = AtomicU32::new(0);
static READING: Job<(String, Vec<String>)> = Job::new(|given| {
    let path = WHOLE.with(|path| path.clone());
    let mut out = Vec::new();
    if crate::signature::available() {
        let found = crate::signature::check(&path);
        out.extend([tr(found.sentence()), found.signer]);
    }
    let digests = crate::digest::of(&path, || TURN.load(Ordering::Relaxed) != given[0]);
    out.extend(if digests.is_empty() { alloc::vec![tr("Não foi possível ler"); crate::digest::kinds().len()] } else { digests });
    (path, out)
});

/// As linhas que só saem depois de ler o arquivo, na ordem em que `READING` responde.
fn late_names() -> Vec<String> {
    let signed: &[&str] = if crate::signature::available() { &["Assinatura", "Signatário"] } else { &[] };
    signed.iter().map(|name| tr(name)).chain(crate::digest::kinds().into_iter().map(String::from)).collect()
}

pub fn open(owner: H, row: &Row) {
    if OPEN.with(|open| open.is_some()) {
        return;
    }
    let Some((font, unit, page)) = with(|app| (app.font, app.unit, app.page)) else { return };
    // Os módulos e as versões deles podem demorar numa máquina lenta.
    let before = unsafe { SetCursor(LoadCursorA(0, 32514)) };
    let lines = with(|app| lines(page, row, &app.sys)).unwrap_or_default();
    unsafe { SetCursor(before) };
    let s = |v: i32| v * unit / 13;
    let (edge, caption) = unsafe { (GetSystemMetrics(7) * 2, GetSystemMetrics(8) * 2 + GetSystemMetrics(4)) };
    let name = row.cells.first().map_or("", |cell| cell.text.as_str());
    let made = window(CLASS, &format!("{} — {name}", tr("Detalhes")), 0x80C8_0000, 0x1, centered(s(540) + edge, s(390) + caption), owner, 0);
    let inside = client(made);
    let (margin, button) = (s(8), s(23));
    // Relatório, uma escolha só e a escolha sempre à vista.
    let list = control("SysListView32", "", 0x1_000D, Rect::new(margin, margin, inside.right - margin, inside.bottom - margin * 2 - button), made, LIST, font);
    let room = client(list).width() - unsafe { GetSystemMetrics(2) };
    for (at, (name, width)) in [("Item", room * 2 / 5), ("Valor", room - room * 2 / 5)].into_iter().enumerate() {
        let name = tz(name);
        let item = [7usize, 0, width as usize, name.at(), 0, 0];
        send_text(list, 0x101B, 0x1061, at, item.as_ptr() as isize);
    }
    send(list, 0x000B, 0, 0);
    let (mut at, mut late, mut titles, waiting) = (0, Vec::new(), Vec::new(), tr("Lendo…"));
    for (name, value) in &lines {
        let title = value.is_none();
        if value.as_ref() == Some(&waiting) {
            late.push(at);
        }
        if title {
            titles.push(at);
        }
        for (i, part) in wrapped(value.as_deref().unwrap_or("")).into_iter().enumerate() {
            // Um título fica na margem; o que é dele, para dentro.
            let first = z(&if i > 0 { String::new() } else if title { name.clone() } else { format!("    {name}") });
            let item = [1usize, at, 0, 0, 0, first.at(), 0, 0, 0, 0];
            send_text(list, 0x1007, 0x104D, 0, item.as_ptr() as isize);
            let second = z(&part);
            let item = [1usize, at, 1, 0, 0, second.at(), 0, 0, 0, 0];
            send_text(list, 0x1006, 0x104C, 0, item.as_ptr() as isize);
            at += 1;
        }
    }
    // A coluna dos valores abre até o mais comprido: dali em diante, rolando para o lado.
    send(list, 0x101E, 1, -1);
    if (send(list, 0x101D, 1, 0) as i32) < room - room * 2 / 5 {
        send(list, 0x101E, 1, (room - room * 2 / 5) as isize);
    }
    send(list, 0x000B, 1, 0);
    let (y, right) = (inside.bottom - margin - button, inside.right - margin);
    for (id, text, left, width, style) in [(COPY, "Copiar", s(82 * 2 + 8), s(82), 0x1_0000), (CLOSE, "Fechar", s(82), s(82), 0x1_0001)] {
        control("BUTTON", &tr(text), style, Rect::new(right - left, y, right - left + width, y + button), made, id, font);
    }
    let text = lines.iter().map(|(name, value)| value.as_ref().map_or_else(|| format!("\r\n{name}"), |value| format!("{name}\t{value}"))).collect::<Vec<_>>().join("\r\n");
    if !late.is_empty() {
        unsafe { SetTimer(made, 1, 200, 0) };
    }
    OPEN.set(Some(Open { text: text.trim_start().to_string(), list, path: row.path.clone(), late, titles }));
    begin_dialog(made, owner, list);
}

/// Pede a leitura do arquivo, ou põe no lugar o que ela respondeu.
fn follow(window: H) {
    let Some((list, path, late)) = OPEN.with(|open| open.as_ref().map(|open| (open.list, open.path.clone(), open.late.clone()))) else { return };
    match READING.take() {
        Some((of, values)) if of == path => {
            unsafe { KillTimer(window, 1) };
            for (at, value) in late.into_iter().zip(&values) {
                let text = z(value);
                let item = [1usize, at, 1, 0, 0, text.at(), 0, 0, 0, 0];
                send_text(list, 0x1006, 0x104C, 0, item.as_ptr() as isize);
            }
            let waiting = tr("Lendo…");
            OPEN.with(|open| {
                if let Some(open) = open {
                    for (name, value) in late_names().iter().zip(&values) {
                        open.text = open.text.replacen(&format!("{name}\t{waiting}"), &format!("{name}\t{value}"), 1);
                    }
                }
            });
        }
        // Era de uma caixa que já fechou: pede-se de novo.
        _ => {
            WHOLE.with(|whole| *whole = path);
            READING.start(alloc::vec![TURN.load(Ordering::Relaxed)]);
        }
    }
}

/// A lista mostra só o começo de um texto muito longo: ele continua nas linhas de baixo.
fn wrapped(text: &str) -> Vec<String> {
    let mut out = Vec::from([String::new()]);
    for word in text.split_inclusive(' ') {
        let line = out.last_mut().unwrap();
        if !line.is_empty() && line.chars().count() + word.chars().count() > 90 {
            out.push(word.to_string());
        } else {
            line.push_str(word);
        }
    }
    out
}

pub unsafe extern "system" fn call(window: H, message: u32, w: usize, l: isize) -> isize {
    match (message, w & 0xFFFF) {
        (0x111, COPY) => {
            let text = OPEN.with(|open| open.as_ref().map_or(String::new(), |open| open.text.clone()));
            copy(window, &text);
        }
        (0x111, CLOSE) | (0x10, _) => {
            OPEN.set(None);
            TURN.fetch_add(1, Ordering::Relaxed);
            end_dialog(window);
        }
        (0x113, _) => follow(window),
        (0x4E, LIST) if unsafe { *(l as *const i32).add(2) } == -12 => {
            return unsafe { crate::window::dress(l as *mut u32, |at| if OPEN.with(|open| open.as_ref().is_some_and(|open| open.titles.contains(&at))) { Look::Strong } else { Look::Plain }) };
        }
        _ => return aw!(DefWindowProcA / DefWindowProcW(window, message, w, l)),
    }
    0
}

/// Junta as linhas, sem as que não dizem nada.
#[derive(Default)]
struct Sheet(Vec<Line>);

impl Sheet {
    fn title(&mut self, name: String) {
        self.0.push((name, None));
    }
    /// Uma célula da linha: se ela tem vários itens, um embaixo do outro.
    fn cell(&mut self, page: usize, row: &Row, at: usize) {
        let name = tr(PAGES[page].columns[at].name);
        let items = several::of(page, row, at);
        if items.is_empty() {
            return self.add(name, row.cells.get(at).map_or("", |cell| cell.text.as_str()));
        }
        self.add(name, several::count(&items));
        for item in &items {
            self.add("", several::dashed(item));
        }
    }
    fn add(&mut self, name: impl ToString, value: impl ToString) {
        let value = value.to_string();
        if !value.trim().is_empty() && value != "-" {
            self.0.push((name.to_string(), Some(value.trim().to_string())));
        }
    }
}

fn lines(page: usize, row: &Row, sys: &Sys) -> Vec<Line> {
    let mut sheet = Sheet::default();
    let columns = PAGES[page].columns;
    if page == PROCESSES {
        for (subject, inside) in SUBJECTS {
            sheet.title(tr(subject));
            for &at in inside {
                sheet.cell(page, row, at);
            }
            if subject == "Arquivo" {
                file(&mut sheet, &row.path);
                late(&mut sheet, &row.path);
                if let Some(p) = sys.process(row.pid).filter(|_| !sys.wanted.contains(&71)) {
                    sheet.add(tr("Arquivo no disco"), tr(pages::on_disk(p)));
                }
            }
            if subject == "Segurança" {
                security(&mut sheet, row.pid);
            }
        }
        process(&mut sheet, row.pid, sys);
    } else {
        for at in 0..columns.len() {
            sheet.cell(page, row, at);
        }
        if !row.path.is_empty() {
            sheet.title(tr("Arquivo"));
            sheet.add(tr("Caminho"), &row.path);
            file(&mut sheet, &row.path);
            if !matches!(page, MODULES) {
                let file = sys::file(&row.path);
                sheet.add(tr("Nome original do arquivo"), file.original);
                sheet.add(tr("Direitos autorais"), file.copyright);
                sheet.add(tr("Baixado da Internet"), tr(crate::image::downloaded(&row.path)));
            }
            let (kind, platform) = if sys::at_hand(&row.path) { crate::image::kind_of(&row.path) } else { ("", "") };
            sheet.add(tr("Tipo de programa"), tr(kind));
            sheet.add(tr("Plataforma"), tr(platform));
            late(&mut sheet, &row.path);
        }
        if page == pages::WINDOWS || page == TASKS {
            sheet.title(tr("Janelas filhas"));
            for child in children(row.window) {
                let area = area_of(child);
                let hidden = if unsafe { IsWindowVisible(child) } == 0 { tr("oculta") } else { String::new() };
                let parts = [title(child), format!("{} × {}", area.width(), area.height()), hidden];
                sheet.add(format!("{child:08X}  {}", class_of(child)), joined(parts));
            }
        }
        if page == pages::USAGE {
            for (title, lines) in crate::usage::periods(&row.cells[0].text) {
                sheet.title(tr(title));
                lines.into_iter().for_each(|(name, value)| sheet.add(name, value));
            }
        }
        if page == MODULES {
            sheet.title(tr("Processos"));
            for pid in row.cells[3].text.split(", ") {
                sheet.add(sys.processes.iter().find(|p| id(p.pid).text == pid).map_or("", |p| &p.name), pid);
            }
        }
    }
    // Um título sem nada embaixo não diz nada.
    let mut out: Vec<Line> = Vec::new();
    for line in sheet.0 {
        if line.1.is_none() && out.last().is_some_and(|last| last.1.is_none()) {
            out.pop();
        }
        out.push(line);
    }
    if out.last().is_some_and(|last| last.1.is_none()) {
        out.pop();
    }
    out
}

fn joined(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// As janelas de dentro de uma, na ordem em que o Windows as dá.
fn children(window: H) -> Vec<H> {
    unsafe extern "system" fn each(window: H, list: isize) -> i32 {
        unsafe { (*(list as *mut Vec<H>)).push(window) };
        1
    }
    let mut list: Vec<H> = Vec::new();
    if window != 0 {
        unsafe { EnumChildWindows(window, each, &mut list as *mut _ as isize) };
    }
    list.truncate(500);
    list
}

/// O que só se sabe lendo o arquivo inteiro: as linhas ficam esperando.
fn late(sheet: &mut Sheet, path: &str) {
    if sys::at_hand(path) && sys::stamp_of(path).is_some() {
        late_names().into_iter().for_each(|name| sheet.add(name, tr("Lendo…")));
    }
}

fn file(sheet: &mut Sheet, path: &str) {
    let file = sys::file(path);
    let Some(modified) = file.modified else { return };
    sheet.add(tr("Nome do produto"), file.product);
    sheet.add(tr("Tamanho"), size(file.size as u64));
    sheet.add(tr("Modificado em"), moment(modified));
}

/// A conta do processo, os grupos em que ele vale e os privilégios, com os ligados marcados.
fn security(sheet: &mut Sheet, pid: u32) {
    unsafe {
        let process = if windows().nt { OpenProcess(0x400, 0, pid) } else { 0 };
        let mut token = 0;
        if process == 0 || OpenProcessToken(process, 8, &mut token) == 0 {
            CloseHandle(process);
            return;
        }
        CloseHandle(process);
        let ask = |class: u32| {
            let (mut cells, mut got) = (alloc::vec![0u32; 2048], 0);
            let ok = GetTokenInformation(token, class, cells.as_mut_ptr() as *mut u8, 8192, &mut got) != 0;
            ok.then_some(cells)
        };
        if let Some(user) = ask(1) {
            sheet.add(tr("Conta"), sys::account(user[0] as usize));
        }
        // `TOKEN_GROUPS`: quantos, e de cada um o endereço e os atributos.
        if let Some(groups) = ask(2) {
            for group in groups[1..].chunks_exact(2).take(groups[0] as usize) {
                let marks = [(8, "dono"), (0x10, "só para negar")];
                let logon = group[1] & 0xC000_0000 == 0xC000_0000;
                if !logon {
                    let on = if group[1] & 4 != 0 { "ligado" } else { "desligado" };
                    let marks = marks.iter().filter(|(bit, _)| group[1] & bit != 0).map(|(_, text)| *text);
                    sheet.add(fill("Grupo {0}", &[&sys::account(group[0] as usize)]), core::iter::once(on).chain(marks).map(tr).collect::<Vec<_>>().join(", "));
                }
            }
        }
        // `TOKEN_PRIVILEGES`: quantos, e de cada um o número (de 64 bits) e se está ligado.
        if let Some(rights) = ask(3) {
            for right in rights[1..].chunks_exact(3).take(rights[0] as usize) {
                let (mut name, mut length) = ([0u8; 64], 64);
                if LookupPrivilegeNameA(0, right.as_ptr(), name.as_mut_ptr(), &mut length) != 0 {
                    sheet.add(from_page(&name), tr(if right[2] & 2 != 0 { "ligado" } else { "desligado" }));
                }
            }
        }
        CloseHandle(token);
    }
}

/// O que o Windows chama de estado de uma thread, e o que ela espera.
fn thread_state(state: u32, waiting: u32) -> String {
    let text = match (state, waiting) {
        (0, _) => "começando",
        (1 | 3, _) => "pronta, esperando a vez",
        (2, _) => "executando",
        (4, _) => "terminada",
        (5, 5 | 12) => "suspensa",
        (5, 4 | 11) => "parada por um tempo marcado",
        (5, 15) => "esperando uma fila",
        (5, 16 | 17) => "esperando outro processo",
        (5, 6 | 13) => "esperando a pessoa ou um evento",
        (5, _) => "esperando",
        (6, _) => "voltando do disco",
        _ => "",
    };
    tr(text)
}

/// Em que módulo está um endereço, e a quantos bytes do começo dele.
fn place(address: u32, modules: &[Module]) -> String {
    match modules.iter().find(|m| address.wrapping_sub(m.base) < m.size) {
        Some(module) => format!("{}+0x{:X}", name_of(&module.path), address - module.base),
        None if address == 0 => String::new(),
        None => format!("0x{address:08X}"),
    }
}

/// Por onde a thread começou: o endereço que o programa pediu, que é diferente do do núcleo.
fn start_of(thread: &Thread) -> u32 {
    let handle = unsafe { OpenThread(0x40, 0, thread.id) };
    if handle == 0 {
        return thread.address;
    }
    let mut at = 0u32;
    unsafe {
        // `ThreadQuerySetWin32StartAddress`.
        NtQueryInformationThread(handle, 9, &mut at, 4, core::ptr::null_mut());
        CloseHandle(handle);
    }
    if at == 0 { thread.address } else { at }
}

/// Os milissegundos de cada batida do relógio do Windows, em centésimos de milésimo (100 ns).
fn beat() -> u64 {
    sys::ask(0, 64).map_or(0, |(data, _)| u32_at(&data, 4) as u64)
}

/// Há quanto tempo uma thread espera, em segundos, da batida em que começou.
fn waited(since: u32, ticks_ms: u32, beat: u64) -> Option<u64> {
    let now = (ticks_ms as u64 * 10_000).checked_div(beat)?;
    let beats = (now as u32).checked_sub(since)?;
    Some(beats as u64 * beat / 10_000_000)
}

/// Os processadores em que uma thread pode rodar (`THREAD_BASIC_INFORMATION`).
fn thread_mask(id: u32) -> u32 {
    let handle = unsafe { OpenThread(0x40, 0, id) };
    let mut basic = [0u32; 7];
    if handle != 0 {
        unsafe {
            NtQueryInformationThread(handle, 0, basic.as_mut_ptr(), 28, core::ptr::null_mut());
            CloseHandle(handle);
        }
    }
    basic[4]
}

fn process(sheet: &mut Sheet, pid: u32, sys: &Sys) {
    let start = sys::Parameters::of(pid);
    if !start.folder.is_empty() && !sys.wanted.contains(&45) {
        sheet.title(tr("Processo"));
        sheet.add(tr("Pasta de trabalho"), &start.folder);
    }
    let modules = modules_of(pid);
    sheet.title(tr("Threads"));
    if windows().nt {
        let (before, now, beat) = (&sys.marks[0], unsafe { GetTickCount() }, beat());
        let ms = if before.0 == 0 { 0 } else { now.wrapping_sub(before.0) };
        for thread in sys::threads(pid) {
            let pace = sys::thread_pace(&thread, &before.1, ms, sys.processors);
            let mask = if sys.processors > 1 { thread_mask(thread.id) } else { 0 };
            let parts = [
                thread_state(thread.state, thread.waiting),
                fill("prioridade {0} (base {1})", &[&thread.priority.to_string(), &thread.base.to_string()]),
                pace.filter(|pace| pace.0 > 0).map_or(String::new(), |pace| fill("{0} do processador agora", &[&percent(pace.0)])),
                fill("CPU: {0}", &[&duration((thread.user + thread.kernel) / 10_000_000)]),
                fill("{0} trocas de contexto", &[&thousands(thread.switches as u64)]),
                pace.filter(|pace| pace.1 > 0).map_or(String::new(), |pace| fill("{0} por segundo agora", &[&thousands(pace.1 as u64)])),
                if thread.state == 5 { waited(thread.since, now, beat).filter(|seconds| *seconds > 0).map_or(String::new(), |seconds| fill("parada há {0}", &[&duration(seconds)])) } else { String::new() },
                if mask == 0 { String::new() } else { Some(processors(mask, sys.processors)).filter(|text| *text != tr("Todos")).map_or(String::new(), |text| fill("só nos processadores {0}", &[&text])) },
                if thread.started == 0 { String::new() } else { fill("desde {0}", &[&moment(thread.started)]) },
                place(start_of(&thread), &modules),
            ];
            sheet.add(thread.id, parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "));
        }
    } else {
        // `THREADENTRY32`: o número, o processo, a prioridade e a diferença dela.
        snapshot_threads(pid, |id, base, delta| sheet.add(format!("{id:08X}"), fill("prioridade {0} (base {1})", &[&(base + delta).to_string(), &base.to_string()])));
    }
    sheet.title(tr("Janelas"));
    for row in crate::windowlist::rows(sys).into_iter().filter(|row| row.pid == pid && pid != 0) {
        // O nome, a situação, a classe, o tamanho, o que há de especial e quem mais está nela.
        let known = joined([0, 2, 1, 5, 13, 14].map(|at| row.cells[at].text.clone()));
        sheet.add(format!("{:08X}", row.window), known);
    }
    sheet.title(tr("Módulos"));
    for module in modules {
        let file = sys::file(&module.path);
        sheet.add(name_of(&module.path), [file.version, format!("0x{:08X}", module.base), size(module.size as u64), pages::folder(&module.path).unwrap_or("").to_string()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "));
    }
    if let Some(p) = sys.process(pid) {
        sheet.title(tr("Processos abertos por ele"));
        for child in sys.processes.iter().filter(|child| child.parent == pid && child.pid != pid && child.started >= p.started) {
            sheet.add(&child.name, id(child.pid).text);
        }
    }
    sheet.title(tr("Conexões"));
    for row in crate::connections::rows(sys).into_iter().filter(|row| row.pid == pid && pid != 0) {
        let cell = |at: usize| row.cells[at].text.as_str();
        let there = if cell(5).is_empty() { String::new() } else { format!("{}:{}", cell(5), cell(6)) };
        let known = joined([there, cell(7).to_string(), cell(12).to_string(), cell(8).to_string(), cell(9).to_string()]);
        sheet.add(format!("{} {}:{}", cell(2), cell(3), cell(4)), if known.is_empty() { tr("Esperando") } else { known });
    }
    sheet.title(tr("Arquivos abertos"));
    for (path, about) in crate::handles::files_of(pid) {
        sheet.add(path, about);
    }
    sheet.title(tr("Variáveis de ambiente"));
    for (name, value) in start.variables(pid) {
        sheet.add(name, value);
    }
}

fn snapshot_threads(pid: u32, mut each: impl FnMut(u32, i32, i32)) {
    // O instantâneo das threads é sempre o de todos os processos.
    sys::snapshot(4, 0, 28, Thread32First, Thread32Next, |entry| {
        if u32_at(entry, 12) == pid {
            each(u32_at(entry, 8), u32_at(entry, 16) as i32, u32_at(entry, 20) as i32);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textos_longos_continuam_embaixo() {
        assert_eq!(wrapped(""), [""]);
        assert_eq!(wrapped("a b"), ["a b"]);
        let long = "palavra ".repeat(30);
        let lines = wrapped(&long);
        assert!(lines.len() == 3 && lines.iter().all(|line| line.len() <= 90) && lines.concat() == long);
    }

    #[test]
    fn ha_quanto_tempo_espera() {
        // Uma batida de 15,625 ms: 64 por segundo.
        assert_eq!([waited(0, 10_000, 156_250), waited(320, 10_000, 156_250), waited(641, 10_000, 156_250), waited(0, 10_000, 0)], [Some(10), Some(5), None, None]);
    }

    #[test]
    fn endereco_num_modulo() {
        let modules = [Module { path: "C:\\a\\x.dll".to_string(), base: 0x1000, size: 0x100, uses: None }];
        assert_eq!((place(0x1010, &modules), place(0x1100, &modules), place(0, &modules)), ("x.dll+0x10".to_string(), "0x00001100".to_string(), String::new()));
    }

    #[test]
    fn detalhes_desta_maquina() {
        let mut sys = Sys::new();
        sys.read_processes();
        let own = unsafe { GetCurrentProcessId() };
        let row = load(PROCESSES, &mut sys, &crate::sensors::Sensors::new(), false).into_iter().find(|row| row.pid == own).unwrap();
        let lines = lines(PROCESSES, &row, &sys);
        for (name, value) in &lines {
            std::println!("{}{name}: {}", if value.is_none() { "" } else { "    " }, value.as_deref().unwrap_or(""));
        }
        assert!(lines.iter().any(|(name, _)| name == "Threads") && lines.last().unwrap().1.is_some());
    }
}
