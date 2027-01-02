//! Uma célula com vários itens: nas páginas de item e valor, um embaixo do outro, com um
//! tracinho na frente, em vez de tudo numa linha só.
//!
//! Os dados continuam inteiros: o filtro e a ordem usam o texto de sempre.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::pages::{self, Cell, Node, Row, t};
use crate::text::{fill, tr};

/// Os itens cujo valor é uma lista separada por vírgula.
pub const VALUES: [&str; 20] = [
    "Arquivos",
    "Economia de energia (DPMS)",
    "Endereços",
    "Endereços desta máquina",
    "Filmes protegidos",
    "Grava",
    "Idiomas da interface instalados",
    "Interrupção",
    "Lê",
    "Modos de fábrica",
    "Montado em",
    "Opções de partida",
    "Portas",
    "Quadros aceitos (filtro)",
    "Recursos do sistema de arquivos",
    "Região do DVD",
    "Servidor de horário",
    "Suporta",
    "Suspensão",
    "Trabalha com",
];

/// Os que têm a lista no detalhe. Numa frase a vírgula não separa nada: o item tem de estar aqui.
pub const DETAILS: [&str; 9] = [
    "Criptografia",
    "DLLs conhecidas",
    "Economia na conexão SATA",
    "Fontes instaladas",
    "Gerais",
    "Limpeza total (sanitize)",
    "Servidor de horário",
    "Vetoriais de 256 bits",
    "Vetoriais de 64 e 128 bits",
];

/// As colunas das outras páginas cuja célula é uma lista: a linha de lá mostra o texto inteiro, e
/// os Detalhes, um item embaixo do outro.
pub const COLUMNS: [&str; 26] = [
    "Aceita",
    "Atributos do arquivo",
    "Depende de",
    "Dependentes",
    "Dispositivos que o usam",
    "Estilo",
    "Falhas registradas",
    "Filtros do dispositivo",
    "Identificadores compatíveis",
    "Identificadores de hardware",
    "Marcas do identificador",
    "Modelo do driver",
    "Modo de abertura",
    "O que o dispositivo aceita",
    "PIDs",
    "Portas em escuta",
    "Programas dentro dela",
    "Quem bloqueia",
    "Quem mais pode iniciar ou parar",
    "Quem mais pode mudar",
    "Quem mais pode trocar o arquivo",
    "Serviço RPC",
    "Serviços",
    "Serviços do processo",
    "Também aberto por",
    "Variáveis de ambiente",
];

/// Esta lista não recolhe: uma coisa maior que isto continua na linha dela.
const LONG: usize = 24;

fn split(text: &str, by: &str) -> Vec<String> {
    let (mut out, mut start, mut depth) = (Vec::new(), 0, 0usize);
    for (at, letter) in text.char_indices() {
        match letter {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && at >= start && text[at..].starts_with(by) => {
                out.push(&text[start..at]);
                start = at + by.len();
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out.into_iter().map(str::trim).filter(|part| !part.is_empty()).map(str::to_string).collect()
}

/// A página é de item e valor?
fn sheet(page: usize) -> bool {
    [pages::NETWORK, pages::HARDWARE, pages::GPU, pages::DISKS, pages::SENSORS, pages::INFO].contains(&page)
}

/// Os itens da célula `column`; vazio se ela é uma coisa só.
fn items(row: &Row, column: usize, known: bool) -> Vec<String> {
    let Some(cell) = row.cells.get(column) else { return Vec::new() };
    let last = column + 1 == row.cells.len();
    // Observações: dois pedaços ainda se leem bem numa linha; três ou mais, não.
    let least = if last && !known { 3 } else { 2 };
    let found = [" · ", "; ", ", "].into_iter().filter(|by| known && (!last || *by == ", ") || !known && (*by == "; " || last && *by == " · ")).map(|by| split(&cell.text, by)).find(|parts| parts.len() > 1).unwrap_or_default();
    if found.len() >= least && found.len() <= LONG { found } else { Vec::new() }
}

/// Põe embaixo de cada linha os itens das células que têm vários. `values` e `details` já estão
/// no idioma da tela, e `shown`, as colunas à mostra.
fn open((values, details): (&[String], &[String]), shown: &[usize], rows: Vec<Row>, depths: Vec<u8>) -> (Vec<Row>, Vec<u8>) {
    let (mut out, mut levels) = (Vec::with_capacity(rows.len()), Vec::with_capacity(rows.len()));
    for (at, mut row) in rows.into_iter().enumerate() {
        let depth = depths.get(at).copied().unwrap_or(0);
        let (key, width) = (row.key.clone(), row.cells.len());
        let mut parts: Vec<(usize, Vec<String>)> = Vec::new();
        if row.node == Node::No && width > 1 {
            for column in [1, width - 1] {
                let found = if shown.contains(&column) && parts.iter().all(|(other, _)| *other != column) { items(&row, column, if column == 1 { values } else { details }.contains(&row.cells[0].text)) } else { Vec::new() };
                if !found.is_empty() {
                    row.cells[column].text = count(&found);
                    parts.push((column, found));
                }
            }
        }
        let most = parts.iter().map(|(_, items)| items.len()).max().unwrap_or(0);
        out.push(row);
        levels.push(depth);
        for index in 0..most {
            let mut cells: Vec<Cell> = (0..width).map(|_| t("")).collect();
            for (column, items) in &parts {
                if let Some(item) = items.get(index) {
                    cells[*column] = t(dashed(item));
                }
            }
            out.push(Row { key: format!("{key}{MARK}{index}"), cells, ..Row::default() });
            levels.push(depth.saturating_add(1));
        }
    }
    (out, levels)
}

/// Os itens de uma célula nos Detalhes da linha.
pub fn of(page: usize, row: &Row, column: usize) -> Vec<String> {
    if sheet(page) {
        let names: &[&str] = if column == 1 { &VALUES } else { &DETAILS };
        return if column == 1 || column + 1 == row.cells.len() { items(row, column, names.iter().any(|name| tr(name) == row.cells[0].text)) } else { Vec::new() };
    }
    let Some(cell) = row.cells.get(column).filter(|_| COLUMNS.contains(&pages::PAGES[page].columns[column].name)) else { return Vec::new() };
    [" · ", "; ", ", "].into_iter().map(|by| split(&cell.text, by)).find(|parts| parts.len() > 1).unwrap_or_default()
}

/// O texto de um item, com o tracinho na frente.
pub fn dashed(item: &str) -> String {
    format!("- {item}")
}

/// "4 itens", no lugar do texto de uma célula aberta.
pub fn count(items: &[String]) -> String {
    fill("{0} itens", &[&items.len().to_string()])
}

/// A chave da linha a que um item pertence; a de uma linha comum é a dela mesma.
pub fn owner(key: &str) -> &str {
    key.split(MARK).next().unwrap_or(key)
}

const MARK: char = '\u{1}';

/// A linha é de um item de outra?
pub fn is_part(row: &Row) -> bool {
    row.key.contains(MARK)
}

pub fn unfold(page: usize, shown: &[usize], rows: Vec<Row>, depths: Vec<u8>) -> (Vec<Row>, Vec<u8>) {
    if !sheet(page) {
        return (rows, depths);
    }
    open((&VALUES.map(tr), &DETAILS.map(tr)), shown, rows, depths)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[&str]) -> Row {
        Row { key: cells[0].to_string(), cells: cells.iter().map(t).collect(), ..Row::default() }
    }

    #[test]
    fn um_embaixo_do_outro() {
        let names = ["Lê".to_string()];
        let rows = Vec::from([row(&["Lê", "CD (a, b), DVD", ""]), row(&["Modelo", "Fulano, Inc.", "um; dois"]), row(&["Estado", "Bom", "a · b · c"])]);
        let (rows, depths) = open((&names, &[]), &[0, 1, 2], rows, alloc::vec![1, 1, 1]);
        // "Disco local · NTFS" são duas coisas de um item só, não uma lista.
        assert_eq!(open((&names, &[]), &[0, 1, 2], alloc::vec![row(&["C:", "Disco local · NTFS", ""])], Vec::new()).0.len(), 1);
        let text: Vec<String> = rows.iter().map(|row| row.cells.iter().map(|cell| cell.text.as_str()).collect::<Vec<_>>().join("|")).collect();
        let (two, three) = (fill("{0} itens", &["2"]), fill("{0} itens", &["3"]));
        assert_eq!(text, [format!("Lê|{two}|"), "|- CD (a, b)|".into(), "|- DVD|".into(), "Modelo|Fulano, Inc.|um; dois".into(), format!("Estado|Bom|{three}"), "||- a".into(), "||- b".into(), "||- c".into()]);
        assert_eq!(depths, [1, 2, 2, 1, 1, 2, 2, 2]);
        assert_eq!(rows.iter().filter(|row| is_part(row)).count(), 5);
        // Com a coluna escondida não há o que abrir.
        assert_eq!(open((&names, &[]), &[0, 2], alloc::vec![row(&["Lê", "CD, DVD", ""])], Vec::new()).0.len(), 1);
    }

    #[test]
    fn itens_nos_detalhes() {
        // Cada coluna da lista existe em alguma página.
        for name in COLUMNS {
            assert!(pages::PAGES.iter().any(|page| page.columns.iter().any(|column| column.name == name)), "{name}");
        }
        let (page, column) = (0..pages::PAGES.len()).find_map(|page| Some((page, pages::PAGES[page].columns.iter().position(|column| column.name == "PIDs")?))).unwrap();
        let mut cells = alloc::vec![""; pages::PAGES[page].columns.len()];
        cells[column] = "68, 176";
        let row = row(&cells);
        assert_eq!(of(page, &row, column), ["68", "176"]);
        assert!(of(page, &row, 0).is_empty());
        assert_eq!((owner("a\u{1}2"), owner("a")), ("a", "a"));
    }

    /// Nome que não existe nos textos do programa nunca abriria nada.
    #[test]
    fn todo_item_existe() {
        let catalogs = [include_str!("../../idiomas/en.po"), include_str!("../idiomas/en.po")];
        for item in VALUES.iter().chain(&DETAILS) {
            assert!(catalogs.iter().any(|catalog| catalog.contains(&format!("msgid \"{item}\""))), "{item}");
        }
    }
}
