//! O modelo da lista genérica das seções: guarda o que foi lido, aplica
//! filtro e ordenação e diz o que cada linha da tela mostra. Não fala com
//! controles; quem fala é a janela.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::sections::{Column, Data, Row};

/// O que ocupa uma linha da tela.
#[derive(Clone, Copy, PartialEq)]
pub enum Entry {
    /// Título de um grupo (índice em `Data::groups`).
    Group(usize),
    /// Uma linha de dados (índice em `Data::rows`).
    Item(usize),
}

#[derive(Default)]
pub struct Table {
    /// A seção cujos dados estão aqui.
    pub section: usize,
    pub data: Data,
    /// As linhas da tela, já filtradas e ordenadas.
    pub order: Vec<Entry>,
    /// Coluna de ordenação e se é decrescente, por seção.
    pub sorts: HashMap<usize, (usize, bool)>,
    /// O filtro aplicado a `order`, em minúsculas.
    pub filter: String,
    /// A linha selecionada, pela chave (sobrevive a uma nova leitura).
    pub selected: Option<String>,
    pub selected_index: Option<usize>,
    /// Índice do ícone de cada linha de dados, resolvido quando ela aparece.
    pub icons: Vec<Option<i32>>,
    /// Há uma leitura em andamento noutra thread.
    pub loading: bool,
    /// Já chegou alguma leitura desta seção.
    pub loaded: bool,
    /// Muda a cada troca de seção: descarta leituras atrasadas da anterior.
    pub generation: u32,
    /// Atualizações desde a última leitura (seções ao vivo).
    pub age: u32,
    /// Precisa ler de novo (seção recém-aberta ou F5).
    pub stale: bool,
    /// Filtro ou ordenação mudaram: refazer `order` mesmo sem leitura nova.
    pub dirty: bool,
    /// Os filtros rápidos escolhidos, por seção (um valor por faceta; "" = todos).
    pub choices: HashMap<usize, Vec<String>>,
    /// Os botões dos filtros rápidos mostrados agora.
    pub facets: Vec<crate::filters::View>,
    /// A faixa ainda mostra os botões de outra seção.
    pub facets_stale: bool,
    /// As linhas que apareceram há pouco e as que sumiram (estas ficam na
    /// lista mais um instante), pela chave, e quando: o mesmo destaque da
    /// lista de processos, só nas seções de `sections::comes_and_goes`.
    born: HashMap<String, Instant>,
    gone: HashMap<String, Instant>,
}

/// O destaque de uma linha: o índice da cor em `window::highlight`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    New = 0,
    Ended = 1,
}

/// Números das colunas alinhadas à direita: "1.234" → 1234.
fn number(cell: &str) -> f64 {
    let digits: String = cell.chars().filter(|c| c.is_ascii_digit() || *c == ',' || *c == '-').collect();
    digits.replace(',', ".").parse().unwrap_or(-1.0)
}

impl Table {
    /// Esvazia para receber outra seção.
    pub fn reset(&mut self, section: usize) {
        self.section = section;
        self.data = Data::default();
        self.order.clear();
        self.icons.clear();
        self.filter.clear();
        self.selected = None;
        self.selected_index = None;
        self.loading = false;
        self.loaded = false;
        self.generation = self.generation.wrapping_add(1);
        self.age = 0;
        self.stale = true;
        self.dirty = true;
        self.facets.clear();
        self.facets_stale = true;
        self.born.clear();
        self.gone.clear();
    }

    /// Guarda uma leitura nova, feita em `now`; os destaques duram `linger`.
    /// Devolve se algo mudou.
    pub fn install(&mut self, mut data: Data, now: Instant, linger: Duration) -> bool {
        // Na primeira leitura tudo é novo, e nada é novidade.
        let watch = self.loaded && crate::sections::comes_and_goes(self.section) && self.data.groups == data.groups;
        self.loaded = true;
        if watch {
            self.note_changes(&mut data, now, linger);
        } else {
            self.born.clear();
            self.gone.clear();
        }
        if data == self.data {
            return false;
        }
        self.icons = vec![None; data.rows.len()];
        self.data = data;
        true
    }

    /// Anota quem apareceu e quem sumiu desde a leitura anterior, e devolve a
    /// `data` os que sumiram há menos de `linger`, no lugar em que estavam.
    fn note_changes(&mut self, data: &mut Data, now: Instant, linger: Duration) {
        let present: HashSet<&str> = data.rows.iter().map(|row| row.key.as_str()).collect();
        let before: HashSet<&str> = self.data.rows.iter().map(|row| row.key.as_str()).filter(|key| !self.gone.contains_key(*key)).collect();
        for key in present.iter().filter(|key| !before.contains(*key)) {
            self.born.insert(key.to_string(), now);
        }
        self.gone.retain(|key, _| !present.contains(key.as_str()));
        // Cada linha que sumiu volta logo depois da vizinha de cima que ficou.
        let mut ghosts: HashMap<Option<String>, Vec<Row>> = HashMap::new();
        let mut above: Option<String> = None;
        for row in &self.data.rows {
            if present.contains(row.key.as_str()) {
                above = Some(row.key.clone());
            } else if now.duration_since(*self.gone.entry(row.key.clone()).or_insert(now)) < linger {
                ghosts.entry(above.clone()).or_default().push(row.clone());
            }
        }
        if ghosts.is_empty() {
            return;
        }
        let mut rows = ghosts.remove(&None).unwrap_or_default();
        for row in std::mem::take(&mut data.rows) {
            let after = ghosts.remove(&Some(row.key.clone()));
            rows.push(row);
            rows.extend(after.into_iter().flatten());
        }
        data.rows = rows;
    }

    /// Tira os destaques vencidos (e as linhas que já sumiram). Devolve se algo mudou.
    pub fn expire(&mut self, now: Instant, linger: Duration) -> bool {
        let marks = self.born.len() + self.gone.len();
        self.born.retain(|_, since| now.duration_since(*since) < linger);
        let gone = &mut self.gone;
        let rows = self.data.rows.len();
        self.data.rows.retain(|row| gone.get(&row.key).is_none_or(|since| now.duration_since(*since) < linger));
        gone.retain(|_, since| now.duration_since(*since) < linger);
        if self.data.rows.len() != rows {
            self.icons = vec![None; self.data.rows.len()];
        }
        self.born.len() + self.gone.len() != marks
    }

    /// O destaque de uma linha da tela.
    pub fn mark(&self, index: usize) -> Option<Mark> {
        let key = &self.row(index)?.key;
        if self.gone.contains_key(key) {
            return Some(Mark::Ended);
        }
        self.born.contains_key(key).then_some(Mark::New)
    }

    pub fn sort(&self) -> Option<(usize, bool)> {
        self.sorts.get(&self.section).copied()
    }

    /// Clique no cabeçalho: ordem natural da coluna → invertida → a da seção.
    /// Como nos processos, números começam do maior e textos, de A a Z.
    pub fn cycle_sort(&mut self, column: usize, numeric: bool) {
        match crate::ui::next_sort(self.sort(), column, numeric) {
            Some(sort) => self.sorts.insert(self.section, sort),
            None => self.sorts.remove(&self.section),
        };
    }

    /// Refaz `order` com o filtro, os filtros rápidos (`keep`, uma por linha)
    /// e a ordenação atuais.
    pub fn rebuild(&mut self, columns: &[Column], keep: &[bool]) {
        let rows = &self.data.rows;
        let filter = &self.filter;
        let mut items: Vec<usize> = (0..rows.len())
            .filter(|&i| keep.get(i).copied().unwrap_or(true))
            .filter(|&i| filter.is_empty() || rows[i].cells.iter().any(|cell| cell.to_lowercase().contains(filter.as_str())))
            .collect();

        match self.sort() {
            Some((column, descending)) => {
                let numeric = columns.get(column).is_some_and(|c| c.right);
                let cell = |i: usize| rows[i].cells.get(column).map_or("", String::as_str);
                let keys: Vec<(f64, String)> =
                    (0..rows.len()).map(|i| if numeric { (number(cell(i)), String::new()) } else { (0.0, cell(i).to_lowercase()) }).collect();
                items.sort_by(|&a, &b| {
                    let by_value = keys[a].0.partial_cmp(&keys[b].0).unwrap_or(Ordering::Equal).then_with(|| keys[a].1.cmp(&keys[b].1));
                    let by_value = if descending { by_value.reverse() } else { by_value };
                    rows[a].group.cmp(&rows[b].group).then(by_value).then(a.cmp(&b))
                });
            }
            // Ordem em que a seção entregou, só juntando os grupos.
            None => items.sort_by_key(|&i| rows[i].group),
        }

        self.order.clear();
        let mut current = None;
        for i in items {
            if !self.data.groups.is_empty() && current != Some(rows[i].group) {
                current = Some(rows[i].group);
                self.order.push(Entry::Group(rows[i].group));
            }
            self.order.push(Entry::Item(i));
        }
    }

    pub fn row(&self, index: usize) -> Option<&Row> {
        match self.order.get(index)? {
            Entry::Item(i) => self.data.rows.get(*i),
            Entry::Group(_) => None,
        }
    }

    /// Onde está, na tela, a linha selecionada.
    pub fn index_of_selected(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        self.order.iter().position(|entry| matches!(entry, Entry::Item(i) if self.data.rows[*i].key == *key))
    }

    /// Quantas linhas de dados (sem contar títulos de grupo) estão na tela.
    pub fn shown(&self) -> usize {
        self.order.iter().filter(|entry| matches!(entry, Entry::Item(_))).count()
    }
}

// --- A ordenação gravada -------------------------------------------------------------

fn sort_key(section: usize) -> String {
    format!("table.{section}.sort")
}

/// A ordenação gravada de cada seção ("coluna:asc" ou "coluna:desc").
pub fn load_sorts(store: &crate::settings::Store) -> HashMap<usize, (usize, bool)> {
    let read = |section: usize| {
        Some((section, crate::ui::parse_sort(store.get(&sort_key(section))?, crate::sections::SECTIONS[section].columns.len())?))
    };
    (0..crate::sections::SECTIONS.len()).filter_map(read).collect()
}

pub fn save_sort(store: &mut crate::settings::Store, section: usize, sort: Option<(usize, bool)>) {
    store.set(&sort_key(section), crate::ui::sort_text(sort));
    store.save();
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINGER: Duration = Duration::from_secs(2);

    fn data(keys: &[&str]) -> Data {
        let row = |key: &&str| Row { key: key.to_string(), cells: vec![key.to_string()], ..Default::default() };
        Data { groups: Vec::new(), rows: keys.iter().map(row).collect() }
    }

    fn shown(table: &mut Table) -> Vec<(String, Option<Mark>)> {
        table.rebuild(&[], &[]);
        (0..table.order.len()).map(|i| (table.row(i).unwrap().key.clone(), table.mark(i))).collect()
    }

    fn row(key: &str, mark: Option<Mark>) -> (String, Option<Mark>) {
        (key.to_string(), mark)
    }

    #[test]
    fn novos_e_encerrados() {
        let mut table = Table::default();
        table.reset(6); // Conexões
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        table.install(data(&["a", "b", "c"]), start, LINGER);
        assert_eq!(shown(&mut table), [row("a", None), row("b", None), row("c", None)]);
        // "b" some e fica no lugar em que estava; "d" aparece.
        assert!(table.install(data(&["a", "c", "d"]), at(500), LINGER));
        assert_eq!(shown(&mut table), [row("a", None), row("b", Some(Mark::Ended)), row("c", None), row("d", Some(Mark::New))]);
        // Uma leitura igual não muda nada, e o prazo conta de quando sumiu.
        assert!(!table.install(data(&["a", "c", "d"]), at(1500), LINGER));
        assert!(table.expire(at(2600), LINGER));
        assert_eq!(shown(&mut table), [row("a", None), row("c", None), row("d", None)]);
        // Quem volta antes do prazo é novo de novo.
        table.install(data(&["c", "d"]), at(3000), LINGER);
        table.install(data(&["a", "c", "d"]), at(3100), LINGER);
        assert_eq!(shown(&mut table)[0], row("a", Some(Mark::New)));
    }

    #[test]
    fn fichas_nao_piscam() {
        let mut table = Table::default();
        table.reset(crate::sections::SENSORS);
        table.install(data(&["a"]), Instant::now(), LINGER);
        table.install(data(&["b"]), Instant::now(), LINGER);
        assert_eq!(shown(&mut table), [row("b", None)]);
    }

    #[test]
    fn ordem_do_cabecalho() {
        let mut table = Table::default();
        table.cycle_sort(1, true);
        assert_eq!(table.sort(), Some((1, true)));
        table.cycle_sort(1, true);
        assert_eq!(table.sort(), Some((1, false)));
        table.cycle_sort(1, true);
        assert_eq!(table.sort(), None);
        table.cycle_sort(0, false);
        assert_eq!(table.sort(), Some((0, false)));
    }
}
