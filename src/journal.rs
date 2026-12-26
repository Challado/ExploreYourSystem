//! O que o Histórico conta além do que o programa viu: o que o próprio Windows anotou nos
//! últimos dias (partidas, suspensões, telas azuis, programas e serviços que falharam), os
//! serviços que mudam de estado e os dispositivos USB que chegam e saem.

mod log;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_PropertyW, CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW, CR_SUCCESS};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_Manufacturer, DEVPROP_TYPE_STRING};
use windows::Win32::Foundation::{DEVPROPKEY, HANDLE, HWND};
use windows::Win32::System::Services::{CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW, SC_ENUM_PROCESS_INFO, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_ACTIVE, SERVICE_WIN32};
use windows::Win32::UI::WindowsAndMessaging::{DEV_BROADCAST_DEVICEINTERFACE_W, REGISTER_NOTIFICATION_FLAGS, RegisterDeviceNotificationW};
use windows::core::{GUID, PCWSTR};

use crate::crashes;
use crate::eventlog::{Event, filter, query, query_told};
use crate::facts::{iso_time, joined, lasted};
use crate::metrics::Metrics;
use crate::ui::wide;

pub use log::subject;

/// O Windows guarda meses; aqui interessa o que é recente.
const DAYS: u64 = 30;
const EACH: usize = 200;
const AGAIN: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub key: String,
    pub at: i64,
    pub kind: &'static str,
    pub text: String,
    pub detail: String,
    pub path: String,
}

pub const KEY: &str = "history.windows";
static ENABLED: AtomicBool = AtomicBool::new(true);
/// "Limpar o histórico": o que é mais antigo não volta à lista.
static SINCE: AtomicI64 = AtomicI64::new(0);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub const SERVICES_KEY: &str = "history.services";
static NOTE_SERVICES: AtomicBool = AtomicBool::new(true);

pub fn set_services(on: bool) {
    NOTE_SERVICES.store(on, Ordering::Relaxed);
}

pub fn services() -> bool {
    NOTE_SERVICES.load(Ordering::Relaxed)
}

pub fn clear() {
    SINCE.store(crate::metrics::filetime_now(), Ordering::Relaxed);
}

/// Desde quando vale mostrar (0 = tudo).
pub fn since() -> i64 {
    SINCE.load(Ordering::Relaxed)
}

struct State {
    found: Arc<Vec<Entry>>,
    at: Option<Instant>,
    loading: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// O que o Windows anotou, do mais novo ao mais antigo. Lido numa thread própria, só com a
/// página do Histórico aberta: aqui sai o que já chegou.
pub fn entries() -> Arc<Vec<Entry>> {
    if !enabled() {
        return Arc::default();
    }
    let mut guard = state();
    let state = guard.get_or_insert_with(|| State { found: Arc::default(), at: None, loading: false });
    if !state.loading && state.at.is_none_or(|at| at.elapsed() > AGAIN) {
        state.loading = std::thread::Builder::new()
            .name("journal".into())
            .spawn(|| {
                let found = Arc::new(read());
                *self::state() = Some(State { found, at: Some(Instant::now()), loading: false });
            })
            .is_ok();
    }
    let since = SINCE.load(Ordering::Relaxed);
    if since == 0 { state.found.clone() } else { Arc::new(state.found.iter().filter(|entry| entry.at > since).cloned().collect()) }
}

/// O aviso que o próprio programa anotou e o Windows também: vale o dele, que diz o motivo.
pub fn told(at: i64, text: &str, entries: &[Entry]) -> bool {
    const NEAR: i64 = 120 * 10_000_000;
    let kind = match text {
        SLEEPING => "Suspensão",
        WOKE => "Retomada",
        _ => return false,
    };
    entries.iter().any(|entry| entry.kind == kind && (entry.at - at).abs() < NEAR)
}

pub const SLEEPING: &str = "Computador entrando em suspensão";
pub const WOKE: &str = "Computador retomado da suspensão";

const GENERAL: &str = "Microsoft-Windows-Kernel-General";
const KERNEL_BOOT: &str = "Microsoft-Windows-Kernel-Boot";
const POWER: &str = "Microsoft-Windows-Kernel-Power";
const WAKE: &str = "Microsoft-Windows-Power-Troubleshooter";
/// Quem anota os pedidos de desligar é a DLL das janelas.
const REQUEST: &str = "User32";

fn read() -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    if let Some(stops) = crashes::stops(DAYS) {
        out.extend(stops.iter().map(|stop| Entry { key: format!("stop:{}", stop.time), at: stop.time, kind: "Tela azul", text: stop.title(), detail: stop.detail(), path: stop.dump.clone() }));
    }
    if let Some(list) = crashes::crashes(DAYS) {
        out.extend(list.into_iter().map(|crash| Entry {
            key: format!("crash:{}:{}", crash.time, crash.program),
            at: crash.time,
            kind: if crash.hung { "Programa que travou" } else { "Programa que falhou" },
            text: crash.program,
            detail: crash.detail,
            path: crash.path,
        }));
    }
    let services: Vec<u32> = crashes::FAILED.into_iter().chain([7045]).collect();
    let services = query("System", &filter(&[(crashes::MANAGER, &services)], DAYS), EACH).unwrap_or_default();
    out.extend(services.iter().filter_map(service));
    let plain: [(&str, &[u32]); 4] = [(GENERAL, &[12, 13]), (KERNEL_BOOT, &[27]), (POWER, &[41]), (REQUEST, &[1074])];
    let power = query("System", &filter(&plain, DAYS), EACH * 2).unwrap_or_default();
    out.extend(power.iter().filter_map(|event| turn(event, &power)));
    let sleep: [(&str, &[u32]); 2] = [(POWER, &[42, 506, 507]), (WAKE, &[1])];
    out.extend(query_told("System", &filter(&sleep, DAYS), EACH).unwrap_or_default().iter().filter_map(rest));
    out.extend(log::read());
    out.sort_by_key(|entry| std::cmp::Reverse(entry.at));
    out
}

fn key(event: &Event) -> String {
    format!("log:{}", event.record)
}

fn service(event: &Event) -> Option<Entry> {
    let (name, what, detail) = crashes::service_event(event)?;
    let new = event.id == 7045;
    Some(Entry { key: key(event), at: event.time, kind: if new { "Serviço instalado" } else { "Serviço que falhou" }, text: name, detail: if new { detail } else { joined([what.to_string(), detail]) }, path: String::new() })
}

/// Ligar e desligar. `all`: o tipo da partida vem noutro evento, da mesma hora.
fn turn(event: &Event, all: &[Event]) -> Option<Entry> {
    const NEAR: i64 = 120 * 10_000_000;
    let entry = |kind, text: &str, detail: String| Some(Entry { key: key(event), at: event.time, kind, text: text.to_string(), detail, path: String::new() });
    match (event.provider.as_str(), event.id) {
        (GENERAL, 12) => {
            let how = all.iter().find(|other| other.provider == KERNEL_BOOT && other.id == 27 && (other.time - event.time).abs() < NEAR);
            let how = how.and_then(|other| other.number("BootType").or_else(|| crate::eventlog::number(other.at(0)))).map_or("", crate::boot::kind);
            entry("Partida", "O Windows foi iniciado", how.to_string())
        }
        (GENERAL, 13) => entry("Desligamento", "O Windows foi desligado", String::new()),
        // Com código, a tela azul já tem a linha dela.
        (POWER, 41) if event.number("BugcheckCode").unwrap_or(0) == 0 => {
            let on = |name: &str| event.number(name).is_some_and(|value| value != 0) || event.get(name) == "true";
            let why = match () {
                () if on("PowerButtonTimestamp") => "alguém segurou o botão de ligar, quase sempre porque travou",
                () if on("SleepInProgress") => "não terminou de suspender, ou não acordou",
                () => "faltou energia ou o computador travou",
            };
            entry("Desligamento inesperado", "O computador parou sem desligar o Windows", why.to_string())
        }
        (REQUEST, 1074) => {
            // Pelo lugar: programa, computador, motivo, código, tipo, comentário, usuário.
            let program = event.at(0).split(" (").next().unwrap_or("").rsplit('\\').next().unwrap_or("").to_string();
            let path = event.at(0).split(" (").next().unwrap_or("").to_string();
            // O comentário pode vir em várias linhas.
            let note = event.at(5).split_whitespace().collect::<Vec<_>>().join(" ");
            let detail = joined([event.at(4).to_string(), event.at(2).to_string(), note, event.at(6).to_string()]);
            Some(Entry { path: if path.contains(":\\") { path } else { String::new() }, ..entry("Pedido de desligamento", &program, detail)? })
        }
        _ => None,
    }
}

/// Dormir e acordar, com o motivo nas palavras do Windows.
fn rest(event: &Event) -> Option<Entry> {
    let entry = |kind, text: &str, detail: String| Some(Entry { key: key(event), at: event.time, kind, text: text.to_string(), detail, path: String::new() });
    let why = event.reason().to_string();
    match (event.provider.as_str(), event.id) {
        (POWER, 42) => entry("Suspensão", "O computador foi suspenso", why),
        (POWER, 506) => entry("Suspensão", "A tela apagou e o computador ficou em espera", why),
        (POWER, 507) => entry("Retomada", "O computador saiu da espera", why),
        (WAKE, 1) => {
            let (slept, woke) = (iso_time(event.get("SleepTime")), iso_time(event.get("WakeTime")));
            let long = if slept > 0 && woke > slept { format!("dormiu {}", lasted(((woke - slept) / 10_000) as u64)) } else { String::new() };
            Some(Entry { at: if woke > 0 { woke } else { event.time }, ..entry("Retomada", "O computador acordou", joined([long, why]))? })
        }
        _ => None,
    }
}

// --- Serviços que mudam de estado -----------------------------------------------------------

/// Os serviços no ar na última leitura: nome → (como aparece, processo).
static SERVICES: Mutex<Option<BTreeMap<String, (String, u32)>>> = Mutex::new(None);

/// Perguntar por todos os serviços a cada tique custaria mais do que a pressa vale.
const SERVICES_EVERY: Duration = Duration::from_secs(3);
static LAST_SERVICES: Mutex<Option<Instant>> = Mutex::new(None);

/// Os serviços no ar, pelo processo em que cada um mora.
pub fn services_by_process() -> HashMap<u32, Vec<String>> {
    let mut out: HashMap<u32, Vec<String>> = HashMap::new();
    for (name, (_, pid)) in active().unwrap_or_default() {
        out.entry(pid).or_default().push(name);
    }
    out
}

fn active() -> Option<BTreeMap<String, (String, u32)>> {
    unsafe {
        let manager = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE).ok()?;
        let mut buffer = vec![0u64; 16 << 10];
        let mut out = None;
        for _ in 0..3 {
            // SAFETY: o mesmo espaço, visto como bytes; as linhas apontam para dentro dele.
            let bytes = std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), buffer.len() * 8);
            let (mut needed, mut count, mut resume) = (0u32, 0u32, 0u32);
            if EnumServicesStatusExW(manager, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_ACTIVE, Some(bytes), &mut needed, &mut count, Some(&mut resume), PCWSTR::null()).is_ok() {
                let found = std::slice::from_raw_parts(buffer.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(), count as usize);
                out = Some(found.iter().map(|one| (one.lpServiceName.to_string().unwrap_or_default(), (one.lpDisplayName.to_string().unwrap_or_default(), one.ServiceStatusProcess.dwProcessId))).collect());
                break;
            }
            let room = buffer.len() + (needed as usize).div_ceil(8) + 256;
            buffer.resize(room, 0);
        }
        let _ = CloseServiceHandle(manager);
        out
    }
}

type Change = (&'static str, String, String, u32);

fn changes(before: &BTreeMap<String, (String, u32)>, now: &BTreeMap<String, (String, u32)>) -> Vec<Change> {
    let gone = before.iter().filter(|(name, _)| !now.contains_key(*name)).map(|(name, (shown, _))| ("Serviço parado", shown.clone(), name.clone(), 0));
    let new = now.iter().filter(|(name, _)| !before.contains_key(*name)).map(|(name, (shown, pid))| ("Serviço iniciado", shown.clone(), name.clone(), *pid));
    gone.chain(new).collect()
}

/// Anota os serviços que iniciaram e pararam desde a leitura anterior; a primeira só serve
/// de referência. `None` esquece a referência (o registro foi desligado).
pub fn track_services(m: Option<&mut Metrics>) {
    let mut last = SERVICES.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(m) = m else {
        *last = None;
        return;
    };
    let recent = last.as_ref().is_some_and(|_| LAST_SERVICES.lock().is_ok_and(|at| at.is_some_and(|at| at.elapsed() < SERVICES_EVERY)));
    if recent {
        return;
    }
    let Some(now) = active() else { return };
    if let Ok(mut at) = LAST_SERVICES.lock() {
        *at = Some(Instant::now());
    }
    if let Some(before) = last.as_ref() {
        for (kind, text, detail, pid) in changes(before, &now) {
            m.note_detailed(kind, text, detail, pid, String::new());
        }
    }
    *last = Some(now);
}

// --- Dispositivos USB --------------------------------------------------------------------------

/// `GUID_DEVINTERFACE_USB_DEVICE`: um aviso por aparelho, e não um por função dele.
const USB: GUID = GUID::from_u128(0xA5DCBF10_6530_11D2_901F_00C04FB951ED);
const INTERFACE: u32 = 5;

/// Pede ao Windows que avise a janela dos aparelhos USB que chegam e saem.
pub fn watch_devices(hwnd: HWND) {
    let request = DEV_BROADCAST_DEVICEINTERFACE_W { dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32, dbcc_devicetype: INTERFACE, dbcc_classguid: USB, ..Default::default() };
    // Vale até a janela fechar: soltar antes não serviria para nada.
    let _ = unsafe { RegisterDeviceNotificationW(HANDLE(hwnd.0), (&request as *const DEV_BROADCAST_DEVICEINTERFACE_W).cast(), REGISTER_NOTIFICATION_FLAGS(0)) };
}

/// "\\?\USB#VID_046D&PID_C077#5&1a2b#{a5dc…}" → "USB\VID_046D&PID_C077\5&1a2b".
fn instance(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    let (name, _) = rest.rsplit_once("#{")?;
    (name.matches('#').count() == 2).then(|| name.replace('#', "\\"))
}

/// O nome e o detalhe de um aparelho, do aviso do Windows; `None` se o aviso é de outra coisa.
///
/// # Safety
/// `broadcast` é o `lparam` de um `WM_DEVICECHANGE` de chegada ou de saída.
pub unsafe fn device(broadcast: *const u32) -> Option<(String, String)> {
    unsafe {
        let (size, kind) = (*broadcast as usize, *broadcast.add(1));
        // Tamanho, tipo, reservado e o GUID ocupam 28 bytes; o resto é o nome.
        if kind != INTERFACE || !(30..4096).contains(&size) {
            return None;
        }
        let name = std::slice::from_raw_parts(broadcast.cast::<u8>().add(28).cast::<u16>(), (size - 28) / 2);
        let path = String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())]);
        let instance = instance(&path)?;
        let (name, maker) = described(&instance);
        Some((if name.is_empty() { instance.clone() } else { name }, joined([maker, instance])))
    }
}

/// O nome que o próprio aparelho deu, senão o do driver, e o fabricante. Vale também para
/// o que acabou de sair: o Windows guarda a ficha dele.
fn described(instance: &str) -> (String, String) {
    let id = wide(instance);
    let mut node = 0;
    if unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_PHANTOM) } != CR_SUCCESS {
        return Default::default();
    }
    let read = |key: &DEVPROPKEY| {
        let mut out = [0u16; 256];
        let (mut size, mut kind) = (size_of_val(&out) as u32, Default::default());
        let result = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, Some(out.as_mut_ptr().cast()), &mut size, 0) };
        if result != CR_SUCCESS || kind != DEVPROP_TYPE_STRING { String::new() } else { String::from_utf16_lossy(&out[..out.iter().position(|&c| c == 0).unwrap_or(0)]).trim().to_string() }
    };
    let name = [&DEVPKEY_Device_FriendlyName, &DEVPKEY_Device_BusReportedDeviceDesc, &DEVPKEY_Device_DeviceDesc].into_iter().map(read).find(|name| !name.is_empty()).unwrap_or_default();
    (name, read(&DEVPKEY_Device_Manufacturer))
}

// --- Energia -----------------------------------------------------------------------------------

/// O último estado conhecido: ligado na tomada? O aviso do Windows chega também a cada
/// ponto de carga, e só a troca interessa.
static PLUGGED: Mutex<Option<bool>> = Mutex::new(None);

/// O texto de um aviso de energia (`WM_POWERBROADCAST`), se há o que anotar.
pub fn power(code: usize) -> Option<String> {
    match code {
        0x0004 => Some(SLEEPING.to_string()),
        // Um só basta: com alguém na frente, o Windows manda ainda o 7, logo em seguida.
        0x0012 => Some(WOKE.to_string()),
        0x000A => {
            let mut status = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
            unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut status) }.ok()?;
            let mut last = PLUGGED.lock().unwrap_or_else(|poison| poison.into_inner());
            changed(&mut last, status.ACLineStatus, status.BatteryLifePercent)
        }
        _ => None,
    }
}

/// Guarda como está agora, para o primeiro aviso já ter com que comparar.
pub fn remember_power() {
    let mut status = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    if unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut status) }.is_ok() {
        *PLUGGED.lock().unwrap_or_else(|poison| poison.into_inner()) = plugged(status.ACLineStatus);
    }
}

fn plugged(line: u8) -> Option<bool> {
    match line {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn changed(last: &mut Option<bool>, line: u8, percent: u8) -> Option<String> {
    let now = plugged(line)?;
    if last.replace(now) == Some(now) {
        return None;
    }
    // 255: não há bateria, ou ela não diz.
    let charge = (percent <= 100).then_some(percent);
    Some(match (now, charge) {
        (true, Some(charge)) => format!("Ligado na tomada, com {charge}% de bateria"),
        (true, None) => "Ligado na tomada".to_string(),
        (false, Some(charge)) => format!("Na bateria, com {charge}%"),
        (false, None) => "Na bateria".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(provider: &str, id: u32, time: i64, data: &[(&str, &str)]) -> Event {
        Event { provider: provider.into(), id, time, data: data.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn ligar_e_desligar() {
        const SECOND: i64 = 10_000_000;
        let events = [
            event(GENERAL, 12, 100 * SECOND, &[]),
            event(KERNEL_BOOT, 27, 101 * SECOND, &[("BootType", "0x1")]),
            event(POWER, 41, 105 * SECOND, &[("BugcheckCode", "0")]),
            event(POWER, 41, 106 * SECOND, &[("BugcheckCode", "159")]),
            event(REQUEST, 1074, 50 * SECOND, &[("param1", r"C:\Windows\Explorer.EXE (PC)"), ("param2", "PC"), ("param3", "Outro (não planejado)"), ("param4", "0x0"), ("param5", "reiniciar"), ("param6", ""), ("param7", r"PC\ana")]),
        ];
        let turns: Vec<Option<Entry>> = events.iter().map(|one| turn(one, &events)).collect();
        assert_eq!(turns.iter().map(|one| one.as_ref().map_or("", |one| one.kind)).collect::<Vec<_>>(), ["Partida", "", "Desligamento inesperado", "", "Pedido de desligamento"]);
        assert_eq!(turns[0].as_ref().unwrap().detail, "Inicialização rápida");
        let asked = turns[4].as_ref().unwrap();
        assert_eq!((asked.text.as_str(), asked.detail.as_str(), asked.path.as_str()), ("Explorer.EXE", r"reiniciar · Outro (não planejado) · PC\ana", r"C:\Windows\Explorer.EXE"));
    }

    #[test]
    fn dormir_e_acordar() {
        let woke = Event { told: "O sistema retomou.\r\n\r\nOrigem: Botão de energia\r\n".into(), ..event(WAKE, 1, 9, &[("SleepTime", "2026-12-24T01:00:00.5Z"), ("WakeTime", "2026-12-24T08:52:00.1Z")]) };
        let entry = rest(&woke).unwrap();
        assert_eq!((entry.detail.as_str(), entry.at), ("dormiu 7 h 52 min · Botão de energia", crate::facts::filetime(2026, 12, 24, 8, 52, 0)));
        // O aviso do próprio programa some quando o Windows anotou o mesmo.
        assert!(told(entry.at + 30 * 10_000_000, WOKE, std::slice::from_ref(&entry)));
        assert!(!told(entry.at, SLEEPING, std::slice::from_ref(&entry)) && !told(entry.at + 600 * 10_000_000, WOKE, &[entry]));
    }

    #[test]
    fn servicos_que_mudam() {
        let list = |names: &[&str]| names.iter().map(|name| (name.to_string(), (format!("Serviço {name}"), 7))).collect::<BTreeMap<_, _>>();
        let found = changes(&list(&["a", "b"]), &list(&["b", "c"]));
        assert_eq!(found, [("Serviço parado", "Serviço a".to_string(), "a".to_string(), 0), ("Serviço iniciado", "Serviço c".to_string(), "c".to_string(), 7)]);
    }

    #[test]
    fn aparelhos_e_tomada() {
        assert_eq!(instance(r"\\?\USB#VID_046D&PID_C077#5&1a#{a5dcbf10-6530-11d2-901f-00c04fb951ed}").as_deref(), Some(r"USB\VID_046D&PID_C077\5&1a"));
        assert_eq!((instance("C:\\a"), instance(r"\\?\USB#{x}")), (None, None));
        let mut last = Some(true);
        assert_eq!(changed(&mut last, 1, 80), None);
        assert_eq!(changed(&mut last, 0, 79).as_deref(), Some("Na bateria, com 79%"));
        assert_eq!((changed(&mut last, 0, 78), changed(&mut last, 255, 78)), (None, None));
        assert_eq!(changed(&mut last, 1, 255).as_deref(), Some("Ligado na tomada"));
    }

    #[test]
    fn historico_desta_maquina() {
        for entry in read().iter().take(80) {
            println!("{} | {} | {} | {}", crate::facts::when(entry.at), entry.kind, entry.text, entry.detail);
        }
        println!("{} serviços no ar", active().map_or(0, |found| found.len()));
    }
}
