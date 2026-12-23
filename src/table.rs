//! O modelo da lista genérica das seções: guarda o que foi lido, aplica
//! filtro, ordenação e árvore e diz o que cada linha da tela mostra. Não fala com
//! controles; quem fala é a janela.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::sections::{Column, Data, Row};

/// O que ocupa uma linha da tela.
#[derive(Clone, Copy, PartialEq)]
pub enum Entry {
    /// Um nó da árvore: um grupo ou um ramo dele (índice em `Table::nodes`).
    Node(usize),
    /// Uma linha de dados (índice em `Data::rows`).
    Item(usize),
}

/// Um nó da árvore: um grupo da seção (o dispositivo, o lugar, o estado) ou um
/// ramo dentro dele (nos sensores, o tipo da medida).
#[derive(Clone, PartialEq, Debug)]
pub struct Node {
    /// O caminho desde a raiz: identifica o nó entre uma leitura e outra.
    pub key: String,
    pub title: String,
    pub depth: usize,
    /// Quantas linhas há embaixo dele, contando as recolhidas.
    pub count: usize,
    pub expanded: bool,
}

/// O que separa os níveis no caminho de um nó.
const STEP: &str = " ▸ ";
/// Marca, em `Table::selected`, que a seleção é um nó e não uma linha.
const NODE_MARK: char = '\u{1}';

#[derive(Default)]
pub struct Table {
    /// A seção cujos dados estão aqui.
    pub section: usize,
    pub data: Data,
    /// As linhas da tela, já filtradas e ordenadas.
    pub order: Vec<Entry>,
    /// Os nós da árvore, inclusive os que estão dentro de um recolhido.
    pub nodes: Vec<Node>,
    /// Quantos níveis há acima de cada linha de dados.
    levels: Vec<usize>,
    /// As linhas de dados que têm outras embaixo (o processador, com os núcleos
    /// dele) e se estão abertas.
    folds: HashMap<usize, bool>,
    /// Quantas linhas de dados passaram pelos filtros (recolhidas ou não).
    passed: usize,
    /// Os nós recolhidos de cada seção, pelo caminho.
    pub collapsed: HashMap<usize, HashSet<String>>,
    /// Com um filtro de texto a árvore começa toda aberta, para o que ele achou
    /// aparecer; o que se recolhe aí vale só para aquele texto.
    found: (String, HashSet<String>),
    /// As seções mostradas em lista corrida, sem árvore.
    pub flat: HashSet<usize>,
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
    /// Quando a seção foi aberta.
    pub opened: Option<Instant>,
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
    // De dois valores ("≥ 80 °C; ≤ 20 °C") vale o primeiro.
    let digits: String = cell.split(';').next().unwrap_or(cell).chars().filter(|c| c.is_ascii_digit() || *c == ',' || *c == '-').collect();
    digits.replace(',', ".").parse().unwrap_or(-1.0)
}

impl Table {
    /// Esvazia para receber outra seção.
    pub fn reset(&mut self, section: usize) {
        self.section = section;
        self.data = Data::default();
        self.order.clear();
        self.nodes.clear();
        self.levels.clear();
        self.folds.clear();
        self.passed = 0;
        self.icons.clear();
        self.filter.clear();
        self.selected = None;
        self.selected_index = None;
        self.loading = false;
        self.loaded = false;
        self.opened = Some(Instant::now());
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

    /// Aberta e ainda sem a primeira leitura.
    pub fn waiting(&self) -> bool {
        self.data.pending || self.loading && !self.loaded
    }

    /// O que dizer no meio da lista vazia; `None` se ela tem linhas.
    pub fn notice(&self) -> Option<String> {
        if !self.order.is_empty() {
            return None;
        }
        if self.waiting() {
            let title = crate::sections::SECTIONS[self.section].title;
            // Demorando, o tempo mostra que não travou.
            let seconds = self.opened.map_or(0, |since| since.elapsed().as_secs());
            return Some(if seconds < 3 { format!("Carregando: {title}…") } else { format!("Carregando: {title}… ({seconds} s)") });
        }
        if !self.data.rows.is_empty() {
            return Some("Nada passa pelos filtros escolhidos.".to_string());
        }
        (self.loaded && !self.loading).then(|| "Nada para mostrar aqui.".to_string())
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
        // O filtro e a ordem de textos valem para o que está escrito na tela.
        let show = |column: usize, cell: &str| columns.get(column).map_or(cell.to_string(), |c| c.show(cell).into_owned());
        let mut items: Vec<usize> = (0..rows.len())
            .filter(|&i| keep.get(i).copied().unwrap_or(true))
            .filter(|&i| filter.is_empty() || rows[i].cells.iter().enumerate().any(|(c, cell)| show(c, cell).to_lowercase().contains(filter.as_str())))
            .collect();

        // O ramo de cada linha dentro do grupo: a posição dele e o nome.
        let tree = self.grouped() && self.in_tree();
        let title = |i: usize| self.data.groups.get(rows[i].group).map_or("", String::as_str);
        let mut branches: Vec<Option<(usize, String)>> = if tree { (0..rows.len()).map(|i| crate::sections::branch(self.section, title(i), &rows[i])).collect() } else { vec![None; rows.len()] };
        let mut variety: HashMap<usize, HashSet<usize>> = HashMap::new();
        for (row, branch) in rows.iter().zip(&branches) {
            variety.entry(row.group).or_default().extend(branch.as_ref().map(|(position, _)| *position));
        }
        // Um grupo com um tipo só não precisa de mais um nível para dizer isso.
        if self.section == crate::sections::SENSORS {
            for (row, branch) in rows.iter().zip(&mut branches) {
                if variety.get(&row.group).is_some_and(|kinds| kinds.len() < 2) {
                    *branch = None;
                }
            }
        }
        // Em lista corrida a ordem é uma só, para achar o maior de todos.
        let place = |i: usize| if tree { (rows[i].group, branches[i].as_ref().map_or(0, |(position, _)| *position)) } else { (0, 0) };

        match self.sort() {
            Some((column, descending)) => {
                let numeric = columns.get(column).is_some_and(|c| c.right);
                let cell = |i: usize| rows[i].cells.get(column).map_or("", String::as_str);
                let keys: Vec<(f64, String)> =
                    (0..rows.len()).map(|i| if numeric { (number(cell(i)), String::new()) } else { (0.0, show(column, cell(i)).to_lowercase()) }).collect();
                items.sort_by(|&a, &b| {
                    let by_value = keys[a].0.partial_cmp(&keys[b].0).unwrap_or(Ordering::Equal).then_with(|| keys[a].1.cmp(&keys[b].1));
                    let by_value = if descending { by_value.reverse() } else { by_value };
                    place(a).cmp(&place(b)).then(by_value).then(a.cmp(&b))
                });
            }
            // Ordem em que a seção entregou, só juntando os grupos.
            None => items.sort_by_key(|&i| if tree { place(i) } else { (rows[i].group, 0) }),
        }

        self.passed = items.len();
        // As partes vão logo abaixo da linha que é o todo delas, na mesma ordem.
        let mut kids: HashMap<usize, Vec<usize>> = HashMap::new();
        let items: Vec<(usize, usize)> = if tree {
            let shown: HashMap<&str, usize> = items.iter().map(|&i| (rows[i].key.as_str(), i)).collect();
            let whole = |i: usize| crate::sections::whole(self.section, &rows[i]).iter().find_map(|key| shown.get(key.as_str())).copied().filter(|&up| up != i && place(up) == place(i));
            let mut pending = Vec::new();
            for &i in &items {
                match whole(i) {
                    Some(up) => kids.entry(up).or_default().push(i),
                    None => pending.push((i, 0)),
                }
            }
            pending.reverse();
            let mut nested = Vec::with_capacity(items.len());
            while let Some((i, depth)) = pending.pop() {
                nested.push((i, depth));
                pending.extend(kids.get(&i).into_iter().flatten().rev().map(|&kid| (kid, depth + 1)));
            }
            nested
        } else {
            items.into_iter().map(|i| (i, 0)).collect()
        };
        let mut folds = HashMap::new();
        // Abaixo desta profundidade está tudo recolhido, até voltar a ela.
        let mut hidden: Option<usize> = None;
        let mut levels = vec![0; rows.len()];
        let (mut order, mut nodes) = (Vec::new(), Vec::<Node>::new());
        // O grupo e o ramo abertos agora, pelo índice em `nodes`.
        let (mut group, mut branch): (Option<(usize, usize)>, Option<usize>) = (None, None);
        if self.found.0 != self.filter {
            self.found = (self.filter.clone(), HashSet::new());
        }
        let collapsed = if self.filter.is_empty() { self.collapsed.get(&self.section) } else { Some(&self.found.1) };
        let expanded = |key: &str| !collapsed.is_some_and(|keys| keys.contains(key));
        for (i, depth) in items {
            if tree {
                let title = crate::sections::trunk(self.section, title(i));
                // Dois grupos seguidos com o mesmo tronco (os assuntos de uma
                // placa de vídeo) ficam sob um nó só.
                let same = group.is_some_and(|(node, index)| index == rows[i].group || nodes[node].title == title && title != self.data.groups[rows[i].group]);
                if !same {
                    let node = Node { key: title.to_string(), title: title.to_string(), depth: 0, count: 0, expanded: expanded(title) };
                    order.push(Entry::Node(nodes.len()));
                    group = Some((nodes.len(), rows[i].group));
                    branch = None;
                    nodes.push(node);
                }
                let Some((top, _)) = group else { continue };
                nodes[top].count += 1;
                levels[i] = 1;
                let mut open = nodes[top].expanded;
                if let Some((_, name)) = &branches[i] {
                    if branch.is_none_or(|node| nodes[node].title != *name) {
                        let key = format!("{}{STEP}{name}", nodes[top].key);
                        if open {
                            order.push(Entry::Node(nodes.len()));
                        }
                        branch = Some(nodes.len());
                        let expanded = expanded(&key);
                        nodes.push(Node { key, title: name.clone(), depth: 1, count: 0, expanded });
                    }
                    if let Some(node) = branch {
                        nodes[node].count += 1;
                        levels[i] = 2;
                        open &= nodes[node].expanded;
                    }
                }
                levels[i] += depth;
                hidden = hidden.filter(|&above| depth > above);
                let covered = hidden.is_some();
                if kids.contains_key(&i) {
                    let expanded = expanded(&rows[i].key);
                    folds.insert(i, expanded);
                    if !expanded && !covered {
                        hidden = Some(depth);
                    }
                }
                if !open || covered {
                    continue;
                }
            }
            order.push(Entry::Item(i));
        }
        (self.order, self.nodes, self.levels, self.folds) = (order, nodes, levels, folds);
    }

    /// A seção tem grupos, e portanto pode ser vista em árvore?
    pub fn grouped(&self) -> bool {
        !self.data.groups.is_empty()
    }

    /// Mostrada em árvore (o normal) ou em lista corrida?
    pub fn in_tree(&self) -> bool {
        !self.flat.contains(&self.section)
    }

    /// Quantos níveis há acima da linha de dados `i`.
    pub fn level(&self, i: usize) -> usize {
        self.levels.get(i).copied().unwrap_or(0)
    }

    /// O nó mostrado numa linha da tela.
    pub fn node(&self, index: usize) -> Option<&Node> {
        match self.order.get(index)? {
            Entry::Node(node) => self.nodes.get(*node),
            Entry::Item(_) => None,
        }
    }

    /// Se a linha da tela tem outras embaixo (um nó, ou uma medida com partes),
    /// se está aberta.
    pub fn open(&self, index: usize) -> Option<bool> {
        match self.order.get(index)? {
            Entry::Node(node) => self.nodes.get(*node).map(|node| node.expanded),
            Entry::Item(i) => self.folds.get(i).copied(),
        }
    }

    /// O nível de uma linha da tela; o de um nó conta os de cima dele.
    fn depth(&self, entry: &Entry) -> usize {
        match entry {
            Entry::Node(node) => self.nodes[*node].depth,
            Entry::Item(i) => self.level(*i),
        }
    }

    /// O que identifica uma linha da tela em `selected`.
    pub fn key_at(&self, index: usize) -> Option<String> {
        self.node(index).map(|node| format!("{NODE_MARK}{}", node.key)).or_else(|| self.row(index).map(|row| row.key.clone()))
    }

    /// Onde fica o que está recolhido agora.
    fn closed(&mut self) -> &mut HashSet<String> {
        if self.filter.is_empty() { self.collapsed.entry(self.section).or_default() } else { &mut self.found.1 }
    }

    /// Expande ou recolhe uma linha da tela (`None`: alterna). O que estava
    /// selecionado dentro dela dá lugar à própria linha. Devolve se mudou.
    pub fn toggle(&mut self, index: usize, want: Option<bool>) -> bool {
        let Some(open) = self.open(index).filter(|open| want != Some(*open)) else { return false };
        let Some(key) = self.node(index).map(|node| node.key.clone()).or_else(|| self.row(index).map(|row| row.key.clone())) else { return false };
        if open {
            self.closed().insert(key);
            let depth = self.depth(&self.order[index]);
            let inside = self.order[index + 1..].iter().take_while(|entry| self.depth(entry) > depth).count();
            if self.index_of_selected().is_some_and(|at| at > index && at <= index + inside) {
                self.selected = self.key_at(index);
            }
        } else {
            self.closed().remove(&key);
        }
        self.dirty = true;
        true
    }

    /// Expande ou recolhe todos os nós da seção.
    pub fn toggle_all(&mut self, expand: bool) {
        let whole = self.folds.keys().filter_map(|&i| self.data.rows.get(i)).map(|row| row.key.clone());
        let keys: Vec<String> = self.nodes.iter().map(|node| node.key.clone()).chain(whole).collect();
        if expand {
            self.closed().clear();
        } else {
            // O que um filtro rápido escondeu continua como estava.
            self.closed().extend(keys);
        }
        self.dirty = true;
    }

    pub fn row(&self, index: usize) -> Option<&Row> {
        match self.order.get(index)? {
            Entry::Item(i) => self.data.rows.get(*i),
            Entry::Node(_) => None,
        }
    }

    /// Onde está, na tela, a linha selecionada.
    pub fn index_of_selected(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        if let Some(path) = key.strip_prefix(NODE_MARK) {
            return self.order.iter().position(|entry| matches!(entry, Entry::Node(n) if self.nodes[*n].key == path));
        }
        self.order.iter().position(|entry| matches!(entry, Entry::Item(i) if self.data.rows[*i].key == *key))
    }

    /// Quantas linhas de dados passaram pelos filtros, recolhidas ou não.
    pub fn shown(&self) -> usize {
        self.passed
    }
}

// --- A árvore gravada ----------------------------------------------------------------

fn collapsed_key(section: usize) -> String {
    format!("table.{section}.collapsed")
}

fn tree_key(section: usize) -> String {
    format!("table.{section}.tree")
}

/// Lê o que estava recolhido e o que estava em lista corrida, em cada seção.
pub fn load_tree(store: &crate::settings::Store) -> (HashMap<usize, HashSet<String>>, HashSet<usize>) {
    let sections = 0..crate::sections::SECTIONS.len();
    let collapsed = |section: usize| Some((section, store.get(&collapsed_key(section))?.split('\t').filter(|key| !key.is_empty()).map(str::to_string).collect()));
    (sections.clone().filter_map(collapsed).collect(), sections.filter(|&section| !store.flag(&tree_key(section), true)).collect())
}

impl Table {
    /// Grava como a árvore da seção atual ficou. Onde os grupos mudam a cada
    /// passo (as instâncias do WMI, a comparação de imagens) não há o que lembrar.
    pub fn save_tree(&self, store: &mut crate::settings::Store) {
        if crate::sections::steady(self.section) {
            let mut keys: Vec<&str> = self.collapsed.get(&self.section).into_iter().flatten().map(String::as_str).collect();
            keys.sort_unstable();
            store.set(&collapsed_key(self.section), keys.join("\t"));
        }
        store.set(&tree_key(self.section), u8::from(self.in_tree()));
        store.save();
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
        Data { groups: Vec::new(), rows: keys.iter().map(row).collect(), ..Default::default() }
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

    fn grouped(section: usize, groups: &[&str], rows: &[(usize, &str, &str)]) -> Table {
        let mut table = Table::default();
        table.reset(section);
        let row = |&(group, name, kind): &(usize, &str, &str)| {
            let mut cells = vec![String::new(); 11];
            (cells[0], cells[crate::sensors::CELL_KIND]) = (name.to_string(), kind.to_string());
            Row { key: format!("{group}|{kind}|{name}"), cells, group, ..Default::default() }
        };
        let data = Data { groups: groups.iter().map(|g| g.to_string()).collect(), rows: rows.iter().map(row).collect(), ..Default::default() };
        table.install(data, Instant::now(), LINGER);
        table
    }

    /// A tela em texto: um recuo por nível, `-`/`+` nos nós.
    fn screen(table: &mut Table) -> Vec<String> {
        table.rebuild(&[], &[]);
        let line = |index: usize| match table.order[index] {
            Entry::Node(n) => {
                let node = &table.nodes[n];
                format!("{}{} {} ({})", ".".repeat(node.depth), if node.expanded { '-' } else { '+' }, node.title, node.count)
            }
            Entry::Item(i) => {
                let arrow = table.open(index).map_or("", |open| if open { "- " } else { "+ " });
                format!("{}{arrow}{}", ".".repeat(table.level(i)), table.data.rows[i].cells[0])
            }
        };
        (0..table.order.len()).map(line).collect()
    }

    #[test]
    fn sensores_por_dispositivo_e_tipo() {
        let rows = [(0, "Frequência média", "Frequência"), (0, "Núcleo 1", "Temperatura"), (0, "Núcleo 1", "Tensão"), (0, "Núcleo 2", "Temperatura"), (1, "Disco", "Temperatura")];
        let mut table = grouped(crate::sections::SENSORS, &["Processador", "HD"], &rows);
        let all = ["- Processador (4)", ".- Temperaturas (2)", "..Núcleo 1", "..Núcleo 2", ".- Tensões (1)", "..Núcleo 1", ".- Frequências (1)", "..Frequência média", "- HD (1)", ".Disco"];
        assert_eq!(screen(&mut table), all, "e um grupo de um tipo só não ganha outro nível");
        // Recolher um ramo com a seleção dentro: ela passa para ele.
        table.selected = Some("0|Temperatura|Núcleo 2".to_string());
        assert!(table.toggle(1, None) && !table.toggle(2, None));
        assert_eq!(screen(&mut table)[..3], ["- Processador (4)", ".+ Temperaturas (2)", ".- Tensões (1)"]);
        assert_eq!((table.index_of_selected(), table.row(1).is_none(), table.shown()), (Some(1), true, 5));
        // O filtro de texto acha também o que está recolhido.
        table.filter = "núcleo 2".to_string();
        assert_eq!(screen(&mut table), ["- Processador (1)", ".- Temperaturas (1)", "..Núcleo 2"]);
        assert!(table.toggle(0, None));
        assert_eq!(screen(&mut table), ["+ Processador (1)"], "e dá para recolher, só enquanto o filtro dura");
        table.filter.clear();
        assert_eq!(screen(&mut table)[0], "- Processador (4)");
        table.toggle_all(false);
        assert_eq!(screen(&mut table), ["+ Processador (4)", "+ HD (1)"]);
        table.toggle_all(true);
        assert_eq!(screen(&mut table), all);
        // Em lista corrida não há nós.
        table.flat.insert(crate::sections::SENSORS);
        assert_eq!(screen(&mut table).len(), 5);
    }

    #[test]
    fn as_partes_sob_o_todo() {
        let rows = [
            (0, "Processador", "Temperatura"),
            (0, "Núcleo 1", "Temperatura"),
            (0, "Núcleo 2", "Temperatura"),
            (0, "Processador inteiro", "Consumo"),
            (0, "Memória", "Consumo"),
            (0, "Núcleos", "Consumo"),
            (0, "Núcleo 1", "Consumo"),
            (0, "Núcleo 1", "Tensão"),
        ];
        let mut table = grouped(crate::sections::SENSORS, &["Processador"], &rows);
        let all = [
            "- Processador (8)", ".- Temperaturas (3)", "..- Processador", "...Núcleo 1", "...Núcleo 2", ".- Consumo (4)", "..- Processador inteiro", "...- Núcleos", "....Núcleo 1", "..Memória",
            ".- Tensões (1)", "..Núcleo 1",
        ];
        assert_eq!(screen(&mut table), all);
        // Ordenar mexe só entre irmãos.
        table.cycle_sort(0, false);
        table.cycle_sort(0, false);
        assert_eq!(screen(&mut table)[2..5], ["..- Processador", "...Núcleo 2", "...Núcleo 1"]);
        table.sorts.clear();
        screen(&mut table);
        // Recolher leva a seleção para o todo; o de dentro continua como estava.
        table.selected = Some("0|Temperatura|Núcleo 2".to_string());
        assert!(table.toggle(2, None) && !table.toggle(9, None));
        assert_eq!(screen(&mut table)[1..4], [".- Temperaturas (3)", "..+ Processador", ".- Consumo (4)"]);
        assert_eq!(table.index_of_selected(), Some(2));
        assert!(table.toggle(4, Some(false)));
        assert_eq!(screen(&mut table)[3..7], [".- Consumo (4)", "..+ Processador inteiro", "..Memória", ".- Tensões (1)"]);
        // Sem o todo à vista (filtro), a parte sobe para o lugar dele.
        table.filter = "núcleo 2".to_string();
        assert_eq!(screen(&mut table), ["- Processador (1)", ".- Temperaturas (1)", "..Núcleo 2"]);
        table.filter.clear();
        screen(&mut table);
        table.toggle_all(true);
        assert_eq!(screen(&mut table), all);
        table.toggle_all(false);
        assert!(table.collapsed[&crate::sections::SENSORS].contains("0|Temperatura|Processador"));
    }

    #[test]
    fn assuntos_sob_a_placa() {
        let mut table = grouped(crate::sections::GPU, &["GTX — agora", "GTX — placa e driver", "Direct3D"], &[(0, "Uso", ""), (1, "Driver", ""), (2, "Versão", "")]);
        assert_eq!(screen(&mut table), ["- GTX (2)", ".- Agora (1)", "..Uso", ".- Placa e driver (1)", "..Driver", "- Direct3D (1)", ".Versão"]);
    }

    #[test]
    fn a_arvore_fica_gravada() {
        let mut store = crate::settings::Store::default();
        let mut table = grouped(crate::sections::SENSORS, &["A", "B"], &[(0, "x", "Uso"), (1, "y", "Uso")]);
        screen(&mut table);
        table.toggle_all(false);
        table.save_tree(&mut store);
        let (collapsed, flat) = load_tree(&store);
        assert_eq!((collapsed[&crate::sections::SENSORS].len(), flat.len()), (2, 0));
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
