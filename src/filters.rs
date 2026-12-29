//! Filtros rápidos das seções em tabela: a faixa de botões acima da lista,
//! no mesmo jeito da página Rede ("Tipo: Todos · Físicas · Wi-Fi…").
//!
//! Cada seção declara as suas facetas aqui. Os botões saem dos dados lidos:
//! cada valor que aparece numa coluna (ou cada grupo) vira um botão, com a
//! contagem de linhas que ele mostraria junto com as outras escolhas. Não
//! fala com controles; quem desenha é `window::chips`.

use std::collections::HashMap;

use crate::sections::{Data, Row};
use crate::settings::Store;

/// De onde uma faceta tira o valor de cada linha.
pub enum Source {
    /// O grupo da linha, pelo nome que a função tira do título dele.
    Group(fn(&str) -> String),
    /// O texto de uma coluna.
    Column(usize),
    /// Um valor calculado da linha.
    Key(fn(&Row) -> String),
    /// Liga e desliga: ligado, só ficam as linhas para as quais a função diz sim.
    Toggle(&'static str, fn(&Row) -> bool),
    /// O que só aparece a pedido: desligado, as linhas para as quais a função diz
    /// sim ficam de fora.
    Include(&'static str, fn(&Row) -> bool),
}

pub struct Facet {
    pub title: &'static str,
    pub source: Source,
}

const fn facet(title: &'static str, source: Source) -> Facet {
    Facet { title, source }
}

/// No máximo tantos botões por faceta (os valores mais comuns); o resto se
/// acha pela caixa de filtro. Grupos são poucos e todos importam.
const MAX_CHIPS: usize = 14;
const MAX_GROUPS: usize = 24;
/// O nome da linha sem valor naquela coluna.
const EMPTY: &str = "(vazio)";

// --- O que cada seção oferece ------------------------------------------------------

/// O título inteiro do grupo.
fn whole(title: &str) -> String {
    title.to_string()
}

/// "Placa — assunto": a placa (os grupos sem travessão são do sistema).
fn before_dash(title: &str) -> String {
    title.split_once(" — ").map_or_else(|| "Sistema".to_string(), |(first, _)| first.to_string())
}

/// "Placa — assunto": o assunto, com a primeira letra maiúscula.
pub fn after_dash(title: &str) -> String {
    let rest = title.split_once(" — ").map_or(title, |(_, rest)| rest);
    let mut chars = rest.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// "Assunto — parte": o assunto.
fn subject(title: &str) -> String {
    title.split(" — ").next().unwrap_or(title).to_string()
}

/// O lugar de uma execução automática: o fim do caminho ("Run", "RunOnce",
/// "Startup"…), sem a parte do registro que todos repetem.
fn autorun_place(title: &str) -> String {
    let title = title.trim_end_matches('\\');
    if let Some((label, _)) = title.split_once(" — ") {
        return label.to_string();
    }
    title.rsplit('\\').next().unwrap_or(title).to_string()
}

fn not_microsoft(cell: Option<&String>) -> bool {
    !cell.is_some_and(|text| text.to_lowercase().contains("microsoft"))
}

fn protocol(row: &Row) -> String {
    let kind = row.cells.get(2).map_or("", String::as_str);
    if kind.starts_with("TCP") { "TCP" } else if kind.starts_with("UDP") { "UDP" } else { kind }.to_string()
}

/// O programa de uma conexão; uma faixa de portas não é de nenhum.
fn owner(row: &Row) -> String {
    row.cells.first().filter(|_| !row.cells[2].is_empty() && row.group != crate::connections::GROUP_RESERVED).cloned().unwrap_or_default()
}

fn ip_version(row: &Row) -> String {
    if row.cells.get(2).is_none_or(String::is_empty) {
        return String::new();
    }
    if row.cells.get(2).is_some_and(|kind| kind.ends_with("v6")) { "IPv6" } else { "IPv4" }.to_string()
}

/// Conexão com outra máquina: destino que não é a própria nem "qualquer um".
fn remote(row: &Row) -> bool {
    let to = row.cells.get(5).map_or("", String::as_str).trim_matches(|c| c == '[' || c == ']');
    !(to.is_empty() || to == "*" || to.starts_with("127.") || to == "0.0.0.0" || to == "::" || to == "::1" || to == "localhost")
}

/// O retrato de cada processo que a janela monta para os filtros: uma
/// "coluna" por dado (os liga/desliga valem "1" quando sim).
pub mod process {
    pub const KIND: usize = 0;
    pub const USER: usize = 1;
    pub const COMPANY: usize = 2;
    pub const BITS: usize = 3;
    pub const PRIORITY: usize = 4;
    pub const INTEGRITY: usize = 5;
    pub const CPU: usize = 6;
    pub const GPU: usize = 7;
    pub const NET: usize = 8;
    pub const WINDOW: usize = 9;
    pub const SIGNATURE: usize = 10;
    pub const SOUND: usize = 11;
    pub const DEVICES: usize = 12;
    pub const COUNT: usize = 13;
}

fn flag(row: &Row, cell: usize) -> bool {
    row.cells.get(cell).is_some_and(|value| value == "1")
}

const PROCESS_FACETS: &[Facet] = &[
    facet("Mostrar:", Source::Toggle("Com janela", |row| flag(row, process::WINDOW))),
    facet("Mostrar:", Source::Toggle("Usando a CPU", |row| flag(row, process::CPU))),
    facet("Mostrar:", Source::Toggle("Usando a GPU", |row| flag(row, process::GPU))),
    facet("Mostrar:", Source::Toggle("Usando a rede", |row| flag(row, process::NET))),
    facet("Mostrar:", Source::Toggle("Tocando som", |row| flag(row, process::SOUND))),
    facet("Mostrar:", Source::Toggle("Usando câmera, microfone ou localização", |row| flag(row, process::DEVICES))),
    facet("Tipo:", Source::Column(process::KIND)),
    facet("Usuário:", Source::Column(process::USER)),
    facet("Empresa:", Source::Column(process::COMPANY)),
    facet("Plataforma:", Source::Column(process::BITS)),
    facet("Prioridade:", Source::Column(process::PRIORITY)),
    facet("Integridade:", Source::Column(process::INTEGRITY)),
    facet("Assinatura:", Source::Column(process::SIGNATURE)),
];

const SERVICE_FACETS: &[Facet] = &[
    facet("Mostrar:", Source::Toggle("Sem os da Microsoft", |row| not_microsoft(row.cells.get(crate::services::CELL_COMPANY)))),
    facet("Mostrar:", Source::Toggle("Escutando na rede", |row| filled(row, crate::services::CELL_PORTS))),
    facet("Estado:", Source::Group(whole)),
    facet("Início:", Source::Column(1)),
    facet("Tipo:", Source::Column(3)),
    facet("Empresa:", Source::Column(crate::services::CELL_COMPANY)),
    facet("Conta:", Source::Column(crate::services::CELL_ACCOUNT)),
    facet("Assinatura:", Source::Column(33)),
    facet("Problemas:", Source::Toggle("Automáticos parados", crate::services::idle_automatic)),
    facet("", Source::Toggle("Parados com erro", crate::services::stopped_with_error)),
    facet("", Source::Toggle("Com falhas registradas", |row| filled(row, crate::services::CELL_FAULTS))),
    facet("", Source::Toggle("Arquivo ausente", |row| says(row, crate::services::CELL_NOTES, crate::services::MISSING))),
    facet("", Source::Toggle("Caminho sem aspas", |row| says(row, crate::services::CELL_NOTES, crate::services::UNQUOTED))),
    facet("", Source::Toggle("Marcados para exclusão", |row| says(row, crate::services::CELL_NOTES, crate::services::LEAVING))),
    facet("", Source::Toggle("Dependência com problema", |row| troubled(row, crate::services::CELL_NOTES))),
    facet("", Source::Toggle("Abertos a outras contas", |row| filled(row, crate::services::CELL_CHANGERS) || filled(row, crate::services::CELL_WRITERS))),
];

fn troubled(row: &Row, cell: usize) -> bool {
    row.cells.get(cell).is_some_and(|text| crate::services::needs_missing(text))
}

fn filled(row: &Row, cell: usize) -> bool {
    row.cells.get(cell).is_some_and(|text| !text.is_empty())
}

fn says(row: &Row, cell: usize, what: &str) -> bool {
    row.cells.get(cell).is_some_and(|text| text.contains(what))
}

/// Os drivers não têm a coluna do PID: a da empresa vem uma antes.
const DRIVER_FACETS: &[Facet] = &[
    facet("Mostrar:", Source::Toggle("Sem os da Microsoft", |row| not_microsoft(row.cells.get(crate::devices::CELL_COMPANY)))),
    facet("", Source::Include("Com os desconectados", crate::devices::absent)),
    facet("", Source::Include("Com as etiquetas pequenas", crate::devices::small_tag)),
    facet("Estado:", Source::Key(crate::devices::state)),
    facet("Início:", Source::Column(1)),
    facet("Tipo:", Source::Column(crate::devices::CELL_KIND)),
    facet("Modelo:", Source::Key(crate::devices::model)),
    facet("Barramento:", Source::Column(crate::devices::CELL_BUS)),
    facet("Empresa:", Source::Column(crate::devices::CELL_COMPANY)),
    facet("Assunto:", Source::Key(crate::devices::subject)),
    facet("Assinatura:", Source::Column(28)),
    facet("Problemas:", Source::Toggle("Arquivo ausente", |row| says(row, crate::devices::CELL_NOTES, crate::services::MISSING))),
    facet("", Source::Toggle("Com falhas registradas", |row| filled(row, crate::devices::CELL_FAULTS))),
    facet("", Source::Toggle("Recusados pela integridade da memória", |row| filled(row, crate::devices::CELL_REFUSED))),
    facet("", Source::Toggle("Falta reiniciar", |row| says(row, crate::devices::CELL_NOTES, crate::devices::RESTART))),
    facet("", Source::Toggle("Marcados para exclusão", |row| says(row, crate::devices::CELL_NOTES, crate::services::LEAVING))),
    facet("", Source::Toggle("Dependência com problema", |row| troubled(row, crate::devices::CELL_NOTES))),
    facet("", Source::Toggle("Abertos a outras contas", |row| filled(row, crate::devices::CELL_CHANGERS) || filled(row, crate::devices::CELL_WRITERS))),
    facet("Energia:", Source::Column(crate::devices::CELL_POWER)),
];

/// As facetas de uma seção (pelo número dela em `sections::SECTIONS`).
pub fn facets(section: usize) -> &'static [Facet] {
    use crate::sections::{COMPARISON, DISKS, GPU, HARDWARE, NETWORK, SENSORS, USAGE};
    match section {
        crate::sections::PROCESSES => PROCESS_FACETS,
        // Tarefas
        2 => const { &[
            facet("Estado:", Source::Column(1)),
            facet("Situação:", Source::Column(crate::windowlist::TASK_FACTS + crate::windowlist::SITUATION)),
            facet("Monitor:", Source::Column(crate::windowlist::TASK_FACTS + crate::windowlist::MONITOR)),
            facet("Área de trabalho virtual:", Source::Column(crate::windowlist::TASK_FACTS + crate::windowlist::DESKTOP)),
            facet("Empresa:", Source::Column(crate::windowlist::TASK_FACTS + crate::windowlist::COMPANY)),
            facet("Usuário:", Source::Column(crate::windowlist::TASK_FACTS + crate::windowlist::USER)),
            facet("Assinatura:", Source::Column(crate::windowlist::TASK_FACTS + crate::windowlist::VERDICT)),
        ] },
        // Módulos
        3 => const { &[facet("Mostrar:", Source::Toggle("Sem os da Microsoft", |row| not_microsoft(row.cells.get(2)))), facet("Empresa:", Source::Column(2)), facet("Assinatura:", Source::Column(13)), facet("Código .NET:", Source::Column(15))] },
        // Serviços e drivers
        4 => SERVICE_FACETS,
        5 => DRIVER_FACETS,
        // Conexões
        6 => const { &[
            facet("Mostrar:", Source::Toggle("Só com outra máquina", remote)),
            facet("Assunto:", Source::Group(whole)),
            facet("Protocolo:", Source::Key(protocol)),
            facet("Versão:", Source::Key(ip_version)),
            facet("Sentido:", Source::Column(crate::connections::CELL_WAY)),
            facet("Alcance:", Source::Column(crate::connections::CELL_REACH)),
            facet("Estado:", Source::Column(7)),
            facet("Firewall:", Source::Column(crate::connections::CELL_FIREWALL)),
            facet("Serviço:", Source::Column(crate::connections::CELL_SERVICE)),
            facet("Usuário:", Source::Column(crate::connections::CELL_USER)),
            facet("Empresa:", Source::Column(crate::connections::CELL_COMPANY)),
            facet("Dono do endereço:", Source::Column(crate::connections::CELL_OWNER)),
            facet("País:", Source::Column(crate::connections::CELL_COUNTRY)),
            facet("Assinatura:", Source::Column(crate::connections::CELL_VERDICT)),
            facet("Processo:", Source::Key(owner)),
        ] },
        // Janelas
        7 => const { &[
            facet("Mostrar:", Source::Toggle("Só com título", |row| row.cells.get(2).is_some_and(|title| !title.is_empty()))),
            facet("", Source::Include("Com as ocultas", crate::windowlist::hidden)),
            facet("", Source::Toggle("Sempre no topo", crate::windowlist::topmost)),
            facet("", Source::Toggle("Protegidas de captura", crate::windowlist::protected)),
            facet("", Source::Toggle("Não respondendo", crate::windowlist::hung)),
            facet("Situação:", Source::Column(crate::windowlist::WINDOW_FACTS + crate::windowlist::SITUATION)),
            facet("Monitor:", Source::Column(crate::windowlist::WINDOW_FACTS + crate::windowlist::MONITOR)),
            facet("Área de trabalho virtual:", Source::Column(crate::windowlist::WINDOW_FACTS + crate::windowlist::DESKTOP)),
            facet("Empresa:", Source::Column(crate::windowlist::WINDOW_FACTS + crate::windowlist::COMPANY)),
            facet("Usuário:", Source::Column(crate::windowlist::WINDOW_FACTS + crate::windowlist::USER)),
            facet("Assinatura:", Source::Column(crate::windowlist::WINDOW_FACTS + crate::windowlist::VERDICT)),
            facet("Processo:", Source::Column(0)),
        ] },
        // Execuções automáticas
        8 => const { &[
            facet("Mostrar:", Source::Toggle("Sem os da Microsoft", |row| not_microsoft(row.cells.get(crate::autoruns::CELL_COMPANY)))),
            facet("", Source::Toggle("Só com o arquivo faltando", crate::autoruns::lost)),
            facet("", Source::Toggle("Só as que falharam", crate::autoruns::failed)),
            facet("", Source::Toggle("Em execução agora", crate::autoruns::is_running)),
            facet("", Source::Toggle("Só com observações", crate::autoruns::noted)),
            facet("", Source::Toggle("Só as novas desta semana", crate::autoruns::recent)),
            facet("", Source::Toggle("Só as que atrasaram a partida", crate::autoruns::delayed)),
            facet("", Source::Toggle("Abertas a outras contas ou vindas da Internet", crate::autoruns::exposed)),
            facet("Ativo:", Source::Column(crate::autoruns::CELL_ACTIVE)),
            facet("Estado:", Source::Column(crate::autoruns::CELL_STATE)),
            facet("Onde:", Source::Group(autorun_place)),
            facet("Conta:", Source::Column(crate::autoruns::CELL_ACCOUNT)),
            facet("Empresa:", Source::Column(crate::autoruns::CELL_COMPANY)),
            facet("Assinatura:", Source::Column(20)),
            facet("Impacto na partida:", Source::Column(crate::autoruns::CELL_IMPACT)),
        ] },
        // Desinstaladores
        9 => const { &[
            facet("Mostrar:", Source::Toggle("Sem os da Microsoft", |row| not_microsoft(row.cells.get(1)))),
            facet("", Source::Toggle("Dos últimos 30 dias", crate::programs::recent)),
            facet("", Source::Toggle("Sem uso há mais de 90 dias", crate::programs::unused)),
            facet("", Source::Toggle("Sem como desinstalar", crate::programs::stuck)),
            facet("", Source::Toggle("Dados a cada conta nova", crate::programs::provisioned)),
            facet("", Source::Include("Com os ocultos pelo Windows", crate::programs::internal)),
            facet("Tipo:", Source::Column(crate::programs::CELL_KIND)),
            facet("Para quem:", Source::Column(crate::programs::CELL_OWNER)),
            facet("Bits:", Source::Column(crate::programs::CELL_BITS)),
            facet("Empresa:", Source::Column(1)),
            facet("Assinatura:", Source::Column(18)),
        ] },
        // Usuários
        10 => const { &[facet("Estado:", Source::Column(crate::accounts::CELL_STATE)), facet("Assunto:", Source::Group(subject))] },
        // Histórico
        12 => const { &[facet("Tipo:", Source::Column(1))] },
        // Informações adicionais e Segurança
        13 | 15 => const { &[facet("Mostrar:", Source::Toggle("Só o que pede atenção", crate::facts::alerts)), facet("Assunto:", Source::Group(subject))] },
        // Arquivos abertos
        14 => const { &[
            facet("Mostrar:", Source::Include("Com os outros objetos", |row| crate::openfiles::object_kind(row).is_some())),
            facet("", Source::Toggle("Só os presos", crate::openfiles::held)),
            facet("", Source::Toggle("Só em mais de um programa", crate::openfiles::shared)),
            facet("", Source::Toggle("Só os apagados", crate::openfiles::deleted)),
            facet("", Source::Toggle("Sem os da Microsoft", |row| not_microsoft(row.cells.get(crate::openfiles::COMPANY)))),
            facet("Tipo:", Source::Column(2)),
            facet("Bloqueio:", Source::Column(crate::openfiles::LOCK)),
            facet("Unidade:", Source::Column(crate::openfiles::DRIVE)),
            facet("Processo:", Source::Column(0)),
            facet("Empresa:", Source::Column(crate::openfiles::COMPANY)),
            facet("Usuário:", Source::Column(crate::openfiles::USER)),
        ] },
        COMPARISON => const { &[facet("Mudança:", Source::Column(0)), facet("Tipo:", Source::Column(1))] },
        GPU => const { &[facet("Placa:", Source::Group(before_dash)), facet("Assunto:", Source::Group(after_dash))] },
        DISKS => const { &[facet("Disco:", Source::Group(crate::disks::disk_of)), facet("Assunto:", Source::Group(crate::disks::subject_of))] },
        USAGE => const { &[
            facet("Período:", Source::Group(crate::usage::period_of)),
            facet("Mostrar:", Source::Toggle("Abertos agora", |row| filled(row, crate::usage::CELL_PID))),
            facet("", Source::Toggle("Sem os da Microsoft", |row| not_microsoft(row.cells.get(crate::usage::CELL_COMPANY)))),
            facet("", Source::Toggle("Usados por alguém", |row| filled(row, crate::usage::CELL_FRONT))),
            facet("", Source::Toggle("Usaram a placa de vídeo", |row| filled(row, crate::usage::CELL_GPU))),
            facet("", Source::Toggle("Só com observações", |row| filled(row, crate::usage::CELL_NOTES))),
            facet("Pesa mais em:", Source::Column(crate::usage::CELL_WEIGHS)),
            facet("Empresa:", Source::Column(crate::usage::CELL_COMPANY)),
        ] },
        HARDWARE => const { &[facet("Parte:", Source::Group(crate::hardware::part_of)), facet("Assunto:", Source::Group(crate::hardware::subject_of))] },
        // A placa se escolhe nos seletores dos gráficos (`perf::NetView`).
        NETWORK => const { &[facet("Assunto:", Source::Group(crate::network::subject_of))] },
        SENSORS => const { &[
            facet("Mostrar:", Source::Toggle("Só o que oscila", crate::sensors::measuring)),
            facet("", Source::Toggle("Com aviso", crate::sensors::guarded)),
            facet("", Source::Toggle("Fora do limite", crate::sensors::past_limit)),
            facet("", Source::Toggle("No popup", crate::sensors::in_popup)),
            facet("Tipo:", Source::Column(crate::sensors::CELL_KIND)),
            facet("Dispositivo:", Source::Group(whole)),
        ] },
        _ => &[],
    }
}

// --- O que a faixa mostra ------------------------------------------------------------

#[derive(Clone, PartialEq, Debug)]
pub struct Chip {
    pub label: String,
    /// O valor que a escolha guarda ("" = todos).
    pub value: String,
    /// Linhas que ficariam com este botão, mantidas as outras escolhas.
    pub count: usize,
    pub selected: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct View {
    /// O índice da faceta em `facets(seção)`.
    pub facet: usize,
    pub title: String,
    pub chips: Vec<Chip>,
    pub toggle: bool,
    /// Os botões mostram a contagem.
    pub counted: bool,
    /// É filtro (e não um jeito de exibir): a escolha aparece na faixa
    /// recolhida e "Limpar" a desfaz.
    pub filter: bool,
}

/// O valor de uma linha numa faceta. Num liga/desliga, "1" quando ela fica.
fn key(def: &Facet, groups: &[String], row: &Row) -> String {
    let text = match &def.source {
        Source::Group(_) => groups.get(row.group).cloned().unwrap_or_default(),
        Source::Column(column) => row.cells.get(*column).cloned().unwrap_or_default(),
        Source::Key(f) => f(row),
        Source::Toggle(_, f) | Source::Include(_, f) => return if f(row) { "1".to_string() } else { String::new() },
    };
    if text.trim().is_empty() { EMPTY.to_string() } else { text }
}

/// Aplica as escolhas: devolve os botões de cada faceta e quais linhas ficam.
pub fn compute(defs: &[Facet], chosen: &[String], data: &Data) -> (Vec<View>, Vec<bool>) {
    let rows = data.rows.len();
    let keys: Vec<Vec<String>> = defs
        .iter()
        .map(|def| {
            let groups: Vec<String> = match def.source {
                Source::Group(name) => data.groups.iter().map(|g| name(g)).collect(),
                _ => Vec::new(),
            };
            data.rows.iter().map(|row| key(def, &groups, row)).collect()
        })
        .collect();
    let choice = |f: usize| chosen.get(f).map_or("", String::as_str);
    let passes = |f: usize, i: usize| match defs[f].source {
        Source::Include(..) => choice(f) == "1" || keys[f][i].is_empty(),
        _ => choice(f).is_empty() || keys[f][i] == choice(f),
    };
    let keep: Vec<bool> = (0..rows).map(|i| (0..defs.len()).all(|f| passes(f, i))).collect();

    let mut views = Vec::new();
    // Sem dados (seção ainda carregando), sem botões.
    if rows == 0 && chosen.iter().all(String::is_empty) {
        return (views, keep);
    }
    for (f, def) in defs.iter().enumerate() {
        // As linhas que passam pelas outras facetas: a contagem de cada botão.
        let others: Vec<usize> = (0..rows).filter(|&i| (0..defs.len()).all(|g| g == f || passes(g, i))).collect();
        let selected = choice(f);
        if let Source::Toggle(label, _) | Source::Include(label, _) = def.source {
            // Fica sempre, mesmo sem linhas agora: não some e volta a cada leitura.
            let count = others.iter().filter(|&&i| keys[f][i] == "1").count();
            let chip = Chip { label: label.to_string(), value: "1".to_string(), count, selected: selected == "1" };
            // Trazer o que estava de fora é um jeito de exibir, não um filtro.
            let filter = matches!(def.source, Source::Toggle(..));
            views.push(View { facet: f, title: def.title.to_string(), chips: vec![chip], toggle: true, counted: true, filter });
            continue;
        }
        // Os valores na ordem em que aparecem, com o total de cada um.
        let mut totals: Vec<(String, usize)> = Vec::new();
        let mut index: HashMap<&str, usize> = HashMap::new();
        for value in &keys[f] {
            match index.get(value.as_str()) {
                Some(&at) => totals[at].1 += 1,
                None => {
                    index.insert(value, totals.len());
                    totals.push((value.clone(), 1));
                }
            }
        }
        // Grupos ficam na ordem da seção; colunas, em ordem alfabética. Com
        // valores demais, ficam os mais comuns.
        let grouped = matches!(def.source, Source::Group(_));
        let limit = if grouped { MAX_GROUPS } else { MAX_CHIPS };
        if totals.len() > limit {
            let mut by_count: Vec<usize> = (0..totals.len()).collect();
            by_count.sort_by(|&a, &b| totals[b].1.cmp(&totals[a].1).then(a.cmp(&b)));
            let mut kept: Vec<usize> = by_count.into_iter().take(limit).collect();
            kept.sort_unstable();
            totals = kept.into_iter().map(|i| totals[i].clone()).collect();
        }
        if !grouped {
            totals.sort_by_cached_key(|(value, _)| (value == EMPTY, crate::lang::tr(value).to_lowercase()));
        }
        // A escolha que sumiu dos dados continua ali, para poder ser desfeita.
        if !selected.is_empty() && !totals.iter().any(|(value, _)| value == selected) {
            totals.push((selected.to_string(), 0));
        }
        if totals.len() < 2 && selected.is_empty() {
            continue;
        }
        let count_of = |value: &str| others.iter().filter(|&&i| keys[f][i] == value).count();
        let mut chips = vec![Chip { label: "Todos".to_string(), value: String::new(), count: others.len(), selected: selected.is_empty() }];
        for (value, _) in totals {
            chips.push(Chip { label: value.clone(), count: count_of(&value), selected: value == selected, value });
        }
        views.push(View { facet: f, title: def.title.to_string(), chips, toggle: false, counted: true, filter: true });
    }
    (views, keep)
}

/// O novo valor de uma faceta depois do clique num botão.
pub fn clicked(view: &View, chip: usize) -> Option<String> {
    let chip = view.chips.get(chip)?;
    Some(if chip.selected && (view.toggle || !chip.value.is_empty()) { String::new() } else { chip.value.clone() })
}

// --- O que fica gravado --------------------------------------------------------------

fn store_key(section: usize, facet: usize) -> String {
    // O número gravado de cada faceta não muda quando uma nova entra antes dela.
    let facet = match (section, facet) {
        (4, _) => [3, 13, 0, 1, 2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15][facet],
        (5, _) => [3, 7, 14, 0, 1, 2, 15, 16, 4, 5, 6, 8, 17, 18, 9, 10, 12, 13, 11][facet],
        (6, _) => [0, 11, 1, 2, 3, 12, 4, 5, 6, 7, 8, 13, 14, 9, 10][facet],
        (7, _) => [0, 2, 3, 4, 6, 5, 7, 8, 9, 10, 11, 1][facet],
        (8, _) => [0, 4, 5, 9, 11, 12, 13, 14, 1, 6, 2, 7, 3, 8, 10][facet],
        (9, _) => [0, 3, 8, 9, 10, 2, 4, 5, 6, 1, 7][facet],
        (14, _) => [2, 4, 5, 3, 6, 0, 7, 8, 1, 9, 10][facet],
        (crate::sections::PROCESSES, _) => [0, 1, 2, 3, 11, 12, 4, 5, 6, 7, 8, 9, 10][facet],
        _ => facet,
    };
    format!("filters.{section}.{facet}")
}

/// As escolhas gravadas de todas as seções.
pub fn load(store: &Store) -> HashMap<usize, Vec<String>> {
    let mut out = HashMap::new();
    for section in 0..crate::sections::SECTIONS.len() {
        let chosen: Vec<String> = (0..facets(section).len()).map(|f| store.get(&store_key(section, f)).unwrap_or("").to_string()).collect();
        if chosen.iter().any(|value| !value.is_empty()) {
            out.insert(section, chosen);
        }
    }
    out
}

pub fn save(store: &mut Store, section: usize, chosen: &[String]) {
    for (f, value) in chosen.iter().enumerate() {
        store.set(&store_key(section, f), value);
    }
    store.save();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(group: usize, cells: &[&str]) -> Row {
        Row { key: cells.join("|"), cells: cells.iter().map(|c| c.to_string()).collect(), icon: String::new(), group }
    }

    /// Escolhas que se combinam, contagens das outras facetas e o vazio.
    #[test]
    fn facetas_combinadas() {
        let data = Data {
            groups: vec!["Iniciados".into(), "Parados".into()],
            rows: vec![
                row(0, &["A", "Automático", "x", "Próprio"]),
                row(0, &["B", "Manual", "x", "Compartilhado"]),
                row(1, &["C", "Manual", "x", ""]),
                row(1, &["D", "Desativado", "x", "Próprio"]),
            ],
            ..Default::default()
        };
        let defs = &[facet("Estado:", Source::Group(whole)), facet("Início:", Source::Column(1)), facet("Tipo:", Source::Column(3))];
        let (views, keep) = compute(defs, &[], &data);
        assert_eq!(keep, vec![true; 4]);
        assert_eq!(views.len(), 3);
        assert_eq!(views[0].chips.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Todos", "Iniciados", "Parados"]);
        assert_eq!(views[1].chips.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Todos", "Automático", "Desativado", "Manual"]);
        assert_eq!(views[2].chips.last().unwrap().label, EMPTY);

        let chosen = vec!["Parados".to_string(), "Manual".to_string(), String::new()];
        let (views, keep) = compute(defs, &chosen, &data);
        assert_eq!(keep, vec![false, false, true, false]);
        // "Início" conta só os parados; "Estado" conta só os manuais.
        let count = |view: &View, label: &str| view.chips.iter().find(|c| c.label == label).unwrap().count;
        assert_eq!(count(&views[1], "Manual"), 1);
        assert_eq!(count(&views[1], "Todos"), 2);
        assert_eq!(count(&views[0], "Iniciados"), 1);
        // Clicar no escolhido desfaz; clicar em "Todos" também.
        assert_eq!(clicked(&views[1], 3).as_deref(), Some(""));
        assert_eq!(clicked(&views[1], 0).as_deref(), Some(""));
        assert_eq!(clicked(&views[1], 1).as_deref(), Some("Automático"));
    }

    /// A escolha que não existe mais nos dados continua como botão.
    #[test]
    fn escolha_que_sumiu() {
        let data = Data { groups: Vec::new(), rows: vec![row(0, &["a", "Sim"]), row(0, &["b", "Sim"])], ..Default::default() };
        let defs = &[facet("Ativo:", Source::Column(1))];
        let (views, keep) = compute(defs, &["Não".to_string()], &data);
        assert_eq!(keep, vec![false, false]);
        assert!(views[0].chips.iter().any(|c| c.label == "Não" && c.selected && c.count == 0));
        // Um valor só e nada escolhido: a faceta não aparece.
        assert!(compute(defs, &[], &data).0.is_empty());
    }

    /// Liga/desliga fica na faixa mesmo sem linhas que o atendam agora, e
    /// facetas seguidas valem juntas (as duas precisam dizer sim).
    #[test]
    fn liga_desliga() {
        let mut cells = vec![String::new(); process::COUNT];
        cells[process::KIND] = "Programa".into();
        let idle = Row { cells: cells.clone(), ..Default::default() };
        cells[process::CPU] = "1".into();
        let busy = Row { cells: cells.clone(), ..Default::default() };
        cells[process::WINDOW] = "1".into();
        let both = Row { cells, ..Default::default() };
        let data = Data { groups: Vec::new(), rows: vec![idle, busy, both], ..Default::default() };
        let (views, keep) = compute(PROCESS_FACETS, &[], &data);
        assert_eq!(keep, vec![true; 3]);
        let gpu = views.iter().find(|v| v.chips[0].label == "Usando a GPU").unwrap();
        assert_eq!(gpu.chips[0].count, 0);
        let chosen = vec!["1".to_string(), "1".to_string()];
        let (_, keep) = compute(PROCESS_FACETS, &chosen, &data);
        assert_eq!(keep, vec![false, false, true]);
        // Sem dados e sem escolha: nada na faixa.
        assert!(compute(PROCESS_FACETS, &[], &Data::default()).0.is_empty());
    }

    /// O que só aparece a pedido fica de fora até alguém pedir, e o botão diz quanto é.
    #[test]
    fn so_a_pedido() {
        let data = Data { rows: vec![row(0, &["a", "Oculta"]), row(0, &["b", ""])], ..Default::default() };
        let defs = &[facet("Mostrar:", Source::Include("Com as ocultas", |row| row.cells[1] == "Oculta"))];
        let (views, keep) = compute(defs, &[], &data);
        assert_eq!((keep, views[0].chips[0].count, views[0].filter), (vec![false, true], 1, false));
        assert_eq!(compute(defs, &["1".to_string()], &data).1, vec![true, true]);
    }

    #[test]
    fn nomes_dos_grupos() {
        assert_eq!(before_dash("NVIDIA RTX — agora"), "NVIDIA RTX");
        assert_eq!(after_dash("NVIDIA RTX — processos que mais a usam"), "Processos que mais a usam");
        assert_eq!(before_dash("Vulkan"), "Sistema");
        assert_eq!(after_dash("Vulkan"), "Vulkan");
        assert_eq!(autorun_place(r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run"), "Run");
        assert_eq!(autorun_place(r"C:\Users\x\Startup\"), "Startup");
        assert_eq!(autorun_place(r"Extensões do shell — HKLM\Software\Approved"), "Extensões do shell");
    }

    /// O filtro "Onde" mostra só o começo do título: ele também precisa de tradução.
    #[test]
    fn o_comeco_de_cada_lugar_tem_traducao() {
        let known: std::collections::HashSet<&str> = include_str!("../idiomas/en.po").lines().filter_map(|line| line.strip_prefix("msgid \"")?.strip_suffix('"')).collect();
        // Nomes próprios: iguais em todo idioma.
        let names = ["AMSI", "Active Setup", "AppCertDlls", "AppInit_DLLs", "Explorer", "Internet Explorer", "LSA", "Netsh", "Office", "PowerShell"];
        let sources = [include_str!("autoruns.rs"), include_str!("autoruns/points.rs"), include_str!("autoruns/early.rs"), include_str!("autoruns/seldom.rs"), include_str!("autoruns/cached.rs"), include_str!("autoruns/browsers.rs")];
        let titles = sources.iter().flat_map(|source| source.lines()).flat_map(|line| line.split('"').skip(1).step_by(2)).filter(|text| text.contains(" — ") && known.contains(text));
        let missing: Vec<String> = titles.map(autorun_place).filter(|place| !known.contains(place.as_str()) && !names.contains(&place.as_str())).collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    /// Uma escolha gravada antes de entrarem facetas novas segue valendo.
    #[test]
    fn numeros_gravados() {
        let keys: Vec<String> = (0..SERVICE_FACETS.len()).map(|facet| store_key(4, facet)).collect();
        assert_eq!(keys[..6], ["filters.4.3", "filters.4.13", "filters.4.0", "filters.4.1", "filters.4.2", "filters.4.4"]);
        // Nenhum número serve a duas facetas.
        assert!((0..keys.len()).all(|i| !keys[i + 1..].contains(&keys[i])));
        assert_eq!((store_key(6, 3), store_key(15, 2)), ("filters.6.2".to_string(), "filters.15.2".to_string()));
        // "Onde" e "Empresa" continuam com o número de antes das novas.
        assert_eq!((store_key(8, 10), store_key(8, 12), store_key(9, 9)), ("filters.8.2".to_string(), "filters.8.3".to_string(), "filters.9.1".to_string()));
        for section in [crate::sections::PROCESSES, 5, 6, 7, 8, 9, 14] {
            let mut keys: Vec<String> = (0..facets(section).len()).map(|facet| store_key(section, facet)).collect();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), facets(section).len());
        }
    }

    /// Toda seção com facetas aponta para colunas que ela tem.
    #[test]
    fn colunas_existem() {
        for (section, def) in crate::sections::SECTIONS.iter().enumerate() {
            // A lista de processos usa o retrato de `process`, não colunas da seção.
            if section == crate::sections::PROCESSES {
                assert!(facets(section).iter().all(|f| !matches!(f.source, Source::Column(c) if c >= process::COUNT)));
                continue;
            }
            for facet in facets(section) {
                if let Source::Column(column) = facet.source {
                    assert!(column < def.columns.len(), "{}: coluna {column}", def.title);
                }
            }
        }
    }
}
