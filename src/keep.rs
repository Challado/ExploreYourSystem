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
    Gpu,
    Eco,
    Boost,
    /// Os avisos (`alerts`): não mudam nada no programa.
    Opens,
    Closes,
    /// O valor é a porcentagem vezes 100, mais os minutos.
    Busy,
    /// O valor é em megabytes.
    Heavy,
}

/// Cada modo e a chave em que é gravado (`nome:valor|nome:valor`).
const MODES: [(Mode, &str); 9] = [
    (Mode::Io, "io.keep"),
    (Mode::Memory, "memory.keep"),
    (Mode::Gpu, "gpu.keep"),
    (Mode::Eco, "eco.keep"),
    (Mode::Boost, "boost.keep"),
    (Mode::Opens, "alert.opens.keep"),
    (Mode::Closes, "alert.closes.keep"),
    (Mode::Busy, "alert.busy.keep"),
    (Mode::Heavy, "alert.heavy.keep"),
];
/// Os que avisam, na ordem do menu.
pub const ALERTS: [Mode; 4] = [Mode::Opens, Mode::Closes, Mode::Busy, Mode::Heavy];

/// Os níveis da prioridade de E/S e o da memória, como aparecem nos menus e na
/// lista das escolhas permanentes.
pub const IO_LEVELS: [(&str, u32); 3] = [("Normal", 2), ("Baixa", 1), ("Muito baixa (segundo plano)", 0)];
pub const MEMORY_LEVELS: [(&str, u32); 5] = [("Normal", 5), ("Média", 4), ("Abaixo do normal", 3), ("Baixa", 2), ("Muito baixa (sai da RAM primeiro)", 1)];
/// "Tempo real" fica de fora: um programa assim pode deixar a tela inteira parada.
pub const GPU_LEVELS: [(&str, u32); 5] = [("Alta", 4), ("Acima do normal", 3), ("Normal", 2), ("Abaixo do normal", 1), ("Ocioso", 0)];
pub const BUSY_LEVELS: [(&str, u32); 6] =
    [("Mais de 10 % por 5 minutos", 1005), ("Mais de 25 % por 1 minuto", 2501), ("Mais de 25 % por 5 minutos", 2505), ("Mais de 50 % por 1 minuto", 5001), ("Mais de 50 % por 5 minutos", 5005), ("Mais de 80 % por 1 minuto", 8001)];
pub const HEAVY_LEVELS: [(&str, u32); 6] = [("Mais de 500 MB", 500), ("Mais de 1 GB", 1024), ("Mais de 2 GB", 2048), ("Mais de 4 GB", 4096), ("Mais de 8 GB", 8192), ("Mais de 16 GB", 16_384)];

/// O que uma escolha permanente ajusta.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Setting {
    Priority,
    Affinity,
    Mode(Mode),
}

impl Setting {
    /// O nome do ajuste: o do submenu dele no botão direito.
    pub fn title(self) -> &'static str {
        match self {
            Setting::Priority => "Prioridade do processo",
            Setting::Affinity => "Afinidade do processo",
            Setting::Mode(Mode::Io) => "Prioridade de E/S (disco e rede)",
            Setting::Mode(Mode::Memory) => "Prioridade de memória",
            Setting::Mode(Mode::Gpu) => "Prioridade na placa de vídeo",
            Setting::Mode(Mode::Eco) => "Modo de eficiência",
            Setting::Mode(Mode::Boost) => "Impulso de prioridade",
            Setting::Mode(Mode::Opens) => "Avisar quando abrir",
            Setting::Mode(Mode::Closes) => "Avisar quando fechar",
            Setting::Mode(Mode::Busy) => "Avisar quando usar muito processador",
            Setting::Mode(Mode::Heavy) => "Avisar quando usar muita memória",
        }
    }
}

/// Uma escolha permanente: o programa (minúsculas), o ajuste e o valor gravado.
#[derive(Clone, PartialEq, Debug)]
pub struct Rule {
    pub name: String,
    pub setting: Setting,
    pub value: usize,
}

impl Rule {
    /// O valor como está escrito nos menus. `system`: os processadores que há.
    pub fn text(&self, system: usize) -> String {
        match self.setting {
            Setting::Affinity if system != 0 && self.value & system == system => "Todos".to_string(),
            Setting::Affinity => cpus_text(self.value),
            // Um valor de outra versão aparece como número.
            setting => values(setting).iter().find(|(_, value)| *value == self.value).map_or(self.value.to_string(), |(name, _)| name.to_string()),
        }
    }
}

/// "CPU 0-3, 6": os processadores de uma máscara, com os vizinhos juntos.
fn cpus_text(mask: usize) -> String {
    let on = |cpu: u32| cpu < usize::BITS && mask >> cpu & 1 == 1;
    let mut parts = Vec::new();
    let mut cpu = 0;
    while cpu < usize::BITS {
        if !on(cpu) {
            cpu += 1;
            continue;
        }
        let first = cpu;
        while on(cpu) {
            cpu += 1;
        }
        parts.push(if cpu - first == 1 { first.to_string() } else { format!("{first}-{}", cpu - 1) });
    }
    format!("CPU {}", parts.join(", "))
}

/// Todas as escolhas permanentes, por programa e na ordem do menu.
pub fn all() -> Vec<Rule> {
    let mut list: Vec<Rule> = Vec::new();
    let mut add = |name: &String, setting: Setting, value: usize| list.push(Rule { name: name.clone(), setting, value });
    RULES.with_borrow(|rules| rules.iter().for_each(|(name, class)| add(name, Setting::Priority, *class as usize)));
    MODE_RULES.with_borrow(|modes| {
        for ((mode, _), rules) in MODES.into_iter().zip(modes) {
            rules.iter().for_each(|(name, value)| add(name, Setting::Mode(mode), *value as usize));
        }
    });
    AFFINITIES.with_borrow(|rules| rules.iter().for_each(|(name, mask)| add(name, Setting::Affinity, *mask)));
    // A ordenação é estável: num programa, os ajustes ficam na ordem de cima.
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

/// Troca o valor de uma escolha. As cópias abertas do programa o recebem.
pub fn set_value(rule: &Rule, value: usize) {
    match rule.setting {
        Setting::Priority => set(&rule.name, Some(value as u32)),
        Setting::Affinity => set_affinity(&rule.name, Some(value)),
        Setting::Mode(mode) => set_mode(mode, &rule.name, Some(value as u32)),
    }
}

/// Os valores que um ajuste pode ter, na ordem do menu; a afinidade não tem uma
/// lista fechada.
pub fn values(setting: Setting) -> Vec<(&'static str, usize)> {
    let levels = |levels: &[(&'static str, u32)]| levels.iter().map(|(name, level)| (*name, *level as usize)).collect();
    match setting {
        Setting::Priority => crate::window::PRIORITIES.iter().map(|(name, class, _)| (*name, *class as usize)).collect(),
        Setting::Affinity => Vec::new(),
        Setting::Mode(Mode::Io) => levels(&IO_LEVELS),
        Setting::Mode(Mode::Memory) => levels(&MEMORY_LEVELS),
        Setting::Mode(Mode::Gpu) => levels(&GPU_LEVELS),
        Setting::Mode(Mode::Busy) => levels(&BUSY_LEVELS),
        Setting::Mode(Mode::Heavy) => levels(&HEAVY_LEVELS),
        // Não querer o aviso é tirar a escolha.
        Setting::Mode(Mode::Opens | Mode::Closes) => vec![("Ligado", 1)],
        Setting::Mode(Mode::Eco | Mode::Boost) => vec![("Ligado", 1), ("Desligado", 0)],
    }
}

/// Apaga uma escolha. As cópias abertas do programa ficam como estão.
pub fn remove(rule: &Rule) {
    match rule.setting {
        Setting::Priority => set(&rule.name, None),
        Setting::Affinity => set_affinity(&rule.name, None),
        Setting::Mode(mode) => set_mode(mode, &rule.name, None),
    }
}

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

/// Os programas de que se quer algum aviso (minúsculas).
pub fn alerted() -> Vec<String> {
    MODE_RULES.with_borrow(|modes| ALERTS.iter().flat_map(|mode| modes[*mode as usize].keys().cloned()).collect())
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
    crate::keeplist::refresh();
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
        Mode::Gpu => actions::set_gpu_priority(pid, create, value.min(4)),
        Mode::Eco => actions::set_eco(pid, create, value != 0),
        Mode::Boost => actions::set_boost(pid, create, value != 0),
        Mode::Opens | Mode::Closes | Mode::Busy | Mode::Heavy => Ok(()),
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

    #[test]
    fn valores_por_extenso() {
        assert_eq!(cpus_text(0b100_1111), "CPU 0-3, 6");
        assert_eq!(cpus_text(1 << (usize::BITS - 1) | 1), format!("CPU 0, {}", usize::BITS - 1));
        let rule = |setting, value| Rule { name: "jogo.exe".into(), setting, value };
        assert_eq!(rule(Setting::Affinity, 0xFF).text(0xF), "Todos");
        assert_eq!(rule(Setting::Affinity, 0x1).text(0xF), "CPU 0");
        assert_eq!(rule(Setting::Priority, 128).text(0), "Alta");
        assert_eq!(rule(Setting::Mode(Mode::Io), 0).text(0), "Muito baixa (segundo plano)");
        assert_eq!(rule(Setting::Mode(Mode::Eco), 0).text(0), "Desligado");
        // Um valor de outra versão aparece como número, para dar para tirar.
        assert_eq!(rule(Setting::Mode(Mode::Memory), 9).text(0), "9");
    }

    #[test]
    fn listar_e_tirar() {
        RULES.set(HashMap::from([("b.exe".to_string(), 128)]));
        AFFINITIES.set(HashMap::from([("a.exe".to_string(), 3)]));
        MODE_RULES.with_borrow_mut(|modes| modes[Mode::Eco as usize].insert("b.exe".to_string(), 1));
        let settings: Vec<(String, Setting)> = all().into_iter().map(|rule| (rule.name, rule.setting)).collect();
        let row = |name: &str, setting| (name.to_string(), setting);
        assert_eq!(settings, [row("a.exe", Setting::Affinity), row("b.exe", Setting::Priority), row("b.exe", Setting::Mode(Mode::Eco))]);
        // Trocar não cria outra, e cada valor oferecido volta escrito igual.
        for rule in all() {
            for (name, value) in values(rule.setting) {
                set_value(&rule, value);
                assert_eq!(all().iter().find(|r| r.name == rule.name && r.setting == rule.setting).unwrap().text(0), name);
            }
        }
        assert_eq!(all().len(), 3);
        all().iter().for_each(remove);
        assert!(all().is_empty() && !any());
    }
}
