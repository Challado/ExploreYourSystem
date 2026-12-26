//! Arquivos abertos por processo (a página "Arquivos abertos").
//!
//! A tabela de identificadores do sistema vem de `NtQuerySystemInformation`
//! (classe 64). Cada identificador do tipo "File" é duplicado para o nosso
//! processo e consultado numa thread de trabalho com limite de tempo, porque
//! consultar certos objetos (pipes e diretórios com E/S síncrona pendente)
//! pode bloquear para sempre. A thread que estoura o tempo é deixada para
//! trás (nunca é encerrada à força) e outra assume a fila.

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_BASIC_INFO, FILE_STANDARD_INFO, FILE_TYPE_DISK, FILE_TYPE_PIPE, FileBasicInfo, FileStandardInfo,
    GETFINALPATHNAMEBYHANDLE_FLAGS, GetFileAttributesW, GetFileInformationByHandleEx, GetFileType,
    GetFinalPathNameByHandleW, INVALID_FILE_ATTRIBUTES, VOLUME_NAME_DOS, VOLUME_NAME_NT,
};
use windows::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_DUP_HANDLE,
};
use windows::core::PCWSTR;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        class: u32,
        buffer: *mut c_void,
        length: u32,
        return_length: *mut u32,
    ) -> i32;
}

/// SystemExtendedHandleInformation.
const CLASSE_HANDLES: u32 = 64;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// Tempo máximo de consulta de um identificador antes de abandonar a thread.
const LIMITE_MS: u64 = 150;
/// Threads abandonadas por varredura; ao atingir, devolve o que já tem.
const MAX_ABANDONOS: usize = 16;
/// Teto de tempo de uma varredura inteira.
const LIMITE_TOTAL_MS: u64 = 8_000;
/// Estouros depois dos quais o identificador não é mais consultado.
const MAX_VEZES: u8 = 3;
/// Threads de consulta em paralelo.
const TRABALHADORES: usize = 4;
/// Maior tabela de identificadores aceita (milhões de linhas).
const TABELA_MAX: usize = 512 << 20;
/// Pilha das threads de consulta.
const PILHA: usize = 256 * 1024;
/// Marca "sem tarefa em andamento" em `Trab::atual`.
const OCIOSO: u64 = u64::MAX;

/// O que o Windows trata como arquivo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    File,
    Folder,
    /// Uma porta serial: só um programa por vez a abre, e interessa saber qual.
    Serial,
    /// Outro dispositivo, pelo nome que o driver lhe deu.
    Device,
    Pipe,
}

impl Kind {
    pub fn text(self) -> &'static str {
        match self {
            Self::File => "Arquivo",
            Self::Folder => "Pasta",
            Self::Serial => "Porta serial",
            Self::Device => "Dispositivo",
            Self::Pipe => "Pipe",
        }
    }

    /// O nome por que `objects::access_text` conhece os direitos dele.
    pub fn rights(self) -> &'static str {
        if self == Self::Folder { crate::objects::FOLDER } else { "File" }
    }
}

/// Um arquivo, diretório, dispositivo ou pipe aberto num processo.
#[derive(Clone, Debug)]
pub struct OpenFile {
    pub pid: u32,
    pub handle: u64,
    pub kind: Kind,
    /// Caminho DOS (`C:\dir\arquivo.txt`), sem o prefixo `\\?\`. Em volume sem
    /// letra de unidade vem o caminho do dispositivo (`\Device\...`).
    pub path: String,
    /// A máscara de acesso com que foi aberto.
    pub access: u32,
    /// Tamanho do arquivo agora e onde o programa está nele; pasta não tem.
    pub size: Option<u64>,
    pub position: Option<u64>,
    /// Já foi apagado: o Windows só devolve o espaço quando o último programa o fechar.
    pub deleted: bool,
    /// Quando foi modificado, FILETIME (0 = não se sabe).
    pub modified: i64,
    /// Quando foi criado e usado pela última vez, do mesmo jeito.
    pub created: i64,
    pub accessed: i64,
    /// Os atributos dele no disco (FILE_ATTRIBUTE_*).
    pub attributes: u32,
    /// Quanto ocupa no disco, e por quantos nomes é conhecido.
    pub allocated: Option<u64>,
    pub names: u32,
    /// Como foi aberto (FILE_WRITE_THROUGH, FILE_DELETE_ON_CLOSE…).
    pub mode: u32,
    /// O que vale para o identificador: passar aos filhos, não poder ser fechado.
    pub inherited: bool,
    pub guarded: bool,
    /// Quantos identificadores, no computador inteiro, levam a esta mesma abertura.
    pub copies: u32,
    /// Num pipe com nome, o processo da outra ponta.
    pub other_end: Option<u32>,
}

/// Números da última varredura: dizem se a lista ficou incompleta.
#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct ScanStats {
    /// Identificadores do sistema inteiro.
    pub total_handles: usize,
    /// Identificadores do tipo "File" enviados para consulta.
    pub file_handles: usize,
    /// Pulados pela máscara de acesso de risco.
    pub skipped_access: usize,
    /// Pulados por terem travado numa varredura anterior.
    pub skipped_stuck: usize,
    pub processes_opened: usize,
    pub processes_denied: usize,
    /// Consultas que estouraram o tempo (uma thread abandonada cada).
    pub timeouts: usize,
    /// A varredura parou antes do fim (abandonos ou tempo total).
    pub truncated: bool,
    pub elapsed_ms: u64,
}

/// Linha da tabela de identificadores (SYSTEM_HANDLE_TABLE_ENTRY_INFO_EX: 40 bytes, ou 28 em 32 bits).
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Entrada {
    pub(crate) object: usize,
    pub(crate) pid: usize,
    pub(crate) handle: usize,
    pub(crate) access: u32,
    backtrace: u16,
    pub(crate) type_index: u16,
    /// OBJ_PROTECT_CLOSE (1), OBJ_INHERIT (2).
    pub(crate) attributes: u32,
    reserved: u32,
}

impl Entrada {
    pub(crate) fn guarded(&self) -> bool {
        self.attributes & 1 != 0
    }

    pub(crate) fn inherited(&self) -> bool {
        self.attributes & 2 != 0
    }

    /// Uma linha à mão, para consultar um identificador já conhecido.
    pub(crate) fn of(pid: u32, handle: u64) -> Self {
        Self { object: 0, pid: pid as usize, handle: handle as usize, access: 0, backtrace: 0, type_index: 0, attributes: 0, reserved: 0 }
    }
}

/// Fecha o identificador ao sair de escopo.
struct Dono(usize);

impl Dono {
    fn raw(&self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }
}

impl Drop for Dono {
    fn drop(&mut self) {
        // 0 é nulo e -1 é o pseudo-identificador do próprio processo.
        if self.0 != 0 && self.0 != usize::MAX {
            unsafe {
                let _ = CloseHandle(self.raw());
            }
        }
    }
}

struct Tarefa {
    pid: u32,
    handle: u64,
    access: u32,
    inherited: bool,
    guarded: bool,
    copies: u32,
    /// Identificador do processo dono (vive em `Comum::processos`).
    processo: usize,
}

/// Estado dividido entre a thread que pede e as de trabalho.
struct Comum {
    tarefas: Vec<Tarefa>,
    /// Mantém os processos abertos enquanto houver thread usando.
    #[allow(dead_code)]
    processos: Vec<Dono>,
    cursor: AtomicUsize,
    inicio: Instant,
}

/// Estado de uma thread de trabalho, visto pela thread que pede.
struct Trab {
    abandonado: AtomicBool,
    /// A thread saiu do laço (muda com `PRESOS` travado).
    terminou: AtomicBool,
    /// `(índice da tarefa << 32) | ms desde o início`, ou `OCIOSO`.
    atual: AtomicU64,
    /// Cópia em uso do identificador (0 = nenhuma).
    copia: AtomicUsize,
    /// Tarefa que causou o abandono (`usize::MAX` = nenhuma).
    culpada: AtomicUsize,
    /// Cópia que estava em uso no abandono.
    copia_culpada: AtomicUsize,
}

enum Msg {
    Linha(OpenFile),
    Fim(usize),
}

/// Histórico de um identificador cuja consulta estourou o tempo.
struct Marca {
    /// Quantas vezes estourou.
    vezes: u8,
    /// A consulta ainda não voltou (há uma thread parada nele).
    preso: bool,
}

type Presos = BTreeMap<(u32, u64), Marca>;

/// Identificadores (pid, valor) que travaram a consulta. Evita perder uma
/// thread por varredura no mesmo identificador.
static PRESOS: Mutex<Presos> = Mutex::new(BTreeMap::new());

fn presos() -> MutexGuard<'static, Presos> {
    PRESOS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Todos os arquivos, diretórios, dispositivos e pipes abertos nos processos que
/// conseguimos abrir, em ordem de (pid, caminho). Nunca bloqueia por muito
/// tempo, mas leva décimos de segundo: chame fora da thread da janela.
/// Com `only`, só os desse processo.
pub fn open_files(only: Option<u32>) -> Vec<OpenFile> {
    open_files_stats(only).0
}

/// O mesmo que [`open_files`], com os números da varredura.
pub fn open_files_stats(only: Option<u32>) -> (Vec<OpenFile>, ScanStats) {
    let inicio = Instant::now();
    let mut st = ScanStats::default();
    let mut linhas = varrer(inicio, only, &mut st).unwrap_or_default();
    linhas.sort_by(|a, b| a.pid.cmp(&b.pid).then_with(|| a.path.cmp(&b.path)));
    st.elapsed_ms = inicio.elapsed().as_millis() as u64;
    (linhas, st)
}

/// Fecha um identificador dentro de outro processo.
pub fn close_handle(pid: u32, handle: u64) -> Result<(), String> {
    let processo = abrir_alvo(pid)?;
    // Move o identificador para cá (fechando a origem) e fecha a cópia.
    let mut copia = HANDLE::default();
    let r = unsafe {
        DuplicateHandle(
            processo.raw(),
            HANDLE(handle as usize as *mut c_void),
            GetCurrentProcess(),
            &mut copia,
            0,
            false,
            DUPLICATE_CLOSE_SOURCE | DUPLICATE_SAME_ACCESS,
        )
    };
    drop(Dono(copia.0 as usize));
    r.map_err(|e| {
        format!(
            "Não foi possível fechar o identificador 0x{handle:X} do processo {pid}: {}",
            texto(&e)
        )
    })
}

/// Como [`close_handle`], mas só fecha se o identificador ainda apontar para
/// `path` (o valor pode ter sido reutilizado depois da listagem).
#[allow(dead_code)]
pub fn close_handle_checked(pid: u32, handle: u64, path: &str) -> Result<(), String> {
    let processo = abrir_alvo(pid)?;
    let tarefa = Tarefa {
        pid,
        handle,
        access: 0,
        inherited: false,
        guarded: false,
        copies: 0,
        processo: processo.0,
    };
    // Consulta numa thread à parte: se travar, ela fica para trás sozinha.
    let (tx, rx) = mpsc::channel();
    let criada = std::thread::Builder::new()
        .name("handles-verifica".into())
        .stack_size(PILHA)
        .spawn(move || {
            let _processo = processo;
            let _ = tx.send(consultar(&tarefa, None));
        });
    if criada.is_err() {
        return Err("Não foi possível verificar o identificador.".into());
    }
    match rx.recv_timeout(Duration::from_millis(LIMITE_MS * 4)) {
        Ok(Some(atual)) if atual.path.eq_ignore_ascii_case(path) => close_handle(pid, handle),
        Ok(_) => Err(format!(
            "O identificador 0x{handle:X} do processo {pid} não aponta mais para esse arquivo. Atualize a lista."
        )),
        Err(_) => Err(format!(
            "O identificador 0x{handle:X} do processo {pid} não respondeu à consulta."
        )),
    }
}

/// Abre o processo dono para mexer nos identificadores dele.
fn abrir_alvo(pid: u32) -> Result<Dono, String> {
    if pid == 0 || pid == 4 {
        return Err("Não é possível fechar identificadores do sistema.".into());
    }
    if pid == unsafe { GetCurrentProcessId() } {
        return Err("Não é possível fechar identificadores do próprio programa.".into());
    }
    unsafe { OpenProcess(PROCESS_DUP_HANDLE, false, pid) }
        .map(|h| Dono(h.0 as usize))
        .map_err(|e| format!("Não foi possível abrir o processo {pid}: {}", texto(&e)))
}

/// Mensagem do sistema para um erro, com o código Win32.
fn texto(e: &windows::core::Error) -> String {
    let codigo = e.code().0 as u32 & 0xFFFF;
    let msg = e.message();
    let msg = msg.trim();
    if msg.is_empty() {
        format!("erro {codigo}")
    } else {
        format!("{msg} (erro {codigo})")
    }
}

/// Lê a tabela de identificadores do sistema. O buffer cresce até caber.
pub(crate) fn tabela() -> Option<Vec<u64>> {
    let mut bytes: usize = 4 << 20;
    for _ in 0..10 {
        let mut buf = vec![0u64; bytes / 8];
        let mut pedido = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(
                CLASSE_HANDLES,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut pedido,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            // A tabela muda entre chamadas; pede com folga.
            bytes = (pedido as usize).max(bytes) + bytes / 4;
            if bytes > TABELA_MAX {
                return None;
            }
            continue;
        }
        return (status >= 0).then_some(buf);
    }
    None
}

/// As linhas dentro do buffer devolvido por [`tabela`].
pub(crate) fn entradas(buf: &[u64]) -> &[Entrada] {
    // Cabeçalho: NumberOfHandles e Reserved, do tamanho de um ponteiro cada;
    // depois as linhas.
    const CABECALHO: usize = 2 * size_of::<usize>();
    if size_of_val(buf) < CABECALHO {
        return &[];
    }
    let cabem = (size_of_val(buf) - CABECALHO) / size_of::<Entrada>();
    // SAFETY: o cabeçalho cabe no buffer, e as linhas são cortadas no que cabe.
    unsafe {
        let inicio = buf.as_ptr().cast::<usize>();
        std::slice::from_raw_parts(inicio.add(2).cast::<Entrada>(), inicio.read().min(cabem))
    }
}

/// Máscaras de acesso típicas de pipes e de identificadores que só servem
/// para esperar. São as que costumam travar a consulta, e quase nunca
/// pertencem a arquivos de disco.
///
/// 0x0012019F (leitura+escrita genéricas) fica de fora de propósito: é a
/// máscara de todo arquivo aberto para leitura e escrita (bancos de dados,
/// logs), e pulá-la esconderia boa parte da lista. Quem protege nesse caso
/// é o limite de tempo da thread de trabalho.
fn acesso_de_risco(access: u32) -> bool {
    matches!(
        access,
        0x001A_019F // pipe nomeado, leitura+escrita+WRITE_DAC
        | 0x0012_0189 // ponta de leitura de pipe anônimo
        | 0x0010_0000 // só SYNCHRONIZE: não dá para ler nada dele
    )
}

fn varrer(inicio: Instant, only: Option<u32>, st: &mut ScanStats) -> Option<Vec<OpenFile>> {
    let eu = unsafe { GetCurrentProcessId() };

    // Um identificador nosso de tipo conhecido revela o índice do tipo "File".
    let sonda = std::fs::File::open("NUL").ok()?;
    let valor_sonda = sonda.as_raw_handle() as usize;
    let buf = tabela()?;
    drop(sonda);
    let todas = entradas(&buf);
    st.total_handles = todas.len();
    let tipo_file = todas
        .iter()
        .find(|e| e.pid == eu as usize && e.handle == valor_sonda)?
        .type_index;

    // O mesmo objeto em mais de um lugar é uma abertura só, passada adiante.
    let mut copies: HashMap<usize, u32> = HashMap::new();
    for e in todas.iter().filter(|e| e.type_index == tipo_file && e.object != 0) {
        *copies.entry(e.object).or_default() += 1;
    }
    let mut processos: Vec<Dono> = Vec::new();
    let mut por_pid: HashMap<u32, Option<usize>> = HashMap::new();
    let mut tarefas: Vec<Tarefa> = Vec::new();
    {
        let mut presos = presos();
        let mut vistos: Vec<(u32, u64)> = Vec::new();
        for e in todas {
            let pid = e.pid as u32;
            if e.type_index != tipo_file || only.is_some_and(|only| only != pid) {
                continue;
            }
            // 0 e 4 são do núcleo; a sonda já foi fechada.
            if pid == 0 || pid == 4 || (pid == eu && e.handle == valor_sonda) {
                continue;
            }
            if acesso_de_risco(e.access) {
                st.skipped_access += 1;
                continue;
            }
            let chave = (pid, e.handle as u64);
            if let Some(m) = presos.get(&chave) {
                vistos.push(chave);
                if m.preso || m.vezes >= MAX_VEZES {
                    st.skipped_stuck += 1;
                    continue;
                }
            }
            let processo = *por_pid.entry(pid).or_insert_with(|| {
                let h = if pid == eu {
                    unsafe { GetCurrentProcess() }
                } else {
                    unsafe { OpenProcess(PROCESS_DUP_HANDLE, false, pid) }.ok()?
                };
                processos.push(Dono(h.0 as usize));
                Some(h.0 as usize)
            });
            let Some(processo) = processo else { continue };
            tarefas.push(Tarefa {
                pid,
                handle: e.handle as u64,
                access: e.access,
                inherited: e.inherited(),
                guarded: e.guarded(),
                copies: copies.get(&e.object).copied().unwrap_or(0),
                processo,
            });
        }
        // Identificador que já foi fechado sai do histórico.
        presos.retain(|chave, m| m.preso || vistos.contains(chave) || only.is_some_and(|only| only != chave.0));
    }
    drop(buf);
    st.file_handles = tarefas.len();
    st.processes_opened = processos.len();
    st.processes_denied = por_pid.len() - processos.len();
    if tarefas.is_empty() {
        return Some(Vec::new());
    }

    let comum = Arc::new(Comum {
        tarefas,
        processos,
        cursor: AtomicUsize::new(0),
        inicio,
    });
    let (tx, rx) = mpsc::channel::<Msg>();
    let mut ativos: Vec<(usize, Arc<Trab>)> = Vec::new();
    let mut proximo_id = 0usize;
    let mut contratar = |ativos: &mut Vec<(usize, Arc<Trab>)>| {
        let id = proximo_id;
        proximo_id += 1;
        let trab = Arc::new(Trab {
            abandonado: AtomicBool::new(false),
            terminou: AtomicBool::new(false),
            atual: AtomicU64::new(OCIOSO),
            copia: AtomicUsize::new(0),
            culpada: AtomicUsize::new(usize::MAX),
            copia_culpada: AtomicUsize::new(0),
        });
        let (c, t, tx) = (comum.clone(), trab.clone(), tx.clone());
        let criada = std::thread::Builder::new()
            .name("handles".into())
            .stack_size(PILHA)
            .spawn(move || trabalhar(id, c, t, tx));
        if criada.is_ok() {
            ativos.push((id, trab));
        }
    };
    let n = TRABALHADORES.min(comum.tarefas.len().div_ceil(256)).max(1);
    for _ in 0..n {
        contratar(&mut ativos);
    }

    let mut linhas: Vec<OpenFile> = Vec::new();
    let mut ultima_ronda = Instant::now();
    while !ativos.is_empty() {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(Msg::Linha(l)) => linhas.push(l),
            Ok(Msg::Fim(id)) => ativos.retain(|a| a.0 != id),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if ultima_ronda.elapsed() < Duration::from_millis(10) {
            continue;
        }
        ultima_ronda = Instant::now();
        let agora = inicio.elapsed().as_millis() as u64;
        if agora >= LIMITE_TOTAL_MS {
            st.truncated = true;
            break;
        }
        // Quem está há tempo demais na mesma tarefa é deixado para trás.
        let mut i = 0;
        while i < ativos.len() {
            let atual = ativos[i].1.atual.load(Ordering::Acquire);
            if atual == OCIOSO || agora.saturating_sub(atual & 0xFFFF_FFFF) < LIMITE_MS {
                i += 1;
                continue;
            }
            let (_, trab) = ativos.swap_remove(i);
            let indice = (atual >> 32) as usize;
            {
                let mut presos = presos();
                if trab.terminou.load(Ordering::Acquire) {
                    // Acabou neste instante; não há o que abandonar.
                    continue;
                }
                let copia = trab.copia.load(Ordering::Acquire);
                if let Some(t) = comum.tarefas.get(indice) {
                    let m = presos.entry((t.pid, t.handle)).or_insert(Marca {
                        vezes: 0,
                        preso: false,
                    });
                    m.vezes = m.vezes.saturating_add(1);
                    m.preso = true;
                }
                // A cópia presa é um identificador nosso: a próxima varredura
                // não deve tentar consultá-la.
                if copia != 0 {
                    presos.insert(
                        (eu, copia as u64),
                        Marca {
                            vezes: 0,
                            preso: true,
                        },
                    );
                }
                trab.culpada.store(indice, Ordering::Release);
                trab.copia_culpada.store(copia, Ordering::Release);
                trab.abandonado.store(true, Ordering::Release);
            }
            st.timeouts += 1;
            if st.timeouts >= MAX_ABANDONOS {
                st.truncated = true;
            } else {
                contratar(&mut ativos);
            }
        }
        if st.truncated {
            break;
        }
    }
    // Quem ainda estiver rodando para na próxima tarefa.
    for (_, trab) in &ativos {
        trab.abandonado.store(true, Ordering::Release);
    }
    Some(linhas)
}

/// Laço de uma thread de trabalho: pega a próxima tarefa e devolve a linha.
fn trabalhar(id: usize, comum: Arc<Comum>, eu: Arc<Trab>, tx: mpsc::Sender<Msg>) {
    while !eu.abandonado.load(Ordering::Acquire) {
        let i = comum.cursor.fetch_add(1, Ordering::Relaxed);
        let Some(tarefa) = comum.tarefas.get(i) else {
            eu.atual.store(OCIOSO, Ordering::Release);
            let _ = tx.send(Msg::Fim(id));
            break;
        };
        let ms = comum.inicio.elapsed().as_millis() as u64 & 0xFFFF_FFFF;
        eu.atual.store(((i as u64) << 32) | ms, Ordering::Release);
        if let Some(linha) = consultar(tarefa, Some(&eu.copia))
            && tx.send(Msg::Linha(linha)).is_err()
        {
            // Ninguém mais espera o resultado.
            break;
        }
    }
    // Se fomos deixados para trás, a consulta acabou de voltar: o
    // identificador pode ser tentado de novo (até `MAX_VEZES` estouros).
    // `terminou` muda sob a trava para não cruzar com um abandono tardio.
    let mut presos = presos();
    eu.terminou.store(true, Ordering::Release);
    let culpada = eu.culpada.load(Ordering::Acquire);
    let copia = eu.copia_culpada.load(Ordering::Acquire);
    if let Some(t) = comum.tarefas.get(culpada)
        && let Some(m) = presos.get_mut(&(t.pid, t.handle))
    {
        m.preso = false;
    }
    if copia != 0 {
        presos.remove(&(unsafe { GetCurrentProcessId() }, copia as u64));
    }
}

/// Duplica o identificador para cá e descobre o caminho. Pode bloquear.
fn consultar(t: &Tarefa, em_uso: Option<&AtomicUsize>) -> Option<OpenFile> {
    let mut copia = HANDLE::default();
    unsafe {
        DuplicateHandle(
            HANDLE(t.processo as *mut c_void),
            HANDLE(t.handle as usize as *mut c_void),
            GetCurrentProcess(),
            &mut copia,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
        .ok()?;
    }
    let copia = Dono(copia.0 as usize);
    if let Some(a) = em_uso {
        a.store(copia.0, Ordering::Release);
    }
    let linha = descrever(t, copia.raw());
    if let Some(a) = em_uso {
        a.store(0, Ordering::Release);
    }
    linha
}

fn descrever(t: &Tarefa, h: HANDLE) -> Option<OpenFile> {
    let tipo = unsafe { GetFileType(h) };
    if tipo != FILE_TYPE_DISK {
        // Quem respondeu a esta pergunta já não está preso numa leitura: o nome vem logo.
        return special(t, h, tipo == FILE_TYPE_PIPE);
    }
    let path = caminho(h)?;
    let mut info = FILE_STANDARD_INFO::default();
    let (mut size, mut allocated, mut names) = (None, None, 0);
    let mut deleted = false;
    let directory = match unsafe {
        GetFileInformationByHandleEx(
            h,
            FileStandardInfo,
            (&raw mut info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } {
        Ok(()) => {
            deleted = info.DeletePending != 0;
            size = (info.Directory == 0).then_some(info.EndOfFile as u64);
            allocated = (info.Directory == 0).then_some(info.AllocationSize as u64);
            names = info.NumberOfLinks;
            info.Directory != 0
        }
        Err(_) => atributo_diretorio(&path),
    };
    let mut basic = FILE_BASIC_INFO::default();
    if unsafe { GetFileInformationByHandleEx(h, FileBasicInfo, (&raw mut basic).cast(), size_of::<FILE_BASIC_INFO>() as u32) }.is_err() {
        basic = FILE_BASIC_INFO::default();
    }
    Some(OpenFile {
        pid: t.pid,
        handle: t.handle,
        kind: if directory { Kind::Folder } else { Kind::File },
        path,
        access: t.access,
        size,
        position: if directory { None } else { posicao(h) },
        deleted,
        modified: basic.LastWriteTime,
        created: basic.CreationTime,
        accessed: basic.LastAccessTime,
        attributes: basic.FileAttributes,
        allocated,
        names,
        mode: mode(h),
        inherited: t.inherited,
        guarded: t.guarded,
        copies: t.copies,
        other_end: None,
    })
}

/// O que não é de disco: porta serial, outro dispositivo ou pipe.
fn special(t: &Tarefa, h: HANDLE, pipe: bool) -> Option<OpenFile> {
    let (kind, path) = named(&crate::objects::name_of(h)?, pipe, &serial_ports())?;
    let mut other_end = None;
    if kind == Kind::Pipe {
        let (mut server, mut client) = (0u32, 0u32);
        // Cada ponta sabe quem está na outra; o próprio dono não é novidade.
        unsafe {
            let _ = GetNamedPipeServerProcessId(h, &mut server);
            let _ = GetNamedPipeClientProcessId(h, &mut client);
        }
        other_end = [server, client].into_iter().find(|pid| *pid != 0 && *pid != t.pid);
    }
    Some(OpenFile {
        pid: t.pid,
        handle: t.handle,
        kind,
        path,
        access: t.access,
        size: None,
        position: None,
        deleted: false,
        modified: 0,
        created: 0,
        accessed: 0,
        attributes: 0,
        allocated: None,
        names: 0,
        mode: 0,
        inherited: t.inherited,
        guarded: t.guarded,
        copies: t.copies,
        other_end,
    })
}

/// O tipo e o nome de sempre de um dispositivo, a partir do nome que o kernel lhe dá.
fn named(name: &str, pipe: bool, serial: &[(String, String)]) -> Option<(Kind, String)> {
    const PIPES: &str = "\\Device\\NamedPipe";
    if name.get(..PIPES.len()).is_some_and(|start| start.eq_ignore_ascii_case(PIPES)) {
        // Sem nada depois é o próprio sistema de pipes, que todo programa abre.
        let own = name[PIPES.len()..].trim_start_matches('\\');
        return (!own.is_empty()).then(|| (Kind::Pipe, format!("\\\\.\\pipe\\{own}")));
    }
    // Os de rede são as conexões, que têm a página delas; e um pipe sem nome não diz nada.
    if pipe || name.get(..11).is_some_and(|start| start.eq_ignore_ascii_case("\\Device\\Afd")) {
        return None;
    }
    match serial.iter().find(|(device, _)| device.eq_ignore_ascii_case(name)) {
        Some((device, port)) => Some((Kind::Serial, format!("{port} ({device})"))),
        None => Some((Kind::Device, name.to_string())),
    }
}

/// As portas seriais que existem agora: o dispositivo e o nome ("COM3").
fn serial_ports() -> Vec<(String, String)> {
    static PORTS: Mutex<Option<(Instant, Vec<(String, String)>)>> = Mutex::new(None);
    let mut ports = PORTS.lock().unwrap_or_else(|e| e.into_inner());
    if ports.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(5)) {
        use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
        let key = crate::sections::Key::open(HKEY_LOCAL_MACHINE, "HARDWARE\\DEVICEMAP\\SERIALCOMM", KEY_WOW64_64KEY);
        let list = key.map_or(Vec::new(), |key| key.values().into_iter().map(|(device, kind, data)| (device, crate::sections::reg_text(kind, &data))).filter(|(_, port)| !port.is_empty()).collect());
        *ports = Some((Instant::now(), list));
    }
    ports.as_ref().map_or(Vec::new(), |(_, list)| list.clone())
}

#[link(name = "ntdll")]
unsafe extern "system" {
    pub(crate) fn NtQueryInformationFile(file: HANDLE, status: *mut [usize; 2], buffer: *mut c_void, length: u32, class: u32) -> i32;
}

/// Onde o programa está lendo ou gravando. Perguntar assim (`FilePositionInformation`) não mexe
/// na posição, que é a mesma do identificador original.
fn posicao(h: HANDLE) -> Option<u64> {
    let (mut status, mut at) = ([0usize; 2], 0i64);
    let done = unsafe { NtQueryInformationFile(h, &mut status, (&raw mut at).cast(), 8, 14) };
    (done >= 0).then_some(at).and_then(|at| u64::try_from(at).ok())
}

/// Como o arquivo foi aberto (`FileModeInformation`); 0 também quando não se sabe.
fn mode(h: HANDLE) -> u32 {
    let (mut status, mut mode) = ([0usize; 2], 0u32);
    let done = unsafe { NtQueryInformationFile(h, &mut status, (&raw mut mode).cast(), 4, 16) };
    if done >= 0 { mode } else { 0 }
}

/// Reserva: pergunta pelo caminho quando o identificador não responde.
fn atributo_diretorio(path: &str) -> bool {
    let largo: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let attr = unsafe { GetFileAttributesW(PCWSTR(largo.as_ptr())) };
    attr != INVALID_FILE_ATTRIBUTES && attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0
}

/// Caminho DOS do identificador; `None` se vier vazio.
fn caminho(h: HANDLE) -> Option<String> {
    let bruto = nome_final(h, VOLUME_NAME_DOS)
        // Volume sem letra: mostra o caminho do dispositivo.
        .or_else(|| nome_final(h, VOLUME_NAME_NT))?;
    let limpo = if let Some(resto) = bruto.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{resto}")
    } else if let Some(resto) = bruto.strip_prefix(r"\\?\") {
        resto.to_string()
    } else {
        bruto
    };
    (!limpo.is_empty()).then_some(limpo)
}

fn nome_final(h: HANDLE, flags: GETFINALPATHNAMEBYHANDLE_FLAGS) -> Option<String> {
    let mut fixo = [0u16; 512];
    let n = unsafe { GetFinalPathNameByHandleW(h, &mut fixo, flags) } as usize;
    if n == 0 {
        return None;
    }
    if n < fixo.len() {
        return Some(String::from_utf16_lossy(&fixo[..n]));
    }
    // Não coube: `n` é o tamanho necessário, com o terminador.
    let mut grande = vec![0u16; n + 1];
    let m = unsafe { GetFinalPathNameByHandleW(h, &mut grande, flags) } as usize;
    (m > 0 && m < grande.len()).then(|| String::from_utf16_lossy(&grande[..m]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_que_nao_e_de_disco() {
        let serial = [("\\Device\\USBSER000".to_string(), "COM3".to_string())];
        assert_eq!(named("\\Device\\usbser000", false, &serial), Some((Kind::Serial, "COM3 (\\Device\\USBSER000)".into())));
        assert_eq!(named("\\Device\\NamedPipe\\canal\\1", true, &serial), Some((Kind::Pipe, "\\\\.\\pipe\\canal\\1".into())));
        assert_eq!((named("\\Device\\NamedPipe\\", true, &[]), named("\\Device\\NamedPipe", false, &[])), (None, None));
        assert_eq!(named("\\Device\\Afd\\Endpoint", false, &[]), None);
        assert_eq!(named("\\Device\\Null", false, &[]), Some((Kind::Device, "\\Device\\Null".into())));
    }

    #[test]
    fn abertos_neste_computador() {
        let path = std::env::temp_dir().join("eys-aberto.txt");
        let file = std::fs::File::create(&path).unwrap();
        let found = open_files(Some(std::process::id()));
        for file in found.iter().take(20) {
            println!("{file:?}");
        }
        let mine = found.iter().find(|file| file.path.to_lowercase().ends_with("eys-aberto.txt"));
        assert!(mine.is_none_or(|file| file.kind == Kind::File && !file.deleted && file.modified > 0));
        drop(file);
        let _ = std::fs::remove_file(path);
    }
}
