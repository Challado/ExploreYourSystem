//! As páginas que demoram a ler (serviços, módulos, dispositivos, eventos…) são lidas
//! noutra linha de execução: a janela não para, e mostra "Lendo…" até elas chegarem.
//!
//! São dois balcões: no segundo vai a parte que pode ficar presa por muito tempo, como uma
//! impressora de rede que não responde. Quem trabalha neles não toca no estado do programa.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use alloc::vec::Vec;

use crate::cell::Global;
use crate::pages::{self, Row};
use crate::win::*;

/// O recado de que uma parte ficou pronta.
pub const WM_READY: u32 = 0x8003;

/// O que se pediu: a vez, a página, a parte e os processos.
type Order = (u32, usize, usize, Vec<u32>);

/// Livre (0), trabalhando (1) ou com a resposta pronta (2). O pedido e a resposta só têm
/// um dono em cada um desses momentos.
struct Desk {
    state: AtomicU32,
    order: UnsafeCell<Order>,
    rows: UnsafeCell<Vec<Row>>,
}

unsafe impl Sync for Desk {}

impl Desk {
    const fn new() -> Self {
        Self { state: AtomicU32::new(0), order: UnsafeCell::new((0, 0, 0, Vec::new())), rows: UnsafeCell::new(Vec::new()) }
    }
}

static DESKS: [Desk; 2] = [Desk::new(), Desk::new()];
/// Quem recebe o recado.
static OWNER: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn work(desk: usize) -> u32 {
    unsafe {
        let desk = &*(desk as *const Desk);
        let (_, page, part, pids) = &*desk.order.get();
        *desk.rows.get() = pages::gather(*page, *part, pids);
        desk.state.store(2, Ordering::Release);
        PostMessageA(OWNER.load(Ordering::Relaxed), WM_READY, 0, 0);
    }
    0
}

#[derive(Default)]
struct Wait {
    turn: u32,
    page: usize,
    /// As partes ainda por pedir, e as que chegaram.
    due: [bool; 2],
    parts: [Option<Vec<Row>>; 2],
}

static WAIT: Global<Option<Wait>> = Global::new(None);

/// As linhas de `page`, se chegou alguma parte desde a última vez. Com `now`, pede tudo de novo.
pub fn poll(owner: H, page: usize, now: bool, pids: impl Fn() -> Vec<u32>) -> Option<Vec<Row>> {
    OWNER.store(owner, Ordering::Relaxed);
    WAIT.with(|wait| {
        let wait = wait.get_or_insert_with(Wait::default);
        if now || wait.turn == 0 || wait.page != page {
            if wait.page != page {
                wait.parts = [None, None];
            }
            (wait.turn, wait.page, wait.due) = (wait.turn + 1, page, [true, page == pages::INFO]);
        }
        let mut fresh = false;
        for (part, desk) in DESKS.iter().enumerate() {
            if desk.state.load(Ordering::Acquire) == 2 {
                let (turn, rows) = unsafe { ((*desk.order.get()).0, core::mem::take(&mut *desk.rows.get())) };
                desk.state.store(0, Ordering::Release);
                // O que chegou para uma página que já saiu da tela não serve.
                if turn == wait.turn {
                    (wait.parts[part], fresh) = (Some(rows), true);
                }
            }
            if wait.due[part] && desk.state.load(Ordering::Acquire) == 0 {
                desk.state.store(1, Ordering::Relaxed);
                let mut id = 0;
                let thread = unsafe {
                    *desk.order.get() = (wait.turn, page, part, pids());
                    CreateThread(0, 0, work, desk as *const Desk as usize, 0, &mut id)
                };
                if thread == 0 {
                    desk.state.store(0, Ordering::Relaxed);
                } else {
                    wait.due[part] = false;
                    unsafe { CloseHandle(thread) };
                }
            }
        }
        fresh.then(|| {
            let mut rows: Vec<Row> = wait.parts.iter().flatten().flatten().cloned().collect();
            if page == pages::INFO && wait.parts[1].is_none() {
                rows.extend(pages::message("Lendo…", pages::PAGES[page].columns.len()));
            }
            rows
        })
    })
}
