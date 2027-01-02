//! Uma célula com vários itens ("temperatura, limite elétrico, limite de consumo longo"): em vez
//! de tudo numa linha só, a lista mostra um item embaixo do outro, com um tracinho na frente.
//!
//! Os dados continuam como sempre (o filtro, a ordem e o que se copia usam o texto inteiro);
//! aqui se diz só quais células são assim e onde um item acaba.

use crate::sections::{self, Column, SECTIONS};

/// As colunas das listas largas cujas células são uma lista de coisas iguais.
const COLUMNS: [&str; 39] = [
    "Aceita",
    "Atributos do arquivo",
    "Conteúdo",
    "Dele dependem",
    "Depende de",
    "Dispositivos ligados a ele",
    "Dispositivos que o usam",
    "Do mesmo aparelho",
    "Drivers que instala",
    "Em execução agora",
    "Endereços HTTP registrados",
    "Falhas registradas",
    "Filtros do dispositivo",
    "Gatilhos",
    "Identificadores compatíveis",
    "Identificadores de hardware",
    "Marcas do identificador",
    "Modelo do driver",
    "Modo de abertura",
    "O que o dispositivo aceita",
    "O que o estilo diz",
    "PIDs",
    "Pilha de drivers",
    "Portas em escuta",
    "Precisa dos dispositivos",
    "Privilégios",
    "Programas dentro dela",
    "Proteções do arquivo",
    "Quando roda",
    "Quem atende pelo HTTP do Windows",
    "Quem bloqueia",
    "Quem mais pode iniciar ou parar",
    "Quem mais pode mudar",
    "Quem mais pode trocar o arquivo",
    "Recusado pela integridade da memória",
    "Serviço RPC",
    "Serviços do processo",
    "Também aberto por",
    "Variáveis de ambiente",
];

/// Nas páginas de item e valor, os itens cujo valor é uma lista separada por vírgula.
pub const VALUES: [&str; 38] = [
    "Ajudas para trocar de ponto de acesso",
    "Anel dos núcleos contido por",
    "Canal de DMA",
    "Classes de velocidade",
    "Codificação de vídeo",
    "Composição por hardware",
    "Conectores sem rotação",
    "Contido agora por",
    "Cores pelo cabo, além do RGB",
    "Decodificação de vídeo",
    "Erros no PCI Express",
    "Espaços de cor que o monitor aceita",
    "Filmes protegidos",
    "Firmware guardado",
    "Função",
    "Grava",
    "HDR que o monitor aceita",
    "Já foi contido por",
    "Linha de interrupção (IRQ)",
    "Lê",
    "Montado em",
    "Negociação automática",
    "O que a interface assinala",
    "Outros comandos aceitos",
    "Padrões que a placa entende",
    "Por baixo dela",
    "Por cima dela",
    "Portas de entrada e saída",
    "Precisão reduzida",
    "Quadros aceitos (filtro)",
    "Recursos do sistema de arquivos",
    "Região do DVD",
    "Segurando o clock por",
    "Servidor de horário",
    "Servidores DNS",
    "Setores possíveis, em bytes",
    "Suspensão",
    "Velocidade negociada",
];

/// Os que têm a lista no detalhe. Numa frase a vírgula não separa nada: o item tem de estar aqui.
pub const DETAILS: [&str; 21] = [
    "Apagar ao formatar (Format NVM)",
    "CL aceitos",
    "Conflitos",
    "Criptografia",
    "Drivers barrados pelo Windows",
    "Economia na conexão SATA",
    "Espera, relógio e sistema",
    "Gerais",
    "Limpeza total (sanitize)",
    "Maior nota do fabricante (CPPC)",
    "Matrizes (IA)",
    "Memória e cache",
    "Memória reservada",
    "Modos na ficha do monitor",
    "O que pode iniciar (db)",
    "Quem pode trocar as listas (KEK)",
    "Tabelas ACPI",
    "Vetoriais de 256 bits",
    "Vetoriais de 512 bits (AVX-512)",
    "Vetoriais de 64 e 128 bits",
    "Áudio pelo cabo de vídeo",
];

/// Os valores, pelo começo do nome: o resto diz de qual deles se trata.
const STARTS: [&str; 4] = [".NET", "DMA ", "IRQ ", "Segura "];
/// E os detalhes.
const DETAIL_STARTS: [&str; 1] = ["Segura "];

/// Uma lista maior que esta começa recolhida.
const LONG: usize = 8;

/// Uma célula aberta em itens.
#[derive(Clone, PartialEq, Debug)]
pub struct Part {
    pub column: usize,
    pub items: Vec<String>,
    /// O que os itens não repetem ("certificados aceitos: ") continua na linha de cima.
    pub headed: bool,
    /// É uma lista de verdade, que aparece aberta; as observações, só quando a pessoa abre.
    pub list: bool,
}

/// A página é de item e valor? Nela os itens já aparecem abertos.
pub fn sheet(section: usize) -> bool {
    section == sections::SENSORS || SECTIONS[section].columns.first().is_some_and(|column| column.title == "Item")
}

/// A coluna pode ter várias coisas numa célula?
pub fn may(section: usize, column: usize) -> bool {
    let Some(title) = SECTIONS[section].columns.get(column).map(|column| column.title) else { return false };
    COLUMNS.contains(&title) || matches!(title, "Detalhes" | "Observações") || sheet(section) && matches!(title, "Valor" | "Estado" | "Agora")
}

fn known(item: &str, detail: bool) -> bool {
    let (items, starts) = if detail { (&DETAILS[..], &DETAIL_STARTS[..]) } else { (&VALUES[..], &STARTS[..]) };
    items.contains(&item) || starts.iter().any(|start| item.starts_with(start))
}

/// Separa onde não há parêntese aberto: "Núcleo (1, 2), Anel" são dois.
fn split<'a>(text: &'a str, by: &str) -> Vec<&'a str> {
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
    out.into_iter().map(str::trim).filter(|part| !part.is_empty()).collect()
}

fn owned(parts: Vec<&str>) -> Vec<String> {
    parts.into_iter().map(str::to_string).collect()
}

/// Os itens de um texto que é uma lista.
fn listed(text: &str) -> Option<Vec<String>> {
    [" · ", "; ", ", "].into_iter().map(|by| split(text, by)).find(|parts| parts.len() > 1).map(owned)
}

/// O começo de um texto que diz do que é a lista ("certificados aceitos: um, dois") e o resto.
fn headed(text: &str) -> Option<&str> {
    text.rsplit_once(": ").filter(|(head, _)| head.contains(' ') || *head == "Sim").map(|(_, list)| list)
}

/// A célula `column` aberta em itens; `None` se ela é uma coisa só.
pub fn part(section: usize, cells: &[String], column: usize) -> Option<Part> {
    let text = cells.get(column)?;
    if !may(section, column) || !text.contains(", ") && !text.contains("; ") && !text.contains(" · ") {
        return None;
    }
    let title = SECTIONS[section].columns[column].title;
    let (sheet, detail) = (sheet(section), matches!(title, "Detalhes" | "Observações"));
    let whole = |items: Vec<String>| Part { column, items, headed: false, list: true };
    if COLUMNS.contains(&title) {
        return listed(text).map(whole);
    }
    if sheet && known(cells.first().map_or("", String::as_str), detail) {
        let inside = headed(text).filter(|_| detail || text.starts_with("Sim: "));
        // No detalhe só a vírgula separa itens; o resto são outras observações.
        let found = if detail { Some(owned(split(inside.unwrap_or(text).split("; ").next()?, ", "))).filter(|parts| parts.len() > 1) } else { listed(inside.unwrap_or(text)) };
        return found.map(|items| Part { headed: inside.is_some() || detail && text.contains("; "), ..whole(items) });
    }
    if !detail {
        // Só endereços: é uma lista, seja de que item for.
        let addresses = |parts: &Vec<String>| parts.iter().all(|one| one.parse::<std::net::IpAddr>().is_ok());
        return Some(owned(split(text, "; "))).filter(|parts| parts.len() > 1).or_else(|| listed(text).filter(addresses)).map(whole);
    }
    // Observações: duas ainda se leem bem numa linha; três ou mais, não.
    let parts = split(text, if text.contains(" · ") { " · " } else { "; " });
    (parts.len() > 2).then(|| Part { list: false, ..whole(owned(parts)) })
}

/// As células de uma linha que têm vários itens, entre as colunas à mostra (vazio = todas).
pub fn parts(section: usize, cells: &[String], visible: &[usize]) -> Vec<Part> {
    let one = |column: usize| part(section, cells, column);
    if visible.is_empty() { (0..cells.len()).filter_map(one).collect() } else { visible.iter().copied().filter_map(one).collect() }
}

/// Estes itens já aparecem abertos? Nas páginas de item e valor, se são uma lista que não é
/// comprida demais; nas outras, só quando a pessoa abre.
pub fn starts_open(section: usize, parts: &[Part]) -> bool {
    sheet(section) && parts.iter().any(|part| part.list) && parts.iter().all(|part| part.items.len() <= LONG)
}

/// Os campos dos Detalhes de um processo que têm vários valores.
const FIELDS: [&str; 11] = ["services", "file_guards", "runtime", "upscalers", "devices", "sound", "listening", "made_for", "cpu_sets", "gpu_engine", "compatibility"];

/// Os itens de um campo dos Detalhes de um processo; vazio se é um só.
pub fn field(key: &str, text: &str) -> Vec<String> {
    if !FIELDS.contains(&key) {
        return Vec::new();
    }
    listed(text).unwrap_or_default()
}

/// "temperatura (×12)" → o nome e a conta.
pub fn count(item: &str) -> (&str, &str) {
    match item.rsplit_once(" (×") {
        Some((name, count)) if count.ends_with(')') => (name, &item[name.len() + 2..item.len() - 1]),
        _ => (item, ""),
    }
}

/// O texto da linha do item `index` na coluna `column`. Onde o valor é alinhado à direita, como
/// nos Sensores, o nome vai para a primeira coluna e a conta fica na do valor.
pub fn cell(columns: &[Column], parts: &[Part], index: usize, column: usize) -> String {
    let item = |part: &Part| part.items.get(index).cloned();
    let right = |part: &&Part| columns.get(part.column).is_some_and(|column| column.right);
    if let Some(part) = parts.iter().find(|part| part.column == column) {
        let Some(item) = item(part) else { return String::new() };
        let shown = |text: &str| columns.get(column).map_or(text.into(), |column| column.show(text)).into_owned();
        return if right(&part) { count(&item).1.to_string() } else { format!("– {}", shown(&item)) };
    }
    if column == 0
        && let Some(item) = parts.iter().find(right).and_then(item)
    {
        return format!("– {}", crate::lang::tr(count(&item).0));
    }
    String::new()
}

/// O que fica na célula da linha de cima com os itens abertos embaixo.
pub fn summary(part: &Part) -> Option<String> {
    (!part.headed).then(|| format!("{} itens", part.items.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(list: &[&str]) -> Vec<String> {
        list.iter().map(|cell| cell.to_string()).collect()
    }

    #[test]
    fn um_embaixo_do_outro() {
        let held = cells(&["Já foi contido por", "temperatura (×12), limite elétrico, limite de consumo longo (×3)"]);
        let found = parts(sections::SENSORS, &held, &[]);
        assert_eq!(found.len(), 1);
        assert!(starts_open(sections::SENSORS, &found));
        let columns = SECTIONS[sections::SENSORS].columns;
        let line = |index| [0, 1, 2].map(|column| cell(columns, &found, index, column));
        assert_eq!(line(0), ["– temperatura", "×12", ""]);
        assert_eq!(line(1), ["– limite elétrico", "", ""]);
        assert_eq!(summary(&found[0]).as_deref(), Some("3 itens"));
        assert!(parts(sections::SENSORS, &cells(&["Contido agora por", "temperatura"]), &[]).is_empty());
        // Coluna escondida não abre nada.
        assert!(parts(sections::SENSORS, &held, &[0, 2]).is_empty());
    }

    #[test]
    fn so_o_que_e_lista() {
        let of = |item: &str, value: &str, detail: &str| parts(sections::DISKS, &cells(&[item, value, detail]), &[]);
        assert!(of("Modelo", "Fulano, Inc.", "aos 30 °C, mais ou menos").is_empty());
        assert!(of("Estado", "Bom", "lido agora; sem avisos").is_empty());
        assert_eq!(of("Estado", "Bom", "a; b; c")[0].items, ["a", "b", "c"]);
        assert_eq!(of("Qualquer", "10.0.0.1, fe80::1", "")[0].items.len(), 2);
        assert_eq!(of("Montado em", r"C:\, D:\", "")[0].items, [r"C:\", r"D:\"]);
        assert_eq!(split("um (a, b), dois (c", ", "), ["um (a, b)", "dois (c"]);
        let headed = of("O que pode iniciar (db)", "2", "certificados aceitos: Um, Dois");
        // Num detalhe, a vírgula de uma frase não separa nada; num valor conhecido, sim.
        assert!(of("Temperatura", "não informado", "só com o driver, opcional").is_empty());
        let held = parts(sections::SENSORS, &cells(&["Já foi contido por", "calor, consumo", "", "", "", "", "", "", "", "", "", "desde que ligou; o número, quantas vezes"]), &[]);
        assert_eq!((held.len(), held[0].column), (1, 1));
        assert_eq!(of("Segura agora: Núcleo 1", "nada", "já o segurou, desde a partida: calor, consumo")[0].items, ["calor", "consumo"]);
        assert!(!starts_open(sections::DISKS, &of("Estado", "Bom", "a · b · c")));
        assert_eq!(of("Firmware guardado", "1: AB (em uso), 2: CD", "")[0].items, ["1: AB (em uso)", "2: CD"]);
        assert_eq!((headed[0].items.as_slice(), headed[0].headed, summary(&headed[0])), (&["Um".to_string(), "Dois".to_string()][..], true, None));
    }

    #[test]
    fn contas() {
        assert_eq!((count("a (×3)"), count("a (b)"), count("a")), (("a", "×3"), ("a (b)", ""), ("a", "")));
    }

    /// Título trocado na página e esquecido aqui deixaria de abrir.
    #[test]
    fn toda_coluna_existe() {
        for title in COLUMNS {
            assert!(SECTIONS.iter().any(|section| section.columns.iter().any(|column| column.title == title)), "{title}");
        }
        let catalog = include_str!("../idiomas/en.po");
        for item in VALUES.iter().chain(&DETAILS) {
            assert!(catalog.contains(&format!("msgid \"{item}\"")), "{item}");
        }
    }
}
