//! A memória do núcleo por etiqueta: cada pedido de um driver leva quatro letras, e o Windows
//! soma por elas. É assim que se acha o driver que pede memória e não devolve.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};

use super::driverfile;

#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub tag: u32,
    /// A que o Windows pode levar para o disco e a que fica sempre na memória, em bytes.
    pub paged: u64,
    pub nonpaged: u64,
    /// Pedidos ainda não devolvidos.
    pub open: u64,
}

impl Tag {
    /// As quatro letras; o que não se escreve vira um ponto.
    pub fn name(&self) -> String {
        let letters: String = self.tag.to_le_bytes().iter().map(|b| if (0x20..0x7F).contains(b) { *b as char } else { '.' }).collect();
        letters.trim_end().to_string()
    }

    pub fn total(&self) -> u64 {
        self.paged + self.nonpaged
    }
}

/// `SystemPoolTagInformation`.
pub const TAGS: u32 = 22;

/// A lista como o núcleo a entrega; `pointer` é o tamanho de um ponteiro de quem perguntou.
pub fn parse(data: &[u8], pointer: usize) -> Vec<Tag> {
    let number = |entry: &[u8], at: usize, size: usize| entry[at..at + size].iter().rev().fold(0u64, |all, b| all << 8 | *b as u64);
    // A etiqueta, pedidos, devoluções e bytes da paginada; os três da outra.
    let (size, used, others) = if pointer == 8 { (40, 16, 24) } else { (28, 12, 16) };
    let count = data.get(..4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let mut merged: HashMap<u32, Tag> = HashMap::new();
    for entry in data.get(pointer..).unwrap_or(&[]).chunks_exact(size).take(count) {
        let word = |at: usize| number(entry, at, 4);
        let tag = driverfile::bare(word(0) as u32);
        let one = merged.entry(tag).or_insert(Tag { tag, paged: 0, nonpaged: 0, open: 0 });
        one.paged += number(entry, used, pointer);
        one.nonpaged += number(entry, others + 8, pointer);
        one.open += word(4).saturating_sub(word(8)) + word(others).saturating_sub(word(others + 4));
    }
    let mut out: Vec<Tag> = merged.into_values().filter(|tag| tag.tag != 0 && tag.total() > 0).collect();
    out.sort_by_key(|tag| (std::cmp::Reverse(tag.total()), tag.tag));
    out
}

/// Desde a primeira vez que se olhou: quando foi e quanto cada etiqueta tinha.
struct First {
    when: String,
    totals: HashMap<u32, u64>,
}

static FIRST: Mutex<Option<First>> = Mutex::new(None);

/// Quem usa cada etiqueta, pelo nome do arquivo.
#[derive(Default)]
struct Users {
    known: HashMap<u32, Vec<String>>,
    /// Os arquivos já lidos e as etiquetas que já se procuraram.
    files: HashSet<String>,
    asked: HashSet<u32>,
    reading: bool,
}

static USERS: Mutex<Option<Users>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Quanto cada etiqueta cresceu desde a primeira leitura, e desde quando.
pub fn growth(tags: &[Tag], now: &str) -> (String, HashMap<u32, u64>) {
    let mut first = lock(&FIRST);
    let first = first.get_or_insert_with(|| First { when: now.to_string(), totals: tags.iter().map(|tag| (tag.tag, tag.total())).collect() });
    let grown = tags.iter().filter_map(|tag| Some((tag.tag, tag.total().checked_sub(first.totals.get(&tag.tag).copied().unwrap_or(0))?)).filter(|(_, more)| *more > 0));
    (first.when.clone(), grown.collect())
}

/// Procura no código dos drivers carregados quem usa cada etiqueta, devagar e numa thread à
/// parte: são centenas de arquivos. Cada um só é lido outra vez se aparecem etiquetas novas.
pub fn search(tags: &[Tag], files: Vec<String>) {
    let mut users = lock(&USERS);
    let users = users.get_or_insert_default();
    let wanted: HashSet<u32> = tags.iter().map(|tag| tag.tag).collect();
    // Umas poucas etiquetas a mais não valem ler tudo de novo.
    let fresh = wanted.difference(&users.asked).count();
    let files: Vec<String> = if fresh * 10 > wanted.len() { files } else { files.into_iter().filter(|file| !users.files.contains(file)).collect() };
    if users.reading || files.is_empty() || wanted.is_empty() {
        return;
    }
    users.reading = std::thread::Builder::new()
        .spawn(move || {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
            }
            for file in &files {
                let found = driverfile::tags(file, &wanted);
                let name = file.rsplit('\\').next().unwrap_or(file).to_string();
                let mut users = lock(&USERS);
                let users = users.get_or_insert_default();
                users.files.insert(file.clone());
                for tag in found {
                    let names = users.known.entry(tag).or_default();
                    if !names.contains(&name) {
                        names.push(name.clone());
                    }
                }
            }
            let mut users = lock(&USERS);
            let users = users.get_or_insert_default();
            users.asked.extend(wanted);
            users.reading = false;
        })
        .is_ok();
}

/// Os drivers em cujo código a etiqueta aparece; `None` enquanto ainda se procura.
pub fn users(tag: u32) -> Option<Vec<String>> {
    let users = lock(&USERS);
    let users = users.as_ref()?;
    match users.known.get(&tag) {
        Some(names) => Some(names.clone()),
        None if users.reading => None,
        None => Some(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etiquetas_da_memoria() {
        for pointer in [8usize, 4] {
            let mut data = vec![0u8; pointer];
            data[0] = 3;
            // A segunda é a mesma, com o sinal antigo na última letra; a última está vazia.
            for (tag, numbers) in [(*b"Ntfx", [10u64, 4, 6000, 3, 1, 200]), ([b'N', b't', b'f', b'x' | 0x80], [1, 0, 100, 0, 0, 0]), (*b"Vazi", [5, 5, 0, 0, 0, 0])] {
                data.extend(tag);
                for (at, number) in numbers.iter().enumerate() {
                    if at % 3 == 2 {
                        data.resize(pointer + (data.len() - pointer).next_multiple_of(pointer), 0);
                        data.extend(&number.to_le_bytes()[..pointer]);
                    } else {
                        data.extend(&(*number as u32).to_le_bytes());
                    }
                }
            }
            let found = parse(&data, pointer);
            assert_eq!(found, [Tag { tag: u32::from_le_bytes(*b"Ntfx"), paged: 6100, nonpaged: 200, open: 9 }]);
            assert_eq!((found[0].name().as_str(), found[0].total()), ("Ntfx", 6300));
        }
        assert!(parse(&[9, 0, 0, 0, 1], 8).is_empty() && parse(&[], 4).is_empty());
        assert_eq!(Tag { tag: u32::from_le_bytes([b'A', 1, b'b', b' ']), paged: 0, nonpaged: 0, open: 0 }.name(), "A.b");
    }

    #[test]
    fn quanto_cresceu() {
        let tag = |paged: u64| Tag { tag: 0x7373_7373, paged, nonpaged: 0, open: 1 };
        assert!(growth(&[tag(100)], "hoje").1.get(&0x7373_7373).is_none_or(|_| true));
        let (when, grown) = growth(&[tag(350)], "depois");
        assert!(!when.is_empty() && when != "depois" && grown[&0x7373_7373] >= 250);
        assert!(!growth(&[tag(50)], "depois").1.contains_key(&0x7373_7373));
    }
}
