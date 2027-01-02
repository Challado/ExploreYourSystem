//! O modelo da lista genérica das seções: guarda o que foi lido, aplica
//! filtro, ordenação e árvore e diz o que cada linha da tela mostra. Não fala com
//! controles; quem fala é a janela.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::order::Key;

use crate::sections::{Column, Data, Keep, LOOSE, Row, Step};

/// O que ocupa uma linha da tela.
#[derive(Clone, Copy, PartialEq)]
pub enum Entry {
    /// Um nó da árvore: um grupo ou um ramo dele (índice em `Table::nodes`).
    Node(usize),
    /// Uma linha de dados (índice em `Data::rows`).
    Item(usize),
    /// Um dos itens de uma célula com vários (linha de dados e qual deles), logo embaixo dela.
    Part(usize, usize),
}

/// Um nó da árvore: um nível do caminho das linhas (a categoria, o dispositivo,
/// o tipo da medida, o programa dono).
#[derive(Clone, PartialEq, Debug)]
pub struct Node {
    /// O caminho desde a raiz: identifica o nó entre uma leitura e outra.
    pub key: String,
    pub title: String,
    /// O título veio do Windows ou de um programa: não se traduz.
    pub raw: bool,
    /// É o nome de um dispositivo (a placa, o disco, o pente): aparece destacado.
    pub device: bool,
    pub depth: usize,
    /// Quantas linhas há embaixo dele, contando as recolhidas.
    pub count: usize,
    pub expanded: bool,
}

/// O que separa os níveis no caminho de um nó.
const STEP: &str = " ▸ ";
/// Marca, em `Table::selected`, que a seleção é um nó e não uma linha.
const NODE_MARK: char = '\u{1}';
/// Entre os recolhidos, o que costuma começar fechado e alguém abriu.
const OPENED: char = '+';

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
    /// As células com vários itens das linhas mostradas, e se começam abertas.
    several: HashMap<usize, (Vec<crate::several::Part>, bool)>,
    /// Alguma coluna à mostra pode ter vários itens: todas as linhas deixam o lugar da seta.
    roomy: bool,
    /// As colunas à mostra (vazio = todas).
    pub visible: Vec<usize>,
    /// Quantas linhas de dados passaram pelos filtros (recolhidas ou não).
    passed: Vec<usize>,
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

impl Table {
    /// Põe em cada linha o que já se sabe da assinatura do arquivo dela, e pede o resto (a
    /// conferência corre noutras threads). Devolve se algo mudou.
    pub fn sign(&mut self, signed: &crate::sections::Signed) -> bool {
        let (verdict, signer) = (signed.verdict, signed.signer);
        let mut changed = false;
        for row in self.data.rows.iter_mut().filter(|row| row.cells.len() > verdict.max(signer)) {
            let file = (signed.file)(row);
            if file.is_empty() {
                continue;
            }
            if !matches!(row.cells[verdict].as_str(), "" | crate::signature::WAITING) {
                continue;
            }
            let found = crate::signature::of(file);
            let text = found.as_ref().map_or(crate::signature::WAITING, |found| found.text());
            if row.cells[verdict] != text {
                row.cells[verdict] = text.to_string();
                row.cells[signer] = found.map_or(String::new(), |found| found.signer.clone());
                changed = true;
            }
        }
        changed
    }

    /// Esvazia para receber outra seção.
    pub fn reset(&mut self, section: usize) {
        self.section = section;
        self.data = Data::default();
        self.order.clear();
        self.nodes.clear();
        self.levels.clear();
        self.folds.clear();
        self.several.clear();
        self.visible.clear();
        self.passed.clear();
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

    /// Volta à ordem da seção.
    pub fn unsort(&mut self) {
        self.sorts.remove(&self.section);
    }

    /// Refaz `order` com o filtro, os filtros rápidos (`keep`, uma por linha)
    /// e a ordenação atuais.
    pub fn rebuild(&mut self, columns: &[Column], keep: &[bool]) {
        let rows = &self.data.rows;
        let filter = &self.filter;
        // O filtro e a ordem de textos valem para o que está escrito na tela,
        // os ramos inclusive: "discos" traz todos os discos.
        let show = |column: usize, cell: &str| columns.get(column).map_or(cell.to_string(), |c| c.show(cell).into_owned());
        let paths = if self.treeable() && (self.in_tree() || !filter.is_empty()) { self.paths() } else { Vec::new() };
        let under = |i: usize| paths.get(i).is_some_and(|(path, _)| path.iter().any(|step| if step.keep == Keep::Many { step.name.to_lowercase() } else { crate::lang::tr(&step.name).to_lowercase() }.contains(filter.as_str())));
        let mut items: Vec<usize> = (0..rows.len())
            .filter(|&i| keep.get(i).copied().unwrap_or(true))
            .filter(|&i| filter.is_empty() || rows[i].cells.iter().enumerate().any(|(c, cell)| show(c, cell).to_lowercase().contains(filter.as_str())) || under(i))
            .collect();

        let tree = self.treeable() && self.in_tree();
        match self.sort() {
            Some((column, descending)) => {
                let numeric = columns.get(column).is_some_and(|c| c.right);
                let cell = |i: usize| rows[i].cells.get(column).map_or("", String::as_str);
                let today = crate::order::today();
                let keys: Vec<Key> = (0..rows.len()).map(|i| Key::of(cell(i), &show(column, cell(i)), numeric, today)).collect();
                items.sort_by(|&a, &b| {
                    let by_value = keys[a].cmp(&keys[b]);
                    let by_value = if descending { by_value.reverse() } else { by_value };
                    by_value.then(a.cmp(&b))
                });
            }
            // Ordem em que a seção entregou, só juntando os grupos.
            None => items.sort_by_key(|&i| rows[i].group),
        }
        self.passed.clone_from(&items);
        if self.found.0 != self.filter {
            self.found = (self.filter.clone(), HashSet::new());
        }
        if tree {
            self.grow(&items, paths);
        } else {
            self.order = items.into_iter().map(Entry::Item).collect();
            self.levels = vec![0; self.data.rows.len()];
            self.nodes.clear();
            self.folds.clear();
        }
        self.unfold();
    }

    /// Põe embaixo de cada linha os itens das células que têm vários.
    fn unfold(&mut self) {
        let section = self.section;
        let all = crate::sections::SECTIONS[section].columns.len();
        self.roomy = if self.visible.is_empty() { (0..all).any(|column| crate::several::may(section, column)) } else { self.visible.iter().any(|column| crate::several::may(section, *column)) };
        self.several.clear();
        if !self.roomy {
            return;
        }
        let closed = if self.filter.is_empty() { self.collapsed.get(&section) } else { Some(&self.found.1) };
        let asked = |key: &str| closed.is_some_and(|keys| keys.contains(key));
        let mut order = Vec::with_capacity(self.order.len());
        for entry in std::mem::take(&mut self.order) {
            order.push(entry);
            let Entry::Item(i) = entry else { continue };
            let row = &self.data.rows[i];
            let parts = crate::several::parts(section, &row.cells, &self.visible);
            // Uma linha com outras embaixo já tem o que abrir.
            if parts.is_empty() || self.folds.contains_key(&i) {
                continue;
            }
            let usual = crate::several::starts_open(section, &parts);
            let open = if usual { !asked(&row.key) } else { asked(&format!("{OPENED}{}", row.key)) };
            self.folds.insert(i, open);
            if open {
                let most = parts.iter().map(|part| part.items.len()).max().unwrap_or(0);
                order.extend((0..most).map(|index| Entry::Part(i, index)));
            }
            self.several.insert(i, (parts, usual));
        }
        self.order = order;
    }

    /// A célula da tela numa linha com vários itens: a conta deles, se estão abertos embaixo.
    pub fn summary(&self, i: usize, column: usize) -> Option<String> {
        let (parts, _) = self.several.get(&i).filter(|_| self.folds.get(&i) == Some(&true))?;
        crate::several::summary(parts.iter().find(|part| part.column == column)?)
    }

    /// O que a linha de um item mostra numa coluna.
    pub fn part_text(&self, i: usize, index: usize, column: usize) -> String {
        self.several.get(&i).map_or(String::new(), |(parts, _)| crate::several::cell(crate::sections::SECTIONS[self.section].columns, parts, index, column))
    }

    /// A linha da tela é de um item de outra?
    pub fn is_part(&self, index: usize) -> bool {
        matches!(self.order.get(index), Some(Entry::Part(..)))
    }

    /// O caminho de cada linha na árvore, só com os níveis que separam alguma
    /// coisa, e o que ficou de fora por ter uma linha só.
    fn paths(&self) -> Vec<(Vec<Step>, Option<Step>)> {
        let data = &self.data;
        let groups: Vec<Vec<&str>> = (0..data.groups.len()).map(|group| data.path(group)).collect();
        // Cada nível fica onde está o primeiro grupo que passa por ele.
        let place = |group: usize, depth: usize| groups.iter().position(|path| path.get(..=depth) == groups[group].get(..=depth)).unwrap_or(group);
        let above: Vec<Vec<Step>> = groups.iter().enumerate().map(|(g, path)| {
            let device = crate::sections::device_level(self.section, path);
            path.iter().enumerate().map(|(depth, name)| Step { device: device == Some(depth), ..Step::fixed(place(g, depth), name) }).collect()
        }).collect();
        let mut paths: Vec<(Vec<Step>, Option<Step>)> = data
            .rows
            .iter()
            .map(|row| {
                let mut path = above.get(row.group).cloned().unwrap_or_default();
                path.extend(crate::sections::divide(self.section, row));
                (path, None)
            })
            .collect();
        // Quantas linhas e quantos nomes diferentes há em cada nível, contando
        // também o que os filtros esconderam: a árvore não muda de forma com eles.
        let mut ids: HashMap<(usize, &str), usize> = HashMap::new();
        let (mut counts, mut kinds) = (vec![data.rows.len()], vec![0usize]);
        let mut known: Vec<Vec<usize>> = Vec::with_capacity(paths.len());
        for (path, _) in &paths {
            let mut at = 0;
            let mut steps = Vec::with_capacity(path.len());
            for step in path {
                let next = *ids.entry((at, step.name.as_str())).or_insert_with(|| {
                    kinds[at] += 1;
                    kinds.push(0);
                    counts.push(0);
                    counts.len() - 1
                });
                counts[next] += 1;
                steps.push(next);
                at = next;
            }
            known.push(steps);
        }
        drop(ids);
        for ((path, alone), steps) in paths.iter_mut().zip(known) {
            let mut up = 0;
            let mut kept = Vec::with_capacity(path.len());
            for (step, id) in std::mem::take(path).into_iter().zip(steps) {
                let keep = match step.keep {
                    Keep::Always => true,
                    Keep::Several => counts[id] > 1 && kinds[up] > 1,
                    Keep::Many => counts[id] > 1 && counts[id] < counts[up],
                };
                if keep {
                    kept.push(step);
                } else if counts[id] == 1 {
                    *alone = Some(step);
                    break;
                }
                up = id;
            }
            *path = kept;
        }
        paths
    }

    /// Monta a árvore com as linhas que passaram pelos filtros, já na ordem.
    fn grow(&mut self, items: &[usize], paths: Vec<(Vec<Step>, Option<Step>)>) {
        /// O lugar entre os irmãos: a posição fixa; depois os que têm nome, em
        /// ordem alfabética; depois, as linhas soltas; e, no mais, a ordem em que
        /// a primeira linha apareceu.
        type Place = (usize, bool, String, usize);
        const ROOT: usize = 0;
        let rows = &self.data.rows;
        let sorted = self.sort().is_some();
        let collapsed = if self.filter.is_empty() { self.collapsed.get(&self.section) } else { Some(&self.found.1) };
        let expanded = |key: &str| !collapsed.is_some_and(|keys| keys.contains(key));

        // O nó 0 é a raiz, que não aparece.
        let mut nodes = vec![Node { key: String::new(), title: String::new(), raw: false, device: false, depth: 0, count: 0, expanded: true }];
        let mut inside: Vec<Vec<(Place, Entry)>> = vec![Vec::new()];
        let mut known: HashMap<String, usize> = HashMap::new();
        let mut home = vec![ROOT; rows.len()];
        let mut ranks: Vec<Place> = vec![Place::default(); rows.len()];
        for (rank, &i) in items.iter().enumerate() {
            let (path, alone) = &paths[i];
            let mut at = ROOT;
            nodes[ROOT].count += 1;
            for (depth, step) in path.iter().enumerate() {
                let key = if at == ROOT { step.name.clone() } else { format!("{}{STEP}{}", nodes[at].key, step.name) };
                let next = known.get(&key).copied().unwrap_or_else(|| {
                    // Ordenada por uma coluna, quem não tem lugar fixo fica
                    // onde está a primeira linha dele.
                    let name = if sorted || step.keep != Keep::Many { String::new() } else { step.name.to_lowercase() };
                    inside[at].push(((step.place, false, name, rank), Entry::Node(nodes.len())));
                    nodes.push(Node { key: key.clone(), title: step.name.clone(), raw: step.keep == Keep::Many, device: step.device, depth, count: 0, expanded: expanded(&key) });
                    inside.push(Vec::new());
                    known.insert(key, nodes.len() - 1);
                    nodes.len() - 1
                });
                nodes[next].count += 1;
                at = next;
            }
            home[i] = at;
            // A linha sozinha fica no lugar do nó que não ganhou, se ele tinha um
            // ou se é o nome dela mesma.
            ranks[i] = match alone {
                _ if sorted => (LOOSE, false, String::new(), rank),
                Some(step) if step.place != LOOSE => (step.place, false, String::new(), rank),
                Some(step) if rows[i].cells.first() == Some(&step.name) => (LOOSE, false, step.name.to_lowercase(), rank),
                _ => (LOOSE, true, String::new(), rank),
            };
        }

        // As partes vão logo abaixo da linha que é o todo delas, na mesma ordem.
        let mut kids: HashMap<usize, Vec<usize>> = HashMap::new();
        let shown: HashMap<&str, usize> = items.iter().map(|&i| (rows[i].key.as_str(), i)).collect();
        for &i in items {
            let whole = crate::sections::whole(self.section, &rows[i]).iter().find_map(|key| shown.get(key.as_str())).copied().filter(|&up| up != i && home[up] == home[i]);
            match whole {
                Some(up) => kids.entry(up).or_default().push(i),
                None => inside[home[i]].push((std::mem::take(&mut ranks[i]), Entry::Item(i))),
            }
        }

        inside.iter_mut().for_each(|list| list.sort_by(|a, b| a.0.cmp(&b.0)));
        let (mut order, mut levels, mut folds) = (Vec::with_capacity(items.len()), vec![0; rows.len()], HashMap::new());
        // O que falta pôr na tela, do último para o primeiro: a entrada, o nível
        // e se tudo acima dela está aberto.
        let mut pending: Vec<(Entry, usize, bool)> = inside[ROOT].iter().rev().map(|(_, entry)| (*entry, 0, true)).collect();
        while let Some((entry, level, open)) = pending.pop() {
            if open {
                order.push(entry);
            }
            match entry {
                Entry::Node(node) => {
                    let open = open && nodes[node].expanded;
                    pending.extend(inside[node].iter().rev().map(|(_, entry)| (*entry, level + 1, open)));
                }
                Entry::Item(i) => {
                    levels[i] = level;
                    if let Some(parts) = kids.get(&i) {
                        let own = expanded(&rows[i].key);
                        folds.insert(i, own);
                        pending.extend(parts.iter().rev().map(|&part| (Entry::Item(part), level + 1, open && own)));
                    }
                }
                // Os itens entram depois da árvore pronta.
                Entry::Part(..) => {}
            }
        }
        // A raiz sai da lista, e os índices andam um para trás.
        nodes.remove(ROOT);
        for entry in &mut order {
            if let Entry::Node(node) = entry {
                *node -= 1;
            }
        }
        (self.order, self.nodes, self.levels, self.folds) = (order, nodes, levels, folds);
    }

    /// A seção entrega as linhas já em grupos?
    pub fn grouped(&self) -> bool {
        !self.data.groups.is_empty()
    }

    /// Há o que pôr em árvore nesta seção?
    pub fn treeable(&self) -> bool {
        self.grouped() || crate::sections::divides(self.section)
    }

    /// Mostrada em árvore (o normal) ou em lista corrida?
    pub fn in_tree(&self) -> bool {
        !self.flat.contains(&self.section)
    }

    /// O recuo da linha de dados `i`: numa árvore, um a mais que o nível dela,
    /// que é onde fica a seta dos nós.
    pub fn indent(&self, i: usize) -> usize {
        if self.nodes.is_empty() && !self.roomy { self.level(i) } else { self.level(i) + 1 }
    }

    /// Quantos níveis há acima da linha de dados `i`.
    pub fn level(&self, i: usize) -> usize {
        self.levels.get(i).copied().unwrap_or(0)
    }

    /// O nó mostrado numa linha da tela.
    pub fn node(&self, index: usize) -> Option<&Node> {
        match self.order.get(index)? {
            Entry::Node(node) => self.nodes.get(*node),
            Entry::Item(_) | Entry::Part(..) => None,
        }
    }

    /// Se a linha da tela tem outras embaixo (um nó, ou uma medida com partes),
    /// se está aberta.
    pub fn open(&self, index: usize) -> Option<bool> {
        match self.order.get(index)? {
            Entry::Node(node) => self.nodes.get(*node).map(|node| node.expanded),
            Entry::Item(i) => self.folds.get(i).copied(),
            Entry::Part(..) => None,
        }
    }

    /// O nível de uma linha da tela; o de um nó conta os de cima dele.
    fn depth(&self, entry: &Entry) -> usize {
        match entry {
            Entry::Node(node) => self.nodes[*node].depth,
            Entry::Item(i) => self.level(*i),
            Entry::Part(i, _) => self.level(*i) + 1,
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
        // Num dos itens, o que se recolhe é a linha de que eles são.
        let index = match self.order.get(index) {
            Some(Entry::Part(_, part)) if want != Some(true) => index - part - 1,
            _ => index,
        };
        let Some(open) = self.open(index).filter(|open| want != Some(*open)) else { return false };
        let usual = !matches!(self.order.get(index), Some(Entry::Item(i)) if self.several.get(i).is_some_and(|(_, usual)| !usual));
        let Some(key) = self.node(index).map(|node| node.key.clone()).or_else(|| self.row(index).map(|row| row.key.clone())) else { return false };
        if open {
            if usual { self.closed().insert(key) } else { self.closed().remove(&format!("{OPENED}{key}")) };
            let depth = self.depth(&self.order[index]);
            let inside = self.order[index + 1..].iter().take_while(|entry| self.depth(entry) > depth).count();
            if self.index_of_selected().is_some_and(|at| at > index && at <= index + inside) {
                self.selected = self.key_at(index);
                self.selected_index = None;
            }
        } else if usual {
            self.closed().remove(&key);
        } else {
            self.closed().insert(format!("{OPENED}{key}"));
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
            Entry::Item(i) | Entry::Part(i, _) => self.data.rows.get(*i),
            Entry::Node(_) => None,
        }
    }

    /// Onde está, na tela, a linha selecionada.
    pub fn index_of_selected(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        if let Some(path) = key.strip_prefix(NODE_MARK) {
            return self.order.iter().position(|entry| matches!(entry, Entry::Node(n) if self.nodes[*n].key == path));
        }
        // Num dos itens de uma linha, a escolha continua nele enquanto ele for dela.
        if let Some(at) = self.selected_index.filter(|&at| self.is_part(at) && self.row(at).is_some_and(|row| row.key == *key)) {
            return Some(at);
        }
        self.order.iter().position(|entry| matches!(entry, Entry::Item(i) if self.data.rows[*i].key == *key))
    }

    /// As linhas de dados que passaram pelos filtros, recolhidas ou não.
    pub fn passing(&self) -> impl Iterator<Item = &Row> {
        self.passed.iter().filter_map(|&i| self.data.rows.get(i))
    }

    /// Quantas linhas de dados passaram pelos filtros, recolhidas ou não.
    pub fn shown(&self) -> usize {
        self.passed.len()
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
            // Nas listas de processos, janelas e conexões, o que se abriu vale enquanto a linha existe.
            let lasting = crate::several::sheet(self.section);
            let mut keys: Vec<&str> = self.collapsed.get(&self.section).into_iter().flatten().map(String::as_str).filter(|key| lasting || !key.starts_with(OPENED)).collect();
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
            let mut cells = vec![String::new(); 12];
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
            Entry::Part(i, part) => format!("{}{} {}", ".".repeat(table.level(i) + 1), table.part_text(i, part, 0), table.part_text(i, part, 1)),
        };
        (0..table.order.len()).map(line).collect()
    }

    #[test]
    fn sensores_por_dispositivo_e_tipo() {
        let rows = [(0, "Frequência média", "Frequência"), (0, "Núcleo 1", "Temperatura"), (0, "Núcleo 1", "Tensão"), (0, "Núcleo 2", "Temperatura"), (1, "Disco", "Temperatura")];
        let mut table = grouped(crate::sections::SENSORS, &["Processador", "HD"], &rows);
        let all = ["- Processador (4)", ".- Temperaturas (2)", "..Núcleo 1", "..Núcleo 2", ".Núcleo 1", ".Frequência média", "- HD (1)", ".Disco"];
        assert_eq!(screen(&mut table), all, "e o tipo com uma leitura só não ganha outro nível, mas ela fica no lugar dele");
        // Recolher um ramo com a seleção dentro: ela passa para ele.
        table.selected = Some("0|Temperatura|Núcleo 2".to_string());
        assert!(table.toggle(1, None) && !table.toggle(2, None));
        assert_eq!(screen(&mut table)[..3], ["- Processador (4)", ".+ Temperaturas (2)", ".Núcleo 1"]);
        assert_eq!((table.index_of_selected(), table.row(1).is_none(), table.shown()), (Some(1), true, 5));
        // O filtro de texto acha também o que está recolhido.
        table.filter = "núcleo 2".to_string();
        assert_eq!(screen(&mut table), ["- Processador (1)", ".- Temperaturas (1)", "..Núcleo 2"], "sem mudar de forma");
        assert!(table.toggle(0, None));
        assert_eq!(screen(&mut table), ["+ Processador (1)"], "e dá para recolher, só enquanto o filtro dura");
        table.filter = "temperaturas".to_string();
        assert_eq!(screen(&mut table), ["- Processador (2)", ".- Temperaturas (2)", "..Núcleo 1", "..Núcleo 2"], "o nome de um ramo traz o que está nele");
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
            ".Núcleo 1",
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
        assert_eq!(screen(&mut table)[3..7], [".- Consumo (4)", "..+ Processador inteiro", "..Memória", ".Núcleo 1"]);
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
    fn categorias_acima_dos_dispositivos() {
        let mut table = grouped(crate::sections::GPU, &[], &[]);
        let mut data = Data::default();
        for path in [&["Placas de vídeo", "GTX", "Agora"][..], &["Placas de vídeo", "RTX", "Agora"], &["Placas de vídeo", "GTX", "Placa e driver"], &["OpenGL"]] {
            let group = data.group(path.join(" — "), path);
            data.rows.push(Row { key: group.to_string(), cells: vec![format!("item {group}")], group, ..Default::default() });
        }
        table.install(data, Instant::now(), LINGER);
        let all = [
            "- Placas de vídeo (3)", ".- GTX (2)", "..- Agora (1)", "...item 0", "..- Placa e driver (1)", "...item 2", ".- RTX (1)", "..- Agora (1)", "...item 1", "- OpenGL (1)", ".item 3",
        ];
        assert_eq!(screen(&mut table), all);
        // Recolher uma placa não mexe na outra, que tem um nó de mesmo nome.
        table.selected = Some("2".to_string());
        assert!(table.toggle(1, None));
        assert_eq!(screen(&mut table)[..5], ["- Placas de vídeo (3)", ".+ GTX (2)", ".- RTX (1)", "..- Agora (1)", "...item 1"]);
        assert_eq!(table.index_of_selected(), Some(1));
        table.toggle_all(false);
        assert_eq!(screen(&mut table), ["+ Placas de vídeo (3)", "+ OpenGL (1)"]);
        assert!(table.toggle(0, None));
        assert_eq!(screen(&mut table), ["- Placas de vídeo (3)", ".+ GTX (2)", ".+ RTX (1)", "+ OpenGL (1)"], "o de dentro continua recolhido");
    }

    #[test]
    fn programas_com_mais_de_uma_linha() {
        let mut table = Table::default();
        table.reset(7); // Janelas
        let row = |(key, name): (usize, &&str)| Row { key: key.to_string(), cells: vec![name.to_string(), format!("{key}")], ..Default::default() };
        table.install(Data { rows: ["a.exe", "b.exe", "b.exe", "c.exe", "D.exe", "D.exe"].iter().enumerate().map(row).collect(), ..Default::default() }, Instant::now(), LINGER);
        let all = ["a.exe", "- b.exe (2)", ".b.exe", ".b.exe", "c.exe", "- D.exe (2)", ".D.exe", ".D.exe"];
        assert_eq!(screen(&mut table), all, "quem tem uma linha só não ganha nó, e fica na ordem");
        assert_eq!((table.indent(0), table.indent(1)), (1, 2));
        // Por uma coluna, o nó fica onde está a primeira linha dele.
        let columns = [Column { title: "Nome", width: 0, right: false }, Column { title: "Valor", width: 0, right: true }];
        table.cycle_sort(1, true);
        table.rebuild(&columns, &[]);
        assert_eq!(table.nodes.iter().map(|node| node.title.as_str()).collect::<Vec<_>>(), ["D.exe", "b.exe"]);
        assert_eq!((table.row(1).unwrap().key.as_str(), table.row(3).unwrap().key.as_str()), ("5", "3"));
        table.sorts.clear();
        // Os filtros não mudam a forma da árvore.
        table.rebuild(&columns, &[true, true, false, true, true, true]);
        assert_eq!(table.nodes[0].count, 1);
        // Tudo de um só: o nó não diria nada.
        table.install(data(&["x"]), Instant::now(), LINGER);
        table.data.rows = (0..3).map(|i| Row { key: i.to_string(), cells: vec!["x.exe".to_string()], ..Default::default() }).collect();
        assert_eq!(screen(&mut table), ["x.exe"; 3]);
        assert!(table.treeable() && !table.grouped());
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
    fn itens_embaixo_da_linha() {
        let mut table = grouped(crate::sections::SENSORS, &["Processador"], &[(0, "Já foi contido por", "Saúde"), (0, "Medidor", "Saúde")]);
        table.data.rows[0].cells[1] = "temperatura (×2), limite elétrico".to_string();
        let lines = |table: &mut Table| screen(table).into_iter().skip_while(|line| !line.contains("Já foi")).collect::<Vec<_>>();
        let all = lines(&mut table);
        assert_eq!(all.len(), 4, "{all:?}");
        assert!(all[1].ends_with("– temperatura ×2") && all[2].ends_with("– limite elétrico "), "{all:?}");
        let first = table.order.iter().position(|entry| matches!(entry, Entry::Part(..))).unwrap();
        assert_eq!(table.summary(0, 1).as_deref(), Some("2 itens"));
        // A escolha fica no item, e não volta para a linha dele.
        table.selected = table.key_at(first + 1);
        table.selected_index = Some(first + 1);
        assert_eq!(table.index_of_selected(), Some(first + 1));
        // Recolher num item recolhe a linha, que fica escolhida.
        assert!(table.toggle(first + 1, Some(false)));
        assert_eq!(lines(&mut table).len(), 2);
        assert_eq!((table.index_of_selected(), table.summary(0, 1)), (Some(first - 1), None));
        assert!(table.toggle(first - 1, Some(true)));
        assert_eq!(lines(&mut table).len(), 4);
        // Com a coluna escondida não há o que abrir.
        table.visible = vec![0, 2];
        assert_eq!(lines(&mut table).len(), 2);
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
