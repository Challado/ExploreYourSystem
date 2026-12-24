//! As marcas que respondem por um dispositivo do Windows, e não pelo WMI. Os
//! pedidos são montados aqui, um a um: só saem os de leitura.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetPreparsedData, HidD_SetFeature, HidP_GetCaps, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, HMODULE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};
use windows::core::{GUID, HSTRING, PCWSTR};

use super::brands::{CLEVO, Round, SECOND, acer_others, asus, clevo, nothing};
use super::{Device, Firmware, Interface, Machine, Place, Reader, Seen, source};
use crate::gpuvendor::{load, symbol};
use crate::sections::Key;
use crate::wmi::{Input, Output};

const fn interface(brand: &'static str, makers: &'static [&'static str], every: Duration, start: fn(&dyn Firmware) -> Result<Reader, String>) -> Interface {
    Interface { brand, namespace: "", class: "", instance: "", makers, every, start }
}

pub(super) const DEVICES: &[Device] = &[
    // A mesma pergunta do WMI, onde a classe não existe mais.
    Device { interface: interface("ASUS", &["asus"], SECOND, asus), open: || Some(Box::new(Asus(Handle::open("\\\\.\\ATKACPI", GENERIC_READ.0 | GENERIC_WRITE.0)?))) },
    // Idem: a classe só existe com o programa de controle instalado.
    Device { interface: interface("Clevo", &[], Duration::from_secs(2), clevo), open: open_clevo },
    Device { interface: interface("Clevo", &[], Duration::from_secs(2), clevo), open: open_bridge },
    // Os que não são Nitro nem Predator.
    Device { interface: interface("Acer", &["acer"], Duration::from_secs(10), acer_others), open: || Some(Box::new(Numbered)) },
    Device { interface: interface("Microsoft", &["microsoft"], Duration::from_secs(3), surface), open: open_surface },
    // A Dynabook era da Toshiba, e o driver continua o mesmo.
    Device { interface: interface("Dynabook", &["dynabook"], Duration::from_secs(2), |firmware| toshiba(firmware, "Dynabook")), open: open_toshiba },
    Device { interface: interface("Toshiba", &["toshiba"], Duration::from_secs(2), |firmware| toshiba(firmware, "Toshiba")), open: open_toshiba },
    Device { interface: interface("Razer", &["razer"], Duration::from_secs(3), razer), open: open_razer },
];

struct Handle(HANDLE);

impl Handle {
    fn open(path: &str, access: u32) -> Option<Self> {
        unsafe { CreateFileW(&HSTRING::from(path), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok().map(Self)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn control(handle: &Handle, code: u32, request: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let (mut answer, mut length) = (vec![0u8; size], 0);
    unsafe { DeviceIoControl(handle.0, code, Some(request.as_ptr().cast()), request.len() as u32, Some(answer.as_mut_ptr().cast()), size as u32, Some(&mut length), None) }
        .map_err(|error| format!("0x{:08X}", error.code().0))?;
    answer.truncate(length as usize);
    Ok(answer)
}

// --- ASUS -------------------------------------------------------------------------------------

struct Asus(Handle);

impl Firmware for Asus {
    /// O único pedido que se faz é o de leitura: "DSTS", o tamanho e o número.
    fn ask(&self, method: &str, inputs: &[(&str, Input)], _: &[&str]) -> Result<Vec<Output>, String> {
        let ("DSTS", [(_, Input::Number(device))]) = (method, inputs) else { return nothing() };
        let mut request = [0u8; 16];
        request[..4].copy_from_slice(b"DSTS");
        request[4] = 8;
        request[8..12].copy_from_slice(&(*device as u32).to_le_bytes());
        let answer = control(&self.0, 0x0022_240C, &request, 16)?;
        if answer.len() < 4 { nothing() } else { Ok(vec![Output::Number(crate::sensors::u32_at(&answer, 0) as u64)]) }
    }
}

// --- Clevo ------------------------------------------------------------------------------------

type OpenBlock = unsafe extern "system" fn(*const GUID, u32, *mut *mut c_void) -> u32;
type CloseBlock = unsafe extern "system" fn(*mut c_void) -> u32;
type ExecuteMethod = unsafe extern "system" fn(*mut c_void, PCWSTR, u32, u32, *const c_void, *mut u32, *mut c_void) -> u32;

/// As funções do Windows que falam com o firmware pelo número da interface, sem a
/// descrição que o programa do fabricante instala no WMI.
struct Functions {
    open: OpenBlock,
    close: CloseBlock,
    execute: ExecuteMethod,
}

impl Functions {
    fn load() -> Option<Self> {
        let module: HMODULE = load("advapi32.dll")?;
        // SAFETY: as assinaturas são as do cabeçalho `wmium.h` do SDK.
        unsafe { Some(Self { open: symbol(module, "WmiOpenBlock")?, close: symbol(module, "WmiCloseBlock")?, execute: symbol(module, "WmiExecuteMethodW")? }) }
    }
}

/// Chama um método de uma interface pelo número. Quem pergunta já reconheceu a
/// máquina: noutra, o mesmo número pode ser outra coisa.
pub(super) fn block(interface: &GUID, method: u32, input: &[u8]) -> Result<Vec<u8>, String> {
    const EXECUTE: u32 = 0x10;
    /// O dispositivo não é o que tem a interface.
    const NOT_HERE: u32 = 4201;
    /// Os dispositivos por onde o firmware pode atender; só um tem a interface.
    static INSTANCES: OnceLock<Vec<HSTRING>> = OnceLock::new();
    static FUNCTIONS: OnceLock<Option<Functions>> = OnceLock::new();
    let Some(functions) = FUNCTIONS.get_or_init(Functions::load) else { return nothing() };
    let instances = INSTANCES.get_or_init(|| {
        let names = acpi("PNP0C14").map(|key| key.subkeys()).unwrap_or_default();
        [0, 1].iter().flat_map(|number| names.iter().map(move |name| HSTRING::from(format!(r"ACPI\PNP0C14\{name}_{number}")))).collect()
    });
    let mut block = std::ptr::null_mut();
    let error = unsafe { (functions.open)(interface, EXECUTE, &mut block) };
    if error != 0 || block.is_null() {
        return Err(error.to_string());
    }
    let mut result = Err(NOT_HERE.to_string());
    for instance in instances {
        let mut answer = vec![0u8; 4096];
        let mut length = answer.len() as u32;
        // SAFETY: os tamanhos são os dos dois buffers, que vivem até a volta.
        let error = unsafe { (functions.execute)(block, PCWSTR(instance.as_ptr()), method, input.len() as u32, input.as_ptr().cast(), &mut length, answer.as_mut_ptr().cast()) };
        if error == 0 {
            answer.truncate(length as usize);
            result = Ok(answer);
            break;
        }
        if error != NOT_HERE {
            result = Err(error.to_string());
        }
    }
    unsafe { (functions.close)(block) };
    result
}

fn acpi(name: &str) -> Option<Key> {
    Key::open(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Enum\ACPI\{name}"), KEY_WOW64_64KEY)
}

struct Numbered;

impl Firmware for Numbered {
    fn block(&self, interface: &GUID, method: u32, input: &[u8]) -> Result<Vec<u8>, String> {
        block(interface, method, input)
    }
}

/// O número da interface não é só da Clevo, e noutra máquina o mesmo pedido pode
/// ser outra coisa: antes de perguntar, a máquina tem de ser reconhecida.
fn is_clevo(machine: &Machine, has_device: bool) -> bool {
    // As placas da Clevo que se sabe que a Positivo usa, com o nome original.
    const VAIO: [&str; 3] = ["N240", "N241", "N250"];
    has_device
        || machine.made_by(&["clevo"])
        // Sem marca, o BIOS da Clevo diz só isto.
        || machine.maker.eq_ignore_ascii_case("Notebook")
        || machine.made_by(&["positivo", "vaio"]) && VAIO.iter().any(|board| machine.board.starts_with(board))
}

struct Clevo;

fn open_clevo() -> Option<Box<dyn Firmware>> {
    is_clevo(super::machine(), acpi("CLV0001").is_some()).then(|| Box::new(Clevo) as Box<dyn Firmware>)
}

/// O número de cada método de leitura; os outros não saem daqui.
fn clevo_method(name: &str) -> Option<u32> {
    match name {
        "GetFan12RPM" => Some(112),
        "Fan1Info" => Some(99),
        "Fan2Info" => Some(100),
        _ => None,
    }
}

impl Firmware for Clevo {
    fn ask(&self, method: &str, _: &[(&str, Input)], _: &[&str]) -> Result<Vec<Output>, String> {
        let Some(method) = clevo_method(method) else { return nothing() };
        let answer = block(&CLEVO, method, &[0; 4])?;
        if answer.len() < 4 { nothing() } else { Ok(vec![Output::Number(crate::sensors::u32_at(&answer, 0) as u64)]) }
    }

    fn block(&self, interface: &GUID, method: u32, input: &[u8]) -> Result<Vec<u8>, String> {
        block(interface, method, input)
    }
}

/// Os de 2020 em diante trazem também um driver que leva as mesmas perguntas.
struct Bridge(Handle);

fn open_bridge() -> Option<Box<dyn Firmware>> {
    const DRIVER: GUID = GUID::from_u128(0x86994c74_ad43_4812_b7e7_0c420b5c5fd7);
    let path = crate::sensors::interfaces(&DRIVER).into_iter().next()?;
    Some(Box::new(Bridge(Handle::open(&path, GENERIC_READ.0 | GENERIC_WRITE.0)?)))
}

/// O pedido: a interface, o método da ACPI, o número da pergunta, os tipos dos
/// argumentos e, no resto, os dados, que numa leitura são zeros.
fn bridge_request(question: u32) -> Vec<u8> {
    const INTERFACE: GUID = GUID::from_u128(0x93f224e4_fbdc_4bbf_add6_db71bdc0afad);
    let mut request = vec![0u8; 0x420];
    request[..4].copy_from_slice(&INTERFACE.data1.to_le_bytes());
    request[4..6].copy_from_slice(&INTERFACE.data2.to_le_bytes());
    request[6..8].copy_from_slice(&INTERFACE.data3.to_le_bytes());
    request[8..16].copy_from_slice(&INTERFACE.data4);
    request[0x14..0x18].copy_from_slice(b"_DSM");
    request[0x18..0x1C].copy_from_slice(&question.to_le_bytes());
    request[0x1C..0x1E].copy_from_slice(&0x0104u16.to_le_bytes());
    request[0x1E..0x22].copy_from_slice(&0x0100_0002u32.to_le_bytes());
    request
}

/// Na resposta, quantas peças vieram e cada uma com o tipo, o tamanho e os
/// dados. Interessa a primeira que é um bloco de bytes.
fn bridge_answer(answer: &[u8]) -> Option<Vec<u8>> {
    const BYTES: u16 = 2;
    let count = answer.get(8..12).map(|raw| u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))?;
    let mut at = 12;
    for _ in 0..count.min(16) {
        let head = answer.get(at..at + 4)?;
        let (kind, size) = (u16::from_le_bytes([head[0], head[1]]), u16::from_le_bytes([head[2], head[3]]) as usize);
        if kind == BYTES {
            return answer.get(at + 4..at + 4 + size).map(<[u8]>::to_vec);
        }
        at += 4 + size.max(4);
    }
    None
}

impl Firmware for Bridge {
    /// Só a tabela de medidas: os outros números mudam coisas.
    fn block(&self, _: &GUID, method: u32, _: &[u8]) -> Result<Vec<u8>, String> {
        const TABLE: u32 = 12;
        if method != TABLE {
            return nothing();
        }
        control(&self.0, 0x0032_2400, &bridge_request(method), 0x40C).and_then(|answer| bridge_answer(&answer).map_or_else(nothing, Ok))
    }
}

// --- Microsoft Surface ----------------------------------------------------------------------------

struct Surface(Handle);

/// O controlador não respondeu quantas ventoinhas tem: não se insiste, porque
/// cada pergunta sem resposta o prende por segundos.
static SILENT: AtomicBool = AtomicBool::new(false);

fn open_surface() -> Option<Box<dyn Firmware>> {
    const HUB: GUID = GUID::from_u128(0x99bbc337_05d6_4819_b648_39589febb93e);
    if SILENT.load(Ordering::Relaxed) {
        return None;
    }
    let path = crate::sensors::interfaces(&HUB).into_iter().next()?;
    Some(Box::new(Surface(Handle::open(&path, GENERIC_READ.0 | GENERIC_WRITE.0)?)))
}

impl Firmware for Surface {
    fn exchange(&self, _: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        control(&self.0, 0x0400_1C48, request, 512)
    }
}

/// Um pedido: o assunto, o controlador, o número da peça, se há resposta, a
/// pergunta e o tamanho do resto (nada).
fn surface(firmware: &dyn Firmware) -> Result<Reader, String> {
    const FANS: u8 = 5;
    const HEAT: u8 = 3;
    const VALUE: u8 = 1;
    const COUNT: u8 = 3;
    const LIST: u8 = 4;
    const NAME: u8 = 14;
    let ask = |firmware: &dyn Firmware, subject: u8, item: u8, question: u8| firmware.exchange("", &[subject, 1, item, 1, question, 0, 0]);
    fn number(answer: Vec<u8>) -> Result<u16, String> {
        if let [low, high] = answer[..] { Ok(u16::from_le_bytes([low, high])) } else { nothing() }
    }
    // Perguntar a rotação de uma ventoinha que não existe prende o controlador:
    // primeiro, quantas são. O número da peça nesta pergunta muda com o modelo.
    let count = [1, 0].into_iter().find_map(|item| match ask(firmware, FANS, item, COUNT).ok()?[..] {
        [count @ 0..=4] => Some(count),
        _ => None,
    });
    let count = match count {
        Some(count) if count > 0 => count,
        _ => {
            SILENT.store(true, Ordering::Relaxed);
            return nothing();
        }
    };
    let sensors = ask(firmware, HEAT, 0, LIST).and_then(number).unwrap_or(0);
    // Os mais novos dão nome a cada sensor. Quem não responde ao primeiro não se
    // pergunta de novo.
    let named = |item: u8| ask(firmware, HEAT, item, NAME).ok().and_then(|answer| surface_name(&answer));
    let sensors: Vec<(u8, String)> = {
        let mut naming = true;
        (1..=16)
            .filter(|item| sensors & 1 << (item - 1) != 0)
            .map(|item| {
                let name = if naming { named(item) } else { None };
                naming = name.is_some();
                (item, name.map_or(source("Microsoft"), |name| format!("{}: {name}", source("Microsoft"))))
            })
            .collect()
    };
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for item in 1..=count {
            if let Some(rpm) = round.take(ask(firmware, FANS, item, VALUE).and_then(number)).filter(|rpm| *rpm < 20_000) {
                round.out.fan(Place::Other, item as usize, rpm as f32, &source("Microsoft"));
            }
        }
        for (item, source) in &sensors {
            // Em décimos de kelvin.
            if let Ok(raw) = ask(firmware, HEAT, *item, VALUE).and_then(number) {
                round.out.temperature(&format!("Sensor {item}"), (raw as f32 - 2731.0) / 10.0, source);
            }
        }
        round.done()
    }))
}

/// O nome vem depois de três bytes, em letras simples, e acaba no primeiro zero.
fn surface_name(answer: &[u8]) -> Option<String> {
    let name: String = answer.get(3..21)?.iter().take_while(|byte| **byte != 0).map(|byte| *byte as char).collect();
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_graphic() || c == ' ')).then_some(name)
}

// --- Razer Blade ------------------------------------------------------------------------------------

/// O teclado interno leva as perguntas ao controlador. Só os modelos em que esta
/// leitura já foi vista funcionar, e os irmãos de mesma geração.
const BLADES: [u16; 8] = [0x028A, 0x028B, 0x029D, 0x029F, 0x02A0, 0x02B6, 0x02B7, 0x02C6];
const RAZER: u16 = 0x1532;
/// O número do relatório (zero) e os 90 bytes.
const REPORT: usize = 91;

struct Blade(Handle);

fn open_razer() -> Option<Box<dyn Firmware>> {
    const HID: GUID = GUID::from_u128(0x4d1e55b2_f16f_11cf_88cb_001111000030);
    crate::sensors::interfaces(&HID).iter().filter(|path| path.to_lowercase().contains("vid_1532")).find_map(|path| {
        // Sem pedir acesso: o Windows não deixa abrir um teclado para ler.
        let handle = Handle::open(path, 0)?;
        let mut attributes = HIDD_ATTRIBUTES { Size: size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
        let known = unsafe { HidD_GetAttributes(handle.0, &mut attributes) } != 0 && attributes.VendorID == RAZER && BLADES.contains(&attributes.ProductID);
        if !known || feature_length(&handle) != Some(REPORT) {
            return None;
        }
        let blade = Blade(handle);
        // Várias partes do teclado têm este tamanho; só uma responde.
        blade_rpm(&blade, 1).ok()?;
        Some(Box::new(blade) as Box<dyn Firmware>)
    })
}

fn feature_length(handle: &Handle) -> Option<usize> {
    let (mut data, mut caps) = (PHIDP_PREPARSED_DATA::default(), HIDP_CAPS::default());
    unsafe {
        if HidD_GetPreparsedData(handle.0, &mut data) == 0 {
            return None;
        }
        let status = HidP_GetCaps(data, &mut caps);
        HidD_FreePreparsedData(data);
        (status == HIDP_STATUS_SUCCESS).then_some(caps.FeatureReportByteLength as usize)
    }
}

impl Firmware for Blade {
    fn exchange(&self, _: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        let mut report = [0u8; REPORT];
        report[1..].copy_from_slice(request);
        let failed = || format!("0x{:08X}", windows::core::Error::from_thread().code().0);
        if unsafe { HidD_SetFeature(self.0.0, report.as_ptr().cast(), REPORT as u32) } == 0 {
            return Err(failed());
        }
        // O primeiro byte da resposta em 1 é "ainda não".
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(5));
            report = [0; REPORT];
            if unsafe { HidD_GetFeature(self.0.0, report.as_mut_ptr().cast(), REPORT as u32) } == 0 {
                return Err(failed());
            }
            if report[1] != 1 {
                break;
            }
        }
        Ok(report[1..].to_vec())
    }
}

/// A rotação medida, em centenas. O pedido leva o tamanho dos argumentos, a
/// classe, a pergunta e a ventoinha, e fecha com o "ou exclusivo" de tudo.
fn blade_rpm(firmware: &dyn Firmware, fan: u8) -> Result<f32, String> {
    const DONE: u8 = 2;
    const QUESTION: [u8; 2] = [0x0D, 0x88];
    let mut request = [0u8; REPORT - 1];
    request[1] = 0x1F;
    request[5] = 3;
    request[6..8].copy_from_slice(&QUESTION);
    request[9] = fan;
    request[88] = request[2..88].iter().fold(0, |sum, byte| sum ^ byte);
    let answer = firmware.exchange("", &request)?;
    match answer.get(..11) {
        // A resposta pode ser de um pedido de outro programa.
        Some(head) if head[0] == DONE && head[6..8] == QUESTION && head[9] == fan => Ok(head[10] as f32 * 100.0),
        Some(head) if head[0] != DONE => Err(format!("{:02X}", head[0])),
        _ => nothing(),
    }
}

fn razer(firmware: &dyn Firmware) -> Result<Reader, String> {
    blade_rpm(firmware, 1)?;
    let mut seen = Seen::default();
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for (i, place) in [Place::Cpu, Place::Gpu].into_iter().enumerate() {
            if let Some(rpm) = round.take(blade_rpm(firmware, i as u8 + 1)).and_then(|rpm| seen.rpm(i, rpm)) {
                round.out.fan(place, i + 1, rpm, &source("Razer"));
            }
        }
        round.done()
    }))
}

// --- Toshiba e Dynabook --------------------------------------------------------------------------------

/// O driver que vem com o notebook leva as perguntas ao firmware.
struct Toshiba;

fn open_toshiba() -> Option<Box<dyn Firmware>> {
    Toshiba::driver().map(|_| Box::new(Toshiba) as Box<dyn Firmware>)
}

impl Toshiba {
    /// Aberto só durante cada pergunta: os programas da marca também o usam.
    fn driver() -> Option<Handle> {
        Handle::open("\\\\.\\TVALZ", GENERIC_READ.0)
    }
}

impl Firmware for Toshiba {
    fn exchange(&self, _: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        let driver = Self::driver().ok_or_else(|| format!("0x{:08X}", windows::core::Error::from_thread().code().0))?;
        control(&driver, 0x0022_2880, request, 24)
    }
}

/// Seis números: a operação (ler), a pergunta e os argumentos; na resposta, o
/// erro (0 = nenhum), a pergunta de volta e os valores.
fn toshiba(firmware: &dyn Firmware, brand: &'static str) -> Result<Reader, String> {
    /// A rotação de cada ventoinha, com a máxima dela junto.
    const EACH: u32 = 0xA2;
    /// Nos modelos mais antigos, a da única.
    const ONLY: u32 = 0x45;
    fn ask(firmware: &dyn Firmware, question: u32, arguments: [u32; 4]) -> Result<[u32; 2], String> {
        const READ: u32 = 0xFE00;
        let request: Vec<u8> = [READ, question].iter().chain(&arguments).flat_map(|number| number.to_le_bytes()).collect();
        let answer = firmware.exchange("", &request)?;
        if answer.len() < 24 {
            return nothing();
        }
        let [error, echo, value, extra] = [0, 4, 8, 12].map(|at| crate::sensors::u32_at(&answer, at));
        if error != 0 {
            Err(format!("{error:04X}"))
        } else if echo != question {
            nothing()
        } else {
            Ok([value, extra])
        }
    }
    let each = |firmware: &dyn Firmware, fan: u32| ask(firmware, EACH, [fan, 1, 0, 1]).and_then(|[rpm, top]| if top as u16 == 0 { nothing() } else { Ok([rpm, top as u16 as u32]) });
    // Num modelo que não olha o número da ventoinha, a segunda resposta repete a
    // primeira, com a mesma máxima: aí só se mostra uma.
    let fans = match (each(firmware, 0), each(firmware, 1)) {
        (Ok([_, first]), Ok([_, second])) if first != second => 2,
        (Ok(_), _) => 1,
        _ => 0,
    };
    if fans == 0 {
        ask(firmware, ONLY, [0, 1, 0, 0])?;
    }
    let mut seen = Seen::default();
    Ok(Box::new(move |firmware| {
        let mut round = Round::default();
        for fan in 0..fans.max(1) {
            let answer = if fans == 0 { ask(firmware, ONLY, [0, 1, 0, 0]) } else { each(firmware, fan) };
            // Com o máximo do firmware junto, a ventoinha existe: parada é zero.
            if fans > 0 {
                seen.0 |= 1 << fan;
            }
            if let Some((rpm, top)) = round.take(answer).and_then(|[rpm, top]| Some((seen.rpm(fan as usize, rpm as f32)?, top))) {
                round.out.fan(Place::Other, fan as usize + 1, rpm, &source(brand));
                if fans > 0 {
                    round.out.top_speed(top as f32);
                }
            }
        }
        round.done()
    }))
}

#[cfg(test)]
mod tests {
    use super::super::Measures;
    use super::*;

    struct Fake<F: Fn(&[u8]) -> Result<Vec<u8>, String>>(F);

    impl<F: Fn(&[u8]) -> Result<Vec<u8>, String>> Firmware for Fake<F> {
        fn exchange(&self, _: &str, request: &[u8]) -> Result<Vec<u8>, String> {
            (self.0)(request)
        }
    }

    fn short(measures: Measures) -> (Vec<(String, f32)>, Vec<(String, f32)>) {
        let short = |list: Vec<(String, f32, String)>| list.into_iter().map(|(name, value, _)| (name, value)).collect();
        (short(measures.fans), short(measures.temperatures))
    }

    #[test]
    fn da_surface() {
        let studio = Fake(|request: &[u8]| match request {
            [5, 1, 0, 1, 3, 0, 0] => Ok(vec![2]),
            [5, 1, 1, 1, 1, 0, 0] => Ok(vec![0xB8, 0x0B]),
            [5, 1, 2, 1, 1, 0, 0] => Ok(vec![0, 0]),
            [3, 1, 0, 1, 4, 0, 0] => Ok(vec![0b101, 0]),
            [3, 1, 1 | 3, 1, 1, 0, 0] => Ok(3123u16.to_le_bytes().to_vec()),
            [3, 1, 1, 1, 14, 0, 0] => Ok([&[1, 0, 0][..], b"SKIN", &[0; 14]].concat()),
            [3, 1, 3, 1, 14, 0, 0] => nothing(),
            [5, 1, 1, 1, 3, 0, 0] => nothing(),
            _ => panic!("pergunta sobre o que não existe: {request:?}"),
        });
        let read = surface(&studio).unwrap()(&studio).unwrap();
        assert_eq!(read.temperatures.iter().map(|(.., source)| source.as_str()).collect::<Vec<_>>(), ["firmware da Microsoft: SKIN", "firmware da Microsoft"]);
        let (fans, temperatures) = short(read);
        assert_eq!(fans, [("Ventoinha 1".to_string(), 3000.0), ("Ventoinha 2".to_string(), 0.0)]);
        assert_eq!(temperatures.iter().map(|(name, value)| (name.as_str(), value.round())).collect::<Vec<_>>(), [("Sensor 1", 39.0), ("Sensor 3", 39.0)]);
        // Sem ventoinha, ou sem resposta, não se pergunta mais nada.
        assert!(surface(&Fake(|request: &[u8]| if request[4] == 3 { Ok(vec![0]) } else { panic!() })).is_err());
        assert!(SILENT.load(Ordering::Relaxed) && open_surface().is_none());
    }

    #[test]
    fn da_clevo_sem_o_programa_de_controle() {
        let machine = |maker: &str, board_maker: &str, board: &str| Machine {
            maker: maker.into(),
            board_maker: board_maker.into(),
            board: board.into(),
            family: String::new(),
            version: String::new(),
        };
        assert!(is_clevo(&machine("Positivo Bahia - VAIO", "Positivo Tecnologia SA", "N250WU-V"), false));
        assert!(is_clevo(&machine("Notebook", "Notebook", "NH50_70RA"), false));
        assert!(is_clevo(&machine("Avell High Performance", "Avell", "X"), true));
        // De outros fabricantes, mesmo com nome parecido.
        assert!(!is_clevo(&machine("Positivo Bahia - VAIO", "Positivo Tecnologia SA", "VJFE-AMDBAT55V2"), false));
        assert!(!is_clevo(&machine("Monster Notebook", "Standard", "N250"), false));
        assert_eq!(["GetFan12RPM", "Fan1Info", "Fan2Info", "SetFanDuty"].map(clevo_method), [Some(112), Some(99), Some(100), None]);
        assert!(Functions::load().is_some(), "as funções existem no Windows");
    }

    #[test]
    fn do_driver_dos_clevo_novos() {
        let request = bridge_request(12);
        assert_eq!((request.len(), &request[..4], &request[8..16]), (0x420, &[0xE4, 0x24, 0xF2, 0x93][..], &[0xAD, 0xD6, 0xDB, 0x71, 0xBD, 0xC0, 0xAF, 0xAD][..]));
        assert_eq!(request[0x14..0x22], [b'_', b'D', b'S', b'M', 12, 0, 0, 0, 4, 1, 2, 0, 0, 1]);
        assert!(request[0x22..].iter().all(|byte| *byte == 0));
        // Um número antes do bloco: ocupa quatro bytes mesmo que diga menos.
        let answer = [&[0; 8][..], &[2, 0, 0, 0], &[0, 0, 1, 0, 9, 0, 0, 0], &[2, 0, 3, 0, 7, 8, 9]].concat();
        assert_eq!(bridge_answer(&answer), Some(vec![7, 8, 9]));
        assert_eq!(bridge_answer(&answer[..answer.len() - 1]), None, "cortada");
        assert_eq!(bridge_answer(&[0; 40]), None);
        assert_eq!(bridge_answer(&[]), None);
    }

    #[test]
    fn da_razer() {
        let blade = Fake(|request: &[u8]| {
            assert_eq!((request.len(), request[1], request[5], request[6], request[7]), (90, 0x1F, 3, 0x0D, 0x88));
            // As contas das duas ventoinhas, feitas à parte.
            assert_eq!(request[88], [0x87, 0x84][request[9] as usize - 1]);
            let mut answer = request.to_vec();
            (answer[0], answer[10]) = (2, if request[9] == 1 { 28 } else { 30 });
            Ok(answer)
        });
        let (fans, _) = short(razer(&blade).unwrap()(&blade).unwrap());
        assert_eq!(fans, [("Ventoinha do processador".to_string(), 2800.0), ("Ventoinha da GPU".to_string(), 3000.0)]);
        assert_eq!(razer(&Fake(|_: &[u8]| Ok([vec![5], vec![0; 89]].concat()))).err(), Some("05".to_string()), "modelo sem esta leitura");
        assert!(razer(&Fake(|_: &[u8]| Ok([vec![2], vec![0; 89]].concat()))).is_err(), "resposta de outro pedido");
    }

    #[test]
    fn da_toshiba_e_da_dynabook() {
        let numbers = |request: &[u8]| -> [u32; 6] {
            assert_eq!(request.len(), 24);
            std::array::from_fn(|i| crate::sensors::u32_at(request, i * 4))
        };
        let answer = |numbers: [u32; 6]| Ok(numbers.iter().flat_map(|number| number.to_le_bytes()).collect::<Vec<u8>>());
        let names = |firmware: &dyn Firmware| short(toshiba(firmware, "Toshiba").unwrap()(firmware).unwrap()).0;
        let portege = Fake(|request: &[u8]| match numbers(request) {
            [0xFE00, 0xA2, 0, 1, 0, 1] => answer([0, 0xA2, 3300, 7500, 0, 1]),
            [0xFE00, 0xA2, 1, 1, 0, 1] => answer([0, 0xA2, 0, 8100, 0, 1]),
            other => panic!("{other:?}"),
        });
        assert_eq!(names(&portege), [("Ventoinha 1".to_string(), 3300.0), ("Ventoinha 2".to_string(), 0.0)]);
        // Não olha o número da ventoinha.
        let same = Fake(|_: &[u8]| answer([0, 0xA2, 3300, 7500, 0, 0]));
        assert_eq!(names(&same), [("Ventoinha 1".to_string(), 3300.0)]);
        let older = Fake(|request: &[u8]| match numbers(request) {
            [0xFE00, 0x45, 0, 1, 0, 0] => answer([0, 0x45, 2900, 0, 0, 0]),
            [0xFE00, question, ..] => answer([0x8000, question, 0, 0, 0, 0]),
            other => panic!("{other:?}"),
        });
        assert_eq!(names(&older), [("Ventoinha 1".to_string(), 2900.0)]);
        assert_eq!(toshiba(&Fake(|_: &[u8]| answer([0x8000, 0, 0, 0, 0, 0])), "Toshiba").err(), Some("8000".to_string()));
    }
}
