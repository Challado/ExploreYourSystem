//! Escolhas permanentes: o usuário escolhe a prioridade, os processadores ou um
//! dos modos (`Mode`) de um programa e a escolha passa a ser aplicada a toda
//! cópia dele que aparecer, inclusive nas próximas vezes em que o Explore your System
//! rodar.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use crate::metrics::Metrics;
use crate::settings::Store;
use crate::{process, with_app};

const KEY: &str = "priority.keep";
const AFFINITY_KEY: &str = "affinity.keep";

/// Os modos que também podem ser permanentes, além da prioridade e da
/// afinidade. O valor é o da ação: o nível, ou 1 e 0 para ligado e desligado.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Io,
    Memory,
    Eco,
    Boost,
}

/// Cada modo e a chave em que é gravado (`nome:valor|nome:valor`).
const MODES: [(Mode, &str); 4] = [(Mode::Io, "io.keep"), (Mode::Memory, "memory.keep"), (Mode::Eco, "eco.keep"), (Mode::Boost, "boost.keep")];

type ModeRules = [HashMap<String, u32>; MODES.len()];

thread_local! {
    /// Nome do executável (minúsculas) → classe de prioridade do Windows.
    static RULES: RefCell<HashMap<String, u32>> = RefCell::new(HashMap::new());
    /// Nome do executável (minúsculas) → máscara dos processadores permitidos.
    static AFFINITIES: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
    /// Nome do executável (minúsculas) → valor, para cada modo de `MODES`.
    static MODE_RULES: RefCell<ModeRules> = RefCell::new(Default::default());
    /// Processos (PID, criação) que já receberam o que as regras mandam.
    static APPLIED: RefCell<HashSet<(u32, i64)>> = RefCell::new(HashSet::new());
    static AGE: Cell<u8> = const { Cell::new(0) };
}

/// Lê as regras gravadas: `nome:classe|nome:classe` (nenhum dos dois
/// separadores pode aparecer num nome de arquivo).
pub fn load(store: &Store) {
    let read = |key: &str| -> HashMap<String, u32> {
        let rule = |rule: &str| {
            let (name, value) = rule.rsplit_once(':')?;
            Some((name.to_lowercase(), value.parse().ok()?))
        };
        store.get(key).unwrap_or("").split('|').filter_map(rule).collect()
    };
    MODE_RULES.set(MODES.map(|(_, key)| read(key)));
    let rules = read(KEY);
    RULES.set(rules);
    // As máscaras, em hexadecimal: `nome:f0|nome:1`.
    let affinities = store
        .get(AFFINITY_KEY)
        .unwrap_or("")
        .split('|')
        .filter_map(|rule| {
            let (name, mask) = rule.rsplit_once(':')?;
            Some((name.to_lowercase(), usize::from_str_radix(mask, 16).ok().filter(|mask| *mask != 0)?))
        })
        .collect();
    AFFINITIES.set(affinities);
}

pub fn any() -> bool {
    RULES.with_borrow(|rules| !rules.is_empty())
        || AFFINITIES.with_borrow(|rules| !rules.is_empty())
        || MODE_RULES.with_borrow(|modes| modes.iter().any(|rules| !rules.is_empty()))
}

/// O valor guardado de um modo para o programa, se houver.
pub fn mode_rule(mode: Mode, name: &str) -> Option<u32> {
    MODE_RULES.with_borrow(|modes| modes[mode as usize].get(&name.to_lowercase()).copied())
}

/// Cria, troca ou apaga (`None`) a regra de um modo de um programa, e grava.
pub fn set_mode(mode: Mode, name: &str, value: Option<u32>) {
    let text = MODE_RULES.with_borrow_mut(|modes| change(&mut modes[mode as usize], name, value));
    store(MODES[mode as usize].1, text);
}

/// Muda uma regra e devolve o texto a gravar.
fn change(rules: &mut HashMap<String, u32>, name: &str, value: Option<u32>) -> String {
    match value {
        Some(value) => rules.insert(name.to_lowercase(), value),
        None => rules.remove(&name.to_lowercase()),
    };
    let mut list: Vec<String> = rules.iter().map(|(name, value)| format!("{name}:{value}")).collect();
    list.sort();
    list.join("|")
}

/// Grava as regras; as cópias que já estão rodando recebem a mudança.
fn store(key: &str, text: String) {
    APPLIED.with_borrow_mut(HashSet::clear);
    with_app(|app| {
        app.store.set(key, text);
        app.store.save();
    });
}

fn apply_mode(mode: Mode, pid: u32, create: i64, value: u32) {
    use crate::actions;
    let _ = match mode {
        Mode::Io => actions::set_io_priority(pid, create, value.min(2)),
        Mode::Memory => actions::set_memory_priority(pid, create, value.clamp(1, 5)),
        Mode::Eco => actions::set_eco(pid, create, value != 0),
        Mode::Boost => actions::set_boost(pid, create, value != 0),
    };
}

/// Os processadores guardados para o programa, se houver.
pub fn affinity_rule(name: &str) -> Option<usize> {
    AFFINITIES.with_borrow(|rules| rules.get(&name.to_lowercase()).copied())
}

/// Cria, troca ou apaga (`None`) a regra de afinidade de um programa, e grava.
pub fn set_affinity(name: &str, mask: Option<usize>) {
    let text = AFFINITIES.with_borrow_mut(|rules| {
        match mask.filter(|mask| *mask != 0) {
            Some(mask) => rules.insert(name.to_lowercase(), mask),
            None => rules.remove(&name.to_lowercase()),
        };
        let mut list: Vec<String> = rules.iter().map(|(name, mask)| format!("{name}:{mask:x}")).collect();
        list.sort();
        list.join("|")
    });
    store(AFFINITY_KEY, text);
}

/// De tantos em tantos tiques vale reler os processos só por causa das regras.
pub fn due() -> bool {
    let age = (AGE.get() + 1) % 3;
    AGE.set(age);
    age == 0
}

/// A classe de prioridade guardada para o programa, se houver.
pub fn rule(name: &str) -> Option<u32> {
    RULES.with_borrow(|rules| rules.get(&name.to_lowercase()).copied())
}

/// Cria, troca ou apaga (`None`) a regra de um programa, e grava.
pub fn set(name: &str, class: Option<u32>) {
    let text = RULES.with_borrow_mut(|rules| change(rules, name, class));
    store(KEY, text);
}

/// Aplica as regras aos processos que ainda não as receberam.
pub fn enforce(m: &Metrics) {
    struct Pending {
        pid: u32,
        create: i64,
        class: Option<u32>,
        mask: Option<usize>,
        modes: [Option<u32>; MODES.len()],
    }
    let pending: Vec<Pending> = APPLIED.with_borrow(|applied| {
        m.procs
            .values()
            .filter(|p| p.ended.is_none() && !applied.contains(&(p.pid, p.create)))
            .filter_map(|p| {
                let (class, mask, modes) = (rule(&p.name), affinity_rule(&p.name), MODES.map(|(mode, _)| mode_rule(mode, &p.name)));
                let any = class.is_some() || mask.is_some() || modes.iter().any(Option::is_some);
                any.then_some(Pending { pid: p.pid, create: p.create, class, mask, modes })
            })
            .collect()
    });
    APPLIED.with_borrow_mut(|applied| {
        if applied.len() > 4096 {
            applied.retain(|(pid, create)| m.procs.get(pid).is_some_and(|p| p.create == *create));
        }
        for Pending { pid, create, class, mask, modes } in pending {
            // Uma tentativa por processo: se o Windows negar, não adianta insistir.
            if let Some(class) = class {
                let _ = process::set_priority(pid, create, class);
            }
            if let Some(mask) = mask {
                // Só os processadores que existem nesta máquina.
                let allowed = process::affinity(pid).map_or(mask, |(_, system)| mask & system);
                if allowed != 0 {
                    let _ = process::set_affinity(pid, create, allowed);
                }
            }
            for ((mode, _), value) in MODES.into_iter().zip(modes) {
                if let Some(value) = value {
                    apply_mode(mode, pid, create, value);
                }
            }
            applied.insert((pid, create));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regras_de_modo() {
        // O índice de cada modo é o da linha dele em `MODES`.
        for (index, (mode, _)) in MODES.into_iter().enumerate() {
            assert_eq!(mode as usize, index);
        }
        let mut rules = HashMap::new();
        change(&mut rules, "Jogo.exe", Some(2));
        assert_eq!(change(&mut rules, "antivirus.exe", Some(0)), "antivirus.exe:0|jogo.exe:2");
        assert_eq!(change(&mut rules, "JOGO.EXE", None), "antivirus.exe:0");
    }
}
