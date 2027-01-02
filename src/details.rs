//! Janela "Detalhes do processo": abas Detalhes, Módulos, Gráficos (`procgraphs.rs`), Segurança,
//! Memória, Identificadores, Ambiente, Janelas, Conexões e Processos abertos por ele (as que
//! são uma lista, lidas por `procsheets.rs` e pelos donos do assunto). Pode haver uma aberta por processo; os números se atualizam
//! a cada tique enquanto ela existir.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};
use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Controls::{
    LVCF_TEXT, LVCF_WIDTH, LVCOLUMNW, LVIF_TEXT, LVITEMW, LVM_DELETEALLITEMS,
    LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMTEXTW, LVS_EX_DOUBLEBUFFER,
    LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, NMHDR, SetWindowTheme, TCIF_TEXT, TCITEMW,
    TCM_GETCURSEL, TCM_INSERTITEMW, TCM_SETCURSEL, TCN_SELCHANGE, TCS_FOCUSNEVER, TCS_MULTILINE, TCM_GETITEMRECT, NM_CUSTOMDRAW, WC_LISTVIEWW, WC_TABCONTROLW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreatePopupMenu, DestroyMenu, GetWindowRect, MF_SEPARATOR,
    MF_STRING, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_CONTEXTMENU, DefWindowProcW, DestroyIcon, DestroyWindow, ES_AUTOHSCROLL, ES_READONLY, GWLP_USERDATA,
    GetWindowLongPtrW, HICON, IsIconic, SW_HIDE, SW_RESTORE, SW_SHOWNA, STM_SETICON, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_NOTIFY,
    WM_SETFONT, WS_BORDER, WS_EX_CLIENTEDGE, WS_TABSTOP,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::branch::{self, Line};
use crate::metrics::{Metrics, Proc};
use crate::perf::thousands;
use crate::process;
use crate::procinfo::Datum;
use crate::{procsheets, sheet};
use crate::lang::localized;
use crate::ui::{self, Dialog, send, wide};
use crate::with_app;

// Estilos de STATIC (ficam num módulo do crate que não usamos).
const SS_ICON: u32 = 0x3;
const SS_NOPREFIX: u32 = 0x80;
const SS_ENDELLIPSIS: u32 = 0x4000;
const SS_PATHELLIPSIS: u32 = 0x8000;

const ID_CLOSE: usize = 2;
const ID_TABS: usize = 10;
/// Mais o número da aba.
const ID_SHEET: usize = 100;
const ID_GRAPHS: usize = 300;
const ID_CHOOSE: usize = 13;
/// A aba dos gráficos em `TABS`.
const GRAPHS: usize = 2;

const WIDTH: i32 = 720;
const HEIGHT: i32 = 540;

/// Onde ficam gravadas as larguras da lista de campos.
const FIELDS_KEY: &str = "details.fields";
/// As abas, na ordem da tela. As que têm folha são só uma lista, lida quando aparece.
const TABS: [(&str, Option<&sheet::Shape>); 10] = [
    ("Detalhes", None),
    ("Módulos", Some(&procsheets::MODULES)),
    ("Gráficos", None),
    ("Segurança", Some(&procsheets::SECURITY)),
    ("Memória", Some(&procsheets::MEMORY)),
    ("Identificadores", Some(&procsheets::OBJECTS)),
    ("Variáveis de ambiente", Some(&procsheets::ENVIRONMENT)),
    ("Janelas", Some(&crate::windowlist::OF_PROCESS)),
    ("Conexões", Some(&crate::connections::OF_PROCESS)),
    ("Processos abertos por ele", Some(&procsheets::CHILDREN)),
];

const ID_FIELDS: usize = 12;
/// Comandos da lista de campos, também aceitos como mensagem: 1000 + número
/// do campo + 1 liga ou desliga; este restaura o padrão.
const CMD_FIELD: usize = 1000;
const CMD_DEFAULT_FIELDS: usize = 999;

/// O que os campos escolhíveis da aba Detalhes podem consultar.
struct Context<'a> {
    p: &'a Proc,
    parent: &'a str,
    fixed: &'a Fixed,
    objects: Option<(u32, u32)>,
    affinity: Option<(usize, usize)>,
    /// O uso médio desde que o processo abriu, e há quanto tempo foi.
    average_cpu: f64,
    uptime: String,
    path: &'a str,
    services: &'a str,
    starter: &'a str,
    tick: u64,
}

impl Context<'_> {
    fn fact(&self, datum: Datum) -> String {
        crate::procinfo::text(datum, self.p, self.path, self.tick)
    }
}

/// O que não muda durante a vida do processo, lido ao abrir a janela.
#[derive(Default)]
struct Fixed {
    user: String,
    elevation: String,
    integrity: String,
    start: String,
    discovered: String,
}

struct Field {
    /// Nome no arquivo de configurações.
    key: &'static str,
    label: &'static str,
    /// Aparece por padrão?
    shown: bool,
    value: fn(&Context) -> String,
}

const fn field(key: &'static str, label: &'static str, shown: bool, value: fn(&Context) -> String) -> Field {
    Field { key, label, shown, value }
}

fn kilobytes(bytes: u64) -> String {
    thousands(bytes / 1024)
}

fn per_second(bytes: f32) -> String {
    format!("{} K/s", thousands((bytes / 1024.0).round() as u64))
}

fn percent(value: f32) -> String {
    format!("{value:.2}").replace('.', ",")
}

/// Todos os campos que a aba Detalhes sabe mostrar; o usuário escolhe quais
/// pelo botão direito.
const FIELDS: [Field; 170] = [
    field("parent", "Processo pai", true, |c| c.parent.to_string()),
    field("user", "Usuário", true, |c| c.fixed.user.clone()),
    field("elevation", "Elevado", true, |c| c.fixed.elevation.clone()),
    field("integrity", "Nível de integridade", false, |c| c.fixed.integrity.clone()),
    field("session", "Sessão", false, |c| c.p.session.to_string()),
    field("start", "Horário de inicialização", true, |c| c.fixed.start.clone()),
    field("discovered", "Descoberto em", true, |c| c.fixed.discovered.clone()),
    field("uptime", "Tempo ligado", false, |c| c.uptime.clone()),
    field("title", "Título da janela", false, |c| crate::process::main_window(c.p.pid).map_or(String::new(), |hwnd| crate::actions::window_state(hwnd).0)),
    field("responding", "Estado da janela", false, |c| {
        crate::process::main_window(c.p.pid).map_or(String::new(), |hwnd| crate::window::state_text(crate::actions::window_state(hwnd).1).to_string())
    }),
    field("virtualized", "Virtualizado", false, |c| crate::process::identity(c.p.pid).virtualized.map_or(String::new(), |on| if on { "Sim" } else { "Não" }.to_string())),
    field("priority_class", "Prioridade", false, |c| crate::window::priority_text(c.p.priority)),
    field("priority", "Prioridade base", false, |c| c.p.priority.to_string()),
    field("cpu_now", "Processador atual", false, |c| {
        crate::etwcpu::want();
        crate::etwcpu::text(&crate::etwcpu::process(&crate::actions::threads_of(c.p.pid)))
    }),
    field("cpus_recent", "Processadores usados (último intervalo)", false, |c| {
        crate::etwcpu::want();
        crate::actions::cpu_list(crate::etwcpu::process(&crate::actions::threads_of(c.p.pid)).recent)
    }),
    field("ideal_cpus", "Processadores (ideais das threads)", false, |c| {
        crate::actions::cpu_list(crate::actions::ideal_mask(&crate::actions::threads_of(c.p.pid)))
    }),
    field("io_priority", "Prioridade de E/S", false, |c| crate::actions::io_text(crate::actions::state(c.p.pid).io).to_string()),
    field("memory_priority", "Prioridade de memória", false, |c| crate::actions::memory_text(crate::actions::state(c.p.pid).memory).to_string()),
    field("eco", "Modo de eficiência", false, |c| crate::actions::yes_no(crate::actions::state(c.p.pid).eco).to_string()),
    field("boost", "Impulso de prioridade", false, |c| crate::actions::yes_no(crate::actions::state(c.p.pid).boost).to_string()),
    field("bits", "Plataforma", false, |c| crate::actions::platform(c.p.pid).bits.to_string()),
    field("protection", "Proteção", false, |c| crate::actions::platform(c.p.pid).protection.to_string()),
    field("in_job", "Em objeto de trabalho", false, |c| crate::actions::yes_no(crate::actions::platform(c.p.pid).in_job).to_string()),
    field("affinity", "Afinidade", false, |c| {
        c.affinity.map_or(String::new(), |(mask, system)| format!("{} de {} processadores", mask.count_ones(), system.count_ones()))
    }),
    field("cpu", "CPU", false, |c| percent(c.p.cpu)),
    field("cpu_avg", "Média de uso de CPU", false, |c| percent(c.average_cpu as f32)),
    field("cpu_time", "Tempo CPU", true, |c| clock(c.p.cpu_time)),
    field("kernel_time", "Tempo privilegiado", false, |c| clock(c.p.kernel_time)),
    field("user_time", "Tempo do usuário", false, |c| clock(c.p.user_time)),
    field("cycles", "Ciclos de CPU", false, |c| thousands(c.p.cycles)),
    field("gpu", "GPU", false, |c| crate::gpu::usage_text(c.p.gpu).unwrap_or_else(|| "0".to_string())),
    field("gpu_memory", "Memória de GPU (K)", false, |c| kilobytes(c.p.gpu_memory)),
    field("gpu_shared", "Mem. GPU compartilhada (K)", false, |c| kilobytes(c.p.gpu_shared)),
    field("npu", "NPU", false, |c| crate::gpu::usage_text(c.p.npu).unwrap_or_else(|| "0".to_string())),
    field("npu_memory", "Memória de NPU (K)", false, |c| kilobytes(c.p.npu_memory)),
    field("memory", "Mem usada (K)", true, |c| kilobytes(c.p.working_set)),
    field("private_ws", "Mem privada em uso (K)", false, |c| kilobytes(c.p.private_ws)),
    field("peak_memory", "Pico de mem usada (K)", false, |c| kilobytes(c.p.peak_ws)),
    field("vm", "Tam. VM (K)", true, |c| kilobytes(c.p.private_bytes)),
    field("peak_vm", "Pico de Tam. VM (K)", false, |c| kilobytes(c.p.peak_commit)),
    field("virtual", "Espaço virtual (K)", false, |c| kilobytes(c.p.virtual_size)),
    field("paged_pool", "Pool paginado (K)", false, |c| kilobytes(c.p.paged_pool)),
    field("nonpaged_pool", "Pool não paginado (K)", false, |c| kilobytes(c.p.nonpaged_pool)),
    field("faults", "Falhas de páginas", false, |c| thousands(c.p.page_faults as u64)),
    field("faults_rate", "Falhas de página por segundo", false, |c| thousands(c.p.faults_rate.round() as u64)),
    field("hard_faults", "Falhas graves (E/S de memória)", false, |c| thousands(c.p.hard_faults as u64)),
    field("hard_rate", "Falhas graves por segundo", false, |c| thousands(c.p.hard_rate.round() as u64)),
    field("threads", "Threads", true, |c| thousands(c.p.threads as u64)),
    field("peak_threads", "Pico de threads", false, |c| thousands(c.p.peak_threads as u64)),
    field("running", "Threads em execução", false, |c| c.p.running.to_string()),
    field("suspended", "Suspenso", false, |c| if c.p.suspended { "Sim" } else { "Não" }.to_string()),
    field("switches", "Trocas de contexto", false, |c| if c.p.switches == u64::MAX { String::new() } else { thousands(c.p.switches) }),
    field("switches_rate", "Trocas de contexto por segundo", false, |c| thousands(c.p.switches_rate.round() as u64)),
    field("family_cpu", "CPU com os filhos", false, |c| format!("{:.2} %", c.p.family.0).replace('.', ",")),
    field("family_memory", "Mem usada com os filhos (K)", false, |c| kilobytes(c.p.family.1)),
    field("peak_virtual", "Pico de espaço virtual (K)", false, |c| kilobytes(c.p.peak_virtual)),
    field("peak_paged_pool", "Pico de pool paginado (K)", false, |c| kilobytes(c.p.peak_paged_pool)),
    field("peak_nonpaged_pool", "Pico de pool não paginado (K)", false, |c| kilobytes(c.p.peak_nonpaged_pool)),
    field("handles", "Identificadores", true, |c| thousands(c.p.handles as u64)),
    field("gdi", "Objetos GDI", true, |c| c.objects.map_or(String::new(), |(gdi, _)| thousands(gdi as u64))),
    field("user_objects", "Objetos de usuário", true, |c| c.objects.map_or(String::new(), |(_, user)| thousands(user as u64))),
    field("read", "Leitura por segundo", false, |c| per_second(c.p.io[0])),
    field("write", "Gravação por segundo", false, |c| per_second(c.p.io[1])),
    field("other", "Outras E/S por segundo", false, |c| per_second(c.p.io[2])),
    field("read_bytes", "Dados lidos E/S (K)", false, |c| kilobytes(c.p.io_total[0])),
    field("write_bytes", "Dados gravados E/S (K)", false, |c| kilobytes(c.p.io_total[1])),
    field("other_bytes", "Outros dados E/S (K)", false, |c| kilobytes(c.p.io_total[2])),
    field("net_in", "Rede recebida por segundo", false, |c| crate::perf::traffic_column(c.p.net[0] as f64)),
    field("net_out", "Rede enviada por segundo", false, |c| crate::perf::traffic_column(c.p.net[1] as f64)),
    field("net_in_bytes", "Rede recebida (K)", false, |c| kilobytes(c.p.net_total[0])),
    field("net_out_bytes", "Rede enviada (K)", false, |c| kilobytes(c.p.net_total[1])),
    field("read_ops", "Leituras E/S", false, |c| thousands(c.p.io_ops[0])),
    field("write_ops", "Gravações E/S", false, |c| thousands(c.p.io_ops[1])),
    field("other_ops", "Outros E/S", false, |c| thousands(c.p.io_ops[2])),
    field("services", "Serviços", false, |c| c.services.to_string()),
    field("starter", "Iniciado por", false, |c| c.starter.to_string()),
    field("version", "Versão", false, |c| c.fact(Datum::Version)),
    field("product", "Nome do produto", false, |c| c.fact(Datum::Product)),
    field("file_size", "Tamanho do arquivo (K)", false, |c| c.fact(Datum::FileSize)),
    field("file_created", "Arquivo criado em", false, |c| c.fact(Datum::FileCreated)),
    field("file_modified", "Arquivo modificado em", false, |c| c.fact(Datum::FileModified)),
    field("built", "Compilado em", false, |c| c.fact(Datum::Built)),
    field("signature", "Assinatura", true, |c| c.fact(Datum::Signature)),
    field("signer", "Signatário", true, |c| c.fact(Datum::Signer)),
    field("subsystem", "Tipo de programa", false, |c| c.fact(Datum::Subsystem)),
    field("file_guards", "Proteções do arquivo", false, |c| c.fact(Datum::FileGuards)),
    field("architecture", "Arquitetura", true, |c| c.fact(Datum::Architecture)),
    field("package", "Pacote da loja", false, |c| c.fact(Datum::Package)),
    field("app_id", "Identidade do aplicativo", false, |c| c.fact(Datum::AppId)),
    field("runtime", "Ambiente .NET", false, |c| c.fact(Datum::Runtime)),
    field("critical", "Essencial para o Windows", false, |c| c.fact(Datum::Critical)),
    field("directory", "Pasta de trabalho", false, |c| c.fact(Datum::Directory)),
    field("peak_handles", "Pico de identificadores", false, |c| c.fact(Datum::PeakHandles)),
    field("sid", "SID do usuário", false, |c| c.fact(Datum::Sid)),
    field("logon", "Sessão de logon", false, |c| c.fact(Datum::Logon)),
    field("ui_access", "Acesso à interface (UIAccess)", false, |c| c.fact(Datum::UiAccess)),
    field("container", "SID do AppContainer", false, |c| c.fact(Datum::Container)),
    field("cpu_sets", "Conjuntos de processadores", false, |c| c.fact(Datum::CpuSets)),
    field("cpu_groups", "Grupos de processadores", false, |c| c.fact(Datum::CpuGroups)),
    field("shared_ws", "Mem compartilhada em uso (K)", false, |c| c.fact(Datum::SharedWs)),
    field("grown", "Crescimento da memória (K)", false, |c| c.fact(Datum::Grown)),
    field("growth_rate", "Crescimento da memória por hora (K)", false, |c| c.fact(Datum::GrowthRate)),
    field("min_ws", "Mínimo reservado de mem usada (K)", false, |c| c.fact(Datum::MinWs)),
    field("max_ws", "Limite de mem usada (K)", false, |c| c.fact(Datum::MaxWs)),
    field("disk_read", "Leitura do disco por segundo", false, |c| c.fact(Datum::DiskRead)),
    field("disk_write", "Gravação no disco por segundo", false, |c| c.fact(Datum::DiskWrite)),
    field("disk_read_bytes", "Lido do disco (K)", false, |c| c.fact(Datum::DiskReadBytes)),
    field("disk_write_bytes", "Gravado no disco (K)", false, |c| c.fact(Datum::DiskWriteBytes)),
    field("dpi", "Escala da tela", false, |c| c.fact(Datum::Dpi)),
    field("peak_gdi", "Pico de objetos GDI", false, |c| c.fact(Datum::PeakGdi)),
    field("peak_user", "Pico de objetos de usuário", false, |c| c.fact(Datum::PeakUser)),
    field("gdi_share", "Objetos GDI (% do limite)", false, |c| c.fact(Datum::GdiShare)),
    field("user_share", "Objetos de usuário (% do limite)", false, |c| c.fact(Datum::UserShare)),
    field("upscalers", "Ampliação de imagem (DLSS, FSR, XeSS)", false, |c| c.fact(Datum::Upscalers)),
    field("guard_dep", "DEP", false, |c| c.fact(Datum::Guard(0))),
    field("guard_aslr", "ASLR", false, |c| c.fact(Datum::Guard(1))),
    field("guard_cfg", "Controle de fluxo (CFG)", false, |c| c.fact(Datum::Guard(2))),
    field("guard_shadow_stack", "Pilha protegida pelo processador", false, |c| c.fact(Datum::Guard(3))),
    field("guard_dynamic_code", "Código gerado na hora proibido", false, |c| c.fact(Datum::Guard(4))),
    field("guard_signature", "Só módulos assinados", false, |c| c.fact(Datum::Guard(5))),
    field("guard_child", "Criação de processos proibida", false, |c| c.fact(Datum::Guard(6))),
    field("guard_win32k", "Chamadas gráficas ao kernel proibidas", false, |c| c.fact(Datum::Guard(7))),
    field("guard_handles", "Identificador inválido derruba o programa", false, |c| c.fact(Datum::Guard(8))),
    field("guard_extension", "Extensões de outros programas proibidas", false, |c| c.fact(Datum::Guard(9))),
    field("guard_font", "Só fontes do sistema", false, |c| c.fact(Datum::Guard(10))),
    field("guard_image", "Módulos da rede proibidos", false, |c| c.fact(Datum::Guard(11))),
    field("dotnet", "Código .NET", false, |c| c.fact(Datum::Net)),
    field("original", "Nome original do arquivo", false, |c| c.fact(Datum::Original)),
    field("copyright", "Direitos autorais", false, |c| c.fact(Datum::Copyright)),
    field("origin", "Baixado de", true, |c| c.fact(Datum::Origin)),
    field("compatibility", "Modo de compatibilidade", false, |c| c.fact(Datum::Compat)),
    field("sha256", "SHA-256 do arquivo", false, |c| c.fact(Datum::Sha256)),
    field("devices", "Câmera, microfone e localização", true, |c| c.fact(Datum::Devices)),
    field("sound", "Som", true, |c| c.fact(Datum::Sound)),
    field("connections", "Conexões abertas", false, |c| c.fact(Datum::Connections)),
    field("listening", "Portas em escuta", false, |c| c.fact(Datum::Listening)),
    field("gpu_card", "Placa de vídeo em uso", false, |c| c.fact(Datum::GpuCard)),
    field("gpu_engine", "Motor da placa em uso", false, |c| c.fact(Datum::GpuEngine)),
    field("debugged", "Sendo depurado", false, |c| c.fact(Datum::Debugged)),
    field("shortcut", "Aberto pelo atalho", false, |c| c.fact(Datum::Shortcut)),
    field("guard_sehop", "Tratadores de erro conferidos (SEHOP)", false, |c| c.fact(Datum::Guard(12))),
    field("guard_redirection", "Desvios de pasta sem administrador recusados", false, |c| c.fact(Datum::Guard(13))),
    field("kind", "Tipo", false, |c| c.fact(Datum::Kind)),
    field("status", "Estado", true, |c| c.fact(Datum::Status)),
    field("memory_share", "Mem usada (% da RAM)", false, |c| c.fact(Datum::MemoryShare)),
    field("cpu_peak", "Pico de uso de CPU", false, |c| c.fact(Datum::CpuPeak)),
    field("idle", "Sem usar a CPU há", false, |c| c.fact(Datum::Idle)),
    field("children", "Processos filhos", false, |c| c.fact(Datum::Children)),
    field("windows", "Janelas abertas", false, |c| c.fact(Datum::Windows)),
    field("modules", "Módulos carregados", false, |c| c.fact(Datum::ModuleCount)),
    field("on_disk", "Arquivo no disco", true, |c| c.fact(Datum::OnDisk)),
    field("asked", "Permissão que pede", false, |c| c.fact(Datum::Asked)),
    field("made_for", "Feito para o Windows", false, |c| c.fact(Datum::MadeFor)),
    field("oldest", "Versão mínima do Windows", false, |c| c.fact(Datum::Oldest)),
    field("long_paths", "Aceita caminhos longos", false, |c| c.fact(Datum::LongPaths)),
    field("restricted", "Conta com restrições", false, |c| c.fact(Datum::Restricted)),
    field("where", "Onde roda", false, |c| c.fact(Datum::Where)),
    field("coarse", "Relógio mais preciso negado", false, |c| c.fact(Datum::Coarse)),
    field("exit_code", "Código de saída", false, |c| c.fact(Datum::ExitCode)),
    field("gpu_priority", "Prioridade na placa de vídeo", false, |c| c.fact(Datum::GpuPriority)),
    field("gpu_committed", "Mem. GPU comprometida (K)", false, |c| c.fact(Datum::GpuCommitted)),
    field("gpu_3d", "GPU em 3D", false, |c| c.fact(Datum::GpuWork(0))),
    field("gpu_decode", "GPU na decodificação de vídeo", false, |c| c.fact(Datum::GpuWork(1))),
    field("gpu_encode", "GPU na codificação de vídeo", false, |c| c.fact(Datum::GpuWork(2))),
    field("gpu_compute", "GPU em cálculos", false, |c| c.fact(Datum::GpuWork(3))),
    field("gpu_copy", "GPU em cópias", false, |c| c.fact(Datum::GpuWork(4))),
    field("guard_xfg", "Controle de fluxo reforçado (XFG)", false, |c| c.fact(Datum::Guard(14))),
    field("guard_payload", "Defesas contra código injetado (EAF, IAF, ROP)", false, |c| c.fact(Datum::Guard(15))),
    field("guard_side_channel", "Defesas contra vazamento entre processos no processador", false, |c| c.fact(Datum::Guard(16))),
    field("guard_filter", "Chamadas ao Windows filtradas", false, |c| c.fact(Datum::Guard(17))),
];

thread_local! {
    /// Os campos escolhidos (índices em `FIELDS`), valendo para todas as
    /// janelas de detalhes; `None` até a primeira ser aberta.
    static CHOSEN: RefCell<Option<Vec<usize>>> = const { RefCell::new(None) };
    /// Muda a cada troca de escolha, para as janelas abertas refazerem a lista.
    static CHOICE: Cell<u32> = const { Cell::new(1) };
}

fn default_fields() -> Vec<usize> {
    (0..FIELDS.len()).filter(|&i| FIELDS[i].shown).collect()
}

/// Os campos escolhidos, lidos das configurações na primeira vez.
fn chosen() -> Vec<usize> {
    if let Some(list) = CHOSEN.with_borrow(|chosen| chosen.clone()) {
        return list;
    }
    let saved = with_app(|app| app.store.get("details.fields").map(str::to_string)).flatten();
    let list = match saved {
        Some(keys) => (0..FIELDS.len()).filter(|&i| keys.split(',').any(|key| key == FIELDS[i].key)).collect(),
        None => default_fields(),
    };
    CHOSEN.set(Some(list.clone()));
    list
}

fn choose(list: Vec<usize>) {
    let keys: Vec<&str> = list.iter().map(|&i| FIELDS[i].key).collect();
    with_app(|app| {
        app.store.set("details.fields", keys.join(","));
        app.store.save();
    });
    CHOSEN.set(Some(list));
    CHOICE.set(CHOICE.get().wrapping_add(1));
    refresh();
}

/// Botão direito na lista de campos: marca e desmarca o que exibir, por assunto.
fn fields_menu(hwnd: HWND, at: POINT) {
    let current = chosen();
    let items: Vec<(&str, &str, bool, bool)> = FIELDS.iter().enumerate().map(|(i, f)| (f.key, f.label, current.contains(&i), true)).collect();
    let command = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        branch::subjects_menu(menu, 1, &items);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_DEFAULT_FIELDS, PCWSTR(localized("Restaurar os campos padrão").as_ptr()));
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        command
    };
    toggle_field(command);
}

/// Liga ou desliga um campo (número do campo + 1), ou restaura o padrão.
fn toggle_field(command: usize) {
    if command == CMD_DEFAULT_FIELDS {
        return choose(default_fields());
    }
    let Some(index) = command.checked_sub(1).filter(|i| *i < FIELDS.len()) else { return };
    let mut list = chosen();
    match list.iter().position(|i| *i == index) {
        Some(at) => {
            list.remove(at);
        }
        None => {
            list.push(index);
            list.sort_unstable(); // sempre na ordem de `FIELDS`
        }
    }
    choose(list);
}

/// As linhas da lista: os campos escolhidos, cada assunto sob o seu nó.
fn field_lines() -> Vec<Line<usize>> {
    let mut list = chosen();
    list.sort_by_key(|&i| branch::subject(FIELDS[i].key).0);
    branch::arrange(list, |&i| branch::subject(FIELDS[i].key).1.to_string(), &branch::closed(FIELDS_KEY))
}

struct State {
    pid: u32,
    create: i64,
    name: String,
    path: String,
    tabs: HWND,
    /// Os controles de cada aba, para mostrar e esconder.
    pages: [Vec<HWND>; TABS.len()],
    /// A folha de cada aba que tem uma.
    sheets: [Option<HWND>; TABS.len()],
    /// A lista de campos escolhíveis, a escolha com que foi montada, as linhas e
    /// o último texto de cada uma, para só repintar o que mudou.
    fields: HWND,
    choice: u32,
    /// O campo de cada linha, e se é a primeira dele.
    lines: Vec<(Line<usize>, bool)>,
    shown: Vec<String>,
    fixed: Fixed,
    graphs: HWND,
    /// Os processos que ele abriu, à disposição da aba deles, que se lê noutra thread.
    children: Arc<Mutex<Vec<procsheets::Child>>>,
    ended: bool,
    icon: HICON,
}

/// O que se lê do coletor a cada tique.
struct Live {
    parent: String,
    p: Proc,
    average_cpu: f64,
    uptime: String,
    services: String,
    starter: String,
    tick: u64,
    /// O tipo de gráfico escolhido na página Performance.
    style: u8,
    values: crate::procgraphs::Values,
    children: Vec<procsheets::Child>,
}

impl Live {
    /// `None` se o processo já terminou.
    fn read(m: &Metrics, pid: u32, create: i64, style: u8) -> Option<Self> {
        let p = m.procs.get(&pid).filter(|p| p.create == create && p.ended.is_none())?;
        let parent = match m.procs.get(&p.parent) {
            Some(parent) if p.parent != 0 => format!("{} ({})", parent.name, parent.pid),
            _ => String::new(),
        };
        Some(Self { parent, p: p.clone(), average_cpu: crate::window::average_cpu(p, m), uptime: crate::window::uptime_text(p, m), services: crate::procinfo::services_text(m, pid), starter: crate::procinfo::starter_text(m, p), tick: m.tick, style,
            values: crate::procgraphs::values(p, m.gpu_ready == Some(true), crate::etwnet::running()),
            children: procsheets::children_of(m, pid, create),
        })
    }
}

thread_local! {
    /// Janelas de detalhes abertas.
    static OPEN: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

/// Fecha todas as janelas de detalhes (o programa está saindo).
pub fn close_all() {
    for hwnd in OPEN.with_borrow(|list| list.clone()) {
        unsafe {
            let _ = DestroyWindow(HWND(hwnd as *mut c_void));
        }
    }
}

/// Alguma janela aberta mostra o que o processo lê e grava nos discos?
pub fn wants_disk() -> bool {
    any_open() && (chosen_disk() || crate::procgraphs::wants_disk())
}

fn chosen_disk() -> bool {
    // Aqui o estado do programa está emprestado: antes de a escolha ser lida, não há o que ver.
    CHOSEN.with_borrow(|chosen| chosen.as_ref().is_some_and(|list| list.iter().any(|&i| FIELDS[i].key.starts_with("disk_"))))
}

/// Há alguma janela de detalhes aberta? (O coletor precisa ler os processos.)
pub fn any_open() -> bool {
    OPEN.with_borrow(|list| !list.is_empty())
}

fn state(hwnd: HWND) -> Option<&'static RefCell<State>> {
    // SAFETY: o ponteiro é posto em `open` e só é liberado em WM_DESTROY,
    // sempre nesta mesma thread.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<State>).as_ref() }
}

/// Tempo de CPU (unidades de 100 ns) como h:mm:ss.
fn clock(time: u64) -> String {
    let s = time / 10_000_000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Abre os detalhes do processo, ou traz para a frente a janela dele que já
/// estiver aberta.
pub fn open(owner: HWND, pid: u32, create: i64, name: &str) {
    let existing = OPEN.with_borrow(|list| {
        list.iter().map(|&h| HWND(h as *mut c_void)).find(|&h| {
            state(h).is_some_and(|s| s.try_borrow().is_ok_and(|s| s.pid == pid && s.create == create))
        })
    });
    if let Some(hwnd) = existing {
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }

    // O que não muda durante a vida do processo é lido uma vez, aqui.
    let (path, command_line) = process::image(pid);
    let path = path.unwrap_or_default();
    let identity = process::identity(pid);
    let file = process::file_info(&path);

    let title = format!("Detalhes do processo — {name} ({pid})");
    let Ok(d) = Dialog::create(w!("ExploreYourSystemDetails"), &title, wndproc, WIDTH, HEIGHT, Some(owner), false) else {
        return;
    };
    let none = WINDOW_EX_STYLE(0);
    let mut pages: [Vec<HWND>; TABS.len()] = Default::default();
    let mut sheets: [Option<HWND>; TABS.len()] = Default::default();

    // Faixa de abas e botão de fechar, comuns a todas as páginas.
    let tabs = d.add(WC_TABCONTROLW, "", TCS_FOCUSNEVER | TCS_MULTILINE, none, ID_TABS, 8, 8, WIDTH - 16, 24);
    for (i, (label, _)) in TABS.into_iter().enumerate() {
        let mut text = localized(label);
        let item = TCITEMW { mask: TCIF_TEXT, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
        unsafe { send(tabs, TCM_INSERTITEMW, i, &item as *const _ as isize) };
    }
    // Num idioma de palavras longas as abas tomam mais de uma fileira: o resto desce com elas.
    let down = unsafe {
        let bottom = |i: usize| {
            let mut place = RECT::default();
            send(tabs, TCM_GETITEMRECT, i, &mut place as *mut _ as isize);
            place.bottom
        };
        let (all, one) = ((0..TABS.len()).map(bottom).max().unwrap_or(0), (0..TABS.len()).map(bottom).min().unwrap_or(0));
        let extra = (all - one).max(0) * 96 / d.px(96).max(1);
        let _ = SetWindowPos(tabs, None, 0, 0, d.px(WIDTH - 16), d.px(24 + extra), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        extra
    };
    let close = d.add(w!("BUTTON"), "Fechar", WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, none, ID_CLOSE, WIDTH - 10 - 86, HEIGHT - 36, 86, 26);

    // --- Aba Detalhes ---
    let text_style = SS_NOPREFIX | SS_ENDELLIPSIS;
    let mut label = |text: &str, x: i32, y: i32, w: i32, style: u32| {
        let control = d.add(w!("STATIC"), text, style, none, 0, x, y + down, w, 18);
        pages[0].push(control);
        control
    };
    let heading = [file.product.as_str(), file.description.as_str(), name].into_iter().find(|s| !s.is_empty()).unwrap_or("");
    let product = label(heading, 118, 44, WIDTH - 134, text_style);
    unsafe { send(product, WM_SETFONT, ui::font(d.dpi, true).0 as usize, 1) };
    label(&file.company, 118, 64, WIDTH - 134, text_style);
    label("Versão:", 16, 84, 100, 0);
    label(&file.version, 118, 84, WIDTH - 134, text_style);
    label("Linha de comando:", 16, 114, 300, 0);

    let mut field = |caption: &str, value: &str, y: i32, style: u32| {
        label(caption, 16, y, 150, 0);
        label(value, 170, y, WIDTH - 186, style)
    };
    field("Processo:", &path, 164, SS_NOPREFIX | SS_PATHELLIPSIS);
    let fixed = Fixed {
        user: identity.user.clone(),
        elevation: identity.elevation().to_string(),
        integrity: identity.integrity.to_string(),
        start: process::local_time(create),
        discovered: process::local_time(crate::discovered::seen(&path)),
    };

    // Os demais campos ficam numa lista; o botão direito escolhe quais.
    let fields_style = WS_TABSTOP.0 | WS_BORDER.0 | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS;
    let fields = d.add(WC_LISTVIEWW, "", fields_style, none, ID_FIELDS, 8, 190 + down, WIDTH - 16, HEIGHT - 190 - 46 - down);
    unsafe {
        send(fields, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize);
        let _ = SetWindowTheme(fields, w!("Explorer"), None);
        for (i, (title, width)) in [("Campo (botão direito para escolher)", 260), ("Valor", 418)].into_iter().enumerate() {
            let mut text = localized(title);
            let column = LVCOLUMNW { mask: LVCF_TEXT | LVCF_WIDTH, cx: ui::column_width(title, width, d.dpi).max(d.px(width)), pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
            send(fields, LVM_INSERTCOLUMNW, i, &column as *const _ as isize);
        }
    }
    pages[0].push(fields);

    let edit_style = WS_TABSTOP.0 | (ES_AUTOHSCROLL | ES_READONLY) as u32;
    let command = d.add(w!("EDIT"), command_line.as_deref().unwrap_or(""), edit_style, WS_EX_CLIENTEDGE, 0, 16, 132 + down, WIDTH - 32, 22);
    pages[0].push(command);

    // O ícone grande do executável, no canto.
    let icon_control = d.add(w!("STATIC"), "", SS_ICON, none, 0, 16, 44 + down, 32, 32);
    pages[0].push(icon_control);
    let mut icon = HICON::default();
    if !path.is_empty() {
        let mut info = SHFILEINFOW::default();
        unsafe {
            SHGetFileInfoW(
                PCWSTR(wide(&crate::compat::native(&path)).as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut info),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            );
            icon = info.hIcon;
            if !icon.is_invalid() {
                send(icon_control, STM_SETICON, icon.0 as usize, 0);
            }
        }
    }

    // --- As abas que são uma folha ---
    let children: Arc<Mutex<Vec<procsheets::Child>>> = Default::default();
    for (i, (_, shape)) in TABS.into_iter().enumerate() {
        let Some(shape) = shape else { continue };
        let read: sheet::Read = match i {
            1 => std::sync::Arc::new(move || procsheets::modules(pid, create)),
            3 => std::sync::Arc::new(move || procsheets::security(pid)),
            4 => std::sync::Arc::new(move || procsheets::memory(pid)),
            5 => std::sync::Arc::new(move || procsheets::objects(pid)),
            6 => std::sync::Arc::new(move || procsheets::environment(pid)),
            7 => std::sync::Arc::new(move || crate::windowlist::of_process(pid)),
            8 => std::sync::Arc::new(move || crate::connections::of_process(pid)),
            _ => {
                let children = children.clone();
                std::sync::Arc::new(move || procsheets::children(&children))
            }
        };
        let list = sheet::add(&d, ID_SHEET + i, 8, 40 + down, WIDTH - 16, HEIGHT - 40 - 46 - down, shape, read);
        pages[i].push(list);
        sheets[i] = Some(list);
    }
    ui::restore_widths(fields, FIELDS_KEY);

    // --- Aba Gráficos ---
    let graphs = crate::procgraphs::add(&d, ID_GRAPHS, 8, 40 + down, WIDTH - 16, HEIGHT - 40 - 46 - down);
    let choose = d.add(w!("BUTTON"), "Escolher os gráficos…", WS_TABSTOP.0 | BS_PUSHBUTTON as u32, none, ID_CHOOSE, 8, HEIGHT - 36, (ui::check_width("Escolher os gráficos…", 160, d.dpi) * 96 / d.px(96).max(1)).max(160), 26);
    pages[GRAPHS].extend([graphs, choose]);

    let state = Box::new(RefCell::new(State {
        pid,
        create,
        name: name.to_string(),
        path: path.clone(),
        tabs,
        pages,
        sheets,
        fields,
        choice: 0,
        lines: Vec::new(),
        shown: Vec::new(),
        fixed,
        graphs,
        children,
        ended: false,
        icon,
    }));
    unsafe { SetWindowLongPtrW(d.hwnd, GWLP_USERDATA, Box::into_raw(state) as crate::compat::WindowLong) };
    OPEN.with_borrow_mut(|list| list.push(d.hwnd.0 as isize));

    show_page(d.hwnd, 0);
    update(d.hwnd);
    d.show();
    unsafe {
        let _ = SetFocus(Some(close));
    }
}

/// Mostra os controles da aba escolhida e esconde os das outras.
fn show_page(hwnd: HWND, page: usize) {
    let Some(state) = state(hwnd) else { return };
    let (pages, tabs, sheet, ended) = {
        let Ok(s) = state.try_borrow() else { return };
        (s.pages.clone(), s.tabs, s.sheets.get(page).copied().flatten(), s.ended)
    };
    unsafe {
        send(tabs, TCM_SETCURSEL, page, 0);
        for (i, controls) in pages.iter().enumerate() {
            for &control in controls {
                let _ = ShowWindow(control, if i == page { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }
    crate::fit::page(hwnd);
    // De quem já terminou fica o que se leu.
    if let Some(list) = sheet.filter(|_| !ended) {
        sheet::load(list);
    }
}

/// Atualiza todas as janelas de detalhes abertas. Chamado a cada tique, fora
/// do empréstimo do estado do programa (mexe em controles).
pub fn refresh() {
    for hwnd in OPEN.with_borrow(|list| list.clone()) {
        update(HWND(hwnd as *mut c_void));
    }
}

/// Anota as larguras da lista de campos, para a próxima janela abrir com elas.
fn remember_widths(hwnd: HWND) {
    let Some(Ok(fields)) = state(hwnd).map(|s| s.try_borrow().map(|s| s.fields)) else { return };
    ui::remember_widths(fields, FIELDS_KEY, 2);
}

fn update(hwnd: HWND) {
    let Some(state) = state(hwnd) else { return };
    let Ok((pid, create, ended, sheets)) = state.try_borrow().map(|s| (s.pid, s.create, s.ended, s.sheets)) else { return };
    if ended {
        return;
    }
    for list in sheets.into_iter().flatten() {
        sheet::tick(list);
    }
    // `None` de fora: o estado do programa está ocupado; fica para o próximo tique.
    let Some(live) = with_app(|app| Live::read(&app.metrics, pid, create, crate::perf::style(&app.store))) else { return };
    let Some(live) = live else {
        // O processo terminou: os últimos números ficam na tela.
        let title = state.try_borrow_mut().map(|mut s| {
            s.ended = true;
            format!("Detalhes do processo — {} ({}) — encerrado", s.name, s.pid)
        });
        if let Ok(title) = title {
            unsafe {
                let _ = SetWindowTextW(hwnd, PCWSTR(localized(&title).as_ptr()));
            }
        }
        return;
    };
    let objects = process::gui_objects(pid);
    let affinity = process::affinity(pid);
    let (lines, choice) = (field_lines(), CHOICE.get());
    remember_widths(hwnd);

    // Guarda o que mudou e sai do empréstimo antes de falar com os controles.
    let (rebuild, changed, lines, fields, graphs) = {
        let Ok(mut s) = state.try_borrow_mut() else { return };
        let s = &mut *s;
        let context = Context { p: &live.p, parent: &live.parent, fixed: &s.fixed, objects, affinity, average_cpu: live.average_cpu, uptime: live.uptime.clone(), path: &s.path, services: &live.services, starter: &live.starter, tick: live.tick };
        let value = |line: &Line<usize>| match line {
            Line::Head { .. } => String::new(),
            Line::Item { item, .. } => (FIELDS[*item].value)(&context),
        };
        // Um campo com vários valores tem um por linha, com um tracinho.
        let (mut texts, mut rows) = (Vec::new(), Vec::new());
        for line in lines {
            let text = value(&line);
            let items = match &line {
                Line::Item { item, .. } => crate::several::field(FIELDS[*item].key, &text),
                Line::Head { .. } => Vec::new(),
            };
            rows.push((line.clone(), true));
            texts.push(if items.is_empty() { text } else { format!("{} itens", items.len()) });
            for item in items {
                rows.push((line.clone(), false));
                texts.push(format!("– {item}"));
            }
        }
        // Mudou a escolha de campos ou quantos valores um deles tem: a lista é refeita do zero.
        let rebuild = s.choice != choice || s.lines != rows;
        if rebuild {
            s.choice = choice;
            s.shown = vec![String::new(); texts.len()];
            s.lines = rows.clone();
        }
        let lines = rows;
        let mut changed = Vec::new();
        for (row, (slot, text)) in s.shown.iter_mut().zip(texts).enumerate() {
            if *slot != text {
                changed.push((row, localized(&text)));
                *slot = text;
            }
        }
        if let Ok(mut children) = s.children.lock() {
            procsheets::follow(&mut children, live.children);
        }
        (rebuild, changed, lines, s.fields, s.graphs)
    };
    unsafe {
        if rebuild {
            send(fields, LVM_DELETEALLITEMS, 0, 0);
            for (row, (line, first)) in lines.iter().enumerate() {
                let mut label = match line {
                    _ if !first => vec![0],
                    Line::Head { id, count, .. } => wide(&branch::title(id, *count)),
                    Line::Item { item, inside } => wide(&format!("{}{}", if *inside { branch::INDENT } else { "" }, crate::lang::tr(FIELDS[*item].label))),
                };
                let item = LVITEMW { mask: LVIF_TEXT, iItem: row as i32, pszText: PWSTR(label.as_mut_ptr()), ..Default::default() };
                send(fields, LVM_INSERTITEMW, 0, &item as *const _ as isize);
            }
        }
        for (row, mut text) in changed {
            let item = LVITEMW { iSubItem: 1, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
            send(fields, LVM_SETITEMTEXTW, row, &item as *const _ as isize);
        }
    }
    crate::procgraphs::push(graphs, live.tick, &live.values, live.style);
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            // Enter (1) e Esc (2) fecham, além do próprio botão.
            let id = wparam.0 & 0xFFFF;
            if matches!(id, 1 | ID_CLOSE) {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            } else if id == ID_CHOOSE && lparam.0 != 0 {
                let mut place = RECT::default();
                let _ = unsafe { GetWindowRect(HWND(lparam.0 as *mut c_void), &mut place) };
                crate::procgraphs::menu(hwnd, POINT { x: place.left, y: place.bottom });
            } else if lparam.0 == 0 && (CMD_DEFAULT_FIELDS..=CMD_FIELD + FIELDS.len()).contains(&id) {
                toggle_field(if id == CMD_DEFAULT_FIELDS { id } else { id - CMD_FIELD });
            }
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            let lists = state(hwnd).and_then(|s| s.try_borrow().ok().map(|s| [s.fields, s.graphs]));
            if let Some(which) = lists.and_then(|lists| lists.iter().position(|list| list.0 as usize == wparam.0)) {
                let mut at = POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 };
                if at.x == -1 && at.y == -1 {
                    // Pelo teclado não há posição: abre no canto da lista.
                    let mut area = RECT::default();
                    let _ = unsafe { GetWindowRect(HWND(wparam.0 as *mut c_void), &mut area) };
                    at = POINT { x: area.left + 40, y: area.top + 40 };
                }
                if which == 0 { fields_menu(hwnd, at) } else { crate::procgraphs::menu(hwnd, at) }
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            if let Some(answer) = sheet::notify(header, lparam) {
                return answer;
            }
            if header.idFrom == ID_TABS && header.code == TCN_SELCHANGE {
                let page = unsafe { send(header.hwndFrom, TCM_GETCURSEL, 0, 0) }.max(0) as usize;
                show_page(hwnd, page);
            } else if header.idFrom == ID_FIELDS {
                let head = |row: usize| {
                    let state = state(hwnd)?.try_borrow().ok()?;
                    let (id, count, open) = state.lines.get(row)?.0.head()?;
                    Some((id.to_string(), count, open))
                };
                if header.code == NM_CUSTOMDRAW {
                    // SAFETY: header e lparam são deste mesmo aviso.
                    let text = |(id, count, open): (String, usize, bool)| (branch::title(&id, count), open);
                    return unsafe { branch::draw(header, lparam, |row| head(row).map(text)) };
                }
                // SAFETY: idem.
                if let Some((row, want)) = unsafe { branch::asked(header, lparam) }
                    && let Some((id, _, open)) = head(row)
                    && branch::toggle(FIELDS_KEY, &id, open, want)
                {
                    // Todas as janelas abertas seguem o mesmo.
                    CHOICE.set(CHOICE.get().wrapping_add(1));
                    refresh();
                    branch::focus(header.hwndFrom, row);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            ui::forget(hwnd);
            remember_widths(hwnd);
            for list in state(hwnd).and_then(|s| s.try_borrow().ok().map(|s| s.sheets)).into_iter().flatten().flatten() {
                sheet::forget(list);
            }
            OPEN.with_borrow_mut(|list| list.retain(|h| *h != hwnd.0 as isize));
            unsafe {
                let state = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut RefCell<State>;
                if !state.is_null() {
                    let state = Box::from_raw(state);
                    let icon = state.borrow().icon;
                    if !icon.is_invalid() {
                        let _ = DestroyIcon(icon);
                    }
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tudo o que a lista de processos mostra numa coluna aparece aqui: num
    /// campo escolhível, com o mesmo nome, ou no alto da janela.
    #[test]
    fn toda_coluna_tem_campo() {
        const ON_TOP: [&str; 6] = ["Nome da imagem", "PID", "Nome da empresa", "Descrição", "Caminho", "Parâmetros"];
        for title in crate::window::column_titles() {
            // "Processo pai (PID)" num campo só: nome e número juntos.
            let found = title == "PID do pai" || ON_TOP.contains(&title) || FIELDS.iter().any(|f| f.label == title);
            assert!(found, "falta o campo \"{title}\"");
        }
        let keys: std::collections::HashSet<&str> = FIELDS.iter().map(|f| f.key).collect();
        assert_eq!(keys.len(), FIELDS.len(), "chave repetida");
    }

    #[test]
    fn todo_dado_de_processo_tem_um_assunto() {
        for key in FIELDS.iter().map(|f| f.key).chain(crate::window::column_keys()) {
            assert!(branch::has_subject(key), "{key}");
        }
    }
}
