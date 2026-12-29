//! As páginas: o que cada lista mostra e de onde vem.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::aw;
use crate::config::{folder_of, name_of};
use crate::reg::Key;
use crate::sensors::Sensors;
use crate::sys::{self, Sys, snapshot, u16_at, u32_at, windows};
use crate::text::*;
use crate::win::*;
pub use crate::windowlist::{area_of, class_of, pid_of, title, windows_open};

pub struct Column {
    pub name: &'static str,
    /// Em pontos de uma tela comum (96 por polegada).
    pub width: i32,
    pub right: bool,
    /// Aparece sem que a pessoa peça.
    pub shown: bool,
}

const fn col(name: &'static str, width: i32) -> Column {
    Column { name, width, right: false, shown: true }
}
const fn num(name: &'static str, width: i32) -> Column {
    Column { name, width, right: true, shown: true }
}
const fn more(column: Column) -> Column {
    Column { shown: false, ..column }
}

pub struct Page {
    /// O nome gravado nas opções.
    pub key: &'static str,
    pub name: &'static str,
    /// O ramo dela na árvore lateral (`BRANCHES`).
    pub branch: usize,
    /// De quantos em quantos segundos se relê; 0 = só quando a pessoa pede.
    pub every: u32,
    /// A coluna por que a lista começa ordenada (negativo: na ordem em que vem).
    pub sort: i32,
    pub columns: &'static [Column],
}

pub const TASKS: usize = 0;
pub const PROCESSES: usize = 1;
pub const MODULES: usize = 2;
pub const CHARTS: usize = 3;
pub const USAGE: usize = 4;
pub const NETWORK: usize = 5;
pub const HARDWARE: usize = 6;
pub const GPU: usize = 7;
pub const DISKS: usize = 8;
pub const SENSORS: usize = 9;
pub const SERVICES: usize = 10;
pub const DRIVERS: usize = 11;
pub const CONNECTIONS: usize = 12;
pub const WINDOWS: usize = 13;
pub const AUTORUNS: usize = 14;
pub const UNINSTALL: usize = 15;
pub const USERS: usize = 16;
pub const INFO: usize = 17;
pub const HISTORY: usize = 18;
pub const FILES: usize = 19;
/// A coluna "Seu limite" dos Sensores: um clique nela o define.
pub const LIMIT: usize = 5;

/// Os ramos da árvore lateral, os mesmos do programa principal.
pub const BRANCHES: [&str; 3] = ["Programas", "Monitoramento", "Sistema"];

/// Os assuntos das colunas de Processos, no menu delas: o nome e as posições.
pub const SUBJECTS: [(&str, &[usize]); 6] = [
    ("Processo", &[0, 1, 8, 42, 16, 41, 20, 38, 11, 39, 40, 45, 61, 56, 57, 68, 69, 70]),
    ("Arquivo", &[6, 7, 14, 19, 15, 43, 44, 58, 59, 55, 71, 72]),
    ("Segurança", &[5, 12, 47, 48, 54, 53, 60, 62, 73]),
    ("Processador", &[2, 63, 9, 30, 29, 13, 35, 46, 4, 37, 36, 52, 66, 67]),
    ("Memória", &[3, 64, 21, 10, 22, 28, 23, 24, 25, 50, 26, 51, 27, 49, 65]),
    ("E/S", &[17, 18, 34, 31, 32, 33]),
];

pub static PAGES: [Page; 20] = [
    Page {
        key: "tasks",
        name: "Tarefas",
        branch: 0,
        every: 1,
        sort: 0,
        columns: &[
            col("Tarefa", 330),
            col("Estado", 110),
            col("Nome da imagem", 120),
            num("PID", 80),
            more(col("Nome de classe", 150)),
            more(col("Situação", 120)),
            more(col("Tamanho e posição", 150)),
            more(num("Vinculação", 80)),
            more(num("Janelas filhas", 60)),
            more(num("Thread", 80)),
            more(col("Janela dona", 160)),
            more(num("Monitor", 60)),
            more(col("Texto", 70)),
            more(col("Estilo", 220)),
            more(col("Detalhes", 220)),
            more(col("Programas dentro dela", 160)),
            more(num("Ordem na tela", 60)),
            more(col("Área interna", 90)),
            more(num("Tempo de resposta", 90)),
            col("Em uso pela última vez", 120),
            col("Tempo em uso", 80),
            more(num("Vezes em uso", 60)),
            more(col("Controle com o teclado", 120)),
            more(col("Idioma do teclado", 120)),
            more(col("Módulo da janela", 220)),
            more(col("Área de trabalho à parte", 110)),
            more(col("Tecla de atalho", 100)),
            more(col("Nome da empresa", 130)),
            more(col("Descrição", 180)),
            more(col("Usuário", 90)),
            more(col("Caminho", 260)),
            more(col("Linha de comando", 260)),
            more(col("Assinatura", 100)),
            more(col("Signatário", 160)),
            num("CPU", 50),
            num("Memória (K)", 80),
        ],
    },
    Page {
        key: "processes",
        name: "Processos",
        branch: 0,
        every: 1,
        sort: 0,
        columns: &[
            col("Nome da imagem", 190),
            num("PID", 80),
            num("CPU", 60),
            num("Mem usada (K)", 100),
            num("Threads", 60),
            col("Usuário", 90),
            col("Descrição", 180),
            col("Caminho", 260),
            more(num("PID do pai", 80)),
            more(num("Tempo CPU", 80)),
            more(num("Tam. VM (K)", 90)),
            more(num("Identificadores", 80)),
            more(num("Sessão", 60)),
            more(col("Prioridade", 90)),
            more(col("Nome da empresa", 140)),
            more(col("Linha de comando", 260)),
            more(col("Horário de inicialização", 130)),
            more(num("Dados lidos E/S (K)", 90)),
            more(num("Dados gravados E/S (K)", 90)),
            more(col("Versão", 90)),
            more(col("Serviços", 160)),
            more(num("Pico de mem usada (K)", 90)),
            more(num("Pico de Tam. VM (K)", 90)),
            more(num("Espaço virtual (K)", 90)),
            more(num("Pico de espaço virtual (K)", 90)),
            more(num("Pool paginado (K)", 80)),
            more(num("Pool não paginado (K)", 80)),
            more(num("Falhas de páginas", 80)),
            more(num("Crescimento da memória (K)", 90)),
            more(num("Tempo privilegiado", 80)),
            more(num("Tempo do usuário", 80)),
            more(num("Leituras E/S", 80)),
            more(num("Gravações E/S", 80)),
            more(num("Outros E/S", 80)),
            more(num("Outros dados E/S (K)", 90)),
            more(num("Prioridade base", 60)),
            more(num("Trocas de contexto", 90)),
            more(num("Threads em execução", 70)),
            more(col("Estado", 80)),
            more(num("Objetos GDI", 60)),
            more(num("Objetos de usuário", 60)),
            more(num("Tempo ligado", 80)),
            more(col("Processo pai", 120)),
            more(col("Tipo de programa", 100)),
            more(col("Plataforma", 80)),
            more(col("Pasta de trabalho", 220)),
            more(col("Afinidade", 90)),
            more(col("Assinatura", 100)),
            more(col("Signatário", 160)),
            more(num("Falhas de página por segundo", 90)),
            more(num("Pico de pool paginado (K)", 90)),
            more(num("Pico de pool não paginado (K)", 90)),
            more(num("Trocas de contexto por segundo", 90)),
            more(col("DEP", 60)),
            more(col("Baixado da Internet", 110)),
            more(col("Modo de compatibilidade", 150)),
            more(num("Conexões abertas", 80)),
            more(num("Portas em escuta", 80)),
            more(col("Nome original do arquivo", 130)),
            more(col("Direitos autorais", 200)),
            more(col("Sendo depurado", 80)),
            more(col("Aberto pelo atalho", 220)),
            more(col("Em objeto de trabalho", 90)),
            more(num("CPU com os filhos", 120)),
            more(num("Mem usada com os filhos (K)", 170)),
            more(num("Mem usada (% da RAM)", 130)),
            more(num("Pico de uso de CPU", 120)),
            more(num("Sem usar a CPU há", 120)),
            more(num("Processos filhos", 110)),
            more(num("Janelas abertas", 110)),
            more(num("Módulos carregados", 130)),
            more(col("Arquivo no disco", 180)),
            more(col("Versão mínima do Windows", 160)),
            more(col("Conta com restrições", 130)),
        ],
    },
    Page {
        key: "modules",
        name: "Módulos",
        branch: 0,
        every: 0,
        sort: 0,
        columns: &[col("Nome da imagem", 140), col("Descrição", 180), col("Nome da empresa", 130), col("PIDs", 140), col("Caminho", 280), col("Versão", 90), num("Processos", 60), more(num("Base", 90)), more(num("Tamanho (K)", 80)), more(num("Modificado em", 130)), more(num("Usos", 60)), more(col("Assinatura", 100)), more(col("Signatário", 160)), more(col("Nome original do arquivo", 130)), more(col("Direitos autorais", 200)), more(col("Baixado da Internet", 110)), more(num("Compilado em", 130)), more(col("Versão mínima do Windows", 160))],
    },
    Page { key: "charts", name: "Performance", branch: 1, every: 1, sort: -1, columns: &[] },
    Page {
        key: "usage",
        name: "Uso por programa",
        branch: 1,
        every: 2,
        sort: -1,
        columns: &[
            col("Programa", 220),
            num("CPU média", 90),
            num("Tempo de CPU", 90),
            num("Maior uso de CPU", 100),
            num("Hora do máximo", 100),
            num("Maior memória (K)", 110),
            num("Lido", 90),
            num("Gravado", 90),
            more(num("Recebido", 95)),
            more(num("Enviado", 95)),
            num("Tempo aberto", 90),
            col("Caminho", 260),
            num("CPU agora", 80),
            num("Memória agora (K)", 110),
            num("Disco agora", 90),
            num("Uso do disco agora", 110),
            num("Parte da CPU usada", 120),
            more(num("Parte do disco", 95)),
            num("Uso do disco", 90),
            more(num("Parte da memória", 105)),
            col("Pesa mais em", 100),
            more(num("Média do disco", 95)),
            more(num("Maior taxa de disco", 110)),
            more(num("Hora da maior taxa de disco", 150)),
            more(num("Operações de E/S", 105)),
            more(num("Memória média (K)", 110)),
            more(num("Hora da maior memória", 130)),
            more(num("Falhas de páginas", 100)),
            more(num("Tempo privilegiado", 110)),
            more(num("Trocas de contexto por segundo", 170)),
            more(num("Vezes aberto", 90)),
            more(num("Cópias ao mesmo tempo", 130)),
            more(num("Parte do tempo aberto", 125)),
            more(num("Visto por último", 100)),
            num("Em uso", 90),
            more(num("Com a pessoa mexendo", 135)),
            more(num("Vezes em uso", 90)),
            more(num("Parte do tempo em uso", 125)),
            more(num("Máximo de threads", 110)),
            more(num("Máximo de identificadores", 140)),
            more(num("CPU frente ao costume", 130)),
            col("Observações", 220),
            more(col("Empresa", 150)),
            more(col("Descrição", 180)),
            more(num("PID", 60)),
            more(num("Visto desde", 100)),
        ],
    },
    Page { key: "network", name: "Rede", branch: 1, every: 1, sort: -1, columns: &[col("Item", 260), col("Valor", 170), col("Detalhes", 300)] },
    Page { key: "hardware", name: "Processador e placa-mãe", branch: 1, every: 1, sort: -1, columns: &[col("Item", 230), col("Valor", 200), col("Detalhes", 300)] },
    Page { key: "gpu", name: "GPU e DirectX", branch: 1, every: 2, sort: -1, columns: &[col("Item", 230), col("Valor", 220), col("Detalhes", 300)] },
    Page { key: "disks", name: "Discos", branch: 1, every: 2, sort: -1, columns: &[col("Item", 260), col("Valor", 150), col("Detalhes", 300)] },
    Page { key: "sensors", name: "Sensores", branch: 1, every: 1, sort: -1, columns: &[col("Sensor", 200), num("Agora", 90), num("Mínimo", 80), num("Médio", 80), num("Máximo", 80), num("Seu limite", 130), col("Detalhes", 200)] },
    Page {
        key: "services",
        name: "Serviços",
        branch: 2,
        every: 0,
        sort: 0,
        columns: &[
            col("Nome do serviço", 230),
            col("Estado", 80),
            col("Tipo de início", 90),
            col("Nome curto", 110),
            col("Linha de comando", 260),
            col("Descrição", 220),
            col("Nome da empresa", 130),
            num("PID", 60),
            col("Conta", 100),
            more(col("DLL", 220)),
            more(col("Se falhar", 180)),
            more(col("Versão", 90)),
            more(num("Modificado em", 130)),
            col("Código de saída", 180),
            more(num("Falhas registradas", 180)),
            more(col("Depende de", 160)),
            more(col("Dependentes", 160)),
            more(col("Se não iniciar", 160)),
            more(col("Grupo", 110)),
            more(col("Tipo de serviço", 140)),
            more(num("Configuração mudada em", 130)),
            col("Problema", 130),
            col("Detalhes", 240),
            more(num("Horário de inicialização", 130)),
            more(num("Tempo CPU", 80)),
            more(num("Mem usada (K)", 100)),
            more(col("Assinatura", 100)),
            more(col("Signatário", 160)),
            more(col("Nome do produto", 160)),
            more(num("No disco (K)", 80)),
            more(num("Threads", 60)),
            more(num("Identificadores", 80)),
            more(num("Tam. VM (K)", 90)),
            more(num("Dados lidos E/S (K)", 110)),
            more(num("Dados gravados E/S (K)", 120)),
            more(col("Portas em escuta", 160)),
            more(num("Conexões abertas", 100)),
            more(col("Aceita", 200)),
            more(col("Grupo de hospedagem", 120)),
            more(col("Quem mais pode mudar", 160)),
            more(col("Quem mais pode iniciar ou parar", 190)),
            more(col("Quem mais pode trocar o arquivo", 190)),
            more(col("Variáveis de ambiente", 160)),
            more(num("Última mudança de estado", 230)),
            more(num("Compilado em", 130)),
            more(col("Versão mínima do Windows", 160)),
            more(col("Nome original do arquivo", 130)),
            more(col("Direitos autorais", 200)),
        ],
    },
    Page {
        key: "drivers",
        name: "Drivers",
        branch: 2,
        every: 0,
        sort: 0,
        columns: &[
            col("Nome do driver", 210),
            col("Estado", 80),
            col("Tipo de início", 90),
            col("Nome curto", 110),
            col("Caminho", 260),
            col("Descrição", 180),
            col("Nome da empresa", 130),
            more(num("Base", 90)),
            more(num("Tamanho (K)", 70)),
            more(num("Ordem de carga", 60)),
            col("Versão", 90),
            more(num("Modificado em", 130)),
            more(col("Código de saída", 180)),
            more(num("Falhas registradas", 180)),
            more(col("Depende de", 160)),
            more(col("Dependentes", 160)),
            more(col("Se não iniciar", 160)),
            more(col("Grupo", 110)),
            more(col("Tipo de driver", 140)),
            more(num("Configuração mudada em", 130)),
            col("Problema", 130),
            col("Detalhes", 240),
            more(col("Assinatura", 100)),
            more(col("Signatário", 160)),
            more(col("Nome do produto", 160)),
            more(num("No disco (K)", 80)),
            more(col("Quem mais pode mudar", 160)),
            more(col("Quem mais pode iniciar ou parar", 190)),
            more(col("Quem mais pode trocar o arquivo", 190)),
            col("Modelo do driver", 110),
            col("Dispositivos que o usam", 220),
            more(col("Arquivo do pacote", 110)),
            more(num("Compilado em", 130)),
            more(col("Versão mínima do Windows", 160)),
            more(col("Nome original do arquivo", 130)),
            more(col("Direitos autorais", 200)),
            more(col("Fornecedor do driver", 140)),
            more(col("Barramento", 80)),
            more(col("Onde está", 180)),
            more(col("Ligado a", 180)),
            more(col("Filtros do dispositivo", 140)),
            more(col("Identificadores de hardware", 260)),
            more(col("Identificadores compatíveis", 260)),
            more(col("Driver escolhido por", 200)),
            more(col("Seção do pacote", 130)),
            more(col("Identificador do dispositivo", 260)),
            more(col("O que o dispositivo aceita", 220)),
            more(col("Energia", 100)),
            more(col("Acordar o computador", 120)),
            more(num("Pool não paginado (K)", 100)),
            more(num("Pool paginado (K)", 100)),
            more(num("Pedidos em aberto", 80)),
            more(num("Crescimento da memória (K)", 100)),
        ],
    },
    Page {
        key: "connections",
        name: "Conexões",
        branch: 0,
        every: 2,
        sort: -1,
        columns: &[
            col("Nome da imagem", 180),
            num("PID", 80),
            col("Tipo", 50),
            col("De", 110),
            num("Porta de origem", 70),
            col("Para", 110),
            num("Porta de destino", 70),
            col("Estado", 100),
            col("Serviço da porta", 90),
            col("Nome do destino", 180),
            col("Módulo", 120),
            num("Aberta em", 130),
            more(col("Sentido", 80)),
            more(col("Caminho", 260)),
            more(col("Usuário", 90)),
            more(col("Assinatura", 100)),
            more(col("Signatário", 160)),
            more(col("Nome da empresa", 130)),
            more(col("Linha de comando", 260)),
            col("Alcance", 110),
            col("Dono do endereço", 160),
            col("País do registro", 110),
            more(col("Rede do endereço", 160)),
            more(col("Endereço físico", 120)),
            col("Programa do outro lado", 130),
            col("Serviço RPC", 130),
            more(col("Placa de rede", 130)),
            more(num("Aberta há", 90)),
            more(col("Descrição", 180)),
            col("Firewall", 130),
            num("Vezes", 50),
            col("Última vez", 120),
            col("Observações", 260),
        ],
    },
    Page {
        key: "windows",
        name: "Janelas",
        branch: 0,
        every: 2,
        sort: 0,
        columns: &[
            col("Nome da janela", 260),
            col("Nome de classe", 150),
            col("Estado", 80),
            col("Nome da imagem", 120),
            num("PID", 80),
            col("Tamanho e posição", 150),
            more(num("Vinculação", 80)),
            more(num("Janelas filhas", 60)),
            more(num("Thread", 80)),
            more(col("Janela dona", 160)),
            more(num("Monitor", 60)),
            more(col("Texto", 70)),
            more(col("Estilo", 220)),
            more(col("Detalhes", 220)),
            more(col("Programas dentro dela", 160)),
            more(num("Ordem na tela", 60)),
            more(col("Área interna", 90)),
            more(num("Tempo de resposta", 90)),
            col("Em uso pela última vez", 120),
            col("Tempo em uso", 80),
            more(num("Vezes em uso", 60)),
            more(col("Controle com o teclado", 120)),
            more(col("Idioma do teclado", 120)),
            more(col("Módulo da janela", 220)),
            more(col("Área de trabalho à parte", 110)),
            more(col("Tecla de atalho", 100)),
            more(col("Nome da empresa", 130)),
            more(col("Descrição", 180)),
            more(col("Usuário", 90)),
            more(col("Caminho", 260)),
            more(col("Linha de comando", 260)),
            more(col("Assinatura", 100)),
            more(col("Signatário", 160)),
        ],
    },
    Page {
        key: "autoruns",
        name: "Execuções automáticas",
        branch: 2,
        every: 0,
        sort: -1,
        columns: &[col("Nome do valor", 230), col("Linha de comando", 300), col("Nome da empresa", 130), col("Descrição", 160), col("Detalhes", 220), more(col("Versão", 90)), more(num("Modificado em", 130)), col("Problema", 130), col("Em execução", 80), more(col("Assinatura", 100)), more(col("Signatário", 160)), more(col("Baixado da Internet", 110)), col("Observações", 240), more(num("Horário de inicialização", 130)), more(col("Depois do logon", 150)), more(num("Mem usada (K)", 100)), more(num("Tempo CPU", 80)), more(num("Visto pela primeira vez", 150)), more(col("Onde está registrado", 300)), more(col("Quem mais pode trocar o arquivo", 190)), more(num("No disco (K)", 80)), more(num("Compilado em", 130)), more(col("Versão mínima do Windows", 160)), more(col("Modo de compatibilidade", 160)), more(num("Usado pela última vez", 130))],
    },
    Page {
        key: "uninstall",
        name: "Desinstaladores",
        branch: 2,
        every: 0,
        sort: 0,
        columns: &[col("Nome do produto", 260), col("Nome da empresa", 140), col("Versão", 90), col("Linha de comando", 260), num("Instalado em", 130), num("Tamanho", 80), more(col("Pasta", 220)), more(col("Para quem", 110)), more(col("Tipo", 110)), more(col("Origem", 180)), more(col("Detalhes", 220)), num("Usado pela última vez", 130), more(num("Vezes aberto", 80)), more(num("Frequência de uso", 80))],
    },
    Page { key: "users", name: "Usuários", branch: 2, every: 0, sort: -1, columns: &[col("Usuário", 210), num("ID", 50), col("Estado", 110), col("Sessão", 100), col("Nome do cliente", 100), col("Domínio", 100), num("Logon em", 130), col("Detalhes", 320)] },
    Page { key: "info", name: "Informações adicionais", branch: 2, every: 0, sort: -1, columns: &[col("Item", 220), col("Valor", 260), col("Detalhes", 320)] },
    Page { key: "history", name: "Histórico", branch: 2, every: 1, sort: -1, columns: &[col("Tempo", 130), col("Evento", 130), col("Nome da imagem", 240), num("PID", 80), col("Caminho", 300), col("Detalhes", 220)] },
    Page {
        key: "files",
        name: "Arquivos abertos",
        branch: 0,
        every: 0,
        sort: 0,
        columns: &[col("Nome da imagem", 130), num("PID", 60), col("Tipo", 120), col("Caminho", 340), col("Acesso", 120), num("Tamanho (K)", 80), more(num("Posição (K)", 80)), more(num("Identificador", 80)), more(num("Modificado em", 130)), more(col("Situação", 170)),
            more(col("Nome da empresa", 130)), more(col("Descrição do programa", 180)), more(col("Usuário", 90)), more(col("Linha de comando", 260)), more(col("Arquivo do programa", 260)), more(col("Serviços do processo", 160)), more(col("Assinatura", 100)), more(col("Signatário", 160)),
            more(num("Cópias do identificador", 80)), more(col("Marcas do identificador", 180)), col("Também aberto por", 160), col("Bloqueio", 170), col("Quem bloqueia", 130),
            more(col("Modo de abertura", 160)), more(col("Atributos do arquivo", 130)), more(num("Arquivo criado em", 130)), more(num("Último acesso ao arquivo", 130)), more(num("Espaço em disco (K)", 90)), more(num("Nomes que ele tem", 70)), more(col("Nome do arquivo", 160)), more(col("Extensão", 70)), more(col("Unidade", 70))],
    },
];

#[derive(Clone, PartialEq, Default)]
pub struct Cell {
    pub text: String,
    /// Por onde se ordena, quando o texto não serve.
    pub number: Option<i64>,
}

/// O que uma linha representa, para os comandos do menu.
#[derive(Clone, PartialEq, Default)]
pub enum Target {
    #[default]
    Nothing,
    Service(String),
    /// Um valor do registro: raiz, chave e nome.
    Value(H, String, String),
    File(String),
    Session(u32),
    Connection([u32; 5]),
    /// Um programa de 16 bits: o processo que o hospeda e o número da tarefa.
    Task16(u32, u32),
    /// Um identificador de outro programa: o PID, o número e o objeto a que ele leva.
    Handle(u32, u32, u32),
    /// Um arquivo daqui que outro computador abriu: o número dele e o caminho.
    Remote(u32, String),
    Sensor(String),
}

/// Se a linha é só um nó da árvore, que some na lista corrida.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Node {
    #[default]
    No,
    /// Fica no lugar em que a página o pôs, qualquer que seja a ordem.
    Fixed,
    /// Vai para onde a ordem mandar.
    Loose,
}

#[derive(Clone, PartialEq, Default)]
pub struct Row {
    /// Identifica a linha entre uma leitura e outra.
    pub key: String,
    /// A linha de cima na árvore.
    pub parent: Option<String>,
    pub node: Node,
    /// O nó é um aparelho debaixo do seu tipo: a lista o destaca.
    pub device: bool,
    pub cells: Vec<Cell>,
    /// O arquivo que dá o ícone.
    pub path: String,
    pub pid: u32,
    pub window: H,
    /// A linha de comando, onde ela é o que interessa.
    pub command: String,
    pub target: Target,
}

pub fn t(text: impl ToString) -> Cell {
    Cell { text: text.to_string(), number: None }
}
pub fn n(value: impl TryInto<i64>) -> Cell {
    let value = value.try_into().unwrap_or(i64::MAX);
    Cell { text: thousands(value.max(0) as u64), number: Some(value) }
}
/// Um número de identificação, sem separador de milhar. Os do Windows 95 são
/// endereços embaralhados: em hexadecimal, como todo mundo os mostra.
pub fn id(value: u32) -> Cell {
    Cell { text: if windows().nt { value.to_string() } else { format!("{value:08X}") }, number: Some(value as i64) }
}
pub fn valued(text: String, value: impl TryInto<i64>) -> Cell {
    Cell { text, number: value.try_into().ok() }
}
pub fn maybe<V>(value: Option<V>, make: impl FnOnce(V) -> Cell) -> Cell {
    value.map_or(Cell { text: "-".to_string(), number: Some(-1) }, make)
}

/// Uma data (`FILETIME`), que se ordena pelo que ela é.
pub fn when(time: Option<u64>) -> Cell {
    time.filter(|time| *time != 0).map_or_else(Cell::default, |time| valued(moment(time), time))
}
/// O aviso de que o arquivo de uma linha não existe; só se foi possível olhar.
pub fn missing(path: &str) -> String {
    if sys::at_hand(path) && sys::stamp_of(path).is_none() { tr("Arquivo não encontrado") } else { String::new() }
}

/// O grupo a que as linhas seguintes pertencem.
pub fn group(name: String, columns: usize) -> Row {
    let mut cells = vec![Cell::default(); columns];
    cells[0].text = name.clone();
    Row { key: name, cells, node: Node::Fixed, ..Row::default() }
}

/// Uma linha só, dizendo por que não há mais nada.
pub fn message(text: &str, columns: usize) -> Vec<Row> {
    vec![Row { node: Node::No, ..group(tr(text), columns) }]
}

/// Um nível a mais na árvore: as linhas de mesmo nome (o que `name` diz) ficam
/// sob um nó, dentro de onde já estavam. Quem está sozinho não ganha nó, e um
/// nó com tudo dentro não existe: só gastaria uma linha e um recuo. Com `places`,
/// os nomes têm ordem certa; sem, são os programas e as empresas.
fn divide(rows: &mut Vec<Row>, places: &[&str], name: impl Fn(&Row) -> String) {
    // O nó de cima, o nome e quantas linhas, na ordem em que apareceram.
    let mut found: Vec<(Option<String>, String, usize)> = Vec::new();
    let at = |found: &[(Option<String>, String, usize)], row: &Row, name: &str| found.iter().position(|(up, known, _)| known == name && *up == row.parent);
    for row in rows.iter().filter(|row| row.node == Node::No) {
        let own = name(row);
        match at(&found, row, &own) {
            Some(i) => found[i].2 += 1,
            None => found.push((row.parent.clone(), own, 1)),
        }
    }
    let kept = |i: usize| {
        let (up, name, count) = &found[i];
        let alone = found.iter().filter(|(other, ..)| other == up).count() < 2;
        !name.is_empty() && !alone && *count > 1
    };
    let key = |up: &Option<String>, name: &str| format!("{}\t{name}", up.as_deref().unwrap_or(""));
    for row in rows.iter_mut().filter(|row| row.node == Node::No) {
        let own = name(row);
        if let Some(i) = at(&found, row, &own).filter(|&i| kept(i)) {
            row.parent = Some(key(&found[i].0, &own));
        }
    }
    let columns = rows.first().map_or(1, |row| row.cells.len());
    let mut nodes: Vec<usize> = (0..found.len()).filter(|&i| kept(i)).collect();
    nodes.sort_by_key(|&i| places.iter().position(|place| tr(place) == found[i].1));
    let node = if places.is_empty() { Node::Loose } else { Node::Fixed };
    rows.extend(nodes.into_iter().map(|i| {
        let (up, name, _) = &found[i];
        Row { key: key(up, name), parent: up.clone(), node, ..group(name.clone(), columns) }
    }));
}

/// Os níveis que cada página ganha pelo que as linhas dizem, como no programa
/// principal: o programa dono, a empresa, o estado, o dia.
fn arrange(page: usize, rows: &mut Vec<Row>) {
    let cell = |column: usize| move |row: &Row| row.cells.get(column).map_or(String::new(), |cell| cell.text.clone());
    match page {
        TASKS | MODULES => divide(rows, &[], cell(2)),
        CONNECTIONS => {
            divide(rows, &crate::connections::SUBJECTS, |row| tr(crate::connections::subject(row)));
            divide(rows, &[], |row| if row.key.starts_with("reserved") { String::new() } else { cell(0)(row) });
        }
        FILES => {
            divide(rows, &crate::handles::SUBJECTS, |row| if row.key == "nota" { String::new() } else { tr(crate::handles::subject(row)) });
            divide(rows, &[], |row| if row.key == "nota" { String::new() } else { cell(0)(row) });
        }
        WINDOWS => {
            divide(rows, &crate::windowlist::SUBJECTS, |row| tr(crate::windowlist::subject(row)));
            divide(rows, &[], cell(3));
        }
        UNINSTALL => {
            divide(rows, &["Programas", "Atualizações"], |row| tr(if row.cells.get(8).is_none_or(|cell| cell.text.is_empty()) { "Programas" } else { "Atualizações" }));
            divide(rows, &[], cell(1));
        }
        SERVICES | DRIVERS => {
            if page == DRIVERS {
                divide(rows, &crate::drivers::SUBJECTS, |row| tr(crate::drivers::subject(row)));
                // Os dispositivos e os pacotes, pela classe; as etiquetas pequenas, à parte.
                divide(rows, &[], crate::drivers::part);
            }
            divide(rows, &["Iniciados", "Parados"], |row| match row.cells.get(1).map_or("", |cell| cell.text.as_str()) {
                _ if page == DRIVERS && crate::drivers::subject(row) != crate::drivers::SUBJECTS[1] => String::new(),
                "" => String::new(),
                state => tr(if state == tr("Parado") || state == tr("Parado com erro") { "Parados" } else { "Iniciados" }),
            });
            divide(rows, &START, cell(2));
        }
        // Cada dia é um nó, do mais novo para o mais antigo: a ordem das linhas.
        HISTORY => {
            divide(rows, &[], |row| row.cells[0].text.split(' ').next().unwrap_or("").to_string());
            rows.iter_mut().filter(|row| row.node == Node::Loose).for_each(|row| row.node = Node::Fixed);
        }
        _ => {}
    }
}

/// Onde fica uma coluna: as que chegaram depois aparecem junto das que combinam com elas, e
/// não no fim. As outras páginas seguem a ordem da lista.
pub fn place_of(page: usize, column: usize) -> usize {
    const USAGE_ORDER: [usize; 46] = [0, 12, 13, 14, 15, 20, 1, 16, 2, 3, 4, 40, 28, 29, 5, 26, 25, 19, 27, 6, 7, 18, 17, 21, 22, 23, 24, 8, 9, 34, 35, 36, 37, 10, 32, 30, 31, 33, 45, 38, 39, 41, 42, 43, 44, 11];
    if page == USAGE { USAGE_ORDER.iter().position(|own| *own == column).unwrap_or(column) } else { column }
}

/// As páginas lidas noutra linha de execução (veja `fetch.rs`).
pub fn apart(page: usize) -> bool {
    matches!(page, MODULES | SERVICES | DRIVERS | AUTORUNS | UNINSTALL | USERS | INFO | FILES)
}

/// Uma delas, ou a parte demorada dela. Não toca no estado do programa.
pub fn gather(page: usize, part: usize, pids: &[u32]) -> Vec<Row> {
    let mut rows = match page {
        MODULES => modules(pids),
        SERVICES => crate::services::rows(page),
        DRIVERS => crate::drivers::complete(crate::services::rows(page)),
        AUTORUNS => crate::autoruns::rows(),
        UNINSTALL => uninstallers(),
        USERS => crate::users::rows(),
        INFO => crate::info::rows(part),
        FILES => crate::handles::rows(),
        _ => Vec::new(),
    };
    arrange(page, &mut rows);
    rows
}

pub fn load(page: usize, sys: &mut Sys, sensors: &Sensors, bits: bool) -> Vec<Row> {
    let mut rows = match page {
        TASKS => crate::windowlist::tasks(sys),
        PROCESSES => processes(sys),
        USAGE => crate::usage::rows(sys),
        NETWORK => crate::network::rows(sys, bits),
        SENSORS => sensors.rows(),
        DISKS => sys.disks.rows(),
        HARDWARE => sys.hardware.rows(crate::hardware::Load {
            pace: sys.pace,
            shares: sys.shares,
            waiting: sys.processes.iter().map(|p| p.waiting).sum(),
            objects: sys.objects(),
            cpu: sys.cpu, cores: &sys.cores, used: sys.ram_used_k, total: sys.ram_total_k, logical: sys.processors, board: &sensors.board_now() }),
        CONNECTIONS => crate::connections::rows(sys),
        WINDOWS => crate::windowlist::rows(sys),
        HISTORY => history(sys, sys.noted),
        GPU => sys.gpu.rows(),
        _ => Vec::new(),
    };
    arrange(page, &mut rows);
    rows
}

// --- Processos e módulos -------------------------------------------------------------------

pub fn process_key(pid: u32) -> String {
    format!("{pid:X}")
}

/// Os processadores de uma máscara: "0, 1". Com um só no computador, não há o que dizer.
pub fn processors(mask: u32, all: u32) -> String {
    let every = if all >= 32 { u32::MAX } else { (1 << all) - 1 };
    match all {
        0 | 1 => String::new(),
        _ if mask & every == every => tr("Todos"),
        _ => (0..32).filter(|bit| mask >> bit & 1 != 0).map(|bit| bit.to_string()).collect::<Vec<_>>().join(", "),
    }
}

/// "Sim", "Não" ou "-" onde não se sabe.
pub fn yes_no(value: Option<bool>) -> Cell {
    t(value.map_or("-".to_string(), |on| tr(if on { "Sim" } else { "Não" })))
}

/// Os programas do Windows 3.1, que o NT abre todos dentro de um processo só: cada um numa
/// linha, sob o dele.
fn old_programs(p: &sys::Process) -> Vec<Row> {
    let one = |(task, name, path): (u32, String, String)| {
        let file = sys::file(&path);
        let mut cells = vec![Cell::default(); PAGES[PROCESSES].columns.len()];
        let shown = if path.is_empty() { name } else { name_of(&path).to_string() };
        for (at, cell) in [(0, t(shown)), (5, t(&p.info.user)), (6, t(file.description)), (7, t(&path)), (14, t(file.company)), (19, t(file.version)), (42, t(&p.name)), (43, t(tr("Janelas"))), (44, t(tr("16 bits"))), (58, t(file.original)), (59, t(file.copyright))] {
            cells[at] = cell;
        }
        Row { key: format!("{}|{task:X}", process_key(p.pid)), parent: Some(process_key(p.pid)), cells, path, target: Target::Task16(p.pid, task), ..Row::default() }
    };
    sys::old_programs(p.pid).into_iter().map(one).collect()
}

/// O processador e a memória (K) de cada processo somados aos dos que ele abriu, e aos dos que
/// estes abriram.
fn families(list: &[sys::Process]) -> Vec<(u32, (u64, u64))> {
    // Pai que abriu depois do filho é outro processo com o número reaproveitado.
    let above = |p: &sys::Process| list.iter().position(|other| other.pid == p.parent && other.pid != p.pid && other.started <= p.started);
    let parents: Vec<Option<usize>> = list.iter().map(above).collect();
    let mut sums: Vec<(u32, (u64, u64))> = list.iter().map(|p| (p.pid, (0, 0))).collect();
    for (own, p) in list.iter().enumerate() {
        let (mut at, mut seen) = (Some(own), Vec::new());
        while let Some(here) = at {
            let sum = &mut sums[here].1;
            *sum = (sum.0 + u64::from(p.cpu.unwrap_or(0)), sum.1 + u64::from(p.memory_k));
            seen.push(here);
            // Sem a hora de cada um, dois podem se dizer pai um do outro.
            at = parents[here].filter(|next| !seen.contains(next));
        }
    }
    sums
}

/// Uma contagem em que zero não se escreve.
fn few(count: usize) -> Cell {
    if count == 0 { valued(String::new(), 0) } else { n(count) }
}

/// De quem são as janelas da barra de tarefas, uma vez por janela.
fn task_owners() -> Vec<u32> {
    let shown = |&window: &H| unsafe { IsWindowVisible(window) != 0 && GetWindow(window, 4) == 0 } && !title(window).is_empty();
    windows_open().into_iter().filter(shown).map(pid_of).collect()
}

/// O arquivo de que o processo foi aberto ainda é o que está lá?
pub fn on_disk(p: &sys::Process) -> &'static str {
    // Sem a hora em que ele abriu (o 95 e o 98) não há com o que comparar.
    if p.started == 0 || !sys::at_hand(&p.info.path) {
        return "";
    }
    disk_state(sys::stamp_of(&p.info.path).map(|(modified, _)| modified), p.started)
}

fn disk_state(modified: Option<u64>, opened: u64) -> &'static str {
    match modified {
        None => "Apagado depois de aberto",
        // Quem é gravado e aberto em seguida fica com as horas coladas; o FAT as arredonda.
        Some(at) if at > opened + 30_000_000 => "Trocado depois de aberto",
        Some(_) => "O mesmo",
    }
}

fn processes(sys: &mut Sys) -> Vec<Row> {
    let nt = windows().nt;
    let tick = unsafe { GetTickCount() }.max(1);
    if sys.hosts.0 == 0 || tick.wrapping_sub(sys.hosts.0) > 10_000 {
        sys.hosts = (tick, crate::services::hosts());
    }
    let sys = &*sys;
    let now = present();
    let wants = |column: usize| sys.wanted.contains(&column);
    let sockets = if wants(56) || wants(57) { crate::connections::counts() } else { None };
    let families = families(&sys.processes);
    let owners = if wants(69) { task_owners() } else { Vec::new() };
    let old: Vec<Row> = sys.processes.iter().filter(|p| nt && p.name.eq_ignore_ascii_case("ntvdm.exe")).flat_map(old_programs).collect();
    let mut rows: Vec<Row> = sys.processes
        .iter()
        .map(|p| {
            // O que só o NT conta, e o que só o 2000 em diante conta.
            let more = nt.then_some(&p.more);
            let calls = |at: usize| maybe(p.more.calls, |calls| n(calls[at]));
            let live = sys::live(p.pid);
            let objects = live.objects;
            let socket = |listening: bool| maybe(sockets.as_ref(), |list| {
                let count = list.iter().filter(|(pid, other)| *pid == p.pid && *other == listening).count();
                if count == 0 { valued(String::new(), 0) } else { n(count) }
            });
            // Pai que abriu depois do filho é outro processo com o número reaproveitado.
            let parent = sys.process(p.parent).filter(|above| above.pid != p.pid && above.started <= p.started);
            let info = &p.info;
            let whole = families.iter().find(|(pid, _)| *pid == p.pid).map(|(_, sum)| *sum);
            Row {
                key: process_key(p.pid),
                parent: parent.map(|above| process_key(above.pid)),
                cells: vec![
                    t(&p.name),
                    id(p.pid),
                    maybe(p.cpu, |v| Cell { text: if v == 0 { String::new() } else { tenths(v as u64) }, number: Some(v as i64) }),
                    n(p.memory_k),
                    n(p.threads),
                    t(&info.user),
                    t(&info.description),
                    t(&info.path),
                    id(p.parent),
                    maybe(p.time, |v| valued(duration(v / 10_000_000), v)),
                    maybe(p.private_k, n),
                    maybe(p.handles, n),
                    maybe(p.session, n),
                    t(tr(live.priority)),
                    t(&info.company),
                    t(&info.command),
                    if p.started == 0 { t("") } else { valued(moment(p.started), p.started) },
                    maybe(p.read, |v| n(v >> 10)),
                    maybe(p.written, |v| n(v >> 10)),
                    t(&info.version),
                    t(sys.hosts.1.iter().find(|(pid, _)| *pid == p.pid).map_or("", |(_, names)| names)),
                    maybe(more, |m| n(m.peak_k)),
                    maybe(more, |m| n(m.peak_private_k)),
                    maybe(more, |m| n(m.virtual_k)),
                    maybe(more, |m| n(m.peak_virtual_k)),
                    maybe(more, |m| n(m.paged_k)),
                    maybe(more, |m| n(m.nonpaged_k)),
                    maybe(more, |m| n(m.faults)),
                    maybe(p.first_k, |first| {
                        let grown = p.private_k.unwrap_or(p.memory_k) as i64 - first as i64;
                        valued(format!("{}{}", if grown < 0 { "-" } else if grown > 0 { "+" } else { "" }, thousands(grown.unsigned_abs())), grown)
                    }),
                    maybe(more, |m| valued(duration(m.kernel / 10_000_000), m.kernel)),
                    maybe(more, |m| valued(duration(m.user / 10_000_000), m.user)),
                    calls(0),
                    calls(1),
                    calls(2),
                    maybe(p.more.other, |v| n(v >> 10)),
                    maybe(more, |m| n(m.base)),
                    maybe(more, |m| n(m.switches)),
                    maybe(more, |m| n(m.running)),
                    t(if nt { tr(if p.more.suspended { "Suspenso" } else { "Executando" }) } else { String::new() }),
                    maybe(objects, |o| n(o[0])),
                    maybe(objects, |o| n(o[1])),
                    maybe(Some(p.started).filter(|at| *at != 0 && *at <= now), |at| valued(duration((now - at) / 10_000_000), now - at)),
                    t(parent.map_or("", |above| &above.name)),
                    t(tr(info.kind)),
                    t(tr(info.platform)),
                    t(if wants(45) { sys::Parameters::of(p.pid).folder } else { String::new() }),
                    t(live.affinity.map_or(String::new(), |mask| processors(mask, sys.processors))),
                    t(""),
                    t(""),
                    maybe(more, |m| n(m.fault_rate)),
                    maybe(more, |m| n(m.peak_paged_k)),
                    maybe(more, |m| n(m.peak_nonpaged_k)),
                    maybe(more, |m| n(m.switch_rate)),
                    yes_no(live.dep),
                    t(tr(info.downloaded)),
                    t(&info.compatibility),
                    socket(false),
                    socket(true),
                    t(&info.original),
                    t(&info.copyright),
                    yes_no(live.debugged),
                    t(&info.shortcut),
                    yes_no(live.in_job),
                    maybe(p.cpu.and(whole), |(cpu, _)| Cell { text: if cpu == 0 { String::new() } else { tenths(cpu) }, number: Some(cpu as i64) }),
                    maybe(whole, |(_, memory_k)| n(memory_k)),
                    maybe(Some(sys.ram_total_k).filter(|total| *total > 0), |total| {
                        let share = p.memory_k as u64 * 1000 / total as u64;
                        valued(tenths(share), share)
                    }),
                    maybe(p.cpu, |_| valued(if p.cpu_peak == 0 { String::new() } else { tenths(p.cpu_peak as u64) }, p.cpu_peak)),
                    maybe(p.time, |_| {
                        let idle = tick.wrapping_sub(p.active) / 1000;
                        valued(if idle < 5 { String::new() } else { duration(idle as u64) }, idle)
                    }),
                    few(sys.processes.iter().filter(|child| child.parent == p.pid && child.pid != p.pid && child.started >= p.started).count()),
                    few(owners.iter().filter(|owner| **owner == p.pid).count()),
                    if wants(70) { few(modules_of(p.pid).len()) } else { t("") },
                    t(if wants(71) { tr(on_disk(p)) } else { String::new() }),
                    Cell { number: Some(info.oldest.0 as i64 * 100 + info.oldest.1 as i64), ..t(crate::image::oldest_text(info.oldest)) },
                    yes_no(info.restricted),
                ],
                path: info.path.clone(),
                pid: p.pid,
                ..Row::default()
            }
        })
        .collect();
    rows.extend(old);
    rows
}

/// Um arquivo carregado por um processo, e onde. `uses` é de todos os processos, e só o 95,
/// o 98 e o Me contam.
pub struct Module {
    pub path: String,
    pub base: u32,
    pub size: u32,
    pub uses: Option<u32>,
}

/// Os arquivos carregados por um processo.
pub fn modules_of(pid: u32) -> Vec<Module> {
    let mut list = Vec::new();
    if !windows().nt {
        snapshot(8, pid, 548, Module32First, Module32Next, |entry| list.push(Module { path: from_page(&entry[288..]), base: u32_at(entry, 20), size: u32_at(entry, 24), uses: Some(u32_at(entry, 12)) }));
        return list;
    }
    unsafe {
        let process = OpenProcess(0x410, 0, pid);
        if process == 0 {
            return list;
        }
        let (mut handles, mut needed) = (vec![0; 1024], 0);
        if EnumProcessModules(process, handles.as_mut_ptr(), 4096, &mut needed) != 0 {
            for module in &handles[..(needed as usize / 4).min(1024)] {
                let path = read(260, |to, n| {
                    GetModuleFileNameExW(process, *module, to, n);
                });
                // A base, o tamanho e a entrada.
                let mut about = [0u32; 3];
                GetModuleInformation(process, *module, about.as_mut_ptr(), 12);
                list.push(Module { path: path.strip_prefix("\\??\\").unwrap_or(&path).to_string(), base: *module as u32, size: about[1], uses: None });
            }
        }
        CloseHandle(process);
    }
    list
}

fn modules(pids: &[u32]) -> Vec<Row> {
    let mut found: Vec<(String, Module, Vec<u32>)> = Vec::new();
    for &pid in pids {
        for module in modules_of(pid).into_iter().filter(|m| !m.path.is_empty()) {
            let key = module.path.to_uppercase();
            match found.binary_search_by(|(k, ..)| k.cmp(&key)) {
                Ok(at) => found[at].2.push(pid),
                Err(at) => found.insert(at, (key, module, vec![pid])),
            }
        }
    }
    found
        .into_iter()
        .map(|(key, module, pids)| {
            let file = sys::file(&module.path);
            let list = pids.iter().map(|pid| id(*pid).text).collect::<Vec<_>>().join(", ");
            let cells = vec![
                t(name_of(&module.path)),
                t(file.description),
                t(file.company),
                t(list),
                t(&module.path),
                t(file.version),
                n(pids.len()),
                valued(format!("0x{:08X}", module.base), module.base),
                n(module.size >> 10),
                when(file.modified),
                maybe(module.uses, n),
                t(""),
                t(""),
                t(file.original),
                t(file.copyright),
                t(tr(crate::image::downloaded(&module.path))),
                when(file.modified.and_then(|_| crate::image::built(&module.path))),
                t(if file.modified.is_some() { crate::image::oldest_text(crate::image::about(&module.path).1) } else { String::new() }),
            ];
            Row { key, cells, pid: pids[0], path: module.path, ..Row::default() }
        })
        .collect()
}

// --- Serviços e drivers ----------------------------------------------------------------------

pub const START: [&str; 5] = ["Boot", "Sistema", "Automático", "Manual", "Desativado"];

// --- Execuções automáticas e desinstaladores ----------------------------------------------------

/// O executável de uma linha de comando.
pub fn executable(command: &str) -> String {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    let lower = command.to_ascii_lowercase();
    let end = [".exe", ".sys", ".dll", ".com", ".bat", ".vxd", ".386", ".cmd", ".scr"].iter().filter_map(|e| lower.find(e).map(|at| at + 4)).min();
    let path = end.map_or(command.split(' ').next().unwrap_or(""), |end| &command[..end]);
    let path = &expand(path);
    let path = path.strip_prefix("\\??\\").unwrap_or(path);
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("\\systemroot\\") {
        return format!("{}{}", sys::windows_folder(), &path[11..]);
    }
    if lower.starts_with("system32\\") { format!("{}\\{path}", sys::windows_folder()) } else { path.to_string() }
}

/// Um programa pelo nome, procurado nas pastas de costume.
pub fn search(name: &str) -> String {
    if name.is_empty() || name.contains('\\') {
        return name.to_string();
    }
    let wanted = z(name);
    let found = read(260, |to, n| {
        let mut part = 0;
        aw!(SearchPathA / SearchPathW(0, wanted.ptr(), 0, n, to, &mut part));
    });
    if found.is_empty() { name.to_string() } else { found }
}

/// As linhas `chave=valor` de uma seção de um arquivo `.ini`.
pub fn ini_values(text: &str, section: &str) -> Vec<(String, String)> {
    let mut inside = false;
    let mut found = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[') {
            inside = name.trim_end_matches(']').eq_ignore_ascii_case(section);
        } else if let Some((key, value)) = line.split_once('=').filter(|_| inside) {
            found.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    found
}

/// Os arquivos de uma pasta, sem as subpastas.
pub fn files_in(folder: &str) -> Vec<String> {
    let mut list = Vec::new();
    let pattern = z(&format!("{folder}\\*"));
    let mut data = [0u32; 160];
    let at = data.as_mut_ptr() as *mut u8;
    let find = aw!(FindFirstFileA / FindFirstFileW(pattern.ptr(), at));
    if find == INVALID {
        return list;
    }
    loop {
        if data[0] & 0x10 == 0 {
            list.push(unz(unsafe { core::slice::from_raw_parts((data.as_ptr() as *const u16).add(22), 260) }));
        }
        if aw!(FindNextFileA / FindNextFileW(find, at)) == 0 {
            break;
        }
    }
    unsafe { FindClose(find) };
    list
}

/// A data que o instalador gravou: "20040414". Uns poucos escrevem no formato da região, que
/// não dá para saber qual é.
fn installed(text: &str) -> Option<[u16; 8]> {
    let digits = text.trim();
    let part = |from: usize, to: usize| digits.get(from..to).and_then(|part| part.parse::<u16>().ok());
    let (year, month, day) = (part(0, 4)?, part(4, 6)?, part(6, 8)?);
    (digits.len() == 8 && (1990..2100).contains(&year) && (1..13).contains(&month) && (1..32).contains(&day)).then_some([year, month, 0, day, 0, 0, 0, 0])
}

/// O que o tipo de uma atualização quer dizer; o que não se conhece fica como veio.
fn update_kind(kind: &str) -> String {
    match kind.replace(' ', "").to_ascii_lowercase().as_str() {
        "securityupdate" => tr("Atualização de segurança"),
        "servicepack" => tr("Service pack"),
        "" | "update" | "hotfix" | "updaterollup" => tr("Atualização"),
        _ => kind.to_string(),
    }
}

/// O desinstalador que não está mais no disco: "Remover" não teria o que abrir.
fn lost(command: &str, installer: bool) -> bool {
    // O do Windows Installer é ele mesmo, que sempre existe.
    let path = search(&executable(command));
    !installer && path.contains('\\') && !missing(&path).is_empty()
}

fn uninstallers() -> Vec<Row> {
    let used = crate::used::opened();
    let path = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    let mut rows = Vec::new();
    for root in [HKLM, HKCU] {
        let Some(key) = Key::open(root, path) else { continue };
        for name in key.keys() {
            let Some(entry) = Key::open(root, &format!("{path}\\{name}")) else { continue };
            let text = |value: &str| entry.text(value).unwrap_or_default();
            let (product, command) = (text("DisplayName"), text("UninstallString"));
            // `SystemComponent` é o pedaço de um programa que o Windows também não lista.
            if product.is_empty() || command.is_empty() || entry.number("SystemComponent") == Some(1) {
                continue;
            }
            // O que atualiza outro programa não é um programa.
            let (kind, above) = (text("ReleaseType"), text("ParentDisplayName"));
            let update = !kind.is_empty() || !text("ParentKeyName").is_empty();
            let date = installed(&text("InstallDate")).map_or_else(|| when(Some(entry.changed())), |day| valued(date(&day), file_time(&day)));
            let details = [(above.as_str(), "de {0}"), (&text("URLInfoAbout"), "{0}"), (&text("HelpLink"), "{0}"), (&text("HelpTelephone"), "{0}"), (&text("Contact"), "{0}"), (&text("Comments"), "{0}")];
            let mut seen: Vec<String> = Vec::new();
            for (value, phrase) in details {
                if !value.trim().is_empty() && !seen.iter().any(|known| known == value) {
                    seen.push(if phrase == "{0}" { value.to_string() } else { fill(phrase, &[value]) });
                }
            }
            if entry.number("WindowsInstaller") == Some(1) {
                seen.push("Windows Installer".to_string());
            }
            if entry.number("NoRemove") == Some(1) {
                seen.push(tr("não pode ser removido"));
            }
            let installer = entry.number("WindowsInstaller") == Some(1);
            if lost(&command, installer) {
                seen.insert(0, tr("o desinstalador não está mais no disco"));
            }
            let (cache, place) = (crate::used::installed(&name), text("InstallLocation"));
            // O que se mediu vale mais do que o instalador disse, e este mais do que o Windows estimou.
            let measured = crate::measure::folder(&place).and_then(|folder| crate::measure::known(&folder));
            let bytes = measured.or(entry.number("EstimatedSize").filter(|k| *k > 0).map(|k| (k as u64) << 10)).or(cache.size);
            let icon = text("DisplayIcon");
            let opened = [place.as_str(), crate::config::folder_of(icon.trim_matches('"')), crate::config::folder_of(&executable(&command))].into_iter().find_map(|folder| crate::used::within(&used, folder));
            let last = opened.map(|(_, last)| last).max(cache.last);
            rows.push(Row {
                key: format!("{root:X}{name}"),
                cells: vec![
                    t(product),
                    t(text("Publisher")),
                    t(text("DisplayVersion")),
                    t(&command),
                    date,
                    bytes.map_or_else(Cell::default, |bytes| valued(size(bytes), bytes)),
                    t(place),
                    t(tr(if root == HKLM { "todos os usuários" } else { "este usuário" })),
                    t(if update { update_kind(&kind) } else { String::new() }),
                    t(text("InstallSource")),
                    t(seen.join(" · ")),
                    when(last),
                    opened.map_or_else(Cell::default, |(times, _)| n(times)),
                    cache.frequency.map_or_else(Cell::default, n),
                ],
                path: search(&executable(&command)),
                command,
                ..Row::default()
            });
        }
    }
    rows
}

// --- Usuários -------------------------------------------------------------------------------------

pub fn user_name() -> String {
    read(256, |to, n| {
        let mut size = n;
        aw!(GetUserNameA / GetUserNameW(to, &mut size));
    })
}

pub fn computer_name() -> String {
    read(256, |to, n| {
        let mut size = n;
        aw!(GetComputerNameA / GetComputerNameW(to, &mut size));
    })
}

// --- Informações adicionais ---------------------------------------------------------------------------

pub fn region_text(kind: u32) -> String {
    let mut buffer = [0u8; 100];
    unsafe { GetLocaleInfoA(0x400, kind, buffer.as_mut_ptr(), 100) };
    from_page(&buffer)
}

pub struct Drive {
    pub letter: char,
    pub kind: &'static str,
    pub label: String,
    pub system: String,
    pub space: Option<(u64, u64)>,
}

pub fn drives() -> Vec<Drive> {
    let present = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| present >> i & 1 != 0)
        .map(|i| {
            let root = [b'A' + i, b':', b'\\', 0];
            let which = unsafe { GetDriveTypeA(root.as_ptr()) };
            let kind = match which {
                2 => "Removível",
                3 => "Disco local",
                4 => "Rede",
                5 => "CD-ROM",
                6 => "Disco em memória",
                _ => "Desconhecida",
            };
            let mut drive = Drive { letter: (b'A' + i) as char, kind, label: String::new(), system: String::new(), space: None };
            // Disquete e CD não: ligariam o motor só para dizer que estão vazios.
            if matches!(which, 3 | 6) {
                let (mut label, mut system, mut a, mut b, mut c) = ([0u16; 64], [0u16; 64], 0, 0, 0);
                unsafe { GetVolumeInformationA(root.as_ptr(), label.as_mut_ptr(), 128, &mut a, &mut b, &mut c, system.as_mut_ptr(), 128) };
                let bytes = |units: &[u16; 64]| from_page(&units.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<_>>());
                (drive.label, drive.system) = (bytes(&label), bytes(&system));
                drive.space = free_space(&root);
            }
            drive
        })
        .collect()
}

pub fn free_space(root: &[u8]) -> Option<(u64, u64)> {
    let (mut mine, mut total, mut free) = (0u64, 0u64, 0u64);
    unsafe {
        if GetDiskFreeSpaceExA(root.as_ptr(), &mut mine, &mut total, &mut free) != 0 {
            return Some((free, total));
        }
        let (mut sectors, mut bytes, mut open, mut all) = (0, 0, 0, 0);
        let cluster = |n: u32, sectors: u32, bytes: u32| n as u64 * sectors as u64 * bytes as u64;
        (GetDiskFreeSpaceA(root.as_ptr(), &mut sectors, &mut bytes, &mut open, &mut all) != 0).then(|| (cluster(open, sectors, bytes), cluster(all, sectors, bytes)))
    }
}

/// O que o programa viu, com o que o Windows anotou no meio (`noted`), do mais novo para o
/// mais antigo.
fn history(sys: &Sys, noted: bool) -> Vec<Row> {
    let row = |key: String, e: &sys::Event| Row {
            key,
            cells: vec![valued(format!("{} {}", date(&e.when), clock(&e.when)), file_time(&e.when)), t(tr(e.what)), t(&e.name), if e.pid == 0 { Cell::default() } else { id(e.pid) }, t(&e.path), t(&e.details)],
            path: e.path.clone(),
            ..Row::default()
    };
    let mut rows: Vec<Row> = sys.events.iter().enumerate().rev().map(|(i, e)| row(format!("{i}{}{}", e.pid, clock(&e.when)), e)).collect();
    if noted {
        crate::noted::with_all(|all| rows.extend(all.iter().map(|(at, e)| row(format!("log{at:X}{}", e.what), e))));
        rows.sort_by_key(|row| core::cmp::Reverse(row.cells[0].number));
    }
    rows
}

/// A pasta de um arquivo, se ele tiver uma.
pub fn folder(path: &str) -> Option<&str> {
    Some(folder_of(path)).filter(|f| !f.is_empty())
}

/// Dois bytes de um texto em ordem trocada, como os discos gravam os nomes.
pub fn swapped(data: &[u8], words: core::ops::Range<usize>) -> String {
    let bytes: Vec<u8> = words.flat_map(|w| u16_at(data, w * 2).to_be_bytes()).collect();
    from_page(&bytes).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windowlist::{covers, style_of};

    #[test]
    fn o_arquivo_ainda_e_o_mesmo() {
        assert_eq!([disk_state(None, 9), disk_state(Some(5), 9), disk_state(Some(40_000_000), 9)], ["Apagado depois de aberto", "O mesmo", "Trocado depois de aberto"]);
        assert!(few(0).text.is_empty() && few(3).text == "3");
    }

    #[test]
    fn cada_um_com_os_filhos() {
        let one = |pid, parent, cpu, memory_k| sys::Process { pid, parent, cpu: Some(cpu), memory_k, ..sys::Process::default() };
        let sums = families(&[one(1, 0, 10, 100), one(2, 1, 20, 200), one(3, 2, 30, 300), one(4, 99, 1, 1)]);
        assert_eq!(sums, [(1, (60, 600)), (2, (50, 500)), (3, (30, 300)), (4, (1, 1))]);
        // Dois que se dizem pai um do outro: cada um conta uma vez, e acaba.
        let sums = families(&[one(1, 2, 1, 1), one(2, 1, 2, 2), one(3, 1, 4, 4)]);
        assert_eq!(sums, [(1, (7, 7)), (2, (7, 7)), (3, (4, 4))]);
    }

    #[test]
    fn executavel_da_linha_de_comando() {
        assert_eq!(executable("\"C:\\Meus Programas\\a.exe\" /x"), "C:\\Meus Programas\\a.exe");
        assert_eq!(executable("C:\\Meus Programas\\a.EXE /x"), "C:\\Meus Programas\\a.EXE");
        assert_eq!(executable("internat.exe"), "internat.exe");
        assert_eq!(executable("scanregw /autorun"), "scanregw");
        assert!(executable("system32\\drivers\\a.sys").ends_with("\\system32\\drivers\\a.sys"));
        assert_eq!(executable(""), "");
    }

    #[test]
    fn niveis_pelo_que_as_linhas_dizem() {
        let row = |key: &str, owner: &str, state: &str| Row { key: key.to_string(), cells: vec![t(key), t(owner), t(state)], ..Row::default() };
        let shape = |rows: &[Row]| rows.iter().map(|r| format!("{}<{}", r.cells[0].text, r.parent.as_deref().unwrap_or("-").replace('\t', "/"))).collect::<Vec<_>>().join(" ");
        let owner = |row: &Row| row.cells[1].text.clone();
        let state = |row: &Row| row.cells[2].text.clone();
        let mut rows = vec![row("1", "a", ""), row("2", "b", ""), row("3", "a", ""), row("4", "", "")];
        divide(&mut rows, &[], owner);
        assert_eq!(shape(&rows), "1</a 2<- 3</a 4<- a<-", "só quem tem mais de uma linha");
        let mut rows = vec![row("1", "a", ""), row("2", "a", "")];
        divide(&mut rows, &[], owner);
        assert_eq!(shape(&rows), "1<- 2<-", "um nó com tudo dentro não diria nada");
        // Dois níveis: o segundo nasce dentro do primeiro.
        let mut rows = vec![row("1", "y", "s"), row("2", "x", "s"), row("3", "x", "r"), row("4", "x", "s")];
        divide(&mut rows, &["x", "y"], owner);
        divide(&mut rows, &["r", "s"], state);
        assert_eq!(shape(&rows), "1<- 2</x/s 3</x 4</x/s x<- s</x");
    }

    #[test]
    fn janelas_pelo_estilo_e_pelo_lugar() {
        let screen = Rect::new(0, 0, 640, 480);
        assert!(covers(&Rect::new(-1, 0, 640, 481), &screen) && !covers(&Rect::new(0, 0, 640, 450), &screen) && !covers(&screen, &Rect::default()));
        assert_eq!(style_of(0x14CF_0000, 0), ["barra de título", "borda que se arrasta", "menu de sistema", "botão de minimizar", "botão de maximizar"].map(tr).join(", "));
        assert_eq!(style_of(0x4000_0000, 0), tr("filha"));
        assert_eq!([processors(1, 1), processors(0b10, 2), processors(3, 2)], [String::new(), "1".to_string(), tr("Todos")]);
    }

    #[test]
    fn atualizacoes_e_desinstaladores() {
        assert_eq!([update_kind("Security Update"), update_kind("Hotfix"), update_kind("Outro")], [tr("Atualização de segurança"), tr("Atualização"), "Outro".into()]);
        assert!(lost("\"C:\\nao\\existe\\unins000.exe\" /x", false) && !lost("C:\\nao\\existe\\unins000.exe", true) && !lost("MsiExec.exe /X{1}", false));
    }

    #[test]
    fn data_do_instalador() {
        assert_eq!(installed("20040414").map(|d| (d[0], d[1], d[3])), Some((2004, 4, 14)));
        assert!(["", "4/14/2004", "20041399", "00000000", "2004-4-1"].iter().all(|text| installed(text).is_none()));
    }

    #[test]
    fn secao_de_ini() {
        let text = "[fontes]\r\nrun=nada\r\n[Windows]\r\nload=\r\nrun = a.exe\r\n[x]\r\nrun=b";
        assert_eq!(ini_values(text, "windows"), [("load".to_string(), String::new()), ("run".to_string(), "a.exe".to_string())]);
    }

    #[test]
    fn toda_coluna_de_processos_tem_um_assunto() {
        let mut all: Vec<usize> = SUBJECTS.iter().flat_map(|(_, inside)| inside.iter().copied()).collect();
        all.sort();
        assert_eq!(all, (0..PAGES[PROCESSES].columns.len()).collect::<Vec<_>>());
    }

    #[test]
    fn toda_pagina_responde_com_as_suas_colunas() {
        let (mut sys, mut sensors) = (Sys::new(), Sensors::new());
        sys.read_processes();
        sensors.update(&sys, &crate::config::Config::load(Some("Z:\\nao\\existe.ini".to_string())), true);
        let pids: Vec<u32> = sys.processes.iter().map(|p| p.pid).collect();
        for (i, page) in PAGES.iter().enumerate() {
            let rows = if apart(i) { [0, 1].into_iter().take(1 + (i == INFO) as usize).flat_map(|part| gather(i, part, &pids)).collect() } else { load(i, &mut sys, &sensors, false) };
            for row in rows {
                assert_eq!(row.cells.len(), page.columns.len(), "{}", page.name);
                // O que se lê noutra linha de execução, para conferir com os olhos.
                if apart(i) {
                    std::println!("{} | {}", page.name, row.cells.iter().map(|cell| cell.text.as_str()).collect::<Vec<_>>().join(" | "));
                }
            }
        }
        assert_eq!(PAGES[PROCESSES].key, "processes");
        assert_eq!(PAGES[USAGE].key, "usage");
        assert_eq!(PAGES[AUTORUNS].key, "autoruns");
        assert_eq!(PAGES[HISTORY].key, "history");
        assert_eq!(PAGES[INFO].key, "info");
        assert_eq!(PAGES[SENSORS].key, "sensors");
        assert_eq!(PAGES[DISKS].key, "disks");
        assert_eq!(PAGES[HARDWARE].key, "hardware");
        assert_eq!(PAGES[GPU].key, "gpu");
    }
}
