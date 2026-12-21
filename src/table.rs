//! O modelo da lista genérica das seções: guarda o que foi lido, aplica
//! filtro e ordenação e diz o que cada linha da tela mostra. Não fala com
//! controles; quem fala é a janela.

use std::cmp::Ordering;
use std::collections::HashMap;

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
    sorts: HashMap<usize, (usize, bool)>,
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
    }

    /// Guarda uma leitura nova. Devolve se algo mudou.
    pub fn install(&mut self, data: Data) -> bool {
        self.loaded = true;
        if data == self.data {
            return false;
        }
        self.icons = vec![None; data.rows.len()];
        self.data = data;
        true
    }

    pub fn sort(&self) -> Option<(usize, bool)> {
        self.sorts.get(&self.section).copied()
    }

    /// Clique no cabeçalho: crescente → decrescente → ordem natural.
    pub fn cycle_sort(&mut self, column: usize) {
        match self.sort() {
            Some((c, false)) if c == column => {
                self.sorts.insert(self.section, (column, true));
            }
            Some((c, true)) if c == column => {
                self.sorts.remove(&self.section);
            }
            _ => {
                self.sorts.insert(self.section, (column, false));
            }
        }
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
