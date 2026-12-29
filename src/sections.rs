//! As seções da janela principal além de Processos e Performance: cada uma é
//! uma tabela (colunas fixas + linhas de texto) produzida por uma função.
//!
//! As rápidas ("ao vivo") rodam na thread da interface a cada poucos tiques e
//! podem consultar o coletor; as lentas rodam numa thread à parte, uma vez ao
//! abrir a seção e de novo com F5.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WOW64_32KEY, REG_SAM_FLAGS, RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW,
    RegQueryInfoKeyW,
};
use windows::Win32::System::Threading::{CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW};
use windows::Win32::System::RemoteDesktop::{WTSDisconnectSession, WTSLogoffSession};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP,
    SERVICE_STATUS, StartServiceW,
};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, PWSTR, w};

use crate::metrics::Metrics;
use crate::process;
use crate::ui::wide;

pub struct Column {
    pub title: &'static str,
    /// Largura inicial, em DIPs.
    pub width: i32,
    pub right: bool,
}

/// Colunas com o que veio do Windows ou dos programas (nomes, caminhos): não
/// se traduzem, mesmo que o texto coincida com um nosso.
const RAW: [&str; 84] = [
    // Dos serviços, dos drivers, das janelas e das contas.
    "Arquivo do pacote", "DLL do serviço", "Dele dependem", "Depende de", "Descrição do arquivo", "Programas dentro dela", "Controle com o teclado", "Idioma do teclado", "Módulo da janela", "Área de trabalho à parte", "Tecla de atalho", "Grupo de carga", "Grupo de hospedagem", "Identificador do aplicativo", "Janela dona", "Monitor",
    "Pasta do cliente", "Quem mais pode mudar", "Quem mais pode iniciar ou parar", "Quem mais pode trocar o arquivo", "Instalado por", "SID do serviço", "Conta", "Nome completo", "Pasta do perfil", "Privilégios", "Identificador do dispositivo", "Identificador de segurança", "Versão",
    "Nome dito pelo aparelho", "Ligado a", "Fornecedor do driver", "Dispositivos que o usam", "Drivers que instala", "Nome original do pacote", "Onde está", "Do mesmo aparelho", "Dispositivos ligados a ele",
    "Precisa dos dispositivos", "Filtros do dispositivo", "Pilha de drivers", "Identificadores de hardware", "Identificadores compatíveis", "Seção do pacote", "Nome no firmware", "Caminho físico", "Nome no núcleo",
    // Das execuções automáticas e dos desinstaladores.
    "Pasta", "Site", "Código", "Pacote guardado",
    // Das conexões.
    "Nome do destino", "Placa de rede", "Serviço da porta", "Serviço ou módulo",
    "Caminho", "De", "Descrição", "Domínio", "Linha de comando", "Nome curto", "Nome da empresa", "Nome da imagem", "Nome da janela", "Nome de classe",
    "Nome do cliente", "Nome do driver", "Nome do produto", "Nome do serviço", "Para", "Sessão", "Signatário", "Tarefa", "Usuário",
    // Dos arquivos abertos.
    "Descrição do programa", "Arquivo do programa", "Serviços do processo", "Também aberto por", "Nome do arquivo", "Extensão", "Unidade",
    // Dos módulos e dos pipes.
    "Direitos autorais", "Na outra ponta", "Nome original do arquivo",
];

/// O que vem antes de um texto nosso numa coluna de nomes que não se traduzem.
const OWN: char = '\u{2060}';

/// Um texto nosso para uma coluna de nomes ("Usuário", "Nome do driver").
pub fn own(text: &str) -> String {
    format!("{OWN}{text}")
}

/// O texto de uma célula, sem a marca de que é nosso.
pub fn plain(cell: &str) -> &str {
    cell.strip_prefix(OWN).unwrap_or(cell)
}

impl Column {
    /// Uma célula desta coluna como aparece na tela, no idioma escolhido.
    pub fn show<'a>(&self, cell: &'a str) -> std::borrow::Cow<'a, str> {
        if let Some(ours) = cell.strip_prefix(OWN) {
            return crate::lang::tr(ours);
        }
        if RAW.contains(&self.title) && !cell.starts_with('‹') { cell.into() } else { crate::lang::tr(cell) }
    }
}

const fn column(title: &'static str, width: i32, right: bool) -> Column {
    Column { title, width, right }
}

#[derive(Clone, PartialEq, Default)]
pub struct Row {
    /// Identifica a linha entre uma leitura e outra (para manter a seleção).
    pub key: String,
    pub cells: Vec<String>,
    /// Arquivo de onde tirar o ícone; vazio = sem ícone.
    pub icon: String,
    /// Índice em `Data::groups`.
    pub group: usize,
}

/// O conteúdo de uma seção. Com `groups`, as linhas aparecem sob o título do
/// seu grupo (como "Iniciados" / "Parados" nos serviços).
#[derive(Clone, PartialEq, Default)]
pub struct Data {
    pub groups: Vec<String>,
    /// Na árvore, o caminho de cada grupo (na ordem de `groups`): a categoria, o
    /// dispositivo, o assunto. Vazio ou ausente = só o título dele.
    pub paths: Vec<Vec<String>>,
    pub rows: Vec<Row>,
    /// Ainda não há o que mostrar: a leitura corre noutra thread.
    pub pending: bool,
    /// O que falta na lista e por quê; aparece na barra de estado.
    pub note: String,
}

impl Data {
    /// Mais um grupo, com o caminho dele na árvore. Devolve o índice.
    pub fn group(&mut self, title: impl Into<String>, path: &[&str]) -> usize {
        self.paths.resize(self.groups.len(), Vec::new());
        self.groups.push(title.into());
        self.paths.push(path.iter().map(|step| step.to_string()).collect());
        self.groups.len() - 1
    }

    /// O caminho de um grupo na árvore.
    pub fn path(&self, group: usize) -> Vec<&str> {
        match self.paths.get(group) {
            Some(path) if !path.is_empty() => path.iter().map(String::as_str).collect(),
            _ => self.groups.get(group).map(String::as_str).into_iter().collect(),
        }
    }
}

/// Um nível da árvore acima de uma linha.
#[derive(Clone)]
pub struct Step {
    pub name: String,
    /// O lugar entre os irmãos; `LOOSE` = pela ordem alfabética.
    pub place: usize,
    pub keep: Keep,
    /// É o nome de um dispositivo: ver `device_level`.
    pub device: bool,
}

/// Quando um nível aparece: o que não separa nada só gasta uma linha e um recuo.
#[derive(Clone, Copy, PartialEq)]
pub enum Keep {
    Always,
    /// Juntando mais de uma linha, e havendo outros no mesmo lugar (os tipos de
    /// medida de um dispositivo).
    Several,
    /// Juntando mais de uma linha, mas não todas (os programas, as empresas). O
    /// nome vem do Windows ou de um programa: não se traduz.
    Many,
}

/// Sem lugar marcado entre os irmãos.
pub const LOOSE: usize = usize::MAX;

impl Step {
    pub fn fixed(place: usize, name: &str) -> Step {
        Step { name: name.to_string(), place, keep: Keep::Always, device: false }
    }

    pub fn several(place: usize, name: impl Into<String>) -> Step {
        Step { name: name.into(), place, keep: Keep::Several, device: false }
    }

    pub fn many(name: impl Into<String>) -> Step {
        Step { name: name.into(), place: LOOSE, keep: Keep::Many, device: false }
    }
}

pub enum Kind {
    Processes,
    Performance,
    /// Gráficos de rede, no painel da Performance, com a ficha das placas embaixo;
    /// lida como as ao vivo.
    Network,
    /// Lida na thread da interface, a cada tantos tiques.
    Live(fn(&Metrics) -> Data, u32),
    /// Lida numa thread à parte; recebe os PIDs dos processos vivos.
    Slow(fn(Vec<u32>) -> Data),
}

pub struct Section {
    pub title: &'static str,
    pub columns: &'static [Column],
    pub kind: Kind,
}

pub const PROCESSES: usize = 0;

/// As seções, pelo número gravado nas preferências.
pub const SECTIONS: [Section; 24] = [
    Section { title: "Processos", columns: &[], kind: Kind::Processes },
    Section { title: "Performance", columns: &[], kind: Kind::Performance },
    Section {
        title: "Tarefas",
        columns: &[
            column("Tarefa", 340, false),
            column("Estado", 110, false),
            column("CPU", 50, true),
            column("Memória (K)", 90, true),
            column("Nome da imagem", 180, false),
            column("PID", 60, true),
            column("Nome de classe", 200, false),
            column("Vinculação", 90, false),
            column("Situação", 150, false),
            column("Tamanho", 90, false),
            column("Posição", 80, false),
            column("Monitor", 60, true),
            column("Sempre no topo", 100, false),
            column("Nas capturas de tela", 130, false),
            column("Opacidade", 70, true),
            column("Thread", 70, true),
            column("Janela dona", 180, false),
            column("Janelas filhas", 90, true),
            column("Identificador do aplicativo", 240, false),
            column("Estilo", 180, false),
            column("Detalhes", 360, false),
            column("Área de trabalho virtual", 150, false),
            column("Escala da janela", 100, true),
            column("O que o estilo diz", 360, false),
            column("Programas dentro dela", 200, false),
            column("Ordem na tela", 80, true),
            column("Área interna", 100, false),
            column("Tamanho à vista", 100, false),
            column("Tempo de resposta", 110, true),
            column("Em uso pela última vez", 130, false),
            column("Tempo em uso", 90, true),
            column("Vezes em uso", 80, true),
            column("Controle com o teclado", 150, false),
            column("Idioma do teclado", 150, false),
            column("Escala da tela", 130, false),
            column("Camada", 160, false),
            column("Módulo da janela", 260, false),
            column("Área de trabalho à parte", 140, false),
            column("Tecla de atalho", 120, false),
            column("Nome da empresa", 160, false),
            column("Descrição do arquivo", 200, false),
            column("Usuário", 150, false),
            column("Nível de integridade", 110, false),
            column("Linha de comando", 300, false),
            column("Caminho", 300, false),
            column("Assinatura", 110, false),
            column("Signatário", 170, false),
        ],
        kind: Kind::Live(crate::windowlist::tasks, 1),
    },
    Section {
        title: "Módulos",
        columns: &[
            column("Nome da imagem", 200, false),
            column("Nome do produto", 220, false),
            column("Nome da empresa", 180, false),
            column("PIDs", 150, false),
            column("Caminho", 420, false),
            column("Versão", 120, false),
            column("Descrição", 220, false),
            column("Processos", 80, true),
            column("Arquitetura", 90, false),
            column("Tamanho do arquivo (K)", 130, true),
            column("Arquivo modificado em", 140, false),
            column("Compilado em", 140, false),
            column("Proteções do arquivo", 200, false),
            column("Assinatura", 110, false),
            column("Signatário", 190, false),
            column("Código .NET", 90, false),
            column("Nome original do arquivo", 170, false),
            column("Direitos autorais", 240, false),
            column("Baixado de", 240, false),
            column("Versão mínima do Windows", 170, false),
        ],
        kind: Kind::Slow(modules),
    },
    Section {
        title: "Serviços",
        columns: &[
            column("Nome do serviço", 300, false),
            column("Tipo de início", 150, false),
            column("Nome curto", 170, false),
            column("Tipo de serviço", 170, false),
            column("PID", 60, true),
            column("Linha de comando", 420, false),
            column("Nome do produto", 190, false),
            column("Nome da empresa", 170, false),
            column("Descrição", 220, false),
            column("Estado", 110, false),
            column("Conta", 150, false),
            column("DLL do serviço", 300, false),
            column("Grupo de hospedagem", 150, false),
            column("Depende de", 200, false),
            column("Dele dependem", 200, false),
            column("Se falhar", 260, false),
            column("Último código de saída", 260, false),
            column("Gatilhos", 280, false),
            column("Aceita", 220, false),
            column("Proteção", 110, false),
            column("Quem mais pode mudar", 170, false),
            column("Privilégios", 260, false),
            column("Identidade", 160, false),
            column("Espera ao desligar", 110, true),
            column("Controle de erro", 100, false),
            column("Grupo de carga", 150, false),
            column("Instalado em", 140, false),
            column("Alterado em", 140, false),
            column("Falhas registradas", 260, false),
            column("Versão", 120, false),
            column("Data do arquivo", 140, false),
            column("Descrição do arquivo", 220, false),
            column("Detalhes", 300, false),
            column("Assinatura", 110, false),
            column("Signatário", 190, false),
            column("CPU", 50, true),
            column("Memória (K)", 90, true),
            column("Processo iniciado em", 140, false),
            column("Processo aberto há", 110, true),
            column("Início trocado em", 260, false),
            column("No modo de segurança", 120, false),
            column("Arquitetura", 90, false),
            column("No disco (K)", 90, true),
            column("Tempo CPU", 90, true),
            column("Threads", 64, true),
            column("Identificadores", 100, true),
            column("Tam. VM (K)", 96, true),
            column("Leitura por segundo", 110, true),
            column("Gravação por segundo", 120, true),
            column("Portas em escuta", 200, false),
            column("Conexões abertas", 110, true),
            column("Regras do firewall", 230, false),
            column("Quem mais pode iniciar ou parar", 210, false),
            column("Quem mais pode trocar o arquivo", 210, false),
            column("SID do serviço", 330, false),
            column("Variáveis de ambiente", 240, false),
            column("Instalado por", 170, false),
            column("Última mudança de estado", 230, false),
            column("Compilado em", 140, false),
            column("Versão mínima do Windows", 170, false),
            column("Proteções do arquivo", 200, false),
            column("Nome original do arquivo", 170, false),
            column("Direitos autorais", 240, false),
        ],
        kind: Kind::Slow(crate::services::services),
    },
    Section {
        title: "Drivers",
        columns: &[
            column("Nome do driver", 300, false),
            column("Tipo de início", 110, false),
            column("Nome curto", 150, false),
            column("Tipo de driver", 150, false),
            column("Caminho", 460, false),
            column("Nome do produto", 190, false),
            column("Nome da empresa", 170, false),
            column("Descrição", 220, false),
            column("Estado", 150, false),
            column("Versão", 120, false),
            column("Data", 140, false),
            column("Na memória (K)", 90, true),
            column("Endereço", 140, false),
            column("Arquivo do pacote", 110, false),
            column("Altitude", 70, true),
            column("Depende de", 160, false),
            column("Dele dependem", 160, false),
            column("Último código de saída", 260, false),
            column("Falhas registradas", 260, false),
            column("Instalado em", 140, false),
            column("Alterado em", 140, false),
            column("Controle de erro", 100, false),
            column("Grupo de carga", 150, false),
            column("Quem mais pode mudar", 170, false),
            column("No disco (K)", 90, true),
            column("Ordem de carga", 80, true),
            column("Identificador do dispositivo", 300, false),
            column("Detalhes", 360, false),
            column("Assinatura", 110, false),
            column("Signatário", 190, false),
            column("Nome dito pelo aparelho", 220, false),
            column("Ligado a", 220, false),
            column("Energia", 120, false),
            column("Acordar o computador", 130, false),
            column("Fornecedor do driver", 170, false),
            column("No modo de segurança", 120, false),
            column("Início trocado em", 260, false),
            column("Quem mais pode iniciar ou parar", 210, false),
            column("Quem mais pode trocar o arquivo", 210, false),
            column("Instalado por", 170, false),
            column("Modelo do driver", 130, false),
            column("Dispositivos que o usam", 260, false),
            column("Drivers que instala", 220, false),
            column("Nome original do pacote", 150, false),
            column("Compilado em", 140, false),
            column("Versão mínima do Windows", 170, false),
            column("Arquitetura", 90, false),
            column("Proteções do arquivo", 200, false),
            column("Recusado pela integridade da memória", 280, false),
            column("Nome original do arquivo", 170, false),
            column("Direitos autorais", 240, false),
            column("CPU em interrupções (%)", 110, true),
            column("Interrupções por segundo", 110, true),
            column("Interrupção mais demorada (µs)", 120, true),
            column("Pool não paginado (K)", 110, true),
            column("Pool paginado (K)", 110, true),
            column("Pedidos em aberto", 90, true),
            column("Crescimento da memória (K)", 120, true),
            column("Barramento", 100, false),
            column("Onde está", 220, false),
            column("Conexão", 170, false),
            column("Do mesmo aparelho", 260, false),
            column("Dispositivos ligados a ele", 260, false),
            column("Precisa dos dispositivos", 220, false),
            column("Filtros do dispositivo", 160, false),
            column("Pilha de drivers", 260, false),
            column("Identificadores de hardware", 320, false),
            column("Identificadores compatíveis", 320, false),
            column("Driver escolhido por", 260, false),
            column("Seção do pacote", 160, false),
            column("Nome no firmware", 170, false),
            column("Versão do firmware", 170, false),
            column("Caminho físico", 320, false),
            column("Nome no núcleo", 160, false),
            column("O que o dispositivo aceita", 260, false),
            column("Como se retira", 200, false),
            column("Desligar para poupar energia", 150, false),
            column("Visto pela primeira vez", 140, false),
            column("Conectado desde", 140, false),
            column("Retirado pela última vez", 140, false),
        ],
        kind: Kind::Slow(crate::devices::drivers),
    },
    Section {
        title: "Conexões",
        columns: &[
            column("Nome da imagem", 190, false),
            column("PID", 60, true),
            column("Tipo", 60, false),
            column("De", 190, false),
            column("Porta de origem", 100, true),
            column("Para", 190, false),
            column("Porta de destino", 100, true),
            column("Estado", 110, false),
            column("Serviço ou módulo", 140, false),
            column("Aberta em", 140, false),
            column("Aberta há", 110, true),
            column("Recebendo", 90, true),
            column("Enviando", 90, true),
            column("Recebido", 80, true),
            column("Enviado", 80, true),
            column("Pacotes repetidos", 110, true),
            column("Demora", 150, true),
            column("Nome do destino", 220, false),
            column("Serviço da porta", 110, false),
            column("Firewall", 160, false),
            column("Placa de rede", 140, false),
            column("Assumida pela placa", 130, false),
            column("Sentido", 100, false),
            column("Caminho", 320, false),
            column("Nome da empresa", 170, false),
            column("Usuário", 170, false),
            column("Linha de comando", 320, false),
            column("Assinatura", 110, false),
            column("Signatário", 190, false),
            column("Último tráfego há", 120, true),
            column("Alcance", 130, false),
            column("Dono do endereço", 190, false),
            column("País do registro", 140, false),
            column("Rede do endereço", 190, false),
            column("Endereço físico", 130, false),
            column("Programa do outro lado", 180, false),
            column("Serviço RPC", 200, false),
            column("Quem atende pelo HTTP do Windows", 210, false),
            column("Endereços HTTP registrados", 260, false),
            column("O que segura o envio", 190, false),
            column("Banda estimada para enviar", 120, true),
            column("Banda estimada para receber", 120, true),
            column("Bytes repetidos", 100, true),
            column("Esperas esgotadas", 110, true),
            column("Espera antes de repetir", 120, true),
            column("Variação da demora", 110, true),
            column("Janela de envio", 100, true),
            column("Maior pacote", 100, true),
            column("Ajustes do TCP", 130, false),
            column("Descrição", 220, false),
            column("Destinos diferentes", 110, true),
            column("Regra do firewall", 220, false),
            column("Vezes", 60, true),
            column("Última vez", 140, false),
            column("Observações", 320, false),
        ],
        kind: Kind::Live(crate::connections::section, 2),
    },
    Section {
        title: "Janelas",
        columns: &[
            column("Nome da imagem", 180, false),
            column("PID", 60, true),
            column("Nome da janela", 320, false),
            column("Nome de classe", 220, false),
            column("Vinculação", 90, false),
            column("Situação", 150, false),
            column("Tamanho", 90, false),
            column("Posição", 80, false),
            column("Monitor", 60, true),
            column("Sempre no topo", 100, false),
            column("Nas capturas de tela", 130, false),
            column("Opacidade", 70, true),
            column("Thread", 70, true),
            column("Janela dona", 180, false),
            column("Janelas filhas", 90, true),
            column("Identificador do aplicativo", 240, false),
            column("Estilo", 180, false),
            column("Detalhes", 360, false),
            column("Área de trabalho virtual", 150, false),
            column("Escala da janela", 100, true),
            column("O que o estilo diz", 360, false),
            column("Programas dentro dela", 200, false),
            column("Ordem na tela", 80, true),
            column("Área interna", 100, false),
            column("Tamanho à vista", 100, false),
            column("Tempo de resposta", 110, true),
            column("Em uso pela última vez", 130, false),
            column("Tempo em uso", 90, true),
            column("Vezes em uso", 80, true),
            column("Controle com o teclado", 150, false),
            column("Idioma do teclado", 150, false),
            column("Escala da tela", 130, false),
            column("Camada", 160, false),
            column("Módulo da janela", 260, false),
            column("Área de trabalho à parte", 140, false),
            column("Tecla de atalho", 120, false),
            column("Nome da empresa", 160, false),
            column("Descrição do arquivo", 200, false),
            column("Usuário", 150, false),
            column("Nível de integridade", 110, false),
            column("Linha de comando", 300, false),
            column("Caminho", 300, false),
            column("Assinatura", 110, false),
            column("Signatário", 170, false),
        ],
        kind: Kind::Live(crate::windowlist::windows, 2),
    },
    Section {
        title: "Execuções automáticas",
        columns: &[
            column("Nome do valor", 240, false),
            column("Ativo", 50, false),
            column("Nome do produto", 190, false),
            column("Nome da empresa", 170, false),
            column("Linha de comando", 440, false),
            column("Descrição", 220, false),
            column("Estado", 150, false),
            column("Quando roda", 270, false),
            column("Última execução", 130, false),
            column("Próxima execução", 130, false),
            column("Resultado", 170, false),
            column("Conta", 120, false),
            column("Desativado em", 130, false),
            column("Alterado em", 140, false),
            column("Versão", 100, false),
            column("Data do arquivo", 130, false),
            column("CPU na partida (ms)", 100, true),
            column("Disco na partida (K)", 100, true),
            column("Caminho", 300, false),
            column("Detalhes", 360, false),
            column("Assinatura", 110, false),
            column("Signatário", 190, false),
            column("Em execução agora", 120, false),
            column("Impacto na partida", 110, false),
            column("Observações", 320, false),
            column("Atraso na partida", 240, false),
            column("Processo iniciado em", 140, false),
            column("Depois do logon", 180, false),
            column("Memória (K)", 100, true),
            column("Tempo CPU", 90, true),
            column("Visto pela primeira vez", 150, false),
            column("Onde está registrado", 360, false),
            column("Quem mais pode trocar o arquivo", 210, false),
            column("Baixado de", 240, false),
            column("No disco (K)", 90, true),
            column("Arquivo criado em", 140, false),
            column("Arquitetura", 90, false),
            column("Compilado em", 140, false),
            column("Versão mínima do Windows", 170, false),
            column("Proteções do arquivo", 200, false),
            column("Usado pela última vez", 140, false),
            column("Modo de compatibilidade", 200, false),
        ],
        kind: Kind::Slow(crate::autoruns::section),
    },
    Section {
        title: "Desinstaladores",
        columns: &[
            column("Nome do produto", 300, false),
            column("Nome da empresa", 200, false),
            column("Versão", 110, false),
            column("Linha de comando", 520, false),
            column("Instalado em", 90, false),
            column("Tamanho (K)", 90, true),
            column("Pasta", 260, false),
            column("Para quem", 130, false),
            column("Bits", 90, false),
            column("Tipo", 150, false),
            column("Instalador", 120, false),
            column("Origem", 200, false),
            column("Site", 200, false),
            column("Contato", 150, false),
            column("Código", 260, false),
            column("Pacote guardado", 220, false),
            column("Idioma", 150, false),
            column("Detalhes", 360, false),
            column("Assinatura", 110, false),
            column("Signatário", 190, false),
            column("Usado pela última vez", 130, false),
            column("Vezes em que foi aberto", 110, true),
        ],
        kind: Kind::Slow(crate::programs::section),
    },
    Section {
        title: "Usuários",
        columns: &[
            column("Usuário", 200, false),
            column("ID", 50, true),
            column("Estado", 110, false),
            column("Nome do cliente", 160, false),
            column("Sessão", 120, false),
            column("Domínio", 130, false),
            column("Logon em", 140, false),
            column("Conectado em", 140, false),
            column("Ocioso há", 110, true),
            column("Processos", 80, true),
            column("CPU", 50, true),
            column("Memória (K)", 100, true),
            column("Desconectado em", 140, false),
            column("Endereço do cliente", 130, false),
            column("Protocolo", 150, false),
            column("Tela do cliente", 100, false),
            column("Compilação do cliente", 90, true),
            column("Pasta do cliente", 220, false),
            column("Recebido", 80, true),
            column("Enviado", 80, true),
            column("Tela bloqueada", 90, false),
            column("Nome completo", 160, false),
            column("Último logon", 140, false),
            column("Senha trocada em", 140, false),
            column("Pasta do perfil", 220, false),
            column("Tamanho do perfil", 100, true),
            column("Identificador de segurança", 280, false),
            column("Detalhes", 360, false),
        ],
        kind: Kind::Live(crate::accounts::users, 5),
    },
    Section {
        title: "Rede",
        columns: &[column("Item", 300, false), column("Valor", 280, false), column("Detalhes", 520, false)],
        kind: Kind::Network,
    },
    Section {
        title: "Histórico",
        columns: &[column("Tempo", 185, false), column("Tipo", 170, false), column("Evento", 420, false), column("PID", 70, true), column("Detalhes", 420, false)],
        kind: Kind::Live(crate::extras::history, 1),
    },
    Section {
        title: "Informações adicionais",
        columns: &[column("Item", 300, false), column("Valor", 380, false), column("Detalhes", 520, false)],
        kind: Kind::Live(crate::information::section, 1),
    },
    Section {
        title: "Arquivos abertos",
        columns: &[
            column("Nome da imagem", 190, false), column("PID", 70, true), column("Tipo", 80, false), column("Caminho", 560, false),
            column("Acesso", 140, false),
            column("Tamanho (K)", 90, true),
            column("Posição (K)", 90, true),
            column("Identificador", 90, false),
            column("Situação", 210, false),
            column("Arquivo modificado em", 140, false),
            column("Na outra ponta", 180, false),
            column("Nome da empresa", 160, false),
            column("Descrição do programa", 200, false),
            column("Usuário", 150, false),
            column("Nível de integridade", 110, false),
            column("Linha de comando", 300, false),
            column("Arquivo do programa", 300, false),
            column("Serviços do processo", 180, false),
            column("Assinatura", 110, false),
            column("Signatário", 170, false),
            column("Cópias do identificador", 80, true),
            column("Marcas do identificador", 180, false),
            column("Também aberto por", 220, false),
            column("Bloqueio", 200, false),
            column("Quem bloqueia", 180, false),
            column("Modo de abertura", 180, false),
            column("Atributos do arquivo", 170, false),
            column("Arquivo criado em", 140, false),
            column("Último acesso ao arquivo", 140, false),
            column("Espaço em disco (K)", 100, true),
            column("Nomes que ele tem", 80, true),
            column("Nome do arquivo", 180, false),
            column("Extensão", 80, false),
            column("Unidade", 70, false),
        ],
        kind: Kind::Slow(crate::openfiles::section),
    },
    Section {
        title: "Segurança",
        columns: &[column("Item", 330, false), column("Estado", 320, false), column("Detalhes", 480, false)],
        kind: Kind::Live(crate::security::section, 1),
    },
    Section {
        title: "Navegador WMI",
        columns: &[column("Nome", 340, false), column("Valor", 540, false), column("Tipo", 200, false), column("Descrição", 640, false)],
        kind: Kind::Slow(crate::extras::wmi_browser),
    },
    Section {
        title: "Imagens do sistema",
        columns: &[
            column("Imagem", 320, false),
            column("Criada em", 150, false),
            column("Conteúdo", 140, false),
            column("Itens", 360, false),
            column("Caminho", 420, false),
            column("Tamanho da imagem", 120, true),
        ],
        kind: Kind::Live(crate::extras::images, 2),
    },
    // Fora das abas e da árvore: abre por "Comparar com a marcada".
    Section {
        title: "Comparação de imagens",
        columns: &[column("Mudança", 110, false), column("Tipo", 80, false), column("Caminho", 720, false), column("Detalhe", 320, false)],
        kind: Kind::Slow(crate::extras::comparison),
    },
    // Placas de vídeo, Direct3D, Vulkan, OpenCL, OpenGL.
    Section {
        title: "GPU e DirectX",
        columns: &[column("Item", 300, false), column("Valor", 280, false), column("Detalhes", 520, false)],
        kind: Kind::Live(crate::gpu::section, 1),
    },
    Section {
        title: "Sensores",
        columns: &[
            column("Sensor", 230, false),
            column("Agora", 120, true),
            column("Mínimo", 74, true),
            column("Médio", 74, true),
            column("Máximo", 74, true),
            column("Hora do máximo", 100, false),
            column("No popup", 80, false),
            column("Limite do fabricante", 120, true),
            column("Seu limite", 140, true),
            column("Avisa em", 230, false),
            column("Tipo", 90, false),
            column("Detalhes", 400, false),
        ],
        kind: Kind::Live(crate::sensors::section, 1),
    },
    Section {
        title: "Discos",
        columns: &[column("Item", 300, false), column("Valor", 280, false), column("Detalhes", 520, false)],
        kind: Kind::Live(crate::disks::section, 1),
    },
    Section {
        title: "Processador e placa-mãe",
        columns: &[column("Item", 300, false), column("Valor", 280, false), column("Detalhes", 520, false)],
        kind: Kind::Live(crate::hardware::section, 1),
    },
    // Quem consumiu o quê em cada hora e em cada dia.
    Section {
        title: "Uso por programa",
        columns: &[
            column("Programa", 230, false),
            column("CPU média", 80, true),
            column("Tempo de CPU", 100, true),
            column("Maior uso de CPU", 110, true),
            column("Hora do máximo", 100, false),
            column("Maior memória (K)", 115, true),
            column("Lido", 80, true),
            column("Gravado", 80, true),
            column("Recebido", 95, true),
            column("Enviado", 95, true),
            column("Tempo aberto", 100, true),
            column("Caminho", 460, false),
            // O que se passa agora, e a parte de cada um no todo.
            column("CPU agora", 80, true),
            column("Memória agora (K)", 115, true),
            column("Disco agora", 90, true),
            column("Uso do disco agora", 115, true),
            column("Rede agora", 90, true),
            column("GPU agora", 80, true),
            column("Parte da CPU usada", 120, true),
            column("Parte do disco", 95, true),
            column("Uso do disco", 90, true),
            column("Parte da memória", 105, true),
            column("Pesa mais em", 105, false),
            column("Parte da rede", 95, true),
            column("Lido do disco", 90, true),
            column("Gravado no disco", 110, true),
            column("Média do disco", 95, true),
            column("Maior taxa de disco", 115, true),
            column("Hora da maior taxa de disco", 160, false),
            column("Operações de E/S", 110, true),
            column("Memória média (K)", 115, true),
            column("Hora da maior memória", 140, false),
            column("Falhas graves (E/S de memória)", 180, true),
            column("Tempo privilegiado", 120, true),
            column("Trocas de contexto por segundo", 180, true),
            column("Maior taxa de rede", 115, true),
            column("GPU média", 80, true),
            column("Maior uso de GPU", 110, true),
            column("Hora do maior uso de GPU", 150, false),
            column("Maior memória de GPU", 130, true),
            column("NPU média", 80, true),
            column("Hora da maior taxa de rede", 160, false),
            column("Vezes aberto", 90, true),
            column("Cópias ao mesmo tempo", 135, true),
            column("Parte do tempo aberto", 130, true),
            column("Visto por último", 110, false),
            column("Em uso", 90, true),
            column("Com a pessoa mexendo", 140, true),
            column("Vezes em uso", 90, true),
            column("Parte do tempo em uso", 130, true),
            column("Tocando som", 90, true),
            column("Com a câmera", 90, true),
            column("Com o microfone", 110, true),
            column("Com a localização", 110, true),
            column("Energia estimada", 105, true),
            column("Máximo de threads", 115, true),
            column("Máximo de identificadores", 150, true),
            column("CPU frente ao costume", 135, true),
            column("Observações", 300, false),
            column("Empresa", 170, false),
            column("Descrição", 220, false),
            column("PID", 60, true),
            column("Visto desde", 110, false),
        ],
        kind: Kind::Live(crate::usage::section, 2),
    },
];

/// Como nascem as colunas que uma seção ganhou depois das primeiras (as novas vão sempre
/// para o fim da lista dela, para o que já estava gravado continuar valendo).
pub struct Layout {
    pub section: usize,
    /// As que aparecem ao lado de outra, e não no fim: (a nova, a que fica antes dela).
    pub beside: &'static [(usize, usize)],
    /// As que só aparecem se a pessoa quiser (botão direito no cabeçalho).
    pub hidden: &'static [usize],
}

pub const LAYOUTS: [Layout; 12] = [
    // Uso por programa: primeiro o que se passa agora, depois o que se somou no período.
    Layout { section: USAGE, beside: &[(12, 0), (13, 12), (14, 13), (15, 14), (16, 15), (17, 16), (18, 1), (19, 7), (20, 7), (21, 5), (22, 17), (24, 20), (25, 24), (36, 9), (37, 36), (46, 10), (54, 46), (57, 18), (58, 54)],
        hidden: &[19, 21, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 37, 38, 39, 40, 41, 42, 43, 44, 45, 47, 48, 49, 50, 51, 52, 53, 55, 56, 59, 60, 61, 62] },
    // Tarefas: a imagem e o PID logo depois do estado.
    Layout { section: 2, beside: &[(4, 1), (5, 4), (8, 1), (21, 11), (22, 21), (23, 19), (24, 5), (28, 3), (29, 28), (30, 28), (39, 24)],
        hidden: &[6, 7, 10, 15, 16, 17, 18, 19, 23, 25, 26, 27, 31, 32, 33, 34, 35, 36, 37, 38, 40, 41, 42, 43, 44, 45, 46] },
    Layout { section: 4, beside: &[(9, 0), (10, 4), (32, 8), (33, 7), (35, 4), (36, 35), (37, 36), (38, 37), (49, 11), (52, 20), (53, 20), (56, 26), (57, 37), (61, 31), (62, 61)], hidden: &[18, 21, 22, 23, 24, 25, 26, 30, 31, 34, 41, 42, 43, 44, 45, 46, 47, 48, 50, 51, 52, 54, 55, 56, 57, 58, 59, 60, 61, 62] },
    Layout { section: 5, beside: &[(8, 0), (9, 6), (10, 9), (27, 8), (28, 6), (30, 6), (31, 30), (32, 27), (33, 32), (34, 30), (37, 23), (38, 23), (39, 19), (40, 3), (41, 27), (51, 11), (53, 51), (43, 13), (42, 41)],
        hidden: &[15, 16, 19, 20, 21, 22, 24, 25, 26, 29, 36, 37, 39, 43, 44, 45, 46, 47, 49, 50, 52, 54, 55, 56, 57, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79] },
    // Conexões: o serviço junto do programa, e o nome do destino junto do endereço dele.
    Layout { section: 6, beside: &[(8, 1), (17, 5), (18, 6), (9, 7), (10, 7), (22, 2), (24, 0), (29, 14), (30, 17), (31, 30), (32, 31), (35, 8), (36, 18), (37, 35), (51, 19), (52, 51), (53, 52)],
        hidden: &[9, 21, 23, 26, 27, 28, 33, 34, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50] },
    Layout { section: 7, beside: &[(5, 2), (18, 8), (19, 18), (20, 16), (21, 1), (36, 21), (34, 18), (25, 5), (26, 25), (27, 25)],
        hidden: &[12, 14, 15, 16, 20, 22, 23, 24, 28, 29, 30, 31, 32, 33, 35, 37, 38, 39, 40, 41, 42, 43] },
    // Primeiro o que responde "roda? quando? deu certo?"; os caminhos longos ficam depois.
    Layout { section: 8, beside: &[(6, 1), (7, 6), (8, 7), (9, 8), (10, 9), (11, 10), (20, 3), (22, 6), (23, 22), (24, 6), (25, 23), (40, 8)], hidden: &crate::autoruns::TUCKED },
    Layout { section: 9, beside: &[(4, 2), (5, 4), (6, 5), (7, 6), (8, 7), (9, 8), (18, 1), (20, 4), (21, 20)], hidden: &crate::programs::TUCKED },
    Layout { section: 10, beside: &[(27, 2)], hidden: &[16, 17, 26] },
    // Módulos: a versão e a descrição logo depois do produto; conferir a assinatura de tudo é demorado.
    Layout { section: 3, beside: &[(5, 1), (6, 5), (7, 3)], hidden: &[8, 10, 11, 12, 13, 14, 16, 17, 19] },
    // Arquivos abertos: logo depois do caminho, o que os outros ainda conseguem fazer e quem impede.
    Layout { section: 14, beside: &[(8, 3), (22, 8), (23, 8), (24, 23)], hidden: &[6, 7, 9, 12, 14, 15, 16, 17, 18, 19, 20, 21, 25, 26, 27, 28, 29, 30, 31, 32, 33] },
    Layout { section: 17, beside: &[(5, 3)], hidden: &[] },
];

/// Uma seção que diz quem assinou o arquivo de cada linha: a coluna do resultado, a de quem
/// assinou e qual é o arquivo. Quem as preenche é a janela, aos poucos e só com elas à mostra.
pub struct Signed {
    pub section: usize,
    pub verdict: usize,
    pub signer: usize,
    pub file: fn(&Row) -> &str,
}

fn own_file(row: &Row) -> &str {
    &row.icon
}

/// Em Arquivos abertos quem interessa é quem assinou o programa, não o arquivo aberto.
fn opener(row: &Row) -> &str {
    row.cells.get(crate::openfiles::PROGRAM).map_or("", String::as_str)
}

pub const SIGNED: [Signed; 9] = [
    Signed { section: 14, verdict: crate::openfiles::VERDICT, signer: crate::openfiles::SIGNER, file: opener },
    Signed { section: 2, verdict: crate::windowlist::TASK_FACTS + crate::windowlist::VERDICT, signer: crate::windowlist::TASK_FACTS + crate::windowlist::VERDICT + 1, file: own_file },
    Signed { section: 7, verdict: crate::windowlist::WINDOW_FACTS + crate::windowlist::VERDICT, signer: crate::windowlist::WINDOW_FACTS + crate::windowlist::VERDICT + 1, file: own_file },
    Signed { section: 3, verdict: 13, signer: 14, file: own_file },
    Signed { section: 4, verdict: 33, signer: 34, file: own_file },
    Signed { section: 5, verdict: 28, signer: 29, file: own_file },
    Signed { section: 6, verdict: crate::connections::CELL_VERDICT, signer: crate::connections::CELL_SIGNER, file: own_file },
    Signed { section: 8, verdict: 20, signer: 21, file: own_file },
    Signed { section: 9, verdict: 18, signer: 19, file: crate::programs::signed },
];

pub const IMAGES: usize = 17;
pub const GPU: usize = 19;
pub const SENSORS: usize = 20;
pub const DISKS: usize = 21;
pub const HARDWARE: usize = 22;
pub const USAGE: usize = 23;
pub const COMPARISON: usize = 18;

pub const NETWORK: usize = 11;
pub const INFORMATION: usize = 13;
pub const SECURITY: usize = 15;

/// A ordem das abas e do menu "Abas visíveis".
pub const NAVIGATION: [usize; 23] = [2, 0, 3, 1, USAGE, 11, 22, 19, 21, 20, 4, 5, 6, 7, 14, 8, 9, 10, 15, 13, 12, 17, 16];
/// Os ramos da árvore lateral, com as seções de cada um.
pub const BRANCHES: [(&str, &[usize]); 4] = [
    ("Programas", &[2, 0, 3, 7, 14, 6]),
    ("Monitoramento", &[1, USAGE, NETWORK, HARDWARE, GPU, DISKS, SENSORS]),
    ("Sistema", &[4, 5, 8, 9, 10, 15, 13, 12]),
    ("Ferramentas", &[IMAGES, 16]),
];

/// As listas de coisas que nascem e somem (conexões, janelas, serviços…), onde
/// novos e encerrados ficam destacados como nos processos. As outras são
/// fichas e registros: ali uma linha que muda é só um valor novo.
pub fn comes_and_goes(section: usize) -> bool {
    matches!(section, 2..=10 | 14 | IMAGES)
}

/// Os grupos da seção são sempre os mesmos? (Os do Navegador WMI e os da
/// comparação de imagens mudam conforme a navegação.)
pub fn steady(section: usize) -> bool {
    !matches!(section, 16 | COMPARISON)
}

/// As seções sem grupos cujas linhas se juntam pelo que dizem (veja `divide`).
pub fn divides(section: usize) -> bool {
    matches!(section, 2 | 3 | 6 | 7 | 9 | 12 | 14)
}

/// Em que nível do caminho de um grupo está o nome do dispositivo: ele sai destacado,
/// para se ver de qual placa ou de qual disco são as linhas. `None`: não há um.
pub fn device_level(section: usize, path: &[&str]) -> Option<usize> {
    match section {
        SENSORS => path.len().checked_sub(1),
        DISKS | GPU => (path.len() > 1).then_some(1),
        NETWORK => Some(0),
        // Os pentes de memória, e o que mais tem ficha própria.
        HARDWARE => (path.len() > 2).then_some(2),
        _ => None,
    }
}

/// O nó de cada tipo de início, na ordem em que o Windows os usa.
const STARTS: [&str; 6] = ["Boot", "Sistema", "Automático", "Automático (atrasado)", "Manual", "Desativado"];

/// Na árvore, os níveis de uma linha abaixo do grupo dela, tirados do que ela diz.
pub fn divide(section: usize, row: &Row) -> Vec<Step> {
    let cell = |column: usize| row.cells.get(column).map_or("", String::as_str);
    let named = |name: &str| if name.is_empty() { Vec::new() } else { vec![Step::many(name)] };
    let one_of = |names: &[&str], name: &str| names.iter().position(|known| *known == name).map(|place| Step::several(place, name)).into_iter().collect();
    match section {
        // Tarefas: o programa dono da janela.
        2 => named(row.icon.rsplit('\\').next().unwrap_or("")),
        // Módulos: a empresa.
        3 => named(cell(2)),
        // Drivers: também há dispositivos e pacotes, pela classe.
        4 | 5 => match crate::devices::steps(row).filter(|_| section == 5) {
            Some(steps) => steps,
            None => one_of(&STARTS, cell(1)),
        },
        // Usuários: os logons, pelo tipo.
        10 => crate::accounts::steps(row),
        // Janelas: as à mostra, as ocultas e as que só recebem mensagens; em cada uma, o processo.
        7 => {
            let place = crate::windowlist::subject(cell(crate::windowlist::WINDOW_FACTS + crate::windowlist::SITUATION));
            [vec![Step::several(place, crate::windowlist::SUBJECTS[place])], named(cell(0))].concat()
        }
        // Conexões: o processo; nos arquivos abertos, antes dele, o que é.
        6 => named(cell(0)),
        14 => {
            let (place, name) = crate::openfiles::subject(row);
            [vec![Step::several(place, name)], named(cell(0))].concat()
        }
        8 => autorun_steps(row),
        // Desinstaladores: a empresa.
        9 => named(cell(1)),
        // Histórico: o dia, do mais novo para o mais antigo, e nele cada assunto.
        12 => {
            let day = cell(0).split(' ').next().unwrap_or("");
            let number = day.split('/').rev().fold(0usize, |all, part| all * 100 + part.parse::<usize>().unwrap_or(0));
            // O que foi usado antes de o monitor abrir fica junto, depois dos dias.
            let mut steps = if crate::used::is_row(row) { vec![Step::several(LOOSE - 1, crate::used::NODE)] } else { Vec::new() };
            if !day.is_empty() {
                let subject = if steps.is_empty() { crate::journal::subject(cell(1)) } else { None };
                steps.push(Step::several(LOOSE - 1 - number, day));
                steps.extend(subject.map(|(place, name)| Step::several(place, name)));
            }
            steps
        }
        // Informações adicionais: as unidades pelo tipo, as fontes pela família.
        INFORMATION => crate::information::steps(row),
        // Navegador WMI: as classes pelo começo do nome; a definição, em duas partes.
        16 => crate::extras::wmi_steps(row),
        COMPARISON => crate::extras::comparison_steps(row),
        SENSORS => crate::sensors::branch(row).map(|(place, name)| Step::several(place, name)).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// As tarefas agendadas pela pasta delas; no Internet Explorer, pelo tipo.
fn autorun_steps(row: &Row) -> Vec<Step> {
    if let Some(path) = crate::autoruns::task_path(&row.key).map(|path| path.trim_start_matches('\\')) {
        const WINDOWS: &str = "Microsoft\\Windows";
        let folder = path.rsplit_once('\\').map_or("", |(folder, _)| folder);
        return match folder.strip_prefix(WINDOWS) {
            Some(rest) if rest.is_empty() || rest.starts_with('\\') => [WINDOWS, &rest[usize::from(!rest.is_empty())..]].into_iter().filter(|name| !name.is_empty()).map(Step::many).collect(),
            _ if folder.is_empty() => Vec::new(),
            _ => vec![Step::many(folder)],
        };
    }
    let name = row.cells.first().map_or("", String::as_str);
    let kinds = [("Objeto auxiliar: ", "Objetos auxiliares"), ("Barra de ferramentas: ", "Barras de ferramentas"), ("Extensão: ", "Extensões")];
    kinds.iter().position(|(start, _)| name.starts_with(start)).map(|place| Step::several(place, kinds[place].1)).into_iter().collect()
}

/// Nomes que se repetem (duas placas de vídeo iguais) ganham o número.
pub fn tell_apart(names: Vec<String>) -> Vec<String> {
    let twin = |i: usize| names[..i].iter().filter(|other| **other == names[i]).count() + 1;
    (0..names.len()).map(|i| if twin(i) > 1 { format!("{} ({})", names[i], twin(i)) } else { names[i].clone() }).collect()
}

/// Na árvore, as linhas que podem ter esta como parte (a chave de cada uma), da
/// mais próxima para a mais distante: fica sob a primeira que estiver à vista.
pub fn whole(section: usize, row: &Row) -> Vec<String> {
    match section {
        SENSORS => crate::sensors::whole(row),
        10 => crate::accounts::whole(row),
        _ => Vec::new(),
    }
}

/// A posição da seção nas abas.
pub fn tab_of(section: usize) -> usize {
    // A comparação não tem aba: fica na das imagens.
    let section = if section == COMPARISON { IMAGES } else { section };
    NAVIGATION.iter().position(|s| *s == section).unwrap_or(0)
}

// --- Utilidades -----------------------------------------------------------------

pub(crate) fn text(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())])
}

/// O texto de um ponteiro para UTF-16 terminado em zero.
pub(crate) unsafe fn pwstr(p: PWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string().unwrap_or_default() } }
}

pub(crate) fn windows_directory() -> String {
    let mut buf = [0u16; 260];
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    String::from_utf16_lossy(&buf[..len.min(260)])
}

/// Troca `%VARIÁVEL%` pelo valor.
pub(crate) fn expand(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let source = wide(s);
    let mut buf = vec![0u16; 2048];
    let len = unsafe { ExpandEnvironmentStringsW(PCWSTR(source.as_ptr()), Some(&mut buf)) } as usize;
    if len == 0 || len > buf.len() { s.to_string() } else { text(&buf) }
}

/// O executável de uma linha de comando: o trecho entre aspas ou, sem aspas,
/// até o primeiro ".exe" (os caminhos podem ter espaços).
pub(crate) fn executable_of(command: &str) -> String {
    let command = expand(command.trim());
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    let lower = command.to_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(".exe") {
        let end = from + found + 4;
        if lower[end..].chars().next().is_none_or(|c| c == ' ' || c == ',') {
            return command[..end].to_string();
        }
        from = end;
    }
    command.split(' ').next().unwrap_or("").to_string()
}

thread_local! {
    /// Caminho do executável por PID (e instante de criação, contra reuso).
    static PATHS: RefCell<HashMap<u32, (i64, String)>> = RefCell::new(HashMap::new());
}

/// Caminho do executável de um processo, para o ícone da linha.
pub(crate) fn path_of(m: &Metrics, pid: u32) -> String {
    let Some(p) = m.procs.get(&pid) else { return String::new() };
    PATHS.with_borrow_mut(|paths| {
        if paths.len() > 4096 {
            paths.clear();
        }
        let entry = paths.entry(pid).or_insert((0, String::new()));
        if entry.0 != p.create {
            *entry = (p.create, process::image(pid).0.unwrap_or_default());
        }
        entry.1.clone()
    })
}

pub(crate) fn name_of(m: &Metrics, pid: u32) -> String {
    m.procs.get(&pid).map_or(String::new(), |p| p.name.clone())
}

// --- Módulos --------------------------------------------------------------------

/// Todos os módulos carregados, de todos os processos que deixam consultar.
fn modules(pids: Vec<u32>) -> Data {
    struct Entry {
        name: String,
        path: String,
        pids: Vec<u32>,
    }
    let mut found: BTreeMap<String, Entry> = BTreeMap::new();
    for pid in pids {
        let Ok(list) = process::modules(pid) else { continue };
        for module in list {
            let entry = found.entry(module.path.to_lowercase()).or_insert_with(|| Entry {
                name: module.name,
                path: module.path,
                pids: Vec::new(),
            });
            if !entry.pids.contains(&pid) {
                entry.pids.push(pid);
            }
        }
    }
    let files: Vec<&str> = found.values().map(|e| e.path.as_str()).collect();
    let infos = process::file_infos(&files);
    let mut rows: Vec<Row> = found
        .into_iter()
        .zip(infos)
        .map(|((key, e), info)| {
            let pids: Vec<String> = e.pids.iter().map(u32::to_string).collect();
            let icon = e.path.clone();
            let file = crate::pe::known(&icon);
            let header = file.header.unwrap_or_default();
            let cells = vec![
                e.name,
                info.product,
                info.company,
                pids.join(", "),
                e.path,
                info.version,
                info.description,
                pids.len().to_string(),
                crate::pe::machine_text(header.machine).to_string(),
                if file.size == 0 { String::new() } else { crate::perf::thousands(file.size.div_ceil(1024)) },
                process::local_time(file.modified),
                process::local_time(header.built.unwrap_or(0)),
                if file.size == 0 { String::new() } else { header.guards() },
                String::new(),
                String::new(),
                if file.size == 0 { String::new() } else { crate::facts::yes_no(header.net).to_string() },
                info.original,
                info.copyright,
                crate::origin::of(&icon).text(),
                header.oldest_text(),
            ];
            Row { key, cells, icon, group: 0 }
        })
        .collect();
    rows.sort_by_cached_key(|row| row.cells[0].to_lowercase());
    Data { groups: Vec::new(), rows, ..Default::default() }
}

// --- Registro -------------------------------------------------------------------

pub(crate) struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

impl Key {
    pub(crate) fn open(root: HKEY, path: &str, view: REG_SAM_FLAGS) -> Option<Self> {
        // Num Windows de 32 bits não há segunda visão: seria tudo de novo.
        if view.contains(KEY_WOW64_32KEY) && !crate::compat::windows_64() {
            return None;
        }
        let mut key = HKEY::default();
        // O que é "do usuário" é de quem usa o computador, não da conta deste processo.
        let (root, path) = if root == HKEY_CURRENT_USER { crate::person::hive(path) } else { (root, path.to_string()) };
        let path = wide(&path);
        unsafe { RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_READ | view, &mut key).is_ok().then_some(Self(key)) }
    }

    /// Uma chave dentro desta.
    pub(crate) fn below(&self, name: &str) -> Option<Self> {
        let (mut key, name) = (HKEY::default(), wide(name));
        unsafe { RegOpenKeyExW(self.0, PCWSTR(name.as_ptr()), None, KEY_READ | windows::Win32::System::Registry::KEY_WOW64_64KEY, &mut key).is_ok().then_some(Self(key)) }
    }

    pub(crate) fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut buf = [0u16; 256];
        for index in 0.. {
            let mut len = buf.len() as u32;
            if unsafe { RegEnumKeyExW(self.0, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) }.is_err() {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        names
    }

    /// Todos os valores: (nome, tipo, dados).
    pub(crate) fn values(&self) -> Vec<(String, u32, Vec<u8>)> {
        const ERROR_MORE_DATA: u32 = 234;
        let mut values = Vec::new();
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u8; 4096];
        let mut index = 0;
        loop {
            let (mut name_len, mut data_len, mut kind) = (name.len() as u32, data.len() as u32, 0u32);
            let result = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if result.0 == ERROR_MORE_DATA && data_len as usize > data.len() {
                data.resize(data_len as usize, 0);
                continue;
            }
            if result.is_err() {
                break;
            }
            values.push((String::from_utf16_lossy(&name[..name_len as usize]), kind, data[..data_len as usize].to_vec()));
            index += 1;
        }
        values
    }

    pub(crate) fn value(&self, name: &str) -> Option<(u32, Vec<u8>)> {
        self.values().into_iter().find(|(found, ..)| found.eq_ignore_ascii_case(name)).map(|(_, kind, data)| (kind, data))
    }

    /// Quando algo nesta chave foi escrito pela última vez (FILETIME; 0 = não se sabe).
    pub(crate) fn written(&self) -> i64 {
        let mut time = windows::Win32::Foundation::FILETIME::default();
        let _ = unsafe { RegQueryInfoKeyW(self.0, None, None, None, None, None, None, None, None, None, None, Some(&mut time)) };
        (time.dwHighDateTime as i64) << 32 | time.dwLowDateTime as i64
    }

    /// Uma chave que outro abriu (para escrever), fechada ao sair de cena.
    pub(crate) fn own(handle: HKEY) -> Self {
        Self(handle)
    }

    pub(crate) fn raw(&self) -> HKEY {
        self.0
    }

    /// Um texto, ou uma lista deles ("" se não houver).
    pub(crate) fn text(&self, name: &str) -> String {
        self.value(name).map_or(String::new(), |(kind, data)| reg_list(kind, &data).join(", "))
    }

    pub(crate) fn dword(&self, name: &str) -> Option<u32> {
        self.value(name).filter(|(kind, data)| *kind == 4 && data.len() >= 4).map(|(_, data)| u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
    }

    pub(crate) fn qword(&self, name: &str) -> Option<u64> {
        self.value(name).filter(|(kind, data)| *kind == 11 && data.len() >= 8).and_then(|(_, data)| Some(u64::from_le_bytes(data[..8].try_into().ok()?)))
    }
}

/// O texto de um valor REG_SZ / REG_EXPAND_SZ.
pub(crate) fn reg_text(kind: u32, data: &[u8]) -> String {
    if kind != 1 && kind != 2 {
        return String::new();
    }
    let units: Vec<u16> = data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    text(&units)
}

/// Os textos de um valor REG_MULTI_SZ (ou o texto único de um REG_SZ).
pub(crate) fn reg_list(kind: u32, data: &[u8]) -> Vec<String> {
    if kind != 7 {
        return Some(reg_text(kind, data)).filter(|text| !text.is_empty()).into_iter().collect();
    }
    let units: Vec<u16> = data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    units.split(|unit| *unit == 0).map(String::from_utf16_lossy).filter(|text| !text.is_empty()).collect()
}

// --- Ações ----------------------------------------------------------------------

/// Roda uma linha de comando (a de um desinstalador). Se o programa exigir
/// elevação, passa pelo shell, que mostra o pedido do Windows.
pub fn launch(command: &str) -> Result<(), String> {
    const ERROR_ELEVATION_REQUIRED: u32 = 740;
    let mut line = wide(command);
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut created = PROCESS_INFORMATION::default();
    let result = unsafe {
        CreateProcessW(PCWSTR::null(), Some(PWSTR(line.as_mut_ptr())), None, None, false, PROCESS_CREATION_FLAGS(0), None, PCWSTR::null(), &startup, &mut created)
    };
    match result {
        Ok(()) => unsafe {
            let _ = CloseHandle(created.hThread);
            let _ = CloseHandle(created.hProcess);
            Ok(())
        },
        Err(error) if error.code().0 as u32 & 0xFFFF == ERROR_ELEVATION_REQUIRED => {
            let file = executable_of(command);
            let rest = command.trim().trim_start_matches('"').strip_prefix(file.as_str()).unwrap_or("").trim_start_matches('"').trim().to_string();
            let instance = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(wide(&file).as_ptr()), PCWSTR(wide(&rest).as_ptr()), PCWSTR::null(), SW_SHOWNORMAL) };
            if instance.0 as usize > 32 { Ok(()) } else { Err("O Windows não iniciou o programa.".to_string()) }
        }
        Err(error) => Err(format!("Não foi possível iniciar o programa.\n\n{}", error.message())),
    }
}

/// Desconecta a sessão (os programas continuam abertos) ou faz logoff dela.
/// A sessão em que este programa está rodando.
pub fn current_session() -> u32 {
    let mut session = 0u32;
    unsafe {
        let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut session);
    }
    session
}

/// Abre a sombra da Área de Trabalho Remota sobre a sessão de outro usuário:
/// só ver, ou ver e controlar. Quem mostra a tela e pede a permissão é o
/// cliente do próprio Windows (`mstsc /shadow`).
pub fn shadow_session(session: u32, control: bool) -> Result<(), String> {
    let arguments = wide(&format!("/shadow:{session}{}", if control { " /control" } else { "" }));
    let instance = unsafe { ShellExecuteW(None, w!("open"), w!("mstsc.exe"), PCWSTR(arguments.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL) };
    if instance.0 as usize > 32 { Ok(()) } else { Err("O Windows não abriu a Conexão de Área de Trabalho Remota (mstsc.exe).".to_string()) }
}

pub fn end_session(session: u32, logoff: bool) -> Result<(), String> {
    let result = unsafe { if logoff { WTSLogoffSession(None, session, false) } else { WTSDisconnectSession(None, session, false) } };
    result.map_err(|error| format!("Não foi possível {} a sessão {session}.\n\n{}", if logoff { "encerrar" } else { "desconectar" }, error.message()))
}

#[derive(Clone, Copy, PartialEq)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

/// Inicia, para ou reinicia um serviço, esperando a mudança de estado.
/// Pode demorar: chamar fora da thread da interface.
pub fn control_service(name: &str, action: ServiceAction) -> Result<(), String> {
    const ACCESS: u32 = 0x0010 | 0x0020 | 0x0004; // iniciar, parar, consultar estado
    const STOPPED: u32 = 1;
    const RUNNING: u32 = 4;
    let failure = |what: &str, error: windows::core::Error| format!("{what} \"{name}\": {}", error.message());
    unsafe {
        let manager = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(|e| failure("Não foi possível abrir", e))?;
        let service = OpenServiceW(manager, PCWSTR(wide(name).as_ptr()), ACCESS);
        let _ = CloseServiceHandle(manager);
        let service = service.map_err(|e| failure("Não foi possível abrir o serviço", e))?;
        // Espera até 20 s o serviço chegar ao estado pedido.
        let wait = |wanted: u32| {
            for _ in 0..100 {
                let mut status = SERVICE_STATUS::default();
                if QueryServiceStatus(service, &mut status).is_err() || status.dwCurrentState.0 == wanted {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            false
        };
        let mut result = Ok(());
        if action != ServiceAction::Start {
            let mut status = SERVICE_STATUS::default();
            result = ControlService(service, SERVICE_CONTROL_STOP, &mut status).map_err(|e| failure("Não foi possível parar o serviço", e));
            if result.is_ok() && !wait(STOPPED) {
                result = Err(format!("O serviço \"{name}\" não parou a tempo."));
            }
        }
        if result.is_ok() && action != ServiceAction::Stop {
            result = StartServiceW(service, None).map_err(|e| failure("Não foi possível iniciar o serviço", e));
            if result.is_ok() && !wait(RUNNING) {
                result = Err(format!("O serviço \"{name}\" não iniciou a tempo."));
            }
        }
        let _ = CloseServiceHandle(service);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_arvore_lateral_tem_todas_as_abas() {
        let mut inside: Vec<usize> = BRANCHES.iter().flat_map(|(_, sections)| sections.iter().copied()).collect();
        let mut tabs = NAVIGATION.to_vec();
        inside.sort_unstable();
        tabs.sort_unstable();
        assert_eq!(inside, tabs);
    }

    #[test]
    fn niveis_das_execucoes_automaticas() {
        let steps = |key: &str, name: &str| -> Vec<String> {
            let row = Row { key: key.to_string(), cells: vec![name.to_string()], ..Default::default() };
            divide(8, &row).into_iter().map(|step| step.name).collect()
        };
        assert_eq!(steps("task|x|tarefa|\\Microsoft\\Windows\\Defrag\\ScheduledDefrag", ""), ["Microsoft\\Windows", "Defrag"]);
        assert_eq!(steps("task|x|tarefa|\\Microsoft\\WindowsX\\y", ""), ["Microsoft\\WindowsX"]);
        assert_eq!(steps("task|x|tarefa|\\Microsoft\\Windows\\y", ""), ["Microsoft\\Windows"]);
        assert_eq!(steps("task|x2|tarefa|\\Microsoft\\Windows\\y", ""), ["Microsoft\\Windows"], "a segunda ação fica junto da primeira");
        assert!(steps("task|x|tarefa|\\Atualizar", "").is_empty());
        assert_eq!(steps("fixo||x|y", "Barra de ferramentas: Nome"), ["Barras de ferramentas"]);
        assert_eq!(tell_apart(vec!["A".into(), "B".into(), "A".into()]), ["A", "B", "A (2)"]);
    }

    fn multi(parts: &[&str]) -> Vec<u8> {
        let mut units: Vec<u16> = Vec::new();
        for part in parts {
            units.extend(part.encode_utf16());
            units.push(0);
        }
        units.push(0);
        units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
    }

    #[test]
    fn multi_sz_vira_lista_sem_vazios() {
        assert_eq!(reg_list(7, &multi(&["autocheck autochk *", "outro"])), ["autocheck autochk *", "outro"]);
        assert!(reg_list(7, &multi(&[])).is_empty());
    }

    #[test]
    fn texto_simples_vira_lista_de_um() {
        let data: Vec<u8> = "msv1_0\0".encode_utf16().flat_map(|unit| unit.to_le_bytes()).collect();
        assert_eq!(reg_list(1, &data), ["msv1_0"]);
        // Outros tipos (binário, número) não são texto.
        assert!(reg_list(4, &[1, 0, 0, 0]).is_empty());
    }
}
