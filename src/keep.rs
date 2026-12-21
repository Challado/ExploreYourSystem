//! Prioridade e afinidade permanentes: o usuário escolhe uma prioridade (ou
//! os processadores) para um programa e a escolha passa a ser aplicada a toda
//! cópia dele que aparecer, inclusive nas próximas vezes em que o Explore your System
//! rodar.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use crate::metrics::Metrics;
use crate::settings::Store;
use crate::{process, with_app};

const KEY: &str = "priority.keep";
const AFFINITY_KEY: &str = "affinity.keep";

thread_local! {
    /// Nome do executável (minúsculas) → classe de prioridade do Windows.
    static RULES: RefCell<HashMap<String, u32>> = RefCell::new(HashMap::new());
    /// Nome do executável (minúsculas) → máscara dos processadores permitidos.
    static AFFINITIES: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
    /// Processos (PID, criação) que já receberam o que as regras mandam.
    static APPLIED: RefCell<HashSet<(u32, i64)>> = RefCell::new(HashSet::new());
    static AGE: Cell<u8> = const { Cell::new(0) };
}

/// Lê as regras gravadas: `nome:classe|nome:classe` (nenhum dos dois
/// separadores pode aparecer num nome de arquivo).
pub fn load(store: &Store) {
    let rules = store
        .get(KEY)
        .unwrap_or("")
        .split('|')
        .filter_map(|rule| {
            let (name, class) = rule.rsplit_once(':')?;
            Some((name.to_lowercase(), class.parse().ok()?))
        })
        .collect();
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
    RULES.with_borrow(|rules| !rules.is_empty()) || AFFINITIES.with_borrow(|rules| !rules.is_empty())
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
    APPLIED.with_borrow_mut(HashSet::clear);
    with_app(|app| {
        app.store.set(AFFINITY_KEY, text);
        app.store.save();
    });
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
    let text = RULES.with_borrow_mut(|rules| {
        match class {
            Some(class) => rules.insert(name.to_lowercase(), class),
            None => rules.remove(&name.to_lowercase()),
        };
        let mut list: Vec<String> = rules.iter().map(|(name, class)| format!("{name}:{class}")).collect();
        list.sort();
        list.join("|")
    });
    // As cópias que já estão rodando recebem a prioridade nova.
    APPLIED.with_borrow_mut(HashSet::clear);
    with_app(|app| {
        app.store.set(KEY, text);
        app.store.save();
    });
}

/// Aplica as regras aos processos que ainda não as receberam.
pub fn enforce(m: &Metrics) {
    let pending: Vec<(u32, i64, Option<u32>, Option<usize>)> = RULES.with_borrow(|rules| {
        AFFINITIES.with_borrow(|affinities| {
            APPLIED.with_borrow(|applied| {
                m.procs
                    .values()
                    .filter(|p| p.ended.is_none() && !applied.contains(&(p.pid, p.create)))
                    .filter_map(|p| {
                        let name = p.name.to_lowercase();
                        let (class, mask) = (rules.get(&name).copied(), affinities.get(&name).copied());
                        (class.is_some() || mask.is_some()).then_some((p.pid, p.create, class, mask))
                    })
                    .collect()
            })
        })
    });
    APPLIED.with_borrow_mut(|applied| {
        if applied.len() > 4096 {
            applied.retain(|(pid, create)| m.procs.get(pid).is_some_and(|p| p.create == *create));
        }
        for (pid, create, class, mask) in pending {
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
            applied.insert((pid, create));
        }
    });
}
