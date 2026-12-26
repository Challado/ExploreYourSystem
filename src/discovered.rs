//! "Descoberto em": quando o Explore your System viu cada executável pela primeira
//! vez. A data é local, guardada num arquivo ao lado das configurações; nada
//! é consultado na internet.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct State {
    file: Option<PathBuf>,
    /// Caminho em minúsculas → data (FILETIME).
    seen: HashMap<String, i64>,
    dirty: bool,
    saved: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Agora, como FILETIME (unidades de 100 ns desde 1601).
fn now() -> i64 {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    ((unix + 11_644_473_600) * 10_000_000) as i64
}

/// Carrega o arquivo (uma linha por executável: data, tabulação, caminho).
pub fn load(file: PathBuf) {
    let mut seen = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(&file) {
        for line in text.lines() {
            if let Some((date, path)) = line.split_once('\t') {
                if let Ok(date) = date.trim().parse::<i64>() {
                    seen.insert(path.to_string(), date);
                }
            }
        }
    }
    if let Ok(mut state) = STATE.lock() {
        *state = Some(State { file: Some(file), seen, dirty: false, saved: None });
    }
}

/// Quando este executável foi visto pela primeira vez; se é a primeira,
/// anota agora. Zero para caminho vazio.
pub fn seen(path: &str) -> i64 {
    if path.is_empty() {
        return 0;
    }
    let Ok(mut guard) = STATE.lock() else { return 0 };
    let state = guard.get_or_insert_with(State::default);
    let key = path.to_lowercase();
    if let Some(date) = state.seen.get(&key) {
        return *date;
    }
    let date = now();
    state.seen.insert(key, date);
    state.dirty = true;
    date
}

/// A data mais antiga entre os que começam assim: quando se olhou para eles pela primeira vez.
pub fn first(start: &str) -> i64 {
    let guard = STATE.lock();
    guard.ok().and_then(|state| state.as_ref()?.seen.iter().filter(|(key, _)| key.starts_with(start)).map(|(_, date)| *date).min()).unwrap_or(0)
}

/// Grava o que mudou: no máximo uma vez por minuto, ou já com `force`.
pub fn save(force: bool) {
    let Ok(mut guard) = STATE.lock() else { return };
    let Some(state) = guard.as_mut() else { return };
    if !state.dirty || (!force && state.saved.is_some_and(|at| at.elapsed().as_secs() < 60)) {
        return;
    }
    let Some(file) = state.file.clone() else { return };
    let mut lines: Vec<(&String, &i64)> = state.seen.iter().collect();
    lines.sort();
    let mut text = String::with_capacity(lines.len() * 80);
    for (path, date) in lines {
        text.push_str(&format!("{date}\t{path}\n"));
    }
    // Grava ao lado e troca: uma queda no meio não estraga o arquivo.
    let temporary = file.with_extension("tmp");
    if std::fs::write(&temporary, text).is_ok() && std::fs::rename(&temporary, &file).is_ok() {
        state.dirty = false;
    }
    state.saved = Some(Instant::now());
}
