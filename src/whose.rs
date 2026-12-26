//! De quem é o programa de uma linha (Conexões, Tarefas, Janelas): a empresa e a descrição do
//! arquivo, a conta, os privilégios e a linha de comando.
//!
//! Abre o processo e lê o arquivo dele: por isso, numa thread à parte, uma vez por processo.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use crate::metrics::Metrics;

#[derive(Clone, Default)]
pub struct Program {
    pub company: String,
    pub description: String,
    pub user: String,
    pub command: String,
    pub integrity: &'static str,
}

/// O número e a hora em que abriu: o número sozinho é reaproveitado.
type Id = (u32, i64);

#[derive(Default)]
struct State {
    known: Option<HashMap<Id, Program>>,
    wanted: Vec<(Id, String)>,
    busy: bool,
}

static STATE: Mutex<State> = Mutex::new(State { known: None, wanted: Vec::new(), busy: false });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// O que já se sabe do programa de um processo; o que falta é perguntado e chega depois.
pub fn of(m: &Metrics, pid: u32) -> Program {
    let Some(id) = m.procs.get(&pid).map(|p| (pid, p.create)) else { return Program::default() };
    let mut state = state();
    if let Some(program) = state.known.as_ref().and_then(|known| known.get(&id)) {
        return program.clone();
    }
    if !state.wanted.iter().any(|(asked, _)| *asked == id) {
        state.wanted.push((id, crate::sections::path_of(m, pid)));
    }
    if !state.busy {
        state.busy = std::thread::Builder::new().name("whose".into()).spawn(work).is_ok();
    }
    Program::default()
}

/// Esquece os processos que já se encerraram.
pub fn forget(m: &Metrics) {
    if let Some(known) = state().known.as_mut() {
        known.retain(|(pid, create), _| m.procs.get(pid).is_some_and(|p| p.create == *create));
    }
}

fn work() {
    let mut owners = None;
    loop {
        // Fica na lista enquanto é lido, para não ser pedido de novo.
        let next = {
            let mut state = state();
            let next = state.wanted.first().cloned();
            state.busy = next.is_some();
            next
        };
        let Some((id, path)) = next else { return };
        let found = read(id.0, &path, &mut owners);
        let mut state = state();
        state.known.get_or_insert_with(HashMap::new).insert(id, found);
        state.wanted.retain(|(asked, _)| *asked != id);
    }
}

/// Pergunta na hora, sem guardar: para quem já está numa thread própria.
pub fn read(pid: u32, path: &str, owners: &mut Option<HashMap<u32, String>>) -> Program {
    let identity = crate::process::identity(pid);
    let mut user = identity.user;
    if user.is_empty() {
        // O processo não deixou ler: o serviço de sessões sabe de quem ele é.
        user = owners.get_or_insert_with(crate::process::session_users).get(&pid).cloned().unwrap_or_default();
    }
    let file = crate::process::file_info(path);
    Program { company: file.company, description: file.description, user, command: crate::process::image(pid).1.unwrap_or_default(), integrity: identity.integrity }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_nosso_programa() {
        let mut m = Metrics::new();
        m.sample_detail();
        let me = std::process::id();
        let found = (0..200).map(|_| (of(&m, me), std::thread::sleep(std::time::Duration::from_millis(20))).0).find(|found| !found.integrity.is_empty()).expect("não respondeu");
        println!("{} | {} | {} | {}", found.user, found.integrity, found.company, found.command);
        m.procs.clear();
        forget(&m);
        assert!(state().known.as_ref().is_none_or(|known| !known.keys().any(|(pid, _)| *pid == me)));
    }
}
