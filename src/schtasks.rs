//! Tarefas agendadas do Windows, lidas pela API COM do Agendador de Tarefas 2.0
//! (`ITaskService`).
//!
//! O módulo é autocontido: inicializa o COM por conta própria em cada chamada e
//! não depende de mais nada do programa. Nenhuma função daqui entra em pânico
//! com dados vindos do sistema — tudo o que falha vira campo vazio ou `Err`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{
    RPC_E_CHANGED_MODE, SYSTEMTIME, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::TaskScheduler::{
    IAction, IComHandlerAction, IExecAction, IRegisteredTask, ISessionStateChangeTrigger,
    ITaskDefinition, ITaskFolder, ITaskService, ITrigger, TASK_ACTION_COM_HANDLER,
    TASK_ACTION_EXEC, TASK_ACTION_SEND_EMAIL, TASK_ACTION_SHOW_MESSAGE, TASK_ACTION_TYPE,
    TASK_CONSOLE_CONNECT, TASK_CONSOLE_DISCONNECT, TASK_ENUM_HIDDEN, TASK_REMOTE_CONNECT,
    TASK_REMOTE_DISCONNECT, TASK_SESSION_LOCK, TASK_SESSION_STATE_CHANGE_TYPE,
    TASK_SESSION_UNLOCK, TASK_STATE, TASK_STATE_DISABLED, TASK_STATE_QUEUED, TASK_STATE_READY,
    TASK_STATE_RUNNING, TASK_STATE_UNKNOWN, TASK_TRIGGER_BOOT, TASK_TRIGGER_CUSTOM_TRIGGER_01,
    TASK_TRIGGER_DAILY, TASK_TRIGGER_EVENT, TASK_TRIGGER_IDLE, TASK_TRIGGER_LOGON,
    TASK_TRIGGER_MONTHLY, TASK_TRIGGER_MONTHLYDOW, TASK_TRIGGER_REGISTRATION,
    TASK_TRIGGER_SESSION_STATE_CHANGE, TASK_TRIGGER_TIME, TASK_TRIGGER_TYPE2,
    TASK_TRIGGER_WEEKLY, TaskScheduler,
};
use windows::Win32::System::Variant::{VARIANT, VT_I4, VariantTimeToSystemTime};
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::core::{BSTR, Error, Interface, PCWSTR};

/// Uma tarefa agendada, já com os textos prontos para exibição.
#[derive(Clone, Debug, Default)]
#[allow(dead_code)] // nem todo campo é mostrado
pub struct Task {
    /// Caminho completo, por exemplo `\Microsoft\Windows\Defrag\ScheduledDefrag`.
    pub path: String,
    /// Último componente do caminho.
    pub name: String,
    pub enabled: bool,
    /// "Pronta", "Em execução", "Desativada", "Na fila" ou "Desconhecido".
    pub state: String,
    /// Primeira ação de execução (caminho e argumentos, como estão na tarefa);
    /// "Manipulador COM {clsid}" para ação de manipulador COM; vazio se não houver.
    pub command: String,
    /// Executável da primeira ação de execução, com as variáveis de ambiente
    /// expandidas e sem aspas (serve para buscar o ícone); vazio se não houver.
    pub exe: String,
    pub author: String,
    /// Resumo dos tipos de gatilho, separados por "; "; vazio se não houver.
    pub triggers: String,
    /// "dd/mm/aaaa hh:mm:ss" no horário local; vazio se a tarefa nunca rodou.
    pub last_run: String,
    /// Mesmo formato; vazio se não há próxima execução.
    pub next_run: String,
    pub hidden: bool,
}

/// Todas as tarefas de todas as pastas, recursivamente, incluindo as ocultas.
///
/// Pode ser chamada de qualquer thread: inicializa o COM (MTA) e o encerra
/// depois que todos os objetos COM foram liberados. Se a thread já estiver em
/// outro modelo de apartamento (`RPC_E_CHANGED_MODE`), segue em frente usando
/// o COM que já existe, sem encerrá-lo.
pub fn list() -> Result<Vec<Task>, String> {
    let _com = ComGuard::new()?;
    // Todos os objetos COM vivem dentro de `list_all`; quando ela retorna só
    // sobram `String`s, e aí sim o guarda acima pode encerrar o COM.
    list_all()
}

/// Ativa ou desativa uma tarefa pelo caminho completo.
pub fn set_enabled(path: &str, enabled: bool) -> Result<(), String> {
    let path = path.trim();
    if path.is_empty() || path == "\\" {
        return Err("Caminho de tarefa inválido.".to_string());
    }
    let _com = ComGuard::new()?;
    set_enabled_inner(path, enabled)
}

// ---------------------------------------------------------------------------
// COM
// ---------------------------------------------------------------------------

/// Inicialização do COM equilibrada: o `CoUninitialize` só é chamado quando o
/// `CoInitializeEx` desta chamada realmente contou (S_OK ou S_FALSE).
struct ComGuard {
    uninit: bool,
}

impl ComGuard {
    fn new() -> Result<Self, String> {
        // SAFETY: chamada simples da API; o par com CoUninitialize fica no Drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self { uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            // A thread já é STA: o COM está utilizável, mas não é nosso para encerrar.
            Ok(Self { uninit: false })
        } else {
            Err(format!(
                "Não foi possível inicializar o COM (0x{:08X}).",
                hr.0 as u32
            ))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: equilibra o CoInitializeEx bem-sucedido de `new`.
            unsafe { CoUninitialize() };
        }
    }
}

/// Mensagem de erro em português com o HRESULT em hexadecimal.
fn describe(context: &str, error: &Error) -> String {
    let code = error.code().0 as u32;
    let message = error.message();
    let message = message.trim();
    if message.is_empty() {
        format!("{context} (0x{code:08X}).")
    } else {
        format!("{context}: {message} (0x{code:08X})")
    }
}

/// VARIANT com um inteiro (índice de coleção). Não precisa de `VariantClear`:
/// não carrega nenhum recurso.
fn variant_i32(value: i32) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: a VARIANT zerada é VT_EMPTY; só escrevemos campos sem ponteiros.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_I4;
        inner.Anonymous.lVal = value;
    }
    variant
}

/// Conecta ao serviço do Agendador de Tarefas da máquina local, com o usuário atual.
fn connect() -> Result<ITaskService, String> {
    // SAFETY: COM já inicializado pelo chamador; as VARIANTs vazias são VT_EMPTY.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| describe("Não foi possível criar o serviço do Agendador de Tarefas", &e))?;
        let empty = VARIANT::default();
        service
            .Connect(&empty, &empty, &empty, &empty)
            .map_err(|e| describe("Não foi possível conectar ao Agendador de Tarefas", &e))?;
        Ok(service)
    }
}

fn root_folder(service: &ITaskService) -> Result<ITaskFolder, String> {
    // SAFETY: chamada COM com BSTR válida.
    unsafe { service.GetFolder(&BSTR::from("\\")) }
        .map_err(|e| describe("Não foi possível abrir a pasta raiz das tarefas", &e))
}

fn bstr_to_string(value: &BSTR) -> String {
    String::from_utf16_lossy(value)
}

/// Lê uma propriedade de texto que a API devolve por parâmetro de saída.
fn out_string(read: impl FnOnce(*mut BSTR) -> windows::core::Result<()>) -> String {
    let mut value = BSTR::new();
    match read(&mut value) {
        Ok(()) => bstr_to_string(&value),
        Err(_) => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Listagem
// ---------------------------------------------------------------------------

/// Limite de segurança para coleções devolvidas pelo sistema.
const MAX_ITEMS: i32 = 100_000;
/// Limite de gatilhos/ações examinados por tarefa.
const MAX_PARTS: i32 = 256;

fn list_all() -> Result<Vec<Task>, String> {
    let service = connect()?;
    let root = root_folder(&service)?;
    let mut context = Context::new();
    let mut tasks = Vec::new();

    // Percurso em profundidade sem recursão: a pilha guarda as pastas a visitar.
    let mut pending = vec![root];
    while let Some(folder) = pending.pop() {
        // SAFETY: chamadas COM em objetos válidos; cada falha é tratada.
        unsafe {
            let folder_path = folder.Path().map(|p| bstr_to_string(&p)).unwrap_or_default();

            // Tarefas da pasta (a pasta pode negar a leitura: então só é pulada).
            if let Ok(collection) = folder.GetTasks(TASK_ENUM_HIDDEN.0) {
                let count = collection.Count().unwrap_or(0).clamp(0, MAX_ITEMS);
                for index in 1..=count {
                    if let Ok(task) = collection.get_Item(&variant_i32(index)) {
                        let task = read_task(&task, &folder_path, &mut context);
                        if !task.path.is_empty() {
                            tasks.push(task);
                        }
                    }
                }
            }

            // Subpastas; as que não abrem simplesmente não aparecem.
            if let Ok(collection) = folder.GetFolders(0) {
                let count = collection.Count().unwrap_or(0).clamp(0, MAX_ITEMS);
                for index in 1..=count {
                    if let Ok(sub) = collection.get_Item(&variant_i32(index)) {
                        pending.push(sub);
                    }
                }
            }
        }
    }

    tasks.sort_by_cached_key(|task| task.path.to_lowercase());
    Ok(tasks)
}

/// Monta uma `Task` a partir da tarefa registrada. Nunca falha: o que não puder
/// ser lido (definição com acesso negado, XML malformado) fica vazio.
fn read_task(task: &IRegisteredTask, folder_path: &str, context: &mut Context) -> Task {
    let mut out = Task::default();
    // SAFETY: chamadas COM em objeto válido; todo erro é tratado.
    unsafe {
        out.name = task.Name().map(|v| bstr_to_string(&v)).unwrap_or_default();
        out.path = task.Path().map(|v| bstr_to_string(&v)).unwrap_or_default();
        if out.path.is_empty() && !out.name.is_empty() {
            out.path = format!("{}\\{}", folder_path.trim_end_matches('\\'), out.name);
        }
        if out.name.is_empty() {
            out.name = out.path.rsplit('\\').next().unwrap_or_default().to_string();
        }

        let state = task.State().unwrap_or(TASK_STATE_UNKNOWN);
        out.state = state_text(state).to_string();
        out.enabled = match task.Enabled() {
            Ok(value) => value != VARIANT_FALSE,
            Err(_) => state != TASK_STATE_DISABLED && state != TASK_STATE_UNKNOWN,
        };
        out.last_run = task.LastRunTime().map(format_date).unwrap_or_default();
        out.next_run = task.NextRunTime().map(format_date).unwrap_or_default();

        if let Ok(definition) = task.Definition() {
            read_definition(&definition, &mut out, context);
        }
    }
    out
}

/// Preenche o que vem da definição da tarefa; cada parte é independente das outras.
fn read_definition(definition: &ITaskDefinition, out: &mut Task, context: &mut Context) {
    // SAFETY: chamadas COM em objeto válido; todo erro é tratado.
    unsafe {
        if let Ok(info) = definition.RegistrationInfo() {
            let author = out_string(|p| info.Author(p));
            out.author = context.resolve_indirect(&author);
        }

        if let Ok(settings) = definition.Settings() {
            let mut hidden = VARIANT_BOOL::default();
            if settings.Hidden(&mut hidden).is_ok() {
                out.hidden = hidden != VARIANT_FALSE;
            }
        }

        if let Ok(triggers) = definition.Triggers() {
            let mut count = 0;
            if triggers.Count(&mut count).is_ok() {
                let mut names: Vec<&'static str> = Vec::new();
                for index in 1..=count.clamp(0, MAX_PARTS) {
                    if let Ok(trigger) = triggers.get_Item(index) {
                        let name = trigger_text(&trigger);
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
                out.triggers = names.join("; ");
            }
        }

        if let Ok(actions) = definition.Actions() {
            let mut count = 0;
            if actions.Count(&mut count).is_ok() {
                // A primeira ação de execução tem preferência; sem nenhuma,
                // vale a descrição da primeira ação de outro tipo.
                let mut fallback = String::new();
                for index in 1..=count.clamp(0, MAX_PARTS) {
                    let Ok(action) = actions.get_Item(index) else {
                        continue;
                    };
                    let mut kind = TASK_ACTION_TYPE::default();
                    if action.Type(&mut kind).is_err() {
                        continue;
                    }
                    if kind == TASK_ACTION_EXEC {
                        if let Some((command, exe)) = exec_action(&action, context) {
                            out.command = command;
                            out.exe = exe;
                            break;
                        }
                    } else if fallback.is_empty() {
                        fallback = other_action_text(&action, kind);
                    }
                }
                if out.command.is_empty() {
                    out.command = fallback;
                }
            }
        }
    }
}

/// Comando (como está escrito na tarefa) e executável resolvido de uma ação de execução.
fn exec_action(action: &IAction, context: &Context) -> Option<(String, String)> {
    let exec = action.cast::<IExecAction>().ok()?;
    // SAFETY: chamadas COM em objeto válido.
    let (path, arguments) = unsafe {
        (
            out_string(|p| exec.Path(p)),
            out_string(|p| exec.Arguments(p)),
        )
    };
    let path = path.trim();
    let arguments = arguments.trim();
    if path.is_empty() && arguments.is_empty() {
        return None;
    }
    let command = if arguments.is_empty() {
        path.to_string()
    } else if path.is_empty() {
        arguments.to_string()
    } else {
        format!("{path} {arguments}")
    };
    Some((command, context.resolve_exe(path)))
}

/// Descrição de uma ação que não é de execução.
fn other_action_text(action: &IAction, kind: TASK_ACTION_TYPE) -> String {
    if kind == TASK_ACTION_COM_HANDLER {
        let class_id = action
            .cast::<IComHandlerAction>()
            .map(|handler| {
                // SAFETY: chamada COM em objeto válido.
                unsafe { out_string(|p| handler.ClassId(p)) }
            })
            .unwrap_or_default();
        let class_id = class_id.trim().trim_start_matches('{').trim_end_matches('}');
        if class_id.is_empty() {
            "Manipulador COM".to_string()
        } else {
            format!("Manipulador COM {{{class_id}}}")
        }
    } else if kind == TASK_ACTION_SEND_EMAIL {
        "Enviar e-mail".to_string()
    } else if kind == TASK_ACTION_SHOW_MESSAGE {
        "Exibir mensagem".to_string()
    } else {
        String::new()
    }
}

fn state_text(state: TASK_STATE) -> &'static str {
    if state == TASK_STATE_READY {
        "Pronta"
    } else if state == TASK_STATE_RUNNING {
        "Em execução"
    } else if state == TASK_STATE_DISABLED {
        "Desativada"
    } else if state == TASK_STATE_QUEUED {
        "Na fila"
    } else {
        "Desconhecido"
    }
}

fn trigger_text(trigger: &ITrigger) -> &'static str {
    let mut kind = TASK_TRIGGER_TYPE2::default();
    // SAFETY: chamada COM em objeto válido.
    if unsafe { trigger.Type(&mut kind) }.is_err() {
        return "Desconhecido";
    }
    if kind == TASK_TRIGGER_EVENT {
        "Em um evento"
    } else if kind == TASK_TRIGGER_TIME {
        "Uma vez"
    } else if kind == TASK_TRIGGER_DAILY {
        "Diariamente"
    } else if kind == TASK_TRIGGER_WEEKLY {
        "Semanalmente"
    } else if kind == TASK_TRIGGER_MONTHLY || kind == TASK_TRIGGER_MONTHLYDOW {
        "Mensalmente"
    } else if kind == TASK_TRIGGER_IDLE {
        "Quando ocioso"
    } else if kind == TASK_TRIGGER_REGISTRATION {
        "Ao registrar"
    } else if kind == TASK_TRIGGER_BOOT {
        "Na inicialização"
    } else if kind == TASK_TRIGGER_LOGON {
        "Ao fazer logon"
    } else if kind == TASK_TRIGGER_SESSION_STATE_CHANGE {
        session_trigger_text(trigger)
    } else if kind == TASK_TRIGGER_CUSTOM_TRIGGER_01 {
        "Personalizado"
    } else {
        "Desconhecido"
    }
}

fn session_trigger_text(trigger: &ITrigger) -> &'static str {
    const GENERIC: &str = "Ao mudar o estado da sessão";
    let Ok(session) = trigger.cast::<ISessionStateChangeTrigger>() else {
        return GENERIC;
    };
    let mut change = TASK_SESSION_STATE_CHANGE_TYPE::default();
    // SAFETY: chamada COM em objeto válido.
    if unsafe { session.StateChange(&mut change) }.is_err() {
        return GENERIC;
    }
    if change == TASK_CONSOLE_CONNECT || change == TASK_REMOTE_CONNECT {
        "Ao conectar à sessão"
    } else if change == TASK_CONSOLE_DISCONNECT || change == TASK_REMOTE_DISCONNECT {
        "Ao desconectar da sessão"
    } else if change == TASK_SESSION_LOCK {
        "Ao bloquear a sessão"
    } else if change == TASK_SESSION_UNLOCK {
        "Ao desbloquear a sessão"
    } else {
        GENERIC
    }
}

/// Converte a data OLE (já em horário local) em "dd/mm/aaaa hh:mm:ss".
///
/// O Agendador usa 30/12/1899 (zero) para "sem próxima execução" e 30/11/1999
/// para "nunca rodou"; como a API é de 2006, qualquer data anterior a 2000
/// significa "não há".
fn format_date(date: f64) -> String {
    const FIRST_VALID: f64 = 36526.0; // 01/01/2000
    if !date.is_finite() || date < FIRST_VALID {
        return String::new();
    }
    let mut time = SYSTEMTIME::default();
    // SAFETY: ponteiro de saída válido.
    if unsafe { VariantTimeToSystemTime(date, &mut time) } == 0 {
        return String::new();
    }
    format!(
        "{:02}/{:02}/{:04} {:02}:{:02}:{:02}",
        time.wDay, time.wMonth, time.wYear, time.wHour, time.wMinute, time.wSecond
    )
}

// ---------------------------------------------------------------------------
// Textos indiretos e localização do executável
// ---------------------------------------------------------------------------

/// Dados reaproveitados entre as tarefas de uma mesma listagem.
struct Context {
    /// Pastas onde procurar executáveis escritos sem caminho.
    search_dirs: Vec<PathBuf>,
    /// Textos indiretos ("$(@arquivo.dll,-101)") já resolvidos.
    indirect: HashMap<String, String>,
}

impl Context {
    fn new() -> Self {
        // Mesma ordem prática do sistema: System32, pasta do Windows e o PATH.
        let mut search_dirs = Vec::new();
        if let Some(root) = std::env::var_os("SystemRoot") {
            let root = PathBuf::from(root);
            search_dirs.push(root.join("System32"));
            search_dirs.push(root);
        }
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                // Só pastas locais e absolutas: nada de rede nem de pasta atual.
                let usable = dir.is_absolute() && !is_network_path(&dir.to_string_lossy());
                if usable && !search_dirs.contains(&dir) {
                    search_dirs.push(dir);
                }
            }
        }
        Self {
            search_dirs,
            indirect: HashMap::new(),
        }
    }

    /// Resolve textos no formato "$(@%SystemRoot%\system32\x.dll,-101)", usados
    /// pelas tarefas do Windows no autor. Outros textos voltam como vieram.
    fn resolve_indirect(&mut self, text: &str) -> String {
        let text = text.trim();
        let Some(source) = text
            .strip_prefix("$(")
            .and_then(|rest| rest.strip_suffix(')'))
            .filter(|inner| inner.starts_with('@'))
        else {
            return text.to_string();
        };
        if let Some(known) = self.indirect.get(text) {
            return known.clone();
        }
        let wide = to_wide(source);
        let mut buffer = [0u16; 512];
        // SAFETY: origem terminada em zero e buffer de saída com tamanho correto.
        let loaded = unsafe { SHLoadIndirectString(PCWSTR(wide.as_ptr()), &mut buffer, None) };
        let resolved = match loaded {
            Ok(()) => {
                let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
                let value = String::from_utf16_lossy(&buffer[..end]);
                if value.trim().is_empty() {
                    text.to_string()
                } else {
                    value.trim().to_string()
                }
            }
            Err(_) => text.to_string(),
        };
        self.indirect.insert(text.to_string(), resolved.clone());
        resolved
    }

    /// Executável de uma ação: expande variáveis de ambiente, tira as aspas e,
    /// quando o arquivo é encontrado, devolve o caminho completo dele. Se não
    /// for encontrado, devolve o texto expandido e sem aspas mesmo assim.
    fn resolve_exe(&self, raw: &str) -> String {
        let expanded = expand_environment(raw.trim());
        let text = expanded.trim();
        if text.is_empty() {
            return String::new();
        }
        let quoted = text.starts_with('"');
        let candidate = match text.strip_prefix('"') {
            Some(rest) => rest.split('"').next().unwrap_or(rest),
            None => text,
        }
        .trim();
        if candidate.is_empty() {
            return String::new();
        }
        if is_network_path(candidate) {
            // Não consulta a rede só para conferir um caminho: pode travar por
            // muito tempo se o servidor não responder.
            return candidate.to_string();
        }
        if let Some(found) = self.locate(candidate) {
            return found;
        }
        if !quoted {
            // Caminho sem aspas com argumentos colados ("C:\a b\x.exe /y"):
            // testa os prefixos terminados em espaço, como faz o CreateProcess.
            for (index, _) in candidate.match_indices(' ') {
                let prefix = candidate[..index].trim_end();
                if !prefix.is_empty()
                    && let Some(found) = self.locate(prefix)
                {
                    return found;
                }
            }
        }
        candidate.to_string()
    }

    /// Procura o arquivo: caminho absoluto direto, relativo nas pastas de busca.
    fn locate(&self, candidate: &str) -> Option<String> {
        let path = Path::new(candidate);
        if path.is_absolute() {
            return existing_file(path);
        }
        // Caminhos com unidade mas sem raiz ("C:x.exe") ou só com raiz ("\x.exe")
        // dependem da pasta atual; não vale a pena adivinhar.
        if path.has_root() || candidate.contains(':') {
            return None;
        }
        self.search_dirs
            .iter()
            .find_map(|dir| existing_file(&dir.join(path)))
    }
}

/// Caminho UNC (`\\servidor\pasta` ou `\\?\UNC\...`), que exigiria acesso à rede.
fn is_network_path(path: &str) -> bool {
    let path = path.replace('/', "\\");
    if !path.starts_with("\\\\") {
        return false;
    }
    let upper = path.to_uppercase();
    // `\\?\C:\...` e `\\.\...` são locais; `\\?\UNC\...` é rede.
    if upper.starts_with("\\\\?\\") || upper.starts_with("\\\\.\\") {
        return upper.starts_with("\\\\?\\UNC\\");
    }
    true
}

/// O arquivo como está ou com ".exe" quando veio sem extensão.
fn existing_file(path: &Path) -> Option<String> {
    if path.is_file() {
        return Some(path.to_string_lossy().into_owned());
    }
    if path.extension().is_none() {
        let mut with_extension = path.as_os_str().to_os_string();
        with_extension.push(".exe");
        let with_extension = PathBuf::from(with_extension);
        if with_extension.is_file() {
            return Some(with_extension.to_string_lossy().into_owned());
        }
    }
    None
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .take_while(|&c| c != 0)
        .chain(std::iter::once(0))
        .collect()
}

/// Expande "%VARIAVEL%" com o ambiente deste processo.
fn expand_environment(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let source = to_wide(text);
    let mut buffer = vec![0u16; 520];
    for _ in 0..2 {
        // SAFETY: origem terminada em zero; o tamanho do buffer vai junto com ele.
        let needed =
            unsafe { ExpandEnvironmentStringsW(PCWSTR(source.as_ptr()), Some(&mut buffer)) }
                as usize;
        if needed == 0 {
            break;
        }
        if needed <= buffer.len() {
            let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
            return String::from_utf16_lossy(&buffer[..end]);
        }
        buffer = vec![0u16; needed + 1];
    }
    text.to_string()
}

// ---------------------------------------------------------------------------
// Ativar / desativar
// ---------------------------------------------------------------------------

fn set_enabled_inner(path: &str, enabled: bool) -> Result<(), String> {
    let service = connect()?;
    let root = root_folder(&service)?;
    // SAFETY: chamadas COM em objetos válidos.
    unsafe {
        let task = root
            .GetTask(&BSTR::from(path))
            .map_err(|e| describe(&format!("Não foi possível abrir a tarefa \"{path}\""), &e))?;
        let value = if enabled { VARIANT_TRUE } else { VARIANT_FALSE };
        task.SetEnabled(value).map_err(|e| {
            let action = if enabled { "ativar" } else { "desativar" };
            describe(&format!("Não foi possível {action} a tarefa \"{path}\""), &e)
        })
    }
}
