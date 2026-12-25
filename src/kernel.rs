//! O que só se lê de dentro do kernel: a temperatura de cada núcleo, os
//! limites do processador e o chip de sensores da placa-mãe.
//!
//! O Windows só carrega driver assinado, e o deste programa não existe: quem
//! lê é o **PawnIO** (<https://pawnio.eu>), um driver de código aberto e
//! assinado, que o programa baixa do autor e instala se o usuário aceitar. Ele roda pequenos módulos,
//! também assinados pelo autor, que só permitem uma lista fechada de
//! registradores. Aqui se usa a interface de pedidos do driver
//! (`DeviceIoControl`), sem biblioteca nenhuma; sem ele, nada muda no
//! programa.
//!
//! Este módulo só lê: nenhum pedido altera o funcionamento do processador.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, WAIT_ABANDONED, WAIT_OBJECT_0, WIN32_ERROR};
use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider,
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData, BCryptOpenAlgorithmProvider,
};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::SystemInformation::{GROUP_AFFINITY, GetLogicalProcessorInformationEx, GetSystemDirectoryW, RelationProcessorCore};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThread, GetExitCodeProcess, ReleaseMutex, SetThreadGroupAffinity, WaitForSingleObject};
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KNOWN_FOLDER_FLAG, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, SW_SHOWNORMAL, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_YESNO, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::{Error, PCWSTR, w};

use crate::firmware::Seen;
use crate::hardware::dram::{self, Timings};
use crate::hardware::spd;
use crate::superio::{Chip, Measures, Ports};
use crate::lang::localized;
use crate::ui::wide;

/// O instalador oficial do driver, numa versão fixa e com a soma conferida.
const DRIVER_URL: &str = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
const DRIVER_SHA256: &str = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";
/// Os módulos oficiais, do mesmo jeito.
const MODULES_URL: &str = "https://github.com/namazso/PawnIO.Modules/releases/download/0.2.12/release_0_2_12.zip";
const MODULES_SHA256: &str = "09698897ce19b92f1043a2e322cfcf0b1fe823e0b576971b178a65244fb0af9d";
/// A pasta deles, ao lado das configurações.
const MODULES_DIR: &str = "pawnio";
const INTEL_CPU: &str = "IntelMSR";
const AMD_CPU: &str = "AMDFamily17";
const INTEL_CHIPSET: &str = "IntelPCHThermal";
const BOARD_CHIP: &str = "LpcIO";
/// O controlador de memória dos Intel: só tem leitura.
const INTEL_MEMORY: &str = "IntelMCHBAR";
/// O barramento dos chips SPD, nos chipsets da Intel e da AMD.
const INTEL_BUS: &str = "SmbusI801";
const AMD_BUS: &str = "SmbusPIIX4";
/// As temperaturas que uma placa da NVIDIA guarda e a biblioteca dela não conta.
const NVIDIA_CARD: &str = "Nvidia";
/// Os AMD de antes do Ryzen, e os Zhaoxin.
const OLD_AMD_CPU: &str = "AMDFamily10";
const OLDER_AMD_CPU: &str = "AMDFamily0F";
const ZHAOXIN_CPU: &str = "ZhaoxinMSR";
pub const ENABLED_KEY: &str = "sensors.kernel";
/// Já se ofereceu instalar o driver, na partida: só uma vez.
const OFFERED_KEY: &str = "sensors.kernel.offered";
/// Ler o chip SPD dos pentes: desligado de fábrica, porque escreve no barramento.
pub const MODULES_KEY: &str = "sensors.spd";
/// Perguntar ao BIOS dos Dell pela interrupção de sistema: desligado de fábrica,
/// porque o computador inteiro para enquanto ele responde.
pub const DELL_KEY: &str = "sensors.dell";

/// Ler pelo driver, quando ele existe (opção).
static ENABLED: AtomicBool = AtomicBool::new(true);
/// Alguma coisa mudou (opção, módulos): tenta abrir de novo já.
static AGAIN: AtomicBool = AtomicBool::new(false);
static READ_MODULES: AtomicBool = AtomicBool::new(false);
static READ_DELL: AtomicBool = AtomicBool::new(false);
static FACTS: Mutex<Facts> = Mutex::new(Facts { timings: Vec::new(), limits: Limits::NONE, modules: Vec::new(), modules_state: "", chips: Vec::new() });
/// A instalação está em andamento.
static WORKING: AtomicBool = AtomicBool::new(false);
static FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);
static STATE: Mutex<State> = Mutex::new(State::Unknown);

/// Em que pé está a leitura direta.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Unknown,
    Off,
    /// Baixando e instalando.
    Working,
    /// O driver não está instalado.
    NoDriver,
    /// O Windows é de 32 bits, e o driver não existe para ele.
    No32,
    /// O driver existe, os módulos não.
    NoModules,
    /// O Windows ou o driver recusou: o porquê.
    Refused(String),
    /// Lendo: a versão do driver e os módulos em uso.
    Ready(String),
}

impl State {
    /// (o estado, a explicação), para a lista.
    pub fn text(&self) -> (&'static str, String) {
        const HOW: &str = "botão direito nesta lista → \"Leitura direta (PawnIO)…\"";
        match self {
            State::Unknown => ("verificando", String::new()),
            State::Off => ("desligada", "ligue nas Opções, aba Sensores".to_string()),
            State::Working => ("instalando", "baixando e instalando o driver PawnIO e os módulos".to_string()),
            State::NoDriver => ("sem o driver", format!("núcleos, ventoinhas e tensões pedem o driver PawnIO: {HOW}")),
            State::No32 => ("indisponível", NO_32.to_string()),
            State::NoModules => ("faltam os módulos", format!("o driver PawnIO está instalado: {HOW}")),
            State::Refused(why) => ("recusada", why.clone()),
            State::Ready(what) => ("ativa", what.clone()),
        }
    }

    /// Por que falta um dado que viria daqui.
    pub fn why_missing(&self) -> &'static str {
        match self {
            State::Unknown => "verificando a leitura direta",
            State::Off => "a leitura direta está desligada nas Opções",
            State::Working => "instalando a leitura direta",
            State::NoDriver => "o Windows não entrega: só com o driver PawnIO, opcional",
            State::No32 => NO_32,
            State::NoModules => "faltam os módulos do driver PawnIO",
            State::Refused(_) => "a leitura direta foi recusada (veja acima)",
            State::Ready(_) => "a leitura direta não conhece este modelo",
        }
    }
}

const NO_32: &str = "o driver PawnIO só existe para o Windows de 64 bits";

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub fn state() -> State {
    if WORKING.load(Ordering::Relaxed) { State::Working } else { lock(&STATE).clone() }
}

/// O estado visto agora mesmo, para quem acabou de instalar alguma coisa e não
/// quer esperar a próxima tentativa.
fn probe() -> State {
    let known = state();
    if !enabled() {
        return State::Off;
    }
    if matches!(known, State::Ready(_) | State::Working) {
        return known;
    }
    AGAIN.store(true, Ordering::Relaxed);
    match Module::connect() {
        Err(error) => refusal(&error),
        Ok(_) if !lock(&FOLDER).as_deref().is_some_and(has_modules) => State::NoModules,
        // O que falhou da última vez, se ainda não houve outra.
        Ok(_) if matches!(known, State::Refused(_)) => known,
        Ok(_) => State::Unknown,
    }
}

const WHAT: &str = "A temperatura de cada núcleo, as ventoinhas e as tensões da placa-mãe só se leem de dentro do kernel, e o Windows só deixa entrar driver assinado.";
const HOW: &str = "O Explore your System pode instalar o PawnIO, um driver opcional, assinado e de código aberto. O instalador vem do GitHub do autor (pawnio.eu, cerca de 3,5 MB) e é conferido antes de rodar. O programa só o usa para ler; dá para remover depois em Aplicativos instalados.";
const MODULES: &str = "O driver PawnIO já está instalado. Faltam os módulos, que dizem a ele o que pode ser lido. O autor do driver os publica, assinados, no GitHub (cerca de 80 KB), e o arquivo é conferido antes de usar.";

/// Na primeira partida, oferece instalar o que falta. Uma vez só: depois, fica
/// no menu da seção Sensores e nas Opções.
pub fn offer() {
    // Sem administrador o driver não atende: não adianta oferecer ainda.
    if !crate::elevate::is_elevated() || crate::with_app(|app| app.option(OFFERED_KEY, false)) != Some(false) {
        return;
    }
    let text = match probe() {
        State::NoDriver => format!("{WHAT}\n\n{HOW}\n\nInstalar agora? (Só se pergunta uma vez. Para instalar depois: seção Sensores, botão direito, \"Leitura direta (PawnIO)…\".)"),
        State::NoModules => format!("{MODULES}\n\nBaixar agora? (Só se pergunta uma vez.)"),
        _ => return,
    };
    crate::with_app(|app| app.set_option(OFFERED_KEY, true));
    std::thread::spawn(move || {
        if message(None, &text, MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) == IDYES {
            install_and_tell();
        }
    });
}

/// O próximo passo, conforme o que falta: ligar, instalar ou só dizer como
/// está.
pub fn setup(owner: HWND) {
    let ask = |text: &str| message(Some(owner), text, MB_YESNO | MB_ICONQUESTION) == IDYES;
    match probe() {
        State::Off => {
            if ask("A leitura direta está desligada.\n\nLigar?") {
                choose(true);
            }
        }
        State::NoDriver => {
            if ask(&format!("{WHAT}\n\n{HOW}\n\nInstalar agora?")) {
                std::thread::spawn(install_and_tell);
            }
        }
        State::No32 => {
            message(Some(owner), NO_32, MB_OK | MB_ICONINFORMATION);
        }
        State::NoModules => {
            if ask(&format!("{MODULES}\n\nBaixar agora?")) {
                std::thread::spawn(install_and_tell);
            }
        }
        State::Refused(why) => {
            message(Some(owner), &refused_text(&why), MB_OK | MB_ICONWARNING);
        }
        State::Ready(what) => {
            message(Some(owner), &format!("A leitura direta está ativa.\n\n{what}\n\nPara desligá-la: Opções, aba Sensores."), MB_OK | MB_ICONINFORMATION);
        }
        State::Working => {
            message(Some(owner), "A instalação está em andamento. Um aviso aparece quando terminar.", MB_OK | MB_ICONINFORMATION);
        }
        State::Unknown => {
            message(Some(owner), "Ainda verificando. Tente de novo em alguns segundos.", MB_OK | MB_ICONINFORMATION);
        }
    }
}

fn refused_text(why: &str) -> String {
    format!("A leitura direta foi recusada:\n\n{why}\n\nSe o Windows barrou o driver, o motivo costuma aparecer em Segurança do Windows, Segurança do dispositivo, Isolamento de núcleo.")
}

/// Instala o que falta e diz como ficou. Demora: roda na própria thread.
fn install_and_tell() {
    if WORKING.swap(true, Ordering::Relaxed) {
        return;
    }
    let result = install();
    WORKING.store(false, Ordering::Relaxed);
    let tell = |text: &str, icon: MESSAGEBOX_STYLE| message(None, text, MB_OK | icon | MB_SETFOREGROUND);
    match result {
        Ok(State::Ready(what)) => tell(&format!("Leitura direta instalada e ativa.\n\n{what}\n\nOs núcleos, as ventoinhas e as tensões aparecem na seção Sensores."), MB_ICONINFORMATION),
        Ok(State::Refused(why)) => tell(&refused_text(&why), MB_ICONWARNING),
        Ok(_) => tell("Instalado. A linha \"Leitura direta\", na seção Sensores, diz como ficou.", MB_ICONINFORMATION),
        Err(error) => tell(&format!("Não foi possível instalar a leitura direta.\n\n{error}\n\nO driver também pode ser instalado à mão, pelo site pawnio.eu."), MB_ICONERROR),
    };
}

fn install() -> Result<State, String> {
    let missing = || matches!(Module::connect(), Err(error) if refusal(&error) == State::NoDriver);
    if missing() {
        install_driver()?;
        // O dispositivo pode levar um instante para aparecer.
        if !wait_until(10, || !missing()) {
            return Err("O instalador terminou sem erro, mas o driver não apareceu. Reinicie o computador e veja a seção Sensores.".to_string());
        }
    }
    let ready = lock(&FOLDER).as_deref().is_some_and(has_modules);
    if !ready {
        download()?;
    }
    // Espera a thread dos sensores tentar com o que chegou.
    *lock(&STATE) = State::Unknown;
    AGAIN.store(true, Ordering::Relaxed);
    crate::sensors::watch();
    wait_until(15, || *lock(&STATE) != State::Unknown);
    Ok(lock(&STATE).clone())
}

fn wait_until(seconds: u64, done: impl Fn() -> bool) -> bool {
    for _ in 0..seconds * 5 {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    done()
}

fn message(owner: Option<HWND>, text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe { MessageBoxW(owner, PCWSTR(localized(text).as_ptr()), PCWSTR(localized("Leitura direta").as_ptr()), style) }
}

/// Liga ou desliga, e grava a escolha.
pub fn choose(on: bool) {
    set_enabled(on);
    crate::with_app(|app| app.set_option(ENABLED_KEY, on));
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    if ENABLED.swap(on, Ordering::Relaxed) != on {
        AGAIN.store(true, Ordering::Relaxed);
    }
}

/// A pasta das configurações, onde ficam os módulos.
pub fn set_folder(folder: Option<PathBuf>) {
    *lock(&FOLDER) = folder.map(|dir| dir.join(MODULES_DIR));
}

// --- O driver ---------------------------------------------------------------------------

const fn control(function: u32) -> u32 {
    // CTL_CODE(41394, função, METHOD_BUFFERED, FILE_ANY_ACCESS).
    41394 << 16 | function << 2
}
const LOAD: u32 = control(0x821);
const EXECUTE: u32 = control(0x841);
const VERSION: u32 = control(0x861);
/// O nome da função ocupa os primeiros bytes de um pedido.
const NAME_ROOM: usize = 32;

/// Uma conexão com o driver. Cada uma roda um módulo só, com a memória dele.
struct Module(HANDLE);

// SAFETY: um HANDLE de dispositivo pode ser usado de qualquer thread.
unsafe impl Send for Module {}

impl Module {
    fn connect() -> windows::core::Result<Self> {
        let path = wide("\\\\?\\GLOBALROOT\\Device\\PawnIO");
        unsafe { CreateFileW(PCWSTR(path.as_ptr()), GENERIC_READ.0 | GENERIC_WRITE.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.map(Self)
    }

    fn request(&self, code: u32, input: &[u64], input_bytes: usize, output: &mut [u8]) -> windows::core::Result<usize> {
        debug_assert!(input_bytes <= input.len() * 8);
        let mut written = 0;
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                (input_bytes > 0).then_some(input.as_ptr() as *const c_void),
                input_bytes as u32,
                (!output.is_empty()).then_some(output.as_mut_ptr() as *mut c_void),
                output.len() as u32,
                Some(&mut written),
                None,
            )?;
        }
        Ok(written as usize)
    }

    fn version(&self) -> Option<String> {
        let mut out = [0u8; 4];
        self.request(VERSION, &[], 0, &mut out).ok()?;
        Some(format!("{}.{}.{}", out[2], out[1], out[0]))
    }

    fn load(folder: &Path, name: &str) -> Result<Self, String> {
        let file = folder.join(format!("{name}.bin"));
        let blob = std::fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        let module = Self::connect().map_err(|error| error.message())?;
        module.request(LOAD, &cells(&blob), blob.len(), &mut []).map_err(|error| format!("o driver recusou o módulo {name}: {} (0x{:08X})", error.message().trim_end_matches('.'), error.code().0))?;
        Ok(module)
    }

    /// Chama uma função do módulo. Ela confere o número exato de células.
    fn call<const N: usize>(&self, function: &str, input: &[u64]) -> Option<[u64; N]> {
        let request = request(function, input);
        let mut out = vec![0u8; N * 8];
        let written = self.request(EXECUTE, &request, request.len() * 8, &mut out).ok()?;
        (written == out.len()).then(|| std::array::from_fn(|i| u64::from_le_bytes(out[i * 8..i * 8 + 8].try_into().unwrap_or_default())))
    }

    fn msr(&self, register: u32) -> Option<u64> {
        self.call::<1>("ioctl_read_msr", &[register as u64]).map(|[value]| value)
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Bytes em células de 64 bits (o alinhamento que o driver espera).
fn cells(bytes: &[u8]) -> Vec<u64> {
    bytes
        .chunks(8)
        .map(|chunk| {
            let mut cell = [0u8; 8];
            cell[..chunk.len()].copy_from_slice(chunk);
            u64::from_le_bytes(cell)
        })
        .collect()
}

/// O pedido de execução: o nome, terminado em zero, e os argumentos.
fn request(function: &str, input: &[u64]) -> Vec<u64> {
    let mut name = [0u8; NAME_ROOM];
    let length = function.len().min(NAME_ROOM - 1);
    name[..length].copy_from_slice(&function.as_bytes()[..length]);
    let mut out = cells(&name);
    out.extend_from_slice(input);
    out
}

/// Os cadeados que os programas de monitoramento combinam usar, para dois não
/// mexerem no mesmo chip ao mesmo tempo.
pub struct Shared(HANDLE);

// SAFETY: como em `Module`.
unsafe impl Send for Shared {}

pub fn shared(name: &str) -> Option<Shared> {
    Shared::open(name)
}

impl Shared {
    fn open(name: &str) -> Option<Self> {
        let name = wide(&format!("Global\\{name}"));
        unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }.ok().map(Self)
    }

    /// Roda `work` com o cadeado; `None` se outro programa não o soltou a tempo.
    pub fn with<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let got = unsafe { WaitForSingleObject(self.0, 200) };
        if got != WAIT_OBJECT_0 && got != WAIT_ABANDONED {
            return None;
        }
        let result = work();
        unsafe {
            let _ = ReleaseMutex(self.0);
        }
        Some(result)
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// --- Os núcleos ---------------------------------------------------------------------------

/// Um núcleo físico e onde rodar para lê-lo.
#[derive(Clone, Debug, PartialEq)]
struct Core {
    name: String,
    group: u16,
    mask: usize,
}

/// Os núcleos físicos, na ordem do Windows.
fn cores() -> Vec<Core> {
    let mut length = 0;
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut length);
        let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
        if length == 0 || GetLogicalProcessorInformationEx(RelationProcessorCore, Some(buffer.as_mut_ptr() as *mut _), &mut length).is_err() {
            return Vec::new();
        }
        let bytes: Vec<u8> = buffer.iter().flat_map(|cell| cell.to_ne_bytes()).take(length as usize).collect();
        parse_cores(&bytes)
    }
}

/// Quanto ocupa um núcleo na resposta do Windows, no mínimo, e onde está o
/// grupo dele: logo depois da máscara, que é do tamanho de um ponteiro.
const CORE_SIZE: usize = if cfg!(target_pointer_width = "64") { 48 } else { 44 };
const CORE_GROUP: usize = 32 + size_of::<usize>();

/// `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` de cada núcleo: a classe de
/// eficiência no byte 9, a máscara em 32 e o grupo.
fn parse_cores(mut bytes: &[u8]) -> Vec<Core> {
    let mut found = Vec::new();
    while bytes.len() >= CORE_SIZE {
        let size = u32::from_le_bytes(bytes[4..8].try_into().unwrap_or_default()) as usize;
        if size < CORE_SIZE || size > bytes.len() {
            break;
        }
        let mask = usize::from_le_bytes(bytes[32..CORE_GROUP].try_into().unwrap_or_default());
        found.push((bytes[9], u16::from_le_bytes([bytes[CORE_GROUP], bytes[CORE_GROUP + 1]]), mask));
        bytes = &bytes[size..];
    }
    let fastest = found.iter().map(|(class, ..)| *class).max().unwrap_or(0);
    let hybrid = found.iter().any(|(class, ..)| *class != fastest);
    let (mut fast, mut small) = (0, 0);
    found
        .into_iter()
        .enumerate()
        .map(|(i, (class, group, mask))| {
            let name = if !hybrid {
                format!("Núcleo {}", i + 1)
            } else if class == fastest {
                fast += 1;
                format!("Núcleo P{fast}")
            } else {
                small += 1;
                format!("Núcleo E{small}")
            };
            Core { name, group, mask }
        })
        .collect()
}

/// Roda `work` em cada núcleo: estes registradores são do núcleo que os lê.
fn on_each<T>(cores: &[Core], mut work: impl FnMut(usize) -> T) -> Vec<Option<T>> {
    let mut before = GROUP_AFFINITY::default();
    let mut saved = false;
    let out = cores
        .iter()
        .enumerate()
        .map(|(i, core)| {
            let one = core.mask & core.mask.wrapping_neg();
            let target = GROUP_AFFINITY { Mask: one, Group: core.group, ..Default::default() };
            let mut previous = GROUP_AFFINITY::default();
            let moved = unsafe { SetThreadGroupAffinity(GetCurrentThread(), &target, Some(&mut previous)) }.as_bool();
            if moved && !saved {
                (before, saved) = (previous, true);
            }
            moved.then(|| work(i))
        })
        .collect();
    if saved {
        let _ = unsafe { SetThreadGroupAffinity(GetCurrentThread(), &before, None) };
    }
    out
}

// --- O que a página do processador e da placa-mãe mostra ------------------------------------

/// O que o driver lê e que não é sensor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// Os tempos da memória agora, canal por canal.
    pub timings: Vec<Timings>,
    pub limits: Limits,
    /// O chip SPD de cada pente, na ordem do barramento.
    pub modules: Vec<spd::Sheet>,
    /// Por que não há `modules`; vazio = há, ou a leitura está desligada.
    pub modules_state: &'static str,
    /// Os chips de sensores achados na placa-mãe.
    pub chips: Vec<&'static str>,
}

/// O que o processador declara de si, em MHz.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Limits {
    pub base: u32,
    pub least: u32,
    /// O turbo com 1, 2, 3… núcleos em uso; nos híbridos, dos de desempenho.
    pub turbo: Vec<u32>,
    /// O dos núcleos de eficiência.
    pub small_turbo: Vec<u32>,
    /// O consumo para que foi feito (TDP).
    pub watts: Option<f32>,
    /// O limite sustentado e o de instantes, em uso agora.
    pub power: [Option<f32>; 2],
    /// A temperatura em que se contém, já com o que o computador a baixou.
    pub celsius: Option<f32>,
    /// Quantos graus antes do que o fabricante do processador permite.
    pub sooner: u32,
    /// Por quanto tempo, em segundos, cada um dos limites de consumo faz a conta.
    pub window: [Option<f32>; 2],
    /// A placa-mãe travou os limites: nenhum programa os muda até reiniciar.
    pub locked: Option<bool>,
    /// O fabricante deixa mudar o turbo e os limites de consumo.
    pub open: Option<(bool, bool)>,
    /// O clock do anel (ou da malha) que a placa-mãe permite: o menor e o maior.
    pub ring: (u32, u32),
    /// Os ampères que a placa-mãe declara aguentar.
    pub amperes: Option<f32>,
    /// O que o calor e o consumo fazem a cada núcleo e ao processador inteiro (o nome vazio):
    /// agora e desde a partida.
    pub contained: Vec<(String, Vec<&'static str>, Vec<&'static str>)>,
    /// A nota que o fabricante deu a cada núcleo: a maior, a da frequência nominal, a da mais
    /// econômica e a menor.
    pub notes: Vec<(String, [u32; 4])>,
}

impl Limits {
    const NONE: Self = Self { base: 0, least: 0, turbo: Vec::new(), small_turbo: Vec::new(), watts: None, power: [None; 2], celsius: None, window: [None; 2], locked: None, open: None, ring: (0, 0), amperes: None, sooner: 0, contained: Vec::new(), notes: Vec::new() };
}

/// O que segurou um núcleo: cada motivo tem o bit de agora e, ao lado, o de antes.
fn intel_contained(status: u64, since: u32) -> Vec<&'static str> {
    [
        (0, "temperatura no limite"),
        (2, "sinal externo de calor (PROCHOT)"),
        (4, "calor crítico"),
        (10, "limite de consumo"),
        (12, "limite de corrente"),
    ]
    .into_iter()
    .filter(|(bit, _)| status >> (bit + since) & 1 == 1)
    .map(|(_, text)| text)
    .collect()
}

/// A escala de desempenho de um núcleo dos AMD, da maior nota para a menor.
fn amd_note(raw: u64) -> Option<[u32; 4]> {
    Some([24, 16, 8, 0].map(|at| (raw >> at & 0xFF) as u32)).filter(|notes| notes[0] >= 50 && notes[3] > 0 && notes.is_sorted_by(|a, b| a >= b))
}

/// Como se chama nos sensores a temperatura do pente de número `index`.
pub fn module_name(index: usize) -> String {
    format!("Pente de memória {}", index + 1)
}

pub fn facts() -> Facts {
    lock(&FACTS).clone()
}

pub fn modules_wanted() -> bool {
    READ_MODULES.load(Ordering::Relaxed)
}

/// Liga ou desliga a leitura do chip dos pentes.
pub fn set_modules(on: bool) {
    if READ_MODULES.swap(on, Ordering::Relaxed) != on {
        AGAIN.store(true, Ordering::Relaxed);
    }
}

const MODULES_RISK: &str = "O chip SPD de cada pente de memória guarda quem o fabricou, quando, e os perfis XMP e EXPO. Ele fica num barramento da placa-mãe (SMBus), e para lê-lo é preciso pedir a esse barramento, inclusive escrevendo nele qual página do chip se quer.";
const MODULES_CARE: &str = "Nada é gravado nos pentes. Mesmo assim, em algumas placas isso pode atrapalhar outro programa que use o mesmo barramento (o das luzes da memória, por exemplo) ou, raramente, travar o computador, que volta ao normal ao reiniciar. Salve o que estiver aberto antes.";

/// Diz o que pode acontecer e pergunta.
pub fn accept_modules(owner: HWND) -> bool {
    let text = localized(&format!("{MODULES_RISK}\n\n{MODULES_CARE}\n\nLer mesmo assim?"));
    unsafe { MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), PCWSTR(localized("Pentes de memória").as_ptr()), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

pub fn dell_wanted() -> bool {
    READ_DELL.load(Ordering::Relaxed)
}

/// Mudou o que se pode ler: os módulos são carregados de novo.
pub fn reload() {
    AGAIN.store(true, Ordering::Relaxed);
}

pub fn set_dell(on: bool) {
    if READ_DELL.swap(on, Ordering::Relaxed) != on {
        AGAIN.store(true, Ordering::Relaxed);
    }
}

const DELL_RISK: &str = "Os computadores da Dell de antes de 2020 só dizem a rotação das ventoinhas e as temperaturas ao próprio BIOS, por uma interrupção que para o computador inteiro enquanto ele responde.";
const DELL_CARE: &str = "Costuma ser rápido demais para notar. Em alguns modelos o som falha, o mouse engasga ou a ventoinha muda de velocidade sozinha: se acontecer, desligue esta leitura aqui mesmo. O programa também a interrompe se as respostas demorarem. Nada é alterado no BIOS.";

/// O mesmo, para os Dell.
pub fn accept_dell(owner: HWND) -> bool {
    let text = localized(&format!("{DELL_RISK}\n\n{DELL_CARE}\n\nLer mesmo assim?"));
    unsafe { MessageBoxW(Some(owner), PCWSTR(text.as_ptr()), PCWSTR(localized("Computadores da Dell").as_ptr()), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

/// Um estado de desempenho de um AMD Zen, em MHz; `None` se não está em uso.
fn amd_state(family: u32, raw: u64) -> Option<u32> {
    if raw >> 63 == 0 {
        return None;
    }
    let mhz = if family >= 0x1A { (raw & 0xFFF) as u32 * 5 } else { ((raw & 0xFF) as u32 * 200).checked_div((raw >> 8 & 0x3F) as u32)? };
    (200..=8000).contains(&mhz).then_some(mhz)
}

/// O menor e o maior clock do anel, em MHz.
fn ring_range(raw: u64) -> Option<(u32, u32)> {
    let (most, least) = ((raw & 0x7F) as u32 * 100, (raw >> 8 & 0x7F) as u32 * 100);
    (least >= 100 && most >= least).then_some((least, most))
}

/// O turbo de cada quantidade de núcleos em uso, um por byte.
fn intel_turbo(raw: u64) -> Vec<u32> {
    let ratios: Vec<u32> = raw.to_le_bytes().iter().map(|ratio| *ratio as u32).take_while(|ratio| (4..=100).contains(ratio)).collect();
    // Só vale se cai (ou fica) conforme mais núcleos entram.
    if ratios.is_sorted_by(|a, b| a >= b) { ratios.into_iter().map(|ratio| ratio * 100).collect() } else { Vec::new() }
}

// --- O chip SPD dos pentes --------------------------------------------------------------------

/// O barramento em que os pentes ficam. Cada pedido fala com um endereço só.
struct Bus {
    module: Module,
    mutex: Shared,
    /// Os pentes que têm termômetro: endereço dele, se é DDR5 e o número do pente.
    thermometers: Vec<(u64, bool, usize)>,
}

const QUICK_BYTE: u64 = 1;
const BYTE_DATA: u64 = 2;
const WORD_DATA: u64 = 3;

impl Bus {
    fn open(folder: &Path, intel: bool) -> Result<Self, String> {
        let mutex = Shared::open("Access_SMBUS.HTP.Method").ok_or("outro programa não solta o barramento dos pentes")?;
        Ok(Self { module: Module::load(folder, if intel { INTEL_BUS } else { AMD_BUS })?, mutex, thermometers: Vec::new() })
    }

    fn read(&self, address: u64, command: u64, protocol: u64) -> Option<u16> {
        self.module.call::<1>("ioctl_smbus_xfer", &[address, 1, command, protocol]).map(|[value]| value as u16)
    }

    /// Manda um byte: aqui, só para escolher a página que se quer ler.
    fn choose(&self, address: u64, command: u64, protocol: u64, value: u64) {
        let _ = self.module.request(EXECUTE, &request("ioctl_smbus_xfer", &[address, 0, command, protocol, value]), (NAME_ROOM / 8 + 5) * 8, &mut []);
    }

    /// Lê todos os pentes, de uma vez.
    fn modules(&mut self) -> Option<Vec<spd::Sheet>> {
        let protected = self.module.call::<1>("ioctl_write_protection", &[]).is_some_and(|[on]| on != 0);
        let found = self.mutex.with(|| (0x50..0x58).filter_map(|address| Some((address, self.module_at(address, protected)?))).collect::<Vec<_>>())?;
        self.thermometers = found.iter().enumerate().filter(|(_, (_, sheet))| sheet.thermometer).map(|(i, (address, sheet))| if sheet.kind == "DDR5" { (*address, true, i) } else { (address - 0x50 + 0x18, false, i) }).collect();
        Some(found.into_iter().map(|(_, sheet)| sheet).collect())
    }

    fn module_at(&self, address: u64, protected: bool) -> Option<spd::Sheet> {
        let read = |at: u64| self.read(address, at, BYTE_DATA).map(|value| value as u8);
        // Um DDR5 responde por um intermediário, que se apresenta no começo.
        if (read(0)?, read(1)?) == (0x51, 0x18) {
            const PAGE: u64 = 11;
            let before = read(PAGE)?;
            // No modo de endereço longo estes pedidos querem dizer outra coisa.
            if before & 8 != 0 {
                return None;
            }
            let mut bytes = Vec::with_capacity(1024);
            for page in 0..8u64 {
                if !protected {
                    self.choose(address, PAGE, BYTE_DATA, page);
                }
                if read(PAGE)? as u64 & 7 != page {
                    break;
                }
                bytes.extend(self.block(address, 0x80, 0x80)?);
            }
            if !protected {
                self.choose(address, PAGE, BYTE_DATA, before as u64);
            }
            return spd::parse(&bytes);
        }
        let kind = read(2)?;
        // DDR e DDR2: 128 bytes. DDR3: 256, sem páginas. DDR4: duas, escolhidas por um endereço próprio.
        match spd::kind(kind)? {
            "DDR" | "DDR2" => spd::parse(&self.block(address, 0, 128)?),
            "DDR3" => spd::parse(&self.block(address, 0, 256)?),
            "DDR4" => {
                self.choose(0x36, 0, QUICK_BYTE, 0);
                let mut bytes = self.block(address, 0, 256)?;
                self.choose(0x37, 0, QUICK_BYTE, 0);
                let second = self.block(address, 0, 256);
                self.choose(0x36, 0, QUICK_BYTE, 0);
                // Página que não trocou repete a primeira.
                bytes.extend(second.filter(|second| *second != bytes).unwrap_or_default());
                spd::parse(&bytes)
            }
            _ => None,
        }
    }

    fn block(&self, address: u64, start: u64, length: u64) -> Option<Vec<u8>> {
        (start..start + length).map(|at| self.read(address, at, BYTE_DATA).map(|value| value as u8)).collect()
    }

    /// (número do pente, graus).
    fn temperatures(&self) -> Vec<(usize, f32)> {
        if self.thermometers.is_empty() {
            return Vec::new();
        }
        let one = |(address, ddr5, index): &(u64, bool, usize)| {
            let raw = if *ddr5 { self.read(*address, 0x31, BYTE_DATA)? | self.read(*address, 0x32, BYTE_DATA)? << 8 } else { self.read(*address, 5, WORD_DATA)?.swap_bytes() };
            Some((*index, spd::celsius(raw, *ddr5)?))
        };
        self.mutex.with(|| self.thermometers.iter().filter_map(one).collect()).unwrap_or_default()
    }
}

// --- O processador -----------------------------------------------------------------------------

/// O que se leu direto do processador.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Processor {
    pub cores: Vec<CoreReading>,
    /// O sensor do processador inteiro.
    pub package: Option<f32>,
    /// Os blocos de núcleos (AMD).
    pub blocks: Vec<(String, f32)>,
    /// A temperatura em que ele se contém, segundo o fabricante.
    pub limit: Option<f32>,
    /// (nome, watts, limite do fabricante, explicação).
    pub powers: Vec<(&'static str, f32, Option<f32>, String)>,
    /// O que o está contendo agora; vazio = nada; `None` = não informa.
    pub held: Option<Vec<&'static str>>,
    /// O que já o conteve desde que o computador ligou.
    pub held_before: Option<Vec<&'static str>>,
    /// Já está no turbo máximo: não é um limite que o contenha, e sim o fim da linha.
    pub at_top: bool,
    /// Os limites de consumo em vigor.
    pub caps: Caps,
    /// O menor e o maior clock que o anel pode ter, em MHz.
    pub ring_range: Option<(u32, u32)>,
    /// O que contém o anel que liga os núcleos ao cache.
    pub ring_held: Option<Vec<&'static str>>,
    /// Quanto do tempo o limite de consumo o segurou, em %.
    pub contained: Option<f32>,
    /// O clock desse anel, em MHz.
    pub ring: Option<f32>,
    /// As tensões que não são de um núcleo só.
    pub volts: Vec<(&'static str, f32)>,
    /// O que é preciso saber da medida de temperatura deste modelo.
    pub note: &'static str,
    pub chipset: Option<f32>,
}

/// Os limites de consumo de um Intel, e de corrente nos antigos.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caps {
    /// Watts e a janela em segundos: o longo e o curto.
    pub long: Option<(f32, f32)>,
    pub short: Option<(f32, f32)>,
    /// O que nem por um instante pode passar, em watts.
    pub peak: Option<f32>,
    /// Em ampères.
    pub current: Option<f32>,
    /// O BIOS travou os dois primeiros até reiniciar; `None` = não informa.
    pub locked: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CoreReading {
    pub name: String,
    /// Os processadores lógicos dele: grupo e máscara.
    pub group: u16,
    pub mask: usize,
    pub celsius: Option<f32>,
    pub volts: Option<f32>,
    pub watts: Option<f32>,
}

/// Contadores de energia de 32 bits: guarda o anterior para tirar a diferença.
#[derive(Default)]
struct Energy(Vec<Option<(u32, Instant)>>);

impl Energy {
    /// Os watts desde a leitura anterior do contador `slot`.
    fn watts(&mut self, slot: usize, raw: Option<u64>, joules: f64, now: Instant) -> Option<f32> {
        if self.0.len() <= slot {
            self.0.resize(slot + 1, None);
        }
        let raw = raw? as u32;
        let (before, at) = self.0[slot].replace((raw, now))?;
        energy_rate(before, raw, joules, now.duration_since(at).as_secs_f64())
    }
}

fn energy_rate(before: u32, now: u32, joules: f64, seconds: f64) -> Option<f32> {
    // Um vão longo (suspensão) pode ter dado mais de uma volta no contador.
    (0.05..120.0).contains(&seconds).then(|| (now.wrapping_sub(before) as f64 * joules / seconds) as f32).filter(|watts| *watts < 5000.0)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Maker {
    Intel,
    /// Família e modelo, que mudam onde ficam os sensores dos blocos.
    Amd(u32, u32),
    /// Os de antes do Ryzen: do Phenom ao FX, e as APUs da época.
    OldAmd(u32, u32),
    /// Athlon 64, Opteron e os outros do começo dos 64 bits.
    OlderAmd(u32),
    Zhaoxin,
}

impl Maker {
    fn module(self) -> &'static str {
        match self {
            Maker::Intel => INTEL_CPU,
            Maker::Amd(..) => AMD_CPU,
            Maker::OldAmd(..) => OLD_AMD_CPU,
            Maker::OlderAmd(_) => OLDER_AMD_CPU,
            Maker::Zhaoxin => ZHAOXIN_CPU,
        }
    }
}

struct Cpu {
    module: Module,
    maker: Maker,
    model: u32,
    name: String,
    cores: Vec<Core>,
    /// Joules de cada passo dos contadores: do processador e da memória.
    joules: (f64, f64),
    /// Do medidor do computador inteiro, se o modelo o tem.
    platform: Option<f64>,
    /// Watts de cada passo dos limites de consumo.
    watts: f64,
    /// Segundos de cada passo do contador do tempo contido.
    seconds: f64,
    energy: Energy,
    /// O barramento por onde os AMD informam a temperatura.
    bus: Option<Shared>,
}

/// O fabricante, a família e o modelo, pela instrução CPUID.
fn identify() -> Option<(Maker, u32)> {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::__cpuid;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::__cpuid;
    let (vendor, signature) = (__cpuid(0), __cpuid(1).eax);
    let (family, model) = family_model(signature);
    match (vendor.ebx, vendor.edx, vendor.ecx) {
        // "GenuineIntel" e "AuthenticAMD", em pedaços de quatro letras.
        (0x756E_6547, 0x4965_6E69, 0x6C65_746E) => Some((Maker::Intel, model)),
        (0x6874_7541, 0x6974_6E65, 0x444D_4163) => match family {
            0x17..=0x1A => Some((Maker::Amd(family, model), model)),
            0x10..=0x16 => Some((Maker::OldAmd(family, model), model)),
            0x0F => Some((Maker::OlderAmd(model), model)),
            _ => None,
        },
        // "CentaurHauls" e "  Shanghai  ".
        (0x746E_6543, 0x4872_7561, 0x736C_7561) | (0x6853_2020, 0x6867_6E61, 0x2020_6961) if matches!(family, 6 | 7) => Some((Maker::Zhaoxin, model)),
        _ => None,
    }
}

fn family_model(signature: u32) -> (u32, u32) {
    let (family, model) = (signature >> 8 & 0xF, signature >> 4 & 0xF);
    let extended = model | (signature >> 16 & 0xF) << 4;
    match family {
        0xF => (family + (signature >> 20 & 0xFF), extended),
        6 => (family, extended),
        _ => (family, model),
    }
}

/// A distância até o limite, no registrador de cada núcleo ou do conjunto.
fn intel_celsius(status: u64, limit: f32) -> Option<f32> {
    (status >> 31 & 1 == 1).then(|| limit - (status >> 16 & 0xFF) as f32)
}

/// A temperatura máxima do fabricante: é dela para baixo que os sensores contam.
fn intel_limit(target: u64) -> Option<f32> {
    Some((target >> 16 & 0xFF) as f32).filter(|celsius| (50.0..=130.0).contains(celsius))
}

/// Quantos graus antes dela o processador começa a se conter: o fabricante do computador (nos
/// notebooks, quase sempre) ou a pessoa pode ter baixado esse ponto. Os antigos não têm o campo, e
/// a largura dele muda com a geração.
fn intel_sooner(target: u64, model: u32) -> u32 {
    let mask = match model {
        // Do Core 2 ao Haswell de mesa e de notebook.
        0x0E | 0x0F | 0x16 | 0x17 | 0x1A | 0x1C | 0x1D | 0x1E | 0x1F | 0x25 | 0x26 | 0x27 | 0x2A | 0x2C | 0x2D | 0x2E | 0x2F | 0x35 | 0x36 | 0x3A | 0x3C | 0x45 | 0x46 => 0,
        // Os de servidor até o Skylake.
        0x3E | 0x3F | 0x4F | 0x55 | 0x56 => 0xF,
        0x5C | 0x5F | 0x7A => 0x7F,
        _ => 0x3F,
    };
    let degrees = (target >> 24) as u32 & mask;
    // Mais do que isso não é um ajuste: é um campo com outro sentido.
    if degrees <= 60 { degrees } else { 0 }
}

/// Onde ele se contém de verdade.
fn intel_throttle(target: u64, model: u32) -> Option<f32> {
    intel_limit(target).map(|limit| limit - intel_sooner(target, model) as f32)
}

/// Joules e watts de cada passo dos contadores e dos limites. Os Atom de 22 e 14 nm contam ao
/// contrário: potências de dois de microjoules e de miliwatts, e não frações.
fn intel_units(raw: u64, model: u32) -> (f64, f64) {
    let (power, energy) = ((raw & 0xF) as i32, (raw >> 8 & 0x1F) as i32);
    match (raw, model) {
        (0, _) => (0.0, 1.0),
        (_, 0x37 | 0x4A | 0x4C | 0x5A) => (2f64.powi(energy) * 1e-6, 2f64.powi(power) * 1e-3),
        _ => (0.5f64.powi(energy), 0.5f64.powi(power)),
    }
}

/// Os que contam a memória em passos fixos de 15,3 µJ.
fn fixed_memory_unit(model: u32) -> bool {
    matches!(model, 0x3F | 0x4F | 0x55 | 0x56 | 0x57 | 0x6A | 0x6C | 0x85)
}

/// Joules de cada passo do consumo do computador inteiro; `None` = este modelo não o conta.
fn platform_unit(model: u32, joules: f64) -> Option<f64> {
    match model {
        // Os Xeon desde o Sapphire Rapids contam joules inteiros.
        0x8F | 0xAD | 0xAE | 0xCF => Some(1.0),
        0xAF => None,
        model if fixed_memory_unit(model) => None,
        _ => Some(joules).filter(|joules| *joules > 0.0),
    }
}

/// Os limites longo e curto de consumo, se estão ligados.
fn intel_power_limits(raw: u64, watts: f64) -> [Option<f32>; 2] {
    [raw as u32, (raw >> 32) as u32].map(|half| Some((half & 0x7FFF) as f64 * watts).filter(|w| half >> 15 & 1 == 1 && *w >= 1.0 && *w < 1000.0).map(|w| w as f32))
}

/// Quanto dura a média de um limite de consumo, em segundos: 2^Y × (1 + Z/4) passos.
fn intel_window(half: u32, seconds: f64) -> f32 {
    let (y, z) = (half >> 17 & 0x1F, half >> 22 & 3);
    (2f64.powi(y as i32) * (1.0 + z as f64 / 4.0) * seconds) as f32
}

/// O registrador dos limites de consumo por inteiro.
fn intel_caps(raw: u64, watts: f64, seconds: f64) -> Caps {
    let [long, short] = intel_power_limits(raw, watts);
    Caps {
        long: long.map(|watts| (watts, intel_window(raw as u32, seconds))),
        short: short.map(|watts| (watts, intel_window((raw >> 32) as u32, seconds))),
        locked: Some(raw >> 63 == 1),
        ..Caps::default()
    }
}

/// O mesmo registrador quer dizer a corrente máxima (em oitavos de ampère) nos Sandy e Ivy Bridge e
/// o pico de consumo nos que têm o quarto limite. Nos outros, não se sabe.
fn intel_peak(raw: u64, model: u32, watts: f64) -> (Option<f32>, Option<f32>) {
    let field = (raw & 0x1FFF) as f64;
    match model {
        0x2A | 0x3A => (None, Some((field / 8.0) as f32).filter(|amperes| (5.0..500.0).contains(amperes))),
        0x7E | 0x8C | 0x97 | 0x9A | 0xAA | 0xAC | 0xB5 | 0xB7 | 0xBA | 0xBE | 0xC5 | 0xCC => (Some((field * watts) as f32).filter(|watts| (5.0..1000.0).contains(watts)), None),
        _ => (None, None),
    }
}

fn picked(bits: &[(u32, &'static str)], reasons: u64) -> Vec<&'static str> {
    bits.iter().filter(|(bit, _)| reasons >> bit & 1 == 1).map(|(_, text)| *text).collect()
}

/// O que contém a frequência dos núcleos (ou do anel) agora. Ficam de fora o turbo máximo (12) e a
/// suavização das trocas de turbo (13), que são o funcionamento normal.
fn intel_held(reasons: u64) -> Vec<&'static str> {
    picked(
        &[
            (0, "sinal externo de calor"),
            (1, "temperatura"),
            (4, "limite do tempo em alta frequência"),
            (5, "temperatura média"),
            (6, "calor no regulador de tensão"),
            (7, "corrente do regulador de tensão"),
            (8, "limite elétrico"),
            (10, "limite de consumo longo"),
            (11, "limite de consumo curto"),
        ],
        reasons,
    )
}

/// Os Atom desde o Goldmont usam o mesmo registrador com outra ordem: só estes dois são os mesmos.
const SAME_IN_ATOMS: u64 = 0b11;

fn reasons_mask(model: u32) -> u64 {
    if matches!(model, 0x5C | 0x5F | 0x7A | 0x86 | 0x96 | 0x9C) { SAME_IN_ATOMS | SAME_IN_ATOMS << 16 } else { u64::MAX }
}

/// Os motivos que todo Intel anota junto com a temperatura; os que já aconteceram estão um bit acima.
fn thermal_held(status: u64) -> Vec<&'static str> {
    picked(&[(2, "sinal externo de calor"), (0, "temperatura"), (4, "temperatura crítica"), (10, "limite de consumo"), (12, "limite elétrico")], status)
}

/// Junta as duas listas: a do registrador próprio, quando há, já diz o resto.
fn join_held(reasons: Option<u64>, thermal: Option<u64>) -> Option<Vec<&'static str>> {
    match (reasons.map(intel_held), thermal) {
        (Some(mut held), thermal) => {
            held.extend(picked(&[(4, "temperatura crítica")], thermal.unwrap_or(0)));
            Some(held)
        }
        (None, thermal) => thermal.map(thermal_held),
    }
}

/// A temperatura de controle dos AMD, já sem o acréscimo que alguns modelos
/// somam para as ventoinhas.
fn amd_celsius(raw: u32, name: &str) -> f32 {
    let mut celsius = (raw >> 21) as f32 * 0.125;
    if raw & 1 << 19 != 0 || raw >> 16 & 3 == 3 {
        celsius -= 49.0;
    }
    let extra = [("Ryzen 5 1600X", 20.0), ("Ryzen 7 1700X", 20.0), ("Ryzen 7 1800X", 20.0), ("Ryzen 7 2700X", 10.0), ("Threadripper 19", 27.0), ("Threadripper 29", 27.0)];
    celsius - extra.iter().find(|(model, _)| name.contains(model)).map_or(0.0, |(_, extra)| *extra)
}

/// Os de antes do Ryzen guardam o número do mesmo jeito.
fn old_amd_celsius(raw: u32) -> f32 {
    (raw >> 21) as f32 * 0.125 - if raw >> 16 & 3 == 3 { 49.0 } else { 0.0 }
}

/// Os Athlon 64: graus inteiros a partir de -49, e quartos nos dois bits de baixo.
/// Os últimos de mesa marcam 21 a menos do que é.
fn older_amd_celsius(raw: u32, model: u32, brand: u32) -> f32 {
    let single = matches!(model, 0x6F | 0x7F) && matches!(brand, 0x07 | 0x09 | 0x0C);
    let dual = model == 0x6B && matches!(brand, 0x0B | 0x0C);
    let shifted = model >= 0x69 && !matches!(model, 0xC1 | 0x6C | 0x7C) && !single && !dual;
    (raw >> 14 & 0x3FF) as f32 * 0.25 - 49.0 + if shifted { 21.0 } else { 0.0 }
}

/// O número da marca, que separa os de mesa dos portáteis daquela época.
fn older_amd_brand() -> u32 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::__cpuid;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::__cpuid;
    __cpuid(0x8000_0001).ebx >> 9 & 0x1F
}

/// Onde os Ryzen de mesa publicam as tensões que entram neles: a dos núcleos e a
/// do resto do chip. Só dos modelos em que o lugar é conhecido.
fn amd_planes(family: u32, model: u32) -> Option<[u32; 2]> {
    match (family, model) {
        (0x17, 0x01 | 0x08) => Some([0x5A00C, 0x5A010]),
        (0x17, 0x31) => Some([0x5A014, 0x5A010]),
        (0x17, 0x71) | (0x19, 0x21) => Some([0x5A010, 0x5A00C]),
        _ => None,
    }
}

fn amd_plane(raw: u32) -> Option<f32> {
    Some(1.55 - (raw >> 16 & 0xFF) as f32 * 0.00625).filter(|volts| (0.2..1.6).contains(volts))
}

fn amd_block(raw: u32) -> Option<f32> {
    (raw & 1 << 11 != 0).then(|| (raw & 0x7FF) as f32 * 0.125 - 49.0)
}

const AMD_CONTROL: u32 = 0x0005_9800;

/// Onde começam os sensores dos blocos de núcleos e quantos cabem.
fn amd_blocks(family: u32, model: u32) -> Option<(u32, u32)> {
    Some(match (family, model) {
        (0x17, 0x01 | 0x08 | 0x11 | 0x18) => (0x154, 4),
        (0x17, 0x31 | 0x47 | 0x60 | 0x68 | 0x71) => (0x154, 8),
        (0x17, 0xA0..=0xAF) => (0x300, 8),
        (0x19, 0x00 | 0x01 | 0x08 | 0x21 | 0x50..=0x5F) => (0x154, 8),
        (0x19, 0x40..=0x4F) => (0x300, 8),
        (0x19, 0x60..=0x7F) => (0x308, 8),
        (0x19, 0x10..=0x1F | 0xA0..=0xAF) => (0x300, 12),
        (0x1A, 0x00..=0x1F) => (0x1F0, 16),
        (0x1A, 0x40..=0x4F) => (0x308, 8),
        _ => return None,
    })
}

impl Cpu {
    fn open(folder: &Path, name: &str) -> Result<Option<Self>, String> {
        let Some((maker, model)) = identify() else { return Ok(None) };
        let intel = maker == Maker::Intel;
        let module = Module::load(folder, maker.module())?;
        let units = match maker {
            Maker::Intel => module.msr(0x606),
            Maker::Amd(..) => module.msr(0xC001_0299),
            _ => None,
        }
        .unwrap_or(0);
        let (joules, watts) = intel_units(units, if intel { model } else { 0 });
        Ok(Some(Self {
            module,
            maker,
            model,
            name: name.to_string(),
            cores: cores(),
            joules: (joules, if intel && fixed_memory_unit(model) { 15.3e-6 } else { joules }),
            platform: if intel { platform_unit(model, joules) } else { None },
            watts,
            seconds: 0.5f64.powi((units >> 16 & 0xF) as i32),
            energy: Energy::default(),
            bus: if matches!(maker, Maker::Intel | Maker::Zhaoxin) { None } else { Shared::open("Access_PCI") },
        }))
    }

    /// O que um Intel declara de si. Os de servidor contam o turbo de outro jeito.
    fn limits(&self) -> Limits {
        if let Maker::Amd(family, _) = self.maker {
            // Dos estados que ele oferece ao Windows, o primeiro é a frequência base.
            let states: Vec<u32> = (0..8).filter_map(|i| amd_state(family, self.module.msr(0xC001_0064 + i)?)).collect();
            // Só responde com o CPPC ligado no BIOS; sem ele o registrador é zero ou recusado.
            let notes = on_each(&self.cores, |_| self.module.msr(0xC001_02B0).and_then(amd_note));
            let notes = self.cores.iter().zip(notes).filter_map(|(core, note)| Some((core.name.clone(), note??))).collect();
            return Limits { base: states.first().copied().unwrap_or(0), least: if states.len() > 1 { states[states.len() - 1] } else { 0 }, notes, ..Default::default() };
        }
        if self.maker != Maker::Intel {
            return Limits::default();
        }
        let module = &self.module;
        let ratio = |raw: u64, at: u32| Some((raw >> at & 0xFF) as u32).filter(|ratio| (1..=100).contains(ratio)).map_or(0, |ratio| ratio * 100);
        let platform = module.msr(0xCE).unwrap_or(0);
        let server = matches!(self.model, 0x2D | 0x3E | 0x3F | 0x4F | 0x55 | 0x56 | 0x57 | 0x6A | 0x6C | 0x85 | 0x8F | 0xAD | 0xAE | 0xAF | 0xCF);
        let consumption = module.msr(0x610);
        let caps = consumption.map_or(Caps::default(), |raw| intel_caps(raw, self.watts, self.seconds));
        // O registrador do anel é outro nos de servidor de antes do Skylake: ali fica de fora.
        let ring = module.msr(0x620).map_or((0, 0), |raw| ((raw >> 8 & 0x7F) as u32 * 100, (raw & 0x7F) as u32 * 100));
        let states = on_each(&self.cores, |_| module.msr(0x19C));
        let states = self.cores.iter().zip(states).filter_map(|(core, status)| Some((core.name.clone(), status??)));
        let states = module.msr(0x1B1).map(|status| (String::new(), status)).into_iter().chain(states);
        let turbo = |register: u32| if server { Vec::new() } else { module.msr(register).map(intel_turbo).unwrap_or_default() };
        Limits {
            base: ratio(platform, 8),
            least: ratio(platform, 40),
            turbo: turbo(0x1AD),
            small_turbo: if self.cores.iter().any(|core| core.name.contains('E')) { turbo(0x650) } else { Vec::new() },
            watts: module.msr(0x614).map(|raw| ((raw & 0x7FFF) as f64 * self.watts) as f32).filter(|watts| (1.0..1000.0).contains(watts)),
            power: [caps.long, caps.short].map(|limit| limit.map(|(watts, _)| watts)),
            window: [caps.long, caps.short].map(|limit| limit.map(|(_, seconds)| seconds)),
            locked: consumption.filter(|raw| *raw != 0).map(|raw| raw >> 63 == 1),
            open: (platform != 0).then_some((platform >> 28 & 1 == 1, platform >> 29 & 1 == 1)),
            ring: if ring.0 >= 400 && ring.0 <= ring.1 && ring.1 <= 8000 { ring } else { (0, 0) },
            amperes: module.msr(0x601).and_then(|raw| intel_peak(raw, self.model, self.watts).1),
            contained: states.map(|(name, status)| (name, intel_contained(status, 0), intel_contained(status, 1))).collect(),
            notes: Vec::new(),
            celsius: module.msr(0x1A2).and_then(|target| intel_throttle(target, self.model)),
            sooner: module.msr(0x1A2).map_or(0, |target| intel_sooner(target, self.model)),
        }
    }

    fn read(&mut self) -> Processor {
        let mut out = match self.maker {
            Maker::Intel => self.read_intel(),
            Maker::Amd(family, model) => self.read_amd(family, model),
            Maker::OldAmd(family, model) => self.read_old_amd(family, model),
            Maker::OlderAmd(model) => self.read_older_amd(model),
            Maker::Zhaoxin => self.read_zhaoxin(),
        };
        for (reading, core) in out.cores.iter_mut().zip(&self.cores) {
            (reading.name, reading.group, reading.mask) = (core.name.clone(), core.group, core.mask);
        }
        out
    }

    fn read_intel(&mut self) -> Processor {
        let module = &self.module;
        let target = module.msr(0x1A2);
        let limit = target.and_then(intel_limit);
        // Os motivos anotados por qualquer um dos núcleos.
        let seen = std::cell::Cell::new(None::<u64>);
        // Nos híbridos cada tipo de núcleo pode ter o seu limite.
        let cores = on_each(&self.cores, |_| {
            let own = module.msr(0x1A2).and_then(intel_limit).or(limit);
            let status = module.msr(0x19C);
            seen.set(status.map(|status| status | seen.get().unwrap_or(0)).or(seen.get()));
            CoreReading {
                celsius: own.and_then(|own| intel_celsius(status?, own)),
                volts: module.msr(0x198).map(|raw| (raw >> 32 & 0xFFFF) as f32 / 8192.0).filter(|v| (0.2..2.5).contains(v)),
                ..Default::default()
            }
        });
        let now = Instant::now();
        let raw = module.msr(0x610);
        let [long, short] = raw.map_or([None; 2], |raw| intel_power_limits(raw, self.watts));
        // Nos Atom de 22 e 14 nm a janela é contada de outro jeito.
        let step = if matches!(self.model, 0x37 | 0x4A | 0x4C | 0x5A) { 0.0 } else { self.seconds };
        let mut caps = raw.map_or(Caps::default(), |raw| intel_caps(raw, self.watts, step));
        if let Some(raw) = module.msr(0x601) {
            (caps.peak, caps.current) = intel_peak(raw, self.model, self.watts);
        }
        let raws = [0x611, 0x639, 0x641, 0x619].map(|register| module.msr(register).filter(|raw| *raw != 0));
        let mut powers = Vec::new();
        if self.joules.0 > 0.0 {
            for (slot, name) in ["Processador inteiro", "Núcleos", "Gráficos integrados", "Memória"].into_iter().enumerate() {
                let joules = if slot == 3 { self.joules.1 } else { self.joules.0 };
                if let Some(watts) = self.energy.watts(slot, raws[slot], joules, now) {
                    let detail = match (slot, long, short) {
                        (0, Some(long), Some(short)) => format!("limites do fabricante ou da placa: {long:.0} W sustentados, {short:.0} W por instantes"),
                        _ => String::new(),
                    };
                    powers.push((name, watts, if slot == 0 { long } else { None }, detail));
                }
            }
        }
        // O consumo da máquina toda só vem nas placas que ligam o medidor ao
        // processador; nas outras o contador fica parado ou sem sentido.
        if let Some(joules) = self.platform {
            let raw = module.msr(0x64D).filter(|raw| *raw != 0);
            let watts = self.energy.watts(4, raw, joules, now);
            let package = powers.first().filter(|(name, ..)| *name == "Processador inteiro").map(|(_, watts, ..)| *watts);
            if let (Some(watts), Some(package)) = (watts, package)
                && watts > package
            {
                powers.push(("Computador inteiro", watts, None, "medido pela placa-mãe, com tudo o que ela alimenta".to_string()));
            }
        }
        let contained = module.msr(0x613).filter(|_| self.joules.0 > 0.0).and_then(|raw| self.energy.watts(5, Some(raw), self.seconds, now)).map(|share| (share * 100.0).min(100.0));
        let reasons = module.msr(0x64F).map(|raw| raw & reasons_mask(self.model));
        let package = module.msr(0x1B1);
        // Do processador inteiro só estes valem: os outros bits são dos limiares de aviso.
        let thermal = match (seen.get(), package.map(|raw| raw & 0xC3F)) {
            (None, None) => None,
            (cores, package) => Some(cores.unwrap_or(0) | package.unwrap_or(0)),
        };
        Processor {
            cores: cores.into_iter().map(Option::unwrap_or_default).collect(),
            package: limit.and_then(|limit| intel_celsius(package?, limit)),
            limit: target.and_then(|target| intel_throttle(target, self.model)),
            powers,
            held: join_held(reasons, thermal),
            held_before: join_held(reasons.map(|raw| raw >> 16), thermal.map(|raw| raw >> 1)),
            at_top: reasons.is_some_and(|raw| raw >> 12 & 1 == 1),
            caps,
            ring_range: module.msr(0x620).and_then(ring_range),
            ring_held: module.msr(0x6B1).map(intel_held),
            contained,
            ring: module.msr(0x621).map(|raw| (raw & 0x7F) as f32 * 100.0).filter(|mhz| *mhz > 0.0),
            ..Default::default()
        }
    }

    fn read_amd(&mut self, family: u32, model: u32) -> Processor {
        let module = &self.module;
        let smn = |address: u32| module.call::<1>("ioctl_read_smn", &[address as u64]).map(|[value]| value as u32);
        let read = || {
            let control = smn(AMD_CONTROL).filter(|raw| *raw != 0 && *raw != u32::MAX);
            let blocks = amd_blocks(family, model).map_or(Vec::new(), |(offset, count)| {
                (0..count).filter_map(|i| Some((format!("Bloco de núcleos {}", i + 1), amd_block(smn(AMD_CONTROL + offset + i * 4)?)?))).collect()
            });
            let planes = amd_planes(family, model).map_or(Vec::new(), |planes| {
                let names = ["Núcleos (medida no processador)", "Controlador de memória e de E/S"];
                names.into_iter().zip(planes).filter_map(|(name, address)| Some((name, amd_plane(smn(address)?)?))).collect()
            });
            (control, blocks, planes)
        };
        let (control, blocks, volts) = self.bus.as_ref().and_then(|bus| bus.with(read)).unwrap_or_default();
        // A tensão pedida, nas famílias em que o código dela é conhecido.
        let coded = family == 0x17 || (family == 0x19 && matches!(model, 0x00..=0x0F | 0x20..=0x2F | 0x50..=0x5F));
        let raw = on_each(&self.cores, |_| {
            let volts = module.msr(0xC001_0293).filter(|_| coded).map(|raw| 1.55 - (raw >> 14 & 0xFF) as f32 * 0.00625).filter(|v| (0.2..1.6).contains(v));
            (volts, module.msr(0xC001_029A), Instant::now())
        });
        let mut powers = Vec::new();
        let mut cores = Vec::new();
        let joules = self.joules.0;
        for (i, core) in raw.into_iter().enumerate() {
            let (volts, energy, at) = core.unwrap_or((None, None, Instant::now()));
            let watts = if joules > 0.0 { self.energy.watts(i + 1, energy, joules, at) } else { None };
            cores.push(CoreReading { volts, watts, ..Default::default() });
        }
        if joules > 0.0
            && let Some(watts) = self.energy.watts(0, self.module.msr(0xC001_029B), joules, Instant::now())
        {
            powers.push(("Processador inteiro", watts, None, String::new()));
        }
        Processor { cores, package: control.map(|raw| amd_celsius(raw, &self.name)), blocks, powers, volts, ..Default::default() }
    }

    fn read_old_amd(&mut self, family: u32, model: u32) -> Processor {
        let module = &self.module;
        // Os dois últimos ramos da família 15h guardam a temperatura em outro lugar.
        let ask = || match (family, model & 0xF0) {
            (0x15, 0x60 | 0x70) => module.call::<1>("ioctl_read_smu", &[0xD820_0CA4]),
            _ => module.call::<1>("ioctl_read_miscctl", &[0, 0xA4]),
        };
        let raw = self.bus.as_ref().and_then(|bus| bus.with(ask)).flatten().map(|[raw]| raw as u32).filter(|raw| *raw != 0 && *raw != u32::MAX);
        // A tensão que o núcleo pede, onde o código dela é conhecido.
        let coded = matches!(family, 0x10 | 0x12 | 0x14) || (family == 0x15 && model < 0x10);
        let cores = on_each(&self.cores, |_| CoreReading {
            volts: module.msr(0xC001_0071).filter(|_| coded).map(|raw| 1.55 - (raw >> 9 & 0x7F) as f32 * 0.0125).filter(|v| (0.4..1.6).contains(v)),
            ..Default::default()
        });
        Processor {
            cores: cores.into_iter().map(Option::unwrap_or_default).collect(),
            package: raw.map(old_amd_celsius).filter(|celsius| (1.0..130.0).contains(celsius)),
            note: if family == 0x10 { "na escala da AMD, que não é a de graus exatos; nos primeiros Phenom este sensor erra" } else { "na escala da AMD, que não é a de graus exatos" },
            ..Default::default()
        }
    }

    fn read_older_amd(&mut self, model: u32) -> Processor {
        let (module, brand) = (&self.module, older_amd_brand());
        let ask = || (0..self.cores.len().min(2) as u64).map(|core| module.call::<1>("ioctl_get_thermtrip", &[0, core])).collect::<Vec<_>>();
        let raw = self.bus.as_ref().and_then(|bus| bus.with(ask)).unwrap_or_default();
        let cores = (0..self.cores.len())
            .map(|i| CoreReading { celsius: raw.get(i).copied().flatten().map(|[raw]| older_amd_celsius(raw as u32, model, brand)).filter(|celsius| (1.0..125.0).contains(celsius)), ..Default::default() })
            .collect();
        Processor { cores, ..Default::default() }
    }

    fn read_zhaoxin(&mut self) -> Processor {
        let module = &self.module;
        let cores = on_each(&self.cores, |_| CoreReading { celsius: module.msr(0x1423).map(|raw| (raw & 0xFF) as f32).filter(|celsius| (1.0..125.0).contains(celsius)), ..Default::default() });
        Processor { cores: cores.into_iter().map(Option::unwrap_or_default).collect(), ..Default::default() }
    }
}

// --- A placa-mãe -------------------------------------------------------------------------------------

struct Board {
    module: Module,
    slot: u64,
    chip: Option<Chip>,
}

struct Lpc<'a>(&'a Module);

impl Ports for Lpc<'_> {
    fn read(&mut self, port: u16) -> Option<u8> {
        self.0.call::<1>("ioctl_pio_inb", &[port as u64]).map(|[value]| value as u8)
    }

    fn write(&mut self, port: u16, value: u8) -> Option<()> {
        self.0.call::<0>("ioctl_pio_outb", &[port as u64, value as u64]).map(|_| ())
    }

    fn find_windows(&mut self) -> Option<()> {
        self.0.call::<0>("ioctl_find_bars", &[]).map(|_| ())
    }
}

impl Board {
    fn find(&mut self) {
        self.chip = self
            .module
            .call::<0>("ioctl_select_slot", &[self.slot])
            .and_then(|_| Chip::find(&mut Lpc(&self.module), if self.slot == 0 { 0x2E } else { 0x4E }));
    }
}

// --- O controlador do notebook ---------------------------------------------------------------------

/// Onde quem mede as ventoinhas é o controlador, e só se chega a ele daqui.
struct Controller {
    module: Module,
    name: &'static str,
    bus: Option<Shared>,
    seen: Seen,
    at: Option<Instant>,
    last: crate::firmware::Measures,
    dell: crate::embedded::Dell,
    mac: crate::embedded::Mac,
}

struct Embedded<'a>(&'a Module);

impl Ports for Embedded<'_> {
    fn read(&mut self, port: u16) -> Option<u8> {
        self.0.call::<1>("ioctl_pio_read", &[port as u64]).map(|[value]| value as u8)
    }

    fn write(&mut self, port: u16, value: u8) -> Option<()> {
        self.0.call::<0>("ioctl_pio_write", &[port as u64, value as u64]).map(|_| ())
    }

    fn find_windows(&mut self) -> Option<()> {
        None
    }
}

impl Controller {
    fn open(folder: &Path, name: &'static str) -> Result<Self, String> {
        Ok(Self { module: Module::load(folder, name)?, name, bus: Shared::open("Access_EC"), seen: Seen::default(), at: None, last: Default::default(), dell: Default::default(), mac: Default::default() })
    }

    /// Ele é lento e tem mais o que fazer: a cada dois segundos basta. Uma leitura
    /// que falha fica com a anterior, por pouco tempo.
    fn read(&mut self) -> crate::firmware::Measures {
        // O BIOS de um Dell para a máquina para responder: menos vezes ainda.
        let every = if self.name == crate::embedded::DELL { 5 } else { 2 };
        if self.at.is_none_or(|at| at.elapsed().as_secs() >= every) {
            let (module, seen) = (&self.module, &mut self.seen);
            let read = if self.name == crate::embedded::DELL {
                let ask = |function: u32, index: u32| module.call::<6>("ioctl_query_smm", &[function as u64, 0, 0, index as u64, 0, 0]).map(|[answer, ..]| answer as u32);
                Some(self.dell.read(ask))
            } else if self.name == crate::embedded::MAC {
                let ask = |command: u64, key: [u8; 4], length: u64| module.call::<32>("ioctl_smc_read", &[command, u32::from_le_bytes(key) as u64, length]).map(|cells| cells.map(|cell| cell as u8));
                Some(self.mac.read(ask))
            } else if self.name == crate::embedded::ASUS {
                // A pessoa pode ter retirado a autorização.
                let board = &crate::firmware::machine().board;
                self.bus.as_ref().filter(|_| crate::firmware::risky()).and_then(|bus| bus.with(|| crate::embedded::asus::read(&mut Embedded(module), board, seen))).flatten()
            } else if self.name == crate::embedded::THINKPAD {
                self.bus.as_ref().and_then(|bus| bus.with(|| crate::embedded::thinkpad(&mut Embedded(module), seen))).flatten()
            } else {
                let memory = |(offset, bytes): (u64, u64)| [offset, bytes];
                let fans = module.call::<1>("ioctl_ec_readmem", &memory(crate::embedded::FANS));
                let [first, second] = module.call::<2>("ioctl_ec_readmem", &memory(crate::embedded::TEMPERATURES)).unwrap_or([u64::MAX; 2]);
                let one = |place| module.call::<1>("ioctl_ec_readmem", &memory(place)).map(|[cell]| cell);
                fans.map(|[fans]| {
                    let mut out = crate::embedded::framework(fans, [first, second, one(crate::embedded::MORE).unwrap_or(u64::MAX)]);
                    crate::embedded::framework_more(&mut out, module.call::<2>("ioctl_ec_readmem", &memory(crate::embedded::BATTERY)), one(crate::embedded::LIGHT), seen);
                    out
                })
            };
            if let Some(read) = read {
                (self.last, self.at) = (read, Some(Instant::now()));
            } else if self.at.is_none_or(|at| at.elapsed().as_secs() >= 30) {
                self.last = Default::default();
            }
        }
        self.last.clone()
    }
}

// --- Tudo junto --------------------------------------------------------------------------------------

/// Quem lê, na thread dos sensores.
#[derive(Default)]
pub struct Reader {
    cpu: Option<Cpu>,
    chipset: Option<Module>,
    /// O controlador de memória, nos Intel, e o que ele tinha contado da última vez.
    memory: Option<Module>,
    moved: Option<([u64; 2], Instant)>,
    bus: Option<Bus>,
    timed: Option<Instant>,
    boards: Vec<Board>,
    controller: Option<Controller>,
    /// O que a placa-mãe disse da última vez, para quando o chip estiver
    /// ocupado com outro programa.
    last: Vec<(&'static str, Measures)>,
    isa: Option<Shared>,
    /// O módulo das placas da NVIDIA: carregado quando há uma, e tentado de novo com os outros.
    cards: Option<Module>,
    cards_tried: bool,
    ready: bool,
    tried: Option<Instant>,
}

/// O lugar de uma placa no PCI, o ponto mais quente do chip e cada pastilha de memória (número e graus).
type CardHeat = ([u32; 3], Option<f32>, Vec<(usize, f32)>);

/// As placas da NVIDIA acordadas agora, e o que se leu delas da última vez.
static CARDS: Mutex<Vec<[u32; 3]>> = Mutex::new(Vec::new());
static CARD_HEAT: Mutex<Vec<(CardHeat, Instant)>> = Mutex::new(Vec::new());

/// Quais placas podem ser lidas direto, por quem sabe se estão acordadas.
pub fn watch_cards(places: Vec<[u32; 3]>) {
    *lock(&CARDS) = places;
}

/// O que se leu direto de uma placa, enquanto valer.
pub fn card_heat(place: [u32; 3]) -> Option<(Option<f32>, Vec<(usize, f32)>)> {
    lock(&CARD_HEAT).iter().find(|((known, ..), at)| *known == place && at.elapsed().as_secs() < 30).map(|((_, hottest, chips), _)| (*hottest, chips.clone()))
}

/// O primeiro canal térmico é o ponto mais quente: vale com o bit 30, em 1/256 de grau.
fn hottest_point(channels: [u64; 6]) -> Option<f32> {
    let raw = channels[0] as u32;
    Some((raw & 0xFFFF) as f32 / 256.0).filter(|celsius| raw != u32::MAX && raw & 1 << 30 != 0 && (1.0..150.0).contains(celsius))
}

/// Depois da disposição e da contagem, os graus de cada pastilha; as que não existem vêm no menor número que há.
fn chip_heat(cells: &[u64; 50]) -> Vec<(usize, f32)> {
    cells[2..].iter().enumerate().map(|(index, cell)| (index, *cell as i32 as f32)).filter(|(_, celsius)| (1.0..150.0).contains(celsius)).collect()
}

/// O que foi lido direto, desta vez.
#[derive(Default)]
pub struct Direct {
    pub processor: Option<Processor>,
    /// Cada chip da placa-mãe, com o nome.
    pub boards: Vec<(&'static str, Measures)>,
    /// O controlador do notebook, nos que só se lê daqui.
    pub controller: crate::firmware::Measures,
    /// (número do pente, graus).
    pub modules: Vec<(usize, f32)>,
    /// O que o controlador leu e gravou na memória, em bytes por segundo.
    pub memory: Option<[f32; 2]>,
}

/// Onde o controlador de memória de um Intel conta as linhas de 64 bytes que leu e gravou: os
/// lugares e se o contador é de 64 bits. Só das gerações em que o lugar é conhecido.
fn memory_counters(model: u32) -> Option<(&'static [[u64; 2]], bool)> {
    Some(match model {
        // Da segunda à décima geração, menos os de servidor.
        0x2A | 0x3A | 0x3C | 0x3D | 0x45 | 0x46 | 0x47 | 0x4E | 0x5E | 0x8E | 0x9E | 0xA5 | 0xA6 => (&[[0x5050, 0x5054]], false),
        // Dois controladores, cada um na sua página.
        0x8C => (&[[0x5058, 0x50A0], [0x1_5058, 0x1_50A0]], true),
        0x8D | 0x97 | 0x9A | 0xAA | 0xAC | 0xB7 | 0xBA | 0xBE | 0xBF => (&[[0xD858, 0xD8A0], [0x1_D858, 0x1_D8A0]], true),
        _ => return None,
    })
}

/// Bytes por segundo entre duas contagens de linhas.
fn memory_rate(before: [u64; 2], now: [u64; 2], whole: bool, seconds: f64) -> Option<[f32; 2]> {
    let rate = |i: usize| {
        let lines = if whole { now[i].wrapping_sub(before[i]) } else { (now[i] as u32).wrapping_sub(before[i] as u32) as u64 };
        lines as f64 * 64.0 / seconds
    };
    let rates = [rate(0), rate(1)];
    // Acima disto nenhuma memória destas gerações chega: o contador não é o que se pensa.
    (seconds > 0.0 && rates.iter().all(|rate| *rate < 200e9)).then(|| rates.map(|rate| rate as f32))
}

impl Reader {
    pub fn read(&mut self, processor: &str) -> Direct {
        let again = AGAIN.swap(false, Ordering::Relaxed);
        if !enabled() {
            *self = Self::default();
            *lock(&FACTS) = Facts::default();
            *lock(&STATE) = State::Off;
            return Direct::default();
        }
        // O driver ou os módulos podem chegar depois, sem reabrir o programa;
        // um chip que calou é procurado de novo.
        let stale = self.tried.is_none_or(|at| at.elapsed().as_secs() >= 60);
        // Desinstalado com o programa aberto: volta ao começo.
        let gone = stale && self.ready && Module::connect().is_err();
        if again || gone || (stale && !self.ready) {
            *self = Self { tried: Some(Instant::now()), ..Default::default() };
            *lock(&FACTS) = Facts::default();
            *lock(&STATE) = self.open(processor);
        } else if stale {
            self.tried = Some(Instant::now());
            self.cards_tried = false;
            self.find_boards(false);
        }
        if !self.ready {
            return Direct::default();
        }
        let mut out = Direct { processor: self.cpu.as_mut().map(Cpu::read), boards: Vec::new(), controller: self.controller.as_mut().map(Controller::read).unwrap_or_default(), modules: self.bus.as_ref().map(Bus::temperatures).unwrap_or_default(), memory: None };
        out.memory = self.memory_traffic();
        self.note();
        self.read_cards();
        if let (Some(processor), Some(module)) = (&mut out.processor, &self.chipset) {
            processor.chipset = module.call::<2>("ioctl_read_raw", &[]).and_then(chipset_celsius);
        }
        if let Some(isa) = &self.isa {
            let boards = &mut self.boards;
            let read = isa.with(|| {
                let mut read = Vec::new();
                for board in boards.iter_mut() {
                    let Some(chip) = &board.chip else { continue };
                    match chip.measure(&mut Lpc(&board.module)) {
                        Some(measures) => read.push((chip.name, measures)),
                        None => board.chip = None,
                    }
                }
                read
            });
            if let Some(read) = read {
                self.last = read;
            }
            out.boards.clone_from(&self.last);
        }
        out
    }

    /// O calor das placas da NVIDIA acordadas. O módulo só lê, e só nos chips que conhece: nos outros recusa.
    fn read_cards(&mut self) {
        let places = lock(&CARDS).clone();
        if places.is_empty() {
            return;
        }
        if self.cards.is_none() && !std::mem::replace(&mut self.cards_tried, true) {
            self.cards = lock(&FOLDER).clone().and_then(|folder| Module::load(&folder, NVIDIA_CARD).ok());
        }
        let Some(module) = &self.cards else { return };
        let read: Vec<(CardHeat, Instant)> = places
            .into_iter()
            .filter_map(|place| {
                let at = place.map(u64::from);
                let hottest = module.call::<6>("ioctl_read_thermal_registers", &at).and_then(hottest_point);
                let chips = module.call::<50>("ioctl_read_memory_temperatures", &at).map(|cells| chip_heat(&cells)).unwrap_or_default();
                (hottest.is_some() || !chips.is_empty()).then(|| ((place, hottest, chips), Instant::now()))
            })
            .collect();
        *lock(&CARD_HEAT) = read;
    }

    /// O que passou pela memória desde a leitura anterior.
    fn memory_traffic(&mut self) -> Option<[f32; 2]> {
        let (module, cpu) = (self.memory.as_ref()?, self.cpu.as_ref().filter(|cpu| cpu.maker == Maker::Intel)?);
        let (places, whole) = memory_counters(cpu.model)?;
        let count = || {
            let mut sum = [0u64; 2];
            for place in places {
                for (sum, at) in sum.iter_mut().zip(place) {
                    let [value] = module.call::<1>(if whole { "ioctl_read_qword" } else { "ioctl_read_dword" }, &[*at])?;
                    // Um controlador que não existe responde tudo ligado.
                    *sum = sum.wrapping_add(if value == u64::MAX { 0 } else { value });
                }
            }
            Some((sum, Instant::now()))
        };
        // Os de 32 bits dão a volta em poucos segundos de uso pesado: sem ninguém olhando a leitura
        // vem mais espaçada do que isso, e mede-se um pedaço curto.
        if !whole && self.moved.is_none_or(|(_, at)| at.elapsed().as_secs_f64() > 4.0) {
            self.moved = count();
            std::thread::sleep(Duration::from_millis(50));
        }
        let now = count()?;
        let before = self.moved.replace(now)?;
        memory_rate(before.0, now.0, whole, now.1.duration_since(before.1).as_secs_f64())
    }

    /// Os tempos da memória e o que o processador declara: mudam pouco.
    fn note(&mut self) {
        if self.timed.is_some_and(|at| at.elapsed().as_secs() < 10) {
            return;
        }
        self.timed = Some(Instant::now());
        let Some(cpu) = &self.cpu else { return };
        let limits = cpu.limits();
        let timings = match (cpu.maker, &self.memory) {
            (Maker::Intel, Some(memory)) => dram::intel(cpu.model, |at| memory.call::<1>("ioctl_read_dword", &[at as u64]).map(|[value]| value as u32)),
            (Maker::Amd(family, model), _) => {
                let read = || dram::amd(family, model, |address| cpu.module.call::<1>("ioctl_read_smn", &[address as u64]).map(|[value]| value as u32));
                match cpu.bus.as_ref().and_then(|bus| bus.with(read)) {
                    Some(timings) => timings,
                    // O barramento estava ocupado: vale o de antes.
                    None => return,
                }
            }
            _ => Vec::new(),
        };
        let chips = self.boards.iter().filter_map(|board| board.chip.as_ref()).map(|chip| chip.name).collect();
        let mut facts = lock(&FACTS);
        (facts.timings, facts.limits, facts.chips) = (timings, limits, chips);
    }

    fn open(&mut self, processor: &str) -> State {
        let version = match Module::connect() {
            Ok(module) => module.version().unwrap_or_default(),
            Err(error) => return refusal(&error),
        };
        let Some(folder) = lock(&FOLDER).clone().filter(|dir| has_modules(dir)) else { return State::NoModules };
        complete(&folder);
        let mut used = Vec::new();
        let mut errors = Vec::new();
        match Cpu::open(&folder, processor) {
            Ok(cpu) => self.cpu = cpu,
            Err(error) => errors.push(error),
        }
        if let Some(cpu) = &self.cpu {
            used.push(cpu.maker.module());
            // O módulo do chipset só carrega onde conhece o modelo.
            if cpu.maker == Maker::Intel {
                self.chipset = Module::load(&folder, INTEL_CHIPSET).ok();
                used.extend(self.chipset.is_some().then_some(INTEL_CHIPSET));
                self.memory = Module::load(&folder, INTEL_MEMORY).ok();
                used.extend(self.memory.is_some().then_some(INTEL_MEMORY));
            }
            if modules_wanted() {
                let intel = cpu.maker == Maker::Intel;
                match Bus::open(&folder, intel) {
                    Ok(mut bus) => {
                        used.push(if intel { INTEL_BUS } else { AMD_BUS });
                        let modules = bus.modules().unwrap_or_default();
                        let mut facts = lock(&FACTS);
                        facts.modules_state = if modules.is_empty() { "nenhum pente respondeu no barramento da placa-mãe" } else { "" };
                        facts.modules = modules;
                        self.bus = Some(bus);
                    }
                    Err(error) => {
                        lock(&FACTS).modules_state = "o driver não conhece o barramento desta placa-mãe";
                        errors.push(error);
                    }
                }
            }
        }
        self.isa = Shared::open("Access_ISABUS.HTP.Method");
        // O segundo chip primeiro: em algumas placas ele precisa já estar no
        // modo de configuração quando se fala com o outro.
        for slot in [1, 0] {
            match Module::load(&folder, BOARD_CHIP) {
                Ok(module) => self.boards.push(Board { module, slot, chip: None }),
                Err(error) => {
                    errors.push(error);
                    break;
                }
            }
        }
        if !self.boards.is_empty() {
            used.push(BOARD_CHIP);
        }
        if let Some(name) = crate::embedded::module().filter(|name| match *name {
            crate::embedded::DELL => dell_wanted(),
            crate::embedded::ASUS => crate::firmware::risky(),
            _ => true,
        }) {
            match Controller::open(&folder, name) {
                Ok(controller) => {
                    self.controller = Some(controller);
                    used.push(name);
                }
                Err(error) => errors.push(error),
            }
        }
        if used.is_empty() {
            return State::Refused(errors.into_iter().next().unwrap_or_else(|| "nenhum módulo serve para esta máquina".to_string()));
        }
        self.ready = true;
        self.find_boards(true);
        let mut text = format!("driver PawnIO {version}, módulos {}", used.join(", "));
        for error in errors {
            text.push_str("; ");
            text.push_str(&error);
        }
        State::Ready(text)
    }

    /// Procura os chips da placa-mãe: todos, ou só os que já responderam e
    /// calaram.
    fn find_boards(&mut self, first: bool) {
        let Some(isa) = &self.isa else { return };
        let boards = &mut self.boards;
        let searched = isa.with(|| boards.iter_mut().filter(|board| board.chip.is_none()).for_each(Board::find));
        // Na primeira busca, uma posição vazia sai de cena: não há por que
        // cutucá-la a cada minuto.
        if first && searched.is_some() {
            boards.retain(|board| board.chip.is_some());
        }
    }
}

/// O registrador de temperatura do chipset. A segunda forma não tem o formato
/// documentado, e fica de fora.
fn chipset_celsius([raw, route]: [u64; 2]) -> Option<f32> {
    (route == 1).then(|| (raw & 0x1FF) as f32 / 2.0 - 50.0).filter(|celsius| (1.0..130.0).contains(celsius))
}

fn refusal(error: &Error) -> State {
    let code = error.code();
    if code == ERROR_FILE_NOT_FOUND.to_hresult() || code == ERROR_PATH_NOT_FOUND.to_hresult() {
        if crate::compat::windows_64() { State::NoDriver } else { State::No32 }
    } else if code == ERROR_ACCESS_DENIED.to_hresult() && !crate::elevate::is_elevated() {
        State::Refused("só com o programa como administrador".to_string())
    } else {
        State::Refused(format!("o Windows não abriu o driver PawnIO: {} (0x{:08X})", error.message().trim_end_matches('.'), code.0))
    }
}

// --- Instalar ------------------------------------------------------------------------------------------

/// Baixa o instalador oficial do driver, confere e roda em silêncio.
fn install_driver() -> Result<(), String> {
    let elevated = crate::elevate::is_elevated();
    // Um programa que vai rodar como administrador fica onde só administrador
    // escreve: numa pasta do usuário, outro programa poderia pôr uma DLL ao lado.
    let folder = if elevated { program_files()?.join("Explore your System") } else { lock(&FOLDER).clone().ok_or(NO_FOLDER)? };
    let created = !folder.exists();
    std::fs::create_dir_all(&folder).map_err(|error| format!("{}\n\n{error}", folder.display()))?;
    let file = folder.join("PawnIO_setup.exe");
    let result = fetch(DRIVER_URL, DRIVER_SHA256, &file).and_then(|_locked| if elevated { run_setup(&file) } else { run_setup_elevated(&file) });
    let _ = std::fs::remove_file(&file);
    if created {
        // Só sai se estiver vazia.
        let _ = std::fs::remove_dir(&folder);
    }
    match result? {
        0 => Ok(()),
        183 => Err("O Windows diz que o PawnIO já está instalado, mas o driver não responde. Reinicie o computador; se continuar, remova-o em Aplicativos instalados e tente de novo.".to_string()),
        // Reinício pedido: o driver entra na próxima partida.
        3010 | 1641 => Err("O driver foi instalado, mas o Windows pede para reiniciar o computador antes de usá-lo.".to_string()),
        code => {
            let why = Error::from_hresult(WIN32_ERROR(code).to_hresult()).message();
            let why = if why.is_empty() { String::new() } else { format!(": {}", why.trim_end_matches('.')) };
            Err(format!("O instalador do PawnIO falhou{why} (erro {}).", if code > 0xFFFF { format!("0x{code:08X}") } else { code.to_string() }))
        }
    }
}

const NO_FOLDER: &str = "O programa não tem pasta de configurações onde guardar os arquivos.";
const SETUP_ARGUMENTS: [&str; 2] = ["-install", "-silent"];
const SETUP_LIMIT: u32 = 120;

fn program_files() -> Result<PathBuf, String> {
    unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KNOWN_FOLDER_FLAG(0), None).map_err(|error| error.message())?;
        let path = text.to_string();
        crate::compat::CoTaskMemFree(text.as_ptr() as *const c_void);
        path.map(PathBuf::from).map_err(|error| error.to_string())
    }
}

/// Já como administrador. Devolve o código de saída do instalador.
fn run_setup(file: &Path) -> Result<u32, String> {
    let mut child = std::process::Command::new(file).args(SETUP_ARGUMENTS).spawn().map_err(|error| error.to_string())?;
    for _ in 0..SETUP_LIMIT * 5 {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            return Ok(status.code().unwrap_or(-1) as u32);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(TOO_LONG.to_string())
}

const TOO_LONG: &str = "O instalador do PawnIO não terminou em dois minutos.";

/// Sem privilégios: o Windows pede a confirmação.
fn run_setup_elevated(file: &Path) -> Result<u32, String> {
    let (path, arguments) = (wide(&file.display().to_string()), wide(&SETUP_ARGUMENTS.join(" ")));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(path.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).map_err(|error| error.message())?;
        let done = WaitForSingleObject(info.hProcess, SETUP_LIMIT * 1000) == WAIT_OBJECT_0;
        let mut code = 0;
        let read = GetExitCodeProcess(info.hProcess, &mut code).is_ok();
        let _ = CloseHandle(info.hProcess);
        if done && read { Ok(code) } else { Err(TOO_LONG.to_string()) }
    }
}

/// Baixa um arquivo e confere a soma. Enquanto o arquivo devolvido estiver
/// aberto ninguém o troca: o que se usa é o que foi conferido.
fn fetch(url: &str, sum: &str, target: &Path) -> Result<std::fs::File, String> {
    system_tool("curl.exe", &["--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--max-time", "120", "--max-filesize", "8000000", "--output"], &[target.as_os_str(), url.as_ref()])?;
    verified(target, sum)
}

fn verified(path: &Path, sum: &str) -> Result<std::fs::File, String> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if sha256(&bytes).as_deref() != Some(sum) {
        return Err("O arquivo baixado não é o esperado (a soma SHA-256 não confere). Nada foi instalado.".to_string());
    }
    Ok(file)
}

fn has_modules(folder: &Path) -> bool {
    let has = |name: &str| folder.join(name).is_file();
    // Quem baixou antes de o módulo desta máquina entrar na lista baixa de novo.
    let own = crate::embedded::module().is_none_or(|name| USED.contains(&name) || has(&format!("{name}.bin")) || has(&missing_mark(name)));
    own && [INTEL_CPU, AMD_CPU, BOARD_CHIP].iter().any(|name| has(&format!("{name}.bin")))
}

/// Quem baixou os módulos numa versão anterior não tem os que entraram depois: traz
/// os que faltam do mesmo arquivo, já aceito e conferido, uma vez por partida. Os
/// sensores não esperam por isso.
fn complete(folder: &Path) {
    static ASKED: AtomicBool = AtomicBool::new(false);
    let whole = USED.iter().all(|name| folder.join(format!("{name}.bin")).is_file() || folder.join(missing_mark(name)).is_file());
    if whole || ASKED.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        if download().is_ok() {
            AGAIN.store(true, Ordering::Relaxed);
        }
    });
}

/// Os módulos que servem a qualquer máquina.
const USED: [&str; 13] = [NVIDIA_CARD, INTEL_CPU, AMD_CPU, INTEL_CHIPSET, BOARD_CHIP, INTEL_MEMORY, INTEL_BUS, AMD_BUS, OLD_AMD_CPU, OLDER_AMD_CPU, ZHAOXIN_CPU, crate::embedded::DELL, crate::embedded::MAC];

/// Marca que o arquivo baixado não trazia um módulo, para não o pedir de novo.
fn missing_mark(name: &str) -> String {
    format!("{name}.ausente")
}

/// Baixa os módulos oficiais, confere a soma e guarda os que são usados.
/// Demora: roda fora da thread da janela.
fn download() -> Result<(), String> {
    let folder = lock(&FOLDER).clone().ok_or(NO_FOLDER)?;
    std::fs::create_dir_all(&folder).map_err(|error| format!("{}\n\n{error}", folder.display()))?;
    let archive = folder.join("modulos.zip");
    let result = fetch(MODULES_URL, MODULES_SHA256, &archive).and_then(|_locked| unpack(&folder, &archive));
    let _ = std::fs::remove_file(&archive);
    result
}

fn unpack(folder: &Path, archive: &Path) -> Result<(), String> {
    let names = USED.map(|name| format!("{name}.bin"));
    let mut rest = vec!["-C".as_ref(), folder.as_os_str()];
    rest.extend(names.iter().map(|name| std::ffi::OsStr::new(name.as_str())));
    // A licença dos módulos vai junto com eles.
    rest.push("COPYING".as_ref());
    let mut arguments = vec![archive.as_os_str()];
    arguments.extend(rest);
    system_tool("tar.exe", &["-xf"], &arguments)?;
    // O desta máquina vai à parte: sem ele o resto ainda serve.
    if let Some(name) = crate::embedded::module().filter(|name| !USED.contains(name)) {
        let file = format!("{name}.bin");
        if system_tool("tar.exe", &["-xf"], &[archive.as_os_str(), "-C".as_ref(), folder.as_os_str(), file.as_ref()]).is_err() {
            let _ = std::fs::write(folder.join(missing_mark(name)), "");
        }
    }
    Ok(())
}

/// Roda um programa da pasta do sistema, sem janela.
fn system_tool(name: &str, options: &[&str], rest: &[&std::ffi::OsStr]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut buffer = [0u16; 260];
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    let program = PathBuf::from(String::from_utf16_lossy(buffer.get(..length).unwrap_or_default())).join(name);
    let output = std::process::Command::new(&program)
        .args(options)
        .args(rest)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| format!("{}: {error}", program.display()))?;
    if output.status.success() { Ok(()) } else { Err(format!("{name}: {}", String::from_utf8_lossy(&output.stderr).trim())) }
}

fn sha256(bytes: &[u8]) -> Option<String> {
    let mut out = [0u8; 32];
    let (mut algorithm, mut hash) = (BCRYPT_ALG_HANDLE::default(), BCRYPT_HASH_HANDLE::default());
    let done = unsafe {
        BCryptOpenAlgorithmProvider(&mut algorithm, BCRYPT_SHA256_ALGORITHM, PCWSTR::null(), BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0)).ok().ok()?;
        let done = BCryptCreateHash(algorithm, &mut hash, None, None, 0).is_ok()
            && BCryptHashData(hash, bytes, 0).is_ok()
            && BCryptFinishHash(hash, &mut out, 0).is_ok();
        if !hash.is_invalid() {
            let _ = BCryptDestroyHash(hash);
        }
        let _ = BCryptCloseAlgorithmProvider(algorithm, 0);
        done
    };
    done.then(|| out.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calor_das_placas_da_nvidia() {
        let valid = 1u64 << 30;
        assert_eq!(hottest_point([valid | 0x4980, 0, 0, 0, 0, 0]), Some(73.5));
        // Sem o bit que diz que vale, tudo ligado (a placa sumiu) ou fora do possível.
        assert_eq!([hottest_point([0x4980, 0, 0, 0, 0, 0]), hottest_point([0xFFFF_FFFF, 0, 0, 0, 0, 0]), hottest_point([valid, 0, 0, 0, 0, 0])], [None; 3]);
        let mut cells = [i32::MIN as i64 as u64; 50];
        (cells[0], cells[1], cells[2], cells[5]) = (7, 48, 78, 84);
        assert_eq!(chip_heat(&cells), [(0, 78.0), (3, 84.0)]);
    }

    #[test]
    fn pedido_ao_driver() {
        // Os códigos que o driver publica: tipo 41394, método com cópia.
        assert_eq!((LOAD, EXECUTE, VERSION), (0xA1B2_2084, 0xA1B2_2104, 0xA1B2_2184));
        let cells = request("ioctl_read_msr", &[0x19C]);
        assert_eq!(cells.len(), 5);
        let bytes: Vec<u8> = cells.iter().flat_map(|cell| cell.to_le_bytes()).collect();
        assert_eq!(&bytes[..15], b"ioctl_read_msr\0");
        assert!(bytes[15..32].iter().all(|byte| *byte == 0));
        assert_eq!(cells[4], 0x19C);
        // Um nome comprido demais ainda termina em zero.
        assert_eq!(request(&"x".repeat(60), &[])[3] >> 56, 0);
        assert_eq!(super::cells(&[1, 0, 0, 0, 0, 0, 0, 0, 2]), [1, 2]);
    }

    #[test]
    fn limites_e_contencoes_intel() {
        // 56 s e 2,44 ms, com a unidade de 1/1024 s.
        let (unit, half) = (1.0 / 1024.0, |y: u32, z: u32| 1 << 15 | y << 17 | z << 22);
        assert_eq!([intel_window(half(15, 3), unit), intel_window(half(1, 1), unit)], [56.0, 0.00244140625]);
        let status = 1 << 1 | 1 << 10 | 1 << 11 | 1 << 13;
        assert_eq!((intel_contained(status, 0), intel_contained(status, 1)), (vec!["limite de consumo"], vec!["temperatura no limite", "limite de consumo", "limite de corrente"]));
        assert_eq!((amd_note(0xA6_78_40_10), amd_note(0), amd_note(0xA6_FF_40_10)), (Some([166, 120, 64, 16]), None, None));
    }

    #[test]
    fn temperatura_intel() {
        let limit = intel_limit(0x0064_0000);
        assert_eq!(limit, Some(100.0));
        assert_eq!(intel_limit(0), None);
        assert_eq!(intel_celsius(0x8000_0000 | 38 << 16, 100.0), Some(62.0));
        // Sem o bit de validade não é uma leitura.
        assert_eq!(intel_celsius(38 << 16, 100.0), None);
        // 65 W longos e 142 W curtos, em oitavos de watt; o segundo desligado.
        let raw = (65 * 8) | 1 << 15 | ((142 * 8) as u64 | 1 << 15) << 32;
        assert_eq!(intel_power_limits(raw, 0.125), [Some(65.0), Some(142.0)]);
        assert_eq!(intel_power_limits(raw & !(1 << 47), 0.125)[1], None);
        assert_eq!(intel_held(1 << 1 | 1 << 10 | 1 << 12), ["temperatura", "limite de consumo longo"]);
        // O registro do que já aconteceu: os mesmos motivos, 16 bits acima.
        assert_eq!(intel_held((1 << 27 | 1) >> 16), ["limite de consumo curto"]);
        // Um notebook que se contém 10 °C antes; no Haswell o campo não existe.
        assert_eq!((intel_throttle(10 << 24 | 0x0064_0000, 0x8E), intel_sooner(10 << 24, 0x8E)), (Some(90.0), 10));
        assert_eq!(intel_throttle(10 << 24 | 0x0064_0000, 0x3C), Some(100.0));
        assert_eq!(intel_sooner(0x8A << 24, 0x3F), 10);
    }

    #[test]
    fn limites_e_motivos_intel() {
        // Oitavos de watt, passos de 976 µs: 28 s = 2^13 × 1,75 × 2 (Y = 14, Z = 3).
        let raw = (65u64 * 8 | 1 << 15 | 14 << 17 | 3 << 22) | (142 * 8 | 1 << 15) << 32 | 1 << 63;
        let caps = intel_caps(raw, 0.125, 0.5f64.powi(10));
        assert_eq!((caps.long, caps.locked), (Some((65.0, 28.0)), Some(true)));
        assert_eq!(caps.short.map(|(watts, _)| watts), Some(142.0));
        // Sem registrador próprio dos motivos, valem os que vêm com a temperatura.
        assert_eq!(join_held(None, Some(1 | 1 << 10)).unwrap(), ["temperatura", "limite de consumo"]);
        assert_eq!(join_held(None, Some(1 << 3) .map(|raw: u64| raw >> 1)).unwrap(), ["sinal externo de calor"]);
        assert_eq!(join_held(Some(1 << 8 | 1 << 12), Some(1 | 1 << 4)).unwrap(), ["limite elétrico", "temperatura crítica"]);
        assert_eq!(join_held(None, None), None);
        assert_eq!(intel_held(1 << 9 & reasons_mask(0x5C)).len(), 0);
        assert_eq!(intel_peak(253 * 8, 0xB7, 0.125), (Some(253.0), None));
        assert_eq!(intel_peak(112 * 8, 0x3A, 0.125), (None, Some(112.0)));
        assert_eq!(intel_peak(112 * 8, 0x5E, 0.125), (None, None));
        assert_eq!((ring_range(8 << 8 | 47), ring_range(47)), (Some((800, 4700)), None));
    }

    #[test]
    fn trafego_da_memoria() {
        // O contador de 32 bits deu a volta: 2^20 linhas de 64 bytes em meio segundo.
        assert_eq!(memory_rate([u64::from(u32::MAX), 0], [(1 << 20) - 1, 1 << 19], false, 0.5), Some([134_217_728.0, 67_108_864.0]));
        assert_eq!(memory_rate([0, 0], [1 << 40, 0], true, 1.0), None);
        assert_eq!(memory_rate([0, 0], [1, 1], true, 0.0), None);
        assert!(memory_counters(0x55).is_none() && memory_counters(0x9E).is_some_and(|(places, whole)| places.len() == 1 && !whole));
    }

    #[test]
    fn unidades_de_energia_intel() {
        // Um Core: 1/8 de watt e 61 µJ. Um Bay Trail: 32 mW e 32 µJ.
        assert_eq!(intel_units(0x000A_0E03, 0x9E), (0.5f64.powi(14), 0.125));
        let (joules, watts) = intel_units(0x505, 0x37);
        assert!((joules - 32e-6).abs() < 1e-12 && (watts - 0.032).abs() < 1e-12);
        assert_eq!(intel_units(0, 0x37).0, 0.0);
        assert!(fixed_memory_unit(0x56) && !fixed_memory_unit(0x8F));
        assert_eq!((platform_unit(0x8F, 1e-6), platform_unit(0x55, 1e-6), platform_unit(0x9E, 1e-6), platform_unit(0x9E, 0.0)), (Some(1.0), None, Some(1e-6), None));
    }

    #[test]
    fn temperatura_dos_amd_antigos() {
        assert_eq!(old_amd_celsius(0x1A0 << 21), 52.0);
        assert_eq!(old_amd_celsius(0x328 << 21 | 3 << 16), 52.0);
        // Um Athlon 64 de 90 nm, um de 65 nm de mesa e o mesmo num portátil.
        assert_eq!(older_amd_celsius(94 << 16 | 2 << 14, 0x4F, 0), 45.5);
        assert_eq!(older_amd_celsius(73 << 16, 0x6B, 4), 45.0);
        assert_eq!(older_amd_celsius(94 << 16, 0x6B, 0x0B), 45.0);
        assert_eq!((amd_plane(0x30 << 16), amd_plane(0xFF << 16)), (Some(1.25), None));
    }

    #[test]
    fn temperatura_amd() {
        let raw = (55 * 8) << 21;
        assert_eq!(amd_celsius(raw, "AMD Ryzen 7 5800X"), 55.0);
        assert_eq!(amd_celsius(raw, "AMD Ryzen 7 2700X Eight-Core Processor"), 45.0);
        assert_eq!(amd_celsius((104 * 8) << 21 | 1 << 19, ""), 55.0);
        assert_eq!(amd_celsius((104 * 8) << 21 | 3 << 16, ""), 55.0);
        assert_eq!(amd_block(1 << 11 | (100 * 8)), Some(51.0));
        assert_eq!(amd_block(100 * 8), None);
        assert_eq!(amd_blocks(0x19, 0x61), Some((0x308, 8)));
        assert_eq!(amd_blocks(0x19, 0x90), None);
    }

    #[test]
    fn turbo_por_nucleos() {
        assert_eq!(intel_turbo(0x2A2A_2A2A_2C2D_2E2E), [4600, 4600, 4500, 4400, 4200, 4200, 4200, 4200]);
        assert_eq!(intel_turbo(0x2325_2729), [4100, 3900, 3700, 3500]);
        // Zen 2: 3,8 GHz e um estado vazio; Zen 5, em passos de 5 MHz.
        assert_eq!([amd_state(0x17, 1 << 63 | 0x0898), amd_state(0x17, 0x0898), amd_state(0x17, 1 << 63), amd_state(0x1A, 1 << 63 | 860)], [Some(3800), None, None, Some(4300)]);
        // Não é uma lista de turbos.
        assert!(intel_turbo(0x0000_2A20).is_empty() && intel_turbo(0).is_empty());
    }

    #[test]
    fn familia_e_modelo() {
        assert_eq!(family_model(0x000B_0671), (6, 0xB7));
        assert_eq!(family_model(0x00A2_0F12), (0x19, 0x21));
    }

    #[test]
    fn energia() {
        let unit = 0.5f64.powi(16);
        assert_eq!(energy_rate(0, 65536 * 50, unit, 1.0), Some(50.0));
        // O contador deu a volta.
        assert_eq!(energy_rate(u32::MAX - 65535, 65536, unit, 2.0), Some(1.0));
        assert_eq!(energy_rate(0, 100, unit, 0.0), None);
        assert_eq!(energy_rate(0, 100, unit, 4000.0), None);
    }

    #[test]
    fn nucleos_do_windows() {
        let one = |class: u8, mask: usize, group: u16| {
            let mut entry = vec![0u8; CORE_SIZE];
            entry[4..8].copy_from_slice(&(CORE_SIZE as u32).to_le_bytes());
            entry[9] = class;
            entry[32..CORE_GROUP].copy_from_slice(&mask.to_le_bytes());
            entry[CORE_GROUP..CORE_GROUP + 2].copy_from_slice(&group.to_le_bytes());
            entry
        };
        let names = |bytes: &[u8]| parse_cores(bytes).into_iter().map(|core| core.name).collect::<Vec<_>>();
        assert_eq!(names(&[one(1, 3, 0), one(1, 12, 0), one(0, 16, 0)].concat()), ["Núcleo P1", "Núcleo P2", "Núcleo E1"]);
        assert_eq!(names(&[one(0, 3, 0), one(0, 12, 1)].concat()), ["Núcleo 1", "Núcleo 2"]);
        assert_eq!(parse_cores(&one(0, 12, 1))[0], Core { name: "Núcleo 1".into(), group: 1, mask: 12 });
        assert!(parse_cores(&[0; CORE_SIZE - 1]).is_empty());
        // Os desta máquina: a leitura passa por todos e volta ao normal.
        let real = cores();
        assert!(!real.is_empty());
        assert!(on_each(&real, |i| i).iter().enumerate().all(|(i, seen)| *seen == Some(i)));
    }

    #[test]
    fn chipset() {
        assert_eq!(chipset_celsius([200, 1]), Some(50.0));
        assert_eq!(chipset_celsius([200, 2]), None);
        assert_eq!(chipset_celsius([0, 1]), None);
    }

    #[test]
    fn arquivo_conferido_nao_se_troca() {
        let path = std::env::temp_dir().join("exploreyoursystem-teste-soma.bin");
        std::fs::write(&path, b"abc").unwrap();
        assert!(verified(&path, "00").is_err());
        let file = verified(&path, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad").unwrap();
        assert!(std::fs::write(&path, b"outro").is_err());
        assert!(std::fs::remove_file(&path).is_err());
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn soma_dos_modulos() {
        assert_eq!(sha256(b"abc").as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    }
}
