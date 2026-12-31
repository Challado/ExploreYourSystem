//! Janela "Threads do processo": as threads com uso de CPU, prioridade,
//! processador ideal e onde começaram, e as ações sobre cada uma (suspender,
//! retomar, finalizar, mudar a prioridade).

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Controls::{
    LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW, LVIF_STATE, LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED, LVITEMW,
    LVM_DELETEITEM, LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE,
    LVM_SETITEMTEXTW, LVNI_SELECTED, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, WC_LISTVIEWW, LVN_COLUMNCLICK, NMHDR, NMLISTVIEW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreatePopupMenu, DefWindowProcW, DestroyMenu, DestroyWindow, GWLP_USERDATA, GetCursorPos,
    GetWindowLongPtrW, GetWindowRect, IDYES, KillTimer, MB_DEFBUTTON2, MB_ICONWARNING, MB_OK, MB_YESNO, MF_CHECKED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, MessageBoxW, SetTimer, SetWindowLongPtrW, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE,
    WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_NOTIFY, WM_TIMER, WS_EX_CLIENTEDGE, WS_GROUP, WS_TABSTOP,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::actions::{self, Thread};
use crate::lang::localized;
use crate::order::texts;
use crate::ui::{self, Dialog, send};

const ID_CLOSE: usize = 2;
const ID_LIST: usize = 10;
const ID_SUSPEND: usize = 11;
const ID_RESUME: usize = 12;
const ID_TERMINATE: usize = 13;
/// O botão que abre o menu de prioridades.
const ID_PRIORITY: usize = 14;
/// Mais o índice em `LEVELS`.
const ID_LEVEL: usize = 20;
const TIMER: usize = 1;

/// As prioridades de thread do Windows, relativas à classe do processo.
const LEVELS: [(&str, i32); 7] =
    [("Tempo crítico", 15), ("Mais alta", 2), ("Acima do normal", 1), ("Normal", 0), ("Abaixo do normal", -1), ("Mais baixa", -2), ("Ociosa", -15)];

/// Perguntas sobre a thread, só pelo menu.
const ID_STACK: usize = 40;
const ID_CHAIN: usize = 41;
/// O texto com o estado do rastreamento de processadores.
const ID_TRACE: usize = 15;

const COLUMNS: [(&str, i32, bool); 27] = [
    ("TID", 70, true),
    // Aqui 100 é um processador inteiro, o mais que uma thread usa; na lista de processos, o
    // computador todo. As duas contas ficam à vista.
    ("CPU (% de um processador)", 150, true),
    ("Tempo de CPU", 96, true),
    ("Prioridade", 120, false),
    ("Base", 48, true),
    ("Processador ideal", 110, true),
    ("Processador atual", 130, false),
    ("Início", 230, false),
    ("Nome", 150, false),
    ("Estado", 90, false),
    ("Motivo da espera", 190, false),
    ("Trocas de contexto", 120, true),
    ("Criada em", 140, false),
    ("Tempo privilegiado", 110, true),
    ("Tempo do usuário", 110, true),
    ("Serviço", 120, false),
    ("E/S pendente", 90, false),
    ("Prioridade de E/S", 110, false),
    ("Prioridade de memória", 130, false),
    ("Essencial para o Windows", 150, false),
    ("CPU (% do computador)", 130, true),
    ("Parada há", 110, true),
    ("Trocas de contexto por segundo", 180, true),
    ("Ciclos de CPU", 130, true),
    ("Suspensões", 80, true),
    ("Afinidade", 140, false),
    ("Modo de eficiência", 120, false),
];

/// Onde ficam gravadas as larguras e a ordenação.
const KEY: &str = "threads";

/// O que a thread está fazendo (KTHREAD_STATE).
fn state_text(state: u32) -> &'static str {
    match state {
        0 => "Começando",
        1 | 7 => "Pronta",
        2 => "Executando",
        3 => "Escolhida para rodar",
        4 => "Encerrada",
        5 | 8 | 9 => "Esperando",
        6 => "Voltando à memória",
        _ => "",
    }
}

/// Por que ela espera (KWAIT_REASON, wdm.h). Os do 7 ao 13 são os mesmos do 0 ao 6.
fn wait_text(state: u32, reason: u32) -> &'static str {
    if !matches!(state, 5 | 8 | 9) {
        return "";
    }
    match reason {
        0 | 7 => "O kernel ou um driver",
        1 | 8 => "Uma página livre de memória",
        2 | 9 => "Uma página vinda do disco",
        3 | 10 => "Memória do kernel",
        4 | 11 => "O tempo de uma pausa",
        5 | 12 => "Suspensa",
        6 | 13 => "Um objeto ou uma mensagem",
        15 => "Trabalho numa fila",
        16 => "Um pedido de outro processo",
        17 => "A resposta de outro processo",
        18 => "Memória virtual",
        19 => "Uma página a gravar no disco",
        21 => "Uma trava do programa",
        22 => "O fim dela mesma",
        23 => "O processo voltar à memória",
        24 => "O limite de uso do processador",
        26 | 27 | 28 | 29 | 34 | 35 | 36 => "Uma trava do kernel",
        30..=33 | 38 => "A vez no processador",
        37 => "Um aviso de outra thread",
        39 => "Uma falha de memória",
        _ => "Outro motivo",
    }
}

/// O que se sabe de uma thread além do que ela mesma informa.
type Known<'a> = (&'a HashMap<u32, crate::metrics::ThreadCount>, &'a HashMap<u32, String>);

/// O que ela gastou desde a leitura anterior: a parte de um processador, em %, e as trocas de
/// contexto por segundo.
#[derive(Clone, Copy, Default)]
struct Pace {
    cpu: f64,
    switches: f64,
}

/// Os processadores em que ela pode rodar, contados como na coluna do ideal: 64 por grupo.
fn affinity_text(affinity: Option<(u16, u64)>) -> String {
    match affinity {
        Some((0, mask)) => actions::cpu_list(mask),
        Some((group, mask)) => format!("Grupo {group}: {}", actions::cpu_list(mask)),
        None => String::new(),
    }
}

/// A ordem das linhas na coluna escolhida; o segundo de cada par é o ritmo de agora.
fn compare(a: &(Thread, Pace), b: &(Thread, Pace), column: usize, known: Known, now: &dyn Fn(u32) -> Option<u32>, start: &dyn Fn(usize) -> String) -> std::cmp::Ordering {
    let ((a, a_used), (b, b_used)) = (a, b);
    match column {
        0 => a.id.cmp(&b.id),
        1 | 20 => a_used.cpu.total_cmp(&b_used.cpu),
        2 => a.cpu.cmp(&b.cpu),
        3 => a.priority.cmp(&b.priority),
        4 => a.base_priority.cmp(&b.base_priority),
        5 => a.ideal.cmp(&b.ideal),
        6 => now(a.id).cmp(&now(b.id)),
        8 => texts(a.name.as_deref().unwrap_or(""), b.name.as_deref().unwrap_or("")),
        9..=14 => {
            let of = |id: u32| known.0.get(&id).copied().unwrap_or_default();
            let (a, b) = (of(a.id), of(b.id));
            match column {
                9 => texts(&crate::lang::tr(state_text(a.state)), &crate::lang::tr(state_text(b.state))),
                10 => texts(&crate::lang::tr(wait_text(a.state, a.wait)), &crate::lang::tr(wait_text(b.state, b.wait))),
                11 => a.switches.cmp(&b.switches),
                12 => a.created.cmp(&b.created),
                13 => a.kernel.cmp(&b.kernel),
                _ => a.user.cmp(&b.user),
            }
        }
        15 => {
            let of = |id: u32| known.1.get(&id).map_or("", String::as_str);
            texts(of(a.id), of(b.id))
        }
        16 => a.io_pending.cmp(&b.io_pending),
        17 => a.io_priority.cmp(&b.io_priority),
        18 => a.memory_priority.cmp(&b.memory_priority),
        19 => a.critical.cmp(&b.critical),
        21 => {
            let of = |id: u32| known.0.get(&id).and_then(crate::metrics::ThreadCount::stopped_for);
            of(a.id).cmp(&of(b.id))
        }
        22 => a_used.switches.total_cmp(&b_used.switches),
        23 => a.cycles.cmp(&b.cycles),
        24 => a.suspended.cmp(&b.suspended),
        25 => a.affinity.cmp(&b.affinity),
        26 => a.eco.cmp(&b.eco),
        _ => texts(&start(a.start), &start(b.start)),
    }
}

struct State {
    pid: u32,
    name: String,
    list: HWND,
    /// As threads na ordem em que estão na lista.
    threads: Vec<Thread>,
    /// Tempo de CPU e trocas de contexto de cada uma na leitura anterior, e quando ela foi feita.
    previous: HashMap<u32, (u64, Option<u32>)>,
    at: Instant,
    /// Os módulos do processo (base, tamanho, nome), para dar nome ao início.
    modules: Vec<(usize, usize, String)>,
    /// O serviço de cada thread já perguntada ("" = nenhum).
    services: HashMap<u32, String>,
    /// O que cada linha mostra, para só reescrever o que mudou.
    shown: Vec<[String; COLUMNS.len()]>,
    sort: ui::Sort,
    /// O que o texto de estado do rastreamento mostra agora.
    trace: String,
}

fn state(hwnd: HWND) -> Option<&'static mut State> {
    // SAFETY: o ponteiro é posto por `open` e só é liberado em WM_DESTROY; a
    // janela vive numa thread só e ninguém guarda a referência entre mensagens.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State).as_mut() }
}

/// Abre a janela de threads do processo.
pub fn open(owner: HWND, pid: u32, name: &str) {
    let (width, height) = (900, 430);
    let title = format!("Threads de {name} (PID {pid})");
    let Ok(d) = Dialog::create(w!("ExploreYourSystemThreads"), &title, wndproc, width, height, Some(owner), false) else { return };
    let style = WS_TABSTOP.0 | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS;
    let list = d.add(WC_LISTVIEWW, "", style, WS_EX_CLIENTEDGE, ID_LIST, 12, 12, width - 24, height - 64);
    unsafe {
        send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize);
        for (i, (title, column_width, right)) in COLUMNS.iter().enumerate() {
            let mut text = localized(title);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                // A primeira coluna de uma ListView é sempre alinhada à esquerda.
                fmt: if *right && i > 0 { LVCFMT_RIGHT } else { LVCFMT_LEFT },
                cx: ui::column_width(title, *column_width, d.dpi).max(d.px(*column_width)),
                pszText: PWSTR(text.as_mut_ptr()),
                ..Default::default()
            };
            send(list, LVM_INSERTCOLUMNW, i, &column as *const _ as isize);
        }
    }
    ui::restore_widths(list, KEY);
    let none = WINDOW_EX_STYLE(0);
    let button = WS_TABSTOP.0 | BS_PUSHBUTTON as u32;
    let y = height - 40;
    d.add(w!("BUTTON"), "Suspender", button | WS_GROUP.0, none, ID_SUSPEND, 12, y, 96, 26);
    d.add(w!("BUTTON"), "Retomar", button, none, ID_RESUME, 114, y, 96, 26);
    d.add(w!("BUTTON"), "Finalizar…", button, none, ID_TERMINATE, 216, y, 96, 26);
    d.add(w!("BUTTON"), "Prioridade ▾", button, none, ID_PRIORITY, 318, y, 110, 26);
    d.add(w!("STATIC"), "", 0, none, ID_TRACE, 440, y + 5, width - 440 - 120, 18);
    d.add(w!("BUTTON"), "Fechar", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_CLOSE, width - 12 - 96, y, 96, 26);

    let modules = crate::process::modules(pid).map(|list| list.into_iter().map(|m| (m.base, m.size as usize, m.name)).collect()).unwrap_or_default();
    let state = Box::new(State { pid, name: name.to_string(), list, threads: Vec::new(), previous: HashMap::new(), at: Instant::now(), modules, services: HashMap::new(), shown: Vec::new(), sort: ui::load_sort(KEY, COLUMNS.len()), trace: String::new() });
    unsafe {
        SetWindowLongPtrW(d.hwnd, GWLP_USERDATA, Box::into_raw(state) as crate::compat::WindowLong);
        SetTimer(Some(d.hwnd), TIMER, 1000, None);
    }
    if let Some(state) = self::state(d.hwnd) {
        ui::sort_arrow(list, 0..COLUMNS.len(), state.sort);
    }
    update(d.hwnd);
    d.show();
}

fn priority_text(priority: Option<i32>) -> String {
    match priority {
        Some(value) => LEVELS.iter().find(|(_, level)| *level == value).map_or(value.to_string(), |(name, _)| name.to_string()),
        None => String::new(),
    }
}

/// Vazio quando não chega a aparecer com as casas pedidas.
fn percent(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}").replace('.', ",");
    if text.bytes().any(|c| c.is_ascii_digit() && c != b'0') { text } else { String::new() }
}

/// "ntdll.dll+0x1a2b" quando o endereço cai dentro de um módulo conhecido.
fn start_text(state: &State, address: usize) -> String {
    if address == 0 {
        return String::new();
    }
    match state.modules.iter().find(|(base, size, _)| address >= *base && address < base + size) {
        Some((base, _, name)) => format!("{name}+0x{:x}", address - base),
        None => format!("0x{address:x}"),
    }
}

/// Relê as threads e põe a lista em dia, mantendo a seleção.
fn update(hwnd: HWND) {
    let Some(state) = state(hwnd) else { return };
    // O processador em que cada thread está vem do rastreamento do kernel.
    crate::etwcpu::want();
    let trace = format!("Processador atual: {}", crate::etwcpu::state());
    if trace != state.trace {
        if let Ok(label) = crate::ui::item(hwnd, ID_TRACE) {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(label, PCWSTR(localized(&trace).as_ptr()));
            }
        }
        state.trace = trace;
    }
    let elapsed = state.at.elapsed().as_secs_f64().max(0.001);
    // Cada thread com a parte de um núcleo usada desde a leitura anterior.
    let counts = crate::metrics::thread_counts(state.pid);
    let used = |thread: &Thread| {
        state.previous.get(&thread.id).map_or(Pace::default(), |(cpu, switches)| Pace {
            cpu: thread.cpu.saturating_sub(*cpu) as f64 / 1e7 / elapsed * 100.0,
            switches: switches.zip(counts.get(&thread.id)).map_or(0.0, |(before, now)| now.switches.wrapping_sub(before) as f64 / elapsed),
        })
    };
    let processors = crate::with_app(|app| app.metrics.cores).unwrap_or(1).max(1) as f64;
    let mut threads: Vec<(Thread, Pace)> = actions::threads(state.pid).into_iter().map(|t| { let used = used(&t); (t, used) }).collect();
    threads.sort_by_key(|(t, _)| t.id);
    // Só um processo que hospeda serviços tem o que perguntar, e a resposta não muda.
    if crate::with_app(|app| app.metrics.services.contains_key(&state.pid)) == Some(true) {
        state.services.retain(|id, _| threads.iter().any(|(t, _)| t.id == *id));
        for (thread, _) in &threads {
            state.services.entry(thread.id).or_insert_with(|| crate::memory::thread_service(state.pid, thread.id).unwrap_or_default());
        }
    }
    if let Some((column, descending)) = state.sort {
        let now = |id: u32| crate::etwcpu::thread(id).map(|(cpu, _)| cpu as u32);
        let start = |address: usize| start_text(state, address);
        threads.sort_by(|a, b| {
            let order = compare(a, b, column, (&counts, &state.services), &now, &start);
            if descending { order.reverse() } else { order }
        });
    }
    let selected = selected(state).map(|t| t.id);
    let moved = threads.len() != state.threads.len() || threads.iter().zip(&state.threads).any(|((a, _), b)| a.id != b.id);
    let list = state.list;
    let set = |row: usize, column: usize, text: &str, insert: bool| {
        // O nome da thread e o do serviço são de quem os deu.
        let mut text = if matches!(column, 8 | 15) { ui::wide(text) } else { localized(text) };
        let item = LVITEMW { mask: LVIF_TEXT, iItem: row as i32, iSubItem: column as i32, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
        unsafe { send(list, if insert { LVM_INSERTITEMW } else { LVM_SETITEMTEXTW }, row, &item as *const _ as isize) };
    };
    let rows: Vec<[String; COLUMNS.len()]> = threads
        .iter()
        .map(|(thread, used)| {
            let clock = |time: u64| { let seconds = time / 10_000_000; format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60) };
            let count = counts.get(&thread.id).copied();
            let told = |text: &dyn Fn(&crate::metrics::ThreadCount) -> String| count.as_ref().map_or(String::new(), text);
            [
                thread.id.to_string(),
                percent(used.cpu, 1),
                clock(thread.cpu),
                priority_text(thread.priority),
                thread.base_priority.to_string(),
                thread.ideal.map_or(String::new(), |cpu| format!("CPU {cpu}")),
                match crate::etwcpu::thread(thread.id) {
                    Some((cpu, true)) => format!("CPU {cpu} (rodando)"),
                    Some((cpu, false)) => format!("CPU {cpu}"),
                    None => String::new(),
                },
                start_text(state, thread.start),
                thread.name.clone().unwrap_or_default(),
                told(&|count| state_text(count.state).to_string()),
                told(&|count| wait_text(count.state, count.wait).to_string()),
                told(&|count| crate::perf::thousands(count.switches as u64)),
                told(&|count| crate::process::local_time(count.created)),
                told(&|count| clock(count.kernel)),
                told(&|count| clock(count.user)),
                state.services.get(&thread.id).cloned().unwrap_or_default(),
                actions::yes_no(thread.io_pending).to_string(),
                actions::io_text(thread.io_priority).to_string(),
                actions::memory_text(thread.memory_priority).to_string(),
                actions::yes_no(thread.critical).to_string(),
                // Dividida por todos, a de uma thread só costuma ser pequena.
                percent(used.cpu / processors, 2),
                told(&|count| count.stopped_for().map_or(String::new(), crate::facts::lasted)),
                if used.switches >= 0.5 { crate::perf::thousands(used.switches.round() as u64) } else { String::new() },
                thread.cycles.map_or(String::new(), crate::perf::thousands),
                thread.suspended.map_or(String::new(), |count| count.to_string()),
                affinity_text(thread.affinity),
                actions::yes_no(thread.eco).to_string(),
            ]
        })
        .collect();
    // As linhas que sobram saem, as que faltam entram, e o resto só troca de
    // texto: a lista não pisca nem perde a rolagem.
    for row in (rows.len()..state.shown.len()).rev() {
        unsafe { send(list, LVM_DELETEITEM, row, 0) };
    }
    for (row, cells) in rows.iter().enumerate() {
        let before = state.shown.get(row);
        for (column, text) in cells.iter().enumerate() {
            if before.is_none_or(|before| before[column] != *text) {
                set(row, column, text, column == 0 && before.is_none());
            }
        }
    }
    state.shown = rows;
    state.previous = threads.iter().map(|(t, _)| (t.id, (t.cpu, counts.get(&t.id).map(|count| count.switches)))).collect();
    state.at = Instant::now();
    state.threads = threads.into_iter().map(|(t, _)| t).collect();
    if moved && let Some(id) = selected {
        // A seleção acompanha a thread, não a linha.
        let both = windows::Win32::UI::Controls::LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
        let (row, on) = match state.threads.iter().position(|t| t.id == id) {
            Some(row) => (row, both),
            None => (usize::MAX, Default::default()),
        };
        let item = LVITEMW { mask: LVIF_STATE, state: on, stateMask: both, ..Default::default() };
        unsafe { send(list, LVM_SETITEMSTATE, row, &item as *const _ as isize) };
    }
    ui::remember_widths(list, KEY, COLUMNS.len());
}

/// A thread da linha selecionada.
fn selected(state: &State) -> Option<&Thread> {
    let row = unsafe { send(state.list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize) };
    state.threads.get(usize::try_from(row).ok()?)
}

fn warn(hwnd: HWND, text: &str) {
    unsafe {
        MessageBoxW(Some(hwnd), PCWSTR(localized(text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
    }
}

#[cfg(test)]
#[test]
fn estados_e_motivos() {
    assert_eq!((state_text(5), wait_text(5, 6), wait_text(2, 6)), ("Esperando", "Um objeto ou uma mensagem", ""));
    // As duas séries do Windows dizem o mesmo.
    assert!((0..7).all(|reason| wait_text(5, reason) == wait_text(5, reason + 7)));
    assert_eq!((percent(0.04, 1), percent(12.34, 1), percent(0.034, 2)), (String::new(), "12,3".into(), "0,03".into()));
    assert_eq!((affinity_text(Some((0, 0b1011))), affinity_text(Some((1, 3))), affinity_text(None)), ("0–1, 3".into(), "Grupo 1: 0–1".into(), String::new()));
    let mine = crate::metrics::thread_counts(std::process::id());
    println!("{:?}", mine.iter().take(4).map(|(id, count)| (id, count, count.stopped_for())).collect::<Vec<_>>());
    for thread in actions::threads(std::process::id()) {
        println!("{} ciclos {:?} suspensa {:?} afinidade {:?} economia {:?}", thread.id, thread.cycles, thread.suspended, thread.affinity, thread.eco);
    }
}

/// O menu de prioridades (e, com `full`, as outras ações), aberto em `at`.
fn menu(hwnd: HWND, at: POINT, full: bool) {
    let Some(state) = state(hwnd) else { return };
    let current = selected(state).and_then(|t| t.priority);
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let levels = |menu| {
            for (i, (name, level)) in LEVELS.iter().enumerate() {
                let flags = if current == Some(*level) { MF_STRING | MF_CHECKED } else { MF_STRING };
                let _ = AppendMenuW(menu, flags, ID_LEVEL + i, PCWSTR(localized(name).as_ptr()));
            }
        };
        if full {
            let _ = AppendMenuW(menu, MF_STRING, ID_SUSPEND, PCWSTR(localized("Suspender").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, ID_RESUME, PCWSTR(localized("Retomar").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, ID_TERMINATE, PCWSTR(localized("Finalizar…").as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            if let Ok(sub) = CreatePopupMenu() {
                levels(sub);
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized("Prioridade").as_ptr()));
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, ID_STACK, PCWSTR(localized("Pilha de chamadas (para a thread por um instante)…").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, ID_CHAIN, PCWSTR(localized("O que ela está esperando…").as_ptr()));
        } else {
            levels(menu);
        }
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        chosen
    };
    if chosen != 0 {
        command(hwnd, chosen);
    }
}

fn command(hwnd: HWND, id: usize) {
    let Some(state) = state(hwnd) else { return };
    let (pid, name) = (state.pid, state.name.clone());
    let Some(thread) = selected(state).map(|t| t.id) else {
        if matches!(id, ID_SUSPEND | ID_RESUME | ID_TERMINATE | ID_PRIORITY | ID_STACK | ID_CHAIN) || (ID_LEVEL..ID_LEVEL + LEVELS.len()).contains(&id) {
            warn(hwnd, "Selecione uma thread na lista.");
        }
        return;
    };
    let result = match id {
        ID_SUSPEND => actions::thread_suspend(pid, thread, true).map(|_| ()),
        ID_RESUME => actions::thread_suspend(pid, thread, false).map(|_| ()),
        ID_TERMINATE => {
            let question = format!(
                "Finalizar a thread {thread} de {name} (PID {pid})?\n\nA thread é cortada no meio do que estava fazendo: o programa pode travar, corromper dados ou fechar."
            );
            let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
            if unsafe { MessageBoxW(Some(hwnd), PCWSTR(localized(&question).as_ptr()), w!("Explore your System"), style) } != IDYES {
                return;
            }
            actions::thread_terminate(pid, thread)
        }
        ID_STACK => {
            let title = format!("Pilha de chamadas da thread {thread} de {name} (PID {pid})");
            let note = "A mais recente em cima. Para ler, a thread foi parada por um instante. Os nomes são os que os módulos publicam: uma função interna aparece como outra, próxima dela.";
            return crate::sheet::open(hwnd, &title, note, &crate::callstack::STACK, std::sync::Arc::new(move || crate::callstack::stack(pid, thread)));
        }
        ID_CHAIN => {
            let title = format!("O que a thread {thread} de {name} (PID {pid}) está esperando");
            let note = "Cada linha espera pela de baixo. A última é quem precisa andar para as outras seguirem.";
            return crate::sheet::open(hwnd, &title, note, &crate::callstack::CHAIN, std::sync::Arc::new(move || crate::callstack::chain(thread)));
        }
        ID_PRIORITY => {
            // Abre o menu de prioridades logo abaixo do botão.
            let mut rect = RECT::default();
            if let Ok(button) = crate::ui::item(hwnd, ID_PRIORITY) {
                unsafe {
                    let _ = GetWindowRect(button, &mut rect);
                }
            }
            return menu(hwnd, POINT { x: rect.left, y: rect.bottom }, false);
        }
        id if (ID_LEVEL..ID_LEVEL + LEVELS.len()).contains(&id) => actions::thread_set_priority(pid, thread, LEVELS[id - ID_LEVEL].1),
        _ => return,
    };
    if let Err(error) = result {
        warn(hwnd, &format!("Não foi possível concluir a operação na thread {thread} de {name}.\n\n{}", error.message()));
    }
    update(hwnd);
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_CLOSE => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                id => command(hwnd, id),
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa
            // com NMHDR; em LVN_COLUMNCLICK, para um NMLISTVIEW.
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            if header.idFrom == ID_LIST && header.code == LVN_COLUMNCLICK
                && let Some(state) = state(hwnd)
            {
                let column = unsafe { &*(lparam.0 as *const NMLISTVIEW) }.iSubItem.clamp(0, COLUMNS.len() as i32 - 1) as usize;
                // "Processador atual" é texto na tela e número na conta.
                state.sort = ui::next_sort(state.sort, column, COLUMNS[column].2 || matches!(column, 6 | 12));
                ui::save_sort(KEY, state.sort);
                ui::sort_arrow(state.list, 0..COLUMNS.len(), state.sort);
                update(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            update(hwnd);
            LRESULT(0)
        }
        WM_CONTEXTMENU if state(hwnd).is_some_and(|s| s.list.0 == wparam.0 as *mut c_void) => {
            let mut at = POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: (lparam.0 >> 16 & 0xFFFF) as i16 as i32 };
            // Pelo teclado (Shift+F10) a posição vem como −1: usa a do cursor.
            if lparam.0 == -1 {
                unsafe {
                    let _ = GetCursorPos(&mut at);
                }
            }
            menu(hwnd, at, true);
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER);
                let state = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut State;
                if !state.is_null() {
                    drop(Box::from_raw(state));
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
