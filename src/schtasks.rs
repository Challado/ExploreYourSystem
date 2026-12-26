//! Tarefas agendadas do Windows, lidas pela API COM do Agendador de Tarefas 2.0
//! (`ITaskService`).
//!
//! O módulo inicializa o COM por conta própria em cada chamada. Nenhuma função daqui entra em pânico
//! com dados vindos do sistema — tudo o que falha vira campo vazio ou `Err`.

use std::collections::HashMap;

use windows::Win32::Foundation::{
    FILETIME, RPC_E_CHANGED_MODE, SYSTEMTIME, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE,
};
use windows::Win32::Globalization::GetLocaleInfoEx;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    IAction, IBootTrigger, IComHandlerAction, IDailyTrigger, IEmailAction, IEventTrigger,
    IExecAction, ILogonTrigger, IMonthlyTrigger, IRegisteredTask, IRegistrationTrigger,
    ISessionStateChangeTrigger, IShowMessageAction, ITaskDefinition, ITaskFolder, ITaskService,
    ITaskSettings, ITaskSettings3, ITimeTrigger, ITrigger, IWeeklyTrigger, TASK_ACTION_COM_HANDLER,
    TASK_ACTION_EXEC, TASK_ACTION_SEND_EMAIL, TASK_ACTION_SHOW_MESSAGE, TASK_ACTION_TYPE,
    TASK_CONSOLE_CONNECT, TASK_CONSOLE_DISCONNECT, TASK_ENUM_HIDDEN, TASK_INSTANCES_POLICY, TASK_LOGON_TYPE,
    TASK_REMOTE_CONNECT, TASK_REMOTE_DISCONNECT, TASK_RUNLEVEL_HIGHEST, TASK_RUNLEVEL_TYPE,
    TASK_SESSION_LOCK, TASK_SESSION_STATE_CHANGE_TYPE, TASK_SESSION_UNLOCK, TASK_STATE,
    TASK_STATE_DISABLED, TASK_STATE_QUEUED, TASK_STATE_READY, TASK_STATE_RUNNING,
    TASK_STATE_UNKNOWN, TASK_TRIGGER_BOOT, TASK_TRIGGER_CUSTOM_TRIGGER_01, TASK_TRIGGER_DAILY,
    TASK_TRIGGER_EVENT, TASK_TRIGGER_IDLE, TASK_TRIGGER_LOGON, TASK_TRIGGER_MONTHLY,
    TASK_TRIGGER_MONTHLYDOW, TASK_TRIGGER_REGISTRATION, TASK_TRIGGER_SESSION_STATE_CHANGE,
    TASK_TRIGGER_TIME, TASK_TRIGGER_TYPE2, TASK_TRIGGER_WEEKLY, TaskScheduler,
};
use windows::Win32::System::Time::SystemTimeToFileTime;
use windows::Win32::System::Variant::{VARIANT, VT_I4, VariantTimeToSystemTime};
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::core::{BSTR, Error, HRESULT, Interface, PCWSTR};

/// O que uma tarefa faz.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Roda um programa: o caminho, os argumentos e a pasta em que começa, como escritos.
    Run { path: String, arguments: String, folder: String },
    /// Chama uma classe COM: o CLSID, com chaves, e o dado passado a ela.
    Class { id: String, data: String },
    /// Manda um e-mail (para quem) ou mostra uma mensagem (qual): só até o Windows 7.
    Mail(String),
    Message(String),
}

/// Uma tarefa agendada, já com os textos prontos para exibição.
#[derive(Clone, Debug, Default)]
pub struct Task {
    /// Caminho completo, por exemplo `\Microsoft\Windows\Defrag\ScheduledDefrag`.
    pub path: String,
    pub enabled: bool,
    /// "Pronta", "Em execução", "Desativada", "Na fila" ou "Desconhecido".
    pub state: String,
    /// Tudo o que ela faz, na ordem.
    pub actions: Vec<Action>,
    pub author: String,
    /// O que o autor escreveu sobre ela.
    pub description: String,
    /// Os gatilhos, separados por "; "; vazio se não houver.
    pub triggers: String,
    /// "dd/mm/aaaa hh:mm:ss" no horário local; vazio se a tarefa nunca rodou.
    pub last_run: String,
    /// Mesmo formato; vazio se não há próxima execução.
    pub next_run: String,
    /// Como terminou a última vez.
    pub result: String,
    /// A conta em nome de quem roda.
    pub account: String,
    /// As condições e o resto da ficha, uma por item.
    pub details: Vec<String>,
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
    let mut context = Context::default();
    let mut tasks = Vec::new();
    let running = running(&service);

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
                        let mut task = read_task(&task, &folder_path, &mut context);
                        if let Some((pid, action)) = running.get(&task.path) {
                            task.details.insert(0, if action.is_empty() { format!("em execução no processo {pid}") } else { format!("em execução no processo {pid}: {action}") });
                        }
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

    let lasted = durations();
    for task in &mut tasks {
        if let Some(lasted) = lasted.get(&task.path.to_lowercase()) {
            task.details.push(format!("a última vez levou {}", crate::facts::lasted(*lasted)));
        }
    }
    tasks.sort_by_cached_key(|task| task.path.to_lowercase());
    Ok(tasks)
}

/// Quanto durou a última vez de cada tarefa, em milissegundos: só se alguém ligou o registro do
/// Agendador ("Habilitar Histórico de Todas as Tarefas"), que o Windows traz desligado.
fn durations() -> HashMap<String, u64> {
    const LOG: &str = "Microsoft-Windows-TaskScheduler/Operational";
    let events = crate::eventlog::query_within(LOG, "*[System[(EventID=100 or EventID=102)]]", 6000, std::time::Duration::from_secs(3));
    events.map_or_else(HashMap::new, |(events, _)| durations_from(&events))
}

/// Do mais novo para o mais antigo: o 102 é o fim de uma execução, e o 100, o começo dela.
fn durations_from(events: &[crate::eventlog::Event]) -> HashMap<String, u64> {
    let (mut ends, mut out): (HashMap<&str, i64>, HashMap<String, u64>) = Default::default();
    for event in events {
        let (task, run) = (event.get("TaskName").to_lowercase(), event.get("InstanceId"));
        if run.is_empty() || task.is_empty() {
            continue;
        }
        if event.id == 102 {
            ends.insert(run, event.time);
        } else if let Some(end) = ends.get(run).filter(|end| **end >= event.time) {
            out.entry(task).or_insert((end - event.time) as u64 / 10_000);
        }
    }
    out
}

/// As tarefas que estão rodando agora: o processo que as roda e a ação da vez.
fn running(service: &ITaskService) -> HashMap<String, (u32, String)> {
    let mut out = HashMap::new();
    // SAFETY: chamadas COM em objetos válidos; cada falha é tratada.
    unsafe {
        let Ok(collection) = service.GetRunningTasks(TASK_ENUM_HIDDEN.0) else { return out };
        for index in 1..=collection.Count().unwrap_or(0).clamp(0, MAX_ITEMS) {
            let Ok(task) = collection.get_Item(&variant_i32(index)) else { continue };
            let (Ok(path), Ok(pid)) = (task.Path(), task.EnginePID()) else { continue };
            if pid != 0 {
                out.insert(bstr_to_string(&path), (pid, task.CurrentAction().map(|action| bstr_to_string(&action)).unwrap_or_default()));
            }
        }
    }
    out
}

/// Monta uma `Task` a partir da tarefa registrada. Nunca falha: o que não puder
/// ser lido (definição com acesso negado, XML malformado) fica vazio.
fn read_task(task: &IRegisteredTask, folder_path: &str, context: &mut Context) -> Task {
    let mut out = Task::default();
    // SAFETY: chamadas COM em objeto válido; todo erro é tratado.
    unsafe {
        out.path = task.Path().map(|v| bstr_to_string(&v)).unwrap_or_default();
        if out.path.is_empty()
            && let Some(name) = task.Name().ok().map(|v| bstr_to_string(&v)).filter(|name| !name.is_empty())
        {
            out.path = format!("{}\\{name}", folder_path.trim_end_matches('\\'));
        }

        let state = task.State().unwrap_or(TASK_STATE_UNKNOWN);
        out.state = state_text(state).to_string();
        out.enabled = match task.Enabled() {
            Ok(value) => value != VARIANT_FALSE,
            Err(_) => state != TASK_STATE_DISABLED && state != TASK_STATE_UNKNOWN,
        };
        out.last_run = task.LastRunTime().map(format_date).unwrap_or_default();
        out.next_run = task.NextRunTime().map(format_date).unwrap_or_default();
        out.result = task.LastTaskResult().map(|code| result_text(code as u32)).unwrap_or_default();
        match task.NumberOfMissedRuns().unwrap_or(0) {
            ..1 => {}
            1 => out.details.push("perdeu 1 execução".to_string()),
            missed => out.details.push(format!("perdeu {missed} execuções")),
        }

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
        if let Ok(principal) = definition.Principal() {
            let (user, group) = (out_string(|p| principal.UserId(p)), out_string(|p| principal.GroupId(p)));
            let whose = if user.is_empty() { group } else { user };
            out.account = if whose.starts_with("S-1-") { crate::person::account(&whose) } else { whose };
            let mut logon = TASK_LOGON_TYPE::default();
            if principal.LogonType(&mut logon).is_ok() {
                out.details.extend(presence(logon.0).map(String::from));
            }
            let mut level = TASK_RUNLEVEL_TYPE::default();
            if principal.RunLevel(&mut level).is_ok() && level == TASK_RUNLEVEL_HIGHEST {
                out.details.push("com privilégios máximos".to_string());
            }
        }
        if let Ok(settings) = definition.Settings() {
            read_settings(&settings, out);
        }
        if let Ok(info) = definition.RegistrationInfo() {
            let author = out_string(|p| info.Author(p));
            out.author = context.resolve_indirect(&author);
            let description = out_string(|p| info.Description(p));
            out.description = context.resolve_indirect(&description).split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some((day, time)) = moment(&out_string(|p| info.Date(p))) {
                out.details.push(format!("criada em {day} {time}"));
            }
            let source = context.resolve_indirect(&out_string(|p| info.Source(p)));
            if !source.is_empty() {
                out.details.push(format!("origem: {source}"));
            }
        }

        if let Ok(triggers) = definition.Triggers() {
            let mut count = 0;
            let mut names: Vec<String> = Vec::new();
            if triggers.Count(&mut count).is_ok() {
                for index in 1..=count.clamp(0, MAX_PARTS) {
                    if let Ok(trigger) = triggers.get_Item(index) {
                        let name = trigger_text(&trigger);
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
            }
            if let Some(maintenance) = maintenance(definition) {
                names.push(maintenance);
            }
            out.triggers = names.join("; ");
        }

        if let Ok(actions) = definition.Actions() {
            let mut count = 0;
            if actions.Count(&mut count).is_ok() {
                for index in 1..=count.clamp(0, MAX_PARTS) {
                    out.actions.extend(actions.get_Item(index).ok().and_then(|action| read_action(&action)));
                }
            }
        }
    }
}

/// Se a tarefa precisa de alguém no computador para rodar.
fn presence(logon: i32) -> Option<&'static str> {
    Some(match logon {
        1 | 5 => "roda com ou sem alguém conectado",
        2 => "roda com ou sem alguém conectado, sem guardar a senha e por isso sem acesso à rede",
        3 => "só roda com a conta dela conectada",
        4 => "roda com a conta do grupo que estiver conectada",
        6 => "roda com a conta dela conectada ou, sem isso, com a senha guardada",
        _ => return None,
    })
}

/// O que ela chama de computador ocioso, e o que faz quando alguém volta a usá-lo.
fn idleness(least: Option<String>, patience: Option<String>, stops: bool, again: bool) -> Vec<String> {
    let mut out = Vec::new();
    out.extend(least.map(|least| format!("ocioso há pelo menos {least}")));
    out.extend(patience.map(|patience| format!("espera por isso até {patience}")));
    match (stops, again) {
        (true, true) => out.push("para quando ele volta a ser usado, e recomeça quando fica ocioso de novo".to_string()),
        (true, false) => out.push("para quando ele volta a ser usado".to_string()),
        _ => {}
    }
    out
}

/// Lê um sim ou não que a API devolve por parâmetro de saída.
fn flag(read: impl FnOnce(*mut VARIANT_BOOL) -> windows::core::Result<()>) -> bool {
    let mut value = VARIANT_FALSE;
    read(&mut value).is_ok() && value != VARIANT_FALSE
}

/// As condições em que a tarefa roda, e o que o Agendador faz com ela.
fn read_settings(settings: &ITaskSettings, out: &mut Task) {
    let details = &mut out.details;
    let span_of = |read: &dyn Fn(*mut BSTR) -> windows::core::Result<()>| span(&out_string(read));
    // SAFETY: chamadas COM em objeto válido; todo erro é tratado.
    unsafe {
        let mut conditions = [
            (flag(|p| settings.Hidden(p)), "oculta"),
            (flag(|p| settings.DisallowStartIfOnBatteries(p)), "só na tomada"),
            (flag(|p| settings.StopIfGoingOnBatteries(p)), "para ao passar para a bateria"),
            (flag(|p| settings.WakeToRun(p)), "acorda o computador"),
            (flag(|p| settings.RunOnlyIfIdle(p)), "só com o computador ocioso"),
            (flag(|p| settings.RunOnlyIfNetworkAvailable(p)), "só com rede"),
            (flag(|p| settings.StartWhenAvailable(p)), "se perder a hora, roda assim que der"),
        ]
        .into_iter()
        .filter_map(|(on, text)| on.then(|| text.to_string()))
        .collect::<Vec<_>>();
        if flag(|p| settings.RunOnlyIfIdle(p))
            && let Ok(idle) = settings.IdleSettings()
        {
            conditions.extend(idleness(span_of(&|p| idle.IdleDuration(p)), span_of(&|p| idle.WaitTimeout(p)), flag(|p| idle.StopOnIdleEnd(p)), flag(|p| idle.RestartOnIdle(p))));
        }
        if let Some(limit) = span_of(&|p| settings.ExecutionTimeLimit(p)) {
            conditions.push(format!("para depois de {limit}"));
        }
        let mut retries = 0;
        if settings.RestartCount(&mut retries).is_ok() && retries > 0 {
            let every = span_of(&|p| settings.RestartInterval(p)).unwrap_or_default();
            conditions.push(format!("se falhar, tenta de novo a cada {every}, até {retries}×"));
        }
        if let Some(expired) = span_of(&|p| settings.DeleteExpiredTaskAfter(p)) {
            conditions.push(format!("vencida, é apagada depois de {expired}"));
        }
        let mut several = TASK_INSTANCES_POLICY::default();
        if settings.MultipleInstances(&mut several).is_ok() {
            // Ignorar a nova é o de costume: não se diz.
            conditions.extend(match several.0 {
                0 => Some("pode rodar várias ao mesmo tempo".to_string()),
                1 => Some("outra ao mesmo tempo espera a vez".to_string()),
                3 => Some("outra ao mesmo tempo encerra a anterior".to_string()),
                _ => None,
            });
        }
        let mut priority = 7;
        // 7 é a de costume, abaixo da normal; 0 é a de tempo real.
        if settings.Priority(&mut priority).is_ok() && priority != 7 {
            conditions.push(format!("prioridade {priority} (de 0, a maior, a 10)"));
        }
        let mut by_hand = VARIANT_TRUE;
        if settings.AllowDemandStart(&mut by_hand).is_ok() && by_hand == VARIANT_FALSE {
            conditions.push("não pode ser iniciada à mão".to_string());
        }
        details.append(&mut conditions);
    }
}

/// As tarefas da manutenção automática (Windows 8 em diante) não têm gatilho.
fn maintenance(definition: &ITaskDefinition) -> Option<String> {
    // SAFETY: chamadas COM em objetos válidos.
    unsafe {
        let settings = definition.Settings().ok()?.cast::<ITaskSettings3>().ok()?.MaintenanceSettings().ok()?;
        let period = span(&out_string(|p| settings.Period(p)))?;
        Some(format!("Na manutenção automática · a cada {period}"))
    }
}

fn read_action(action: &IAction) -> Option<Action> {
    let mut kind = TASK_ACTION_TYPE::default();
    // SAFETY: chamadas COM em objeto válido.
    unsafe {
        action.Type(&mut kind).ok()?;
        let read = |text: String| text.trim().to_string();
        match kind {
            TASK_ACTION_EXEC => {
                let exec = action.cast::<IExecAction>().ok()?;
                let (path, arguments) = (read(out_string(|p| exec.Path(p))), read(out_string(|p| exec.Arguments(p))));
                let folder = read(out_string(|p| exec.WorkingDirectory(p)));
                (!path.is_empty() || !arguments.is_empty()).then_some(Action::Run { path, arguments, folder })
            }
            TASK_ACTION_COM_HANDLER => {
                let handler = action.cast::<IComHandlerAction>().ok()?;
                let id = read(out_string(|p| handler.ClassId(p)));
                let id = format!("{{{}}}", id.trim_start_matches('{').trim_end_matches('}'));
                Some(Action::Class { id, data: read(out_string(|p| handler.Data(p))) })
            }
            TASK_ACTION_SEND_EMAIL => Some(Action::Mail(action.cast::<IEmailAction>().map_or(String::new(), |mail| read(out_string(|p| mail.To(p)))))),
            TASK_ACTION_SHOW_MESSAGE => Some(Action::Message(action.cast::<IShowMessageAction>().map_or(String::new(), |message| read(out_string(|p| message.Title(p)))))),
            _ => None,
        }
    }
}

/// Como terminou a última vez: os códigos do próprio Agendador, os do Windows e, dos
/// pequenos, o código de saída do programa (o que ele quer dizer, só o programa sabe).
fn result_text(code: u32) -> String {
    let known = match code {
        0 => "Concluída",
        0x0004_1300 => "Pronta",
        0x0004_1301 => "Em execução",
        0x0004_1302 => "Desativada",
        0x0004_1303 => "Nunca rodou",
        0x0004_1304 => "Sem mais execuções",
        0x0004_1305 => "Sem gatilho válido",
        0x0004_1306 => "Encerrada por um usuário",
        0x0004_1307 => "Sem gatilho",
        0x8004_131F => "Já estava em execução",
        // STATUS_CONTROL_C_EXIT: o programa foi fechado de fora.
        0xC000_013A => "Interrompida",
        1..=0xFFFF => return format!("Código de saída {code}"),
        _ => {
            let message = if code >= 0x8000_0000 { Error::from_hresult(HRESULT(code as i32)).message() } else { String::new() };
            let message = message.trim().trim_end_matches('.');
            return if message.is_empty() { format!("0x{code:08X}") } else { format!("0x{code:08X}: {message}") };
        }
    };
    known.to_string()
}

/// O texto diz que a última vez deu errado? (O código de saída de um programa pode ser
/// um aviso, mas diferente de zero é o que o Windows também mostra.)
pub fn failed(result: &str) -> bool {
    result.starts_with("0x") || result.starts_with("Código ") || result == "Interrompida"
}

/// Um período como o Agendador escreve ("P1DT2H30M"), por extenso. `None` se for zero
/// ("sem limite") ou não for um período.
fn span(text: &str) -> Option<String> {
    let mut rest = text.trim().strip_prefix('P')?;
    let mut out: Vec<String> = Vec::new();
    let mut clock = false;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('T') {
            (clock, rest) = (true, after);
            continue;
        }
        let end = rest.find(|c: char| !c.is_ascii_digit()).filter(|end| *end > 0)?;
        let amount: u64 = rest[..end].parse().ok()?;
        let unit = rest[end..].chars().next()?;
        rest = &rest[end + 1..];
        let text = match (clock, unit) {
            (false, 'Y') if amount == 1 => "1 ano".to_string(),
            (false, 'Y') => format!("{amount} anos"),
            (false, 'M') if amount == 1 => "1 mês".to_string(),
            (false, 'M') => format!("{amount} meses"),
            (false, 'W') => format!("{} dias", amount * 7),
            (false, 'D') if amount == 1 => "1 dia".to_string(),
            (false, 'D') => format!("{amount} dias"),
            (true, 'H') => format!("{amount} h"),
            (true, 'M') => format!("{amount} min"),
            (true, 'S') => format!("{amount} s"),
            _ => return None,
        };
        if amount > 0 {
            out.push(text);
        }
    }
    (!out.is_empty()).then(|| out.join(", "))
}

/// "2025-02-03T03:00:00" em ("03/02/2025", "03:00:00"). Com "Z" no fim está na hora
/// universal, e vira a daqui.
fn moment(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    let part = |from: usize, len: usize| text.get(from..from + len)?.parse::<u16>().ok();
    let marks = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if !marks.iter().all(|&(at, mark)| text.as_bytes().get(at) == Some(&mark)) {
        return None;
    }
    let time = SYSTEMTIME { wYear: part(0, 4)?, wMonth: part(5, 2)?, wDay: part(8, 2)?, wHour: part(11, 2)?, wMinute: part(14, 2)?, wSecond: part(17, 2)?, ..Default::default() };
    if !(1..=12).contains(&time.wMonth) || !(1..=31).contains(&time.wDay) || time.wYear < 1980 {
        return None;
    }
    if text.ends_with('Z') {
        let mut utc = FILETIME::default();
        // SAFETY: entrada conferida acima, saída válida.
        unsafe { SystemTimeToFileTime(&time, &mut utc) }.ok()?;
        let local = crate::process::local_time((utc.dwHighDateTime as i64) << 32 | utc.dwLowDateTime as i64);
        return local.split_once(' ').map(|(day, time)| (day.to_string(), time.to_string()));
    }
    Some((format!("{:02}/{:02}/{:04}", time.wDay, time.wMonth, time.wYear), format!("{:02}:{:02}:{:02}", time.wHour, time.wMinute, time.wSecond)))
}

/// Os dias da semana de uma máscara (1 = domingo, 2 = segunda…), no idioma do programa.
pub fn weekdays(mask: i16) -> String {
    let language = to_wide(crate::lang::current());
    let name = |day: u32| {
        // LOCALE_SABBREVDAYNAME1 é a segunda-feira; o 7, o domingo.
        let mut buffer = [0u16; 32];
        // SAFETY: nome terminado em zero, saída com o tamanho dela.
        let len = unsafe { GetLocaleInfoEx(PCWSTR(language.as_ptr()), 0x31 + (day + 6) % 7, Some(&mut buffer)) };
        (len > 1).then(|| String::from_utf16_lossy(&buffer[..len as usize - 1]))
    };
    (0..7).filter(|day| mask & 1 << day != 0).filter_map(name).collect::<Vec<_>>().join(", ")
}

/// Os meses de uma máscara (o bit 0 é janeiro), no idioma do programa; todos, ou nenhum, não
/// dizem nada.
fn months(mask: i16) -> String {
    let mask = mask & 0xFFF;
    if mask == 0xFFF {
        return String::new();
    }
    let language = to_wide(crate::lang::current());
    let name = |month: u32| {
        // LOCALE_SABBREVMONTHNAME1 é janeiro.
        let mut buffer = [0u16; 32];
        // SAFETY: nome terminado em zero, saída com o tamanho dela.
        let len = unsafe { GetLocaleInfoEx(PCWSTR(language.as_ptr()), 0x44 + month, Some(&mut buffer)) };
        (len > 1).then(|| String::from_utf16_lossy(&buffer[..len as usize - 1]))
    };
    (0..12).filter(|month| mask & 1 << month != 0).filter_map(name).collect::<Vec<_>>().join(", ")
}

/// As semanas do mês de uma máscara (o bit 0 é a primeira), e a última, que vem à parte.
fn month_weeks(mask: i16, last: bool) -> String {
    let mut out: Vec<String> = (0..4).filter(|week| mask & 1 << week != 0).map(|week| (week + 1).to_string()).collect();
    if last || mask & 1 << 4 != 0 {
        out.push("última".to_string());
    }
    out.join(", ")
}

/// Os dias do mês de uma máscara (o bit 0 é o dia 1).
fn month_days(mask: u32) -> String {
    (0..31).filter(|day| mask & 1 << day != 0).map(|day| (day + 1).to_string()).collect::<Vec<_>>().join(", ")
}

/// O registro e os números dos eventos que uma consulta espera ("System 1, 42").
fn awaited(query: &str) -> String {
    let Some(at) = query.find("Path=") else { return String::new() };
    let mut channel = query[at + 5..].chars();
    let quote = channel.next().unwrap_or('"');
    let channel: String = channel.take_while(|c| *c != quote).collect();
    let mut ids: Vec<&str> = Vec::new();
    for rest in query.split("EventID").skip(1) {
        let rest = rest.trim_start_matches([' ', '=']);
        let id = &rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())];
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty() { channel } else { format!("{channel} {}", ids.join(", ")) }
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

/// Um gatilho por extenso: o tipo, a hora, a repetição, a espera e de quem.
fn trigger_text(trigger: &ITrigger) -> String {
    let mut kind = TASK_TRIGGER_TYPE2::default();
    // SAFETY: chamada COM em objeto válido.
    if unsafe { trigger.Type(&mut kind) }.is_err() {
        return "Desconhecido".to_string();
    }
    let mut out = vec![trigger_kind(trigger, kind).to_string()];
    // SAFETY: chamadas COM em objeto válido; todo erro é tratado.
    unsafe {
        let start = moment(&out_string(|p| trigger.StartBoundary(p)));
        let mut wait = String::new();
        let mut whose = String::new();
        match kind {
            TASK_TRIGGER_TIME => {
                out.extend(start.map(|(day, time)| format!("em {day} {time}")));
                wait = trigger.cast::<ITimeTrigger>().map_or(wait, |t| out_string(|p| t.RandomDelay(p)));
            }
            TASK_TRIGGER_DAILY => {
                let mut days = 0;
                if let Ok(daily) = trigger.cast::<IDailyTrigger>() {
                    if daily.DaysInterval(&mut days).is_ok() && days > 1 {
                        out.push(format!("a cada {days} dias"));
                    }
                    wait = out_string(|p| daily.RandomDelay(p));
                }
                out.extend(start.map(|(_, time)| format!("às {time}")));
            }
            TASK_TRIGGER_WEEKLY => {
                if let Ok(weekly) = trigger.cast::<IWeeklyTrigger>() {
                    let (mut days, mut weeks) = (0, 0);
                    if weekly.WeeksInterval(&mut weeks).is_ok() && weeks > 1 {
                        out.push(format!("a cada {weeks} semanas"));
                    }
                    if weekly.DaysOfWeek(&mut days).is_ok() {
                        out.push(weekdays(days));
                    }
                    wait = out_string(|p| weekly.RandomDelay(p));
                }
                out.extend(start.map(|(_, time)| format!("às {time}")));
            }
            TASK_TRIGGER_MONTHLY | TASK_TRIGGER_MONTHLYDOW => {
                let mut year = 0i16;
                if let Ok(monthly) = trigger.cast::<IMonthlyTrigger>() {
                    let mut days = 0;
                    if monthly.MonthsOfYear(&mut year).is_err() {
                        year = 0;
                    }
                    if monthly.DaysOfMonth(&mut days).is_ok() && days != 0 {
                        out.push(format!("nos dias {}", month_days(days as u32)));
                    }
                    if flag(|p| monthly.RunOnLastDayOfMonth(p)) {
                        out.push("no último dia do mês".to_string());
                    }
                    wait = out_string(|p| monthly.RandomDelay(p));
                } else if let Ok(monthly) = trigger.cast::<windows::Win32::System::TaskScheduler::IMonthlyDOWTrigger>() {
                    let (mut days, mut weeks) = (0, 0);
                    if monthly.MonthsOfYear(&mut year).is_err() {
                        year = 0;
                    }
                    let _ = monthly.WeeksOfMonth(&mut weeks);
                    let weeks = month_weeks(weeks, flag(|p| monthly.RunOnLastWeekOfMonth(p)));
                    if !weeks.is_empty() {
                        out.push(format!("nas semanas {weeks}"));
                    }
                    if monthly.DaysOfWeek(&mut days).is_ok() {
                        out.push(weekdays(days));
                    }
                    wait = out_string(|p| monthly.RandomDelay(p));
                }
                let year = months(year);
                if !year.is_empty() {
                    out.push(format!("só em {year}"));
                }
                out.extend(start.map(|(_, time)| format!("às {time}")));
            }
            TASK_TRIGGER_EVENT => {
                if let Ok(event) = trigger.cast::<IEventTrigger>() {
                    out.push(awaited(&out_string(|p| event.Subscription(p))));
                    wait = out_string(|p| event.Delay(p));
                }
            }
            TASK_TRIGGER_BOOT => wait = trigger.cast::<IBootTrigger>().map_or(wait, |t| out_string(|p| t.Delay(p))),
            TASK_TRIGGER_REGISTRATION => wait = trigger.cast::<IRegistrationTrigger>().map_or(wait, |t| out_string(|p| t.Delay(p))),
            TASK_TRIGGER_LOGON => {
                if let Ok(logon) = trigger.cast::<ILogonTrigger>() {
                    (wait, whose) = (out_string(|p| logon.Delay(p)), out_string(|p| logon.UserId(p)));
                }
            }
            TASK_TRIGGER_SESSION_STATE_CHANGE => {
                if let Ok(session) = trigger.cast::<ISessionStateChangeTrigger>() {
                    (wait, whose) = (out_string(|p| session.Delay(p)), out_string(|p| session.UserId(p)));
                }
            }
            _ => {}
        }
        if !whose.is_empty() {
            out.push(format!("só a conta {}", if whose.starts_with("S-1-") { crate::person::account(&whose) } else { whose }));
        }
        out.extend(span(&wait).map(|wait| if matches!(kind, TASK_TRIGGER_TIME | TASK_TRIGGER_DAILY | TASK_TRIGGER_WEEKLY | TASK_TRIGGER_MONTHLY | TASK_TRIGGER_MONTHLYDOW) { format!("com atraso ao acaso de até {wait}") } else { format!("espera {wait}") }));
        if let Ok(again) = trigger.Repetition()
            && let Some(every) = span(&out_string(|p| again.Interval(p)))
        {
            out.push(match span(&out_string(|p| again.Duration(p))) {
                Some(during) => format!("repete a cada {every}, por {during}"),
                None => format!("repete a cada {every}"),
            });
        }
        out.extend(moment(&out_string(|p| trigger.EndBoundary(p))).map(|(day, time)| format!("até {day} {time}")));
        let mut on = VARIANT_TRUE;
        if trigger.Enabled(&mut on).is_ok() && on == VARIANT_FALSE {
            out.push("gatilho desligado".to_string());
        }
    }
    out.retain(|part| !part.is_empty());
    out.join(" · ")
}

fn trigger_kind(trigger: &ITrigger, kind: TASK_TRIGGER_TYPE2) -> &'static str {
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
// Textos indiretos
// ---------------------------------------------------------------------------

/// Dados reaproveitados entre as tarefas de uma mesma listagem.
#[derive(Default)]
struct Context {
    /// Textos indiretos ("$(@arquivo.dll,-101)") já resolvidos.
    indirect: HashMap<String, String>,
}

impl Context {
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
        let mut buffer = [0u16; 2048];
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
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .take_while(|&c| c != 0)
        .chain(std::iter::once(0))
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodos_por_extenso() {
        for (from, to) in [("PT1H30M", Some("1 h, 30 min")), ("P1D", Some("1 dia")), ("P3DT0H", Some("3 dias")), ("P2W", Some("14 dias")), ("P1M", Some("1 mês")), ("PT45S", Some("45 s")), ("PT0S", None), ("", None), ("P", None), ("PXD", None), ("P1", None), ("1D", None)] {
            assert_eq!(span(from).as_deref(), to, "{from}");
        }
    }

    #[test]
    fn datas_do_agendador() {
        assert_eq!(moment("2025-02-03T03:00:00"), Some(("03/02/2025".into(), "03:00:00".into())));
        assert_eq!(moment("2025-02-03T03:00:00.1234567"), Some(("03/02/2025".into(), "03:00:00".into())));
        assert!(moment("2025-02-03T03:00:00Z").is_some_and(|(day, _)| day.ends_with("/02/2025")));
        for wrong in ["", "2025-02-03", "2025-13-03T03:00:00", "abcd-ef-ghTij:kl:mn", "é25-02-03T03:00:00"] {
            assert_eq!(moment(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn dias_e_eventos() {
        assert_eq!(month_days(1 | 1 << 14 | 1 << 30), "1, 15, 31");
        assert_eq!(weekdays(0), "");
        assert_eq!(weekdays(0b10_0010).split(", ").count(), 2);
        let query = r#"<QueryList><Query Id="0" Path="System"><Select Path="System">*[System[Provider[@Name='X'] and (EventID=1 or EventID = 42 or EventID=1)]]</Select></Query></QueryList>"#;
        assert_eq!(awaited(query), "System 1, 42");
        assert_eq!(awaited("<Select Path='Application'>*</Select>"), "Application");
        assert_eq!(awaited(""), "");
    }

    #[test]
    fn meses_e_semanas() {
        assert_eq!((months(0xFFF), months(0)), (String::new(), String::new()));
        assert_eq!(months(1 | 1 << 6).split(", ").count(), 2);
        assert_eq!((month_weeks(0b101, false).as_str(), month_weeks(0b1010, true).as_str(), month_weeks(0b1_0000, true).as_str(), month_weeks(0, false).as_str()), ("1, 3", "2, 4, última", "última", ""));
    }

    #[test]
    fn quando_ninguem_esta_usando() {
        assert_eq!(idleness(span("PT10M"), span("PT1H"), true, true), ["ocioso há pelo menos 10 min", "espera por isso até 1 h", "para quando ele volta a ser usado, e recomeça quando fica ocioso de novo"]);
        assert!(idleness(None, None, false, true).is_empty());
        assert_eq!((presence(0), presence(9)), (None, None));
        assert!((1..=6).all(|kind| presence(kind).is_some()));
    }

    #[test]
    fn quanto_durou() {
        let event = |id, seconds: i64, task: &str, run: &str| crate::eventlog::Event { id, time: 134_000_000_000_000_000 + seconds * 10_000_000, data: vec![("TaskName".into(), task.into()), ("InstanceId".into(), run.into())], ..Default::default() };
        // Do mais novo para o mais antigo; a que ainda roda não tem fim, e vale a de antes.
        let found = durations_from(&[event(100, 90, "\\A", "{4}"), event(102, 62, "\\A", "{3}"), event(102, 61, "\\B", "{2}"), event(100, 60, "\\A", "{3}"), event(102, 9, "\\A", "{1}"), event(100, 1, "\\B", "{2}"), event(100, 0, "\\A", "{1}"), event(100, 0, "", "")]);
        assert_eq!((found.get("\\a"), found.get("\\b"), found.len()), (Some(&2000), Some(&60_000), 2));
    }

    #[test]
    fn como_terminou() {
        assert_eq!(result_text(0), "Concluída");
        assert_eq!(result_text(0x41303), "Nunca rodou");
        assert_eq!(result_text(2), "Código de saída 2");
        assert!(result_text(0x8007_0002).starts_with("0x80070002"));
        assert!(failed(&result_text(0x8007_0002)) && failed("Código de saída 1") && !failed("Concluída") && !failed("Em execução"));
    }

    #[test]
    fn tarefas_desta_maquina() {
        for task in list().unwrap_or_default().iter().take(40) {
            println!("{task:?}");
        }
    }
}
