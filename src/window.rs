//! Janela principal: abas de Processos e Performance.
//!
//! A lista de processos é uma ListView nativa em modo virtual (LVS_OWNERDATA):
//! o controle não guarda nada, só pergunta o texto das linhas que estão na
//! tela. A cada tique reconstruímos a lista de linhas a partir do coletor e
//! pedimos para repintar só o que mudou. A janela inteira é destruída ao
//! fechar, devolvendo a memória; com ela fechada o programa volta ao modo leve.
//!
//! Regra de reentrância: mensagens enviadas aos controles podem voltar na hora
//! como WM_NOTIFY/WM_COMMAND. Por isso tudo que fala com os controles roda
//! fora do empréstimo do estado (`with_app`), e os métodos de `Window` só
//! mexem em dados.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::iter::once;
use std::sync::atomic::{AtomicBool, Ordering as Atomic};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOW, CreateFontIndirectW, DeleteObject, ETO_OPAQUE, ExtTextOutW, FillRect, GetSysColorBrush, HDC, HFONT, InvalidateRect,
    PtInRect, SelectObject, SetBkColor, SetBkMode, TRANSPARENT,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows::Win32::UI::Controls::{
    CDDS_ITEMPREPAINT, CDDS_PREPAINT, CDRF_DODEFAULT, CDRF_NEWFONT, CDRF_NOTIFYITEMDRAW, EM_SETCUEBANNER, EM_SETSEL,
    HIMAGELIST, ICC_BAR_CLASSES, ICC_LISTVIEW_CLASSES, ICC_TAB_CLASSES, ICC_TREEVIEW_CLASSES, ILC_COLOR32,
    CLR_NONE, INITCOMMONCONTROLSEX, ImageList_Create, ImageList_ReplaceIcon, ImageList_SetBkColor, InitCommonControlsEx,
    LVM_GETITEMSTATE,
    LIST_VIEW_ITEM_STATE_FLAGS, LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCFMT_RIGHT, LVCOLUMNW,
    LVHITTESTINFO, LVHT_ONITEMSTATEICON, LVIF_IMAGE, LVIF_INDENT, LVIF_STATE, LVIF_TEXT, LVIS_FOCUSED,
    LVIS_SELECTED, LVIS_STATEIMAGEMASK, LVITEMW, LVM_DELETECOLUMN, LVM_GETCOLUMNWIDTH, LVM_GETCOUNTPERPAGE,
    LVM_GETHEADER, LVM_GETITEMRECT, LVM_GETTOPINDEX, LVM_INSERTCOLUMNW, LVM_REDRAWITEMS, LVM_SETCALLBACKMASK,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETIMAGELIST, LVM_SETITEMCOUNT, LVM_SETITEMSTATE, LVM_SUBITEMHITTEST,
    LVN_COLUMNCLICK, LVN_GETDISPINFOW, LVN_ITEMCHANGED, LVN_KEYDOWN, LVS_EX_FULLROWSELECT,
    LVS_OWNERDATA, LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, LVSICF_NOINVALIDATEALL, LVSICF_NOSCROLL,
    LVSIL_SMALL, LVSIL_STATE, NM_CLICK, NM_CUSTOMDRAW, NM_DBLCLK, NMHDR, NMITEMACTIVATE, NMLISTVIEW,
    NMLVCUSTOMDRAW, NMLVDISPINFOW,
    NMLVKEYDOWN, SB_SETTEXTW, SBARS_SIZEGRIP, STATUSCLASSNAMEW, SetWindowTheme, TCIF_TEXT, TCITEMW,
    TCM_GETCURSEL, TCM_INSERTITEMW, TCM_SETCURSEL, TCN_SELCHANGE, TCS_FOCUSNEVER, WC_LISTVIEWW, WC_TABCONTROLW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, 
    GetKeyState, SetFocus, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F5, VK_LEFT, VK_RETURN, VK_RIGHT,
};
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_RADIOBUTTON, CW_USEDEFAULT, CheckMenuRadioItem,
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, EN_CHANGE, ES_AUTOHSCROLL,
    GetClientRect, GetWindowPlacement, GetWindowRect, GetWindowTextW, HMENU, IDC_ARROW, IDYES, IsIconic, IsWindowVisible, SetTimer, SetWindowPlacement, WINDOWPLACEMENT, WM_TIMER, LoadCursorW, MB_DEFBUTTON2,
    MB_ICONWARNING, MB_OK, MB_YESNO, MF_BYCOMMAND, MF_CHECKED, MF_GRAYED, MF_MENUBARBREAK, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MSG, MessageBoxW, MoveWindow, NONCLIENTMETRICSW, RegisterClassExW, SM_CXSMICON,
    SPI_GETNONCLIENTMETRICS, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, WM_INITMENU,
    SWP_NOSIZE, SWP_NOZORDER, HWND_NOTOPMOST, HWND_TOPMOST, SendMessageW, SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow, TPM_RETURNCMD,
    SetMenuDefaultItem, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND, WM_CONTEXTMENU,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_KEYDOWN, WM_NOTIFY, WM_SETFOCUS, WM_SETFONT, WM_SIZE,
    WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_CLIENTEDGE, WS_EX_TOOLWINDOW,
    WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, PWSTR, Result, w};

use crate::compat::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi, SystemParametersInfoForDpi};
use crate::keep::Mode;
use crate::lang::localized;
use crate::icon;
use crate::metrics::{Metrics, Proc, linger_ms};
use crate::order::Key;
use crate::perf::{Perf, thousands};
use crate::procinfo::{self, Datum};
use crate::process;
use crate::sections::{self, SECTIONS};
use crate::settings::Store;
use crate::table::Table;
use crate::with_app;

mod chips;
mod menu;
mod panel;
mod split;
mod statusbar;
mod tables;
pub use menu::SPEEDS;
#[cfg(test)]
pub use statusbar::KEY as STATUS_FIELDS_KEY;
pub use statusbar::{CHOOSE as STATUS_FIELDS, load as load_status_fields, open as choose_status_fields};
pub use tables::{migrate_columns, navigate, navigation_tree, reload as reload_table, set_navigation, set_tabs, tab_choices};

// --- Colunas ----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Col {
    Name,
    Pid,
    Cpu,
    CpuAverage,
    Memory,
    Private,
    Threads,
    Handles,
    Parent,
    CpuTime,
    KernelTime,
    UserTime,
    Read,
    Write,
    ReadOps,
    WriteOps,
    OtherOps,
    ReadBytes,
    WriteBytes,
    OtherBytes,
    Faults,
    Gdi,
    UserObjects,
    Session,
    Integrity,
    Virtualized,
    Priority,
    Affinity,
    CpuNow,
    CpusRecent,
    IdealCpus,
    IoPriority,
    MemoryPriority,
    Eco,
    Boost,
    Bits,
    Protection,
    InJob,
    ParentName,
    Uptime,
    Title,
    Responding,
    Switches,
    SwitchesRate,
    /// O processador e a memória dele com os dos processos que abriu.
    FamilyCpu,
    FamilyMemory,
    Running,
    Suspended,
    PeakVirtual,
    PeakPagedPool,
    PeakNonPagedPool,
    PeakThreads,
    Start,
    User,
    Company,
    Description,
    Path,
    Arguments,
    Gpu,
    GpuMemory,
    GpuShared,
    Npu,
    NpuMemory,
    Other,
    NetIn,
    NetOut,
    NetInBytes,
    NetOutBytes,
    Discovered,
    FaultsRate,
    HardFaults,
    HardRate,
    PrivateWs,
    PeakMemory,
    PeakPrivate,
    Virtual,
    PagedPool,
    NonPagedPool,
    Cycles,
    BasePriority,
    Elevated,
    Services,
    Starter,
    /// O que se pergunta ao processo sob demanda (`procinfo`).
    Fact(Datum),
}

struct ColumnDef {
    col: Col,
    /// Nome da coluna no arquivo de configurações.
    key: &'static str,
    title: &'static str,
    /// Largura inicial, em DIPs.
    width: i32,
    right: bool,
    /// Aparece por padrão?
    shown: bool,
}

const fn column(col: Col, key: &'static str, title: &'static str, width: i32, right: bool, shown: bool) -> ColumnDef {
    ColumnDef { col, key, title, width, right, shown }
}

/// Todas as colunas disponíveis, na ordem em que são exibidas.
const COLUMNS: [ColumnDef; 177] = [
    column(Col::Name, "name", "Nome da imagem", 300, false, true),
    column(Col::Pid, "pid", "PID", 64, true, true),
    column(Col::Cpu, "cpu", "CPU", 60, true, true),
    column(Col::CpuAverage, "cpu_avg", "Média de uso de CPU", 76, true, true),
    column(Col::Gpu, "gpu", "GPU", 60, true, false),
    column(Col::GpuMemory, "gpu_memory", "Memória de GPU (K)", 120, true, false),
    column(Col::GpuShared, "gpu_shared", "Mem. GPU compartilhada (K)", 160, true, false),
    column(Col::Npu, "npu", "NPU", 60, true, false),
    column(Col::NpuMemory, "npu_memory", "Memória de NPU (K)", 120, true, false),
    column(Col::Memory, "memory", "Mem usada (K)", 96, true, true),
    column(Col::Private, "private", "Tam. VM (K)", 96, true, true),
    column(Col::PrivateWs, "private_ws", "Mem privada em uso (K)", 140, true, false),
    column(Col::PeakMemory, "peak_memory", "Pico de mem usada (K)", 136, true, false),
    column(Col::PeakPrivate, "peak_private", "Pico de Tam. VM (K)", 130, true, false),
    column(Col::Virtual, "virtual", "Espaço virtual (K)", 120, true, false),
    column(Col::PagedPool, "paged_pool", "Pool paginado (K)", 116, true, false),
    column(Col::NonPagedPool, "nonpaged_pool", "Pool não paginado (K)", 136, true, false),
    column(Col::Threads, "threads", "Threads", 64, true, true),
    column(Col::Handles, "handles", "Identificadores", 100, true, false),
    column(Col::Parent, "parent", "PID do pai", 80, true, false),
    column(Col::CpuTime, "cpu_time", "Tempo CPU", 90, true, false),
    column(Col::KernelTime, "kernel_time", "Tempo privilegiado", 110, true, false),
    column(Col::UserTime, "user_time", "Tempo do usuário", 110, true, false),
    column(Col::Cycles, "cycles", "Ciclos de CPU", 130, true, false),
    column(Col::Read, "read", "Leitura por segundo", 110, true, false),
    column(Col::Write, "write", "Gravação por segundo", 120, true, false),
    column(Col::Other, "other", "Outras E/S por segundo", 136, true, false),
    column(Col::ReadOps, "read_ops", "Leituras E/S", 96, true, false),
    column(Col::WriteOps, "write_ops", "Gravações E/S", 96, true, false),
    column(Col::OtherOps, "other_ops", "Outros E/S", 96, true, false),
    column(Col::ReadBytes, "read_bytes", "Dados lidos E/S (K)", 120, true, false),
    column(Col::WriteBytes, "write_bytes", "Dados gravados E/S (K)", 130, true, false),
    column(Col::OtherBytes, "other_bytes", "Outros dados E/S (K)", 120, true, false),
    column(Col::NetIn, "net_in", "Rede recebida por segundo", 150, true, false),
    column(Col::NetOut, "net_out", "Rede enviada por segundo", 150, true, false),
    column(Col::NetInBytes, "net_in_bytes", "Rede recebida (K)", 120, true, false),
    column(Col::NetOutBytes, "net_out_bytes", "Rede enviada (K)", 120, true, false),
    column(Col::Faults, "faults", "Falhas de páginas", 110, true, false),
    column(Col::FaultsRate, "faults_rate", "Falhas de página por segundo", 170, true, false),
    column(Col::HardFaults, "hard_faults", "Falhas graves (E/S de memória)", 180, true, false),
    column(Col::HardRate, "hard_rate", "Falhas graves por segundo", 156, true, false),
    column(Col::Gdi, "gdi", "Objetos GDI", 84, true, false),
    column(Col::UserObjects, "user_objects", "Objetos de usuário", 110, true, false),
    column(Col::Session, "session", "Sessão", 56, true, false),
    column(Col::Integrity, "integrity", "Nível de integridade", 120, false, false),
    column(Col::Virtualized, "virtualized", "Virtualizado", 84, false, false),
    column(Col::Priority, "priority", "Prioridade", 130, false, false),
    column(Col::BasePriority, "base_priority", "Prioridade base", 100, true, false),
    column(Col::Elevated, "elevated", "Elevado", 70, false, false),
    column(Col::Affinity, "affinity", "Afinidade", 90, false, false),
    column(Col::CpuNow, "cpu_now", "Processador atual", 120, false, false),
    column(Col::CpusRecent, "cpus_recent", "Processadores usados (último intervalo)", 210, false, false),
    column(Col::IdealCpus, "ideal_cpus", "Processadores (ideais das threads)", 190, false, false),
    column(Col::IoPriority, "io_priority", "Prioridade de E/S", 110, false, false),
    column(Col::MemoryPriority, "memory_priority", "Prioridade de memória", 130, false, false),
    column(Col::Eco, "eco", "Modo de eficiência", 110, false, false),
    column(Col::Boost, "boost", "Impulso de prioridade", 130, false, false),
    column(Col::Bits, "bits", "Plataforma", 76, false, false),
    column(Col::Protection, "protection", "Proteção", 120, false, false),
    column(Col::InJob, "in_job", "Em objeto de trabalho", 130, false, false),
    column(Col::ParentName, "parent_name", "Processo pai", 160, false, false),
    column(Col::Uptime, "uptime", "Tempo ligado", 100, true, false),
    column(Col::Title, "title", "Título da janela", 260, false, false),
    column(Col::Responding, "responding", "Estado da janela", 110, false, false),
    column(Col::Switches, "switches", "Trocas de contexto", 130, true, false),
    column(Col::SwitchesRate, "switches_rate", "Trocas de contexto por segundo", 180, true, false),
    column(Col::Running, "running", "Threads em execução", 130, true, false),
    column(Col::Suspended, "suspended", "Suspenso", 76, false, false),
    column(Col::PeakVirtual, "peak_virtual", "Pico de espaço virtual (K)", 160, true, false),
    column(Col::PeakPagedPool, "peak_paged_pool", "Pico de pool paginado (K)", 160, true, false),
    column(Col::PeakNonPagedPool, "peak_nonpaged_pool", "Pico de pool não paginado (K)", 180, true, false),
    column(Col::PeakThreads, "peak_threads", "Pico de threads", 110, true, false),
    column(Col::Start, "start", "Horário de inicialização", 140, false, false),
    column(Col::Discovered, "discovered", "Descoberto em", 140, false, false),
    column(Col::User, "user", "Usuário", 170, false, false),
    column(Col::Company, "company", "Nome da empresa", 180, false, false),
    column(Col::Description, "description", "Descrição", 240, false, false),
    column(Col::Path, "path", "Caminho", 360, false, false),
    column(Col::Arguments, "args", "Parâmetros", 520, false, true),
    column(Col::Services, "services", "Serviços", 260, false, false),
    column(Col::Starter, "starter", "Iniciado por", 170, false, false),
    column(Col::Fact(Datum::Version), "version", "Versão", 110, false, false),
    column(Col::Fact(Datum::Product), "product", "Nome do produto", 180, false, false),
    column(Col::Fact(Datum::FileSize), "file_size", "Tamanho do arquivo (K)", 130, true, false),
    column(Col::Fact(Datum::FileCreated), "file_created", "Arquivo criado em", 140, false, false),
    column(Col::Fact(Datum::FileModified), "file_modified", "Arquivo modificado em", 140, false, false),
    column(Col::Fact(Datum::Built), "built", "Compilado em", 140, false, false),
    column(Col::Fact(Datum::Signature), "signature", "Assinatura", 110, false, false),
    column(Col::Fact(Datum::Signer), "signer", "Signatário", 190, false, false),
    column(Col::Fact(Datum::Subsystem), "subsystem", "Tipo de programa", 120, false, false),
    column(Col::Fact(Datum::FileGuards), "file_guards", "Proteções do arquivo", 200, false, false),
    column(Col::Fact(Datum::Architecture), "architecture", "Arquitetura", 90, false, false),
    column(Col::Fact(Datum::Package), "package", "Pacote da loja", 260, false, false),
    column(Col::Fact(Datum::AppId), "app_id", "Identidade do aplicativo", 260, false, false),
    column(Col::Fact(Datum::Runtime), "runtime", "Ambiente .NET", 150, false, false),
    column(Col::Fact(Datum::Critical), "critical", "Essencial para o Windows", 150, false, false),
    column(Col::Fact(Datum::Directory), "directory", "Pasta de trabalho", 240, false, false),
    column(Col::Fact(Datum::PeakHandles), "peak_handles", "Pico de identificadores", 140, true, false),
    column(Col::Fact(Datum::Sid), "sid", "SID do usuário", 260, false, false),
    column(Col::Fact(Datum::Logon), "logon", "Sessão de logon", 110, false, false),
    column(Col::Fact(Datum::UiAccess), "ui_access", "Acesso à interface (UIAccess)", 170, false, false),
    column(Col::Fact(Datum::Container), "container", "SID do AppContainer", 260, false, false),
    column(Col::Fact(Datum::CpuSets), "cpu_sets", "Conjuntos de processadores", 160, false, false),
    column(Col::Fact(Datum::CpuGroups), "cpu_groups", "Grupos de processadores", 150, false, false),
    column(Col::Fact(Datum::SharedWs), "shared_ws", "Mem compartilhada em uso (K)", 180, true, false),
    column(Col::Fact(Datum::Grown), "grown", "Crescimento da memória (K)", 170, true, false),
    column(Col::Fact(Datum::GrowthRate), "growth_rate", "Crescimento da memória por hora (K)", 210, true, false),
    column(Col::Fact(Datum::MinWs), "min_ws", "Mínimo reservado de mem usada (K)", 200, true, false),
    column(Col::Fact(Datum::MaxWs), "max_ws", "Limite de mem usada (K)", 150, true, false),
    column(Col::Fact(Datum::DiskRead), "disk_read", "Leitura do disco por segundo", 170, true, false),
    column(Col::Fact(Datum::DiskWrite), "disk_write", "Gravação no disco por segundo", 180, true, false),
    column(Col::Fact(Datum::DiskReadBytes), "disk_read_bytes", "Lido do disco (K)", 120, true, false),
    column(Col::Fact(Datum::DiskWriteBytes), "disk_write_bytes", "Gravado no disco (K)", 130, true, false),
    column(Col::Fact(Datum::Dpi), "dpi", "Escala da tela", 130, false, false),
    column(Col::Fact(Datum::PeakGdi), "peak_gdi", "Pico de objetos GDI", 130, true, false),
    column(Col::Fact(Datum::PeakUser), "peak_user", "Pico de objetos de usuário", 160, true, false),
    column(Col::Fact(Datum::GdiShare), "gdi_share", "Objetos GDI (% do limite)", 150, true, false),
    column(Col::Fact(Datum::UserShare), "user_share", "Objetos de usuário (% do limite)", 180, true, false),
    column(Col::Fact(Datum::Upscalers), "upscalers", "Ampliação de imagem (DLSS, FSR, XeSS)", 230, false, false),
    column(Col::Fact(Datum::Guard(0)), "guard_dep", "DEP", 80, false, false),
    column(Col::Fact(Datum::Guard(1)), "guard_aslr", "ASLR", 80, false, false),
    column(Col::Fact(Datum::Guard(2)), "guard_cfg", "Controle de fluxo (CFG)", 191, false, false),
    column(Col::Fact(Datum::Guard(3)), "guard_shadow_stack", "Pilha protegida pelo processador", 254, false, false),
    column(Col::Fact(Datum::Guard(4)), "guard_dynamic_code", "Código gerado na hora proibido", 240, false, false),
    column(Col::Fact(Datum::Guard(5)), "guard_signature", "Só módulos assinados", 170, false, false),
    column(Col::Fact(Datum::Guard(6)), "guard_child", "Criação de processos proibida", 233, false, false),
    column(Col::Fact(Datum::Guard(7)), "guard_win32k", "Chamadas gráficas ao kernel proibidas", 289, false, false),
    column(Col::Fact(Datum::Guard(8)), "guard_handles", "Identificador inválido derruba o programa", 317, false, false),
    column(Col::Fact(Datum::Guard(9)), "guard_extension", "Extensões de outros programas proibidas", 303, false, false),
    column(Col::Fact(Datum::Guard(10)), "guard_font", "Só fontes do sistema", 170, false, false),
    column(Col::Fact(Datum::Guard(11)), "guard_image", "Módulos da rede proibidos", 205, false, false),
    column(Col::Fact(Datum::Net), "dotnet", "Código .NET", 100, false, false),
    column(Col::Fact(Datum::Original), "original", "Nome original do arquivo", 170, false, false),
    column(Col::Fact(Datum::Copyright), "copyright", "Direitos autorais", 240, false, false),
    column(Col::Fact(Datum::Origin), "origin", "Baixado de", 260, false, false),
    column(Col::Fact(Datum::Compat), "compatibility", "Modo de compatibilidade", 200, false, false),
    column(Col::Fact(Datum::Sha256), "sha256", "SHA-256 do arquivo", 430, false, false),
    column(Col::Fact(Datum::Devices), "devices", "Câmera, microfone e localização", 230, false, false),
    column(Col::Fact(Datum::Sound), "sound", "Som", 180, false, false),
    column(Col::Fact(Datum::Connections), "connections", "Conexões abertas", 120, true, false),
    column(Col::Fact(Datum::Listening), "listening", "Portas em escuta", 120, true, false),
    column(Col::Fact(Datum::GpuCard), "gpu_card", "Placa de vídeo em uso", 190, false, false),
    column(Col::Fact(Datum::GpuEngine), "gpu_engine", "Motor da placa em uso", 190, false, false),
    column(Col::Fact(Datum::Debugged), "debugged", "Sendo depurado", 120, false, false),
    column(Col::Fact(Datum::Shortcut), "shortcut", "Aberto pelo atalho", 260, false, false),
    column(Col::Fact(Datum::Guard(12)), "guard_sehop", "Tratadores de erro conferidos (SEHOP)", 270, false, false),
    column(Col::Fact(Datum::Guard(13)), "guard_redirection", "Desvios de pasta sem administrador recusados", 310, false, false),
    column(Col::FamilyCpu, "family_cpu", "CPU com os filhos", 120, true, false),
    column(Col::FamilyMemory, "family_memory", "Mem usada com os filhos (K)", 170, true, false),
    column(Col::Fact(Datum::Kind), "kind", "Tipo", 100, false, false),
    column(Col::Fact(Datum::Status), "status", "Estado", 150, false, false),
    column(Col::Fact(Datum::MemoryShare), "memory_share", "Mem usada (% da RAM)", 150, true, false),
    column(Col::Fact(Datum::CpuPeak), "cpu_peak", "Pico de uso de CPU", 130, true, false),
    column(Col::Fact(Datum::Idle), "idle", "Sem usar a CPU há", 130, true, false),
    column(Col::Fact(Datum::Children), "children", "Processos filhos", 110, true, false),
    column(Col::Fact(Datum::Windows), "windows", "Janelas abertas", 110, true, false),
    column(Col::Fact(Datum::ModuleCount), "modules", "Módulos carregados", 130, true, false),
    column(Col::Fact(Datum::OnDisk), "on_disk", "Arquivo no disco", 180, false, false),
    column(Col::Fact(Datum::Asked), "asked", "Permissão que pede", 170, false, false),
    column(Col::Fact(Datum::MadeFor), "made_for", "Feito para o Windows", 160, false, false),
    column(Col::Fact(Datum::Oldest), "oldest", "Versão mínima do Windows", 170, false, false),
    column(Col::Fact(Datum::LongPaths), "long_paths", "Aceita caminhos longos", 150, false, false),
    column(Col::Fact(Datum::Restricted), "restricted", "Conta com restrições", 140, false, false),
    column(Col::Fact(Datum::Where), "where", "Onde roda", 220, false, false),
    column(Col::Fact(Datum::Coarse), "coarse", "Relógio mais preciso negado", 180, false, false),
    column(Col::Fact(Datum::ExitCode), "exit_code", "Código de saída", 110, true, false),
    column(Col::Fact(Datum::GpuPriority), "gpu_priority", "Prioridade na placa de vídeo", 180, false, false),
    column(Col::Fact(Datum::GpuCommitted), "gpu_committed", "Mem. GPU comprometida (K)", 150, true, false),
    column(Col::Fact(Datum::GpuWork(0)), "gpu_3d", "GPU em 3D", 80, true, false),
    column(Col::Fact(Datum::GpuWork(1)), "gpu_decode", "GPU na decodificação de vídeo", 190, true, false),
    column(Col::Fact(Datum::GpuWork(2)), "gpu_encode", "GPU na codificação de vídeo", 180, true, false),
    column(Col::Fact(Datum::GpuWork(3)), "gpu_compute", "GPU em cálculos", 110, true, false),
    column(Col::Fact(Datum::GpuWork(4)), "gpu_copy", "GPU em cópias", 100, true, false),
    column(Col::Fact(Datum::Guard(14)), "guard_xfg", "Controle de fluxo reforçado (XFG)", 220, false, false),
    column(Col::Fact(Datum::Guard(15)), "guard_payload", "Defesas contra código injetado (EAF, IAF, ROP)", 300, false, false),
    column(Col::Fact(Datum::Guard(16)), "guard_side_channel", "Defesas contra vazamento entre processos no processador", 330, false, false),
    column(Col::Fact(Datum::Guard(17)), "guard_filter", "Chamadas ao Windows filtradas", 200, false, false),
];

/// O que abre a lista das escolhas permanentes, igual em todo lugar.
pub const KEEP_LIST: &str = "Ver as escolhas permanentes…";

/// Nome, classe para `SetPriorityClass` e prioridade base de cada nível.
pub const PRIORITIES: [(&str, u32, i32); 6] = [
    ("Tempo real", 256, 24),
    ("Alta", 128, 13),
    ("Acima do normal", 32768, 10),
    ("Normal", 32, 8),
    ("Abaixo do normal", 16384, 6),
    ("Ocioso", 64, 4),
];

// Controles da janela.
const ID_SERVICES: usize = 10;
const ID_SYSTEM: usize = 11;
const ID_TREE: usize = 12;
const ID_ALL_USERS: usize = 13;
const ID_CHILDREN: usize = 14;
/// As duas escolhas sob "Exibir processos filho": quais filhos somem.
const ID_CHILDREN_SAME: usize = 15;
const ID_CHILDREN_ALL: usize = 16;
/// Rótulo e largura (DIPs) das caixas de exibição, na ordem dos IDs acima.
/// Na ordem dos identificadores, a partir de `ID_SERVICES`.
const CHECKS: [(&str, i32); 5] = [
    ("Exibir serviços", 118),
    ("Exibir entradas de sistema da Microsoft", 262),
    ("Exibir itens em árvore", 158),
    ("Processos de todos os usuários", 214),
    ("Exibir processos filho", 160),
];

/// As subcaixas de "Exibir processos filho" (rádio, uma ou outra), na ordem
/// de `ID_CHILDREN_SAME`: valem com a caixa desmarcada.
const CHILD_KINDS: [(&str, i32); 2] = [("ocultar só os do mesmo programa", 200), ("ocultar todos", 96)];

// Comandos sobre o processo selecionado (menu de contexto e teclado).
const CMD_DETAILS: usize = 1000;
const CMD_KILL: usize = 1001;
const CMD_KILL_TREE: usize = 1002;
const CMD_SUSPEND: usize = 1003;
const CMD_RESUME: usize = 1004;
const CMD_RESTART: usize = 1005;
const CMD_FRONT: usize = 1006;
const CMD_PROPERTIES: usize = 1007;
const CMD_EXPLORE: usize = 1008;
const CMD_WEB: usize = 1009;
const CMD_COPY: usize = 1010;
const CMD_COPY_PATH: usize = 1013;
const CMD_TRIM: usize = 1011;
const CMD_THREADS: usize = 1012;
const CMD_WAITING: usize = 1014;
/// Quem está com o arquivo do programa.
const CMD_WHO: usize = 1015;
/// Pôr o programa do processo para abrir com o Windows.
const CMD_START: usize = 1016;
// Os "sinais" que o Windows tem e os despejos de memória.
const CMD_SIGNAL_CLOSE: usize = 1020;
const CMD_SIGNAL_QUIT: usize = 1021;
const CMD_SIGNAL_END: usize = 1022;
const CMD_SIGNAL_CTRL_C: usize = 1023;
const CMD_SIGNAL_BREAK: usize = 1024;
const CMD_KILL_JOB: usize = 1025;
const CMD_DUMP: usize = 1030;
const CMD_DUMP_FULL: usize = 1031;
/// Prioridade de E/S: +0 muito baixa, +1 baixa, +2 normal.
const CMD_IO: usize = 1160;
/// Prioridade de memória: +0 a +4 = 1 (muito baixa) a 5 (normal).
const CMD_MEMORY: usize = 1170;
/// Prioridade na placa de vídeo: +0 (ociosa) a +4 (alta).
const CMD_GPU: usize = 1184;
/// Modo de eficiência e impulso de prioridade: +0 ligado, +1 desligado.
const CMD_ECO: usize = 1180;
const CMD_BOOST: usize = 1182;
/// Mais o modo (`keep::Mode`): liga ou desliga a escolha permanente dele.
const CMD_MODE_KEEP: usize = 1190;
/// Rodar só num processador: + o número dele.
const CMD_PIN: usize = 1210;
const CMD_PIN_ALL: usize = 1280;
/// Liga ou desliga a afinidade permanente do programa.
const CMD_AFFINITY_KEEP: usize = 1281;
/// Mais o índice em `PRIORITIES`.
const CMD_PRIORITY: usize = 1100;
/// Liga ou desliga a prioridade permanente do programa.
const CMD_PRIORITY_KEEP: usize = 1150;
/// Abre o diálogo de afinidade.
const CMD_AFFINITY: usize = 1200;
/// Abre o cadastro das ferramentas do usuário.
const CMD_TOOLS: usize = 1299;
/// Abre a lista das escolhas permanentes de todos os programas.
const CMD_KEEP_LIST: usize = 1298;
/// Mais o índice da ferramenta do usuário.
const CMD_TOOL: usize = 1300;
/// Os avisos do programa: abrir, fechar, e os níveis de `keep::BUSY_LEVELS` e
/// `keep::HEAVY_LEVELS` (o primeiro de cada um é "Não avisar").
const CMD_ALERT_OPENS: usize = 1370;
const CMD_ALERT_CLOSES: usize = 1371;
const CMD_ALERT_BUSY: usize = 1372;
const CMD_ALERT_HEAVY: usize = 1380;

// Destaques (COLORREF, 0x00BBGGRR).
/// Fundos dos destaques das listas (COLORREF): novo, encerrado,
/// serviço. O usuário pode trocar em Opções ▸ Aparência.
pub const HIGHLIGHT_DEFAULTS: [u32; 3] = [0x00C8F0C8, 0x00AAAAFF, 0x00F3E3FF];
pub const HIGHLIGHT_KEYS: [&str; 3] = ["highlight.new", "highlight.ended", "highlight.service"];
static HIGHLIGHTS: [std::sync::atomic::AtomicU32; 3] = [
    std::sync::atomic::AtomicU32::new(HIGHLIGHT_DEFAULTS[0]),
    std::sync::atomic::AtomicU32::new(HIGHLIGHT_DEFAULTS[1]),
    std::sync::atomic::AtomicU32::new(HIGHLIGHT_DEFAULTS[2]),
];

pub fn highlight(which: usize) -> u32 {
    HIGHLIGHTS[which.min(2)].load(Atomic::Relaxed)
}

pub fn set_highlight(which: usize, color: u32) {
    HIGHLIGHTS[which.min(2)].store(color & 0x00FF_FFFF, Atomic::Relaxed);
}

/// Lê as cores gravadas ("RRGGBB") para os destaques.
pub fn load_highlights(store: &Store) {
    for (i, key) in HIGHLIGHT_KEYS.iter().enumerate() {
        let color = store.get(key).and_then(|text| u32::from_str_radix(text.trim(), 16).ok()).filter(|rgb| *rgb <= 0x00FF_FFFF);
        // No arquivo é RRGGBB; o Windows quer BBGGRR.
        set_highlight(i, color.map_or(HIGHLIGHT_DEFAULTS[i], |rgb| ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | (rgb >> 16)));
    }
}

/// Solta os alvos de desenho da janela principal e dos seus pedaços (a
/// opção da GPU mudou). Fora do empréstimo do estado só a Performance, que
/// mora nele; o resto tem estado próprio.
pub fn release_drawing() {
    with_app(|app| {
        if let Some(w) = app.window.as_mut() {
            w.perf.release();
        }
    });
    chips::release();
    panel::release();
}

/// Repinta as listas (as cores ou as casas decimais mudaram).
pub fn repaint() {
    if let Some(Some(lists)) = with_app(|app| app.window.as_ref().map(|w| [w.list, w.table_list])) {
        for list in lists {
            unsafe {
                let _ = InvalidateRect(Some(list), None, false);
            }
        }
    }
}
const TEXT_SYSTEM: u32 = 0x00808080;

/// Só para testes: abre a janela fora da área visível, sem tomar o foco.
pub static OFFSCREEN: AtomicBool = AtomicBool::new(false);

/// Mensagem para a janela principal: uma ação lenta, feita noutra thread,
/// terminou. `lparam` é um `Box<String>` com o erro (vazio = deu certo;
/// começado por `\u{1}` = aviso de sucesso a mostrar).
pub const WM_ACTION_DONE: u32 = tables::WM_SECTION_DONE;

fn def(col: Col) -> &'static ColumnDef {
    COLUMNS.iter().find(|d| d.col == col).unwrap()
}

/// Uma célula como aparece na tela, no idioma escolhido. O que veio dos
/// programas (nomes, caminhos, títulos) fica como está.
fn shown_text(col: Col, text: &str) -> std::borrow::Cow<'_, str> {
    match col {
        Col::Name | Col::ParentName | Col::Title | Col::User | Col::Company | Col::Description | Col::Path | Col::Arguments | Col::Services => text.into(),
        Col::Fact(datum) if datum.raw() => text.into(),
        // Enquanto não chega, o aviso é nosso; depois, é o nome no certificado.
        Col::Fact(Datum::Signer | Datum::Sha256) if text != crate::signature::WAITING => text.into(),
        _ => crate::lang::tr(text),
    }
}

/// Preferências de exibição. Vivem no `App` enquanto a janela está fechada,
/// para que ela reabra do jeito que foi deixada.
pub struct View {
    visible: Vec<Col>,
    /// Larguras já ajustadas pelo usuário, em DIPs (valem em qualquer escala).
    widths: Vec<(Col, i32)>,
    /// Coluna de ordenação e se é decrescente. `None` = ordem natural.
    sort: Option<(Col, bool)>,
    page: usize,
    /// Hierarquia pai → filho (quando não há filtro nem ordenação).
    tree: bool,
    /// Mostrar processos que hospedam serviços.
    services: bool,
    /// Mostrar entradas de sistema da Microsoft.
    system: bool,
    /// Mostrar processos de outros usuários.
    all_users: bool,
    /// Mostrar os processos filho do mesmo programa (as abas do Chrome, os
    /// auxiliares do VS Code…). Desligado, fica só o processo pai.
    children: bool,
    /// Com `children` desligado: esconde todo processo que tem pai vivo, e
    /// não só os do mesmo programa.
    children_all: bool,
    /// Navegar pela árvore lateral em vez das abas.
    nav_tree: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            visible: COLUMNS.iter().filter(|d| d.shown).map(|d| d.col).collect(),
            widths: Vec::new(),
            sort: None,
            page: 0,
            tree: true,
            services: true,
            system: true,
            all_users: true,
            children: true,
            children_all: false,
            nav_tree: false,
        }
    }
}

/// As larguras das colunas de processos, em DIPs.
const WIDTHS_KEY: &str = "window.columns.widths";

impl View {
    /// Lê as preferências gravadas; o que faltar ou vier inválido fica no padrão.
    pub fn load(store: &Store) -> Self {
        let mut view = Self::default();
        let by_key = |key: &str| COLUMNS.iter().find(|d| d.key == key).map(|d| d.col);
        if let Some(list) = store.get("window.columns") {
            let wanted: Vec<Col> = list.split(',').filter_map(by_key).collect();
            // Sempre na ordem de `COLUMNS`, e a coluna do nome nunca sai.
            view.visible = COLUMNS.iter().map(|d| d.col).filter(|c| *c == Col::Name || wanted.contains(c)).collect();
        }
        // Antes elas eram gravadas em pixels da tela de então.
        let old = || store.get("window.widths").map(|list| (list, unsafe { GetDpiForSystem() }.max(96) as i32));
        if let Some((list, dpi)) = store.get(WIDTHS_KEY).map(|list| (list, 96)).or_else(old) {
            view.widths = list
                .split(',')
                .filter_map(|entry| {
                    let (key, width) = entry.split_once(':')?;
                    let width = width.parse::<i32>().ok().filter(|w| (10..=4000).contains(w))?;
                    Some((by_key(key)?, width * 96 / dpi))
                })
                .collect();
        }
        if let Some((key, direction)) = store.get("window.sort").and_then(|v| v.split_once(':')) {
            view.sort = by_key(key).map(|c| (c, direction == "desc"));
        }
        view.page = store.number("window.page", 0).min(SECTIONS.len() as u32 - 1) as usize;
        view.nav_tree = store.flag("window.nav_tree", false);
        view.tree = store.flag("window.tree", true);
        view.services = store.flag("window.services", true);
        view.system = store.flag("window.system", true);
        view.all_users = store.flag("window.all_users", true);
        view.children = store.flag("window.children", true);
        view.children_all = store.flag("window.children.all", false);
        view
    }

    pub fn save(&self, store: &mut Store) {
        let columns: Vec<&str> = self.visible.iter().map(|c| def(*c).key).collect();
        store.set("window.columns", columns.join(","));
        let widths: Vec<String> = self.widths.iter().map(|(c, w)| format!("{}:{}", def(*c).key, w)).collect();
        store.set(WIDTHS_KEY, widths.join(","));
        store.remove("window.widths");
        let sort = match self.sort {
            Some((c, descending)) => format!("{}:{}", def(c).key, if descending { "desc" } else { "asc" }),
            None => String::new(),
        };
        store.set("window.sort", sort);
        store.set("window.page", self.page);
        store.set("window.tree", u8::from(self.tree));
        store.set("window.services", u8::from(self.services));
        store.set("window.system", u8::from(self.system));
        store.set("window.all_users", u8::from(self.all_users));
        store.set("window.children", u8::from(self.children));
        store.set("window.children.all", u8::from(self.children_all));
        store.set("window.nav_tree", u8::from(self.nav_tree));
    }

    fn flag(&mut self, id: usize) -> Option<&mut bool> {
        match id {
            ID_SERVICES => Some(&mut self.services),
            ID_SYSTEM => Some(&mut self.system),
            ID_TREE => Some(&mut self.tree),
            ID_ALL_USERS => Some(&mut self.all_users),
            ID_CHILDREN => Some(&mut self.children),
            _ => None,
        }
    }

    /// As mesmas preferências, mas abrindo na aba de Performance.
    pub fn performance(self) -> Self {
        Self { page: PAGE_PERFORMANCE, ..self }
    }
}

const PAGE_PROCESSES: usize = 0;
const PAGE_PERFORMANCE: usize = 1;

/// A página é só de gráficos (Performance)?
fn is_graphs(page: usize) -> bool {
    matches!(SECTIONS[page].kind, sections::Kind::Performance)
}

/// A página é uma das seções em lista genérica?
fn is_table(page: usize) -> bool {
    matches!(SECTIONS[page].kind, sections::Kind::Live(..) | sections::Kind::Slow(..) | sections::Kind::Network)
}

/// Profundidade máxima desenhada; além disso os filhos ficam no mesmo nível.
const MAX_DEPTH: u8 = 32;
/// Altura da faixa das abas e largura da caixa de filtro, em DIPs.
const STRIP_HEIGHT: i32 = 30;
const FILTER_WIDTH: i32 = 240;
/// Altura da faixa com as caixas de exibição, acima da lista.
const TOOLBAR_HEIGHT: i32 = 28;

pub struct Window {
    pub hwnd: HWND,
    tabs: HWND,
    /// Árvore lateral de seções e o título da seção (modo árvore).
    nav: HWND,
    nav_items: Vec<isize>,
    title: HWND,
    /// A lista genérica das seções e o seu conteúdo.
    table_list: HWND,
    table: Table,
    /// A coluna de dados que cada coluna da lista genérica mostra (o usuário
    /// pode esconder colunas pelo botão direito no cabeçalho).
    table_cols: Vec<usize>,
    filter_edit: HWND,
    /// Caixas de exibição, na ordem de `CHECKS`.
    checks: [HWND; CHECKS.len()],
    /// As subcaixas de "Exibir processos filho", na ordem de `CHILD_KINDS`.
    child_kinds: [HWND; CHILD_KINDS.len()],
    list: HWND,
    status: HWND,
    pub perf: Perf,
    icons: HIMAGELIST,
    font: HFONT,
    /// Para processos que têm filhos.
    bold: HFONT,
    dpi: u32,
    /// A conta sob a qual rodamos, para "Processos de todos os usuários".
    me: String,
    /// Pasta do Windows em minúsculas, com a barra final.
    windir: String,
    /// Processos fora da lista por causa das caixas de exibição e dos filtros rápidos.
    hidden: HashSet<u32>,
    /// Os botões dos filtros rápidos da lista de processos, e se a faixa
    /// ainda mostra os de outra página.
    process_facets: Vec<crate::filters::View>,
    process_facets_stale: bool,
    /// Os seletores das páginas de gráficos (Performance e Rede), na mesma faixa.
    graph_facets: Vec<crate::filters::View>,
    /// Onde começa, em pixels, a área que os gráficos da Rede e a lista dividem, e a altura dela.
    split_room: (i32, i32),
    /// A altura pedida pelos gráficos da página Rede na última arrumação (DIPs).
    pane: f32,
    /// Os processos com janela principal, e quando foi visto (tique).
    windowed: (u64, HashMap<u32, u32>),
    /// Donos dos processos segundo o serviço de sessões, e quando foi lido.
    owners: HashMap<u32, String>,
    owners_at: Option<Instant>,
    /// Processos (PID e criação) cujo executável já foi anotado em "Descoberto em".
    noted: HashSet<(u32, i64)>,
    view: View,
    /// Texto do filtro, em minúsculas. Vazio = sem filtro.
    filter: String,
    /// Linhas visíveis, na ordem em que aparecem.
    rows: Vec<Row>,
    /// Resumo do que cada linha mostrava no último `refresh`, para repintar
    /// só as que mudaram.
    shown: Vec<u64>,
    /// Rascunho de `refresh`: pares (pai, pid) ordenados.
    order: Vec<(u32, u32)>,
    collapsed: HashSet<u32>,
    selected: Option<u32>,
    selected_index: Option<usize>,
    /// Estamos mexendo na seleção por código: não é o usuário desmarcando.
    syncing: bool,
    /// Dados caros de obter, buscados só para linhas que chegam a aparecer.
    extra: HashMap<u32, Extra>,
    icon_by_path: HashMap<String, i32>,
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.font.into());
            let _ = DeleteObject(self.bold.into());
        }
    }
}

#[derive(Clone, Copy)]
struct Row {
    pid: u32,
    depth: u8,
    has_children: bool,
    expanded: bool,
    /// O processo tem filhos (mesmo que a lista não esteja em árvore).
    parent: bool,
}

/// Dados caros de obter; cada parte só é buscada quando alguém precisa dela.
struct Extra {
    create: i64,
    icon: i32,
    path: String,
    arguments: String,
    identity: Option<process::Identity>,
    file: Option<process::FileInfo>,
    /// Quando foram lidos, e os valores: afinidade e objetos (GDI, usuário).
    live: Option<(u64, Option<usize>, Option<(u32, u32)>)>,
    /// Idem: prioridades de E/S e memória, modo de eficiência, impulso.
    modes: Option<(u64, crate::actions::State)>,
    /// Idem: máscara dos processadores ideais das threads.
    ideal: Option<(u64, u64)>,
    /// Idem: título da janela principal e se ela parou de responder.
    front: Option<(u64, Option<(String, bool)>)>,
    /// Lido uma vez: 32/64 bits, objeto de trabalho, proteção.
    platform: Option<crate::actions::Platform>,
}

/// Chama `f` com as threads do processo, tiradas de um retrato de todas as
/// threads do sistema que é refeito de tempos em tempos.
fn with_threads<T>(pid: u32, tick: u64, f: impl FnOnce(&[u32]) -> T) -> T {
    THREADS.with_borrow_mut(|(at, map)| {
        if *at == u64::MAX || tick.saturating_sub(*at) >= LIVE_MS {
            *map = crate::actions::all_threads();
            *at = tick;
        }
        f(map.get(&pid).map_or(&[][..], |threads| threads))
    })
}

thread_local! {
    /// As threads de todos os processos, relidas de tempos em tempos: um
    /// retrato só serve a todas as linhas da coluna de processadores.
    static THREADS: std::cell::RefCell<(u64, HashMap<u32, Vec<u32>>)> = std::cell::RefCell::new((u64::MAX, HashMap::new()));
}

/// Como desenhar uma linha.
struct Style {
    text: Option<u32>,
    back: Option<u32>,
    font: Option<HFONT>,
}

/// O processo selecionado, copiado para agir fora do empréstimo do estado.
struct Target {
    pid: u32,
    create: i64,
    name: String,
    path: String,
    priority: i32,
    ended: bool,
    /// O processo e seus descendentes vivos, os pais antes dos filhos.
    tree: Vec<(u32, i64)>,
    /// O texto das colunas visíveis, separado por tabulações.
    row: String,
}

/// O que `apply` precisa dizer aos controles depois de um `refresh`.
pub struct Sync {
    list: HWND,
    status: HWND,
    /// Painel a repintar por inteiro (a página de Performance, quando visível).
    repaint: Option<HWND>,
    count: usize,
    /// `Some` quando a linha selecionada mudou de posição (ou deixou de existir).
    select: Option<Option<usize>>,
    /// Faixas de linhas (primeira, última) cujo conteúdo mudou.
    changed: Vec<(usize, usize)>,
    /// Repintar a lista inteira.
    invalidate: bool,
    status_text: Vec<u16>,
    /// Os filtros rápidos da seção, quando mudaram.
    chips: Option<Vec<crate::filters::View>>,
    /// Os gráficos do alto da lista mudaram de altura.
    relayout: bool,
}

/// Abre a janela já numa seção.
pub fn open_page(page: usize) {
    open();
    if let Some(Some(hwnd)) = with_app(|app| app.window.as_ref().map(|w| w.hwnd)) {
        unsafe { send(hwnd, WM_COMMAND, tables::CMD_PAGE + page, 0) };
    }
}

/// Abre a janela, ou traz para a frente se já estiver aberta.
pub fn open() {
    // Opção: vinda da bandeja, a janela abre maximizada. A instância de teste
    // fica fora da tela e nunca maximiza (iria parar no monitor do usuário).
    let maximize = option_on(MAXIMIZED_KEY) && !OFFSCREEN.load(Atomic::Relaxed);
    if let Some(Some(hwnd)) = with_app(|app| app.window.as_ref().map(|w| w.hwnd)) {
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, if maximize { windows::Win32::UI::WindowsAndMessaging::SW_MAXIMIZE } else { SW_RESTORE });
            }
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }
    let Some((instance, view, collapsed)) =
        with_app(|app| (app.instance, std::mem::take(&mut app.view), app.option(chips::COLLAPSED_KEY, false)))
    else {
        return;
    };
    let Ok(window) = Window::create(instance, view) else { return };
    chips::set_collapsed(collapsed);
    let hwnd = window.hwnd;

    let sync = with_app(|app| {
        app.metrics.sample_detail();
        let window = app.window.insert(window);
        window.perf.layout = crate::perf::Layout::load(&app.store);
        window.perf.net = crate::perf::NetView::load(&app.store);
        window.table.choices = crate::filters::load(&app.store);
        window.table.sorts = crate::table::load_sorts(&app.store);
        (window.table.collapsed, window.table.flat) = crate::table::load_tree(&app.store);
        window.refresh(&app.metrics)
    });
    menu::attach(hwnd);
    restore_place(hwnd);
    unsafe { SetTimer(Some(hwnd), TIMER_REMEMBER, REMEMBER_MS, None) };
    rebuild_columns();
    tables::prepare();
    show_page();
    layout(hwnd);
    if let Some(sync) = sync {
        apply(sync);
    }
    refresh_now(); // já com a seção certa preparada
    if option_on(TOPMOST_KEY) {
        set_topmost(true);
    }
    unsafe {
        if OFFSCREEN.load(Atomic::Relaxed) {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        } else {
            let _ = ShowWindow(hwnd, if maximize { windows::Win32::UI::WindowsAndMessaging::SW_SHOWMAXIMIZED } else { SW_SHOW });
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Fecha e abre de novo a janela, no mesmo lugar e na mesma seção: os textos
/// dela são postos ao criar os controles.
pub fn reopen() {
    if let Some(Some(hwnd)) = with_app(|app| app.window.as_ref().map(|w| w.hwnd)) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
        }
        open();
    }
}

/// Um liga/desliga da janela: aparece no menu Exibir e na aba "Geral" das
/// Opções, na mesma ordem.
pub struct Switch {
    key: &'static str,
    default: bool,
    /// O texto no menu, com a tecla de atalho marcada.
    menu: &'static str,
    /// O texto nas Opções.
    pub label: &'static str,
}

const TOPMOST_KEY: &str = "window.topmost";
/// A janela abre maximizada quando vem da bandeja.
const MAXIMIZED_KEY: &str = "window.maximized";
pub const HOTKEY_KEY: &str = "hotkey.show";
const FILE_INFO_KEY: &str = "window.fileinfo";
const STATUS_BAR_KEY: &str = "window.statusbar";
const STATUS_CORES_KEY: &str = "window.statuscores";

const fn switch(key: &'static str, default: bool, menu: &'static str, label: &'static str) -> Switch {
    Switch { key, default, menu, label }
}

/// Onde está a escolha dos campos da barra: ao lado do liga/desliga dela.
pub const STATUS_SWITCH: usize = 4;

pub const SWITCHES: [Switch; 6] = [
    switch(TOPMOST_KEY, false, "Manter a janela por &cima das outras", "Manter a janela por cima das outras"),
    switch(MAXIMIZED_KEY, false, "Abrir &maximizada ao vir da bandeja", "Abrir a janela maximizada ao vir da bandeja"),
    switch(HOTKEY_KEY, false, "Abrir com o atalho &global Ctrl+Alt+Insert", "Abrir a janela com o atalho global Ctrl+Alt+Insert"),
    switch(FILE_INFO_KEY, false, "&Informações do arquivo selecionado", "Mostrar as informações do arquivo selecionado"),
    switch(STATUS_BAR_KEY, true, "&Barra de status", "Mostrar a barra de status"),
    switch(STATUS_CORES_KEY, true, "&Núcleos na barra de status", "Mostrar os núcleos na barra de status"),
];

/// Devolve as barras divisórias ao tamanho de sempre.
pub const RESTORE_SPLITS: &str = "Restaurar o tamanho das divisórias";

pub fn restore_splits() {
    split::restore(main_window());
}

fn main_window() -> HWND {
    with_app(|app| app.window.as_ref().map(|w| w.hwnd)).flatten().unwrap_or_default()
}

/// O que dizer quando `set_switch` não consegue ligar o atalho.
pub const SHORTCUT_TAKEN: &str = "O atalho Ctrl+Alt+Insert já está em uso por outro programa; a opção continua desligada.";

fn option_on(key: &str) -> bool {
    let default = SWITCHES.iter().find(|switch| switch.key == key).is_some_and(|switch| switch.default);
    with_app(|app| app.option(key, default)).unwrap_or(default)
}

pub fn switch_on(index: usize) -> bool {
    option_on(SWITCHES[index].key)
}

/// Grava um liga/desliga da janela e o põe em prática. `false`: o atalho é de
/// outro programa, e a opção fica desligada.
pub fn set_switch(index: usize, on: bool) -> bool {
    let key = SWITCHES[index].key;
    let done = key != HOTKEY_KEY || crate::set_hotkey(on);
    with_app(|app| app.set_option(key, on && done));
    match key {
        TOPMOST_KEY => set_topmost(on),
        FILE_INFO_KEY | STATUS_BAR_KEY | STATUS_CORES_KEY => {
            if let Some(Some(hwnd)) = with_app(|app| app.window.as_ref().map(|w| w.hwnd)) {
                layout(hwnd);
                panel::update(hwnd);
            }
        }
        // As outras valem da próxima vez que a janela abrir.
        _ => {}
    }
    done
}

/// Onde a janela estava ("esquerda,topo,largura,altura", fora de maximizada).
const PLACE_KEY: &str = "window.place";
/// De quanto em quanto tempo o que se arrasta na janela (larguras e ordem das
/// colunas, tamanho, lugar) é gravado.
const REMEMBER_MS: u32 = 2000;
const TIMER_REMEMBER: usize = 1;

/// Põe a janela, ainda escondida, onde ela estava da última vez. Se aquele
/// monitor não existe mais, o próprio Windows a traz para um que existe.
fn restore_place(hwnd: HWND) {
    if OFFSCREEN.load(Atomic::Relaxed) {
        return;
    }
    let Some(Some(saved)) = with_app(|app| app.store.get(PLACE_KEY).map(str::to_string)) else { return };
    let numbers: Vec<i32> = saved.split(',').filter_map(|n| n.trim().parse().ok()).collect();
    let [left, top, width @ 300..=20000, height @ 200..=20000] = numbers[..] else { return };
    let place = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: SW_HIDE.0 as u32,
        rcNormalPosition: RECT { left, top, right: left.saturating_add(width), bottom: top.saturating_add(height) },
        ..Default::default()
    };
    // Duas vezes: ir para um monitor de outra escala muda o tamanho, que a
    // segunda acerta já na escala de lá.
    for _ in 0..2 {
        let _ = unsafe { SetWindowPlacement(hwnd, &place) };
    }
}

fn capture_place(hwnd: HWND) {
    if OFFSCREEN.load(Atomic::Relaxed) || !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return;
    }
    let mut place = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    if unsafe { GetWindowPlacement(hwnd, &mut place) }.is_ok() {
        let r = place.rcNormalPosition;
        with_app(|app| app.store.set(PLACE_KEY, format!("{},{},{},{}", r.left, r.top, r.right - r.left, r.bottom - r.top)));
    }
}

/// Grava as preferências da janela como estão agora. Só escreve no disco se
/// algo mudou, e não espera a janela fechar: um desligamento não perde nada.
fn remember(hwnd: HWND) {
    capture_widths();
    capture_place(hwnd);
    with_app(|app| {
        if let Some(window) = app.window.as_ref() {
            window.view.save(&mut app.store);
            app.store.save();
        }
    });
}

/// Depois de cada atualização: o que acompanha a seleção sem ser lista.
pub fn tick() {
    if let Some(Some(hwnd)) = with_app(|app| app.window.as_ref().map(|w| w.hwnd)) {
        panel::update(hwnd);
    }
}

/// O que a barra de status diz enquanto a lista está parada.
const HELD: &str = "  Lista parada enquanto a tecla Ctrl estiver apertada";

/// Com Ctrl apertado na janela, nada se move: dá para ler e clicar numa linha que não para quieta.
pub fn held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    static WAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(Some((hwnd, status))) = with_app(|app| app.window.as_ref().map(|w| (w.hwnd, w.status))) else { return false };
    let now = unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 && GetForegroundWindow() == hwnd };
    if now && !WAS.swap(now, Atomic::Relaxed) {
        let text = panel::fit_status(status, &localized(HELD));
        unsafe { send(status, SB_SETTEXTW, 0, text.as_ptr() as isize) };
    }
    WAS.store(now, Atomic::Relaxed);
    now
}

/// Põe a janela por cima das outras, ou a devolve à ordem normal.
fn set_topmost(on: bool) {
    if let Some(Some(hwnd)) = with_app(|app| app.window.as_ref().map(|w| w.hwnd)) {
        unsafe {
            let _ = SetWindowPos(hwnd, Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

/// Leva o resultado de um `refresh` para os controles.
pub fn apply(sync: Sync) {
    with_app(|app| app.window.as_mut().map(|w| w.syncing = true));
    unsafe {
        // NOSCROLL + NOINVALIDATEALL: a lista muda de tamanho sem pular nem piscar.
        send(sync.list, LVM_SETITEMCOUNT, sync.count, (LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize);

        if let Some(target) = sync.select {
            let both = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
            let state = if target.is_some() { both } else { LIST_VIEW_ITEM_STATE_FLAGS(0) };
            let item = LVITEMW { stateMask: both, state, ..Default::default() };
            // Índice -1 vale para todos os itens: é como se desmarca tudo.
            let index = target.unwrap_or(usize::MAX);
            send(sync.list, LVM_SETITEMSTATE, index, &item as *const _ as isize);
        }

        // Só as linhas que mudaram e estão na tela são repintadas.
        let top = send(sync.list, LVM_GETTOPINDEX, 0, 0).max(0) as usize;
        let bottom = top + send(sync.list, LVM_GETCOUNTPERPAGE, 0, 0).max(0) as usize;
        let mut client = RECT::default();
        let _ = GetClientRect(sync.list, &mut client);
        for &(first, last) in &sync.changed {
            if last >= top && first <= bottom {
                let (first, last) = (first.max(top), last.min(bottom));
                send(sync.list, LVM_REDRAWITEMS, first, last as isize);
                // O controle só invalida cada linha do recuo da árvore para a
                // direita; a faixa à esquerda guardaria a seta ou o ícone de
                // quem ocupava a linha antes. Invalida a largura toda.
                let (mut from, mut to) = (RECT::default(), RECT::default()); // left = LVIR_BOUNDS
                if send(sync.list, LVM_GETITEMRECT, first, &mut from as *mut _ as isize) != 0
                    && send(sync.list, LVM_GETITEMRECT, last, &mut to as *mut _ as isize) != 0
                {
                    let rows = RECT { left: 0, top: from.top, right: client.right, bottom: to.bottom };
                    let _ = InvalidateRect(Some(sync.list), Some(&rows), false);
                }
            }
        }
        if sync.invalidate {
            let _ = InvalidateRect(Some(sync.list), None, false);
        }
        let status_text = panel::fit_status(sync.status, &sync.status_text);
        send(sync.status, SB_SETTEXTW, 0, status_text.as_ptr() as isize);
        if let Some(panel) = sync.repaint {
            let _ = InvalidateRect(Some(panel), None, false);
        }
        // As duas coisas mudam a posição da lista.
        let moved = sync.chips.is_some_and(chips::set) || sync.relayout;
        if moved
            && let Ok(parent) = windows::Win32::UI::WindowsAndMessaging::GetParent(sync.list)
        {
            layout(parent);
        }
    }
    with_app(|app| app.window.as_mut().map(|w| w.syncing = false));
}

/// Atalhos de teclado da janela; chamado pelo laço de mensagens antes do
/// despacho. Devolve `true` se a tecla foi consumida.
pub fn pretranslate(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN {
        return false;
    }
    let Some(Some((hwnd, list, edit, current, page))) =
        with_app(|app| app.window.as_ref().map(|w| (w.hwnd, w.list, w.filter_edit, w.current_list(), w.view.page)))
    else {
        return false;
    };
    if msg.hwnd != current && msg.hwnd != edit {
        return false;
    }
    let key = msg.wParam.0 as u16;
    unsafe {
        // Ctrl+T: liga e desliga a árvore, nos processos e nas seções com grupos.
        if key == b'T' as u16 && GetKeyState(VK_CONTROL.0 as i32) < 0 && tree_state().is_some() {
            switch_tree();
            return true;
        }
        if key == VK_F5.0 {
            // Lê tudo de novo, mesmo com a atualização pausada.
            menu::run(hwnd, menu::REFRESH);
            return true;
        }
        if msg.hwnd == list && key == VK_DELETE.0 {
            run_command(hwnd, CMD_KILL);
            return true;
        }
        if msg.hwnd == list && key == VK_RETURN.0 {
            run_command(hwnd, CMD_DETAILS);
            return true;
        }
        if msg.hwnd == current && is_table(page) && key == VK_RETURN.0 {
            tables::main_action(hwnd);
            return true;
        }
        // Ctrl+F: vai para o filtro com o texto todo selecionado.
        if key == b'F' as u16 && GetKeyState(VK_CONTROL.0 as i32) < 0 {
            let _ = SetFocus(Some(edit));
            send(edit, EM_SETSEL, 0, -1);
            return true;
        }
        if msg.hwnd == edit {
            if key == VK_ESCAPE.0 {
                let _ = SetWindowTextW(edit, w!("")); // dispara EN_CHANGE e limpa o filtro
                let _ = SetFocus(Some(current));
                return true;
            }
            if key == VK_DOWN.0 || key == VK_RETURN.0 {
                let _ = SetFocus(Some(current));
                return true;
            }
        }
    }
    false
}

unsafe fn send(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wparam)), Some(LPARAM(lparam))).0 }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(once(0)).collect()
}

impl Window {
    fn create(instance: HINSTANCE, view: View) -> Result<Self> {
        let class = w!("ExploreYourSystemWindow");
        unsafe {
            let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES | ICC_BAR_CLASSES | ICC_TAB_CLASSES | ICC_TREEVIEW_CLASSES,
            });
            // Na segunda abertura a classe já existe e o registro falha: tudo bem.
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                hIcon: icon::app(false),
                hIconSm: icon::app(true),
                lpszClassName: class,
                ..Default::default()
            });

            let offscreen = OFFSCREEN.load(Atomic::Relaxed);
            let title = localized(if crate::elevate::is_elevated() { "Explore your System (Administrador)" } else { "Explore your System" });
            let hwnd = CreateWindowExW(
                if offscreen { WS_EX_TOOLWINDOW } else { WINDOW_EX_STYLE(0) },
                class,
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                None,
                None,
                Some(instance),
                None,
            )?;
            let dpi = GetDpiForWindow(hwnd).max(96);
            let px = |dip: i32| dip * dpi as i32 / 96;
            // Numa tela pequena, a janela começa do tamanho dela.
            let (work, _) = crate::fit::monitor(Some(hwnd));
            let (w, h) = (px(1180).min(work.right - work.left), px(720).min(work.bottom - work.top));
            let mut first = RECT::default();
            let _ = GetWindowRect(hwnd, &mut first);
            let (x, y) = (first.left.min(work.right - w).max(work.left), first.top.min(work.bottom - h).max(work.top));
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            if offscreen {
                let _ = SetWindowPos(hwnd, None, -20000, -20000, px(1500), px(720), SWP_NOZORDER | SWP_NOACTIVATE);
            }

            let child = |class: PCWSTR, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, id: usize| {
                CreateWindowExW(ex, class, w!(""), WS_CHILD | style, 0, 0, 0, 0, Some(hwnd), Some(HMENU(id as *mut c_void)), Some(instance), None)
            };

            // Fonte de mensagens do sistema: controles criados à mão nascem com
            // a fonte bitmap antiga se ninguém disser outra coisa.
            let mut metrics = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
            let _ = SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                metrics.cbSize,
                Some(&mut metrics as *mut _ as *mut c_void),
                0,
                dpi,
            );
            let font = CreateFontIndirectW(&metrics.lfMessageFont);
            let mut heavy = metrics.lfMessageFont;
            heavy.lfWeight = 700;
            let bold = CreateFontIndirectW(&heavy);

            // Abas. CLIPSIBLINGS para não pintar por cima da caixa de filtro,
            // que fica na mesma faixa, à direita.
            let tabs = child(WC_TABCONTROLW, WINDOW_EX_STYLE(0), WS_VISIBLE | WS_CLIPSIBLINGS | WINDOW_STYLE(TCS_FOCUSNEVER), 4)?;
            send(tabs, WM_SETFONT, font.0 as usize, 1);
            for (i, section) in sections::NAVIGATION.into_iter().enumerate() {
                let mut text = localized(SECTIONS[section].title);
                let item = TCITEMW { mask: TCIF_TEXT, pszText: PWSTR(text.as_mut_ptr()), ..Default::default() };
                send(tabs, TCM_INSERTITEMW, i, &item as *const _ as isize);
            }
            send(tabs, TCM_SETCURSEL, sections::tab_of(view.page), 0);

            // CLIPCHILDREN: a borracha de limpar mora dentro da caixa.
            let filter_edit = child(w!("EDIT"), WS_EX_CLIENTEDGE, WS_VISIBLE | WS_TABSTOP | WS_CLIPCHILDREN | WINDOW_STYLE(ES_AUTOHSCROLL as u32), 5)?;
            send(filter_edit, WM_SETFONT, font.0 as usize, 1);

            // O painel de informações do arquivo (nasce escondido) e a mira.
            panel::register_classes(instance);
            panel::create_clear(filter_edit, instance);
            child(panel::INFO_CLASS, WINDOW_EX_STYLE(0), WS_CLIPSIBLINGS, panel::ID_INFO)?;
            child(panel::PICKER_CLASS, WINDOW_EX_STYLE(0), WS_VISIBLE | WS_CLIPSIBLINGS, panel::ID_PICKER)?;
            let hint = localized("Filtrar (Ctrl+F)");
            send(filter_edit, EM_SETCUEBANNER, 1, hint.as_ptr() as isize);

            // Caixas de exibição, na barra acima da lista.
            let mut checks = [HWND::default(); CHECKS.len()];
            let states = [view.services, view.system, view.tree, view.all_users, view.children];
            for (i, (label, _)) in CHECKS.iter().enumerate() {
                let style = WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32);
                checks[i] = child(w!("BUTTON"), WINDOW_EX_STYLE(0), style, ID_SERVICES + i)?;
                let _ = SetWindowTextW(checks[i], PCWSTR(localized(label).as_ptr()));
                send(checks[i], WM_SETFONT, font.0 as usize, 1);
                send(checks[i], BM_SETCHECK, states[i] as usize, 0);
            }
            let mut child_kinds = [HWND::default(); CHILD_KINDS.len()];
            for (i, (label, _)) in CHILD_KINDS.iter().enumerate() {
                // BS_RADIOBUTTON (não o automático): a marca é posta por nós.
                let style = WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_RADIOBUTTON as u32);
                child_kinds[i] = child(w!("BUTTON"), WINDOW_EX_STYLE(0), style, ID_CHILDREN_SAME + i)?;
                let _ = SetWindowTextW(child_kinds[i], PCWSTR(localized(label).as_ptr()));
                send(child_kinds[i], WM_SETFONT, font.0 as usize, 1);
            }
            sync_child_kinds(child_kinds, view.children, view.children_all);

            let mut windir = [0u16; 260];
            let len = GetWindowsDirectoryW(Some(&mut windir)) as usize;
            let windir = String::from_utf16_lossy(&windir[..len.min(260)]).to_lowercase() + "\\";

            let list = child(
                WC_LISTVIEWW,
                WINDOW_EX_STYLE(0),
                // CLIPCHILDREN: a nossa pintura não pode passar por cima do cabeçalho.
                WS_VISIBLE | WS_TABSTOP | WS_CLIPCHILDREN | WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA | LVS_SINGLESEL | LVS_SHOWSELALWAYS),
                1,
            )?;
            // Sem LVS_EX_DOUBLEBUFFER: quem evita o pisca é `ui::buffer_list`.
            // HEADERDRAGDROP: o usuário arrasta os cabeçalhos para reordenar.
            let ex = LVS_EX_FULLROWSELECT | windows::Win32::UI::Controls::LVS_EX_HEADERDRAGDROP;
            send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, ex as usize, ex as isize);
            crate::ui::buffer_list(list);
            // Visual do Explorer: seleção e realce modernos.
            let _ = SetWindowTheme(list, w!("Explorer"), PCWSTR::null());

            let status = child(STATUSCLASSNAMEW, WINDOW_EX_STYLE(0), WS_VISIBLE | WINDOW_STYLE(SBARS_SIZEGRIP), 2)?;
            let perf = Perf::create(hwnd, instance)?;

            // Ícones dos processos. A lista de imagens também define a largura
            // de um nível de indentação da árvore.
            let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
            let icons = ImageList_Create(size, size, ILC_COLOR32, 64, 64);
            let mut info = SHFILEINFOW::default();
            SHGetFileInfoW(
                w!(".exe"),
                FILE_ATTRIBUTE_NORMAL,
                Some(&mut info),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_USEFILEATTRIBUTES | SHGFI_ICON | SHGFI_SMALLICON,
            );
            let icon = info.hIcon;
            if !icon.is_invalid() {
                ImageList_ReplaceIcon(icons, -1, icon); // índice 0: executável genérico
                let _ = DestroyIcon(icon);
            }
            send(list, LVM_SETIMAGELIST, LVSIL_SMALL as usize, icons.0 as isize);

            // Imagens de estado: as setas de expandir (1) e recolher (2).
            let arrows = ImageList_Create(size, size, ILC_COLOR32, 2, 0);
            for expanded in [false, true] {
                if let Some(arrow) = icon::chevron(size as usize, expanded) {
                    ImageList_ReplaceIcon(arrows, -1, arrow);
                    let _ = DestroyIcon(arrow);
                }
            }
            send(list, LVM_SETIMAGELIST, LVSIL_STATE as usize, arrows.0 as isize);
            // Sem cor de fundo própria: ícones e setas saem transparentes sobre
            // a cor da linha (o controle tinha posto o branco da lista neles).
            ImageList_SetBkColor(icons, COLORREF(CLR_NONE as u32));
            ImageList_SetBkColor(arrows, COLORREF(CLR_NONE as u32));
            // Em modo virtual, é assim que o controle passa a nos perguntar o estado.
            send(list, LVM_SETCALLBACKMASK, LVIS_STATEIMAGEMASK.0 as usize, 0);

            let extra = tables::create(hwnd, instance, font, bold, icons, dpi)?;
            split::create(hwnd, instance);
            chips::create(hwnd, instance);

            // A coluna do nome existe sempre; as outras entram em `rebuild_columns`.
            insert_column(list, 0, def(Col::Name), px(def(Col::Name).width));

            Ok(Self {
                hwnd,
                tabs,
                nav: extra.nav,
                nav_items: extra.nav_items,
                title: extra.title,
                table_list: extra.table_list,
                table: Table::default(),
                table_cols: Vec::new(),
                filter_edit,
                checks,
                child_kinds,
                list,
                status,
                perf,
                icons,
                font,
                bold,
                dpi,
                me: process::current_user(),
                windir,
                hidden: HashSet::new(),
                process_facets: Vec::new(),
                graph_facets: Vec::new(),
                split_room: (0, 0),
                pane: 0.0,
                process_facets_stale: true,
                windowed: (0, HashMap::new()),
                owners: HashMap::new(),
                owners_at: None,
                noted: HashSet::new(),
                view,
                filter: String::new(),
                rows: Vec::new(),
                shown: Vec::new(),
                order: Vec::new(),
                collapsed: HashSet::new(),
                selected: None,
                selected_index: None,
                syncing: false,
                extra: HashMap::new(),
                icon_by_path: HashMap::new(),
            })
        }
    }

    /// A página atual mostra sensores (a leitura deles então anda mais depressa).
    pub fn wants_sensors(&self) -> bool {
        matches!(self.view.page, sections::SENSORS | sections::DISKS | sections::HARDWARE) || (self.view.page == PAGE_PERFORMANCE && self.perf.layout.shows_sensors())
    }

    pub fn wants_frames(&self) -> bool {
        self.view.page == PAGE_PERFORMANCE && self.perf.layout.shows_frames()
    }

    /// Há alguma coluna de GPU à mostra (a leitura só é feita se houver).
    pub fn wants_gpu(&self) -> bool {
        matches!(self.view.page, sections::GPU | sections::USAGE)
            // A página Performance mostra quem mais usa cada placa.
            || (self.view.page == PAGE_PERFORMANCE && self.perf.layout.shows_gpu())
            || (self.view.page == PAGE_PROCESSES && self.view.visible.iter().any(|c| matches!(c, Col::Gpu | Col::GpuMemory | Col::GpuShared | Col::Npu | Col::NpuMemory | Col::Fact(Datum::GpuCard | Datum::GpuEngine | Datum::GpuWork(_) | Datum::GpuCommitted))))
    }

    /// Há alguma coluna do que chega aos discos à mostra (custa outra leitura de todos os processos).
    pub fn wants_disk(&self) -> bool {
        self.view.page == sections::USAGE
            || (self.view.page == PAGE_PERFORMANCE && self.perf.layout.shows_consumers())
            || (self.view.page == PAGE_PROCESSES && self.view.visible.iter().any(|c| matches!(c, Col::Fact(datum) if datum.disk())))
    }

    /// Minimizada, a janela não precisa de dados novos.
    pub fn minimized(&self) -> bool {
        unsafe { IsIconic(self.hwnd).as_bool() }
    }

    /// A lista aparece achatada (sem hierarquia) quando há filtro ou
    /// ordenação, ou quando a árvore está desligada.
    fn flat(&self) -> bool {
        !self.view.tree || self.view.sort.is_some() || !self.filter.is_empty()
    }

    /// Recalcula quem as caixas de exibição tiram da lista.
    /// Devolve se os botões dos filtros rápidos mudaram.
    fn compute_hidden(&mut self, m: &Metrics) -> bool {
        self.hidden.clear();
        let (services, system, all_users, children) = (self.view.services, self.view.system, self.view.all_users, self.view.children);
        let (me, windir) = (self.me.clone(), self.windir.clone());
        if !(services && system && all_users && children) {
            for p in m.procs.values() {
                let hide = (!services && p.service)
                    || (!all_users && self.identity_of(p).user != me)
                    || (!system && self.is_system(p, &windir))
                    || (!children && is_hidden_child(p, m, self.view.children_all));
                if hide {
                    self.hidden.insert(p.pid);
                }
            }
        }
        self.process_filters(m, &windir)
    }

    /// Os filtros rápidos da lista de processos: um retrato de cada processo
    /// que passou pelas caixas de exibição (`filters::process`), os botões e
    /// quem sai da lista. Devolve se os botões mudaram.
    fn process_filters(&mut self, m: &Metrics, windir: &str) -> bool {
        use crate::filters::process as cell;
        if self.windowed.0 == 0 || m.tick.saturating_sub(self.windowed.0) >= LIVE_MS {
            self.windowed = (m.tick.max(1), process::with_windows());
        }
        let flag = |yes: bool| if yes { "1" } else { "" }.to_string();
        let signed = self.view.visible.iter().any(|c| matches!(c, Col::Fact(Datum::Signature | Datum::Signer)))
            || self.table.choices.get(&sections::PROCESSES).and_then(|chosen| chosen.last()).is_some_and(|choice| !choice.is_empty());
        let watched = crate::consent::anyone();
        let mut data = sections::Data::default();
        let mut pids = Vec::new();
        for p in m.procs.values() {
            if self.hidden.contains(&p.pid) {
                continue;
            }
            let mut cells = vec![String::new(); cell::COUNT];
            cells[cell::KIND] = if p.service { "Serviço" } else if self.is_system(p, windir) { "Sistema" } else { "Programa" }.to_string();
            cells[cell::USER] = self.identity_of(p).user.clone();
            cells[cell::COMPANY] = self.file_of(p).company.clone();
            cells[cell::BITS] = self.text(Col::Bits, p, m);
            cells[cell::PRIORITY] = self.text(Col::Priority, p, m);
            cells[cell::INTEGRITY] = self.text(Col::Integrity, p, m);
            cells[cell::CPU] = flag(p.cpu >= 0.1);
            cells[cell::GPU] = flag(crate::gpu::usage_text(p.gpu).is_some());
            cells[cell::NET] = flag(p.net[0] + p.net[1] > 0.0);
            cells[cell::WINDOW] = flag(self.windowed.1.contains_key(&p.pid));
            cells[cell::SOUND] = flag(crate::sound::playing(p.pid));
            // O pacote só se pergunta quando há alguém usando algo.
            cells[cell::DEVICES] = flag(watched && crate::procinfo::uses_devices(p, &self.extra_mut(p).path));
            // Conferir lê o executável inteiro: só com a coluna à mostra.
            if signed {
                cells[cell::SIGNATURE] = self.text(Col::Fact(Datum::Signature), p, m);
            }
            data.rows.push(sections::Row { cells, ..Default::default() });
            pids.push(p.pid);
        }
        let chosen = self.table.choices.get(&sections::PROCESSES).cloned().unwrap_or_default();
        let (views, keep) = crate::filters::compute(crate::filters::facets(sections::PROCESSES), &chosen, &data);
        for (pid, keep) in pids.into_iter().zip(keep) {
            if !keep {
                self.hidden.insert(pid);
            }
        }
        if views == self.process_facets {
            return false;
        }
        self.process_facets = views;
        true
    }

    /// "Entrada de sistema da Microsoft": executável da Microsoft dentro da
    /// pasta do Windows, ou um processo do núcleo, que nem arquivo tem.
    fn is_system(&mut self, p: &Proc, windir: &str) -> bool {
        let path = &self.extra_mut(p).path;
        if path.is_empty() {
            return p.session == 0;
        }
        procinfo::inside(path, windir) && self.file_of(p).company.starts_with("Microsoft")
    }

    /// Cores e fonte da linha: novo, encerrado, serviço, sistema, com filhos.
    fn style(&self, index: usize, m: &Metrics) -> Option<Style> {
        let row = self.rows.get(index)?;
        let p = m.procs.get(&row.pid)?;
        let back = match mark(p, m) {
            1 => Some(highlight(0)),
            2 => Some(highlight(1)),
            3 => Some(highlight(2)),
            _ => None,
        };
        let text = core_process(p).then_some(TEXT_SYSTEM);
        let font = row.parent.then_some(self.bold);
        (back.is_some() || text.is_some() || font.is_some()).then_some(Style { text, back, font })
    }

    /// Copia o que as ações precisam saber do processo selecionado.
    fn target(&mut self, m: &Metrics) -> Option<Target> {
        self.target_of(m, self.selected?)
    }

    /// O alvo de uma ação: qualquer processo, esteja ou não selecionado na lista.
    fn target_of(&mut self, m: &Metrics, pid: u32) -> Option<Target> {
        let p = m.procs.get(&pid)?;
        let mut tree = vec![(p.pid, p.create)];
        let mut next = 0;
        while next < tree.len() {
            let parent = tree[next].0;
            tree.extend(m.procs.values().filter(|c| c.parent == parent && c.ended.is_none()).map(|c| (c.pid, c.create)));
            next += 1;
        }
        let columns = self.view.visible.clone();
        let row: Vec<String> = columns.iter().map(|&col| shown_text(col, &self.text(col, p, m)).into_owned()).collect();
        Some(Target {
            pid: p.pid,
            create: p.create,
            name: p.name.clone(),
            path: self.extra_mut(p).path.clone(),
            priority: p.priority,
            ended: p.ended.is_some(),
            tree,
            row: row.join("\t"),
        })
    }

    /// Reconstrói as linhas visíveis a partir do coletor. Só mexe em dados.
    pub fn refresh(&mut self, m: &Metrics) -> Sync {
        self.perf.network = self.view.page == sections::NETWORK;
        if self.perf.filter != self.filter {
            self.perf.filter.clone_from(&self.filter);
            self.perf.scroll = 0.0;
        }
        let protocols = self.perf.network && self.perf.net.lists_computer();
        crate::netinfo::WANT_PROTOCOLS.store(protocols, std::sync::atomic::Ordering::Relaxed);
        // "Descoberto em": anota o executável de cada processo ainda não
        // visto, alguns por leitura para não pesar na abertura da janela.
        if self.noted.len() > 8192 {
            self.noted.clear();
        }
        let mut budget = 32;
        for p in m.procs.values() {
            if budget == 0 {
                break;
            }
            if p.ended.is_none() && self.noted.insert((p.pid, p.create)) {
                budget -= 1;
                if let Some(path) = process::image(p.pid).0 {
                    crate::discovered::seen(&path);
                }
            }
        }
        if is_table(self.view.page) {
            return self.refresh_table(m);
        }
        // Esquece o que era de processos que terminaram.
        self.extra.retain(|pid, e| m.procs.get(pid).is_some_and(|p| p.create == e.create));
        self.collapsed.retain(|pid| m.procs.contains_key(pid));
        if !crate::details::any_open() {
            procinfo::forget(m);
        }
        let facets_changed = self.compute_hidden(m);
        let mut chips = (self.view.page == PAGE_PROCESSES && (facets_changed || self.process_facets_stale)).then(|| {
            self.process_facets_stale = false;
            self.process_facets.clone()
        });
        // A Performance usa a mesma faixa para os seletores delas.
        if is_graphs(self.view.page) {
            let views = self.perf.layout.views(m);
            if views != self.graph_facets || self.process_facets_stale {
                self.process_facets_stale = false;
                self.graph_facets = views;
                chips = Some(self.graph_facets.clone());
            }
        }

        self.rows.clear();
        if self.flat() {
            self.build_flat(m);
        } else {
            self.build_tree(m);
        }

        // Compara cada linha com o que ela mostrava antes e junta as que
        // mudaram em faixas contíguas.
        let mut changed: Vec<(usize, usize)> = Vec::new();
        self.shown.resize(self.rows.len(), 0);
        for (i, row) in self.rows.iter().enumerate() {
            let signature = m.procs.get(&row.pid).map_or(0, |p| signature(row, p, m, &self.view.visible));
            if self.shown[i] != signature {
                self.shown[i] = signature;
                match changed.last_mut() {
                    Some(range) if range.1 + 1 == i => range.1 = i,
                    _ => changed.push((i, i)),
                }
            }
        }

        // A seleção acompanha o processo, não o número da linha.
        let index = self.selected.and_then(|pid| self.rows.iter().position(|r| r.pid == pid));
        if index.is_none() {
            self.selected = None;
        }
        let select = (index != self.selected_index).then_some(index);
        self.selected_index = index;

        let status = statusbar::line(m);
        Sync {
            list: self.list,
            status: self.status,
            repaint: is_graphs(self.view.page).then_some(self.perf.hwnd),
            count: self.rows.len(),
            select,
            changed,
            invalidate: false,
            status_text: localized(&status),
            chips,
            relayout: false,
        }
    }

    /// Hierarquia pai → filhos, com irmãos em ordem alfabética.
    fn build_tree(&mut self, m: &Metrics) {
        // Ordenados por (pai, nome), os filhos de cada processo ficam
        // contíguos. Pai 0 são as raízes.
        // Quem está escondido sai, e seus filhos sobem para o ancestral visível mais próximo.
        let hidden = &self.hidden;
        let visible_parent = |mut parent: u32| {
            for _ in 0..64 {
                if parent == 0 || !hidden.contains(&parent) {
                    break;
                }
                parent = m.procs.get(&parent).map_or(0, |p| p.parent);
            }
            parent
        };
        self.order.clear();
        self.order.extend(m.procs.values().filter(|p| !hidden.contains(&p.pid)).map(|p| (visible_parent(p.parent), p.pid)));
        self.order.sort_unstable_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| compare_names(&m.procs[&a.1].name, &m.procs[&b.1].name))
                .then(a.1.cmp(&b.1))
        });
        let order = &self.order;
        let children = |parent: u32| {
            let start = order.partition_point(|e| e.0 < parent);
            let end = order.partition_point(|e| e.0 <= parent);
            (start, end)
        };

        // Percurso em profundidade com pilha explícita: (próximo, fim, nível).
        let (start, end) = children(0);
        let mut stack = vec![(start, end, 0u8)];
        while let Some(top) = stack.last_mut() {
            if top.0 >= top.1 {
                stack.pop();
                continue;
            }
            let (pid, depth) = (order[top.0].1, top.2);
            top.0 += 1;

            let (start, end) = children(pid);
            let has_children = end > start;
            let expanded = has_children && !self.collapsed.contains(&pid);
            self.rows.push(Row { pid, depth, has_children, expanded, parent: has_children });
            if expanded {
                stack.push((start, end, (depth + 1).min(MAX_DEPTH)));
            }
        }
    }

    /// Lista simples: só quem passa no filtro, na ordem da coluna escolhida.
    fn build_flat(&mut self, m: &Metrics) {
        let parents: HashSet<u32> = m.procs.values().map(|p| p.parent).collect();
        let mut rows = std::mem::take(&mut self.rows);
        rows.extend(
            m.procs
                .values()
                .filter(|p| !self.hidden.contains(&p.pid) && matches(&self.filter, p))
                .map(|p| Row { pid: p.pid, depth: 0, has_children: false, expanded: false, parent: parents.contains(&p.pid) }),
        );
        let (col, descending) = self.view.sort.unwrap_or((Col::Name, false));
        // Colunas cujo valor é buscado sob demanda: busca para todos, uma vez.
        let keys: HashMap<u32, Key> = if col != Col::Name && number(col, None, m).is_none() {
            rows.iter().map(|r| (r.pid, self.sort_key(col, &m.procs[&r.pid], m))).collect()
        } else {
            HashMap::new()
        };
        rows.sort_unstable_by(|a, b| {
            let (pa, pb) = (&m.procs[&a.pid], &m.procs[&b.pid]);
            let primary = match (number(col, Some(pa), m), number(col, Some(pb), m)) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                _ => match (keys.get(&a.pid), keys.get(&b.pid)) {
                    (Some(x), Some(y)) => x.cmp(y),
                    _ => Ordering::Equal,
                },
            };
            let primary = if descending { primary.reverse() } else { primary };
            primary.then_with(|| compare_names(&pa.name, &pb.name)).then(pa.pid.cmp(&pb.pid))
        });
        self.rows = rows;
    }

    /// Chave de ordenação das colunas buscadas sob demanda.
    fn sort_key(&mut self, col: Col, p: &Proc, m: &Metrics) -> Key {
        let count = |value: u64| Key::number(value as f64);
        match col {
            Col::Gdi => count(self.live_of(p, m.tick).1.map_or(0, |g| g.0 as u64)),
            Col::UserObjects => count(self.live_of(p, m.tick).1.map_or(0, |g| g.1 as u64)),
            Col::Affinity => count(self.live_of(p, m.tick).0.unwrap_or(0) as u64),
            Col::IdealCpus => count(self.ideal_of(p, m.tick)),
            // Quem está rodando agora vem antes de quem só rodou por último.
            Col::CpuNow => {
                let usage = self.cpus_of(p, m.tick);
                let key = match (usage.running, usage.last) {
                    (0, Some(cpu)) => 1 + cpu as u64,
                    (0, None) => 0,
                    (mask, _) => 1000 + mask.trailing_zeros() as u64,
                };
                count(key)
            }
            Col::CpusRecent => count(self.cpus_of(p, m.tick).recent.count_ones() as u64),
            Col::IoPriority => count(self.modes_of(p, m.tick).io.map_or(0, |v| v as u64 + 1)),
            Col::MemoryPriority => count(self.modes_of(p, m.tick).memory.map_or(0, |v| v as u64 + 1)),
            // Pela data, não pelo texto dela.
            Col::Discovered => count(crate::discovered::seen(&self.extra_mut(p).path) as u64),
            Col::Fact(datum) => {
                let path = self.extra_mut(p).path.clone();
                match procinfo::number(datum, p, &path, m.tick) {
                    Some(value) => Key::number(value),
                    None => self.text_key(col, p, m),
                }
            }
            _ => self.text_key(col, p, m),
        }
    }

    fn text_key(&mut self, col: Col, p: &Proc, m: &Metrics) -> Key {
        let cell = self.text(col, p, m);
        Key::of(&cell, &shown_text(col, &cell), false, crate::order::today())
    }

    /// O texto de uma célula.
    fn text(&mut self, col: Col, p: &Proc, m: &Metrics) -> String {
        let count = |n: Option<u32>| n.map_or(String::new(), |n| thousands(n as u64));
        match col {
            Col::Name => p.name.clone(),
            Col::Pid => p.pid.to_string(),
            // Zero fica em branco: assim quem está trabalhando salta aos olhos.
            Col::Cpu if p.cpu < 0.005 => String::new(),
            Col::Cpu => format!("{:.2}", p.cpu).replace('.', ","),
            Col::FamilyCpu => format!("{:.2}", p.family.0).replace('.', ","),
            Col::FamilyMemory => thousands(p.family.1 / 1024),
            Col::CpuAverage => format!("{:.2}", average_cpu(p, m)).replace('.', ","),
            Col::Memory => thousands(p.working_set / 1024),
            Col::Private => thousands(p.private_bytes / 1024),
            Col::Threads => p.threads.to_string(),
            Col::Handles => thousands(p.handles as u64),
            Col::Parent if p.parent == 0 => String::new(),
            Col::Parent => p.parent.to_string(),
            Col::CpuTime => clock(p.cpu_time),
            Col::KernelTime => clock(p.kernel_time),
            Col::UserTime => clock(p.user_time),
            Col::Read => rate(p.io[0]),
            Col::Write => rate(p.io[1]),
            Col::ReadOps => thousands(p.io_ops[0]),
            Col::WriteOps => thousands(p.io_ops[1]),
            Col::OtherOps => thousands(p.io_ops[2]),
            Col::ReadBytes => thousands(p.io_total[0] / 1024),
            Col::WriteBytes => thousands(p.io_total[1] / 1024),
            Col::OtherBytes => thousands(p.io_total[2] / 1024),
            Col::Faults => thousands(p.page_faults as u64),
            Col::Switches if p.switches == u64::MAX => String::new(),
            Col::Switches => thousands(p.switches),
            Col::SwitchesRate if p.switches_rate < 0.5 => String::new(),
            Col::SwitchesRate => thousands(p.switches_rate.round() as u64),
            Col::Running if p.running == 0 => String::new(),
            Col::Running => p.running.to_string(),
            Col::Suspended => if p.suspended { "Sim" } else { "" }.to_string(),
            Col::PeakVirtual => thousands(p.peak_virtual / 1024),
            Col::PeakPagedPool => thousands(p.peak_paged_pool / 1024),
            Col::PeakNonPagedPool => thousands(p.peak_nonpaged_pool / 1024),
            Col::PeakThreads => p.peak_threads.to_string(),
            Col::Gdi => count(self.live_of(p, m.tick).1.map(|g| g.0)),
            Col::UserObjects => count(self.live_of(p, m.tick).1.map(|g| g.1)),
            Col::Session => p.session.to_string(),
            Col::Integrity => self.identity_of(p).integrity.to_string(),
            Col::Virtualized => match self.identity_of(p).virtualized {
                Some(true) => "Sim".to_string(),
                Some(false) => "Não".to_string(),
                None => String::new(),
            },
            Col::Priority => priority_text(p.priority),
            Col::Affinity => self.live_of(p, m.tick).0.map_or(String::new(), processors),
            Col::IdealCpus => crate::actions::cpu_list(self.ideal_of(p, m.tick)),
            Col::CpuNow => crate::etwcpu::text(&self.cpus_of(p, m.tick)),
            Col::CpusRecent => crate::actions::cpu_list(self.cpus_of(p, m.tick).recent),
            Col::IoPriority => crate::actions::io_text(self.modes_of(p, m.tick).io).to_string(),
            Col::MemoryPriority => crate::actions::memory_text(self.modes_of(p, m.tick).memory).to_string(),
            Col::Eco => crate::actions::yes_no(self.modes_of(p, m.tick).eco).to_string(),
            Col::Boost => crate::actions::yes_no(self.modes_of(p, m.tick).boost).to_string(),
            Col::Bits => self.platform_of(p).bits.to_string(),
            Col::Protection => self.platform_of(p).protection.to_string(),
            Col::InJob => crate::actions::yes_no(self.platform_of(p).in_job).to_string(),
            // O pai pode já ter terminado e o número dele, sido reaproveitado.
            Col::ParentName => m.procs.get(&p.parent).filter(|parent| parent.pid != p.pid && parent.create <= p.create).map_or(String::new(), |parent| parent.name.clone()),
            Col::Uptime => uptime_text(p, m),
            Col::Title => self.front_of(p, m.tick).map_or(String::new(), |(title, _)| title),
            Col::Responding => match self.front_of(p, m.tick) {
                Some((_, hung)) => state_text(hung).to_string(),
                None => String::new(),
            },
            Col::Start => process::local_time(p.create),
            Col::Discovered => process::local_time(crate::discovered::seen(&self.extra_mut(p).path)),
            Col::User => self.identity_of(p).user.clone(),
            Col::Company => self.file_of(p).company.clone(),
            Col::Description => self.file_of(p).description.clone(),
            Col::Path => self.extra_mut(p).path.clone(),
            Col::Arguments => self.extra_mut(p).arguments.clone(),
            Col::Gpu => crate::gpu::usage_text(p.gpu).unwrap_or_default(),
            Col::GpuMemory if p.gpu_memory == 0 => String::new(),
            Col::GpuMemory => thousands(p.gpu_memory / 1024),
            Col::GpuShared if p.gpu_shared == 0 => String::new(),
            Col::GpuShared => thousands(p.gpu_shared / 1024),
            Col::Npu => crate::gpu::usage_text(p.npu).unwrap_or_default(),
            Col::NpuMemory if p.npu_memory == 0 => String::new(),
            Col::NpuMemory => thousands(p.npu_memory / 1024),
            Col::Other => rate(p.io[2]),
            Col::NetIn => net_rate(p.net[0]),
            Col::NetOut => net_rate(p.net[1]),
            Col::NetInBytes if p.net_total[0] == 0 => String::new(),
            Col::NetInBytes => thousands(p.net_total[0].div_ceil(1024)),
            Col::NetOutBytes if p.net_total[1] == 0 => String::new(),
            Col::NetOutBytes => thousands(p.net_total[1].div_ceil(1024)),
            Col::FaultsRate if p.faults_rate < 0.5 => String::new(),
            Col::FaultsRate => thousands(p.faults_rate.round() as u64),
            Col::HardFaults => thousands(p.hard_faults as u64),
            Col::HardRate if p.hard_rate < 0.5 => String::new(),
            Col::HardRate => thousands(p.hard_rate.round() as u64),
            Col::PrivateWs => thousands(p.private_ws / 1024),
            Col::PeakMemory => thousands(p.peak_ws / 1024),
            Col::PeakPrivate => thousands(p.peak_commit / 1024),
            Col::Virtual => thousands(p.virtual_size / 1024),
            Col::PagedPool => thousands(p.paged_pool / 1024),
            Col::NonPagedPool => thousands(p.nonpaged_pool / 1024),
            Col::Cycles => thousands(p.cycles),
            Col::BasePriority => p.priority.to_string(),
            Col::Elevated => self.identity_of(p).elevation().to_string(),
            Col::Services => procinfo::services_text(m, p.pid),
            Col::Starter => procinfo::starter_text(m, p),
            Col::Fact(datum) => {
                let path = self.extra_mut(p).path.clone();
                procinfo::text(datum, p, &path, m.tick)
            }
        }
    }

    /// Responde ao controle o que mostrar numa célula.
    fn display(&mut self, item: &mut LVITEMW, m: &Metrics) {
        let Some(&row) = self.rows.get(item.iItem as usize) else { return };
        let Some(p) = m.procs.get(&row.pid) else { return };
        let Some(&col) = self.view.visible.get(item.iSubItem as usize) else { return };

        if item.mask.0 & LVIF_TEXT.0 != 0 {
            copy_text(item, &shown_text(col, &self.text(col, p, m)));
        }

        if item.iSubItem == 0 {
            if item.mask.0 & LVIF_IMAGE.0 != 0 {
                item.iImage = self.extra_mut(p).icon;
            }
            if item.mask.0 & LVIF_INDENT.0 != 0 {
                item.iIndent = row.depth as i32;
            }
            if item.mask.0 & LVIF_STATE.0 != 0 {
                // Imagem de estado vai nos bits 12–15: 0 = nenhuma, 1 = recolhido, 2 = expandido.
                let arrow = if !row.has_children { 0 } else if row.expanded { 2 } else { 1 };
                item.state = LIST_VIEW_ITEM_STATE_FLAGS(arrow << 12);
                item.stateMask = LVIS_STATEIMAGEMASK;
            }
        }
    }

    /// Caminho, parâmetros e ícone do processo, buscados na primeira vez.
    fn extra_mut(&mut self, p: &Proc) -> &mut Extra {
        if self.extra.get(&p.pid).is_none_or(|e| e.create != p.create) {
            // De quem já terminou não há mais o que perguntar.
            let (path, command_line) = if p.ended.is_some() { (None, None) } else { process::image(p.pid) };
            let icon = path.as_ref().map_or(0, |path| self.icon_for(path));
            // Primeira vez que este executável aparece: anota a data.
            if let Some(path) = &path {
                crate::discovered::seen(path);
            }
            let arguments = command_line.map(|c| arguments_of(&c).to_string()).unwrap_or_default();
            let extra = Extra {
                create: p.create,
                icon,
                path: path.unwrap_or_default(),
                arguments,
                identity: None,
                file: None,
                live: None,
                modes: None,
                ideal: None,
                front: None,
                platform: None,
            };
            self.extra.insert(p.pid, extra);
        }
        self.extra.get_mut(&p.pid).unwrap()
    }

    fn identity_of(&mut self, p: &Proc) -> &process::Identity {
        if self.extra_mut(p).identity.is_none() {
            let mut identity = process::identity(p.pid);
            // O processo não deixou ler o token: pergunta ao serviço de sessões.
            if identity.user.is_empty() && p.ended.is_none() {
                if self.owners_at.is_none_or(|at| at.elapsed() > OWNERS_MAX_AGE) {
                    self.owners = process::session_users();
                    self.owners_at = Some(Instant::now());
                }
                identity.user = self.owners.get(&p.pid).cloned().unwrap_or_default();
            }
            self.extra_mut(p).identity = Some(identity);
        }
        self.extra_mut(p).identity.as_ref().unwrap()
    }

    fn file_of(&mut self, p: &Proc) -> &process::FileInfo {
        let extra = self.extra_mut(p);
        if extra.file.is_none() {
            extra.file = Some(process::file_info(&extra.path));
        }
        extra.file.as_ref().unwrap()
    }

    /// Afinidade e objetos GDI/usuário, relidos se a última leitura envelheceu.
    fn live_of(&mut self, p: &Proc, tick: u64) -> (Option<usize>, Option<(u32, u32)>) {
        let extra = self.extra_mut(p);
        match extra.live {
            Some((at, affinity, objects)) if tick.saturating_sub(at) < LIVE_MS => (affinity, objects),
            _ => {
                let (affinity, objects) = (process::affinity(p.pid).map(|a| a.0), process::gui_objects(p.pid));
                extra.live = Some((tick, affinity, objects));
                (affinity, objects)
            }
        }
    }

    fn modes_of(&mut self, p: &Proc, tick: u64) -> crate::actions::State {
        let extra = self.extra_mut(p);
        match extra.modes {
            Some((at, state)) if tick.saturating_sub(at) < LIVE_MS => state,
            _ => {
                let state = if p.ended.is_some() { Default::default() } else { crate::actions::state(p.pid) };
                extra.modes = Some((tick, state));
                state
            }
        }
    }

    /// Em que processadores as threads do processo estão rodando, pelo
    /// rastreamento do kernel (que este pedido liga, se estiver desligado).
    fn cpus_of(&mut self, p: &Proc, tick: u64) -> crate::etwcpu::Usage {
        crate::etwcpu::want();
        if p.ended.is_some() {
            return Default::default();
        }
        with_threads(p.pid, tick, crate::etwcpu::process)
    }

    /// Os processadores ideais das threads do processo, como máscara.
    fn ideal_of(&mut self, p: &Proc, tick: u64) -> u64 {
        if let Some((at, mask)) = self.extra_mut(p).ideal {
            if tick.saturating_sub(at) < LIVE_MS {
                return mask;
            }
        }
        let mask = if p.ended.is_some() { 0 } else { with_threads(p.pid, tick, crate::actions::ideal_mask) };
        self.extra_mut(p).ideal = Some((tick, mask));
        mask
    }

    /// O título da janela principal e se ela não responde (`None` = sem janela).
    fn front_of(&mut self, p: &Proc, tick: u64) -> Option<(String, bool)> {
        if let Some((at, front)) = &self.extra_mut(p).front {
            if tick.saturating_sub(*at) < LIVE_MS {
                return front.clone();
            }
        }
        let front = if p.ended.is_some() { None } else { process::main_window(p.pid).map(crate::actions::window_state) };
        self.extra_mut(p).front = Some((tick, front.clone()));
        front
    }

    fn platform_of(&mut self, p: &Proc) -> crate::actions::Platform {
        if self.extra_mut(p).platform.is_none() {
            let platform = if p.ended.is_some() { Default::default() } else { crate::actions::platform(p.pid) };
            self.extra_mut(p).platform = Some(platform);
        }
        self.extra_mut(p).platform.clone().unwrap_or_default()
    }

    /// Índice do ícone do executável na lista de imagens (0 = genérico).
    fn icon_for(&mut self, path: &str) -> i32 {
        if let Some(&index) = self.icon_by_path.get(path) {
            return index;
        }
        let mut info = SHFILEINFOW::default();
        let index = unsafe {
            SHGetFileInfoW(
                PCWSTR(wide(&crate::compat::native(path)).as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut info),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_SMALLICON,
            );
            let icon = info.hIcon;
            if icon.is_invalid() {
                0
            } else {
                let index = ImageList_ReplaceIcon(self.icons, -1, icon);
                let _ = DestroyIcon(icon);
                index.max(0)
            }
        };
        self.icon_by_path.insert(path.to_string(), index);
        index
    }

    /// Expande/recolhe a linha. `want`: `None` alterna.
    fn toggle(&mut self, index: usize, want: Option<bool>) -> bool {
        let Some(&row) = self.rows.get(index) else { return false };
        if !row.has_children || want == Some(row.expanded) {
            return false;
        }
        if row.expanded {
            self.collapsed.insert(row.pid);
        } else {
            self.collapsed.remove(&row.pid);
        }
        true
    }

    /// Clique num cabeçalho: ordem natural da coluna → invertida → de volta à árvore.
    fn cycle_sort(&mut self, subitem: usize) -> bool {
        let Some(&col) = self.view.visible.get(subitem) else { return false };
        // A regra é a de todas as listas; aqui, a coluna em lugar da posição.
        let current = self.view.sort.filter(|(current, _)| *current == col).map(|(_, descending)| (subitem, descending));
        self.view.sort = crate::ui::next_sort(current, subitem, def(col).right).map(|(_, descending)| (col, descending));
        true
    }

    fn selection_changed(&mut self, n: &NMLISTVIEW) {
        let selected = |state: u32| state & LVIS_SELECTED.0 != 0;
        match (selected(n.uOldState), selected(n.uNewState)) {
            (false, true) => {
                if let Some(row) = self.rows.get(n.iItem as usize) {
                    self.selected = Some(row.pid);
                    self.selected_index = Some(n.iItem as usize);
                }
            }
            // Desmarcação feita pelo usuário (iItem -1 = todas as linhas).
            (true, false) if !self.syncing => {
                if n.iItem < 0 || self.selected_index == Some(n.iItem as usize) {
                    self.selected = None;
                    self.selected_index = None;
                }
            }
            _ => {}
        }
    }

    /// Largura, em pixels, com que a coluna deve ser criada.
    fn width_of(&self, col: Col) -> i32 {
        self.view
            .widths
            .iter()
            .find(|(c, _)| *c == col)
            .map_or_else(|| crate::ui::column_width(def(col).title, def(col).width, self.dpi), |(_, w)| *w * self.dpi as i32 / 96)
    }

    fn remember_widths(&mut self, widths: &[i32]) {
        let (dpi, before) = (self.dpi.max(1) as i32, self.view.visible.iter().map(|&col| self.width_of(col)).collect::<Vec<_>>());
        for ((&col, &width), before) in self.view.visible.iter().zip(widths).zip(before) {
            // Sem mudança na tela, fica o valor gravado (a conta de ida e volta
            // comeria um pouco dele a cada vez).
            if width == before {
                continue;
            }
            let width = (width * 96 + dpi / 2) / dpi;
            match self.view.widths.iter_mut().find(|(c, _)| *c == col) {
                Some(entry) => entry.1 = width,
                None => self.view.widths.push((col, width)),
            }
        }
    }
}

// --- Operações sobre os controles (fora do empréstimo do estado) -------------

fn insert_column(list: HWND, index: usize, d: &ColumnDef, width: i32) {
    let mut text = localized(d.title);
    let column = LVCOLUMNW {
        mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
        fmt: if d.right { LVCFMT_RIGHT } else { LVCFMT_LEFT },
        cx: width,
        pszText: PWSTR(text.as_mut_ptr()),
        ..Default::default()
    };
    unsafe { send(list, LVM_INSERTCOLUMNW, index, &column as *const _ as isize) };
}

/// Lê do controle as larguras atuais e guarda nas preferências.
fn capture_widths() {
    tables::capture_table_widths();
    let Some(Some((list, count))) = with_app(|app| app.window.as_ref().map(|w| (w.list, w.view.visible.len()))) else {
        return;
    };
    let widths: Vec<i32> = (0..count).map(|i| unsafe { send(list, LVM_GETCOLUMNWIDTH, i, 0) } as i32).collect();
    with_app(|app| app.window.as_mut().map(|w| w.remember_widths(&widths)));
    // A ordem em que o usuário arrastou as colunas, pelas chaves delas.
    let mut order = vec![0i32; count];
    if count > 0 && unsafe { send(list, windows::Win32::UI::Controls::LVM_GETCOLUMNORDERARRAY, count, order.as_mut_ptr() as isize) } != 0 {
        with_app(|app| {
            let visible = &app.window.as_ref()?.view.visible;
            let keys: Vec<&str> = order.iter().filter_map(|&i| visible.get(i as usize)).map(|&col| def(col).key).collect();
            app.store.set("columns.order", keys.join(","));
            Some(())
        });
    }
}

/// Põe as colunas da lista de processos na ordem em que o usuário as deixou.
/// As que não estavam na ordem gravada (ligadas depois) vão para o fim.
fn apply_column_order() {
    let Some(Some((list, visible, saved))) =
        with_app(|app| app.window.as_ref().map(|w| (w.list, w.view.visible.clone(), app.store.get("columns.order").unwrap_or("").to_string())))
    else {
        return;
    };
    let saved: Vec<&str> = saved.split(',').filter(|key| !key.is_empty()).collect();
    if saved.is_empty() {
        return;
    }
    let mut order: Vec<i32> = (0..visible.len() as i32).collect();
    order.sort_by_key(|&i| saved.iter().position(|key| *key == def(visible[i as usize]).key).unwrap_or(usize::MAX));
    unsafe {
        send(list, windows::Win32::UI::Controls::LVM_SETCOLUMNORDERARRAY, order.len(), order.as_ptr() as isize);
        let _ = InvalidateRect(Some(list), None, true);
    }
}

/// Recria as colunas (menos a do nome, que é fixa) conforme as preferências.
fn rebuild_columns() {
    let Some(Some((list, columns))) = with_app(|app| {
        app.window.as_ref().map(|w| (w.list, w.view.visible.iter().map(|&c| (c, w.width_of(c))).collect::<Vec<_>>()))
    }) else {
        return;
    };
    unsafe {
        // Apaga a coluna 1 até sobrar só a 0.
        while send(list, LVM_DELETECOLUMN, 1, 0) != 0 {}
        if let Some(&(_, width)) = columns.first() {
            send(list, windows::Win32::UI::Controls::LVM_SETCOLUMNWIDTH, 0, width as isize);
        }
        for (i, &(col, width)) in columns.iter().enumerate().skip(1) {
            insert_column(list, i, def(col), width);
        }
        let _ = InvalidateRect(Some(list), None, true);
    }
    apply_column_order();
    update_sort_arrow();
}

/// Põe a setinha de ordenação no cabeçalho da coluna certa.
fn update_sort_arrow() {
    let Some(Some((list, visible, sort))) =
        with_app(|app| app.window.as_ref().map(|w| (w.list, w.view.visible.clone(), w.view.sort)))
    else {
        return;
    };
    // Aqui a "coluna de dados" é a própria posição.
    let sort = sort.and_then(|(col, descending)| Some((visible.iter().position(|c| *c == col)?, descending)));
    crate::ui::sort_arrow(list, 0..visible.len(), sort);
}

/// Refaz a lista depois de uma mudança de exibição e repinta tudo.
pub fn refresh_now() {
    let sync = with_app(|app| app.window.as_mut().map(|w| w.refresh(&app.metrics)));
    if let Some(Some(sync)) = sync {
        let list = sync.list;
        apply(sync);
        unsafe {
            let _ = InvalidateRect(Some(list), None, false);
        }
    }
}

/// Mostra os controles da seção escolhida e esconde os das outras.
fn show_page() {
    let Some(Some((list, edit, checks, radios, perf, page, tabs, nav, title, table, tree))) = with_app(|app| {
        app.window
            .as_ref()
            .map(|w| (w.list, w.filter_edit, w.checks, w.child_kinds, w.perf.hwnd, w.view.page, w.tabs, w.nav, w.title, w.table_list, w.view.nav_tree))
    }) else {
        return;
    };
    let show = |hwnd: HWND, visible: bool| unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
    };
    show(tabs, !tree);
    show(nav, tree);
    show(title, tree);
    show(list, page == PAGE_PROCESSES);
    show(edit, true);
    for check in checks.into_iter().chain(radios) {
        show(check, page == PAGE_PROCESSES);
    }
    // Na Rede, quem mostra os gráficos é `layout`: podem estar desligados.
    show(perf, is_graphs(page) || page == sections::NETWORK);
    show(table, is_table(page));
}

/// Navegação em cima (abas) ou à esquerda (árvore), barra de status embaixo,
/// a página no que sobra.
fn layout(hwnd: HWND) {
    let Some(Some((tabs, edit, checks, radios, list, perf, status, dpi, nav, title, table, tree))) = with_app(|app| {
        app.window.as_ref().map(|w| {
            (w.tabs, w.filter_edit, w.checks, w.child_kinds, w.list, w.perf.hwnd, w.status, w.dpi, w.nav, w.title, w.table_list, w.view.nav_tree)
        })
    }) else {
        return;
    };
    // Na escala da tela e na do texto do Windows, como nas caixas de diálogo.
    let scale = crate::ui::scale(dpi);
    let px = |dip: i32| dip * scale / 96;
    unsafe {
        send(status, WM_SIZE, 0, 0); // a barra de status se reposiciona sozinha
        panel::status_parts(status);
        let (mut client, mut bar) = (RECT::default(), RECT::default());
        let _ = GetClientRect(hwnd, &mut client);
        let _ = GetWindowRect(status, &mut bar);
        let strip = px(STRIP_HEIGHT);
        // Exibir ▸ Barra de status / Informações do arquivo.
        let (status_on, page) =
            with_app(|app| (app.option(STATUS_BAR_KEY, true), app.window.as_ref().map_or(0, |w| w.view.page))).unwrap_or((true, 0));
        let _ = ShowWindow(status, if status_on { SHOW_WINDOW_CMD(8) } else { SW_HIDE });
        use windows::Win32::UI::WindowsAndMessaging::{GetDlgItem, SHOW_WINDOW_CMD};
        let info = GetDlgItem(Some(hwnd), panel::ID_INFO as i32).unwrap_or_default();
        use split::Split;
        let thick = split::THICK * dpi.max(96) as i32 / 96;
        let info_height = if panel::info_wanted() && !is_graphs(page) {
            split::fit(px(Split::Info.size().unwrap_or(panel::INFO_HEIGHT)), client.bottom, px(panel::INFO_HEIGHT / 2), px(260))
        } else {
            0
        };
        let _ = ShowWindow(info, if info_height > 0 { SHOW_WINDOW_CMD(8) } else { SW_HIDE });
        let below = client.bottom - if status_on { bar.bottom - bar.top } else { 0 };
        let bottom = below - info_height;
        // A barra de cima do painel fica na página, não no painel.
        let rim = if info_height > 0 { thick } else { 0 };
        let body = bottom - rim - strip;
        let side = if tree {
            let own = GetDpiForWindow(hwnd);
            split::fit(Split::Navigation.size().map_or_else(|| tables::nav_width(own), |size| size * own as i32 / 96), client.right, px(90), px(360))
        } else {
            0
        };
        let left = if tree { side + thick } else { 0 };
        let width = client.right - left;
        Split::Navigation.place(hwnd, tree.then_some(RECT { left: side, top: 0, right: left, bottom: below }));
        Split::Info.place(hwnd, (rim > 0).then_some(RECT { left, top: bottom - rim, right: client.right, bottom }));
        let filter = px(FILTER_WIDTH);

        let _ = MoveWindow(nav, 0, 0, side, below, true);
        let _ = MoveWindow(info, left, bottom, width, info_height, true);
        // A mira fica à esquerda da caixa de filtro.
        let picker = px(panel::PICKER_SIZE);
        let _ = MoveWindow(GetDlgItem(Some(hwnd), panel::ID_PICKER as i32).unwrap_or_default(), client.right - filter - px(12) - picker, px(4), picker, picker, true);
        let _ = MoveWindow(tabs, 0, px(2), client.right - filter - px(20) - picker, strip - px(2), true);
        let _ = MoveWindow(title, left + px(10), px(6), (width - filter - px(32) - picker).max(0), px(20), true);
        let _ = MoveWindow(edit, client.right - filter - px(8), px(4), filter, px(22), true);
        panel::place_clear(edit);
        // As caixas de exibição, em blocos (a de processos filho leva as
        // subcaixas junto); o bloco que não cabe desce para outra linha.
        let row = px(TOOLBAR_HEIGHT);
        let mut blocks: Vec<Vec<(HWND, i32)>> = checks.into_iter().zip(CHECKS).map(|(h, (label, w))| vec![(h, crate::ui::check_width(label, w, dpi))]).collect();
        if let Some(block) = blocks.get_mut(ID_CHILDREN - ID_SERVICES) {
            block.extend(radios.into_iter().zip(CHILD_KINDS).map(|(h, (label, w))| (h, crate::ui::check_width(label, w, dpi))));
        }
        let (start, end) = (left + px(8), client.right - px(8));
        let (mut x, mut rows) = (start, 1);
        for block in blocks {
            let span: i32 = block.iter().map(|(_, w)| w + px(4)).sum::<i32>() - px(4);
            if x > start && x + span > end {
                x = start;
                rows += 1;
            }
            let y = strip + (rows - 1) * row + px(3);
            for (check, check_width) in block {
                let _ = MoveWindow(check, x, y, check_width, row - px(6), true);
                x += check_width + px(4);
            }
            x += px(4);
        }
        let toolbar = rows * row;
        // Os filtros rápidos: abaixo das caixas de exibição nos processos, no
        // alto da lista nas outras seções.
        let processes = page == PAGE_PROCESSES;
        let graphs = is_graphs(page);
        let bar = chips::place(left, strip + if processes { toolbar } else { 0 }, width, processes || graphs || is_table(page));
        let above = toolbar + if processes { bar } else { 0 };
        let _ = MoveWindow(list, left, strip + above, width, body - above, true);
        // Na Rede, os gráficos ficam no alto e a lista, embaixo deles.
        let room = body - bar;
        let network = page == sections::NETWORK;
        let (mut pane, mut listed) = (0, true);
        if network {
            let wanted = with_app(|app| {
                let w = app.window.as_mut()?;
                w.pane = w.perf.net.height(width as f32 * 96.0 / dpi.max(96) as f32, &app.metrics.net.adapters);
                w.split_room = (strip + bar, room);
                Some((w.pane, w.perf.net.shows_graphs(), w.perf.net.shows_list()))
            });
            let (wanted, graphs, list) = wanted.flatten().unwrap_or((0.0, false, true));
            let real = |dip: i32| dip * dpi.max(96) as i32 / 96;
            listed = list;
            pane = if !list {
                room.max(0)
            } else if !graphs {
                0
            } else if let Some(size) = Split::Network.size() {
                split::fit(room * size / 1000, room, real(60), real(90))
            } else {
                // A lista fica com a maior parte; os gráficos encolhem e, se nem assim couberem, rolam.
                let least = real(172).min(room - real(150));
                ((wanted * dpi.max(96) as f32 / 96.0).ceil() as i32).min((room * 45 / 100).max(least)).clamp(0, room.max(0))
            };
            let _ = ShowWindow(perf, if pane > 0 { SHOW_WINDOW_CMD(8) } else { SW_HIDE });
            let _ = ShowWindow(table, if list { SHOW_WINDOW_CMD(8) } else { SW_HIDE });
        }
        let rim = if pane > 0 && listed { thick } else { 0 };
        let top = strip + bar + pane;
        Split::Network.place(hwnd, (rim > 0).then_some(RECT { left, top, right: client.right, bottom: top + rim }));
        let _ = MoveWindow(table, left, top + rim, width, (room - pane - rim).max(0), true);
        let _ = MoveWindow(perf, left, strip + if graphs || pane > 0 { bar } else { 0 }, width, if pane > 0 { pane } else { room }, true);
    }
}

/// O processo é um filho que "Exibir processos filho" desmarcada esconde:
/// qualquer um com pai vivo (`all`) ou só o de pai do mesmo programa (mesmo
/// executável). O pai órfão ou de PID reaproveitado já vem zerado pelo coletor.
fn is_hidden_child(p: &Proc, m: &Metrics, all: bool) -> bool {
    p.parent != 0 && (all || m.procs.get(&p.parent).is_some_and(|parent| parent.name.eq_ignore_ascii_case(&p.name)))
}

/// Marca a subcaixa escolhida; as duas ficam cinzas com a caixa marcada (aí
/// nenhum filho some).
fn sync_child_kinds(radios: [HWND; CHILD_KINDS.len()], children: bool, all: bool) {
    for (i, radio) in radios.into_iter().enumerate() {
        unsafe {
            send(radio, BM_SETCHECK, usize::from((i == 1) == all), 0);
            let _ = EnableWindow(radio, !children);
        }
    }
}

/// Clique numa subcaixa de "Exibir processos filho".
fn on_child_kind(id: usize) {
    let all = id == ID_CHILDREN_ALL;
    let Some(Some((radios, children))) = with_app(|app| {
        app.window.as_mut().map(|w| {
            w.view.children_all = all;
            (w.child_kinds, w.view.children)
        })
    }) else {
        return;
    };
    sync_child_kinds(radios, children, all);
    refresh_now();
}

/// A lista da página atual está em árvore? `None`: ela não tem o que pôr em árvore.
fn tree_state() -> Option<bool> {
    with_app(|app| {
        let w = app.window.as_ref()?;
        if w.view.page == PAGE_PROCESSES {
            return Some(w.view.tree);
        }
        (is_table(w.view.page) && w.table.treeable()).then(|| w.table.in_tree())
    })
    .flatten()
}

/// "Exibir itens em árvore", em qualquer página que a tenha.
fn switch_tree() {
    if with_app(|app| app.window.as_ref().is_some_and(|w| w.view.page == PAGE_PROCESSES)) == Some(true) {
        on_check(ID_TREE, false);
    } else {
        tables::switch_tree();
    }
}

/// "Expandir tudo" e "Recolher tudo", em qualquer página em árvore.
fn expand_all(expand: bool) {
    let processes = with_app(|app| {
        let w = app.window.as_mut()?;
        if w.view.page != PAGE_PROCESSES {
            return None;
        }
        w.collapsed.clear();
        if !expand {
            w.collapsed.extend(app.metrics.procs.keys());
        }
        Some(())
    });
    if processes.flatten().is_some() {
        refresh_now();
    } else {
        tables::expand_all(expand);
    }
}

/// Aplica uma mudança de expansão e repinta.
fn toggle_row(index: usize, want: Option<bool>) {
    let sync = with_app(|app| {
        let window = app.window.as_mut()?;
        window.toggle(index, want).then(|| window.refresh(&app.metrics))
    });
    if let Some(Some(sync)) = sync {
        apply(sync);
    }
}

fn on_filter_changed(edit: HWND) {
    panel::clear_changed(edit);
    let mut buf = [0u16; 128];
    let len = unsafe { GetWindowTextW(edit, &mut buf) }.max(0) as usize;
    let text = String::from_utf16_lossy(&buf[..len]).trim().to_lowercase();
    let changed = with_app(|app| {
        let window = app.window.as_mut()?;
        if is_table(window.view.page) {
            (window.table.filter != text).then(|| {
                window.table.filter = text;
                window.table.dirty = true;
            })
        } else {
            (window.filter != text).then(|| window.filter = text)
        }
    });
    if let Some(Some(())) = changed {
        refresh_now();
    }
}

fn on_column_click(subitem: usize) {
    if let Some(Some(true)) = with_app(|app| app.window.as_mut().map(|w| w.cycle_sort(subitem))) {
        update_sort_arrow();
        refresh_now();
    }
}

fn on_tab_changed() {
    let Some(Some(tabs)) = with_app(|app| app.window.as_ref().map(|w| w.tabs)) else { return };
    let tab = unsafe { send(tabs, TCM_GETCURSEL, 0, 0) }.max(0) as usize;
    tables::set_page(tables::shown_tabs().get(tab).copied().unwrap_or(0));
}

/// Uma caixa de exibição mudou. `from_control`: o usuário clicou nela (o
/// estado novo está no controle); senão é um atalho, que inverte o estado.
fn on_check(id: usize, from_control: bool) {
    let Some(Some(check)) = with_app(|app| app.window.as_ref().and_then(|w| w.checks.get(id.wrapping_sub(ID_SERVICES)).copied()))
    else {
        return;
    };
    let pressed = unsafe { send(check, BM_GETCHECK, 0, 0) } == 1;
    let state = with_app(|app| {
        let flag = app.window.as_mut()?.view.flag(id)?;
        *flag = if from_control { pressed } else { !*flag };
        Some(*flag)
    });
    let Some(Some(state)) = state else { return };
    if !from_control {
        unsafe { send(check, BM_SETCHECK, state as usize, 0) };
    }
    if id == ID_CHILDREN {
        if let Some(Some((radios, all))) = with_app(|app| app.window.as_ref().map(|w| (w.child_kinds, w.view.children_all))) {
            sync_child_kinds(radios, state, all);
        }
    }
    refresh_now();
}

fn selected_target() -> Option<Target> {
    with_app(|app| app.window.as_mut().and_then(|w| w.target(&app.metrics))).flatten()
}

/// Botão direito num processo: o menu de ações.
fn on_process_menu(hwnd: HWND, screen: POINT) {
    let Some(target) = selected_target() else { return };
    if target.ended {
        return;
    }
    let command = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        fill_process_menu(menu, &target, CMD_DETAILS, true);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, screen.x, screen.y, None, hwnd, None);
        let _ = DestroyMenu(menu); // leva os submenus junto
        command.0 as usize
    };
    if command != 0 {
        run_command(hwnd, command);
    }
}

/// O alvo das ações de processo para um PID qualquer (as outras abas usam).
fn target_of(pid: u32) -> Option<Target> {
    with_app(|app| app.window.as_mut().and_then(|w| w.target_of(&app.metrics, pid))).flatten().filter(|t| !t.ended)
}

/// Preenche `menu` com as ações de processo. Cada item recebe `base` +
/// (comando − 1000): o mesmo menu serve à aba Processos (`base` = 1000) e às
/// linhas das outras abas. `full` acrescenta o que é só da aba Processos
/// (arquivo, ferramentas, copiar).
unsafe fn fill_process_menu(menu: HMENU, target: &Target, base: usize, full: bool) {
    let id = |command: usize| base + command - CMD_DETAILS;
    let item = |menu: HMENU, command: usize, label: &str, checked: bool, enabled: bool| unsafe {
        let mut flags = MF_STRING;
        if checked {
            flags = flags | MF_CHECKED;
        }
        if !enabled {
            flags = flags | MF_GRAYED;
        }
        let _ = AppendMenuW(menu, flags, id(command), PCWSTR(localized(label).as_ptr()));
    };
    let plain = |menu: HMENU, command: usize, label: &str| item(menu, command, label, false, true);
    let separator = |menu: HMENU| unsafe {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    };
    let sub = |title: &str, fill: &dyn Fn(HMENU)| unsafe {
        if let Ok(sub) = CreatePopupMenu() {
            fill(sub);
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(localized(title).as_ptr()));
        }
    };
    let state = crate::actions::state(target.pid);
    let affinity = process::affinity(target.pid);
    // No fim do submenu de cada ajuste: vale para toda cópia do programa,
    // agora e nas próximas vezes.
    let permanent = |menu: HMENU, command: usize, on: bool, enabled: bool| {
        separator(menu);
        item(menu, command, &format!("Permanente (sempre para {})", target.name), on, enabled);
        plain(menu, CMD_KEEP_LIST, KEEP_LIST);
    };
    let mode_kept = |mode: Mode| crate::keep::mode_rule(mode, &target.name).is_some();

    plain(menu, CMD_DETAILS, "Detalhes do processo\tEnter");
    if full {
        unsafe {
            let _ = SetMenuDefaultItem(menu, CMD_DETAILS as u32, 0);
        }
    }
    plain(menu, CMD_THREADS, "Threads do processo…");
    plain(menu, CMD_WAITING, "O que ele está esperando…");
    separator(menu);
    plain(menu, CMD_KILL, if full { "Finalizar processo\tDel" } else { "Finalizar processo" });
    plain(menu, CMD_KILL_TREE, "Finalizar árvore do processo");
    // O Windows não tem os sinais do Unix; estes são os equivalentes, do mais
    // educado ao mais bruto.
    sub("Enviar sinal", &|s| {
        plain(s, CMD_SIGNAL_CLOSE, "Pedir para fechar (WM_CLOSE nas janelas)");
        plain(s, CMD_SIGNAL_QUIT, "Encerrar o laço de mensagens (WM_QUIT)");
        plain(s, CMD_SIGNAL_END, "Aviso de fim de sessão (WM_ENDSESSION)");
        separator(s);
        plain(s, CMD_SIGNAL_CTRL_C, "Ctrl+C (programas de console)");
        plain(s, CMD_SIGNAL_BREAK, "Ctrl+Break (programas de console)");
        separator(s);
        plain(s, CMD_KILL_JOB, "Finalizar por objeto de trabalho (job)");
    });
    plain(menu, CMD_SUSPEND, "Suspender processo");
    plain(menu, CMD_RESUME, "Retomar processo");
    plain(menu, CMD_RESTART, "Reiniciar processo");
    separator(menu);

    // Tudo o que ajusta quanto da máquina o programa ganha, sob um nome só.
    sub("Prioridade", &|menu| {
        let sub = |title: &str, fill: &dyn Fn(HMENU)| crate::branch::submenu(menu, title, false, fill);
        sub("Prioridade do processo", &|s| {
            for (i, (name, _, level)) in PRIORITIES.iter().enumerate() {
                item(s, CMD_PRIORITY + i, name, *level == target.priority, true);
            }
            permanent(s, CMD_PRIORITY_KEEP, crate::keep::rule(&target.name).is_some(), true);
        });
        sub("Prioridade de E/S (disco e rede)", &|s| {
            for (name, level) in crate::keep::IO_LEVELS {
                item(s, CMD_IO + level as usize, name, state.io == Some(level), state.io.is_some());
            }
            permanent(s, CMD_MODE_KEEP + Mode::Io as usize, mode_kept(Mode::Io), state.io.is_some());
        });
        sub("Prioridade de memória", &|s| {
            for (name, level) in crate::keep::MEMORY_LEVELS {
                item(s, CMD_MEMORY + level as usize - 1, name, state.memory == Some(level), state.memory.is_some());
            }
            permanent(s, CMD_MODE_KEEP + Mode::Memory as usize, mode_kept(Mode::Memory), state.memory.is_some());
        });
        sub("Prioridade na placa de vídeo", &|s| {
            for (name, level) in crate::keep::GPU_LEVELS {
                item(s, CMD_GPU + level as usize, name, state.gpu == Some(level), state.gpu.is_some());
            }
            permanent(s, CMD_MODE_KEEP + Mode::Gpu as usize, mode_kept(Mode::Gpu), state.gpu.is_some_and(|level| level <= 4));
        });
        sub("Afinidade do processo", &|s| {
            item(s, CMD_AFFINITY, "Escolher os processadores…", false, affinity.is_some());
            separator(s);
            let (mask, system) = affinity.unwrap_or_default();
            item(s, CMD_PIN_ALL, "Todos", affinity.is_some() && mask == system, affinity.is_some());
            let mut shown = 1;
            for cpu in (0..64).filter(|cpu| system >> cpu & 1 != 0) {
                let mut flags = if mask == 1 << cpu { MF_STRING | MF_CHECKED } else { MF_STRING };
                // Em colunas de 16, para caber em máquinas com muitos núcleos.
                if shown % 16 == 0 {
                    flags = flags | MF_MENUBARBREAK;
                }
                shown += 1;
                unsafe {
                    let _ = AppendMenuW(s, flags, id(CMD_PIN + cpu), PCWSTR(localized(&format!("Só a CPU {cpu}")).as_ptr()));
                }
            }
            permanent(s, CMD_AFFINITY_KEEP, crate::keep::affinity_rule(&target.name).is_some(), affinity.is_some());
        });
        for (title, command, mode, now) in
            [("Modo de eficiência", CMD_ECO, Mode::Eco, state.eco), ("Impulso de prioridade", CMD_BOOST, Mode::Boost, state.boost)]
        {
            sub(title, &|s| {
                item(s, command, "Ligado", now == Some(true), now.is_some());
                item(s, command + 1, "Desligado", now == Some(false), now.is_some());
                permanent(s, CMD_MODE_KEEP + mode as usize, mode_kept(mode), now.is_some());
            });
        }
    });
    sub("Avisar quando…", &|menu| {
        // Cada item com a frase inteira: "Abrir" sozinho não continua o título em todo idioma.
        item(menu, CMD_ALERT_OPENS, "Avisar quando abrir", mode_kept(Mode::Opens), true);
        item(menu, CMD_ALERT_CLOSES, "Avisar quando fechar", mode_kept(Mode::Closes), true);
        for (title, mode, command, levels) in [("Avisar quando usar muito processador", Mode::Busy, CMD_ALERT_BUSY, &crate::keep::BUSY_LEVELS), ("Avisar quando usar muita memória", Mode::Heavy, CMD_ALERT_HEAVY, &crate::keep::HEAVY_LEVELS)] {
            crate::branch::submenu(menu, title, false, &|s| {
                let now = crate::keep::mode_rule(mode, &target.name);
                item(s, command, "Não avisar", now.is_none(), true);
                for (index, (name, value)) in levels.iter().enumerate() {
                    item(s, command + 1 + index, name, now == Some(*value), true);
                }
            });
        }
        separator(menu);
        plain(menu, CMD_KEEP_LIST, KEEP_LIST);
    });
    plain(menu, CMD_TRIM, "Limpar a memória do processo");
    sub("Criar despejo de memória", &|s| {
        plain(s, CMD_DUMP, "Compacto (pilhas, módulos e identificadores)…");
        plain(s, CMD_DUMP_FULL, "Completo (toda a memória)…");
    });
    separator(menu);
    plain(menu, CMD_FRONT, "Trazer janela para a frente");
    if !full {
        return;
    }
    separator(menu);
    // O mesmo fim de menu das linhas das outras seções.
    item(menu, CMD_EXPLORE, "Explorar pasta do arquivo", false, !target.path.is_empty());
    item(menu, CMD_PROPERTIES, "Propriedades do arquivo", false, !target.path.is_empty());
    item(menu, CMD_WHO, crate::openfiles::who::LABEL, false, !target.path.is_empty());
    item(menu, CMD_START, crate::autoruns::newitem::PROCESS_LABEL, false, target.path.to_lowercase().ends_with(".exe"));
    plain(menu, CMD_WEB, "Pesquisar na web");
    plain(menu, CMD_COPY, "Copiar linha");
    item(menu, CMD_COPY_PATH, "Copiar caminho do arquivo", false, !target.path.is_empty());
    // As ferramentas que o usuário plugou.
    let tools = with_app(|app| crate::tools::load(&app.store)).unwrap_or_default();
    sub("Ferramentas", &|s| {
        for (i, tool) in tools.iter().enumerate() {
            plain(s, CMD_TOOL + i, &tool.name);
        }
        if !tools.is_empty() {
            separator(s);
        }
        plain(s, CMD_TOOLS, "Configurar ferramentas…");
    });
}

/// Pergunta onde gravar e grava o despejo de memória do processo.
fn dump_process(hwnd: HWND, t: &Target, full: bool) {
    use windows::Win32::UI::Controls::Dialogs::{GetSaveFileNameW, OFN_HIDEREADONLY, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW};
    // Em teste fora da tela o destino vem do ambiente, sem abrir caixa nenhuma.
    if OFFSCREEN.load(Atomic::Relaxed) {
        if let Ok(path) = std::env::var("EXPLOREYOURSYSTEM_DUMP") {
            let _ = crate::actions::dump(t.pid, t.create, &path, full);
        }
        return;
    }
    let mut buf = [0u16; 1024];
    let name = wide(&format!("{}_{}.dmp", t.name.trim_end_matches(".exe"), t.pid));
    buf[..name.len()].copy_from_slice(&name);
    let filter = localized("Despejo de memória (*.dmp)\0*.dmp\0Todos os arquivos\0*.*\0");
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: w!("dmp"),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY,
        ..Default::default()
    };
    if !unsafe { GetSaveFileNameW(&mut dialog).as_bool() } {
        return;
    }
    let path = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
    // O despejo completo de um processo grande leva tempo: grava noutra thread
    // e avisa quando terminar.
    let (target, pid, create, who) = (hwnd.0 as isize, t.pid, t.create, format!("{} (PID {})", t.name, t.pid));
    std::thread::spawn(move || {
        let _one = crate::callstack::DEBUG_HELP.lock();
        let text = match crate::actions::dump(pid, create, &path, full) {
            Ok(()) => format!("\u{1}Despejo de {who} gravado em:\n\n{path}"),
            Err(error) => format!("Não foi possível gravar o despejo de {who}.\n\n{error}"),
        };
        let result = Box::into_raw(Box::new(text));
        // SAFETY: a janela recebe a caixa de volta em `on_section_done`.
        unsafe {
            if windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(HWND(target as *mut c_void)), tables::WM_SECTION_DONE, WPARAM(0), LPARAM(result as isize)).is_err() {
                drop(Box::from_raw(result));
            }
        }
    });
}

// {0} é o processo; a última linha é a pergunta.
const KILL: &str = "AVISO: finalizar um processo pode ter resultados indesejáveis, como perda de dados e instabilidade do sistema.\n\nFinalizar {0}?";
const KILL_TREE: &str = "AVISO: finalizar um processo pode ter resultados indesejáveis, como perda de dados e instabilidade do sistema.\n\nFinalizar {0} e os processos abaixo dele ({1})?";
const RESTART: &str = "AVISO: finalizar um processo pode ter resultados indesejáveis, como perda de dados e instabilidade do sistema.\n\nFinalizar e iniciar de novo {0}?";
const CRITICAL: &str = "AVISO: {0} é essencial para o Windows. Finalizá-lo derruba o computador na hora, com a tela azul, e o que não foi salvo se perde.\n\nFinalizar assim mesmo?";
const CRITICAL_TREE: &str = "AVISO: entre {0} e os processos abaixo dele ({1}) há um que é essencial para o Windows. Finalizá-lo derruba o computador na hora, com a tela azul, e o que não foi salvo se perde.\n\nFinalizar assim mesmo?";
const SEND_QUIT: &str = "ATENÇÃO: o programa não espera este sinal agora e pode fechar sem salvar o que estava aberto.\n\nMandar WM_QUIT para {0}?";
const SEND_END: &str = "ATENÇÃO: o programa não espera este sinal agora e pode fechar sem salvar o que estava aberto.\n\nAvisar {0} de que a sessão vai terminar?";
const SEND_CONSOLE: &str = "ATENÇÃO: o sinal vale para todos os programas ligados ao mesmo console: por exemplo, o prompt que abriu este e os outros que ele abriu.\n\nMandar o sinal ao console de {0}?";
const SUSPEND: &str = "ATENÇÃO: suspender um processo pode ter resultados indesejáveis, como perda de dados e instabilidade do sistema.\n\nSuspender {0}?";

/// Executa uma ação sobre o processo selecionado. Roda fora do empréstimo do
/// estado: as caixas de confirmação têm laço de mensagens próprio.
fn run_command(hwnd: HWND, command: usize) {
    let Some(t) = selected_target() else { return };
    run_on(hwnd, t, command);
}

/// A mesma ação sobre um processo qualquer (a linha de outra aba).
fn run_for_pid(hwnd: HWND, pid: u32, command: usize) {
    if let Some(t) = target_of(pid) {
        run_on(hwnd, t, command);
    }
}

fn run_on(hwnd: HWND, t: Target, command: usize) {
    if command == CMD_COPY {
        let _ = process::copy_text(hwnd, &t.row);
        return;
    }
    if command == CMD_COPY_PATH {
        let _ = process::copy_text(hwnd, &t.path);
        return;
    }
    if command == CMD_KEEP_LIST {
        return crate::keeplist::open(hwnd);
    }
    if command == CMD_TOOLS {
        crate::tools::open(Some(hwnd));
        return;
    }
    if (CMD_TOOL..CMD_TOOL + 64).contains(&command) {
        let tools = with_app(|app| crate::tools::load(&app.store)).unwrap_or_default();
        if let Some(tool) = tools.get(command - CMD_TOOL) {
            let subject = crate::tools::Subject { pid: t.pid, name: &t.name, path: &t.path };
            if let Err(error) = crate::tools::run(tool, &subject) {
                let text = format!("Não foi possível executar \"{}\".\n\n{}", tool.name, error.message());
                unsafe {
                    MessageBoxW(Some(hwnd), PCWSTR(localized(&text).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
                }
            }
        }
        return;
    }
    if t.ended {
        return;
    }
    let this = format!("{} (PID {})", t.name, t.pid);
    let confirm = |question: &str| unsafe {
        let text = localized(&question.replace("{0}", &this).replace("{1}", &(t.tree.len() - 1).to_string()));
        let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
        MessageBoxW(Some(hwnd), PCWSTR(text.as_ptr()), w!("Explore your System"), style) == IDYES
    };
    // Dos processos sem os quais o Windows para, o aviso é outro.
    let critical = |pid: u32| crate::procinfo::critical(pid) == Some(true);
    let kill = |question: &str| confirm(if critical(t.pid) { CRITICAL } else { question });
    // Com a escolha permanente de um modo ligada, a regra acompanha a mudança.
    let kept = |mode: Mode, value: u32, result: Result<()>| {
        if result.is_ok() && crate::keep::mode_rule(mode, &t.name).is_some() {
            crate::keep::set_mode(mode, &t.name, Some(value));
        }
        result
    };
    // O que dizer ao usuário quando a ação não falhou mas também não teve efeito.
    let mut note: Option<String> = None;

    let result = match command {
        CMD_SIGNAL_CLOSE => {
            if crate::actions::close_windows(t.pid) == 0 {
                note = Some(format!("{this} não tem janela aberta para receber o pedido."));
            }
            Ok(())
        }
        CMD_SIGNAL_QUIT if confirm(SEND_QUIT) => {
            if crate::actions::post_quit(t.pid) == 0 {
                note = Some(format!("Nenhuma thread de {this} tem fila de mensagens para receber o WM_QUIT."));
            }
            Ok(())
        }
        CMD_SIGNAL_END if confirm(SEND_END) => {
            match crate::actions::end_session(t.pid) {
                (0, 0) => note = Some(format!("{this} não tem janela para receber o aviso.")),
                (0, _) => note = Some(format!("{this} recusou o fim de sessão (como quando segura o desligamento do Windows).")),
                _ => {}
            }
            Ok(())
        }
        CMD_SIGNAL_CTRL_C | CMD_SIGNAL_BREAK if confirm(SEND_CONSOLE) => {
            note = crate::actions::console_event(t.pid, command == CMD_SIGNAL_BREAK).err();
            Ok(())
        }
        CMD_KILL_JOB if kill(KILL) => crate::actions::kill_by_job(t.pid, t.create),
        CMD_DUMP | CMD_DUMP_FULL => {
            dump_process(hwnd, &t, command == CMD_DUMP_FULL);
            return;
        }
        c if (CMD_IO..CMD_IO + 3).contains(&c) => {
            let level = (c - CMD_IO) as u32;
            kept(Mode::Io, level, crate::actions::set_io_priority(t.pid, t.create, level))
        }
        c if (CMD_MEMORY..CMD_MEMORY + 5).contains(&c) => {
            let level = (c - CMD_MEMORY + 1) as u32;
            kept(Mode::Memory, level, crate::actions::set_memory_priority(t.pid, t.create, level))
        }
        c if (CMD_GPU..CMD_GPU + 5).contains(&c) => {
            let level = (c - CMD_GPU) as u32;
            kept(Mode::Gpu, level, crate::actions::set_gpu_priority(t.pid, t.create, level))
        }
        c if (CMD_ECO..CMD_ECO + 2).contains(&c) => {
            let on = c == CMD_ECO;
            kept(Mode::Eco, on as u32, crate::actions::set_eco(t.pid, t.create, on))
        }
        c if (CMD_BOOST..CMD_BOOST + 2).contains(&c) => {
            let on = c == CMD_BOOST;
            kept(Mode::Boost, on as u32, crate::actions::set_boost(t.pid, t.create, on))
        }
        CMD_ALERT_OPENS | CMD_ALERT_CLOSES => {
            let mode = if command == CMD_ALERT_OPENS { Mode::Opens } else { Mode::Closes };
            crate::keep::set_mode(mode, &t.name, crate::keep::mode_rule(mode, &t.name).is_none().then_some(1));
            Ok(())
        }
        c if (CMD_ALERT_BUSY..=CMD_ALERT_BUSY + crate::keep::BUSY_LEVELS.len()).contains(&c) => {
            crate::keep::set_mode(Mode::Busy, &t.name, (c - CMD_ALERT_BUSY).checked_sub(1).map(|index| crate::keep::BUSY_LEVELS[index].1));
            Ok(())
        }
        c if (CMD_ALERT_HEAVY..=CMD_ALERT_HEAVY + crate::keep::HEAVY_LEVELS.len()).contains(&c) => {
            crate::keep::set_mode(Mode::Heavy, &t.name, (c - CMD_ALERT_HEAVY).checked_sub(1).map(|index| crate::keep::HEAVY_LEVELS[index].1));
            Ok(())
        }
        // Liga a regra do modo com o que vale agora, ou a desliga.
        c if (CMD_MODE_KEEP..CMD_MODE_KEEP + 5).contains(&c) => {
            let state = crate::actions::state(t.pid);
            let (mode, now) = match c - CMD_MODE_KEEP {
                0 => (Mode::Io, state.io),
                1 => (Mode::Memory, state.memory),
                2 => (Mode::Gpu, state.gpu),
                3 => (Mode::Eco, state.eco.map(u32::from)),
                _ => (Mode::Boost, state.boost.map(u32::from)),
            };
            let on = crate::keep::mode_rule(mode, &t.name).is_none();
            crate::keep::set_mode(mode, &t.name, now.filter(|_| on));
            Ok(())
        }
        CMD_PIN_ALL | CMD_AFFINITY_KEEP => match process::affinity(t.pid) {
            // Liga a regra com os processadores de agora, ou a desliga.
            Some((mask, _)) if command == CMD_AFFINITY_KEEP => {
                crate::keep::set_affinity(&t.name, crate::keep::affinity_rule(&t.name).is_none().then_some(mask));
                Ok(())
            }
            Some((_, system)) => {
                let result = process::set_affinity(t.pid, t.create, system);
                // Com a afinidade permanente ligada, a regra acompanha a escolha.
                if result.is_ok() && crate::keep::affinity_rule(&t.name).is_some() {
                    crate::keep::set_affinity(&t.name, Some(system));
                }
                result
            }
            None => Ok(()),
        },
        c if (CMD_PIN..CMD_PIN + 64).contains(&c) => {
            let mask = 1usize << (c - CMD_PIN);
            let result = process::set_affinity(t.pid, t.create, mask);
            if result.is_ok() && crate::keep::affinity_rule(&t.name).is_some() {
                crate::keep::set_affinity(&t.name, Some(mask));
            }
            result
        }
        CMD_KILL if kill(KILL) => process::terminate(t.pid, t.create),
        CMD_KILL_TREE if confirm(if t.tree.iter().any(|(pid, _)| critical(*pid)) { CRITICAL_TREE } else { KILL_TREE }) => {
            // Dos filhos para os pais; fica com o primeiro erro, mas tenta todos.
            t.tree.iter().rev().fold(Ok(()), |result, &(pid, create)| result.and(process::terminate(pid, create)))
        }
        CMD_SUSPEND if confirm(SUSPEND) => process::suspend(t.pid, t.create, true),
        CMD_RESUME => process::suspend(t.pid, t.create, false),
        CMD_RESTART if kill(RESTART) => process::restart(t.pid, t.create),
        CMD_FRONT => {
            if let Some(window) = process::main_window(t.pid) {
                process::bring_to_front(window);
            }
            Ok(())
        }
        CMD_PROPERTIES if !t.path.is_empty() => {
            process::properties(hwnd, &t.path);
            Ok(())
        }
        CMD_WHO if !t.path.is_empty() => {
            crate::openfiles::who::open(Some(hwnd), &t.path);
            Ok(())
        }
        CMD_START if !t.path.is_empty() => {
            crate::autoruns::newitem::open(hwnd, &t.path);
            Ok(())
        }
        CMD_EXPLORE if !t.path.is_empty() => {
            process::explore(&t.path);
            Ok(())
        }
        CMD_WEB => {
            process::web_search(&t.name);
            Ok(())
        }
        c if (CMD_PRIORITY..CMD_PRIORITY + PRIORITIES.len()).contains(&c) => {
            let class = PRIORITIES[c - CMD_PRIORITY].1;
            let result = process::set_priority(t.pid, t.create, class);
            // Com a prioridade permanente ligada, a regra acompanha a escolha.
            if result.is_ok() && crate::keep::rule(&t.name).is_some() {
                crate::keep::set(&t.name, Some(class));
            }
            result
        }
        CMD_TRIM => process::trim_memory(t.pid, t.create),
        CMD_PRIORITY_KEEP => {
            let class = match crate::keep::rule(&t.name) {
                Some(_) => None,
                None => Some(PRIORITIES.iter().find(|(_, _, base)| *base == t.priority).map_or(32, |(_, class, _)| *class)),
            };
            crate::keep::set(&t.name, class);
            Ok(())
        }
        CMD_DETAILS => {
            crate::details::open(hwnd, t.pid, t.create, &t.name);
            return;
        }
        CMD_WAITING => {
            let (pid, title) = (t.pid, format!("O que {} (PID {}) está esperando", t.name, t.pid));
            let note = "As threads paradas por causa de outra. Cada linha espera pela de baixo: a última é quem precisa andar para as outras seguirem.";
            crate::sheet::open(hwnd, &title, note, &crate::callstack::CHAIN, std::sync::Arc::new(move || crate::callstack::chains(pid)));
            return;
        }
        CMD_THREADS => {
            crate::threads::open(hwnd, t.pid, &t.name);
            return;
        }
        CMD_AFFINITY => {
            // O diálogo aplica a escolha por conta própria ao confirmar.
            crate::affinity::open(hwnd, t.pid, t.create, &t.name);
            return;
        }
        _ => return,
    };
    if let Err(error) = result {
        let text = localized(&format!("Não foi possível concluir a operação em {this}.\n\n{}", error.message()));
        unsafe {
            MessageBoxW(Some(hwnd), PCWSTR(text.as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
        }
    } else if let Some(note) = note {
        unsafe {
            MessageBoxW(Some(hwnd), PCWSTR(localized(&note).as_ptr()), w!("Explore your System"), MB_OK | MB_ICONWARNING);
        }
    }
    // Mostra já o resultado, sem esperar o próximo tique.
    let sync = with_app(|app| {
        app.metrics.sample_detail();
        app.window.as_mut().map(|w| w.refresh(&app.metrics))
    });
    if let Some(Some(sync)) = sync {
        apply(sync);
    }
}

/// Pinta o fundo de destaque de uma linha que vai ser desenhada: vale para a
/// linha inteira, do recuo da árvore ao fim da janela (o controle só o põe
/// atrás dos textos). A linha selecionada fica de fora, para o realce do tema
/// aparecer limpo.
fn fill_row(draw: &mut NMLVCUSTOMDRAW, color: u32) {
    let (list, index) = (draw.nmcd.hdr.hwndFrom, draw.nmcd.dwItemSpec);
    let selected = unsafe { send(list, LVM_GETITEMSTATE, index, LVIS_SELECTED.0 as isize) } != 0;
    let (mut bounds, mut client) = (RECT::default(), RECT::default()); // left = LVIR_BOUNDS
    if !selected && unsafe { send(list, LVM_GETITEMRECT, index, &mut bounds as *mut _ as isize) } != 0 {
        unsafe {
            let _ = GetClientRect(list, &mut client);
            let row = RECT { left: 0, top: bounds.top, right: client.right.max(bounds.right), bottom: bounds.bottom };
            SetBkColor(draw.nmcd.hdc, COLORREF(color));
            let _ = ExtTextOutW(draw.nmcd.hdc, 0, 0, ETO_OPAQUE, Some(&row), PCWSTR::null(), 0, None);
        }
    }
    draw.clrTextBk = COLORREF(color);
}

/// Desenho personalizado da lista: cores de destaque e negrito.
fn custom_draw(draw: &mut NMLVCUSTOMDRAW) -> isize {
    match draw.nmcd.dwDrawStage {
        CDDS_PREPAINT => CDRF_NOTIFYITEMDRAW as isize,
        CDDS_ITEMPREPAINT => {
            let index = draw.nmcd.dwItemSpec;
            let style = with_app(|app| app.window.as_ref().and_then(|w| w.style(index, &app.metrics))).flatten();
            let Some(style) = style else { return CDRF_DODEFAULT as isize };
            if let Some(color) = style.text {
                draw.clrText = COLORREF(color);
            }
            if let Some(color) = style.back {
                fill_row(draw, color);
            }
            if let Some(font) = style.font {
                unsafe { SelectObject(draw.nmcd.hdc, font.into()) };
            }
            CDRF_NEWFONT as isize
        }
        _ => CDRF_DODEFAULT as isize,
    }
}

/// Pelo menu Exibir: as colunas da lista à vista, ou o que os gráficos mostram.
fn content_menu(hwnd: HWND) {
    let Some(Some((page, list, table, perf))) = with_app(|app| app.window.as_ref().map(|w| (w.view.page, w.list, w.table_list, w.perf.hwnd))) else {
        return;
    };
    let shown = |control: HWND| {
        let mut area = RECT::default();
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(control, &mut area) };
        POINT { x: area.left + 8, y: area.top + 8 }
    };
    if is_table(page) {
        tables::on_header_menu(hwnd, shown(table), None);
    } else if unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(perf) }.as_bool() {
        crate::perf::on_menu(perf, shown(perf));
    } else {
        on_header_menu(hwnd, shown(list), None);
    }
}

/// Botão direito no cabeçalho: menu para mostrar ou esconder colunas, por assunto.
fn on_header_menu(hwnd: HWND, screen: POINT, clicked: Option<usize>) {
    let Some(Some(visible)) = with_app(|app| app.window.as_ref().map(|w| w.view.visible.clone())) else { return };
    // A do nome é a árvore: fica sempre.
    let clicked = clicked.and_then(|position| visible.get(position)).copied();
    let chosen = crate::ui::columns_menu(hwnd, screen, clicked.map(|col| (def(col).title, col != Col::Name)), |menu| {
        // São muitas: um submenu por assunto.
        let items = COLUMNS.each_ref().map(|d| (d.key, d.title, visible.contains(&d.col), d.col != Col::Name));
        crate::branch::subjects_menu(menu, 1, &items);
    });
    let one = match chosen {
        0 => return,
        crate::ui::COLUMN_DEFAULT => None,
        crate::ui::COLUMN_REMOVE => clicked,
        command => COLUMNS.get(command - 1).map(|d| d.col),
    };
    if one == Some(Col::Name) {
        return;
    }

    capture_widths();
    with_app(|app| {
        let Some(window) = app.window.as_mut() else { return };
        let view = &mut window.view;
        match one {
            Some(col) if view.visible.contains(&col) => view.visible.retain(|c| *c != col),
            // Mantém a ordem canônica de `COLUMNS`.
            Some(col) => view.visible = COLUMNS.iter().map(|c| c.col).filter(|c| *c == col || view.visible.contains(c)).collect(),
            // As larguras ficam como estão.
            None => {
                view.visible = COLUMNS.iter().filter(|d| d.shown).map(|d| d.col).collect();
                app.store.remove("columns.order");
            }
        }
        if view.sort.is_some_and(|(c, _)| !view.visible.contains(&c)) {
            view.sort = None;
        }
    });
    rebuild_columns();
    refresh_now();
    remember(hwnd);
}

// --- Dados por processo -------------------------------------------------------

/// Validade da lista de donos de processos: curta, porque PIDs são reaproveitados.
const OWNERS_MAX_AGE: Duration = Duration::from_secs(3);

/// De quanto em quanto tempo a afinidade e as contagens de objetos são relidas.
const LIVE_MS: u64 = 3000;

/// Destaque da linha: 1 = processo novo, 2 = encerrado, 3 = serviço.
fn mark(p: &Proc, m: &Metrics) -> u8 {
    if p.ended.is_some() {
        2
    } else if p.born.is_some_and(|at| m.tick.saturating_sub(at) < linger_ms()) {
        1
    } else if p.service {
        3
    } else {
        0
    }
}

/// Os processos principais do sistema, desenhados em cinza.
fn core_process(p: &Proc) -> bool {
    const NAMES: [&str; 10] = [
        "System",
        "Registry",
        "Secure System",
        "Memory Compression",
        "smss.exe",
        "csrss.exe",
        "wininit.exe",
        "services.exe",
        "lsass.exe",
        "winlogon.exe",
    ];
    p.pid == 4 || NAMES.contains(&p.name.as_str())
}

/// O filtro casa com o nome (ou o PID). `^` no início e `$` no fim ancoram.
/// O texto já vem em minúsculas.
fn matches(filter: &str, p: &Proc) -> bool {
    if filter.is_empty() {
        return true;
    }
    let (start, rest) = filter.strip_prefix('^').map_or((false, filter), |rest| (true, rest));
    let (end, core) = rest.strip_suffix('$').map_or((false, rest), |core| (true, core));
    let name = p.name.to_lowercase();
    match (start, end) {
        (true, true) => name == core,
        (true, false) => name.starts_with(core),
        (false, true) => name.ends_with(core),
        (false, false) => name.contains(core) || p.pid.to_string().contains(core),
    }
}

/// Tempo de CPU (unidades de 100 ns) como h:mm:ss.
pub fn clock(time: u64) -> String {
    let s = time / 10_000_000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Processadores de uma máscara de afinidade, em faixas: "0-3, 8".
fn processors(mask: usize) -> String {
    let mut out = String::new();
    let mut cpu = 0;
    while cpu < usize::BITS {
        if mask >> cpu & 1 == 0 {
            cpu += 1;
            continue;
        }
        let first = cpu;
        while cpu + 1 < usize::BITS && mask >> (cpu + 1) & 1 == 1 {
            cpu += 1;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&if first == cpu { first.to_string() } else { format!("{first}-{cpu}") });
        cpu += 1;
    }
    out
}

/// O valor das colunas numéricas, para ordenar e para saber se a linha mudou.
/// `None` para as de texto. Sem processo, diz só se a coluna é numérica.
fn number(col: Col, p: Option<&Proc>, m: &Metrics) -> Option<f64> {
    let p = match (p, col) {
        (_, Col::Name | Col::Gdi | Col::UserObjects | Col::Integrity | Col::Virtualized | Col::Affinity) => return None,
        (_, Col::User | Col::Company | Col::Description | Col::Path | Col::Arguments | Col::Elevated | Col::Discovered) => return None,
        (_, Col::IdealCpus | Col::IoPriority | Col::MemoryPriority | Col::Eco | Col::Boost | Col::Bits | Col::Protection | Col::InJob) => return None,
        (_, Col::ParentName | Col::Title | Col::Responding | Col::CpuNow | Col::CpusRecent) => return None,
        (_, Col::Services | Col::Starter | Col::Fact(_)) => return None,
        (Some(p), _) => p,
        (None, _) => return Some(0.0),
    };
    Some(match col {
        Col::Pid => p.pid as f64,
        Col::Cpu => (p.cpu * 100.0).round() as f64,
        Col::FamilyCpu => (p.family.0 * 100.0).round() as f64,
        Col::FamilyMemory => (p.family.1 / 1024) as f64,
        Col::CpuAverage => (average_cpu(p, m) * 100.0).round(),
        Col::Memory => (p.working_set / 1024) as f64,
        Col::Private => (p.private_bytes / 1024) as f64,
        Col::Threads => p.threads as f64,
        Col::Handles => p.handles as f64,
        Col::Parent => p.parent as f64,
        Col::CpuTime => (p.cpu_time / 10_000_000) as f64,
        Col::KernelTime => (p.kernel_time / 10_000_000) as f64,
        Col::UserTime => (p.user_time / 10_000_000) as f64,
        Col::Read => (p.io[0] / 1024.0).round() as f64,
        Col::Write => (p.io[1] / 1024.0).round() as f64,
        Col::ReadOps => p.io_ops[0] as f64,
        Col::WriteOps => p.io_ops[1] as f64,
        Col::OtherOps => p.io_ops[2] as f64,
        Col::ReadBytes => (p.io_total[0] / 1024) as f64,
        Col::WriteBytes => (p.io_total[1] / 1024) as f64,
        Col::OtherBytes => (p.io_total[2] / 1024) as f64,
        Col::Faults => p.page_faults as f64,
        Col::Switches => if p.switches == u64::MAX { 0.0 } else { p.switches as f64 },
        Col::SwitchesRate => p.switches_rate.round() as f64,
        Col::Running => p.running as f64,
        Col::Suspended => p.suspended as u8 as f64,
        Col::PeakVirtual => (p.peak_virtual / 1024) as f64,
        Col::PeakPagedPool => (p.peak_paged_pool / 1024) as f64,
        Col::PeakNonPagedPool => (p.peak_nonpaged_pool / 1024) as f64,
        Col::PeakThreads => p.peak_threads as f64,
        Col::Session => p.session as f64,
        Col::Uptime if p.ended.is_some() => 0.0,
        Col::Uptime if p.create <= 0 => if p.pid == 4 { m.uptime.as_secs_f64() } else { 0.0 },
        Col::Uptime => (m.now - p.create).max(0) as f64 / 1e7,
        Col::Priority => p.priority as f64,
        Col::Start => p.create as f64,
        Col::Gpu => (p.gpu * 100.0).round() as f64,
        Col::GpuMemory => (p.gpu_memory / 1024) as f64,
        Col::GpuShared => (p.gpu_shared / 1024) as f64,
        Col::Npu => (p.npu * 100.0).round() as f64,
        Col::NpuMemory => (p.npu_memory / 1024) as f64,
        Col::Other => (p.io[2] / 1024.0).round() as f64,
        Col::NetIn => (p.net[0] / 1024.0).round() as f64,
        Col::NetOut => (p.net[1] / 1024.0).round() as f64,
        Col::NetInBytes => p.net_total[0] as f64,
        Col::NetOutBytes => p.net_total[1] as f64,
        Col::FaultsRate => p.faults_rate.round() as f64,
        Col::HardFaults => p.hard_faults as f64,
        Col::HardRate => p.hard_rate.round() as f64,
        Col::PrivateWs => (p.private_ws / 1024) as f64,
        Col::PeakMemory => (p.peak_ws / 1024) as f64,
        Col::PeakPrivate => (p.peak_commit / 1024) as f64,
        Col::Virtual => (p.virtual_size / 1024) as f64,
        Col::PagedPool => (p.paged_pool / 1024) as f64,
        Col::NonPagedPool => (p.nonpaged_pool / 1024) as f64,
        Col::Cycles => p.cycles as f64,
        Col::BasePriority => p.priority as f64,
        _ => return None,
    })
}

/// A linha de comando sem o nome do programa.
fn arguments_of(command_line: &str) -> &str {
    let s = command_line.trim_start();
    let rest = match s.strip_prefix('"') {
        Some(quoted) => quoted.find('"').map_or("", |i| &quoted[i + 1..]),
        None => s.find(char::is_whitespace).map_or("", |i| &s[i..]),
    };
    rest.trim()
}

/// Uso médio de CPU desde que o processo nasceu, sobre todos os núcleos (0–100).
/// Há quanto tempo o processo está aberto.
pub fn uptime_text(p: &Proc, m: &Metrics) -> String {
    // De quem já terminou não se sabe mais quanto ficou ligado.
    if p.ended.is_some() {
        return String::new();
    }
    // Alguns processos do próprio kernel não têm hora de criação; o Sistema é a partida.
    match p.create {
        ..=0 if p.pid == 4 => span_text(m.uptime.as_millis() as i64 * 10_000),
        ..=0 => String::new(),
        create => span_text(m.now - create),
    }
}

/// Uma duração em unidades de 100 ns, como "1d 02:03:04".
pub fn span_text(span: i64) -> String {
    let seconds = span.max(0) / 10_000_000;
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let clock = format!("{:02}:{:02}:{:02}", rest / 3600, rest / 60 % 60, rest % 60);
    if days > 0 { format!("{days}d {clock}") } else { clock }
}

/// O nome da classe de prioridade, ou o número quando não é uma delas.
pub fn priority_text(base: i32) -> String {
    PRIORITIES.iter().find(|(_, _, level)| *level == base).map_or_else(|| base.to_string(), |(name, _, _)| name.to_string())
}

/// O estado da janela principal de um processo.
pub fn state_text(hung: bool) -> &'static str {
    if hung { "Não responde" } else { "Respondendo" }
}

#[cfg(test)]
pub fn switch_keys() -> impl Iterator<Item = &'static str> {
    SWITCHES.iter().map(|switch| switch.key)
}

/// Os títulos das colunas da lista de processos.
#[cfg(test)]
pub fn column_titles() -> impl Iterator<Item = &'static str> {
    COLUMNS.iter().map(|d| d.title)
}

#[cfg(test)]
pub fn column_keys() -> impl Iterator<Item = &'static str> {
    COLUMNS.iter().map(|d| d.key)
}

pub fn average_cpu(p: &Proc, m: &Metrics) -> f64 {
    // Sem a hora da criação não há média, a não ser a do Sistema, que é a partida.
    let life = match p.create {
        ..=0 if p.pid == 4 => m.uptime.as_millis() as i64 * 10_000,
        ..=0 => return 0.0,
        create => m.now - create,
    };
    let life = life.max(1) as f64 * m.cores as f64;
    p.cpu_time as f64 / life * 100.0
}

/// Resumo de tudo que a linha mostra e pode mudar entre dois tiques. Só
/// entram as colunas visíveis, com os valores já arredondados como aparecem,
/// para que variações invisíveis não provoquem repintura.
fn signature(row: &Row, p: &Proc, m: &Metrics, visible: &[Col]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64; // FNV-1a
    let mut mix = |v: u64| hash = (hash ^ v).wrapping_mul(0x0000_0100_0000_01b3);
    mix(p.pid as u64);
    mix(p.create as u64);
    let flags = [row.has_children, row.expanded, row.parent].iter().fold(0, |bits, f| bits << 1 | *f as u64);
    mix(row.depth as u64 | flags << 8 | (mark(p, m) as u64) << 12);
    for &col in visible {
        match (number(col, Some(p), m), col) {
            (Some(value), _) => mix(value.to_bits()),
            // Relidos de tempos em tempos: a linha é repintada quando vencem.
            (None, Col::Gdi | Col::UserObjects | Col::Affinity | Col::Services | Col::Starter) => mix(m.tick / LIVE_MS),
            (None, Col::Fact(datum)) if datum.quick() => mix(m.tick),
            (None, Col::Fact(_)) => mix(m.tick / LIVE_MS),
            // Muda a toda hora: a linha é repintada a cada atualização.
            (None, Col::CpuNow | Col::CpusRecent) => mix(m.tick),
            (None, Col::IdealCpus | Col::IoPriority | Col::MemoryPriority | Col::Eco | Col::Boost | Col::Title | Col::Responding) => mix(m.tick / LIVE_MS),
            _ => {}
        }
    }
    hash | 1 // o zero fica reservado para "linha nunca mostrada"
}

/// Ordem alfabética sem diferenciar maiúsculas (nomes de processo são ASCII na prática).
fn compare_names(a: &str, b: &str) -> Ordering {
    a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

/// Taxa de E/S em K por segundo; zero fica em branco.
pub fn rate(bytes_per_sec: f32) -> String {
    if bytes_per_sec < 512.0 {
        String::new()
    } else {
        format!("{} K/s", thousands((bytes_per_sec / 1024.0).round() as u64))
    }
}

/// Taxa de rede na unidade das Opções (K/s ou kbps); zero fica em branco.
fn net_rate(bytes_per_sec: f32) -> String {
    if bytes_per_sec < 512.0 { String::new() } else { crate::perf::traffic_column(bytes_per_sec as f64) }
}

/// Copia o texto para o buffer que o controle forneceu, truncando se preciso.
fn copy_text(item: &mut LVITEMW, text: &str) {
    if item.pszText.is_null() || item.cchTextMax <= 0 {
        return;
    }
    let capacity = item.cchTextMax as usize;
    let dst = unsafe { std::slice::from_raw_parts_mut(item.pszText.0, capacity) };
    let mut n = 0;
    for unit in text.encode_utf16().take(capacity - 1) {
        dst[n] = unit;
        n += 1;
    }
    dst[n] = 0;
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NOTIFY => {
            // SAFETY: em WM_NOTIFY, lparam aponta para uma estrutura que começa com NMHDR.
            let header = unsafe { &*(lparam.0 as *const NMHDR) };
            if header.idFrom == tables::ID_TABLE {
                return tables::notify(hwnd, header, lparam);
            }
            if header.idFrom == tables::ID_NAV {
                tables::nav_notify(header, lparam);
                return LRESULT(0);
            }
            match header.code {
                NM_CUSTOMDRAW if header.idFrom == 1 => {
                    let draw = unsafe { &mut *(lparam.0 as *mut NMLVCUSTOMDRAW) };
                    return LRESULT(custom_draw(draw));
                }
                LVN_GETDISPINFOW => {
                    let info = unsafe { &mut *(lparam.0 as *mut NMLVDISPINFOW) };
                    with_app(|app| {
                        if let Some(window) = app.window.as_mut() {
                            window.display(&mut info.item, &app.metrics);
                        }
                    });
                }
                LVN_ITEMCHANGED => {
                    let n = unsafe { &*(lparam.0 as *const NMLISTVIEW) };
                    with_app(|app| app.window.as_mut().map(|w| w.selection_changed(n)));
                    panel::update(hwnd);
                }
                LVN_COLUMNCLICK => {
                    let n = unsafe { &*(lparam.0 as *const NMLISTVIEW) };
                    on_column_click(n.iSubItem.max(0) as usize);
                }
                NM_CLICK | NM_DBLCLK => {
                    let n = unsafe { &*(lparam.0 as *const NMITEMACTIVATE) };
                    let mut hit = LVHITTESTINFO { pt: n.ptAction, ..Default::default() };
                    unsafe { send(header.hwndFrom, LVM_SUBITEMHITTEST, 0, &mut hit as *mut _ as isize) };
                    let on_arrow = hit.flags.0 & LVHT_ONITEMSTATEICON.0 != 0;
                    if hit.iItem >= 0 && on_arrow {
                        toggle_row(hit.iItem as usize, None);
                    } else if hit.iItem >= 0 && header.code == NM_DBLCLK {
                        // Duplo clique na linha: detalhes.
                        run_command(hwnd, CMD_DETAILS);
                    }
                }
                LVN_KEYDOWN => {
                    let key = unsafe { &*(lparam.0 as *const NMLVKEYDOWN) };
                    let vkey = key.wVKey; // cópia: a estrutura é compactada
                    let want = match vkey {
                        k if k == VK_LEFT.0 => Some(false),
                        k if k == VK_RIGHT.0 => Some(true),
                        _ => None,
                    };
                    if let (Some(want), Some(Some(index))) =
                        (want, with_app(|app| app.window.as_ref().and_then(|w| w.selected_index)))
                    {
                        toggle_row(index, Some(want));
                    }
                }
                TCN_SELCHANGE => on_tab_changed(),
                _ => {}
            }
            LRESULT(0)
        }
        // A caixa de filtro avisa a cada tecla.
        windows::Win32::UI::WindowsAndMessaging::WM_DRAWITEM => {
            // SAFETY: neste aviso, lparam aponta para um DRAWITEMSTRUCT.
            let item = unsafe { &*(lparam.0 as *const windows::Win32::UI::Controls::DRAWITEMSTRUCT) };
            // A parte da barra de status com as barrinhas dos núcleos.
            if item.CtlID == 2 {
                panel::draw_cores(item);
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_COMMAND => {
            let (id, code) = (wparam.0 & 0xFFFF, (wparam.0 >> 16) as u32);
            match id {
                5 if code == EN_CHANGE => on_filter_changed(HWND(lparam.0 as *mut c_void)),
                ID_SERVICES..=ID_CHILDREN if code == BN_CLICKED => on_check(id, lparam.0 != 0),
                ID_CHILDREN_SAME..=ID_CHILDREN_ALL if code == BN_CLICKED => on_child_kind(id),
                // Comandos do menu de contexto, também aceitos como mensagem.
                CMD_DETAILS..=1999 if lparam.0 == 0 => run_command(hwnd, id),
                tables::CMD_PAGE..=2099 if lparam.0 == 0 => tables::set_page(id - tables::CMD_PAGE),
                2100..=tables::CMD_TABLE_LAST if lparam.0 == 0 => tables::run(hwnd, id),
                tables::CMD_LATE..=tables::CMD_LATE_LAST if lparam.0 == 0 => tables::run(hwnd, id),
                tables::CMD_ROW_PROCESS..=2999 if lparam.0 == 0 => tables::run_row_process(hwnd, id),
                tables::CMD_NAV_TABS..=2201 if lparam.0 == 0 => set_navigation(id > tables::CMD_NAV_TABS),
                tables::CMD_SORT..=2399 if lparam.0 == 0 => tables::sort_by(id - tables::CMD_SORT),
                tables::CMD_COLUMN..=2499 if lparam.0 == 0 => tables::toggle_column(id - tables::CMD_COLUMN),
                tables::CMD_TAB..=2599 if lparam.0 == 0 => tables::toggle_tab(id - tables::CMD_TAB),
                menu::FIRST..=menu::LAST if lparam.0 == 0 => menu::run(hwnd, id),
                _ => {}
            }
            LRESULT(0)
        }
        WM_INITMENU => {
            menu::sync(hwnd);
            LRESULT(0)
        }
        // Fundo das caixas de exibição: o mesmo branco da janela.
        WM_CTLCOLORSTATIC => unsafe {
            SetBkMode(HDC(wparam.0 as *mut c_void), TRANSPARENT);
            LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
        },
        WM_CONTEXTMENU => {
            // Coordenadas de tela; (-1, -1) quando veio do teclado.
            let screen = POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 };
            if with_app(|app| app.window.as_ref().is_some_and(|w| wparam.0 == w.tabs.0 as usize)).unwrap_or(false) {
                let mut at = screen;
                if at.x == -1 && at.y == -1 {
                    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
                }
                tables::tabs_menu(hwnd, at);
                return LRESULT(0);
            }
            if let Some(Some(status)) = with_app(|app| app.window.as_ref().map(|w| w.status))
                && wparam.0 == status.0 as usize
            {
                statusbar::menu(hwnd, status, screen);
                return LRESULT(0);
            }
            if let Some(Some((list, table))) = with_app(|app| app.window.as_ref().map(|w| (w.list, w.table_list))) {
                let mut area = RECT::default();
                if wparam.0 == table.0 as usize {
                    let on_header = unsafe {
                        let header = HWND(send(table, LVM_GETHEADER, 0, 0) as *mut c_void);
                        let _ = GetWindowRect(header, &mut area);
                        PtInRect(&area, screen).as_bool()
                    };
                    if on_header {
                        tables::on_header_menu(hwnd, screen, crate::ui::column_at(table, screen));
                    } else {
                        let _ = unsafe { GetWindowRect(table, &mut area) };
                        let at = if screen.x == -1 && screen.y == -1 { POINT { x: area.left + 48, y: area.top + 48 } } else { screen };
                        tables::on_menu(hwnd, at);
                    }
                    return LRESULT(0);
                }
                let on_header = unsafe {
                    let header = HWND(send(list, LVM_GETHEADER, 0, 0) as *mut c_void);
                    let _ = GetWindowRect(header, &mut area);
                    PtInRect(&area, screen).as_bool()
                };
                if on_header {
                    on_header_menu(hwnd, screen, crate::ui::column_at(list, screen));
                } else if wparam.0 == list.0 as usize {
                    // Pelo teclado não há posição: o menu abre no canto da lista.
                    let _ = unsafe { GetWindowRect(list, &mut area) };
                    let at = if screen.x == -1 && screen.y == -1 { POINT { x: area.left + 48, y: area.top + 48 } } else { screen };
                    on_process_menu(hwnd, at);
                }
            }
            LRESULT(0)
        }
        WM_SIZE => {
            layout(hwnd);
            LRESULT(0)
        }
        WM_SETFOCUS => {
            if let Some(Some(list)) = with_app(|app| app.window.as_ref().map(|w| w.current_list())) {
                unsafe {
                    let _ = SetFocus(Some(list));
                }
            }
            LRESULT(0)
        }
        chips::WM_CHIP => {
            tables::on_chip(wparam.0, lparam.0 as usize);
            LRESULT(0)
        }
        tables::WM_SECTION => {
            tables::on_section_data(lparam);
            LRESULT(0)
        }
        tables::WM_SECTION_DONE => {
            tables::on_section_done(hwnd, lparam);
            LRESULT(0)
        }
        // Mudou de monitor: o Windows sugere o novo retângulo já na escala certa.
        WM_DPICHANGED => {
            let r = unsafe { &*(lparam.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            LRESULT(0)
        }
        // Fechar destrói a janela (padrão do WM_CLOSE). Aqui os controles ainda
        // existem: guardamos as larguras e devolvemos as preferências ao `App`.
        // As listas de imagens são da ListView e morrem com ela.
        WM_TIMER if wparam.0 == TIMER_REMEMBER => {
            remember(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            remember(hwnd);
            panel::forget();
            with_app(|app| {
                if let Some(mut window) = app.window.take() {
                    app.view = std::mem::take(&mut window.view);
                    app.save_settings();
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lista pergunta uma vez, sem processo, se a coluna tem número pronto ou se é preciso
    /// buscar o valor. Uma resposta que mudasse com o processo deixaria a coluna sem ordem.
    #[test]
    fn toda_coluna_ordena() {
        let mut m = Metrics::new();
        m.sample_detail();
        let p = m.procs.values().next().expect("nenhum processo");
        for def in COLUMNS.iter().filter(|def| def.col != Col::Name) {
            assert_eq!(number(def.col, None, &m).is_some(), number(def.col, Some(p), &m).is_some(), "{}", def.title);
        }
    }
}
